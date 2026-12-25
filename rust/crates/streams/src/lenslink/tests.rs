use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use telescope_core::media::FeedEnd;

pub(super) const HELLO: &[u8] = br#"{"app":"LensLink","protocol":1,"kind":"camera"}"#;
const STANDBY: &[u8] = br#"{"app":"LensLink","protocol":1,"kind":"camera","standby":true}"#;
pub(super) const CONFIG: &[u8] = br#"{"codec":"h264","width":1280,"height":720,"fps":30,"kind":"camera"}"#;
const DEPENDENT: &[u8] = &[0, 0, 1, 0x41, 0x80];
// Baseline 1280x720 SPS, PPS and IDR NALs.
pub(super) const KEYFRAME: &[u8] = &[
    0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0xf4, 0x02, 0x80, 0x2d, 0xc8,
    0, 0, 1, 0x68, 0xce, 0x06, 0xe2,
    0, 0, 1, 0x65, 0x80,
];

/// A picture as the feed passes it on.
fn delimited(unit: &[u8]) -> Vec<u8> {
    [unit, &telescope_core::media::ACCESS_UNIT_DELIMITER].concat()
}

fn header(kind: u8, keyframe: bool, len: u32) -> Vec<u8> {
    let mut bytes = vec![b'O', b'B', b'S', b'C', 1, kind, 0, u8::from(keyframe)];
    bytes.extend_from_slice(&u64::MAX.to_be_bytes());
    bytes.extend_from_slice(&len.to_be_bytes());
    bytes
}

pub(super) fn packet(kind: u8, keyframe: bool, data: &[u8]) -> Vec<u8> {
    let mut bytes = header(kind, keyframe, data.len().try_into().unwrap());
    bytes.extend_from_slice(data);
    bytes
}

fn start() -> Vec<u8> {
    [packet(1, false, HELLO), packet(2, false, CONFIG)].concat()
}

pub(super) fn peer(script: impl FnOnce(TcpStream) + Send + 'static) -> (LensLinkSource, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = LensLinkSource::new(listener.local_addr().unwrap());
    let peer = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let mut rest = socket.try_clone().unwrap();
        script(socket);
        // Closing with the greeting unread would reset the connection and lose what was sent
        rest.shutdown(std::net::Shutdown::Write).ok();
        rest.set_read_timeout(Some(Duration::from_millis(30))).ok();
        while rest.read(&mut [0; 1024]).is_ok_and(|n| n > 0) {}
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
    feed_error(&mut *feed, "the phone closed the connection");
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
    open_error(header(1, false, 1)[..19].to_vec(), "truncated message");
}

#[test]
fn truncated_video_payload_ends_the_feed() {
    let mut video = packet(3, true, KEYFRAME);
    video.pop();
    let (source, peer) = send_bytes([start(), video].concat());
    assert!(matches!(source.open_feed(), Err(error) if error == "LensLink: truncated message"));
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
fn flags_the_protocol_doesnt_define_end_the_open() {
    // The keyframe flag on a packet that isn't video, and a bit nothing defines on one that is
    for (kind, flags) in [(8, 1), (3, 2)] {
        let mut bytes = header(kind, false, 0);
        bytes[7] = flags;
        open_error(bytes, "invalid packet flags");
    }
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
        feed_error(&mut *feed, &format!("the picture's size is outside what is allowed ({size})"));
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
fn a_usable_config_after_video_resyncs_at_the_next_keyframe() {
    // The dependent picture after the new config belongs to the old format and is left out
    let (source, peer) = send_bytes([
        start(), packet(3, true, KEYFRAME), packet(2, false, CONFIG), packet(3, false, DEPENDENT), packet(3, true, KEYFRAME), packet(3, false, DEPENDENT),
    ].concat());
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    assert_eq!(feed.read().unwrap().data, delimited(DEPENDENT));
    peer.join().unwrap();
}

#[test]
fn an_unusable_config_after_video_ends_the_feed() {
    let (source, peer) = send_bytes([start(), packet(3, true, KEYFRAME), packet(2, false, HEVC), packet(3, true, KEYFRAME)].concat());
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    feed_error(&mut *feed, protocol::UNSUPPORTED);
    peer.join().unwrap();
}

#[test]
fn pings_do_not_keep_the_wait_for_the_first_keyframe_going() {
    let (mut source, peer) = peer(|mut socket| {
        socket.write_all(&start()).unwrap();
        let started = Instant::now();
        while socket.write_all(&packet(4, false, &[])).is_ok() {
            assert!(started.elapsed() < Duration::from_secs(3), "the computer never gave up");
            thread::sleep(Duration::from_millis(20));
        }
    });
    source.times.feed.keyframe = Duration::from_millis(300);
    match source.open_feed() {
        Err(error) => assert_eq!(error, "LensLink: no keyframe from the phone"),
        Ok(_) => panic!("opened without a picture"),
    }
    peer.join().unwrap();
}

#[test]
fn standby_reports_the_wait_and_can_start_on_the_same_socket() {
    let (shown, wait) = mpsc::channel();
    let (mut source, peer) = peer(move |mut socket| {
        socket.write_all(&packet(1, false, STANDBY)).unwrap();
        assert_eq!(wait.recv_timeout(Duration::from_secs(30)).unwrap(), "Start the camera in LensLink");
        // One that doesn't ping may stay quiet for as long as it likes
        thread::sleep(Duration::from_millis(300));
        socket.write_all(&[start(), packet(3, true, KEYFRAME)].concat()).unwrap();
    });
    source.times.silence = Duration::from_millis(50);
    let open = OpenStop::with_waiting(move |text| { shown.send(text.to_string()).ok(); });
    let (_, mut feed) = source.open_feed_stoppable(&open).unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    peer.join().unwrap();
}

#[test]
fn a_phone_that_vanishes_in_standby_is_given_up_on() {
    let (mut source, peer) = peer(|mut socket| {
        socket.write_all(&[packet(1, false, STANDBY), packet(4, false, &[])].concat()).unwrap();
        // Gone from the network with the connection still up
        greeted(&mut socket);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    source.times.silence = Duration::from_millis(300);
    let began = Instant::now();
    assert_eq!(source.open_feed().err().unwrap(), "LensLink: the phone stopped answering");
    assert!(began.elapsed() < Duration::from_secs(2), "gave up after {:?}", began.elapsed());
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
        partial.recv_timeout(Duration::from_secs(30)).unwrap();
        thread::sleep(Duration::from_millis(80));
        cancellation.stop();
        assert_eq!(ended.recv_timeout(Duration::from_secs(30)).unwrap(), "LensLink: stopped");
    });
    peer.join().unwrap();
}

#[test]
fn stopper_interrupts_a_partial_video_read() {
    let (sent, partial) = mpsc::channel();
    let (source, peer) = peer(move |mut socket| {
        let bytes = [start(), packet(3, true, KEYFRAME), header(3, false, DEPENDENT.len() as u32), DEPENDENT[..2].to_vec()].concat();
        socket.write_all(&bytes).unwrap();
        // Only once Telescope's greeting is through, which a stop would cut off
        greeted(&mut socket);
        sent.send(()).unwrap();
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    let stop = feed.stopper();
    let (done, ended) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || done.send(feed.read().unwrap_err()).ok());
        partial.recv_timeout(Duration::from_secs(30)).unwrap();
        thread::sleep(Duration::from_millis(80));
        stop.stop();
        // A packet that ran out of time instead ends as Failed
        assert_eq!(ended.recv_timeout(Duration::from_secs(30)).unwrap(), FeedEnd::Stopped);
    });
    peer.join().unwrap();
}

#[test]
fn a_partial_packet_has_its_own_deadline() {
    let (mut source, peer) = peer(|mut socket| {
        socket.write_all(&[packet(1, false, STANDBY), b"O".to_vec()].concat()).unwrap();
        greeted(&mut socket);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    source.times.feed.message = Duration::from_millis(300);
    let began = Instant::now();
    match source.open_feed() {
        Err(error) => assert_eq!(error, "LensLink: message completion deadline exceeded"),
        Ok(_) => panic!("opened an incomplete packet"),
    }
    assert!(began.elapsed() < Duration::from_secs(2), "gave up after {:?}", began.elapsed());
    peer.join().unwrap();
}

#[test]
fn a_live_phone_may_take_longer_than_the_video_deadline_to_send_its_first_keyframe() {
    let (shown, wait) = mpsc::channel();
    let (mut source, peer) = peer(|mut socket| {
        socket.write_all(&start()).unwrap();
        for _ in 0..15 {
            socket.write_all(&packet(4, false, &[])).unwrap();
            thread::sleep(Duration::from_millis(20));
        }
        socket.write_all(&packet(3, true, KEYFRAME)).unwrap();
    });
    source.times.feed.video = Duration::from_millis(100);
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
        greeted(&mut socket);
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
    open_error(start(), "the phone closed the connection");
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

/// Every connection starts with who is calling.
fn greeted(socket: &mut TcpStream) {
    let (kind, payload) = read_packet(socket);
    assert!(kind == 7 && payload.starts_with(br#"{"cmd":"identify""#));
}

/// What the phone is sent for this STATE (None when nothing arrives), before it carries on with `then`.
fn format_asked(order: impl FnOnce() -> Vec<Vec<u8>> + Send + 'static, then: Vec<u8>, expect: Option<&'static str>) {
    let (source, peer) = peer(move |mut socket| {
        socket.write_all(&order().concat()).unwrap();
        greeted(&mut socket);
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
    // The phone says it has switched before the new config arrives
    format_asked(
        || vec![packet(1, false, HELLO), packet(8, false, HEVC_STATE), packet(2, false, HEVC), packet(3, true, b"hevc picture")],
        [packet(8, false, br#"{"codec":"h264","codecs":["hevc","h264"],"colors":["sdr"]}"#), packet(2, false, CONFIG), packet(3, true, KEYFRAME)].concat(),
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
        socket.write_all(&[packet(1, false, HELLO), packet(8, false, state)].concat()).unwrap();
        greeted(&mut socket);
        // Sent after the greeting: Telescope hangs up on it, and the greeting would be lost with the connection
        socket.write_all(&packet(2, false, HEVC)).unwrap();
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
    let (mut source, peer) = peer(|mut socket| {
        socket.write_all(&[packet(1, false, HELLO), packet(8, false, HEVC_STATE), packet(2, false, HEVC)].concat()).unwrap();
        greeted(&mut socket);
        assert_eq!(read_packet(&mut socket).0, 7);
        assert_eq!(socket.read(&mut [0]).unwrap(), 0);
    });
    source.times.feed.handshake = Duration::from_millis(500);
    let began = Instant::now();
    match source.open_feed() {
        Err(error) => assert!(error.ends_with("expected an H.264 SDR camera VIDEO_CONFIG"), "{error}"),
        Ok(_) => panic!("opened a feed that can't be shown"),
    }
    assert!(began.elapsed() < Duration::from_secs(2), "gave up after {:?}", began.elapsed());
    peer.join().unwrap();
}

#[test]
fn a_late_state_asks_without_breaking_the_picture_and_the_answer_starts_at_a_keyframe() {
    let (source, peer) = peer(|mut socket| {
        socket.write_all(&[start(), packet(3, true, KEYFRAME), packet(8, false, HEVC_STATE)].concat()).unwrap();
        greeted(&mut socket);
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
            greeted(&mut socket);
            let (kind, asked) = read_packet(&mut socket);
            assert!(kind == 7 && asked.starts_with(br#"{"cmd":"set_format""#), "{}", String::from_utf8_lossy(&asked));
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

/// Two stereo frames a packet: left and right that average, and both ends of the range.
const STEREO: &[u8] = &[0xe8, 0x03, 0xb8, 0x0b, 0x00, 0x80, 0x00, 0x80, 0xff, 0x7f, 0xff, 0x7f];
const MONO: &[u8] = &[0xd0, 0x07, 0x00, 0x80, 0xff, 0x7f];
const SOON: Duration = Duration::from_millis(200);

/// Some of STEREO, mixed down.
fn mixed(data: &[u8]) {
    assert!(!data.is_empty() && data.chunks(MONO.len()).all(|frames| frames == MONO), "{data:?}");
}

#[test]
fn the_phones_mic_arrives_downmixed_while_the_picture_is_read() {
    let (source, peer) = peer(|mut socket| {
        socket.write_all(&[start(), packet(3, true, KEYFRAME)].concat()).unwrap();
        // The lip-sync reference (type 9) must not be heard
        let more = [packet(9, false, &[1; 64]), packet(10, false, STEREO), packet(3, true, KEYFRAME)].concat();
        while socket.write_all(&more).is_ok() {
            thread::sleep(Duration::from_millis(20));
        }
    });
    let (_, mut video) = source.open_feed().unwrap();
    let stop = video.stopper();
    let reading = thread::spawn(move || while video.read().is_ok() {});
    let mics = Mics::with(SOURCE_ID, source.mic.clone());
    assert!(mics.open("lenslink:other").is_none());
    let mut audio = mics.open(SOURCE_ID).unwrap().unwrap();
    for _ in 0..3 {
        mixed(&audio.read().unwrap().data);
    }
    stop.stop();
    reading.join().unwrap();
    peer.join().unwrap();
}

fn listen(mic: &Arc<mic::Mic>) -> Result<Box<dyn telescope_core::audio::AudioFeed>, String> {
    mic.listen(&OpenStop::default())
}

#[test]
fn no_audio_says_what_to_do_on_the_phone() {
    let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), SOON));
    assert_eq!(listen(&mic).err().unwrap(), "Start the camera in LensLink");
    let mut video = mic.connection();
    assert_eq!(listen(&mic).err().unwrap(), "Start the camera in LensLink", "no picture yet");
    video.shown();
    assert_eq!(listen(&mic).err().unwrap(), "Turn on Send phone mic to OBS in LensLink");
    drop(video);
    assert_eq!(listen(&mic).err().unwrap(), "Start the camera in LensLink");
}

#[test]
fn a_stop_ends_the_wait_for_the_first_audio() {
    let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), Duration::from_secs(20)));
    let open = OpenStop::default();
    let stop = open.clone();
    let stopping = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        stop.stop();
    });
    let started = Instant::now();
    assert!(mic.listen(&open).is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
    stopping.join().unwrap();
}

/// Stereo audio of one level, `ms` of it.
fn level(sample: i16, ms: usize) -> Vec<u8> {
    sample.to_le_bytes().iter().copied().cycle().take(ms * 192).collect()
}

#[test]
fn audio_queued_by_a_video_connection_goes_with_it() {
    use telescope_core::audio::AudioFeed;
    let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), Duration::from_secs(5)));
    let old = mic.connection();
    let (sender, sent) = mpsc::channel::<()>();
    let pushing = thread::spawn(move || {
        while sent.try_recv().is_err() {
            old.push_stereo(&level(100, 10));
            thread::sleep(Duration::from_millis(5));
        }
        old.push_stereo(&level(100, 100));
        old
    });
    let mut audio: Box<dyn AudioFeed> = listen(&mic).unwrap();
    assert_eq!(audio.read().unwrap().data[..2], 100i16.to_le_bytes());
    assert!(!audio.restarted());
    sender.send(()).unwrap();
    let old = pushing.join().unwrap();
    drop(old);
    assert_eq!(mic.queued(), 0, "the old connection's audio is gone");
    let new = mic.connection();
    new.push_stereo(&level(200, 20));
    let data = audio.read().unwrap().data;
    assert!(data.chunks(2).all(|sample| sample == 200i16.to_le_bytes()), "{data:?}");
    assert!(audio.restarted(), "the worker is told to start its clock over");
    audio.read().unwrap();
    assert!(!audio.restarted());
    // A second connection pushing before the first is let go also replaces its audio
    let newer = mic.connection();
    newer.push_stereo(&level(300, 10));
    assert_eq!(audio.read().unwrap().data[..2], 300i16.to_le_bytes());
    assert!(audio.restarted());
}

/// A listener on a mic that's sending.
fn listening(mic: &Arc<mic::Mic>) -> (Box<dyn telescope_core::audio::AudioFeed>, mic::Connection) {
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (sender, finished) = (mic.connection(), done.clone());
    let pushing = thread::spawn(move || {
        while !finished.load(std::sync::atomic::Ordering::SeqCst) {
            sender.push_stereo(STEREO);
            thread::sleep(Duration::from_millis(5));
        }
        sender
    });
    let mut audio = listen(mic).unwrap();
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    // Held until the listener is done with what it queued
    let connection = pushing.join().unwrap();
    // What was queued while it started
    mixed(&audio.read().unwrap().data);
    (audio, connection)
}

fn drain(audio: &mut dyn telescope_core::audio::AudioFeed) -> FeedEnd {
    loop {
        if let Err(end) = audio.read() {
            return end;
        }
    }
}

#[test]
fn audio_that_stops_ends_the_listener_and_a_stop_wakes_it_at_once() {
    let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), SOON));
    assert_eq!(drain(&mut *listening(&mic).0), FeedEnd::Closed);

    let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), Duration::from_secs(5)));
    let (mut audio, _video) = listening(&mic);
    let stopper = audio.stopper().unwrap();
    let stopping = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        stopper.stop();
    });
    let started = Instant::now();
    assert_eq!(drain(&mut *audio), FeedEnd::Stopped);
    assert!(started.elapsed() < Duration::from_secs(3));
    stopping.join().unwrap();
}

#[test]
fn a_newer_listener_takes_over() {
    let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), Duration::from_secs(5)));
    let (mut old, _old_video) = listening(&mic);
    let (mut new, video) = listening(&mic);
    let started = Instant::now();
    assert_eq!(drain(&mut *old), FeedEnd::Closed);
    assert!(started.elapsed() < Duration::from_secs(3));
    // Letting go of the old one leaves the new one listening
    drop(old);
    video.push_stereo(STEREO);
    mixed(&new.read().unwrap().data);
}

/// `ms` of stereo audio, mixed to the same length of mono.
fn stereo(ms: usize) -> Vec<u8> {
    STEREO.iter().copied().cycle().take(ms * 192).collect()
}

/// A new listener that starts with `ms` of audio waiting, pushed in one go, and the moment before it started.
fn holding(mic: &Arc<mic::Mic>, ms: usize) -> (Box<dyn telescope_core::audio::AudioFeed>, mic::Connection, Instant) {
    let (video, pushed_to) = (mic.connection(), mic.clone());
    let pushing = thread::spawn(move || {
        while !pushed_to.listened() {
            thread::sleep(Duration::from_millis(1));
        }
        video.push_stereo(&stereo(ms));
        video
    });
    let before = Instant::now();
    let audio = listen(mic).unwrap();
    (audio, pushing.join().unwrap(), before)
}

#[test]
fn a_large_packet_is_handed_on_in_small_pieces_at_playing_speed() {
    let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), Duration::from_secs(5)));
    let (mut audio, _video, before) = holding(&mic, 200);
    for _ in 0..20 {
        assert_eq!(audio.read().unwrap().data.len(), 960);
    }
    // The last piece isn't due until 19 of 9.8 ms after the first, however busy the computer is
    let took = before.elapsed();
    assert!(took >= Duration::from_millis(186), "{took:?}");
}

#[test]
fn a_late_reader_doesnt_slow_the_pace() {
    // The quickest of a few, so only the pacing counts and not a busy computer
    let took = (0..5).map(|_| {
        let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), Duration::from_secs(5)));
        let (mut audio, _video, _) = holding(&mic, 290);
        audio.read().unwrap();
        // Past the time of the next 19 pieces
        thread::sleep(Duration::from_millis(220));
        let started = Instant::now();
        for _ in 0..19 {
            audio.read().unwrap();
        }
        started.elapsed()
    }).min().unwrap();
    // They're all overdue. Paced from when the late read came, they'd take 176 ms or more
    assert!(took < Duration::from_millis(150), "{took:?}");
}

#[test]
fn a_worker_that_fell_behind_gets_the_backlog_at_once_and_only_the_newest_of_it() {
    let took = (0..5).map(|_| {
        let mic = Arc::new(mic::Mic::with_silence(mic_kind(false), Duration::from_secs(5)));
        let (mut audio, _video, _) = holding(&mic, 2000);
        assert_eq!(mic.queued(), 600 * 96);
        let started = Instant::now();
        for _ in 0..30 {
            audio.read().unwrap();
        }
        started.elapsed()
    }).min().unwrap();
    assert!(took < Duration::from_millis(150), "{took:?}");
}

#[test]
fn the_cable_takes_the_shorter_audio_buffer() {
    assert_eq!(mic_kind(true).key, "lenslink://127.0.0.1/audio");
    assert_eq!(mic_kind(false).key, "lenslink://wifi/audio");
}

#[test]
fn oversized_audio_is_rejected_from_the_header_alone() {
    open_error(header(10, false, 1024 * 1024 + 1), "audio payload exceeds 1 MiB");
}

#[test]
fn the_picture_arrives_over_usb_and_a_missing_phone_is_said() {
    let bytes = [start(), packet(3, true, KEYFRAME)].concat();
    let mux = crate::usbmux::fake::start(vec![crate::usbmux::fake::usb_phone(7)], move |mut socket| {
        socket.write_all(&bytes).unwrap();
        // Until Telescope lets go
        let _ = socket.read_to_end(&mut Vec::new());
    });
    let source = LensLinkSource::over_usb(mux.daemon.clone());
    assert_eq!(source.url(), "lenslink://usb");
    let (_, mut feed) = source.open_feed().unwrap();
    assert_eq!(feed.read().unwrap().data, delimited(KEYFRAME));
    assert_eq!(mux.requests.lock().unwrap()[1]["PortNumber"], u64::from(PORT.to_be()));
    drop(feed);

    let unplugged = crate::usbmux::fake::start(Vec::new(), |_| {});
    let source = LensLinkSource::over_usb(unplugged.daemon.clone());
    assert_eq!(source.open_feed().err().unwrap(), "LensLink: no iPhone is connected by USB");
    assert_eq!(source.waiting_text(), "Plug in the iPhone with a USB cable. Unlock it and tap Trust.");
}
