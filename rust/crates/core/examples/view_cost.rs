//! From `rust/`, run `cargo run --release -p telescope-core --example view_cost`.

use telescope_core::frame::{Frame, FrameContext, FrameStep, PixelFormat};
use telescope_core::host::View;
use telescope_core::view_step::{steps, turn_frame};

struct Context;

impl FrameContext for Context {
    fn source_id(&self) -> &str {
        ""
    }
    fn person_mask(&self, _frame: &Frame) -> Option<std::sync::Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn noise(w: u32, h: u32, format: PixelFormat, seed: u32) -> Frame {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    let data = (0..format.size(w, h)).map(|_| {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (x >> 24) as u8
    }).collect();
    Frame::new(w, h, format, data)
}

fn view_cost() {
    fn timed(mut run: impl FnMut()) -> (f64, f64) {
        (0..5).for_each(|_| run());
        let mut rounds: Vec<f64> = (0..9).map(|_| {
            let t = std::time::Instant::now();
            (0..8).for_each(|_| run());
            t.elapsed().as_secs_f64() * 1000.0 / 8.0
        }).collect();
        rounds.sort_by(f64::total_cmp);
        (rounds[0], rounds[4])
    }
    for (w, h) in [(1920, 1080), (3840, 2160)] {
        for (name, view) in [("zoom 2x", View { zoom: 2.0, pan_x: 0.3, ..View::default() }), ("stretch", View { stretch_x: 0.8, ..View::default() }),
                             ("zoom and stretch", View { zoom: 1.7, stretch_y: 1.1, flip_h: true, ..View::default() })] {
            for format in [PixelFormat::I420, PixelFormat::Rgba] {
                let mut f = noise(w, h, format, 1);
                let mut chain = steps(&view);
                let (best, median) = timed(|| {
                    for step in &mut chain {
                        match step {
                            FrameStep::Cpu(cpu) | FrameStep::Either(_, cpu) => cpu.process(&mut f, &Context),
                            FrameStep::Shader(_) => panic!("the view step needs a graphics card"),
                        }
                    }
                    std::hint::black_box(&f);
                });
                println!("{w}x{h} {name} {format:?}: best {best:.2} ms, median {median:.2} ms a frame");
            }
        }
    }
}

fn turn_cost() {
    for (w, h) in [(1920, 1080), (3840, 2160)] {
        for format in [PixelFormat::I420, PixelFormat::Nv12, PixelFormat::Rgba] {
            let f = Frame::new(w, h, format, (0..format.size(w, h)).map(|i| (i * 31 % 251) as u8).collect());
            for quarters in [1, 3] {
                for _ in 0..3 {
                    std::hint::black_box(turn_frame(&f, quarters));
                }
                let t = std::time::Instant::now();
                for _ in 0..30 {
                    std::hint::black_box(turn_frame(&f, quarters));
                }
                println!("turn {w}x{h} {format:?} {quarters}/4: {:.2} ms a frame", t.elapsed().as_secs_f64() * 1000.0 / 30.0);
            }
        }
    }
}

fn lens_cost() {
    for format in [PixelFormat::I420, PixelFormat::Rgba] {
        let data = (0..format.size(1920, 1080)).map(|i| (i * 31 % 251) as u8).collect();
        let mut f = Frame::new(1920, 1080, format, data);
        let t = std::time::Instant::now();
        let mut chain = steps(&View { distortion: 0.5, ..View::default() });
        let FrameStep::Cpu(step) = &mut chain[0] else { panic!("cpu") };
        step.process(&mut f, &Context);
        println!("lens correction {format:?}: {:.2} ms for the first frame (table built)", t.elapsed().as_secs_f64() * 1000.0);
        for _ in 0..5 {
            step.process(&mut f, &Context);
        }
        let t = std::time::Instant::now();
        for _ in 0..60 {
            step.process(&mut f, &Context);
            std::hint::black_box(&f);
        }
        println!("lens correction {format:?}: {:.2} ms a frame", t.elapsed().as_secs_f64() * 1000.0 / 60.0);
    }
}

fn main() {
    view_cost();
    turn_cost();
    lens_cost();
}
