#!/usr/bin/env bash
# focus-watch.sh SECONDS COMMAND... : run COMMAND while KWin logs the active window.
set -euo pipefail
dir=$(cd "$(dirname "$0")" && pwd)
name=kwispr-spike-focus
unload() { qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.unloadScript "$name" >/dev/null; }
since=$(date '+%Y-%m-%d %H:%M:%S')
trap unload EXIT
qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.loadScript "$dir/focus-watch.js" "$name" >/dev/null
qdbus6 org.kde.KWin /Scripting org.kde.kwin.Scripting.start
sleep 1
"$@"
sleep 1
unload
trap - EXIT
journalctl --user --since "$since" -o short-precise --no-pager | grep -o '[0-9:.]* .*KWSPIKE.*' | sed -E 's/ .*KWSPIKE//'
