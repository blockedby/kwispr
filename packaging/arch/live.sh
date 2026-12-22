#!/usr/bin/env bash
# Build and staging of live dictation (realtime/), for the Arch package only: it
# needs KWin 6.4 and a newer Rust than Debian 13 and its builder have.
#
#   live.sh build   SOURCE_DIR BUILD_DIR
#   live.sh install SOURCE_DIR BUILD_DIR DESTDIR ONNXRUNTIME_DIR
#
# The layout under /usr/lib/kwispr/live is the one realtime/scripts/setup-dev.sh
# makes: the app finds the engine, its libraries and ONNX Runtime from bin/.
set -Eeuo pipefail
umask 022

usage() {
  echo 'Usage: live.sh build SOURCE BUILD | live.sh install SOURCE BUILD DESTDIR ONNXRUNTIME' >&2
  exit 2
}

[[ $# -ge 3 ]] || usage
command=$1
source_dir=$(realpath -- "$2")
build_dir=$(realpath -m -- "$3")
target="$build_dir/realtime"
manifest="$source_dir/realtime/Cargo.toml"

build() {
  CARGO_TARGET_DIR="$target" cargo build --release --locked --manifest-path "$manifest"
  # Separately, so that the app itself is built without the native libraries.
  CARGO_TARGET_DIR="$target" cargo build --release --locked --manifest-path "$manifest" \
    -p speech-core --features transcribe-cpp --bin kwispr-engine
}

# The unpacked directory of a crates.io dependency.
crate_dir() {
  cargo metadata --format-version 1 --locked --manifest-path "$manifest" \
      --filter-platform x86_64-unknown-linux-gnu \
      --features speech-core/transcribe-cpp |
    python3 -c 'import json, os, sys
found = [p for p in json.load(sys.stdin)["packages"] if p["name"] == sys.argv[1]]
assert len(found) == 1, found
print(os.path.dirname(found[0]["manifest_path"]))' "$1"
}

stage() {
  local destdir onnxruntime live release licenses assets crate sys entry
  destdir=$(realpath -m -- "$1")
  onnxruntime=$(realpath -e -- "$2")
  live="$destdir/usr/lib/kwispr/live"
  release="$target/release"

  install -Dm 0755 "$release/kwispr-live" "$live/bin/kwispr-live"
  install -m 0755 "$release/kwispr-engine" "$live/bin/kwispr-engine"
  # transcribe-cpp 0.6; the local STT server's 0.4 libraries stay in local-stt/.
  [[ -f $release/engine-lib/libtranscribe.so.0.6 ]] || { echo 'engine libraries were not built' >&2; exit 1; }
  install -d "$live/lib/engine" "$destdir/usr/bin"
  install -m 0755 "$release/engine-lib/"* "$live/lib/engine/"
  install -m 0755 "$onnxruntime/lib/libonnxruntime.so.1.32.0" "$live/lib/"
  ln -s libonnxruntime.so.1.32.0 "$live/lib/libonnxruntime.so"
  ln -s ../lib/kwispr/live/bin/kwispr-live "$destdir/usr/bin/kwispr-live"

  assets="$source_dir/realtime/live-dictation/assets"
  install -Dm 0644 "$assets/kwispr-live.svg" "$destdir/usr/share/icons/hicolor/scalable/apps/kwispr-live.svg"
  entry=$(<"$assets/org.kwispr.Live.desktop")
  install -d "$destdir/usr/share/applications"
  printf '%s\n' "${entry//@BIN@//usr/bin/kwispr-live}" > "$destdir/usr/share/applications/org.kwispr.Live.desktop"

  licenses="$destdir/usr/share/licenses/kwispr/live"
  install -Dm 0644 "$assets/fonts/OFL.txt" "$licenses/OFL-golos-text.txt"
  # The list of ordinary words the terms are checked against requires attribution.
  install -m 0644 "$source_dir/realtime/text-cleanup/src/terms/common-words.NOTICE" "$licenses/NOTICE-common-words.txt"
  install -m 0644 "$onnxruntime/LICENSE" "$licenses/onnxruntime.LICENSE"
  install -m 0644 "$onnxruntime/ThirdPartyNotices.txt" "$licenses/onnxruntime.ThirdPartyNotices.txt"
  crate=$(crate_dir transcribe-cpp)
  sys=$(crate_dir transcribe-cpp-sys)
  install -m 0644 "$crate/LICENSE" "$licenses/transcribe-cpp.LICENSE"
  install -m 0644 "$sys/LICENSE" "$licenses/transcribe-cpp-sys.LICENSE"
  install -m 0644 "$sys/THIRD-PARTY-LICENSES.md" "$licenses/transcribe-cpp-sys.THIRD-PARTY-LICENSES.md"
  install -m 0644 "$sys/ggml/LICENSE" "$licenses/ggml.LICENSE"
  install -m 0644 "$sys/src/third_party/miniz/LICENSE" "$licenses/miniz.LICENSE"
  install -m 0644 "$sys/src/third_party/silero_vad/LICENSE" "$licenses/silero-vad.LICENSE"
}

case "$command" in
  build) [[ $# == 3 ]] || usage; build ;;
  install) [[ $# == 5 ]] || usage; stage "$4" "$5" ;;
  *) usage ;;
esac
