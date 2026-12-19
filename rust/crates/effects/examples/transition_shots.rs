//! Renders a contact-sheet PNG for every One picture transition kind to inspect by eye.
//!
//! Run with:
//! `TRANSITION_SHOTS=/tmp/transitions cargo run -p telescope-effects --example transition_shots`
//! (or pass the output directory as the first argument).

use std::path::Path;
use telescope_core::frame::{Frame, PixelFormat};
use telescope_effects::composite::{Layout, Tile};
use telescope_effects::compositor::{Compositor, Frames};
use telescope_effects::transition::{Ease, Kind as How, Spec};

fn main() {
    let dir = std::env::args()
        .nth(1)
        .or_else(|| std::env::var("TRANSITION_SHOTS").ok())
        .expect("set TRANSITION_SHOTS=<dir> or pass output directory as first argument");
    std::fs::create_dir_all(&dir).unwrap();
    let (w, h) = (320usize, 180usize);
    let pattern = |bgr: [u8; 3], bar: usize| {
        let mut data = Vec::new();
        for y in 0..h {
            for x in 0..w {
                let stripe = ((x + y) / 24).is_multiple_of(2);
                let f = if stripe { 1.0 } else { 0.72 };
                let marker = x > bar * 40 && x < bar * 40 + 28 && y > 60 && y < 120;
                let c = |v: u8| if marker { 255 } else { (f64::from(v) * f) as u8 };
                data.extend_from_slice(&[c(bgr[0]), c(bgr[1]), c(bgr[2]), 255]);
            }
        }
        Frame::new(w as u32, h as u32, PixelFormat::Bgra, data)
    };
    let live: Frames = [
        ("a", pattern([210, 120, 60], 1)),
        ("b", pattern([70, 170, 90], 2)),
        ("c", pattern([60, 90, 200], 3)),
        ("d", pattern([180, 80, 170], 4)),
    ]
    .into_iter()
    .map(|(k, f)| (k.to_string(), (f, None)))
    .collect();
    let tile = |s, x, y, w, h| Tile::boxed(s, "", x, y, w, h);
    let from = Layout { tiles: vec![tile("a", 0.0, 0.0, 0.62, 0.62), tile("b", 0.66, 0.0, 0.34, 0.34), tile("c", 0.66, 0.38, 0.34, 0.34), tile("d", 0.0, 0.66, 0.3, 0.3)], ..Layout::default() };
    let to = Layout { tiles: vec![tile("b", 0.0, 0.0, 0.62, 0.62), tile("a", 0.66, 0.0, 0.34, 0.34), tile("d", 0.66, 0.38, 0.34, 0.34), tile("c", 0.34, 0.66, 0.3, 0.3)], ..Layout::default() };
    let steps = [0.0, 0.12, 0.25, 0.38, 0.5, 0.65, 0.8, 1.0];
    for kind in How::ALL {
        let mut comp = Compositor::default();
        comp.prepare(&from, (w as u32, h as u32));
        comp.prepare_with(&to, (w as u32, h as u32), Spec { kind, ms: 1000, ease: Ease::Springy }, 0);
        let (cols, rows) = (4usize, 2usize);
        let mut sheet = vec![30u8; (cols * w + (cols + 1) * 6) * (rows * h + (rows + 1) * 6) * 4];
        let sw = cols * w + (cols + 1) * 6;
        for (n, step) in steps.iter().enumerate() {
            let frame = comp.render_at(&live, PixelFormat::Bgra, (step * 1e9) as u64).unwrap();
            let (ox, oy) = (6 + (n % cols) * (w + 6), 6 + (n / cols) * (h + 6));
            for y in 0..h {
                for x in 0..w {
                    let (s, d) = ((y * w + x) * 4, ((oy + y) * sw + ox + x) * 4);
                    sheet[d..d + 4].copy_from_slice(&[frame.data[s + 2], frame.data[s + 1], frame.data[s], 255]);
                }
            }
        }
        let size = tiny_skia::IntSize::from_wh(sw as u32, (rows * h + (rows + 1) * 6) as u32).unwrap();
        tiny_skia::Pixmap::from_vec(sheet, size).unwrap().save_png(Path::new(&dir).join(format!("{}.png", kind.id()))).unwrap();
    }
    println!("wrote transition sheets to {dir}");
}
