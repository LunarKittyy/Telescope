//! Makes installing an update survive being cut short, and undoes one that won't start (update_guard.py). The
//! journal and folders are the Python app's, so a Python build can update to this one.
//!
//! The updater unpacks an update into STAGING_DIR, writes the journal (.update.json) and calls finish_swap(). Every
//! start calls recover() first:
//! - "swapping": the install was cut short; finish_swap() is safe to run again, so it picks up where it stopped (or,
//!   if that fails, roll_back() puts the old version back).
//! - "trial": the new version's first start. The old one is kept until confirm(), once the window is up. A start
//!   that finds the trial already started rolls back and remembers the build so it isn't offered again. A SIGTERM or
//!   SIGHUP first (a logout) confirms.
//! - "rolling_back": a roll-back was cut short; it's safe to run again too.

use serde_json::{json, Value};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const JOURNAL: &str = ".update.json";
/// The build that was rolled back: {"build": n}.
pub const FAILED: &str = ".update-failed";
pub const STAGING_DIR: &str = ".update-staging";
/// The replaced entries (on Windows, files), until the new version is confirmed.
pub const PREVIOUS_DIR: &str = ".previous";
pub const EXE_NAME: &str = "TelescopeDesktop.exe";
pub const OLD_EXE_NAME: &str = "TelescopeDesktop.old.exe";
/// The new exe once it is known to be movable, still in the staging folder.
pub const READY_EXE_NAME: &str = "TelescopeDesktop.ready.exe";
pub const FAILED_EXE_NAME: &str = "TelescopeDesktop.failed.exe";
/// + the build number: the Python exe's library folder (telescope.spec). This app has none.
pub const LIB_PREFIX: &str = "lib-";
/// A new version's first start may take this long to take the lock.
pub const TRIAL_GRACE: Duration = Duration::from_secs(30);
/// The same while its process is known to be running: a slow computer can take minutes, and only one that hangs takes this long.
const HANG_GRACE: Duration = if cfg!(test) { Duration::from_secs(2) } else { Duration::from_secs(300) };

/// How files move: fs::rename (os.replace) normally, something that fails on cue in tests.
pub type Mover<'a> = &'a mut dyn FnMut(&Path, &Path) -> io::Result<()>;

fn rename(src: &Path, dst: &Path) -> io::Result<()> {
    std::fs::rename(src, dst)
}

// ── The journal ───────────────────────────────────────────────────────────────

pub fn read_journal(directory: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(directory.join(JOURNAL)).ok()?;
    serde_json::from_str::<Value>(&text).ok().filter(Value::is_object)
}

/// Replaces the journal in one step, so a cut-short write leaves the old one.
pub fn write_journal(directory: &Path, data: &Value) -> io::Result<()> {
    write_journal_with(directory, data, &mut rename)
}

/// write_journal, its last step going through mv like every other move of an install or a roll-back.
pub fn write_journal_with(directory: &Path, data: &Value, mv: Mover) -> io::Result<()> {
    use std::io::Write;
    let tmp = directory.join(format!("{JOURNAL}.tmp"));
    let written = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(data.to_string().as_bytes()).and_then(|_| f.sync_all()));
    let result = written.and_then(|_| mv(&tmp, &directory.join(JOURNAL)));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

pub fn clear_journal(directory: &Path) -> io::Result<()> {
    match std::fs::remove_file(directory.join(JOURNAL)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub fn failed_build(directory: &Path) -> Option<i64> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(directory.join(FAILED)).ok()?).ok()?;
    match &v["build"] {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

/// A file, link or whole folder, gone; fine if it wasn't there.
pub fn remove(path: &Path) -> io::Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) => Err(e),
    };
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn with(journal: &Value, changes: Value) -> Value {
    let mut out = journal.clone();
    if let (Some(o), Some(c)) = (out.as_object_mut(), changes.as_object()) {
        for (k, v) in c {
            o.insert(k.clone(), v.clone());
        }
    }
    out
}

fn names(journal: &Value, key: &str) -> Vec<String> {
    journal[key].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default()
}

fn sorted_entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut list: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    list.sort();
    Ok(list)
}

fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

// ── Swapping the new version in (safe to run again after being cut short) ─────

/// How often a move of a freshly unpacked file is tried and how long to wait between tries: security software can hold one for a second or two.
const MOVE_TRIES: u32 = 6;
const MOVE_PAUSE: Duration = if cfg!(test) { Duration::ZERO } else { Duration::from_millis(500) };

/// mv, tried again a few times while the source is still there, so a scanner holding a new file for a moment doesn't fail the update or leave a file at its old version.
fn move_patiently(mv: Mover, src: &Path, dst: &Path) -> io::Result<()> {
    let mut tries = 1;
    loop {
        match mv(src, dst) {
            Err(_) if tries < MOVE_TRIES && src.exists() => {
                tries += 1;
                std::thread::sleep(MOVE_PAUSE);
            }
            other => return other,
        }
    }
}

/// Moves what's left in the staging folder into place. True if the exe was swapped by this call (Windows: the running
/// copy is then the old one under another name). Files in use that keep their old version go in skipped.
pub fn finish_swap(directory: &Path, journal: &Value, skipped: &mut Vec<String>, mv: Mover) -> io::Result<bool> {
    let staging = directory.join(STAGING_DIR);
    let swapped = if journal["platform"] == "windows" {
        finish_windows(directory, &staging, skipped, mv)?
    } else {
        finish_linux(directory, &staging, mv)?
    };
    let _ = std::fs::remove_dir_all(&staging);
    Ok(swapped)
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(list) = sorted_entries(dir) {
        for p in list {
            if is_real_dir(&p) {
                files_under(&p, out);
            } else if p.is_file() {
                out.push(p);
            }
        }
    }
}

fn finish_windows(directory: &Path, staging: &Path, skipped: &mut Vec<String>, mv: Mover) -> io::Result<bool> {
    if !staging.is_dir() {
        return Ok(false);
    }
    // The libraries first, each folder in one rename, so the new exe never sits next to a half-copied one
    for lib in sorted_entries(staging)? {
        let name = lib.file_name().unwrap_or_default().to_string_lossy().to_string();
        if lib.is_dir() && name.starts_with(LIB_PREFIX) && !directory.join(&name).exists() {
            move_patiently(mv, &lib, &directory.join(&name))?;
        }
    }
    let mut swapped = false;
    let (staged, new_exe) = (staging.join(EXE_NAME), staging.join(READY_EXE_NAME));
    let (current, old) = (directory.join(EXE_NAME), directory.join(OLD_EXE_NAME));
    // A scanner holding the staged exe is waited out while the old exe is still in place, so the exe's path is never empty during the wait
    if staged.exists() {
        move_patiently(mv, &staged, &new_exe)?;
    }
    if new_exe.exists() {
        if current.exists() {
            remove(&old)?;
            // The running exe's second name first, then the new one replaces it in a single rename: the exe's path is never empty
            // (no cut-short update can leave nothing to start). Windows 10 and later allow that rename over a running exe.
            if keep_as_old(&current, &old, mv).is_ok() && mv(&new_exe, &current).is_ok() {
                return finish_files(directory, staging, skipped, mv, true);
            }
            // An older Windows won't replace a running exe: it moves aside (allowed while it runs; overwriting isn't), then the new one goes in
            remove(&old)?;
            mv(&current, &old)?;
        }
        if let Err(e) = mv(&new_exe, &current) {
            if old.exists() && !current.exists() {
                // Never leave no exe at all: nothing could start to retry this
                mv(&old, &current)?;
            }
            return Err(e);
        }
        swapped = true;
    }
    finish_files(directory, staging, skipped, mv, swapped)
}

/// current under its second name, whole or not at all: a link where the file system has them, else a copy made under another name first.
fn keep_as_old(current: &Path, old: &Path, mv: Mover) -> io::Result<()> {
    std::fs::hard_link(current, old).or_else(|_| backup_file(current, old, mv))
}

/// The rest of what the staging folder holds goes in place beside the exe.
fn finish_files(directory: &Path, staging: &Path, skipped: &mut Vec<String>, mv: Mover, swapped: bool) -> io::Result<bool> {
    let previous = directory.join(PREVIOUS_DIR);
    let mut files = Vec::new();
    files_under(staging, &mut files);
    for src in files {
        let rel = src.strip_prefix(staging).unwrap_or(&src).to_path_buf();
        let dst = directory.join(&rel);
        if dst.exists() && same(&dst, &src) {
            continue;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if !replace_keeping_old(&src, &dst, &previous.join(&rel), mv)? {
            // e.g. a UnityCapture DLL held open by OBS right now; it keeps working, just unchanged
            skipped.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(swapped)
}

/// Moves dst to prev, then src to dst. A roll-back needs the old file, and a DLL that's loaded right now can be moved but not overwritten.
/// Err: dst is gone and couldn't be put back, so .previous is the only copy left and has to stay for the roll-back.
fn replace_keeping_old(src: &Path, dst: &Path, prev: &Path, mv: Mover) -> io::Result<bool> {
    let moved = dst.exists() && !prev.exists();
    if moved && (prev.parent().is_some_and(|p| std::fs::create_dir_all(p).is_err()) || mv(dst, prev).is_err()) {
        return Ok(false);
    }
    if move_patiently(mv, src, dst).is_ok() {
        return Ok(true);
    }
    // Also when an earlier, cut-short try moved dst aside and this one found it gone
    if moved || (!dst.exists() && prev.exists()) {
        mv(prev, dst)?;
    }
    Ok(false)
}

/// Puts back what finish_windows moved aside, so the old exe doesn't run on the new version's ui-kit and libraries.
fn restore_previous(directory: &Path, mv: Mover) -> io::Result<()> {
    let previous = directory.join(PREVIOUS_DIR);
    let mut files = Vec::new();
    files_under(&previous, &mut files);
    for src in files {
        let dst = directory.join(src.strip_prefix(&previous).unwrap_or(&src));
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        mv(&src, &dst)?;
    }
    remove(&previous)
}

fn finish_linux(directory: &Path, staging: &Path, mv: Mover) -> io::Result<bool> {
    if !staging.is_dir() {
        return Ok(false);
    }
    let previous = directory.join(PREVIOUS_DIR);
    if !previous.exists() {
        std::fs::create_dir(&previous)?;
    }
    let mut entries = sorted_entries(staging)?;
    // The launcher goes last, as the commit point: a start.sh that's in place finds everything it runs (main.py, update_guard.py) already there,
    // and one that isn't yet still starts the old version, whose start-up finishes this swap
    entries.sort_by_key(|p| p.file_name().is_some_and(|n| n == "start.sh"));
    for src in entries {
        let name = src.file_name().unwrap_or_default().to_os_string();
        let (dst, prev) = (directory.join(&name), previous.join(&name));
        if is_real_dir(&src) {
            // A folder can't be replaced in one step: the old one moves aside, then the new one in
            if dst.exists() && !prev.exists() {
                mv(&dst, &prev)?;
            } else if dst.exists() {
                remove(&dst)?; // left from a cut-short run; the old version is safe in .previous
            }
            mv(&src, &dst)?;
        } else {
            // A file is replaced in one step, so start.sh is never missing
            #[cfg(unix)]
            if name == "start.sh" {
                use std::os::unix::fs::PermissionsExt;
                // Before it's in place: a start.sh that won't run couldn't finish this
                std::fs::set_permissions(&src, std::fs::Permissions::from_mode(0o755))?;
            }
            if dst.exists() && !prev.exists() {
                backup_file(&dst, &prev, mv)?;
            }
            mv(&src, &dst)?;
        }
    }
    Ok(false)
}

/// Copies src to prev so that a prev that exists is always whole: a roll-back trusts it over the file in place. It's written under another name, synced, then renamed in, so a full disk or a kill leaves only the other name.
fn backup_file(src: &Path, prev: &Path, mv: Mover) -> io::Result<()> {
    let mut name = prev.file_name().unwrap_or_default().to_os_string();
    name.push(".partial");
    let tmp = prev.with_file_name(name);
    // The copy keeps src's permissions, so a read-only copy can't be opened to flush and is only copied
    let flush = |_| {
        if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&tmp) {
            file.sync_all()?;
        }
        Ok(())
    };
    let result = std::fs::copy(src, &tmp).and_then(flush).and_then(|_| mv(&tmp, prev));
    if result.is_err() {
        let _ = remove(&tmp);
    }
    result
}

fn same(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) if ma.len() == mb.len() => std::fs::read(a).ok() == std::fs::read(b).ok(),
        _ => false,
    }
}

// ── Putting the old version back (safe to run again after being cut short) ───

/// remember: the new build itself is to blame (it didn't start), so the updater stops offering it.
pub fn roll_back(directory: &Path, journal: &Value, remember: bool, mv: Mover) -> io::Result<()> {
    // blame: a roll-back cut short is finished by the next start, which must still know whether the build was at fault
    write_journal_with(directory, &with(journal, json!({"state": "rolling_back", "blame": remember})), mv)?;
    if journal["platform"] == "windows" {
        let (current, old) = (directory.join(EXE_NAME), directory.join(OLD_EXE_NAME));
        if old.exists() {
            let failed = directory.join(FAILED_EXE_NAME);
            if current.exists() {
                remove(&failed)?;
                // The failed exe under its second name first, then the old one replaces it in a single rename: the exe's path is never empty,
                // so a roll-back cut short anywhere leaves something to start (and to finish it)
                if keep_as_old(&current, &failed, mv).is_err() || mv(&old, &current).is_err() {
                    // An older Windows won't replace a running exe: it moves aside (allowed while it runs), then the old one goes in
                    remove(&failed)?;
                    mv(&current, &failed)?; // may be the running copy: renaming is allowed
                    if let Err(e) = mv(&old, &current) {
                        if failed.exists() && !current.exists() {
                            // Never leave no exe at all: nothing could start to retry this
                            mv(&failed, &current)?;
                        }
                        return Err(e);
                    }
                }
            } else {
                mv(&old, &current)?;
            }
        }
        restore_previous(directory, mv)?;
        // The new lib folder may be the running one; the old version's clean-up deletes it
    } else {
        let previous = directory.join(PREVIOUS_DIR);
        let added = names(journal, "added");
        for name in names(journal, "entries") {
            let (dst, prev) = (directory.join(&name), previous.join(&name));
            if prev.exists() {
                // A file goes back over the new one in one step, so an AppImage's path never stands empty
                if dst.exists() && (is_real_dir(&dst) || is_real_dir(&prev)) {
                    remove(&dst)?;
                }
                mv(&prev, &dst)?;
            } else if added.contains(&name) && dst.exists() {
                remove(&dst)?;
            }
        }
    }
    let _ = std::fs::remove_dir_all(directory.join(STAGING_DIR));
    if remember {
        if let Some(build) = journal["to_build"].as_i64().filter(|b| *b != 0) {
            std::fs::write(directory.join(FAILED), json!({"build": build}).to_string())?;
        }
    }
    clear_journal(directory)
}

// ── At start ──────────────────────────────────────────────────────────────────

/// Whether another copy holds the real app's lock. legacy: also a Linux copy from before the per-user lock, which
/// holds the port; only right after an update, as another program could hold that port for good.
pub fn another_copy_running(legacy: bool) -> bool {
    use crate::single_instance::{Address, INSTANCE_PORT};
    copy_running_at(&Address::current(), (legacy && cfg!(target_os = "linux")).then_some(INSTANCE_PORT))
}

/// Whether the lock at address is held, or (legacy_port) that port on 127.0.0.1.
fn copy_running_at(address: &crate::single_instance::Address, legacy_port: Option<u16>) -> bool {
    crate::single_instance::held_elsewhere(address) || legacy_port.is_some_and(|port| std::net::TcpListener::bind(("127.0.0.1", port)).is_err())
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Deals with an update in progress. None: carry on starting. Some: the command that starts the right version of
/// Telescope; the caller runs it and exits. wait: how long to give the copy that installed the update to exit.
pub fn recover(directory: &Path, wait: Duration, running_elsewhere: &dyn Fn() -> bool, grace: Duration) -> Option<Vec<String>> {
    recover_with(directory, wait, running_elsewhere, grace, &mut rename)
}

pub fn recover_with(directory: &Path, wait: Duration, running_elsewhere: &dyn Fn() -> bool, grace: Duration,
                    mv: Mover) -> Option<Vec<String>> {
    recover_as(directory, wait, running_elsewhere, grace, mv, crate::version::build())
}

/// recover_with for a copy of this_build (0: unknown, a source build).
fn recover_as(directory: &Path, wait: Duration, running_elsewhere: &dyn Fn() -> bool, grace: Duration, mv: Mover, this_build: i64) -> Option<Vec<String>> {
    let journal = read_journal(directory).filter(|j| is_ours(j, appimage_name().as_deref()))?;
    let deadline = Instant::now() + wait;
    while running_elsewhere() {
        if Instant::now() >= deadline {
            return None; // the running copy owns the journal; this one just asks it to show itself
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let state = journal["state"].as_str().unwrap_or("");
    let started = journal["started"].as_bool() == Some(true);
    let result = (|| -> io::Result<Option<Vec<String>>> {
        if state == "swapping" {
            let swapped = match finish_swap(directory, &journal, &mut Vec::new(), mv) {
                Ok(s) => s,
                Err(_) => {
                    roll_back(directory, &journal, false, mv)?;
                    return Ok(Some(relaunch_command(directory, false)));
                }
            };
            write_journal_with(directory, &with(&journal, json!({"state": "trial", "started": false})), mv)?;
            // Windows: a copy that just renamed itself out of the way is the old version, so start the new one. Linux: an old binary that finished
            // the swap (the installer was cut short before replacing it) must not carry on over the new files and confirm a build it never ran
            let to_build = journal["to_build"].as_i64().unwrap_or(0);
            let older = this_build != 0 && to_build != 0 && this_build != to_build;
            return Ok((swapped || older).then(|| relaunch_command(directory, true)));
        }
        if state == "trial" && started && first_start_still_loading(&journal, running_elsewhere, grace) {
            return Ok(None); // a second launch while the new version was still starting up: that one takes the lock
        }
        if state == "trial" && started && journal["retried"].as_bool() != Some(true) {
            // Nothing says the first start failed: it may have been killed while the window was still coming up (a slow scan of the new exe,
            // a shutdown). It gets one more start before the build is rolled back and not offered again
            log::warn!("The update's first start ended before its window was up; it gets one more");
            write_journal_with(directory, &with(&with(&journal, this_start()), json!({"retried": true})), mv)?;
            return Ok(None);
        }
        if state == "rolling_back" || (state == "trial" && started) {
            log::warn!("Going back to the version before the update to build {}: it didn't get as far as its window", journal["to_build"]);
            roll_back(directory, &journal, journal["blame"].as_bool() != Some(false), mv)?;
            return Ok(Some(relaunch_command(directory, false)));
        }
        if state == "trial" {
            write_journal_with(directory, &with(&journal, this_start()), mv)?;
        }
        Ok(None)
    })();
    // Can't fix it from here: start what's there, and try again next time
    result.unwrap_or(None)
}

/// This copy's AppImage file name, which tells its update apart in a folder other things share.
fn appimage_name() -> Option<String> {
    telescope_core::system::appimage().map(|image| image.name())
}

/// Whether a journal is this copy's. An AppImage's lies in whatever folder holds the file, which can also hold another AppImage or an unpacked tarball.
fn is_ours(journal: &Value, appimage: Option<&str>) -> bool {
    journal["appimage"].as_str() == appimage
}

/// What a journal says of this process's start on trial.
fn this_start() -> Value {
    let pid = std::process::id();
    json!({"started": true, "started_at": now(), "started_pid": pid, "started_process": telescope_core::monitor::process_started(pid)})
}

/// The copy that has the lock is the one on trial from here on: another may have started first and left it the window, or the old version still held the lock when the guard looked.
pub fn note_start(directory: &Path) {
    note_start_as(directory, crate::version::build());
}

fn note_start_as(directory: &Path, build: i64) {
    let ours = |j: &Value| j["state"] == "trial" && j["to_build"].as_i64() == Some(build) && is_ours(j, appimage_name().as_deref());
    if let Some(journal) = read_journal(directory).filter(ours) {
        if let Err(e) = write_journal(directory, &with(&journal, this_start())) {
            log::warn!("Couldn't note the update's first start: {e}");
        }
    }
}

/// Whether the start a journal names is still running; None when it can't be told (a Mac, a journal without it, this very process).
fn start_running(journal: &Value) -> Option<bool> {
    let pid = journal["started_pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).filter(|pid| *pid != std::process::id())?;
    match journal["started_process"].as_u64() {
        Some(started) => Some(telescope_core::monitor::process_started(pid) == Some(started)),
        None => process_gone(pid.into()).then_some(false),
    }
}

/// Whether the process with this id is certainly gone (Linux: a start that crashed; elsewhere unknown, so not).
fn process_gone(pid: u64) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
        // SAFETY: signal 0 only checks that the process exists
        pid > 0 && unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// A started trial with no running copy usually means it crashed, unless it's still loading before it takes the lock. A start that
/// recorded its process id and is gone has crashed, so there's nothing to wait for.
fn first_start_still_loading(journal: &Value, running_elsewhere: &dyn Fn() -> bool, grace: Duration) -> bool {
    let Some(started_at) = journal["started_at"].as_f64() else { return false };
    loop {
        if running_elsewhere() {
            return true;
        }
        let grace = match start_running(journal) {
            Some(false) => return false,
            Some(true) => grace.max(HANG_GRACE),
            None => grace,
        };
        // A clock set back since counts as long ago
        if !(0.0..grace.as_secs_f64()).contains(&(now() - started_at)) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// The new version started fine: stop being ready to roll it back. Its leftovers go with the next clean-up.
pub fn confirm(directory: &Path) {
    if read_journal(directory).is_some_and(|j| j["state"] == "trial" && is_ours(&j, appimage_name().as_deref())) {
        let _ = clear_journal(directory);
    }
}

/// confirm_build for this program's own build (confirm() for a source build, which has none).
pub fn confirm_running(directory: &Path) {
    match crate::version::build() {
        0 => confirm(directory),
        build => confirm_build(directory, build),
    }
}

/// confirm() for the build that is on trial only: a copy that installed the update and is still running (or one that is a different build) leaves the journal, as it's the way back.
pub fn confirm_build(directory: &Path, build: i64) {
    if read_journal(directory).is_some_and(|j| j["to_build"].as_i64() == Some(build)) {
        confirm(directory);
    }
}

/// The write end of the pipe the terminate handler wakes its thread through.
#[cfg(unix)]
static TERMINATE_PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// A signal handler may do next to nothing, so it hands the signal to the thread that confirms.
#[cfg(unix)]
extern "C" fn on_terminate(signal: libc::c_int) {
    let byte = signal as u8;
    let fd = TERMINATE_PIPE.load(std::sync::atomic::Ordering::SeqCst);
    // SAFETY: write is async-signal-safe and this is one byte from a local; errno is kept for the code the signal interrupted
    unsafe {
        let saved = *errno_location();
        libc::write(fd, (&byte as *const u8).cast(), 1);
        *errno_location() = saved;
    }
}

/// Where this thread's errno lives (macOS calls it __error).
#[cfg(all(unix, not(target_os = "macos")))]
unsafe fn errno_location() -> *mut libc::c_int {
    // SAFETY: takes nothing and returns this thread's errno
    unsafe { libc::__errno_location() }
}

#[cfg(target_os = "macos")]
unsafe fn errno_location() -> *mut libc::c_int {
    // SAFETY: takes nothing and returns this thread's errno
    unsafe { libc::__error() }
}

/// A pipe whose ends don't leak into the programs this one starts (macOS has no pipe2, so the flag is set after).
#[cfg(unix)]
fn cloexec_pipe(ends: &mut [libc::c_int; 2]) -> bool {
    #[cfg(not(target_os = "macos"))]
    // SAFETY: room for the two descriptors
    return unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } == 0;
    #[cfg(target_os = "macos")]
    // SAFETY: room for the two descriptors, and fcntl only touches ones pipe just made
    unsafe {
        if libc::pipe(ends.as_mut_ptr()) != 0 {
            return false;
        }
        for fd in *ends {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        true
    }
}

type LastAct = Box<dyn FnOnce() + Send>;
static BEFORE_TERMINATE: std::sync::Mutex<Option<LastAct>> = std::sync::Mutex::new(None);
/// How long that last act may take before the system goes on. Windows names an app that needs 5 s as holding up the shutdown.
const LAST_ACT_WAIT: Duration = Duration::from_secs(if cfg!(windows) { 3 } else { 5 });

/// What to tidy up when the system ends the app (a signal, a Windows logout or shutdown), which skips everything a normal quit does.
pub fn before_terminate(act: impl FnOnce() + Send + 'static) {
    *BEFORE_TERMINATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(act));
}

/// The system is ending the app: the last act, once the graphics card is cleared, as a logout early in a start is no crash of it.
#[cfg(any(unix, windows))]
pub(crate) fn ending() {
    telescope_core::gpu_marker::clear();
    last_act();
}

/// Runs it once, for at most LAST_ACT_WAIT.
#[cfg(any(unix, windows))]
fn last_act() {
    let act = BEFORE_TERMINATE.lock().unwrap_or_else(|e| e.into_inner()).take();
    let Some(act) = act else { return };
    let (done, wait) = std::sync::mpsc::channel();
    if std::thread::Builder::new().name("last-act".into()).spawn(move || { act(); let _ = done.send(()); }).is_ok() {
        let _ = wait.recv_timeout(LAST_ACT_WAIT);
    }
}

/// A logout or shutdown (SIGTERM, SIGHUP) before confirm() is the system's doing, not a failed start: confirm, then die the way the signal would have.
/// A handler rather than a blocked mask, which every program this one starts would inherit. Not on Windows, where the tray's window hears of a shutdown.
#[cfg(unix)]
pub fn confirm_on_terminate(directory: PathBuf) {
    confirm_on_terminate_as(directory, crate::version::build());
}

/// confirm_on_terminate for a copy of this build: one that isn't the build on trial (the old copy, still running while it waits to restart) leaves the journal alone.
#[cfg(unix)]
pub fn confirm_on_terminate_as(directory: PathBuf, build: i64) {
    use std::io::Read;
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
    use std::sync::atomic::{AtomicBool, Ordering};

    static ASKED: AtomicBool = AtomicBool::new(false);
    if ASKED.swap(true, Ordering::SeqCst) {
        return;
    }
    let mut ends = [0; 2];
    if !cloexec_pipe(&mut ends) {
        log::warn!("Can't watch for shutdown: {}", io::Error::last_os_error());
        return;
    }
    // SAFETY: cloexec_pipe just opened both and nothing else owns them
    let (read, write) = unsafe { (std::fs::File::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
    // A burst of signals mustn't stall the handler on a full pipe, which has the thread's wake-up in it already
    // SAFETY: write is open and F_SETFL takes an integer
    if unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } != 0 {
        log::warn!("Can't watch for shutdown: {}", io::Error::last_os_error());
        return;
    }
    let spawned = std::thread::Builder::new().name("terminate".into()).spawn(move || {
        let mut byte = [0u8];
        // read_exact retries a read that a signal interrupted
        if (&read).read_exact(&mut byte).is_ok() {
            confirm_build(&directory, build);
            ending();
            let signal = libc::c_int::from(byte[0]);
            // SAFETY: back to the default action, then that action
            unsafe {
                libc::signal(signal, libc::SIG_DFL);
                libc::kill(libc::getpid(), signal);
            }
        }
    });
    if let Err(e) = spawned {
        log::warn!("Can't watch for shutdown: {e}");
        return;
    }
    // Stays open for the life of the process, as the handler may write at any time
    TERMINATE_PIPE.store(write.into_raw_fd(), Ordering::SeqCst);
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler has the signature signal expects and stays for the life of the process
        if unsafe { libc::signal(signal, on_terminate as *const () as libc::sighandler_t) } == libc::SIG_ERR {
            log::warn!("Can't watch for signal {signal}: {}", io::Error::last_os_error());
        }
    }
}

#[cfg(not(unix))]
pub fn confirm_on_terminate(_directory: PathBuf) {}

#[cfg(not(unix))]
pub fn confirm_on_terminate_as(_directory: PathBuf, _build: i64) {}

/// The command that starts the version in place: the exe on Windows, the AppImage, or start.sh (else this program) on Linux.
pub fn relaunch_command(directory: &Path, after_update: bool) -> Vec<String> {
    let start = if cfg!(windows) {
        directory.join(EXE_NAME)
    } else if directory.join("start.sh").exists() {
        directory.join("start.sh")
    } else {
        telescope_core::system::current_exe().unwrap_or_else(|_| directory.join("telescope-rs"))
    };
    let mut argv = telescope_core::system::appimage().map_or_else(|| vec![start.to_string_lossy().to_string()], |image| image.command());
    if after_update {
        argv.push("--after-update".into());
    }
    argv
}

/// Starts argv on its own, not as a child of this process (which is about to exit).
pub fn launch(argv: &[String]) -> io::Result<()> {
    let (program, args) = argv.split_first().ok_or(io::ErrorKind::InvalidInput)?;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).stdin(std::process::Stdio::null());
    // Not pre_exec with setsid: that forks, and libsrt's fork handler can hang the child while an SRT stream runs
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0000_0008 | 0x0000_0200);
    cmd.spawn().map(|_| ())
}

/// A lib-<build> folder of the Python app, which holds the Qt it can't run without. A folder only counts when its name and its contents
/// both match (updates._ours), since a portable copy unpacked into Downloads shares it with the user's own things.
fn is_python_build_lib(p: &Path) -> bool {
    let digits = p.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix(LIB_PREFIX)).unwrap_or("");
    is_real_dir(p) && !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) && p.join("PyQt6").is_dir()
}

/// Deletes what earlier versions left behind (updates.clean_up_after_update): the old and failed exes, the staging
/// folder, .previous and the Python build's lib-<build> folders (this app has none of its own). Best effort: what's
/// still held is tried again next start. this_build: a copy rolled back while it was still starting leaves them.
pub fn clean_up_after_update(directory: &Path, this_build: Option<i64>) {
    if read_journal(directory).is_some() {
        return; // an update isn't confirmed yet: these are what it would roll back to
    }
    if this_build.is_some_and(|b| b != 0 && failed_build(directory) == Some(b)) {
        return; // this copy was rolled back underneath it: the version in place needs these
    }
    // An AppImage's folder is the user's own, so only what its update made there goes
    if let Some(name) = appimage_name() {
        clean_up_appimage_folder(directory, &name);
        return;
    }
    let mut leftovers: Vec<PathBuf> = [OLD_EXE_NAME, FAILED_EXE_NAME, STAGING_DIR, PREVIOUS_DIR].iter().map(|n| directory.join(n)).collect();
    // What the Python tarball had and this one doesn't, which an update leaves in place. Only beside its update_guard.py, since the
    // others are common names in a folder a tarball was unpacked into
    if !cfg!(windows) && directory.join("update_guard.py").is_file() {
        leftovers.extend(["requirements.txt", "requirements-nodeps.txt", "constraints.txt", "__pycache__", "update_guard.py"].map(|n| directory.join(n)));
    }
    if let Ok(list) = std::fs::read_dir(directory) {
        leftovers.extend(list.filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| is_python_build_lib(p)));
    }
    for p in leftovers {
        let _ = if is_python_build_lib(&p) { remove_python_lib(&p) } else { remove(&p) };
    }
}

/// An AppImage's update leaves only its own file in .update-staging and .previous. A folder of those names holding anything else is the user's.
pub fn is_appimage_leftover(dir: &Path, name: &str) -> bool {
    let partial = format!("{name}.partial");
    std::fs::read_dir(dir).is_ok_and(|list| list.flatten().all(|e| e.file_name() == *name || e.file_name() == *partial))
}

/// remove(), but only for a folder an AppImage update made (see is_appimage_leftover).
pub fn remove_appimage_leftover(dir: &Path, name: &str) -> io::Result<()> {
    if is_real_dir(dir) && !is_appimage_leftover(dir, name) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "not made by an update"));
    }
    remove(dir)
}

fn clean_up_appimage_folder(directory: &Path, name: &str) {
    let _ = remove_appimage_leftover(&directory.join(STAGING_DIR), name);
    let _ = remove_appimage_leftover(&directory.join(PREVIOUS_DIR), name);
}

/// PyQt6 goes last: it's what says a folder is the Python app's, so a file still held leaves one the next start still recognises.
fn remove_python_lib(lib: &Path) -> io::Result<()> {
    let mut failed = None;
    for entry in sorted_entries(lib)?.iter().filter(|e| !e.ends_with("PyQt6")) {
        if let Err(e) = remove(entry) {
            failed = Some(e);
        }
    }
    failed.map_or_else(|| remove(lib), Err)
}

/// The venv the Python tarball's start.sh made (about 650 MB), once nothing can go back to it. Asked before clean_up_after_update takes
/// update_guard.py away. Only a folder with start.sh's stamp counts; data_home is $XDG_DATA_HOME or ~/.local/share.
pub fn python_venv_left(directory: &Path, this_build: Option<i64>, data_home: &Path) -> Option<PathBuf> {
    let unconfirmed = read_journal(directory).is_some() || this_build.is_some_and(|b| b != 0 && failed_build(directory) == Some(b));
    let venv = data_home.join("Telescope").join("venv");
    (!cfg!(windows) && telescope_core::system::appimage().is_none() && !unconfirmed && directory.join("update_guard.py").is_file() && venv.join(".telescope-requirements").is_file()).then_some(venv)
}

/// The start: recover first and hand over to the right version when needed. True: carry on starting.
pub fn guard_start(directory: &Path, after_update: bool) -> bool {
    let wait = Duration::from_secs(if after_update { 15 } else { 0 });
    match recover(directory, wait, &|| another_copy_running(after_update), TRIAL_GRACE) {
        None => true,
        Some(argv) => {
            // Nothing more this copy can do if it fails; starting Telescope again runs whatever version is in place
            if let Err(e) = launch(&argv) {
                log::error!("Couldn't start Telescope again after recovering: {e}");
            }
            false
        }
    }
}

#[cfg(all(test, unix))]
mod appimage_tests {
    use super::*;
    use crate::updates::install_appimage;

    fn image(body: &str) -> Vec<u8> {
        let mut bytes = b"\x7fELF\x02\x01\x01\x00AI\x02".to_vec();
        bytes.extend_from_slice(body.as_bytes());
        bytes
    }

    fn folder(name: &str) -> PathBuf {
        telescope_core::testing::scratch_dir(&format!("appimage-guard-{name}"))
    }

    /// old.AppImage in a folder, a download beside it, and the folder it's in.
    fn placed(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let dir = folder(name);
        let (current, new) = (dir.join("Telescope.AppImage"), dir.join("download"));
        std::fs::write(&current, image("old")).unwrap();
        std::fs::write(&new, image("new")).unwrap();
        (dir, current, new)
    }

    #[cfg(unix)]
    #[test]
    fn a_new_appimage_replaces_the_file_keeps_the_old_one_and_can_go_back() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, current, new) = placed("swap");
        std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o750)).unwrap();
        let tried = std::cell::RefCell::new(Vec::new());
        let result = install_appimage(&new, &current, false, 131, &mut rename, &|argv| {
            tried.borrow_mut().push(argv.to_vec());
            true
        }).unwrap();
        assert_eq!(tried.borrow()[0], [dir.join(STAGING_DIR).join("Telescope.AppImage").to_string_lossy().into_owned()]);
        assert_eq!(result.relaunch, [current.to_string_lossy().into_owned(), "--after-update".into()]);
        assert_eq!(std::fs::read(&current).unwrap(), image("new"));
        assert_eq!(std::fs::metadata(&current).unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(std::fs::read(dir.join(PREVIOUS_DIR).join("Telescope.AppImage")).unwrap(), image("old"));
        assert!(!dir.join(STAGING_DIR).exists());
        let journal = read_journal(&dir).unwrap();
        assert_eq!((journal["state"].as_str(), journal["appimage"].as_str()), (Some("trial"), Some("Telescope.AppImage")));

        roll_back(&dir, &journal, true, &mut rename).unwrap();
        assert_eq!(std::fs::read(&current).unwrap(), image("old"));
        assert_eq!(std::fs::metadata(&current).unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(failed_build(&dir), Some(131));
        assert!(read_journal(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_appimage_that_cant_start_here_is_refused_before_anything_changes() {
        let (dir, current, new) = placed("refused");
        let e = install_appimage(&new, &current, false, 131, &mut rename, &|_| false).unwrap_err();
        assert!(e.0.contains("can't start"), "{e}");
        assert_eq!(std::fs::read(&current).unwrap(), image("old"));
        assert!(!dir.join(STAGING_DIR).exists() && !dir.join(PREVIOUS_DIR).exists() && read_journal(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn another_appimage_still_finishing_its_update_keeps_its_way_back() {
        let (dir, current, new) = placed("sibling");
        std::fs::create_dir_all(dir.join(PREVIOUS_DIR)).unwrap();
        write_journal(&dir, &json!({"appimage": "Other.AppImage", "state": "swapped"})).unwrap();
        assert!(install_appimage(&new, &current, false, 131, &mut rename, &|_| panic!("never run")).is_err());
        assert_eq!(read_journal(&dir).unwrap()["appimage"], "Other.AppImage");
        assert!(dir.join(PREVIOUS_DIR).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn folders_of_the_same_names_that_hold_other_things_survive_clean_up_and_block_an_install() {
        let (dir, current, new) = placed("foreign");
        for name in [PREVIOUS_DIR, STAGING_DIR] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("holiday.jpg"), "theirs").unwrap();
        }
        clean_up_appimage_folder(&dir, "Telescope.AppImage");
        assert!(dir.join(PREVIOUS_DIR).join("holiday.jpg").exists() && dir.join(STAGING_DIR).join("holiday.jpg").exists());
        assert!(install_appimage(&new, &current, false, 131, &mut rename, &|_| true).is_err());
        assert!(dir.join(PREVIOUS_DIR).join("holiday.jpg").exists() && dir.join(STAGING_DIR).join("holiday.jpg").exists());
        assert_eq!(std::fs::read(&current).unwrap(), image("old"));
        // Its own leftovers still go
        std::fs::remove_file(dir.join(PREVIOUS_DIR).join("holiday.jpg")).unwrap();
        std::fs::write(dir.join(PREVIOUS_DIR).join("Telescope.AppImage"), "old").unwrap();
        std::fs::remove_dir_all(dir.join(STAGING_DIR)).unwrap();
        clean_up_appimage_folder(&dir, "Telescope.AppImage");
        assert!(!dir.join(PREVIOUS_DIR).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_download_that_isnt_an_appimage_is_refused() {
        let (dir, current, new) = placed("notimage");
        std::fs::write(&new, "<html>not one</html>").unwrap();
        assert!(install_appimage(&new, &current, false, 131, &mut rename, &|_| panic!("never run")).is_err());
        assert_eq!(std::fs::read(&current).unwrap(), image("old"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_swap_that_fails_leaves_the_old_file_in_place() {
        let (dir, current, new) = placed("fails");
        let mut mv = |a: &Path, b: &Path| if b == current { Err(io::Error::other("no")) } else { std::fs::rename(a, b) };
        assert!(install_appimage(&new, &current, false, 131, &mut mv, &|_| true).is_err());
        assert_eq!(std::fs::read(&current).unwrap(), image("old"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file size limit with its signal ignored, so a write past it comes back as an error. Both go back on drop.
    #[cfg(target_os = "linux")]
    struct SmallFiles {
        limit: libc::rlimit,
        handler: libc::sighandler_t,
    }

    #[cfg(target_os = "linux")]
    impl SmallFiles {
        fn new(bytes: libc::rlim_t) -> Self {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            // SAFETY: fills a local
            assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, &mut limit) }, 0);
            // SAFETY: ignoring a signal installs no code
            let handler = unsafe { libc::signal(libc::SIGXFSZ, libc::SIG_IGN) };
            assert_ne!(handler, libc::SIG_ERR);
            let held = Self { limit, handler };
            // SAFETY: reads a local
            assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &libc::rlimit { rlim_cur: bytes, rlim_max: limit.rlim_max }) }, 0);
            held
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for SmallFiles {
        fn drop(&mut self) {
            // SAFETY: puts back the limit and the disposition that were read
            unsafe {
                libc::setrlimit(libc::RLIMIT_FSIZE, &self.limit);
                libc::signal(libc::SIGXFSZ, self.handler);
            }
        }
    }

    // macOS doesn't enforce a file size limit
    #[cfg(target_os = "linux")]
    #[test]
    fn a_backup_that_cant_be_finished_stops_the_update_with_the_current_file_whole() {
        // The size limit is the whole process's
        if telescope_core::testing::on_its_own(module_path!(), "a_backup_that_cant_be_finished_stops_the_update_with_the_current_file_whole") {
            return;
        }
        let (dir, current, new) = placed("full-disk");
        let old = image(&"old".repeat(4000));
        std::fs::write(&current, &old).unwrap();
        // A size limit makes the copy stop part-way, like a full disk
        let small = SmallFiles::new(4096);
        let result = install_appimage(&new, &current, false, 131, &mut rename, &|_| true);
        drop(small);
        assert!(result.unwrap_err().0.contains("Couldn't replace Telescope's files:"));
        // The new file doesn't fit beside the old one either
        std::fs::write(&new, &old).unwrap();
        let small = SmallFiles::new(4096);
        let refused = install_appimage(&new, &current, false, 131, &mut rename, &|_| true);
        drop(small);
        assert!(refused.unwrap_err().0.contains("Couldn't replace Telescope's files:"), "a full disk needs its reason");
        assert!(!dir.join(STAGING_DIR).exists());
        assert!(std::fs::read(&current).unwrap() == old, "the rollback copied a partial backup over the intact file");
        assert!(!dir.join(PREVIOUS_DIR).join("Telescope.AppImage").exists(), "a .previous that exists must be whole");
        assert!(read_journal(&dir).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copy_that_cant_mount_passes_its_flag_on() {
        let (dir, current, new) = placed("extracted");
        let result = install_appimage(&new, &current, true, 131, &mut rename, &|argv| argv[1] == "--appimage-extract-and-run").unwrap();
        assert_eq!(result.relaunch[1..], ["--appimage-extract-and-run", "--after-update"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_journal_belongs_to_the_copy_that_wrote_it() {
        let image = json!({"state": "trial", "appimage": "Telescope.AppImage"});
        assert!(is_ours(&image, Some("Telescope.AppImage")));
        assert!(!is_ours(&image, Some("Telescope-old.AppImage")), "another AppImage in the folder");
        assert!(!is_ours(&image, None), "a tarball unpacked in the same folder");
        assert!(is_ours(&json!({"state": "trial"}), None));
        assert!(!is_ours(&json!({"state": "trial"}), Some("Telescope.AppImage")));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updates::archives::{tarball, zip_of};
    use crate::updates::{install_linux, install_windows, parse_manifest, NetError, Opener, Reply, Updates, UpdateError, WINDOWS_ASSET};
    use std::collections::BTreeMap;
    use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

    fn nobody() -> bool {
        false
    }

    /// recover() as the new build (131) starting, the usual case; the tests of an old binary starting call recover_as with 130.
    fn recover(directory: &Path, wait: Duration, running_elsewhere: &dyn Fn() -> bool, grace: Duration) -> Option<Vec<String>> {
        recover_as(directory, wait, running_elsewhere, grace, &mut rename, 131)
    }

    fn root(name: &str) -> PathBuf {
        telescope_core::testing::scratch_dir(&format!("guard-{name}"))
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_logout_early_in_a_start_isnt_put_on_the_graphics_card() {
        let folder = root("logout-marker");
        telescope_core::gpu_marker::begin_start(&folder);
        telescope_core::gpu_marker::mark(&telescope_core::gpu_marker::Card::new("A card", "dx12", "1"));
        let marker = folder.join(telescope_core::gpu_marker::MARKER_FILE);
        assert!(marker.exists());
        ending();
        assert!(!marker.exists());
        assert!(telescope_core::gpu_marker::begin_start(&folder).is_none(), "the next start opens the card as usual");
    }

    fn write(path: &Path, data: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, data).unwrap();
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// Dies at the k-th move, like the process being killed: nothing after it runs, not even the installer's own roll-back.
    fn killed_at(k: usize) -> impl FnMut(&Path, &Path) -> io::Result<()> {
        let mut seen = 0;
        move |s, d| {
            seen += 1;
            if seen == k {
                resume_unwind(Box::new("killed"));
            }
            rename(s, d)
        }
    }

    /// How many moves run does, journal writes included.
    fn count_moves(run: impl FnOnce(Mover)) -> usize {
        let mut n = 0;
        run(&mut |s: &Path, d: &Path| {
            n += 1;
            rename(s, d)
        });
        n
    }

    // ── Windows ───────────────────────────────────────────────────────────────

    /// A Windows install at build 130. PyQt6 is what makes clean-up count a lib folder as the Python build's.
    fn windows_app(dir: &Path) -> PathBuf {
        let app = dir.join("app");
        write(&app.join("lib-130/python311.dll"), "py 130");
        write(&app.join("lib-130/PyQt6/qt.dll"), "qt 130");
        write(&app.join(EXE_NAME), "exe 130");
        write(&app.join("Telescope.apk"), "apk 130");
        app
    }

    fn windows_zip(dir: &Path) -> PathBuf {
        zip_of(&dir.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("lib-131/python311.dll", b"py 131"),
                                           ("lib-131/PyQt6/qt.dll", b"qt 131"), ("Telescope.apk", b"apk 131")])
    }

    /// A Windows app at 130 with 131 installed by the real installer.
    fn updated_windows_app(dir: &Path) -> PathBuf {
        let app = windows_app(dir);
        install_windows(&windows_zip(dir), &app, 131, &mut rename).unwrap();
        app
    }

    fn assert_windows_new(app: &Path) {
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
        assert_eq!(read(&app.join("lib-131/python311.dll")), "py 131");
        assert_eq!(read(&app.join("lib-131/PyQt6/qt.dll")), "qt 131");
        assert_eq!(read(&app.join("Telescope.apk")), "apk 131");
        assert!(!app.join(STAGING_DIR).exists());
    }

    #[test]
    fn a_windows_install_cut_short_anywhere_is_finished_by_the_next_start() {
        let base = root("win-cut");
        let total = count_moves(|mv| {
            let dir = base.join("count");
            std::fs::create_dir_all(&dir).unwrap();
            install_windows(&windows_zip(&dir), &windows_app(&dir), 131, mv).unwrap();
        });
        assert!(total >= 6, "the journal twice, the lib, the exe twice, the apk: {total}");
        let mut before_the_journal = 0;
        for k in 1..=total {
            let dir = base.join(format!("k{k}"));
            std::fs::create_dir_all(&dir).unwrap();
            let app = windows_app(&dir);
            let archive = windows_zip(&dir);
            let _ = catch_unwind(AssertUnwindSafe(|| install_windows(&archive, &app, 131, &mut killed_at(k))));
            // Wherever it stopped, the shortcut still has an exe to start, which is what runs the guard
            assert!(app.join(EXE_NAME).exists(), "k={k}: no exe to start");
            let exe_was_new = read(&app.join(EXE_NAME)) == "exe 131";
            if read_journal(&app).is_none() {
                // Cut short before the journal was written: the update never began, and the old version is intact
                assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None, "k={k}");
                assert_eq!(read(&app.join(EXE_NAME)), "exe 130", "k={k}");
                before_the_journal += 1;
                continue;
            }
            let relaunch = recover(&app, Duration::ZERO, &nobody, Duration::ZERO);
            assert_windows_new(&app);
            // A start by the old exe moves it aside for the new one, and hands over to that
            assert_eq!(relaunch.is_none(), exe_was_new, "k={k}");
            assert!(relaunch.as_ref().is_none_or(|r| r.last().unwrap() == "--after-update"));
            assert_eq!(read_journal(&app).unwrap()["state"], "trial");
            // The old version is still there to go back to
            assert_eq!(read(&app.join("lib-130/python311.dll")), "py 130");
        }
        assert_eq!(before_the_journal, 1, "only the first move comes before the journal");
    }

    fn manifest(build: i64) -> Vec<u8> {
        format!(r#"{{"schema": 1, "version": "0.6.0", "build": {build}, "channel": "nightly", "versionName": "x",
                     "commit": "abc", "protocol": 2, "notes": "", "assets": []}}"#).into_bytes()
    }

    struct Offline;

    impl Opener for Offline {
        fn open(&self, _url: &str) -> Result<Reply, NetError> {
            Err(NetError::Other("offline".into()))
        }
    }

    #[test]
    fn a_windows_update_that_never_confirms_rolls_back_and_isnt_offered_again() {
        let base = root("win-roll");
        let app = updated_windows_app(&base);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None); // the new version's first start
        assert_eq!(read_journal(&app).unwrap()["started"], true);
        // It never confirmed twice, so the start after that goes back (once it's had its time to start up)
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        let relaunch = recover(&app, Duration::ZERO, &nobody, Duration::ZERO).expect("rolls back");
        assert!(!relaunch.contains(&"--after-update".to_string()));
        assert_eq!(read(&app.join(EXE_NAME)), "exe 130");
        assert_eq!(read(&app.join(FAILED_EXE_NAME)), "exe 131");
        assert_eq!(read(&app.join("Telescope.apk")), "apk 130"); // and what else the new version replaced
        assert!(!app.join(PREVIOUS_DIR).exists());
        assert!(read_journal(&app).is_none());
        assert_eq!(failed_build(&app), Some(131));
        let at_130 = Updates { opener: &Offline, build: 130, directory: app.clone() };
        assert!(!at_130.is_newer(Some(&parse_manifest(&manifest(131)).unwrap())));
        assert!(at_130.is_newer(Some(&parse_manifest(&manifest(132)).unwrap())));
        // The old version's clean-up takes the failed one's leftovers, lib folders and all
        clean_up_after_update(&app, Some(130));
        assert!(!app.join(FAILED_EXE_NAME).exists() && !app.join("lib-131").exists());
    }

    #[test]
    fn a_new_version_killed_once_before_it_confirms_gets_another_start_before_it_is_rolled_back() {
        let base = root("win-retry");
        let app = updated_windows_app(&base);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None); // the first start
        // Killed before its window was up: nothing says it failed, so it starts again
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
        assert_eq!(failed_build(&app), None);
        // and killed again
        assert!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO).is_some());
        assert_eq!(read(&app.join(EXE_NAME)), "exe 130");
        assert_eq!(failed_build(&app), Some(131));
    }

    #[test]
    fn a_second_start_that_gets_going_keeps_the_update() {
        let base = root("win-retry-ok");
        let app = updated_windows_app(&base);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        confirm(&app);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
        assert!(read_journal(&app).is_none());
        assert_eq!(failed_build(&app), None);
    }

    #[test]
    fn clean_up_leaves_other_lib_folders_alone() {
        let base = root("lib-others");
        let app = base.join("app");
        write(&app.join(EXE_NAME), "exe");
        write(&app.join("lib-project/main.rs"), "a user's own folder");
        write(&app.join("lib-130/python311.dll"), "no Qt in here");
        write(&app.join("lib-x1/PyQt6/qt.dll"), "not a build number");
        write(&app.join("lib-129/PyQt6/qt.dll"), "an old build");
        clean_up_after_update(&app, None);
        assert_eq!(read(&app.join("lib-project/main.rs")), "a user's own folder");
        assert!(app.join("lib-130").exists() && app.join("lib-x1").exists());
        assert!(!app.join("lib-129").exists());
    }

    #[cfg(not(windows))]
    #[test]
    fn the_python_tarballs_leftovers_go_but_not_lookalikes() {
        let base = root("py-leftovers");
        let app = base.join("app");
        write(&app.join("requirements.txt"), "someone's project");
        clean_up_after_update(&app, None);
        assert_eq!(read(&app.join("requirements.txt")), "someone's project");
        for name in ["update_guard.py", "requirements-nodeps.txt", "constraints.txt", "__pycache__/update_guard.pyc"] {
            write(&app.join(name), "python's");
        }
        clean_up_after_update(&app, None);
        assert_eq!(std::fs::read_dir(&app).unwrap().count(), 0);
    }

    #[test]
    fn a_confirmed_update_stays_and_its_leftovers_go() {
        let base = root("win-confirm");
        let app = windows_app(&base);
        // Without PyQt6: this app has no lib folder of its own, so a Python build's next to it would count as a leftover
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("lib-131/python311.dll", b"py 131"), ("Telescope.apk", b"apk 131")]);
        install_windows(&archive, &app, 131, &mut rename).unwrap();
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        confirm(&app);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        clean_up_after_update(&app, Some(131));
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
        assert_eq!(read(&app.join("lib-131/python311.dll")), "py 131");
        assert_eq!(read(&app.join("Telescope.apk")), "apk 131");
        assert!(!app.join(STAGING_DIR).exists());
        assert!(!app.join(OLD_EXE_NAME).exists() && !app.join("lib-130").exists());
    }

    #[test]
    fn a_second_copy_starting_leaves_the_update_to_the_running_one() {
        let base = root("second");
        let app = updated_windows_app(&base);
        write_journal(&app, &with(&read_journal(&app).unwrap(), json!({"started": true}))).unwrap();
        let before = read_journal(&app);
        assert_eq!(recover(&app, Duration::ZERO, &|| true, Duration::ZERO), None);
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131"); // not rolled back under the running copy
        assert_eq!(read_journal(&app), before);
    }

    #[test]
    fn a_second_launch_while_the_new_version_is_still_loading_leaves_it_alone() {
        let base = root("loading");
        let app = updated_windows_app(&base);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None); // the new version starts loading
        // The double-click lands before it takes the lock
        let bound_yet = std::cell::RefCell::new([false, false, true].into_iter());
        let running = || bound_yet.borrow_mut().next().expect("asked again after it was found running");
        assert_eq!(recover(&app, Duration::ZERO, &running, TRIAL_GRACE), None);
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
        assert_eq!(failed_build(&app), None);
    }

    /// The id of a process that has already exited.
    #[cfg(unix)]
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    #[cfg(unix)]
    #[test]
    fn a_first_start_that_crashed_is_retried_and_then_rolled_back_without_waiting_out_the_grace() {
        let base = root("crashed");
        let app = updated_windows_app(&base);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None); // the new version starts
        let crashed = |app: &Path| write_journal(app, &with(&read_journal(app).unwrap(), json!({"started_pid": dead_pid()}))).unwrap();
        crashed(&app);
        let began = Instant::now();
        assert_eq!(recover(&app, Duration::ZERO, &nobody, TRIAL_GRACE), None, "one more start");
        assert_eq!(read_journal(&app).unwrap()["retried"], true);
        crashed(&app);
        assert!(recover(&app, Duration::ZERO, &nobody, TRIAL_GRACE).is_some(), "rolled back");
        assert!(began.elapsed() < Duration::from_secs(10), "neither start waited for a copy that was already gone");
        assert_eq!(read(&app.join(EXE_NAME)), "exe 130");
        assert_eq!(failed_build(&app), Some(131));
    }

    /// The new version's first start in a process of its own, still loading.
    #[cfg(target_os = "linux")]
    fn loading(label: &str) -> (PathBuf, std::process::Child) {
        let app = updated_windows_app(&root(label));
        let child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
        let started = json!({"started": true, "started_at": now(), "started_pid": child.id(), "started_process": telescope_core::monitor::process_started(child.id())});
        write_journal(&app, &with(&read_journal(&app).unwrap(), started)).unwrap();
        (app, child)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn clicking_again_and_again_while_a_slow_computer_loads_the_new_version_leaves_it_alone() {
        let (app, mut child) = loading("slow");
        let before = read_journal(&app);
        for _ in 0..3 {
            let began = Instant::now();
            // It takes the lock long after the grace a start without a known process gets
            let running = || began.elapsed() > Duration::from_millis(300);
            assert_eq!(recover(&app, Duration::ZERO, &running, Duration::ZERO), None);
        }
        let _ = (child.kill(), child.wait());
        assert_eq!(read_journal(&app), before, "no try counted against it");
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_version_that_hangs_or_crashes_while_loading_is_still_taken_back() {
        let (app, mut child) = loading("hangs");
        let began = Instant::now();
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None, "one more start");
        assert!(began.elapsed() < HANG_GRACE + Duration::from_secs(5));
        assert_eq!(read_journal(&app).unwrap()["retried"], true);
        let again = json!({"started_pid": child.id(), "started_process": telescope_core::monitor::process_started(child.id())});
        write_journal(&app, &with(&read_journal(&app).unwrap(), again)).unwrap();
        child.kill().unwrap();
        // Ended but not asked after yet, so its id is still there
        assert!(recover(&app, Duration::ZERO, &nobody, TRIAL_GRACE).is_some(), "rolled back");
        child.wait().unwrap();
        assert_eq!(read(&app.join(EXE_NAME)), "exe 130");
    }

    #[test]
    fn a_process_with_an_ended_ones_id_is_not_taken_for_it() {
        let Some(mine) = telescope_core::monitor::process_started(std::process::id()) else { return };
        let parent = json!({"started_pid": 4_000_000_000u64, "started_process": mine});
        assert_eq!(start_running(&parent), Some(false));
        #[cfg(target_os = "linux")]
        {
            let one = telescope_core::monitor::process_started(1).unwrap();
            assert_eq!(start_running(&json!({"started_pid": 1, "started_process": one})), Some(true));
            assert_eq!(start_running(&json!({"started_pid": 1, "started_process": one + 1})), Some(false));
        }
    }

    #[test]
    fn the_copy_that_gets_the_lock_is_the_one_on_trial() {
        let app = updated_windows_app(&root("noted"));
        let before = read_journal(&app).unwrap();
        note_start_as(&app, 130);
        assert_eq!(read_journal(&app).unwrap(), before, "the old version isn't on trial");
        note_start_as(&app, 131);
        let journal = read_journal(&app).unwrap();
        assert_eq!((journal["started"].as_bool(), journal["started_pid"].as_u64()), (Some(true), Some(std::process::id().into())));
        confirm(&app);
        note_start_as(&app, 131);
        assert_eq!(read_journal(&app), None, "a confirmed one stays confirmed");
    }

    #[test]
    fn a_clock_set_back_after_the_first_start_holds_up_no_later_one() {
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(first_start_still_loading(&json!({"started_at": now() + 7200.0}), &|| false, Duration::from_secs(1))));
        assert_eq!(ended.recv_timeout(Duration::from_secs(5)), Ok(false), "it waits for the old time to come round");
    }

    #[cfg(unix)]
    #[test]
    fn a_gone_first_start_does_not_hide_a_copy_that_is_running() {
        let journal = json!({"started_at": now(), "started_pid": dead_pid()});
        let running = || true;
        assert!(first_start_still_loading(&journal, &running, Duration::from_secs(1)));
    }

    #[test]
    fn a_first_start_rolled_back_underneath_it_leaves_the_old_version_whole() {
        let base = root("underneath");
        let app = updated_windows_app(&base);
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None); // the new version starts, slowly
        // The first start never confirmed (killed, or slow): it gets one more before it is rolled back
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        // A third launch gives up waiting for it to take the lock, and puts the old version back
        assert!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO).is_some());
        assert_eq!(read(&app.join(EXE_NAME)), "exe 130");
        // The slow first start carries on regardless (renamed, still 131) and gets as far as its clean-up
        clean_up_after_update(&app, Some(131));
        assert_eq!(read(&app.join("lib-130/python311.dll")), "py 130"); // the exe in place still starts
    }

    #[test]
    fn a_roll_back_cut_short_is_finished_by_the_next_start() {
        let base = root("roll-cut");
        let counting = updated_windows_app(&base.join("count"));
        let trial = read_journal(&counting).unwrap();
        let total = count_moves(|mv| roll_back(&counting, &trial, true, mv).unwrap());
        assert_eq!(total, 3, "the journal, the old exe over the new one, the old apk back");
        // Move 1 is the journal saying a roll-back began: dying on it, none did
        for k in 2..=total {
            let app = updated_windows_app(&base.join(format!("k{k}")));
            let journal = with(&read_journal(&app).unwrap(), json!({"started": true}));
            write_journal(&app, &journal).unwrap();
            let _ = catch_unwind(AssertUnwindSafe(|| roll_back(&app, &journal, true, &mut killed_at(k))));
            // The shortcut still has an exe to start, which is what runs the guard that finishes this
            assert!(app.join(EXE_NAME).exists(), "k={k}: no exe to start");
            assert_eq!(read_journal(&app).unwrap()["state"], "rolling_back");
            assert!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO).is_some());
            assert_eq!(read(&app.join(EXE_NAME)), "exe 130", "k={k}");
            assert_eq!(read(&app.join("Telescope.apk")), "apk 130", "k={k}");
            assert!(read_journal(&app).is_none());
            assert_eq!(failed_build(&app), Some(131), "k={k}");
        }
    }

    #[test]
    fn a_roll_back_cut_short_between_keeping_the_failed_exe_and_replacing_it_is_finished() {
        // The one step that isn't a move: the failed exe's second name is made, then the old exe goes over the new one
        let base = root("roll-link");
        let app = updated_windows_app(&base);
        let journal = with(&read_journal(&app).unwrap(), json!({"started": true}));
        write_journal(&app, &with(&journal, json!({"state": "rolling_back", "blame": true}))).unwrap();
        std::fs::hard_link(app.join(EXE_NAME), app.join(FAILED_EXE_NAME)).unwrap();
        assert_eq!((read(&app.join(EXE_NAME)), read(&app.join(OLD_EXE_NAME))), ("exe 131".into(), "exe 130".into()));
        assert!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO).is_some());
        assert_eq!(read(&app.join(EXE_NAME)), "exe 130");
        assert_eq!(read(&app.join(FAILED_EXE_NAME)), "exe 131");
        assert!(read_journal(&app).is_none());
    }

    #[test]
    fn a_windows_that_will_not_replace_a_running_exe_still_rolls_back() {
        let base = root("roll-old-windows");
        let app = updated_windows_app(&base);
        let target = app.join(EXE_NAME);
        let journal = with(&read_journal(&app).unwrap(), json!({"started": true}));
        // Only a rename onto an exe that is there fails, as on a Windows before 10
        let mut old_windows = |s: &Path, d: &Path| if d == target && d.exists() { Err(io::Error::from_raw_os_error(5)) } else { rename(s, d) };
        roll_back(&app, &journal, true, &mut old_windows).unwrap();
        assert_eq!(read(&target), "exe 130");
        assert_eq!(read(&app.join(FAILED_EXE_NAME)), "exe 131");
        // and one that fails for good puts the exe back instead of leaving none
        let app = updated_windows_app(&base.join("stuck"));
        let target = app.join(EXE_NAME);
        let mut stuck = |s: &Path, d: &Path| if d == target && s.ends_with(OLD_EXE_NAME) { Err(io::Error::from_raw_os_error(5)) } else { rename(s, d) };
        assert!(roll_back(&app, &journal, true, &mut stuck).is_err());
        assert_eq!(read(&target), "exe 131", "the new exe is still there to start");
    }

    #[test]
    fn a_roll_back_that_was_not_the_builds_fault_stays_that_way_when_cut_short() {
        let base = root("roll-blame");
        let app = updated_windows_app(&base);
        let journal = read_journal(&app).unwrap();
        let _ = catch_unwind(AssertUnwindSafe(|| roll_back(&app, &journal, false, &mut killed_at(3))));
        assert!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO).is_some());
        assert_eq!(read(&app.join(EXE_NAME)), "exe 130");
        assert_eq!(failed_build(&app), None, "an installer's own failure doesn't hide the build from the updater");
    }

    #[test]
    fn a_resumed_install_that_cant_place_a_file_puts_it_back_from_previous() {
        let base = root("resumed-file");
        let app = windows_app(&base);
        write(&app.join("ui-kit/ui-kit.slint"), "kit 130");
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("ui-kit/ui-kit.slint", b"kit 131")]);
        // The first try is cut short right after it moved the old file aside
        let kit = app.join("ui-kit/ui-kit.slint");
        let mut cut = |s: &Path, d: &Path| {
            if s.ends_with("ui-kit/ui-kit.slint") && s.starts_with(app.join(STAGING_DIR)) {
                resume_unwind(Box::new("killed"));
            }
            rename(s, d)
        };
        let _ = catch_unwind(AssertUnwindSafe(|| install_windows(&archive, &app, 131, &mut cut)));
        assert!(!kit.exists() && app.join(PREVIOUS_DIR).join("ui-kit/ui-kit.slint").exists());
        // The next start can't place it either: the old file must come back, and the update must not claim to have skipped nothing
        let mut stuck = |s: &Path, d: &Path| if d == kit && s.starts_with(app.join(STAGING_DIR)) { Err(io::Error::from_raw_os_error(5)) } else { rename(s, d) };
        let journal = read_journal(&app).unwrap();
        assert_eq!(finish_swap(&app, &journal, &mut Vec::new(), &mut stuck).ok(), Some(false));
        assert_eq!(read(&kit), "kit 130");
        assert!(!app.join(PREVIOUS_DIR).join("ui-kit/ui-kit.slint").exists());
        // If it can't even be put back, that is an error and the copy in .previous stays
        let app = windows_app(&base.join("two"));
        write(&app.join("ui-kit/ui-kit.slint"), "kit 130");
        let kit = app.join("ui-kit/ui-kit.slint");
        let archive = zip_of(&base.join("two").join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("ui-kit/ui-kit.slint", b"kit 131")]);
        let mut cut = |s: &Path, d: &Path| {
            if s.ends_with("ui-kit/ui-kit.slint") && s.starts_with(app.join(STAGING_DIR)) {
                resume_unwind(Box::new("killed"));
            }
            rename(s, d)
        };
        let _ = catch_unwind(AssertUnwindSafe(|| install_windows(&archive, &app, 131, &mut cut)));
        let mut hopeless = |s: &Path, d: &Path| if d == kit { Err(io::Error::from_raw_os_error(5)) } else { rename(s, d) };
        let journal = read_journal(&app).unwrap();
        assert!(finish_swap(&app, &journal, &mut Vec::new(), &mut hopeless).is_err());
        assert!(app.join(PREVIOUS_DIR).join("ui-kit/ui-kit.slint").exists(), "the only copy is kept for the roll-back");
    }

    #[test]
    fn a_loaded_dll_is_moved_aside_for_the_new_one_and_comes_back_on_a_roll_back() {
        let base = root("loaded-dll");
        let app = windows_app(&base);
        write(&app.join("ui-kit/ui-kit.slint"), "kit 130");
        write(&app.join("avcodec-62.dll"), "codec 130");
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("ui-kit/ui-kit.slint", b"kit 131"), ("avcodec-62.dll", b"codec 131")]);
        // What Windows does with a loaded DLL: it can move, but nothing can be written over it
        let staging = app.join(STAGING_DIR);
        let mut loaded = |s: &Path, d: &Path| {
            if s.starts_with(&staging) && d.ends_with("avcodec-62.dll") && d.exists() {
                return Err(io::Error::from_raw_os_error(if cfg!(windows) { 5 } else { 13 }));
            }
            rename(s, d)
        };
        let result = install_windows(&archive, &app, 131, &mut loaded).unwrap();
        assert!(result.skipped.is_empty(), "{:?}", result.skipped);
        assert_eq!(read(&app.join("avcodec-62.dll")), "codec 131");
        assert_eq!(read(&app.join(PREVIOUS_DIR).join("avcodec-62.dll")), "codec 130");
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        // The first start never confirmed (killed, or slow): it gets one more before it is rolled back
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        assert!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO).is_some());
        assert_eq!(read(&app.join("avcodec-62.dll")), "codec 130");
        assert_eq!(read(&app.join("ui-kit/ui-kit.slint")), "kit 130");
        assert!(!app.join(PREVIOUS_DIR).exists());
    }

    #[test]
    fn a_file_that_cant_be_moved_keeps_its_old_version() {
        let base = root("held");
        let app = windows_app(&base);
        write(&app.join("held.dll"), "held 130");
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("held.dll", b"held 131")]);
        let held = app.join("held.dll");
        let mut opened_elsewhere = |s: &Path, d: &Path| if s == held || d == held { Err(io::Error::from_raw_os_error(5)) } else { rename(s, d) };
        let result = install_windows(&archive, &app, 131, &mut opened_elsewhere).unwrap();
        assert_eq!(result.skipped, vec!["held.dll".to_string()]);
        assert_eq!(read(&held), "held 130");
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
    }

    #[test]
    fn a_file_a_scanner_holds_for_a_moment_is_still_replaced() {
        let base = root("scanned");
        let app = windows_app(&base);
        write(&app.join("ui-kit/extra.slint"), "extra 130");
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131"), ("ui-kit/extra.slint", b"extra 131")]);
        let (mut exe_busy, mut kit_busy) = (2, 2);
        let mut scanned = |s: &Path, d: &Path| {
            let busy = if s.ends_with(EXE_NAME) { &mut exe_busy } else if s.ends_with("extra.slint") { &mut kit_busy } else { return rename(s, d) };
            if s.starts_with(app.join(STAGING_DIR)) && *busy > 0 {
                *busy -= 1;
                return Err(io::Error::from_raw_os_error(32));
            }
            rename(s, d)
        };
        let result = install_windows(&archive, &app, 131, &mut scanned).unwrap();
        assert!(result.skipped.is_empty(), "{:?}", result.skipped);
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
        assert_eq!(read(&app.join("ui-kit/extra.slint")), "extra 131");
    }

    #[test]
    fn the_exe_path_is_never_empty_while_a_scanner_holds_the_new_exe() {
        let base = root("scanned-exe-path");
        let app = windows_app(&base);
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131")]);
        let (mut busy, mut gaps) = (3, 0);
        let mut scanned = |s: &Path, d: &Path| {
            if s.starts_with(app.join(STAGING_DIR)) && s.ends_with(EXE_NAME) && busy > 0 {
                busy -= 1;
                gaps += u32::from(!app.join(EXE_NAME).exists());
                return Err(io::Error::from_raw_os_error(32));
            }
            rename(s, d)
        };
        install_windows(&archive, &app, 131, &mut scanned).unwrap();
        assert_eq!((busy, gaps), (0, 0), "the old exe stays in place through every retry");
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
    }

    #[test]
    fn a_windows_that_will_not_replace_a_running_exe_still_gets_the_update() {
        let base = root("exe-no-replace");
        let app = windows_app(&base);
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131")]);
        let target = app.join(EXE_NAME);
        // Only a rename onto an exe that is there fails, as on a Windows before 10
        let mut old_windows = |s: &Path, d: &Path| if d == target && d.exists() { Err(io::Error::from_raw_os_error(5)) } else { rename(s, d) };
        install_windows(&archive, &app, 131, &mut old_windows).unwrap();
        assert_eq!(read(&target), "exe 131");
        assert_eq!(read(&app.join(OLD_EXE_NAME)), "exe 130");
    }

    #[test]
    fn the_old_exe_is_kept_whole_beside_the_new_one() {
        let base = root("exe-old");
        let app = windows_app(&base);
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131")]);
        install_windows(&archive, &app, 131, &mut rename).unwrap();
        assert_eq!(read(&app.join(EXE_NAME)), "exe 131");
        assert_eq!(read(&app.join(OLD_EXE_NAME)), "exe 130");
    }

    #[test]
    fn an_exe_that_cannot_be_moved_into_place_leaves_the_old_one_there() {
        let base = root("exe-stuck");
        let app = windows_app(&base);
        let archive = zip_of(&base.join(WINDOWS_ASSET), &[(EXE_NAME, b"exe 131")]);
        let target = app.join(EXE_NAME);
        let mut stuck = |s: &Path, d: &Path| if d == target && s.ends_with(READY_EXE_NAME) { Err(io::Error::from_raw_os_error(5)) } else { rename(s, d) };
        let _ = install_windows(&archive, &app, 131, &mut stuck);
        assert_eq!(read(&target), "exe 130");
    }

    #[cfg(unix)]
    #[test]
    fn a_held_file_leaves_a_python_lib_folder_the_next_start_still_recognises() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let base = root("lib-held");
        if std::fs::metadata(&base).unwrap().uid() == 0 {
            return; // root removes anything
        }
        let lib = base.join("lib-130");
        write(&lib.join("PyQt6/qt.dll"), "qt");
        write(&lib.join("VCRUNTIME140.dll"), "goes");
        write(&lib.join("A/held.dll"), "stays for now");
        std::fs::set_permissions(lib.join("A"), std::fs::Permissions::from_mode(0o500)).unwrap();
        clean_up_after_update(&base, None);
        std::fs::set_permissions(lib.join("A"), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(lib.join("PyQt6/qt.dll").exists(), "the mark goes last");
        assert!(!lib.join("VCRUNTIME140.dll").exists(), "and one held file doesn't stop the rest");
        clean_up_after_update(&base, None);
        assert!(!lib.exists());
    }

    #[cfg(not(windows))]
    #[test]
    fn the_python_venv_counts_as_left_only_beside_a_confirmed_python_update() {
        let base = root("venv");
        let (app, data) = (base.join("app"), base.join("data"));
        write(&data.join("Telescope/venv/.telescope-requirements"), "stamp");
        write(&app.join("telescope-rs"), "new");
        assert_eq!(python_venv_left(&app, Some(131), &data), None, "not after a Rust update");
        write(&app.join("update_guard.py"), "python's");
        assert_eq!(python_venv_left(&app, Some(131), &data), Some(data.join("Telescope/venv")));
        write(&app.join(JOURNAL), r#"{"state": "trial"}"#);
        assert_eq!(python_venv_left(&app, Some(131), &data), None, "not while the update can still roll back");
        std::fs::remove_file(app.join(JOURNAL)).unwrap();
        write(&app.join(FAILED), r#"{"build": 131}"#);
        assert_eq!(python_venv_left(&app, Some(131), &data), None, "not from a copy rolled back underneath it");
        std::fs::remove_file(app.join(FAILED)).unwrap();
        std::fs::remove_file(data.join("Telescope/venv/.telescope-requirements")).unwrap();
        assert_eq!(python_venv_left(&app, Some(131), &data), None, "not someone's own folder");
    }

    #[test]
    fn clean_up_waits_while_an_update_is_unconfirmed() {
        let base = root("wait");
        let app = updated_windows_app(&base);
        clean_up_after_update(&app, Some(131));
        assert_eq!(read(&app.join(OLD_EXE_NAME)), "exe 130");
        assert!(app.join("lib-130").exists());
    }

    #[test]
    fn after_an_update_the_new_copy_waits_for_the_old_one_to_exit() {
        let base = root("waits");
        let app = updated_windows_app(&base);
        let still_running = std::cell::RefCell::new([true, true, false].into_iter());
        let running = || still_running.borrow_mut().next().unwrap();
        assert_eq!(recover(&app, Duration::from_secs(5), &running, Duration::ZERO), None);
        assert_eq!(read_journal(&app).unwrap()["started"], true);
    }

    // ── Linux ─────────────────────────────────────────────────────────────────

    fn linux_app(dir: &Path) -> PathBuf {
        let app = dir.join("app");
        write(&app.join("main.py"), "main 130");
        write(&app.join("update_guard.py"), "guard 130");
        write(&app.join("start.sh"), "start 130");
        write(&app.join("telescope/app.py"), "app 130");
        write(&app.join("telescope/gone.py"), "only in 130");
        write(&app.join("notes.txt"), "the user's");
        app
    }

    fn linux_tarball(path: &Path) -> PathBuf {
        tarball(path, &[("main.py", b"main 131"), ("update_guard.py", b"guard 131"), ("start.sh", b"start 131"),
                        ("telescope/app.py", b"app 131"), ("requirements.txt", b"new in 131")])
    }

    /// The whole folder but the updater's own things.
    fn tree(app: &Path) -> BTreeMap<String, String> {
        fn walk(dir: &Path, app: &Path, out: &mut BTreeMap<String, String>) {
            for p in sorted_entries(dir).unwrap_or_default() {
                let name = p.file_name().unwrap().to_string_lossy();
                if name.starts_with(".update") || name.starts_with(".previous") {
                    continue;
                }
                if p.is_dir() {
                    walk(&p, app, out);
                } else {
                    out.insert(p.strip_prefix(app).unwrap().to_string_lossy().replace('\\', "/"), read(&p));
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(app, app, &mut out);
        out
    }

    fn tree_of(files: &[(&str, &str)]) -> BTreeMap<String, String> {
        files.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    fn new_tree() -> BTreeMap<String, String> {
        tree_of(&[("main.py", "main 131"), ("update_guard.py", "guard 131"), ("start.sh", "start 131"), ("telescope/app.py", "app 131"),
                  ("requirements.txt", "new in 131"), ("notes.txt", "the user's")])
    }

    fn old_tree() -> BTreeMap<String, String> {
        tree_of(&[("main.py", "main 130"), ("update_guard.py", "guard 130"), ("start.sh", "start 130"), ("telescope/app.py", "app 130"),
                  ("telescope/gone.py", "only in 130"), ("notes.txt", "the user's")])
    }

    /// Moves work until the k-th, which fails; with `broken` every one after it fails too (a disk that went read-only or a folder a scanner holds).
    fn failing_from(k: usize, broken: bool) -> impl FnMut(&Path, &Path) -> io::Result<()> {
        let mut seen = 0;
        move |s, d| {
            seen += 1;
            if seen == k || (broken && seen > k) {
                return Err(io::Error::from_raw_os_error(5));
            }
            rename(s, d)
        }
    }

    #[test]
    fn a_linux_install_that_fails_anywhere_leaves_the_old_or_the_new_version_whole() {
        let base = root("lin-fail");
        let total = count_moves(|mv| {
            let dir = base.join("count");
            std::fs::create_dir_all(&dir).unwrap();
            install_linux(&linux_tarball(&dir.join("u.tar.gz")), &linux_app(&dir), 131, mv).unwrap();
        });
        for broken in [false, true] {
            for k in 1..=total {
                let dir = base.join(format!("k{k}-{broken}"));
                std::fs::create_dir_all(&dir).unwrap();
                let app = linux_app(&dir);
                let result = install_linux(&linux_tarball(&dir.join("u.tar.gz")), &app, 131, &mut failing_from(k, broken));
                // A start after it, with everything working again, finishes whatever was left
                assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None, "k={k} broken={broken}");
                let after = tree(&app);
                assert!(after == old_tree() || after == new_tree(), "k={k} broken={broken} result_ok={}: {after:?}", result.is_ok());
                if !broken && result.is_err() {
                    assert_eq!(after, old_tree(), "a failure the roll-back could undo leaves the old version: k={k}");
                }
            }
        }
    }

    #[test]
    fn a_windows_install_that_fails_anywhere_leaves_the_old_or_the_new_version_whole() {
        let base = root("win-fail");
        let total = count_moves(|mv| {
            let dir = base.join("count");
            std::fs::create_dir_all(&dir).unwrap();
            install_windows(&windows_zip(&dir), &windows_app(&dir), 131, mv).unwrap();
        });
        for broken in [false, true] {
            for k in 1..=total {
                let dir = base.join(format!("k{k}-{broken}"));
                std::fs::create_dir_all(&dir).unwrap();
                let app = windows_app(&dir);
                let result = install_windows(&windows_zip(&dir), &app, 131, &mut failing_from(k, broken));
                let relaunch = recover(&app, Duration::ZERO, &nobody, Duration::ZERO);
                let (exe, new_exe) = (read(&app.join(EXE_NAME)), "exe 131");
                let why = format!("k={k} broken={broken} install_ok={} relaunch={relaunch:?}", result.is_ok());
                assert!(exe == "exe 130" || exe == new_exe, "{why}: {exe}");
                // Whichever exe is in place finds its own libraries and files
                let version = if exe == new_exe { "131" } else { "130" };
                assert_eq!(read(&app.join(format!("lib-{version}/python311.dll"))), format!("py {version}"), "{why}");
                // A file that stayed at its old version because it was held is the one thing allowed to differ
                let held = result.as_ref().is_ok_and(|r| r.skipped.iter().any(|f| f == "Telescope.apk"));
                assert!(held || read(&app.join("Telescope.apk")) == format!("apk {version}"), "{why}");
                if !broken && result.is_err() {
                    assert_eq!(exe, "exe 130", "{why}");
                }
            }
        }
    }

    #[test]
    fn a_linux_install_cut_short_anywhere_is_finished_by_the_next_start() {
        let base = root("lin-cut");
        let total = count_moves(|mv| {
            let dir = base.join("count");
            let app = linux_app(&dir);
            install_linux(&linux_tarball(&dir.join("u.tar.gz")), &app, 131, mv).unwrap();
        });
        assert!(total >= 8, "the journal twice, five entries, telescope aside: {total}");
        let mut before_the_journal = 0;
        for k in 1..=total {
            let dir = base.join(format!("k{k}"));
            let app = linux_app(&dir);
            let archive = linux_tarball(&dir.join("u.tar.gz"));
            let _ = catch_unwind(AssertUnwindSafe(|| install_linux(&archive, &app, 131, &mut killed_at(k))));
            // start.sh, main.py and the guard are files, replaced in one step: whatever happened, the next start runs
            for name in ["start.sh", "main.py", "update_guard.py"] {
                assert!(app.join(name).exists(), "k={k} {name}");
            }
            let began = read_journal(&app).is_some();
            assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None, "k={k}");
            // Cut short before the journal was written, the update never began; after, it's always finished
            assert_eq!(tree(&app), if began { new_tree() } else { old_tree() }, "k={k}");
            if began {
                assert_eq!(read_journal(&app).unwrap()["state"], "trial");
                assert_eq!(read(&app.join(PREVIOUS_DIR).join("main.py")), "main 130");
                assert!(!app.join(STAGING_DIR).exists());
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(std::fs::metadata(app.join("start.sh")).unwrap().permissions().mode() & 0o111, 0o111);
                }
            } else {
                before_the_journal += 1;
            }
        }
        assert_eq!(before_the_journal, 1, "only the first move comes before the journal");
    }

    #[test]
    fn an_old_binary_that_finishes_a_cut_short_swap_hands_over_instead_of_confirming_it() {
        let base = root("lin-old-binary");
        let total = count_moves(|mv| {
            let dir = base.join("count");
            let app = linux_app(&dir);
            install_linux(&linux_tarball(&dir.join("u.tar.gz")), &app, 131, mv).unwrap();
        });
        let mut checked = 0;
        for k in 2..=total {
            let dir = base.join(format!("k{k}"));
            let app = linux_app(&dir);
            let archive = linux_tarball(&dir.join("u.tar.gz"));
            let _ = catch_unwind(AssertUnwindSafe(|| install_linux(&archive, &app, 131, &mut killed_at(k))));
            if read_journal(&app).is_none_or(|j| j["state"] != "swapping") {
                continue;
            }
            // Build 130 is what started: the one that was running when the installer was cut short
            let relaunch = recover_as(&app, Duration::ZERO, &nobody, Duration::ZERO, &mut rename, 130).expect("hands over to the new build");
            assert_eq!(relaunch.last().unwrap(), "--after-update", "k={k}");
            assert_eq!(tree(&app), new_tree(), "k={k}");
            // It is on trial, and the old binary's own exit does not confirm it
            confirm_build(&app, 130);
            assert_eq!(read_journal(&app).unwrap()["state"], "trial", "k={k}");
            assert_eq!(read(&app.join(PREVIOUS_DIR).join("main.py")), "main 130", "k={k}");
            // The new one starting is the first start of the trial, and confirms it
            assert_eq!(recover_as(&app, Duration::ZERO, &nobody, Duration::ZERO, &mut rename, 131), None, "k={k}");
            confirm_build(&app, 131);
            assert!(read_journal(&app).is_none(), "k={k}");
            checked += 1;
        }
        assert!(checked >= 3, "cut-short swaps were exercised: {checked}");
    }

    #[test]
    fn a_linux_roll_back_cut_short_anywhere_is_finished_by_the_next_start() {
        let base = root("lin-roll-cut");
        let installed = |dir: &Path| {
            let app = linux_app(dir);
            install_linux(&linux_tarball(&dir.join("u.tar.gz")), &app, 131, &mut rename).unwrap();
            let journal = with(&read_journal(&app).unwrap(), json!({"started": true}));
            write_journal(&app, &journal).unwrap();
            (app, journal)
        };
        let (counting, trial) = installed(&base.join("count"));
        let total = count_moves(|mv| roll_back(&counting, &trial, true, mv).unwrap());
        assert!(total >= 5, "the journal and each replaced entry: {total}");
        for k in 2..=total {
            let (app, journal) = installed(&base.join(format!("k{k}")));
            let _ = catch_unwind(AssertUnwindSafe(|| roll_back(&app, &journal, true, &mut killed_at(k))));
            // The files that start Telescope are replaced in one step, so there is always something to run
            for name in ["start.sh", "main.py", "update_guard.py"] {
                assert!(app.join(name).exists(), "k={k} {name}");
            }
            assert_eq!(read_journal(&app).unwrap()["state"], "rolling_back", "k={k}");
            assert!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO).is_some(), "k={k}");
            assert_eq!(tree(&app), old_tree(), "k={k}");
            assert!(read_journal(&app).is_none() && failed_build(&app) == Some(131), "k={k}");
        }
    }

    #[test]
    fn a_linux_update_that_never_confirms_rolls_back() {
        let base = root("lin-roll");
        let app = linux_app(&base);
        install_linux(&linux_tarball(&base.join("u.tar.gz")), &app, 131, &mut rename).unwrap();
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        // The first start never confirmed (killed, or slow): it gets one more before it is rolled back
        assert_eq!(recover(&app, Duration::ZERO, &nobody, Duration::ZERO), None);
        assert_eq!(tree(&app), new_tree());
        let relaunch = recover(&app, Duration::ZERO, &nobody, Duration::ZERO);
        let start = app.join(if cfg!(windows) { EXE_NAME } else { "start.sh" });
        assert_eq!(relaunch, Some(vec![start.to_string_lossy().into_owned()]));
        assert_eq!(tree(&app), old_tree()); // including the module 131 dropped, and without the file 131 added
        assert_eq!(failed_build(&app), Some(131));
    }

    #[test]
    fn a_linux_install_that_fails_outright_is_undone_but_not_blamed_on_the_build() {
        let base = root("lin-refused");
        let app = linux_app(&base);
        let staging = app.join(STAGING_DIR);
        let mut flaky = |s: &Path, d: &Path| {
            if d.ends_with("telescope") && s.starts_with(&staging) {
                return Err(io::Error::from_raw_os_error(if cfg!(windows) { 5 } else { 13 }));
            }
            rename(s, d)
        };
        let UpdateError(message) = install_linux(&linux_tarball(&base.join("u.tar.gz")), &app, 131, &mut flaky).unwrap_err();
        assert!(message.contains("denied") && !message.contains("os error"), "{message}");
        assert_eq!(tree(&app), old_tree());
        assert!(read_journal(&app).is_none());
        assert_eq!(failed_build(&app), None);
    }

    // ── A logout during the first start is not a failed start: tests/terminate.rs, with real signals ──

    #[test]
    fn confirming_with_no_update_in_progress_leaves_no_journal_behind() {
        let base = root("confirm-none");
        confirm(&base);
        assert!(!base.join(JOURNAL).exists());
        write_journal(&base, &json!({"platform": "linux", "state": "trial", "started": true})).unwrap();
        confirm(&base);
        assert!(read_journal(&base).is_none());
    }

    #[test]
    fn the_guard_sees_a_running_copy_through_the_same_address_the_app_binds() {
        use crate::single_instance::{acquire, Acquired, Address};
        // A dev profile's address is its own, so this doesn't meet a real Telescope running here
        let folder = root("guard-address");
        std::env::set_var(telescope_core::config::DEV_PROFILE_ENV, &folder);
        assert!(!another_copy_running(false));
        let Acquired::Lock(lock) = acquire(&Address::current(), Duration::ZERO) else { panic!("no lock") };
        assert!(another_copy_running(false));
        drop(lock);
        assert!(!another_copy_running(false));
        std::env::remove_var(telescope_core::config::DEV_PROFILE_ENV);
        std::fs::remove_dir_all(&folder).unwrap();
        // Another user's copy doesn't count
        #[cfg(target_os = "linux")]
        {
            use crate::single_instance::instance_name;
            let (mine, theirs) = (Address::Abstract(instance_name(4242425, false)), Address::Abstract(instance_name(4242426, false)));
            let Acquired::Lock(lock) = acquire(&mine, Duration::ZERO) else { panic!("no lock") };
            assert!(copy_running_at(&mine, None));
            assert!(!copy_running_at(&theirs, None));
            drop(lock);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn right_after_an_update_a_copy_from_before_the_per_user_lock_counts() {
        use crate::single_instance::Address;
        let address = Address::Abstract(format!("telescope-guard-legacy-{}", std::process::id()));
        let holder = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = holder.local_addr().unwrap().port();
        assert!(!copy_running_at(&address, None), "only right after an update does the old port count");
        assert!(copy_running_at(&address, Some(port)));
        drop(holder);
        assert!(!copy_running_at(&address, Some(port)));
    }

    // The new copy has to outlive this one and its terminal, whose Ctrl+C goes to the group in front
    #[cfg(target_os = "linux")]
    #[test]
    fn launching_starts_a_group_of_its_own() {
        let base = root("group");
        let out = base.join("stat");
        let script = format!("cat /proc/self/stat > '{0}.tmp' && mv '{0}.tmp' '{0}'", out.display());
        launch(&["/bin/sh".to_string(), "-c".to_string(), script]).unwrap();
        let waited = Instant::now();
        while !out.exists() {
            assert!(waited.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(10));
        }
        // After the name: state, parent, group
        let group = |stat: &str| stat.rsplit(')').next().unwrap().split_whitespace().nth(2).unwrap().to_string();
        assert_ne!(group(&read(&out)), group(&std::fs::read_to_string("/proc/self/stat").unwrap()));
    }

    // libsrt's fork handler waits for its own locks in the child, for ever while a stream holds one, and launch() would wait with it
    #[cfg(target_os = "linux")]
    #[test]
    fn launching_runs_no_fork_handlers() {
        use std::sync::atomic::{AtomicI32, Ordering};
        static TELL: AtomicI32 = AtomicI32::new(-1);
        extern "C" fn forked() {
            // SAFETY: write is allowed after a fork, and the byte outlives the call
            unsafe { libc::write(TELL.load(Ordering::SeqCst), [1u8].as_ptr().cast(), 1) };
        }
        let mut ends = [0; 2];
        // SAFETY: pipe2 fills in the two numbers `ends` has room for, and `forked` is there as long as the program
        unsafe {
            assert_eq!(libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK), 0);
            TELL.store(ends[1], Ordering::SeqCst);
            assert_eq!(libc::pthread_atfork(None, None, Some(forked)), 0);
        }
        launch(&["/bin/true".to_string()]).unwrap();
        let mut said = [0u8; 1];
        // SAFETY: `said` has room for the one byte
        let read = unsafe { libc::read(ends[0], said.as_mut_ptr().cast(), 1) };
        assert_eq!(read, -1, "a handler ran in the child");
    }

    #[test]
    fn the_relaunch_runs_start_sh_where_there_is_one() {
        let base = root("relaunch");
        if cfg!(windows) {
            assert_eq!(relaunch_command(&base, true), vec![base.join(EXE_NAME).to_string_lossy().to_string(), "--after-update".into()]);
        } else {
            write(&base.join("start.sh"), "#!/bin/sh");
            assert_eq!(relaunch_command(&base, false), vec![base.join("start.sh").to_string_lossy().to_string()]);
        }
    }
}

/// The launcher scripts in a folder, run for real.
#[cfg(all(test, unix))]
mod launcher_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use telescope_core::testing::scratch_dir;

    const STUB: &str = include_str!("../../../tools/main_stub.py");
    const START_SH: &str = include_str!("../../../tools/start.sh");
    const UPDATE_GUARD_PY: &[u8] = include_bytes!("../../../fixtures/python-4.4.2/update_guard.py");
    /// The Python app's launcher: runs main.py, and gives up after a few rounds so a loop ends the test instead of hanging it.
    const OLD_START: &str = "#!/usr/bin/env bash\ncd \"$(dirname \"$0\")\"\nn=$(cat count 2>/dev/null || echo 0)\necho $((n+1)) > count\n\
[ \"$n\" -lt 5 ] || { echo LOOPED; exit 7; }\nexec python3 main.py \"$@\"\n";

    fn python() -> bool {
        Command::new("python3").arg("-c").arg("").status().is_ok_and(|s| s.success())
    }

    fn executable(path: &Path, text: &str) {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn run(dir: &Path, path: Option<String>) -> (i32, String) {
        let mut cmd = Command::new(dir.join("start.sh"));
        cmd.current_dir(dir).env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        let out = cmd.output().unwrap();
        (out.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }

    /// A folder where the Python app's updater has put this package's main.py and not yet its start.sh.
    fn cut_short(label: &str, journal: bool) -> PathBuf {
        let dir = scratch_dir(label);
        std::fs::write(dir.join("main.py"), STUB).unwrap();
        std::fs::write(dir.join("update_guard.py"), UPDATE_GUARD_PY).unwrap();
        executable(&dir.join("start.sh"), OLD_START);
        if journal {
            std::fs::create_dir(dir.join(STAGING_DIR)).unwrap();
            std::fs::write(dir.join(STAGING_DIR).join("start.sh"), "#!/usr/bin/env bash\necho telescope-rs started\n").unwrap();
            write_journal(&dir, &json!({"state": "swapping", "platform": "linux", "to_build": 5000, "entries": ["start.sh"], "added": []})).unwrap();
        }
        dir
    }

    // The Python app had no macOS build to upgrade from, and its guard's abstract socket doesn't exist there
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stub_run_by_the_old_launcher_finishes_the_cut_short_update_instead_of_looping() {
        if !python() {
            return eprintln!("skipped: no python3");
        }
        // The Python updater rightly leaves the swap to a running Telescope, and the lock is per user, not per test
        if another_copy_running(false) {
            return eprintln!("skipped: a real Telescope holds this user's lock");
        }
        let dir = cut_short("stub-finishes", true);
        let (code, out) = run(&dir, None);
        assert!(code == 0 && out.contains("telescope-rs started") && !out.contains("LOOPED"), "{code} {out}");
        assert_eq!(read_journal(&dir).unwrap()["state"], "trial");
    }

    #[test]
    fn a_stub_that_cant_finish_anything_says_so_instead_of_looping() {
        if !python() {
            return eprintln!("skipped: no python3");
        }
        let dir = cut_short("stub-stuck", false);
        let (code, out) = run(&dir, None);
        assert!(code != 0 && out.contains("cut short") && !out.contains("LOOPED"), "{code} {out}");
        assert_eq!(std::fs::read_to_string(dir.join("count")).unwrap().trim(), "1");
    }

    const PROGRAM: &str = "#!/usr/bin/env bash\necho \"telescope-rs started $(cat lib/marker)\"\n";

    /// A packaged install: start.sh, a program that says it started, and a lib folder the program can't run without.
    fn packaged(dir: &Path, version: &str) -> PathBuf {
        let app = dir.join("app");
        std::fs::create_dir_all(app.join("lib")).unwrap();
        executable(&app.join("start.sh"), START_SH);
        executable(&app.join("telescope-rs"), PROGRAM);
        std::fs::create_dir_all(app.join("lib/fallback")).unwrap();
        std::fs::write(app.join("lib/marker"), version).unwrap();
        app
    }

    /// A PATH whose ldd reports a missing library whenever lib/marker is gone, as the real one does for a program that needs lib/.
    fn needs_lib(dir: &Path) -> String {
        let tools = dir.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        executable(&tools.join("ldd"), "#!/usr/bin/env bash\n[ -f lib/marker ] || echo 'libva.so.2 => not found'\n");
        format!("{}:{}", tools.display(), std::env::var("PATH").unwrap_or_default())
    }

    #[test]
    fn a_launch_after_an_install_cut_short_anywhere_ends_with_a_working_app() {
        use crate::updates::archives::tarball;
        use crate::updates::install_linux;
        use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
        let base = scratch_dir("launch-cut");
        let archive = |dir: &Path| tarball(&dir.join("u.tar.gz"), &[("start.sh", START_SH.as_bytes()), ("telescope-rs", PROGRAM.as_bytes()), ("lib/marker", b"131")]);
        let mut total = 0;
        let counted = packaged(&base.join("count"), "130");
        install_linux(&archive(&base.join("count")), &counted, 131, &mut |s: &Path, d: &Path| {
            total += 1;
            rename(s, d)
        }).unwrap();
        assert!(total >= 5, "{total}");
        for k in 1..=total {
            let dir = base.join(format!("k{k}"));
            let app = packaged(&dir, "130");
            let mut seen = 0;
            let _ = catch_unwind(AssertUnwindSafe(|| install_linux(&archive(&dir), &app, 131, &mut |s: &Path, d: &Path| {
                seen += 1;
                if seen == k {
                    resume_unwind(Box::new("killed"));
                }
                rename(s, d)
            })));
            let (code, out) = run(&app, Some(needs_lib(&dir)));
            assert!(code == 0 && out.contains("telescope-rs started 13"), "k={k} {code} {out}");
        }
    }

    #[test]
    fn a_roll_back_cut_short_between_removing_and_restoring_lib_is_finished_by_the_launcher() {
        let dir = scratch_dir("launch-rolling-back");
        let app = packaged(&dir, "131");
        std::fs::create_dir_all(app.join(PREVIOUS_DIR)).unwrap();
        std::fs::rename(app.join("lib"), app.join(PREVIOUS_DIR).join("lib")).unwrap();
        std::fs::write(app.join(PREVIOUS_DIR).join("lib/marker"), "130").unwrap();
        write_journal(&app, &json!({"state": "rolling_back", "to_build": 131, "entries": ["lib"], "added": []})).unwrap();
        let (code, out) = run(&app, Some(needs_lib(&dir)));
        assert!(code == 0 && out.contains("telescope-rs started 130"), "{code} {out}");
        assert!(!app.join(JOURNAL).exists());
    }

    #[test]
    fn a_launcher_that_cant_restore_an_entry_keeps_the_backup_and_the_journal() {
        let dir = scratch_dir("start-sh-restore-fails");
        let app = dir.join("app");
        std::fs::create_dir_all(app.join(PREVIOUS_DIR)).unwrap();
        executable(&app.join("start.sh"), START_SH);
        executable(&app.join("telescope-rs"), "#!/usr/bin/env bash\nexit 1\n");
        for name in ["a", "b"] {
            std::fs::write(app.join(name), "new").unwrap();
            std::fs::write(app.join(PREVIOUS_DIR).join(name), "old").unwrap();
        }
        write_journal(&app, &json!({"state": "trial", "started": false, "to_build": 5000, "entries": ["a", "b"], "added": []})).unwrap();
        // A permission error on one entry
        let tools = dir.join("tools");
        std::fs::create_dir(&tools).unwrap();
        executable(&tools.join("mv"), "#!/usr/bin/env bash\nfor a in \"$@\"; do [ \"$a\" = ./b ] && exit 1; done\nexec /bin/mv \"$@\"\n");
        let (_, out) = run(&app, Some(format!("{}:{}", tools.display(), std::env::var("PATH").unwrap_or_default())));
        assert_eq!(read_journal(&app).unwrap()["state"], "trial", "{out}");
        assert_eq!(std::fs::read_to_string(app.join(PREVIOUS_DIR).join("b")).unwrap(), "old", "{out}");
        assert_eq!(std::fs::read_to_string(app.join("a")).unwrap(), "old", "{out}");
    }

    #[test]
    fn going_back_from_a_launcher_that_cant_run_replaces_start_sh_in_one_step() {
        let dir = scratch_dir("start-sh-rollback");
        std::fs::create_dir(dir.join(PREVIOUS_DIR)).unwrap();
        // The new version can't start, so its launcher puts the old one back
        executable(&dir.join("start.sh"), START_SH);
        executable(&dir.join(PREVIOUS_DIR).join("start.sh"), "#!/usr/bin/env bash\necho old launcher\n");
        executable(&dir.join("telescope-rs"), "#!/usr/bin/env bash\nexit 1\n");
        write_journal(&dir, &json!({"state": "trial", "started": false, "to_build": 5000, "entries": ["start.sh"], "added": []})).unwrap();
        // A power cut after an rm would leave no launcher, so this rm records being asked to remove it
        let tools = dir.join("tools");
        std::fs::create_dir(&tools).unwrap();
        let log = dir.join("removed");
        let spy = format!("#!/usr/bin/env bash\nfor a in \"$@\"; do [ \"$a\" = ./start.sh ] && echo \"$a\" >> {}; done\nexec /bin/rm \"$@\"\n", log.display());
        executable(&tools.join("rm"), &spy);
        let (_, out) = run(&dir, Some(format!("{}:{}", tools.display(), std::env::var("PATH").unwrap_or_default())));
        assert!(out.contains("old launcher"), "{out}");
        assert!(!log.exists(), "start.sh was removed before it was replaced");
    }
}
