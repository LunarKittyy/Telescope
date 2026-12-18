//! The adb commands this source runs. The app says which adb that is and looks after its server on Windows.

use super::protocol::{self, Camera, Device};
use std::collections::VecDeque;
use std::io::Read;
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
const MAX_OUTPUT: u64 = 256 << 10;
const LOG_LINES: usize = 30;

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
        let read = |pipe: Option<Box<dyn Read + Send>>| std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = (&mut pipe).take(MAX_OUTPUT).read_to_end(&mut out);
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            String::from_utf8_lossy(&out).into_owned()
        });
        let out = read(child.stdout.take().map(|p| Box::new(p) as _));
        let err = read(child.stderr.take().map(|p| Box::new(p) as _));
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline && !open.stopped() => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    // The readers aren't joined: a server adb started could still hold the pipes
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("adb {} didn't finish", args.first().unwrap_or(&"")));
                }
            }
        };
        let text = out.join().unwrap_or_default() + &err.join().unwrap_or_default();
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

    /// Puts the server on the phone under a name of its own. The server deletes it as it ends.
    fn push(&self, serial: &str, local: &Path, remote: &str, open: &OpenStop) -> Result<(), String> {
        let local = local.to_str().ok_or("the settings folder's path isn't text")?;
        self.run(Some(serial), &["push", local, remote], PUSH_TIME, open).map(drop)
    }

    pub fn cameras(&self, serial: &str, local: &Path, open: &OpenStop) -> Result<Vec<Camera>, String> {
        let (_, remote) = remote_name();
        self.push(serial, local, &remote, open)?;
        let mut args = server_args(&remote);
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

    /// Starts the server with these options and a forward to it. Both end when the Server drops.
    pub fn start(&self, serial: &str, local: &Path, options: &[String], open: &OpenStop) -> Result<Server, String> {
        let (scid, remote) = remote_name();
        self.push(serial, local, &remote, open)?;
        let out = self.run(Some(serial), &["forward", "tcp:0", &format!("localabstract:scrcpy_{scid:08x}")], SHORT_TIME, open)?;
        let port: u16 = out.trim().lines().last().and_then(|l| l.trim().parse().ok()).ok_or("adb gave no port")?;
        let mut server = Server { adb: *self, serial: serial.into(), port, child: None, log: Arc::default() };
        let mut args = server_args(&remote);
        args.extend([format!("scid={scid:08x}"), "tunnel_forward=true".into(), "audio=false".into(), "control=false".into(),
                     "video_source=camera".into()]);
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

/// The session id and the server's file on the phone for one run.
fn remote_name() -> (u32, String) {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u32).unwrap_or_default();
    let scid = (now ^ std::process::id().rotate_left(16)).wrapping_add(COUNT.fetch_add(1, Ordering::Relaxed)) & 0x7fff_ffff;
    (scid, format!("/data/local/tmp/telescope-scrcpy-{scid:08x}.jar"))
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
    child: Option<Child>,
    log: Arc<Mutex<VecDeque<String>>>,
}

impl Server {
    /// A server nothing started, for a test that stands in for the phone.
    #[cfg(test)]
    pub(super) fn standing_in(port: u16) -> Server {
        Server { adb: Adb { find: || None, serve: || () }, serial: String::new(), port, child: None, log: Arc::default() }
    }

    pub fn ended(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None)))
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
        // A phone that's gone takes its forwards along. This tidies up after one that's still there
        let _ = self.adb.run(Some(&self.serial), &["forward", "--remove", &format!("tcp:{}", self.port)], SHORT_TIME, &OpenStop::default());
    }
}

/// The server as a file in folder, for adb to push.
pub fn server_file(folder: &Path) -> Result<PathBuf, String> {
    let path = folder.join(format!("scrcpy-server-v{}", protocol::VERSION));
    if std::fs::read(&path).is_ok_and(|have| have == SERVER) {
        return Ok(path);
    }
    let part = path.with_extension("part");
    std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&part, SERVER)).and_then(|()| std::fs::rename(&part, &path))
        .map_err(|e| format!("couldn't write the server file: {e}"))?;
    Ok(path)
}

#[cfg(test)]
pub(super) fn server_bytes() -> &'static [u8] {
    SERVER
}
