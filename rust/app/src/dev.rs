//! `telescope-rs dev [--keep] [--reset] [--plugin FOLDER ...] [--lenslink [IP|auto|usb]] [--mobcam IP[:PORT]] [--rtsp URL | --srt-listen PORT | --rtmp-listen PORT]`: this checkout as a dev desktop next to the real one.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use telescope_core::dev_profile::{PLUGINS_ENV, RESTART_EXIT, RESTART_STREAMING, RESUME_ENV, SUPERVISED_ENV};

/// What the launcher sets for the app, over the environment it was started with. A missing RESUME is taken out of it.
pub type Env = BTreeMap<String, String>;

const LENSLINK_ENV: &str = "TELESCOPE_DEV_LENSLINK";
/// `rtsp:<url>`, `srt:<port>` or `rtmp:<port>`
const NETWORK_ENV: &str = "TELESCOPE_DEV_NETWORK";

pub fn lenslink_target() -> Option<telescope_streams::lenslink::Target> {
    use telescope_streams::lenslink::{Target, PORT};
    if !telescope_core::dev_profile::supervised() {
        return None;
    }
    let value = std::env::var(LENSLINK_ENV).ok()?;
    match value.as_str() {
        AUTO => return Some(Target::Discover),
        USB => return Some(Target::Usb),
        _ => {}
    }
    Some(Target::Address(std::net::SocketAddr::new(value.parse().ok()?, PORT)))
}

/// The network stream the launcher was asked for, as the dev app reads it back.
pub fn network_stream() -> Option<telescope_core::media::NetworkStream> {
    use telescope_core::media::NetworkStream;
    use telescope_streams::network::{parse_port, parse_rtsp};
    if !telescope_core::dev_profile::supervised() {
        return None;
    }
    let value = std::env::var(NETWORK_ENV).ok()?;
    match value.split_once(':')? {
        ("rtsp", url) => parse_rtsp(url).ok(),
        ("srt", port) => Some(NetworkStream::SrtListen { port: parse_port(port).ok()? }),
        ("rtmp", port) => Some(NetworkStream::RtmpListen { port: parse_port(port).ok()? }),
        _ => None,
    }
}

/// The one of --rtsp URL, --srt-listen PORT and --rtmp-listen PORT that was given, checked, as the environment value for the dev app.
fn take_network(argv: Vec<String>) -> Result<(Option<String>, Vec<String>), String> {
    use telescope_streams::network::{parse_port, parse_rtsp};
    let mut value = None;
    let mut rest = Vec::new();
    let mut words = argv.into_iter();
    while let Some(word) = words.next() {
        if !matches!(word.as_str(), "--rtsp" | "--srt-listen" | "--rtmp-listen") {
            rest.push(word);
            continue;
        }
        if value.is_some() {
            return Err("only one of --rtsp, --srt-listen and --rtmp-listen can be given, once".into());
        }
        let argument = words.next().ok_or_else(|| format!("{word} needs a value"))?;
        value = Some(match word.as_str() {
            "--rtsp" => format!("rtsp:{}", match parse_rtsp(&argument).map_err(|e| format!("--rtsp: {e}"))? {
                telescope_core::media::NetworkStream::Rtsp { url } => url,
                _ => unreachable!(),
            }),
            "--srt-listen" => format!("srt:{}", parse_port(&argument).map_err(|e| format!("--srt-listen: {e}"))?),
            _ => format!("rtmp:{}", parse_port(&argument).map_err(|e| format!("--rtmp-listen: {e}"))?),
        });
    }
    Ok((value, rest))
}

const AUTO: &str = "auto";
const USB: &str = "usb";

const MOBCAM_ENV: &str = "TELESCOPE_DEV_MOBCAM";

pub fn mobcam_target() -> Option<std::net::SocketAddr> {
    if !telescope_core::dev_profile::supervised() {
        return None;
    }
    mobcam_address(&std::env::var(MOBCAM_ENV).ok()?)
}

fn mobcam_address(value: &str) -> Option<std::net::SocketAddr> {
    value.parse().ok().or_else(|| Some(std::net::SocketAddr::new(value.parse().ok()?, telescope_streams::mobcam::PORT)))
}

/// `--mobcam IP` or `IP:PORT` names where a forward to the phone's port listens. The value is what the app is told.
fn take_mobcam(argv: Vec<String>) -> Result<(Option<String>, Vec<String>), String> {
    let mut target = None;
    let mut rest = Vec::new();
    let mut words = argv.into_iter();
    while let Some(word) = words.next() {
        if word != "--mobcam" {
            rest.push(word);
            continue;
        }
        if target.is_some() {
            return Err("--mobcam can only be given once".into());
        }
        let value = words.next().filter(|value| mobcam_address(value).is_some());
        target = Some(value.ok_or("--mobcam needs a numeric IP address, with an optional port")?);
    }
    Ok((target, rest))
}

/// `--lenslink IP` names the phone; `--lenslink` alone or with `auto` looks for the first one that announces itself, and `usb` takes the one on a
/// cable. The value is what the app is told.
fn take_lenslink(argv: Vec<String>) -> Result<(Option<String>, Vec<String>), String> {
    let mut target = None;
    let mut rest = Vec::new();
    let mut words = argv.into_iter().peekable();
    while let Some(word) = words.next() {
        if word != "--lenslink" {
            rest.push(word);
            continue;
        }
        if target.is_some() {
            return Err("--lenslink can only be given once".into());
        }
        let value = words.next_if(|next| !next.starts_with("--")).unwrap_or_else(|| AUTO.into());
        if value != AUTO && value != USB && value.parse::<std::net::IpAddr>().is_err() {
            return Err("--lenslink needs a numeric IP address, auto or usb".into());
        }
        target = Some(value);
    }
    Ok((target, rest))
}

/// Where the launcher keeps its folders, and for whom.
pub struct Launch {
    pub temp: PathBuf,
    pub user: String,
}

impl Launch {
    pub fn system() -> Launch {
        let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
        Launch { temp: std::env::temp_dir(), user }
    }

    /// The profile --keep reuses.
    pub fn kept_folder(&self) -> PathBuf {
        self.temp.join(format!("telescope-dev-profile-{}", self.user))
    }
}

/// (the --plugin folders, the other arguments); the Err says what's wrong with a folder.
pub fn take_plugins(argv: &[String]) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    let (mut folders, mut rest) = (Vec::new(), Vec::new());
    let mut words = argv.iter();
    while let Some(word) = words.next() {
        if word != "--plugin" && !word.starts_with("--plugin=") {
            rest.push(word.clone());
            continue;
        }
        let value = match word.split_once('=') {
            Some((_, v)) => v.to_string(),
            None => words.next().cloned().unwrap_or_default(),
        };
        let folder = expand_home(&value);
        let folder = telescope_core::system::plain_path(std::fs::canonicalize(&folder).unwrap_or(folder));
        if value.is_empty() || !folder.join("plugin.json").is_file() {
            return Err(format!("--plugin needs a plugin's folder (the one with plugin.json in it), not '{value}'"));
        }
        folders.push(folder);
    }
    Ok((folders, rest))
}

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/").or(path.strip_prefix("~").filter(|r| r.is_empty())) {
        Some(rest) => std::env::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(path),
    }
}

/// The launcher itself. `run_app` runs the app once with these arguments and settings and gives its exit code.
pub fn main(launch: &Launch, argv: &[String], run_app: &mut dyn FnMut(&[String], &Env) -> i32) -> Result<i32, String> {
    let (keep, reset) = (argv.iter().any(|a| a == "--keep"), argv.iter().any(|a| a == "--reset"));
    let others: Vec<String> = argv.iter().filter(|a| *a != "--keep" && *a != "--reset").cloned().collect();
    let (plugins, rest) = take_plugins(&others)?;
    let (lenslink, rest) = take_lenslink(rest)?;
    let (mobcam, rest) = take_mobcam(rest)?;
    let (network, rest) = take_network(rest)?;
    if reset {
        match std::fs::remove_dir_all(launch.kept_folder()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("Couldn't remove {}: {e}", launch.kept_folder().display())),
            _ => println!("Removed {}", launch.kept_folder().display()),
        }
        if !keep {
            return Ok(0);
        }
    }
    let folder = if keep {
        let folder = launch.kept_folder();
        private_folder(&folder).map_err(|e| format!("Couldn't make {}: {e}", folder.display()))?;
        folder
    } else {
        fresh_folder(&launch.temp).map_err(|e| format!("Couldn't make a profile folder: {e}"))?
    };
    println!("Dev profile: {}", folder.display());
    let joined = std::env::join_paths(&plugins).map(|p| p.to_string_lossy().into_owned()).map_err(|e| e.to_string())?;
    let mut env = Env::from([
        (telescope_core::dev_profile::ENV.to_string(), folder.to_string_lossy().into_owned()),
        (SUPERVISED_ENV.to_string(), "1".to_string()),
        (PLUGINS_ENV.to_string(), joined),
    ]);
    if let Some(value) = lenslink {
        env.insert(LENSLINK_ENV.into(), value);
    }
    if let Some(value) = mobcam {
        env.insert(MOBCAM_ENV.into(), value);
    }
    if let Some(value) = network {
        env.insert(NETWORK_ENV.into(), value);
    }
    for plugin in &plugins {
        println!("Plugin: {} (Telescope restarts when you save one of its files)", plugin.display());
    }
    let mut args = rest.clone();
    let code = loop {
        let code = run_app(&args, &env);
        if code != RESTART_EXIT && code != RESTART_STREAMING {
            break code;
        }
        env.insert(RESUME_ENV.to_string(), if code == RESTART_STREAMING { "1" } else { "" }.to_string());
        args = rest.iter().filter(|a| *a != "--minimized").cloned().chain(["--restarted".to_string()]).collect();
        println!("Restarting Telescope");
    };
    if !keep {
        let _ = std::fs::remove_dir_all(&folder);
    }
    Ok(code)
}

fn private_folder(folder: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(folder)
    }
    #[cfg(not(unix))]
    std::fs::create_dir_all(folder)
}

fn fresh_folder(temp: &Path) -> std::io::Result<PathBuf> {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let folder = temp.join(format!("telescope-dev-{}-{nanos}", std::process::id()));
    private_folder(&folder)?;
    Ok(folder)
}

/// What the launcher needs of the app it started.
pub trait Child {
    /// The exit code once it has exited.
    fn poll(&mut self) -> Option<i32>;
    fn terminate(&mut self);
    fn kill(&mut self);
}

/// Waits for the app to quit or `stopped` to be set, then makes sure no copy is left running; None when stopped from here.
pub fn wait_for(child: &mut dyn Child, stopped: &dyn Fn() -> bool, grace: Duration, pause: Duration) -> Option<i32> {
    let result = loop {
        if let Some(code) = child.poll() {
            break Some(code);
        }
        if stopped() {
            break None;
        }
        std::thread::sleep(pause);
    };
    if child.poll().is_none() {
        child.terminate();
        let until = Instant::now() + grace;
        while child.poll().is_none() {
            if Instant::now() >= until {
                child.kill();
                break;
            }
            std::thread::sleep(pause);
        }
    }
    result
}

struct Process(std::process::Child);

impl Child for Process {
    fn poll(&mut self) -> Option<i32> {
        // A copy killed by a signal has no code; the shell's 128 + signal is what it would have shown
        self.0.try_wait().ok().flatten().map(|s| s.code().unwrap_or_else(|| signal_code(&s)))
    }
    fn terminate(&mut self) {
        #[cfg(unix)]
        // SAFETY: asking a process we started to stop; a pid that has gone just fails
        unsafe {
            libc::kill(self.0.id() as i32, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        let _ = self.0.kill();
    }
    fn kill(&mut self) {
        // Waited for too, so the profile folder isn't removed under a copy that is still going and no zombie is left
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(unix)]
fn signal_code(status: &std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.signal().map_or(1, |n| 128 + n)
}

#[cfg(not(unix))]
fn signal_code(_status: &std::process::ExitStatus) -> i32 {
    1
}

static STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    STOPPED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Runs this program as the app with `args`, until it quits; stops it too if the launcher is stopped.
fn run_app(args: &[String], env: &Env) -> i32 {
    let Ok(exe) = telescope_core::system::current_exe() else { return 1 };
    let mut command = std::process::Command::new(exe);
    command.args(args).env_remove(RESUME_ENV).env_remove(LENSLINK_ENV).env_remove(NETWORK_ENV).envs(env);
    let Ok(child) = command.spawn() else { return 1 };
    let mut child = Process(child);
    let stopped = || STOPPED.load(std::sync::atomic::Ordering::SeqCst);
    // The app's own exit code, or 130, the shell's way of saying Ctrl+C, when the launcher is stopped (SIGTERM counts the same)
    wait_for(&mut child, &stopped, Duration::from_secs(10), Duration::from_millis(100)).unwrap_or(130)
}

/// `telescope-rs dev ...`: the exit code.
pub fn run(argv: &[String]) -> i32 {
    #[cfg(unix)]
    // SAFETY: the handler only sets a flag
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as usize);
        libc::signal(libc::SIGTERM, on_signal as *const () as usize);
    }
    match main(&Launch::system(), argv, &mut run_app) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use telescope_core::testing::scratch_dir;

    fn words(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_launcher_runs_the_app_in_a_profile_and_throws_a_fresh_one_away() {
        let launch = Launch { temp: scratch_dir("launcher"), user: "luna".into() };
        let seen: RefCell<Vec<(Vec<String>, PathBuf)>> = RefCell::new(Vec::new());
        let mut run = |args: &[String], env: &Env| {
            let folder = PathBuf::from(&env[telescope_core::dev_profile::ENV]);
            std::fs::write(folder.join("telescope_config.json"), "{}").unwrap();
            seen.borrow_mut().push((args.to_vec(), folder));
            0
        };
        assert_eq!(main(&launch, &words(&["-platform", "offscreen"]), &mut run), Ok(0));
        let (args, folder) = seen.borrow()[0].clone();
        assert_eq!(args, words(&["-platform", "offscreen"]));
        assert!(!folder.exists());

        assert_eq!(main(&launch, &words(&["--keep"]), &mut run), Ok(0));
        let kept = seen.borrow()[1].1.clone();
        assert!(kept == launch.kept_folder() && kept.join("telescope_config.json").exists());
        assert_eq!(main(&launch, &words(&["--keep"]), &mut run), Ok(0));
        assert_eq!(seen.borrow()[2].1, kept);
        assert_eq!(main(&launch, &words(&["--reset"]), &mut run), Ok(0));
        assert!(!kept.exists());
    }

    #[test]
    fn the_launcher_loads_plugins_being_written_and_starts_the_app_again_when_asked() {
        let launch = Launch { temp: scratch_dir("launcher-plugins"), user: "luna".into() };
        let plugin = launch.temp.join("my_plugin");
        std::fs::create_dir(&plugin).unwrap();
        std::fs::write(plugin.join("plugin.json"), "{}").unwrap();
        let plugin = telescope_core::system::plain_path(std::fs::canonicalize(plugin).unwrap());
        let runs: RefCell<Vec<(Vec<String>, String, Option<String>, String)>> = RefCell::new(Vec::new());
        let codes = RefCell::new(vec![76, 75, 3].into_iter());
        let mut run = |args: &[String], env: &Env| {
            runs.borrow_mut().push((args.to_vec(), env[PLUGINS_ENV].clone(), env.get(RESUME_ENV).cloned(), env[SUPERVISED_ENV].clone()));
            codes.borrow_mut().next().unwrap()
        };
        let argv = words(&["--plugin", plugin.to_str().unwrap(), "--minimized"]);
        assert_eq!(main(&launch, &argv, &mut run), Ok(3));
        let p = plugin.to_string_lossy().into_owned();
        assert_eq!(*runs.borrow(), [
            (words(&["--minimized"]), p.clone(), None, "1".to_string()),
            (words(&["--restarted"]), p.clone(), Some("1".to_string()), "1".to_string()), // it was streaming
            (words(&["--restarted"]), p, Some(String::new()), "1".to_string()),
        ]);
        let e = main(&launch, &words(&["--plugin", launch.temp.to_str().unwrap()]), &mut run).unwrap_err();
        assert!(e.contains("plugin.json"), "{e}");
    }

    #[test]
    fn lenslink_ip_is_passed_to_the_dev_app_on_each_launch() {
        let launch = Launch { temp: scratch_dir("launcher-lenslink"), user: "test".into() };
        let mut runs = 0;
        let mut run = |args: &[String], env: &Env| {
            assert_eq!(env[LENSLINK_ENV], "::1");
            runs += 1;
            if runs == 1 {
                assert_eq!(args, words(&["--minimized"]));
                RESTART_EXIT
            } else {
                assert_eq!(args, words(&["--restarted"]));
                0
            }
        };
        assert_eq!(main(&launch, &words(&["--lenslink", "::1", "--minimized"]), &mut run), Ok(0));
        assert_eq!(runs, 2);
        let mut absent = |_: &[String], env: &Env| {
            assert!(!env.contains_key(LENSLINK_ENV));
            0
        };
        assert_eq!(main(&launch, &[], &mut absent), Ok(0));
        for args in [words(&["--lenslink", "localhost"]), words(&["--lenslink", "auto", "--lenslink", "::1"])] {
            assert!(main(&launch, &args, &mut absent).is_err());
        }
    }

    #[test]
    fn a_network_stream_is_checked_and_passed_to_the_dev_app() {
        let launch = Launch { temp: scratch_dir("launcher-network"), user: "test".into() };
        for (args, value) in [
            (["--rtsp", "rtsp://10.0.0.2:8554/live"], "rtsp:rtsp://10.0.0.2:8554/live"),
            (["--srt-listen", "9000"], "srt:9000"),
            (["--rtmp-listen", "1935"], "rtmp:1935"),
        ] {
            let mut run = |_: &[String], env: &Env| {
                assert_eq!(env[NETWORK_ENV], value);
                0
            };
            assert_eq!(main(&launch, &words(&args), &mut run), Ok(0));
        }
        let mut absent = |_: &[String], env: &Env| {
            assert!(!env.contains_key(NETWORK_ENV));
            0
        };
        assert_eq!(main(&launch, &[], &mut absent), Ok(0));
        for (args, error) in [
            (words(&["--rtsp"]), "--rtsp needs a value"),
            (words(&["--rtsp", "http://x/"]), "--rtsp: the address has to start with rtsp://"),
            (words(&["--srt-listen", "0"]), "--srt-listen: a port is a number from 1 to 65535"),
            (words(&["--rtmp-listen", "x"]), "--rtmp-listen: a port is a number from 1 to 65535"),
            (words(&["--srt-listen", "9000", "--rtmp-listen", "1935"]), "only one of --rtsp, --srt-listen and --rtmp-listen can be given, once"),
        ] {
            assert_eq!(main(&launch, &args, &mut absent).unwrap_err(), error);
        }
    }

    #[test]
    fn lenslink_without_an_address_or_with_auto_looks_for_a_phone() {
        assert_eq!(take_lenslink(words(&["--lenslink", "usb"])).unwrap(), (Some("usb".into()), Vec::new()));
        for argv in [words(&["--lenslink"]), words(&["--lenslink", "auto"])] {
            assert_eq!(take_lenslink(argv).unwrap(), (Some("auto".into()), Vec::new()));
        }
        let (target, rest) = take_lenslink(words(&["--lenslink", "--keep"])).unwrap();
        assert_eq!((target.as_deref(), rest), (Some("auto"), words(&["--keep"])));
        let (target, rest) = take_lenslink(words(&["--minimized", "--lenslink", "192.168.1.5"])).unwrap();
        assert_eq!((target.as_deref(), rest), (Some("192.168.1.5"), words(&["--minimized"])));
    }

    #[test]
    fn mobcam_takes_an_address_with_or_without_a_port() {
        for (value, address) in [("192.168.1.5", "192.168.1.5:7790"), ("127.0.0.1:9000", "127.0.0.1:9000"), ("::1", "[::1]:7790"), ("[::1]:9000", "[::1]:9000")] {
            assert_eq!(mobcam_address(value), Some(address.parse().unwrap()));
            assert_eq!(take_mobcam(words(&["--mobcam", value, "--minimized"])).unwrap(), (Some(value.into()), words(&["--minimized"])));
        }
        for args in [&["--mobcam"][..], &["--mobcam", "--keep"], &["--mobcam", "localhost"], &["--mobcam", "::1", "--mobcam", "::1"]] {
            assert!(take_mobcam(words(args)).is_err(), "{args:?}");
        }
    }

    #[test]
    fn mobcam_is_passed_to_the_dev_app() {
        let launch = Launch { temp: scratch_dir("launcher-mobcam"), user: "test".into() };
        let mut run = |args: &[String], env: &Env| {
            assert!(args.is_empty());
            assert_eq!(env[MOBCAM_ENV], "127.0.0.1");
            0
        };
        assert_eq!(main(&launch, &words(&["--mobcam", "127.0.0.1"]), &mut run), Ok(0));
    }

    #[test]
    fn the_launcher_stops_the_app_when_it_is_stopped() {
        struct Fake<'a> {
            running: bool,
            terminated: &'a Cell<u32>,
        }
        impl Child for Fake<'_> {
            fn poll(&mut self) -> Option<i32> {
                (!self.running).then_some(0)
            }
            fn terminate(&mut self) {
                self.terminated.set(self.terminated.get() + 1);
                self.running = false;
            }
            fn kill(&mut self) {
                panic!("it stopped when asked");
            }
        }
        let terminated = Cell::new(0);
        let mut child = Fake { running: true, terminated: &terminated };
        // Ctrl+C: the wait ends without the app having quit
        assert_eq!(wait_for(&mut child, &|| true, Duration::from_secs(1), Duration::ZERO), None);
        assert_eq!(terminated.get(), 1);
        // An app that quits by itself is left alone
        let mut done = Fake { running: false, terminated: &terminated };
        assert_eq!(wait_for(&mut done, &|| false, Duration::from_secs(1), Duration::ZERO), Some(0));
        assert_eq!(terminated.get(), 1);
    }

    #[test]
    fn a_reset_that_cant_remove_the_profile_says_so() {
        let launch = Launch { temp: scratch_dir("launcher-reset"), user: "luna".into() };
        // A file where the folder should be can't be removed as a folder
        std::fs::write(launch.kept_folder(), "").unwrap();
        let mut run = |_: &[String], _: &Env| 0;
        let e = main(&launch, &words(&["--reset"]), &mut run).unwrap_err();
        assert!(e.contains("Couldn't remove"), "{e}");
        std::fs::remove_file(launch.kept_folder()).unwrap();
        assert_eq!(main(&launch, &words(&["--reset"]), &mut run), Ok(0), "nothing there is fine");
    }
}
