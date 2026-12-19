//! From `rust/`, run `cargo run --release -p telescope-core --example colour_grade_cost`.

use std::sync::Arc;
use telescope_core::colour::{bake, lattice};
use telescope_core::colour_cpu::Graded;
use telescope_core::frame::{CpuStep, Frame, FrameContext, PixelFormat};
use telescope_core::host::ColourStage;

struct Nothing;

impl FrameContext for Nothing {
    fn source_id(&self) -> &str {
        ""
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn noise(len: usize) -> Vec<u8> {
    let mut x = 7u32;
    (0..len).map(|_| {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        (x >> 24) as u8
    }).collect()
}

fn grade() -> telescope_core::colour::Baked {
    let mut rgb = lattice(33);
    for px in rgb.as_chunks_mut::<3>().0 {
        let blue = (px[0] * 0.2 + px[2] * 0.8).clamp(0.0, 1.0);
        *px = [px[0].sqrt(), px[1].sqrt(), blue.sqrt()];
    }
    bake(&[&ColourStage::new(33, Arc::new(rgb), None)], None).unwrap()
}

fn main() {
    let lut = grade();
    let mut graded = Graded::new(&lut);
    let (w, h) = (3840usize, 2160usize);
    let source = Frame::new(w as u32, h as u32, PixelFormat::I420, noise(w * h * 3 / 2));
    let best = (0..12).map(|_| {
        let mut f = Frame::new(w as u32, h as u32, PixelFormat::I420, source.data.to_vec());
        let t = std::time::Instant::now();
        graded.process(&mut f, &Nothing);
        std::hint::black_box(&f);
        t.elapsed().as_secs_f64() * 1000.0
    }).fold(f64::MAX, f64::min);
    println!("4K I420 grade: {best:.2} ms");
}
