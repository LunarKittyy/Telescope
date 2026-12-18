//! The receiver against LensLink's own test phone (tools/fake-phone.py). Slow and needs the script, so `cargo test -p telescope-streams
//! -- --ignored fake_phone` runs it, after `tests/lenslink/fetch.py` has put the script in `LENSLINK_FAKE_PHONE_DIR` (rust/target/lenslink-upstream).

use super::*;
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use telescope_core::media::{DecodeOptions, FeedEnd, FrameReader, Media};

const SIZE: (u32, u32) = (320, 240);
const PICTURES: usize = 45;

struct Phone(Child);

impl Phone {
    fn start(port: u16) -> Self {
        let dir = std::env::var_os("LENSLINK_FAKE_PHONE_DIR").map_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/lenslink-upstream"), PathBuf::from);
        let script = dir.join("fake-phone.py");
        assert!(script.exists(), "{} is missing: run tests/lenslink/fetch.py", script.display());
        let child = Command::new("python3")
            .arg(&script)
            .args(["--port", &port.to_string(), "--width", &SIZE.0.to_string(), "--height", &SIZE.1.to_string(), "--fps", "30"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("python3 should start");
        let phone = Self(child);
        let until = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < until, "the fake phone never listened on port {port}");
            thread::sleep(Duration::from_millis(50));
        }
        phone
    }

    /// Like the phone's app being closed: the connection is cut without a goodbye.
    fn kill(mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn open(source: &LensLinkSource) -> Box<dyn FrameReader> {
    let (codec, feed) = source.open_feed().unwrap();
    let media = telescope_media::FfmpegMedia;
    let decoder = media.decoder(codec, &DecodeOptions::default()).unwrap();
    media.frame_reader(feed, decoder).unwrap()
}

/// Reads `count` pictures, all the announced size, and ends the read if it takes longer than a stuck test should.
fn pictures(reader: &mut dyn FrameReader, count: usize) {
    let stop = reader.stopper();
    let (done, finished) = mpsc::channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || {
            if finished.recv_timeout(Duration::from_secs(30)).is_err() {
                stop.stop();
            }
        });
        for number in 0..count {
            let read = reader.read().unwrap_or_else(|end| panic!("picture {number}: the feed ended with {end:?}"));
            assert_eq!((read.frame.width, read.frame.height), SIZE, "picture {number}");
        }
        done.send(()).ok();
    });
}

/// What the stream's worker does after a feed ends: asks the source for another one until a phone answers.
fn reconnect(source: &LensLinkSource) -> Box<dyn FrameReader> {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        match source.open_feed() {
            Ok((codec, feed)) => {
                let media = telescope_media::FfmpegMedia;
                return media.frame_reader(feed, media.decoder(codec, &DecodeOptions::default()).unwrap()).unwrap();
            }
            Err(error) => {
                assert!(Instant::now() < until, "the phone never came back: {error}");
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

#[test]
#[ignore = "needs LensLink's fake-phone.py, see tests/lenslink/fetch.py"]
fn fake_phone_pictures_arrive_come_back_after_a_restart_and_stop_cleanly() {
    let port = free_port();
    let source = LensLinkSource::new(SocketAddr::from(([127, 0, 0, 1], port)));

    let phone = Phone::start(port);
    let mut reader = open(&source);
    pictures(&mut *reader, PICTURES);

    // The phone goes away: the feed ends with an error instead of hanging, and the decoder's last pictures drain first
    phone.kill();
    let ended = Instant::now();
    let end = loop {
        match reader.read() {
            Ok(_) => assert!(ended.elapsed() < Duration::from_secs(10), "the feed kept going after the phone was gone"),
            Err(end) => break end,
        }
    };
    assert!(matches!(end, FeedEnd::Error(_) | FeedEnd::Closed), "{end:?}");

    let phone = Phone::start(port);
    let mut reader = reconnect(&source);
    pictures(&mut *reader, PICTURES);

    // Stop from another thread while the reader waits for the next picture, then the phone sees the connection close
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
    drop(reader);
    drop(phone);
}

#[test]
#[ignore = "needs LensLink's fake-phone.py, see tests/lenslink/fetch.py"]
fn fake_phone_pictures_arrive_over_a_fake_usb_cable() {
    let port = free_port();
    let phone = Phone::start(port);
    let mux = crate::usbmux::fake::start(vec![crate::usbmux::fake::usb_phone(1)], move |socket| crate::usbmux::fake::proxy(socket, port));
    let source = LensLinkSource::over_usb(mux.daemon.clone());
    let mut reader = open(&source);
    pictures(&mut *reader, PICTURES);
    drop(reader);
    drop(phone);
}

#[test]
#[ignore = "needs LensLink's fake-phone.py, see tests/lenslink/fetch.py"]
fn fake_phone_pictures_are_not_held_back() {
    let port = free_port();
    let source = LensLinkSource::new(SocketAddr::from(([127, 0, 0, 1], port)));
    let _phone = Phone::start(port);
    let (codec, mut feed) = source.open_feed().unwrap();
    let mut decoder = telescope_media::FfmpegMedia.decoder(codec, &DecodeOptions::default()).unwrap();
    for number in 1..=30 {
        let packet = feed.read().unwrap();
        assert_eq!(decoder.decode(&packet).count, 1, "picture {number} is held back");
    }
}
