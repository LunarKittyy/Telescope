//! The virtual microphone other apps record from.
//!
//! Linux: a source named "Telescope Microphone", right in PipeWire where that plays the sound (telescope_core::audio::MicDevices), else a
//! PulseAudio pipe source fed through a FIFO. It's an input only, so it never shows up as a speaker, and it's gone when the mic is switched off.
//! Windows: VB-Audio Virtual Cable, installed separately (vb_cable.rs); Telescope plays into "CABLE Input" and apps
//! record from "CABLE Output".

use telescope_core::i18n::Fields;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::config::dev_profile;
use telescope_core::i18n::tr;

pub const LINUX_TOOLS: &[&str] = &["pactl"];
pub const VB_CABLE_PLAYBACK: &str = "CABLE Input";
/// What Windows calls that end for the first seconds after VB-Cable's setup, when it already carries sound.
pub const VB_CABLE_PLAYBACK_NEW: &str = "Speakers (VB-Audio Virtual Cable)";
pub const VB_CABLE_RECORD: &str = "CABLE Output";

/// A dev profile gets its own source, so setting it up doesn't unload the real app's.
pub fn source() -> &'static str {
    if dev_profile().is_some() { "telescope_dev_mic" } else { "telescope_mic" }
}

pub fn source_name() -> &'static str {
    if dev_profile().is_some() { "Telescope Microphone (dev)" } else { "Telescope Microphone" }
}

/// Tags of every module an earlier run may have left loaded (the first builds used a null sink plus a remapped source).
fn ours() -> Vec<String> {
    let mut tags = vec![format!("source_name={}", source())];
    if dev_profile().is_none() {
        tags.push("sink_name=telescope_mic_sink".into());
    }
    tags
}

/// Runs a command: (ok, its output or its error).
pub type Run<'a> = &'a dyn Fn(&[String]) -> (bool, String);

/// subprocess.run with a 5 s limit.
pub fn run(cmd: &[String]) -> (bool, String) {
    run_within(cmd, Duration::from_secs(5))
}

/// subprocess.run with a limit.
pub fn run_within(cmd: &[String], limit: Duration) -> (bool, String) {
    run_until(cmd, limit, &|| false)
}

/// Like `run_within`, and also gives up as soon as `stop` says so.
fn run_until(cmd: &[String], limit: Duration, stop: &dyn Fn() -> bool) -> (bool, String) {
    let Some((exe, args)) = cmd.split_first() else { return (false, String::new()) };
    let mut command = std::process::Command::new(exe);
    command.args(args).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    // Its own process group, so what it started can be stopped with it
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return (false, e.to_string()),
    };
    // Drained while it runs: output past the pipe's size would otherwise block the child until the limit
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let until = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until && !stop() => std::thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                stop_group(&mut child);
                let _ = child.wait();
                return (false, format!("Command '{}' timed out after {} seconds", cmd.join(" "), limit.as_secs()));
            }
            Err(e) => return (false, e.to_string()),
        }
    };
    // Something it left running can hold the pipes open past its exit: give the readers a moment, then stop it
    let (out, out_done) = stdout.unzip();
    let (err, err_done) = stderr.unzip();
    let finished = [out_done, err_done].into_iter().flatten().map(|done| done.recv_timeout(PIPE_GRACE).is_ok()).collect::<Vec<_>>();
    if finished.contains(&false) {
        stop_group(&mut child);
    }
    let text = |buffer: Option<Arc<Mutex<Vec<u8>>>>| buffer.map(|b| std::mem::take(&mut *b.lock().unwrap())).unwrap_or_default();
    let (out, err) = (text(out), text(err));
    let ok = status.success();
    (ok, String::from_utf8_lossy(if ok { &out } else { &err }).trim().to_string())
}

/// How long the readers get to reach the end of a pipe after the command is gone.
const PIPE_GRACE: Duration = Duration::from_millis(500);

/// Stops the command and everything it started in its group, which also closes the pipes they held.
fn stop_group(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        // The child's number stays taken while anything is in its group, though an emptied group's could be reused in the grace wait
        // SAFETY: kill takes two numbers
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
    }
    let _ = child.kill();
}

/// Reads a pipe on a thread into a buffer that can be taken at any time; the receiver hears when the pipe ended.
fn drain(mut pipe: impl std::io::Read + Send + 'static) -> (Arc<Mutex<Vec<u8>>>, std::sync::mpsc::Receiver<()>) {
    let (buffer, (send, done)) = (Arc::new(Mutex::new(Vec::new())), std::sync::mpsc::channel());
    let kept = buffer.clone();
    std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        while let Ok(n @ 1..) = pipe.read(&mut chunk) {
            kept.lock().unwrap().extend_from_slice(&chunk[..n]);
        }
        let _ = send.send(());
    });
    (buffer, done)
}

/// shutil.which.
pub fn which(tool: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|p| p.join(tool)).find(|p| p.is_file()))
}

pub fn linux_tools_missing(which: &dyn Fn(&str) -> Option<PathBuf>) -> Vec<String> {
    LINUX_TOOLS.iter().filter(|t| which(t).is_none()).map(|t| t.to_string()).collect()
}

/// XDG_RUNTIME_DIR is private to this user by spec; without it, a folder of our own, never a shared temp folder itself.
pub fn fifo_path() -> std::io::Result<PathBuf> {
    fifo_path_in(std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(PathBuf::from), &std::env::temp_dir())
}

pub fn fifo_path_in(runtime: Option<PathBuf>, temp: &Path) -> std::io::Result<PathBuf> {
    let dir = match runtime {
        Some(d) => d,
        None => private_temp_dir(temp)?,
    };
    Ok(dir.join(format!("{}.fifo", source().replace('_', "-"))))
}

#[cfg(unix)]
fn private_temp_dir(temp: &Path) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    // SAFETY: getuid has no failure mode
    let uid = unsafe { libc::getuid() };
    let path = temp.join(format!("telescope-{uid}"));
    match std::fs::DirBuilder::new().mode(0o700).create(&path) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    // Someone else could have made it first in a shared temp folder: use it only if it's a real folder, ours, and closed
    let st = std::fs::symlink_metadata(&path)?;
    if !st.file_type().is_dir() || st.uid() != uid || st.mode() & 0o077 != 0 {
        return Err(std::io::Error::other(format!(
            "{} isn't a private folder of this user's, so the microphone won't use it", path.display())));
    }
    Ok(path)
}

#[cfg(not(unix))]
fn private_temp_dir(temp: &Path) -> std::io::Result<PathBuf> {
    Ok(temp.to_path_buf())
}

/// The loaded modules (a `pactl list short modules` answer) an earlier run of this profile left behind.
pub fn stale_modules(out: &str) -> Vec<u32> {
    let tags = ours();
    out.lines()
        .filter(|line| tags.iter().any(|t| line.contains(t.as_str())))
        .filter_map(|line| line.split('\t').next().and_then(|id| id.parse().ok()))
        .collect()
}

/// Whether every one of these modules is still loaded as one of ours (a restarted sound server forgets them, and may
/// number others the same).
pub fn modules_loaded(ids: &[u32], run: Run) -> bool {
    let (ok, out) = run(&strings(&["pactl", "list", "short", "modules"]));
    if !ok {
        return false;
    }
    let ours = stale_modules(&out);
    ids.iter().all(|id| ours.contains(id))
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| s.to_string()).collect()
}

/// Whether PipeWire is what answers as this computer's sound server.
pub fn on_pipewire(run: Run) -> bool {
    let (ok, out) = run(&strings(&["pactl", "info"]));
    ok && out.contains("PipeWire")
}

/// Unloads a source a crashed run left behind. Quiet when there is no sound server or no pactl.
pub fn remove_stale_source(run: Run) {
    let (ok, out) = run(&strings(&["pactl", "list", "short", "modules"]));
    if ok {
        linux_teardown(&stale_modules(&out), run);
    }
}

/// Creates the source. Anything a crashed run left behind is unloaded first, so the FIFO is always the one this run
/// writes to. (module ids to unload later, error text or "").
pub fn linux_setup(run: Run, fifo: Option<PathBuf>) -> (Vec<u32>, String) {
    linux_setup_at(run, || fifo.map(Ok).unwrap_or_else(fifo_path))
}

/// Whether a start-up cleanup of an earlier run's source is still going, so creating the source waits for it.
static CLEANING: (std::sync::Mutex<bool>, std::sync::Condvar) = (std::sync::Mutex::new(false), std::sync::Condvar::new());

/// Unloads a source a crashed run left behind on a worker thread, so the window needn't wait for pactl. Creating the
/// source waits for it, so the cleanup can't remove the new one.
pub fn remove_stale_source_in_background(run: impl Fn(&[String]) -> (bool, String) + Send + 'static) {
    *CLEANING.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    std::thread::spawn(move || {
        remove_stale_source(&run);
        *CLEANING.0.lock().unwrap_or_else(|e| e.into_inner()) = false;
        CLEANING.1.notify_all();
    });
}

fn wait_for_cleanup() {
    let mut busy = CLEANING.0.lock().unwrap_or_else(|e| e.into_inner());
    let until = Instant::now() + Duration::from_secs(10);
    while *busy {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        busy = CLEANING.1.wait_timeout(busy, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}

fn linux_setup_at(run: Run, fifo: impl FnOnce() -> std::io::Result<PathBuf>) -> (Vec<u32>, String) {
    wait_for_cleanup();
    let (ok, out) = run(&strings(&["pactl", "list", "short", "modules"]));
    if !ok {
        return (Vec::new(), tr("The sound server didn't answer (pactl list failed)."));
    }
    linux_teardown(&stale_modules(&out), run);
    let fifo = match fifo() {
        Ok(f) => f,
        Err(e) => return (Vec::new(), tr("Couldn't create the virtual microphone: {error}").field("error", e.to_string())),
    };
    let _ = std::fs::remove_file(&fifo);
    let base = vec![
        "pactl".to_string(), "load-module".into(), "module-pipe-source".into(), format!("source_name={}", source()),
        format!("file={}", fifo.display()), "format=s16le".into(), "rate=48000".into(), "channels=1".into(),
    ];
    // The inner quotes keep the space; PulseAudio rejects the other quoting styles. If a sound server rejects this one
    // too, a mic listed as "telescope_mic" beats no mic.
    let mut last = String::new();
    for extra in [vec![format!("source_properties=\"device.description='{}'\"", source_name())], vec![]] {
        let mut cmd = base.clone();
        cmd.extend(extra);
        let (ok, out) = run(&cmd);
        if let Ok(id) = out.trim().parse::<u32>() {
            if ok && out.trim().chars().all(|c| c.is_ascii_digit()) {
                return (vec![id], String::new());
            }
        }
        last = out;
    }
    let error = if last.is_empty() { "pactl failed".to_string() } else { last };
    (Vec::new(), tr("Couldn't create the virtual microphone: {error}").field("error", &error))
}

pub fn linux_teardown(module_ids: &[u32], run: Run) {
    for id in module_ids.iter().rev() {
        run(&["pactl".to_string(), "unload-module".into(), id.to_string()]);
    }
}

/// Index of VB-Cable's playback end among (name, output channels), or None.
pub fn find_vb_cable(devices: &[(String, u32)]) -> Option<usize> {
    let named = |wanted: &str| devices.iter().position(|(name, outs)| name.to_lowercase().contains(&wanted.to_lowercase()) && *outs > 0);
    named(VB_CABLE_PLAYBACK).or_else(|| named(VB_CABLE_PLAYBACK_NEW))
}

/// VB-Cable's playback end out of one snapshot of the outputs (name, channels, handle), never another output.
pub fn pick_vb_cable<T>(devices: Vec<(String, u32, T)>) -> Option<T> {
    let names: Vec<(String, u32)> = devices.iter().map(|(n, c, _)| (n.clone(), *c)).collect();
    let index = find_vb_cable(&names)?;
    devices.into_iter().nth(index).map(|d| d.2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Pactl {
        modules: String,
        fail: bool,
        calls: RefCell<Vec<Vec<String>>>,
        next_id: RefCell<u32>,
    }

    impl Pactl {
        fn new(modules: &str, fail: bool) -> Pactl {
            Pactl { modules: modules.into(), fail, calls: RefCell::new(Vec::new()), next_id: RefCell::new(40) }
        }
        fn run(&self, cmd: &[String]) -> (bool, String) {
            self.calls.borrow_mut().push(cmd.to_vec());
            if cmd[1..3] == ["list", "short"] {
                return (true, self.modules.clone());
            }
            if cmd[1] == "load-module" {
                if self.fail {
                    return (false, "Module initialization failed".into());
                }
                *self.next_id.borrow_mut() += 1;
                return (true, self.next_id.borrow().to_string());
            }
            (true, String::new())
        }
        fn called(&self, cmd: &[&str]) -> bool {
            self.calls.borrow().iter().any(|c| c == &strings(cmd))
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("telescope-vmic-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    #[test]
    fn a_command_with_a_lot_of_output_isnt_held_up_by_it() {
        let started = Instant::now();
        let (ok, out) = run_within(&strings(&["sh", "-c", "head -c 1000000 /dev/zero | tr '\\0' x"]), Duration::from_secs(5));
        assert!(ok && out.len() == 1_000_000, "{ok} {}", out.len());
        assert!(started.elapsed() < Duration::from_secs(3));
        let (ok, err) = run_within(&strings(&["sh", "-c", "head -c 500000 /dev/zero | tr '\\0' e >&2; exit 3"]), Duration::from_secs(5));
        assert!(!ok && err.len() == 500_000);
    }

    #[cfg(unix)]
    fn gone(pid: &str) -> bool {
        // a stopped process may stay a zombie until whatever adopted it looks
        std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |s| s.rsplit(") ").next().is_some_and(|rest| rest.starts_with('Z')))
    }

    #[cfg(unix)]
    #[test]
    fn a_timeout_stops_what_the_command_started_and_frees_its_readers() {
        let dir = scratch("timeout");
        let file = dir.join("pid");
        let script = format!("sleep 30 & echo $! > {}; wait", file.display());
        // Time out only once the script has recorded its grandchild, however slowly a busy machine gets there
        let recorded = || std::fs::read_to_string(&file).is_ok_and(|s| s.ends_with('\n'));
        let started = Instant::now();
        let (ok, text) = run_until(&strings(&["sh", "-c", &script]), Duration::from_secs(60), &recorded);
        assert!(!ok && text.contains("timed out"), "{text}");
        assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
        let pid = std::fs::read_to_string(&file).unwrap().trim().to_string();
        let mut waited = 0;
        while !gone(&pid) && waited < 500 {
            std::thread::sleep(Duration::from_millis(20));
            waited += 1;
        }
        assert!(gone(&pid), "the grandchild {pid} is still running");
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_leaves_something_holding_its_output_still_returns() {
        let started = Instant::now();
        let (ok, out) = run_within(&strings(&["sh", "-c", "echo done; sleep 30 & exit 0"]), Duration::from_secs(5));
        assert!(ok && out == "done", "{ok} {out}");
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    }

    #[test]
    fn creating_the_source_waits_for_the_start_up_cleanup() {
        let order = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let o = order.clone();
        remove_stale_source_in_background(move |cmd: &[String]| {
            if cmd[1] == "list" {
                std::thread::sleep(Duration::from_millis(300));
                o.lock().unwrap().push("cleanup");
            }
            (true, String::new())
        });
        let p = Pactl::new("", false);
        let fifo = scratch("wait").join("mic.fifo");
        linux_setup(&|c| { if c[1] == "load-module" { order.lock().unwrap().push("setup"); } p.run(c) }, Some(fifo));
        assert_eq!(*order.lock().unwrap(), vec!["cleanup", "setup"]);
    }

    #[test]
    fn linux_setup_creates_an_input_only_source() {
        let p = Pactl::new("", false);
        let fifo = scratch("setup").join("mic.fifo");
        let (ids, err) = linux_setup(&|c| p.run(c), Some(fifo.clone()));
        assert!(err.is_empty() && ids == vec![41]);
        let load = p.calls.borrow()[1].clone();
        assert_eq!(load[2], "module-pipe-source");
        assert!(load.contains(&"source_name=telescope_mic".into()) && load.contains(&format!("file={}", fifo.display())));
        for arg in ["format=s16le", "rate=48000", "channels=1"] {
            assert!(load.contains(&arg.to_string()));
        }
        assert!(load.contains(&"source_properties=\"device.description='Telescope Microphone'\"".to_string()));
        assert!(!load.iter().any(|a| a.contains("sink"))); // nothing that shows up as a speaker
        linux_teardown(&ids, &|c| p.run(c));
        assert_eq!(p.calls.borrow().last().unwrap(), &strings(&["pactl", "unload-module", "41"]));
    }

    #[test]
    fn linux_setup_clears_what_an_earlier_run_left_loaded() {
        let p = Pactl::new(&["7\tmodule-null-sink\tsink_name=telescope_mic_sink sink_properties=...",
                             "8\tmodule-remap-source\tmaster=telescope_mic_sink.monitor source_name=telescope_mic",
                             "9\tmodule-alsa-card\tdevice_id=0"].join("\n"), false);
        let stale = scratch("stale").join("mic.fifo");
        std::fs::write(&stale, "left over").unwrap();
        let (ids, err) = linux_setup(&|c| p.run(c), Some(stale.clone()));
        assert!(err.is_empty() && ids == vec![41]);
        assert!(p.called(&["pactl", "unload-module", "8"]) && p.called(&["pactl", "unload-module", "7"]));
        assert!(!p.called(&["pactl", "unload-module", "9"]));
        assert!(!stale.exists()); // the module makes a fresh FIFO
    }

    #[test]
    fn linux_setup_reports_a_failed_load() {
        let p = Pactl::new("", true);
        let (ids, err) = linux_setup(&|c| p.run(c), Some(scratch("fail").join("f")));
        assert!(ids.is_empty() && err.contains("Module initialization failed"));
        let loads: Vec<Vec<String>> = p.calls.borrow().iter().filter(|c| c[1] == "load-module").cloned().collect();
        assert!(loads.len() == 2 && !loads[1].iter().any(|a| a.contains("source_properties"))); // retried plain
    }

    #[test]
    fn linux_needs_only_pactl() {
        assert_eq!(linux_tools_missing(&|_| None), vec!["pactl".to_string()]);
        assert!(linux_tools_missing(&|t| Some(PathBuf::from("/usr/bin").join(t))).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn without_a_runtime_dir_the_fifo_goes_in_a_private_folder() {
        use std::os::unix::fs::PermissionsExt;
        let temp = scratch("private");
        let path = fifo_path_in(None, &temp).unwrap();
        let folder = path.parent().unwrap();
        // SAFETY: getuid has no failure mode
        assert_eq!(folder, temp.join(format!("telescope-{}", unsafe { libc::getuid() })));
        assert_eq!(std::fs::metadata(folder).unwrap().permissions().mode() & 0o777, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn a_shared_or_linked_fallback_folder_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let temp = scratch("shared");
        // SAFETY: getuid has no failure mode
        let folder = temp.join(format!("telescope-{}", unsafe { libc::getuid() }));
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(fifo_path_in(None, &temp).is_err());
        std::fs::remove_dir(&folder).unwrap();
        let elsewhere = temp.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::set_permissions(&elsewhere, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &folder).unwrap();
        let err = fifo_path_in(None, &temp).unwrap_err();
        assert!(err.to_string().contains("private folder"));
        let p = Pactl::new("", false);
        let (ids, err) = linux_setup_at(&|c| p.run(c), || fifo_path_in(None, &temp));
        assert!(ids.is_empty() && err.contains("private folder"), "{err}");
    }

    #[test]
    fn a_vanished_cable_never_hands_over_another_output() {
        let with = vec![("Speakers".to_string(), 2, "speakers"), ("CABLE Input (VB-Audio Virtual Cable)".to_string(), 2, "cable")];
        assert_eq!(pick_vb_cable(with), Some("cable"));
        let without = vec![("Speakers".to_string(), 2, "speakers"), ("Headphones".to_string(), 2, "headphones")];
        assert_eq!(pick_vb_cable(without), None);
        assert_eq!(pick_vb_cable(Vec::<(String, u32, ())>::new()), None);
    }

    #[test]
    fn vb_cable_is_found_by_its_playback_end() {
        let devices = vec![("Speakers".to_string(), 2), ("CABLE Output (VB-Audio Virtual Cable)".to_string(), 0),
                           ("CABLE Input (VB-Audio Virtual Cable)".to_string(), 2)];
        assert_eq!(find_vb_cable(&devices), Some(2));
        assert_eq!(find_vb_cable(&devices[..2]), None);
    }

    #[test]
    fn a_cable_windows_hasnt_named_yet_is_found_and_other_speakers_arent() {
        let mut devices = vec![("Speakers (High Definition Audio Device)".to_string(), 2), ("CABLE In 16 Ch (VB-Audio Virtual Cable)".to_string(), 16)];
        assert_eq!(find_vb_cable(&devices), None);
        devices.push(("Speakers (VB-Audio Virtual Cable)".to_string(), 2));
        assert_eq!(find_vb_cable(&devices), Some(2));
        devices.push(("CABLE Input (VB-Audio Virtual Cable)".to_string(), 2));
        assert_eq!(find_vb_cable(&devices), Some(3), "its own name first");
    }

    #[test]
    fn remove_stale_source_unloads_only_ours() {
        let p = Pactl::new(&["8\tmodule-pipe-source\tsource_name=telescope_mic file=/run/user/1000/telescope-mic.fifo",
                             "10\tmodule-pipe-source\tsource_name=telescope_dev_mic file=/run/user/1000/telescope-dev-mic.fifo",
                             "9\tmodule-alsa-card\tdevice_id=0"].join("\n"), false);
        remove_stale_source(&|c| p.run(c));
        assert!(p.called(&["pactl", "unload-module", "8"]));
        assert!(!p.calls.borrow().iter().any(|c| c[1] == "load-module"));
        assert!(!p.called(&["pactl", "unload-module", "9"]));
        assert!(!p.called(&["pactl", "unload-module", "10"])); // a running dev profile's source stays
    }

    #[test]
    fn remove_stale_source_is_quiet_without_a_sound_server() {
        let calls = RefCell::new(Vec::new());
        remove_stale_source(&|c| {
            calls.borrow_mut().push(c.to_vec());
            (false, "No such file or directory".into())
        });
        assert_eq!(calls.into_inner(), vec![strings(&["pactl", "list", "short", "modules"])]);
    }
}
