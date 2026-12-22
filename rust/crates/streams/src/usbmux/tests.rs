use super::fake::{self, usb_phone, Phone};
use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn soon() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

fn greeting(socket: &mut DeadlineSocket) -> [u8; 5] {
    let mut data = [0; 5];
    socket.until(soon()).read_exact(&mut data).unwrap();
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
        Phone { connection: "Network", result: 0, ..usb_phone(3) },
        Phone { connection: "USB", result: REFUSED, ..usb_phone(4) },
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
    let wifi_only = fake::start(vec![Phone { connection: "Network", result: 0, ..usb_phone(1) }], |_| {});
    assert!(matches!(connect_error(&wifi_only.daemon), Error::NoDevice));
    let closed = fake::start(vec![Phone { connection: "USB", result: REFUSED, ..usb_phone(1) }], |_| {});
    assert!(matches!(connect_error(&closed.daemon), Error::Refused));
    let gone = fake::start(vec![Phone { connection: "USB", result: 2, ..usb_phone(1) }], |_| {});
    // A phone unplugged between the list and the Connect is a missing phone, not a failure
    assert!(matches!(connect_error(&gone.daemon), Error::NoDevice));
    let odd = fake::start(vec![Phone { connection: "USB", result: 9, ..usb_phone(1) }], |_| {});
    assert!(matches!(connect_error(&odd.daemon), Error::Protocol(reason) if reason == "Connect failed with result 9"));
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
        assert!(matches!(connect_error(&daemon), Error::Protocol(_) | Error::Failed(_)));
        peer.join().unwrap();
    }
}

#[test]
fn an_unusual_property_list_is_refused() {
    let plain = plist_of("<key>Value</key><string>Phone</string>");
    assert_eq!(plist(plain.as_bytes()).unwrap()["Value"], "Phone");
    let own = plain.replace("PropertyList-1.0.dtd\">", "PropertyList-1.0.dtd\" [<!ENTITY a \"Phone\">]>").replace(">Phone<", ">&a;<");
    assert!(own.contains("&a;") && own.contains("<!ENTITY"));
    assert_eq!(plist(own.as_bytes()), None);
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

#[test]
fn a_phone_that_doesnt_answer_leaves_time_for_the_next() {
    let phones = vec![Phone { result: fake::STALL, ..usb_phone(1) }, usb_phone(2)];
    let mux = fake::start(phones, |mut socket| socket.write_all(b"hello").unwrap());
    let mut socket = connect(&mux.daemon, 9979, Instant::now() + Duration::from_secs(3), &OpenStop::default()).unwrap();
    assert_eq!(&greeting(&mut socket), b"hello");
}

#[test]
fn a_stop_during_one_phone_doesnt_try_the_next() {
    let phones = vec![Phone { result: fake::STALL, ..usb_phone(1) }, usb_phone(2)];
    let mux = fake::start(phones, |_| {});
    let open = OpenStop::default();
    let (stop, requests) = (open.clone(), mux.requests.clone());
    let stopper = thread::spawn(move || {
        while requests.lock().unwrap().len() < 2 {
            thread::sleep(Duration::from_millis(5));
        }
        stop.stop();
    });
    let started = Instant::now();
    assert!(connect(&mux.daemon, 9979, started + Duration::from_secs(10), &open).is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
    stopper.join().unwrap();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(mux.requests.lock().unwrap().len(), 2, "ListDevices and the first Connect only");
}

#[test]
fn only_a_matching_result_reply_turns_the_connection_into_a_pipe() {
    let result = "<plist version=\"1.0\"><dict><key>MessageType</key><string>Result</string><key>Number</key><integer>0</integer></dict></plist>";
    let untyped = "<plist version=\"1.0\"><dict><key>Number</key><integer>0</integer></dict></plist>";
    let header = |body: &str, version: u32, message: u32, tag: u32| -> Vec<u8> {
        let length = u32::try_from(HEADER_LEN + body.len()).unwrap();
        [length, version, message, tag].into_iter().flat_map(u32::to_le_bytes).chain(body.bytes()).collect()
    };
    let replies = [(header(result, 1, 8, 1), true), (header(result, 0, 8, 1), false), (header(result, 1, 2, 1), false),
        (header(result, 1, 8, 7), false), (header(untyped, 1, 8, 1), false)];
    for (reply, accepted) in replies {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let daemon = Daemon::Tcp(listener.local_addr().unwrap());
        let peer = thread::spawn(move || {
            let list = "<plist version=\"1.0\"><dict><key>DeviceList</key><array><dict><key>DeviceID</key><integer>1</integer></dict></array></dict></plist>";
            for answer in [packet(1, list.as_bytes()), reply] {
                let (mut socket, _) = listener.accept().unwrap();
                socket.read_exact(&mut [0; HEADER_LEN]).unwrap();
                socket.write_all(&answer).unwrap();
                // The client may have read it all and hung up by now
                let _ = socket.shutdown(std::net::Shutdown::Write);
                let _ = socket.read_to_end(&mut Vec::new());
            }
        });
        let connected = connect(&daemon, 9979, soon(), &OpenStop::default());
        assert_eq!(connected.is_ok(), accepted);
        drop(connected);
        peer.join().unwrap();
    }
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

#[test]
fn a_udid_picks_that_phone_among_two() {
    let phones = vec![usb_phone(1), usb_phone(2)];
    let second = phones[1].udid.clone();
    let mux = fake::start(phones, |mut socket| socket.write_all(b"hello").unwrap());
    connect_phone(&mux.daemon, Some(&second), 9979, soon(), &OpenStop::default()).unwrap();
    let requests = mux.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1]["DeviceID"], 2);
    drop(requests);
    let gone = connect_phone(&mux.daemon, Some("00008101-FFFF"), 9979, soon(), &OpenStop::default());
    assert!(matches!(gone, Err(Error::NoDevice)));
}

#[test]
fn a_tap_on_trust_and_the_name_are_read_from_the_phone() {
    let phones = vec![Phone { name: "Test iPhone", ..usb_phone(1) }, Phone { trusted: false, ..usb_phone(2) }];
    let (first, second) = (phones[0].udid.clone(), phones[1].udid.clone());
    let mux = fake::start(phones, |_| {});
    let open = OpenStop::default();
    assert_eq!(trusted(&mux.daemon, &first, soon(), &open), Some(true));
    assert_eq!(trusted(&mux.daemon, &second, soon(), &open), Some(false));
    assert_eq!(trusted(&mux.daemon, "</string>", soon(), &open), None);
    assert_eq!(device_name(&mux.daemon, 1, &open).as_deref(), Some("Test iPhone"));
    assert_eq!(device_name(&mux.daemon, 2, &open), None);
    mux.set_up(false);
    assert_eq!(trusted(&mux.daemon, &first, soon(), &open), None);
}

#[test]
fn the_watcher_follows_cables_and_a_service_that_goes_and_comes_back() {
    let mux = fake::start(vec![usb_phone(1), Phone { connection: "Network", ..usb_phone(9) }], |_| {});
    let (say, told) = mpsc::channel();
    let watcher = watch_every(mux.daemon.clone(), Duration::from_millis(50), move |attached| {
        let _ = say.send(match attached {
            Cable::Phones(devices) => Some(devices.iter().map(|d| d.id).collect::<Vec<_>>()),
            _ => None,
        });
    });
    let next = || told.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(next(), Some(vec![]));
    assert_eq!(next(), Some(vec![1]));
    mux.plug(usb_phone(2));
    assert_eq!(next(), Some(vec![1, 2]));
    mux.unplug(1);
    assert_eq!(next(), Some(vec![2]));
    mux.set_up(false);
    assert_eq!(next(), None);
    mux.set_up(true);
    assert_eq!(next(), Some(vec![]));
    assert_eq!(next(), Some(vec![2]));
    // Dropping it ends the read it's blocked in, and with it the thread
    drop(watcher);
    assert_eq!(told.recv_timeout(Duration::from_secs(5)), Err(mpsc::RecvTimeoutError::Disconnected));
}

#[test]
fn a_service_that_answers_oddly_is_told_apart_from_one_that_is_missing() {
    let watched = |reply: Option<Vec<u8>>| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let daemon = Daemon::Tcp(listener.local_addr().unwrap());
        let peer = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.read_exact(&mut [0; HEADER_LEN]).unwrap();
            if let Some(bytes) = reply {
                socket.write_all(&bytes).unwrap();
            }
            let _ = socket.read_to_end(&mut Vec::new());
        });
        let (open, mut told) = (OpenStop::default(), Vec::new());
        let stop = open.clone();
        // A silent end after the request is the service going away
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(400));
            stop.stop();
        });
        let ended = listen(&daemon, &open, &mut |now| told.push(now));
        drop(peer);
        (ended, told)
    };
    assert_eq!(watched(Some(packet(1, b"not a plist"))).0, Cable::Broken);
    let unused = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert_eq!(listen(&Daemon::Tcp(unused), &OpenStop::default(), &mut |_| {}), Cable::Missing);
}

#[test]
fn a_daemon_address_reads_as_libimobiledevice_does() {
    assert_eq!(Daemon::parse("UNIX:/run/usbmuxd"), Some(Daemon::Unix("/run/usbmuxd".into())));
    assert_eq!(Daemon::parse("127.0.0.1:27015"), Some(Daemon::Tcp(([127, 0, 0, 1], 27015).into())));
    assert_eq!(Daemon::parse("nonsense"), None);
}
