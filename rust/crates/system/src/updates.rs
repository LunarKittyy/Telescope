//! Update check, download and install. The network is an Opener, so tests stand in for GitHub.
//!
//! Each release carries a manifest.json with the version, the build number and every file's SHA-256; builds compare by
//! build number, so switching channel never downgrades. Installing swaps the files through update_guard's journal.

use telescope_core::i18n::Fields;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use telescope_core::i18n::tr;

use crate::update_guard::{self, Mover, EXE_NAME, FAILED_EXE_NAME, OLD_EXE_NAME, PREVIOUS_DIR, STAGING_DIR};
use crate::version;

pub const CHANNELS: [&str; 2] = ["stable", "nightly"];
pub const WINDOWS_ASSET: &str = "Telescope-windows-portable.zip";
pub const WINDOWS_SETUP_ASSET: &str = "TelescopeSetup.exe";
pub const LINUX_ASSET: &str = "Telescope-linux.tar.gz";
pub const APPIMAGE_ASSET: &str = "Telescope-x86_64.AppImage";
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
pub const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const CHUNK: usize = 256 * 1024;
/// The first start of a new version, which is still on trial.
const AFTER_UPDATE: &str = "--after-update";

pub fn manifest_url(channel: &str) -> String {
    if channel == "nightly" {
        format!("https://github.com/{}/releases/download/nightly/manifest.json", version::REPO)
    } else {
        format!("https://github.com/{}/releases/latest/download/manifest.json", version::REPO)
    }
}

/// Something the user should read: the message is the UI text.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateError(pub String);

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

type Result<T> = std::result::Result<T, UpdateError>;

fn err<T>(text: &str) -> Result<T> {
    Err(UpdateError(tr(text)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub build: i64,
    pub channel: String,
    pub version_name: String,
    pub notes: String,
    pub protocol: i64,
    pub assets: BTreeMap<String, Asset>,
}

impl Manifest {
    pub fn display_version(&self) -> String {
        if self.channel == "stable" { self.version.clone() } else { format!("{} {} {}", self.version, self.channel, self.build) }
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

pub fn parse_manifest(raw: &[u8]) -> Result<Manifest> {
    let parse = || -> Option<Manifest> {
        let data: Value = serde_json::from_slice(raw).ok()?;
        let mut assets = BTreeMap::new();
        for a in data.get("assets")?.as_array()? {
            let asset = Asset { name: text(&a["name"])?, url: text(&a["url"])?, sha256: text(&a["sha256"])?.to_lowercase(), size: u64::try_from(int(&a["size"])?).ok()? };
            if !asset.url.starts_with("https://") || asset.sha256.len() != 64 {
                return None;
            }
            assets.insert(asset.name.clone(), asset);
        }
        let version = text(data.get("version")?)?;
        Some(Manifest {
            version_name: data.get("versionName").and_then(text).unwrap_or_else(|| version.clone()),
            version,
            build: int(data.get("build")?)?,
            channel: text(data.get("channel")?)?,
            notes: data.get("notes").map_or(Some(String::new()), text)?,
            protocol: data.get("protocol").map_or(Some(0), int)?,
            assets,
        })
    };
    parse().map_or_else(|| err("The update information couldn't be read."), Ok)
}

/// One HTTP answer, any status.
pub struct Reply {
    pub status: u16,
    pub body: Box<dyn Read + Send>,
}

/// Not getting an answer at all.
#[derive(Debug)]
pub enum NetError {
    /// GitHub's certificate didn't check out (security software or a network that inspects HTTPS).
    Certificate,
    Other(String),
}

pub trait Opener: Send + Sync {
    fn open(&self, url: &str) -> std::result::Result<Reply, NetError>;
}

impl<F: Fn(&str) -> std::result::Result<Reply, NetError> + Send + Sync> Opener for F {
    fn open(&self, url: &str) -> std::result::Result<Reply, NetError> {
        self(url)
    }
}

/// The real network, following redirects; timeout bounds connecting and each read, not the whole download.
pub struct Web {
    pub timeout: Duration,
}

impl Default for Web {
    fn default() -> Self {
        Web { timeout: REQUEST_TIMEOUT }
    }
}

impl Opener for Web {
    fn open(&self, url: &str) -> std::result::Result<Reply, NetError> {
        let t = Some(self.timeout);
        // The system's certificate store, so security software that inspects HTTPS with its own root still works (telescope.web.urlopen)
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        let config = ureq::Agent::config_builder().tls_config(tls)
            .timeout_resolve(t).timeout_connect(t).timeout_send_request(t).timeout_recv_response(t).timeout_per_read(t)
            .http_status_as_error(false).user_agent(format!("Telescope/{}", version::version())).build();
        let response = ureq::Agent::new_with_config(config).get(url).call().map_err(|e| {
            let text = e.to_string();
            if text.contains("certificate") || text.contains("UnknownIssuer") { NetError::Certificate } else { NetError::Other(text) }
        })?;
        let status = response.status().as_u16();
        Ok(Reply { status, body: Box::new(response.into_body().into_reader()) })
    }
}

/// What this copy is and where it lives, for the checks that depend on it.
pub struct Updates<'a> {
    pub opener: &'a dyn Opener,
    /// The running build (version::build()).
    pub build: i64,
    pub directory: PathBuf,
}

impl Updates<'_> {
    /// The channel's current manifest, or None when the channel has no release yet (HTTP 404).
    pub fn fetch_manifest(&self, channel: &str) -> Result<Option<Manifest>> {
        let reply = match self.opener.open(&manifest_url(channel)) {
            Ok(r) => r,
            Err(NetError::Certificate) => return err("Telescope couldn't verify GitHub's certificate. Updates weren't checked. Security software or a network that inspects HTTPS can cause this."),
            Err(NetError::Other(_)) => return err("Couldn't check for updates. Check the internet connection."),
        };
        if reply.status == 404 {
            return Ok(None);
        }
        if reply.status >= 400 {
            return Err(UpdateError(tr("Couldn't check for updates (HTTP {code}).").field("code", reply.status.to_string())));
        }
        let mut raw = Vec::new();
        if reply.body.take(MAX_MANIFEST_BYTES as u64 + 1).read_to_end(&mut raw).is_err() {
            return err("Couldn't check for updates. Check the internet connection.");
        }
        if raw.len() > MAX_MANIFEST_BYTES {
            return err("The update information couldn't be read.");
        }
        parse_manifest(&raw).map(Some)
    }

    /// Whether manifest is an update to offer: newer, and not the build rolled back for not starting.
    pub fn is_newer(&self, manifest: Option<&Manifest>) -> bool {
        match manifest {
            Some(m) if self.build > 0 && m.build > self.build => update_guard::failed_build(&self.directory) != Some(m.build),
            _ => false,
        }
    }

    /// Whether manifest is the newer build held back because it was rolled back for not starting.
    pub fn was_rolled_back(&self, manifest: Option<&Manifest>) -> bool {
        match manifest {
            Some(m) if self.build > 0 && m.build > self.build => update_guard::failed_build(&self.directory) == Some(m.build),
            _ => false,
        }
    }

    /// Offer the rolled-back build again.
    pub fn forget_rolled_back(&self) {
        if let Err(e) = std::fs::remove_file(self.directory.join(update_guard::FAILED)) {
            if e.kind() != io::ErrorKind::NotFound {
                log::warn!("Couldn't clear the rolled-back marker: {e}");
            }
        }
    }

    /// Downloads and verifies an asset; the file only gets its real name once verified.
    pub fn download(&self, asset: &Asset, dest_dir: &Path, progress: &mut dyn FnMut(u64, u64), cancelled: &dyn Fn() -> bool) -> Result<PathBuf> {
        let final_path = dest_dir.join(&asset.name);
        let partial = dest_dir.join(format!("{}.part", asset.name));
        let failed = || UpdateError(tr("The download failed. Check the internet connection and try again."));
        let fetched = (|| -> Result<u64> {
            std::fs::create_dir_all(dest_dir).map_err(|e| not_saved(&e))?;
            let mut reply = self.opener.open(&asset.url).map_err(|_| failed())?;
            if reply.status >= 400 {
                return Err(failed());
            }
            let mut file = std::fs::File::create(&partial).map_err(|e| not_saved(&e))?;
            let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
            let mut buf = vec![0u8; CHUNK];
            let mut done = 0u64;
            loop {
                if cancelled() {
                    return err("Cancelled.");
                }
                let n = match reply.body.read(&mut buf) {
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => return Err(failed()),
                };
                if n == 0 {
                    break;
                }
                done += n as u64;
                if done > asset.size {
                    return err("The download is bigger than it should be.");
                }
                digest.update(&buf[..n]);
                file.write_all(&buf[..n]).map_err(|e| not_saved(&e))?;
                progress(done, asset.size);
            }
            if done < asset.size {
                return err("The download was cut short. Check the internet connection and try again.");
            }
            let hex: String = digest.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
            if hex != asset.sha256 {
                return err("The download didn't match its checksum and wasn't installed.");
            }
            Ok(done)
        })();
        if let Err(e) = fetched {
            let _ = std::fs::remove_file(&partial);
            return Err(e);
        }
        std::fs::rename(&partial, &final_path).map_err(|e| {
            let _ = std::fs::remove_file(&partial);
            not_saved(&e)
        })?;
        Ok(final_path)
    }

    /// Retries once with a newer manifest if a rolling release changed before its download.
    pub fn download_update(&self, manifest: &Manifest, asset: &Asset, dest_dir: &Path, progress: &mut dyn FnMut(u64, u64),
                           cancelled: &dyn Fn() -> bool) -> Result<(Manifest, PathBuf)> {
        let first = match self.download(asset, dest_dir, progress, cancelled) {
            Ok(path) => return Ok((manifest.clone(), path)),
            Err(e) => e,
        };
        if cancelled() {
            return Err(first);
        }
        // Without an answer here the download's own error says more than this check's
        let Some(latest) = self.fetch_manifest(&manifest.channel).ok().flatten().filter(|l| l.channel == manifest.channel && l.build > manifest.build && !self.was_rolled_back(Some(l))) else {
            return Err(first);
        };
        let Some(replacement) = latest.assets.get(&asset.name).cloned() else {
            return Err(first);
        };
        if cancelled() {
            return err("Cancelled.");
        }
        let path = self.download(&replacement, dest_dir, progress, cancelled)?;
        Ok((latest, path))
    }
}

pub fn platform_asset(manifest: &Manifest) -> Option<&Asset> {
    platform_asset_on(manifest, cfg!(windows))
}

/// The same for either system.
pub fn platform_asset_on(manifest: &Manifest, windows: bool) -> Option<&Asset> {
    manifest.assets.get(if windows { WINDOWS_ASSET } else { LINUX_ASSET })
}

/// The release file an AppImage updates from. Older copies look assets up by name, so one more in the list changes nothing for them.
pub fn appimage_asset(manifest: &Manifest) -> Option<&Asset> {
    manifest.assets.get(APPIMAGE_ASSET)
}

pub fn setup_asset(manifest: &Manifest) -> Option<&Asset> {
    manifest.assets.get(WINDOWS_SETUP_ASSET)
}

/// Deletes the telescope-update-<pid>-<n> folders of other runs in temp that are older than `age`: a setup started as admin runs from
/// its download after the copy that fetched it has gone. A file still in use stays and goes next time.
pub fn sweep_downloads(temp: &Path, own_pid: u32, age: Duration) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    let own = format!("telescope-update-{own_pid}-");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|e| e >= age);
        if name.starts_with("telescope-update-") && !name.starts_with(&own) && old && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Can this folder take a new file (os.access(W_OK) in Python)?
pub(crate) fn writable(directory: &Path) -> bool {
    let probe = directory.join(format!(".write-check-{}", std::process::id()));
    let ok = std::fs::File::create(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Does root own this folder? A package manager installs copies like that (an AUR package in /opt), and a user can't update them.
fn owned_by_system(directory: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(directory).is_ok_and(|m| m.uid() == 0)
    }
    #[cfg(not(unix))]
    {
        let _ = directory;
        false
    }
}

/// Why this copy can't replace itself (the UI then offers the release page), or None.
pub fn self_update_blocker(directory: &Path, channel: &str) -> Option<String> {
    if channel == "dev" {
        return Some(tr("This is a source checkout. Update it with git."));
    }
    if !writable(directory) {
        return Some(if owned_by_system(directory) {
            tr("Telescope was installed for the whole system, so update it the way you installed it, such as through your package manager.")
        } else if telescope_core::system::appimage().is_some() {
            tr("Telescope can't update itself because the folder holding this AppImage isn't writable.")
        } else {
            tr("Telescope can't update itself in a folder that isn't writable.")
        });
    }
    None
}

// ── Install ───────────────────────────────────────────────────────────────────

fn unexpected_paths<T>() -> Result<T> {
    err("The update contains unexpected paths and wasn't installed.")
}

/// A member name that stays inside the folder it's unpacked to.
fn stays_inside(name: &Path) -> bool {
    let mut depth = 0i32;
    for part in name.components() {
        match part {
            std::path::Component::Normal(_) => depth += 1,
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// Unpacks the archive into a fresh staging folder, which is gone again if that fails (a full disk leaves half an update there).
pub fn extract(archive: &Path, staging: &Path) -> Result<()> {
    let result = unpack(archive, staging);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(staging);
    }
    result
}

/// Why the update couldn't be unpacked: the system's reason when it gave one (a full disk), else the download is at fault.
fn unpack_failed(error: &(dyn std::error::Error + 'static)) -> UpdateError {
    let mut cause = Some(error);
    while let Some(e) = cause {
        if let Some(io) = e.downcast_ref::<io::Error>().filter(|io| io.raw_os_error().is_some()) {
            return UpdateError(tr("The update couldn't be unpacked: {error}").field("error", strerror(io)));
        }
        cause = e.source();
    }
    UpdateError(tr("The download couldn't be unpacked."))
}

fn unpack(archive: &Path, staging: &Path) -> Result<()> {
    if staging.exists() {
        std::fs::remove_dir_all(staging).map_err(|e| unpack_failed(&e))?;
    }
    std::fs::create_dir_all(staging).map_err(|e| unpack_failed(&e))?;
    if archive.extension().is_some_and(|e| e == "zip") {
        let file = std::fs::File::open(archive).map_err(|e| unpack_failed(&e))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| unpack_failed(&e))?;
        for i in 0..zip.len() {
            let entry = zip.by_index_raw(i).map_err(|e| unpack_failed(&e))?;
            if !stays_inside(Path::new(&*entry.name().map_err(|e| unpack_failed(&e))?)) {
                return unexpected_paths();
            }
        }
        zip.extract(staging).map_err(|e| unpack_failed(&e))
    } else {
        let open = || -> Result<tar::Archive<flate2::read::GzDecoder<std::fs::File>>> {
            let file = std::fs::File::open(archive).map_err(|e| unpack_failed(&e))?;
            Ok(tar::Archive::new(flate2::read::GzDecoder::new(file)))
        };
        let mut checking = open()?;
        for entry in checking.entries().map_err(|e| unpack_failed(&e))? {
            let entry = entry.map_err(|e| unpack_failed(&e))?;
            let path = entry.path().map_err(|e| unpack_failed(&e))?.into_owned();
            if !stays_inside(&path) {
                return unexpected_paths();
            }
            let kind = entry.header().entry_type();
            if !(kind.is_file() || kind.is_dir()) {
                return err("The update contains unexpected files and wasn't installed.");
            }
        }
        let mut unpacking = open()?;
        for entry in unpacking.entries().map_err(|e| unpack_failed(&e))? {
            let mut entry = entry.map_err(|e| unpack_failed(&e))?;
            entry.set_preserve_mtime(true);
            entry.unpack_in(staging).map_err(|e| unpack_failed(&e))?;
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
pub struct InstallResult {
    /// The argv that starts the new version.
    pub relaunch: Vec<String>,
    /// Files in use that kept their old version.
    pub skipped: Vec<String>,
}

/// The download arrived but this computer couldn't keep it (a full disk, no rights to the temp folder), with the system's reason.
pub(crate) fn not_saved(e: &io::Error) -> UpdateError {
    UpdateError(tr("Can't save to the temp folder: {error}").field("error", strerror(e)))
}

/// io::Error's text without Rust's "(os error N)", like Python's strerror.
fn strerror(e: &io::Error) -> String {
    telescope_core::system::os_words(e)
}

fn merged(journal: &Value, changes: Value) -> Value {
    let mut out = journal.clone();
    if let (Some(map), Value::Object(extra)) = (out.as_object_mut(), changes) {
        map.extend(extra);
    }
    out
}

fn not_replaced(e: &io::Error) -> UpdateError {
    UpdateError(tr("Couldn't replace Telescope's files: {error}").field("error", strerror(e)))
}

/// Journals the swap, then does it; a failure puts the old version back.
fn swap(directory: &Path, journal: Value, mv: Mover) -> Result<Vec<String>> {
    let journaled = update_guard::write_journal_with(directory, &merged(&journal, json!({"state": "swapping", "from_build": version::build()})), mv);
    if let Err(e) = journaled {
        // Nothing is swapped yet, so the unpacked update only takes up room
        let _ = std::fs::remove_dir_all(directory.join(STAGING_DIR));
        return Err(not_replaced(&e));
    }
    let mut skipped = Vec::new();
    if let Err(e) = update_guard::finish_swap(directory, &journal, &mut skipped, mv) {
        if let Err(back) = update_guard::roll_back(directory, &journal, false, mv) {
            log::error!("Putting the old version back failed; the next start tries again: {back}");
        }
        return Err(not_replaced(&e));
    }
    // The old version stays until the new one has started once (update_guard::confirm)
    if let Err(e) = update_guard::write_journal_with(directory, &merged(&journal, json!({"state": "trial", "started": false})), mv) {
        log::warn!("Couldn't mark the update as on trial: {e}");
    }
    Ok(skipped)
}

/// The process error mode with loader message boxes off, held by one caller at a time and put back on drop.
#[cfg(windows)]
struct QuietLoader {
    before: u32,
    _turn: std::sync::MutexGuard<'static, ()>,
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetErrorMode() -> u32;
    fn SetErrorMode(mode: u32) -> u32;
}

#[cfg(windows)]
impl QuietLoader {
    fn new() -> Self {
        static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        const SEM_FAILCRITICALERRORS: u32 = 1;
        // SAFETY: both take and return plain flags
        let before = unsafe { GetErrorMode() };
        // SAFETY: as above
        unsafe { SetErrorMode(before | SEM_FAILCRITICALERRORS) };
        Self { before, _turn: turn }
    }
}

#[cfg(windows)]
impl Drop for QuietLoader {
    fn drop(&mut self) {
        // SAFETY: takes plain flags, the ones that were set before
        unsafe { SetErrorMode(self.before) };
    }
}

/// Whether exe gets past Windows' loader. Nothing can roll back from an exe that never runs, so this is the only chance to refuse one.
#[cfg(windows)]
fn exe_loads(exe: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // A DLL or an entry point not found, a bad image, a failed start
    const LOADER_FAILED: [u32; 4] = [0xC000_0135, 0xC000_0139, 0xC000_007B, 0xC000_0142];
    // The child inherits this, and the loader's message box would otherwise wait for a click
    let quiet = QuietLoader::new();
    let spawned = Command::new(exe).arg("build-info").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(CREATE_NO_WINDOW).spawn();
    drop(quiet);
    let Ok(child) = spawned else { return false };
    // Security software can scan a new exe for a while first, and that isn't a failure
    !ended(child, Duration::from_secs(45), &|| false).is_some_and(|status| LOADER_FAILED.contains(&(status.code().unwrap_or(0) as u32)))
}

/// How a program ended, or None for one that was stopped because it took longer than `limit` or nobody waits for it any more.
fn ended(mut child: std::process::Child, limit: Duration, cancelled: &dyn Fn() -> bool) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline && !cancelled() {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

/// The old window stays open meanwhile, so a slow computer gets the time: 23 s on two slow cores with nothing else going on.
const SAVE_WINDOW_WAIT: Duration = Duration::from_secs(90);

/// Has the version that was just put in compile this person's window, so that its first start only reads it. That start does it itself when this fails.
pub(crate) fn save_window(relaunch: &[String], cancelled: &dyn Fn() -> bool) {
    use std::process::{Command, Stdio};
    let Some((program, flags)) = relaunch.split(|word| word == AFTER_UPDATE).next().and_then(|start| start.split_first()) else { return };
    let mut command = Command::new(program);
    command.args(flags).args(["save-windows", "mine"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    let saved = command.spawn().is_ok_and(|child| ended(child, SAVE_WINDOW_WAIT, cancelled).is_some_and(|status| status.success()));
    if !saved {
        log::info!("The new version's window wasn't compiled ahead, its first start does it");
    }
}

pub fn install_windows(archive: &Path, directory: &Path, build: i64, mv: Mover) -> Result<InstallResult> {
    install_windows_if(archive, directory, build, mv, &|_| true)
}

pub(crate) fn install_windows_if(archive: &Path, directory: &Path, build: i64, mv: Mover, loads: &dyn Fn(&Path) -> bool) -> Result<InstallResult> {
    let staging = directory.join(STAGING_DIR);
    extract(archive, &staging)?;
    if !staging.join(EXE_NAME).is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return err("The download doesn't contain Telescope and wasn't installed.");
    }
    if !loads(&staging.join(EXE_NAME)) {
        let _ = std::fs::remove_dir_all(&staging);
        return err("This update wasn't installed because it can't start on this computer.");
    }
    // A stale copy left in place would be what a roll-back restores, as on Linux
    let previous = directory.join(PREVIOUS_DIR);
    if previous.exists() && update_guard::remove(&previous).is_err() {
        let _ = std::fs::remove_dir_all(&staging);
        return err("The update failed.");
    }
    // A roll-back puts back whatever old exe it finds, so one left from an earlier update must go first
    for leftover in [OLD_EXE_NAME, FAILED_EXE_NAME] {
        match std::fs::remove_file(directory.join(leftover)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(UpdateError(tr("The update wasn't installed while {file} is in use. Try again after a restart.").field("file", leftover)));
            }
            _ => {}
        }
    }
    let skipped = swap(directory, json!({"platform": "windows", "to_build": build}), mv)?;
    Ok(InstallResult { relaunch: vec![directory.join(EXE_NAME).to_string_lossy().into_owned(), AFTER_UPDATE.into()], skipped })
}

/// What a Linux download must hold: this app's binary, or the Python app's main.py and package.
fn holds_telescope(entries: &[String]) -> bool {
    let has = |n: &str| entries.iter().any(|e| e == n);
    has("telescope-rs") || (has("main.py") && has("telescope"))
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

fn child_names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir).map(|l| l.filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned())).collect()).unwrap_or_default()
}

/// Whether a folder already in place is Telescope's, since a swap moves it to .previous and a later clean-up deletes it. A folder with a common name
/// has to hold what marks the release's own (lib, ui-kit); any other has to share an entry with the new one.
fn is_ours_in_place(existing: &Path, staged: &Path, name: &str) -> bool {
    match name {
        "ui-kit" => existing.join("ui-kit.slint").is_file(),
        "lib" => ["fallback", "fallback-fonts", "gphoto2"].iter().any(|n| is_real_dir(&existing.join(n))),
        // The Python package, and the stub that takes its place in this app's tarball, are told apart by this file
        "telescope" if existing.join("_build.py").is_file() => true,
        _ => {
            let new = child_names(staged);
            child_names(existing).iter().any(|n| new.contains(n))
        }
    }
}

/// The first entry of the unpacked tarball whose namesake in the install folder can't be shown to be Telescope's. A tarball unpacked straight into
/// a shared folder (Downloads) can sit beside the user's own lib or ui-kit, which the swap would move to .previous and the clean-up delete.
fn foreign_entry(directory: &Path, staging: &Path, entries: &[String]) -> Option<String> {
    let in_telescope_folder = holds_telescope(&child_names(directory));
    entries.iter().find(|name| {
        let (dst, src) = (directory.join(name), staging.join(name));
        let Ok(meta) = std::fs::symlink_metadata(&dst) else {
            return false; // nothing there: a new entry
        };
        if !in_telescope_folder || is_real_dir(&src) != meta.is_dir() || meta.file_type().is_symlink() {
            return true;
        }
        meta.is_dir() && !is_ours_in_place(&dst, &src, name)
    }).cloned()
}

pub fn install_linux(archive: &Path, directory: &Path, build: i64, mv: Mover) -> Result<InstallResult> {
    let staging = directory.join(STAGING_DIR);
    extract(archive, &staging)?;
    let mut entries: Vec<String> = std::fs::read_dir(&staging)
        .map(|list| list.filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned())).collect())
        .unwrap_or_default();
    entries.sort();
    if !holds_telescope(&entries) {
        let _ = std::fs::remove_dir_all(&staging);
        return err("The download doesn't contain Telescope and wasn't installed.");
    }
    if let Some(name) = foreign_entry(directory, &staging, &entries) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(UpdateError(tr("Telescope can't update itself in place because this folder also holds something of yours named {name}. Unpack the download into a separate folder.").field("name", name)));
    }
    let previous = directory.join(PREVIOUS_DIR);
    // A stale copy left in place would be what a roll-back restores, so the update stops here (shutil.rmtree raising)
    if previous.exists() && update_guard::remove(&previous).is_err() {
        let _ = std::fs::remove_dir_all(&staging);
        return err("The update failed.");
    }
    let added: Vec<&String> = entries.iter().filter(|n| !directory.join(n).exists()).collect();
    swap(directory, json!({"platform": "linux", "to_build": build, "entries": entries, "added": added}), mv)?;
    let start = directory.join("start.sh");
    let program = if start.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&start, std::fs::Permissions::from_mode(0o755));
        }
        start
    } else {
        directory.join("telescope-rs")
    };
    Ok(InstallResult { relaunch: vec![program.to_string_lossy().into_owned(), AFTER_UPDATE.into()], skipped: Vec::new() })
}

/// Whether a file is a type 2 AppImage: an ELF file with the format's mark at byte 8.
fn is_appimage(file: &Path) -> bool {
    let mut start = [0u8; 11];
    std::fs::File::open(file).and_then(|mut f| f.read_exact(&mut start)).is_ok() && start.starts_with(b"\x7fELF") && start[8..] == *b"AI\x02"
}

/// Whether a new AppImage gets as far as answering build-info here: through its runtime, its mount, AppRun and the program.
/// A file that fails here would have nothing left to roll back from, so this is the only chance to refuse one.
#[cfg(unix)]
fn appimage_starts(image: &[String]) -> bool {
    use std::process::{Command, Stdio};
    const TEXT_BUSY: i32 = 26;
    let Some((program, flags)) = image.split_first() else { return false };
    let spawn = || Command::new(program).args(flags).arg("build-info").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    let mut spawned = spawn();
    // Another thread forking just then can hold the file open for writing for a moment
    for _ in 0..5 {
        if !spawned.as_ref().is_err_and(|e| e.raw_os_error() == Some(TEXT_BUSY)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
        spawned = spawn();
    }
    spawned.ok().and_then(|child| ended(child, Duration::from_secs(45), &|| false)).is_some_and(|status| status.success())
}

/// Puts a downloaded AppImage in current's place in one rename, through the same journal and .previous as the tarball, keeping the old
/// file's permissions. extracted: current runs with --appimage-extract-and-run. The running copy is unharmed, since its mount holds the old file open.
pub fn install_appimage(new: &Path, current: &Path, extracted: bool, build: i64, mv: Mover, starts: &dyn Fn(&[String]) -> bool) -> Result<InstallResult> {
    use telescope_core::system::AppImage;
    let failed = || UpdateError(tr("The update failed."));
    let (Some(directory), Some(name)) = (current.parent(), current.file_name()) else { return Err(failed()) };
    if !is_appimage(new) {
        return err("The download doesn't contain Telescope and wasn't installed.");
    }
    let name = name.to_string_lossy().into_owned();
    // Installing would take the backup and journal another AppImage here may still need to roll back
    if update_guard::read_journal(directory).is_some_and(|journal| journal["appimage"].as_str() != Some(name.as_str())) {
        return err("Another copy of Telescope in this folder is still finishing an update.");
    }
    let staging = directory.join(STAGING_DIR);
    let staged = staging.join(&name);
    // The folder is often shared (Downloads), so a staging or .previous that isn't an update's own is left alone and stops the install
    if update_guard::remove_appimage_leftover(&staging, &name).is_err() {
        return Err(failed());
    }
    let refused = |e: UpdateError| {
        let _ = std::fs::remove_dir_all(&staging);
        e
    };
    // Beside the old one and not in the temp folder, which is often another filesystem that a rename can't cross
    let placed = std::fs::create_dir_all(&staging).and_then(|_| std::fs::copy(new, &staged)).and_then(|_| {
        std::fs::set_permissions(&staged, std::fs::metadata(current)?.permissions())?;
        std::fs::File::open(&staged)?.sync_all()
    });
    placed.map_err(|e| refused(not_replaced(&e)))?;
    if !starts(&AppImage { file: staged.clone(), extracted }.command()) {
        return Err(refused(UpdateError(tr("This update wasn't installed because it can't start on this computer."))));
    }
    let previous = directory.join(PREVIOUS_DIR);
    if update_guard::remove_appimage_leftover(&previous, &name).is_err() {
        return Err(refused(failed()));
    }
    swap(directory, json!({"platform": "linux", "to_build": build, "entries": [name], "added": [], "appimage": name}), mv)?;
    let mut relaunch = AppImage { file: current.to_path_buf(), extracted }.command();
    relaunch.push(AFTER_UPDATE.into());
    Ok(InstallResult { relaunch, skipped: Vec::new() })
}

#[cfg(target_os = "macos")]
pub fn install(_archive: &Path, _directory: &Path, _build: i64) -> Result<InstallResult> {
    // Only Linux and Windows builds are released, and one of theirs would break an app bundle
    Err(UpdateError(tr("Telescope can't update itself on a Mac yet.")))
}

/// build: the one being installed, so a roll-back knows not to offer it again.
#[cfg(not(target_os = "macos"))]
pub fn install(archive: &Path, directory: &Path, build: i64) -> Result<InstallResult> {
    let mv: Mover = &mut |a, b| std::fs::rename(a, b);
    #[cfg(windows)]
    return install_windows_if(archive, directory, build, mv, &exe_loads);
    #[cfg(not(windows))]
    match telescope_core::system::appimage() {
        Some(image) => install_appimage(archive, &image.file, image.extracted, build, mv, &appimage_starts),
        None => install_linux(archive, directory, build, mv),
    }
}

/// Archives made for tests, like the release's.
#[cfg(test)]
pub(crate) mod archives {
    use std::io::Write;
    use std::path::{Path, PathBuf};

    pub fn zip_of(path: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in files {
            z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap();
        path.to_path_buf()
    }

    pub fn tarball(path: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        let gz = flate2::write::GzEncoder::new(std::fs::File::create(path).unwrap(), flate2::Compression::fast());
        let mut t = tar::Builder::new(gz);
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            t.append_data(&mut header, name, *data).unwrap();
        }
        t.into_inner().unwrap().finish().unwrap();
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::archives::{tarball, zip_of};
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn tmp(name: &str) -> PathBuf {
        telescope_core::testing::scratch_dir(&format!("updates-{name}"))
    }

    fn manifest_json(build: i64, channel: &str, assets: Option<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema": 1, "version": "0.6.0", "build": build, "channel": channel,
            "versionName": format!("0.6.0-{channel}.{build}"), "commit": "abc", "protocol": 2,
            "notes": "https://example.invalid/notes",
            "assets": assets.unwrap_or_else(|| json!([{"name": LINUX_ASSET, "url": "https://h/x.tar.gz", "sha256": "a".repeat(64), "size": 1}])),
        })).unwrap()
    }

    /// A status and a body.
    type Canned = (u16, Vec<u8>);

    /// Serves bodies by URL and remembers what was asked.
    struct Fake {
        bodies: Mutex<HashMap<String, Vec<Canned>>>,
        seen: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(pairs: &[(&str, u16, &[u8])]) -> Fake {
            let mut bodies: HashMap<String, Vec<Canned>> = HashMap::new();
            for (url, status, body) in pairs {
                bodies.entry(url.to_string()).or_default().push((*status, body.to_vec()));
            }
            Fake { bodies: Mutex::new(bodies), seen: Mutex::new(Vec::new()) }
        }
        fn seen(&self) -> Vec<String> {
            self.seen.lock().unwrap().clone()
        }
    }

    impl Opener for Fake {
        fn open(&self, url: &str) -> std::result::Result<Reply, NetError> {
            self.seen.lock().unwrap().push(url.to_string());
            let mut bodies = self.bodies.lock().unwrap();
            let list = bodies.get_mut(url).ok_or_else(|| NetError::Other("down".into()))?;
            let (status, body) = if list.len() > 1 { list.remove(0) } else { list[0].clone() };
            Ok(Reply { status, body: Box::new(io::Cursor::new(body)) })
        }
    }

    fn updates<'a>(opener: &'a dyn Opener, dir: &Path) -> Updates<'a> {
        Updates { opener, build: 100, directory: dir.to_path_buf() }
    }

    fn asset_for(payload: &[u8], size: Option<u64>) -> Asset {
        let hex: String = ring::digest::digest(&ring::digest::SHA256, payload).as_ref().iter().map(|b| format!("{b:02x}")).collect();
        Asset { name: LINUX_ASSET.into(), url: format!("https://h/{LINUX_ASSET}"), sha256: hex, size: size.unwrap_or(payload.len() as u64) }
    }

    fn manifest(build: i64, channel: &str, assets: &[&Asset]) -> Manifest {
        Manifest { version: "1".into(), build, channel: channel.into(), version_name: String::new(), notes: String::new(), protocol: 2,
                   assets: assets.iter().map(|a| (a.name.clone(), (*a).clone())).collect() }
    }

    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    fn rename() -> impl FnMut(&Path, &Path) -> io::Result<()> {
        |a: &Path, b: &Path| std::fs::rename(a, b)
    }

    #[test]
    fn parses_a_manifest_and_names_its_version() {
        let m = parse_manifest(&manifest_json(120, "nightly", None)).unwrap();
        assert_eq!(m.build, 120);
        assert_eq!(m.display_version(), "0.6.0 nightly 120");
        assert_eq!(m.assets[LINUX_ASSET].size, 1);
        assert_eq!(parse_manifest(&manifest_json(120, "stable", None)).unwrap().display_version(), "0.6.0");
    }

    #[test]
    fn rejects_a_manifest_it_cant_trust() {
        let bad = [
            b"not json".to_vec(),
            b"[]".to_vec(),
            manifest_json(1, "nightly", Some(json!([{"name": "x", "url": "http://insecure/x", "sha256": "a".repeat(64), "size": 1}]))),
            manifest_json(1, "nightly", Some(json!([{"name": "x", "url": "https://h/x", "sha256": "short", "size": 1}]))),
            br#"{"version": "1"}"#.to_vec(),
        ];
        for raw in bad {
            assert!(parse_manifest(&raw).is_err(), "{}", String::from_utf8_lossy(&raw));
        }
    }

    #[test]
    fn fetch_uses_the_channel_url_and_treats_404_as_no_release() {
        let dir = tmp("fetch");
        let body = manifest_json(120, "nightly", None);
        let fake = Fake::new(&[(&manifest_url("nightly"), 200, &body), (&manifest_url("stable"), 404, b"")]);
        let u = updates(&fake, &dir);
        assert_eq!(u.fetch_manifest("nightly").unwrap().unwrap().build, 120);
        assert_eq!(fake.seen(), vec![manifest_url("nightly")]);
        assert!(manifest_url("stable").contains("releases/latest/download"));
        assert_eq!(u.fetch_manifest("stable"), Ok(None));
        let down = Fake::new(&[]);
        assert!(updates(&down, &dir).fetch_manifest("stable").unwrap_err().0.contains("internet"));
    }

    #[test]
    fn newer_compares_build_numbers_and_never_offers_a_dev_build_an_update() {
        let dir = tmp("newer");
        let fake = Fake::new(&[]);
        let m = parse_manifest(&manifest_json(120, "nightly", None)).unwrap();
        let at = |build| Updates { opener: &fake, build, directory: dir.clone() };
        assert!(at(100).is_newer(Some(&m)));
        assert!(!at(120).is_newer(Some(&m)));
        assert!(!at(130).is_newer(Some(&m)));
        assert!(!at(0).is_newer(Some(&m)));
        assert!(!at(100).is_newer(None));
    }

    #[test]
    fn each_kind_of_copy_finds_its_own_file_in_a_release_with_an_appimage() {
        let asset = |name: &str| json!({"name": name, "url": format!("https://h/{name}"), "sha256": "a".repeat(64), "size": 1});
        let m = parse_manifest(&manifest_json(120, "nightly", Some(json!([asset(LINUX_ASSET), asset(APPIMAGE_ASSET), asset(WINDOWS_ASSET)])))).unwrap();
        assert_eq!(platform_asset_on(&m, false).unwrap().name, LINUX_ASSET);
        assert_eq!(platform_asset_on(&m, true).unwrap().name, WINDOWS_ASSET);
        assert_eq!(appimage_asset(&m).unwrap().name, APPIMAGE_ASSET);
        let older = parse_manifest(&manifest_json(120, "nightly", None)).unwrap();
        assert_eq!(appimage_asset(&older), None, "a release from before the AppImage offers an AppImage nothing");
    }

    #[test]
    fn download_verifies_and_reports_progress() {
        let dir = tmp("download");
        let payload = vec![b'x'; 600_000];
        let asset = asset_for(&payload, None);
        let fake = Fake::new(&[(&asset.url, 200, &payload)]);
        let mut seen = Vec::new();
        let path = updates(&fake, &dir).download(&asset, &dir, &mut |d, _| seen.push(d), &|| false).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), payload);
        assert_eq!(*seen.last().unwrap(), payload.len() as u64);
        assert!(seen.len() > 1);
        assert!(!dir.join(format!("{LINUX_ASSET}.part")).exists());
    }

    #[test]
    fn download_refuses_what_doesnt_match() {
        for (served, payload, size, message) in [(&b"tampered"[..], &b"original"[..], None, "checksum"), (b"much longer than promised", b"short", Some(5), "bigger")] {
            let dir = tmp(&format!("refuse-{message}"));
            let asset = asset_for(payload, size);
            let fake = Fake::new(&[(&asset.url, 200, served)]);
            let e = updates(&fake, &dir).download(&asset, &dir, &mut |_, _| {}, &|| false).unwrap_err();
            assert!(e.0.contains(message), "{e}");
            assert!(listing(&dir).is_empty());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_disk_is_named_and_not_blamed_on_the_internet() {
        let dir = tmp("full");
        let asset = asset_for(b"abc", None);
        // Every write to /dev/full fails the way one to a full disk does
        std::os::unix::fs::symlink("/dev/full", dir.join(format!("{}.part", asset.name))).unwrap();
        let fake = Fake::new(&[(&asset.url, 200, b"abc")]);
        let e = updates(&fake, &dir).download(&asset, &dir, &mut |_, _| {}, &|| false).unwrap_err();
        assert!(e.0.contains("No space left on device") && !e.0.contains("internet"), "{e}");
        assert!(listing(&dir).is_empty());
    }

    #[test]
    fn download_can_be_cancelled() {
        let dir = tmp("cancel");
        let asset = asset_for(b"abc", None);
        let fake = Fake::new(&[(&asset.url, 200, b"abc")]);
        let e = updates(&fake, &dir).download(&asset, &dir, &mut |_, _| {}, &|| true).unwrap_err();
        assert!(e.0.contains("Cancelled"));
    }

    #[test]
    fn download_update_recovers_when_a_nightly_is_replaced() {
        for old_payload in [&b"old"[..], b"old build much larger than new", b"older"] {
            let dir = tmp("recover");
            let dest = dir.join("dl");
            let payload = b"newer";
            let (old_asset, new_asset) = (asset_for(old_payload, None), asset_for(payload, None));
            let (old, latest) = (manifest(120, "nightly", &[&old_asset]), manifest(121, "nightly", &[&new_asset]));
            let latest_json = serde_json::to_vec(&json!({"version": "1", "build": 121, "channel": "nightly", "protocol": 2, "notes": "",
                "assets": [{"name": new_asset.name, "url": new_asset.url, "sha256": new_asset.sha256, "size": new_asset.size}]})).unwrap();
            let fake = Fake::new(&[(&old_asset.url, 200, payload), (&manifest_url("nightly"), 200, &latest_json)]);
            let mut latest_named = latest.clone();
            latest_named.version_name = "1".into();
            let (selected, path) = updates(&fake, &dir).download_update(&old, &old_asset, &dest, &mut |_, _| {}, &|| false).unwrap();
            assert_eq!(selected, latest_named);
            assert_eq!(std::fs::read(path).unwrap(), payload);
            assert_eq!(fake.seen().iter().filter(|u| **u == old_asset.url).count(), 2);
            assert_eq!(listing(&dest), vec![new_asset.name.clone()]);
        }
    }

    #[test]
    fn download_update_does_not_accept_an_invalid_replacement() {
        for replacement in ["same", "older", "missing", "channel", "rolled back", "corrupt"] {
            let dir = tmp(&format!("invalid-{}", replacement.replace(' ', "-")));
            let asset = asset_for(b"old", None);
            let build = match replacement { "same" => 120, "older" => 119, _ => 121 };
            let channel = if replacement == "channel" { "stable" } else { "nightly" };
            let assets = if replacement == "missing" { json!([]) } else {
                json!([{"name": asset.name, "url": asset.url, "sha256": asset.sha256, "size": asset.size}])
            };
            let latest_json = serde_json::to_vec(&json!({"version": "1", "build": build, "channel": channel, "assets": assets})).unwrap();
            if replacement == "rolled back" {
                std::fs::write(dir.join(update_guard::FAILED), r#"{"build": 121}"#).unwrap();
            }
            let fake = Fake::new(&[(&asset.url, 200, b"odd"), (&manifest_url("nightly"), 200, &latest_json)]);
            let e = updates(&fake, &dir).download_update(&manifest(120, "nightly", &[&asset]), &asset, &dir.join("dl"), &mut |_, _| {}, &|| false).unwrap_err();
            assert!(e.0.contains("checksum"), "{replacement}: {e}");
            let downloads = fake.seen().iter().filter(|u| **u == asset.url).count();
            assert_eq!(downloads, if replacement == "corrupt" { 2 } else { 1 }, "{replacement}");
        }
    }

    #[test]
    fn download_update_does_not_refresh_after_success_or_cancellation() {
        let dir = tmp("norefresh");
        let asset = asset_for(b"old", None);
        let old = manifest(120, "nightly", &[&asset]);
        let fake = Fake::new(&[(&asset.url, 200, b"old")]);
        let u = updates(&fake, &dir);
        assert_eq!(u.download_update(&old, &asset, &dir, &mut |_, _| {}, &|| false).unwrap().0, old);
        assert!(u.download_update(&old, &asset, &dir, &mut |_, _| {}, &|| true).unwrap_err().0.contains("Cancelled"));
        assert!(!fake.seen().contains(&manifest_url("nightly")));
    }

    /// A server that behaves like a network without internet behind it.
    fn offline_url(behaviour: &'static str) -> String {
        use std::net::TcpListener;
        match behaviour {
            "refused" => {
                let port = telescope_core::testing::free_port();
                return format!("http://127.0.0.1:{port}/x");
            }
            "no dns" => return "http://telescope-update-test.invalid/x".into(),
            _ => {}
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut conn, _)) = listener.accept() else { return };
            let mut buf = [0u8; 4096];
            let head = b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n{";
            match behaviour {
                "no answer" => std::thread::sleep(Duration::from_secs(4)),
                "stalls mid body" => {
                    let _ = conn.read(&mut buf);
                    let _ = conn.write_all(head);
                    std::thread::sleep(Duration::from_secs(4));
                }
                "cut off" => {
                    let _ = conn.read(&mut buf);
                    let _ = conn.write_all(head);
                }
                "not http" => {
                    let _ = conn.read(&mut buf);
                    let _ = conn.write_all(b"hello\r\n\r\n");
                }
                "reset" => {
                    let _ = conn.read(&mut buf);
                    socket_linger_zero(&conn);
                }
                _ => {
                    let _ = conn.read(&mut buf);
                    let body = b"<html>Log in to use this wifi</html>";
                    let _ = conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes());
                    let _ = conn.write_all(body);
                }
            }
        });
        format!("http://127.0.0.1:{port}/x")
    }

    #[cfg(unix)]
    fn socket_linger_zero(conn: &std::net::TcpStream) {
        use std::os::fd::AsRawFd;
        let linger = libc::linger { l_onoff: 1, l_linger: 0 };
        // SAFETY: conn keeps the socket open and the length is the size of the value pointed to
        let set = unsafe {
            libc::setsockopt(conn.as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER, &linger as *const _ as *const libc::c_void,
                             std::mem::size_of::<libc::linger>() as libc::socklen_t)
        };
        assert_eq!(set, 0, "{}", std::io::Error::last_os_error());
    }

    #[cfg(not(unix))]
    fn socket_linger_zero(_conn: &std::net::TcpStream) {}

    const OFFLINE: [&str; 8] = ["refused", "no dns", "no answer", "stalls mid body", "cut off", "not http", "reset", "login page"];

    /// Web at a short timeout, sent wherever it's asked to the offline server.
    struct Redirected {
        url: String,
        web: Web,
    }

    impl Opener for Redirected {
        fn open(&self, _url: &str) -> std::result::Result<Reply, NetError> {
            self.web.open(&self.url)
        }
    }

    #[test]
    fn a_check_without_internet_fails_with_a_message() {
        let dir = tmp("offline-check");
        for behaviour in OFFLINE {
            let opener = Redirected { url: offline_url(behaviour), web: Web { timeout: Duration::from_millis(500) } };
            let started = std::time::Instant::now();
            assert!(updates(&opener, &dir).fetch_manifest("stable").is_err(), "{behaviour}");
            assert!(started.elapsed() < Duration::from_secs(3), "{behaviour}");
        }
    }

    #[test]
    fn a_download_without_internet_fails_and_leaves_nothing() {
        for behaviour in OFFLINE {
            let dir = tmp(&format!("offline-dl-{}", behaviour.replace(' ', "-")));
            let opener = Redirected { url: offline_url(behaviour), web: Web { timeout: Duration::from_millis(500) } };
            let started = std::time::Instant::now();
            let e = updates(&opener, &dir).download(&asset_for(&[b'z'; 1000], None), &dir, &mut |_, _| {}, &|| false).unwrap_err();
            assert!(started.elapsed() < Duration::from_secs(3), "{behaviour}");
            assert!(listing(&dir).is_empty(), "{behaviour}");
            if behaviour != "login page" {
                assert!(e.0.contains("internet connection"), "{behaviour}: {e}");
            }
        }
    }

    #[test]
    fn windows_install_renames_the_running_exe_and_replaces_changed_files() {
        let root = tmp("win");
        let app = root.join("app");
        std::fs::create_dir_all(app.join("unitycapture")).unwrap();
        std::fs::write(app.join(EXE_NAME), "old exe").unwrap();
        std::fs::write(app.join("unitycapture/UnityCaptureFilter64.dll"), "same dll").unwrap();
        std::fs::write(app.join("Telescope.apk"), "old apk").unwrap();
        let archive = zip_of(&root.join(WINDOWS_ASSET), &[(EXE_NAME, b"new exe"), ("unitycapture/UnityCaptureFilter64.dll", b"same dll"), ("Telescope.apk", b"new apk")]);
        let result = install_windows(&archive, &app, 0, &mut rename()).unwrap();
        assert_eq!(std::fs::read_to_string(app.join(EXE_NAME)).unwrap(), "new exe");
        assert_eq!(std::fs::read_to_string(app.join(OLD_EXE_NAME)).unwrap(), "old exe");
        assert_eq!(std::fs::read_to_string(app.join("Telescope.apk")).unwrap(), "new apk");
        assert_eq!(result.relaunch, vec![app.join(EXE_NAME).to_string_lossy().into_owned(), "--after-update".into()]);
        assert!(!app.join(STAGING_DIR).exists());
        assert!(app.join(OLD_EXE_NAME).exists());
        update_guard::confirm(&app);
        update_guard::clean_up_after_update(&app, None);
        assert!(!app.join(OLD_EXE_NAME).exists());
    }

    #[test]
    fn the_first_folder_build_installs_over_the_single_exe() {
        let root = tmp("folder");
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join(EXE_NAME), "onefile exe").unwrap();
        let archive = zip_of(&root.join(WINDOWS_ASSET), &[(EXE_NAME, b"folder exe"), ("lib-130/python311.dll", b"py"), ("lib-130/PyQt6/Qt6/x.dll", b"qt")]);
        install_windows(&archive, &app, 0, &mut rename()).unwrap();
        assert_eq!(std::fs::read_to_string(app.join(EXE_NAME)).unwrap(), "folder exe");
        assert_eq!(std::fs::read_to_string(app.join("lib-130/PyQt6/Qt6/x.dll")).unwrap(), "qt");
        update_guard::confirm(&app);
        update_guard::clean_up_after_update(&app, None);
        assert!(!app.join(OLD_EXE_NAME).exists());
        // Python keeps its running lib-130 here; this app runs from no lib folder, so a Python build's goes too
        assert!(!app.join("lib-130").exists());
    }

    #[test]
    fn a_folder_build_update_adds_its_own_libs_and_the_old_ones_go_on_the_next_start() {
        let root = tmp("libs");
        let app = root.join("app");
        std::fs::create_dir_all(app.join("lib-130/PyQt6")).unwrap();
        std::fs::write(app.join("lib-130/python311.dll"), "old py").unwrap();
        std::fs::write(app.join(EXE_NAME), "exe 130").unwrap();
        std::fs::create_dir_all(app.join("platform-tools")).unwrap();
        std::fs::write(app.join("platform-tools/adb.exe"), "adb").unwrap();
        let archive = zip_of(&root.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("lib-131/python311.dll", b"new py"), ("platform-tools/adb.exe", b"adb")]);
        let result = install_windows(&archive, &app, 0, &mut rename()).unwrap();
        assert!(result.skipped.is_empty());
        assert_eq!(std::fs::read_to_string(app.join("lib-130/python311.dll")).unwrap(), "old py");
        assert_eq!(std::fs::read_to_string(app.join("lib-131/python311.dll")).unwrap(), "new py");
        update_guard::clean_up_after_update(&app, None);
        assert!(app.join("lib-130").exists()); // kept until the new version has started once
        update_guard::confirm(&app);
        update_guard::clean_up_after_update(&app, None);
        assert!(!app.join("lib-130").exists());
        assert!(app.join("lib-131").is_dir());
        assert!(app.join("platform-tools/adb.exe").exists());
    }

    #[test]
    fn the_new_lib_folder_is_in_place_before_the_exe_is_swapped() {
        let root = tmp("order");
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join(EXE_NAME), "exe 130").unwrap();
        let archive = zip_of(&root.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("lib-131/a.dll", b"a"), ("lib-131/sub/b.dll", b"b")]);
        let mut seen = Vec::new();
        let lib = app.join("lib-131");
        let mut mv = |a: &Path, b: &Path| {
            if b.ends_with(EXE_NAME) && std::fs::read_to_string(a).is_ok_and(|t| t.contains("131")) {
                let mut found: Vec<String> = Vec::new();
                fn walk(d: &Path, out: &mut Vec<String>) {
                    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                        out.push(e.file_name().to_string_lossy().into_owned());
                        walk(&e.path(), out);
                    }
                }
                walk(&lib, &mut found);
                found.sort();
                seen.push(found);
            }
            std::fs::rename(a, b)
        };
        install_windows(&archive, &app, 0, &mut mv).unwrap();
        assert_eq!(seen, vec![vec!["a.dll".to_string(), "b.dll".into(), "sub".into()]]);
    }

    #[test]
    fn an_old_exe_left_from_an_earlier_update_is_never_rolled_back_to() {
        let root = tmp("stale-old");
        let app = root.join("app");
        std::fs::create_dir_all(app.join("lib-130")).unwrap();
        std::fs::write(app.join(EXE_NAME), "exe 130").unwrap();
        std::fs::write(app.join(OLD_EXE_NAME), "exe stale").unwrap(); // its lib folder is long gone
        let archive = zip_of(&root.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("lib-131/python311.dll", b"py 131")]);
        let mut lib_move_fails = |a: &Path, b: &Path| {
            if a.file_name().is_some_and(|n| n.to_string_lossy().starts_with("lib-")) {
                return Err(io::Error::other("in use"));
            }
            std::fs::rename(a, b)
        };
        let e = install_windows(&archive, &app, 131, &mut lib_move_fails).unwrap_err();
        assert!(e.0.contains("in use"), "{e}");
        assert_eq!(std::fs::read_to_string(app.join(EXE_NAME)).unwrap(), "exe 130");
        assert!(update_guard::read_journal(&app).is_none());
    }

    #[test]
    fn a_failed_download_keeps_its_own_error_when_the_second_look_fails_too() {
        let dir = tmp("second-look");
        let asset = asset_for(b"old", None);
        let fake = Fake::new(&[(&asset.url, 200, b"odd"), (&manifest_url("nightly"), 500, b"")]);
        let e = updates(&fake, &dir).download_update(&manifest(120, "nightly", &[&asset]), &asset, &dir.join("dl"), &mut |_, _| {}, &|| false).unwrap_err();
        assert!(!e.0.contains("check for updates"), "{e}");
    }

    #[test]
    fn windows_install_refuses_an_archive_without_the_app() {
        let root = tmp("noapp");
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join(EXE_NAME), "old exe").unwrap();
        let e = install_windows(&zip_of(&root.join("w.zip"), &[("readme.txt", b"hi")]), &app, 0, &mut rename()).unwrap_err();
        assert!(e.0.contains("doesn't contain"));
        assert_eq!(std::fs::read_to_string(app.join(EXE_NAME)).unwrap(), "old exe");
    }

    #[test]
    fn windows_install_refuses_an_exe_windows_wont_load() {
        let root = tmp("noload");
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join(EXE_NAME), "old exe").unwrap();
        let archive = zip_of(&root.join("w.zip"), &[(EXE_NAME, b"new exe")]);
        let seen = Mutex::new(None);
        let e = install_windows_if(&archive, &app, 131, &mut rename(), &|exe| {
            *seen.lock().unwrap() = Some(std::fs::read_to_string(exe).unwrap());
            false
        }).unwrap_err();
        assert!(e.0.contains("can't start"), "{e}");
        assert_eq!(seen.lock().unwrap().as_deref(), Some("new exe"));
        assert_eq!(std::fs::read_to_string(app.join(EXE_NAME)).unwrap(), "old exe");
        assert!(!app.join(STAGING_DIR).exists());
        assert!(update_guard::read_journal(&app).is_none());
    }

    #[test]
    fn windows_install_replaces_a_stale_previous_folder() {
        let root = tmp("stale-prev");
        let app = root.join("app");
        std::fs::create_dir_all(app.join(PREVIOUS_DIR)).unwrap();
        std::fs::write(app.join(PREVIOUS_DIR).join("Telescope.apk"), "stale").unwrap();
        std::fs::write(app.join(EXE_NAME), "old exe").unwrap();
        std::fs::write(app.join("Telescope.apk"), "old apk").unwrap();
        install_windows(&zip_of(&root.join("w.zip"), &[(EXE_NAME, b"new exe"), ("Telescope.apk", b"new apk")]), &app, 0, &mut rename()).unwrap();
        assert_eq!(std::fs::read_to_string(app.join(PREVIOUS_DIR).join("Telescope.apk")).unwrap(), "old apk");
    }

    #[test]
    fn an_archive_escaping_its_folder_is_refused() {
        let root = tmp("escape");
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        let e = install_windows(&zip_of(&root.join("w.zip"), &[("../evil.exe", b"x")]), &app, 0, &mut rename()).unwrap_err();
        assert!(e.0.contains("unexpected"));
        assert!(!root.join("evil.exe").exists());
    }

    fn linux_app(root: &Path) -> PathBuf {
        let app = root.join("app");
        std::fs::create_dir_all(app.join("telescope")).unwrap();
        std::fs::write(app.join("main.py"), "old").unwrap();
        std::fs::write(app.join("telescope/app.py"), "old").unwrap();
        std::fs::write(app.join("telescope/gone.py"), "removed in the new version").unwrap();
        std::fs::write(app.join("start.sh"), "old").unwrap();
        std::fs::write(app.join("notes-the-user-kept.txt"), "mine").unwrap();
        app
    }

    const NEW_LINUX: [(&str, &[u8]); 4] = [("main.py", b"new"), ("telescope/app.py", b"new"), ("start.sh", b"#!/bin/sh\n"), ("requirements.txt", b"x")];

    #[test]
    fn linux_install_swaps_the_app_and_keeps_the_old_one() {
        let root = tmp("linux");
        let app = linux_app(&root);
        let result = install_linux(&tarball(&root.join("l.tar.gz"), &NEW_LINUX), &app, 0, &mut rename()).unwrap();
        assert_eq!(std::fs::read_to_string(app.join("main.py")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(app.join("telescope/app.py")).unwrap(), "new");
        assert!(!app.join("telescope/gone.py").exists());
        assert_eq!(std::fs::read_to_string(app.join("notes-the-user-kept.txt")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(app.join(".previous/main.py")).unwrap(), "old");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(app.join("start.sh")).unwrap().permissions().mode() & 0o111, 0o111);
        }
        assert_eq!(result.relaunch, vec![app.join("start.sh").to_string_lossy().into_owned(), "--after-update".into()]);
    }

    #[cfg(unix)]
    #[test]
    fn the_new_version_saves_its_window_without_starting() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp("window-ahead");
        let (program, said) = (dir.join("start.sh"), dir.join("said"));
        std::fs::write(&program, format!("#!/bin/sh\necho \"$@\" >> '{}'\n", said.display())).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let start = |rest: &[&str]| [&[program.to_string_lossy().into_owned()][..], &rest.iter().map(|s| s.to_string()).collect::<Vec<_>>()].concat();
        save_window(&start(&["--after-update"]), &|| false);
        save_window(&start(&["--appimage-extract-and-run", "--after-update"]), &|| false);
        save_window(&start(&["--after-update", "--moved-from", "old"]), &|| false);
        // The setup, started as admin, restarts Telescope itself
        save_window(&[], &|| false);
        assert_eq!(std::fs::read_to_string(&said).unwrap(), "save-windows mine\n--appimage-extract-and-run save-windows mine\nsave-windows mine\n");
        // Quitting meanwhile doesn't wait for it
        std::fs::write(&program, "#!/bin/sh\nexec sleep 30\n").unwrap();
        let began = std::time::Instant::now();
        save_window(&start(&["--after-update"]), &|| true);
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[cfg(unix)]
    #[test]
    fn linux_install_rolls_back_when_a_swap_fails() {
        let root = tmp("linux-fail");
        let app = linux_app(&root);
        let mut flaky = |a: &Path, b: &Path| {
            if b.ends_with("start.sh") && a.to_string_lossy().contains(STAGING_DIR) {
                return Err(io::Error::from_raw_os_error(13));
            }
            std::fs::rename(a, b)
        };
        let e = install_linux(&tarball(&root.join("l.tar.gz"), &NEW_LINUX), &app, 0, &mut flaky).unwrap_err();
        assert!(e.0.contains("Permission denied") && !e.0.contains("os error"), "{e}");
        assert_eq!(std::fs::read_to_string(app.join("main.py")).unwrap(), "old");
        assert!(app.join("telescope/gone.py").exists());
        assert_eq!(std::fs::read_to_string(app.join("start.sh")).unwrap(), "old");
        assert!(!app.join("requirements.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn linux_install_stops_when_an_old_previous_folder_cannot_be_removed() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let root = tmp("linux-stale-previous");
        if std::fs::metadata(&root).unwrap().uid() == 0 {
            return; // root removes anything
        }
        let app = linux_app(&root);
        let stuck = app.join(".previous/stuck");
        std::fs::create_dir_all(&stuck).unwrap();
        std::fs::write(stuck.join("main.py"), "a stale copy").unwrap();
        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = install_linux(&tarball(&root.join("l.tar.gz"), &NEW_LINUX), &app, 0, &mut rename());
        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o700)).unwrap();
        // Carrying on would back up nothing new and a roll-back would restore the stale copy
        assert!(result.is_err(), "installed over a stale .previous");
        assert_eq!(std::fs::read_to_string(app.join("main.py")).unwrap(), "old");
        assert!(update_guard::read_journal(&app).is_none());
        assert!(!app.join(STAGING_DIR).exists());
    }

    #[test]
    fn linux_install_takes_this_apps_own_build() {
        let root = tmp("linux-rs");
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("telescope-rs"), "old").unwrap();
        let result = install_linux(&tarball(&root.join("l.tar.gz"), &[("telescope-rs", b"new")]), &app, 0, &mut rename()).unwrap();
        assert_eq!(std::fs::read_to_string(app.join("telescope-rs")).unwrap(), "new");
        assert_eq!(result.relaunch[0], app.join("telescope-rs").to_string_lossy());
        let e = install_linux(&tarball(&root.join("x.tar.gz"), &[("readme", b"hi")]), &app, 0, &mut rename()).unwrap_err();
        assert!(e.0.contains("doesn't contain"));
    }

    const RELEASE: [(&str, &[u8]); 5] = [("telescope-rs", b"new"), ("start.sh", b"#!/bin/sh\n"), ("ui-kit/ui-kit.slint", b"new"), ("lib/fallback/libva.so.2", b"new"), ("lib/gphoto2/x.so", b"new")];

    fn release_in(app: &Path) {
        for (name, body) in [("telescope-rs", "old"), ("start.sh", "old"), ("ui-kit/ui-kit.slint", "old"), ("lib/fallback/libva.so.2", "old"), ("lib/gphoto2/gone.so", "old")] {
            std::fs::create_dir_all(app.join(name).parent().unwrap()).unwrap();
            std::fs::write(app.join(name), body).unwrap();
        }
    }

    #[test]
    fn a_tarball_unpacked_beside_a_users_lib_is_refused_and_nothing_moves() {
        let root = tmp("linux-shared");
        let app = root.join("app");
        release_in(&app);
        // A user's own lib and ui-kit sit where Telescope's would be: the first update must not take them
        std::fs::remove_dir_all(app.join("lib")).unwrap();
        std::fs::remove_dir_all(app.join("ui-kit")).unwrap();
        std::fs::create_dir_all(app.join("lib")).unwrap();
        std::fs::write(app.join("lib/libmine.so"), "mine").unwrap();
        std::fs::create_dir_all(app.join("ui-kit")).unwrap();
        std::fs::write(app.join("ui-kit/fonts"), "mine").unwrap();
        let e = install_linux(&tarball(&root.join("l.tar.gz"), &RELEASE), &app, 0, &mut rename()).unwrap_err();
        assert!(e.0.contains("lib") && e.0.contains("of yours"), "{e}");
        assert_eq!(std::fs::read_to_string(app.join("lib/libmine.so")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(app.join("ui-kit/fonts")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(app.join("telescope-rs")).unwrap(), "old");
        assert!(!app.join(PREVIOUS_DIR).exists() && !app.join(STAGING_DIR).exists());
        assert!(update_guard::read_journal(&app).is_none());
        assert!(!app.join("lib/fallback").exists());
    }

    #[test]
    fn a_tarball_beside_a_folder_that_isnt_telescopes_at_all_is_refused() {
        let root = tmp("linux-not-telescope");
        let app = root.join("app");
        std::fs::create_dir_all(app.join("lib")).unwrap();
        std::fs::write(app.join("lib/libmine.so"), "mine").unwrap();
        let e = install_linux(&tarball(&root.join("l.tar.gz"), &RELEASE), &app, 0, &mut rename()).unwrap_err();
        assert!(e.0.contains("lib"), "{e}");
        assert_eq!(std::fs::read_to_string(app.join("lib/libmine.so")).unwrap(), "mine");
        assert!(!app.join("telescope-rs").exists());
    }

    #[test]
    fn a_clean_install_folder_still_updates_beside_the_users_other_files() {
        let root = tmp("linux-clean");
        let app = root.join("app");
        release_in(&app);
        std::fs::create_dir_all(app.join("my-stuff")).unwrap();
        std::fs::write(app.join("my-stuff/a.txt"), "mine").unwrap();
        install_linux(&tarball(&root.join("l.tar.gz"), &RELEASE), &app, 0, &mut rename()).unwrap();
        assert_eq!(std::fs::read_to_string(app.join("telescope-rs")).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(app.join("lib/gphoto2/x.so")).unwrap(), "new");
        assert!(!app.join("lib/gphoto2/gone.so").exists());
        assert_eq!(std::fs::read_to_string(app.join(".previous/lib/gphoto2/gone.so")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(app.join("my-stuff/a.txt")).unwrap(), "mine");
    }

    #[test]
    fn old_download_folders_of_other_runs_are_swept_and_nothing_else() {
        let temp = tmp("sweep");
        for name in ["telescope-update-100-0", "telescope-update-1000-0", "telescope-update-200-0", "other-folder"] {
            std::fs::create_dir_all(temp.join(name)).unwrap();
            std::fs::write(temp.join(name).join("TelescopeSetup.exe"), b"x").unwrap();
        }
        std::fs::write(temp.join("telescope-update-300-0"), b"a file").unwrap();
        // Nothing is old enough yet
        sweep_downloads(&temp, 100, Duration::from_secs(3600));
        assert_eq!(listing(&temp).len(), 5);
        // Everything is, but this run's own folder and what isn't a download folder stay
        sweep_downloads(&temp, 100, Duration::ZERO);
        assert_eq!(listing(&temp), ["other-folder", "telescope-update-100-0", "telescope-update-300-0"]);
    }

    #[test]
    fn a_source_checkout_or_read_only_folder_only_gets_a_link() {
        let root = tmp("blocker");
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        assert_eq!(self_update_blocker(&app, "nightly"), None);
        assert!(self_update_blocker(&root.join("missing"), "nightly").unwrap().contains("writable"));
        // A folder that's there but won't take a file (root writes anywhere, so the check can't be made as root)
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if std::fs::metadata(&app).unwrap().uid() != 0 {
                std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o500)).unwrap();
                let blocked = self_update_blocker(&app, "nightly");
                let checkout = self_update_blocker(&app, "dev");
                std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o700)).unwrap();
                assert!(blocked.unwrap().contains("writable"));
                assert!(checkout.unwrap().contains("source checkout"));
            }
        }
        assert!(self_update_blocker(&app, "dev").unwrap().contains("source checkout"));
    }

    #[test]
    fn a_copy_installed_for_the_whole_system_points_to_the_package_manager() {
        #[cfg(unix)]
        {
            assert!(owned_by_system(Path::new("/usr")));
            // root writes anywhere, so the blocker itself can only be seen as a user
            if !writable(Path::new("/usr")) {
                assert!(self_update_blocker(Path::new("/usr"), "nightly").unwrap().contains("package manager"));
            }
        }
    }

    #[test]
    fn a_rolled_back_build_is_named_and_can_be_tried_again() {
        let dir = tmp("rolled");
        std::fs::write(dir.join(".update-failed"), r#"{"build": 200}"#).unwrap();
        let fake = Fake::new(&[]);
        let at = |build| Updates { opener: &fake, build, directory: dir.clone() };
        let m = manifest(200, "nightly", &[]);
        assert!(at(150).was_rolled_back(Some(&m)));
        assert!(!at(150).is_newer(Some(&m)));
        assert!(!at(150).was_rolled_back(Some(&manifest(201, "nightly", &[]))));
        assert!(!at(200).was_rolled_back(Some(&m)));
        at(150).forget_rolled_back();
        assert!(at(150).is_newer(Some(&m)));
    }

    /// The folder's files, as a sorted list of relative names.
    fn left_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// A full disk mostly shows here on Windows, which lets the temp folder use space it keeps back from the app's.
    #[test]
    fn what_the_system_says_against_unpacking_is_passed_on() {
        let dir = tmp("unpack-reason");
        std::fs::write(dir.join("app"), "a file where the folder should go").unwrap();
        let zip = zip_of(&dir.join("update.zip"), &[(EXE_NAME, b"new")]);
        let error = extract(&zip, &dir.join("app").join(STAGING_DIR)).unwrap_err().0;
        assert!(error.starts_with("The update couldn't be unpacked: ") && !error.contains("os error"), "{error}");
        // As the archive readers hand on a full disk: inside errors of their own
        let full = || io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 });
        let words = format!("The update couldn't be unpacked: {}", strerror(&full()));
        assert_eq!(unpack_failed(&zip::result::ZipError::Io(full())).0, words);
        #[derive(Debug)]
        struct Wrapped(io::Error);
        impl std::fmt::Display for Wrapped {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("failed to unpack") }
        }
        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> { Some(&self.0) }
        }
        assert_eq!(unpack_failed(&io::Error::other(Wrapped(full()))).0, words);
        std::fs::write(dir.join("broken.zip"), "not a zip").unwrap();
        assert_eq!(extract(&dir.join("broken.zip"), &dir.join("staging")).unwrap_err().0, "The download couldn't be unpacked.");
    }

    #[test]
    fn an_update_that_cannot_be_unpacked_leaves_no_staging_folder_behind() {
        let root = tmp("unpack-fails");
        let app = root.join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join(EXE_NAME), "old exe").unwrap();
        // The second file's bytes are damaged, so unpacking fails after the first has been written (a full disk fails the same way)
        let archive = root.join("w.zip");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, data) in [(EXE_NAME, vec![1u8; 64]), ("big.bin", vec![7u8; 4096])] {
            z.start_file(name, stored).unwrap();
            z.write_all(&data).unwrap();
        }
        z.finish().unwrap();
        let mut bytes = std::fs::read(&archive).unwrap();
        let at = bytes.windows(4096).position(|w| w.iter().all(|b| *b == 7)).unwrap();
        bytes[at + 100] = 8;
        std::fs::write(&archive, bytes).unwrap();
        assert!(install_windows(&archive, &app, 0, &mut rename()).is_err());
        assert_eq!(std::fs::read_to_string(app.join(EXE_NAME)).unwrap(), "old exe");
        assert_eq!(left_in(&app), [EXE_NAME]);
    }

    #[test]
    fn an_update_whose_journal_cannot_be_written_leaves_nothing_behind() {
        let root = tmp("journal-fails");
        let app = linux_app(&root);
        let before = left_in(&app);
        let mut full = |a: &Path, b: &Path| {
            if b.ends_with(update_guard::JOURNAL) {
                return Err(io::Error::from_raw_os_error(28));
            }
            std::fs::rename(a, b)
        };
        assert!(install_linux(&tarball(&root.join("l.tar.gz"), &NEW_LINUX), &app, 0, &mut full).is_err());
        assert_eq!(left_in(&app), before);
    }
}
