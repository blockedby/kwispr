# shellcheck shell=bash
# Building and per-user installing of Kwispr Live, shared by install.sh and
# setup-dev.sh. Sourced; the callers run with `set -e`. SOURCE is the repository.

LIVE_ORT=onnxruntime-linux-x64-1.32.0
LIVE_ORT_URL=https://github.com/microsoft/onnxruntime/releases/download/v1.32.0/$LIVE_ORT.tgz
# The same pin as packaging/arch/PKGBUILD.in; tests/test_release_workflow.py compares them.
LIVE_ORT_SHA256=bb169b7e374731730d2ae406fb39de7be4b315f413a9132efe896261c31bb503

live_cache() {
  printf '%s\n' "${KWISPR_GPUI_CACHE:-$HOME/.cache/kwispr-rt-gpui}"
}

# Where live_build leaves the programs.
live_release_dir() { # BACKEND
  if [[ $1 == host ]]; then
    printf '%s\n' "$(live_cache)/realtime/release"
  else
    printf '%s\n' "$(live_cache)/target/release"
  fi
}

live_build() { # SOURCE BACKEND(podman|host)
  if [[ $2 == host ]]; then
    bash "$1/packaging/arch/live.sh" build "$1" "$(live_cache)"
  else
    "$1/realtime/build-in-podman.sh" build --release --locked
    # Separately, so that the app itself is built without the native libraries.
    "$1/realtime/build-in-podman.sh" build --release --locked -p speech-core --features transcribe-cpp --bin kwispr-engine
  fi
}

# Puts the verified ONNX Runtime library into DIR.
# ORT_TGZ=/path/to/onnxruntime-linux-x64-1.32.0.tgz skips the download.
live_fetch_onnxruntime() { # DIR
  local tgz=${ORT_TGZ:-}
  if [[ -z $tgz ]]; then
    tgz=$1/$LIVE_ORT.tgz
    curl -fL --retry 3 --retry-all-errors -sS -o "$tgz" "$LIVE_ORT_URL"
  fi
  echo "$LIVE_ORT_SHA256  $tgz" | sha256sum --check --quiet --strict
  tar -xzf "$tgz" -C "$1" "$LIVE_ORT/lib/libonnxruntime.so.1.32.0"
  mv "$1/$LIVE_ORT/lib/libonnxruntime.so.1.32.0" "$1/"
}

# Succeeds if a process runs the app installed in DEST, replaced or not.
live_running() { # DEST
  local exe path program
  program=$(realpath -m -- "$1/bin/kwispr-live")
  for exe in /proc/[0-9]*/exe; do
    path=$(readlink "$exe" 2>/dev/null) || continue
    [[ ${path% (deleted)} != "$program" ]] || return 0
  done
  return 1
}

# Replaces the programs in DEST and writes the menu entry and icon under SHARE.
# A running app starts bin/kwispr-engine with lib/engine whenever it loads a
# model, so the new files are written aside and renamed into place: it never
# sees half a set. The set it replaces is kept together in previous/. Models,
# the cuda component and everything else in DEST are left alone.
live_place() { # SOURCE RELEASE_DIR ONNXRUNTIME_LIBRARY DEST SHARE
  local source=$1 release=$2 onnx=$3 dest=$4 share=$5 assets entry
  [[ -x $release/kwispr-live && -x $release/kwispr-engine && -f $release/engine-lib/libtranscribe.so.0.6 && -f $onnx ]] || {
    echo "Kwispr Live build output is incomplete in $release" >&2
    return 1
  }
  mkdir -p "$dest/bin" "$dest/lib" "$dest/model"
  rm -rf "${dest:?}/lib/engine.new"
  mkdir "$dest/lib/engine.new"
  install -m 644 "$release/engine-lib/"* "$dest/lib/engine.new/"
  install -m 755 "$release/kwispr-engine" "$dest/bin/kwispr-engine.new"
  install -m 755 "$release/kwispr-live" "$dest/bin/kwispr-live.new"
  install -m 644 "$onnx" "$dest/lib/libonnxruntime.so.1.32.0.new"
  if [[ -x $dest/bin/kwispr-live && -x $dest/bin/kwispr-engine && -d $dest/lib/engine ]] &&
    ! { cmp -s "$dest/bin/kwispr-live" "$dest/bin/kwispr-live.new" &&
      cmp -s "$dest/bin/kwispr-engine" "$dest/bin/kwispr-engine.new"; }; then
    rm -rf "${dest:?}/previous"
    mkdir -p "$dest/previous/bin" "$dest/previous/lib"
    cp -a "$dest/bin/kwispr-live" "$dest/bin/kwispr-engine" "$dest/previous/bin/"
    cp -a "$dest/lib/engine" "$dest/previous/lib/"
    find "$dest/lib" -maxdepth 1 -name 'libonnxruntime.so*' ! -name '*.new' -exec cp -a {} "$dest/previous/lib/" \;
  fi
  rm -rf "${dest:?}/lib/engine.old"
  [[ ! -d $dest/lib/engine ]] || mv "$dest/lib/engine" "$dest/lib/engine.old"
  mv "$dest/lib/engine.new" "$dest/lib/engine"
  mv "$dest/lib/libonnxruntime.so.1.32.0.new" "$dest/lib/libonnxruntime.so.1.32.0"
  ln -sfn libonnxruntime.so.1.32.0 "$dest/lib/libonnxruntime.so"
  mv "$dest/bin/kwispr-engine.new" "$dest/bin/kwispr-engine"
  mv "$dest/bin/kwispr-live.new" "$dest/bin/kwispr-live"
  rm -rf "${dest:?}/lib/engine.old"

  assets=$source/realtime/live-dictation/assets
  install -m 644 "$assets/fonts/OFL.txt" "$dest/OFL-golos-text.txt"
  # The list of ordinary words the terms are checked against requires attribution.
  install -m 644 "$source/realtime/text-cleanup/src/terms/common-words.NOTICE" "$dest/NOTICE-common-words.txt"
  install -Dm 644 "$assets/kwispr-live.svg" "$share/icons/hicolor/scalable/apps/kwispr-live.svg"
  entry=$(<"$assets/org.kwispr.Live.desktop")
  mkdir -p "$share/applications"
  printf '%s\n' "${entry//@BIN@/"$dest/bin/kwispr-live"}" >"$share/applications/org.kwispr.Live.desktop"
  # The menu notices by itself; this only makes it immediate.
  if command -v kbuildsycoca6 >/dev/null; then kbuildsycoca6 >/dev/null 2>&1 || true; fi
  # A running panel may remember that there was no such icon.
  dbus-send --session --type=signal /KIconLoader org.kde.KIconLoader.iconChanged int32:0 2>/dev/null || true
}
