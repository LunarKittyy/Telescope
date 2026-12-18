use super::fake::{self, usb_phone, Phone};
use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;
use std::time::Duration;

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn greeting(socket: &mut DeadlineSocket) -> [u8; 5] {
    let mut data = [0; 5];
    read_exact(socket, &mut data, soon()).unwrap();
    data
}

fn connect_error(daemon: &Daemon) -> Error {
    match connect(daemon, 9979, soon(), &OpenStop::default()) {
        Err(error) => error,
        Ok(_) => panic!("connected"),
    }
}

#[test]
fn connects_to_the_first_usb_phone_that_accepts_and_then_is_a_plain_pipe() {
    let phones = vec![
        Phone { id: 3, connection: "Network", result: 0 },
        Phone { id: 4, connection: "USB", result: REFUSED },
        usb_phone(5),
    ];
    let mux = fake::start(phones, |mut socket| socket.write_all(b"hello").unwrap());
    let mut socket = connect(&mux.daemon, 9979, soon(), &OpenStop::default()).unwrap();
    assert_eq!(&greeting(&mut socket), b"hello");
    let requests = mux.requests.lock().unwrap();
    assert_eq!(requests.iter().map(|r| r["MessageType"].as_str().unwrap()).collect::<Vec<_>>(), ["ListDevices", "Connect", "Connect"]);
    assert_eq!(requests[1]["DeviceID"], 4);
    assert_eq!(requests[2]["DeviceID"], 5);
    // 9979 is 0x26FB; in network byte order that reads as 0xFB26
    assert_eq!(requests[2]["PortNumber"], 0xFB26);
}

#[test]
fn says_why_there_is_no_connection() {
    let none = fake::start(Vec::new(), |_| {});
    assert!(matches!(connect_error(&none.daemon), Error::NoDevice));
    let wifi_only = fake::start(vec![Phone { id: 1, connection: "Network", result: 0 }], |_| {});
    assert!(matches!(connect_error(&wifi_only.daemon), Error::NoDevice));
    let closed = fake::start(vec![Phone { id: 1, connection: "USB", result: REFUSED }], |_| {});
    assert!(matches!(connect_error(&closed.daemon), Error::Refused));
    let gone = fake::start(vec![Phone { id: 1, connection: "USB", result: 2 }], |_| {});
    assert!(matches!(connect_error(&gone.daemon), Error::Failed(reason) if reason == "Connect failed with result 2"));
    let unused = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert!(matches!(connect_error(&Daemon::Tcp(unused)), Error::Daemon(_)));
}

#[test]
fn a_reply_that_makes_no_sense_is_refused() {
    for bytes in [packet(1, b"not a plist"), [u32::MAX, 1, 8, 1].into_iter().flat_map(u32::to_le_bytes).collect(), vec![1, 2, 3]] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let daemon = Daemon::Tcp(listener.local_addr().unwrap());
        let peer = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.read_exact(&mut [0; HEADER_LEN]).unwrap();
            socket.write_all(&bytes).unwrap();
            // Read the rest so closing doesn't reset the connection
            socket.shutdown(std::net::Shutdown::Write).unwrap();
            let _ = socket.read_to_end(&mut Vec::new());
        });
        assert!(matches!(connect_error(&daemon), Error::Failed(_)));
        peer.join().unwrap();
    }
}

#[test]
fn a_stop_ends_a_silent_daemon_at_once() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let daemon = Daemon::Tcp(listener.local_addr().unwrap());
    let open = OpenStop::default();
    let stop = open.clone();
    let stopper = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        stop.stop();
    });
    let started = Instant::now();
    assert!(connect(&daemon, 9979, soon(), &open).is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
    stopper.join().unwrap();
}

#[cfg(unix)]
#[test]
fn speaks_to_the_daemons_unix_socket() {
    use std::os::unix::net::UnixListener;
    let dir = std::env::temp_dir().join(format!("telescope-usbmux-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("usbmuxd");
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let peer = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut header = [0; HEADER_LEN];
        socket.read_exact(&mut header).unwrap();
        let mut body = vec![0; u32::from_le_bytes(header[..4].try_into().unwrap()) as usize - HEADER_LEN];
        socket.read_exact(&mut body).unwrap();
        assert_eq!(plist(&body).unwrap()["MessageType"], "ListDevices");
        socket.write_all(&packet(1, b"<plist version=\"1.0\"><dict><key>DeviceList</key><array/></dict></plist>")).unwrap();
    });
    assert!(matches!(connect_error(&Daemon::Unix(path.clone())), Error::NoDevice));
    peer.join().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
