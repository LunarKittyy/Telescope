use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use telescope_core::media::FeedEnd;

const HELLO: &[u8] = br#"{"app":"LensLink","protocol":1,"kind":"camera"}"#;
const STANDBY: &[u8] = br#"{"app":"LensLink","protocol":1,"kind":"camera","standby":true}"#;
const CONFIG: &[u8] = br#"{"codec":"h264","width":1280,"height":720,"fps":30,"kind":"camera"}"#;
const DEPENDENT: &[u8] = &[0, 0, 1, 0x41, 0x80];
// Baseline 1280x720 SPS, PPS and IDR NALs.
const KEYFRAME: &[u8] = &[
    0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xf4, 0x02, 0x80, 0x2d, 0xc8,
    0, 0, 1, 0x68, 0xce, 0x06, 0xe2,
    0, 0, 1, 0x65, 0x80,
];

/// A picture as the feed passes it on.
fn delimited(unit: &[u8]) -> Vec<u8> {
    [unit, &crate::h264::DELIMITER].concat()
}

fn header(kind: u8, keyframe: bool, len: u32) -> Vec<u8> {
    let mut bytes = vec![b'O', b'B', b'S', b'C', 1, kind, 0, u8::from(keyframe)];
    bytes.extend_from_slice(&u64::MAX.to_be_bytes());
    bytes.extend_from_slice(&len.to_be_bytes());
    bytes
}

fn packet(kind: u8, keyframe: bool, data: &[u8]) -> Vec<u8> {
    let mut bytes = header(kind, keyframe, data.len().try_into().unwrap());
    bytes.extend_from_slice(data);
    bytes
}

fn start() -> Vec<u8> {
    [packet(1, false, HELLO), packet(2, false, CONFIG)].concat()
}

fn peer(script: impl FnOnce(TcpStream) + Send + 'static) -> (LensLinkSource, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = LensLinkSource::new(listener.local_addr().unwrap());
    let peer = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        script(socket);
    });
    (source, peer)
}

fn send_bytes(bytes: Vec<u8>) -> (LensLinkSource, thread::JoinHandle<()>) {
    peer(move |mut socket| socket.write_all(&bytes).unwrap())
}

fn open_error(bytes: Vec<u8>, reason: &str) {
    let (source, peer) = send_bytes(bytes);
    let result = source.open_feed();
    peer.join().unwrap();
    match result {
        Err(error) => assert_eq!(error, format!("LensLink: {reason}")),
        Ok(_) => panic!("opened invalid feed"),
    }
}

fn feed_error(feed: &mut dyn VideoFeed, reason: &str) {
    assert_eq!(feed.read().unwrap_err(), FeedEnd::Error(format!("LensLink: {reason}")));
}

#[test]
fn packets_keep_their_boundaries_and_use_local_arrival_time() {
    let (source, peer) = send_bytes([
        packet(1, false, HELLO),
        packet(8, false, br#"{"camera":"back"}"#),
        packet(9, false, &vec![0; 9000]),
        packet(2, false, CONFIG),
        packet(3, true, KEYFRAME),
        packet(3, false, DEPENDENT),
    ].concat());
    let before = telescope_core::time::monotonic_ns();
    let (codec, mut feed) = source.open_feed().unwrap();
    assert_eq!(codec, Codec::H264);
    assert!(feed.packetized());
    let key = feed.read().unwrap();
    assert_eq!(key.data, delimited(KEYFRAME));
    assert!(feed.is_keyframe(&key.data));
    let dependent = feed.read().unwrap();
    assert_eq!(dependent.data, delimited(DEPENDENT));
    assert!(!feed.is_keyframe(&dependent.data));
    assert!(before <= key.time_ns && key.time_ns <= dependent.time_ns);
    assert!(dependent.time_ns <= telescope_core::time::monotonic_ns());
    feed_error(&mut *feed, "peer closed the connection");
    peer.join().unwrap();
}

#[test]
fn fragmented_header_and_payload_survive_read_waits() {
    let bytes = [start(), packet(3, true, KEYFRAME)].concat();
    let (source, peer) = peer(move |mut socket| {
        socket.set_nodelay(true).unwrap();
        for part in bytes.chunks(13) {
            socket.write_all(part).unwrap();
            thread::sleep(Duration::from_millis(60));
        }
    });
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    peer.join().unwrap();
}

#[test]
fn truncated_header_ends_the_open() {
    open_error(header(1, false, 1)[..19].to_vec(), "truncated packet header");
}

#[test]
fn truncated_video_payload_ends_the_feed() {
    let mut video = packet(3, true, KEYFRAME);
    video.pop();
    let (source, peer) = send_bytes([start(), video].concat());
    assert!(matches!(source.open_feed(), Err(error) if error == "LensLink: truncated packet payload"));
    peer.join().unwrap();
}

#[test]
fn bad_magic_ends_the_open() {
    let mut bytes = [packet(1, false, HELLO), packet(2, false, CONFIG)].concat();
    bytes[0] = b'X';
    open_error(bytes, "invalid packet magic");
}

#[test]
fn wrong_version_ends_the_open() {
    let mut bytes = start();
    bytes[4] = 2;
    open_error(bytes, "unsupported protocol version");
}

#[test]
fn oversized_length_is_rejected_from_the_header_alone() {
    open_error(header(9, false, 16 * 1024 * 1024 + 1), "packet payload exceeds 16 MiB");
}

#[test]
fn oversized_json_is_rejected_from_the_header_alone() {
    for kind in [8, 12] {
        open_error(header(kind, false, 64 * 1024 + 1), "JSON payload exceeds 64 KiB");
    }
}

#[test]
fn only_camera_hello_and_sdr_h264_config_open_the_feed() {
    open_error(packet(2, false, CONFIG), "VIDEO_CONFIG arrived before camera HELLO");
    open_error(packet(1, false, br#"{"protocol":1,"kind":"screen"}"#), "expected a LensLink v1 camera HELLO");
    for extra in [br#""codec":"hevc""#.as_slice(), br#""color":"hlg","codec":"h264""#] {
        let config = [b"{\"width\":1280,\"height\":720,", extra, b"}"].concat();
        open_error([packet(1, false, HELLO), packet(2, false, &config)].concat(), "expected an H.264 SDR camera VIDEO_CONFIG");
    }
    let config = br#"{"codec":"h264","width":4096,"height":2305}"#;
    open_error([packet(1, false, HELLO), packet(2, false, config)].concat(), "invalid VIDEO_CONFIG dimensions 4096x2305");
}

#[test]
fn oversized_sps_is_rejected_even_after_a_valid_keyframe() {
    // Baseline SPSes for 4112x16 and 4096x2320, with each dimension encoded in macroblocks.
    for (sps, size) in [
        (&[0x67, 0x42, 0, 0x1f, 0xf4, 0x00, 0x80, 0xf2][..], "4112x16"),
        (&[0x67, 0x42, 0, 0x1f, 0xf4, 0x00, 0x80, 0x00, 0x91, 0xc8][..], "4096x2320"),
    ] {
        let video = [b"\x00\x00\x01", sps, DEPENDENT].concat();
        let (source, peer) = send_bytes([start(), packet(3, true, KEYFRAME), packet(3, false, &video)].concat());
        let (_, mut feed) = source.open_feed().unwrap();
        assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
        feed_error(&mut *feed, &format!("H.264 SPS coded dimensions exceed the limit ({size})"));
        peer.join().unwrap();
    }
}

#[test]
fn dependent_and_incomplete_keyframes_are_dropped_until_a_flagged_idr() {
    let missing_sps = &KEYFRAME[13..];
    let missing_pps = [&KEYFRAME[..13], &KEYFRAME[20..]].concat();
    let (source, peer) = send_bytes([
        start(),
        packet(3, false, DEPENDENT),
        packet(3, true, missing_sps),
        packet(3, true, &missing_pps),
        packet(3, false, KEYFRAME),
        packet(3, true, KEYFRAME),
        packet(3, false, DEPENDENT),
    ].concat());
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    assert_eq!(feed.read().unwrap().data, delimited(DEPENDENT));
    peer.join().unwrap();
}

#[test]
fn config_after_video_ends_the_feed_before_another_packet() {
    let (source, peer) = send_bytes([
        start(), packet(3, true, KEYFRAME), packet(2, false, CONFIG), packet(3, true, KEYFRAME),
    ].concat());
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    feed_error(&mut *feed, "VIDEO_CONFIG changed during video");
    peer.join().unwrap();
}

#[test]
fn standby_reports_the_wait_and_can_start_on_the_same_socket() {
    let (shown, wait) = mpsc::channel();
    let (source, peer) = peer(move |mut socket| {
        socket.write_all(&packet(1, false, STANDBY)).unwrap();
        assert_eq!(wait.recv_timeout(Duration::from_secs(2)).unwrap(), "Start the camera in LensLink");
        socket.write_all(&[start(), packet(3, true, KEYFRAME)].concat()).unwrap();
    });
    let open = OpenStop::with_waiting(move |text| { shown.send(text.to_string()).ok(); });
    let (_, mut feed) = source.open_feed_stoppable(&open).unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    peer.join().unwrap();
}

#[test]
fn stop_during_connect_closes_the_socket_while_hello_is_partial() {
    let (sent, partial) = mpsc::channel();
    let (source, peer) = peer(move |mut socket| {
        socket.write_all(b"OBS").unwrap();
        sent.send(()).unwrap();
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    let open = OpenStop::default();
    let cancellation = open.clone();
    let (done, ended) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || {
            let result = source.open_feed_stoppable(&open);
            done.send(result.err().unwrap()).ok();
        });
        partial.recv_timeout(Duration::from_secs(2)).unwrap();
        thread::sleep(Duration::from_millis(80));
        cancellation.stop();
        assert_eq!(ended.recv_timeout(Duration::from_secs(1)).unwrap(), "LensLink: stopped");
    });
    peer.join().unwrap();
}

#[test]
fn stopper_interrupts_a_partial_video_read() {
    let (sent, partial) = mpsc::channel();
    let (source, peer) = peer(move |mut socket| {
        let bytes = [start(), packet(3, true, KEYFRAME), header(3, false, DEPENDENT.len() as u32), DEPENDENT[..2].to_vec()].concat();
        socket.write_all(&bytes).unwrap();
        sent.send(()).unwrap();
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    let stop = feed.stopper();
    let (done, ended) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || done.send(feed.read().unwrap_err()).ok());
        partial.recv_timeout(Duration::from_secs(2)).unwrap();
        thread::sleep(Duration::from_millis(80));
        stop.stop();
        assert_eq!(ended.recv_timeout(Duration::from_secs(1)).unwrap(), FeedEnd::Stopped);
    });
    peer.join().unwrap();
}

#[test]
fn a_partial_packet_has_its_own_deadline() {
    let (source, peer) = peer(|mut socket| {
        socket.write_all(&[packet(1, false, STANDBY), b"O".to_vec()].concat()).unwrap();
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    match source.open_feed() {
        Err(error) => assert_eq!(error, "LensLink: packet completion deadline exceeded"),
        Ok(_) => panic!("opened an incomplete packet"),
    }
    peer.join().unwrap();
}

#[test]
fn a_live_phone_may_take_longer_than_the_video_deadline_to_send_its_first_keyframe() {
    let (shown, wait) = mpsc::channel();
    let (source, peer) = peer(|mut socket| {
        socket.write_all(&start()).unwrap();
        let until = Instant::now() + Duration::from_secs(6);
        while Instant::now() < until {
            socket.write_all(&packet(4, false, &[])).unwrap();
            thread::sleep(Duration::from_millis(100));
        }
        socket.write_all(&packet(3, true, KEYFRAME)).unwrap();
    });
    let open = OpenStop::with_waiting(move |text| shown.send(text.to_string()).unwrap());
    let (_, mut feed) = source.open_feed_stoppable(&open).unwrap();
    assert_eq!(wait.try_recv().unwrap(), "Waiting for the first picture from the phone");
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    peer.join().unwrap();
}

#[test]
fn stop_ends_the_wait_for_the_first_keyframe() {
    let (source, peer) = peer(|mut socket| {
        socket.write_all(&start()).unwrap();
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    let open = OpenStop::default();
    let stopper = open.clone();
    let stop = thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        stopper.stop();
    });
    match source.open_feed_stoppable(&open) {
        Err(error) => assert_eq!(error, "LensLink: stopped"),
        Ok(_) => panic!("opened without a picture"),
    }
    stop.join().unwrap();
    peer.join().unwrap();
}

#[test]
fn an_unsupported_codec_is_explained_in_the_waiting_text() {
    let config = br#"{"codec":"hevc","width":1280,"height":720}"#;
    let (source, peer) = send_bytes([packet(1, false, HELLO), packet(2, false, config)].concat());
    assert!(source.waiting_text().is_empty());
    assert!(source.open_feed().is_err());
    peer.join().unwrap();
    assert!(source.waiting_text().contains("H.264 in standard colour"), "{}", source.waiting_text());
}

#[test]
fn a_dead_peer_before_the_first_keyframe_ends_the_open() {
    open_error(start(), "peer closed the connection");
}

// ── Asking the phone for H.264 in standard colour ────────────────────────────────────

const HEVC: &[u8] = br#"{"codec":"hevc","width":1280,"height":720,"kind":"camera"}"#;
const HLG_STATE: &[u8] = br#"{"codec":"hevc","hdr":true,"codecs":["hevc"],"colors":["sdr","hlg"]}"#;
const HEVC_STATE: &[u8] = br#"{"codec":"hevc","codecs":["h264","hevc"],"colors":["sdr","hlg"]}"#;

fn read_packet(socket: &mut TcpStream) -> (u8, Vec<u8>) {
    let mut head = [0; 20];
    socket.read_exact(&mut head).unwrap();
    assert_eq!(&head[..5], b"OBSC\x01");
    let mut payload = vec![0; u32::from_be_bytes(head[16..].try_into().unwrap()) as usize];
    socket.read_exact(&mut payload).unwrap();
    (head[5], payload)
}

/// What the phone is sent for this STATE (None when nothing arrives), before it carries on with `then`.
fn format_asked(order: impl FnOnce() -> Vec<Vec<u8>> + Send + 'static, then: Vec<u8>, expect: Option<&'static str>) {
    let (source, peer) = peer(move |mut socket| {
        socket.write_all(&order().concat()).unwrap();
        match expect {
            Some(command) => {
                let (kind, payload) = read_packet(&mut socket);
                assert_eq!((kind, String::from_utf8(payload).unwrap()), (7, command.to_string()));
            }
            None => {
                socket.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
                assert!(matches!(socket.read(&mut [0; 1]), Ok(0) | Err(_)), "a command arrived");
            }
        }
        socket.write_all(&then).unwrap();
    });
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    peer.join().unwrap();
}

#[test]
fn a_phone_in_hevc_is_asked_for_h264_in_standard_colour_before_its_config_is_judged() {
    format_asked(
        || vec![packet(1, false, HELLO), packet(8, false, HEVC_STATE), packet(2, false, HEVC), packet(3, true, b"hevc picture")],
        [packet(2, false, CONFIG), packet(3, true, KEYFRAME)].concat(),
        Some(r#"{"cmd":"set_format","codec":"h264","color":"sdr"}"#),
    );
}

#[test]
fn the_request_follows_a_state_that_comes_after_the_config() {
    format_asked(
        || vec![packet(1, false, HELLO), packet(2, false, HEVC), packet(8, false, HEVC_STATE)],
        [packet(2, false, CONFIG), packet(3, true, KEYFRAME)].concat(),
        Some(r#"{"cmd":"set_format","codec":"h264","color":"sdr"}"#),
    );
}

#[test]
fn a_phone_with_no_colour_list_is_asked_for_the_codec_alone() {
    format_asked(
        || vec![packet(1, false, HELLO), packet(8, false, br#"{"codec":"hevc","codecs":["hevc","h264"]}"#), packet(2, false, HEVC)],
        [packet(2, false, CONFIG), packet(3, true, KEYFRAME)].concat(),
        Some(r#"{"cmd":"set_format","codec":"h264"}"#),
    );
}

#[test]
fn a_phone_in_hlg_is_asked_for_standard_colour_though_it_lists_only_hevc() {
    format_asked(
        || vec![packet(1, false, HELLO), packet(8, false, HLG_STATE), packet(2, false, br#"{"codec":"hevc","color":"hlg","width":1280,"height":720}"#)],
        [packet(2, false, CONFIG), packet(3, true, KEYFRAME)].concat(),
        Some(r#"{"cmd":"set_format","codec":"h264","color":"sdr"}"#),
    );
}

#[test]
fn a_phone_already_sending_h264_in_standard_colour_is_left_alone() {
    format_asked(
        || vec![packet(1, false, HELLO), packet(8, false, br#"{"codec":"h264","codecs":["h264","hevc"],"colors":["sdr","hlg"]}"#), packet(2, false, CONFIG)],
        packet(3, true, KEYFRAME),
        None,
    );
}

#[test]
fn a_phone_that_cannot_do_h264_is_not_asked_and_the_card_explains() {
    let (source, peer) = peer(|mut socket| {
        let state = br#"{"codec":"hevc","hdr":true,"codecs":["hevc"]}"#;
        socket.write_all(&[packet(1, false, HELLO), packet(8, false, state), packet(2, false, HEVC)].concat()).unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        assert!(matches!(socket.read(&mut [0; 1]), Ok(0) | Err(_)), "a command arrived");
    });
    match source.open_feed() {
        Err(error) => assert!(error.ends_with("expected an H.264 SDR camera VIDEO_CONFIG"), "{error}"),
        Ok(_) => panic!("opened a feed that can't be shown"),
    }
    peer.join().unwrap();
    assert!(source.waiting_text().contains("H.264 in standard colour"));
}

#[test]
fn a_phone_that_ignores_the_request_ends_the_open_with_the_explanation() {
    let (source, peer) = peer(|mut socket| {
        socket.write_all(&[packet(1, false, HELLO), packet(8, false, HEVC_STATE), packet(2, false, HEVC)].concat()).unwrap();
        assert_eq!(read_packet(&mut socket).0, 7);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    match source.open_feed() {
        Err(error) => assert!(error.ends_with("expected an H.264 SDR camera VIDEO_CONFIG"), "{error}"),
        Ok(_) => panic!("opened a feed that can't be shown"),
    }
    peer.join().unwrap();
}

#[test]
fn a_late_state_asks_without_breaking_the_picture_and_the_answer_starts_at_a_keyframe() {
    let (source, peer) = peer(|mut socket| {
        socket.write_all(&[start(), packet(3, true, KEYFRAME), packet(8, false, HEVC_STATE)].concat()).unwrap();
        assert_eq!(read_packet(&mut socket).0, 7);
        socket.write_all(&[packet(2, false, CONFIG), packet(3, false, DEPENDENT), packet(3, true, KEYFRAME), packet(3, false, DEPENDENT)].concat()).unwrap();
    });
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    assert_eq!(feed.read().unwrap().data, delimited(DEPENDENT));
    peer.join().unwrap();
}

#[test]
fn every_connection_asks_again() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = LensLinkSource::new(listener.local_addr().unwrap());
    let peer = thread::spawn(move || {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            socket.write_all(&[packet(1, false, HELLO), packet(8, false, HEVC_STATE), packet(2, false, HEVC)].concat()).unwrap();
            assert_eq!(read_packet(&mut socket).0, 7);
            socket.write_all(&[packet(2, false, CONFIG), packet(3, true, KEYFRAME)].concat()).unwrap();
            assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        }
    });
    for _ in 0..2 {
        let (_, mut feed) = source.open_feed().unwrap();
        assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    }
    peer.join().unwrap();
}

#[test]
fn what_to_ask_for_comes_from_the_state() {
    use protocol::format_request;
    use telescope_core::json;
    let ask = |state| format_request(&state).map(|command| command.to_string());
    assert_eq!(ask(json!({"codecs": ["h264"], "colors": ["sdr", "log"], "codec": "hevc"})).as_deref(), Some(r#"{"cmd":"set_format","codec":"h264","color":"sdr"}"#));
    assert_eq!(ask(json!({"codecs": ["h264"]})).as_deref(), Some(r#"{"cmd":"set_format","codec":"h264"}"#));
    assert_eq!(ask(json!({"codec": "hevc", "color": "log", "codecs": ["hevc"], "colors": ["sdr", "log"]})).as_deref(), Some(r#"{"cmd":"set_format","codec":"h264","color":"sdr"}"#));
    // Nothing to do, or nothing that could work
    assert_eq!(ask(json!({"codec": "h264", "codecs": ["h264", "hevc"], "colors": ["sdr", "hlg"]})), None);
    assert_eq!(ask(json!({"codec": "hevc", "codecs": ["hevc"]})), None);
    assert_eq!(ask(json!({"codec": "hevc", "hdr": true, "codecs": ["hevc"], "colors": ["hlg"]})), None);
    assert_eq!(ask(json!({"zoom": 1.0})), None);
    assert_eq!(ask(json!({"codecs": "h264"})), None);
}
