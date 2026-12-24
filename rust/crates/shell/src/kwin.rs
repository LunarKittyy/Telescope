//! Whether anyone can see Telescope's windows on KDE Plasma, so the preview isn't drawn behind a game. Wayland tells a program nothing
//! about that, but KWin runs small scripts for whoever asks on the session bus, and a script sees every window. covered.js, which this
//! loads, says when all of ours are out of sight. Without KWin nothing is ever said and every window counts as seen, as it always did.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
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

/// Gives KWin the script, which takes itself out again once this program is gone.
fn load(conn: &Connection, folder: &Path) -> zbus::Result<()> {
    let name = format!("telescope-sight-{}", std::process::id());
    let ours = conn.unique_name().map(|n| n.to_string()).unwrap_or_default();
    let text = SCRIPT.replace("@PID@", &std::process::id().to_string()).replace("@BUS@", &ours).replace("@NAME@", &name);
    let path = folder.join(format!("{name}.js"));
    std::fs::write(&path, text).map_err(|e| zbus::Error::Failure(e.to_string()))?;
    let loaded = (|| {
        let id: i32 = conn.call_method(Some(KWIN), "/Scripting", Some("org.kde.kwin.Scripting"), "loadScript", &(path.to_string_lossy().as_ref(), name.as_str()))?.body().deserialize()?;
        // The answer comes once KWin has read the file
        conn.call_method(Some(KWIN), format!("/Scripting/Script{id}"), Some("org.kde.kwin.Script"), "run", &()).map(|_| ())
    })();
    let _ = std::fs::remove_file(&path);
    loaded
}
