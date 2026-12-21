#!/usr/bin/env bash
# Sourced helper: inject harmless keys through ydotool and never leave one held.
# Only modifiers and F13-F19 are offered; nothing here can type text.
export YDOTOOL_SOCKET=${YDOTOOL_SOCKET:-$XDG_RUNTIME_DIR/.ydotool_socket}
declare -A CODE=([LShift]=42 [LCtrl]=29 [RCtrl]=97 [F15]=185 [F18]=188 [F19]=189)
declare -A HELD=()
down() { HELD[$1]=1; echo "inject down $1 at $(date +%s.%3N)"; ydotool key "${CODE[$1]}:1"; }
up() { echo "inject up   $1 at $(date +%s.%3N)"; ydotool key "${CODE[$1]}:0"; unset "HELD[$1]"; }
release_all() { local k; for k in "${!HELD[@]}"; do up "$k"; done; }
trap release_all EXIT INT TERM
