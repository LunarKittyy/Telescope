//! From `rust/`, run `cargo run --release -p telescope-link --example multipart_cost`.

use std::io::Read;
use std::time::Instant;
use telescope_core::media::VideoFeed;
use telescope_link::feeds::{MjpegFeed, StopHandle};

struct Capped {
    data: Vec<u8>,
    at: usize,
    cap: usize,
}

impl Read for Capped {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.cap).min(self.data.len() - self.at);
        buf[..n].copy_from_slice(&self.data[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

fn stream(frames: usize, size: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for f in 0..frames {
        let jpeg: Vec<u8> = (0..size).map(|i| (i.wrapping_mul(31).wrapping_add(f)) as u8).collect();
        out.extend(format!("--frame\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", jpeg.len()).into_bytes());
        out.extend(jpeg);
        out.extend(b"\r\n");
    }
    out
}

fn main() {
    let frames = 100;
    for (name, size) in [("1080p JPEG 400 KB", 400_000), ("4K JPEG 1.6 MB", 1_600_000)] {
        let data = stream(frames, size);
        for cap in [4096, 16 * 1024, 64 * 1024] {
            let best = (0..5).map(|_| {
                let mut feed = MjpegFeed::from_reader(Box::new(Capped { data: data.clone(), at: 0, cap }), b"--frame".to_vec(), StopHandle::default());
                let began = Instant::now();
                let mut n = 0;
                while feed.read().is_ok() {
                    n += 1;
                }
                assert_eq!(n, frames);
                began.elapsed().as_secs_f64() * 1e3 / frames as f64
            }).fold(f64::MAX, f64::min);
            println!("{name:<20} reads of {:>2} KiB: {best:.3} ms a picture", cap / 1024);
        }
    }
}
