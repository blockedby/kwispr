#!/usr/bin/env bash
set -euo pipefail

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$script_dir/../.." && pwd)
image=${KWISPR_KDE_DEV_IMAGE:-kwispr-kde-dev}

engine=podman
if [[ ${KWISPR_KDE_PREBUILT_DOCKER:-0} == 1 ]]; then
  engine=docker
else
  podman build -t "$image" -f "$repo_root/kde-whisper/Containerfile" "$repo_root"
fi

"$engine" run --rm \
  -e QT_QPA_PLATFORM="${QT_QPA_PLATFORM:-offscreen}" \
  -v "$repo_root":/work:Z \
  -w /work \
  "$image" \
  bash -lc 'cmake -S kde-whisper -B kde-whisper/build -G Ninja -DBUILD_TESTING=ON && cmake --build kde-whisper/build && ctest --test-dir kde-whisper/build --output-on-failure "$@"' \
  bash "$@"
