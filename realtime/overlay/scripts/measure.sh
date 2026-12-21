#!/usr/bin/env bash
# measure.sh OUT_DIR [ENV=VALUE...]: show the overlay for ~15 s, crop a screenshot of the
# panel only, and sample CPU/RAM/VRAM hidden, feeding, static and hidden again.
# EXTRA="--throttle" passes extra app arguments.
set -euo pipefail
out=$1
shift
mkdir -p "$out"
bin=${BIN:-$HOME/.cache/kwispr-rt-gpui/target/release/kwispr-overlay-spike}
full=$XDG_RUNTIME_DIR/kwispr-spike-full.png
env RUST_LOG=info "$@" "$bin" --no-tray ${EXTRA:-} >"$out/app.log" 2>&1 &
pid=$!
trap 'rm -f "$full"; kill "$pid" 2>/dev/null || true' EXIT

ticks() { awk '{sub(/.*\) /,""); print $12 + $13}' "/proc/$pid/stat"; }
memory() {
    awk '/^(Rss|Pss|Private_Dirty):/ {printf "%s%.0fMiB ", $1, $2 / 1024}' "/proc/$pid/smaps_rollup"
    printf 'nvidia-vram=%s ' "$(nvidia-smi -q -d PIDS | awk -v p="$pid" '/Process ID/ {mine = $4 == p} mine && /Used GPU Memory/ {print $5 $6}')"
    # amdgpu reports per client; the same client can be open on several descriptors.
    cat /proc/$pid/fdinfo/* 2>/dev/null | awk '
        /^drm-driver:/ {driver = $2} /^drm-client-id:/ {id = $2}
        /^drm-total-vram:/ && driver == "amdgpu" {v[id] = $2} /^drm-total-gtt:/ && driver == "amdgpu" {g[id] = $2}
        END {for (i in v) vs += v[i]; for (i in g) gs += g[i]; printf "amd-vram=%.0fMiB amd-gtt=%.0fMiB", vs / 1024, gs / 1024}'
    echo
}
sample() {
    local a b
    a=$(ticks); sleep "${2:-6}"; b=$(ticks)
    echo "$1: cpu=$(awk -v d=$((b - a)) -v s="${2:-6}" 'BEGIN {printf "%.1f", d / s}')% $(memory)" | tee -a "$out/usage.txt"
}

: >"$out/usage.txt"
sleep 2
sample hidden-before-first-show
"$bin" ctl show
sleep 1
sample feeding 8
"$bin" ctl stats
"$bin" ctl pause
sleep 1
sample shown-static
spectacle -b -n -f -o "$full"
sleep 1
"$bin" ctl hide
sleep 1
# Surface position (KWin: bottom-right of the work area) plus the panel inside it, in pixels.
read -r x y w h scale < <(sed -n 's/.* panel x=\([0-9.]*\) y=\([0-9.]*\) w=\([0-9.]*\) h=\([0-9.]*\) scale=\([0-9.]*\)/\1 \2 \3 \4 \5/p' "$out/app.log" | tail -1)
crop=$(awk -v x="$x" -v y="$y" -v w="$w" -v h="$h" -v s="$scale" -v sx="${SURFACE_X:-1550}" -v sy="${SURFACE_Y:-948}" \
    'BEGIN {printf "%dx%d+%d+%d", w * s, h * s, (sx + x) * s, (sy + y) * s}')
magick "$full" -crop "$crop" +repage "$out/panel.png"
rm -f "$full"
echo "crop $crop"
sample hidden-after
"$bin" ctl show
sleep 1
"$bin" ctl hide
"$bin" ctl quit
wait "$pid"
trap - EXIT
