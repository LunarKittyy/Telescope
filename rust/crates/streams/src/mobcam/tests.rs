use super::fake_phone::{config, frame_at, hello, message, FakePhone, Video};
use super::*;
use super::fake_phone;
use crate::usbmux::fake::{self, usb_phone, Phone};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use telescope_core::media::{DecodeOptions, FeedEnd, FrameReader, Media};

/// A source whose one iPhone's cable leads to `port` on this computer.
pub(super) fn source(port: u16) -> MobcamSource {
    source_at(Arc::new(AtomicU16::new(port)))
}

/// Like `source`, with a port that can change when the phone comes back on another one.
fn source_at(port: Arc<AtomicU16>) -> MobcamSource {
    let mux = fake::start(vec![usb_phone(1)], move |socket| fake::proxy(socket, port.load(Ordering::SeqCst)));
    MobcamSource::new(mux.daemon.clone(), Arc::new(telescope_media::FfmpegMedia))
}

/// What the stream's worker does: asks the source for a feed until a phone answers, and decodes it.
fn open(source: &MobcamSource) -> Box<dyn FrameReader> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        match source.open_feed() {
            Ok((codec, feed)) => {
                let media = telescope_media::FfmpegMedia;
                return media.frame_reader(feed, media.decoder(codec, &DecodeOptions::default()).unwrap()).unwrap();
            }
            Err(error) => {
                assert!(Instant::now() < until, "the phone never answered: {error}");
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// Runs `read` and stops the reader if that takes longer than a stuck test should.
fn guarded(reader: &mut dyn FrameReader, read: impl FnOnce(&mut dyn FrameReader)) {
    let stop = reader.stopper();
    let (done, finished) = mpsc::channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || {
            if finished.recv_timeout(Duration::from_secs(30)).is_err() {
                stop.stop();
            }
        });
        read(reader);
        done.send(()).ok();
    });
}

fn size(reader: &mut dyn FrameReader) -> (u32, u32) {
    let read = reader.read().unwrap_or_else(|end| panic!("the feed ended with {end:?}"));
    (read.frame.width, read.frame.height)
}

fn pictures(reader: &mut dyn FrameReader, count: usize, expected: (u32, u32)) {
    guarded(reader, |reader| {
        for number in 0..count {
            assert_eq!(size(reader), expected, "picture {number}");
        }
    });
}

#[test]
fn fake_phone_pictures_arrive_come_back_after_a_restart_and_stop_cleanly() {
    let Some(video) = Video::encode(320, 240) else { return };
    let phone = FakePhone::start(video.clone());
    let port = Arc::new(AtomicU16::new(phone.port));
    let source = source_at(port.clone());
    let mut reader = open(&source);
    pictures(&mut *reader, 12, (320, 240));

    // The phone goes away: the feed ends instead of hanging, after the pictures already on their way
    drop(phone);
    let ended = Instant::now();
    let end = loop {
        match reader.read() {
            Ok(_) => assert!(ended.elapsed() < Duration::from_secs(10), "the feed kept going after the phone was gone"),
            Err(end) => break end,
        }
    };
    assert!(matches!(end, FeedEnd::Error(_) | FeedEnd::Closed), "{end:?}");

    // The phone comes back on whichever port is free, which the cable follows
    let phone = FakePhone::start(video);
    port.store(phone.port, Ordering::SeqCst);
    let mut reader = open(&source);
    pictures(&mut *reader, 12, (320, 240));

    let stop = reader.stopper();
    let stopped = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        stop.stop();
    });
    let started = Instant::now();
    let end = loop {
        if let Err(end) = reader.read() {
            break end;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "stop didn't end the feed");
    };
    stopped.join().unwrap();
    assert_eq!(end, FeedEnd::Stopped);
    assert_eq!(reader.read().err(), Some(FeedEnd::Stopped), "a stopped feed stays stopped");
    drop(phone);
}

#[test]
fn a_new_video_config_mid_stream_changes_the_picture_size() {
    let (Some(first), Some(second)) = (Video::encode(320, 240), Video::encode(480, 270)) else { return };
    let phone = FakePhone::start(first);
    let mut reader = open(&source(phone.port));
    pictures(&mut *reader, 5, (320, 240));
    *phone.video.lock().unwrap() = second;
    guarded(&mut *reader, |reader| {
        let started = Instant::now();
        while size(reader) != (480, 270) {
            assert!(started.elapsed() < Duration::from_secs(10), "the new size never arrived");
        }
    });
    pictures(&mut *reader, 12, (480, 270));
}

#[test]
fn each_iphone_on_a_cable_is_tried_on_moblins_port() {
    let phones = vec![Phone { result: 3, ..usb_phone(1) }, usb_phone(2)];
    let mux = fake::start(phones, |mut socket| {
        socket.read_exact(&mut [0; 6]).unwrap();
        socket.write_all(&[hello(), config(0, (1280, 720), RECORD), frame_at(fake_phone::CLOCK_US, IDR, true)].concat()).unwrap();
        // Until Telescope lets go
        let _ = socket.read_to_end(&mut Vec::new());
    });
    let source = MobcamSource::new(mux.daemon.clone(), Arc::new(telescope_media::FfmpegMedia));
    let (_, mut feed) = source.open_feed().unwrap();
    feed.read().unwrap();
    let requests = mux.requests.lock().unwrap();
    assert_eq!(requests[1]["DeviceID"], 1);
    assert_eq!(requests[2]["DeviceID"], 2);
    assert_eq!(requests[2]["PortNumber"], u64::from(PORT.to_be()));
}

#[test]
fn a_cable_that_doesnt_get_through_says_what_to_do() {
    for (phones, reason, waiting) in [
        (Vec::new(), "no iPhone is connected by USB", "Plug in the iPhone with a USB cable. Unlock it and tap Trust."),
        (vec![Phone { result: 3, ..usb_phone(1) }], "the iPhone refused the connection", "Go live in Moblin with a Mobcam stream on port 7790 (mobcam://localhost:7790)"),
    ] {
        let mux = fake::start(phones, |_| {});
        let source = MobcamSource::new(mux.daemon.clone(), Arc::new(telescope_media::FfmpegMedia));
        assert_eq!(source.open_feed().err().unwrap(), format!("Mobcam: {reason}"));
        assert_eq!(source.waiting_text(), waiting);
    }
}

#[test]
fn stop_ends_an_open_that_waits_for_the_cable() {
    let mux = fake::start(vec![Phone { result: fake::STALL, ..usb_phone(1) }, usb_phone(2)], |_| {});
    let source = MobcamSource::new(mux.daemon.clone(), Arc::new(telescope_media::FfmpegMedia));
    let open = OpenStop::default();
    let (stop, requests) = (open.clone(), mux.requests.clone());
    let stopper = thread::spawn(move || {
        while requests.lock().unwrap().len() < 2 {
            thread::sleep(Duration::from_millis(5));
        }
        stop.stop();
    });
    let started = Instant::now();
    assert_eq!(source.open_feed_stoppable(&open).err().unwrap(), "Mobcam: stopped");
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(source.waiting_text(), "");
    stopper.join().unwrap();
}

/// A sender that answers the computer's hello with these bytes and closes.
fn open_error(bytes: Vec<u8>) -> (MobcamSource, String) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = source(listener.local_addr().unwrap().port());
    let peer = thread::spawn(move || {
        let (mut socket, _): (TcpStream, _) = listener.accept().unwrap();
        let mut said = [0; 6];
        socket.read_exact(&mut said).unwrap();
        assert_eq!(said, [1, 0, 0, 0, 1, 1]);
        // The receiver may hang up on a bad header before the rest is written
        let _ = socket.write_all(&bytes);
    });
    let Err(error) = source.open_feed() else { panic!("opened an invalid stream") };
    peer.join().unwrap();
    (source, error)
}

#[test]
fn video_telescope_cant_take_says_what_to_change_on_the_phone() {
    // A codec that doesn't exist yet, then a record of 10-bit H.265
    for (codec, record, error) in [(2, vec![1; 23], "Mobcam: unsupported video"), (1, fake_phone::TEN_BITS.to_vec(), "Mobcam: unsupported video (H.265 with 10 bits)")] {
        let (source, said) = open_error([hello(), config(codec, (1280, 720), &record)].concat());
        assert_eq!(said, error);
        assert!(source.waiting_text().contains("H.264"));
    }
}

#[test]
fn h265_from_the_phone_is_shown() {
    let Some(video) = Video::encode_h265(320, 240) else { return };
    let phone = FakePhone::start(video);
    pictures(&mut *open(&source(phone.port)), 45, (320, 240));
}

#[test]
fn a_phone_that_changes_codec_is_opened_again() {
    let (Some(first), Some(second)) = (Video::encode_h265(320, 240), Video::encode(320, 240)) else { return };
    let phone = FakePhone::start(first);
    let source = source(phone.port);
    let mut reader = open(&source);
    pictures(&mut *reader, 5, (320, 240));
    *phone.video.lock().unwrap() = second;
    guarded(&mut *reader, |reader| {
        let end = loop {
            if let Err(end) = reader.read() {
                break end;
            }
        };
        assert!(matches!(&end, FeedEnd::Error(why) if why.contains("changed its video codec")), "{end:?}");
    });
    pictures(&mut *open(&source), 5, (320, 240));
}

#[test]
fn bad_messages_end_the_open() {
    let too_long = |kind: u8, length: u32| [&[kind][..], &length.to_be_bytes()].concat();
    for (bytes, reason) in [
        (message(2, &[2, 0, 0, 0, 0]), "the phone speaks Mobcam version 2, not 1"),
        (message(2, &[1, 0, 0, 0, 9, b'{']), "invalid hello"),
        (config(0, (1280, 720), &[]), "video arrived before the phone's hello"),
        ([hello(), config(0, (9000, 720), &[])].concat(), "invalid video dimensions 9000x720"),
        ([hello(), config(0, (1280, 720), &[1])].concat(), "invalid H.264 configuration record"),
        // A picture parameter set with a sequence parameter set of its own behind a start code
        ([hello(), config(0, (1280, 720), &[&RECORD[..18], &[0, 8, 0x68, 0xce, 0, 0, 1, 0x67, 0x42, 0]].concat())].concat(), "invalid H.264 configuration record"),
        (too_long(3, 65 * 1024), "message of type 3 is too long (66560 bytes)"),
        (too_long(4, 17 * 1024 * 1024), "message of type 4 is too long (17825792 bytes)"),
        (too_long(5, 65 * 1024), "message of type 5 is too long (66560 bytes)"),
        (too_long(6, 65 * 1024), "message of type 6 is too long (66560 bytes)"),
        ([hello(), too_long(6, 4)].concat(), "truncated message"),
        (hello(), "the phone closed the connection"),
    ] {
        assert_eq!(open_error(bytes).1, format!("Mobcam: {reason}"));
    }
}

#[test]
fn stop_ends_an_open_that_waits_for_a_quiet_phone() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = source(listener.local_addr().unwrap().port());
    let open = OpenStop::default();
    let stop = open.clone();
    let stopper = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        thread::sleep(Duration::from_millis(100));
        stop.stop();
        socket
    });
    let started = Instant::now();
    let Err(error) = source.open_feed_stoppable(&open) else { panic!("opened a silent phone") };
    assert_eq!(error, "Mobcam: stopped");
    assert!(started.elapsed() < Duration::from_secs(3));
    stopper.join().unwrap();
}

/// Baseline 1280x720 parameter sets as an avcC record, and an IDR slice with a four-byte length.
pub(super) const RECORD: &[u8] = &[1, 0x42, 0, 0x1f, 0xff, 0xe1, 0, 9, 0x67, 0x42, 0, 0x1f, 0xf4, 0x02, 0x80, 0x2d, 0xc8, 1, 0, 4, 0x68, 0xce, 0x06, 0xe2];
pub(super) const IDR: &[u8] = &[0, 0, 0, 2, 0x65, 0x80];

#[test]
fn pictures_that_arrive_bunched_up_are_spaced_by_their_capture_times() {
    // Also where the phone's clock, in nanoseconds, passes what a signed number holds
    for clock_us in [fake_phone::CLOCK_US, i64::MAX as u64 / 1000 - 45 * fake_phone::FRAME_US] {
        bunched_up(clock_us);
    }
}

fn bunched_up(clock_us: u64) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = source(listener.local_addr().unwrap().port());
    let peer = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut bytes = [hello(), config(0, (1280, 720), RECORD)].concat();
        for number in 0..90 {
            bytes.extend(frame_at(clock_us + number * fake_phone::FRAME_US, IDR, true));
        }
        socket.write_all(&bytes).unwrap();
        socket
    });
    let (_, mut feed) = source.open_feed().unwrap();
    let mut held = Vec::new();
    for _ in 0..90 {
        let packet = feed.read().unwrap();
        held.push(feed.show_at_ns().unwrap().saturating_sub(packet.time_ns));
    }
    // Nothing is held at the start of a stream; later the burst is, by up to two frames of capture time
    assert_eq!(held[0], 0);
    let frame_ns = fake_phone::FRAME_US * 1000;
    assert!((frame_ns..=2 * frame_ns + 1_000_000).contains(&held[89]), "held {} ns", held[89]);
    drop(peer.join().unwrap());
}

#[test]
fn a_picture_comes_out_of_the_decoder_as_soon_as_it_arrives() {
    let Some(video) = Video::encode(320, 240) else { return };
    let phone = FakePhone::start(video);
    let (codec, mut feed) = source(phone.port).open_feed().unwrap();
    let mut decoder = telescope_media::FfmpegMedia.decoder(codec, &DecodeOptions::default()).unwrap();
    for number in 1..=15 {
        let packet = feed.read().unwrap();
        assert_eq!(decoder.decode(&packet).count, 1, "picture {number} is held back");
    }
}

/// A phone that keeps talking after `opening` without ever sending a keyframe, until the computer hangs up.
fn chatter(opening: Vec<u8>) -> (MobcamSource, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = source(listener.local_addr().unwrap().port());
    let peer = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.write_all(&opening).unwrap();
        let dependent = [message(6, &[0; 40]), frame_at(fake_phone::CLOCK_US, &[0, 0, 0, 2, 0x41, 0x80], false)].concat();
        let started = Instant::now();
        while socket.write_all(&dependent).is_ok() {
            assert!(started.elapsed() < Duration::from_secs(30), "the computer never gave up");
            thread::sleep(Duration::from_millis(20));
        }
    });
    (source, peer)
}

#[test]
fn a_phone_that_never_sends_a_keyframe_ends_the_open() {
    let (mut source, peer) = chatter([hello(), config(0, (1280, 720), RECORD)].concat());
    source.limits.keyframe = Duration::from_millis(300);
    let began = Instant::now();
    let Err(error) = source.open_feed() else { panic!("opened without a picture") };
    assert_eq!(error, "Mobcam: no keyframe from the phone");
    assert!(began.elapsed() < Duration::from_secs(2), "gave up after {:?}", began.elapsed());
    peer.join().unwrap();
}

#[test]
fn no_keyframe_after_a_new_config_ends_the_feed() {
    let mut other = RECORD.to_vec();
    other[11] = 0x20;
    let keyframe = frame_at(fake_phone::CLOCK_US, IDR, true);
    let (mut source, peer) = chatter([hello(), config(0, (1280, 720), RECORD), keyframe, config(0, (1280, 720), &other)].concat());
    source.limits.keyframe = Duration::from_millis(500);
    let began = Instant::now();
    let (_, mut feed) = source.open_feed().unwrap();
    feed.read().unwrap();
    assert_eq!(feed.read().unwrap_err(), FeedEnd::Error("Mobcam: no keyframe from the phone".into()));
    assert!(began.elapsed() < Duration::from_secs(2), "gave up after {:?}", began.elapsed());
    peer.join().unwrap();
}
