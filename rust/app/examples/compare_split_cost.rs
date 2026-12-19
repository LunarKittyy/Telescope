//! Measure preview split costs with `cargo run --release --locked -p telescope-app --example compare_split_cost`.

use telescope_core::frame::{Frame, PixelFormat};

fn grey(w: u32, h: u32) -> Frame {
    Frame::new(w, h, PixelFormat::Rgba, [128, 128, 128, 255].repeat((w * h) as usize))
}

fn blue(w: u32, h: u32) -> Frame {
    let (y, chroma) = ((w * h) as usize, (w.div_ceil(2) * h.div_ceil(2)) as usize);
    let mut data = vec![41u8; y];
    data.extend(vec![240u8; chroma]);
    data.extend(vec![110u8; chroma]);
    Frame::new(w, h, PixelFormat::I420, data)
}

fn main() {
    for (w, h) in [(1920, 1080), (3840, 2160)] {
        let (before, after) = (grey(w, h), blue(w, h));
        let before = Frame::new(w, h, PixelFormat::I420, before.data.iter().step_by(4).copied().chain(std::iter::repeat(128)).take((w * h * 3 / 2) as usize).collect());
        let t = std::time::Instant::now();
        for _ in 0..10 {
            std::hint::black_box(telescope_core::colour::with_split(&before, &after, 0.5));
        }
        println!("with_split {w}x{h} I420: {:.2} ms", t.elapsed().as_secs_f64() * 100.0);
        let (before, after) = (grey(w, h), grey(w, h));
        let t = std::time::Instant::now();
        for _ in 0..10 {
            std::hint::black_box(telescope_core::colour::with_split(&before, &after, 0.5));
        }
        println!("with_split {w}x{h} RGBA: {:.2} ms", t.elapsed().as_secs_f64() * 100.0);
    }
}
