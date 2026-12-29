//! The settings file, read and saved exactly as the Python app's config.py did, so updating keeps everyone's setup.

use crate::json::{self, Style};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

pub const CONFIG_VERSION: i64 = 3;
pub const CONFIG_FILENAME: &str = "telescope_config.json";
const APP_NAME: &str = "Telescope";

/// The dev profile's environment variable (dev_profile.ENV): its folder holds this copy's config and log.
pub const DEV_PROFILE_ENV: &str = "TELESCOPE_DEV_PROFILE";

/// The dev profile's folder, when one is set (dev_profile.folder()).
pub fn dev_profile() -> Option<PathBuf> {
    std::env::var_os(DEV_PROFILE_ENV).filter(|v| !v.is_empty()).map(PathBuf::from)
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_default()
}

/// Where config_path looks, so the Linux and the Windows rules can both be checked from either system.
pub struct PathEnv {
    pub windows: bool,
    pub dev_profile: Option<PathBuf>,
    pub appdata: Option<String>,
    pub xdg_config_home: Option<String>,
    pub home: PathBuf,
}

impl PathEnv {
    pub fn current() -> PathEnv {
        PathEnv {
            windows: cfg!(windows),
            dev_profile: dev_profile(),
            appdata: env_nonempty("APPDATA"),
            xdg_config_home: env_nonempty("XDG_CONFIG_HOME"),
            home: home(),
        }
    }

    /// The real app's settings folder, which a dev profile does not change: %APPDATA%\Telescope or $XDG_CONFIG_HOME/telescope.
    pub fn app_folder(&self) -> PathBuf {
        if self.windows {
            return self.appdata.clone().map(PathBuf::from).unwrap_or_else(|| self.home.clone()).join(APP_NAME);
        }
        self.xdg_config_home.clone().map(PathBuf::from).unwrap_or_else(|| self.home.join(".config")).join(APP_NAME.to_lowercase())
    }

    /// config_path: the dev profile's file, or the real app's.
    pub fn config_path(&self) -> PathBuf {
        self.dev_profile.clone().unwrap_or_else(|| self.app_folder()).join(CONFIG_FILENAME)
    }

    /// Where this app keeps its own settings while the rewrite is unfinished: next to the real folder, called telescope-rs.
    pub fn own_profile_folder(&self) -> PathBuf {
        self.app_folder().with_file_name("telescope-rs")
    }
}

/// Where the settings live (config_path): the dev profile's folder, %APPDATA%\Telescope, or $XDG_CONFIG_HOME/telescope.
/// While their server is away it's the folder that stands in for it (away.rs).
pub fn config_path() -> PathBuf {
    crate::away::stand_in().map_or_else(|| PathEnv::current().config_path(), |folder| folder.join(CONFIG_FILENAME))
}

/// What a fresh start saves (_empty).
pub fn empty() -> Value {
    json!({"version": CONFIG_VERSION, "selected_device": null, "plugin_configs": {}, "devices": {}})
}

/// One settings file. ConfigFile::default() is the app's own; tests and config-snapshot point one elsewhere.
#[derive(Clone, Debug)]
pub struct ConfigFile {
    path: PathBuf,
    /// The timestamp in a set-aside copy's name.
    clock: fn() -> String,
}

fn local_stamp() -> String {
    chrono::Local::now().format("%Y%m%dT%H%M%S").to_string()
}

impl Default for ConfigFile {
    fn default() -> Self {
        ConfigFile::at(config_path())
    }
}

/// The file's bytes. NotFound only where the drive or server it is on is there: one that is away for a moment would pass for a first start, whose defaults get saved once it's back.
fn read_if_there(path: &Path, there: &dyn Fn(&Path) -> bool) -> io::Result<Vec<u8>> {
    fs::read(path).map_err(|e| {
        let root = path.ancestors().last().filter(|root| !root.as_os_str().is_empty());
        let away = || root.is_some_and(|root| !there(root)) || path.ancestors().any(leads_nowhere);
        if e.kind() == io::ErrorKind::NotFound && away() {
            return io::Error::other(format!("the drive or server it is on isn't there: {e}"));
        }
        e
    })
}

/// A link to something that isn't there, like a folder on a drive that isn't mounted.
fn leads_nowhere(path: &Path) -> bool {
    path.is_symlink() && !path.exists()
}

/// The device a folder is on: another one after a drive was mounted over it. None when it isn't there, and on Windows, where a drive has its own letter.
fn device_of(folder: &Path) -> Option<u64> {
    #[cfg(unix)]
    return fs::metadata(folder).ok().map(|m| std::os::unix::fs::MetadataExt::dev(&m));
    #[cfg(not(unix))]
    return { let _ = folder; None };
}

/// The file as this app last read or wrote it, and the device its folder was on.
#[derive(Default)]
struct Seen {
    device: Option<u64>,
    bytes: Option<Vec<u8>>,
}

/// Per file: the last unreadable contents backed up (one copy is enough) and where the copy went, until it's asked for.
#[derive(Default)]
struct SetAside {
    last: Option<Vec<u8>>,
    notice: Option<ResetNotice>,
    /// The file was there but never read, so what the app holds is defaults and must not be saved over it.
    unread: bool,
    /// A reset wrote the file and the app is about to restart, so nothing saves over it.
    discarding: bool,
    /// Saves fail on purpose, so a test can see what the app does when the disk refuses.
    refusing: bool,
    /// Kept from the start's read on, only in the app that holds the settings.
    seen: Option<Seen>,
    /// On a server, on Windows: it can stop answering, so nothing waits for it long and changes made meanwhile are held.
    on_server: bool,
    /// What load_strict() last gave out, for finding what a held change changed. With saves aside also what was last written.
    given: Option<Value>,
    /// The settings with changes that aren't in the file yet.
    held: Option<Value>,
    /// The last look at the drive that got no answer in time.
    asking: Option<std::thread::JoinHandle<()>>,
    /// Saves are only held here and a thread of their own writes them (save_aside). It's told after the last one.
    told: Option<Arc<dyn Fn() + Send + Sync>>,
    /// That thread runs.
    writing: bool,
    /// Whether its last write worked, until it's asked for.
    ended: Option<bool>,
    /// Bytes for write_later().
    later: Option<Vec<u8>>,
    /// Each read and write of the drive takes this much longer, so a test can see who waits for it.
    slow: (Duration, Duration),
}

/// What a start with an unusable file has to say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResetNotice {
    /// Where the unusable file was copied, "" when it couldn't be.
    pub copy: String,
    /// The settings of the last start that could read them came back in its place.
    pub restored: bool,
}

/// How a read treats a file that stays unreadable: an error, an empty start, or an empty start that closes saving.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Strict,
    Lenient,
    Start,
}

/// Opens something only the drive itself can answer. Windows opens a file it had open lately from memory, with the server long gone, so
/// there it's a new file that goes when it's closed.
#[cfg(windows)]
fn ask_drive(path: &Path) -> io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".ask");
    let mut new = fs::OpenOptions::new();
    new.write(true).create(true).access_mode(GENERIC_WRITE | DELETE).custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
    new.open(path.with_file_name(name))
}

#[cfg(not(windows))]
fn ask_drive(path: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new().write(true).open(path)
}

/// Whether path is on a server, a mapped drive or a link to one included. Only asked on Windows, where a server that went away holds up each
/// call for up to a minute. A drive in the computer that has to spin up first is waited for, as is everything on Linux and macOS.
fn on_server(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let real = || path.ancestors().find_map(|p| fs::canonicalize(p).ok());
    // One where nothing can be looked up, down to the drive itself, isn't there now and may be a mapped one
    cfg!(windows) && real().is_none_or(|real| matches!(real.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..))))
}

/// now, with everything that differs between base and changed as changed has it.
fn carry_over(base: &Value, changed: &Value, now: &Value) -> Value {
    if now == base {
        return changed.clone();
    }
    let (Value::Object(b), Value::Object(c), Value::Object(n)) = (base, changed, now) else {
        return if changed == base { now.clone() } else { changed.clone() };
    };
    let mut out = n.clone();
    out.retain(|k, _| c.contains_key(k) || !b.contains_key(k));
    for (k, changed) in c.iter().filter(|(k, v)| b.get(*k) != Some(v)) {
        let value = match (b.get(k), n.get(k)) {
            (Some(base), Some(now)) => carry_over(base, changed, now),
            _ => changed.clone(),
        };
        out.insert(k.clone(), value);
    }
    Value::Object(out)
}

/// How long a server may take to answer before a save is put off.
const ANSWERS_WITHIN: Duration = Duration::from_secs(1);
/// How long the window waits for a read before it goes on with the settings it knows. What another program changed is then found by the write.
const READ_WITHIN: Duration = Duration::from_millis(200);

/// How long a crash waits for settings that are being written.
pub const LAST_WRITE_WITHIN: Duration = Duration::from_secs(5);

static SET_ASIDE: Mutex<Option<HashMap<PathBuf, SetAside>>> = Mutex::new(None);

fn with_set_aside<T>(path: &Path, f: impl FnOnce(&mut SetAside) -> T) -> T {
    let mut all = SET_ASIDE.lock().unwrap_or_else(|e| e.into_inner());
    f(all.get_or_insert_with(HashMap::new).entry(path.to_path_buf()).or_default())
}

/// Waits until no file is being written any more, for the end of the app, with one more try for a write_later() that failed. False when that takes longer than `within`. It never waits for
/// the lock, since a panic asks too.
pub fn settle_all(within: Duration) -> bool {
    let began = Instant::now();
    let mut again = true;
    let busy = || SET_ASIDE.try_lock().map_or(true, |all| all.iter().flat_map(HashMap::values).any(|s| s.writing));
    loop {
        while busy() {
            if began.elapsed() >= within {
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if !std::mem::take(&mut again) {
            return true;
        }
        let lost: Vec<PathBuf> = SET_ASIDE.try_lock().map_or_else(|_| Vec::new(), |all| all.iter().flat_map(HashMap::iter).filter(|(_, s)| s.later.is_some()).map(|(path, _)| path.clone()).collect());
        lost.iter().for_each(|path| ConfigFile::at(path).hand_over(|_| {}));
    }
}

fn stamp_version(cfg: &mut Value) {
    if let Value::Object(map) = cfg {
        map.insert("version".into(), CONFIG_VERSION.into());
    }
}

impl ConfigFile {
    pub fn at(path: impl Into<PathBuf>) -> ConfigFile {
        ConfigFile { path: path.into(), clock: local_stamp }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// load_config(): the settings, or a fresh start when the file is missing, unreadable or unusable (set aside first).
    pub fn load(&self) -> Value {
        if self.saves_aside() {
            return self.held().or_else(|| self.look(Mode::Lenient).ok()).unwrap_or_else(empty);
        }
        if !self.on_server() {
            return self.read(Mode::Lenient).unwrap_or_else(|_| empty());
        }
        let now = self.read_or_recall(Mode::Lenient).unwrap_or_else(|_| empty());
        with_set_aside(&self.path, |s| match (&s.given, &s.held) {
            (Some(given), Some(held)) => carry_over(given, held, &now),
            _ => now,
        })
    }

    /// From here on a save only hands the settings over and a thread of its own writes them, so a slow drive holds nobody up. Every load has
    /// them at once. `told` runs on that thread after the last write, and take_ended() says how it went.
    pub fn save_aside(&self, told: impl Fn() + Send + Sync + 'static) {
        with_set_aside(&self.path, |s| s.told = Some(Arc::new(told)));
    }

    pub fn saves_aside(&self) -> bool {
        with_set_aside(&self.path, |s| s.told.is_some())
    }

    fn held(&self) -> Option<Value> {
        with_set_aside(&self.path, |s| s.held.clone())
    }

    /// Whether the write that ended since the last call worked.
    pub fn take_ended(&self) -> Option<bool> {
        with_set_aside(&self.path, |s| s.ended.take())
    }

    /// Whether there are changes that aren't in the file yet, being written or not.
    pub fn is_behind(&self) -> bool {
        with_set_aside(&self.path, |s| s.writing || s.held.is_some())
    }

    /// Waits for the write that's under way. True when everything is in the file.
    pub fn settle(&self) -> bool {
        while with_set_aside(&self.path, |s| s.writing) {
            std::thread::sleep(Duration::from_millis(2));
        }
        !self.is_behind()
    }

    /// The file as it is, on a thread of its own. When that takes long, or a server doesn't answer, it's what the app knows.
    fn look(&self, mode: Mode) -> io::Result<Value> {
        let file = self.clone();
        let read = self.in_time(move |_| {
            file.notice_other_settings();
            if mode == Mode::Strict { file.check_read()? }
            file.read(mode)
        }, READ_WITHIN);
        let late = match read {
            Ok(Ok(cfg)) => return Ok(cfg),
            Ok(Err(e)) if self.is_unread() || !self.on_server() => return Err(e),
            Ok(Err(e)) | Err(e) => e,
        };
        with_set_aside(&self.path, |s| s.given.clone()).ok_or(late)
    }

    fn check_read(&self) -> io::Result<()> {
        if self.is_unread() { Err(io::Error::other("the settings file couldn't be read when Telescope started")) } else { Ok(()) }
    }

    fn on_server(&self) -> bool {
        with_set_aside(&self.path, |s| s.on_server)
    }

    /// read(), or what this app last read or wrote while the server doesn't answer.
    fn read_or_recall(&self, mode: Mode) -> io::Result<Value> {
        let bytes = match self.in_time(|path| read_if_there(path, &|root| root.exists()), ANSWERS_WITHIN) {
            Ok(Ok(bytes)) => Some(bytes),
            Ok(Err(e)) if e.kind() == io::ErrorKind::NotFound => None,
            _ => with_set_aside(&self.path, |s| s.seen.as_ref().and_then(|seen| seen.bytes.clone())),
        };
        self.read_with(mode, &|_| bytes.clone().ok_or_else(|| io::ErrorKind::NotFound.into()), &std::thread::sleep)
    }

    /// load() for the start, when what the app holds comes from this read: a file that can't be read then isn't saved over later.
    pub fn load_at_start(&self) -> Value {
        self.settle();
        with_set_aside(&self.path, |s| s.seen = Some(Seen::default()));
        let cfg = self.read(Mode::Start).unwrap_or_else(|_| empty());
        let on_server = on_server(&self.path);
        with_set_aside(&self.path, |s| {
            s.on_server = on_server;
            if s.told.is_some() {
                (s.given, s.held) = (Some(cfg.clone()), None);
            }
        });
        // A server that went away would hold up the start here
        if let (false, Some(folder), Some(name)) = (on_server, self.path.parent(), self.path.file_name()) {
            let unsaved = format!("{}.tmp-", name.to_string_lossy());
            crate::system::clear_unfinished(folder, |file| file.starts_with(&unsaved));
        }
        cfg
    }

    fn device(&self) -> Option<u64> {
        device_of(self.path.parent().unwrap_or(Path::new(".")))
    }

    fn note_seen(&self, bytes: Option<Vec<u8>>) {
        let device = self.device();
        with_set_aside(&self.path, |s| if let Some(seen) = &mut s.seen { *seen = Seen { device, bytes } });
    }

    /// A drive that came after the start brought settings this app never read, so what it holds must not be saved over them.
    fn notice_other_settings(&self) {
        let Some(device) = self.device() else { return };
        if with_set_aside(&self.path, |s| s.seen.as_ref().is_none_or(|seen| seen.device == Some(device))) {
            return;
        }
        let Ok(bytes) = fs::read(&self.path) else { return };
        with_set_aside(&self.path, |s| match &mut s.seen {
            // The same drive again under a new number
            Some(seen) if seen.bytes.as_ref() == Some(&bytes) => seen.device = Some(device),
            _ => s.unread = true,
        });
    }

    /// Whether the start couldn't read the file and nothing has since, so the app holds defaults.
    pub fn is_unread(&self) -> bool {
        with_set_aside(&self.path, |s| s.unread)
    }

    /// load_config(strict=True): an error when the file is there but can't be read, for callers about to save over it.
    /// While a server doesn't answer it's what the app knows, and a change saved on it is held until the server is back.
    pub fn load_strict(&self) -> io::Result<Value> {
        if self.saves_aside() {
            self.check_read()?;
            if let Some(held) = self.held() {
                return Ok(held);
            }
            let now = self.look(Mode::Strict)?;
            with_set_aside(&self.path, |s| s.given = Some(now.clone()));
            return Ok(now);
        }
        self.notice_other_settings();
        self.check_read()?;
        if !self.on_server() {
            return self.read(Mode::Strict);
        }
        let now = self.read_or_recall(Mode::Strict)?;
        Ok(with_set_aside(&self.path, |s| {
            if let (Some(given), Some(held)) = (&s.given, &s.held) {
                s.held = Some(carry_over(given, held, &now));
            }
            let cfg = s.held.clone().unwrap_or_else(|| now.clone());
            s.given = Some(now);
            cfg
        }))
    }

    /// After a start that couldn't read the file: None if it did read it, else the file read again, for the app to take in instead of
    /// saving its defaults over it. Saving is open again once this has read it.
    pub fn reread_after_unread_start(&self) -> Option<io::Result<Value>> {
        if !self.saves_aside() {
            self.notice_other_settings(); // else each read and write looks, on its own thread
        }
        if !with_set_aside(&self.path, |s| s.unread) {
            return None;
        }
        if let Err(e) = self.answers() {
            return Some(Err(e));
        }
        let read = self.read(Mode::Strict);
        if let Ok(cfg) = &read {
            self.note_seen(fs::read(&self.path).ok());
            with_set_aside(&self.path, |s| {
                s.unread = false;
                if s.told.is_some() {
                    // What was held came from the defaults
                    (s.given, s.held) = (Some(cfg.clone()), None);
                }
            });
        }
        Some(read)
    }

    /// An error when the settings are on a server that doesn't answer: each call would wait up to a minute, and saves come from the window's thread.
    fn answers(&self) -> io::Result<()> {
        if self.on_server() { self.answers_within(ANSWERS_WITHIN) } else { Ok(()) }
    }

    fn answers_within(&self, within: Duration) -> io::Result<()> {
        self.in_time(|path| ask_drive(&fs::canonicalize(path).unwrap_or_else(|_| path.into())), within).map(drop)
    }

    /// False while the settings are on a server that doesn't answer, for what else the app looks up beside them.
    pub fn drive_answers(&self) -> bool {
        self.answers().is_ok()
    }

    /// Whether changes couldn't be written, like while a server doesn't answer. Every load has them, and the next save that works writes them.
    pub fn holds_changes(&self) -> bool {
        with_set_aside(&self.path, |s| s.held.is_some() && !s.writing)
    }

    /// Gives a server that doesn't answer this long to do it, for the last save before quitting; pause waits, and is passed in for tests.
    pub fn wait_for_drive(&self, within: Duration, pause: &mut dyn FnMut(Duration)) {
        if !self.on_server() {
            return;
        }
        let waited = self.let_asking_end(within, pause);
        if let Err(e) = self.answers_within(within.saturating_sub(waited)) {
            log::error!("Gave up on saving the last changes to {} after {} s: {e}", self.path.display(), within.as_secs());
        }
    }

    /// Waits for the last look at the drive that got no answer in time, and says how long that took.
    fn let_asking_end(&self, within: Duration, pause: &mut dyn FnMut(Duration)) -> Duration {
        const STEP: Duration = Duration::from_millis(50);
        let mut waited = Duration::ZERO;
        while waited < within && with_set_aside(&self.path, |s| s.asking.as_ref().is_some_and(|asking| !asking.is_finished())) {
            pause(STEP);
            waited += STEP;
        }
        waited
    }

    /// Makes the settings look as if they were on a server that stopped answering until the sender is dropped, for tests.
    #[doc(hidden)]
    pub fn stop_answering(&self) -> mpsc::Sender<()> {
        with_set_aside(&self.path, |s| s.on_server = true);
        let (back, waits) = mpsc::channel::<()>();
        let _ = self.in_time(move |_| { let _ = waits.recv(); }, Duration::ZERO);
        back
    }

    /// Does `ask` on its own thread and gives up on it after `within`. Until that thread is through, every later call fails at once.
    fn in_time<T: Send + 'static>(&self, ask: impl FnOnce(&Path) -> T + Send + 'static, within: Duration) -> io::Result<T> {
        let late = || io::Error::new(io::ErrorKind::TimedOut, "the drive it is on doesn't answer");
        if with_set_aside(&self.path, |s| s.asking.as_ref().is_some_and(|asking| !asking.is_finished())) {
            return Err(late());
        }
        let (tell, told) = mpsc::channel();
        let path = self.path.clone();
        let asking = std::thread::Builder::new().name("settings-drive".into()).spawn(move || drop(tell.send(ask(&path))))?;
        told.recv_timeout(within).map_err(|_| {
            with_set_aside(&self.path, |s| s.asking = Some(asking));
            late()
        })
    }

    fn read(&self, mode: Mode) -> io::Result<Value> {
        std::thread::sleep(with_set_aside(&self.path, |s| s.slow.0));
        self.read_with(mode, &|path| read_if_there(path, &|root| root.exists()), &std::thread::sleep)
    }

    // The file read and the wait between tries are passed in so a test can make the file briefly locked
    fn read_with(&self, mode: Mode, read: &dyn Fn(&Path) -> io::Result<Vec<u8>>, sleep: &dyn Fn(Duration)) -> io::Result<Value> {
        let mut attempt = 0;
        let data = loop {
            match read(&self.path) {
                Ok(data) => {
                    if mode == Mode::Start {
                        self.note_seen(Some(data.clone()));
                    }
                    break data;
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    if mode == Mode::Start {
                        self.note_seen(None);
                    }
                    return Ok(empty());
                }
                // Often brief (a virus scanner or sync app holding the file); starting fresh would save over it later. Missing rights
                // on Linux don't pass by themselves, and a wait would hold up the window at every save
                Err(e) if attempt == 2 || (cfg!(unix) && e.kind() == io::ErrorKind::PermissionDenied) => {
                    if mode == Mode::Strict {
                        return Err(e);
                    }
                    // Only the start's read leaves the app holding defaults; any later one (the Plugins panel's) just sees an empty file
                    if mode == Mode::Start {
                        with_set_aside(&self.path, |s| s.unread = true);
                    }
                    log::error!("Failed to read config from {} - starting fresh: {e}", self.path.display());
                    return Ok(empty());
                }
                Err(_) => {
                    attempt += 1;
                    sleep(Duration::from_millis(200));
                }
            }
        };
        // Notepad saves a byte order mark
        let text = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data);
        let parsed = std::str::from_utf8(text).map_err(|e| e.to_string()).and_then(|t| json::loads(t).map_err(|e| e.to_string()));
        let raw = match parsed {
            Ok(raw) => raw,
            Err(e) => {
                log::error!("Config at {} is not valid JSON - backing up and starting fresh: {e}", self.path.display());
                return self.backed_up_or_held(mode, &data);
            }
        };
        let raw = upgrade_from_v2(raw);
        if !is_whole_config_valid(&raw) {
            log::warn!("Config at {} is missing, malformed, or an unsupported older version - backing up and starting fresh",
                       self.path.display());
            return self.backed_up_or_held(mode, &data);
        }
        if mode == Mode::Start {
            self.keep_good(&data);
        }
        let Value::Object(map) = raw else { unreachable!() };
        Ok(Value::Object(validate_sections(map)))
    }

    /// The copy of the settings as the last start that could read them found them.
    fn good_copy(&self) -> ConfigFile {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".good");
        ConfigFile { path: self.path.with_file_name(name), clock: self.clock }
    }

    fn keep_good(&self, data: &[u8]) {
        let good = self.good_copy();
        if fs::read(&good.path).is_ok_and(|kept| kept == data) {
            return;
        }
        if let Err(e) = good.write_atomically(data) {
            log::warn!("Couldn't keep a copy of the settings: {e}");
        }
    }

    /// What good_copy holds, if this app can use it.
    fn good_settings(&self) -> Option<Value> {
        let data = fs::read(self.good_copy().path).ok()?;
        let text = std::str::from_utf8(data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data)).ok()?;
        match json::loads(text).ok()? {
            Value::Object(map) if is_whole_config_valid(&Value::Object(map.clone())) => Some(Value::Object(validate_sections(map))),
            _ => None,
        }
    }

    /// save_config(): writes cfg atomically (version set to the current one), only this user able to read it.
    pub fn save(&self, cfg: &mut Value) -> bool {
        match self.try_save(cfg) {
            Ok(()) => true,
            Err(e) => {
                log::error!("Failed to save config to {}: {e}", self.path.display());
                false
            }
        }
    }

    /// save, with what went wrong for a caller that shows it. Changes held for a server count as saved (see holds_changes).
    pub fn try_save(&self, cfg: &mut Value) -> io::Result<()> {
        if with_set_aside(&self.path, |s| s.discarding) {
            // Counts as saved, so nothing retries or complains while the app shuts down
            log::info!("Not saving to {}: a reset is waiting for the restart", self.path.display());
            return Ok(());
        }
        stamp_version(cfg);
        if self.saves_aside() {
            self.hand_over(|s| s.held = Some(cfg.clone()));
            return Ok(());
        }
        self.check_refusing()?;
        if !self.on_server() || with_set_aside(&self.path, |s| s.given.is_none()) {
            return self.write(cfg);
        }
        // Held first and then written, so a server that goes away anywhere in between loses nothing
        with_set_aside(&self.path, |s| s.held = Some(cfg.clone()));
        if let Err(e) = self.answers().and_then(|_| self.load_strict()).and_then(|cfg| self.write(&cfg)) {
            log::warn!("Holding changes until {} can be written: {e}", self.path.display());
        }
        Ok(())
    }

    /// Waits until what was handed over is written, with one more try after a failed one.
    pub fn flush(&self) -> io::Result<()> {
        if self.saves_aside() && !self.settle() {
            self.hand_over(|_| {}); // the drive may have room again
            if !self.settle() {
                return Err(io::Error::other("the last changes couldn't be saved"));
            }
        }
        Ok(())
    }

    /// Saves cfg before it returns, for a reset. What waited is written first, or this fails with it.
    pub fn save_through(&self, cfg: &mut Value) -> io::Result<()> {
        if !self.saves_aside() {
            return self.try_save(cfg);
        }
        self.flush()?;
        self.check_refusing()?;
        stamp_version(cfg);
        self.write(cfg)?;
        with_set_aside(&self.path, |s| s.given = Some(cfg.clone()));
        Ok(())
    }

    fn check_refusing(&self) -> io::Result<()> {
        if with_set_aside(&self.path, |s| s.refusing) { Err(io::Error::other("saving is refused on purpose")) } else { Ok(()) }
    }

    /// Bytes for a file beside the settings, written on a thread of their own. Of several waiting ones the last is written.
    pub(crate) fn write_later(&self, bytes: Vec<u8>) {
        self.hand_over(|s| s.later = Some(bytes));
    }

    /// Puts something in for the writing thread, which is started unless it runs.
    fn hand_over(&self, put: impl FnOnce(&mut SetAside)) {
        with_set_aside(&self.path, |s| {
            put(s);
            if !std::mem::replace(&mut s.writing, true) {
                let file = self.clone();
                if let Err(e) = std::thread::Builder::new().name("settings-save".into()).spawn(move || file.write_waiting()) {
                    log::error!("Couldn't start saving to {}: {e}", self.path.display());
                    (s.writing, s.ended) = (false, Some(false));
                }
            }
        });
    }

    /// Writes what was handed over until nothing is left or a write fails. What couldn't be written stays held.
    fn write_waiting(&self) {
        loop {
            let worked = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.write_held())) {
                Ok(Ok(())) => true,
                Ok(Err(e)) => {
                    log::error!("Failed to save config to {}: {e}", self.path.display());
                    false
                }
                Err(_) => false,
            };
            let told = with_set_aside(&self.path, |s| {
                if worked && (s.held.is_some() || s.later.is_some()) {
                    return None;
                }
                (s.writing, s.ended) = (false, Some(worked));
                Some(s.told.clone())
            });
            if let Some(told) = told {
                if let Some(told) = told {
                    told();
                }
                return;
            }
        }
    }

    /// What is held goes into the file as it is now, so a change another program made meanwhile stays.
    fn write_held(&self) -> io::Result<()> {
        if let Some(bytes) = with_set_aside(&self.path, |s| s.later.take()) {
            if let Err(e) = self.write_atomically(&bytes) {
                with_set_aside(&self.path, |s| _ = s.later.get_or_insert(bytes));
                return Err(e);
            }
        }
        let (given, held) = with_set_aside(&self.path, |s| {
            if s.discarding {
                s.held = None;
            }
            (s.given.clone(), s.held.clone())
        });
        let Some(held) = held else { return Ok(()) };
        self.check_refusing()?;
        self.let_asking_end(ANSWERS_WITHIN, &mut std::thread::sleep);
        self.answers()?;
        self.notice_other_settings();
        self.check_read()?;
        let now = self.read(Mode::Strict)?;
        self.put(&given.map_or_else(|| held.clone(), |given| carry_over(&given, &held, &now)))?;
        with_set_aside(&self.path, |s| {
            if s.held.as_ref() == Some(&held) {
                s.held = None;
            }
            s.given = Some(held);
        });
        Ok(())
    }

    fn write(&self, cfg: &Value) -> io::Result<()> {
        self.put(cfg)?;
        with_set_aside(&self.path, |s| (s.given, s.held) = (None, None));
        Ok(())
    }

    fn put(&self, cfg: &Value) -> io::Result<()> {
        let text = json::dumps(cfg, Style::CONFIG);
        // Python writes the file in text mode, which turns each newline into the platform's
        let text = if cfg!(windows) { text.replace('\n', "\r\n") } else { text };
        self.write_atomically(text.as_bytes())?;
        self.note_seen(Some(text.into_bytes()));
        Ok(())
    }

    pub(crate) fn write_atomically(&self, bytes: &[u8]) -> io::Result<()> {
        self.write_with(bytes, &set_mode)
    }

    // chmod is passed in so a test can stand in for a filesystem without Unix permissions
    fn write_with(&self, bytes: &[u8], chmod: Chmod) -> io::Result<()> {
        std::thread::sleep(with_set_aside(&self.path, |s| s.slow.1));
        let dir = self.path.parent().unwrap_or(Path::new("."));
        private_dir(dir, chmod)?;
        // Someone who keeps the file elsewhere links to it: a rename onto the link would replace it with a copy
        let path = if self.path.is_symlink() { fs::canonicalize(&self.path)? } else { self.path.clone() };
        // Its own name per write, so two writers (the app and the command line) never share a half-written file
        static WRITES: AtomicU64 = AtomicU64::new(0);
        let mut tmp_name = path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(format!(".tmp-{}-{}", std::process::id(), WRITES.fetch_add(1, Ordering::Relaxed)));
        let tmp = path.with_file_name(tmp_name);
        let written = open_private(&tmp, chmod).and_then(|mut f| f.write_all(bytes).and_then(|_| f.flush()).and_then(|_| f.sync_all()));
        let result = written.and_then(|_| fs::rename(&tmp, &path));
        if result.is_err() {
            // A full disk or a refused rename leaves half a file that nothing reads again
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// Reads the file again, changes it and saves it, as every save in the window does; false when it couldn't be read or written.
    pub fn update(&self, change: impl FnOnce(&mut Value)) -> bool {
        match self.load_strict() {
            Ok(mut cfg) => {
                change(&mut cfg);
                self.save(&mut cfg)
            }
            Err(e) => {
                log::error!("Couldn't read the settings file; not saving over it: {e}");
                false
            }
        }
    }

    /// Every save to this path (by any ConfigFile) does nothing and counts as done until resume_saves(), so a reset that is restarting isn't written over on the way out.
    pub fn discard_saves(&self) {
        with_set_aside(&self.path, |s| s.discarding = true);
    }

    /// Makes every save to this path fail until `refuse_saves(false)`; for tests that need a failing disk on any OS.
    #[doc(hidden)]
    pub fn refuse_saves(&self, on: bool) {
        with_set_aside(&self.path, |s| s.refusing = on);
    }

    /// Makes each read and each write of this path take this much longer, for tests.
    #[doc(hidden)]
    pub fn slow_down(&self, read: Duration, write: Duration) {
        with_set_aside(&self.path, |s| s.slow = (read, write));
    }

    /// Saving works again after discard_saves().
    pub fn resume_saves(&self) {
        with_set_aside(&self.path, |s| s.discarding = false);
    }

    /// Puts a copy_aside() copy back as the file (None: there was no file then), whatever discard_saves() says.
    pub fn restore_copy(&self, copy: Option<&Path>) -> io::Result<()> {
        let bytes = copy.map(fs::read).transpose()?;
        match &bytes {
            Some(bytes) => self.write_atomically(bytes)?,
            None => match fs::remove_file(&self.path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            },
        }
        // What a slow drive's reads go by until they're through
        let now = self.read_with(Mode::Lenient, &|_| bytes.clone().ok_or_else(|| io::ErrorKind::NotFound.into()), &std::thread::sleep)?;
        with_set_aside(&self.path, |s| if s.told.is_some() { s.given = Some(now) });
        Ok(())
    }

    /// A private copy of the file as it is now, named `<file>.<label>-<time>`; None when there's no file yet. Never replaces an earlier copy.
    pub fn copy_aside(&self, label: &str) -> io::Result<Option<PathBuf>> {
        let original = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let stamp = (self.clock)();
        let name = self.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        for n in 1..100 {
            let suffix = if n == 1 { String::new() } else { format!("-{n}") };
            let copy = self.path.with_file_name(format!("{name}.{label}-{stamp}{suffix}"));
            if copy.exists() {
                continue;
            }
            let written = open_private(&copy, &set_mode).and_then(|mut f| f.write_all(&original).and_then(|_| f.sync_all()));
            if let Err(e) = written {
                let _ = fs::remove_file(&copy);
                return Err(e);
            }
            return Ok(Some(copy));
        }
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    }

    /// take_reset_notice(): once, after the file was set aside, where the copy went and whether earlier settings took its place.
    pub fn take_reset_notice(&self) -> Option<ResetNotice> {
        with_set_aside(&self.path, |s| s.notice.take())
    }

    /// The last good settings, or a fresh start, once the unusable file is backed up. When the copy can't be made the original is the only one left, so a strict read
    /// errors and a start closes saving (until reread_after_unread_start gets the copy made); a lenient read just sees an empty file.
    fn backed_up_or_held(&self, mode: Mode, original: &[u8]) -> io::Result<Value> {
        match self.back_up_invalid(original) {
            Ok(()) => {
                let good = self.good_settings();
                with_set_aside(&self.path, |s| s.notice.iter_mut().for_each(|n| n.restored = good.is_some()));
                Ok(good.unwrap_or_else(empty))
            }
            Err(e) => match mode {
                Mode::Strict => Err(e),
                Mode::Start => {
                    with_set_aside(&self.path, |s| s.unread = true);
                    Ok(empty())
                }
                Mode::Lenient => Ok(empty()),
            },
        }
    }

    /// The file beside this one whose name starts with prefix and that holds exactly these bytes.
    fn copy_of(&self, original: &[u8], prefix: &str) -> Option<PathBuf> {
        let beside = fs::read_dir(self.path.parent()?).ok()?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(prefix));
        beside.map(|e| e.path()).find(|p| fs::metadata(p).is_ok_and(|m| m.len() == original.len() as u64) && fs::read(p).is_ok_and(|kept| kept == original))
    }

    fn back_up_invalid(&self, original: &[u8]) -> io::Result<()> {
        let fresh = with_set_aside(&self.path, |s| {
            // Every load before the first save sees the same file; one copy is enough
            if s.last.as_deref() == Some(original) {
                return false;
            }
            s.notice = Some(ResetNotice::default());
            true
        });
        if !fresh {
            return Ok(());
        }
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".invalid-");
        // Each start and each --action finds the same file until something is saved
        let earlier = self.copy_of(original, &name.to_string_lossy());
        name.push((self.clock)());
        let known = earlier.is_some();
        let backup = earlier.unwrap_or_else(|| self.path.with_file_name(name));
        let written = if known { Ok(()) } else { open_private(&backup, &set_mode).and_then(|mut f| f.write_all(original).and_then(|_| f.sync_all())) };
        match written {
            Ok(()) => {
                log::info!("Backed up invalid config to {}", backup.display());
                // Only now does the next load skip the copy
                with_set_aside(&self.path, |s| {
                    s.last = Some(original.to_vec());
                    s.notice = Some(ResetNotice { copy: backup.display().to_string(), restored: false });
                });
                Ok(())
            }
            Err(e) => {
                log::error!("Failed to back up invalid config to {}: {e}", backup.display());
                let _ = fs::remove_file(&backup);
                Err(e)
            }
        }
    }
}

/// Sets a file or folder's Unix permission bits.
type Chmod<'a> = &'a dyn Fn(&Path, u32) -> io::Result<()>;

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

// The config holds pairing tokens: only this user may read it (nothing to do on Windows, where %APPDATA% is per-user)
fn private_dir(dir: &Path, chmod: Chmod) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        tighten(chmod(dir, 0o700), dir);
    }
    #[cfg(not(unix))]
    {
        let _ = chmod;
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

// 0600 from creation, and again for a file left from before, since the mode only applies to new files
fn open_private(path: &Path, chmod: Chmod) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        let f = options.open(path)?;
        tighten(chmod(path, 0o600), path);
        Ok(f)
    }
    #[cfg(not(unix))]
    {
        let _ = chmod;
        options.open(path)
    }
}

// A filesystem without Unix permissions (a FAT drive, some sync folders) shouldn't stop the config saving
#[cfg(unix)]
fn tighten(result: io::Result<()>, path: &Path) {
    if result.is_err() {
        log::warn!("Couldn't restrict permissions on {}", path.display());
    }
}

/// Whether a saved value counts as a Python int (bools don't, floats don't).
fn is_int(v: &Value) -> bool {
    v.is_i64() || v.is_u64()
}

// LEGACY MIGRATION PATH, as in config.py: configs from v2.3 and earlier lose their pairings and per-phone settings
fn upgrade_from_v2(cfg: Value) -> Value {
    let Value::Object(mut map) = cfg else { return cfg };
    // Python's == makes 2.0 count as 2 too
    if map.get("version").and_then(Value::as_f64) != Some(2.0) {
        return Value::Object(map);
    }
    if let Some(Value::Object(pcfg)) = map.get_mut("plugin_configs") {
        pcfg.shift_remove("connection");
    }
    map.insert("devices".into(), json!({}));
    map.insert("selected_device".into(), Value::Null);
    map.insert("version".into(), CONFIG_VERSION.into());
    log::info!("Migrated config from version 2; phones need pairing again");
    Value::Object(map)
}

/// _migrate: a loaded value upgraded from version 2 and checked, or a fresh start when it isn't a usable config.
pub fn migrate(cfg: Value) -> Value {
    let cfg = upgrade_from_v2(cfg);
    if !is_whole_config_valid(&cfg) {
        return empty();
    }
    let Value::Object(map) = cfg else { unreachable!() };
    Value::Object(validate_sections(map))
}

fn is_whole_config_valid(cfg: &Value) -> bool {
    let Value::Object(map) = cfg else { return false };
    match map.get("version") {
        None => false,
        Some(v) => is_int(v) && v.as_i64().is_none_or(|n| n >= CONFIG_VERSION),
    }
}

fn valid_device_entry(v: &Value) -> bool {
    let Value::Object(entry) = v else { return false };
    if entry.get("active_ip").is_some_and(|ip| !ip.is_null() && !ip.is_string()) {
        return false;
    }
    !entry.get("plugin_configs").is_some_and(|p| !p.is_object())
}

// Each section on its own: a bad one resets to its default and the rest stays
fn validate_sections(mut cfg: Map<String, Value>) -> Map<String, Value> {
    if !cfg.get("plugin_configs").is_some_and(Value::is_object) {
        if cfg.contains_key("plugin_configs") {
            log::warn!("Config 'plugin_configs' section is malformed - resetting to defaults");
        }
        cfg.insert("plugin_configs".into(), json!({}));
    }
    if let Some(Value::Object(devices)) = cfg.get_mut("devices") {
        let all = devices.len();
        devices.retain(|_, entry| valid_device_entry(entry));
        if devices.len() < all {
            log::warn!("Config 'devices' has {} malformed entries - leaving them out", all - devices.len());
        }
    } else {
        if cfg.contains_key("devices") {
            log::warn!("Config 'devices' section is malformed - resetting to defaults");
        }
        cfg.insert("devices".into(), json!({}));
    }
    if let Some(collapsed) = cfg.get("collapsed") {
        let ok = collapsed.as_array().is_some_and(|keys| keys.iter().all(Value::is_string));
        if !ok {
            log::warn!("Config 'collapsed' section is malformed - resetting to defaults");
            cfg.insert("collapsed".into(), json!([]));
        }
    }
    match cfg.get("selected_device") {
        None => {
            cfg.insert("selected_device".into(), Value::Null);
        }
        Some(Value::Null | Value::String(_)) => {}
        Some(_) => {
            log::warn!("Config 'selected_device' is malformed - resetting to default");
            cfg.insert("selected_device".into(), Value::Null);
        }
    }
    cfg
}

/// clamped_int(): a saved whole number kept within lo..=hi, or default when it isn't one (hand-edited or damaged).
pub fn clamped_int(value: &Value, default: i64, lo: i64, hi: i64) -> i64 {
    python_int(value).map_or(default, |n| n.clamp(lo, hi))
}

// Python's int(value) for what JSON holds: bools are 0 and 1, floats are cut toward zero, strings are read as digits
fn python_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(b) => Some(*b as i64),
        Value::Number(n) => n.as_i64().or_else(|| n.as_u64().map(|_| i64::MAX)).or_else(|| {
            let f = n.as_f64()?;
            f.is_finite().then(|| f.trunc().clamp(i64::MIN as f64, i64::MAX as f64) as i64)
        }),
        Value::String(s) => {
            let t = s.trim();
            let (neg, digits) = match t.as_bytes().first() {
                Some(b'-') => (true, &t[1..]),
                Some(b'+') => (false, &t[1..]),
                _ => (false, t),
            };
            let ok = !digits.is_empty() && !digits.starts_with('_') && !digits.ends_with('_') && !digits.contains("__")
                && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
            if !ok {
                return None;
            }
            let n: i64 = digits.replace('_', "").parse().unwrap_or(i64::MAX);
            Some(if neg { -n } else { n })
        }
        _ => None,
    }
}

/// The side cards' saved order: plugin names, top to bottom, for each column. Names of plugins that aren't loaded stay in the lists.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CardLayout {
    #[serde(default)]
    pub left: Vec<String>,
    #[serde(default)]
    pub right: Vec<String>,
}

/// A camera picked in the Cameras window: its source, and the virtual camera it goes to. The two are separate, so one that only feeds
/// a combined picture could have none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridCamera {
    pub source: String,
    #[serde(default)]
    pub output: Option<u32>,
    /// What the source was called last, for one that isn't there now.
    #[serde(default)]
    pub name: String,
}

/// The id the status bar's active cards have among the hidden parts.
pub const ACTIVE_CARDS: &str = "active-cards";

/// What the window keeps outside the plugins' own sections, as TelescopeWindow.save_now() writes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WindowState {
    pub selected_device: Option<String>,
    /// The folded cards and sections, saved sorted.
    pub collapsed: Vec<String>,
    /// Which virtual camera each source streamed to last (the stream flow's slot_memory).
    pub output_slots: Map<String, Value>,
    /// The readouts pinned to the status bar, as (left side, right side) in the order they are drawn. None is the default pins, which
    /// a settings file doesn't spell out (so one written by the Python app, or by a version before the pins, stays as it was).
    pub bar_pins: Option<(Vec<String>, Vec<String>)>,
    /// The custom card order. None is the default order, which a settings file doesn't spell out.
    pub card_layout: Option<CardLayout>,
    /// The cameras Start starts. Empty is the selected source alone on the first virtual camera, which a settings file doesn't spell out.
    pub cameras: Vec<GridCamera>,
    /// The buttons of the window's bars people hid in Edit buttons, by id. One that no button has now is kept, for when its plugin is back.
    pub hidden_parts: std::collections::BTreeSet<String>,
}

impl WindowState {
    /// What the window takes from loaded settings at start (TelescopeWindow._apply_config).
    pub fn from_config(cfg: &Value) -> WindowState {
        let mut collapsed: Vec<String> = cfg.get("collapsed").and_then(Value::as_array)
            .map(|keys| keys.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        collapsed.sort();
        collapsed.dedup();
        // Python's isinstance(v, int) lets True and False through as well
        let output_slots = cfg.get("output_slots").and_then(Value::as_object)
            .map(|slots| slots.iter().filter(|(_, v)| is_int(v) || v.is_boolean()).map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        WindowState {
            selected_device: cfg.get("selected_device").and_then(Value::as_str).map(str::to_string),
            collapsed,
            output_slots,
            bar_pins: bar_pins_from(cfg.get("bar_pins")),
            card_layout: cfg.get("card_layout").and_then(|v| serde_json::from_value(v.clone()).ok()),
            cameras: cfg.get("cameras").and_then(Value::as_array).into_iter().flatten().filter_map(|c| serde_json::from_value(c.clone()).ok()).collect(),
            hidden_parts: cfg.get("hidden_parts").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
                // Up to 5.4 the active cards had a switch of their own
                .chain((cfg.get("active_cards") == Some(&Value::Bool(false))).then_some(ACTIVE_CARDS)).map(str::to_string).collect(),
        }
    }
}

/// The `bar_pins` entry ({"left": [ids], "right": [ids]}) as the two lists, or None when it's missing or damaged (the default pins).
/// Ids that are not text and ids that repeat are dropped. A readout that joined the defaults after these pins were saved ("known" doesn't list it) is added.
fn bar_pins_from(value: Option<&Value>) -> Option<(Vec<String>, Vec<String>)> {
    let object = value?.as_object()?;
    let mut seen = std::collections::BTreeSet::new();
    // A side that is missing is empty; one that is not a list means the entry is damaged
    let mut side = |name: &str| -> Option<Vec<String>> {
        match object.get(name) {
            None => Some(Vec::new()),
            Some(Value::Array(ids)) => Some(ids.iter().filter_map(Value::as_str).filter(|id| seen.insert(id.to_string())).map(str::to_string).collect()),
            Some(_) => None,
        }
    };
    let left = side("left")?;
    let mut right = side("right")?;
    let known: Vec<&str> = object.get("known").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
    for new in crate::bar::JOINED.iter().filter(|id| !known.contains(id) && !left.iter().chain(&right).any(|p| p == *id)).collect::<Vec<_>>() {
        right.insert(0, new.to_string());
    }
    Some((left, right))
}

/// One plugin's settings to save: the whole app's copy, or a device's.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginSection {
    pub plugin: String,
    /// None for the app-wide copy, else the source id it belongs to.
    pub device: Option<String>,
    pub config: Value,
}

/// save_now(): the freshly loaded cfg updated with the window's state and the plugins' sections, ready for save().
pub fn merge_for_save(cfg: &mut Value, window: &WindowState, sections: &[PluginSection]) {
    let Value::Object(map) = cfg else { return };
    if !map.get("plugin_configs").is_some_and(Value::is_object) {
        map.insert("plugin_configs".into(), json!({}));
    }
    map.insert("selected_device".into(), window.selected_device.clone().map_or(Value::Null, Value::String));
    map.insert("collapsed".into(), window.collapsed.iter().cloned().map(Value::String).collect());
    for s in sections.iter().filter(|s| s.device.is_none()) {
        map["plugin_configs"][&s.plugin] = s.config.clone();
    }
    for s in sections {
        if let Some(device) = &s.device {
            let devices = map.entry("devices").or_insert_with(|| json!({}));
            let entry = devices.as_object_mut().map(|d| d.entry(device.clone()).or_insert_with(|| json!({})));
            if let Some(Value::Object(entry)) = entry {
                let pcfg = entry.entry("plugin_configs").or_insert_with(|| json!({}));
                if let Value::Object(pcfg) = pcfg {
                    pcfg.insert(s.plugin.clone(), s.config.clone());
                }
            }
        }
    }
    if !window.output_slots.is_empty() {
        map.insert("output_slots".into(), Value::Object(window.output_slots.clone()));
    }
    // The default pins are not written, so the file stays what the Python app wrote until someone moves a pin
    match &window.bar_pins {
        Some((left, right)) if !crate::bar::is_default(left, right) => {
            map.insert("bar_pins".into(), json!({"left": left, "right": right, "known": crate::bar::JOINED}));
        }
        _ => {
            map.shift_remove("bar_pins");
        }
    }
    map.shift_remove("active_cards");
    if window.hidden_parts.is_empty() {
        map.shift_remove("hidden_parts");
    } else {
        map.insert("hidden_parts".into(), json!(window.hidden_parts));
    }
    match &window.card_layout {
        Some(layout) => {
            map.insert("card_layout".into(), json!({"left": layout.left, "right": layout.right}));
        }
        None => {
            map.shift_remove("card_layout");
        }
    }
    if window.cameras.is_empty() {
        map.shift_remove("cameras");
    } else {
        map.insert("cameras".into(), json!(window.cameras));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::scratch_dir;

    fn file_with(text: &[u8]) -> (PathBuf, ConfigFile) {
        let dir = scratch_dir("config");
        let path = dir.join(CONFIG_FILENAME);
        fs::write(&path, text).unwrap();
        (dir, ConfigFile::at(path))
    }

    fn backups(dir: &Path) -> Vec<PathBuf> {
        fs::read_dir(dir).unwrap().flatten().map(|e| e.path())
            .filter(|p| p.file_name().unwrap().to_string_lossy().contains(".invalid-")).collect()
    }

    fn env(windows: bool) -> PathEnv {
        PathEnv {
            windows,
            dev_profile: None,
            appdata: None,
            xdg_config_home: None,
            home: PathBuf::from(if windows { "C:/Users/luna" } else { "/home/luna" }),
        }
    }

    #[test]
    fn pins_arranged_before_the_load_was_there_get_it_once() {
        let pins = |entry: Value| WindowState::from_config(&json!({"bar_pins": entry})).bar_pins.unwrap();
        let ids = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pins(json!({"left": ["fps"], "right": ["stats.cpu", "camera"]})), (ids(&["fps"]), ids(&["load", "stats.cpu", "camera"])));
        // Taken off again it stays off, over any number of starts
        let mut cfg = json!({"version": 3});
        let window = WindowState { bar_pins: Some((ids(&["fps"]), ids(&["camera"]))), ..WindowState::default() };
        for _ in 0..2 {
            merge_for_save(&mut cfg, &window, &[]);
            assert_eq!(WindowState::from_config(&cfg).bar_pins, window.bar_pins);
        }
        // Someone who never touched the pins has nothing saved and gets the new defaults
        assert_eq!(WindowState::from_config(&json!({})).bar_pins, None);
        // Only the load taken off isn't the defaults, so it's saved
        let window = WindowState { bar_pins: Some((ids(&["camera"]), ids(&["fps", "throughput"]))), ..WindowState::default() };
        merge_for_save(&mut cfg, &window, &[]);
        assert_eq!(WindowState::from_config(&cfg).bar_pins, window.bar_pins);
    }

    #[test]
    fn the_real_config_path_is_where_config_py_puts_it() {
        let mut linux = env(false);
        assert_eq!(linux.config_path(), PathBuf::from("/home/luna/.config/telescope/telescope_config.json"));
        linux.xdg_config_home = Some("/data/cfg".into());
        assert_eq!(linux.config_path(), PathBuf::from("/data/cfg/telescope/telescope_config.json"));
        let mut windows = env(true);
        // Without %APPDATA% config.py falls back to the home folder itself
        assert_eq!(windows.config_path(), PathBuf::from("C:/Users/luna/Telescope/telescope_config.json"));
        windows.appdata = Some("C:/Users/luna/AppData/Roaming".into());
        assert_eq!(windows.config_path(), PathBuf::from("C:/Users/luna/AppData/Roaming/Telescope/telescope_config.json"));
        // $XDG_CONFIG_HOME means nothing on Windows
        windows.xdg_config_home = Some("/data/cfg".into());
        assert_eq!(windows.config_path(), PathBuf::from("C:/Users/luna/AppData/Roaming/Telescope/telescope_config.json"));
    }

    #[test]
    fn a_dev_profile_wins_on_both_systems() {
        for windows in [false, true] {
            let mut e = env(windows);
            e.dev_profile = Some(PathBuf::from("/tmp/dev"));
            assert_eq!(e.config_path(), PathBuf::from("/tmp/dev/telescope_config.json"));
        }
    }

    #[test]
    fn the_own_profile_sits_beside_the_real_folder() {
        let mut linux = env(false);
        assert_eq!(linux.own_profile_folder(), PathBuf::from("/home/luna/.config/telescope-rs"));
        linux.xdg_config_home = Some("/data/cfg".into());
        assert_eq!(linux.own_profile_folder(), PathBuf::from("/data/cfg/telescope-rs"));
        let mut windows = env(true);
        windows.appdata = Some("C:/Users/luna/AppData/Roaming".into());
        assert_eq!(windows.own_profile_folder(), PathBuf::from("C:/Users/luna/AppData/Roaming/telescope-rs"));
    }

    #[test]
    fn missing_file_is_a_fresh_start() {
        let dir = scratch_dir("config");
        let cfg = ConfigFile::at(dir.join(CONFIG_FILENAME)).load();
        assert_eq!(cfg, empty());
        assert_eq!(json::dumps(&cfg, Style::CONFIG),
                   "{\n  \"version\": 3,\n  \"selected_device\": null,\n  \"plugin_configs\": {},\n  \"devices\": {}\n}");
    }

    #[test]
    fn byte_order_mark_is_accepted() {
        let (dir, f) = file_with(b"\xef\xbb\xbf{\"version\": 3, \"plugin_configs\": {\"a\": {}}}");
        assert_eq!(f.load()["plugin_configs"], json!({"a": {}}));
        assert!(backups(&dir).is_empty());
    }

    #[test]
    fn broken_file_is_set_aside_once() {
        let (dir, f) = file_with(b"{\"version\": 3,");
        assert_eq!(f.load(), empty());
        assert_eq!(f.load(), empty());
        let copies = backups(&dir);
        assert_eq!(copies.len(), 1);
        assert_eq!(fs::read(&copies[0]).unwrap(), b"{\"version\": 3,");
        assert_eq!(f.take_reset_notice(), Some(ResetNotice { copy: copies[0].display().to_string(), restored: false }));
        assert_eq!(f.take_reset_notice(), None);
    }

    #[test]
    fn old_versions_and_wrong_shapes_are_set_aside() {
        for text in ["{\"version\": 1}", "[]", "{}", "{\"version\": true}", "{\"version\": 3.0}", "\"x\""] {
            let (dir, f) = file_with(text.as_bytes());
            assert_eq!(f.load(), empty(), "{text}");
            assert_eq!(backups(&dir).len(), 1, "{text}");
        }
    }

    #[test]
    fn version_2_keeps_global_settings_only() {
        let (_, f) = file_with(br#"{"version": 2.0, "selected_device": "Pixel", "plugin_configs": {"connection": {}, "setup": {"x": 1}}, "devices": {"Pixel": {}}}"#);
        assert_eq!(f.load(), json!({"version": 3, "selected_device": null, "plugin_configs": {"setup": {"x": 1}}, "devices": {}}));
    }

    #[test]
    fn bad_sections_reset_on_their_own() {
        let (_, f) = file_with(br#"{"version": 4, "selected_device": 5, "plugin_configs": [], "devices": {"a": {"active_ip": 3}}, "collapsed": "x", "new": {"keep": 1}}"#);
        let cfg = f.load();
        assert_eq!(cfg, json!({"version": 4, "selected_device": null, "plugin_configs": {}, "devices": {}, "collapsed": [], "new": {"keep": 1}}));
        let keys: Vec<&String> = cfg.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["version", "selected_device", "plugin_configs", "devices", "collapsed", "new"]);
    }

    #[test]
    fn save_is_private_and_atomic() {
        let dir = scratch_dir("config").join("nested");
        let f = ConfigFile::at(dir.join(CONFIG_FILENAME));
        let mut cfg = json!({"selected_device": null, "version": 1});
        assert!(f.save(&mut cfg));
        let want = "{\n  \"selected_device\": null,\n  \"version\": 3\n}";
        let want = if cfg!(windows) { want.replace('\n', "\r\n") } else { want.to_string() };
        assert_eq!(fs::read_to_string(f.path()).unwrap(), want);
        assert!(!dir.join("telescope_config.json.tmp").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(f.path()).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn clamped_int_reads_like_python_int() {
        assert_eq!(clamped_int(&json!(true), 5, 0, 10), 1);
        assert_eq!(clamped_int(&json!(7.9), 5, 0, 10), 7);
        assert_eq!(clamped_int(&json!(" 1_2 "), 5, 0, 100), 12);
        assert_eq!(clamped_int(&json!("1.0"), 5, 0, 10), 5);
        assert_eq!(clamped_int(&json!(null), 5, 0, 10), 5);
        assert_eq!(clamped_int(&json!(-40), 5, 0, 10), 0);
    }

    #[test]
    fn window_state_round_trip() {
        let cfg = json!({"collapsed": ["b", "a", "a"], "output_slots": {"x": 1, "y": "2", "z": true}, "selected_device": "p"});
        let w = WindowState::from_config(&cfg);
        assert_eq!(w.collapsed, ["a", "b"]);
        assert_eq!(w.output_slots, json!({"x": 1, "z": true}).as_object().unwrap().clone());
        let mut out = empty();
        merge_for_save(&mut out, &w, &[PluginSection { plugin: "t".into(), device: Some("p".into()), config: json!({"k": 1}) }]);
        assert_eq!(out["devices"], json!({"p": {"plugin_configs": {"t": {"k": 1}}}}));
        assert_eq!(out["output_slots"], json!({"x": 1, "z": true}));
    }

    #[test]
    fn active_cards_hidden_by_their_old_switch_are_a_hidden_part_now() {
        let mut cfg = json!({"active_cards": false, "hidden_parts": ["presets", 5]});
        let w = WindowState::from_config(&cfg);
        assert_eq!(w.hidden_parts, [ACTIVE_CARDS, "presets"].map(str::to_string).into());
        merge_for_save(&mut cfg, &w, &[]);
        assert_eq!((cfg.get("active_cards"), &cfg["hidden_parts"]), (None, &json!([ACTIVE_CARDS, "presets"])));
        for shown in [json!({}), json!({"active_cards": true}), json!({"active_cards": "no", "hidden_parts": "all"})] {
            assert!(WindowState::from_config(&shown).hidden_parts.is_empty(), "{shown}");
        }
        merge_for_save(&mut cfg, &WindowState::default(), &[]);
        assert!(cfg.get("hidden_parts").is_none());
    }

    #[test]
    fn discarded_saves_count_as_done_and_change_nothing_until_resumed() {
        let (dir, file) = file_with(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
        let other = ConfigFile::at(file.path());
        let before = fs::read(file.path()).unwrap();
        file.discard_saves();
        assert!(file.save(&mut json!({"plugin_configs": {"a": {"k": 2}}})));
        assert!(other.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(3)), "a ConfigFile on the same path is held too");
        assert_eq!(fs::read(file.path()).unwrap(), before);
        file.resume_saves();
        assert!(other.update(|cfg| cfg["plugin_configs"]["a"]["k"] = json!(4)));
        assert_eq!(file.load()["plugin_configs"]["a"]["k"], json!(4));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_copy_comes_back_as_the_file_even_while_saves_are_discarded() {
        let (dir, file) = file_with(br#"{"version": 3, "plugin_configs": {"a": {"k": 1}}}"#);
        let copy = file.copy_aside("before-reset").unwrap().unwrap();
        fs::write(file.path(), b"changed").unwrap();
        file.discard_saves();
        file.restore_copy(Some(&copy)).unwrap();
        assert_eq!(file.load()["plugin_configs"]["a"]["k"], json!(1));
        file.restore_copy(None).unwrap();
        assert!(!file.path().exists(), "no file then, none now");
        file.restore_copy(None).unwrap();
        file.resume_saves();
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_save_that_fails_leaves_no_half_written_file_beside_the_settings() {
        let dir = scratch_dir("config-fail");
        // A folder where the file belongs, so the final rename is refused
        fs::create_dir_all(dir.join(CONFIG_FILENAME)).unwrap();
        let f = ConfigFile::at(dir.join(CONFIG_FILENAME));
        assert!(!f.save(&mut json!({"plugin_configs": {}})));
        let mut names: Vec<String> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, [CONFIG_FILENAME]);
    }
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod python_tests;
