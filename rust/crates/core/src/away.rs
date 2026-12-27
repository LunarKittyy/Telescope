//! Settings on a server that doesn't answer when Telescope starts. Each call to such a server can wait 21 s on Windows, so it's asked once, on a
//! thread. Without an answer this run keeps everything in an empty folder on this computer: nothing waits, and nothing can be saved over what is
//! on the server. The same thread notices when the server is back, and a restart then has the real settings.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::Duration;

/// How long a start with a window waits for the server. A home server whose disks sleep often needs 5 to 8 s for its first answer.
pub const WINDOW_WAITS: Duration = Duration::from_secs(8);
/// The same for a start in the tray, where nobody is looking and the network may only just be coming up.
pub const TRAY_WAITS: Duration = Duration::from_secs(20);
/// The pause between two questions.
const ASK_EVERY: Duration = Duration::from_millis(500);

/// This run's settings are on a server that didn't answer when it started.
#[derive(Clone, Debug)]
pub struct Away {
    /// The settings folder on the server.
    pub folder: PathBuf,
    back: Arc<AtomicBool>,
}

impl Away {
    pub fn new(folder: impl Into<PathBuf>) -> Away {
        Away { folder: folder.into(), back: Arc::default() }
    }

    /// Whether the server has answered since.
    pub fn is_back(&self) -> bool {
        self.back.load(Ordering::SeqCst)
    }

    #[doc(hidden)]
    pub fn come_back(&self) {
        self.back.store(true, Ordering::SeqCst);
    }
}

static AWAY: OnceLock<Away> = OnceLock::new();

/// Set when this run keeps its settings on this computer because their server is away.
pub fn now() -> Option<&'static Away> {
    AWAY.get()
}

/// The folder this run uses in place of the one on the server.
pub fn stand_in() -> Option<PathBuf> {
    now().map(|_| std::env::temp_dir().join("Telescope-away"))
}

/// Asks the settings' server, if they are on one, and goes on without it when it doesn't answer in time. Called before anything reads a setting.
pub fn step_aside(within: Duration) {
    let real = crate::config::config_path();
    if now().is_some() {
        return;
    }
    let Some(on_server) = server_path(&real, &is_remote) else { return };
    let away = Away::new(real.parent().unwrap_or(&real));
    if !answers(&away, move || is_there(&on_server), within, ASK_EVERY) {
        log::warn!("The settings in {} are on a server that doesn't answer; starting without them", away.folder.display());
        let _ = AWAY.set(away);
    }
}

/// Empties the stand-in folder, which an earlier start without its server may have used.
pub fn start_empty() {
    if let Some(folder) = stand_in() {
        if let Err(e) = fs::remove_dir_all(&folder).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) {
            log::warn!("Couldn't empty {}: {e}", folder.display());
        }
    }
}

/// Asks on a thread until the answer is yes. False when none came in time, and the thread then goes on asking for `away`.
fn answers(away: &Away, there: impl Fn() -> bool + Send + 'static, within: Duration, every: Duration) -> bool {
    let (tell, told) = mpsc::channel();
    let noticed = away.clone();
    let asking = std::thread::Builder::new().name("settings-server".into()).spawn(move || {
        while !there() {
            std::thread::sleep(every);
        }
        noticed.come_back();
        let _ = tell.send(());
    });
    // Without a thread to ask on, the start goes on as if the server were there
    asking.is_err() || told.recv_timeout(within).is_ok()
}

/// Whether the server gives any answer about the path or a folder above it, "you may not" included.
fn is_there(path: &Path) -> bool {
    path.ancestors().any(|p| fs::metadata(p).map_or_else(|e| e.kind() == io::ErrorKind::PermissionDenied, |_| true))
}

/// The path with its links followed, if it leads to a server. Links are read one by one and only up to the server, so nothing here waits for it.
fn server_path(path: &Path, is_remote: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let mut path = path.to_path_buf();
    // As many links as Linux follows
    for _ in 0..40 {
        if is_remote(&path) {
            return Some(path);
        }
        let mut above: Vec<&Path> = path.ancestors().collect();
        above.reverse();
        let (link, to) = above.into_iter().find_map(|p| Some((p, fs::read_link(p).ok()?)))?;
        let rest = path.strip_prefix(link).ok()?;
        let target = link.parent()?.join(to);
        path = if rest.as_os_str().is_empty() { target } else { target.join(rest) };
    }
    None
}

/// Whether the path itself names a server or a drive letter that stands for one. Windows knows this without asking the server.
#[cfg(windows)]
fn is_remote(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    const DRIVE_REMOTE: u32 = 4;
    let Some(Component::Prefix(prefix)) = path.components().next() else { return false };
    match prefix.kind() {
        Prefix::UNC(..) | Prefix::VerbatimUNC(..) => true,
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => crate::system::drive_type(&format!("{}:\\", char::from(letter))) == DRIVE_REMOTE,
        _ => false,
    }
}

/// Only Windows makes a start wait like this; a network home on Linux or macOS is waited for as before.
#[cfg(not(windows))]
fn is_remote(_path: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::scratch_dir;
    use std::time::Instant;

    #[test]
    fn a_server_that_answers_in_time_is_used() {
        let away = Away::new("srv");
        assert!(answers(&away, || true, Duration::from_secs(20), Duration::ZERO));
    }

    #[test]
    fn a_server_that_doesnt_answer_is_given_up_on_and_noticed_when_its_back() {
        let away = Away::new("srv");
        let (back, waits) = mpsc::channel::<()>();
        // One call that hangs, then one that fails at once, then an answer
        let asked = std::cell::Cell::new(0);
        let there = move || {
            asked.set(asked.get() + 1);
            if asked.get() == 1 { let _ = waits.recv(); }
            asked.get() == 3
        };
        assert!(!answers(&away, there, Duration::from_millis(50), Duration::ZERO));
        assert!(!away.is_back());
        drop(back);
        let until = Instant::now() + Duration::from_secs(20);
        while !away.is_back() {
            assert!(Instant::now() < until, "it never noticed the server is back");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_folder_that_isnt_there_yet_still_shows_the_server_is() {
        let dir = scratch_dir("away");
        assert!(is_there(&dir.join("Telescope").join("telescope_config.json")));
        assert!(!is_there(Path::new("no-such-server/share")));
    }

    #[cfg(unix)]
    #[test]
    fn links_are_followed_up_to_the_server_and_no_further() {
        use std::os::unix::fs::symlink;
        let dir = scratch_dir("away-links");
        // The server is a path nothing is at, so anything asked beyond it would show
        let server = PathBuf::from("/no-such-server");
        let remote = |p: &Path| p.starts_with("/no-such-server");
        symlink(server.join("home"), dir.join("second")).unwrap();
        symlink("second", dir.join("first")).unwrap();
        assert_eq!(server_path(&dir.join("first/Telescope/c.json"), &remote), Some(server.join("home/Telescope/c.json")));
        symlink(server.join("c.json"), dir.join("c.json")).unwrap();
        assert_eq!(server_path(&dir.join("c.json"), &remote), Some(server.join("c.json")), "the file itself can be the link");
        assert_eq!(server_path(&dir.join("plain/c.json"), &remote), None);
        symlink("round", dir.join("round")).unwrap();
        assert_eq!(server_path(&dir.join("round/c.json"), &remote), None, "a link to itself ends too");
    }

    #[test]
    fn a_disk_in_the_computer_isnt_a_server() {
        assert_eq!(server_path(&scratch_dir("away").join("c.json"), &is_remote), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_share_is_a_server_by_its_name_alone() {
        for path in [r"\\no-such-server\share\c.json", r"\\?\UNC\no-such-server\share\c.json"] {
            assert_eq!(server_path(Path::new(path), &is_remote), Some(PathBuf::from(path)));
        }
    }
}
