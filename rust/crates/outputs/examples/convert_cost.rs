//! From `rust/`, run `cargo run --release -p telescope-outputs --example convert_cost`.

use telescope_core::frame::{Frame, PixelFormat};
use telescope_outputs::convert::{fit_frame, i420_to_bgra_into, i420_to_rgba_flipped_into, rgb_to_i420_into};

fn noise(len: usize, seed: u32) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(12345);
    (0..len).map(|_| { x ^= x << 13; x ^= x >> 17; x ^= x << 5; (x >> 11) as u8 }).collect()
}

fn noisy_i420(w: u32, h: u32, seed: u32) -> Frame {
    Frame::new(w, h, PixelFormat::I420, noise(PixelFormat::I420.size(w, h), seed))
}

fn time(what: &str, runs: u32, mut f: impl FnMut()) {
    f();
    let start = std::time::Instant::now();
    for _ in 0..runs {
        f();
    }
    let ms = start.elapsed().as_secs_f64() * 1000.0 / runs as f64;
    eprintln!("{what}: {ms:.2} ms");
}

fn main() {
    for (name, w, h) in [("1080p", 1920u32, 1080u32), ("4K", 3840, 2160)] {
        let i420 = noisy_i420(w, h, 5);
        let rgba = noise((w * h * 4) as usize, 6);
        let mut out = Vec::new();
        time(&format!("{name} I420 to BGRA"), 20, || {
            i420_to_bgra_into(&i420, &mut out);
            std::hint::black_box(&out);
        });
        time(&format!("{name} I420 to mirrored RGBA"), 20, || {
            i420_to_rgba_flipped_into(&i420, &mut out);
            std::hint::black_box(&out);
        });
        for (to, tw, th) in [("1080p", 1920u32, 1080u32), ("720p", 1280, 720), ("4:3", 1600, 1200)] {
            if (tw, th) != (w, h) {
                time(&format!("{name} fit to {to}"), 20, || { std::hint::black_box(fit_frame(&i420, tw, th)); });
            }
        }
        time(&format!("{name} RGBA to I420"), 20, || { rgb_to_i420_into(&rgba, w, h, 4, false, &mut out); std::hint::black_box(&out); });
    }
}
