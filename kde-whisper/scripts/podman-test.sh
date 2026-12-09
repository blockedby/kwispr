#!/usr/bin/env bash
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$script_dir/../.." && pwd)
image=${KWISPR_KDE_DEV_IMAGE:-kwispr-kde-dev}

setup=()
if [[ ${KWISPR_KDE_EPHEMERAL:-0} == 1 ]]; then
  image=docker.io/library/archlinux:latest
  setup=(bash -ec 'bash kde-whisper/scripts/install-dev-deps.sh && exec "$@"' bash)
else
  podman build -t "$image" -f "$repo_root/kde-whisper/Containerfile" "$repo_root"
fi

podman run --rm \
  -e QT_QPA_PLATFORM="${QT_QPA_PLATFORM:-offscreen}" \
  -v "$repo_root":/work:Z \
  -w /work \
  "$image" "${setup[@]}" \
  bash -lc 'cmake -S kde-whisper -B kde-whisper/build -G Ninja -DBUILD_TESTING=ON && cmake --build kde-whisper/build && ctest --test-dir kde-whisper/build --output-on-failure "$@"' \
  bash "$@"
