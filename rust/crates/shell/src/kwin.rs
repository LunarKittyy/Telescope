//! Whether anyone can see Telescope's windows on KDE Plasma, so the preview isn't drawn behind a game. Wayland tells a program nothing
//! about that, but KWin runs small scripts for whoever asks on the session bus, and a script sees every window. covered.js, which this
//! loads, says when all of ours are out of sight and keeps them out from under the panel. Without KWin nothing is ever said and every window counts as seen, as it always did.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use zbus::blocking::{connection::Builder, fdo::DBusProxy, Connection};

const KWIN: &str = "org.kde.KWin";
const SCRIPT: &str = include_str!("covered.js");

static UNSEEN: AtomicBool = AtomicBool::new(false);

/// KWin says that nobody can see any of the windows.
pub(crate) fn unseen() -> bool {
    UNSEEN.load(Ordering::Relaxed)
}

static FULL_SCREEN: Mutex<Option<bool>> = Mutex::new(None);

/// Whether another program is full screen on a desktop that's showing. None without a KWin to say it.
pub(crate) fn full_screen() -> Option<bool> {
    *FULL_SCREEN.lock().unwrap_or_else(|e| e.into_inner())
}

fn note_full_screen(full: Option<bool>) {
    *FULL_SCREEN.lock().unwrap_or_else(|e| e.into_inner()) = full;
}

/// What the script calls.
struct Sight;

#[zbus::interface(name = "org.telescope.Sight")]
impl Sight {
    fn unseen(&self, unseen: bool) {
        note(unseen);
    }

    fn full_screen(&self, full: bool) {
        note_full_screen(Some(full));
    }
}

fn note(unseen: bool) {
    if UNSEEN.swap(unseen, Ordering::Relaxed) != unseen {
        crate::input::visibility_changed();
    }
}

/// Asks KWin from a thread of its own, now and whenever it starts again.
pub(crate) fn watch() {
    let run = || {
        if let Err(e) = listen() {
            log::debug!("KWin doesn't say when the window is out of sight: {e}");
        }
        note(false);
        note_full_screen(None);
    };
    if let Err(e) = std::thread::Builder::new().name("kwin".into()).spawn(run) {
        log::debug!("KWin isn't asked about the window: {e}");
    }
}

fn listen() -> zbus::Result<()> {
    // The script goes to KWin as a file. In a folder others can write to, someone could have put a link in its place
    let folder = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|f| f.is_absolute());
    let folder = folder.ok_or_else(|| zbus::Error::Failure("XDG_RUNTIME_DIR isn't set".into()))?;
    let conn = Builder::session()?.serve_at("/", Sight)?.build()?;
    let bus = DBusProxy::new(&conn)?;
    let changes = bus.receive_name_owner_changed_with_args(&[(0, KWIN)])?;
    if bus.name_has_owner(KWIN.try_into()?)? {
        load(&conn, &folder)?;
    }
    for change in changes {
        note(false);
        note_full_screen(None);
        if change.args()?.new_owner.is_some() {
            load(&conn, &folder)?;
        }
    }
    Ok(())
}

/// Waits until the script runs, which it says by telling about full screen first thing.
fn wait_for_word(within: Duration) {
    let end = Instant::now() + within;
    while full_screen().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Gives KWin the script, which takes itself out again once this program is gone.
fn load(conn: &Connection, folder: &Path) -> zbus::Result<()> {
    let name = format!("telescope-sight-{}", std::process::id());
    let ours = conn.unique_name().map(|n| n.to_string()).unwrap_or_default();
    let text = SCRIPT.replace("@PID@", &std::process::id().to_string()).replace("@BUS@", &ours).replace("@NAME@", &name);
    let path = folder.join(format!("{name}.js"));
    std::fs::write(&path, text).map_err(|e| zbus::Error::Failure(e.to_string()))?;
    let loaded = (|| -> zbus::Result<()> {
        conn.call_method(Some(KWIN), "/Scripting", Some("org.kde.kwin.Scripting"), "loadScript", &(path.to_string_lossy().as_ref(), name.as_str()))?;
        // Runs every script that waits. The number loadScript gives is another script's too once one before it is gone, and its own run would go to that one
        conn.call_method(Some(KWIN), "/Scripting", Some("org.kde.kwin.Scripting"), "start", &())?;
        // KWin reads the file in its own time
        wait_for_word(Duration::from_secs(5));
        Ok(())
    })();
    let _ = std::fs::remove_file(&path);
    loaded
}

#[cfg(test)]
mod tests {
    use super::*;

    /// covered.js in node, with a stand-in for KWin: a 1152x720 screen with 46 taken by the panel. Gives every window's frame once it settled.
    fn frames_after(windows: &str) -> Option<String> {
        const KWIN: &str = r#"
            const signal = () => { const to = []; return { connect: f => to.push(f), disconnect: f => to.splice(to.indexOf(f), 1), emit: (...a) => to.forEach(f => f(...a)) }; };
            const timers = [];
            class QTimer { constructor() { this.timeout = signal(); } start() { timers.push(this); } }
            const KWin = { PlacementArea: 0 }, callDBus = () => {};
            const window_ = given => { const w = { pid: 7, managed: true, normalWindow: true, maximizeMode: 0, desktops: [], opacity: 1, ...given };
                for (const s of ["fullScreen", "minimized", "desktops", "output", "opacity", "keepAbove", "skipTaskbar", "frameGeometry"]) { w[s + "Changed"] = signal(); } return w; };
            const workspace = { stackingOrder: WINDOWS.map(window_), clientArea: () => ({ x: 0, y: 0, width: 1152, height: 674 }), activeWindow: null };
            for (const s of ["windowAdded", "windowRemoved", "windowActivated", "currentDesktopChanged"]) { workspace[s] = signal(); }
        "#;
        // The app's own late resize, then one by hand once the window has settled
        let after = "const [first] = workspace.stackingOrder, grow = height => { first.frameGeometry = { ...first.frameGeometry, height }; first.frameGeometryChanged.emit(); };
            grow(748); const late = first.frameGeometry.height; timers.splice(0).forEach(t => t.timeout.emit()); grow(700); console.log(late, workspace.stackingOrder.map(w => { const f = w.frameGeometry; return [f.x, f.y, f.width, f.height].join(); }).join(' '));";
        let script = KWIN.replace("WINDOWS", windows) + &SCRIPT.replace("@PID@", "7") + after;
        let out = std::process::Command::new("node").args(["-e", &script]).output().ok()?;
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        Some(String::from_utf8(out.stdout).unwrap().trim().to_string())
    }

    #[test]
    fn a_window_that_opens_bigger_than_the_room_is_cut_to_it_and_others_are_left_alone() {
        let windows = "[{ frameGeometry: { x: 114, y: 90, width: 1152, height: 748 } }, { frameGeometry: { x: 10, y: 20, width: 640, height: 400 } },
                        { pid: 8, frameGeometry: { x: 0, y: 0, width: 1152, height: 748 } }, { maximizeMode: 3, frameGeometry: { x: 0, y: 0, width: 1152, height: 700 } }]";
        // GitHub's machines have node, a developer's may not
        if let Some(frames) = frames_after(windows) {
            assert_eq!(frames, "674 0,0,1152,700 10,20,640,400 0,0,1152,748 0,0,1152,700");
        }
    }
}
