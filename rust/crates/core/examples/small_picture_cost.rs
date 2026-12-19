//! From `rust/`, run `cargo run --release -p telescope-core --example small_picture_cost`.

use telescope_core::frame::{Bgr, Frame, PixelFormat};
use telescope_core::image::{frame_rgb, keep_bytes, resize_area, small_rgb};

fn main() {
    for (w, h, tw, th) in [(1920usize, 1080usize, 256usize, 144usize), (3840, 2160, 256, 144), (1920, 1080, 480, 270), (3840, 2160, 960, 540)] {
        let data = (0..w * h * 3).map(|i| (i * 7 % 251) as u8).collect();
        let frame = Frame::new(w as u32, h as u32, PixelFormat::I420, vec![128; w * h * 3 / 2]).with_bgr(std::sync::Arc::new(Bgr { data, start: 0, stride: w * 3 }));
        let time = |f: &dyn Fn()| {
            f();
            (0..30).map(|_| { let t = std::time::Instant::now(); f(); t.elapsed().as_secs_f64() * 1000.0 }).fold(f64::MAX, f64::min)
        };
        let old = time(&|| { let full = frame_rgb(&frame).unwrap(); keep_bytes(resize_area(&full, w, h, 3, tw, th)); keep_bytes(full); });
        let new = time(&|| keep_bytes(small_rgb(&frame, tw, th, true).unwrap()));
        println!("bgr {w}x{h} to {tw}x{th}: old {old:.2} ms, new {new:.2} ms");
    }
}
