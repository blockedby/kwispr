// KWin script: logs which window is active and how the overlay surface appears.
// Window classes only, never captions.
function name(w) { return w ? w.resourceClass + "#" + w.pid : "none"; }
function log(text) { print("KWSPIKE " + text); }
function describe(w) {
    const g = w.frameGeometry;
    return name(w) + " geometry=" + [g.x, g.y, g.width, g.height].map(Math.round).join(",")
        + " layer=" + w.layer + " active=" + w.active + " wantsInput=" + w.wantsInput;
}
log("start active=" + name(workspace.activeWindow));
workspace.windowActivated.connect(w => log("activated " + name(w)));
workspace.windowAdded.connect(w => log("added " + describe(w)));
workspace.windowRemoved.connect(w => log("removed " + name(w)));
const timer = new QTimer();
timer.interval = 500;
timer.timeout.connect(() => log("active=" + name(workspace.activeWindow)
    + workspace.windowList()
        .filter(w => w.resourceClass.indexOf("kwispr") >= 0 || w.resourceClass.indexOf("Overlay") >= 0)
        .map(w => " | " + describe(w)).join("")));
timer.start();
