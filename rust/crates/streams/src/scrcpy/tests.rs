use super::protocol::{self, Assembler, Camera, Facing, Message};
use super::*;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};
use telescope_core::media::FeedEnd;

const CONFIG: &[u8] = &[0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x28, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80];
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

fn video() -> Vec<u8> {
    [packet(1 << 62, CONFIG), packet(1 << 61 | 1000, KEY), packet(2000, DELTA)].concat()
}

#[test]
fn a_stream_reads_as_its_size_then_keyframes_with_their_parameter_sets() {
    let bytes = [greeting(), video(), session(720, 1280)].concat();
    let from = &mut &bytes[..];
    assert_eq!(protocol::read_greeting(from), Ok((1280, 720)));
    let mut assembler = Assembler::default();
    let mut out = Vec::new();
    for _ in 0..3 {
        let Ok(Message::Media { config, key, data }) = protocol::read_message(from) else { panic!("not a media packet") };
        out.extend(assembler.push(config, key, data).unwrap());
    }
    assert_eq!(out, [[CONFIG, KEY].concat(), DELTA.to_vec()]);
    assert_eq!(protocol::read_message(from), Ok(Message::Session { width: 720, height: 1280 }));
}

#[test]
fn nothing_comes_out_before_a_keyframe_with_parameter_sets() {
    let mut assembler = Assembler::default();
    assert_eq!(assembler.push(false, false, DELTA.to_vec()), Ok(None));
    assert_eq!(assembler.push(false, true, KEY.to_vec()), Ok(None), "a keyframe with no parameter sets yet");
    assert_eq!(assembler.push(true, false, CONFIG.to_vec()), Ok(None));
    assert_eq!(assembler.push(false, false, DELTA.to_vec()), Ok(None), "a picture from before the new parameter sets' keyframe");
    assert!(assembler.push(false, true, vec![0, 0, 0, 8, 0x65]).is_err(), "length-prefixed H.264 isn't Annex B");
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
fn adb_devices_tells_usable_phones_and_wireless_ones_apart() {
    let list = "List of devices attached\n\
        cable1          device usb:1-1 product:p model:Pixel_7 transport_id:1\n\
        192.168.1.9:5555 offline transport_id:2\n\
        adb-ABC-xyz._adb-tls-connect._tcp unauthorized transport_id:3\n";
    let devices = protocol::parse_devices(list);
    assert_eq!(devices.iter().map(|d| (d.ready(), protocol::wireless(&d.serial), protocol::address(&d.serial))).collect::<Vec<_>>(),
               [(true, false, false), (false, true, true), (false, true, false)]);
    assert_eq!(devices[0].model, "Pixel 7");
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
    assert!(!offered_sizes(&cameras[0]).contains(&(4032, 3024)), "more than encoders take");
    let unknown = plan(&Picked { camera: Some("front".into()), ..Picked::default() }, &[]);
    assert!(server_options(&unknown, None).contains(&"camera_facing=front".to_string()));
}

#[test]
fn a_phone_is_turned_upright_only_when_it_says_how_it_is_held() {
    let turned = |dump: &str, facing| protocol::parse_held(dump).map(|held| upright_turn(facing, held));
    // Upright, then on its two sides: the sensor's own landscape needs no turn
    for (quarters, back, front) in [(0, 90, 270), (1, 0, 0), (3, 180, 180)] {
        let dump = format!("    mProposedRotation={quarters}\n");
        assert_eq!((turned(&dump, Facing::Back), turned(&dump, Facing::Front)), (Some(back), Some(front)), "{quarters}");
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
    assert_eq!((protocol::VERSION, hex.as_str()), ("5.1", "7adb82c9634e015df3b34d7eef44a2a0fde4cd2a5d302a886e438e47f15c1739"));
}

/// Stands in for the server behind a forward: nothing listens at first, then it greets and sends video.
fn phone(listener: &TcpListener) -> TcpStream {
    drop(listener.accept().unwrap());
    let (mut socket, _) = listener.accept().unwrap();
    socket.write_all(&[[0].as_slice(), &greeting(), &video()].concat()).unwrap();
    socket
}

#[test]
fn a_feed_stops_mid_read_and_reports_a_phone_that_went_away() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || (phone(&listener), phone(&listener)));
    let open = || feed::ScrcpyFeed::open(adb::Server::standing_in(port), &OpenStop::default()).unwrap_or_else(|e| panic!("{e}"));
    let mut first = open();
    let mut second = open();
    let (held, gone) = server.join().unwrap();
    for feed in [&mut first, &mut second] {
        assert_eq!(feed.read().unwrap().data, [CONFIG, KEY].concat());
        assert_eq!(feed.read().unwrap().data, DELTA);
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
    assert!(feed::ScrcpyFeed::open(adb::Server::standing_in(port), &open).is_err());
    assert!((Duration::from_millis(200)..Duration::from_secs(3)).contains(&began.elapsed()), "{:?}", began.elapsed());
    stopping.join().unwrap();
    drop(server.join().unwrap());
}

/// The whole open against a shell script that answers as adb would.
#[cfg(unix)]
#[test]
fn a_wireless_phone_adb_dropped_is_connected_again_and_streams() {
    use std::os::unix::fs::PermissionsExt;
    static ADB: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let folder = telescope_core::testing::scratch_dir("scrcpy-adb");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = folder.display();
    let script = format!("#!/bin/sh\necho \"$@\" >> '{at}/calls'\ncase \"$*\" in\n\
        'devices -l') cat '{at}/devices' ;;\n\
        'connect 10.0.0.2:5555') cp '{at}/back' '{at}/devices' ;;\n\
        *'forward tcp:0 '*) cat '{at}/port' ;;\n\
        *list_camera_sizes=true) cat '{at}/cameras' ;;\n\
        *mProposedRotation*) echo '    mProposedRotation=0' ;;\n\
        *video_source=camera*) exec sleep 30 ;;\n\
        esac\n");
    let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).unwrap();
    write("adb", &script);
    std::fs::set_permissions(folder.join("adb"), std::fs::Permissions::from_mode(0o755)).unwrap();
    write("devices", "List of devices attached\n");
    write("back", "List of devices attached\n10.0.0.2:5555 device model:Test_Phone\n");
    write("port", &listener.local_addr().unwrap().port().to_string());
    write("cameras", include_str!("../../tests/scrcpy/cameras.txt"));
    ADB.set(folder.join("adb")).unwrap();
    let mut plugin = ScrcpyPlugin::new(Adb { find: || ADB.get().cloned(), serve: || () }, folder.clone());
    plugin.set_config(&json!({"device": "10.0.0.2:5555", "phones": {"10.0.0.2:5555": {"camera": "front"}}})).unwrap();
    let server = std::thread::spawn(move || phone(&listener));
    let source = ScrcpySource(plugin.shared.clone());
    let (codec, mut feed) = source.open_feed().unwrap_or_else(|e| panic!("{e}"));
    let socket = server.join().unwrap();
    assert_eq!((codec, feed.read().unwrap().data), (Codec::H264, [CONFIG, KEY].concat()));
    assert_eq!((source.auto_canvas(), source.fps(), source.waiting_text()), (Some((1920, 1440)), 30, String::new()));
    drop(feed);
    let calls = std::fs::read_to_string(folder.join("calls")).unwrap();
    let start = calls.lines().find(|l| l.contains("video_source=camera")).unwrap();
    for part in ["-s 10.0.0.2:5555 shell CLASSPATH=/data/local/tmp/telescope-scrcpy-", "com.genymobile.scrcpy.Server 5.1", "audio=false",
                 "control=false", "tunnel_forward=true", "camera_id=1", "camera_size=1920x1440", "camera_fps=30", "capture_orientation=270"] {
        assert!(start.contains(part), "{part} in {start}");
    }
    assert!(calls.contains("disconnect 10.0.0.2:5555") && calls.contains("forward --remove tcp:"), "{calls}");
    drop(socket);
}
