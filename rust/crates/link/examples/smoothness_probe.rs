//! The desktop's side of the smoothness benchmark (automation/smoothness): reads a phone's video the way a stream does (the link's feed,
//! the media reader and a software decoder) and writes when each picture came out and the frame number drawn into it. Not part of the app.
//!
//!   smoothness_probe URL TOKEN PIN SECONDS OUT
//!
//! Each line of OUT is `<monotonic ns> <frame number or -1> <frames it stands for> <luma sum>`, the sum over a few rows, which the sender knows too.
//! A feed that ends is opened again, as a stream would, at the address in the file BENCH_ADDRESS_FILE names (the app has to look for it).

use std::io::Write;
use std::time::{Duration, Instant};
use telescope_core::media::{Codec, DecodeOptions, Media};
use telescope_core::time::monotonic_ns;
use telescope_link::https::PhoneAuth;

/// The barcode the sender draws: BITS blocks of BLOCK pixels across the top rows.
const BITS: usize = 40;
const BLOCK: usize = 32;

/// The frame number in a picture's top rows, None when the code doesn't check out.
fn frame_number(y: &[u8], width: usize, height: usize) -> Option<u32> {
    if width < BITS * BLOCK || height < BLOCK {
        return None;
    }
    let bit = |i: usize| {
        let (x0, y0) = (i * BLOCK + BLOCK / 4, BLOCK / 4);
        let sum: u32 = (y0..y0 + BLOCK / 2).flat_map(|r| (x0..x0 + BLOCK / 2).map(move |c| u32::from(y[r * width + c]))).sum();
        sum / (BLOCK as u32 * BLOCK as u32 / 4) > 128
    };
    let value: u64 = (0..BITS).fold(0, |v, i| (v << 1) | u64::from(bit(i)));
    let number = (value >> 8) as u32;
    let check = number.to_be_bytes().iter().fold(0xa5u8, |c, b| c.wrapping_add(*b).rotate_left(1));
    (value as u8 == check).then_some(number)
}

/// Eight columns of every 64 in every 16th row down to row 192, added up. The picture moves sideways, so one decoded without the frame it builds on
/// comes out different.
fn luma_sum(y: &[u8], width: usize) -> u64 {
    (BLOCK..6 * BLOCK).step_by(16).flat_map(|r| y[r * width..(r + 1) * width].chunks(64)).flat_map(|c| &c[..8]).map(|v| u64::from(*v)).sum()
}

/// The URL with the host the phone has now.
fn current(url: &str) -> String {
    let now = std::env::var("BENCH_ADDRESS_FILE").ok().and_then(|f| std::fs::read_to_string(f).ok());
    match (now, url.split_once("://").and_then(|(scheme, rest)| Some((scheme, rest.split_once(':')?.1)))) {
        (Some(host), Some((scheme, rest))) if !host.is_empty() => format!("{scheme}://{}:{rest}", host.trim()),
        _ => url.to_string(),
    }
}

struct Stderr;

impl log::Log for Stderr {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("probe log {} {}", monotonic_ns(), r.args());
        }
    }
    fn flush(&self) {}
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let [_, url, token, pin, seconds, out] = &args[..] else {
        eprintln!("usage: smoothness_probe URL TOKEN PIN SECONDS OUT");
        std::process::exit(2);
    };
    log::set_logger(&Stderr).map(|()| log::set_max_level(log::LevelFilter::Info)).unwrap();
    let until = Instant::now() + Duration::from_secs_f64(seconds.parse().expect("SECONDS is a number"));
    let mut out = std::io::BufWriter::new(std::fs::File::create(out).expect("OUT can be written"));
    let auth = PhoneAuth::new(token, pin);
    let media = telescope_media::FfmpegMedia;
    while Instant::now() < until {
        let (codec, feed) = match telescope_link::feeds::open_feed(&current(url), &auth, Duration::from_secs(3)) {
            Ok(opened) => opened,
            Err(e) => {
                eprintln!("probe open-failed {} {e}", monotonic_ns());
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        assert_eq!(codec, Codec::H264);
        let decoder = media.decoder(Codec::H264, &DecodeOptions::default()).expect("an H.264 decoder");
        let mut reader = media.frame_reader(feed, decoder).expect("a frame reader");
        let stopper = reader.stopper();
        // Ends the reader at the deadline even while it waits on a frozen feed
        let watchdog = {
            let left = until.saturating_duration_since(Instant::now());
            std::thread::spawn(move || {
                std::thread::sleep(left);
                stopper.stop();
            })
        };
        while Instant::now() < until {
            match reader.read() {
                Ok(read) => {
                    let at = monotonic_ns();
                    let (w, h) = (read.frame.width as usize, read.frame.height as usize);
                    let number = frame_number(&read.frame.data, w, h).map_or(-1, i64::from);
                    writeln!(out, "{at} {number} {} {}", read.count, luma_sum(&read.frame.data, w)).unwrap();
                }
                Err(end) => {
                    eprintln!("probe feed-ended {} {end:?}", monotonic_ns());
                    break;
                }
            }
        }
        drop(reader);
        if Instant::now() >= until {
            let _ = watchdog.join();
        }
    }
    out.flush().unwrap();
}
