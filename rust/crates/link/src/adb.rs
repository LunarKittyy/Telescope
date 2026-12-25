//! The adb commands the desktop needs: finding adb, devices, forwards, the reverse to the
//! pairing server, the pairing broadcast, installing the phone app, and on Windows adb's server as this app's child.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use telescope_core::adb::{parse_devices, Device, Limits, Ran};
use telescope_core::forwards;
use telescope_core::i18n::tr;

pub const PAIR_BROADCAST_ACTION: &str = "com.telescope.action.PAIR";
/// The dev phone app a dev profile pairs with (dev_profile.PHONE_PACKAGE).
pub const DEV_PHONE_PACKAGE: &str = "com.telescope.dev";
pub const ADB_PORT: u16 = 5037;
/// False in test builds, so no test reaches a plugged-in phone by accident.
pub const REAL_DEVICES: bool = !cfg!(any(test, feature = "stand-in-devices"));
const RUN_TIMEOUT: Duration = Duration::from_secs(10);

/// What a command came back with: (exit code, stdout, stderr); -1 couldn't run, -2 timed out.
pub type Outcome = (i32, String, String);
/// The third argument is what goes to the command's stdin (none: stdin is closed).
pub type Runner = Box<dyn Fn(&[String], Duration, Option<&[u8]>) -> Outcome + Send + Sync>;

/// The package the pairing broadcast goes to: the dev app in a dev profile.
pub fn pair_broadcast_package() -> &'static str {
    if telescope_core::config::dev_profile().is_some() { DEV_PHONE_PACKAGE } else { "com.telescope" }
}

/// The folder this app's own files sit in.
fn app_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

/// Where an adb shipped next to the app would be.
pub fn platform_tools_dir() -> PathBuf {
    app_dir().join("platform-tools")
}

/// Windows and macOS: the adb Telescope downloaded for this user (adb_download.downloaded_dir()).
pub fn downloaded_dir() -> PathBuf {
    if cfg!(target_os = "macos") {
        return mac_downloaded_dir(std::env::home_dir());
    }
    downloaded_dir_in(std::env::var_os("LOCALAPPDATA"), std::env::home_dir())
}

fn mac_downloaded_dir(home: Option<PathBuf>) -> PathBuf {
    home.unwrap_or_default().join("Library").join("Application Support").join("Telescope").join("platform-tools")
}

fn downloaded_dir_in(local_app_data: Option<std::ffi::OsString>, home: Option<PathBuf>) -> PathBuf {
    let base = local_app_data.filter(|v| !v.is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home.unwrap_or_default().join("AppData").join("Local"));
    base.join("Telescope").join("platform-tools")
}

/// The phone app next to the app, or in a dev profile the dev build from the source tree.
pub fn bundled_apk_path() -> Option<PathBuf> {
    if telescope_core::config::dev_profile().is_some() {
        // Found at run time: a path built in here would stop checkouts from sharing built crates
        let starts = [std::env::current_exe().ok(), std::env::current_dir().ok()];
        return starts.iter().flatten().flat_map(|start| start.ancestors()).map(|f| f.join("android/app/build/outputs/apk/dev/app-dev.apk")).find(|p| p.exists());
    }
    let path = app_dir().join("Telescope.apk");
    path.exists().then_some(path)
}

/// Where a program is looked for: PATH, and on a Mac where Homebrew and Android Studio put adb, since an app opened from the Finder
/// doesn't get the PATH a terminal has.
fn search_dirs(path: Option<std::ffi::OsString>, mac: bool, home: Option<PathBuf>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = path.iter().flat_map(std::env::split_paths).collect();
    if mac {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        dirs.extend(home.map(|h| h.join("Library").join("Android").join("sdk").join("platform-tools")));
    }
    dirs
}

fn which(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    search_dirs(std::env::var_os("PATH"), cfg!(target_os = "macos"), std::env::home_dir()).into_iter().map(|dir| dir.join(&exe)).find(|p| p.is_file())
}

/// adb from the app's folder, then the one downloaded for this user (Windows), then whatever is on PATH.
/// TELESCOPE_ADB names one outright, and is the only way a test build gets one.
pub fn adb_exe_in(tools: &Path, downloaded: Option<&Path>, path_lookup: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    let local = tools.join(if cfg!(windows) { "adb.exe" } else { "adb" });
    if local.exists() {
        return Some(local);
    }
    if let Some(dl) = downloaded.into_iter().flat_map(|d| [d.join("adb.exe"), d.join("adb")]).find(|p| p.is_file()) {
        return Some(dl);
    }
    path_lookup("adb")
}

pub fn adb_exe() -> Option<PathBuf> {
    if let Some(named) = std::env::var_os("TELESCOPE_ADB").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(named));
    }
    if !REAL_DEVICES {
        return None;
    }
    let downloaded = cfg!(any(windows, target_os = "macos")).then(downloaded_dir);
    adb_exe_in(&platform_tools_dir(), downloaded.as_deref(), which)
}

/// Runs a command, never failing: a program that's missing, can't run or hangs comes back as a failed outcome.
pub fn run(cmd: &[String], timeout: Duration, input: Option<&[u8]>) -> Outcome {
    if let (None, Some(long), true) = (input, plain_devices(cmd), server_socket_allowed()) {
        ensure_adb_server();
        if let Some(list) = server_port().and_then(|port| devices_from_server(port, timeout.min(Duration::from_secs(5)), long)) {
            return (0, list, String::new());
        }
    }
    server_first(cmd, &ensure_adb_server, &|cmd| execute(cmd, timeout, input))
}

/// Some(long) for `adb devices` (long: with -l) and nothing else.
fn plain_devices(cmd: &[String]) -> Option<bool> {
    let (program, args) = cmd.split_first()?;
    if !Path::new(program).file_stem().is_some_and(|s| s.eq_ignore_ascii_case("adb")) {
        return None;
    }
    match args {
        [sub] if sub == "devices" => Some(false),
        [sub, flag] if sub == "devices" && flag == "-l" => Some(true),
        _ => None,
    }
}

/// The local port adb's server listens on, read the way adb reads its environment (ADB_SERVER_SOCKET, else
/// ANDROID_ADB_SERVER_PORT, else 5037). None when adb would talk to a server this machine's loopback doesn't hold.
fn server_port() -> Option<u16> {
    let var = |name| std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    server_port_of(var("ADB_SERVER_SOCKET").as_deref(), var("ANDROID_ADB_SERVER_ADDRESS").as_deref(), var("ANDROID_ADB_SERVER_PORT").as_deref())
}

fn server_port_of(socket: Option<&str>, address: Option<&str>, port: Option<&str>) -> Option<u16> {
    let loopback = |host: &str| matches!(host, "127.0.0.1" | "localhost");
    if let Some(spec) = socket {
        // "tcp:5037", "tcp:host:5037"; a unix or vsock spec is a server this socket can't reach
        let rest = spec.strip_prefix("tcp:")?;
        return match rest.rsplit_once(':') {
            Some((host, port)) => loopback(host).then(|| port.parse().ok()).flatten(),
            None => rest.parse().ok(),
        };
    }
    if address.is_some_and(|host| !loopback(host)) {
        return None;
    }
    Some(port.and_then(|v| v.parse().ok()).unwrap_or(ADB_PORT))
}

/// A test rig that points TELESCOPE_ADB at a stand-in adb must not be answered by a real server on this machine.
fn server_socket_allowed() -> bool {
    std::env::var_os("TELESCOPE_ADB").is_none_or(|v| v.is_empty()) || std::env::var_os("ANDROID_ADB_SERVER_PORT").is_some()
}

/// `adb devices` (long: with -l) asked of the running server over its socket, which saves starting a process. None when
/// no server answers (the caller then runs adb, which starts one).
pub fn devices_from_server(port: u16, timeout: Duration, long: bool) -> Option<String> {
    use std::io::{Read, Write};
    let mut socket = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).ok()?;
    socket.set_read_timeout(Some(timeout)).ok()?;
    socket.set_write_timeout(Some(timeout)).ok()?;
    let request = if long { "host:devices-l" } else { "host:devices" };
    socket.write_all(format!("{:04x}{request}", request.len()).as_bytes()).ok()?;
    let mut status = [0u8; 4];
    socket.read_exact(&mut status).ok()?;
    if &status != b"OKAY" {
        return None;
    }
    let mut len = [0u8; 4];
    socket.read_exact(&mut len).ok()?;
    let len = usize::from_str_radix(std::str::from_utf8(&len).ok()?, 16).ok()?;
    let mut body = vec![0u8; len];
    socket.read_exact(&mut body).ok()?;
    Some(format!("List of devices attached\n{}\n", String::from_utf8(body).ok()?))
}

/// Anything run through adb goes after a check that its server is up.
fn server_first(cmd: &[String], ensure_server: &dyn Fn(), execute: &dyn Fn(&[String]) -> Outcome) -> Outcome {
    if cmd.first().is_some_and(|program| Path::new(program).file_stem().is_some_and(|s| s.eq_ignore_ascii_case("adb"))) {
        ensure_server();
    }
    execute(cmd)
}

/// Bytes kept of what adb says. Its longest answers are a few kilobytes.
const MAX_OUTPUT: usize = 1 << 20;
/// Characters of a phone's model name. Real ones are under 40.
const MAX_MODEL: usize = 100;

fn execute(cmd: &[String], timeout: Duration, input: Option<&[u8]>) -> Outcome {
    let Some((program, args)) = cmd.split_first() else { return (-1, String::new(), "nothing to run".into()) };
    // What it says may take any time to arrive once it ended
    let limits = Limits { time: timeout, drain: Duration::MAX, output: MAX_OUTPUT, stop: None };
    match telescope_core::adb::run(telescope_core::adb::command(program, args), input, &limits) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (-1, String::new(), format!("Not found: {program}")),
        Err(e) => (-1, String::new(), e.to_string()),
        Ok(Ran { status: None, .. }) => (-2, String::new(), "Timed out".into()),
        Ok(Ran { status: Some(status), out, err }) => match (String::from_utf8(out), String::from_utf8(err)) {
            (Ok(o), Ok(e)) => (status.code().unwrap_or(-1), o, e),
            _ => (-1, String::new(), "output isn't text".into()),
        },
    }
}

// adb's first command starts a background server that outlives whoever ran it. On Windows a running adb.exe locks its
// folder, so this app starts the server itself as its own child and stops it at quit. A server another program runs
// is left alone and used.
pub const OWN_ADB_SERVER: bool = cfg!(windows);
static ADB_SERVER: Mutex<Option<std::process::Child>> = Mutex::new(None);

pub fn adb_server_running(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok()
}

/// Whether adb's server is up where adb will look (port: server_port()); one on another machine is not ours to start.
fn server_up(port: Option<u16>, probe: &dyn Fn(u16) -> bool) -> bool {
    port.is_none_or(probe)
}

/// Windows: starts adb's server as this app's child unless one is up already.
pub fn ensure_adb_server() {
    ensure_server_with(OWN_ADB_SERVER, &|| server_up(server_port(), &adb_server_running), &|exe| server_command(exe).spawn().ok(), &|child| {
        // A crash then takes the server along too, so its folder isn't left locked
        crate::winjob::kill_with_us(child);
    }, &adb_exe);
}

fn server_command(exe: &Path) -> Command {
    // "nodaemon" keeps the server in this process instead of the detached copy adb forks by default
    let mut command = telescope_core::adb::command(exe, ["nodaemon", "server"]);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    command
}

fn ensure_server_with(own: bool, running: &dyn Fn() -> bool, spawn: &dyn Fn(&Path) -> Option<std::process::Child>, tie: &dyn Fn(&std::process::Child),
                      find: &dyn Fn() -> Option<PathBuf>) {
    if !own {
        return;
    }
    let mut held = ADB_SERVER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(child) = held.as_mut() {
        if matches!(child.try_wait(), Ok(None)) {
            return;
        }
    }
    *held = None;
    let Some(exe) = find() else { return };
    if running() {
        return;
    }
    let Some(mut child) = spawn(&exe) else { return };
    tie(&child);
    // It listens within a second or so; the adb command after this would start its own otherwise
    for _ in 0..30 {
        if running() || !matches!(child.try_wait(), Ok(None)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    *held = Some(child);
}

/// Stops the server this app started (at quit, and before an update replaces platform-tools).
pub fn stop_adb_server() {
    let child = ADB_SERVER.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(mut child) = child {
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// adb behind a runner, so tests can say what it answers.
pub struct Adb {
    pub exe: Option<String>,
    pub runner: Runner,
}

/// The lines of `adb devices -l` that are a phone on a cable (or an emulator). adb on Linux and macOS names each cable's
/// `usb:` port, and a phone without one isn't on a cable. Windows adb names none: there wireless debugging is told by its
/// serial, `host:port` or an mDNS name.
fn on_cable(out: &str, windows: bool) -> Vec<Device> {
    let devices = parse_devices(out);
    let ports_named = !windows || devices.iter().any(|d| d.usb_port);
    devices.into_iter().filter(|d| !d.wireless() && (!ports_named || d.usb_port || d.serial.starts_with("emulator-"))).collect()
}

impl Adb {
    /// The adb found now, run for real.
    pub fn system() -> Adb {
        Adb { exe: adb_exe().map(|p| p.to_string_lossy().into_owned()), runner: Box::new(run) }
    }

    pub fn available(&self) -> bool {
        self.exe.is_some()
    }

    fn command(&self, serial: Option<&str>, args: &[&str]) -> Option<Vec<String>> {
        let mut cmd = vec![self.exe.clone()?];
        if let Some(s) = serial {
            cmd.extend(["-s".to_string(), s.to_string()]);
        }
        cmd.extend(args.iter().map(|a| a.to_string()));
        Some(cmd)
    }

    fn run(&self, serial: Option<&str>, args: &[&str], timeout: Duration) -> Outcome {
        self.run_with_input(serial, args, timeout, None)
    }

    fn run_with_input(&self, serial: Option<&str>, args: &[&str], timeout: Duration, input: Option<&[u8]>) -> Outcome {
        match self.command(serial, args) {
            // No adb: subprocess would have nothing to run, so this is a failed command, not a crash
            None => (-1, String::new(), "adb not found".into()),
            Some(cmd) => (self.runner)(&cmd, timeout, input),
        }
    }

    /// Each phone on a cable (or an emulator) in `adb devices -l`.
    fn cable_devices(&self) -> Vec<Device> {
        let (rc, out, _) = self.run(None, &["devices", "-l"], RUN_TIMEOUT);
        if rc != 0 {
            return Vec::new();
        }
        on_cable(&out, cfg!(windows))
    }

    /// (serial, state) for everything on a cable adb sees: "device" (usable), "unauthorized", "offline", ...
    pub fn device_states(&self) -> Vec<(String, String)> {
        self.cable_devices().into_iter().map(|d| (d.serial, d.state)).collect()
    }

    /// (serial, state, model) for everything on a cable adb sees; model is what `adb devices -l` names it, or "".
    pub fn device_models(&self) -> Vec<(String, String, String)> {
        self.cable_devices().into_iter().map(|d| (d.serial, d.state, d.model)).collect()
    }

    /// The phone's own model name, which `adb devices -l` mangles; "" if adb can't say.
    pub fn model(&self, serial: &str) -> String {
        let (rc, out, _) = self.run(Some(serial), &["shell", "getprop", "ro.product.model"], Duration::from_secs(5));
        if rc == 0 { out.trim().lines().next().unwrap_or_default().chars().take(MAX_MODEL).collect() } else { String::new() }
    }

    /// Serials of devices that accepted USB debugging.
    pub fn devices(&self) -> Vec<String> {
        self.cable_devices().into_iter().filter(Device::ready).map(|d| d.serial).collect()
    }

    /// The same port on both sides; (ok, what happened).
    pub fn forward(&self, port: u16, serial: Option<&str>) -> (bool, String) {
        let (rc, _, err) = self.run(serial, &["forward", &format!("tcp:{port}"), &format!("tcp:{port}")], RUN_TIMEOUT);
        if rc == 0 { (true, format!("Port {port} forwarded")) } else { (false, err) }
    }

    /// A free local port (adb picks it) forwarded to the phone's remote port.
    pub fn forward_auto(&self, remote_port: u16, serial: Option<&str>) -> Option<u16> {
        let (rc, out, _) = self.run(serial, &["forward", "tcp:0", &format!("tcp:{remote_port}")], RUN_TIMEOUT);
        if rc != 0 {
            return None;
        }
        let local = out.trim().lines().last()?.trim().parse().ok()?;
        if let Some(serial) = serial {
            forwards::made(serial, false, &format!("tcp:{local}"), &format!("tcp:{remote_port}"));
        }
        Some(local)
    }

    pub fn unforward(&self, port: u16, serial: Option<&str>) {
        let (rc, _, _) = self.run(serial, &["forward", "--remove", &format!("tcp:{port}")], RUN_TIMEOUT);
        if let (0, Some(serial)) = (rc, serial) {
            forwards::gone(serial, false, &format!("tcp:{port}"));
        }
    }

    /// The phone's own localhost:port tunnelled to this machine's, so a USB-only phone reaches the pairing server.
    pub fn reverse(&self, port: u16, serial: Option<&str>) -> (bool, String) {
        let (rc, _, err) = self.run(serial, &["reverse", &format!("tcp:{port}"), &format!("tcp:{port}")], RUN_TIMEOUT);
        if let (0, Some(serial)) = (rc, serial) {
            forwards::made(serial, true, &format!("tcp:{port}"), &format!("tcp:{port}"));
        }
        if rc == 0 { (true, format!("Port {port} reversed")) } else { (false, err) }
    }

    pub fn unreverse(&self, port: u16, serial: Option<&str>) {
        let (rc, _, _) = self.run(serial, &["reverse", "--remove", &format!("tcp:{port}")], RUN_TIMEOUT);
        if let (0, Some(serial)) = (rc, serial) {
            forwards::gone(serial, true, &format!("tcp:{port}"));
        }
    }

    /// Runs adb with these words for the record of forwards. Its output, or None when it failed.
    pub fn ask(words: &[&str]) -> Option<String> {
        let (rc, out, _) = Adb::system().run(None, words, RUN_TIMEOUT);
        (rc == 0).then_some(out)
    }

    /// Pushes the base64 pairing offer to the Telescope app only; whether adb managed, not whether the phone got it.
    /// The offer holds the phone's token, so it goes to the phone's shell on stdin, not in adb's arguments, which any
    /// user on this machine can read.
    pub fn broadcast_pair(&self, payload_b64: &str, serial: Option<&str>, package: &str) -> (bool, String) {
        let line = format!("am broadcast -a {PAIR_BROADCAST_ACTION} -p '{package}' --es payload '{payload_b64}'\n");
        let (rc, _, err) = self.run_with_input(serial, &["shell"], RUN_TIMEOUT, Some(line.as_bytes()));
        if rc == 0 { (true, "Broadcast sent".into()) } else { (false, err) }
    }

    /// `adb install -r` onto one phone; the error is what to tell the user.
    pub fn install(&self, serial: &str, apk: &str, timeout: Duration) -> Result<(), String> {
        let (rc, out, err) = self.run(Some(serial), &["install", "-r", apk], timeout);
        let output = format!("{out}{err}").trim().to_string();
        if rc == 0 && output.contains("Success") {
            return Ok(());
        }
        if output.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") {
            // The installed app was signed with another key (the debug builds from before release signing)
            return Err(tr("The Telescope app on the phone was signed differently. Uninstall it on the phone, then try again."));
        }
        if output.contains("INSTALL_FAILED_VERSION_DOWNGRADE") {
            return Err(tr("The phone already has a newer Telescope app."));
        }
        Err(output.lines().last().map(str::to_string).filter(|l| !l.is_empty()).unwrap_or_else(|| tr("adb install failed")))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_server_socket_follows_adbs_environment() {
        assert_eq!(server_port_of(None, None, None), Some(5037));
        assert_eq!(server_port_of(None, None, Some("5038")), Some(5038));
        assert_eq!(server_port_of(Some("tcp:6000"), None, Some("5038")), Some(6000));
        assert_eq!(server_port_of(Some("tcp:localhost:6000"), None, None), Some(6000));
        assert_eq!(server_port_of(Some("tcp:192.168.1.5:5037"), None, None), None);
        assert_eq!(server_port_of(Some("local:/tmp/adb"), None, None), None);
        assert_eq!(server_port_of(None, Some("10.0.0.2"), None), None);
        assert_eq!(server_port_of(None, Some("127.0.0.1"), Some("5039")), Some(5039));
    }

    use super::*;
    use std::sync::{Arc, Mutex};

    fn serve_once(request: &'static [u8], reply: &'static [u8]) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut socket, _) = listener.accept().unwrap();
            let mut asked = vec![0u8; request.len()];
            socket.read_exact(&mut asked).unwrap();
            assert_eq!(asked, request);
            socket.write_all(reply).unwrap();
        });
        port
    }

    #[test]
    fn devices_are_asked_of_the_server_without_a_process() {
        let reply = b"OKAY0052FAKE0001 device usb:1-1 transport_id:1\nSECOND unauthorized usb:1-2 transport_id:2\n";
        let port = serve_once(b"000ehost:devices-l", reply);
        let list = devices_from_server(port, Duration::from_secs(2), true).unwrap();
        let adb = Adb { exe: Some("adb".into()), runner: Box::new(move |_, _, _| (0, list.clone(), String::new())) };
        assert_eq!(adb.device_states(), vec![("FAKE0001".into(), "device".into()), ("SECOND".into(), "unauthorized".into())]);
        assert!(devices_from_server(serve_once(b"000chost:devices", b"OKAY0000"), Duration::from_secs(2), false).is_some());
    }

    #[test]
    fn a_refusing_or_absent_server_means_run_adb_instead() {
        assert!(devices_from_server(serve_once(b"000chost:devices", b"FAIL0000"), Duration::from_secs(2), false).is_none());
        let closed = telescope_core::testing::free_port();
        assert!(devices_from_server(closed, Duration::from_secs(1), false).is_none());
        assert_eq!(plain_devices(&words(&["/usr/bin/adb", "devices"])), Some(false));
        assert_eq!(plain_devices(&words(&["adb", "devices", "-l"])), Some(true));
        assert_eq!(plain_devices(&words(&["adb", "-s", "x", "devices"])), None);
    }

    #[test]
    fn the_server_checked_is_the_one_adb_will_use() {
        let asked = std::cell::RefCell::new(Vec::new());
        let probe = |port: u16| {
            asked.borrow_mut().push(port);
            false
        };
        assert!(!server_up(Some(5039), &probe));
        assert_eq!(*asked.borrow(), [5039]);
        assert!(server_up(None, &probe), "another machine's server isn't ours to start");
        assert_eq!(asked.borrow().len(), 1);
    }

    #[test]
    fn off_windows_adb_runs_its_own_server() {
        assert_eq!(std::hint::black_box(OWN_ADB_SERVER), cfg!(windows));
        ensure_server_with(false, &|| false, &|_| panic!("started a server"), &|_| {}, &|| Some("adb".into()));
    }

    #[test]
    fn adb_commands_make_sure_the_server_is_up_first() {
        let calls = std::cell::RefCell::new(Vec::new());
        let ran = (0, String::new(), String::new());
        for cmd in [words(&["C:/pt/adb.exe", "devices"]), words(&["lsmod"])] {
            server_first(&cmd, &|| calls.borrow_mut().push("server"), &|_| {
                calls.borrow_mut().push("run");
                ran.clone()
            });
        }
        assert_eq!(*calls.borrow(), ["server", "run", "run"]);
    }

    #[test]
    fn platform_tools_dir_uses_executable_when_frozen() {
        assert_eq!(platform_tools_dir(), std::env::current_exe().unwrap().parent().unwrap().join("platform-tools"));
    }

    #[test]
    fn bundled_apk_path_returns_existing_file() {
        let apk = std::env::current_exe().unwrap().parent().unwrap().join("Telescope.apk");
        std::fs::write(&apk, b"apk").unwrap();
        assert_eq!(bundled_apk_path(), Some(apk.clone()));
        std::fs::remove_file(&apk).unwrap();
        assert_eq!(bundled_apk_path(), None);
    }

    fn fake(outcome: Outcome) -> (Adb, Arc<Mutex<Vec<Vec<String>>>>) {
        let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let seen = calls.clone();
        let adb = Adb { exe: Some("adb".into()), runner: Box::new(move |cmd, _, _| {
            seen.lock().unwrap().push(cmd.to_vec());
            outcome.clone()
        }) };
        (adb, calls)
    }

    fn words(cmd: &[&str]) -> Vec<String> {
        cmd.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn run_returns_process_result() {
        let script = if cfg!(windows) { words(&["cmd", "/C", "echo out & echo err 1>&2 & exit 7"]) }
                     else { words(&["sh", "-c", "printf out; printf err >&2; exit 7"]) };
        let (rc, out, err) = run(&script, Duration::from_secs(5), None);
        assert_eq!(rc, 7);
        assert_eq!((out.trim(), err.trim()), ("out", "err"));
    }

    /// A command that runs for a while.
    fn lingers() -> Command {
        let mut command = if cfg!(windows) { Command::new("ping") } else { Command::new("sleep") };
        if cfg!(windows) { command.args(["-n", "30", "127.0.0.1"]) } else { command.arg("30") };
        command
    }

    #[test]
    fn run_normalizes_expected_subprocess_failures() {
        assert_eq!(run(&words(&["no-such-program-anywhere"]), Duration::from_secs(1), None),
                   (-1, String::new(), "Not found: no-such-program-anywhere".into()));
        let waits = lingers();
        let waits: Vec<String> = std::iter::once(waits.get_program()).chain(waits.get_args()).map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(run(&waits, Duration::from_millis(100), None), (-2, String::new(), "Timed out".into()));
    }

    #[test]
    fn run_reports_a_command_that_cant_run_as_a_failure() {
        let dir = telescope_core::testing::scratch_dir("adb-run");
        let file = dir.join("not-executable");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(run(&[file.to_string_lossy().into_owned()], Duration::from_secs(1), None).0, -1);
        // Output that isn't text
        let noise = dir.join("noise");
        std::fs::write(&noise, b"\xff").unwrap();
        let shows = if cfg!(windows) { ["cmd", "/C", "type"] } else { ["sh", "-c", "cat \"$0\""] };
        let cmd: Vec<String> = shows.iter().map(|s| s.to_string()).chain([noise.to_string_lossy().into_owned()]).collect();
        assert_eq!(run(&cmd, Duration::from_secs(5), None).0, -1);
    }

    #[test]
    fn a_mac_looks_where_homebrew_and_android_studio_keep_adb() {
        let path = Some(std::env::join_paths(["/usr/bin", "/bin"]).unwrap());
        let home = Some(PathBuf::from("/Users/l"));
        assert_eq!(search_dirs(path.clone(), false, home.clone()), [PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
        let mac = search_dirs(path, true, home);
        assert_eq!(&mac[..2], [PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
        assert!(mac.contains(&PathBuf::from("/opt/homebrew/bin")) && mac.contains(&PathBuf::from("/usr/local/bin")));
        assert!(mac.contains(&PathBuf::from("/Users/l/Library/Android/sdk/platform-tools")));
        assert_eq!(search_dirs(None, false, None), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_mac_keeps_the_downloaded_adb_in_application_support() {
        assert_eq!(mac_downloaded_dir(Some("/Users/l".into())), Path::new("/Users/l/Library/Application Support/Telescope/platform-tools"));
    }

    #[test]
    fn adb_exe_prefers_bundled_binary() {
        let dir = telescope_core::testing::scratch_dir("adb-exe");
        let bundled = dir.join(if cfg!(windows) { "adb.exe" } else { "adb" });
        std::fs::write(&bundled, "").unwrap();
        assert_eq!(adb_exe_in(&dir, None, |_| Some("/path/adb".into())), Some(bundled));
    }

    #[test]
    fn adb_exe_falls_back_to_path() {
        let dir = telescope_core::testing::scratch_dir("adb-path");
        let exe = adb_exe_in(&dir, Some(&dir), |name| Some(format!("/usr/bin/{name}").into()));
        assert_eq!(exe, Some("/usr/bin/adb".into()));
        let found = Adb { exe: exe.map(|p| p.to_string_lossy().into_owned()), runner: Box::new(|_, _, _| (0, String::new(), String::new())) };
        assert!(found.available());
        let missing = adb_exe_in(&dir, Some(&dir), |_| None);
        assert!(!Adb { exe: missing.map(|p| p.to_string_lossy().into_owned()), runner: Box::new(|_, _, _| (0, String::new(), String::new())) }.available());
    }

    #[test]
    fn adb_exe_takes_the_downloaded_one_before_path() {
        let (tools, dl) = (telescope_core::testing::scratch_dir("adb-t"), telescope_core::testing::scratch_dir("adb-dl"));
        std::fs::write(dl.join("adb.exe"), "").unwrap();
        assert_eq!(adb_exe_in(&tools, Some(&dl), |_| None), Some(dl.join("adb.exe")));
    }

    #[test]
    fn it_lives_in_local_app_data() {
        let local = telescope_core::testing::scratch_dir("local-app-data");
        assert_eq!(downloaded_dir_in(Some(local.clone().into()), None), local.join("Telescope").join("platform-tools"));
        assert_eq!(downloaded_dir_in(Some("".into()), Some("/home/x".into())), Path::new("/home/x/AppData/Local/Telescope/platform-tools"));
    }

    #[test]
    fn adb_is_found_in_the_app_folder_then_the_download_then_path() {
        let root = telescope_core::testing::scratch_dir("adb-order");
        let (app, local) = (root.join("app").join("platform-tools"), root.join("local"));
        let downloaded_dir = downloaded_dir_in(Some(local.into()), None);
        let path = |_: &str| Some(PathBuf::from(r"C:\sdk\adb.exe"));
        assert_eq!(adb_exe_in(&app, Some(&downloaded_dir), path), Some(PathBuf::from(r"C:\sdk\adb.exe")));
        std::fs::create_dir_all(&downloaded_dir).unwrap();
        std::fs::write(downloaded_dir.join("adb.exe"), "adb").unwrap();
        assert_eq!(adb_exe_in(&app, Some(&downloaded_dir), path), Some(downloaded_dir.join("adb.exe")));
        let bundled = app.join(if cfg!(windows) { "adb.exe" } else { "adb" });
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(&bundled, "adb").unwrap();
        assert_eq!(adb_exe_in(&app, Some(&downloaded_dir), path), Some(bundled));
    }

    #[test]
    fn adb_devices_returns_only_authorized_serials() {
        let (adb, _) = fake((0, "List of devices attached\nphone-1 device usb:1-1 transport_id:1\nphone-2 unauthorized usb:1-2 transport_id:2\nemulator-5554 device transport_id:3\nnoise\n".into(), String::new()));
        assert_eq!(adb.devices(), ["phone-1", "emulator-5554"]);
    }

    #[test]
    fn wireless_debugging_is_not_a_cable() {
        let output = "List of devices attached\n\
            cable-1                device usb:1-1 product:p model:Pixel_7 transport_id:1\n\
            192.168.1.9:5555       device product:p model:Pixel_7 transport_id:2\n\
            adb-ABC123-xyz._adb-tls-connect._tcp device product:p model:Pixel_7 transport_id:3\n\
            [fe80::1]:5555         device product:p model:Pixel_7 transport_id:4\n\
            renamed-wireless       device product:p model:Pixel_7 transport_id:5\n";
        let (adb, _) = fake((0, output.into(), String::new()));
        assert_eq!(adb.devices(), ["cable-1"], "where adb names cables, one without a usb: port isn't on one");
        assert_eq!(adb.device_states().len(), 1);
        assert_eq!(adb.device_models().len(), 1);
    }

    #[test]
    fn only_windows_adb_goes_by_the_serial() {
        let output = "List of devices attached\n\
            win-cable              device product:p model:Pixel_7 transport_id:1\n\
            192.168.1.9:5555       device product:p model:Pixel_7 transport_id:2\n";
        let serials = |windows| on_cable(output, windows).into_iter().map(|d| d.serial).collect::<Vec<_>>();
        assert_eq!(serials(true), ["win-cable"], "Windows adb names no ports");
        assert!(serials(false).is_empty(), "elsewhere a phone without a usb: port isn't on a cable");
    }

    #[test]
    fn adb_devices_returns_empty_on_command_failure() {
        assert!(fake((1, String::new(), "bad".into())).0.devices().is_empty());
    }

    #[test]
    fn adb_device_models_names_each_phone() {
        let output = "List of devices attached\n\
            10AF2Q28ND003F0        device usb:1-1 product:V2413_EEA model:V2413 device:V2413 transport_id:1\n\
            phone-2                unauthorized usb:1-2 transport_id:2\n\
            emulator-5554          device product:sdk_gphone64 model:sdk_gphone64_x86_64 transport_id:3\n";
        let (adb, _) = fake((0, output.into(), String::new()));
        let got: Vec<(String, String, String)> = adb.device_models();
        let want = [("10AF2Q28ND003F0", "device", "V2413"), ("phone-2", "unauthorized", ""), ("emulator-5554", "device", "sdk gphone64 x86 64")];
        assert_eq!(got, want.map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())));
    }

    #[test]
    fn adb_model_asks_the_phone() {
        let (adb, calls) = fake((0, "SM-G975F\n".into(), String::new()));
        assert_eq!(adb.model("phone-1"), "SM-G975F");
        assert_eq!(*calls.lock().unwrap(), [words(&["adb", "-s", "phone-1", "shell", "getprop", "ro.product.model"])]);
        assert_eq!(fake((1, String::new(), "error: device offline".into())).0.model("phone-1"), "");
        assert_eq!(fake((0, "SM-G975F\nmore\n".into(), String::new())).0.model("phone-1"), "SM-G975F");
        assert_eq!(fake((0, "é".repeat(5000), String::new())).0.model("phone-1"), "é".repeat(100), "it has to fit the list of phones");
    }

    #[test]
    fn with_serial() {
        let (adb, _) = fake((0, String::new(), String::new()));
        assert_eq!(adb.command(None, &["forward"]).unwrap(), words(&["adb", "forward"]));
        assert_eq!(adb.command(Some("phone"), &["forward"]).unwrap(), words(&["adb", "-s", "phone", "forward"]));
    }

    #[test]
    fn adb_forward_builds_serial_specific_command() {
        let (adb, calls) = fake((0, String::new(), String::new()));
        assert_eq!(adb.forward(8080, Some("phone")), (true, "Port 8080 forwarded".into()));
        assert_eq!(*calls.lock().unwrap(), [words(&["adb", "-s", "phone", "forward", "tcp:8080", "tcp:8080"])]);
    }

    #[test]
    fn adb_forward_surfaces_error_and_unforward_ignores_it() {
        let (adb, calls) = fake((1, String::new(), "forward failed".into()));
        assert_eq!(adb.forward(9000, None), (false, "forward failed".into()));
        adb.unforward(9000, Some("serial"));
        assert_eq!(calls.lock().unwrap().last().unwrap(), &words(&["adb", "-s", "serial", "forward", "--remove", "tcp:9000"]));
    }

    #[test]
    fn adb_forward_auto_reads_the_port_adb_picked() {
        let (adb, calls) = fake((0, "41234\n".into(), String::new()));
        assert_eq!(adb.forward_auto(7480, Some("SER")), Some(41234));
        assert_eq!(*calls.lock().unwrap(), [words(&["adb", "-s", "SER", "forward", "tcp:0", "tcp:7480"])]);
        assert_eq!(fake((0, "junk\n".into(), String::new())).0.forward_auto(7480, None), None);
    }

    #[test]
    fn adb_reverse_builds_serial_specific_command() {
        let (adb, calls) = fake((0, String::new(), String::new()));
        assert_eq!(adb.reverse(7479, Some("phone")), (true, "Port 7479 reversed".into()));
        assert_eq!(*calls.lock().unwrap(), [words(&["adb", "-s", "phone", "reverse", "tcp:7479", "tcp:7479"])]);
    }

    #[test]
    fn adb_reverse_surfaces_error_and_unreverse_ignores_it() {
        let (adb, calls) = fake((1, String::new(), "reverse failed".into()));
        assert_eq!(adb.reverse(9000, None), (false, "reverse failed".into()));
        adb.unreverse(9000, Some("serial"));
        assert_eq!(calls.lock().unwrap().last().unwrap(), &words(&["adb", "-s", "serial", "reverse", "--remove", "tcp:9000"]));
    }

    #[test]
    fn adb_broadcast_pair_keeps_the_offer_out_of_the_arguments() {
        let seen: Arc<Mutex<Vec<(Vec<String>, Option<Vec<u8>>)>>> = Arc::default();
        let log = seen.clone();
        let adb = Adb { exe: Some("adb".into()), runner: Box::new(move |cmd, _, input| {
            log.lock().unwrap().push((cmd.to_vec(), input.map(<[u8]>::to_vec)));
            (0, String::new(), String::new())
        }) };
        assert_eq!(adb.broadcast_pair("cGF5bG9hZA==", Some("phone"), "com.telescope"), (true, "Broadcast sent".into()));
        let calls = seen.lock().unwrap();
        assert_eq!(calls[0].0, words(&["adb", "-s", "phone", "shell"]));
        assert!(!calls[0].0.iter().any(|a| a.contains("cGF5bG9hZA==")));
        let line = String::from_utf8(calls[0].1.clone().unwrap()).unwrap();
        assert_eq!(line, "am broadcast -a com.telescope.action.PAIR -p 'com.telescope' --es payload 'cGF5bG9hZA=='\n");
    }

    #[cfg(unix)]
    #[test]
    fn execute_feeds_stdin_and_closes_it() {
        let cmd = words(&["cat"]);
        assert_eq!(execute(&cmd, Duration::from_secs(5), Some(b"hello\n")), (0, "hello\n".into(), String::new()));
        assert_eq!(execute(&cmd, Duration::from_secs(5), None), (0, String::new(), String::new()));
    }

    #[cfg(unix)]
    #[test]
    fn a_very_long_answer_is_cut_and_the_command_still_ends_well() {
        let (rc, out, _) = execute(&words(&["sh", "-c", "head -c 5000000 /dev/zero | tr '\\0' a"]), Duration::from_secs(20), None);
        assert_eq!((rc, out.len()), (0, MAX_OUTPUT));
    }

    #[test]
    fn adb_broadcast_pair_surfaces_error() {
        let (adb, _) = fake((1, String::new(), "device offline".into()));
        assert_eq!(adb.broadcast_pair("cGF5bG9hZA==", None, "com.telescope"), (false, "device offline".into()));
    }

    #[test]
    fn adb_helpers_degrade_when_adb_is_missing() {
        let adb = Adb { exe: None, runner: Box::new(|_, _, _| panic!("ran without adb")) };
        assert!(adb.devices().is_empty());
        let (ok, err) = adb.forward(7480, None);
        assert!(!ok && err.contains("adb"));
    }

    #[test]
    fn adb_install_explains_the_common_failures() {
        let cases: [(Outcome, Result<(), &str>); 5] = [
            ((0, "Performing Streamed Install\nSuccess\n".into(), String::new()), Ok(())),
            ((1, String::new(), "adb: failed to install x.apk: Failure [INSTALL_FAILED_UPDATE_INCOMPATIBLE: ...]".into()),
             Err("The Telescope app on the phone was signed differently. Uninstall it on the phone, then try again.")),
            ((1, String::new(), "Failure [INSTALL_FAILED_VERSION_DOWNGRADE]".into()), Err("The phone already has a newer Telescope app.")),
            ((1, "one\n".into(), "Failure [bad apk]\n".into()), Err("Failure [bad apk]")),
            ((1, String::new(), String::new()), Err("adb install failed")),
        ];
        for (outcome, want) in cases {
            let (adb, calls) = fake(outcome);
            assert_eq!(adb.install("SER", "x.apk", Duration::from_secs(120)), want.map_err(str::to_string));
            assert_eq!(*calls.lock().unwrap(), [words(&["adb", "-s", "SER", "install", "-r", "x.apk"])]);
        }
    }

    #[test]
    fn telescope_starts_adbs_server_as_its_own_child_once() {
        let exe = PathBuf::from("C:/Telescope/platform-tools/adb.exe");
        let (started, tied) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
        let (up, output) = (Mutex::new(false), Mutex::new(None));
        for _ in 0..3 {
            ensure_server_with(true, &|| *up.lock().unwrap(), &|exe| {
                let cmd = server_command(exe);
                started.lock().unwrap().push(std::iter::once(cmd.get_program()).chain(cmd.get_args()).map(|a| a.to_string_lossy().into_owned()).collect::<Vec<_>>());
                *up.lock().unwrap() = true;
                // Stands in for the server: its output ends when it does
                let mut child = lingers().stdout(Stdio::piped()).spawn().unwrap();
                *output.lock().unwrap() = child.stdout.take();
                Some(child)
            }, &|child| tied.lock().unwrap().push(child.id()), &|| Some(exe.clone()));
        }
        assert_eq!(*started.lock().unwrap(), [words(&["C:/Telescope/platform-tools/adb.exe", "nodaemon", "server"])]);
        assert_eq!(tied.lock().unwrap().len(), 1);

        stop_adb_server();
        assert!(ADB_SERVER.lock().unwrap().is_none());
        let mut output = output.lock().unwrap().take().unwrap();
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut output, &mut std::io::sink());
            let _ = done.send(());
        });
        assert!(ended.recv_timeout(Duration::from_secs(5)).is_ok(), "the server was terminated");
        // Someone else's server is left alone
        ensure_server_with(true, &|| true, &|_| panic!("started a server"), &|_| {}, &|| Some("adb".into()));
        stop_adb_server();
    }

    #[test]
    fn the_broadcast_goes_to_the_dev_app_in_a_dev_profile() {
        let want = if telescope_core::config::dev_profile().is_some() { DEV_PHONE_PACKAGE } else { "com.telescope" };
        assert_eq!(pair_broadcast_package(), want);
    }
}
