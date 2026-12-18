//! A client for usbmuxd, the service that reaches programs on an iPhone over its USB cable: the usbmuxd daemon on Linux (and
//! macOS), Apple Mobile Device Service on Windows. It speaks the plist version of the protocol and isn't tied to one camera app.
//!
//! A packet is a 16 byte little-endian header (length with the header, version 1, message 8, tag) and an XML property list. A
//! Connect that succeeds turns that same connection into a plain byte pipe to the port on the phone.

use crate::socket::DeadlineSocket;
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::time::Instant;
use telescope_core::i18n::tr;
use telescope_core::media::OpenStop;
use telescope_core::Value;

const HEADER_LEN: usize = 16;
const MAX_REPLY: usize = 1024 * 1024;
const PLIST_VERSION: u32 = 1;
const PLIST_MESSAGE: u32 = 8;
/// Apple Mobile Device Service listens here on Windows.
const WINDOWS_PORT: u16 = 27015;
const UNIX_PATH: &str = "/var/run/usbmuxd";

// Result numbers of a Connect
const CONNECTED: i64 = 0;
const REFUSED: i64 = 3;

/// Where the service listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Daemon {
    Unix(PathBuf),
    Tcp(SocketAddr),
}

impl Daemon {
    /// This computer's.
    pub fn system() -> Self {
        if cfg!(windows) {
            Self::Tcp(SocketAddr::from((Ipv4Addr::LOCALHOST, WINDOWS_PORT)))
        } else {
            Self::Unix(UNIX_PATH.into())
        }
    }

    fn dial(&self, deadline: Instant, open: &OpenStop) -> io::Result<DeadlineSocket> {
        match self {
            Self::Tcp(address) => DeadlineSocket::connect(*address, deadline, open),
            #[cfg(unix)]
            Self::Unix(path) => DeadlineSocket::connect_unix(path, deadline, open),
            #[cfg(not(unix))]
            Self::Unix(_) => Err(ErrorKind::Unsupported.into()),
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
    /// The service said something we can't use, or the exchange with it failed.
    Failed(String),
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
            Self::Failed(reason) => write!(f, "usbmuxd: {reason}"),
        }
    }
}

/// A connection to `port` on the first USB-connected iPhone that accepts one.
pub(crate) fn connect(daemon: &Daemon, port: u16, deadline: Instant, open: &OpenStop) -> Result<DeadlineSocket, Error> {
    let mut socket = daemon.dial(deadline, open).map_err(Error::Daemon)?;
    let reply = exchange(&mut socket, "ListDevices", "", deadline)?;
    let devices = usb_devices(&reply)?;
    drop(socket);
    let mut failure = Error::NoDevice;
    let count = devices.len();
    for (index, device) in devices.into_iter().enumerate() {
        // Each phone gets its share of what's left, so one that doesn't answer can't use up the time of the next
        let share = deadline.saturating_duration_since(Instant::now()) / u32::try_from(count - index).unwrap_or(u32::MAX);
        let until = Instant::now() + share;
        let mut socket = daemon.dial(until, open).map_err(Error::Daemon)?;
        // The port goes in network byte order
        let extra = format!("<key>DeviceID</key><integer>{device}</integer><key>PortNumber</key><integer>{}</integer>", port.to_be());
        let reply = exchange(&mut socket, "Connect", &extra, until).and_then(|reply| match reply["MessageType"].as_str() {
            Some("Result") => Ok(reply),
            _ => Err(Error::Failed("Connect: the reply isn't a Result".into())),
        });
        // A stop ends the whole search, not just this phone's turn
        if open.stopped() {
            return Err(Error::Failed("stopped".into()));
        }
        let reply = match reply {
            Ok(reply) => reply,
            Err(error) => {
                failure = error;
                continue;
            }
        };
        match reply["Number"].as_i64() {
            Some(CONNECTED) => return Ok(socket),
            Some(REFUSED) => failure = Error::Refused,
            number => failure = Error::Failed(format!("Connect failed with result {}", number.map_or_else(|| "missing".into(), |n| n.to_string()))),
        }
    }
    Err(failure)
}

/// The DeviceIDs of the phones on a cable. A phone that syncs over Wi-Fi is listed too and left out.
fn usb_devices(reply: &Value) -> Result<Vec<i64>, Error> {
    let list = reply["DeviceList"].as_array().ok_or_else(|| Error::Failed("ListDevices gave no DeviceList".into()))?;
    Ok(list
        .iter()
        .filter(|device| device["Properties"]["ConnectionType"].as_str().is_none_or(|kind| kind == "USB"))
        .filter_map(|device| device["DeviceID"].as_i64())
        .collect())
}

/// The tag each request carries and its reply has to repeat.
const TAG: u32 = 1;

/// Sends one request and reads its reply.
fn exchange(socket: &mut DeadlineSocket, message: &str, extra: &str, deadline: Instant) -> Result<Value, Error> {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\"><dict><key>ClientVersionString</key><string>telescope</string>\
         <key>MessageType</key><string>{message}</string><key>ProgName</key><string>telescope</string>\
         <key>kLibUSBMuxVersion</key><integer>3</integer>{extra}</dict></plist>\n"
    );
    let failed = |error: io::Error| Error::Failed(format!("{message}: {error}"));
    socket.write_all(&packet(TAG, body.as_bytes()), deadline).map_err(failed)?;
    let mut header = [0; HEADER_LEN];
    read_exact(socket, &mut header, deadline).map_err(failed)?;
    let word = |at: usize| u32::from_le_bytes(header[at..at + 4].try_into().unwrap());
    if [word(4), word(8), word(12)] != [PLIST_VERSION, PLIST_MESSAGE, TAG] {
        return Err(Error::Failed(format!("{message}: reply with version {}, message {}, tag {}", word(4), word(8), word(12))));
    }
    let length = word(0) as usize;
    if !(HEADER_LEN..=MAX_REPLY).contains(&length) {
        return Err(Error::Failed(format!("{message}: reply of {length} bytes")));
    }
    let mut body = vec![0; length - HEADER_LEN];
    read_exact(socket, &mut body, deadline).map_err(failed)?;
    plist(&body).ok_or_else(|| Error::Failed(format!("{message}: the reply isn't a property list")))
}

fn packet(tag: u32, body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(HEADER_LEN + body.len()).unwrap_or(u32::MAX);
    [length, PLIST_VERSION, PLIST_MESSAGE, tag].into_iter().flat_map(u32::to_le_bytes).chain(body.iter().copied()).collect()
}

fn read_exact(socket: &mut DeadlineSocket, mut data: &mut [u8], deadline: Instant) -> io::Result<()> {
    while !data.is_empty() {
        match socket.read_until(data, Some(deadline))? {
            0 => return Err(ErrorKind::UnexpectedEof.into()),
            count => data = &mut data[count..],
        }
    }
    Ok(())
}

/// An XML property list as JSON: dicts, arrays, strings, integers and booleans; anything else is null.
fn plist(bytes: &[u8]) -> Option<Value> {
    let options = roxmltree::ParsingOptions { allow_dtd: true, nodes_limit: 100_000, ..Default::default() };
    let document = roxmltree::Document::parse_with_options(std::str::from_utf8(bytes).ok()?, options).ok()?;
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
