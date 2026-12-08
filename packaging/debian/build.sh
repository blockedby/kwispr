#!/usr/bin/env bash
# Build kwispr_<version>-1_amd64.deb from an extracted source archive.
#   packaging/debian/build.sh SEMVER OUTPUT_DIR
# Run from the source root inside the Debian 13 builder image.
set -Eeuo pipefail
umask 022
[[ $# == 2 && $1 =~ ^[0-9]+\.[0-9]+\.[0-9]+(-rc[1-9][0-9]*)?$ ]] || { echo 'Usage: build.sh SEMVER OUTPUT_DIR' >&2; exit 2; }
semver=$1
debver="${semver/-rc/\~rc}-1"
output=$(realpath -m -- "$2")
source_dir=$(pwd -P)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT

bash packaging/common/build.sh build "$source_dir" "$work/build"
root="$work/root"
bash packaging/common/build.sh install "$source_dir" "$work/build" "$root" "$semver" deb

install -d "$root/usr/share/doc/kwispr"
cp "$root/usr/share/licenses/kwispr/LICENSE" "$root/usr/share/doc/kwispr/copyright"

# Library dependencies are computed from the binaries we actually ship, so the
# Qt/KF6/Vulkan sonames cannot drift from the declared Depends.
mkdir -p "$work/shlibs/debian"
printf 'Source: kwispr\n\nPackage: kwispr\nArchitecture: amd64\n' > "$work/shlibs/debian/control"
(
  cd "$work/shlibs"
  dpkg-shlibdeps --ignore-missing-info -O \
    -l"$root/usr/lib/kwispr/local-stt" \
    "$root/usr/lib/kwispr/kde-whisper" \
    "$root/usr/lib/kwispr/local-stt/kwispr-local-stt" \
    "$root"/usr/lib/kwispr/local-stt/lib*.so*
) > "$work/shlibs.out"
shlibs=$(sed -n 's/^shlibs:Depends=//p' "$work/shlibs.out")
[[ -n $shlibs ]] || { echo 'dpkg-shlibdeps produced no dependencies' >&2; exit 1; }

# Runtime commands used by kwispr.sh and the Python helpers (libvulkan1 and the
# Qt/KF6 libraries come from dpkg-shlibdeps above).
depends="$shlibs, bash, python3, ffmpeg, curl, jq, wl-clipboard, libnotify-bin, pulseaudio-utils"
installed_size=$(du -sk --apparent-size "$root" | cut -f1)

install -d "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CONTROL
Package: kwispr
Version: $debver
Architecture: amd64
Maintainer: Kwispr maintainers <https://github.com/blockedby/kwispr>
Installed-Size: $installed_size
Depends: $depends
Recommends: pipewire-pulse, mesa-vulkan-drivers
Suggests: ydotool
Section: sound
Priority: optional
Homepage: https://github.com/blockedby/kwispr
Description: Voice dictation for Linux, Wayland and KDE
 Kwispr records speech with a global shortcut, transcribes it with a cloud
 or local speech-to-text backend and pastes the result. This package
 contains the KDE tray and settings app, the kwispr CLI and the local
 Vulkan/CPU speech-to-text runtime (models are downloaded per user).
CONTROL
(cd "$root" && find . -path ./DEBIAN -prune -o -type f -printf '%P\0' | sort -z | xargs -0 md5sum) > "$root/DEBIAN/md5sums"

mkdir -p "$output"
dpkg-deb --root-owner-group -Zxz --build "$root" "$output/kwispr_${debver}_amd64.deb"
dpkg-deb --info "$output/kwispr_${debver}_amd64.deb"
