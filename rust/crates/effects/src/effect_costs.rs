//! What every effect costs for a picture, on the card and on the processor alone. Prints a table:
//! cargo test --release -p telescope-effects --features costs effect_costs -- --ignored --nocapture
//! Env: COSTS_ONLY (part of a name), COSTS_SIZE (1920x1080), COSTS_FRAMES (60), COSTS_WAY (card or cpu), COSTS_CLIP (raw I420 pictures of that size),
//! COSTS_SAVE (a folder for each effect's last picture, to compare two builds with).

use crate::cinema_paint::CinemaLayer;
use crate::cinema_tools::Look;
use crate::cpu::Rgb;
use crate::{chroma_key::ChromaKeyPlugin, colour_grading::ColourGradingPlugin, desk::DeskPlugin, filters, fun_pack::FunPackPlugin, name_tag::NameTagPlugin, privacy_blur::PrivacyBlurPlugin};
use serde_json::{json, Value};
use std::sync::Arc;
use telescope_core::balance::{Balance, Place};
use telescope_core::colour::ColourPipeline;
use telescope_core::event::Event;
use telescope_core::frame::{Frame, FrameContext, FrameStage, FrameStep, PixelFormat, ShaderStep};
use telescope_core::media::{FramePipeline, StagedStep};
use telescope_core::plugin::Plugin;
use telescope_core::preview::PreviewPass;
use telescope_core::testing::FakeHost;
use telescope_core::ui::UiEvent;
use telescope_media::{costs, pipeline::Pipeline};

const SOURCE: &str = "phone";
/// Pictures the test goes round, so every one is new to the effects.
const PICTURES: usize = 8;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// A new mask for each picture, as the vision models give.
struct Ctx(Option<Arc<Vec<u8>>>, (u32, u32));

impl FrameContext for Ctx {
    fn source_id(&self) -> &str {
        SOURCE
    }
    fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        self.person_mask_at(frame, frame.width as usize, frame.height as usize)
    }
    fn person_mask_at(&self, _: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
        let (mask, (mw, mh)) = (self.0.as_ref()?, self.1);
        if (w, h) == (mw as usize, mh as usize) {
            return Some(mask.clone());
        }
        let mut out = vec![0; w * h];
        telescope_core::image::resize_linear_into(mask, mw as usize, mh as usize, 1, &mut out, w, (0, 0, w, h));
        Some(Arc::new(out))
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// The oval the person stands in on picture i: how far (x, y), 0..1 of the picture, is inside it.
fn inside(i: usize, x: f32, y: f32) -> f32 {
    let cx = 0.5 + 0.03 * (i as f32 * 0.8).sin();
    1.0 - (((x - cx) / 0.16).powi(2) + ((y - 0.62) / 0.5).powi(2)).sqrt()
}

fn mask(i: usize) -> Arc<Vec<u8>> {
    let (w, h) = (256, 144);
    Arc::new((0..w * h).map(|n| (inside(i, (n % w) as f32 / w as f32, (n / w) as f32 / h as f32) * 6.0 * 255.0).clamp(0.0, 255.0) as u8).collect())
}

/// A room with a lamp, a shelf of thin lines and a green screen, someone moving in front of it, and a camera's noise over everything.
fn picture(i: usize, w: u32, h: u32, person: bool) -> Frame {
    let mut data = vec![0u8; PixelFormat::I420.size(w, h)];
    let (cw, ch) = (w.div_ceil(2) as usize, h.div_ceil(2) as usize);
    let (luma, chroma) = data.split_at_mut((w * h) as usize);
    let (cb, cr) = chroma.split_at_mut(cw * ch);
    let colour = |x: f32, y: f32| -> [f32; 3] {
        if person && inside(i, x, y) > 0.0 {
            return if y < 0.45 { [0.82 - 0.2 * x, 0.6, 0.48] } else { [0.16, 0.2, 0.34 + 0.1 * (y * 60.0).sin()] };
        }
        if (x - 0.12).hypot((y - 0.2) * 0.56) < 0.05 {
            return [1.0, 0.98, 0.9];
        }
        if x > 0.8 {
            return if (y * 90.0).fract() < 0.3 { [0.12, 0.1, 0.1] } else { [0.55, 0.42, 0.3] };
        }
        if y < 0.75 && x > 0.25 { [0.2, 0.68, 0.26] } else { [0.35 + 0.4 * x, 0.38 + 0.3 * y, 0.42] }
    };
    let mut seed = 1u32 + i as u32;
    let mut noise = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 24) as f32 / 255.0 - 0.5
    };
    for y in 0..h as usize {
        for x in 0..w as usize {
            let [r, g, b] = colour(x as f32 / w as f32, y as f32 / h as f32);
            luma[y * w as usize + x] = (16.0 + 65.5 * r + 128.6 * g + 25.0 * b + 8.0 * noise()).clamp(16.0, 235.0) as u8;
            if x % 2 == 0 && y % 2 == 0 {
                cb[y / 2 * cw + x / 2] = (128.0 - 37.8 * r - 74.2 * g + 112.0 * b + 3.0 * noise()) as u8;
                cr[y / 2 * cw + x / 2] = (128.0 + 112.0 * r - 93.8 * g - 18.2 * b + 3.0 * noise()) as u8;
            }
        }
    }
    Frame::new(w, h, PixelFormat::I420, data)
}

fn staged(plugin: &mut dyn Plugin) -> Vec<StagedStep> {
    let info = plugin.info();
    let step = |stage, step| StagedStep { owner: info.name.clone(), stage, step };
    let mut out: Vec<StagedStep> = plugin.staged_frame_steps().into_iter().map(|(at, s)| step(at, s)).collect();
    out.extend(plugin.frame_step().map(|s| step(info.frame_stage, s)));
    out
}

/// A plugin with a phone and these settings, as the window sets it up.
fn set_up(plugin: &mut dyn Plugin, cfg: &Value) -> FakeHost {
    let mut host = FakeHost::new();
    host.focused = Some(SOURCE.into());
    host.can_pick = true;
    plugin.setup(&mut host);
    plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
    plugin.set_config(cfg).unwrap();
    plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
    host
}

fn plugin(mut plugin: impl Plugin, cfg: Value) -> Vec<StagedStep> {
    set_up(&mut plugin, &cfg);
    staged(&mut plugin)
}

fn filter(values: &[(usize, i64)]) -> Vec<StagedStep> {
    let mut s = filters::Settings::default();
    values.iter().for_each(|&(i, v)| s.values[i] = v);
    s.steps().into_iter().map(|(stage, step)| StagedStep { owner: filters::NAME.into(), stage, step }).collect()
}

fn grade(cfg: Value) -> Vec<StagedStep> {
    let mut plugin = ColourGradingPlugin::new();
    let mut host = set_up(&mut plugin, &cfg);
    // The table is baked on a thread
    while host.colour_stages.last().is_none_or(|(_, s)| s.is_none()) {
        std::thread::sleep(std::time::Duration::from_millis(2));
        for (token, data) in host.take_posted() {
            plugin.on_event(&mut host, &Event::Posted { owner: "colour_grading".into(), token, data });
        }
    }
    let mut colour = ColourPipeline::inline();
    colour.set_stage("grade", host.colour_stages.last().and_then(|(_, s)| s.clone()), 0, None);
    colour.step(None).map(|step| StagedStep { owner: "colour".into(), stage: FrameStage::Colour, step }).into_iter().collect()
}

/// A fun effect with the empty room and a clone taken where it uses them.
fn fun(effect: &str, taken: bool, size: (u32, u32)) -> Vec<StagedStep> {
    let mut plugin = FunPackPlugin::new();
    let mut host = set_up(&mut plugin, &json!({"effect": effect}));
    let buttons: &[&str] = match effect {
        "clones" => &["plate-clicked", "clone-clicked"],
        "cloak" => &["plate-clicked"],
        _ => &[],
    };
    for button in buttons.iter().filter(|_| taken) {
        plugin.on_ui(&mut host, &UiEvent { ui: "card".into(), callback: (*button).into(), args: Vec::new() });
        for _ in 0..3 {
            plugin.on_event(&mut host, &Event::TimerFired { owner: "fun_pack".into(), token: "tick".into() });
        }
        let Some(FrameStep::Cpu(mut step) | FrameStep::Either(_, mut step)) = plugin.frame_step() else { panic!("{effect} has a CPU way") };
        step.process(&mut picture(3, size.0, size.1, *button == "clone-clicked"), &Ctx(Some(mask(3)), (256, 144)));
        for (token, data) in host.take_posted() {
            plugin.on_event(&mut host, &Event::Posted { owner: "fun_pack".into(), token, data });
        }
    }
    staged(&mut plugin)
}

type Make = Box<dyn Fn() -> Vec<StagedStep>>;

/// Every case of the table: its name and its steps with the settings turned up.
fn cases(size: (u32, u32)) -> Vec<(&'static str, Make)> {
    use filters::*;
    const HEAVY: [(usize, i64); 3] = [(SHARPEN_AT, 100), (RADIUS, 30), (CLARITY_AT, 100)];
    let mut out: Vec<(&'static str, Make)> = Vec::new();
    let mut add = |name, make: Make| out.push((name, make));
    // What the way to the card and back costs with nothing done there
    add("(nothing, only there and back)", Box::new(|| vec![StagedStep { owner: "plain".into(), stage: FrameStage::Effects, step: FrameStep::Shader(ShaderStep { keeps_geometry: true, wgsl: "fn effect(uv: vec2<f32>) -> vec4<f32> { return sample(uv); }".into(), uniforms: json!({}), textures: Vec::new() }) }]));
    for (name, values) in [
        ("filters: denoise", vec![(DENOISE, 100)]),
        ("filters: over time", vec![(OVER_TIME, 100)]),
        ("filters: dehaze", vec![(DEHAZE_AT, 100)]),
        ("filters: skin smoothing", vec![(SKIN_AT, 100)]),
        ("filters: sharpen", vec![(SHARPEN_AT, 100), (RADIUS, 30)]),
        ("filters: clarity", vec![(CLARITY_AT, 100)]),
        ("filters: vignette", vec![(VIGNETTE, 100)]),
        ("filters: glow", vec![(GLOW, 100), (GLOW_SIZE, 100)]),
        ("filters: film grain", vec![(GRAIN, 100), (GRAIN_SIZE, 100)]),
    ] {
        add(name, Box::new(move || filter(&values)));
    }
    let curves = || json!({"contrast": 1.3, "temperature": 30, "saturation": 1.4, "vibrance": 40, "shadows": 30, "highlights": -30});
    add("colour grading", Box::new(move || grade(curves())));
    add("chroma key", Box::new(|| plugin(ChromaKeyPlugin::new(), json!({"on": true}))));
    let desk = |cleanup: &'static str| move || plugin(DeskPlugin::new(), json!({"on": true, "corners": [[0.2, 0.1], [0.8, 0.12], [0.95, 0.9], [0.08, 0.92]], "cleanup": cleanup}));
    add("desk", Box::new(desk("off")));
    add("desk: contrast", Box::new(desk("contrast")));
    add("desk: black and white", Box::new(desk("bw")));
    for (name, effect) in [("fun: clones", "clones"), ("fun: cloak", "cloak"), ("fun: light painting", "light"), ("fun: slit-scan", "slit"), ("fun: stick figure", "stick"), ("fun: 1998 webcam", "webcam"), ("fun: VHS", "vhs"), ("fun: CRT", "crt"), ("fun: ASCII", "ascii"), ("fun: Game Boy", "game_boy")] {
        add(name, Box::new(move || fun(effect, true, size)));
    }
    let tag = || plugin(NameTagPlugin::new(), json!({"on": true, "name": "Robin Example", "pronouns": "they/them", "second": "Somewhere", "size": "large"}));
    add("name tag", Box::new(tag));
    add("privacy blur: blurring", Box::new(|| {
        let mut blur = PrivacyBlurPlugin::new();
        let mut host = set_up(&mut blur, &json!({}));
        blur.run_action(&mut host, "privacy_blur.now", &json!({"mode": "on"}));
        staged(&mut blur)
    }));
    add("idle: privacy blur, nobody there", Box::new(|| plugin(PrivacyBlurPlugin::new(), json!({"on": true}))));
    add("idle: cloak, no empty room", Box::new(move || fun("cloak", false, size)));
    add("idle: chroma key's cut-out", Box::new(|| plugin(ChromaKeyPlugin::new(), json!({"on": true})).into_iter().filter(|s| s.stage == FrameStage::Reading).collect()));
    let joined = |parts: Vec<Vec<StagedStep>>| parts.into_iter().flatten().collect::<Vec<_>>();
    add("together: a call (skin, sharpen, grade, tag)", Box::new(move || joined(vec![filter(&[(SKIN_AT, 60), (SHARPEN_AT, 50)]), grade(curves()), tag()])));
    add("together: a film (grade, vignette, glow, grain)", Box::new(move || joined(vec![filter(&[(VIGNETTE, 60), (GLOW, 50), (GRAIN, 40)]), grade(curves())])));
    add("together: a dim room (both denoisers, dehaze, clarity, sharpen)", Box::new(move || filter(&[(DENOISE, 60), (OVER_TIME, 60), (DEHAZE_AT, 40), (CLARITY_AT, 40), (SHARPEN_AT, 50)])));
    add("together: every filter, grade, CRT and tag", Box::new(move || {
        let mut all = HEAVY.to_vec();
        all.extend([(DENOISE, 100), (OVER_TIME, 100), (DEHAZE_AT, 100), (SKIN_AT, 100), (VIGNETTE, 100), (GLOW, 100), (GLOW_SIZE, 100), (GRAIN, 100)]);
        joined(vec![filter(&all), grade(curves()), fun("crt", true, size), tag()])
    }));
    out
}

/// What only looks at a picture or draws on the preview, not on every picture that goes out: its name, how wide a picture it gets and the work.
type LookAt = (&'static str, u32, Box<dyn Fn(&mut Frame)>);

fn looks() -> Vec<LookAt> {
    let cinema = |look: Look| {
        let layer = CinemaLayer::default();
        layer.set_look(look);
        layer
    };
    let tools = cinema(Look { peaking: true, zebras: true, false_colour: true, ..Look::default() });
    let mut out: Vec<LookAt> = vec![("cinema tools without a card: focus, zebras, false colour", 960, Box::new(move |f| tools.tint(f)))];
    for (name, scope) in [("cinema: histogram, 12 a second", "histogram"), ("cinema: waveform, 12 a second", "waveform"), ("cinema: parade, 12 a second", "parade"), ("cinema: vectorscope, 12 a second", "vectorscope")] {
        let layer = cinema(Look { scope, ..Look::default() });
        out.push((name, 960, Box::new(move |f| {
            layer.analyse(f);
        })));
    }
    out.push(("QR codes, one look", 1920, Box::new(|f| {
        let _ = crate::qr_reader::look(f);
    })));
    out
}

fn middle(v: &mut [f64]) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

struct Row {
    card_ms: Option<f64>,
    cpu_ms: f64,
    wall_ms: f64,
    passes: u32,
    mpix: f64,
    ways: (u32, u32),
    held: u64,
    last: Frame,
}

fn run(steps: Vec<StagedStep>, place: Place, pictures: &[Frame], frames: usize) -> Row {
    let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(place)));
    pipeline.set_steps(steps);
    let masks: Vec<_> = (0..pictures.len()).map(mask).collect();
    let (mut card, mut wall, mut cpu) = (Vec::new(), Vec::new(), Vec::new());
    let (mut cost, mut last) = (costs::Cost::default(), pictures[0].clone());
    let warm = 25.min(frames);
    for n in 0..warm + frames {
        // Copied before the clock starts, as the decoder hands over a picture of its own
        let source = &pictures[n % pictures.len()];
        let mut frame = Frame::new(source.width, source.height, source.format, source.data.to_vec());
        (frame.number, frame.time_ns) = (n as u64 + 1, 1_000_000_000 + n as u64 * 33_333_333);
        let ctx = Ctx(Some(masks[n % masks.len()].clone()), (256, 144));
        let (before, began) = (costs::processor_ns(), std::time::Instant::now());
        last = pipeline.process(frame, &ctx);
        let (took, used) = (began.elapsed(), costs::processor_ns().saturating_sub(before));
        cost = costs::take();
        if n >= warm {
            wall.push(took.as_secs_f64() * 1e3);
            cpu.push(used as f64 / 1e6);
            card.extend(cost.card_ns.map(|ns| ns as f64 / 1e6));
        }
    }
    Row { card_ms: (!card.is_empty()).then(|| middle(&mut card)), cpu_ms: middle(&mut cpu), wall_ms: middle(&mut wall), passes: cost.passes, mpix: cost.pixels as f64 / 1e6, ways: pipeline.last_transfers(), held: cost.held, last }
}

/// Says out loud what the app would log: a shader that doesn't build quietly runs on the processor.
struct Loud;

impl log::Log for Loud {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Warn
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            println!("{}: {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

#[test]
#[ignore = "a measurement, needs the costs feature and is worth most with --release"]
fn effect_costs() {
    if log::set_logger(&Loud).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    crate::filters::tests_ignore_the_clock::set(true);
    let size = env("COSTS_SIZE").and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))).unwrap_or((1920u32, 1080u32));
    let frames = env("COSTS_FRAMES").and_then(|n| n.parse().ok()).unwrap_or(60);
    let pictures: Vec<Frame> = match env("COSTS_CLIP") {
        Some(path) => std::fs::read(path).expect("the clip").chunks_exact(PixelFormat::I420.size(size.0, size.1)).map(|p| Frame::new(size.0, size.1, PixelFormat::I420, p.to_vec())).collect(),
        None => (0..PICTURES).map(|i| picture(i, size.0, size.1, true)).collect(),
    };
    let (only, way) = (env("COSTS_ONLY").unwrap_or_default(), env("COSTS_WAY").unwrap_or_default());
    println!("{}x{}, {frames} pictures each, medians for one picture on {}", size.0, size.1, telescope_media::gpu::Gpu::shared().map_or("no card".into(), |g| g.adapter_name.clone()));
    println!("{:<62} {:>4} {:>9} {:>9} {:>9} {:>6} {:>7} {:>8} {:>8}", "", "way", "card ms", "cpu ms", "wait ms", "passes", "Mpixel", "up/down", "card MB");
    for (name, make) in cases(size).iter().filter(|(n, _)| n.contains(&only)) {
        for (label, place) in [("card", Place::Card), ("cpu", Place::Cpu)].into_iter().filter(|(l, _)| l.contains(&way)) {
            let r = run(make(), place, &pictures, frames);
            let card = r.card_ms.map_or("-".into(), |ms| format!("{ms:.3}"));
            println!("{name:<62} {label:>4} {card:>9} {:>9.3} {:>9.3} {:>6} {:>7.2} {:>8} {:>8.1}", r.cpu_ms, r.wall_ms, r.passes, r.mpix, format!("{}/{}", r.ways.0, r.ways.1), r.held as f64 / 1e6);
            if let Some(folder) = env("COSTS_SAVE") {
                std::fs::write(std::path::Path::new(&folder).join(format!("{}-{label}.i420", name.replace([' ', ':', ',', '(', ')', '\''], "_"))), &**r.last.data).expect("the picture saved");
            }
        }
    }
    for (name, width, look) in looks().iter().filter(|(n, ..)| n.contains(&only) && !"card".eq(&way)) {
        let source = &pictures[1];
        let small = Rgb::from_frame(source).expect("a picture").area(*width as usize, (width * source.height / source.width) as usize);
        let mut used: Vec<f64> = (0..frames).map(|_| {
            let mut frame = if *width == source.width { source.clone() } else { Frame::new(small.w as u32, small.h as u32, PixelFormat::Rgba, small.data.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect()) };
            let before = costs::processor_ns();
            look(&mut frame);
            (costs::processor_ns() - before) as f64 / 1e6
        }).collect();
        println!("{name:<62}  cpu         - {:>9.3}", middle(&mut used));
    }
}
