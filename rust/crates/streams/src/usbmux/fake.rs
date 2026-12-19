//! A stand-in usbmuxd for tests: it lists the devices it's given and, on Connect, hands the connection to the test.

use super::{packet, plist, HEADER_LEN};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use telescope_core::Value;

/// A `result` for a phone whose Connect gets no answer.
pub const STALL: i64 = -1;

/// One attached phone as ListDevices reports it.
#[derive(Clone)]
pub struct Phone {
    pub id: i64,
    pub connection: &'static str,
    /// The Result number its Connect gets.
    pub result: i64,
    pub udid: String,
    /// Whether the service keeps a pairing for it, from a tap on Trust.
    pub trusted: bool,
    /// What its lockdown service says it's called; "" says nothing.
    pub name: &'static str,
}

pub fn usb_phone(id: i64) -> Phone {
    Phone { id, connection: "USB", result: 0, udid: format!("00008101-000A1B2C3D4E{id:04}"), trusted: true, name: "" }
}

/// Serves until the test ends. Each accepted Connect to the app's port runs `pipe` on the connection, and `requests` records what was asked.
pub struct FakeMux {
    pub daemon: super::Daemon,
    pub requests: Arc<Mutex<Vec<Value>>>,
    state: Arc<Mutex<State>>,
}

struct State {
    phones: Vec<Phone>,
    /// False: every connection is dropped, like a service that isn't there.
    up: bool,
    /// The pipes to each phone, which end with its cable.
    pipes: Vec<(i64, TcpStream)>,
}

impl FakeMux {
    pub fn plug(&self, phone: Phone) {
        self.state.lock().unwrap().phones.push(phone);
    }

    /// Changes a plugged-in phone, like opening the app or tapping Trust on it.
    pub fn change(&self, id: i64, change: impl FnOnce(&mut Phone)) {
        change(self.state.lock().unwrap().phones.iter_mut().find(|p| p.id == id).unwrap());
    }

    pub fn unplug(&self, id: i64) {
        let mut state = self.state.lock().unwrap();
        state.phones.retain(|p| p.id != id);
        state.pipes.retain(|(phone, socket)| *phone != id || {
            let _ = socket.shutdown(Shutdown::Both);
            false
        });
    }

    pub fn set_up(&self, up: bool) {
        self.state.lock().unwrap().up = up;
    }
}

pub fn start(phones: Vec<Phone>, pipe: impl Fn(TcpStream) + Send + Sync + 'static) -> FakeMux {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let daemon = super::Daemon::Tcp(listener.local_addr().unwrap());
    let requests: Arc<Mutex<Vec<Value>>> = Default::default();
    let state = Arc::new(Mutex::new(State { phones, up: true, pipes: Vec::new() }));
    let (seen, shared, pipe) = (requests.clone(), state.clone(), Arc::new(pipe));
    thread::spawn(move || {
        for socket in listener.incoming() {
            let (seen, state, pipe) = (seen.clone(), shared.clone(), pipe.clone());
            thread::spawn(move || serve(socket.unwrap(), &state, &seen, |socket| pipe(socket)));
        }
    });
    FakeMux { daemon, requests, state }
}

fn serve(mut socket: TcpStream, state: &Mutex<State>, seen: &Mutex<Vec<Value>>, pipe: impl Fn(TcpStream)) {
    if !state.lock().unwrap().up {
        return;
    }
    let Some(request) = read_request(&mut socket) else { return };
    seen.lock().unwrap().push(request.clone());
    match request["MessageType"].as_str() {
        Some("ListDevices") => {
            let devices: String = state.lock().unwrap().phones.iter().map(device).collect();
            reply(&mut socket, &format!("<dict><key>DeviceList</key><array>{devices}</array></dict>"));
        }
        Some("Listen") => announce(socket, state),
        Some("ReadPairRecord") => {
            let udid = request["PairRecordID"].as_str().unwrap_or_default();
            if state.lock().unwrap().phones.iter().any(|p| p.udid == udid && p.trusted) {
                reply(&mut socket, "<dict><key>PairRecordData</key><data>AAECAw==</data></dict>");
            } else {
                result(&mut socket, 2);
            }
        }
        Some("Connect") => {
            let phone = state.lock().unwrap().phones.iter().find(|p| Some(p.id) == request["DeviceID"].as_i64()).cloned();
            let lockdown = request["PortNumber"].as_u64() == Some(u64::from(super::LOCKDOWN_PORT.to_be()));
            let code = phone.as_ref().map_or(2, |p| if lockdown && p.result != STALL { 0 } else { p.result });
            if code == STALL {
                // Until the client gives up
                let _ = socket.read_to_end(&mut Vec::new());
                return;
            }
            result(&mut socket, code);
            let Some(phone) = phone.filter(|_| code == 0) else { return };
            if lockdown {
                tell_name(socket, phone.name);
            } else {
                state.lock().unwrap().pipes.push((phone.id, socket.try_clone().unwrap()));
                pipe(socket);
            }
        }
        _ => {}
    }
}

/// What a Listen connection gets: every phone there is, then each change until either end closes.
fn announce(mut socket: TcpStream, state: &Mutex<State>) {
    result(&mut socket, 0);
    let mut told: Vec<i64> = Vec::new();
    while socket.set_read_timeout(Some(Duration::from_millis(10))).is_ok() {
        let (up, phones) = {
            let state = state.lock().unwrap();
            (state.up, state.phones.clone())
        };
        if !up {
            return;
        }
        for phone in phones.iter().filter(|p| !told.contains(&p.id)) {
            reply(&mut socket, &device(phone));
        }
        for id in told.iter().filter(|id| !phones.iter().any(|p| p.id == **id)) {
            reply(&mut socket, &format!("<dict><key>MessageType</key><string>Detached</string><key>DeviceID</key><integer>{id}</integer></dict>"));
        }
        told = phones.iter().map(|p| p.id).collect();
        if matches!(socket.read(&mut [0]), Ok(0)) {
            return;
        }
    }
}

/// Lockdown's side of a GetValue for the name: its own framing, a big-endian length.
fn tell_name(mut socket: TcpStream, name: &str) {
    let mut length = [0; 4];
    if socket.read_exact(&mut length).is_err() {
        return;
    }
    let mut request = vec![0; u32::from_be_bytes(length) as usize];
    if socket.read_exact(&mut request).is_err() {
        return;
    }
    assert_eq!(plist(&request).unwrap()["Key"], "DeviceName");
    let value = if name.is_empty() { String::new() } else { format!("<key>Value</key><string>{name}</string>") };
    let body = super::plist_of(&format!("<key>Request</key><string>GetValue</string>{value}"));
    let _ = socket.write_all(&u32::try_from(body.len()).unwrap().to_be_bytes());
    let _ = socket.write_all(body.as_bytes());
}

fn result(socket: &mut TcpStream, number: i64) {
    reply(socket, &format!("<dict><key>MessageType</key><string>Result</string><key>Number</key><integer>{number}</integer></dict>"));
}

fn device(phone: &Phone) -> String {
    format!(
        "<dict><key>DeviceID</key><integer>{id}</integer><key>MessageType</key><string>Attached</string><key>Properties</key><dict>\
         <key>ConnectionType</key><string>{connection}</string><key>DeviceID</key><integer>{id}</integer>\
         <key>SerialNumber</key><string>{udid}</string><key>LocationID</key><integer>0</integer>\
         <key>EscapedFullServiceName</key><data>AAECAw==</data></dict></dict>",
        id = phone.id,
        connection = phone.connection,
        udid = phone.udid
    )
}

fn read_request(socket: &mut TcpStream) -> Option<Value> {
    let mut header = [0; HEADER_LEN];
    socket.read_exact(&mut header).ok()?;
    let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as usize;
    assert_eq!(header[4..12], [1, 0, 0, 0, 8, 0, 0, 0], "plist protocol version and message");
    let mut body = vec![0; length.checked_sub(HEADER_LEN)?];
    socket.read_exact(&mut body).ok()?;
    plist(&body)
}

fn reply(socket: &mut TcpStream, dict: &str) {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">{dict}</plist>\n"
    );
    let _ = socket.write_all(&packet(1, body.as_bytes()));
}

/// Splices a connection that was Connected to a server on this computer, like the cable does.
pub fn proxy(socket: TcpStream, port: u16) {
    let Ok(phone) = TcpStream::connect(("127.0.0.1", port)) else { return };
    let forward = |mut from: TcpStream, mut to: TcpStream| {
        let _ = std::io::copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Both);
        let _ = from.shutdown(Shutdown::Both);
    };
    let (from, to) = (socket.try_clone().unwrap(), phone.try_clone().unwrap());
    let up = thread::spawn(move || forward(from, to));
    forward(phone, socket);
    let _ = up.join();
}
