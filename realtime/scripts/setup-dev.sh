#!/usr/bin/env bash
# Installs live dictation for this user: the binary, the GGUF engine with its
# libraries, the ONNX Runtime CPU library and, if given, the GigaAM-v4 model
# under ~/.local/share/kwispr-live, plus the menu entry and its icon under
# ~/.local/share. No unit and no autostart: that is a switch in the settings
# window. Without MODEL_DIR the model is downloaded from the settings window.
#
#   scripts/setup-dev.sh [MODEL_DIR]
#
# ORT_TGZ=/path/to/onnxruntime-linux-x64-1.32.0.tgz skips the download.
set -euo pipefail

if [[ $# -gt 1 || ${1:-} == -* ]]; then
    sed -n '2,/^set /{/^#/s/^# \{0,1\}//p}' "$0" >&2
    exit 2
fi
model=
[[ $# -eq 0 ]] || model=$(realpath -e -- "$1")
dir=$(cd "$(dirname "$0")/.." && pwd)
dest=$HOME/.local/share/kwispr-live
# shellcheck source=live-lib.sh
source "$dir/scripts/live-lib.sh"

model_sums='
9275213b5135aee3a15c667f0744513285f7771ada16b9c79f3ee45e8f3552fd  gigaam-mobile.bin
d37b53d9a9f79b5ef1f05c8e42819e910ff4aea95a954e21a8c07dc295bce0d3  rnnt_dynamic_e2e_decoder.onnx
e9b0f5c91177cc880df1123a7138934b8bae28c9941b044dcaa46d55ff8a6393  rnnt_dynamic_e2e_joint.onnx
67903ea5bc505758cd96fca9e810170fa476d8e3d7de8c3bb61364998accf3bf  rnnt_dynamic_stream_frontend.onnx
edbf6dea84cdf5fc769026db8ea2ed9cdb095c30b06d9543576d8e7b28596d30  rnnt_dynamic_stream_step.onnx
'

if [[ -n $model ]]; then
    echo "checking the model in $model"
    (cd "$model" && sha256sum --check --quiet --strict <<<"${model_sums#$'\n'}")
fi

source_root=$(dirname "$dir")
live_build "$source_root" podman

tmp=$(mktemp -d)
trap 'rm -rf "${tmp:?}"' EXIT
live_fetch_onnxruntime "$tmp"
live_place "$source_root" "$(live_release_dir podman)" "$tmp/libonnxruntime.so.1.32.0" \
    "$dest" "${XDG_DATA_HOME:-$HOME/.local/share}"

if [[ -n $model ]]; then
    while read -r _ name; do
        [[ -n ${name:-} ]] || continue
        # MODEL_DIR may be the installed model itself.
        [[ $model/$name -ef $dest/model/$name ]] || install -m 644 "$model/$name" "$dest/model/$name"
    done <<<"$model_sums"
fi

echo "installed; start \"Kwispr Live\" from the menu or run $dest/bin/kwispr-live"
