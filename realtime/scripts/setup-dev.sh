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

if [[ -n $model ]]; then
    echo "checking the model in $model"
    (cd "$model" && sha256sum --check --quiet --strict <<<"${model_sums#$'\n'}")
fi

"$dir/build-in-podman.sh" build --release --locked
# Separately, so that the app itself is built without the native libraries.
"$dir/build-in-podman.sh" build --release --locked -p speech-core --features transcribe-cpp --bin kwispr-engine

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
tgz=${ORT_TGZ:-}
if [[ -z $tgz ]]; then
    tgz=$tmp/$ort.tgz
    curl -fL --retry 3 -o "$tgz" "$ort_url"
fi
echo "$ort_sha256  $tgz" | sha256sum --check --quiet --strict
tar -xzf "$tgz" -C "$tmp" "$ort/lib/libonnxruntime.so.1.32.0"

mkdir -p "$dest/bin" "$dest/lib/engine" "$dest/model"
install -m 755 "$cache/target/release/kwispr-engine" "$dest/bin/kwispr-engine"
# Libraries of an earlier version must not stay behind: all of them are loaded as a set.
rm -f "$dest"/lib/engine/*.so*
install -m 644 "$cache/target/release/engine-lib/"* "$dest/lib/engine/"
install -m 755 "$cache/target/release/kwispr-live" "$dest/bin/kwispr-live"
install -m 644 "$tmp/$ort/lib/libonnxruntime.so.1.32.0" "$dest/lib/"
ln -sfn libonnxruntime.so.1.32.0 "$dest/lib/libonnxruntime.so"
if [[ -n $model ]]; then
    while read -r _ name; do
        [[ -n ${name:-} ]] || continue
        # MODEL_DIR may be the installed model itself.
        [[ $model/$name -ef $dest/model/$name ]] || install -m 644 "$model/$name" "$dest/model/$name"
    done <<<"$model_sums"
fi

assets=$dir/live-dictation/assets
share=${XDG_DATA_HOME:-$HOME/.local/share}
install -m 644 "$assets/fonts/OFL.txt" "$dest/OFL-golos-text.txt"
# The list of ordinary words the terms are checked against requires attribution.
install -m 644 "$dir/text-cleanup/src/terms/common-words.NOTICE" "$dest/NOTICE-common-words.txt"
install -Dm 644 "$assets/kwispr-live.svg" "$share/icons/hicolor/scalable/apps/kwispr-live.svg"
entry=$(<"$assets/org.kwispr.Live.desktop")
mkdir -p "$share/applications"
printf '%s\n' "${entry//@BIN@/"$dest/bin/kwispr-live"}" >"$share/applications/org.kwispr.Live.desktop"
# The menu notices by itself; this only makes it immediate.
if command -v kbuildsycoca6 >/dev/null; then kbuildsycoca6 >/dev/null 2>&1 || true; fi
# A running panel may remember that there was no such icon.
dbus-send --session --type=signal /KIconLoader org.kde.KIconLoader.iconChanged int32:0 2>/dev/null || true

echo "installed; start \"Kwispr Live\" from the menu or run $dest/bin/kwispr-live"
