#!/usr/bin/env bash
# Shared native-package build and staging for Arch (PKGBUILD) and Debian.
#
#   build.sh build   SOURCE_DIR BUILD_DIR
#   build.sh install SOURCE_DIR BUILD_DIR DESTDIR VERSION METHOD
#
# Builds the KDE tray (CMake) and the Rust local STT runtime, then stages a
# system-wide /usr layout. METHOD is "pacman" or "deb" and is recorded in
# /usr/share/kwispr/install.json for the self-update logic.
set -Eeuo pipefail
umask 022

usage() {
  echo 'Usage: build.sh build SOURCE BUILD | build.sh install SOURCE BUILD DESTDIR VERSION pacman|deb' >&2
  exit 2
}

[[ $# -ge 3 ]] || usage
command=$1
source_dir=$(realpath -- "$2")
build_dir=$(realpath -m -- "$3")

build() {
  cmake -S "$source_dir/kde-whisper" -B "$build_dir/kde" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX=/usr \
    -DCMAKE_INSTALL_LIBDIR=lib \
    -DBUILD_TESTING=OFF
  cmake --build "$build_dir/kde"
  CARGO_TARGET_DIR="$build_dir/rust" \
    cargo build --release --locked --manifest-path "$source_dir/rust-local-stt/Cargo.toml"
}

stage() {
  local destdir version method release
  destdir=$(realpath -m -- "$1")
  version=$2
  method=$3
  [[ $method == pacman || $method == deb ]] || usage
  [[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc[1-9][0-9]*)?$ ]] || { echo "Invalid version: $version" >&2; exit 2; }

  # Tray, launchers, kwispr.sh, Python helpers, sounds, catalog and metadata.
  DESTDIR="$destdir" cmake --install "$build_dir/kde" --prefix /usr

  # Rust local STT runtime with its shared transcribe/ggml modules. The binary
  # carries rpath $ORIGIN, so the modules must stay in the same directory.
  release="$build_dir/rust/release"
  install -d "$destdir/usr/lib/kwispr/local-stt"
  install -m 0755 "$release/kwispr-local-stt" "$destdir/usr/lib/kwispr/local-stt/kwispr-local-stt"
  shopt -s nullglob
  local libraries=("$release"/libtranscribe.so* "$release"/libggml*.so*)
  shopt -u nullglob
  ((${#libraries[@]} > 0)) || { echo 'transcribe/ggml runtime modules were not built' >&2; exit 1; }
  cp -a -- "${libraries[@]}" "$destdir/usr/lib/kwispr/local-stt/"
  chmod 0755 "$destdir/usr/lib/kwispr/local-stt/"*.so* 2>/dev/null || true
  install -m 0755 "$source_dir/packaging/common/start-local-stt" "$destdir/usr/lib/kwispr/start-local-stt"

  # User unit, shipped disabled. Users opt in with systemctl --user enable.
  install -Dm 0644 "$source_dir/packaging/common/kwispr-local-stt.service" \
    "$destdir/usr/lib/systemd/user/kwispr-local-stt.service"

  # Licenses: Kwispr plus the vendored transcribe.cpp / ggml sources.
  local licenses="$destdir/usr/share/licenses/kwispr"
  install -Dm 0644 "$source_dir/LICENSE" "$licenses/LICENSE"
  install -Dm 0644 "$source_dir/rust-local-stt/vendor/transcribe-cpp-0.4.0/LICENSE" "$licenses/transcribe-cpp.LICENSE"
  install -Dm 0644 "$source_dir/rust-local-stt/vendor/transcribe-cpp-sys-0.4.0/LICENSE" "$licenses/transcribe-cpp-sys.LICENSE"
  install -Dm 0644 "$source_dir/rust-local-stt/vendor/transcribe-cpp-sys-0.4.0/ggml/LICENSE" "$licenses/ggml.LICENSE"

  # Shared install contract (see docs/releases.md).
  install -d "$destdir/usr/share/kwispr"
  printf '{"version":"%s","method":"%s","prefix":"/usr"}\n' "$version" "$method" \
    > "$destdir/usr/share/kwispr/install.json"
  chmod 0644 "$destdir/usr/share/kwispr/install.json"

  # Never ship bytecode caches or build-time test leftovers.
  find "$destdir" -name '__pycache__' -prune -exec rm -rf {} +
}

case "$command" in
  build) [[ $# == 3 ]] || usage; build ;;
  install) [[ $# == 6 ]] || usage; stage "$4" "$5" "$6" ;;
  *) usage ;;
esac
