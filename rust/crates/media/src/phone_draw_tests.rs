use super::*;
use crate::pipeline::Pipeline;
use std::io::Read;
use std::sync::atomic::{AtomicU32, Ordering};
use telescope_core::balance::{Balance, Place};
use telescope_core::frame::{CpuStep, FrameContext, FrameStep};
use telescope_core::media::{FramePipeline, StagedStep};

const DIM: &str = "struct Params {\n    by: f32,\n}\nfn effect(uv: vec2<f32>) -> vec4<f32> {\n    return vec4<f32>(sample(uv).rgb * params.by, 1.0);\n}\n";
const LAST: &str = "fn pass_0(at: vec2<i32>) -> f32 { return f32(at.x); }\nfn effect(uv: vec2<f32>) -> vec4<f32> { return mix(sample_texture(logo, uv), previous(uv), passed_0(vec2<i32>(0))); }";

struct Here;
impl FrameContext for Here {
    fn source_id(&self) -> &str {
        "phone"
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// A CPU step that counts how often it ran, and hides if told to.
struct Counted(Arc<AtomicU32>, bool);
impl CpuStep for Counted {
    fn process(&mut self, _frame: &mut Frame, _ctx: &dyn FrameContext) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn hides(&self) -> bool {
        self.1
    }
}

fn dim(by: f32) -> ShaderStep {
    ShaderStep { keeps_geometry: true, wgsl: DIM.into(), uniforms: json!({"by": by}), textures: Vec::new() }
}

/// A pipeline that does its steps off the card, so a test can count them.
fn on_the_computer() -> Pipeline {
    Pipeline::with_balance(Arc::new(Balance::pinned_to(Place::Cpu)))
}

fn staged(owner: &str, stage: FrameStage, step: FrameStep) -> StagedStep {
    StagedStep { owner: owner.into(), stage, step }
}

fn unpacked(body: &Value) -> Value {
    let bytes = base64::engine::general_purpose::STANDARD.decode(body["steps"].as_str().unwrap()).unwrap();
    let mut text = String::new();
    flate2::read::ZlibDecoder::new(&bytes[..]).read_to_string(&mut text).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn drawn(list: u32) -> Frame {
    let mut frame = Frame::dark(64, 32, PixelFormat::I420);
    frame.phone_drew = list;
    frame
}

/// A pipeline with an effect the phone could draw, and how often the computer did it.
fn with_effect() -> (Pipeline, Arc<AtomicU32>) {
    let (mut pipeline, ran) = (on_the_computer(), Arc::new(AtomicU32::new(0)));
    pipeline.set_steps(vec![staged("filters", FrameStage::Effects, FrameStep::Either(dim(0.5), Box::new(Counted(ran.clone(), false))))]);
    (pipeline, ran)
}

fn id(body: &Value) -> u32 {
    body["id"].as_u64().unwrap() as u32
}

#[test]
fn a_shader_goes_to_the_phone_with_everything_it_reads_by_name() {
    let logo = Frame::new(2, 1, PixelFormat::Rgba, vec![9; 8]);
    let step = ShaderStep { keeps_geometry: false, wgsl: LAST.into(), uniforms: json!({"pass_sizes": [[4, 3]]}), textures: vec![("logo".into(), logo)] };
    let made = translate(&step).unwrap();
    let out = for_phone(&Part { owner: "x", stage: FrameStage::Effects, step: &step, uniforms: &step.uniforms, pictures: &[] }, &made, (64, 32));
    assert!(out["vertex"].as_str().unwrap().starts_with("#version 300 es"));
    assert_eq!((out["last"].as_bool(), out["passes"].as_array().unwrap().len()), (Some(true), 2));
    assert_eq!((&out["passes"][0]["width"], &out["passes"][0]["height"], &out["passes"][1]["width"]), (&json!(4), &json!(3), &json!(64)));
    let mut read: Vec<&str> = out["passes"][1]["textures"].as_object().unwrap().values().filter_map(Value::as_str).collect();
    read.sort_unstable();
    assert_eq!(read, ["last", "pass0", "picture0"]);
    assert_eq!(out["pictures"][0]["rgba"], json!(coded(&[9; 8])));
}

#[test]
fn a_soft_pass_says_so_and_one_that_is_not_wanted_goes_without_a_shader() {
    let wgsl = "fn pass_0(at: vec2<i32>) -> telescope_soft { return vec4<f32>(2.0); }\nfn pass_1(at: vec2<i32>) -> vec4<f32> { return passed_0(at); }\nfn effect(uv: vec2<f32>) -> vec4<f32> { return passed_smooth_0(uv) + passed_1(vec2<i32>(0)); }";
    let step = ShaderStep { wgsl: wgsl.into(), uniforms: json!({"pass_sizes": [2, 0]}), ..dim(1.0) };
    let out = for_phone(&Part { owner: "x", stage: FrameStage::Effects, step: &step, uniforms: &step.uniforms, pictures: &[] }, &translate(&step).unwrap(), (64, 32));
    let passes = out["passes"].as_array().unwrap();
    assert_eq!(passes.iter().map(|p| p["soft"].as_bool().unwrap()).collect::<Vec<_>>(), [true, false, false]);
    assert_eq!(passes.iter().map(|p| p["source"] == "").collect::<Vec<_>>(), [false, true, false]);
    assert_eq!((&passes[0]["width"], &passes[0]["height"]), (&json!(32), &json!(16)));
}

#[test]
fn a_step_too_big_to_send_stays_here_with_what_comes_after_it() {
    let look = |side: u32| ShaderStep { textures: vec![("lut".into(), Frame::new(side * side, side, PixelFormat::Rgba, vec![0; (side * side * side * 4) as usize]))], ..dim(0.5) };
    for (side, sent) in [(33, 2), (65, 1)] {
        let mut pipeline = on_the_computer();
        let counted = || Box::new(Counted(Arc::default(), false));
        pipeline.set_steps(vec![staged("filters", FrameStage::Effects, FrameStep::Either(dim(0.5), counted())), staged("colour", FrameStage::Colour, FrameStep::Either(look(side), counted()))]);
        pipeline.let_phone_draw(true);
        pipeline.process(drawn(0), &Here);
        assert_eq!(unpacked(&pipeline.take_phone_drawing().unwrap())["steps"].as_array().unwrap().len(), sent, "{side}");
    }
}

#[test]
fn a_shader_that_needs_the_person_or_the_blur_stays_here() {
    for wgsl in ["fn effect(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(person_mask(uv)); }", "fn effect(uv: vec2<f32>) -> vec4<f32> { return blurred(uv); }", "not a shader"] {
        assert!(translate(&ShaderStep { wgsl: wgsl.into(), ..dim(1.0) }).is_err(), "{wgsl}");
    }
}

#[test]
fn a_turn_and_its_way_back_cancel_out() {
    let through = |m: [i32; 6], (x, y): (i32, i32)| (m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5]);
    for bits in 0..8 {
        let turn = Orientation { transpose: bits & 1 != 0, flip_x: bits & 2 != 0, flip_y: bits & 4 != 0 };
        let (there, back) = turns(turn);
        for at in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            assert_eq!(through(back, through(there, at)), at, "{turn:?}");
        }
    }
    assert_eq!(through(turns(Orientation::turned(1)).0, (0, 0)), (0, 1), "a quarter clockwise has the lower left corner at the upper left");
}

#[test]
fn a_picture_the_phone_drew_goes_past_that_step_and_one_it_did_not_draw_does_not() {
    let (mut pipeline, ran) = with_effect();
    pipeline.process(drawn(0), &Here);
    assert!(pipeline.take_phone_drawing().is_none(), "nobody asked the phone");
    pipeline.let_phone_draw(true);
    pipeline.process(drawn(0), &Here);
    let body = pipeline.take_phone_drawing().unwrap();
    assert_eq!((body["action"].as_str(), unpacked(&body)["steps"].as_array().unwrap().len()), (Some("draw"), 1));
    assert_eq!(ran.load(Ordering::SeqCst), 2, "until a picture says it is drawn, the computer draws");
    // Drawn, not drawn (the phone got warm), drawn again: each picture gets the effect exactly once
    for (list, by_now) in [(id(&body), 2), (0, 3), (id(&body), 3)] {
        pipeline.process(drawn(list), &Here);
        assert_eq!(ran.load(Ordering::SeqCst), by_now);
    }
    assert!(pipeline.take_phone_drawing().is_none(), "the same list isn't asked for twice");
}

#[test]
fn a_changed_setting_asks_again_and_the_old_look_stays_until_the_phone_has_it() {
    let (mut pipeline, _) = with_effect();
    pipeline.let_phone_draw(true);
    pipeline.process(drawn(0), &Here);
    let first = id(&pipeline.take_phone_drawing().unwrap());
    let ran = Arc::new(AtomicU32::new(0));
    pipeline.set_steps(vec![staged("filters", FrameStage::Effects, FrameStep::Either(dim(0.2), Box::new(Counted(ran.clone(), false))))]);
    pipeline.process(drawn(first), &Here);
    let second = id(&pipeline.take_phone_drawing().unwrap());
    assert!(second != first && ran.load(Ordering::SeqCst) == 0, "not the new setting on top of the old one");
    // Switched off: the phone is told, and what is still on its way passes
    pipeline.set_steps(Vec::new());
    pipeline.process(drawn(second), &Here);
    assert_eq!(pipeline.take_phone_drawing().unwrap()["steps"], json!(""));
}

#[test]
fn a_grade_that_only_changes_its_table_reaches_the_phone_each_time() {
    let mut pipeline = on_the_computer();
    pipeline.let_phone_draw(true);
    for shade in 1..20 {
        let table = Frame::new(33 * 33, 33, PixelFormat::Rgba, vec![shade; 33 * 33 * 33 * 4]);
        let step = ShaderStep { textures: vec![("lut".into(), table)], ..dim(0.5) };
        pipeline.set_steps(vec![staged("colour", FrameStage::Colour, FrameStep::Either(step, Box::new(Counted(Arc::default(), false))))]);
        pipeline.process(drawn(0), &Here);
        let body = pipeline.take_phone_drawing().unwrap_or_else(|| panic!("change {shade} wasn't sent"));
        assert_eq!(unpacked(&body)["steps"][0]["pictures"][0]["rgba"], json!(coded(&[shade; 33 * 33 * 33 * 4])));
        pipeline.process(drawn(0), &Here);
        assert!(pipeline.take_phone_drawing().is_none(), "nothing changed");
    }
}

#[test]
fn hiding_never_goes_to_the_phone_and_runs_on_every_picture() {
    for stage in [FrameStage::Background, FrameStage::Privacy, FrameStage::Cover] {
        let (hid, dimmed) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let mut pipeline = on_the_computer();
        pipeline.set_steps(vec![
            staged("filters", FrameStage::Effects, FrameStep::Either(dim(0.5), Box::new(Counted(dimmed.clone(), false)))),
            staged("hider", stage, FrameStep::Either(dim(0.0), Box::new(Counted(hid.clone(), true)))),
        ]);
        pipeline.let_phone_draw(true);
        // The list asked for, one from another run and none: whatever a picture claims, it is hidden here
        for list in [0, 12345, 0, u32::MAX] {
            pipeline.process(drawn(list), &Here);
            if let Some(body) = pipeline.take_phone_drawing().filter(|b| b["steps"] != "") {
                assert_eq!(unpacked(&body)["steps"].as_array().unwrap().len(), 1, "{stage:?}: only the effect");
                assert!(stage > FrameStage::Effects, "{stage:?}: nothing goes ahead of what hides");
            }
        }
        assert_eq!(hid.load(Ordering::SeqCst), 4, "{stage:?}");
    }
}

#[test]
fn a_step_that_changes_the_picture_first_keeps_the_ones_after_it_here() {
    let ran = Arc::new(AtomicU32::new(0));
    let mut pipeline = on_the_computer();
    pipeline.set_steps(vec![
        staged("auto", FrameStage::Reading, FrameStep::Cpu(Box::new(Counted(ran.clone(), false)))),
        staged("filters", FrameStage::Effects, FrameStep::Either(dim(0.5), Box::new(Counted(Arc::default(), false)))),
    ]);
    pipeline.let_phone_draw(true);
    pipeline.process(drawn(0), &Here);
    assert!(pipeline.take_phone_drawing().is_none());
    // One that measures the clean picture leaves out what an earlier list was drawn into
    pipeline.process(drawn(77), &Here);
    assert_eq!(ran.load(Ordering::SeqCst), 1);
}

#[test]
fn a_step_of_the_same_plugin_that_has_to_stay_here_is_not_taken_for_drawn() {
    let (drawn_here, kept) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let masked = ShaderStep { wgsl: "fn effect(uv: vec2<f32>) -> vec4<f32> { return vec4<f32>(person_mask(uv)); }".into(), ..dim(1.0) };
    let mut pipeline = on_the_computer();
    pipeline.set_steps(vec![
        staged("filters", FrameStage::Effects, FrameStep::Either(dim(0.5), Box::new(Counted(drawn_here.clone(), false)))),
        staged("filters", FrameStage::Effects, FrameStep::Either(masked, Box::new(Counted(kept.clone(), false)))),
    ]);
    pipeline.let_phone_draw(true);
    pipeline.process(drawn(0), &Here);
    let list = id(&pipeline.take_phone_drawing().unwrap());
    pipeline.process(drawn(list), &Here);
    assert_eq!((drawn_here.load(Ordering::SeqCst), kept.load(Ordering::SeqCst)), (1, 2));
}

/// A step that rests because this computer is too slow for it.
struct Resting;
impl CpuStep for Resting {
    fn process(&mut self, _frame: &mut Frame, _ctx: &dyn FrameContext) {}
    fn too_slow(&self) -> bool {
        true
    }
}

#[test]
fn an_effect_that_gave_up_here_counts_as_one_the_phone_should_draw() {
    let mut pipeline = on_the_computer();
    pipeline.set_steps(vec![staged("filters", FrameStage::Effects, FrameStep::Either(dim(0.5), Box::new(Resting)))]);
    pipeline.process(drawn(0), &Here);
    assert_eq!(pipeline.phone_could_save(), 1.0);
    pipeline.set_steps(vec![staged("filters", FrameStage::Privacy, FrameStep::Either(dim(0.5), Box::new(Resting)))]);
    pipeline.process(drawn(0), &Here);
    assert!(pipeline.phone_could_save() < 1.0, "a step that hides never counts");
}
