//! How long Background blur takes on 1080p and 4K I420 frames on the CPU.
//!
//! Run with:
//! `cargo bench -p telescope-effects --bench background_speed`

use serde_json::json;
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Instant;
use telescope_core::frame::{Frame, FrameContext, FrameStep, PixelFormat};
use telescope_core::plugin::Plugin;
use telescope_effects::background::BackgroundPlugin;
use telescope_effects::imgops::Gray;
use telescope_effects::peek;

struct Served {
    base: Gray,
    made: RefCell<Vec<((usize, usize), Arc<Vec<u8>>)>>,
}

impl Served {
    fn new(base: Gray) -> Self {
        Self { base, made: RefCell::new(Vec::new()) }
    }

    fn at(&self, w: usize, h: usize) -> Arc<Vec<u8>> {
        let mut made = self.made.borrow_mut();
        if let Some((_, m)) = made.iter().find(|(size, _)| *size == (w, h)) {
            return m.clone();
        }
        let mask = Arc::new(self.base.linear_exact(w, h).data.clone());
        made.push(((w, h), mask.clone()));
        mask
    }

    fn refresh(&self) {
        for (_, m) in self.made.borrow_mut().iter_mut() {
            *m = Arc::new(m.to_vec());
        }
    }
}

impl FrameContext for Served {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        Some(self.at(frame.width as usize, frame.height as usize))
    }
    fn person_mask_at(&self, _: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
        Some(self.at(w, h))
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn main() {
    for (w, h) in [(1920usize, 1080usize), (3840, 2160)] {
        let (scene, mask) = peek::sample_scene(w, h);
        let served = Served::new(mask.shrink(256, 144));
        let mut source = Frame::new(w as u32, h as u32, PixelFormat::I420, vec![0; PixelFormat::I420.size(w as u32, h as u32)]);
        scene.write_to(&mut source);

        let mut plugin = BackgroundPlugin::new();
        plugin.set_config(&json!({"mode": "blur", "blur_strength": 6, "softness": 3})).unwrap();
        let mut step = match plugin.frame_step().expect("blur step") {
            FrameStep::Cpu(c) | FrameStep::Either(_, c) => c,
            other => panic!("expected CPU step, got {other:?}"),
        };

        let mut warm = source.clone();
        step.process(&mut warm, &served);

        let steady_best = (0..30)
            .map(|_| {
                let mut f = source.clone();
                let t = Instant::now();
                step.process(&mut f, &served);
                t.elapsed().as_secs_f64() * 1000.0
            })
            .fold(f64::MAX, f64::min);

        let start = Instant::now();
        for n in 1..=60usize {
            if n.is_multiple_of(3) {
                served.refresh();
            }
            let mut f = source.clone();
            step.process(&mut f, &served);
        }
        let vision_mean = start.elapsed().as_secs_f64() * 1000.0 / 60.0;
        println!("background blur {w}x{h} I420: steady best {steady_best:.2} ms, vision-rate (1/3 new mask) mean {vision_mean:.2} ms");
    }
}
