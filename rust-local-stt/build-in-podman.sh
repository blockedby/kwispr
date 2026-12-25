#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="${KWISPR_LOCAL_STT_BUILDER_IMAGE:-kwispr-local-stt-builder}"

# shellcheck source=../scripts/podman-network.sh
source "$ROOT_DIR/scripts/podman-network.sh"
kwispr_podman_network_args

podman build "${podman_network_args[@]}" -t "$IMAGE" -f "$ROOT_DIR/rust-local-stt/Containerfile" "$ROOT_DIR/rust-local-stt"
podman run "${podman_network_args[@]}" --rm \
  -v "$ROOT_DIR:/work:Z" \
  -w /work/rust-local-stt \
  -e CARGO_BUILD_JOBS -e CMAKE_BUILD_PARALLEL_LEVEL \
  "$IMAGE"
