#!/usr/bin/env bash
# Build and validate one native package from a clean checkout. Does not publish.
#   native-packages.sh arch|debian VERSION NEW_OUTPUT_DIR
#
# Builds inside a disposable builder container, then installs the package into
# a fresh distro container (so build dependencies cannot hide missing runtime
# dependencies), runs packaging/installed-test.py, reinstalls and removes it.
#
# Environment:
#   KWISPR_CONTAINER_ENGINE   docker or podman (default: docker if usable, else podman)
#   KWISPR_CONTAINER_NETWORK  optional --network value for builds and containers,
#                             e.g. "host" behind a localhost-only HTTP proxy
#   KWISPR_PACKAGE_IMAGE      override the builder image tag
set -Eeuo pipefail
[[ $# == 3 && $1 =~ ^(arch|debian)$ && $2 =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc[1-9][0-9]*)?$ ]] || {
  echo 'Usage: native-packages.sh arch|debian VERSION NEW_OUTPUT_DIR' >&2; exit 2;
}
distro=$1
version=$2
root=$(cd "$(dirname "$0")/../.." && pwd -P)
output=$(realpath -m -- "$3")
if [[ $distro == arch ]]; then
  pkgver=${version/-rc/rc}
  package="kwispr-$pkgver-1-x86_64.pkg.tar.zst"
  runtime_image=docker.io/library/archlinux:latest
else
  package="kwispr_${version/-rc/\~rc}-1_amd64.deb"
  runtime_image=docker.io/library/debian:trixie
fi

# Package provenance must describe exactly the committed revision.
[[ -z $(git -C "$root" status --porcelain --untracked-files=normal) ]] || {
  echo 'Commit source changes before building packages.' >&2; exit 2;
}
[[ ! -e $output ]] || { echo 'Output already exists' >&2; exit 2; }

engine=${KWISPR_CONTAINER_ENGINE:-}
if [[ -z $engine ]]; then
  if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then engine=docker; else engine=podman; fi
fi
network=()
[[ -z ${KWISPR_CONTAINER_NETWORK:-} ]] || network=(--network "$KWISPR_CONTAINER_NETWORK")
image=${KWISPR_PACKAGE_IMAGE:-kwispr-package-$distro}

work=$(mktemp -d)
name="kwispr-package-$distro-${UID}-$$"
cleanup() { "$engine" rm -f "$name" "$name-runtime" >/dev/null 2>&1 || true; rm -rf -- "$work"; }
trap cleanup EXIT INT TERM

bash "$root/scripts/release/source-archive.sh" "$version" "$work/source"
source_sha=$(sha256sum "$work/source/kwispr-$version.tar.gz" | cut -d' ' -f1)

"$engine" build "${network[@]}" -t "$image" -f "$root/packaging/$distro/Containerfile" "$root/packaging/$distro"
"$engine" run -d "${network[@]}" --name "$name" "$image" sleep infinity >/dev/null
"$engine" exec "$name" mkdir -p /input /artifacts
"$engine" cp "$work/source/kwispr-$version.tar.gz" "$name:/input/"

if [[ $distro == arch ]]; then
  sed -e "s/@PKGVER@/$pkgver/g" -e "s/@SOURCE_VERSION@/$version/g" \
      -e "s/@SOURCE_NAME@/kwispr-$version.tar.gz/g" -e "s/@SOURCE_SHA256@/$source_sha/g" \
      "$root/packaging/arch/PKGBUILD.in" > "$work/PKGBUILD"
  "$engine" cp "$work/PKGBUILD" "$name:/input/PKGBUILD"
  "$engine" exec "$name" bash -c 'set -Eeuo pipefail
    cp /input/PKGBUILD /input/*.tar.gz /work/
    chown -R builder:builder /work
    runuser -u builder -- bash -c "cd /work && makepkg --noconfirm --nodeps"
    cp /work/*.pkg.tar.zst /artifacts/'
else
  "$engine" exec "$name" bash -c 'set -Eeuo pipefail
    mkdir -p /work/source
    tar -xzf /input/*.tar.gz -C /work/source --strip-components=1
    cd /work/source
    bash packaging/debian/build.sh "$1" /artifacts' _ "$version"
fi

mkdir -p "$work/package"
"$engine" cp "$name:/artifacts/." "$work/package/"
[[ -f $work/package/$package ]] || { echo "Expected $package; got: $(ls "$work/package")" >&2; exit 1; }
[[ $(find "$work/package" -type f | wc -l) == 1 ]] || { echo 'Builder produced unexpected extra artifacts' >&2; exit 1; }

# Fresh runtime container: only the package's declared dependencies are installed.
"$engine" run -d "${network[@]}" --name "$name-runtime" "$runtime_image" sleep infinity >/dev/null
"$engine" exec "$name-runtime" mkdir -p /tmp/kwispr-test
"$engine" cp "$work/package/$package" "$name-runtime:/tmp/kwispr-test/$package"
"$engine" cp "$root/packaging/installed-test.py" "$name-runtime:/tmp/kwispr-test/installed-test.py"
if [[ $distro == arch ]]; then
  "$engine" exec "$name-runtime" bash -c 'set -Eeuo pipefail
    pacman -Syu --noconfirm --disable-download-timeout
    pacman -U --noconfirm --disable-download-timeout "/tmp/kwispr-test/$1"
    useradd --create-home tester
    python /tmp/kwispr-test/installed-test.py "$2" pacman
    pacman -U --noconfirm --disable-download-timeout "/tmp/kwispr-test/$1"
    pacman -R --noconfirm kwispr
    test ! -e /usr/share/kwispr && test ! -e /usr/lib/kwispr && test ! -e /usr/bin/kwispr' _ "$package" "$version"
else
  "$engine" exec -e DEBIAN_FRONTEND=noninteractive "$name-runtime" bash -c 'set -Eeuo pipefail
    apt-get update
    apt-get install -y --no-install-recommends "/tmp/kwispr-test/$1"
    useradd --create-home tester
    python3 /tmp/kwispr-test/installed-test.py "$2" deb
    apt-get install -y --reinstall --no-install-recommends "/tmp/kwispr-test/$1"
    apt-get purge -y kwispr
    test ! -e /usr/share/kwispr && test ! -e /usr/lib/kwispr && test ! -e /usr/bin/kwispr' _ "$package" "$version"
fi

mkdir -p "$output"
cp "$work/package/$package" "$output/"
cp "$work/source/SOURCE.json" "$work/source/kwispr-$version.tar.gz" "$output/"
"$engine" image inspect "$image" --format '{{.Id}}' > "$output/BUILDER.txt"
(cd "$output"; find . -maxdepth 1 -type f ! -name SHA256SUMS -printf '%P\0' | sort -z | xargs -0 sha256sum > SHA256SUMS)
printf 'Built and validated %s\n' "$package"
