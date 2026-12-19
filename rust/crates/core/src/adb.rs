//! Running adb and reading its device list. Link says which adb that is and keeps its server up.

use crate::media::OpenStop;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(5);

/// A command with no input that says everything to pipes. On Windows it opens no console window.
pub fn command<A: AsRef<OsStr>>(program: impl AsRef<OsStr>, args: impl IntoIterator<Item = A>) -> Command {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        command.creation_flags(0x0800_0000);
    }
    command
}

/// How long a command may take and how much it may say.
pub struct Limits<'a> {
    /// It's killed after this.
    pub time: Duration,
    /// How long output may still take after it ended: a helper it left behind can hold the pipes open.
    pub drain: Duration,
    /// Bytes kept of each stream. The rest is read and dropped.
    pub output: usize,
    /// Kills it early.
    pub stop: Option<&'a OpenStop>,
}

/// What a command came back with.
pub struct Ran {
    /// None when it was killed.
    pub status: Option<ExitStatus>,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

/// Runs a command to its end or its limits. `input` goes to its stdin.
pub fn run(mut command: Command, input: Option<&[u8]>, limits: &Limits) -> io::Result<Ran> {
    if input.is_some() {
        command.stdin(Stdio::piped());
    }
    let mut child = command.spawn()?;
    // Fed and read on threads of their own: a full pipe would stall the command
    if let (Some(input), Some(mut stdin)) = (input.map(<[u8]>::to_vec), child.stdin.take()) {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let (out, err) = (Pipe::read(child.stdout.take(), limits.output), Pipe::read(child.stderr.take(), limits.output));
    let stopped = || limits.stop.is_some_and(OpenStop::stopped);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limits.time && !stopped() => std::thread::sleep(POLL),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(Ran { status: None, out: Vec::new(), err: Vec::new() });
            }
        }
    };
    let ended = Instant::now();
    while !(out.thread.is_finished() && err.thread.is_finished()) && ended.elapsed() < limits.drain && !stopped() {
        std::thread::sleep(POLL);
    }
    Ok(Ran { status: Some(status), out: out.take(), err: err.take() })
}

/// What one of a command's pipes has said so far.
struct Pipe {
    said: Arc<Mutex<Vec<u8>>>,
    thread: JoinHandle<()>,
}

impl Pipe {
    fn read(pipe: Option<impl Read + Send + 'static>, most: usize) -> Pipe {
        let said: Arc<Mutex<Vec<u8>>> = Arc::default();
        let kept = said.clone();
        let thread = std::thread::spawn(move || {
            let Some(mut pipe) = pipe else { return };
            let mut chunk = [0; 4096];
            while let Ok(count @ 1..) = pipe.read(&mut chunk) {
                let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
                let room = most.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..count.min(room)]);
            }
        });
        Pipe { said, thread }
    }

    fn take(&self) -> Vec<u8> {
        std::mem::take(&mut self.said.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// One line of `adb devices -l`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    /// "device" when it can be used; "unauthorized", "offline", "connecting"...
    pub state: String,
    /// What adb names it, or "".
    pub model: String,
    /// The line names a `usb:` port. adb on Windows names none.
    pub usb_port: bool,
}

impl Device {
    pub fn ready(&self) -> bool {
        self.state == "device"
    }

    pub fn wireless(&self) -> bool {
        wireless(&self.serial)
    }
}

/// Wireless debugging serials: `host:port` (also IPv6) or an mDNS `<id>._adb-tls-connect._tcp` name.
pub fn wireless(serial: &str) -> bool {
    serial.contains(':') || serial.contains("._adb-tls-")
}

/// The phones in the output of `adb devices -l`, without adb's own lines about its server.
pub fn parse_devices(output: &str) -> Vec<Device> {
    output.lines().filter(|line| !line.starts_with("List of") && !line.starts_with('*')).filter_map(|line| {
        let mut words = line.split_whitespace();
        let mut serial = words.next()?.to_string();
        let mut state = words.next()?.to_string();
        // Two mDNS phones of one name: adb calls the second "adb-X (2)._adb-tls-connect._tcp"
        if state.starts_with('(') && state.contains("._adb-tls-") {
            serial = format!("{serial} {state}");
            state = words.next()?.to_string();
        }
        let model = words.clone().find_map(|w| w.strip_prefix("model:")).unwrap_or_default().replace('_', " ");
        Some(Device { serial, state, model, usb_port: words.any(|w| w.starts_with("usb:")) })
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_device_list_is_read_without_adbs_own_lines() {
        let devices = parse_devices("* daemon not running; starting now at tcp:5037\n* daemon started successfully\nList of devices attached\n\
            cable1          device usb:1-1 product:p model:Pixel_7 transport_id:1\n\
            192.168.1.9:5555 offline transport_id:2\n\
            adb-R58MC0-XtV2dD (2)._adb-tls-connect._tcp device model:Pixel_7\n\n");
        assert_eq!(devices.iter().map(|d| (d.serial.as_str(), d.ready(), d.wireless(), d.usb_port)).collect::<Vec<_>>(),
                   [("cable1", true, false, true), ("192.168.1.9:5555", false, true, false), ("adb-R58MC0-XtV2dD (2)._adb-tls-connect._tcp", true, true, false)]);
        assert_eq!((devices[0].model.as_str(), devices[1].model.as_str()), ("Pixel 7", ""));
    }

    #[cfg(unix)]
    mod commands {
        use super::*;

        const LIMITS: Limits = Limits { time: Duration::from_secs(20), drain: Duration::from_secs(20), output: usize::MAX, stop: None };

        fn sh(script: &str, input: Option<&[u8]>, limits: &Limits) -> Ran {
            run(command("sh", ["-c", script]), input, limits).unwrap()
        }

        #[test]
        fn a_command_gives_its_output_and_takes_input() {
            let ran = sh("cat; printf err >&2; exit 7", Some(b"in"), &LIMITS);
            assert_eq!((ran.status.unwrap().code(), ran.out.as_slice(), ran.err.as_slice()), (Some(7), b"in".as_slice(), b"err".as_slice()));
            assert!(run(command("no-such-program-anywhere", [""; 0]), None, &LIMITS).is_err());
        }

        #[test]
        fn a_stop_or_the_time_limit_kills_it() {
            let (began, stop) = (Instant::now(), OpenStop::default());
            assert!(sh("exec sleep 20", None, &Limits { time: Duration::from_millis(50), ..LIMITS }).status.is_none());
            let stopping = stop.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                stopping.stop();
            });
            assert!(sh("exec sleep 20", None, &Limits { stop: Some(&stop), ..LIMITS }).status.is_none());
            assert!(began.elapsed() < Duration::from_secs(10));
        }

        #[test]
        fn what_it_says_is_cut_at_the_limit_without_stalling_it() {
            let ran = sh("head -c 300000 /dev/zero", None, &Limits { output: 1000, ..LIMITS });
            assert!(ran.status.unwrap().success());
            assert_eq!(ran.out.len(), 1000);
        }

        #[test]
        fn a_helper_left_behind_holds_the_answer_no_longer_than_allowed() {
            let began = Instant::now();
            let ran = sh("echo said; sleep 20 &", None, &Limits { drain: Duration::from_millis(300), ..LIMITS });
            assert_eq!(ran.out, b"said\n");
            assert!(began.elapsed() < Duration::from_secs(10));
        }
    }
}
