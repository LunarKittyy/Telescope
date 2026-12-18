//! A stand-in usbmuxd for tests: it lists the devices it's given and, on Connect, hands the connection to the test.

use super::{packet, plist, HEADER_LEN};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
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
}

pub fn usb_phone(id: i64) -> Phone {
    Phone { id, connection: "USB", result: 0 }
}

/// Serves until the test ends. Each accepted Connect runs `pipe` on the connection, and `requests` records what was asked.
pub struct FakeMux {
    pub daemon: super::Daemon,
    pub requests: Arc<Mutex<Vec<Value>>>,
}

pub fn start(phones: Vec<Phone>, pipe: impl Fn(TcpStream) + Send + Sync + 'static) -> FakeMux {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let daemon = super::Daemon::Tcp(listener.local_addr().unwrap());
    let requests: Arc<Mutex<Vec<Value>>> = Default::default();
    let (seen, pipe) = (requests.clone(), Arc::new(pipe));
    thread::spawn(move || {
        for socket in listener.incoming() {
            let (seen, pipe, phones) = (seen.clone(), pipe.clone(), phones.clone());
            thread::spawn(move || serve(socket.unwrap(), &phones, &seen, |socket| pipe(socket)));
        }
    });
    FakeMux { daemon, requests }
}

fn serve(mut socket: TcpStream, phones: &[Phone], seen: &Mutex<Vec<Value>>, pipe: impl Fn(TcpStream)) {
    let Some(request) = read_request(&mut socket) else { return };
    seen.lock().unwrap().push(request.clone());
    match request["MessageType"].as_str() {
        Some("ListDevices") => {
            let devices: String = phones.iter().map(device).collect();
            reply(&mut socket, &format!("<dict><key>DeviceList</key><array>{devices}</array></dict>"));
        }
        Some("Connect") => {
            let result = phones.iter().find(|p| Some(p.id) == request["DeviceID"].as_i64()).map_or(2, |p| p.result);
            if result == STALL {
                // Until the client gives up
                let _ = socket.read_to_end(&mut Vec::new());
                return;
            }
            reply(&mut socket, &format!("<dict><key>MessageType</key><string>Result</string><key>Number</key><integer>{result}</integer></dict>"));
            if result == 0 {
                pipe(socket);
            }
        }
        _ => {}
    }
}

fn device(phone: &Phone) -> String {
    format!(
        "<dict><key>DeviceID</key><integer>{id}</integer><key>MessageType</key><string>Attached</string><key>Properties</key><dict>\
         <key>ConnectionType</key><string>{connection}</string><key>DeviceID</key><integer>{id}</integer>\
         <key>SerialNumber</key><string>00008101-000A1B2C3D4E001E</string><key>LocationID</key><integer>0</integer>\
         <key>EscapedFullServiceName</key><data>AAECAw==</data></dict></dict>",
        id = phone.id,
        connection = phone.connection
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
