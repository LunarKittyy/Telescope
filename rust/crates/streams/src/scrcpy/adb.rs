//! The adb commands this source runs. The app says which adb that is and looks after its server on Windows.

use super::protocol::{self, Camera, Device};
use std::collections::VecDeque;
use std::io::Read;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::media::OpenStop;

const SERVER: &[u8] = include_bytes!("../../scrcpy/scrcpy-server-v5.1");
const LIST_TIME: Duration = Duration::from_secs(15);
const PUSH_TIME: Duration = Duration::from_secs(20);
const SHORT_TIME: Duration = Duration::from_secs(5);
/// What a command may say before the rest is dropped.
const MAX_OUTPUT: usize = 256 << 10;
const LOG_LINES: usize = 30;
/// How long output may still take after a command ended.
const DRAIN_TIME: Duration = Duration::from_millis(500);
/// The server's file on the phone, one for each use. The next try overwrites what a pulled cable left behind.
const CAMERA_FILE: &str = "/data/local/tmp/telescope-scrcpy.jar";
const LIST_FILE: &str = "/data/local/tmp/telescope-scrcpy-list.jar";
const MIC_FILE: &str = "/data/local/tmp/telescope-scrcpy-mic.jar";

#[derive(Clone, Copy)]
pub struct Adb {
    /// The adb the app uses for phones, None when there's none.
    pub find: fn() -> Option<PathBuf>,
    /// Makes sure adb's server runs the way the app wants it, before a command starts one of its own.
    pub serve: fn(),
}

impl Adb {
    fn command(&self, serial: Option<&str>, args: &[&str]) -> Result<Command, String> {
        let exe = (self.find)().ok_or("adb not found")?;
        (self.serve)();
        let mut command = Command::new(exe);
        if let Some(serial) = serial {
            command.args(["-s", serial]);
        }
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW
            command.creation_flags(0x0800_0000);
        }
        Ok(command)
    }

    /// The command's output, both streams. It's killed after timeout or once open is stopped.
    fn run(&self, serial: Option<&str>, args: &[&str], timeout: Duration, open: &OpenStop) -> Result<String, String> {
        let mut child = self.command(serial, args)?.spawn().map_err(|e| format!("adb couldn't run: {e}"))?;
        let out = Pipe::read(child.stdout.take());
        let err = Pipe::read(child.stderr.take());
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline && !open.stopped() => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("adb {} didn't finish", args.first().unwrap_or(&"")));
                }
            }
        };
        // A helper the command left behind can hold the pipes open. What has arrived by then is enough
        let drained = Instant::now() + DRAIN_TIME;
        while !(out.thread.is_finished() && err.thread.is_finished()) && Instant::now() < drained && !open.stopped() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = out.text() + &err.text();
        if status.success() { Ok(text) } else { Err(text.trim().lines().last().unwrap_or("adb failed").to_string()) }
    }

    pub fn devices(&self, open: &OpenStop) -> Result<Vec<Device>, String> {
        Ok(protocol::parse_devices(&self.run(None, &["devices", "-l"], SHORT_TIME, open)?))
    }

    /// Brings back a wireless phone adb dropped, by its `host:port`.
    pub fn reconnect(&self, serial: &str, open: &OpenStop) {
        // An entry left "offline" by a dropped link is never retried by adb and blocks a fresh connect
        let _ = self.run(None, &["disconnect", serial], SHORT_TIME, open);
        let _ = self.run(None, &["connect", serial], SHORT_TIME, open);
    }

    /// The phone's own serial, the same over USB and whatever address Wi-Fi gives it.
    pub fn hardware_id(&self, serial: &str, open: &OpenStop) -> Option<String> {
        protocol::hardware_id(&self.run(Some(serial), &["shell", "getprop ro.serialno"], SHORT_TIME, open).ok()?)
    }

    /// Where the phone with this hardware id says it takes Wireless debugging connections now.
    pub fn advertised(&self, id: &str, open: &OpenStop) -> Option<String> {
        protocol::advertised(&self.run(None, &["mdns", "services"], SHORT_TIME, open).ok()?, id)
    }

    /// Puts the server on the phone under a name of its own. The server deletes it as it ends.
    fn push(&self, serial: &str, local: &Path, remote: &str, open: &OpenStop) -> Result<(), String> {
        let local = local.to_str().ok_or("the settings folder's path isn't text")?;
        self.run(Some(serial), &["push", local, remote], PUSH_TIME, open).map(drop)
    }

    pub fn cameras(&self, serial: &str, local: &Path, open: &OpenStop) -> Result<Vec<Camera>, String> {
        self.push(serial, local, LIST_FILE, open)?;
        let mut args = server_args(LIST_FILE);
        args.push("list_camera_sizes=true".into());
        let mut words = vec!["shell"];
        words.extend(args.iter().map(String::as_str));
        let output = self.run(Some(serial), &words, LIST_TIME, open)?;
        let cameras = protocol::parse_cameras(&output);
        if cameras.is_empty() {
            return Err(server_error(output.lines()));
        }
        Ok(cameras)
    }

    /// How the phone is held right now, when it can tell.
    pub fn held(&self, serial: &str, open: &OpenStop) -> Option<u32> {
        let out = self.run(Some(serial), &["shell", "dumpsys window | grep -m1 mProposedRotation"], SHORT_TIME, open).ok()?;
        protocol::parse_held(&out)
    }

    /// Whether Telescope's own app on the phone has a camera open.
    pub fn telescope_has_camera(&self, serial: &str, open: &OpenStop) -> bool {
        let words = ["shell", "dumpsys media.camera | sed -n '/Active Camera Clients/,/Allowed user/p'"];
        self.run(Some(serial), &words, SHORT_TIME, open).is_ok_and(|out| protocol::telescope_among(&out))
    }

    /// Starts the camera's server with these options and a forward to it. Both end when the Server drops.
    pub fn start(&self, serial: &str, local: &Path, options: &[String], open: &OpenStop) -> Result<Server, String> {
        let mut all = vec!["audio=false".to_string(), "video_source=camera".into()];
        all.extend_from_slice(options);
        self.launch(serial, local, CAMERA_FILE, &all, open)
    }

    /// Starts a server that sends the phone's microphone, uncompressed, and nothing else.
    pub fn start_mic(&self, serial: &str, local: &Path, open: &OpenStop) -> Result<Server, String> {
        let options = ["video=false", "audio=true", "audio_source=mic", "audio_codec=raw"].map(String::from);
        self.launch(serial, local, MIC_FILE, &options, open)
    }

    fn launch(&self, serial: &str, local: &Path, remote: &str, options: &[String], open: &OpenStop) -> Result<Server, String> {
        let scid = session_id();
        self.push(serial, local, remote, open)?;
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|l| l.local_addr()).map_err(|e| format!("no free port: {e}"))?.port();
        // Made before the forward: adb can have made it even when its command was stopped before saying so
        let mut server = Server { adb: *self, serial: serial.into(), port, forwarded: true, child: None, log: Arc::default() };
        self.run(Some(serial), &["forward", &format!("tcp:{port}"), &format!("localabstract:scrcpy_{scid:08x}")], SHORT_TIME, open)?;
        let mut args = server_args(remote);
        args.extend([format!("scid={scid:08x}"), "tunnel_forward=true".into(), "control=false".into()]);
        args.extend_from_slice(options);
        let mut words = vec!["shell"];
        words.extend(args.iter().map(String::as_str));
        let mut child = self.command(Some(serial), &words)?.spawn().map_err(|e| format!("adb couldn't run: {e}"))?;
        keep_lines(child.stdout.take(), server.log.clone());
        keep_lines(child.stderr.take(), server.log.clone());
        server.child = Some(child);
        Ok(server)
    }
}

/// What one of a command's pipes has said so far.
struct Pipe {
    said: Arc<Mutex<Vec<u8>>>,
    thread: std::thread::JoinHandle<()>,
}

impl Pipe {
    fn read(pipe: Option<impl Read + Send + 'static>) -> Pipe {
        let said: Arc<Mutex<Vec<u8>>> = Arc::default();
        let kept = said.clone();
        let thread = std::thread::spawn(move || {
            let Some(mut pipe) = pipe else { return };
            let mut chunk = [0; 4096];
            while let Ok(count @ 1..) = pipe.read(&mut chunk) {
                let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
                let room = MAX_OUTPUT.saturating_sub(kept.len());
                kept.extend_from_slice(&chunk[..count.min(room)]);
            }
        });
        Pipe { said, thread }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.said.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }
}

/// A name for one run's socket, apart from any other run's.
fn session_id() -> u32 {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u32).unwrap_or_default();
    (now ^ std::process::id().rotate_left(16)).wrapping_add(COUNT.fetch_add(1, Ordering::Relaxed)) & 0x7fff_ffff
}

fn server_args(remote: &str) -> Vec<String> {
    vec![format!("CLASSPATH={remote}"), "app_process".into(), "/".into(), "com.genymobile.scrcpy.Server".into(), protocol::VERSION.into()]
}

/// The line that says what went wrong, or the last thing said.
fn server_error<'a>(lines: impl Iterator<Item = &'a str> + Clone) -> String {
    lines.clone().find(|l| l.contains("ERROR:")).or_else(|| lines.filter(|l| !l.trim().is_empty()).last())
        .unwrap_or("the server said nothing").trim().to_string()
}

/// Keeps a pipe's newest lines, each cut short. A chatty server can't grow this without end.
fn keep_lines(pipe: Option<impl Read + Send + 'static>, log: Arc<Mutex<VecDeque<String>>>) {
    let Some(mut pipe) = pipe else { return };
    std::thread::spawn(move || {
        let (mut chunk, mut line) = ([0; 1024], Vec::new());
        while let Ok(count @ 1..) = pipe.read(&mut chunk) {
            for &byte in &chunk[..count] {
                if byte != b'\n' {
                    if line.len() < 500 {
                        line.push(byte);
                    }
                    continue;
                }
                let mut log = log.lock().unwrap_or_else(|e| e.into_inner());
                log.push_back(String::from_utf8_lossy(&line).trim_end().to_string());
                if log.len() > LOG_LINES {
                    log.pop_front();
                }
                line.clear();
            }
        }
    });
}

/// A running server and the forward to it.
pub struct Server {
    adb: Adb,
    serial: String,
    pub port: u16,
    /// Whether the forward may still be there.
    forwarded: bool,
    child: Option<Child>,
    log: Arc<Mutex<VecDeque<String>>>,
}

impl Server {
    /// A server nothing started, for a test that stands in for the phone.
    #[cfg(test)]
    pub(super) fn standing_in(port: u16) -> Server {
        Server { adb: Adb { find: || None, serve: || () }, serial: String::new(), port, forwarded: false, child: None, log: Arc::default() }
    }

    pub fn ended(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None)))
    }

    /// Removes the forward. A socket already through it stays connected.
    pub fn close_forward(&mut self) {
        // A phone that's gone takes its forwards along. This tidies up after one that's still there
        if std::mem::take(&mut self.forwarded) {
            let _ = self.adb.run(Some(&self.serial), &["forward", "--remove", &format!("tcp:{}", self.port)], SHORT_TIME, &OpenStop::default());
        }
    }

    pub fn error(&self) -> String {
        let log = self.log.lock().unwrap_or_else(|e| e.into_inner());
        server_error(log.iter().map(String::as_str))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.close_forward();
    }
}

/// The server as a file in folder, for adb to push.
pub fn server_file(folder: &Path) -> Result<PathBuf, String> {
    let path = folder.join(format!("scrcpy-server-v{}", protocol::VERSION));
    if std::fs::read(&path).is_ok_and(|have| have == SERVER) {
        return Ok(path);
    }
    // A name of its own: the camera and the mic can both be the first to write it
    let part = path.with_extension(format!("part{:08x}", session_id()));
    std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&part, SERVER)).and_then(|()| std::fs::rename(&part, &path))
        .map_err(|e| format!("couldn't write the server file: {e}"))?;
    Ok(path)
}

#[cfg(test)]
pub(super) fn server_bytes() -> &'static [u8] {
    SERVER
}
