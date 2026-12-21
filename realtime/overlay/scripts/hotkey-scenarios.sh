#!/usr/bin/env bash
# hotkey-scenarios.sh kglobalaccel|portal LOG: drive an already bound app with injected keys.
set -euo pipefail
dir=$(cd "$(dirname "$0")" && pwd)
source "$dir/keys.sh"
step() { echo "--- $*"; }
p() { sleep "${1:-0.4}"; }
step "1 single key F19 held 2 s"
down F19; p 2; up F19; p
step "2 bug 484525: while F19 is held, tap F18, then Shift, then Ctrl"
down F19; p
down F18; p 0.2; up F18; p
down LShift; p 0.2; up LShift; p
down LCtrl; p 0.2; up LCtrl; p
up F19; p
step "3 another key already held when F19 goes down, then released first"
down F18; p 0.2; down F19; p; up F18; p; up F19; p
step "4 combo Ctrl+Shift+F19, F18 tapped while held, F19 released first"
down LCtrl; down LShift; down F19; p; down F18; p 0.2; up F18; p; up F19; p; up LShift; up LCtrl; p
step "5 combo, modifiers released before F19"
down LCtrl; down LShift; down F19; p; up LShift; p; up LCtrl; p; up F19; p
step "6 modifier alone (right Ctrl) held 1.5 s"
down RCtrl; p 1.5; up RCtrl; p
step "7 Shift held before F19: not the same shortcut"
down LShift; down F19; p; up F19; up LShift; p
