#!/usr/bin/env bash
# Drives the tray over D-Bus the way Plasma does: activate, menu toggle, menu quit.
set -euo pipefail
bin=${BIN:-$HOME/.cache/kwispr-rt-gpui/target/release/kwispr-overlay-spike}
log=${1:-/dev/stderr}
"$bin" >"$log" 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true' EXIT
sleep 1.5
items=$(busctl --user get-property org.kde.StatusNotifierWatcher /StatusNotifierWatcher org.kde.StatusNotifierWatcher RegisteredStatusNotifierItems)
name=$(grep -o "org.kde.StatusNotifierItem-$pid-[0-9]*" <<<"$items" | head -1)
echo "watcher lists: $name"
busctl --user call "$name" /MenuBar com.canonical.dbusmenu GetLayout iias 0 -- -1 1 label
item() { busctl --user call "$name" /StatusNotifierItem org.kde.StatusNotifierItem Activate ii 0 0; }
click() { busctl --user call "$name" /MenuBar com.canonical.dbusmenu Event isvu "$1" clicked s "" 0; }
for round in 1 2 3; do
    item; sleep 0.8; item; sleep 0.4
    click 1; sleep 0.8; click 1; sleep 0.4
done
click 2
wait "$pid"
trap - EXIT
echo "app exited after menu quit: $?"
