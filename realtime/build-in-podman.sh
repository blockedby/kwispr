#!/usr/bin/env bash
# Runs cargo for the workspace in an Arch container; the binary runs on the host.
# Without arguments: a release build.
set -euo pipefail
dir=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=../scripts/podman-network.sh
source "$dir/../scripts/podman-network.sh"
kwispr_podman_network_args
cache=${KWISPR_GPUI_CACHE:-$HOME/.cache/kwispr-rt-gpui}
jobs=${JOBS:-10}
image=${IMAGE:-kwispr-rt-gpui-builder}
[ $# -gt 0 ] || set -- build --release --locked
mkdir -p "$cache/cargo" "$cache/target"
podman image exists "$image" || podman build "${podman_network_args[@]}" -t "$image" -f "$dir/Containerfile" "$dir"
# The workspace path-depends on ../rust-local-stt/vendor, so the repository is mounted.
podman run "${podman_network_args[@]}" --rm \
    -v "$(dirname "$dir")":/repo:ro -v "$dir":/repo/realtime:z -v "$cache/cargo":/cargo:z -v "$cache/target":/target:z \
    -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS="$jobs" \
    -e CMAKE_BUILD_PARALLEL_LEVEL="$jobs" -w /repo/realtime "$image" \
    cargo "$@"
