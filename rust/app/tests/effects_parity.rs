//! Legacy effect settings and rendering checks through the native pipeline.

use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use telescope_core::colour::ColourPipeline;
use telescope_core::frame::{Frame, FrameContext, FrameStage, FrameStep, PixelFormat};
use telescope_core::host::View;
use telescope_core::media::{Media, StagedStep};
use telescope_core::plugin::Plugin;
use telescope_core::view;
use telescope_effects::chroma_key::{chroma_of, key_tables, keyable, ChromaKeyPlugin};
use telescope_effects::colour_grading::{ColourGradingPlugin, OWNER};
use telescope_effects::cpu::Rgb;
use telescope_effects::fun_pack::FunPackPlugin;
use telescope_effects::transforms::TransformsPlugin;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../crates/effects/tests/fixtures")
}

fn json_of(name: &str) -> Value {
    telescope_core::json::loads(&std::fs::read_to_string(fixtures().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"))).unwrap()
}

fn picture(name: &str, w: u32, h: u32) -> Frame {
    let data = std::fs::read(fixtures().join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    Frame::new(w, h, PixelFormat::Rgba, data)
}

struct Ctx;

impl FrameContext for Ctx {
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

/// Whether this machine has a graphics card the shaders can run on.
fn gpu_here() -> bool {
    let here = telescope_media::gpu::Gpu::shared().is_some();
    if !here {
        eprintln!("no graphics card here: the shader comparisons are skipped");
    }
    here
}

fn run(steps: Vec<StagedStep>, frame: Frame) -> Frame {
    let mut pipeline = telescope_media::FfmpegMedia.pipeline().expect("a frame pipeline");
    pipeline.set_steps(steps);
    pipeline.process(frame, &Ctx)
}

/// How far two RGBA pictures of the same size are apart, in levels of the colour channels.
#[derive(Debug)]
struct Gap {
    max: u32,
    mean: f64,
    /// The share of pixels with a channel more than `tolerance` levels off.
    over: f64,
}

fn gap(got: &Frame, want: &Frame, tolerance: u32) -> Gap {
    assert_eq!((got.width, got.height), (want.width, want.height), "the picture's size");
    let (mut max, mut sum, mut over) = (0u32, 0u64, 0usize);
    for (a, b) in got.data.chunks(4).zip(want.data.chunks(4)) {
        let worst = (0..3).map(|c| (a[c] as i32 - b[c] as i32).unsigned_abs()).max().unwrap_or(0);
        max = max.max(worst);
        sum += (0..3).map(|c| (a[c] as i32 - b[c] as i32).unsigned_abs() as u64).sum::<u64>();
        over += (worst > tolerance) as usize;
    }
    let pixels = (got.width * got.height) as f64;
    Gap { max, mean: sum as f64 / (pixels * 3.0), over: over as f64 / pixels }
}

/// A LUT in a grade's settings by the folder the fixtures are in.
fn with_fixtures(cfg: &Value) -> Value {
    serde_json::from_str(&cfg.to_string().replace("@fixtures", &fixtures().display().to_string().replace('\\', "\\\\"))).unwrap()
}

#[test]
fn legacy_grades_compile_to_the_expected_lut_kind() {
    for case in json_of("colours.json")["cases"].as_array().unwrap() {
        let mut plugin = ColourGradingPlugin::new();
        plugin.set_config(&with_fixtures(&case["config"])).unwrap();
        let mut pipeline = ColourPipeline::inline();
        pipeline.set_stage(OWNER, plugin.stage(), 0, None);
        let kind = pipeline.lut(None).map(|lut| lut.kind()).unwrap_or_else(|| "none".into());
        let expected = case["kind"].as_str().unwrap();
        assert_eq!(kind.replace("3D 33", "3D"), expected.replace("3D 33", "3D"), "{}: LUT kind", case["name"]);
    }
}

/// A saved number is the same number, whether it was written 100 or 100.0.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_f64(), y.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() <= 1e-9 * x.abs().max(1.0),
            _ => false,
        },
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().zip(y.iter()).all(|((ka, va), (kb, vb))| ka == kb && same(va, vb)),
        _ => a == b,
    }
}

#[test]
fn settings_load_and_save_as_python_does() {
    let mut checked = 0;
    for case in json_of("configs.json").as_array().unwrap() {
        let mut plugin: Box<dyn Plugin> = match case["plugin"].as_str().unwrap() {
            "colour_grading" => Box::new(ColourGradingPlugin::new()),
            "transforms" => Box::new(TransformsPlugin::new()),
            "chroma_key" => Box::new(ChromaKeyPlugin::new()),
            "fun_pack" => Box::new(FunPackPlugin::new()),
            other => panic!("{other}"),
        };
        plugin.set_config(&case["input"]).unwrap();
        let got = plugin.get_config();
        assert!(same(&got, &case["output"]), "{} given {}:\n  rust   {got}\n  python {}", case["plugin"], case["input"], case["output"]);
        checked += 1;
    }
    assert!(checked > 20);
}

#[test]
fn the_cards_say_they_are_what_python_says() {
    let g = ColourGradingPlugin::new().info();
    let t = TransformsPlugin::new().info();
    assert_eq!((g.name.as_str(), g.category.as_str(), g.icon.as_str(), g.optional, g.in_presets, g.device_local), ("colour_grading", "look", "colour", true, true, true));
    assert_eq!((t.name.as_str(), t.category.as_str(), t.icon.as_str(), t.pinned, t.in_presets, t.device_local), ("transforms", "camera", "crop", true, true, true));
    // Python had Colour grading at the effects stage; here its frame step (Auto's measuring) reads the clean picture before the other steps
    assert_eq!(json!(g.frame_stage), json!("reading"));
}

#[test]
fn the_keys_tables_are_pythons_to_the_last_entry() {
    let chroma = json_of("chroma.json");
    for p in chroma["probes"].as_array().unwrap() {
        let bgr: Vec<u8> = p["bgr"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u8).collect();
        let bgr = [bgr[0], bgr[1], bgr[2]];
        let (cb, cr) = chroma_of(bgr);
        assert_eq!((json!(cb), json!(cr)), (p["chroma"][0].clone(), p["chroma"][1].clone()), "{bgr:?}");
        assert_eq!(keyable(bgr), p["keyable"].as_bool().unwrap(), "{bgr:?}");
    }
    for t in chroma["tables"].as_array().unwrap() {
        let key: Vec<u8> = t["key"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as u8).collect();
        let n = |k: &str| t[k].as_i64().unwrap();
        let got = key_tables([key[0], key[1], key[2]], n("tolerance"), n("softness"), n("spill"));
        let differ = |a: &[u8], b: &str| a.iter().zip(b.as_bytes().chunks(2)).filter(|(x, y)| format!("{x:02x}").as_bytes() != *y).count();
        let (a, cr, cb) = (differ(&got.alpha, t["alpha"].as_str().unwrap()), differ(&got.cr, t["cr"].as_str().unwrap()), differ(&got.cb, t["cb"].as_str().unwrap()));
        assert_eq!((a, cr, cb), (0, 0, 0), "entries that differ for {} {} {} {}", t["key"], t["tolerance"], t["softness"], t["spill"]);
    }
}

fn frame_rgb(rgb: &Rgb) -> Frame {
    let mut f = Frame::new(rgb.w as u32, rgb.h as u32, PixelFormat::Rgba, vec![0; rgb.w * rgb.h * 4]);
    rgb.write_to(&mut f);
    f
}

#[test]
fn the_game_boy_renders_four_shades() {
    if !gpu_here() {
        return;
    }
    let fun = json_of("fun.json");
    let (w, h) = (fun["width"].as_u64().unwrap() as u32, fun["height"].as_u64().unwrap() as u32);
    let case = fun["cases"].as_array().unwrap().iter().find(|c| c["effect"] == "game_boy").unwrap();
    let mut plugin = FunPackPlugin::new();
    plugin.set_config(&json!({"effect": "game_boy"})).unwrap();
    let step = plugin.frame_step().expect("a step");
    let got = run(vec![StagedStep { owner: "fun_pack".into(), stage: FrameStage::Effects, step }], picture(case["frames"][0].as_str().unwrap(), w, h));
    let shades: std::collections::HashSet<[u8; 3]> = got.data.chunks(4).map(|p| [p[0], p[1], p[2]]).collect();
    assert_eq!(shades.len(), 4);
    assert_eq!((got.width, got.height), (w, h), "Game Boy output size");
}

/// A room with a person in it, four times the size in each direction.
fn big_room() -> Frame {
    let (w, h) = (160usize, 90usize);
    let mut room = Rgb::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let person = (20..80).contains(&y) && (60..100).contains(&x);
            room.set(x, y, if person { [240, 220, 20] } else { [70, (60.0 + 40.0 * y as f32 / (h - 1) as f32) as u8, (40.0 + 80.0 * x as f32 / (w - 1) as f32) as u8] });
        }
    }
    frame_rgb(&room.nearest(w * 4, h * 4))
}

fn mean_change(a: &Frame, b: &Frame) -> f64 {
    let changes: Vec<f64> = a.data.chunks(4).zip(b.data.chunks(4)).flat_map(|(p, q)| (0..3).map(move |c| p[c].abs_diff(q[c]) as f64)).collect();
    changes.iter().sum::<f64>() / changes.len() as f64
}

/// A card with a phone paired that has picked this effect.
fn fun_pack(effect: &str) -> (FunPackPlugin, telescope_core::testing::FakeHost) {
    let (mut plugin, mut host) = (FunPackPlugin::new(), telescope_core::testing::FakeHost::new());
    host.focused = Some("".into());
    plugin.setup(&mut host);
    plugin.set_config(&json!({})).unwrap();
    plugin.on_event(&mut host, &telescope_core::Event::PhonesChanged { count: 1 });
    pick_fun(&mut plugin, &mut host, effect);
    (plugin, host)
}

fn pick_fun(plugin: &mut FunPackPlugin, host: &mut telescope_core::testing::FakeHost, effect: &str) {
    let i = telescope_effects::fun_pack::EFFECTS.iter().position(|(k, _)| *k == effect).unwrap();
    plugin.on_ui(host, &telescope_core::ui::UiEvent { ui: "card".into(), callback: "effect-picked".into(), args: vec![json!(i)] });
}

#[test]
fn each_retro_look_keeps_the_size_and_changes_the_picture() {
    if !gpu_here() {
        return;
    }
    let big = big_room();
    for effect in ["game_boy", "webcam", "vhs", "crt", "ascii"] {
        let (mut plugin, _host) = fun_pack(effect);
        let mut pipeline = telescope_media::FfmpegMedia.pipeline().expect("a frame pipeline");
        pipeline.set_steps(vec![StagedStep { owner: "fun_pack".into(), stage: FrameStage::Effects, step: plugin.frame_step().expect("a step") }]);
        pipeline.process(big.clone(), &Ctx);
        let out = pipeline.process(big.clone(), &Ctx);
        assert_eq!((out.width, out.height, out.format), (big.width, big.height, big.format), "{effect}");
        let mean = mean_change(&out, &big);
        assert!(mean > 5.0, "{effect} changed the picture by {mean}");
    }
}

#[test]
fn a_frozen_step_keeps_its_settings() {
    if !gpu_here() {
        return;
    }
    let (mut plugin, mut host) = fun_pack("game_boy");
    let step = plugin.frame_step().expect("a step");
    pick_fun(&mut plugin, &mut host, "off");
    assert!(plugin.frame_step().is_none());
    let big = big_room();
    let out = run(vec![StagedStep { owner: "fun_pack".into(), stage: FrameStage::Effects, step }], big.clone());
    let shades: std::collections::HashSet<[u8; 3]> = out.data.chunks(4).map(|p| [p[0], p[1], p[2]]).collect();
    assert_eq!(shades.len(), 4, "still the Game Boy's four shades");
    assert!(mean_change(&out, &big) > 5.0);
}

#[test]
fn the_effects_shaders_compile() {
    let mut plugins: Vec<(String, Box<dyn Plugin>)> = vec![("chroma_key".into(), Box::new({ let mut p = ChromaKeyPlugin::new(); p.set_config(&json!({"on": true})).unwrap(); p }))];
    for effect in ["game_boy", "crt", "vhs", "ascii"] {
        plugins.push((effect.into(), Box::new({ let mut p = FunPackPlugin::new(); p.set_config(&json!({"effect": effect})).unwrap(); p })));
    }
    for (name, mut plugin) in plugins {
        let Some(FrameStep::Shader(step) | FrameStep::Either(step, _)) = plugin.frame_step() else { panic!("{name}: a shader") };
        telescope_plugin_host::testing::validate_shader(&step, &name).unwrap();
    }
}

#[test]
fn a_picture_far_bigger_than_the_frame_is_averaged_over_everything_each_pixel_covers() {
    if !gpu_here() {
        return;
    }
    // 2400 x 1350 shown at 160 x 90 is 15 x 15 pixels to the one; stripes that repeat every 15 show up any dropped column
    let (pw, ph) = (2400usize, 1350usize);
    let mut source = Rgb::new(pw, ph);
    for y in 0..ph {
        for x in 0..pw {
            let on = |v: bool| if v { 255 } else { 0 };
            source.set(x, y, [on(x % 15 < 8), on(y % 15 < 5), on((x + y) % 15 < 8)]);
        }
    }
    let picture_frame = frame_rgb(&source);
    let reader: telescope_effects::shared::PictureReader = Arc::new(move |_| Ok(picture_frame.clone()));
    let mut plugin = ChromaKeyPlugin::with_reader(reader);
    plugin.set_config(&json!({"on": true, "screen": "green", "background": "picture", "picture": "big.png"})).unwrap();
    let (w, h) = (160usize, 90usize);
    // all screen: the whole frame is the picture behind
    let scene = frame_rgb(&Rgb::filled(w, h, [50, 180, 60]));
    let got = run(vec![StagedStep { owner: "chroma_key".into(), stage: FrameStage::Background, step: plugin.frame_step().expect("a key") }], scene);
    let want = Rgb { w, h, data: telescope_effects::imgops::resize_area(&source.data, pw, ph, 3, w, h) };
    let g = gap(&got, &frame_rgb(&want), 1);
    eprintln!("a picture 15 times the frame: max {} mean {:.3} over {:.4}", g.max, g.mean, g.over);
    assert!(g.max <= 2 && g.mean <= 0.1 && g.over <= 0.005, "{g:?}");
}

/// The picture through the window's view steps, as the stream sees it.
fn through_the_view(view: &View, frame: Frame) -> Frame {
    let steps: Vec<StagedStep> = telescope_core::view_step::steps(view).into_iter()
        .map(|step| StagedStep { owner: "view".into(), stage: FrameStage::View, step }).collect();
    run(steps, frame)
}

/// Where the lit pixels of a picture are on average, as (u, v) of its size: pixels with red above 20, like the Python test's.
fn lit_centre(out: &Frame) -> (f64, f64) {
    let (mut xs, mut ys, mut n) = (0.0, 0.0, 0.0);
    for (i, p) in out.data.chunks(4).enumerate() {
        if p[0] > 20 {
            xs += (i % out.width as usize) as f64;
            ys += (i / out.width as usize) as f64;
            n += 1.0;
        }
    }
    assert!(n > 0.0, "something is lit");
    ((xs / n + 0.5) / out.width as f64, (ys / n + 0.5) / out.height as f64)
}

fn marked(w: u32, h: u32, spots: &[(u32, u32)]) -> Frame {
    let mut data = vec![0u8; (w * h * 4) as usize];
    for p in data.chunks_mut(4) {
        p[3] = 255;
    }
    for &(x, y) in spots {
        let i = ((y * w + x) * 4) as usize;
        data[i..i + 3].fill(255);
    }
    Frame::new(w, h, PixelFormat::Rgba, data)
}

#[test]
fn inverse_map_undoes_what_the_preview_shows() {
    if !gpu_here() {
        return;
    }
    // Mark one pixel, run the real view, then map the marked pixel's spot back
    let (w, h, src) = (160u32, 90u32, (97u32, 41u32));
    for rotation in [None, Some(90), Some(180), Some(270)] {
        for (flip_h, flip_v) in [(false, false), (true, false), (false, true), (true, true)] {
            for (zoom, pan) in [(1.0f32, (0.0f32, 0.0f32)), (2.0, (0.0, 0.0)), (2.5, (0.6, -0.4))] {
                let view = View { zoom, pan_x: pan.0, pan_y: pan.1, flip_h, flip_v, rotation, ..View::default() };
                let out = through_the_view(&view, marked(w, h, &[src]));
                let (u, v) = lit_centre(&out);
                let (x, y) = view::inverse_map(u, v, w as f64, h as f64, &view::Geometry::from(&view));
                let what = format!("{view:?}");
                assert!((x * w as f64 - (src.0 as f64 + 0.5)).abs() < 1.5, "{what}: x {}", x * w as f64);
                assert!((y * h as f64 - (src.1 as f64 + 0.5)).abs() < 1.5, "{what}: y {}", y * h as f64);
            }
        }
    }
}

#[test]
fn inverse_map_undoes_a_stretch() {
    if !gpu_here() {
        return;
    }
    // A marked spot through the real crop, rotation and stretch, then the shown spot mapped back
    let (w, h, src) = (160u32, 90u32, (84u32, 47u32));
    let spots: Vec<(u32, u32)> = (0..3).flat_map(|dy| (0..3).map(move |dx| (src.0 - 1 + dx, src.1 - 1 + dy))).collect();
    for (stretch_x, stretch_y) in [(1.0f32, 1.0f32), (1.5, 1.0), (1.0, 0.6), (0.5, 2.0), (2.0, 0.5)] {
        for rotation in [None, Some(90)] {
            for (zoom, pan) in [(1.0f32, (0.0f32, 0.0f32)), (2.0, (0.2, -0.1))] {
                let view = View { zoom, pan_x: pan.0, pan_y: pan.1, flip_h: true, rotation, stretch_x, stretch_y, ..View::default() };
                let out = through_the_view(&view, marked(w, h, &spots));
                let (u, v) = lit_centre(&out);
                let (x, y) = view::inverse_map(u, v, w as f64, h as f64, &view::Geometry::from(&view));
                let what = format!("{view:?}");
                assert!((x * w as f64 - (src.0 as f64 + 0.5)).abs() < 1.5, "{what}: x {}", x * w as f64);
                assert!((y * h as f64 - (src.1 as f64 + 0.5)).abs() < 1.5, "{what}: y {}", y * h as f64);
            }
        }
    }
}

#[test]
fn a_slow_pan_moves_the_picture_evenly_instead_of_in_whole_pixels() {
    if !gpu_here() {
        return;
    }
    // A soft blob, so its centre says how far the picture moved to a fraction of a pixel. Each frame the window moves about a
    // quarter of an output pixel: whole-pixel crops made that 0, 0, 1.4, 0...
    let (w, h) = (640u32, 360u32);
    let mut data = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let d2 = (x as f64 - 320.0).powi(2) + (y as f64 - 180.0).powi(2);
            let v = (230.0 * (-d2 / (2.0 * 30.0 * 30.0)).exp()).round() as u8;
            data.extend_from_slice(&[v, v, v, 255]);
        }
    }
    let frame = Frame::new(w, h, PixelFormat::Rgba, data);
    let centres: Vec<f64> = (0..12).map(|i| {
        let view = View { zoom: 1.4, pan_x: -0.5 + i as f32 * 0.002, ..View::default() };
        let out = through_the_view(&view, frame.clone());
        let (mut sum, mut total) = (0.0, 0.0);
        for (j, p) in out.data.chunks(4).enumerate() {
            sum += (j % w as usize) as f64 * p[0] as f64;
            total += p[0] as f64;
        }
        sum / total
    }).collect();
    let steps: Vec<f64> = centres.windows(2).map(|c| c[1] - c[0]).collect();
    let (lo, hi) = steps.iter().fold((f64::MAX, f64::MIN), |(lo, hi), s| (lo.min(*s), hi.max(*s)));
    // The blob's centre is read off 8-bit pixels, so it wobbles a few hundredths; whole-pixel crops would be a pixel and more
    assert!(steps.iter().all(|s| *s < -0.05) && hi - lo < 0.1, "{steps:?}");
}
