#!/usr/bin/env bash
# Creates the KGlobalAccel entries that accepting the portal dialog would create,
# so the portal route can be tested without a click. Undo: ... unregister portal single combo
set -euo pipefail
add() { # id, Qt key code
    local action=(4 org.kwispr.OverlaySpike "$1" "Kwispr overlay spike" "Kwispr overlay spike: $1")
    local call=(busctl --user call org.kde.kglobalaccel /kglobalaccel org.kde.KGlobalAccel)
    "${call[@]}" doRegister as "${action[@]}" >/dev/null
    "${call[@]}" setShortcutKeys 'asa(ai)u' "${action[@]}" 1 4 "$2" 0 0 0 6 >/dev/null
}
add single $((0x01000042))  # F19
add combo $((0x07000042))   # Ctrl+Shift+F19 (Ctrl 0x04000000, Shift 0x02000000, F19 0x01000042)
