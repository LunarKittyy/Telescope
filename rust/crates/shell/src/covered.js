// Runs inside KWin (kwin.rs loads it): tells Telescope when nobody can see any of its windows, and when somebody can again, and
// whether another program is full screen. It also keeps a window that opens too big for the screen out from under the panel.
const pid = @PID@;
let said = false;
let saidFull = null;

function here(w) {
    const now = workspace.currentDesktopForScreen ? workspace.currentDesktopForScreen(w.output) : workspace.currentDesktop;
    return !w.minimized && (w.desktops.length === 0 || w.desktops.includes(now));
}

function inside(a, b) {
    return a.x >= b.x && a.y >= b.y && a.x + a.width <= b.x + b.width && a.y + a.height <= b.y + b.height;
}

// KWin doesn't say whether a window can be seen through, so an overlay is told from a game by what it isn't: in the taskbar, and ever used
const used = new Set();

function covers(o) {
    return o.fullScreen && !o.deleted && o.pid !== pid && here(o) && o.opacity === 1 && o.normalWindow && !o.skipTaskbar && !o.keepAbove && used.has(String(o.internalId));
}

function hidden(w, stack) {
    return !here(w) || stack.slice(stack.indexOf(w) + 1).some(o => covers(o) && inside(w.frameGeometry, o.frameGeometry));
}

function look() {
    const stack = workspace.stackingOrder;
    const ours = stack.filter(w => w.pid === pid && w.managed && !w.deleted);
    const unseen = ours.length > 0 && ours.every(w => hidden(w, stack));
    if (unseen !== said) {
        said = unseen;
        callDBus("@BUS@", "/", "org.telescope.Sight", "Unseen", unseen);
    }
    const full = stack.some(o => o.fullScreen && !o.deleted && o.pid !== pid && here(o) && o.normalWindow);
    if (full !== saidFull) {
        saidFull = full;
        callDBus("@BUS@", "/", "org.telescope.Sight", "FullScreen", full);
    }
}

function use(w) {
    if (w) {
        used.add(String(w.internalId));
    }
    look();
}

function follow(w) {
    for (const change of [w.fullScreenChanged, w.minimizedChanged, w.desktopsChanged, w.outputChanged, w.opacityChanged, w.keepAboveChanged, w.skipTaskbarChanged]) {
        change.connect(look);
    }
    if (w.pid === pid) {
        w.frameGeometryChanged.connect(look);
    }
}

// On Wayland only KWin knows the room its panels leave. Slint asks for a window's full size even after KWin said it's too much
// ("Slint asks for more than the compositor gave" in docs/development/upstream-bugs.md)
function fit(w) {
    if (w.deleted || w.pid !== pid || !w.managed || !(w.normalWindow || w.dialog) || w.fullScreen || w.maximizeMode || w.move || w.resize) {
        return;
    }
    const f = w.frameGeometry, room = workspace.clientArea(KWin.PlacementArea, w);
    const width = Math.min(f.width, room.width), height = Math.min(f.height, room.height);
    if (width < f.width || height < f.height) {
        w.frameGeometry = {
            x: Math.max(room.x, Math.min(f.x, room.x + room.width - width)),
            y: Math.max(room.y, Math.min(f.y, room.y + room.height - height)),
            width, height,
        };
    }
}

// Telescope settles its own size just after a window opens, sooner or later depending on the computer
function opened(w) {
    const again = () => fit(w);
    const settled = new QTimer();
    settled.singleShot = true;
    settled.interval = 2000;
    settled.timeout.connect(() => { if (!w.deleted) { w.frameGeometryChanged.disconnect(again); } });
    w.frameGeometryChanged.connect(again);
    settled.start();
    fit(w);
}

// Nobody is there to unload this after a crash, so it goes by itself
const leave = new QTimer();
leave.singleShot = true;
leave.interval = 3000;
leave.timeout.connect(() => callDBus("org.freedesktop.DBus", "/", "org.freedesktop.DBus", "NameHasOwner", "@BUS@", there => {
    if (!there) {
        callDBus("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "unloadScript", "@NAME@");
    }
}));

workspace.stackingOrder.forEach(follow);
workspace.stackingOrder.filter(w => w.pid === pid).forEach(opened);
workspace.windowAdded.connect(w => { follow(w); look(); if (w.pid === pid) { opened(w); } });
workspace.windowRemoved.connect(w => { used.delete(String(w.internalId)); look(); if (w.pid === pid) { leave.start(); } });
workspace.windowActivated.connect(use);
workspace.currentDesktopChanged.connect(look);
use(workspace.activeWindow);
