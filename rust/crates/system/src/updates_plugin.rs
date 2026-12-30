//! The Updates plugin: checks a few seconds after launch and then daily, quietly; a newer build shows an Update
//! button in the header. Updating downloads, verifies, swaps the files and restarts, waiting for a running stream to stop first. A copy
//! that can't replace itself gets the release page instead. The network and the install go through a Backend, so tests stand in for them.

use telescope_core::i18n::Fields;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use telescope_core::admin_start::{self, Download};
use telescope_core::event::Event;
use telescope_core::host::{Host, Poster};
use telescope_core::i18n::{n_, tr};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo};
use telescope_core::settings::{off_default, reset_config};
use telescope_core::ui::{SettingsSection, SlintSource, UiEvent, UiSpec};

use crate::setup_move::{self, SetupRun};
use crate::updates::{self, Asset, InstallResult, Manifest, Opener, UpdateError, Updates, Web};
use crate::version;

const UI: &str = include_str!("../ui/updates.slint");
const FIRST_CHECK_MS: u64 = 8_000;
/// How often to see whether a day has passed.
const TICK_MS: u64 = 60 * 60 * 1000;
const CHECK_INTERVAL_S: f64 = 24.0 * 60.0 * 60.0;
const CHANNEL_LABELS: [(&str, &str); 2] = [("stable", n_("Stable")), ("nightly", n_("Nightly"))];
const SECTION: &str = "updates";
const DONE: &str = "done";

pub fn releases_url() -> String {
    format!("https://github.com/{}/releases", version::REPO)
}

/// Download progress as (done, total), then None once it's installing.
pub type Progress<'a> = &'a mut dyn FnMut(Option<(u64, u64)>);

/// The network, the install and the outside world, behind a trait so tests stand in for them.
pub trait Backend: Send + Sync {
    fn fetch(&self, channel: &str) -> Result<Option<Manifest>, String>;
    /// Downloads (trying a replaced nightly once more) and installs; the build that went in and what starts it.
    /// progress gets (done, total) while downloading, then None once it's installing. streaming: whether a stream runs right now.
    fn install(&self, manifest: &Manifest, asset: &Asset, progress: Progress, cancelled: &dyn Fn() -> bool, streaming: &dyn Fn() -> bool)
        -> Result<(i64, InstallResult), String>;
    /// Why this copy can't replace itself, or None.
    fn blocker(&self) -> Option<String>;
    fn is_newer(&self, manifest: Option<&Manifest>) -> bool;
    fn was_rolled_back(&self, manifest: Option<&Manifest>) -> bool;
    fn forget_rolled_back(&self);
    fn relaunch(&self, argv: &[String]) -> io::Result<()>;
    fn open_url(&self, url: &str);
    /// Which system's archive this copy updates from.
    fn windows(&self) -> bool {
        cfg!(windows)
    }
    /// The release file this copy updates from.
    fn asset<'m>(&self, manifest: &'m Manifest) -> Option<&'m Asset> {
        updates::platform_asset_on(manifest, self.windows())
    }
    /// There's no archive for this system yet, so it neither looks for updates nor installs one (a Mac).
    fn no_updates_yet(&self) -> bool {
        false
    }
    /// Whether checks and installs run on a thread of their own (tests run them straight away).
    fn threaded(&self) -> bool {
        true
    }
    /// An unzipped Windows copy, whose update can go through the installer (setup_move::is_unzipped_copy).
    fn is_unzipped_copy(&self) -> bool {
        false
    }
    /// An older Telescope registered the camera driver from this folder, so removing the folder would take the camera.
    fn driver_in_app_folder(&self) -> bool {
        false
    }
    /// install(), but with the release's TelescopeSetup.exe: it installs for this user and the result starts that copy.
    fn install_via_setup(&self, manifest: &Manifest, asset: &Asset, progress: Progress, cancelled: &dyn Fn() -> bool, streaming: &dyn Fn() -> bool)
        -> Result<(i64, InstallResult), String> {
        self.install(manifest, asset, progress, cancelled, streaming)
    }
    /// An install for all users that this copy can't write to (Program Files): it updates through the release's TelescopeSetup.exe, which asks for admin permission.
    fn needs_admin_update(&self) -> bool {
        false
    }
    /// install(), but with the release's TelescopeSetup.exe started as admin over this install. Once Windows has answered the prompt the setup
    /// closes this copy, replaces its files and starts it again, so what comes back has nothing to start: quit.
    fn install_as_admin(&self, manifest: &Manifest, asset: &Asset, progress: Progress, cancelled: &dyn Fn() -> bool, streaming: &dyn Fn() -> bool)
        -> Result<(i64, InstallResult), String> {
        self.install(manifest, asset, progress, cancelled, streaming)
    }
    /// The last install_as_admin ended because Windows didn't start the setup as admin (a No at the prompt, say): nothing was changed.
    fn admin_refused(&self) -> bool {
        false
    }
    /// The installed copy is being started from here (mark_started_elsewhere).
    fn started_elsewhere(&self, _build: i64) {}
}

/// Runs the installer and waits for it.
pub type RunSetup = Arc<dyn Fn(&[String]) -> SetupRun + Send + Sync>;

/// This copy, in the folder it runs from.
pub struct RealBackend {
    pub directory: PathBuf,
    pub build: i64,
    pub channel: String,
    /// Stops the adb server, whose adb.exe locks the folder a move deletes (stop_adb_server).
    pub stop_adb: Option<Arc<dyn Fn() + Send + Sync>>,
    pub opener: Arc<dyn Opener>,
    /// Runs the installer and waits for it.
    pub run_setup: RunSetup,
    /// Where the installer put Telescope.
    pub locate: Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    unzipped: std::sync::OnceLock<bool>,
    /// Windows didn't start the last setup run as admin (admin_refused).
    admin_refused: AtomicBool,
}

impl Default for RealBackend {
    fn default() -> Self {
        RealBackend {
            directory: crate::app_dir(),
            build: version::build(),
            channel: version::channel().into(),
            stop_adb: None,
            opener: Arc::new(Web::default()),
            run_setup: Arc::new(|argv| setup_move::run_setup(argv, setup_move::SETUP_TIMEOUT)),
            locate: Arc::new(setup_move::installed_location),
            unzipped: Default::default(),
            admin_refused: AtomicBool::new(false),
        }
    }
}

/// A new folder for the download (tempfile.mkdtemp): our own, not a shared /tmp path, and nobody else's to read.
fn download_folder() -> io::Result<PathBuf> {
    updates::sweep_downloads(&std::env::temp_dir(), std::process::id(), Duration::from_secs(3600));
    let mut made = io::Error::from(io::ErrorKind::AlreadyExists);
    for n in 0..100 {
        let folder = std::env::temp_dir().join(format!("telescope-update-{}-{n}", std::process::id()));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) => made = e,
        }
    }
    Err(made)
}

impl RealBackend {
    fn with<T>(&self, f: impl FnOnce(&Updates) -> T) -> T {
        f(&Updates { opener: self.opener.as_ref(), build: self.build, directory: self.directory.clone() })
    }

    /// Downloads into a folder of its own and hands the file, the build it turned out to be and that one's asset to put_in.
    fn download_and(&self, manifest: &Manifest, asset: &Asset, progress: Progress, cancelled: &dyn Fn() -> bool, streaming: &dyn Fn() -> bool,
                    put_in: impl FnOnce(&Path, i64, &Asset) -> Result<InstallResult, UpdateError>) -> Result<(i64, InstallResult), String> {
        let folder = download_folder().map_err(|e| updates::not_saved(&e).0)?;
        let done = self.with(|u| u.download_update(manifest, asset, &folder, &mut |d, t| progress(Some((d, t))), cancelled)).and_then(|(selected, file)| {
            progress(None);
            // A stream started meanwhile may run over USB; platform-tools can wait
            if !streaming() {
                if let Some(stop) = &self.stop_adb {
                    stop();
                }
            }
            let result = put_in(&file, selected.build, selected.assets.get(&asset.name).unwrap_or(asset))?;
            updates::save_window(&result.relaunch, cancelled);
            Ok((selected.build, result))
        });
        let _ = std::fs::remove_dir_all(&folder);
        done.map_err(|e| e.0)
    }
}

impl Backend for RealBackend {
    fn fetch(&self, channel: &str) -> Result<Option<Manifest>, String> {
        self.with(|u| u.fetch_manifest(channel)).map_err(|e| e.0)
    }

    fn install(&self, manifest: &Manifest, asset: &Asset, progress: Progress, cancelled: &dyn Fn() -> bool, streaming: &dyn Fn() -> bool)
        -> Result<(i64, InstallResult), String> {
        self.download_and(manifest, asset, progress, cancelled, streaming, |archive, build, _| updates::install(archive, &self.directory, build))
    }

    fn no_updates_yet(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn asset<'m>(&self, manifest: &'m Manifest) -> Option<&'m Asset> {
        // A Linux build offered to a Mac would go into the app bundle and break it
        if self.no_updates_yet() {
            return None;
        }
        if telescope_core::system::appimage().is_some() { updates::appimage_asset(manifest) } else { updates::platform_asset_on(manifest, self.windows()) }
    }

    fn blocker(&self) -> Option<String> {
        updates::self_update_blocker(&self.directory, &self.channel)
    }

    fn is_unzipped_copy(&self) -> bool {
        *self.unzipped.get_or_init(|| setup_move::is_unzipped_copy(&setup_move::Place::of(&self.directory)))
    }

    fn driver_in_app_folder(&self) -> bool {
        setup_move::driver_in_app_folder(&self.directory)
    }

    fn install_via_setup(&self, manifest: &Manifest, asset: &Asset, progress: Progress, cancelled: &dyn Fn() -> bool, streaming: &dyn Fn() -> bool)
        -> Result<(i64, InstallResult), String> {
        self.download_and(manifest, asset, progress, cancelled, streaming, |setup, build, _| {
            let run = |argv: &[String]| (self.run_setup)(argv);
            let locate = || (self.locate)();
            let folders = setup_move::desktop_folders();
            let env = setup_move::SetupEnv { run: &run, locate: &locate, installed_build: &setup_move::installed_build, folders: &folders };
            setup_move::install_with_setup(setup, &self.directory, build, &env)
        })
    }

    fn needs_admin_update(&self) -> bool {
        setup_move::installed_for_all_users(&self.directory) && !updates::writable(&self.directory)
    }

    fn install_as_admin(&self, manifest: &Manifest, asset: &Asset, progress: Progress, cancelled: &dyn Fn() -> bool, streaming: &dyn Fn() -> bool)
        -> Result<(i64, InstallResult), String> {
        self.admin_refused.store(false, Ordering::SeqCst);
        self.download_and(manifest, asset, progress, cancelled, streaming, |setup, _, asset| {
            let start = |setup: &Download| {
                let started = admin_start::start(setup);
                self.admin_refused.store(started.is_err(), Ordering::SeqCst);
                started
            };
            setup_move::update_as_admin(setup, &asset.sha256, &self.directory, &setup_move::AdminEnv { start: &start, streaming })
        })
    }

    fn admin_refused(&self) -> bool {
        self.admin_refused.load(Ordering::SeqCst)
    }

    fn started_elsewhere(&self, build: i64) {
        setup_move::mark_started_elsewhere(build, &self.directory);
    }

    fn is_newer(&self, manifest: Option<&Manifest>) -> bool {
        self.with(|u| u.is_newer(manifest))
    }

    fn was_rolled_back(&self, manifest: Option<&Manifest>) -> bool {
        self.with(|u| u.was_rolled_back(manifest))
    }

    fn forget_rolled_back(&self) {
        self.with(|u| u.forget_rolled_back())
    }

    fn relaunch(&self, argv: &[String]) -> io::Result<()> {
        crate::update_guard::launch(argv)
    }

    fn open_url(&self, url: &str) {
        crate::open_url(url);
    }
}

/// What a check or an install handed back from its thread.
enum Done {
    Checked { id: u64, result: Result<Option<Manifest>, String> },
    Progress(u64, u64),
    Installing,
    Installed(Result<(i64, InstallResult), String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    Downloading,
    Installing,
    /// Installed during a stream: restarts once it stops.
    RestartPending,
}

/// A stream that runs or is still starting: the camera and the phone's connection are in use either way.
fn in_use(host: &dyn Host) -> bool {
    host.is_streaming() || host.is_starting()
}

pub struct UpdatesPlugin {
    backend: Arc<dyn Backend>,
    /// The channel this copy was built for (version::channel()); "dev" never checks by itself.
    built_channel: String,
    pub channel: String,
    pub auto_check: bool,
    pub keep_portable: bool,
    last_check: f64,
    pub available: Option<Manifest>,
    /// The last manifest seen, newer or not.
    pub latest: Option<Manifest>,
    /// A newer build held back: it was undone for not starting.
    pub rolled_back: Option<Manifest>,
    checked: bool,
    error: String,
    check_id: u64,
    checking: bool,
    manual: bool,
    phase: Phase,
    relaunch_argv: Option<Vec<String>>,
    /// An update went in and waits for Telescope to be opened again; another one would replace the only version that is known to start.
    reopen_first: bool,
    progress: (u64, u64),
    cancel: Arc<AtomicBool>,
    done: Arc<Mutex<Vec<Done>>>,
    poster: Option<Arc<dyn Poster>>,
    /// The build being installed, for the folder it replaces to remember if the new copy never starts.
    install_build: i64,
    /// Whether a stream runs, for the install's thread (Python's host.is_streaming() from there); follows the bus.
    streaming: Arc<AtomicBool>,
    /// When the camera driver was last looked for in this folder, and what was found: reading the registry once is enough for a while.
    driver_here: Mutex<Option<(std::time::Instant, bool)>>,
    /// The person said No at the admin prompt of an update, or Windows didn't start it: the release page is offered until the next check or Try again.
    admin_declined: bool,
    /// The install running now goes through the setup as admin.
    updating_as_admin: bool,
}

impl Default for UpdatesPlugin {
    fn default() -> Self {
        Self::new(Arc::new(RealBackend::default()), version::channel())
    }
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

impl UpdatesPlugin {
    pub fn new(backend: Arc<dyn Backend>, built_channel: &str) -> Self {
        UpdatesPlugin {
            backend,
            built_channel: built_channel.into(),
            channel: Self::default_channel_for(built_channel).into(),
            auto_check: true,
            keep_portable: false,
            last_check: 0.0,
            available: None,
            latest: None,
            rolled_back: None,
            checked: false,
            error: String::new(),
            check_id: 0,
            checking: false,
            manual: false,
            phase: Phase::Idle,
            relaunch_argv: None,
            reopen_first: false,
            progress: (0, 0),
            cancel: Arc::new(AtomicBool::new(false)),
            done: Arc::new(Mutex::new(Vec::new())),
            poster: None,
            install_build: 0,
            streaming: Arc::new(AtomicBool::new(false)),
            driver_here: Mutex::new(None),
            admin_declined: false,
            updating_as_admin: false,
        }
    }

    /// Nightly builds follow nightly; stable and source builds follow stable.
    fn default_channel_for(built: &str) -> &'static str {
        if built == "nightly" { "nightly" } else { "stable" }
    }

    pub fn busy(&self) -> bool {
        self.checking || self.phase != Phase::Idle
    }

    /// Whether updating goes through the installer: an unzipped copy, not kept portable, with a setup to use.
    fn moves_on_update(&self) -> bool {
        let setup_offered = self.available.as_ref().is_some_and(|m| updates::setup_asset(m).is_some());
        setup_move::moves_on_update(self.keep_portable, setup_offered, self.backend.is_unzipped_copy(), || self.driver_in_app_folder())
    }

    /// Whether updating goes through the installer as admin: an install for all users that this copy can't write to, with a setup to use.
    fn updates_as_admin(&self) -> bool {
        self.available.as_ref().is_some_and(|m| updates::setup_asset(m).is_some()) && self.backend.needs_admin_update()
    }

    /// The backend's answer, remembered for half a minute since one refresh of the window asks more than once.
    fn driver_in_app_folder(&self) -> bool {
        let mut seen = self.driver_here.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, here)) = *seen {
            if at.elapsed() <= Duration::from_secs(30) {
                return here;
            }
        }
        let here = self.backend.driver_in_app_folder();
        *seen = Some((std::time::Instant::now(), here));
        here
    }

    /// Why updating has to go through the release page, or None.
    fn update_blocker(&self) -> Option<String> {
        if self.admin_declined {
            return Some(self.error.clone());
        }
        if self.moves_on_update() || self.updates_as_admin() { None } else { self.backend.blocker() }
    }

    pub fn status_text(&self, host: &dyn Host) -> (String, &'static str) {
        self.status_while(in_use(host))
    }

    fn status_while(&self, streaming: bool) -> (String, &'static str) {
        let with_version = |text: &str, m: &Manifest| tr(text).field("version", m.display_version());
        match self.phase {
            Phase::Downloading => {
                let (done, total) = self.progress;
                if let Some(percent) = (done * 100).checked_div(total) {
                    return (tr("Downloading {percent}%…").field("percent", percent.to_string()), "status_dim");
                }
                return (tr("Downloading…"), "status_dim");
            }
            Phase::Installing => return (tr("Installing…"), "status_dim"),
            Phase::RestartPending => return (tr("Updated. Telescope restarts when you stop streaming."), "status_ok"),
            Phase::Idle => {}
        }
        if self.backend.no_updates_yet() {
            return (tr("There are no Mac updates yet. Get new versions from the Telescope website."), "status_dim");
        }
        if self.checking {
            return (tr("Checking…"), "status_dim");
        }
        if !self.error.is_empty() {
            return (self.error.clone(), "status_err");
        }
        if let Some(m) = &self.available {
            let mut text = with_version("Telescope {version} is available.", m);
            if self.moves_on_update() {
                text = format!("{text} {}", tr("Updating also installs it for your user with a Start menu entry and removes this unzipped copy. Settings and paired phones carry over."));
            }
            if self.updates_as_admin() {
                text = format!("{text} {}", tr("Updating needs admin permission because Telescope is installed for all users."));
            }
            if let Some(blocker) = self.update_blocker() {
                return (format!("{text} {blocker}"), "status_warn");
            }
            if streaming {
                return (format!("{text} {}", tr("Stop streaming to update.")), "status_warn");
            }
            return (text, "status_ok");
        }
        if !self.checked {
            return (String::new(), "status_dim");
        }
        if let Some(m) = &self.rolled_back {
            return (with_version("Telescope {version} didn't start after updating and is held back. Try again?", m), "status_warn");
        }
        let nightly = self.channel == "nightly";
        if self.built_channel == "dev" {
            let mut text = tr("This is a source checkout. Update Telescope with git.");
            if let Some(m) = &self.latest {
                let latest = if nightly { "The latest nightly build is {version}." } else { "The latest stable build is {version}." };
                text = format!("{text} {}", with_version(latest, m));
            }
            return (text, "status_dim");
        }
        if self.latest.is_none() {
            return (if nightly { tr("There's no nightly release yet.") } else { tr("There's no stable release yet.") }, "status_dim");
        }
        (tr("You have the latest version."), "status_dim")
    }

    fn refresh(&self, host: &mut dyn Host) {
        let tip = self.available.as_ref().map(|m| tr("Telescope {version} is available").field("version", m.display_version()));
        host.set_ui_props("header", &json!({"shown": self.available.is_some(), "tip": tip.unwrap_or_default()}));
        host.set_ui_props(SECTION, &self.section_props(in_use(host)));
    }

    fn section_props(&self, streaming: bool) -> Value {
        let (status, kind) = self.status_while(streaming);
        let available = self.available.is_some();
        let blocker = if available { self.update_blocker() } else { None };
        json!({
            "version-text": version::display_version(),
            "channels": CHANNEL_LABELS.iter().map(|(_, label)| tr(label)).collect::<Vec<_>>(),
            "channel": CHANNEL_LABELS.iter().position(|(key, _)| *key == self.channel).unwrap_or(0),
            "auto": self.auto_check,
            "portable-shown": self.backend.is_unzipped_copy(),
            "portable": self.keep_portable,
            "status-text": status,
            "status-kind": kind,
            "busy": self.busy(),
            "actions-shown": available,
            "retry-shown": (self.rolled_back.is_some() && !available) || self.admin_declined,
            "update-text": if blocker.is_some() { tr("Open download page") } else { tr("Update and restart") },
            "update-enabled": !self.busy() && (blocker.is_some() || !streaming),
            "reset-shown": self.reset_shown(),
        })
    }

    pub fn open_updates(&mut self, host: &mut dyn Host) {
        host.open_settings("about");
        if !self.checked && !self.checking {
            self.check(host, true);
        }
    }

    /// What a Reset goes back to: the channel this build starts on, checking on and no portable copy. When the last check was stays.
    const RESET_KEPT: &'static [&'static str] = &["last_check"];

    fn defaults(&self) -> Value {
        json!({"channel": Self::default_channel_for(&self.built_channel), "auto_check": true, "last_check": self.last_check, "keep_portable": false})
    }

    fn reset_shown(&self) -> bool {
        off_default(&self.get_config(), &self.defaults(), Self::RESET_KEPT)
    }

    pub fn reset(&mut self, host: &mut dyn Host) {
        let cfg = reset_config(&self.get_config(), &self.defaults(), Self::RESET_KEPT);
        self.auto_check = cfg["auto_check"] != Value::Bool(false);
        self.keep_portable = cfg["keep_portable"] == Value::Bool(true);
        host.schedule_save();
        // A different channel looks for its newest version, as picking it does
        self.set_channel(host, cfg["channel"].as_str().unwrap_or("stable"));
        self.refresh(host);
    }

    /// Moves to channel and forgets the versions found on the old one.
    fn switch_channel(&mut self, channel: &str) {
        self.channel = channel.into();
        self.available = None;
        self.latest = None;
        self.rolled_back = None;
    }

    pub fn set_channel(&mut self, host: &mut dyn Host, channel: &str) {
        if !updates::CHANNELS.contains(&channel) || channel == self.channel {
            return;
        }
        self.switch_channel(channel);
        host.schedule_save();
        // One under way asks for the other channel's version, so its answer isn't waited for
        self.checking = false;
        self.check(host, true);
    }

    pub fn try_again(&mut self, host: &mut dyn Host) {
        if self.busy() {
            return;
        }
        self.backend.forget_rolled_back();
        self.rolled_back = None;
        self.admin_declined = false;
        self.check(host, true);
    }

    /// Once each launch, then daily while Telescope stays open.
    pub fn maybe_auto_check(&mut self, host: &mut dyn Host) {
        if !self.auto_check || self.built_channel == "dev" || self.busy() {
            return;
        }
        // A last check in the future is from a clock that has been put right since
        if !self.checked || !(0.0..CHECK_INTERVAL_S).contains(&(now() - self.last_check)) {
            self.check(host, false);
        }
    }

    pub fn check(&mut self, host: &mut dyn Host, manual: bool) {
        if self.busy() {
            return;
        }
        if self.backend.no_updates_yet() {
            self.refresh(host);
            return;
        }
        self.check_id += 1;
        self.checking = true;
        self.manual = manual;
        self.error.clear();
        self.admin_declined = false;
        self.refresh(host);
        let (backend, id, channel) = (self.backend.clone(), self.check_id, self.channel.clone());
        self.run(host, move |push| {
            let result = catch_unwind(AssertUnwindSafe(|| backend.fetch(&channel))).unwrap_or_else(|_| {
                log::error!("Update check failed");
                Err(tr("Couldn't check for updates."))
            });
            push(Done::Checked { id, result });
        });
    }

    /// Runs work on a thread of its own (or right away for a backend that says so); what it pushes reaches drain on the host thread.
    fn run(&mut self, host: &mut dyn Host, work: impl FnOnce(&dyn Fn(Done)) + Send + 'static) {
        let (queue, poster) = (self.done.clone(), self.poster.clone());
        let push = move |d: Done| {
            queue.lock().unwrap_or_else(|e| e.into_inner()).push(d);
            if let Some(p) = &poster {
                p.post(DONE, Value::Null);
            }
        };
        if self.backend.threaded() {
            std::thread::spawn(move || {
                // Looking for or fetching an update can wait for a busy computer
                telescope_core::priority::behind_the_frames_unless_testing();
                work(&push)
            });
        } else {
            let queue = self.done.clone();
            work(&move |d| queue.lock().unwrap_or_else(|e| e.into_inner()).push(d));
            self.drain(host);
        }
    }

    fn drain(&mut self, host: &mut dyn Host) {
        let done: Vec<Done> = std::mem::take(&mut *self.done.lock().unwrap_or_else(|e| e.into_inner()));
        for d in done {
            match d {
                Done::Checked { id, result } => self.on_checked(host, id, result),
                Done::Progress(done, total) => {
                    self.progress = (done, total);
                    self.refresh(host);
                }
                Done::Installing => {
                    self.phase = Phase::Installing;
                    self.refresh(host);
                }
                Done::Installed(result) => self.on_installed(host, result),
            }
        }
    }

    fn on_checked(&mut self, host: &mut dyn Host, id: u64, result: Result<Option<Manifest>, String>) {
        if id != self.check_id {
            return;
        }
        self.checking = false;
        match result {
            // A background check fails quietly (offline is normal); only a check you asked for says so
            Err(error) => self.error = if self.manual { error } else { String::new() },
            Ok(manifest) => {
                self.checked = true;
                self.last_check = now();
                host.schedule_save();
                let newer = !self.reopen_first && self.backend.is_newer(manifest.as_ref()) && manifest.as_ref().is_some_and(|m| self.backend.asset(m).is_some());
                self.available = if newer { manifest.clone() } else { None };
                self.rolled_back = if self.backend.was_rolled_back(manifest.as_ref()) { manifest.clone() } else { None };
                self.latest = manifest;
            }
        }
        self.refresh(host);
    }

    pub fn open_notes(&self) {
        let target = self.available.as_ref().or(self.latest.as_ref());
        self.backend.open_url(&target.map(|m| m.notes.clone()).filter(|n| !n.is_empty()).unwrap_or_else(releases_url));
    }

    pub fn update_now(&mut self, host: &mut dyn Host) {
        let Some(manifest) = self.available.clone() else { return };
        if self.busy() {
            return;
        }
        if self.update_blocker().is_some() {
            self.backend.open_url(&if manifest.notes.is_empty() { releases_url() } else { manifest.notes });
            return;
        }
        if in_use(host) {
            self.refresh(host);
            return;
        }
        let via_setup = self.moves_on_update();
        let as_admin = !via_setup && self.updates_as_admin();
        self.updating_as_admin = as_admin;
        let chosen = if via_setup || as_admin { updates::setup_asset(&manifest) } else { self.backend.asset(&manifest) };
        let Some(asset) = chosen.cloned() else { return };
        self.phase = Phase::Downloading;
        self.progress = (0, asset.size);
        self.error.clear();
        self.cancel.store(false, Ordering::SeqCst);
        self.streaming.store(false, Ordering::SeqCst);
        self.refresh(host);
        let (backend, cancel, stream) = (self.backend.clone(), self.cancel.clone(), self.streaming.clone());
        self.run(host, move |push| {
            let mut progress = |p: Option<(u64, u64)>| push(p.map_or(Done::Installing, |(d, t)| Done::Progress(d, t)));
            let cancelled = || cancel.load(Ordering::SeqCst);
            let streaming = || stream.load(Ordering::SeqCst);
            let result = catch_unwind(AssertUnwindSafe(|| {
                if as_admin {
                    backend.install_as_admin(&manifest, &asset, &mut progress, &cancelled, &streaming)
                } else if via_setup {
                    backend.install_via_setup(&manifest, &asset, &mut progress, &cancelled, &streaming)
                } else {
                    backend.install(&manifest, &asset, &mut progress, &cancelled, &streaming)
                }
            })).unwrap_or_else(|_| {
                log::error!("Update failed");
                Err(tr("The update failed."))
            });
            push(Done::Installed(result));
        });
    }

    fn on_installed(&mut self, host: &mut dyn Host, result: Result<(i64, InstallResult), String>) {
        let result = match result {
            Ok((build, r)) => {
                self.install_build = build;
                r
            }
            Err(error) => {
                self.phase = Phase::Idle;
                self.admin_declined = self.updating_as_admin && self.backend.admin_refused();
                self.error = error;
                self.refresh(host);
                return;
            }
        };
        if !result.skipped.is_empty() {
            log::warn!("Files in use kept their old version: {}", result.skipped.join(", "));
        }
        if result.relaunch.is_empty() {
            // The setup, started as admin, restarts Telescope itself once it has replaced the files
            host.quit_app(&self.quit_reason());
            return;
        }
        if in_use(host) {
            // Started (say, by an app opening the camera) while it downloaded: don't cut the stream off
            self.phase = Phase::RestartPending;
            self.relaunch_argv = Some(result.relaunch);
            self.refresh(host);
            return;
        }
        self.restart_into(host, &result.relaunch);
    }

    fn on_stream_stopped(&mut self, host: &mut dyn Host) {
        if self.phase == Phase::RestartPending && self.relaunch_argv.is_some() && !host.is_restarting() && !in_use(host) {
            self.phase = Phase::Installing;
            // After the stop that brought this has finished; quitting stops again, so only once
            host.schedule(0, "restart");
            return;
        }
        self.refresh(host);
    }

    fn quit_reason(&self) -> String {
        format!("Restarting to finish the update to build {}", self.install_build)
    }

    fn restart_into(&mut self, host: &mut dyn Host, argv: &[String]) {
        if let Err(e) = self.backend.relaunch(argv) {
            // The new version is in place; staying open beats quitting with nothing to replace us
            log::error!("Couldn't restart after the update: {e}");
            self.phase = Phase::Idle;
            (self.reopen_first, self.available) = (true, None);
            self.error = tr("Updated. Close and reopen Telescope to finish.");
            self.refresh(host);
            return;
        }
        if argv.iter().any(|a| a == setup_move::MOVED_FROM) {
            // The installed copy is starting now
            self.backend.started_elsewhere(self.install_build);
        }
        host.quit_app(&self.quit_reason());
    }
}

impl Plugin for UpdatesPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: "updates".into(),
            title: n_("Updates").into(),
            about: n_("Check for new versions of Telescope and install them.").into(),
            category: "extras".into(),
            icon: "update".into(),
            required: true,
            header_side: "right".into(),
            ..Default::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.poster = host.poster();
        host.schedule(FIRST_CHECK_MS, "first");
        host.schedule(TICK_MS, "tick");
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.cancel.store(true, Ordering::SeqCst);
        host.cancel_schedule("first");
        host.cancel_schedule("tick");
        self.poster = None;
    }

    fn on_stream_start_began(&mut self, _host: &mut dyn Host) {
        // Heard before the phone wakes: the event for the same moment is queued behind the wake's own thread
        self.streaming.store(true, Ordering::SeqCst);
    }

    fn on_stream_starting(&mut self, _host: &mut dyn Host) {
        // The install's thread must not stop adb under a stream that is opening
        self.streaming.store(true, Ordering::SeqCst);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        match event {
            Event::TimerFired { token, .. } if token == "first" => self.maybe_auto_check(host),
            Event::TimerFired { token, .. } if token == "tick" => {
                host.schedule(TICK_MS, "tick");
                self.maybe_auto_check(host);
            }
            Event::TimerFired { token, .. } if token == "restart" => {
                if self.relaunch_argv.is_some() && in_use(host) {
                    // A stream began since the stop that brought this: its own stop brings it again
                    self.phase = Phase::RestartPending;
                    self.refresh(host);
                } else if let Some(argv) = self.relaunch_argv.take() {
                    self.restart_into(host, &argv);
                }
            }
            Event::Posted { token, .. } if token == DONE => self.drain(host),
            Event::UpdateRequested => self.open_updates(host),
            Event::StreamStartBegan => {
                // From the first moment of a start, the phone's wake included, so a download that ends meanwhile leaves adb alone
                self.streaming.store(true, Ordering::SeqCst);
                self.refresh(host);
            }
            Event::StreamStarted { .. } => {
                self.streaming.store(in_use(host), Ordering::SeqCst);
                self.refresh(host);
            }
            Event::StreamStartFailed => {
                self.streaming.store(in_use(host), Ordering::SeqCst);
                self.on_stream_stopped(host);
            }
            Event::StreamStopped => {
                self.streaming.store(in_use(host), Ordering::SeqCst);
                self.on_stream_stopped(host);
            }
            _ => {}
        }
    }

    fn header_widget(&mut self) -> Option<UiSpec> {
        Some(UiSpec { source: SlintSource::Text(UI.into()), component: "UpdateButton".into(), props: json!({"shown": false, "tip": ""}) })
    }

    fn settings_sections(&mut self) -> Vec<SettingsSection> {
        vec![SettingsSection {
            id: SECTION.into(),
            tab: "about".into(),
            ui: UiSpec { source: SlintSource::Text(UI.into()), component: "UpdatesSettings".into(), props: self.section_props(false) },
            order: 0,
            tab_title: String::new(),
            keywords: String::new(),
            footer: None,
        }]
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        match (event.ui.as_str(), event.callback.as_str()) {
            ("header", "clicked") => self.open_updates(host),
            (SECTION, "check-now") => self.check(host, true),
            (SECTION, "reset-clicked") => self.reset(host),
            (SECTION, "channel-picked") => {
                let i = event.args.first().and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some((key, _)) = CHANNEL_LABELS.get(i) {
                    self.set_channel(host, key);
                }
                self.refresh(host);
            }
            (SECTION, "auto-toggled") => {
                self.auto_check = event.args.first().and_then(Value::as_bool).unwrap_or(true);
                host.schedule_save();
                self.refresh(host);
            }
            (SECTION, "portable-toggled") => {
                self.keep_portable = event.args.first().and_then(Value::as_bool).unwrap_or(false);
                host.schedule_save();
                self.refresh(host);
            }
            (SECTION, "update") => self.update_now(host),
            (SECTION, "notes") => self.open_notes(),
            (SECTION, "retry") => self.try_again(host),
            _ => {}
        }
    }

    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        use telescope_core::settings::SettingSpec;
        vec![
            SettingSpec::switch("auto_check", "Whether Telescope looks for updates by itself", true),
        ]
    }

    fn get_config(&self) -> Value {
        json!({"channel": self.channel, "auto_check": self.auto_check, "last_check": self.last_check, "keep_portable": self.keep_portable})
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        let channel = cfg.get("channel").and_then(Value::as_str).filter(|c| updates::CHANNELS.contains(c));
        let channel = channel.unwrap_or(Self::default_channel_for(&self.built_channel));
        if channel != self.channel {
            self.switch_channel(channel);
        }
        self.auto_check = cfg.get("auto_check") != Some(&Value::Bool(false));
        self.keep_portable = cfg.get("keep_portable") == Some(&Value::Bool(true));
        self.last_check = cfg.get("last_check").and_then(Value::as_f64).unwrap_or(0.0);
        Ok(())
    }

    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.set_config(cfg)?;
        self.refresh(host);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use telescope_core::testing::FakeHost;

    #[test]
    fn default_channel_follows_the_build() {
        assert_eq!(UpdatesPlugin::default_channel_for("nightly"), "nightly");
        assert_eq!(UpdatesPlugin::default_channel_for("dev"), "stable");
        assert_eq!(UpdatesPlugin::default_channel_for("stable"), "stable");
        assert_eq!(crate::version::channel(), "dev");
    }

    fn asset(name: &str) -> Asset {
        Asset { name: name.into(), url: "https://x".into(), sha256: "a".repeat(64), size: 10 }
    }

    fn manifest(version: &str, build: i64, notes: &str) -> Manifest {
        let assets: BTreeMap<String, Asset> = [updates::LINUX_ASSET, updates::WINDOWS_ASSET].iter().map(|n| (n.to_string(), asset(n))).collect();
        Manifest { version: version.into(), build, channel: "nightly".into(), version_name: String::new(), notes: notes.into(), protocol: 2, assets }
    }

    fn newer() -> Manifest {
        manifest("0.6.0", 200, "https://notes")
    }

    #[derive(Default)]
    struct Fake {
        result: Mutex<Option<Result<Option<Manifest>, String>>>,
        channels: Mutex<Vec<String>>,
        installed: Mutex<Option<Result<(i64, InstallResult), String>>>,
        installs: Mutex<u32>,
        relaunched: Mutex<Vec<Vec<String>>>,
        relaunch_fails: AtomicBool,
        blocker: Mutex<Option<String>>,
        opened: Mutex<Vec<String>>,
        /// This copy's folder, where a rolled-back build leaves its marker.
        directory: PathBuf,
        windows: AtomicBool,
        /// A system with no updater yet (a Mac).
        no_updates: AtomicBool,
        unzipped: AtomicBool,
        driver_here: AtomicBool,
        driver_asked: Mutex<u32>,
        fetch_panics: AtomicBool,
        install_panics: AtomicBool,
        /// (asset name, through the installer) for each install.
        asked_for: Mutex<Vec<(String, bool)>>,
        started_from: Mutex<Vec<i64>>,
        /// An install for all users in a folder this copy can't write to.
        needs_admin: AtomicBool,
        /// What the next install as admin ends in (the default is a setup started, which has nothing to relaunch).
        admin_result: Mutex<Option<Result<(i64, InstallResult), String>>>,
        admin_asked: Mutex<Vec<String>>,
        /// Windows didn't start the setup as admin in the last install as admin.
        admin_refused: AtomicBool,
    }

    static NO_NETWORK: Served = Served(Vec::new());

    impl Fake {
        /// The running build is 150, version::BUILD in Python's env fixture.
        fn updates(&self) -> Updates<'_> {
            Updates { opener: &NO_NETWORK, build: 150, directory: self.directory.clone() }
        }
    }

    impl Backend for Fake {
        fn fetch(&self, channel: &str) -> Result<Option<Manifest>, String> {
            self.channels.lock().unwrap().push(channel.into());
            assert!(!self.fetch_panics.load(Ordering::SeqCst), "a bug in the check");
            self.result.lock().unwrap().clone().unwrap_or_else(|| Ok(Some(newer())))
        }
        fn install(&self, _m: &Manifest, a: &Asset, _p: Progress, _c: &dyn Fn() -> bool, _s: &dyn Fn() -> bool) -> Result<(i64, InstallResult), String> {
            *self.installs.lock().unwrap() += 1;
            assert!(!self.install_panics.load(Ordering::SeqCst), "a bug in the install");
            self.asked_for.lock().unwrap().push((a.name.clone(), false));
            self.installed.lock().unwrap().take().unwrap_or_else(|| Ok((200, InstallResult { relaunch: vec!["start.sh".into(), "--after-update".into()], skipped: vec![] })))
        }
        fn blocker(&self) -> Option<String> {
            self.blocker.lock().unwrap().clone()
        }
        fn is_newer(&self, m: Option<&Manifest>) -> bool {
            self.updates().is_newer(m)
        }
        fn was_rolled_back(&self, m: Option<&Manifest>) -> bool {
            self.updates().was_rolled_back(m)
        }
        fn forget_rolled_back(&self) {
            self.updates().forget_rolled_back()
        }
        fn windows(&self) -> bool {
            self.windows.load(Ordering::SeqCst)
        }
        fn no_updates_yet(&self) -> bool {
            self.no_updates.load(Ordering::SeqCst)
        }
        fn relaunch(&self, argv: &[String]) -> io::Result<()> {
            if self.relaunch_fails.load(Ordering::SeqCst) {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "blocked"));
            }
            self.relaunched.lock().unwrap().push(argv.to_vec());
            Ok(())
        }
        fn open_url(&self, url: &str) {
            self.opened.lock().unwrap().push(url.into());
        }
        fn threaded(&self) -> bool {
            false
        }
        fn is_unzipped_copy(&self) -> bool {
            self.unzipped.load(Ordering::SeqCst)
        }
        fn driver_in_app_folder(&self) -> bool {
            *self.driver_asked.lock().unwrap() += 1;
            self.driver_here.load(Ordering::SeqCst)
        }
        fn install_via_setup(&self, m: &Manifest, a: &Asset, p: Progress, c: &dyn Fn() -> bool, s: &dyn Fn() -> bool) -> Result<(i64, InstallResult), String> {
            let result = self.install(m, a, p, c, s);
            self.asked_for.lock().unwrap().last_mut().unwrap().1 = true;
            result
        }
        fn started_elsewhere(&self, build: i64) {
            self.started_from.lock().unwrap().push(build);
        }
        fn needs_admin_update(&self) -> bool {
            self.needs_admin.load(Ordering::SeqCst)
        }
        fn admin_refused(&self) -> bool {
            self.admin_refused.load(Ordering::SeqCst)
        }
        fn install_as_admin(&self, _m: &Manifest, a: &Asset, _p: Progress, _c: &dyn Fn() -> bool, _s: &dyn Fn() -> bool) -> Result<(i64, InstallResult), String> {
            self.admin_asked.lock().unwrap().push(a.name.clone());
            self.admin_result.lock().unwrap().take().unwrap_or_else(|| Ok((200, InstallResult { relaunch: Vec::new(), skipped: Vec::new() })))
        }
    }

    fn env() -> (UpdatesPlugin, FakeHost, Arc<Fake>) {
        let fake = Arc::new(Fake { directory: telescope_core::testing::scratch_dir("updates-plugin"), ..Fake::default() });
        let mut plugin = UpdatesPlugin::new(fake.clone(), "nightly");
        let mut host = FakeHost::default();
        plugin.setup(&mut host);
        (plugin, host, fake)
    }

    fn button_shown(host: &FakeHost) -> bool {
        last_props(host, "header")["shown"] == true
    }

    fn last_props(host: &FakeHost, ui: &str) -> Value {
        let prefix = format!("set_ui_props {ui} ");
        host.calls.iter().rev().find_map(|c| c.strip_prefix(&prefix)).map(|j| serde_json::from_str(j).unwrap()).unwrap_or(Value::Null)
    }

    fn quits(host: &FakeHost) -> usize {
        host.calls.iter().filter(|c| c.starts_with("quit_app")).count()
    }

    #[test]
    fn a_newer_build_shows_the_update_button() {
        let (mut plugin, mut host, fake) = env();
        assert_eq!(plugin.header_widget().unwrap().props["shown"], false);
        assert!(!button_shown(&host));
        assert!(host.is_scheduled("first") && host.is_scheduled("tick"));
        plugin.on_event(&mut host, &Event::TimerFired { owner: "updates".into(), token: "first".into() });
        assert_eq!(*fake.channels.lock().unwrap(), vec!["nightly"]);
        assert!(button_shown(&host));
        assert!(last_props(&host, "header")["tip"].as_str().unwrap().contains("0.6.0 nightly 200"));
    }

    #[test]
    fn a_channel_picked_during_a_check_doesnt_offer_the_other_channels_version() {
        let (mut plugin, mut host, fake) = env();
        // Stable has nothing newer
        *fake.result.lock().unwrap() = Some(Ok(None));
        // A check of nightly is on its way
        plugin.check_id += 1;
        plugin.checking = true;
        let id = plugin.check_id;
        plugin.set_channel(&mut host, "stable");
        plugin.on_checked(&mut host, id, Ok(Some(newer())));
        assert_eq!(plugin.channel, "stable");
        assert_eq!(*fake.channels.lock().unwrap(), vec!["stable"]);
        assert!(plugin.available.is_none(), "on stable, {:?} is offered", plugin.status_text(&host));
    }

    #[test]
    fn reset_puts_the_channel_and_checking_back_and_keeps_the_last_check() {
        let (mut plugin, mut host, _fake) = env();
        plugin.set_config(&json!({"channel": "stable", "auto_check": false, "keep_portable": true, "last_check": 1234.0})).unwrap();
        assert!(plugin.reset_shown());
        plugin.reset(&mut host);
        let default = plugin.built_channel.clone();
        assert_eq!(plugin.get_config(), json!({"channel": default, "auto_check": true, "last_check": plugin.last_check, "keep_portable": false}));
        assert!(plugin.last_check >= 1234.0);
        assert!(!plugin.reset_shown());
        assert_eq!(last_props(&host, SECTION)["reset-shown"], false);
        assert!(host.calls.iter().any(|c| c == "schedule_save"));
    }

    #[test]
    fn the_daily_check_waits_a_day_and_skips_source_checkouts() {
        let (mut plugin, mut host, fake) = env();
        plugin.maybe_auto_check(&mut host);
        plugin.maybe_auto_check(&mut host);
        assert_eq!(fake.channels.lock().unwrap().len(), 1);
        plugin.last_check = 0.0;
        plugin.built_channel = "dev".into();
        plugin.maybe_auto_check(&mut host);
        assert_eq!(fake.channels.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_clock_put_back_doesnt_stop_the_daily_check() {
        let (mut plugin, mut host, fake) = env();
        plugin.maybe_auto_check(&mut host);
        plugin.last_check = now() + 365.0 * 86400.0;
        plugin.maybe_auto_check(&mut host);
        assert_eq!(fake.channels.lock().unwrap().len(), 2);
    }

    #[test]
    fn each_launch_checks_even_if_the_last_check_was_recent() {
        let (mut plugin, mut host, fake) = env();
        plugin.set_config(&json!({"last_check": now() - 60.0})).unwrap();
        plugin.maybe_auto_check(&mut host);
        assert_eq!(*fake.channels.lock().unwrap(), vec!["nightly"]);
        plugin.maybe_auto_check(&mut host);
        assert_eq!(fake.channels.lock().unwrap().len(), 1);
    }

    #[test]
    fn background_failures_stay_quiet_but_a_manual_check_explains() {
        let (mut plugin, mut host, fake) = env();
        *fake.result.lock().unwrap() = Some(Err("Couldn't check for updates. Check the internet connection.".into()));
        plugin.check(&mut host, false);
        assert_eq!(plugin.status_text(&host), (String::new(), "status_dim"));
        assert!(!button_shown(&host));
        plugin.check(&mut host, true);
        assert_eq!(plugin.status_text(&host).1, "status_err");
    }

    #[test]
    fn a_launch_without_internet_checks_again_on_the_next_tick() {
        let (mut plugin, mut host, fake) = env();
        *fake.result.lock().unwrap() = Some(Err("Couldn't check for updates. Check the internet connection.".into()));
        plugin.maybe_auto_check(&mut host);
        assert_eq!(plugin.last_check, 0.0);
        *fake.result.lock().unwrap() = None;
        plugin.on_event(&mut host, &Event::TimerFired { owner: "updates".into(), token: "tick".into() });
        assert_eq!(fake.channels.lock().unwrap().len(), 2);
        assert!(button_shown(&host));
        assert!(host.is_scheduled("tick"));
    }

    #[test]
    fn a_mac_says_there_are_no_updates_yet_and_asks_nothing() {
        let (mut plugin, mut host, fake) = env();
        fake.no_updates.store(true, Ordering::SeqCst);
        plugin.check(&mut host, true);
        assert_eq!(plugin.status_text(&host), ("There are no Mac updates yet. Get new versions from the Telescope website.".into(), "status_dim"));
        assert!(fake.channels.lock().unwrap().is_empty());
        assert!(!button_shown(&host));
    }

    #[test]
    fn up_to_date_and_no_release_yet() {
        let (mut plugin, mut host, fake) = env();
        *fake.result.lock().unwrap() = Some(Ok(Some(manifest("0.5.0", 150, ""))));
        plugin.check(&mut host, true);
        assert_eq!(plugin.status_text(&host).0, "You have the latest version.");
        assert!(!button_shown(&host));
        *fake.result.lock().unwrap() = Some(Ok(None));
        plugin.set_channel(&mut host, "stable");
        assert_eq!(fake.channels.lock().unwrap().last().unwrap(), "stable");
        assert_eq!(plugin.status_text(&host).0, "There's no stable release yet.");
    }

    #[test]
    fn updating_downloads_installs_relaunches_and_quits() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        plugin.update_now(&mut host);
        assert_eq!(*fake.relaunched.lock().unwrap(), vec![vec!["start.sh".to_string(), "--after-update".into()]]);
        assert_eq!(quits(&host), 1);
    }

    // An unzipped Windows copy updates through the installer

    fn with_setup() -> Manifest {
        let mut m = newer();
        m.assets.insert(updates::WINDOWS_SETUP_ASSET.into(), asset(updates::WINDOWS_SETUP_ASSET));
        m
    }

    /// An unzipped copy whose camera driver is in Program Files, with a release that has the setup.
    fn unzipped_env() -> (UpdatesPlugin, FakeHost, Arc<Fake>) {
        let (plugin, host, fake) = env();
        fake.unzipped.store(true, Ordering::SeqCst);
        fake.windows.store(true, Ordering::SeqCst); // so the in-place route picks the Windows zip
        *fake.result.lock().unwrap() = Some(Ok(Some(with_setup())));
        (plugin, host, fake)
    }

    /// An install for all users in Program Files, which this copy can't write to, with a release that has the setup.
    fn all_users_env() -> (UpdatesPlugin, FakeHost, Arc<Fake>) {
        let (plugin, host, fake) = env();
        fake.windows.store(true, Ordering::SeqCst);
        fake.needs_admin.store(true, Ordering::SeqCst);
        *fake.blocker.lock().unwrap() = Some("Telescope can't update itself in a folder that isn't writable.".into());
        *fake.result.lock().unwrap() = Some(Ok(Some(with_setup())));
        (plugin, host, fake)
    }

    #[test]
    fn an_all_users_install_updates_through_the_setup_as_admin_and_quits_for_it() {
        let (mut plugin, mut host, fake) = all_users_env();
        plugin.check(&mut host, false);
        assert!(plugin.updates_as_admin() && !plugin.moves_on_update());
        assert!(plugin.status_text(&host).0.contains("needs admin permission"));
        // The folder isn't writable, yet that isn't a blocker: the setup does the work
        assert_eq!(plugin.update_blocker(), None);
        assert_eq!(last_props(&host, "updates")["update-text"], "Update and restart");
        plugin.update_now(&mut host);
        assert_eq!(*fake.admin_asked.lock().unwrap(), vec![updates::WINDOWS_SETUP_ASSET.to_string()]);
        assert!(fake.asked_for.lock().unwrap().is_empty(), "nothing was swapped in place");
        // The setup restarts Telescope itself
        assert_eq!(quits(&host), 1);
        assert!(host.calls.contains(&"quit_app Restarting to finish the update to build 200".to_string()), "the log says what for");
        assert!(fake.relaunched.lock().unwrap().is_empty());
    }

    #[test]
    fn saying_no_at_the_admin_prompt_says_so_offers_the_release_page_and_can_be_retried() {
        let (mut plugin, mut host, fake) = all_users_env();
        plugin.check(&mut host, false);
        *fake.admin_result.lock().unwrap() = Some(Err(setup_move::declined_text()));
        fake.admin_refused.store(true, Ordering::SeqCst);
        plugin.update_now(&mut host);
        assert_eq!(quits(&host), 0);
        assert_eq!(plugin.status_text(&host), (setup_move::declined_text(), "status_err"));
        let props = last_props(&host, "updates");
        assert_eq!((props["busy"].clone(), props["update-text"].clone(), props["retry-shown"].clone()), (false.into(), "Open download page".into(), true.into()));
        // The button now opens the release page instead of asking again
        plugin.update_now(&mut host);
        assert_eq!(*fake.opened.lock().unwrap(), vec!["https://notes".to_string()]);
        assert_eq!(fake.admin_asked.lock().unwrap().len(), 1);
        // Try again checks once more and the update is offered as before
        plugin.try_again(&mut host);
        assert!(!plugin.admin_declined);
        assert_eq!(last_props(&host, "updates")["update-text"], "Update and restart");
        plugin.update_now(&mut host);
        assert_eq!(fake.admin_asked.lock().unwrap().len(), 2);
        assert_eq!(quits(&host), 1);
    }

    #[test]
    fn a_failure_before_the_setup_ran_is_a_message_and_the_update_can_be_tried_again() {
        let (mut plugin, mut host, fake) = all_users_env();
        plugin.check(&mut host, false);
        // The download failed: the setup never got to ask for admin
        *fake.admin_result.lock().unwrap() = Some(Err("The download failed. Check the internet connection and try again.".into()));
        plugin.update_now(&mut host);
        assert_eq!(plugin.status_text(&host), ("The download failed. Check the internet connection and try again.".to_string(), "status_err"));
        assert!(!plugin.admin_declined);
        assert_eq!(last_props(&host, "updates")["update-text"], "Update and restart");
        // Windows couldn't start the setup as admin: the release page is offered, as after a No
        *fake.admin_result.lock().unwrap() = Some(Err(setup_move::not_started_text()));
        fake.admin_refused.store(true, Ordering::SeqCst);
        plugin.update_now(&mut host);
        assert_eq!(plugin.status_text(&host), (setup_move::not_started_text(), "status_err"));
        assert_eq!(last_props(&host, "updates")["update-text"], "Open download page");
    }

    #[test]
    fn an_all_users_install_without_a_setup_in_the_release_gets_the_release_page() {
        let (mut plugin, mut host, fake) = all_users_env();
        *fake.result.lock().unwrap() = Some(Ok(Some(newer())));
        plugin.check(&mut host, false);
        assert!(!plugin.updates_as_admin());
        assert!(plugin.update_blocker().is_some());
        assert_eq!(last_props(&host, "updates")["update-text"], "Open download page");
    }

    #[test]
    fn a_per_user_install_updates_in_place_with_no_prompt() {
        let (mut plugin, mut host, fake) = env();
        fake.windows.store(true, Ordering::SeqCst);
        *fake.result.lock().unwrap() = Some(Ok(Some(with_setup())));
        plugin.check(&mut host, false);
        assert!(!plugin.updates_as_admin());
        plugin.update_now(&mut host);
        assert!(fake.admin_asked.lock().unwrap().is_empty());
        assert_eq!(*fake.asked_for.lock().unwrap(), vec![(updates::WINDOWS_ASSET.to_string(), false)]);
    }

    #[test]
    fn an_unzipped_copy_updates_through_the_installer_and_says_so() {
        let (mut plugin, mut host, fake) = unzipped_env();
        plugin.check(&mut host, false);
        assert!(plugin.moves_on_update());
        assert!(plugin.status_text(&host).0.contains("installs it for your user"));
        // The installer needs no writable folder, so a move has no blocker
        *fake.blocker.lock().unwrap() = Some("Telescope's folder isn't writable.".into());
        assert_eq!(plugin.update_blocker(), None);
        plugin.update_now(&mut host);
        assert_eq!(*fake.asked_for.lock().unwrap(), vec![(updates::WINDOWS_SETUP_ASSET.to_string(), true)]);
    }

    #[test]
    fn keeping_it_portable_updates_in_place_with_the_zip() {
        let (mut plugin, mut host, fake) = unzipped_env();
        plugin.check(&mut host, false);
        assert_eq!(last_props(&host, SECTION)["portable-shown"], true);
        plugin.on_ui(&mut host, &UiEvent { ui: SECTION.into(), callback: "portable-toggled".into(), args: vec![json!(true)] });
        assert!(plugin.keep_portable && !plugin.moves_on_update());
        assert!(!plugin.status_text(&host).0.contains("installs it for your user"));
        plugin.update_now(&mut host);
        assert_eq!(*fake.asked_for.lock().unwrap(), vec![("Telescope-windows-portable.zip".to_string(), false)]);
    }

    #[test]
    fn no_move_without_a_setup_or_with_the_driver_in_this_folder() {
        let (mut plugin, mut host, fake) = unzipped_env();
        *fake.result.lock().unwrap() = Some(Ok(Some(newer()))); // from before the installer
        plugin.check(&mut host, false);
        assert!(!plugin.moves_on_update());
        *fake.result.lock().unwrap() = Some(Ok(Some(with_setup())));
        plugin.check(&mut host, false);
        fake.driver_here.store(true, Ordering::SeqCst); // deleting this folder would take the camera
        plugin.driver_here = Mutex::new(None);
        assert!(!plugin.moves_on_update());
        plugin.update_now(&mut host);
        assert!(!fake.asked_for.lock().unwrap()[0].1);
    }

    #[test]
    fn an_installed_copy_never_moves_and_hides_the_portable_switch() {
        let (mut plugin, mut host, fake) = unzipped_env();
        fake.unzipped.store(false, Ordering::SeqCst);
        plugin.check(&mut host, false);
        assert!(!plugin.moves_on_update());
        assert_eq!(last_props(&host, SECTION)["portable-shown"], false);
        fake.unzipped.store(true, Ordering::SeqCst);
        plugin.refresh(&mut host);
        assert_eq!(last_props(&host, SECTION)["portable-shown"], true);
    }

    #[test]
    fn the_camera_driver_check_is_remembered_for_half_a_minute() {
        let (mut plugin, mut host, fake) = unzipped_env();
        plugin.check(&mut host, false);
        let before = *fake.driver_asked.lock().unwrap();
        assert!(plugin.moves_on_update() && plugin.moves_on_update());
        assert_eq!(*fake.driver_asked.lock().unwrap(), before.max(1), "asked once for both");
        let asked = *fake.driver_asked.lock().unwrap();
        *plugin.driver_here.lock().unwrap() = Some((std::time::Instant::now() - Duration::from_secs(31), false));
        plugin.moves_on_update();
        assert_eq!(*fake.driver_asked.lock().unwrap(), asked + 1);
    }

    #[test]
    fn the_installed_copy_starting_marks_the_old_folder_with_the_build() {
        let (mut plugin, mut host, fake) = unzipped_env();
        plugin.check(&mut host, false);
        *fake.installed.lock().unwrap() = Some(Ok((200, InstallResult {
            relaunch: vec!["new/TelescopeDesktop.exe".into(), "--after-update".into(), setup_move::MOVED_FROM.into(), "old".into()],
            skipped: vec![],
        })));
        plugin.update_now(&mut host);
        assert_eq!(*fake.started_from.lock().unwrap(), vec![200]);
        assert_eq!(quits(&host), 1);
    }

    #[test]
    fn an_in_place_update_marks_nothing() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        plugin.update_now(&mut host);
        assert!(fake.started_from.lock().unwrap().is_empty());
    }

    #[test]
    fn an_update_that_cant_restart_stays_open_and_says_so() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        fake.relaunch_fails.store(true, Ordering::SeqCst);
        plugin.update_now(&mut host);
        assert_eq!(quits(&host), 0);
        assert!(!plugin.busy());
        assert!(plugin.status_text(&host).0.contains("reopen Telescope"));
        // Another update now would throw away the version from before, which a roll-back needs
        let installs = *fake.installs.lock().unwrap();
        plugin.update_now(&mut host);
        plugin.check(&mut host, false);
        plugin.update_now(&mut host);
        assert_eq!((*fake.installs.lock().unwrap(), installs), (1, 1));
    }

    #[test]
    fn an_update_that_lands_during_a_stream_restarts_only_once_it_stops() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        plugin.phase = Phase::Downloading;
        host.streaming = true;
        plugin.on_installed(&mut host, Ok((200, InstallResult { relaunch: vec!["start.sh".into()], skipped: vec![] })));
        assert!(fake.relaunched.lock().unwrap().is_empty() && quits(&host) == 0);
        assert!(plugin.status_text(&host).0.contains("when you stop streaming"));
        host.streaming = false;
        plugin.on_event(&mut host, &Event::StreamStopped);
        plugin.on_event(&mut host, &Event::StreamStopped);
        assert!(host.is_scheduled("restart"));
        plugin.on_event(&mut host, &Event::TimerFired { owner: "updates".into(), token: "restart".into() });
        plugin.on_event(&mut host, &Event::TimerFired { owner: "updates".into(), token: "restart".into() });
        assert_eq!(*fake.relaunched.lock().unwrap(), vec![vec!["start.sh".to_string()]]);
        assert_eq!(quits(&host), 1);
    }

    #[test]
    fn a_stream_begun_just_before_the_restart_isnt_cut_off_by_it() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        plugin.phase = Phase::Downloading;
        host.streaming = true;
        plugin.on_installed(&mut host, Ok((200, InstallResult { relaunch: vec!["start.sh".into()], skipped: vec![] })));
        host.streaming = false;
        plugin.on_event(&mut host, &Event::StreamStopped);
        host.streaming = true;
        plugin.on_event(&mut host, &Event::TimerFired { owner: "updates".into(), token: "restart".into() });
        assert!(fake.relaunched.lock().unwrap().is_empty() && quits(&host) == 0);
        host.streaming = false;
        plugin.on_event(&mut host, &Event::StreamStopped);
        plugin.on_event(&mut host, &Event::TimerFired { owner: "updates".into(), token: "restart".into() });
        assert_eq!((fake.relaunched.lock().unwrap().len(), quits(&host)), (1, 1), "it restarts once that one stops");
    }

    #[test]
    fn a_stream_that_is_still_starting_counts_as_streaming() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        // The order of a real start: it begins and wakes the phone (no worker yet, so no on_stream_starting), the host thread hears of it
        host.starting = true;
        plugin.on_event(&mut host, &Event::StreamStartBegan);
        assert_eq!(last_props(&host, SECTION)["update-enabled"], false);
        plugin.update_now(&mut host);
        assert_eq!(*fake.installs.lock().unwrap(), 0);
        // An install that was already downloading sees it too, so it leaves adb alone while the phone wakes
        plugin.phase = Phase::Downloading;
        plugin.streaming.store(false, Ordering::SeqCst);
        plugin.on_event(&mut host, &Event::StreamStartBegan);
        assert!(plugin.streaming.load(Ordering::SeqCst));
        // An update that lands meanwhile waits, and goes once the start has failed
        plugin.on_installed(&mut host, Ok((200, InstallResult { relaunch: vec!["start.sh".into()], skipped: vec![] })));
        assert!(fake.relaunched.lock().unwrap().is_empty() && quits(&host) == 0);
        host.starting = false;
        plugin.on_event(&mut host, &Event::StreamStartFailed);
        assert!(!plugin.streaming.load(Ordering::SeqCst));
        assert!(host.is_scheduled("restart"));
    }

    #[test]
    fn a_download_sees_a_start_before_the_event_for_it_arrives() {
        let (mut plugin, mut host, _fake) = env();
        plugin.check(&mut host, false);
        plugin.phase = Phase::Downloading;
        plugin.streaming.store(false, Ordering::SeqCst);
        // The flow calls the hook as the start begins, on the host thread, while the event is still queued
        plugin.on_stream_start_began(&mut host);
        assert!(plugin.streaming.load(Ordering::SeqCst));
    }

    #[test]
    fn no_update_while_streaming() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        host.streaming = true;
        plugin.on_event(&mut host, &Event::StreamStarted { url: "x".into() });
        let props = last_props(&host, SECTION);
        assert_eq!(props["update-enabled"], false);
        assert!(props["status-text"].as_str().unwrap().contains("Stop streaming to update"));
        plugin.update_now(&mut host);
        assert_eq!(*fake.installs.lock().unwrap(), 0);
        host.streaming = false;
        plugin.on_event(&mut host, &Event::StreamStopped);
        assert_eq!(last_props(&host, SECTION)["update-enabled"], true);
    }

    #[test]
    fn a_failed_update_says_why_and_keeps_running() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        *fake.installed.lock().unwrap() = Some(Err("The download didn't match its checksum.".into()));
        plugin.update_now(&mut host);
        assert_eq!(plugin.status_text(&host), ("The download didn't match its checksum.".to_string(), "status_err"));
        assert_eq!(quits(&host), 0);
        assert!(!plugin.busy());
    }

    // What Python's `except Exception` catches: a check or an install that goes wrong in a way nobody planned for ends as a message
    #[test]
    fn a_bug_in_a_check_or_an_install_ends_as_a_message_not_a_stuck_card() {
        let (mut plugin, mut host, fake) = env();
        fake.fetch_panics.store(true, Ordering::SeqCst);
        plugin.check(&mut host, true);
        assert!(!plugin.busy());
        assert_eq!(plugin.status_text(&host), ("Couldn't check for updates.".to_string(), "status_err"));
        fake.fetch_panics.store(false, Ordering::SeqCst);
        plugin.check(&mut host, true);
        fake.install_panics.store(true, Ordering::SeqCst);
        plugin.update_now(&mut host);
        assert!(!plugin.busy());
        assert_eq!(plugin.status_text(&host), ("The update failed.".to_string(), "status_err"));
        assert_eq!(quits(&host), 0);
    }

    /// The real download and install, with only the network, the installer, adb and restarting stood in for.
    struct RealInstall {
        real: RealBackend,
        unzipped: bool,
        order: Arc<Mutex<Vec<String>>>,
        relaunched: Mutex<Vec<Vec<String>>>,
        marked: Mutex<Vec<i64>>,
    }

    impl Backend for RealInstall {
        fn fetch(&self, channel: &str) -> Result<Option<Manifest>, String> {
            self.real.fetch(channel)
        }
        fn install(&self, m: &Manifest, a: &Asset, p: Progress, c: &dyn Fn() -> bool, s: &dyn Fn() -> bool) -> Result<(i64, InstallResult), String> {
            self.real.install(m, a, p, c, s)
        }
        fn install_via_setup(&self, m: &Manifest, a: &Asset, p: Progress, c: &dyn Fn() -> bool, s: &dyn Fn() -> bool) -> Result<(i64, InstallResult), String> {
            self.real.install_via_setup(m, a, p, c, s)
        }
        fn blocker(&self) -> Option<String> {
            None
        }
        fn is_newer(&self, m: Option<&Manifest>) -> bool {
            self.real.is_newer(m)
        }
        fn was_rolled_back(&self, m: Option<&Manifest>) -> bool {
            self.real.was_rolled_back(m)
        }
        fn forget_rolled_back(&self) {}
        fn relaunch(&self, argv: &[String]) -> io::Result<()> {
            self.relaunched.lock().unwrap().push(argv.to_vec());
            Ok(())
        }
        fn open_url(&self, _url: &str) {}
        fn threaded(&self) -> bool {
            false
        }
        fn is_unzipped_copy(&self) -> bool {
            self.unzipped
        }
        fn started_elsewhere(&self, build: i64) {
            self.marked.lock().unwrap().push(build);
        }
    }

    fn hex(bytes: &[u8]) -> String {
        ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn real_asset(name: &str, body: &[u8]) -> Asset {
        Asset { name: name.into(), url: format!("https://h/{name}"), sha256: hex(body), size: body.len() as u64 }
    }

    fn release(build: i64, assets: &[&Asset]) -> Manifest {
        Manifest { version: "0.6.0".into(), build, channel: "nightly".into(), version_name: String::new(), notes: String::new(), protocol: 2,
                   assets: assets.iter().map(|a| (a.name.clone(), (*a).clone())).collect() }
    }

    fn release_json(m: &Manifest) -> Vec<u8> {
        let assets: Vec<Value> = m.assets.values().map(|a| json!({"name": a.name, "url": a.url, "sha256": a.sha256, "size": a.size})).collect();
        json!({"version": m.version, "build": m.build, "channel": m.channel, "assets": assets}).to_string().into_bytes()
    }

    /// Serves files by URL.
    struct Served(Vec<(String, Vec<u8>)>);

    impl Opener for Served {
        fn open(&self, url: &str) -> Result<updates::Reply, updates::NetError> {
            let body = self.0.iter().find(|(u, _)| u == url).map(|(_, b)| b.clone()).ok_or_else(|| updates::NetError::Other("down".into()))?;
            Ok(updates::Reply { status: 200, body: Box::new(io::Cursor::new(body)) })
        }
    }

    /// An unzipped copy offered build 200 through its setup, with an installed folder for the setup to fill.
    fn real_env(name: &str, unzipped: bool, served: Vec<(String, Vec<u8>)>) -> (UpdatesPlugin, FakeHost, Arc<RealInstall>, PathBuf) {
        let root = telescope_core::testing::scratch_dir(name);
        let (old, installed) = (root.join("old"), root.join("installed"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&installed).unwrap();
        std::fs::write(installed.join(crate::update_guard::EXE_NAME), "exe").unwrap();
        let order = Arc::new(Mutex::new(Vec::new()));
        let (stopped, ran) = (order.clone(), order.clone());
        let place = installed.clone();
        let real = RealBackend {
            directory: old.clone(),
            build: 150,
            channel: "nightly".into(),
            stop_adb: Some(Arc::new(move || stopped.lock().unwrap().push("stop adb".to_string()))),
            opener: Arc::new(Served(served)),
            run_setup: Arc::new(move |_argv| {
                ran.lock().unwrap().push("setup".to_string());
                SetupRun::Exited(0)
            }),
            locate: Arc::new(move || Some(place.clone())),
            ..Default::default()
        };
        let backend = Arc::new(RealInstall { real, unzipped, order, relaunched: Mutex::default(), marked: Mutex::default() });
        let mut plugin = UpdatesPlugin::new(backend.clone(), "nightly");
        let mut host = FakeHost::default();
        plugin.setup(&mut host);
        (plugin, host, backend, root)
    }

    #[test]
    fn the_installer_route_stops_adb_then_relaunches_the_installed_copy() {
        let body = b"setup".to_vec();
        let setup = real_asset(updates::WINDOWS_SETUP_ASSET, &body);
        let zip = real_asset(updates::platform_asset(&newer()).unwrap().name.as_str(), b"zip");
        let m = release(200, &[&setup, &zip]);
        let served = vec![(setup.url.clone(), body), (updates::manifest_url("nightly"), release_json(&m))];
        let (mut plugin, mut host, backend, root) = real_env("installer-route", true, served);
        plugin.check(&mut host, false);
        assert!(plugin.moves_on_update());
        plugin.update_now(&mut host);
        assert_eq!(*backend.order.lock().unwrap(), ["stop adb", "setup"]);
        let argv = [root.join("installed").join(crate::update_guard::EXE_NAME).to_string_lossy().into_owned(), "--after-update".into(),
                    setup_move::MOVED_FROM.into(), root.join("old").to_string_lossy().into_owned()];
        assert_eq!(*backend.relaunched.lock().unwrap(), [argv]);
        assert_eq!(*backend.marked.lock().unwrap(), [200], "marked in this folder once the installed copy is started, should it not start");
        assert_eq!(quits(&host), 1);
    }

    // Through the installer
    #[test]
    fn a_setup_replaced_before_its_download_marks_the_build_that_went_in() {
        let body = b"setup".to_vec();
        let fresh = real_asset(updates::WINDOWS_SETUP_ASSET, &body);
        let stale = Asset { url: "https://h/stale".into(), sha256: "a".repeat(64), ..fresh.clone() };
        let (old, latest) = (release(200, &[&stale]), release(201, &[&fresh]));
        let served = vec![(stale.url.clone(), body.clone()), (fresh.url.clone(), body), (updates::manifest_url("nightly"), release_json(&latest))];
        let (mut plugin, mut host, backend, _root) = real_env("setup-replaced", true, served);
        plugin.available = Some(old);
        plugin.update_now(&mut host);
        assert_eq!(*backend.marked.lock().unwrap(), [201]);
        assert_eq!(plugin.install_build, 201);
        assert_eq!(quits(&host), 1);
    }

    // _spawn_install: a stream started meanwhile may run over USB, so adb is left alone on either route
    #[test]
    fn a_stream_that_started_during_the_download_keeps_adb() {
        let body = b"setup".to_vec();
        let setup = real_asset(updates::WINDOWS_SETUP_ASSET, &body);
        let zip = real_asset(updates::platform_asset(&newer()).unwrap().name.as_str(), b"zip");
        let m = release(200, &[&setup, &zip]);
        let served = vec![(setup.url.clone(), body), (updates::manifest_url("nightly"), release_json(&m))];
        let (mut plugin, mut host, backend, _root) = real_env("adb-kept", true, served);
        plugin.check(&mut host, false);
        // The host thread hears of the stream before the download ends; this backend runs in line, so the flag is what it reads
        let stream = plugin.streaming.clone();
        let asked = Arc::new(AtomicBool::new(false));
        let b = asked.clone();
        let streaming = move || {
            b.store(true, Ordering::SeqCst);
            stream.load(Ordering::SeqCst)
        };
        plugin.streaming.store(true, Ordering::SeqCst);
        let (done, _) = backend.install_via_setup(&m, &setup, &mut |_| {}, &|| false, &streaming).unwrap();
        assert_eq!(done, 200);
        assert!(asked.load(Ordering::SeqCst));
        assert_eq!(*backend.order.lock().unwrap(), ["setup"]);
    }

    // The zip route stops adb too (an old zip's platform-tools): Python does it before either install
    #[test]
    fn the_zip_route_stops_adb_as_well_and_installs_the_build_it_downloaded() {
        let files: &[(&str, &[u8])] = &[("telescope-rs", b"new")];
        let archive = telescope_core::testing::scratch_dir("zip-route-archive").join("a.tar.gz");
        {
            let gz = flate2::write::GzEncoder::new(std::fs::File::create(&archive).unwrap(), flate2::Compression::fast());
            let mut t = tar::Builder::new(gz);
            for (name, data) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                t.append_data(&mut header, name, *data).unwrap();
            }
            t.into_inner().unwrap().finish().unwrap();
        }
        let body = std::fs::read(&archive).unwrap();
        let name = updates::platform_asset(&newer()).unwrap().name.clone();
        let stale = Asset { name: name.clone(), url: "https://h/stale".into(), sha256: "a".repeat(64), size: body.len() as u64 };
        let fresh = real_asset(&name, &body);
        let (old, latest) = (release(200, &[&stale]), release(201, &[&fresh]));
        // The nightly was replaced before its download: the file served at the old address is the new build's
        let served = vec![(stale.url.clone(), body.clone()), (fresh.url.clone(), body), (updates::manifest_url("nightly"), release_json(&latest))];
        let (mut plugin, mut host, backend, root) = real_env("zip-route", false, served);
        if cfg!(windows) || cfg!(target_os = "macos") {
            return; // the archive here is the Linux one, and a Mac installs no updates yet
        }
        plugin.available = Some(old);
        plugin.update_now(&mut host);
        assert_eq!(*backend.order.lock().unwrap(), ["stop adb"]);
        assert_eq!(std::fs::read(root.join("old/telescope-rs")).unwrap(), b"new");
        assert_eq!(crate::update_guard::read_journal(&root.join("old")).unwrap()["to_build"], 201);
        assert_eq!(plugin.install_build, 201);
        assert!(backend.marked.lock().unwrap().is_empty());
        assert_eq!(quits(&host), 1);
    }

    #[test]
    fn a_copy_that_cant_replace_itself_links_to_the_release() {
        let (mut plugin, mut host, fake) = env();
        plugin.check(&mut host, false);
        *fake.blocker.lock().unwrap() = Some("This is a source checkout. Update it with git.".into());
        plugin.on_event(&mut host, &Event::StreamStopped);
        assert_eq!(last_props(&host, SECTION)["update-text"], "Open download page");
        plugin.on_ui(&mut host, &UiEvent { ui: SECTION.into(), callback: "update".into(), args: vec![] });
        assert_eq!(*fake.opened.lock().unwrap(), vec!["https://notes"]);
        assert_eq!(*fake.installs.lock().unwrap(), 0);
    }

    #[test]
    fn config_round_trips_and_defaults_to_the_build_s_channel() {
        let (mut plugin, _host, _fake) = env();
        plugin.set_config(&json!({"channel": "stable", "auto_check": false, "last_check": 5.0})).unwrap();
        assert_eq!(plugin.get_config(), json!({"channel": "stable", "auto_check": false, "last_check": 5.0, "keep_portable": false}));
        plugin.set_config(&json!({"channel": "bogus", "last_check": "x", "keep_portable": "yes"})).unwrap();
        assert_eq!(plugin.get_config(), json!({"channel": "nightly", "auto_check": true, "last_check": 0.0, "keep_portable": false}));
        plugin.set_config(&json!({"keep_portable": true})).unwrap();
        assert_eq!(plugin.get_config()["keep_portable"], true);
    }

    #[test]
    fn a_channel_set_from_the_saved_settings_forgets_the_versions_of_the_old_one() {
        let (mut plugin, _host, _fake) = env();
        plugin.available = Some(manifest("9.9.9", 99, "n"));
        plugin.latest = Some(manifest("9.9.9", 99, "n"));
        plugin.set_config(&json!({"channel": "stable"})).unwrap();
        assert!(plugin.available.is_none() && plugin.latest.is_none());
        plugin.available = Some(manifest("9.9.9", 99, "n"));
        plugin.set_config(&json!({"channel": "stable"})).unwrap();
        assert!(plugin.available.is_some(), "the same channel keeps what was found");
    }

    // The four saved keys against what Python saved for every config fixture
    #[test]
    fn what_python_saved_in_the_config_fixtures_comes_back_the_same() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/configs");
        let mut seen = 0;
        for fixture in std::fs::read_dir(root).unwrap().flatten() {
            let Ok(text) = std::fs::read_to_string(fixture.path().join("expected.json")) else { continue };
            let expected: Value = serde_json::from_str(&text).unwrap();
            let saved = &expected["saved"]["plugin_configs"]["updates"];
            if saved.is_null() {
                continue;
            }
            seen += 1;
            let mut plugin = UpdatesPlugin::new(Arc::new(Fake::default()), "dev");
            plugin.set_config(saved).unwrap();
            assert_eq!(&plugin.get_config(), saved, "{:?}", fixture.path());
        }
        assert!(seen > 0);
        assert_eq!(UpdatesPlugin::new(Arc::new(Fake::default()), "dev").get_config(), json!({"channel": "stable", "auto_check": true, "last_check": 0.0, "keep_portable": false}));
    }

    #[test]
    fn a_newer_phone_app_opens_settings_on_updates() {
        let (mut plugin, mut host, _fake) = env();
        plugin.on_event(&mut host, &Event::UpdateRequested);
        assert!(host.calls.contains(&"open_settings about".to_string()));
    }

    #[test]
    fn the_dialog_says_a_build_was_rolled_back_and_lets_the_user_try_again() {
        let (mut plugin, mut host, fake) = env();
        let marker = fake.directory.join(".update-failed");
        std::fs::write(&marker, r#"{"build": 200}"#).unwrap();
        plugin.check(&mut host, true);
        let (text, kind) = plugin.status_text(&host);
        assert!(text.contains("0.6.0 nightly 200 didn't start after updating and is held back"), "{text}");
        assert_eq!(kind, "status_warn");
        assert!(plugin.available.is_none() && !button_shown(&host));
        assert_eq!(last_props(&host, SECTION)["retry-shown"], true);
        plugin.on_ui(&mut host, &UiEvent { ui: SECTION.into(), callback: "retry".into(), args: vec![] });
        assert!(plugin.rolled_back.is_none());
        assert_eq!(plugin.available, Some(newer()));
        assert!(!marker.exists());
        assert!(button_shown(&host));
    }

    #[test]
    fn a_thread_hands_its_result_back_through_the_poster() {
        struct Threaded(Fake);
        impl Backend for Threaded {
            fn fetch(&self, c: &str) -> Result<Option<Manifest>, String> { self.0.fetch(c) }
            fn install(&self, m: &Manifest, a: &Asset, p: Progress, c: &dyn Fn() -> bool, s: &dyn Fn() -> bool) -> Result<(i64, InstallResult), String> { self.0.install(m, a, p, c, s) }
            fn blocker(&self) -> Option<String> { None }
            fn is_newer(&self, m: Option<&Manifest>) -> bool { self.0.is_newer(m) }
            fn was_rolled_back(&self, m: Option<&Manifest>) -> bool { self.0.was_rolled_back(m) }
            fn forget_rolled_back(&self) {}
            fn relaunch(&self, a: &[String]) -> io::Result<()> { self.0.relaunch(a) }
            fn open_url(&self, _u: &str) {}
        }
        let mut plugin = UpdatesPlugin::new(Arc::new(Threaded(Fake::default())), "nightly");
        let mut host = FakeHost::default();
        plugin.setup(&mut host);
        plugin.check(&mut host, true);
        assert!(plugin.busy());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while host.posted.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        let posted: Vec<(String, Value)> = std::mem::take(&mut *host.posted.lock().unwrap());
        for (token, data) in posted {
            plugin.on_event(&mut host, &Event::Posted { owner: "updates".into(), token, data });
        }
        assert!(!plugin.busy());
        assert!(plugin.available.is_some());
    }

    #[test]
    fn the_declared_settings_round_trip() {
        telescope_core::testing::settings_round_trip(&mut UpdatesPlugin::new(Arc::new(Fake::default()), "stable"), &mut FakeHost::new());
    }
}
