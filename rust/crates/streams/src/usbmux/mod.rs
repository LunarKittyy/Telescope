//! A client for usbmuxd, the service that reaches programs on an iPhone over its USB cable: the usbmuxd daemon on Linux (and
//! macOS), Apple Mobile Device Service on Windows. It speaks the plist version of the protocol and isn't tied to one camera app.
//!
//! A packet is a 16 byte little-endian header (length with the header, version 1, message 8, tag) and an XML property list. A
//! Connect that succeeds turns that same connection into a plain byte pipe to the port on the phone.

use telescope_core::socket::DeadlineSocket;
use std::io::{self, Read};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use telescope_core::i18n::tr;
use telescope_core::media::OpenStop;
use telescope_core::names::clean_name;
use telescope_core::Value;

const HEADER_LEN: usize = 16;
const MAX_REPLY: usize = 1024 * 1024;
const PLIST_VERSION: u32 = 1;
const PLIST_MESSAGE: u32 = 8;
/// Apple Mobile Device Service listens here on Windows.
const WINDOWS_PORT: u16 = 27015;
const UNIX_PATH: &str = "/var/run/usbmuxd";
/// The phone's own service for what it is called.
const LOCKDOWN_PORT: u16 = 62078;
const NAME_TIME: Duration = Duration::from_secs(2);
/// How long to leave a service that can't be reached before trying again. Linux only runs it while an iPhone is plugged in.
const RETRY: Duration = Duration::from_secs(3);

// Result numbers of a Connect
const CONNECTED: i64 = 0;
const BAD_DEVICE: i64 = 2;
const REFUSED: i64 = 3;

/// Where the service listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Daemon {
    Unix(PathBuf),
    Tcp(SocketAddr),
}

impl Daemon {
    /// Whether the program behind this service is there. Only the Linux service is a program that may be missing, and it only runs while an iPhone is plugged in.
    pub(crate) fn installed(&self) -> bool {
        const PROGRAMS: [&str; 5] = ["/usr/sbin/usbmuxd", "/usr/bin/usbmuxd", "/sbin/usbmuxd", "/usr/local/sbin/usbmuxd", "/usr/local/bin/usbmuxd"];
        !cfg!(target_os = "linux") || *self != Self::Unix(UNIX_PATH.into()) || PROGRAMS.iter().any(|path| std::path::Path::new(path).exists())
    }

    /// This computer's, or the one in USBMUXD_SOCKET_ADDRESS ("UNIX:/path" or "host:port"), which libimobiledevice reads too.
    pub fn system() -> Self {
        if let Some(daemon) = std::env::var("USBMUXD_SOCKET_ADDRESS").ok().and_then(|text| Self::parse(&text)) {
            return daemon;
        }
        if cfg!(windows) {
            Self::Tcp(SocketAddr::from((Ipv4Addr::LOCALHOST, WINDOWS_PORT)))
        } else {
            Self::Unix(UNIX_PATH.into())
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.strip_prefix("UNIX:") {
            Some(path) => Some(Self::Unix(path.into())),
            None => text.to_socket_addrs().ok()?.next().map(Self::Tcp),
        }
    }

    fn dial(&self, deadline: Instant, open: &OpenStop) -> io::Result<DeadlineSocket> {
        match self {
            Self::Tcp(address) => DeadlineSocket::connect(*address, deadline, open),
            #[cfg(unix)]
            Self::Unix(path) => DeadlineSocket::connect_unix(path, deadline, open),
            #[cfg(not(unix))]
            Self::Unix(_) => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}

#[derive(Debug)]
pub enum Error {
    /// The service isn't running or isn't installed.
    Daemon(io::Error),
    /// No iPhone is plugged in.
    NoDevice,
    /// Nothing on the phone listens on the port.
    Refused,
    /// The exchange with the service failed, like a connection that closed on us.
    Failed(String),
    /// The service answered with something that isn't usbmuxd's protocol.
    Protocol(String),
}

impl Error {
    /// What the person can do about it. `refused` is for a phone whose app isn't listening.
    pub(crate) fn what_to_do(&self, refused: String) -> String {
        match self {
            // Linux only starts usbmuxd while an iPhone is plugged in, so a missing daemon may just be a missing cable
            Self::Daemon(_) if cfg!(windows) => tr("Plug in the iPhone. If it already is, check that iTunes or the Apple Devices app is installed."),
            Self::Daemon(_) => tr("Plug in the iPhone. If it already is, check that usbmuxd is installed."),
            Self::NoDevice => tr("Plug in the iPhone with a USB cable. Unlock it and tap Trust."),
            Self::Refused => refused,
            Self::Protocol(_) => tr("The USB service on this computer gave an answer that can't be used. Unplug the iPhone and plug it in again."),
            Self::Failed(_) => String::new(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Daemon(error) => write!(f, "usbmuxd can't be reached: {error}"),
            Self::NoDevice => f.write_str("no iPhone is connected by USB"),
            Self::Refused => f.write_str("the iPhone refused the connection"),
            Self::Failed(reason) | Self::Protocol(reason) => write!(f, "usbmuxd: {reason}"),
        }
    }
}

/// A phone on a cable.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Device {
    /// The service's number for it, which is new each time it's plugged in.
    pub id: i64,
    /// Its own identifier, which stays the same. Personal: saved with an added phone and never shown or logged.
    pub udid: String,
}

/// A connection to `port` on the first USB-connected iPhone that accepts one.
#[cfg(test)]
pub(crate) fn connect(daemon: &Daemon, port: u16, deadline: Instant, open: &OpenStop) -> Result<DeadlineSocket, Error> {
    connect_phone(daemon, None, port, deadline, open)
}

/// A connection to `port` on the iPhone with that udid, or else the first that accepts one.
pub(crate) fn connect_phone(daemon: &Daemon, udid: Option<&str>, port: u16, deadline: Instant, open: &OpenStop) -> Result<DeadlineSocket, Error> {
    let mut socket = daemon.dial(deadline, open).map_err(Error::Daemon)?;
    let reply = exchange(&mut socket, "ListDevices", "", deadline)?;
    let mut devices = usb_devices(&reply)?;
    drop(socket);
    devices.retain(|device| udid.is_none_or(|udid| device.udid == udid));
    let mut failure = Error::NoDevice;
    let count = devices.len();
    for (index, device) in devices.into_iter().enumerate() {
        // Each phone gets its share of what's left, so one that doesn't answer can't use up the time of the next
        let share = deadline.saturating_duration_since(Instant::now()) / u32::try_from(count - index).unwrap_or(u32::MAX);
        match tunnel(daemon, device.id, port, Instant::now() + share, open) {
            Ok(socket) => return Ok(socket),
            // A stop ends the whole search, not just this phone's turn
            Err(_) if open.stopped() => return Err(Error::Failed("stopped".into())),
            Err(error @ Error::Daemon(_)) => return Err(error),
            Err(error) => failure = error,
        }
    }
    Err(failure)
}

/// A pipe to `port` on one attached phone.
fn tunnel(daemon: &Daemon, device: i64, port: u16, deadline: Instant, open: &OpenStop) -> Result<DeadlineSocket, Error> {
    let mut socket = daemon.dial(deadline, open).map_err(Error::Daemon)?;
    // The port goes in network byte order
    let extra = format!("<key>DeviceID</key><integer>{device}</integer><key>PortNumber</key><integer>{}</integer>", port.to_be());
    let reply = exchange(&mut socket, "Connect", &extra, deadline)?;
    if reply["MessageType"].as_str() != Some("Result") {
        return Err(Error::Protocol("Connect: the reply isn't a Result".into()));
    }
    match reply["Number"].as_i64() {
        Some(CONNECTED) => Ok(socket),
        Some(REFUSED) => Err(Error::Refused),
        // The phone was unplugged after it was listed
        Some(BAD_DEVICE) => Err(Error::NoDevice),
        number => Err(Error::Protocol(format!("Connect failed with result {}", number.map_or_else(|| "missing".into(), |n| n.to_string())))),
    }
}

/// Whether someone tapped Trust for this computer on that phone, going by the pairing the service keeps. None when it won't say.
pub(crate) fn trusted(daemon: &Daemon, udid: &str, deadline: Instant, open: &OpenStop) -> Option<bool> {
    // A udid is letters, digits and dashes; anything else doesn't go into the request
    if !udid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let mut socket = daemon.dial(deadline, open).ok()?;
    let reply = exchange(&mut socket, "ReadPairRecord", &format!("<key>PairRecordID</key><string>{udid}</string>"), deadline).ok()?;
    // Only whether there is one: its keys are never decoded
    if reply.get("PairRecordData").is_some() {
        return Some(true);
    }
    reply["Number"].as_i64().filter(|&number| number != 0).map(|_| false)
}

/// The name its owner gave the phone, which its lockdown service tells without the phone trusting this computer.
pub(crate) fn device_name(daemon: &Daemon, device: i64, open: &OpenStop) -> Option<String> {
    let deadline = Instant::now() + NAME_TIME;
    let mut socket = tunnel(daemon, device, LOCKDOWN_PORT, deadline, open).ok()?;
    let body = plist_of("<key>Label</key><string>telescope</string><key>Request</key><string>GetValue</string><key>Key</key><string>DeviceName</string>");
    let request: Vec<u8> = u32::try_from(body.len()).ok()?.to_be_bytes().into_iter().chain(body.into_bytes()).collect();
    socket.write_all(&request, deadline).ok()?;
    let mut length = [0; 4];
    socket.until(deadline).read_exact(&mut length).ok()?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MAX_REPLY {
        return None;
    }
    let mut reply = vec![0; length];
    socket.until(deadline).read_exact(&mut reply).ok()?;
    let name = clean_name(plist(&reply)?["Value"].as_str()?);
    (!name.is_empty()).then_some(name)
}

/// What the service says about the cables.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Cable {
    Phones(Vec<Device>),
    /// The service can't be reached or went away.
    Missing,
    /// The service answered with something that can't be used.
    Broken,
}

/// Follows the service's own announcements until dropped, so nothing is asked over and over. Dialling registers each connection
/// with `open`, so dropping the watcher ends a read at once.
pub(crate) struct Watcher {
    open: OpenStop,
    /// Dropped with the watcher, which ends a wait to try again.
    _wake: mpsc::Sender<()>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.open.stop();
    }
}

/// Calls `changed` with the phones on a cable at the start and whenever that changes, on a thread of its own.
pub(crate) fn watch(daemon: Daemon, changed: impl FnMut(Cable) + Send + 'static) -> Watcher {
    watch_every(daemon, RETRY, changed)
}

fn watch_every(daemon: Daemon, retry: Duration, mut changed: impl FnMut(Cable) + Send + 'static) -> Watcher {
    let open = OpenStop::default();
    let (wake, woken) = mpsc::channel::<()>();
    let stop = open.clone();
    std::thread::spawn(move || {
        let mut told: Option<Cable> = None;
        let mut tell = |now: Cable| {
            if told.as_ref() != Some(&now) && !stop.stopped() {
                told = Some(now.clone());
                changed(now);
            }
        };
        while !stop.stopped() {
            let down = listen(&daemon, &stop, &mut tell);
            tell(down);
            if woken.recv_timeout(retry) != Err(mpsc::RecvTimeoutError::Timeout) {
                break;
            }
        }
    });
    Watcher { open, _wake: wake }
}

/// One Listen connection, until the service or the watcher ends it. What it returns is how that ended.
fn listen(daemon: &Daemon, open: &OpenStop, tell: &mut impl FnMut(Cable)) -> Cable {
    let deadline = Instant::now() + NAME_TIME;
    let Ok(mut socket) = daemon.dial(deadline, open) else { return Cable::Missing };
    match exchange(&mut socket, "Listen", "", deadline) {
        Ok(reply) if reply["Number"].as_i64() == Some(0) => {}
        Ok(_) | Err(Error::Protocol(_)) => return Cable::Broken,
        Err(_) => return Cable::Missing,
    }
    let mut devices: Vec<Device> = Vec::new();
    tell(Cable::Phones(devices.clone()));
    loop {
        let Some(event) = receive(&mut socket) else { return Cable::Missing };
        match event["MessageType"].as_str() {
            Some("Attached") => {
                if let Some(device) = usb_device(&event) {
                    devices.retain(|d| d.id != device.id && (device.udid.is_empty() || d.udid != device.udid));
                    devices.push(device);
                }
            }
            Some("Detached") => devices.retain(|d| Some(d.id) != event["DeviceID"].as_i64()),
            _ => continue,
        }
        tell(Cable::Phones(devices.clone()));
    }
}

/// The next announcement on a Listen connection, however long it takes.
fn receive(socket: &mut DeadlineSocket) -> Option<Value> {
    let (header, mut body) = socket.message::<HEADER_LEN>(None, NAME_TIME).ok()?;
    let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
    if !(HEADER_LEN..=MAX_REPLY).contains(&length) {
        return None;
    }
    plist(&body.take(length - HEADER_LEN).ok()?)
}

/// The phone an entry is about, if it's on a cable. One that syncs over Wi-Fi is listed too and left out.
fn usb_device(entry: &Value) -> Option<Device> {
    let properties = &entry["Properties"];
    if properties["ConnectionType"].as_str().is_some_and(|kind| kind != "USB") {
        return None;
    }
    let udid = properties["SerialNumber"].as_str().unwrap_or_default().to_string();
    Some(Device { id: entry["DeviceID"].as_i64()?, udid })
}

fn usb_devices(reply: &Value) -> Result<Vec<Device>, Error> {
    let list = reply["DeviceList"].as_array().ok_or_else(|| Error::Protocol("ListDevices gave no DeviceList".into()))?;
    Ok(list.iter().filter_map(usb_device).collect())
}

/// The tag each request carries and its reply has to repeat.
const TAG: u32 = 1;

/// Sends one request and reads its reply.
fn exchange(socket: &mut DeadlineSocket, message: &str, extra: &str, deadline: Instant) -> Result<Value, Error> {
    let body = plist_of(&format!(
        "<key>ClientVersionString</key><string>telescope</string>\
         <key>MessageType</key><string>{message}</string><key>ProgName</key><string>telescope</string>\
         <key>kLibUSBMuxVersion</key><integer>3</integer>{extra}"
    ));
    let failed = |error: io::Error| Error::Failed(format!("{message}: {error}"));
    socket.write_all(&packet(TAG, body.as_bytes()), deadline).map_err(failed)?;
    let mut header = [0; HEADER_LEN];
    socket.until(deadline).read_exact(&mut header).map_err(failed)?;
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    if [word(4), word(8), word(12)] != [PLIST_VERSION, PLIST_MESSAGE, TAG] {
        return Err(Error::Protocol(format!("{message}: reply with version {}, message {}, tag {}", word(4), word(8), word(12))));
    }
    let length = word(0) as usize;
    if !(HEADER_LEN..=MAX_REPLY).contains(&length) {
        return Err(Error::Protocol(format!("{message}: reply of {length} bytes")));
    }
    let mut body = vec![0; length - HEADER_LEN];
    socket.until(deadline).read_exact(&mut body).map_err(failed)?;
    plist(&body).ok_or_else(|| Error::Protocol(format!("{message}: the reply isn't a property list")))
}

/// An XML property list holding one dict.
fn plist_of(entries: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict>{entries}</dict></plist>\n"
    )
}

fn packet(tag: u32, body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(HEADER_LEN + body.len()).unwrap_or(u32::MAX);
    [length, PLIST_VERSION, PLIST_MESSAGE, tag].into_iter().flat_map(u32::to_le_bytes).chain(body.iter().copied()).collect()
}

/// An XML property list as JSON: dicts, arrays, strings, integers and booleans; anything else is null.
fn plist(bytes: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(bytes).ok()?;
    // A real one has none
    if text.contains("<!ENTITY") {
        return None;
    }
    let options = roxmltree::ParsingOptions { allow_dtd: true, nodes_limit: 100_000, ..Default::default() };
    let document = roxmltree::Document::parse_with_options(text, options).ok()?;
    let root = document.root_element();
    if !root.has_tag_name("plist") {
        return None;
    }
    value(root.first_element_child()?, 0)
}

fn value(node: roxmltree::Node, depth: u8) -> Option<Value> {
    if depth > 8 {
        return None;
    }
    let mut children = node.children().filter(roxmltree::Node::is_element);
    Some(match node.tag_name().name() {
        "dict" => {
            let mut map = telescope_core::json!({});
            while let Some(key) = children.next() {
                if !key.has_tag_name("key") {
                    return None;
                }
                map[key.text().unwrap_or_default()] = value(children.next()?, depth + 1)?;
            }
            map
        }
        "array" => Value::Array(children.map(|child| value(child, depth + 1)).collect::<Option<_>>()?),
        "string" => node.text().unwrap_or_default().into(),
        "integer" => node.text()?.trim().parse::<i64>().ok()?.into(),
        "true" => true.into(),
        "false" => false.into(),
        _ => Value::Null,
    })
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
