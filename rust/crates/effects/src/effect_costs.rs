//! What every effect costs for a picture, on the card and on the processor alone. Prints a table:
//! cargo test --release -p telescope-effects effect_costs -- --ignored --nocapture
//! COSTS_ONLY takes a part of a name, COSTS_CLIP a file of raw 1920 x 1080 I420 pictures, and COSTS_SAVE a folder for each effect's last picture, to compare two builds with.

use crate::{chroma_key::ChromaKeyPlugin, colour_grading::ColourGradingPlugin, desk::DeskPlugin, filters, fun_pack::FunPackPlugin, name_tag::NameTagPlugin};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use telescope_core::balance::{Balance, Place};
use telescope_core::colour::ColourPipeline;
use telescope_core::event::Event;
use telescope_core::frame::{Frame, FrameContext, FrameStage, FrameStep, PixelFormat, ShaderStep};
use telescope_core::media::{FramePipeline, StagedStep};
use telescope_core::plugin::Plugin;
use telescope_core::testing::FakeHost;
use telescope_core::ui::UiEvent;
use telescope_media::pipeline::Pipeline;

const W: usize = 1920;
const H: usize = 1080;

/// A mask for each picture, as the vision models give: someone in the middle.
struct Someone(usize);

/// The masks made so far, by picture and size, so only the first pictures wait for them.
static MASKS: Mutex<BTreeMap<(usize, usize, usize), Arc<Vec<u8>>>> = Mutex::new(BTreeMap::new());

impl FrameContext for Someone {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        self.person_mask_at(frame, W, H)
    }
    fn person_mask_at(&self, _: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
        let made = || Arc::new((0..w * h).map(|i| (1500.0 * inside(self.0, (i % w) as f32 / w as f32, (i / w) as f32 / h as f32)) as u8).collect());
        Some(MASKS.lock().unwrap().entry((self.0, w, h)).or_insert_with(made).clone())
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// How far (x, y) is inside the oval the person of picture i stands in.
fn inside(i: usize, x: f32, y: f32) -> f32 {
    1.0 - ((x - 0.5 - 0.03 * (i as f32 * 0.8).sin()) / 0.16).hypot((y - 0.62) / 0.5)
}

/// Someone in front of a green screen with a bright lamp and a shelf of thin lines beside it, and a camera's noise over everything.
fn picture(i: usize) -> Frame {
    let mut seed = 1u32 + i as u32;
    let mut data = Vec::with_capacity(W * H * 3 / 2);
    for (plane, (w, h)) in [(W, H), (W / 2, H / 2), (W / 2, H / 2)].into_iter().enumerate() {
        for n in 0..w * h {
            let (x, y) = ((n % w) as f32 / w as f32, (n / w) as f32 / h as f32);
            let yuv = if inside(i, x, y) > 0.0 { [150.0, 110.0, 150.0] } else if x < 0.15 { [235.0, 122.0, 130.0] } else if x > 0.8 { [60.0 + 80.0 * (y * 90.0).fract(), 118.0, 138.0] } else { [125.0 + 30.0 * y, 95.0, 75.0] };
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            data.push((yuv[plane] + (seed >> 24) as f32 / 32.0 - 4.0) as u8);
        }
    }
    Frame::new(W as u32, H as u32, PixelFormat::I420, data)
}

/// A plugin with a phone and these settings, as the window sets it up.
fn set_up(plugin: &mut dyn Plugin, cfg: Value) -> FakeHost {
    let mut host = FakeHost::new();
    host.focused = Some("phone".into());
    host.can_pick = true;
    plugin.setup(&mut host);
    plugin.set_config(&cfg).unwrap();
    plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
    host
}

fn steps(plugin: &mut dyn Plugin) -> Vec<StagedStep> {
    let info = plugin.info();
    let last = plugin.frame_step().map(|s| (info.frame_stage, s));
    plugin.staged_frame_steps().into_iter().chain(last).map(|(stage, step)| StagedStep { owner: info.name.clone(), stage, step }).collect()
}

fn hand_over(plugin: &mut dyn Plugin, host: &mut FakeHost, owner: &str) {
    for (token, data) in host.take_posted() {
        plugin.on_event(host, &Event::Posted { owner: owner.into(), token, data });
    }
}

fn filter(values: &[(usize, i64)]) -> Vec<StagedStep> {
    let mut s = filters::Settings::default();
    values.iter().for_each(|&(i, v)| s.values[i] = v);
    s.steps().into_iter().map(|(stage, step)| StagedStep { owner: filters::NAME.into(), stage, step }).collect()
}

fn grade() -> Vec<StagedStep> {
    let mut plugin = ColourGradingPlugin::new();
    let mut host = set_up(&mut plugin, json!({"contrast": 1.3, "temperature": 30, "saturation": 1.4, "vibrance": 40, "shadows": 30, "highlights": -30}));
    // The table is baked on a thread
    while host.colour_stages.last().is_none_or(|(_, s)| s.is_none()) {
        std::thread::sleep(std::time::Duration::from_millis(2));
        hand_over(&mut plugin, &mut host, "colour_grading");
    }
    let mut colour = ColourPipeline::inline();
    colour.set_stage("grade", host.colour_stages.last().and_then(|(_, s)| s.clone()), 0, None);
    colour.step(None).map(|step| StagedStep { owner: "colour".into(), stage: FrameStage::Colour, step }).into_iter().collect()
}

/// A fun effect, with the empty room and a clone taken where it uses them.
fn fun(effect: &str) -> Vec<StagedStep> {
    let mut plugin = FunPackPlugin::new();
    let mut host = set_up(&mut plugin, json!({"effect": effect}));
    let buttons = match effect {
        "clones" => vec!["plate-clicked", "clone-clicked"],
        "cloak" => vec!["plate-clicked"],
        _ => vec![],
    };
    for button in buttons {
        plugin.on_ui(&mut host, &UiEvent { ui: "card".into(), callback: button.into(), args: Vec::new() });
        for _ in 0..3 {
            plugin.on_event(&mut host, &Event::TimerFired { owner: "fun_pack".into(), token: "tick".into() });
        }
        if let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = plugin.frame_step() {
            step.process(&mut picture(3), &Someone(3));
        }
        hand_over(&mut plugin, &mut host, "fun_pack");
    }
    steps(&mut plugin)
}

fn desk(cleanup: &str) -> Vec<StagedStep> {
    let mut plugin = DeskPlugin::new();
    set_up(&mut plugin, json!({"on": true, "corners": [[0.2, 0.1], [0.8, 0.12], [0.95, 0.9], [0.08, 0.92]], "cleanup": cleanup}));
    steps(&mut plugin)
}

fn on(mut plugin: impl Plugin, cfg: Value) -> Vec<StagedStep> {
    set_up(&mut plugin, cfg);
    steps(&mut plugin)
}

/// Every row of the table: its name and its steps with the settings turned up.
fn rows() -> Vec<(String, Box<dyn Fn() -> Vec<StagedStep>>)> {
    use filters::*;
    let mut out: Vec<(String, Box<dyn Fn() -> Vec<StagedStep>>)> = Vec::new();
    for (name, values) in [
        ("denoise", vec![(DENOISE, 100)]), ("over time", vec![(OVER_TIME, 100)]), ("dehaze", vec![(DEHAZE_AT, 100)]), ("skin", vec![(SKIN_AT, 100)]),
        ("sharpen", vec![(SHARPEN_AT, 100), (RADIUS, 30)]), ("sharpen, fine", vec![(SHARPEN_AT, 100)]), ("clarity", vec![(CLARITY_AT, 100)]),
        ("vignette", vec![(VIGNETTE, 100)]), ("glow", vec![(GLOW, 100), (GLOW_SIZE, 100)]), ("grain", vec![(GRAIN, 100), (GRAIN_SIZE, 100)]),
    ] {
        out.push((name.into(), Box::new(move || filter(&values))));
    }
    out.push(("grade".into(), Box::new(grade)));
    out.push(("chroma key".into(), Box::new(|| on(ChromaKeyPlugin::new(), json!({"on": true})))));
    for cleanup in ["off", "contrast", "bw"] {
        out.push((format!("desk, {cleanup}"), Box::new(move || desk(cleanup))));
    }
    for effect in ["clones", "cloak", "light", "slit", "stick", "webcam", "vhs", "crt", "ascii", "game_boy"] {
        out.push((format!("fun, {effect}"), Box::new(move || fun(effect))));
    }
    let tag = || on(NameTagPlugin::new(), json!({"on": true, "name": "Robin Example", "second": "Somewhere", "size": "large"}));
    out.push(("name tag".into(), Box::new(tag)));
    out.push(("a call: skin, sharpen, grade, tag".into(), Box::new(move || [filter(&[(SKIN_AT, 60), (SHARPEN_AT, 50)]), grade(), tag()].into_iter().flatten().collect())));
    out.push(("a film: grade, vignette, glow, grain".into(), Box::new(|| [filter(&[(VIGNETTE, 60), (GLOW, 50), (GRAIN, 40)]), grade()].into_iter().flatten().collect())));
    out.push(("a dim room: denoise, over time, dehaze, clarity, sharpen".into(), Box::new(|| filter(&[(DENOISE, 60), (OVER_TIME, 60), (DEHAZE_AT, 40), (CLARITY_AT, 40), (SHARPEN_AT, 50)]))));
    let all = [DENOISE, OVER_TIME, DEHAZE_AT, SKIN_AT, SHARPEN_AT, CLARITY_AT, VIGNETTE, GLOW, GLOW_SIZE, GRAIN].map(|at| (at, 100));
    out.push(("every filter, grade, CRT and tag".into(), Box::new(move || [filter(&all), grade(), fun("crt"), tag()].into_iter().flatten().collect())));
    out
}

/// The least time one picture took through these steps, in ms, and the last picture.
fn time(steps: Vec<StagedStep>, place: Place, pictures: &[Frame]) -> (f64, Frame) {
    let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(place)));
    pipeline.set_steps(steps);
    let (mut least, mut last) = (f64::MAX, pictures[0].clone());
    for n in 0..24 {
        // A picture of its own, as the decoder hands over
        let mut frame = Frame::new(W as u32, H as u32, PixelFormat::I420, pictures[n % pictures.len()].data.to_vec());
        (frame.number, frame.time_ns) = (n as u64 + 1, 1_000_000_000 + n as u64 * 33_333_333);
        let began = Instant::now();
        last = pipeline.process(frame, &Someone(n % 8));
        // The first ones build shaders and find buffers
        if n >= 8 {
            least = least.min(began.elapsed().as_secs_f64() * 1e3);
        }
    }
    (least, last)
}

#[test]
#[ignore = "a measurement, worth most with --release"]
fn effect_costs() {
    crate::filters::tests_ignore_the_clock::set(true);
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    let clip = std::fs::read(env("COSTS_CLIP")).unwrap_or_default();
    let mut pictures: Vec<Frame> = clip.as_chunks::<{ W * H * 3 / 2 }>().0.iter().map(|p| Frame::new(W as u32, H as u32, PixelFormat::I420, p.to_vec())).collect();
    if pictures.is_empty() {
        pictures = (0..8).map(picture).collect();
    }
    // What it takes to get to the card and back
    let there = || StagedStep { owner: "plain".into(), stage: FrameStage::Reading, step: FrameStep::Shader(ShaderStep { keeps_geometry: true, wgsl: "fn effect(uv: vec2<f32>) -> vec4<f32> { return sample(uv); }".into(), uniforms: json!({}), textures: Vec::new() }) };
    let there_and_back = time(vec![there()], Place::Card, &pictures).0;
    println!("ms a picture on {}, {there_and_back:.2} to get there and back\n{:60} {:>8} {:>10}", telescope_media::gpu::Gpu::shared().map_or("no card".into(), |g| g.adapter_name.clone()), "", "card", "processor");
    for (name, make) in rows().iter().filter(|(n, _)| n.contains(&env("COSTS_ONLY"))) {
        let [card, processor] = [Place::Card, Place::Cpu].map(|place| {
            let chain = |copies: usize| (0..copies).flat_map(|_| make()).chain((place == Place::Card).then(there)).collect();
            let base = if place == Place::Card { there_and_back } else { 0.0 };
            let (one, last) = time(chain(1), place, &pictures);
            if !env("COSTS_SAVE").is_empty() {
                std::fs::write(std::path::Path::new(&env("COSTS_SAVE")).join(format!("{name}-{place:?}.i420")), &**last.data).unwrap();
            }
            // A quick one is timed as a row of copies
            let copies = (8.0 / (one - base).max(0.2)).ceil() as usize;
            (time(chain(copies), place, &pictures).0 - base) / copies as f64
        });
        println!("{name:60} {card:8.3} {processor:10.2}");
    }
}
