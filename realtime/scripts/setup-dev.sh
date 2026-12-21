#!/usr/bin/env bash
# Installs the live dictation runtime under ~/.local/share/kwispr-live: the
# binary, the ONNX Runtime CPU library and the model. No autostart, no unit,
# no desktop file.
#
#   scripts/setup-dev.sh MODEL_DIR
#
# ORT_TGZ=/path/to/onnxruntime-linux-x64-1.32.0.tgz skips the download.
set -euo pipefail

if [[ $# -ne 1 || $1 == -* ]]; then
    sed -n '2,/^set /{/^#/s/^# \{0,1\}//p}' "$0" >&2
    exit 2
fi
model=$(realpath -e -- "$1")
dir=$(cd "$(dirname "$0")/.." && pwd)
cache=${KWISPR_GPUI_CACHE:-$HOME/.cache/kwispr-rt-gpui}
dest=$HOME/.local/share/kwispr-live

ort=onnxruntime-linux-x64-1.32.0
ort_url=https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/$ort.tgz
ort_sha256=bb169b7e374731730d2ae406fb39de7be4b315f413a9132efe896261c31bb503

model_sums='
9275213b5135aee3a15c667f0744513285f7771ada16b9c79f3ee45e8f3552fd  gigaam-mobile.bin
d37b53d9a9f79b5ef1f05c8e42819e910ff4aea95a954e21a8c07dc295bce0d3  rnnt_dynamic_e2e_decoder.onnx
e9b0f5c91177cc880df1123a7138934b8bae28c9941b044dcaa46d55ff8a6393  rnnt_dynamic_e2e_joint.onnx
67903ea5bc505758cd96fca9e810170fa476d8e3d7de8c3bb61364998accf3bf  rnnt_dynamic_stream_frontend.onnx
edbf6dea84cdf5fc769026db8ea2ed9cdb095c30b06d9543576d8e7b28596d30  rnnt_dynamic_stream_step.onnx
'

echo "checking the model in $model"
(cd "$model" && sha256sum --check --quiet --strict <<<"${model_sums#$'\n'}")

"$dir/build-in-podman.sh"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
tgz=${ORT_TGZ:-}
if [[ -z $tgz ]]; then
    tgz=$tmp/$ort.tgz
    curl -fL --retry 3 -o "$tgz" "$ort_url"
fi
echo "$ort_sha256  $tgz" | sha256sum --check --quiet --strict
tar -xzf "$tgz" -C "$tmp" "$ort/lib/libonnxruntime.so.1.32.0"

mkdir -p "$dest/bin" "$dest/lib" "$dest/model"
install -m 755 "$cache/target/release/kwispr-live" "$dest/bin/kwispr-live"
install -m 644 "$tmp/$ort/lib/libonnxruntime.so.1.32.0" "$dest/lib/"
ln -sfn libonnxruntime.so.1.32.0 "$dest/lib/libonnxruntime.so"
while read -r _ name; do
    [[ -n ${name:-} ]] || continue
    install -m 644 "$model/$name" "$dest/model/$name"
done <<<"$model_sums"

echo "installed; start with: $dest/bin/kwispr-live"
