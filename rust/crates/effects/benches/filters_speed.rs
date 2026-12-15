//! What each Filters slider costs for one 1080p frame on the CPU and on the graphics card.
//!
//! Run with:
//! `cargo bench -p telescope-effects --bench filters_speed`

use std::sync::Arc;
use std::time::Instant;
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, PixelFormat, ShaderStep};
use telescope_core::media::{Media, StagedStep};
use telescope_effects::cpu::Rgb;
use telescope_effects::filters::{Settings, CLARITY_AT, DEHAZE_AT, DENOISE, GLOW, GRAIN, NAME, OVER_TIME, SHARPEN_AT, SKIN_AT, VIGNETTE};

struct Ctx(Option<Arc<Vec<u8>>>);

impl FrameContext for Ctx {
    fn source_id(&self) -> &str {
        "cam"
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        self.0.clone()
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

fn with(settings: &[(usize, i64)]) -> Settings {
    let mut s = Settings::default();
    for (i, v) in settings {
        s.values[*i] = *v;
    }
    s
}

fn timed(mut f: Frame, n: u64) -> Frame {
    f.time_ns = n * 33_333_333;
    f
}

fn scene(w: u32, h: u32) -> Frame {
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let r = (40.0 + 180.0 * fx + 20.0 * (fy * 12.0).sin()).clamp(0.0, 255.0) as u8;
            let g = (30.0 + 170.0 * fy + 15.0 * (fx * 15.0).cos()).clamp(0.0, 255.0) as u8;
            let b = (60.0 + 120.0 * (1.0 - fx) + 25.0 * ((fx + fy) * 10.0).sin()).clamp(0.0, 255.0) as u8;
            data.extend_from_slice(&[r, g, b, 255]);
        }
    }
    Frame::new(w, h, PixelFormat::Rgba, data)
}

fn scene_mask(w: u32, h: u32) -> Arc<Vec<u8>> {
    let mut data = vec![0u8; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 / w as f32 - 0.5;
            let dy = y as f32 / h as f32 - 0.5;
            if dx * dx / 0.04 + dy * dy / 0.12 < 1.0 {
                data[(y * w + x) as usize] = 255;
            }
        }
    }
    Arc::new(data)
}

fn main() {
    let (w, h) = (1920, 1080);
    let frame = {
        let mut i420 = Frame::new(w, h, PixelFormat::I420, vec![0; PixelFormat::I420.size(w, h)]);
        Rgb::from_frame(&scene(w, h)).unwrap().write_to(&mut i420);
        timed(i420, 3)
    };
    let ctx = Ctx(Some(scene_mask(w, h)));
    let cases: [(&str, Settings); 9] = [
        ("denoise", with(&[(DENOISE, 60)])),
        ("over time", with(&[(OVER_TIME, 60)])),
        ("dehaze", with(&[(DEHAZE_AT, 60)])),
        ("clarity", with(&[(CLARITY_AT, 60)])),
        ("sharpen", with(&[(SHARPEN_AT, 60)])),
        ("skin", with(&[(SKIN_AT, 60)])),
        ("vignette", with(&[(VIGNETTE, 60)])),
        ("glow", with(&[(GLOW, 60)])),
        ("grain", with(&[(GRAIN, 60)])),
    ];
    let gpu = telescope_media::gpu::Gpu::shared().is_some();
    for (name, s) in cases {
        let mut steps = s.steps();
        let (stage, step) = steps.remove(0);
        let (shader, mut cpu_step) = match step {
            FrameStep::Either(sh, c) => (sh, c),
            other => panic!("expected Either, got {other:?}"),
        };
        let mut f = timed(frame.clone(), 0);
        cpu_step.process(&mut f, &ctx);
        let by_cpu = (0..7)
            .map(|n| {
                let mut f = timed(frame.clone(), 4 + n);
                let t = Instant::now();
                cpu_step.process(&mut f, &ctx);
                t.elapsed().as_secs_f64() * 1000.0
            })
            .fold(f64::MAX, f64::min);
        let mut by_card = f64::NAN;
        if gpu {
            let mut pipeline = telescope_media::FfmpegMedia.pipeline().expect("a frame pipeline");
            pipeline.set_steps(vec![StagedStep { owner: NAME.into(), stage, step: FrameStep::Shader(shader) }]);
            for n in 0..3 {
                pipeline.process(timed(frame.clone(), n), &ctx);
            }
            let began = Instant::now();
            for n in 0..20 {
                pipeline.process(timed(frame.clone(), 10 + n), &ctx);
            }
            by_card = began.elapsed().as_secs_f64() * 50.0;
        }
        println!("COST {name:<10}: CPU best {by_cpu:.1} ms | card {by_card:.1} ms");
    }

    let all = with(&[(DENOISE, 50), (OVER_TIME, 50), (DEHAZE_AT, 50), (CLARITY_AT, 50), (SHARPEN_AT, 50), (SKIN_AT, 50), (VIGNETTE, 50), (GLOW, 50), (GRAIN, 50)]);
    let mut steps = all.steps();
    let shaders: Vec<(FrameStage, ShaderStep)> = steps
        .iter()
        .map(|(stage, s)| match s {
            FrameStep::Either(shader, _) => (*stage, shader.clone()),
            _ => unreachable!(),
        })
        .collect();
    if gpu {
        let mut pipeline = telescope_media::FfmpegMedia.pipeline().expect("a frame pipeline");
        pipeline.set_steps(shaders.into_iter().map(|(stage, s)| StagedStep { owner: NAME.into(), stage, step: FrameStep::Shader(s) }).collect());
        for n in 0..3 {
            pipeline.process(timed(frame.clone(), n), &ctx);
        }
        let began = Instant::now();
        for n in 0..20 {
            pipeline.process(timed(frame.clone(), 10 + n), &ctx);
        }
        println!("COST all nine on card: {:.1} ms", began.elapsed().as_secs_f64() * 50.0);
    }
    let mut cpus: Vec<Box<dyn CpuStep>> = steps
        .drain(..)
        .map(|(_, s)| match s {
            FrameStep::Either(_, c) => c,
            _ => unreachable!(),
        })
        .collect();
    let by_cpu = (0..7)
        .map(|n| {
            let mut f = timed(frame.clone(), 4 + n);
            let t = Instant::now();
            for c in cpus.iter_mut() {
                c.process(&mut f, &ctx);
            }
            t.elapsed().as_secs_f64() * 1000.0
        })
        .fold(f64::MAX, f64::min);
    println!("COST all nine on CPU:  {by_cpu:.1} ms");
}
