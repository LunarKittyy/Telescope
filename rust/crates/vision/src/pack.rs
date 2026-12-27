//! The vision pack: MediaPipe and its models as one download from the release, checked and unpacked. It lands
//! in the same folder the Python app uses, one folder per pack id, so a pack either app downloaded works for both.

use ring::digest::{Context, SHA256};
use serde_json::Value;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;
use telescope_core::i18n::tr;

pub const SEGMENTER_MODEL: &str = "selfie_segmenter_landscape.tflite";
pub const POSE_MODEL: &str = "pose_landmarker_lite.task";
/// The face finder Auto framing follows faces with while effects are lighter; a pack from before it has none and the pose model does it all.
pub const FACE_MODEL: &str = "blaze_face_short_range.tflite";
/// Written last, holding the pack's id: a folder without it is a download that didn't finish.
pub const DONE: &str = ".verified";
/// How long connecting, the server's answer and each wait for more bytes may take: it bounds a dead connection, never the whole download.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Zips of the same files can come out a little bigger on another machine's zlib or liblzma.
const SLACK: f64 = 1.1;
const CHUNK: usize = 256 * 1024;
/// Most bytes a pack may unpack to (the Linux pack is 135 MB, the Windows one smaller), so a small zip that expands to gigabytes is stopped
/// while it's unpacked and not after. Raise it when a pin bump makes the pack grow (build_vision_pack.py prints the unpacked size).
pub const MAX_UNPACKED: u64 = 160 * 1024 * 1024;
/// What tools/build_vision_pack.py --write recorded for this version.
pub const PACK_INFO: &str = include_str!("../vision_pack.json");
/// And tools/build_matting_pack.py --write for the high quality cutout's download.
pub const MATTING_INFO: &str = include_str!("../matting_pack.json");

/// Which of the two downloads: the vision pack (MediaPipe) or the high quality cutout's (ONNX Runtime and the matting model).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Vision,
    Matting,
}

impl Kind {
    /// The start of the zip's name on the release.
    fn asset(self) -> &'static str {
        match self {
            Kind::Vision => "vision",
            Kind::Matting => "matting",
        }
    }
}

/// Why the pack couldn't be downloaded or unpacked, said for the person who clicked Download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackError(pub String);

impl std::fmt::Display for PackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where vision packs are unpacked, one folder per pack (vision_pack.default_dir).
pub fn default_dir() -> PathBuf {
    dir_for(Kind::Vision)
}

/// The same for the high quality cutout's downloads, next to the vision packs so removing one never touches the other.
pub fn matting_dir() -> PathBuf {
    dir_for(Kind::Matting)
}

fn dir_for(kind: Kind) -> PathBuf {
    dir_in(kind.asset(), &|name| std::env::var_os(name).filter(|v| !v.is_empty()))
}

/// dir_for with the environment passed in: a dev profile keeps its packs in its own folder, so a dev run never touches the real ones.
fn dir_in(folder: &str, env: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> PathBuf {
    if let Some(dev) = env(telescope_core::config::DEV_PROFILE_ENV) {
        return PathBuf::from(dev).join(folder);
    }
    let home = || env("HOME").or_else(|| env("USERPROFILE")).map(PathBuf::from).unwrap_or_default();
    if cfg!(windows) {
        let base = env("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(home);
        return base.join("Telescope").join(folder);
    }
    let base = env("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local").join("share"));
    base.join("telescope").join(folder)
}

/// Which pack this computer needs, or None when there isn't one for it (only 64-bit Intel/AMD for now).
pub fn platform_key() -> Option<&'static str> {
    if std::env::consts::ARCH != "x86_64" {
        return None;
    }
    if cfg!(windows) { Some("windows") } else if cfg!(target_os = "linux") { Some("linux") } else { None }
}

/// Whether this processor runs MediaPipe's library: the Linux one is built for AVX and AES and ends the whole program without them, the Windows one looks first.
fn runs_mediapipe(key: &str) -> bool {
    #[cfg(target_arch = "x86_64")]
    let enough = is_x86_feature_detected!("avx") && is_x86_feature_detected!("aes") && is_x86_feature_detected!("pclmulqdq") && is_x86_feature_detected!("popcnt");
    #[cfg(not(target_arch = "x86_64"))]
    let enough = false;
    key != "linux" || enough
}

/// This platform's entry in vision_pack.json.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PackInfo {
    pub kind: Kind,
    pub key: Option<String>,
    /// The full sha256 of the pack's files (tree_hash), None without an entry.
    pub id: Option<String>,
    pub size: u64,
    /// The ids of older packs this version still runs, newest first, so an update doesn't make everyone download again (they may lack a newer model).
    pub older: Vec<String>,
}

impl PackInfo {
    /// The entry this build ships with, for this computer. A processor that can't run MediaPipe has none, so an installed pack isn't loaded either.
    pub fn current() -> PackInfo {
        PackInfo::current_if(runs_mediapipe)
    }

    pub(crate) fn current_if(runs: impl Fn(&str) -> bool) -> PackInfo {
        let info: Value = serde_json::from_str(PACK_INFO).unwrap_or(Value::Null);
        PackInfo::from_json(&info, platform_key().filter(|key| runs(key)))
    }

    /// The entry the high quality cutout's download ships with, for this computer.
    pub fn current_matting() -> PackInfo {
        let info: Value = serde_json::from_str(MATTING_INFO).unwrap_or(Value::Null);
        PackInfo::from_json_for(Kind::Matting, &info, platform_key())
    }

    pub fn from_json(info: &Value, key: Option<&str>) -> PackInfo {
        PackInfo::from_json_for(Kind::Vision, info, key)
    }

    pub fn from_json_for(kind: Kind, info: &Value, key: Option<&str>) -> PackInfo {
        let entry = key.and_then(|k| info.get(k)).filter(|e| e.get("id").is_some_and(Value::is_string));
        PackInfo {
            kind,
            key: key.map(str::to_string),
            id: entry.and_then(|e| e["id"].as_str()).map(str::to_string),
            size: entry.and_then(|e| e.get("size")).and_then(Value::as_u64).unwrap_or(0),
            older: entry.and_then(|e| e.get("older")).and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default(),
        }
    }

    /// The folder name: the id's first 16 characters.
    pub fn pack_id(&self) -> Option<String> {
        self.id.as_ref().map(|id| id.chars().take(16).collect())
    }

    pub fn asset_name(&self) -> Option<String> {
        Some(format!("Telescope-{}-{}-{}.zip", self.kind.asset(), self.key.as_ref()?, self.pack_id()?))
    }

    pub fn download_size(&self) -> u64 {
        if self.id.is_some() { self.size } else { 0 }
    }

    /// This version's pack is unpacked and checked (cheap: nothing is loaded).
    pub fn installed(&self, vision_dir: &Path) -> bool {
        let Some(pid) = self.pack_id() else { return false };
        std::fs::read_to_string(vision_dir.join(&pid).join(DONE)).is_ok_and(|t| t.trim() == pid)
    }

    /// The packs this version runs that are unpacked and checked, this version's first and then the older ones, newest first.
    pub fn installed_packs<'a>(&'a self, vision_dir: &'a Path) -> impl Iterator<Item = PackInfo> + 'a {
        let ids = self.id.iter().chain(&self.older);
        ids.map(|id| PackInfo { id: Some(id.clone()), older: Vec::new(), ..self.clone() }).filter(|info| info.installed(vision_dir))
    }

    /// The pack to load: this version's when it is unpacked and checked, else the newest older one this version still runs.
    pub fn usable(&self, vision_dir: &Path) -> Option<PackInfo> {
        self.installed_packs(vision_dir).next()
    }

    /// The pack this version uses: site/ holds MediaPipe, models/ its models.
    pub fn folder(&self, vision_dir: &Path) -> PathBuf {
        vision_dir.join(self.pack_id().unwrap_or_else(|| "none".into()))
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let mut c = Context::new(&SHA256);
    c.update(data);
    hex(c.finish().as_ref())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn files_under(folder: &Path, rel: &mut Vec<String>, out: &mut Vec<(Vec<String>, PathBuf)>) -> io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        rel.push(entry.file_name().to_string_lossy().into_owned());
        let meta = std::fs::metadata(&path)?;
        if meta.is_dir() {
            files_under(&path, rel, out)?;
        } else if meta.is_file() {
            out.push((rel.clone(), path));
        }
        rel.pop();
    }
    Ok(())
}

/// What's in a folder, as one sha256 over each file's path and sha256 (the zip itself can differ by zlib), in case-sensitive
/// path order on every platform.
pub fn tree_hash(folder: &Path) -> io::Result<String> {
    let mut files = Vec::new();
    files_under(folder, &mut Vec::new(), &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut lines = String::new();
    for (parts, path) in files {
        let rel = parts.join("/");
        if rel == DONE {
            continue;
        }
        let mut digest = Context::new(&SHA256);
        let mut f = std::fs::File::open(&path)?;
        let mut buf = vec![0u8; 1024 * 1024];
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
        }
        lines.push_str(&format!("{rel}\0{}\n", hex(digest.finish().as_ref())));
    }
    Ok(sha256_hex(lines.as_bytes()))
}

/// How often a download looks whether it was cancelled.
const LOOK: Duration = Duration::from_millis(50);

/// What url holds, in pieces read on a thread of its own: a read can hang for as long as its timeout, and Cancel doesn't wait for it.
fn pieces(url: String, timeout: Duration, open: impl FnOnce(&str, Duration) -> io::Result<Box<dyn Read>> + Send + 'static) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (send, pieces) = mpsc::sync_channel(4);
    std::thread::spawn(move || {
        let mut body = match open(&url, timeout) {
            Ok(body) => body,
            Err(e) => return drop(send.send(Err(e))),
        };
        let mut buf = vec![0u8; CHUNK];
        loop {
            let piece = match body.read(&mut buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                read => read.map(|n| buf[..n].to_vec()),
            };
            // An empty one is the end
            let last = !matches!(&piece, Ok(p) if !p.is_empty());
            if send.send(piece).is_err() || last {
                return;
            }
        }
    });
    pieces
}

/// The real web, through the system's certificate store.
pub fn web(url: &str, timeout: Duration) -> io::Result<Box<dyn Read>> {
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        // Not timeout_global: that capped the whole download, so anything slower than ~7.5 Mbit/s failed. A stall times out instead
        .timeout_resolve(Some(timeout)).timeout_connect(Some(timeout)).timeout_send_request(Some(timeout)).timeout_recv_response(Some(timeout)).timeout_per_read(Some(timeout))
        .user_agent(format!("Telescope/{}", telescope_core::version::version()))
        .build()
        .into();
    let response = agent.get(url).call().map_err(io::Error::other)?;
    Ok(Box::new(response.into_body().into_reader()))
}

/// Unpacks the archive into staging, checks it against the pack's id and moves it to its folder.
fn place(archive: &Path, staging: &Path, vision_dir: &Path, ids: &[&str], max_unpacked: u64) -> Result<PathBuf, Failed> {
    unpack(archive, staging, max_unpacked)?;
    let hash = tree_hash(staging)?;
    let Some(id) = ids.iter().find(|id| **id == hash) else {
        return Err(Failed::Pack(PackError(tr("The download didn't match what this version of Telescope expects and wasn't used."))));
    };
    let pid: String = id.chars().take(16).collect();
    std::fs::write(staging.join(DONE), &pid)?;
    let last = vision_dir.join(&pid);
    if last.exists() {
        std::fs::remove_dir_all(&last)?;
    }
    std::fs::rename(staging, &last)?;
    Ok(last)
}

/// Which pack a file name is the zip of (Telescope-vision-<platform>-<id>.zip or Telescope-matting-...), as a browser may have renamed it.
pub fn pack_zip_kind(name: &str) -> Option<Kind> {
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".zip") {
        return None;
    }
    [Kind::Vision, Kind::Matting].into_iter().find(|k| lower.starts_with(&format!("telescope-{}-", k.asset())))
}

/// Install a pack zip the person already has (downloaded from the release by hand) through the same unpack and hash check as the
/// download, so only this version's pack or an older one it still runs is accepted; other older packs go.
pub fn install_zip(info: &PackInfo, vision_dir: &Path, archive: &Path) -> Result<PathBuf, PackError> {
    let (Some(id), Some(pid)) = (info.id.clone(), info.pack_id()) else {
        return Err(PackError(tr("There's no vision pack for this computer.")));
    };
    let staging = vision_dir.join(format!(".{pid}.unpacking"));
    let ids: Vec<&str> = std::iter::once(id.as_str()).chain(info.older.iter().map(String::as_str)).collect();
    let result = std::fs::create_dir_all(vision_dir).map_err(Failed::from).and_then(|_| place(archive, &staging, vision_dir, &ids, MAX_UNPACKED));
    let _ = std::fs::remove_dir_all(&staging);
    match result {
        Ok(last) => {
            // An older pack just installed doesn't take this version's pack away if that is there
            let placed = last.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let _ = prune(vision_dir, &[&placed, &pid]);
            Ok(last)
        }
        Err(Failed::Pack(e)) => Err(e),
        Err(Failed::Io(e)) => {
            log::warn!("Vision pack install failed: {e}");
            Err(PackError(tr("The vision pack couldn't be installed.")))
        }
    }
}

enum Failed {
    Pack(PackError),
    Io(io::Error),
}

impl From<io::Error> for Failed {
    fn from(e: io::Error) -> Failed {
        Failed::Io(e)
    }
}

/// Download this version's pack, check it and unpack it; older packs go. The zip is LZMA since the packs were rebuilt that way, and deflate
/// ones (older releases) unpack the same.
pub fn download(info: &PackInfo, vision_dir: &Path, progress: &mut dyn FnMut(u64, u64), cancelled: &dyn Fn() -> bool,
                open: impl FnOnce(&str, Duration) -> io::Result<Box<dyn Read>> + Send + 'static, url: Option<&str>) -> Result<PathBuf, PackError> {
    download_capped(info, vision_dir, progress, cancelled, open, url, MAX_UNPACKED, TIMEOUT)
}

fn download_capped(info: &PackInfo, vision_dir: &Path, progress: &mut dyn FnMut(u64, u64), cancelled: &dyn Fn() -> bool,
                   open: impl FnOnce(&str, Duration) -> io::Result<Box<dyn Read>> + Send + 'static, url: Option<&str>, max_unpacked: u64, timeout: Duration) -> Result<PathBuf, PackError> {
    let (Some(id), Some(name), Some(pid)) = (info.id.clone(), info.asset_name(), info.pack_id()) else {
        return Err(PackError(tr("There's no download for this computer yet.")));
    };
    let url = url.map(str::to_string).unwrap_or_else(|| telescope_core::version::release_asset_url(&name));
    let size = info.size;
    let archive = vision_dir.join(format!(".{pid}.zip.part"));
    let staging = vision_dir.join(format!(".{pid}.unpacking"));
    let run = || -> Result<PathBuf, Failed> {
        std::fs::create_dir_all(vision_dir)?;
        let pieces = pieces(url, timeout, open);
        let mut f = std::fs::File::create(&archive)?;
        let (mut done, mut told) = (0u64, 0u64);
        loop {
            if cancelled() {
                return Err(Failed::Pack(PackError(tr("Cancelled."))));
            }
            let piece = match pieces.recv_timeout(LOOK) {
                Ok(piece) => piece?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(e) => return Err(io::Error::other(e).into()),
            };
            if piece.is_empty() {
                break;
            }
            done += piece.len() as u64;
            if size > 0 && done as f64 > size as f64 * SLACK {
                return Err(Failed::Pack(PackError(tr("The download is bigger than it should be."))));
            }
            f.write_all(&piece)?;
            if done - told >= CHUNK as u64 || done >= size {
                told = done;
                progress(done, size);
            }
        }
        drop(f);
        place(&archive, &staging, vision_dir, &[&id], max_unpacked)
    };
    let result = run();
    let _ = std::fs::remove_file(&archive);
    let _ = std::fs::remove_dir_all(&staging);
    match result {
        Ok(last) => {
            let _ = prune(vision_dir, &[&pid]);
            Ok(last)
        }
        Err(Failed::Pack(e)) => Err(e),
        Err(Failed::Io(e)) => {
            log::warn!("Vision pack download failed: {e}");
            Err(PackError(tr("The download failed. Check the internet connection and try again.")))
        }
    }
}

/// A zip entry's path inside the staging folder, or None when it would land outside it (or on it).
fn inside(name: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in Path::new(name).components() {
        match part {
            // A colon or backslash means something else on Windows (a drive, a separator), so rebuilding the path could leave staging there
            Component::Normal(p) => {
                if p.to_string_lossy().contains([':', '\\']) {
                    return None;
                }
                out.push(p)
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Unpacks the zip into staging, which is gone again if it fails. Stops at `max_bytes` written in all, whatever the zip says it holds.
fn unpack(archive: &Path, staging: &Path, max_bytes: u64) -> Result<(), Failed> {
    let result = unpack_into(archive, staging, max_bytes);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(staging);
    }
    result
}

fn unpack_into(archive: &Path, staging: &Path, max_bytes: u64) -> Result<(), Failed> {
    let _ = std::fs::remove_dir_all(staging);
    std::fs::create_dir_all(staging)?;
    let broken = |_| Failed::Pack(PackError(tr("The download couldn't be unpacked.")));
    let too_big = || Failed::Pack(PackError(tr("The download unpacks to more than it should and wasn't used.")));
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?).map_err(broken)?;
    let mut targets = Vec::new();
    let mut claimed = 0u64;
    for i in 0..zip.len() {
        let entry = zip.by_index_raw(i).map_err(broken)?;
        let name = entry.name().map_err(broken)?.to_string();
        claimed = claimed.saturating_add(entry.size());
        let Some(rel) = inside(&name) else {
            return Err(Failed::Pack(PackError(tr("The download contains unexpected paths and wasn't used."))));
        };
        targets.push((rel, name.ends_with('/')));
    }
    // What the zip says it holds is checked before anything is written, and what's really written below, since the sizes can lie
    if claimed > max_bytes {
        return Err(too_big());
    }
    let mut written = 0u64;
    for (i, (rel, dir)) in targets.into_iter().enumerate() {
        let target = staging.join(rel);
        if dir {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut entry = zip.by_index(i).map_err(broken)?;
        let mut out = std::fs::File::create(&target)?;
        written += io::copy(&mut (&mut entry).take(max_bytes - written + 1), &mut out)?;
        if written > max_bytes {
            return Err(too_big());
        }
    }
    Ok(())
}

/// Delete the packs and leftovers of unfinished downloads, all but keep, and nothing else in the folder.
pub fn remove(vision_dir: &Path, keep: Option<&str>) -> Result<(), String> {
    prune(vision_dir, keep.as_slice())
}

/// What a download is called until it's checked and in place.
fn is_unfinished(name: &str) -> bool {
    name.starts_with('.') && (name.ends_with(".zip.part") || name.ends_with(".unpacking"))
}

/// Removes what a Telescope that was killed during a download left in these folders, on a thread.
pub fn clear_unfinished(folders: [PathBuf; 2]) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || folders.iter().for_each(|folder| telescope_core::system::clear_unfinished(folder, is_unfinished)))
}

/// After an install or download: delete older packs, all but keep, and leftovers of unfinished downloads, but only what Telescope makes itself (a pack
/// folder is named by 16 hex characters). Anything else in the folder, such as a zip the person chose to install, stays.
fn prune(vision_dir: &Path, keep: &[&str]) -> Result<(), String> {
    let entries = match std::fs::read_dir(vision_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    let mut failed = Ok(());
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let is_pack = path.is_dir() && name.len() == 16 && name.chars().all(|c| c.is_ascii_hexdigit());
        if keep.contains(&name.as_str()) || !(is_pack || is_unfinished(&name)) {
            continue;
        }
        let gone = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
        if let Err(e) = gone {
            log::warn!("Couldn't remove {}", path.display());
            failed = Err(e.to_string());
        }
    }
    failed
}

#[cfg(test)]
#[path = "pack_tests.rs"]
pub(crate) mod tests;
