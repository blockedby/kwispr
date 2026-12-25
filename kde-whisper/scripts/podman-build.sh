#!/usr/bin/env bash
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$script_dir/../.." && pwd)
image=${KWISPR_KDE_DEV_IMAGE:-kwispr-kde-dev}

# shellcheck source=../../scripts/podman-network.sh
source "$repo_root/scripts/podman-network.sh"
kwispr_podman_network_args

podman build "${podman_network_args[@]}" -t "$image" -f "$repo_root/kde-whisper/Containerfile" "$repo_root"

podman run "${podman_network_args[@]}" --rm \
  -v "$repo_root":/work:Z \
  -w /work \
  -e CMAKE_BUILD_PARALLEL_LEVEL \
  "$image" \
  bash -lc 'cmake -S kde-whisper -B kde-whisper/build -G Ninja -DBUILD_TESTING=OFF && cmake --build kde-whisper/build'
