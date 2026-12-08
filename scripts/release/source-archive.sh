#!/usr/bin/env bash
# Create kwispr-<VERSION>.tar.gz (git archive, top dir kwispr-<VERSION>/) and
# SOURCE.json for one exact commit. Never reads working-tree files.
#   source-archive.sh VERSION OUTPUT_DIR [COMMIT]
set -Eeuo pipefail
umask 022
[[ $# == 2 || $# == 3 ]] || { echo 'Usage: source-archive.sh VERSION OUTPUT_DIR [COMMIT]' >&2; exit 2; }
version=$1
[[ $version =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc[1-9][0-9]*)?$ ]] || { echo "Invalid version: $version" >&2; exit 2; }
root=$(cd "$(dirname "$0")/../.." && pwd -P)
commit=$(git -C "$root" rev-parse --verify "${3:-HEAD}^{commit}")
output=$(realpath -m -- "$2")
name="kwispr-$version"

committed=$(git -C "$root" show "$commit:VERSION" 2>/dev/null) || { echo 'VERSION is missing at the selected commit' >&2; exit 2; }
# Stable releases must package the exact committed version; candidates (-rcN)
# may be cut from any revision.
if [[ $version != *-rc* && $committed != "$version" ]]; then
  echo "VERSION at $commit is '$committed', not '$version'" >&2
  exit 2
fi

mkdir -p -- "$output"
[[ ! -e $output/$name.tar.gz && ! -e $output/SOURCE.json ]] || { echo 'Source archive already exists; refusing overwrite.' >&2; exit 2; }
# git archive takes mtimes from the commit; gzip -n drops the timestamp, so
# the archive is reproducible for a given commit and git version.
(set -o noclobber; git -C "$root" archive --format=tar --prefix="$name/" "$commit" | gzip -n -9 > "$output/$name.tar.gz")
sha=$(sha256sum "$output/$name.tar.gz" | cut -d' ' -f1)
printf '{"version": "%s", "commit": "%s", "source": "%s", "source_sha256": "%s"}\n' \
  "$version" "$commit" "$name.tar.gz" "$sha" > "$output/SOURCE.json"
printf 'Archived %s at %s\n' "$name" "$commit"
