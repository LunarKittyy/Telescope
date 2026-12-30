//! One Telescope per user (telescope.single_instance): the lock later launches find, raising the running window, and
//! `telescope --action` handing an action to the running copy. The socket, the messages and the control key are
//! the Python app's, so either one's `--action` reaches the other.

use telescope_core::i18n::Fields;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use telescope_core::hush::Early;
use telescope_core::i18n::tr;

/// The single-instance port (update_guard.INSTANCE_PORT) everywhere but Linux, which uses a per-user abstract Unix socket.
pub const INSTANCE_PORT: u16 = 47823;
const ACTION: &[u8] = b"action:";
const RAISE: &[u8] = b"raise:";
/// `telescope mcp` opening a connection that stays: `mcp:{"key": ...}` and a newline, answered with a line `{"ok": ...}`, after which both
/// sides send one JSON-RPC message per line.
const MCP: &[u8] = b"mcp:";
const MAX_REQUEST: usize = 16384;

/// Where the lock lives (update_guard.instance_address).
#[derive(Clone, Debug, PartialEq)]
pub enum Address {
    /// An abstract Unix socket name, without the leading NUL.
    Abstract(String),
    Port(u16),
}

impl Address {
    /// The real app's, or a dev profile's own so it runs next to it.
    pub fn for_profile(dev: bool) -> Address {
        // Only Linux has abstract sockets, so anywhere else one would never bind and the app would quit at start
        if cfg!(target_os = "linux") {
            Address::Abstract(instance_name(uid(), dev))
        } else {
            Address::Port(INSTANCE_PORT + u16::from(dev))
        }
    }

    /// This copy's. A dev profile gets one per folder (Python has one for every dev profile): telescope-rs keeps its
    /// settings in a profile of its own until it replaces the Python app, and two of those, or one next to the
    /// Python dev desktop, mustn't take each other for the running copy.
    pub fn current() -> Address {
        let Some(folder) = telescope_core::config::dev_profile() else { return Address::for_profile(false) };
        // A symlink to the profile is the same profile: they share the settings folder and its crash marker
        let folder = folder.canonicalize().unwrap_or(folder);
        let digest = ring::digest::digest(&ring::digest::SHA256, folder.to_string_lossy().as_bytes());
        let tag = u16::from_be_bytes([digest.as_ref()[0], digest.as_ref()[1]]);
        match Address::for_profile(true) {
            Address::Abstract(name) => Address::Abstract(format!("{name}-{}", &hex(digest.as_ref())[..8])),
            // Above the real app's port and the Python dev profile's
            Address::Port(port) => Address::Port(port + 2 + tag % 1000),
        }
    }
}

/// Test runs only: a name that scopes `sole_user_of`'s claim, and leaves the Python dev profile out of it.
pub const CLAIM_SCOPE_ENV: &str = "TELESCOPE_CLAIM_SCOPE";

/// Whether this is the only copy using a name every copy on this kind of profile shares (the virtual mic's source), and if so keeps it that way for as
/// long as this process runs: profiles each have a lock of their own, while Python's dev profiles all share one, which counts too.
pub fn sole_user_of(name: &str) -> bool {
    // A test run sets this to claim in a name of its own, so a dev desktop running on the same machine doesn't count as another user
    let scope = std::env::var(CLAIM_SCOPE_ENV).ok().filter(|v| !v.is_empty());
    let Some(scope) = scope else {
        let shared = telescope_core::config::dev_profile().is_some().then(|| Address::for_profile(true));
        return sole_user_at(&Address::Abstract(format!("telescope-{}-shared-{name}", uid())), shared.as_ref());
    };
    sole_user_at(&Address::Abstract(format!("telescope-{}-shared-{name}-{scope}", uid())), None)
}

fn sole_user_at(claim: &Address, python: Option<&Address>) -> bool {
    if python.is_some_and(held_elsewhere) {
        return false;
    }
    match Lock::bind(claim) {
        Ok(lock) => {
            std::mem::forget(lock);
            true
        }
        Err(_) => false,
    }
}

#[cfg(unix)]
fn uid() -> u32 {
    // SAFETY: getuid has no preconditions and can't fail
    unsafe { libc::getuid() }
}

#[cfg(not(unix))]
fn uid() -> u32 {
    0
}

pub(crate) fn instance_name(uid: u32, dev: bool) -> String {
    format!("telescope-{uid}{}", if dev { "-dev" } else { "" })
}

/// Who is running this copy, so a shared port never raises another user's window.
pub fn user_token() -> String {
    // An empty variable counts as unset, as Python's `or` does
    let set = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let user = set("USERNAME").or_else(|| set("USER")).unwrap_or_else(|| {
        if cfg!(unix) { uid().to_string() } else { String::new() }
    });
    token_of(&user, &windows_session())
}

/// The first 16 hex digits of sha256("user\0session").
fn token_of(user: &str, session: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, format!("{user}\0{session}").as_bytes());
    hex(digest.as_ref())[..16].to_string()
}

#[cfg(windows)]
fn windows_session() -> String {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
    }
    let mut session = 0u32;
    // SAFETY: session points at a live u32 for the call
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } != 0 { session.to_string() } else { String::new() }
}

#[cfg(not(windows))]
fn windows_session() -> String {
    String::new()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A connection to or from the lock.
pub enum Conn {
    #[cfg(unix)]
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Unix(std::os::unix::net::UnixStream),
    Tcp(std::net::TcpStream),
}

impl Conn {
    fn set_timeout(&self, t: Option<Duration>) {
        match self {
            #[cfg(unix)]
            Conn::Unix(s) => {
                let _ = s.set_read_timeout(t);
                let _ = s.set_write_timeout(t);
            }
            Conn::Tcp(s) => {
                let _ = s.set_read_timeout(t);
                let _ = s.set_write_timeout(t);
            }
        }
    }

    /// Another handle on the same connection, for reading on one thread and writing on another.
    pub fn try_clone(&self) -> std::io::Result<Conn> {
        Ok(match self {
            #[cfg(unix)]
            Conn::Unix(s) => Conn::Unix(s.try_clone()?),
            Conn::Tcp(s) => Conn::Tcp(s.try_clone()?),
        })
    }

    /// Writes wait this long, or for ever, whatever reads do. A connection is one socket, so this holds for every handle made by try_clone.
    pub fn set_write_wait(&self, t: Option<Duration>) {
        match self {
            #[cfg(unix)]
            Conn::Unix(s) => drop(s.set_write_timeout(t)),
            Conn::Tcp(s) => drop(s.set_write_timeout(t)),
        }
    }

    /// Ends the connection both ways, which also wakes a read that is waiting on another handle.
    pub fn close(&self) {
        match self {
            #[cfg(unix)]
            Conn::Unix(s) => drop(s.shutdown(std::net::Shutdown::Both)),
            Conn::Tcp(s) => drop(s.shutdown(std::net::Shutdown::Both)),
        }
    }

    fn shutdown_write(&self) {
        match self {
            #[cfg(unix)]
            Conn::Unix(s) => drop(s.shutdown(std::net::Shutdown::Write)),
            Conn::Tcp(s) => drop(s.shutdown(std::net::Shutdown::Write)),
        }
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(unix)]
            Conn::Unix(s) => s.read(buf),
            Conn::Tcp(s) => s.read(buf),
        }
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            #[cfg(unix)]
            Conn::Unix(s) => s.write(buf),
            Conn::Tcp(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn connect(address: &Address, timeout: Duration) -> std::io::Result<Conn> {
    let conn = match address {
        #[cfg(target_os = "linux")]
        Address::Abstract(name) => {
            use std::os::linux::net::SocketAddrExt;
            let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
            Conn::Unix(std::os::unix::net::UnixStream::connect_addr(&addr)?)
        }
        #[cfg(not(target_os = "linux"))]
        Address::Abstract(_) => return Err(ErrorKind::Unsupported.into()),
        Address::Port(port) => Conn::Tcp(std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], *port).into(), timeout)?),
    };
    conn.set_timeout(Some(timeout));
    Ok(conn)
}

/// The held lock: dropping it lets the next copy take it.
pub enum Lock {
    #[cfg(target_os = "linux")]
    Unix(std::os::unix::net::UnixListener),
    Tcp(std::net::TcpListener),
}

impl Lock {
    fn bind(address: &Address) -> std::io::Result<Lock> {
        match address {
            #[cfg(target_os = "linux")]
            Address::Abstract(name) => {
                use std::os::linux::net::SocketAddrExt;
                let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
                Ok(Lock::Unix(std::os::unix::net::UnixListener::bind_addr(&addr)?))
            }
            #[cfg(not(target_os = "linux"))]
            Address::Abstract(_) => Err(ErrorKind::Unsupported.into()),
            // Two copies can't share the port: std doesn't set SO_REUSEADDR on Windows, and on a BSD it doesn't let two listeners in
            Address::Port(port) => Ok(Lock::Tcp(std::net::TcpListener::bind(("127.0.0.1", *port))?)),
        }
    }

    fn accept(&self) -> std::io::Result<Conn> {
        match self {
            #[cfg(target_os = "linux")]
            Lock::Unix(l) => l.accept().map(|(s, _)| Conn::Unix(s)),
            Lock::Tcp(l) => l.accept().map(|(s, _)| Conn::Tcp(s)),
        }
    }
}

/// Whether something holds the lock at address now (the guard's another_copy_running), letting go of it at once.
pub fn held_elsewhere(address: &Address) -> bool {
    Lock::bind(address).is_err()
}

/// What a start found (acquire_single_instance).
pub enum Acquired {
    /// This copy holds the lock.
    Lock(Lock),
    /// The running copy was asked to show itself.
    Raised,
    /// Another user's Telescope holds it (a shared port).
    OtherUser,
    /// Something that isn't a Telescope answering holds it, or one that's stuck.
    Taken,
}

/// How long a new copy waits in all for one that said it's on its way out, longer than that one waits for a photo a camera is taking.
const LEAVING_WAIT: Duration = Duration::from_secs(90);

/// Set once this copy's window has gone while the process still has things to finish.
static LEAVING: AtomicBool = AtomicBool::new(false);

/// From here on a later launch waits for this process to end and takes over, rather than asking it to show a window.
pub fn leaving() {
    LEAVING.store(true, Ordering::SeqCst);
}

/// The lock, or what happened asking the copy that has it to show itself. wait: keep trying this long first, for a
/// relaunch after an update while the old copy exits.
pub fn acquire(address: &Address, wait: Duration) -> Acquired {
    acquire_within(address, wait, LEAVING_WAIT)
}

fn acquire_within(address: &Address, wait: Duration, leaving_wait: Duration) -> Acquired {
    let began = Instant::now();
    let deadline = began + wait;
    loop {
        match Lock::bind(address) {
            Ok(lock) => return Acquired::Lock(lock),
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(250)),
            Err(_) => break,
        }
    }
    let mut asked = ask(address);
    let (mut leaving, mut since, said) = (asked.1, began, asked.0 == b"wait");
    let mut ended: Option<Instant> = None;
    loop {
        match asked.0.as_slice() {
            b"ok" => return Acquired::Raised,
            b"other" => return Acquired::OtherUser,
            b"wait" => {
                if asked.1 != leaving {
                    // Another launch took over meanwhile and is on its way out too: that one gets its own time
                    (leaving, since) = (asked.1, Instant::now());
                }
                // Only the process that said just now that it's still leaving, so never a launch that took over
                if since.elapsed() >= leaving_wait && ended.is_none() {
                    if !leaving.is_some_and(end_stuck) {
                        return Acquired::Taken;
                    }
                    ended = Some(Instant::now());
                }
            }
            // No answer before anyone said it's leaving; after that it may be ending just now
            _ if !said || since.elapsed() >= leaving_wait + ENDED_WAIT => return Acquired::Taken,
            _ => {}
        }
        if ended.is_some_and(|at| at.elapsed() >= ENDED_WAIT) {
            return Acquired::Taken;
        }
        if let Ok(lock) = Lock::bind(address) {
            return Acquired::Lock(lock);
        }
        std::thread::sleep(Duration::from_millis(100));
        asked = ask(address);
    }
}

/// How long the lock of a copy that was ended may take to come free.
const ENDED_WAIT: Duration = Duration::from_secs(10);

/// Ends a copy that closed its window long ago and still runs, with nothing left to lose. False where that can't be done.
#[cfg(target_os = "linux")]
fn end_stuck(pid: i32) -> bool {
    log::warn!("The Telescope before this one is stuck closing, ending it");
    // SAFETY: kill takes two numbers
    unsafe { libc::kill(pid, libc::SIGKILL) };
    true
}

#[cfg(not(target_os = "linux"))]
fn end_stuck(_pid: i32) -> bool {
    false
}

/// The process at the other end, if it's another one of this user's.
#[cfg(target_os = "linux")]
fn holder(conn: &Conn) -> Option<i32> {
    use std::os::fd::AsRawFd;
    let Conn::Unix(conn) = conn else { return None };
    let mut peer = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: the socket is open, and `peer` has room for the `size` bytes asked for
    let told = unsafe { libc::getsockopt(conn.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut peer).cast(), &mut size) } == 0;
    (told && peer.pid > 1 && peer.uid == uid() && peer.pid != std::process::id() as i32).then_some(peer.pid)
}

#[cfg(not(target_os = "linux"))]
fn holder(_conn: &Conn) -> Option<i32> {
    None
}

/// What the copy that has the lock answers a raise with, empty when it doesn't, and which process that is where the system says.
fn ask(address: &Address) -> (Vec<u8>, Option<i32>) {
    let mut reply = [0u8; 5];
    let (mut got, mut from) = (0, None);
    if let Ok(mut c) = connect(address, Duration::from_secs(2)) {
        from = holder(&c);
        let mut msg = RAISE.to_vec();
        msg.extend_from_slice(user_token().as_bytes());
        if c.write_all(&msg).is_ok() {
            while got < reply.len() {
                match c.read(&mut reply[got..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got += n,
                }
            }
        }
    }
    (reply[..got].to_vec(), from)
}

/// What to tell someone whose start didn't get the lock (_other_user_notice, _port_taken_notice): (title, text).
pub fn notice(acquired: &Acquired, address: &Address) -> Option<(String, String)> {
    match acquired {
        Acquired::OtherUser => Some((tr("Telescope is already running"),
                                     tr("Telescope is already running for another user on this computer. Close it there, then open it again here."))),
        Acquired::Taken => {
            let place = match address {
                Address::Port(port) => tr("port {port}").field("port", port.to_string()),
                Address::Abstract(_) => tr("a local socket"),
            };
            Some((tr("Telescope can't start"),
                  tr("Telescope couldn't start because something else is holding its single-instance lock ({where}), or another Telescope is stuck. Close that program, or restart the computer, then open Telescope again.")
                      .field("where", &place)))
        }
        _ => None,
    }
}

/// Where the running copy keeps the key `--action` has to send: next to the settings, so another account on the
/// computer (which can reach the socket too) can't drive this one's controls.
pub fn control_key_path(config_file: &Path) -> PathBuf {
    config_file.parent().unwrap_or(Path::new(".")).join(".control-key")
}

/// A new key for this run, readable only by this user; None if it couldn't be written (then --action can't work).
pub fn write_control_key(path: &Path) -> Option<String> {
    let mut raw = [0u8; 32];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut raw).ok()?;
    let key = hex(ring::digest::digest(&ring::digest::SHA256, &raw).as_ref());
    let written = (|| -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // A new file gets the mode below; an old one would keep its own
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(path)?.write_all(key.as_bytes())
    })();
    match written {
        Ok(()) => Some(key),
        Err(e) => {
            log::error!("Couldn't write the key for telescope --action: {e}");
            None
        }
    }
}

/// For `telescope --action`: hands request ({"action", "params"} or {"list": true}) to the running copy. Returns
/// (ok, text to print).
pub fn send_action(address: &Address, key_path: &Path, request: &Value) -> (bool, String) {
    send_action_within(address, key_path, request, Duration::from_secs(8))
}

fn send_action_within(address: &Address, key_path: &Path, request: &Value, wait: Duration) -> (bool, String) {
    let not_running = || (false, tr("Telescope isn't running."));
    let Ok(key) = std::fs::read(key_path) else { return not_running() };
    let mut body = request.clone();
    body["key"] = json!(String::from_utf8_lossy(&key).trim());
    let mut payload = ACTION.to_vec();
    payload.extend_from_slice(body.to_string().as_bytes());
    let Ok(mut c) = connect(address, wait) else { return not_running() };
    if c.write_all(&payload).is_err() {
        return not_running();
    }
    c.shutdown_write();
    let mut reply = Vec::new();
    let mut chunk = [0u8; 65536];
    while reply.len() < 1 << 20 {
        match c.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => reply.extend_from_slice(&chunk[..n]),
            // It runs, but its window is held up or has others to answer first
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => return (false, tr("Telescope didn't answer in time.")),
            Err(_) => return not_running(),
        }
    }
    match serde_json::from_slice::<Value>(&reply) {
        Ok(answer) if answer.get("ok").and_then(Value::as_bool).is_some() && answer.get("text").is_some() => {
            let text = answer["text"].as_str().map_or_else(|| answer["text"].to_string(), str::to_string);
            (answer["ok"].as_bool().unwrap_or(false), text)
        }
        _ => (false, tr("Telescope didn't understand the request. Is the running Telescope an older version? Update Telescope to use --action.")),
    }
}

/// hmac.compare_digest: equal, taking as long whatever the first difference.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn read_request(conn: &mut Conn, first: &[u8]) -> Option<Value> {
    let mut data = first.to_vec();
    // A client that trickles bytes mustn't hold up every later raise
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut chunk = [0u8; 4096];
    while data.len() < MAX_REQUEST {
        if Instant::now() > deadline {
            return None;
        }
        match conn.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => data.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            Err(_) => return None,
        }
    }
    serde_json::from_slice::<Value>(&data[ACTION.len()..]).ok().filter(Value::is_object)
}

/// What the lock answers one connection with (listen_for_raise's body): raise:<user token> brings the window up;
/// action:<json> carrying control_key runs on_action and sends back its {"ok", "text"}.
pub fn answer(conn: &mut Conn, on_raise: &dyn Fn(), on_action: Option<&dyn Fn(Value) -> Value>, control_key: Option<&str>) {
    answer_with(conn, on_raise, on_action, None, control_key);
}

/// What a connection that stays open (`telescope mcp`) is given once it is let in: it runs on a thread of its own with the connection
/// and the bytes that came in after the handshake line, which are the start of what the connection says.
pub type McpServe = Box<dyn FnOnce(Conn, Vec<u8>) + Send>;

/// How long a `mcp:` handshake line may take to arrive in full, and how long it may get.
const MCP_HANDSHAKE_WAIT: Duration = Duration::from_secs(3);
const MCP_HANDSHAKE_MAX: usize = 4096;

/// Whether an MCP connection is let in now: the thing that serves it, or the reason it isn't.
pub type McpOpen = dyn Fn() -> Result<McpServe, String> + Send;

/// answer, and mcp:<json with control_key> too: the same key check, then the connection is handed over to a thread of its own, so
/// raises and `--action` carry on being answered while it stays open.
pub fn answer_with(conn: &mut Conn, on_raise: &dyn Fn(), on_action: Option<&dyn Fn(Value) -> Value>, on_mcp: Option<&McpOpen>,
                   control_key: Option<&str>) {
    answer_as(&LEAVING, conn, on_raise, on_action, on_mcp, control_key);
}

/// answer_with for a copy that is on its way out when leaving says so.
fn answer_as(leaving: &AtomicBool, conn: &mut Conn, on_raise: &dyn Fn(), on_action: Option<&dyn Fn(Value) -> Value>,
             on_mcp: Option<&McpOpen>, control_key: Option<&str>) {
    if let Some(asked) = read_asked(conn) {
        answer_asked(leaving, conn, asked, on_raise, on_action, on_mcp, control_key);
    }
}

/// What a connection asks for, all of it read.
enum Asked {
    Raise(Vec<u8>),
    /// None when it isn't a request.
    Action(Option<Value>),
    /// The handshake line, and what came in after it.
    Mcp(Vec<u8>, Vec<u8>),
}

/// None when it says nothing known, or not all of it in time.
fn read_asked(conn: &mut Conn) -> Option<Asked> {
    let first = read_first(conn)?;
    if first.starts_with(MCP) || (!first.is_empty() && MCP.starts_with(&first)) {
        // A connection may deliver the handshake in pieces (always can on TCP, the port lock's)
        return read_mcp_handshake(conn, &first).map(|(line, after)| Asked::Mcp(line, after));
    }
    if first.starts_with(ACTION) {
        return Some(Asked::Action(read_request(conn, &first)));
    }
    first.starts_with(RAISE).then(|| Asked::Raise(first[RAISE.len()..].to_vec()))
}

/// Whether an action request carries this user's key.
fn has_key(request: &Value, control_key: Option<&str>) -> bool {
    control_key.is_some_and(|key| same(request.get("key").and_then(Value::as_str).unwrap_or("").as_bytes(), key.as_bytes()))
}

/// The first words of a connection; None when it says nothing in time.
fn read_first(conn: &mut Conn) -> Option<Vec<u8>> {
    conn.set_timeout(Some(Duration::from_secs(1)));
    let mut first = vec![0u8; 4096];
    let n = conn.read(&mut first).ok()?;
    first.truncate(n);
    Some(first)
}

/// answer_as for a connection that has said what it wants.
fn answer_asked(leaving: &AtomicBool, conn: &mut Conn, asked: Asked, on_raise: &dyn Fn(), on_action: Option<&dyn Fn(Value) -> Value>,
                on_mcp: Option<&McpOpen>, control_key: Option<&str>) {
    let reply: Vec<u8> = match asked {
        Asked::Mcp(line, after) => return answer_mcp(conn, &line, after, on_mcp, control_key),
        Asked::Action(request) => match (request, on_action, control_key) {
            (Some(_), Some(_), None) => json!({"ok": false, "text": tr("Telescope couldn't write the key --action needs next to its settings when it started. Restart it.")}),
            (Some(mut request), Some(run), key) if has_key(&request, key) => {
                request.as_object_mut().map(|o| o.remove("key"));
                run(request)
            }
            _ => json!({"ok": false, "text": tr("Telescope rejected the request because it didn't come from this user's Telescope command.")}),
        }.to_string().into_bytes(),
        // Another user's Telescope, on a port both users can reach
        Asked::Raise(user) if user != user_token().as_bytes() => b"other".to_vec(),
        // Its window has gone: the new copy waits for the lock instead
        Asked::Raise(_) if leaving.load(Ordering::SeqCst) => b"wait".to_vec(),
        Asked::Raise(_) => {
            on_raise();
            // Tells the new copy a Telescope answered, not some other program holding the lock
            b"ok".to_vec()
        }
    };
    let _ = conn.write_all(&reply);
}

/// The handshake line after `mcp:` and whatever came in after its newline, read until the line is whole. None when it never is in time,
/// grows too long or the other end goes.
fn read_mcp_handshake(conn: &mut Conn, first: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut data = first.to_vec();
    let deadline = Instant::now() + MCP_HANDSHAKE_WAIT;
    let mut chunk = [0u8; 1024];
    loop {
        if data.len() >= MCP.len() {
            if !data.starts_with(MCP) {
                return None;
            }
            if let Some(end) = data.iter().position(|b| *b == b'\n') {
                return Some((data[MCP.len()..end].to_vec(), data[end + 1..].to_vec()));
            }
        }
        if data.len() >= MCP_HANDSHAKE_MAX || Instant::now() >= deadline {
            return None;
        }
        match conn.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => data.extend_from_slice(&chunk[..n]),
        }
    }
}

fn answer_mcp(conn: &mut Conn, line: &[u8], after: Vec<u8>, on_mcp: Option<&McpOpen>, control_key: Option<&str>) {
    let say = |conn: &mut Conn, ok: bool, text: &str| {
        let _ = conn.write_all(format!("{}\n", json!({"ok": ok, "text": text})).as_bytes());
    };
    let sent = serde_json::from_slice::<Value>(line).ok().and_then(|r| r.get("key").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    match (on_mcp, control_key) {
        (None, _) => say(conn, false, "This Telescope has no MCP server."),
        (Some(_), None) => say(conn, false, "Telescope couldn't write the key the MCP command needs next to its settings when it started. Restart it."),
        (Some(open), Some(key)) if same(sent.as_bytes(), key.as_bytes()) => match open() {
            Err(why) => say(conn, false, &why),
            Ok(serve) => {
                say(conn, true, "");
                conn.set_timeout(None);
                if let Ok(theirs) = conn.try_clone() {
                    let _ = std::thread::Builder::new().name("mcp-client".into()).spawn(move || serve(theirs, after));
                }
            }
        },
        _ => say(conn, false, "Telescope rejected the request because it didn't come from this user's Telescope command."),
    }
}

/// Why an MCP connection couldn't be opened.
#[derive(Debug, PartialEq)]
pub enum McpRefused {
    /// Nothing answers: Telescope isn't running.
    NotRunning,
    /// Telescope answered and said no, with why (the MCP server is off, another user's key).
    Said(String),
}

/// For `telescope mcp`: a connection that stays open to the running copy's MCP server, past the key check. Reads on it
/// wait for ever, since a model can take its time.
pub fn connect_mcp(address: &Address, key_path: &Path) -> Result<Conn, McpRefused> {
    let Ok(key) = std::fs::read(key_path) else { return Err(McpRefused::NotRunning) };
    let Ok(mut c) = connect(address, Duration::from_secs(8)) else { return Err(McpRefused::NotRunning) };
    let mut payload = MCP.to_vec();
    payload.extend_from_slice(json!({"key": String::from_utf8_lossy(&key).trim()}).to_string().as_bytes());
    payload.push(b'\n');
    if c.write_all(&payload).is_err() {
        return Err(McpRefused::NotRunning);
    }
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while line.len() < 4096 {
        match c.read(&mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => line.push(byte[0]),
            _ => return Err(McpRefused::Said("Telescope didn't understand the request. Is the running Telescope an older version? Update Telescope to use MCP.".into())),
        }
    }
    match serde_json::from_slice::<Value>(&line) {
        Ok(answer) if answer["ok"] == true => {
            c.set_timeout(None);
            Ok(c)
        }
        Ok(answer) => Err(McpRefused::Said(answer["text"].as_str().unwrap_or("Telescope rejected the request.").to_string())),
        Err(_) => Err(McpRefused::Said("Telescope didn't understand the request. Is the running Telescope an older version? Update Telescope to use MCP.".into())),
    }
}

/// Answers later launches on a thread of its own until the lock is dropped with the process.
pub fn listen(lock: Lock, on_raise: impl Fn() + Send + 'static, on_action: impl Fn(Value) -> Value + Send + 'static,
              control_key: Option<String>) {
    serve(move || lock.accept(), on_raise, on_action, control_key);
}

/// listen, and the MCP server's connections too.
pub fn listen_with_mcp(lock: Lock, on_raise: impl Fn() + Send + 'static, on_action: impl Fn(Value) -> Value + Send + 'static,
                       on_mcp: impl Fn() -> Result<McpServe, String> + Send + 'static, control_key: Option<String>) {
    serve_with(move || lock.accept(), on_raise, on_action, Some(Box::new(on_mcp)), control_key);
}

/// listen's thread: a connection that fails to come in doesn't stop the ones after it.
fn serve(accept: impl FnMut() -> std::io::Result<Conn> + Send + 'static, on_raise: impl Fn() + Send + 'static,
         on_action: impl Fn(Value) -> Value + Send + 'static, control_key: Option<String>) {
    serve_with(accept, on_raise, on_action, None, control_key);
}

/// How many connections may be in the middle of saying what they want. Telescope's own say it at once, so nobody's own is near it.
const MAX_WAITING: usize = 32;

/// The connections that haven't said all they want yet, oldest first.
#[derive(Clone, Default)]
struct Waiting(Arc<Mutex<VecDeque<(u64, Conn)>>>);

/// A connection's place in Waiting, given up when dropped.
struct Place(Waiting, u64);

impl Waiting {
    /// With all places taken, the one that has waited longest is let go.
    fn add(&self, number: u64, conn: Conn) -> Place {
        let mut waiting = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if waiting.len() >= MAX_WAITING {
            if let Some((_, oldest)) = waiting.pop_front() {
                oldest.close();
            }
        }
        waiting.push_back((number, conn));
        Place(self.clone(), number)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.0.lock().unwrap_or_else(|e| e.into_inner()).retain(|(number, _)| *number != self.1);
    }
}

fn serve_with(mut accept: impl FnMut() -> std::io::Result<Conn> + Send + 'static, on_raise: impl Fn() + Send + 'static,
              on_action: impl Fn(Value) -> Value + Send + 'static, on_mcp: Option<Box<McpOpen>>, control_key: Option<String>) {
    // An action waits for the window, up to seconds while it is busy. A new start asks for less long than that, so it isn't kept behind one
    let (later, actions) = std::sync::mpsc::channel::<(Conn, Asked, Vec<Early>)>();
    let key = control_key.clone();
    std::thread::Builder::new().name("remote-actions".into()).spawn(move || {
        for (mut conn, asked, closed) in actions {
            answer_asked(&LEAVING, &mut conn, asked, &|| {}, Some(&on_action), None, key.as_deref());
            drop(closed);
        }
    }).expect("couldn't start the remote actions thread");
    // Each connection is read on a thread of its own, so one that takes its time holds nobody up
    let (on_raise, on_mcp, waiting) = (Arc::new(Mutex::new(on_raise)), Arc::new(Mutex::new(on_mcp)), Waiting::default());
    let answer = move |mut conn: Conn, place: Place, later: Sender<(Conn, Asked, Vec<Early>)>| {
        let Some(asked) = read_asked(&mut conn) else { return };
        drop(place);
        let key = control_key.as_deref();
        match asked {
            Asked::Action(Some(request)) if has_key(&request, key) => {
                // Mute and Blur now work at once, also behind an action the window takes seconds to get to
                let closed = crate::shortcuts::arrived(&request);
                drop(later.send((conn, Asked::Action(Some(request)), closed)));
            }
            Asked::Mcp(line, after) => answer_mcp(&mut conn, &line, after, on_mcp.lock().unwrap_or_else(|e| e.into_inner()).as_deref(), key),
            asked => answer_asked(&LEAVING, &mut conn, asked, &|| on_raise.lock().unwrap_or_else(|e| e.into_inner())(), Some(&|_| Value::Null), None, key),
        }
    };
    let answer = Arc::new(answer);
    let mut number = 0;
    std::thread::Builder::new().name("single-instance".into()).spawn(move || loop {
        let Ok(conn) = accept() else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let Ok(other) = conn.try_clone() else { continue };
        number += 1;
        let (place, answer, later) = (waiting.add(number, other), answer.clone(), later.clone());
        drop(std::thread::Builder::new().name("instance-asked".into()).spawn(move || answer(conn, place, later)));
    }).expect("couldn't start the single-instance thread");
}

/// --action's words as a request: the id, then name=value settings (action_request).
pub fn action_request(words: &[String]) -> Result<Value, String> {
    let (id, rest) = words.split_first().ok_or("--action needs an action id")?;
    let mut params = serde_json::Map::new();
    for word in rest {
        match word.split_once('=') {
            Some((name, value)) if !name.is_empty() => {
                params.insert(name.into(), json!(value));
            }
            _ => return Err(format!("'{word}' isn't NAME=VALUE")),
        }
    }
    Ok(json!({"action": id, "params": params}))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A mic source goes by one name on every dev profile, and each Rust profile has its own lock
    #[cfg(target_os = "linux")]
    #[test]
    fn a_shared_name_has_one_user_at_a_time() {
        let name = |what: &str| Address::Abstract(format!("telescope-test-{}-{what}", std::process::id()));
        let (claim, python) = (name("claim"), name("python"));
        let running = Lock::bind(&python).unwrap();
        assert!(!sole_user_at(&claim, Some(&python)), "a Python dev desktop is running");
        drop(running);
        assert!(sole_user_at(&claim, Some(&python)));
        assert!(!sole_user_at(&claim, Some(&python)), "another Rust profile holds it now");
        assert!(sole_user_at(&name("other"), None), "the real app's name has no dev lock to ask about");
    }
    fn test_address(name: &str) -> Address {
        if cfg!(target_os = "linux") {
            Address::Abstract(format!("telescope-test-{}-{name}", std::process::id()))
        } else {
            free_port()
        }
    }

    fn free_port() -> Address {
        Address::Port(telescope_core::testing::free_port())
    }

    #[test]
    fn a_copy_on_its_way_out_is_waited_for_instead_of_raised() {
        let address = test_address("leaving");
        let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        let raised = Arc::new(Mutex::new(0));
        let count = raised.clone();
        let old = std::thread::spawn(move || {
            let mut conn = lock.accept().unwrap();
            answer_as(&AtomicBool::new(true), &mut conn, &move || *count.lock().unwrap() += 1, None, None, None);
            drop(conn);
            // Still busy finishing up
            std::thread::sleep(Duration::from_millis(400));
        });
        let got = acquire(&address, Duration::ZERO);
        old.join().unwrap();
        assert!(matches!(got, Acquired::Lock(_)));
        assert_eq!(*raised.lock().unwrap(), 0);
    }

    /// This test's program again as another copy at `name`: "stuck" closed its window and never ends, "waits" is a launch that waits for it.
    #[cfg(target_os = "linux")]
    fn another_copy(name: &str, role: &str) -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", "single_instance::tests::launches_waiting_for_a_stuck_copy_end_that_one_only"])
            .env("TELESCOPE_TEST_COPY", format!("{role} {name}")).stdout(std::process::Stdio::null()).spawn().unwrap()
    }

    #[cfg(target_os = "linux")]
    fn be_that_copy(role: &str, address: &Address) -> ! {
        let leaves = role == "stuck";
        let lock = match if leaves { acquire(address, Duration::ZERO) } else { acquire_within(address, Duration::ZERO, Duration::from_millis(1500)) } {
            Acquired::Lock(lock) => lock,
            Acquired::Raised => std::process::exit(3),
            _ => std::process::exit(4),
        };
        loop {
            answer_as(&AtomicBool::new(leaves), &mut lock.accept().unwrap(), &|| {}, None, None, None);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn launches_waiting_for_a_stuck_copy_end_that_one_only() {
        if let Ok(copy) = std::env::var("TELESCOPE_TEST_COPY") {
            let (role, name) = copy.split_once(' ').unwrap();
            be_that_copy(role, &Address::Abstract(name.into()));
        }
        let address = test_address("stuck");
        let Address::Abstract(name) = &address else { unreachable!() };
        let mut stuck = another_copy(name, "stuck");
        let began = Instant::now();
        while ask(&address) != (b"wait".to_vec(), Some(stuck.id() as i32)) {
            assert!(began.elapsed() < Duration::from_secs(20), "it never held the lock");
            std::thread::sleep(Duration::from_millis(20));
        }
        let began = Instant::now();
        let mut launches = [(); 3].map(|()| another_copy(name, "waits"));
        let left = |launches: &mut [std::process::Child]| launches.iter_mut().filter_map(|l| l.try_wait().unwrap()).map(|s| s.code()).collect::<Vec<_>>();
        while left(&mut launches).len() < 2 && began.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let (took, codes, gone, last) = (began.elapsed(), left(&mut launches), stuck.try_wait().unwrap().is_some(), ask(&address));
        for copy in launches.iter_mut().chain([&mut stuck]) {
            let _ = copy.kill();
            let _ = copy.wait();
        }
        assert_eq!(codes, [Some(3), Some(3)], "the others showed the one that took over");
        assert_eq!(last.0, b"ok", "which is still there");
        assert!(launches.iter().any(|l| Some(l.id() as i32) == last.1) && gone);
        assert!(took >= Duration::from_millis(1500), "the stuck one had its time first");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_copy_never_ends_itself() {
        let address = test_address("own");
        let _lock = Lock::bind(&address).unwrap();
        assert_eq!(holder(&connect(&address, Duration::from_secs(2)).unwrap()), None);
    }

    #[test]
    fn a_launch_that_loses_the_takeover_raises_the_winner() {
        let address = test_address("two-waiting");
        let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        let raised = Arc::new(Mutex::new(0));
        let count = raised.clone();
        let holder = std::thread::spawn(move || {
            // First the copy on its way out, then the other launch that took over from it
            for leaving in [true, false] {
                let mut conn = lock.accept().unwrap();
                let count = count.clone();
                answer_as(&AtomicBool::new(leaving), &mut conn, &move || *count.lock().unwrap() += 1, None, None, None);
            }
        });
        assert!(matches!(acquire(&address, Duration::ZERO), Acquired::Raised));
        holder.join().unwrap();
        assert_eq!(*raised.lock().unwrap(), 1);
    }

    #[test]
    fn a_start_while_an_action_runs_shows_the_running_window() {
        let address = test_address("busy");
        let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        let (began, begins) = std::sync::mpsc::channel();
        // The window is busy, so the action waits for it up to 5 s (RemoteActions::handle)
        listen(lock, || {}, move |_| {
            let _ = began.send(());
            std::thread::sleep(Duration::from_secs(4));
            json!({"ok": true, "text": ""})
        }, Some("key".into()));
        let mut action = connect(&address, Duration::from_secs(8)).unwrap();
        action.write_all(br#"action:{"key":"key","action":"x"}"#).unwrap();
        action.shutdown_write();
        begins.recv_timeout(Duration::from_secs(5)).unwrap();
        let got = acquire(&address, Duration::ZERO);
        assert!(notice(&got, &address).is_none(), "the start said: {:?}", notice(&got, &address));
    }

    /// A running copy at a test address: how many raises reached it, and the actions, as they arrived.
    struct Running {
        address: Address,
        raised: Arc<Mutex<u32>>,
        actions: Arc<Mutex<Vec<Value>>>,
        dir: PathBuf,
    }

    impl Running {
        fn with_key(name: &str, key: impl FnOnce(&Path) -> Option<String>) -> Running {
            Running::at(test_address(name), name, key, |accept| accept())
        }

        /// accept stands between the listener and the lock, for what it would do to a connection coming in.
        fn at(address: Address, name: &str, key: impl FnOnce(&Path) -> Option<String>,
              mut accept: impl FnMut(&dyn Fn() -> std::io::Result<Conn>) -> std::io::Result<Conn> + Send + 'static) -> Running {
            let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
            let (raised, actions) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(Vec::new())));
            let dir = telescope_core::testing::scratch_dir(&format!("si-{name}"));
            let control_key = key(&control_key_path(&dir.join("telescope_config.json")));
            let (r, a) = (raised.clone(), actions.clone());
            serve(move || accept(&|| lock.accept()), move || {
                std::thread::sleep(Duration::from_millis(30)); // the answer waits for the window to have been raised
                *r.lock().unwrap() += 1;
            }, move |request| {
                a.lock().unwrap().push(request);
                json!({"ok": true, "text": "Torch: on"})
            }, control_key);
            Running { address, raised, actions, dir }
        }

        fn new(name: &str) -> Running {
            Running::with_key(name, write_control_key)
        }

        fn key_path(&self) -> PathBuf {
            control_key_path(&self.dir.join("telescope_config.json"))
        }

        fn raises(&self) -> u32 {
            *self.raised.lock().unwrap()
        }

        /// What it answers these bytes with, all of it.
        fn says(&self, words: &[u8]) -> Vec<u8> {
            let mut c = connect(&self.address, Duration::from_secs(5)).unwrap();
            c.write_all(words).unwrap();
            let mut reply = Vec::new();
            c.read_to_end(&mut reply).expect("it closes the connection, this read doesn't time out");
            reply
        }

        fn raise(&self) -> Vec<u8> {
            self.says(&[RAISE, user_token().as_bytes()].concat())
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A running copy with an MCP server that answers every line with its length, and may be switched off.
    struct McpRunning {
        run: Running,
    }

    fn mcp_running(name: &str, on: Arc<std::sync::atomic::AtomicBool>) -> McpRunning {
        let address = test_address(name);
        let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        let dir = telescope_core::testing::scratch_dir(&format!("si-{name}"));
        let key = write_control_key(&control_key_path(&dir.join("telescope_config.json")));
        let raised = Arc::new(Mutex::new(0));
        let r = raised.clone();
        serve_with(move || lock.accept(), move || *r.lock().unwrap() += 1, |_| json!({"ok": true, "text": "action"}), Some(Box::new(move || {
            if !on.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("MCP is off".to_string());
            }
            Ok(Box::new(|conn: Conn, after: Vec<u8>| {
                let mut writer = conn.try_clone().unwrap();
                for line in std::io::BufRead::lines(std::io::BufReader::new(std::io::Read::chain(std::io::Cursor::new(after), conn))).map_while(Result::ok) {
                    let _ = writeln!(writer, "{}", line.len());
                }
            }) as McpServe)
        })), key);
        McpRunning { run: Running { address, raised, actions: Arc::default(), dir } }
    }

    #[test]
    fn an_mcp_connection_stays_open_and_the_lock_still_answers_raises_meanwhile() {
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let server = mcp_running("mcp-stays", on);
        let mut conn = connect_mcp(&server.run.address, &server.run.key_path()).expect("let in");
        conn.write_all(b"hello\n").unwrap();
        let mut got = [0u8; 2];
        conn.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"5\n");
        assert_eq!(server.run.raise(), b"ok", "a raise is answered while the MCP connection is open");
        conn.write_all(b"again!!\n").unwrap();
        conn.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"7\n", "and the connection is still the same one");
        assert_eq!(server.run.raises(), 1);
    }

    #[test]
    fn an_mcp_connection_needs_the_key_and_is_turned_away_with_a_reason_while_off() {
        let on = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = mcp_running("mcp-refused", on.clone());
        assert_eq!(connect_mcp(&server.run.address, &server.run.key_path()).err(), Some(McpRefused::Said("MCP is off".into())));
        on.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(connect_mcp(&server.run.address, &server.run.key_path()).is_ok(), "switched on, the next try gets in");
        let wrong = server.run.says(b"mcp:{\"key\":\"nope\"}\n");
        assert!(String::from_utf8_lossy(&wrong).contains("rejected the request"), "{}", String::from_utf8_lossy(&wrong));
        let missing = server.run.says(b"mcp:\n");
        assert!(String::from_utf8_lossy(&missing).contains("rejected the request"));
        // Not running at all
        assert_eq!(connect_mcp(&test_address("mcp-nobody"), &server.run.key_path()).err(), Some(McpRefused::NotRunning));
        assert_eq!(connect_mcp(&server.run.address, &server.run.dir.join("no-key")).err(), Some(McpRefused::NotRunning));
    }

    #[test]
    fn a_handshake_that_arrives_in_pieces_still_gets_in_and_what_follows_it_is_kept() {
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let server = mcp_running("mcp-pieces", on);
        let key = std::fs::read_to_string(server.run.key_path()).unwrap();
        let line = format!("mcp:{}\nfirst\n", json!({"key": key.trim()}));
        let mut conn = connect(&server.run.address, Duration::from_secs(5)).unwrap();
        // Split inside the prefix, inside the JSON and right after the newline, with a pause between each
        let (a, rest) = line.as_bytes().split_at(2);
        let (b, rest) = rest.split_at(9);
        let newline = rest.iter().position(|c| *c == b'\n').unwrap() + 1;
        let (c, d) = rest.split_at(newline);
        for piece in [a, b, c, d] {
            conn.write_all(piece).unwrap();
            conn.flush().unwrap();
            std::thread::sleep(Duration::from_millis(60));
        }
        let mut reply = Vec::new();
        let mut byte = [0u8; 1];
        while conn.read(&mut byte).map(|n| n == 1).unwrap_or(false) && byte[0] != b'\n' {
            reply.push(byte[0]);
        }
        assert_eq!(serde_json::from_slice::<Value>(&reply).unwrap()["ok"], json!(true), "{}", String::from_utf8_lossy(&reply));
        let mut got = [0u8; 2];
        conn.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"5\n", "the line sent after the handshake was read, not dropped");
    }

    #[test]
    fn a_handshake_that_never_ends_is_dropped() {
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let server = mcp_running("mcp-endless", on);
        let mut conn = connect(&server.run.address, Duration::from_secs(5)).unwrap();
        conn.write_all(&[MCP, &vec![b'x'; MCP_HANDSHAKE_MAX]].concat()).unwrap();
        let mut reply = Vec::new();
        // Closed on us, which with bytes left unread can show as a reset
        let _ = conn.read_to_end(&mut reply);
        assert!(reply.is_empty(), "{}", String::from_utf8_lossy(&reply));
        assert!(connect_mcp(&server.run.address, &server.run.key_path()).is_ok(), "and the next connection is served");
    }

    #[test]
    fn a_copy_without_an_mcp_server_says_so() {
        let run = Running::new("no-mcp");
        let reply = run.says(&[MCP, b"{\"key\":\"x\"}\n"].concat());
        assert!(String::from_utf8_lossy(&reply).contains("no MCP server"), "{}", String::from_utf8_lossy(&reply));
        assert_eq!(connect_mcp(&run.address, &run.key_path()).err(), Some(McpRefused::Said("This Telescope has no MCP server.".into())));
    }

    #[test]
    fn a_running_telescope_answers_a_raise_with_ok() {
        let run = Running::new("answers");
        assert_eq!(run.raise(), b"ok");
        assert_eq!(run.raises(), 1);
    }

    #[test]
    fn listen_for_raise_invokes_callback_and_closes_connection() {
        let run = Running::new("closes");
        let mut c = connect(&run.address, Duration::from_secs(5)).unwrap();
        c.write_all(&[RAISE, user_token().as_bytes()].concat()).unwrap();
        let mut reply = [0u8; 2];
        c.read_exact(&mut reply).unwrap();
        assert_eq!(&reply, b"ok");
        assert_eq!(run.raises(), 1, "raised before it answered");
        assert_eq!(c.read(&mut reply).unwrap(), 0, "and closed after");
    }

    #[test]
    fn listen_for_raise_ignores_wrong_message_and_timeouts() {
        let run = Running::new("wrong");
        assert_eq!(run.says(b"other"), b"");
        assert_eq!(run.raises(), 0);
        assert_eq!(run.raise(), b"ok", "still listening");
    }

    #[test]
    fn a_mute_behind_an_action_that_waits_for_the_window_works_at_once() {
        let hush = Arc::new(telescope_core::hush::Hush::default());
        telescope_core::hush::offer(&hush, &[("test.behind", "off")]);
        let address = test_address("behind");
        let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        let key = control_key_path(&telescope_core::testing::scratch_dir("si-behind").join("telescope_config.json"));
        let (busy, started) = std::sync::mpsc::channel();
        let (free, window) = std::sync::mpsc::channel::<()>();
        serve(move || lock.accept(), || {}, move |request| {
            if request["action"] == "test.slow" {
                busy.send(()).unwrap();
                let _ = window.recv_timeout(Duration::from_secs(20));
            }
            json!({"ok": true, "text": ""})
        }, write_control_key(&key));
        let ask = |action: &'static str| {
            let (address, key) = (address.clone(), key.clone());
            std::thread::spawn(move || send_action_within(&address, &key, &json!({"action": action}), Duration::from_secs(20)))
        };
        let slow = ask("test.slow");
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        let mute = ask("test.behind");
        let end = Instant::now() + Duration::from_secs(10);
        while !hush.hushed() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(hush.hushed() && !mute.is_finished(), "closed while the window is still busy with the one before");
        free.send(()).unwrap();
        assert!(slow.join().unwrap().0 && mute.join().unwrap().0);
    }

    #[test]
    fn a_connection_that_fails_to_come_in_doesnt_stop_the_listener() {
        let mut tries = 0;
        let run = Running::at(test_address("accept-fails"), "accept-fails", write_control_key, move |accept| {
            tries += 1;
            if tries == 1 { Err(ErrorKind::TimedOut.into()) } else { accept() }
        });
        assert_eq!(run.raise(), b"ok");
    }

    #[test]
    fn a_silent_connection_does_not_stop_later_raises() {
        // Anything on this machine that connects and says nothing used to block the listener for good
        let run = Running::new("silent-peer");
        let silent = connect(&run.address, Duration::from_secs(5)).unwrap();
        assert_eq!(run.raise(), b"ok");
        drop(silent);
    }

    #[test]
    fn a_shortcut_and_a_second_start_are_answered_at_once_while_other_programs_keep_the_line_open() {
        // The port is what Windows and macOS use
        for (name, address) in [("line-open", test_address("line-open")), ("line-open-port", free_port())] {
            let run = Running::at(address, name, write_control_key, |accept| accept());
            let beginnings: [&[u8]; 4] = [b"", b"act", ACTION, MCP];
            let quiet: Vec<Conn> = (0..3 * MAX_WAITING).map(|n| {
                let mut c = connect(&run.address, Duration::from_secs(5)).unwrap();
                let _ = c.write_all(beginnings[n % beginnings.len()]);
                c
            }).collect();
            let began = Instant::now();
            assert_eq!(send_action(&run.address, &run.key_path(), &json!({"action": "torch"})), (true, "Torch: on".into()));
            assert_eq!(ask(&run.address).0, b"ok");
            assert_eq!(run.raises(), 1);
            assert!(began.elapsed() < Duration::from_secs(1), "{name} took {:?}", began.elapsed());
            drop(quiet);
        }
    }

    #[test]
    fn a_new_connection_takes_the_place_of_the_one_that_waited_longest() {
        let run = Running::new("places");
        let mut quiet: Vec<Conn> = (0..=MAX_WAITING).map(|_| connect(&run.address, Duration::from_millis(300)).unwrap()).collect();
        assert_eq!(quiet[0].read(&mut [0]).unwrap(), 0, "let go");
        assert!(quiet[1].read(&mut [0]).is_err(), "still has its place");
    }

    #[cfg(unix)]
    #[test]
    fn a_reset_connection_does_not_stop_later_raises() {
        use std::os::fd::AsRawFd;
        let run = Running::at(free_port(), "reset", write_control_key, |accept| accept());
        let Conn::Tcp(rude) = connect(&run.address, Duration::from_secs(5)).unwrap() else { panic!("a port") };
        let linger = libc::linger { l_onoff: 1, l_linger: 0 };
        // SAFETY: the socket is open and linger is the size given
        let set = unsafe { libc::setsockopt(rude.as_raw_fd(), libc::SOL_SOCKET, libc::SO_LINGER, (&raw const linger).cast(), size_of::<libc::linger>() as u32) };
        assert_eq!(set, 0);
        std::thread::sleep(Duration::from_millis(200)); // the listener is waiting in its read
        drop(rude); // sends a reset
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(run.raise(), b"ok");
    }

    #[test]
    fn the_listener_only_raises_for_the_same_user() {
        let run = Running::new("other-user");
        assert_eq!(run.says(&[RAISE, b"0000000000000000"].concat()), b"other");
        assert_eq!(run.raises(), 0);
    }

    #[test]
    fn another_users_telescope_on_a_shared_port_answers_other() {
        let address = test_address("shared-port");
        let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        std::thread::spawn(move || {
            let mut conn = lock.accept().unwrap();
            let _ = conn.read(&mut [0u8; 64]);
            conn.write_all(b"other").unwrap();
        });
        let acquired = acquire(&address, Duration::ZERO);
        assert!(matches!(acquired, Acquired::OtherUser));
        assert!(notice(&acquired, &address).unwrap().1.contains("another user"));
    }

    #[test]
    fn a_linux_lock_is_per_user_and_a_second_copy_of_the_same_user_gets_ok() {
        let run = Running::new("second-copy");
        let second = acquire(&run.address, Duration::ZERO);
        assert!(matches!(second, Acquired::Raised));
        assert!(notice(&second, &run.address).is_none(), "the second copy just goes");
        assert_eq!(run.raises(), 1);
        assert!(matches!(acquire(&test_address("second-copy-another-user"), Duration::ZERO), Acquired::Lock(_)), "a different user's name binds alongside");
        let other_users = instance_name(4242424, false);
        assert!(other_users.starts_with("telescope-4242424"));
        if cfg!(target_os = "linux") {
            assert_eq!(Address::for_profile(false), Address::Abstract(instance_name(uid(), false)));
            assert_ne!(Address::for_profile(false), Address::Abstract(other_users));
        }
    }

    #[test]
    fn an_action_reaches_the_running_copy_with_its_key() {
        let run = Running::new("action");
        let request = json!({"action": "camera.torch", "params": {"mode": "on"}});
        assert_eq!(send_action(&run.address, &run.key_path(), &request), (true, "Torch: on".into()));
        assert_eq!(*run.actions.lock().unwrap(), [request], "the key isn't passed on");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(run.key_path()).unwrap().permissions()) & 0o077, 0, "nobody else can read it");
    }

    #[test]
    fn an_action_without_the_right_key_is_turned_down() {
        let run = Running::new("action-no-key");
        std::fs::write(run.key_path(), "not-the-key").unwrap();
        let (ok, text) = send_action(&run.address, &run.key_path(), &json!({"action": "camera.torch"}));
        assert!(!ok && text.contains("rejected the request"), "{text}");
        assert!(run.actions.lock().unwrap().is_empty());
    }

    #[test]
    fn an_action_with_nothing_running() {
        let dir = telescope_core::testing::scratch_dir("si-idle").join("new");
        assert_eq!(send_action(&test_address("idle"), &dir.join("no-key"), &json!({"list": true})), (false, "Telescope isn't running.".into()));
    }

    #[test]
    fn an_action_for_one_that_is_too_busy_doesnt_say_it_isnt_running() {
        let address = test_address("busy");
        let Acquired::Lock(_lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        let key_path = telescope_core::testing::scratch_dir("si-busy").join(".control-key");
        std::fs::write(&key_path, "k").unwrap();
        let answer = send_action_within(&address, &key_path, &json!({"list": true}), Duration::from_millis(100));
        assert_eq!(answer, (false, "Telescope didn't answer in time.".into()));
    }

    #[test]
    fn a_raise_still_works_next_to_actions() {
        let run = Running::new("raise-and-action");
        assert!(send_action(&run.address, &run.key_path(), &json!({"action": "x"})).0);
        assert_eq!(run.raise(), b"ok");
    }

    #[test]
    fn an_action_when_the_key_couldnt_be_written() {
        let run = Running::with_key("action-unwritten", |path| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "old-run").unwrap();
            None
        });
        let (ok, text) = send_action(&run.address, &run.key_path(), &json!({"action": "x"}));
        assert!(!ok && text.contains("Restart it"), "{text}");
    }

    #[test]
    fn a_second_start_raises_the_first_and_actions_need_the_key() {
        let address = test_address("raise");
        let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        let raised = Arc::new(Mutex::new(0));
        let r = raised.clone();
        let dir = telescope_core::testing::scratch_dir("si").join("new");
        let key_path = control_key_path(&dir.join("telescope_config.json"));
        let key = write_control_key(&key_path);
        assert_eq!(key.as_ref().map(String::len), Some(64));
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&key_path).unwrap().permissions()) & 0o777, 0o600);
        listen(lock, move || *r.lock().unwrap() += 1, |req| json!({"ok": true, "text": format!("ran {}", req["action"].as_str().unwrap_or(""))}), key);
        assert!(matches!(acquire(&address, Duration::ZERO), Acquired::Raised));
        assert_eq!(*raised.lock().unwrap(), 1);
        let request = action_request(&["camera.torch".into(), "mode=on".into()]).unwrap();
        assert_eq!(request, json!({"action": "camera.torch", "params": {"mode": "on"}}));
        assert_eq!(send_action(&address, &key_path, &request), (true, "ran camera.torch".into()));
        // A key that isn't this run's is turned down
        std::fs::write(&key_path, "0".repeat(64)).unwrap();
        let (ok, text) = send_action(&address, &key_path, &request);
        assert!(!ok && text.contains("rejected the request"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(send_action(&address, &key_path, &request), (false, "Telescope isn't running.".into()));
    }

    #[test]
    fn nothing_listening_means_not_running_and_bad_words_are_refused() {
        let address = test_address("none");
        let dir = telescope_core::testing::scratch_dir("si-none");
        let key_path = dir.join(".control-key");
        std::fs::write(&key_path, "k").unwrap();
        assert_eq!(send_action(&address, &key_path, &json!({"list": true})), (false, "Telescope isn't running.".into()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(action_request(&["a".into(), "novalue".into()]), Err("'novalue' isn't NAME=VALUE".into()));
        assert_eq!(action_request(&["a".into(), "=x".into()]), Err("'=x' isn't NAME=VALUE".into()));
    }

    #[test]
    fn a_lock_that_answers_nothing_says_so_and_a_relaunch_waits_for_the_old_copy() {
        let address = test_address("silent");
        let Acquired::Lock(lock) = acquire(&address, Duration::ZERO) else { panic!("no lock") };
        // Something holding the lock that isn't a Telescope: it accepts and closes without a word
        let silent = std::thread::spawn(move || {
            if let Ok(conn) = lock.accept() {
                drop(conn);
            }
            std::thread::sleep(Duration::from_millis(300));
        });
        assert!(matches!(acquire(&address, Duration::ZERO), Acquired::Taken));
        assert!(notice(&Acquired::Taken, &address).unwrap().1.contains("single-instance lock"));
        // The old copy lets go within the wait: the new one gets the lock
        assert!(matches!(acquire(&address, Duration::from_secs(5)), Acquired::Lock(_)));
        silent.join().unwrap();
    }

    // What Python's user_token() makes of the same names (sha256 of "user\0session", 16 hex digits), so either app's raise is the other's
    #[test]
    fn the_user_token_is_the_one_python_makes() {
        assert_eq!(token_of("alice", ""), "bfebef88e4b36874");
        assert_eq!(token_of("win", ""), "20ac7ff5c3b32ba5");
        assert_eq!(token_of("bob", ""), "fa73b451489b2b37");
        // A Windows session number goes in after a NUL, as Python's f"{user}\0{session}" has it
        assert_ne!(token_of("alice", "1"), token_of("alice", ""));
    }

    #[test]
    fn the_address_is_per_user_and_apart_for_a_dev_profile() {
        let (real, dev) = (Address::for_profile(false), Address::for_profile(true));
        assert_ne!(real, dev);
        if cfg!(target_os = "linux") {
            assert_eq!(dev, Address::Abstract(format!("telescope-{}-dev", uid())));
        } else {
            assert_eq!((real, dev), (Address::Port(INSTANCE_PORT), Address::Port(INSTANCE_PORT + 1)), "only Linux has abstract sockets");
        }
        assert_eq!(user_token().len(), 16);
    }
}
