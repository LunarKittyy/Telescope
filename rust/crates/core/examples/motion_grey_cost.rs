//! From `rust/`, run `cargo run --release -p telescope-core --example motion_grey_cost`.

use telescope_core::frame::{Frame, PixelFormat};
use telescope_core::image::frame_rgb;
use telescope_core::motion::{grey, grey_copy, WIDTH};

fn measure(f: &mut dyn FnMut()) -> (f64, f64) {
    let cpu = || {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        let fields: Vec<&str> = stat.rsplit_once(')').map_or("", |(_, rest)| rest).split_whitespace().collect();
        let ticks = |i: usize| fields.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        (ticks(11) + ticks(12)) / 100.0 * 1000.0
    };
    f();
    let runs = 60;
    let before = cpu();
    let wall = (0..runs).map(|_| {
        let start = std::time::Instant::now();
        f();
        start.elapsed().as_secs_f64() * 1000.0
    }).fold(f64::MAX, f64::min);
    (wall, (cpu() - before) / runs as f64)
}

fn main() {
    for (w, h) in [(1920usize, 1080usize), (3840, 2160)] {
        let size = PixelFormat::I420.size(w as u32, h as u32);
        let frame = Frame::new(w as u32, h as u32, PixelFormat::I420, (0..size).map(|i| (60 + i % 90) as u8).collect());
        let old = measure(&mut || { std::hint::black_box(grey_copy(&frame_rgb(&frame).unwrap(), w, h, WIDTH)); });
        let new = measure(&mut || { std::hint::black_box(grey(&frame).unwrap()); });
        println!("motion grey copy {w}x{h} (wall ms, cpu ms): old {old:.2?} new {new:.2?}");
    }
}
