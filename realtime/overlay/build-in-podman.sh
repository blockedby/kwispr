#!/usr/bin/env bash
# Builds the spike in an Arch container; the binary runs on the host.
set -euo pipefail
dir=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=../../scripts/podman-network.sh
source "$dir/../../scripts/podman-network.sh"
kwispr_podman_network_args
cache=${KWISPR_GPUI_CACHE:-$HOME/.cache/kwispr-rt-gpui}
jobs=${JOBS:-8}
image=${IMAGE:-kwispr-rt-gpui-builder}
[ $# -gt 0 ] || set -- build --release
mkdir -p "$cache/cargo" "$cache/target"
podman image exists "$image" || podman build "${podman_network_args[@]}" -t "$image" -f "$dir/Containerfile" "$dir"
podman run "${podman_network_args[@]}" --rm \
    -v "$dir":/work:z -v "$cache/cargo":/cargo:z -v "$cache/target":/target:z \
    -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS="$jobs" \
    -w /work "$image" \
    cargo "$@"
echo "binary: $cache/target/release/kwispr-overlay-spike"
