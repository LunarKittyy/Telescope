use super::protocol::{self, Camera, Facing, Message};
use telescope_core::media::ACCESS_UNIT_DELIMITER;
use super::*;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};
use telescope_core::media::{FeedEnd, Packet};

// Baseline 1280x720
const CONFIG: &[u8] = &[0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xf4, 0x02, 0x80, 0x2d, 0xc8, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80];
const KEY: &[u8] = &[0, 0, 0, 1, 0x65, 0x88, 0x80, 0x10];
const DELTA: &[u8] = &[0, 0, 0, 1, 0x41, 0x9a, 0x02, 0x04];

/// The 12-byte header as the server's Streamer writes it, then the payload.
fn packet(flags: u64, data: &[u8]) -> Vec<u8> {
    [&flags.to_be_bytes()[..], &(data.len() as u32).to_be_bytes(), data].concat()
}

fn session(width: u32, height: u32) -> Vec<u8> {
    [0x8000_0000u32, width, height].iter().flat_map(|w| w.to_be_bytes()).collect()
}

/// What follows the dummy byte, in order: device name, codec, size.
fn greeting() -> Vec<u8> {
    let mut out = b"Test Phone".to_vec();
    out.resize(64, 0);
    out.extend(b"h264");
    out.extend(session(1280, 720));
    out
}

/// The video() pictures as the feed hands them over, each with a delimiter after it.
fn first_picture() -> Vec<u8> {
    [CONFIG, KEY, &ACCESS_UNIT_DELIMITER].concat()
}

fn next_picture() -> Vec<u8> {
    [DELTA, &ACCESS_UNIT_DELIMITER].concat()
}

fn video() -> Vec<u8> {
    [packet(1 << 62, CONFIG), packet(1 << 61 | 1000, KEY), packet(2000, DELTA)].concat()
}

#[test]
fn a_stream_reads_as_its_size_then_its_parameter_sets_and_pictures() {
    let bytes = [greeting(), video(), session(720, 1280)].concat();
    let from = &mut &bytes[..];
    assert_eq!(protocol::read_greeting(from), Ok((1280, 720)));
    for (config, data) in [(true, CONFIG), (false, KEY), (false, DELTA)] {
        assert_eq!(protocol::read_message(from), Ok(Message::Media { config, data: data.to_vec() }));
    }
    assert_eq!(protocol::read_message(from), Ok(Message::Session { width: 720, height: 1280 }));
}

/// What opening a feed gives when the phone sends this after its greeting and hangs up.
fn open_on(sent: Vec<u8>) -> Result<Packet, String> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        // The feed may hang up on what it refuses before the rest is written
        let _ = socket.write_all(&[[0].as_slice(), &greeting(), &sent].concat());
    });
    let opened = feed::ScrcpyFeed::open(adb::Server::standing_in(port), &OpenStop::default(), &control::Live::default()).map(|mut feed| feed.read().unwrap());
    server.join().unwrap();
    opened
}

#[test]
fn nothing_comes_out_before_a_keyframe_with_parameter_sets() {
    let early = [packet(2000, DELTA), packet(1 << 61, KEY), packet(1 << 62, CONFIG), packet(3000, DELTA)].concat();
    assert_eq!(open_on([early, video()].concat()).unwrap().data, first_picture());
}

#[test]
fn video_the_decoder_shouldnt_see_ends_the_open() {
    // A Baseline sequence parameter set for 4096x2320, in a stream that says it's 1280x720
    let big = [&[0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xf4, 0, 0x80, 0, 0x91, 0xc8], &CONFIG[13..]].concat();
    let start = || packet(1 << 62, CONFIG);
    let cases = [
        (packet(1 << 62, &big), "4096x2320"),
        ([start(), packet(1 << 61, &[&big, KEY].concat())].concat(), "4096x2320"),
        (packet(1 << 62, &CONFIG[..8]), "sequence parameter set"),
        ([start(), packet(1 << 61, &[0, 0, 0, 8, 0x65])].concat(), "Annex B"),
        ([start(), packet(1 << 61, &[0, 0, 0, 1, 0xe5, 0x88])].concat(), "NAL header"),
    ];
    // Each waits a second for what the server has to say about it, so they go side by side
    std::thread::scope(|scope| {
        for (sent, why) in cases {
            scope.spawn(move || {
                let error = open_on(sent).unwrap_err();
                assert!(error.contains(why), "{error}, not {why}");
            });
        }
    });
}

#[test]
fn cut_off_and_garbage_input_is_refused() {
    let whole = [greeting(), packet(1 << 62, CONFIG)].concat();
    for end in 0..whole.len() {
        let from = &mut &whole[..end];
        let read = protocol::read_greeting(from).and_then(|_| protocol::read_message(from));
        assert!(read.is_err(), "cut at {end}: {read:?}");
    }
    let mut hevc = greeting();
    hevc[64..68].copy_from_slice(b"h265");
    assert!(protocol::read_greeting(&mut &hevc[..]).is_err());
    for bad in [
        packet(0, &[]),
        [&0u64.to_be_bytes()[..], &(protocol::MAX_PACKET + 1).to_be_bytes()].concat(),
        [&(1u64 << 62).to_be_bytes()[..], &1_000_000u32.to_be_bytes()].concat(),
        session(0, 720),
        session(100_000, 720),
        b"HTTP/1.1 200 OK\r\n\r\n".to_vec(),
    ] {
        assert!(protocol::read_message(&mut &bad[..]).is_err(), "{bad:?}");
    }
}

fn cameras() -> Vec<Camera> {
    protocol::parse_cameras(include_str!("../../tests/scrcpy/cameras.txt"))
}

#[test]
fn the_camera_list_a_phone_gave_is_read_without_its_high_speed_sizes() {
    let cameras = cameras();
    assert_eq!(cameras.iter().map(|c| (c.id.as_str(), c.facing)).collect::<Vec<_>>(), [("0", Facing::Back), ("1", Facing::Front)]);
    assert_eq!(cameras[0].fps, [15, 20, 24, 30]);
    assert_eq!(cameras[0].sizes, [(4032, 3024), (3840, 2160), (1920, 1080), (1280, 720), (176, 144)]);
    assert!(!cameras[1].sizes.contains(&(1920, 1080)), "1920x1080 is only a high speed size on this one");
    assert!(protocol::parse_cameras("--camera-id=0;reboot    (back)\ngarbage\n    - 10x").iter().all(|c| c.id != "0;reboot"));
}

#[test]
fn only_an_address_can_be_connected_to_again() {
    assert!(protocol::address("192.168.1.9:5555"));
    assert!(!protocol::address("cable1") && !protocol::address("adb-ABC-xyz._adb-tls-connect._tcp"));
}

#[test]
fn a_wireless_phone_is_known_by_its_hardware_serial() {
    assert_eq!(protocol::hardware_id("R58MC0\r\n").as_deref(), Some("R58MC0"));
    for bad in ["", "\n", "error: closed", "a;reboot"] {
        assert_eq!(protocol::hardware_id(bad), None, "{bad:?}");
    }
    let services = "List of discovered mdns services\n\
        adb-R58MC0-XtV2dD\t_adb-tls-pairing._tcp\t192.168.1.9:44067\n\
        adb-OTHER-aaaaaa\t_adb-tls-connect._tcp\t192.168.1.8:40000\n\
        adb-R58MC0-XtV2dD\t_adb-tls-connect._tcp\t192.168.1.9:43057\n";
    assert_eq!(protocol::advertised(services, "R58MC0").as_deref(), Some("192.168.1.9:43057"));
    assert_eq!(protocol::advertised(services, "R58"), None);
}

#[test]
fn one_wireless_phone_is_offered_once() {
    let device = |serial: &str, state: &str| Device { serial: serial.into(), state: state.into(), model: "Pixel 7".into(), usb_port: false };
    let mdns = "adb-R58MC0-XtV2dD._adb-tls-connect._tcp";
    let ids = ["10.0.0.2:40000", "10.0.0.2:43000", mdns, "R58MC0"].map(|s| (s.to_string(), "R58MC0".to_string()));
    let mut state = State { ids: ids.into(), ..State::default() };
    state.set_devices(vec![device("10.0.0.2:40000", "offline"), device("10.0.0.2:43000", "device"), device(mdns, "device"), device("R58MC0", "device")]);
    let listed = |state: &State| state.listed().iter().map(|d| d.serial.clone()).collect::<Vec<_>>();
    assert_eq!(listed(&state), [mdns, "R58MC0"], "the cable stays a choice of its own");
    assert_eq!(state.serial().as_deref(), Some(mdns), "the one taken is one that's offered");
    state.device = Some("10.0.0.2:43000".into());
    assert_eq!(listed(&state), ["10.0.0.2:43000", "R58MC0"], "the picked entry stays the one shown");
}

#[test]
fn a_start_asks_only_for_what_the_camera_has() {
    let cameras = cameras();
    let ask = |picked: Picked| plan(&picked, &cameras);
    assert_eq!(ask(Picked::default()), Plan { camera: Some("0".into()), facing: Facing::Back, size: (1920, 1080), fps: 30 });
    let front = ask(Picked { camera: Some("front".into()), ..Picked::default() });
    assert_eq!((front.camera.as_deref(), front.size), (Some("1"), (1920, 1440)), "no 1080p: the largest up to it");
    // A camera, size and rate picked on another phone
    let other = ask(Picked { camera: Some("id:7".into()), size: Some((800, 600)), fps: Some(60), ..Picked::default() });
    assert_eq!(other, Plan { camera: Some("0".into()), facing: Facing::Back, size: (1920, 1080), fps: 30 });
    assert!(!usable_sizes(&cameras[0]).contains(&(4032, 3024)), "more than encoders take");
    let unknown = plan(&Picked { camera: Some("front".into()), ..Picked::default() }, &[]);
    assert!(server_options(&unknown, None).contains(&"camera_facing=front".to_string()));
}

#[test]
fn the_card_lists_the_sizes_people_know() {
    let camera = |sizes: &[(u32, u32)]| Camera { id: "0".into(), facing: Facing::Back, sizes: sizes.to_vec(), fps: vec![30], zoom: None };
    let many = camera(&[(3840, 2160), (3712, 2088), (3264, 1840), (2560, 1920), (1920, 1088), (1920, 1080), (1088, 1080), (1280, 720)]);
    assert_eq!(offered_sizes(&many), [(3840, 2160), (2560, 1920), (1920, 1080), (1280, 720)]);
    let odd = camera(&[(1920, 1080), (1696, 1680), (960, 960)]);
    assert_eq!(offered_sizes(&odd), [(1696, 1680), (1920, 1080), (960, 960)], "hardly any common ones: all of them");
    // An unusual size somebody picked before still goes to the phone
    let picked = Picked { size: Some((3264, 1840)), ..Picked::default() };
    assert_eq!(plan(&picked, &[many]).size, (3264, 1840));
}

#[test]
fn a_phone_is_turned_upright_only_when_it_says_how_it_is_held() {
    let turned = |dump: &str, facing| protocol::parse_held(dump).map(|held| upright_turn(facing, held));
    // Upright, then on its two sides: the sensor's own landscape needs no turn
    for (value, back, front) in [("0", 90, 270), ("1", 0, 0), ("3", 180, 180), ("ROTATION_0", 90, 270), ("ROTATION_90", 0, 0), ("ROTATION_270", 180, 180)] {
        let dump = format!("    mProposedRotation={value}\n");
        assert_eq!((turned(&dump, Facing::Back), turned(&dump, Facing::Front)), (Some(back), Some(front)), "{value}");
    }
    assert_eq!(turned("    mProposedRotation=-1\n", Facing::Back), None, "flat, or the screen is off");
    assert_eq!(turned("", Facing::Back), None);
}

#[test]
fn settings_are_kept_for_each_phone() {
    let saved = json!({"device": "cable1", "phones": {"cable1": {"name": "Pixel 7", "camera": "id:2", "size": [1280, 720], "fps": 24},
                                                      "other": {"camera": "; rm", "size": [1], "fps": 0}}});
    let mut plugin = ScrcpyPlugin::new(Adb { find: || None, serve: || () }, PathBuf::new());
    plugin.set_config(&saved).unwrap();
    assert_eq!(plugin.get_config(), json!({"device": "cable1", "phones": {"cable1": saved["phones"]["cable1"], "other": {}}}));
    assert_eq!(plugin.devices(), [("cable1".to_string(), "Pixel 7 (not connected)".to_string())]);
}

#[test]
fn the_vendored_server_is_the_released_one() {
    let digest = ring::digest::digest(&ring::digest::SHA256, adb::server_bytes());
    let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!((protocol::VERSION, hex.as_str()), ("5.2", "24c077cb675b72adfa759e9d46a561585201a999fba172e196de85c71aae7e56"));
}

/// Stands in for the server behind a forward: nothing listens at first, then it takes the video and control sockets and sends video.
fn phone_with_control(listener: &TcpListener) -> (TcpStream, TcpStream) {
    drop(listener.accept().unwrap());
    let (mut socket, _) = listener.accept().unwrap();
    socket.write_all(&[0]).unwrap();
    let (control, _) = listener.accept().unwrap();
    socket.write_all(&[greeting(), video()].concat()).unwrap();
    (socket, control)
}

fn phone(listener: &TcpListener) -> TcpStream {
    phone_with_control(listener).0
}

#[test]
fn a_feed_stops_mid_read_and_reports_a_phone_that_went_away() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || (phone(&listener), phone(&listener)));
    let open = || feed::ScrcpyFeed::open(adb::Server::standing_in(port), &OpenStop::default(), &control::Live::default()).unwrap_or_else(|e| panic!("{e}"));
    let mut first = open();
    let mut second = open();
    let (held, gone) = server.join().unwrap();
    for feed in [&mut first, &mut second] {
        assert_eq!(feed.read().unwrap().data, first_picture());
        assert_eq!(feed.read().unwrap().data, next_picture());
    }
    let stopper = first.stopper();
    let began = Instant::now();
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        stopper.stop();
    });
    assert_eq!(first.read().unwrap_err(), FeedEnd::Stopped);
    assert!(began.elapsed() < Duration::from_secs(2), "the blocked read didn't end with the stop");
    stopping.join().unwrap();
    drop(gone);
    assert!(matches!(second.read(), Err(FeedEnd::Error(why)) if why.contains("closed")));
    drop(held);
}

#[test]
fn stopping_ends_an_open_that_waits_for_the_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || listener.accept().unwrap().0);
    let open = OpenStop::default();
    let stop = open.clone();
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        stop.stop();
    });
    let began = Instant::now();
    assert!(feed::ScrcpyFeed::open(adb::Server::standing_in(port), &open, &control::Live::default()).is_err());
    assert!((Duration::from_millis(200)..Duration::from_secs(3)).contains(&began.elapsed()), "{:?}", began.elapsed());
    stopping.join().unwrap();
    drop(server.join().unwrap());
}

/// A shell script that answers as adb would, writing down its calls. {at} in a case stands for the folder it works in.
#[cfg(unix)]
macro_rules! fake_adb {
    ($name:literal, $cases:expr) => {{
        use std::os::unix::fs::PermissionsExt;
        static ADB: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        let folder = telescope_core::testing::scratch_dir($name);
        let cases = $cases.replace("{at}", &folder.display().to_string());
        std::fs::write(folder.join("adb"), format!("#!/bin/sh\necho \"$@\" >> '{}/calls'\ncase \"$*\" in\n{cases}\nesac\n", folder.display())).unwrap();
        std::fs::set_permissions(folder.join("adb"), std::fs::Permissions::from_mode(0o755)).unwrap();
        ADB.set(folder.join("adb")).unwrap();
        (Adb { find: || ADB.get().cloned(), serve: || () }, folder)
    }};
}

#[cfg(unix)]
fn calls(folder: &std::path::Path) -> String {
    std::fs::read_to_string(folder.join("calls")).unwrap_or_default()
}

/// Waits for something another thread or process does.
#[cfg(unix)]
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The port the script was asked to forward, once it was.
#[cfg(unix)]
fn forwarded(folder: &std::path::Path) -> u16 {
    let mut port = 0;
    until("no forward was asked for", || {
        let text = std::fs::read_to_string(folder.join("forwarded")).unwrap_or_default();
        port = text.trim().strip_prefix("tcp:").and_then(|p| p.parse().ok()).unwrap_or(0);
        port != 0
    });
    port
}

/// What listens on that port.
#[cfg(unix)]
fn listening(folder: &std::path::Path) -> TcpListener {
    let port = forwarded(folder);
    adb::KEPT.lock().unwrap().remove(&port).expect("the port the app picked")
}

/// The whole open against the script.
#[cfg(unix)]
#[test]
fn a_wireless_phone_adb_dropped_is_connected_again_and_streams() {
    let (adb, folder) = fake_adb!("scrcpy-adb", "\
        'devices -l') cat '{at}/devices' ;;\n\
        'connect 10.0.0.2:5555') cp '{at}/back' '{at}/devices' ;;\n\
        *'forward tcp:'*) echo \"$4\" > '{at}/forwarded' ;;\n\
        *list_camera_sizes=true) cat '{at}/cameras' ;;\n\
        *mProposedRotation*) echo '    mProposedRotation=0' ;;\n\
        *video_source=camera*) exec sleep 30 ;;");
    let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).unwrap();
    write("devices", "List of devices attached\n");
    write("back", "List of devices attached\n10.0.0.2:5555 device model:Test_Phone\n");
    write("cameras", include_str!("../../tests/scrcpy/cameras.txt"));
    let mut plugin = ScrcpyPlugin::new(adb, folder.clone());
    plugin.set_config(&json!({"device": "10.0.0.2:5555", "phones": {"10.0.0.2:5555": {"camera": "front"}}})).unwrap();
    let asked = folder.clone();
    let server = std::thread::spawn(move || phone(&listening(&asked)));
    let source = ScrcpySource(plugin.shared.clone());
    let (codec, mut feed) = source.open_feed().unwrap_or_else(|e| panic!("{e}"));
    let socket = server.join().unwrap();
    assert_eq!((codec, feed.read().unwrap().data), (Codec::H264, first_picture()));
    assert_eq!((source.auto_canvas(), source.fps(), source.waiting_text()), (Some((1920, 1440)), 30, String::new()));
    drop(feed);
    let calls = calls(&folder);
    let start = calls.lines().find(|l| l.contains("video_source=camera")).unwrap();
    for part in ["-s 10.0.0.2:5555 shell CLASSPATH=/data/local/tmp/telescope-scrcpy.jar", "com.genymobile.scrcpy.Server 5.2", "audio=false",
                 "control=true", "tunnel_forward=true", "camera_id=1", "camera_size=1920x1440", "camera_fps=30", "capture_orientation=270"] {
        assert!(start.contains(part), "{part} in {start}");
    }
    assert!(calls.contains("disconnect 10.0.0.2:5555") && calls.contains("forward --remove tcp:"), "{calls}");
    drop(socket);

    // The torch stays with its phone. Another one, on a camera with the same id, starts dark
    plugin.shared.live.set_torch(true).unwrap();
    write("devices", "List of devices attached\n10.0.0.2:5555 device model:Test_Phone\nOTHER device model:Other_Phone\n");
    for (serial, lit) in [("10.0.0.2:5555", true), ("OTHER", false)] {
        plugin.shared.state().device = Some(serial.into());
        plugin.shared.state().phones.entry(serial.into()).or_default().camera = Some("front".into());
        std::fs::remove_file(folder.join("forwarded")).unwrap();
        std::fs::remove_file(folder.join("calls")).unwrap();
        let asked = folder.clone();
        let server = std::thread::spawn(move || phone_with_control(&listening(&asked)));
        let feed = source.open_feed().unwrap_or_else(|e| panic!("{e}")).1;
        let sockets = server.join().unwrap();
        drop(feed);
        let calls = std::fs::read_to_string(folder.join("calls")).unwrap();
        let start = calls.lines().find(|l| l.contains("video_source=camera")).unwrap();
        assert!(start.contains("camera_id=1") && start.contains("camera_torch=true") == lit, "{serial}: {start}");
        drop(sockets);
    }
}

#[cfg(unix)]
#[test]
fn a_phone_whose_wireless_port_changed_keeps_its_pick_and_settings() {
    let (adb, folder) = fake_adb!("scrcpy-port", "\
        'devices -l') cat '{at}/devices' ;;\n\
        *'getprop ro.serialno') echo R58MC0 ;;");
    let mdns = "adb-R58MC0-XtV2dD._adb-tls-connect._tcp";
    let list = format!("List of devices attached\n10.0.0.2:40000 offline\n{mdns} device model:Test_Phone\n");
    std::fs::write(folder.join("devices"), list).unwrap();
    let mut plugin = ScrcpyPlugin::new(adb, folder.clone());
    let saved = json!({"device": "10.0.0.2:40000", "phones": {"10.0.0.2:40000": {"id": "R58MC0", "camera": "front", "fps": 24}}});
    plugin.set_config(&saved).unwrap();
    assert_eq!(plugin.shared.ready_phone(true, &OpenStop::default()).map_err(|t| t.reason()), Ok(mdns.to_string()));
    let kept = json!({"id": "R58MC0", "camera": "front", "fps": 24});
    assert_eq!(plugin.get_config(), json!({"device": mdns, "phones": {mdns: kept}}));
    assert_eq!(plugin.devices(), [(mdns.to_string(), "Test Phone (Wi-Fi)".to_string())]);
    assert!(!calls(&folder).lines().any(|l| l.starts_with("connect ")), "nothing to connect: adb already had it");
}

#[cfg(unix)]
#[test]
fn a_phone_on_a_new_port_is_found_by_what_it_announces() {
    let (adb, folder) = fake_adb!("scrcpy-announced", "\
        'devices -l') cat '{at}/devices' ;;\n\
        'mdns services') printf 'adb-R58MC0-XtV2dD\\t_adb-tls-connect._tcp\\t10.0.0.2:43000\\n' ;;\n\
        'connect 10.0.0.2:43000') cp '{at}/back' '{at}/devices' ;;\n\
        *'getprop ro.serialno') echo R58MC0 ;;");
    std::fs::write(folder.join("devices"), "List of devices attached\n").unwrap();
    std::fs::write(folder.join("back"), "List of devices attached\n10.0.0.2:43000 device model:Test_Phone\n").unwrap();
    let mut plugin = ScrcpyPlugin::new(adb, folder.clone());
    plugin.set_config(&json!({"device": "10.0.0.2:40000", "phones": {"10.0.0.2:40000": {"id": "R58MC0", "size": [1280, 720]}}})).unwrap();
    assert_eq!(plugin.shared.ready_phone(true, &OpenStop::default()).map_err(|t| t.reason()), Ok("10.0.0.2:43000".to_string()));
    let kept = json!({"id": "R58MC0", "size": [1280, 720]});
    assert_eq!(plugin.get_config(), json!({"device": "10.0.0.2:43000", "phones": {"10.0.0.2:43000": kept}}));
    assert!(calls(&folder).contains("connect 10.0.0.2:40000"), "the old address is tried first: {}", calls(&folder));
}

#[cfg(unix)]
#[test]
fn a_stop_while_adb_is_still_forwarding_removes_that_forward() {
    let (adb, folder) = fake_adb!("scrcpy-forward", "*'forward tcp:'*) echo \"$4\" > '{at}/forwarded'; exec sleep 30 ;;");
    let open = OpenStop::default();
    let (stop, asked) = (open.clone(), folder.clone());
    let stopping = std::thread::spawn(move || {
        let port = forwarded(&asked);
        stop.stop();
        port
    });
    assert!(adb.start("cable1", &folder.join("adb"), &[], &open).is_err());
    let port = stopping.join().unwrap();
    assert!(calls(&folder).contains(&format!("-s cable1 forward --remove tcp:{port}")), "{}", calls(&folder));
}

#[cfg(unix)]
#[test]
fn a_camera_telescopes_own_app_has_is_left_alone() {
    let (adb, folder) = fake_adb!("scrcpy-taken", "\
        'devices -l') printf 'List of devices attached\\ncable1 device model:Test_Phone\\n' ;;\n\
        *media.camera*) cat '{at}/clients' ;;");
    let clients = "Active Camera Clients:\n[\n(Camera ID: 0, Cost: 100, PID: 7, Score: 0, State: 2User Id: 0, Client Package Name: com.telescope, \
                   Conflicting Client Devices: {})]\nAllowed user IDs: 0\n";
    std::fs::write(folder.join("clients"), clients).unwrap();
    let source = ScrcpySource(ScrcpyPlugin::new(adb, folder.clone()).shared.clone());
    assert!(source.open_feed().is_err());
    assert_eq!(source.waiting_text(), Trouble::TelescopeHasIt.text());
    assert_eq!(source.lost_hint(), Trouble::TelescopeHasIt.text(), "the banner doesn't blame the cable");
    let calls = calls(&folder);
    assert!(!calls.contains("push") && !calls.contains("forward"), "{calls}");
    assert!(protocol::telescope_among(&clients.replace("com.telescope", "com.telescope.dev")));
    assert!(!protocol::telescope_among(&clients.replace("com.telescope", "com.android.camera")));
    assert!(!protocol::telescope_among("Active Camera Clients:\n[]\nAllowed user IDs: 0\nCONNECT device 0 client for Client Package Name: com.telescope,"));
}

#[cfg(unix)]
#[test]
fn a_helper_adb_leaves_behind_does_not_hold_the_answer() {
    let (adb, _) = fake_adb!("scrcpy-helper", "'devices -l') echo 'cable1 device'; sleep 20 & ;;");
    let began = Instant::now();
    assert_eq!(adb.devices(&OpenStop::default()).unwrap().len(), 1);
    assert!(began.elapsed() < Duration::from_secs(3), "{:?}", began.elapsed());
}

#[cfg(unix)]
#[test]
fn turning_the_plugin_off_ends_a_camera_listing() {
    let (adb, folder) = fake_adb!("scrcpy-listing", "*list_camera_sizes=true) exec sleep 30 ;;");
    let mut plugin = ScrcpyPlugin::new(adb, folder.clone());
    plugin.shared.state().set_devices(vec![Device { serial: "cable1".into(), state: "device".into(), ..Device::default() }]);
    plugin.list_cameras();
    until("no listing started", || calls(&folder).contains("list_camera_sizes"));
    plugin.shutdown(&mut telescope_core::testing::FakeHost::new());
    until("the listing went on", || !plugin.shared.listing.load(Ordering::SeqCst));
    assert!(!plugin.shared.state().cameras.contains_key("cable1"), "a cancelled listing isn't a phone with no cameras");
}

#[cfg(unix)]
#[test]
fn a_phone_is_picked_by_the_list_the_card_shows() {
    let (adb, folder) = fake_adb!("scrcpy-picked", "'devices -l') echo;;");
    let mut plugin = ScrcpyPlugin::new(adb, folder);
    let device = |serial: &str| Device { serial: serial.into(), state: "device".into(), ..Device::default() };
    plugin.shared.state().set_devices(vec![device("one"), device("two")]);
    let shown = plugin.card().unwrap().ui.props["device-items"].as_array().unwrap().len();
    // A look at the phones finds the first one gone, and the card hasn't heard yet
    plugin.shared.state().set_devices(vec![device("two"), device("three")]);
    let pick = UiEvent { ui: "card".into(), callback: "device-picked".into(), args: vec![json!(1)] };
    plugin.on_ui(&mut telescope_core::testing::FakeHost::new(), &pick);
    assert_eq!((shown, plugin.shared.state().device.clone()), (2, Some("two".into())));
}

#[cfg(unix)]
#[test]
fn the_source_goes_by_the_picked_phone_whatever_else_is_plugged_in() {
    let (adb, folder) = fake_adb!("scrcpy-named", "'devices -l') echo;;");
    let mut plugin = ScrcpyPlugin::new(adb, folder.clone());
    let mut host = telescope_core::testing::FakeHost::new();
    let device = |serial: &str, model: &str| Device { serial: serial.into(), state: "device".into(), model: model.into(), ..Device::default() };
    let name = |plugin: &ScrcpyPlugin| ScrcpySource(plugin.shared.clone()).name();
    plugin.shared.state().set_devices(vec![device("one", "Slab 4"), device("two", "Tablo 9")]);
    plugin.card();
    assert_eq!(name(&plugin), "Android through scrcpy", "nobody picked one yet");
    plugin.on_ui(&mut host, &UiEvent { ui: "card".into(), callback: "device-picked".into(), args: vec![json!(1)] });
    assert_eq!(name(&plugin), "Tablo 9 through scrcpy");
    assert_eq!(host.calls.iter().filter(|c| c.starts_with("add_stream_source")).count(), 1, "{:?}", host.calls);
    plugin.shared.state().set_devices(vec![device("one", "Slab 4")]);
    let mut again = ScrcpyPlugin::new(adb, folder);
    again.set_config(&plugin.get_config()).unwrap();
    assert_eq!((name(&plugin), name(&again)), ("Tablo 9 through scrcpy".into(), "Tablo 9 through scrcpy".into()));
}

/// What the sound only server sends after the dummy byte: the device name, the codec, then blocks of stereo.
fn sound(codec: &[u8; 4], frames: &[(i16, i16)]) -> Vec<u8> {
    let mut out = b"Test Phone".to_vec();
    out.resize(64, 0);
    out.extend(codec);
    if !frames.is_empty() {
        let data: Vec<u8> = frames.iter().flat_map(|(l, r)| [l.to_le_bytes(), r.to_le_bytes()].concat()).collect();
        out.extend(packet(1000, &data));
    }
    out
}

fn mono(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

#[test]
fn the_phones_stereo_sound_comes_out_mono() {
    let bytes = sound(b"\0raw", &[(100, 300), (-32768, -32768), (32767, 32767), (-5, 5)]);
    let from = &mut &bytes[..];
    assert_eq!(protocol::read_sound_greeting(from), Ok(()));
    assert_eq!(protocol::read_sound(from), Ok(mono(&[200, -32768, 32767, 0])));
    for end in 0..bytes.len() {
        let from = &mut &bytes[..end];
        let read = protocol::read_sound_greeting(from).and_then(|()| protocol::read_sound(from));
        assert!(read.is_err(), "cut at {end}: {read:?}");
    }
    for refused in [[0, 0, 0, 0], [0, 0, 0, 1], *b"opus"] {
        assert!(protocol::read_sound_greeting(&mut &sound(&refused, &[])[..]).is_err(), "{refused:?}");
    }
    for bad in [packet(0, &[1, 2, 3, 4, 5, 6]), packet(1 << 62, &[0; 4]), session(1280, 720)] {
        assert!(protocol::read_sound(&mut &bad[..]).is_err(), "{bad:?}");
    }
}

/// The sound only server behind a forward.
#[cfg(unix)]
fn mic_phone(folder: &std::path::Path, codec: &'static [u8; 4]) -> std::thread::JoinHandle<TcpStream> {
    let folder = folder.to_path_buf();
    std::thread::spawn(move || {
        let listener = listening(&folder);
        let (mut socket, _) = listener.accept().unwrap();
        let frames: &[(i16, i16)] = if codec == b"\0raw" { &[(1000, 2000)] } else { &[] };
        socket.write_all(&[[0].as_slice(), &sound(codec, frames)].concat()).unwrap();
        socket
    })
}

#[cfg(unix)]
#[test]
fn the_microphone_comes_from_a_server_that_sends_only_sound() {
    let (adb, folder) = fake_adb!("scrcpy-mic", "\
        'devices -l') printf 'List of devices attached\\ncable1 device model:Test_Phone\\n' ;;\n\
        *'forward tcp:'*) echo \"$4\" > '{at}/forwarded' ;;\n\
        *video=false*) exec sleep 30 ;;");
    let plugin = ScrcpyPlugin::new(adb, folder.clone());
    let mics = plugin.mics();
    assert!(mics.open("webcam:usb").is_none() && !mics.has("webcam:usb"));
    let server = mic_phone(&folder, b"\0raw");
    let mut mic = mics.open(SCRCPY_SOURCE).unwrap().unwrap_or_else(|e| panic!("{e}"));
    let _socket = server.join().unwrap();
    let said = calls(&folder);
    let start = said.lines().find(|l| l.contains("com.genymobile.scrcpy.Server")).unwrap();
    for part in ["-s cable1 shell CLASSPATH=/data/local/tmp/telescope-scrcpy-mic.jar", "video=false", "audio=true", "audio_source=mic",
                 "audio_codec=raw", "control=false", "tunnel_forward=true"] {
        assert!(start.contains(part), "{part} in {start}");
    }
    assert!(!start.contains("video_source") && !start.contains("audio=false"), "{start}");
    assert!(said.contains("forward --remove tcp:"), "the forward goes once the socket is through it: {said}");
    assert_eq!(mic.read().unwrap().data, mono(&[1500]));
    let stopper = mic.stopper().unwrap();
    let began = Instant::now();
    let stopping = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        stopper.stop();
    });
    assert_eq!(mic.read().unwrap_err(), FeedEnd::Stopped);
    assert!(began.elapsed() < Duration::from_secs(2), "the blocked read didn't end with the stop");
    stopping.join().unwrap();
    drop(mic);
    assert_eq!(calls(&folder).matches("forward --remove").count(), 1, "removed once: the port may be someone else's by now");
}

#[cfg(unix)]
#[test]
fn a_phone_that_wont_give_its_microphone_says_so() {
    let (adb, folder) = fake_adb!("scrcpy-mic-refused", "\
        'devices -l') printf 'List of devices attached\\ncable1 device model:Test_Phone\\n' ;;\n\
        *'forward tcp:'*) echo \"$4\" > '{at}/forwarded' ;;\n\
        *video=false*) exec sleep 30 ;;");
    let mics = ScrcpyPlugin::new(adb, folder.clone()).mics();
    let server = mic_phone(&folder, &[0, 0, 0, 0]);
    let refused = mics.open(SCRCPY_SOURCE).unwrap().err();
    assert_eq!(refused.as_deref(), Some("The phone couldn't start its microphone"));
    drop(server.join().unwrap());
}

#[test]
fn a_running_mic_follows_the_picked_phone_and_waits_for_it() {
    let mut plugin = ScrcpyPlugin::new(Adb { find: || None, serve: || () }, PathBuf::new());
    let mics = plugin.mics();
    assert_eq!(mics.key(SCRCPY_SOURCE), "scrcpy://");
    plugin.set_config(&json!({"device": "cable1"})).unwrap();
    assert_eq!(mics.key(SCRCPY_SOURCE), "scrcpy://127.0.0.1/usb/cable1");
    plugin.set_config(&json!({"device": "10.0.0.2:5555"})).unwrap();
    assert_eq!(mics.key(SCRCPY_SOURCE), "scrcpy://10.0.0.2:5555");
    assert_eq!(mics.open(SCRCPY_SOURCE).unwrap().err().as_deref(), Some("adb isn't installed"));
}

#[test]
fn the_adb_banner_has_a_get_adb_button_only_on_windows() {
    use telescope_core::ui::IssueDoes;
    let windows = no_adb_issue(true);
    assert_eq!(windows.actions.len(), 1);
    assert_eq!(windows.actions[0].does, IssueDoes::Plugin { id: GET_ADB.into() });
    assert!(no_adb_issue(false).actions.is_empty());
}

#[test]
fn the_server_gets_its_torch_and_zoom_orders_as_documented() {
    // CONTROL_MSG_TYPE_CAMERA_SET_TORCH, then a boolean. ZOOM_IN and ZOOM_OUT are the type alone
    assert_eq!(control::torch_message(true), [18, 1]);
    assert_eq!(control::torch_message(false), [18, 0]);
    assert_eq!(control::zoom_messages(0, 3), [19, 19, 19]);
    assert_eq!(control::zoom_messages(2, -1), [20, 20, 20]);
    assert!(control::zoom_messages(4, 4).is_empty());
}

#[test]
fn the_card_is_offered_the_zoom_and_torch_the_camera_has() {
    let cameras = cameras();
    let (back, front) = (&cameras[0], &cameras[1]);
    assert_eq!(back.zoom, Some((1.0, 8.0)));
    assert_eq!(front.zoom, Some((1.0, 4.0)));
    let has_torch = |state: &Value| !state["missing_controls"].as_array().unwrap().contains(&json!("torch"));
    let state = control::state(Some(back), Facing::Back, true, 5);
    assert_eq!((has_torch(&state), &state["torch"], &state["own_zoom"]), (true, &json!(true), &json!({"min": 0, "max": 34, "now": 5})));
    // A front camera has no torch to offer, though it zooms
    let state = control::state(Some(front), Facing::Front, false, 0);
    assert_eq!((has_torch(&state), &state["own_zoom"]["max"]), (false, &json!(22)));
    // Before the phone's cameras are known only the torch of a back camera is there
    for (facing, torch) in [(Facing::Back, true), (Facing::Front, false)] {
        let state = control::state(None, facing, false, 0);
        assert_eq!((has_torch(&state), &state["own_zoom"]), (torch, &Value::Null));
    }
    // A camera that says nothing about its zoom or can't zoom has none
    let flat = Camera { zoom: Some((1.0, 1.0)), ..back.clone() };
    assert_eq!(control::zoom_steps(Some(&flat), 0), None);
    let silent = Camera { zoom: None, ..back.clone() };
    assert_eq!(control::zoom_steps(Some(&silent), 0), None);
}

#[test]
fn the_zoom_range_is_read_from_the_cameras_line() {
    let line = |range: &str| protocol::parse_cameras(&format!("--camera-id=0    (back, 4032x3024, fps={{15, 30}}, {range})\n")).remove(0);
    assert_eq!(line("zoom-range=[0.6, 10]").zoom, Some((0.6, 10.0)));
    assert_eq!(line("zoom-range=[0.6, 10]").fps, [15, 30]);
    for bad in ["", "zoom-range=[]", "zoom-range=[2, 1]", "zoom-range=[a, b]", "zoom-range=[0, 3]"] {
        assert_eq!(line(bad).zoom, None, "{bad}");
    }
}

#[test]
fn a_run_asks_the_server_for_the_torch_and_zoom_it_already_has() {
    let live = control::Live::default();
    live.for_camera(Some("0"));
    assert!(live.start_options().is_empty());
    live.set_zoom(16, (0, 34)).unwrap();
    live.set_torch(true).unwrap();
    assert_eq!(live.start_options(), ["camera_torch=true", "camera_zoom=2.6379"]);
    // The same camera again keeps them. Another one starts clean
    live.for_camera(Some("0"));
    assert_eq!(live.state(), (true, 16));
    live.for_camera(Some("1"));
    assert_eq!((live.state(), live.start_options()), ((false, 0), Vec::<String>::new()));
}

#[test]
fn the_cards_orders_reach_the_running_camera_in_order() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || phone_with_control(&listener));
    let live = control::Live::default();
    let mut feed = feed::ScrcpyFeed::open(adb::Server::standing_in(port), &OpenStop::default(), &live).unwrap();
    let (_video, mut control) = server.join().unwrap();
    feed.read().unwrap();
    live.set_torch(true).unwrap();
    live.set_zoom(3, (-5, 20)).unwrap();
    live.set_zoom(-9, (-5, 20)).unwrap();
    live.set_torch(false).unwrap();
    let expected = [&[18, 1][..], &[19, 19, 19], &[20; 8], &[18, 0]].concat();
    let mut got = vec![0; expected.len()];
    control.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    std::io::Read::read_exact(&mut control, &mut got).unwrap();
    assert_eq!(got, expected);
    assert_eq!(live.state(), (false, -5));
}

#[test]
fn a_torch_and_zoom_pressed_while_the_camera_starts_reach_it() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let live = control::Live::default();
    // What the server is started with, then a few seconds of pushing and opening the camera, then its control socket
    assert_eq!(live.start_options(), Vec::<String>::new());
    live.set_torch(true).unwrap();
    live.set_zoom(2, (-5, 20)).unwrap();
    live.attach(std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap());
    let (mut phone, _) = listener.accept().unwrap();
    phone.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let mut got = [0; 4];
    std::io::Read::read_exact(&mut phone, &mut got).unwrap();
    let [zoom, torch] = [control::zoom_messages(0, 2), control::torch_message(true).to_vec()];
    assert_eq!(got.to_vec(), [zoom, torch].concat(), "the card says {:?}", live.state());
}

#[cfg(unix)]
#[test]
fn the_camera_card_orders_go_through_the_source() {
    let (adb, folder) = fake_adb!("scrcpy-control", "'devices -l') echo;;");
    let plugin = ScrcpyPlugin::new(adb, folder);
    plugin.shared.state().cameras.insert("cable".into(), cameras());
    plugin.shared.state().device = Some("cable".into());
    let client = ScrcpySource(plugin.shared.clone()).control_client().unwrap();
    client.send(&json!({"action": "torch", "value": "1"})).unwrap();
    client.send(&json!({"action": "camera_zoom", "step": 4})).unwrap();
    assert_eq!(plugin.shared.live.state(), (true, 4));
    // Past the camera's range, or an action it doesn't know, changes nothing there
    client.send(&json!({"action": "camera_zoom", "step": 99})).unwrap();
    client.send(&json!({"action": "focus_distance", "value": 3})).unwrap();
    assert_eq!(plugin.shared.live.state(), (true, 34));
    client.send(&json!({"action": "torch", "value": "0"})).unwrap();
    assert!(!plugin.shared.live.state().0);
}

#[test]
fn the_pairing_form_takes_an_address_and_six_digits() {
    let ok = |typed: &str| protocol::pair_input(typed);
    assert_eq!(ok("192.168.1.20:37099 123456"), Ok(("192.168.1.20:37099".into(), "123456".into())));
    assert_eq!(ok("  192.168.1.20:37099   012345 "), Ok(("192.168.1.20:37099".into(), "012345".into())));
    assert!(ok("192.168.1.20:37099").is_err(), "no code");
    assert!(ok("").is_err());
    assert!(ok("192.168.1.20 123456").is_err(), "no port");
    assert!(ok("192.168.1.20:99999 123456").is_err(), "a port that doesn't exist");
    assert!(ok("phone.local:37099 123456").is_err(), "a name, not an address");
    assert!(ok("192.168.1.20:37099 12345").is_err(), "five digits");
    assert!(ok("192.168.1.20:37099 1234567").is_err(), "seven digits");
    assert!(ok("192.168.1.20:37099 12345a").is_err(), "a letter");
    assert!(ok("192.168.1.20:37099 123456 7").is_err(), "something extra");
    assert!(ok("[fe80::1]:37099 123456").is_ok(), "IPv6 in brackets");
}

#[test]
fn adb_pair_output_is_told_apart() {
    use protocol::Pairing::*;
    let said = "Successfully paired to 192.168.1.20:37099 [guid=adb-R58MC0-AbCdEf]\n";
    assert_eq!(protocol::parse_pair(said), Paired(Some("adb-R58MC0-AbCdEf".into())));
    assert_eq!(protocol::parse_pair("Successfully paired to 192.168.1.20:37099\n"), Paired(None), "an older adb names no guid");
    assert_eq!(protocol::parse_pair("Enter pairing code: Failed: Wrong password or connection was dropped.\n"), WrongCode);
    assert_eq!(protocol::parse_pair("error: protocol fault (couldn't read status message): Success\n"), WrongCode);
    assert_eq!(protocol::parse_pair("error: connection refused\n"), Failed("error: connection refused".into()));
    assert_eq!(protocol::parse_pair(""), Failed("adb said nothing".into()));
}

#[test]
fn the_wireless_address_comes_from_the_services_not_the_pairing_port() {
    let services = "List of discovered mdns services\n\
        adb-R58MC0-AbCdEf\t_adb-tls-connect._tcp.\t192.168.1.20:41234\n\
        adb-R58MC0-AbCdEf\t_adb-tls-pairing._tcp.\t192.168.1.20:37099\n\
        adb-OTHER-xyz\t_adb-tls-connect._tcp.\t192.168.1.30:40000\n";
    let target = |name| protocol::connect_target(services, "192.168.1.20:37099", name);
    assert_eq!(target(Some("adb-R58MC0-AbCdEf")).as_deref(), Some("192.168.1.20:41234"));
    assert_eq!(target(None).as_deref(), Some("192.168.1.20:41234"), "found by the computer's address");
    assert_eq!(target(Some("adb-OTHER-xyz")).as_deref(), Some("192.168.1.30:40000"), "the name wins");
    assert_eq!(protocol::connect_target("List of discovered mdns services\n", "192.168.1.20:37099", None), None);
    assert_eq!(protocol::connect_target(services, "192.168.1.99:37099", None), None, "a phone that isn't the one paired");
}

#[test]
fn adb_connect_output_is_read() {
    assert!(protocol::connected("connected to 192.168.1.20:41234\n"));
    assert!(protocol::connected("already connected to 192.168.1.20:41234\n"));
    assert!(!protocol::connected("failed to connect to '192.168.1.20:41234': Connection refused\n"));
    assert!(!protocol::connected("cannot connect to 192.168.1.20:41234: No route to host\n"));
    assert!(!protocol::connected(""));
}

#[test]
fn the_pairing_step_is_offered_and_answers_a_bad_form() {
    let mut host = telescope_core::testing::FakeHost::default();
    let mut plugin = ScrcpyPlugin::new(Adb { find: || None, serve: || () }, telescope_core::testing::scratch_dir("scrcpy-plugin"));
    plugin.setup(&mut host);
    let offered = host.events.iter().find_map(|e| match e {
        Event::SourceKindOffered { offer } if offer.id == PAIR_KIND => Some(offer.clone()),
        _ => None,
    }).expect("the pairing step is offered");
    assert!(offered.source.is_empty() && !offered.code_label.is_empty() && offered.systems == ["android"]);
    host.events.clear();
    plugin.on_event(&mut host, &Event::SourceAddressEntered { kind: PAIR_KIND.into(), address: "192.168.1.20:37099 12".into(), choice: String::new() });
    assert!(host.events.iter().any(|e| matches!(e, Event::SourceRefused { kind, .. } if kind == PAIR_KIND)));
    assert!(!host.events.iter().any(|e| matches!(e, Event::SourceStepBusy { .. })), "a bad form never starts the work");
    plugin.shutdown(&mut host);
    assert!(host.events.iter().any(|e| matches!(e, Event::SourceKindRemoved { kind } if kind == PAIR_KIND)));
}

#[test]
fn the_pairing_step_says_what_it_is_doing_and_stops_when_it_has_an_answer() {
    let mut host = telescope_core::testing::FakeHost::default();
    let mut plugin = ScrcpyPlugin::new(Adb { find: || None, serve: || () }, telescope_core::testing::scratch_dir("scrcpy-plugin"));
    plugin.setup(&mut host);
    let busy = |host: &telescope_core::testing::FakeHost| host.events.iter().filter_map(|e| match e {
        Event::SourceStepBusy { kind, text } if kind == PAIR_KIND => Some(text.clone()),
        _ => None,
    }).collect::<Vec<_>>();
    let posted = |token: &str, data: serde_json::Value| Event::Posted { owner: PLUGIN_NAME.into(), token: token.into(), data };

    host.events.clear();
    plugin.on_event(&mut host, &posted("pair_stage", json!({"text": "Connecting…"})));
    assert_eq!(busy(&host), ["Connecting…"]);

    host.events.clear();
    plugin.on_event(&mut host, &posted("paired", json!({"ok": false, "text": "Paired, but the phone didn't show up."})));
    assert_eq!(busy(&host), [""], "the line goes before the error shows");
    assert!(host.events.iter().any(|e| matches!(e, Event::SourceRefused { text, .. } if text.starts_with("Paired, but the phone"))));

    host.events.clear();
    plugin.on_event(&mut host, &posted("paired", json!({"ok": true, "text": ""})));
    assert_eq!(busy(&host), [""]);
    assert!(host.events.iter().any(|e| matches!(e, Event::SourceAdded { .. })));
}
