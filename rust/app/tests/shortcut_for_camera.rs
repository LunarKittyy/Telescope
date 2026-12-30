// A shortcut for a camera the panels don't show: it does there what it does with the panels on it, and the camera shown never notices.
use crate::rig;

use rig::{state_with, Listener, Rig};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use telescope_core::actions::about_one_camera;
use telescope_core::frame::{Frame, FrameContext, FrameStep, PixelFormat};
use telescope_core::plugin::Plugin;
use telescope_core::ui::ActionSpec;
use telescope_effects::background::BackgroundPlugin;
use telescope_effects::chroma_key::ChromaKeyPlugin;
use telescope_effects::colour_grading::ColourGradingPlugin;
use telescope_effects::desk::DeskPlugin;
use telescope_effects::filters::FiltersPlugin;
use telescope_effects::fun_pack::FunPackPlugin;
use telescope_effects::name_tag::NameTagPlugin;
use telescope_effects::photos::PhotosPlugin;
use telescope_effects::transforms::TransformsPlugin;
use telescope_outputs::stream_output::StreamOutputPlugin;
use telescope_shell::plugins::camera_control::CameraControl;
use telescope_shell::plugins::presets::PresetsPlugin;

const PLUGINS: [&str; 12] = ["stream_output", "camera_control", "transforms", "background", "chroma_key", "colour_grading", "filters", "name_tag", "desk", "fun_pack", "photos", "presets"];

fn lens(id: &str, label: &str, current: bool) -> Value {
    json!({
        "id": id, "logicalId": null, "label": label, "current": current, "hasOis": true, "isoMin": 50, "isoMax": 3200,
        "shutterMinNs": 100_000, "shutterMaxNs": 1_000_000_000i64, "supportsManualSensor": true, "supportsManualWB": true,
        "supportsManualFocus": true, "minFocusDistance": 10.0, "aeCompMin": -8, "aeCompMax": 8, "aeCompStep": 0.167,
        "supportsFlash": true, "supportsFocusPoint": true, "hwLevel": "FULL", "zoomMin": 1.0, "zoomMax": 8.0,
        "sizes": [[1920, 1080], [1280, 720]],
    })
}

fn phone() -> Value {
    state_with(json!({"cameras": [lens("0", "Back", true), lens("2", "Ultra wide", false)], "codecs": ["mjpeg", "h264"], "capabilities": ["still"]}))
}

/// Two phones stream, the panels are on `shown`.
pub fn two(name: &str, shown: &str) -> Rig {
    two_with(name, shown, json!({}))
}

/// As two, with these settings saved for oneplus.
pub fn two_with(name: &str, shown: &str, oneplus: Value) -> Rig {
    two_reading(name, shown, oneplus, Arc::new(|_| Err("no picture reader".into())))
}

/// As two_with, reading picture files this way.
fn two_reading(name: &str, shown: &str, oneplus: Value, reader: telescope_effects::shared::PictureReader) -> Rig {
    let r = Rig::seeded(name, json!({"devices": {"oneplus": {"plugin_configs": oneplus}}}), |link, heard| {
        vec![Box::new(StreamOutputPlugin::new(true)) as Box<dyn Plugin>, Box::new(Listener::new("panel", heard)), Box::new(rig::Picker(link.clone())), Box::new(CameraControl::new()), Box::new(TransformsPlugin::new())]
    });
    let more: Vec<Box<dyn Plugin>> = vec![
        Box::new(BackgroundPlugin::with_reader(reader.clone())), Box::new(ChromaKeyPlugin::with_reader(reader)), Box::new(ColourGradingPlugin::new()), Box::new(FiltersPlugin::new()), Box::new(NameTagPlugin::new()),
        Box::new(DeskPlugin::new()), Box::new(FunPackPlugin::new()), Box::new(PhotosPlugin::new()), Box::new(PresetsPlugin::new()),
    ];
    for plugin in more {
        r.w.state.borrow_mut().register(plugin).unwrap();
    }
    r.emit(telescope_core::event::Event::PhonesChanged { count: 2 });
    r.pump();
    r.start();
    r.worker(0).running("0", (1920, 1080), 30);
    r.phone_says("pixel", phone());
    r.pump();
    r.add("oneplus");
    r.pump();
    r.worker(1).running("0", (1920, 1080), 30);
    r.phone_says("oneplus", phone());
    r.pump();
    show(&r, "pixel");
    show(&r, shown);
    // Output tells a phone its numbers a moment after the panels came, which isn't what a test here waits for
    forget_sent(&r);
    r.until("Output's numbers", |r| {
        r.tick(100);
        r.link.control(shown).actions().iter().any(|(a, _)| a == "fps_target")
    });
    r
}

pub fn show(r: &Rig, id: &str) {
    if r.shown().as_deref() != Some(id) {
        r.w.with_flow(|flow, host| flow.focus_stream(host, id));
        r.pump();
    }
}

pub fn host<T>(r: &Rig, f: impl FnOnce(&mut dyn telescope_core::Host) -> T) -> T {
    let out = host_at_once(r, f);
    r.pump();
    out
}

/// host() for what is done by the time it returns, with nothing left to a thread.
fn host_at_once<T>(r: &Rig, f: impl FnOnce(&mut dyn telescope_core::Host) -> T) -> T {
    let mut state = r.w.state.borrow_mut();
    let me = state.index("panel").unwrap();
    let out = state.call(me, |_, host| f(host)).unwrap();
    drop(state);
    r.w.process();
    r.tick(1);
    out
}

fn with_camera(params: &Value, camera: Option<&str>) -> Value {
    let mut params = params.clone();
    if let Some(camera) = camera {
        params["camera"] = json!(camera);
    }
    params
}

pub fn run(r: &Rig, plugin: &str, id: &str, params: &Value, camera: Option<&str>) -> Option<String> {
    let params = with_camera(params, camera);
    host(r, |host| host.run_action(plugin, id, &params))
}

pub fn release(r: &Rig, plugin: &str, id: &str, params: &Value, camera: Option<&str>) {
    let params = with_camera(params, camera);
    host(r, |host| host.release_action(plugin, id, &params));
}

fn sent(r: &Rig, id: &str) -> Vec<Value> {
    r.link.control(id).sent.lock().unwrap().clone()
}

fn forget_sent(r: &Rig) {
    for id in ["pixel", "oneplus"] {
        r.link.control(id).sent.lock().unwrap().clear();
    }
}

/// Every plugin's settings of a camera, as the file will have them.
pub fn saved(r: &Rig, id: &str) -> Map<String, Value> {
    host(r, |host| PLUGINS.iter().map(|p| (p.to_string(), host.device_config(Some(id), p))).collect())
}

/// What the camera shown has, which nothing done elsewhere may touch.
fn shown_here(r: &Rig) -> Value {
    let state = r.w.state.borrow();
    let configs: Map<String, Value> = PLUGINS.iter().map(|p| (p.to_string(), state.plugin_config(p).unwrap_or_default())).collect();
    json!({
        "configs": configs, "view": format!("{:?}", state.view), "sent": sent(r, "pixel"), "picked": state.selected, "shown": state.streams.source_id,
        "steps": r.worker(0).staged.lock().unwrap().iter().map(|s| s.owner.clone()).collect::<Vec<_>>(),
        "given": r.worker(0).steps.lock().unwrap().len(),
    })
}

/// The camera shown is as it was before.
fn untouched(r: &Rig, before: &Value, what: &str) {
    let now = shown_here(r);
    let changed: Vec<String> = before.as_object().unwrap().iter().filter(|(key, was)| now[key.as_str()] != **was).map(|(key, was)| format!("{key}: {was} -> {}", now[key.as_str()])).collect();
    assert!(changed.is_empty(), "{what} changed the camera shown: {}", changed.join("\n"));
}

#[test]
fn the_torch_of_a_camera_behind_the_panels_goes_on() {
    let r = two("for-torch", "pixel");
    forget_sent(&r);
    let before = shown_here(&r);
    let said = run(&r, "camera_control", "camera.torch", &json!({"mode": "on"}), Some("oneplus"));
    assert_eq!(said.as_deref(), Some("Torch: on"));
    assert_eq!(r.link.control("oneplus").actions(), [("torch".to_string(), json!("1"))]);
    assert_eq!(shown_here(&r), before);
}

/// What one step made of the camera it was for: what was said, what its phone got, its settings, and its picture.
#[derive(PartialEq, Debug)]
struct Outcome {
    said: Option<String>,
    sent: Vec<Value>,
    config: Value,
    picture: Vec<String>,
}

struct Plain;

impl FrameContext for Plain {
    fn source_id(&self) -> &str {
        "oneplus"
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// Every step the camera's worker runs now, and what the ones on the processor make of a picture.
fn made_of(r: &Rig, worker: usize) -> Vec<String> {
    let w = r.worker(worker);
    let (across, down) = (64, 36);
    let mut data: Vec<u8> = (0..across * down).map(|i| (i % across * 255 / across) as u8).collect();
    data.extend((0..across * down / 2).map(|i| 60 + (i % 140) as u8));
    let mut frame = Frame::new(across as u32, down as u32, PixelFormat::I420, data);
    let mut out = Vec::new();
    let mut run = |owner: &str, step: &mut FrameStep| {
        let what = match step {
            FrameStep::Cpu(step) => { step.process(&mut frame, &Plain); String::new() }
            FrameStep::Either(shader, step) => { step.process(&mut frame, &Plain); shader.uniforms.to_string() }
            FrameStep::Shader(shader) => format!("{} {}", shader.wgsl.len(), shader.uniforms),
        };
        let sum = frame.data.iter().fold(7u64, |sum, b| sum.wrapping_mul(31).wrapping_add(*b as u64));
        out.push(format!("{owner} {what} {}x{} {sum:x}", frame.width, frame.height));
    };
    let mut staged = w.staged.lock().unwrap();
    staged.sort_by_key(|s| s.stage); // as the pipeline runs them
    for staged in staged.iter_mut() {
        run(&staged.owner, &mut staged.step);
    }
    out
}

/// Every way an action can be asked for.
fn ways(a: &ActionSpec) -> Vec<Value> {
    let Some(first) = a.params.first() else { return vec![json!({})] };
    let name = first["name"].as_str().unwrap();
    let mut out = Vec::new();
    for choice in first["choices"].as_array().unwrap() {
        let mut params = json!({name: choice[0]});
        for p in &a.params[1..] {
            params[p["name"].as_str().unwrap()] = match p["kind"].as_str() {
                Some("choice") => p["choices"].as_array().and_then(|c| c.last()).map_or(json!(""), |c| c[0].clone()),
                _ if p["name"] == "value" => p["maximum"].clone(),
                _ => p["default"].clone(),
            };
        }
        out.push(params);
    }
    out
}

/// Plugins that finish on a thread what an action asks for.
const ON_A_THREAD: [&str; 3] = ["colour_grading", "background", "chroma_key"];

/// Every action of these plugins about one camera, one after the other, for oneplus: named while the panels are on pixel, or not named with the
/// panels on it.
fn day(name: &str, camera: Option<&str>, mine: &[&String]) -> Vec<(String, Outcome)> {
    let r = two(name, if camera.is_some() { "pixel" } else { "oneplus" });
    let came_with: Map<String, Value> = PLUGINS.iter().map(|p| (p.to_string(), r.w.state.borrow().plugin_config(p).unwrap())).collect();
    let mut out = Vec::new();
    forget_sent(&r);
    // Of one moment for the whole day, so what comes late is noticed too
    let before = camera.map(|_| shown_here(&r));
    for (plugin, a) in asked_here(&r).into_iter().filter(|(plugin, _)| mine.contains(&plugin)) {
        for params in ways(&a) {
            // These two begin on the preview, which has a test of its own below
            if params["option"] == "Datamosh" || a.id == "desk.on" {
                continue;
            }
            for released in [false, true] {
                if released && params["mode"] != "hold" {
                    continue;
                }
                r.link.control("oneplus").sent.lock().unwrap().clear();
                let asked = with_camera(&params, camera);
                let said = host_at_once(&r, |host| if released { host.release_action(&plugin, &a.id, &asked); None } else { host.run_action(&plugin, &a.id, &asked) });
                if ON_A_THREAD.contains(&plugin.as_str()) {
                    r.pump();
                }
                let what = format!("{} {params} {}", a.id, if released { "released" } else { "" });
                if let Some(before) = &before {
                    untouched(&r, before, &what);
                }
                let config = match camera {
                    Some(id) => Some(host_at_once(&r, |host| host.device_config(Some(id), &plugin))).filter(|c| *c != json!({})).unwrap_or_else(|| came_with[&plugin].clone()),
                    None => r.w.state.borrow().plugin_config(&plugin).unwrap(),
                };
                out.push((what, Outcome { said, sent: sent(&r, "oneplus"), config, picture: made_of(&r, 1) }));
            }
        }
    }
    r.pump();
    if let Some(before) = &before {
        untouched(&r, before, "something in the end");
    }
    r.w.stop_all_streams();
    r.pump();
    out
}

/// The actions a day goes through: presets and photos have tests of their own.
fn asked_here(r: &Rig) -> Vec<(String, ActionSpec)> {
    listed(r).into_iter().filter(|(_, a)| about_one_camera(&a.id) && !a.id.starts_with("presets.") && a.id != "photos.take").collect()
}

telescope_core::shares!(every_action_does_there_what_it_does_with_the_panels_on_it: a, b, c, d, e, f, g, h);

fn every_action_does_there_what_it_does_with_the_panels_on_it(share: telescope_core::testing::Share) {
    let mut ways_of = std::collections::BTreeMap::<String, usize>::new();
    // Gone again before the next one, as there is one window at a time
    for (plugin, a) in asked_here(&two("for-counting", "pixel")) {
        *ways_of.entry(plugin).or_default() += ways(&a).len();
    }
    assert!(ways_of.values().sum::<usize>() > 130, "{ways_of:?}");
    // One plugin's actions go one after the other in the same test, and the ones with the most are apart
    let mut plugins: Vec<&String> = ways_of.keys().collect();
    plugins.sort_by_key(|plugin| std::cmp::Reverse(ways_of[*plugin]));
    let mine: Vec<&String> = share.of(plugins).collect();
    let there = day("for-there", None, &mine);
    let named = day("for-named", Some("oneplus"), &mine);
    assert!(there.len() >= mine.len() && !mine.is_empty() && there.len() == named.len());
    let mut wrong = Vec::new();
    for ((what, there), (_, named)) in there.iter().zip(&named) {
        if there != named {
            wrong.push(format!("{what}\n  there {there:?}\n  named {named:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {}\n{}", wrong.len(), there.len(), wrong.join("\n"));
}

/// made_of once a colour bake, which runs on a thread, is in it.
fn made_of_when_baked(r: &Rig, worker: usize) -> Vec<String> {
    let mut last = made_of(r, worker);
    let mut same = 0;
    while same < 5 {
        r.skip(20);
        let now = made_of(r, worker);
        same = if now == last { same + 1 } else { 0 };
        last = now;
    }
    last
}

/// Two presets of oneplus, which touch every plugin there.
fn presets() -> Value {
    json!({"presets": {"presets": [
        {"name": "Desk", "transforms": {"zoom": 2.0, "flip_h": true}, "background": {"mode": "blur", "blur": 4}, "colour_grading": {"on": true, "contrast": 1.4}, "name_tag": {"on": true, "name": "Luna"},
         "camera_control": {"exp_manual": true, "iso": 800, "shutter_ns": 10_000_000}, "stream_output": {"height": 720, "fps": 60}, "filters": {"on": true}},
        {"name": "Plain", "transforms": {"zoom": 1.0}, "background": {"mode": "off"}, "colour_grading": {"on": false}, "fun_pack": {"effect": "game_boy"}, "camera_control": {"exp_manual": false}, "chroma_key": {"on": true}},
    ]}})
}

/// What each preset made of oneplus: what was said, sent to its phone and asked of its worker, every plugin's settings and the picture.
fn with_presets(name: &str, camera: Option<&str>) -> Vec<Value> {
    let r = two_with(name, if camera.is_some() { "pixel" } else { "oneplus" }, presets());
    let mut out = Vec::new();
    for (id, params) in [("presets.apply", json!({"name": "Desk"})), ("presets.apply", json!({"name": "Plain"})), ("presets.cycle", json!({"op": "next"})), ("presets.apply", json!({"name": "Desk"}))] {
        forget_sent(&r);
        r.worker(1).log.lock().unwrap().clear();
        let before = shown_here(&r);
        let said = run(&r, "presets", id, &params, camera);
        if camera.is_some() {
            untouched(&r, &before, &format!("{id} {params}"));
        }
        let asked: Vec<String> = r.worker(1).log.lock().unwrap().iter().filter(|l| !l.starts_with("colour")).cloned().collect();
        let (sent, picture) = (sent(&r, "oneplus"), made_of_when_baked(&r, 1));
        out.push(json!({"said": said, "sent": sent, "asked": asked, "picture": picture}));
    }
    // The panels come to it and find what the presets left
    show(&r, "oneplus");
    let configs: Map<String, Value> = PLUGINS.iter().map(|p| (p.to_string(), r.w.state.borrow().plugin_config(p).unwrap())).collect();
    out.push(json!({"configs": configs, "picture": made_of_when_baked(&r, 1)}));
    r.w.stop_all_streams();
    r.pump();
    out
}

#[test]
fn a_preset_of_that_camera_is_put_on_there() {
    let (there, named) = (with_presets("presets-there", None), with_presets("presets-named", Some("oneplus")));
    assert_eq!(there[0]["said"], "Preset: Desk");
    for (i, (there, named)) in there.iter().zip(&named).enumerate() {
        for (key, value) in there.as_object().unwrap() {
            assert_eq!(&named[key], value, "{key} after step {i}");
        }
    }
}

#[test]
fn a_held_key_puts_it_back_there_even_when_the_panels_went_to_it_meanwhile() {
    let r = two("for-hold", "pixel");
    let hold = json!({"mode": "hold"});
    for moves in [false, true] {
        show(&r, "pixel");
        for (plugin, id) in [("camera_control", "camera.torch"), ("transforms", "transforms.flip_horizontal"), ("colour_grading", "colour_grading.on")] {
            show(&r, "pixel");
            let before = (saved(&r, "pixel"), made_of(&r, 1));
            forget_sent(&r);
            for _ in 0..3 {
                assert!(run(&r, plugin, id, &hold, Some("oneplus")).is_some(), "the key repeats");
            }
            if moves {
                show(&r, "oneplus");
            }
            release(&r, plugin, id, &hold, Some("oneplus"));
            show(&r, "pixel");
            assert_eq!((saved(&r, "pixel"), made_of(&r, 1)), before, "{id} {moves}");
            if id == "camera.torch" {
                assert_eq!(r.link.control("oneplus").actions(), [("torch".to_string(), json!("1")), ("torch".to_string(), json!("0"))], "{moves}");
            }
        }
    }
    assert_eq!(sent(&r, "pixel"), [] as [Value; 0]);
}

#[test]
fn a_key_let_go_after_its_camera_stopped_changes_nothing_here() {
    let r = two("for-stopped", "pixel");
    let hold = json!({"mode": "hold"});
    assert!(run(&r, "transforms", "transforms.flip_horizontal", &hold, Some("oneplus")).is_some());
    r.stop(Some("oneplus"));
    r.pump();
    let before = shown_here(&r);
    release(&r, "transforms", "transforms.flip_horizontal", &hold, Some("oneplus"));
    untouched(&r, &before, "letting go");
    assert_eq!(saved(&r, "oneplus")["transforms"]["flip_h"], json!(false), "it is back for the next stream too");
}

#[test]
fn what_the_camera_has_is_read_there_without_a_trace() {
    let r = two_with("for-reading", "pixel", presets());
    let before = shown_here(&r);
    let offered = |r: &Rig, camera: &str| host(r, |host| host.actions_at("presets", camera)).into_iter().find(|a| a.id == "presets.apply").unwrap().params[0]["choices"].clone();
    assert_eq!(offered(&r, "oneplus"), json!([["Desk", "Desk"], ["Plain", "Plain"]]));
    assert_eq!(offered(&r, "pixel"), json!([]));
    let flip = |r: &Rig, camera: &str| host(r, |host| (host.config_at(camera, "transforms").unwrap()["flip_h"].clone(), host.setting_revision_at(Some(camera), "transforms", "flip_h")));
    let (here, there) = (flip(&r, "pixel"), flip(&r, "oneplus"));
    assert_eq!((&here.0, &there.0), (&json!(false), &json!(false)));
    run(&r, "transforms", "transforms.flip_horizontal", &json!({"mode": "on"}), Some("oneplus"));
    assert_eq!(flip(&r, "pixel"), here);
    let after = flip(&r, "oneplus");
    assert!(after.0 == json!(true) && after.1 > there.1, "an undo can tell that it moved: {after:?}");
    untouched(&r, &before, "reading and flipping");
    // Coming there is no edit
    show(&r, "oneplus");
    assert_eq!(host(&r, |host| host.setting_revision("transforms", "flip_h")), after.1);
}

/// A webcam's picture settings: what each was set to, by webcam.
#[derive(Clone, Default)]
struct Gains(Arc<std::sync::Mutex<Vec<(String, i64)>>>);

struct Gain(Gains, String);

impl telescope_outputs::webcam_controls::Controls for Gain {
    fn list(&mut self) -> Vec<telescope_outputs::webcam_controls::Control> {
        let now = self.0 .0.lock().unwrap().iter().rev().find(|(key, _)| *key == self.1).map_or(5, |(_, v)| *v);
        vec![telescope_outputs::webcam_controls::Control::new("gain", "int", 0, 255, 1, 0, now)]
    }
    fn set(&mut self, _name: &str, value: i64) -> bool {
        self.0 .0.lock().unwrap().push((self.1.clone(), value));
        true
    }
}

/// The preset "Dark" of webcam b, saved with a's settings in it too, put on b with the panels on `shown`.
fn webcam_preset(name: &str, shown: &str, camera: Option<&str>) -> (Option<String>, Vec<(String, i64)>, Value) {
    use telescope_outputs::webcam::{System, WebcamPlugin};
    let device = |key: &str| telescope_outputs::webcams::Device { key: key.into(), name: key.into(), location: format!("/dev/{key}"), modes: Vec::new() };
    let cams = |gain_a: i64, gain_b: i64, fps: u32| json!({"cameras": {"a": {"fps": fps, "controls": {"gain": gain_a}}, "b": {"fps": fps, "controls": {"gain": gain_b}}}});
    let config = json!({"plugin_configs": {"webcam": cams(1, 2, 30)}, "devices": {"webcam:b": {"plugin_configs": {"presets": {"presets": [{"name": "Dark", "webcam": cams(70, 90, 60)}]}}}}});
    let gains = Gains::default();
    let made = gains.clone();
    let r = Rig::seeded(name, config, move |link, heard| {
        let system = System { opener: Arc::new(|_, _| Err((false, String::new()))), users: Arc::new(|_| String::new()), exists: Arc::new(|_| true) };
        let webcams = WebcamPlugin::new(Box::new(move || Ok(vec![device("a"), device("b")])), Box::new(move |d| Some(Box::new(Gain(made.clone(), d.key.clone())) as _)), system);
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(rig::Picker(link.clone())), Box::new(webcams), Box::new(PresetsPlugin::new())]
    });
    r.skip(100);
    r.pick("webcam:a");
    r.emit(telescope_core::event::Event::SourceSelected { source_id: "webcam:a".into() });
    r.pump();
    if shown != "webcam:a" {
        r.pick(shown);
        r.emit(telescope_core::event::Event::SourceSelected { source_id: shown.into() });
        r.w.state.borrow_mut().switch_device(Some("webcam:a"), Some(shown));
        r.pump();
    }
    gains.0.lock().unwrap().clear();
    let said = run(&r, "presets", "presets.apply", &json!({"name": "Dark"}), camera);
    let set = gains.0.lock().unwrap().clone();
    let config = r.w.state.borrow().plugin_config("webcam").unwrap();
    (said, set, config)
}

#[test]
fn a_webcams_preset_changes_that_webcam_and_no_other() {
    let there = webcam_preset("webcam-there", "webcam:b", None);
    assert_eq!(there.1, [("b".to_string(), 90)]);
    assert_eq!((&there.2["cameras"]["a"]["fps"], &there.2["cameras"]["b"]["fps"]), (&json!(30), &json!(60)));
    for shown in ["webcam:a", "pixel"] {
        assert_eq!(webcam_preset(&format!("webcam-from-{}", &shown[..5]), shown, Some("webcam:b")), there, "with the panels on {shown}");
    }
}

#[test]
fn every_camera_can_be_named_while_nothing_streams_and_one_picture_is_off() {
    let r = Rig::with("for-naming", |_, heard| vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>]);
    r.pump();
    let names: Vec<String> = host(&r, |host| host.cameras()).into_iter().map(|c| c.id).collect();
    assert!(names.contains(&"pixel".to_string()) && names.contains(&"oneplus".to_string()), "{names:?}");
}

/// Fails on the camera it is told of, as a plugin with a mistake in it would.
#[derive(Clone)]
struct Fails(i64);

impl Plugin for Fails {
    fn info(&self) -> telescope_core::plugin::PluginInfo {
        telescope_core::plugin::PluginInfo { name: "fails".into(), title: "fails".into(), follows_focus: true, device_local: true, ..Default::default() }
    }
    fn copy(&self, _camera: &str) -> Option<Box<dyn Plugin>> {
        Some(Box::new(self.clone()))
    }
    fn get_config(&self) -> Value {
        json!({"n": self.0})
    }
    fn set_config(&mut self, config: &Value) -> Result<(), telescope_core::plugin::ConfigRejected> {
        self.0 = config["n"].as_i64().unwrap_or(0);
        Ok(())
    }
    fn run_action(&mut self, host: &mut dyn telescope_core::Host, _id: &str, _params: &Value) -> Option<String> {
        self.0 += 1;
        host.schedule_save();
        if host.is_elsewhere() {
            panic!("a mistake in the plugin");
        }
        Some(format!("{}", self.0))
    }
}

#[test]
fn a_plugin_that_fails_there_still_works_here() {
    let r = two("for-failing", "pixel");
    r.w.state.borrow_mut().register(Box::new(Fails(0))).unwrap();
    assert_eq!(run(&r, "fails", "fails.on", &json!({}), None).as_deref(), Some("1"));
    let before = shown_here(&r);
    assert_eq!(run(&r, "fails", "fails.on", &json!({}), Some("oneplus")), None);
    assert_eq!(shown_here(&r), before);
    assert_eq!(r.shown().as_deref(), Some("pixel"));
    assert!(r.w.state.borrow().stopped().is_empty(), "the plugin itself is fine");
    assert_eq!(run(&r, "fails", "fails.on", &json!({}), None).as_deref(), Some("2"));
    assert_eq!(host(&r, |host| host.device_config(Some("oneplus"), "fails")), json!({}), "nothing half done is kept");
}

#[test]
fn a_photo_is_taken_on_the_camera_it_names() {
    let r = two("for-photo", "pixel");
    let stills = Arc::new(telescope_link::stills::Stills::new());
    let mut state = phone();
    state["cameras"][0]["stills"] = json!({"formats": ["jpeg"], "width": 4000, "height": 3000});
    for id in ["pixel", "oneplus"] {
        stills.note_state(Some(id), &state);
    }
    *r.link.stills.lock().unwrap() = Some(stills);
    let mut state = r.w.state.borrow_mut();
    let me = state.index("panel").unwrap();
    let said = state.call(me, |_, host| telescope_core::host::HostShell::run_action(host, "photos", "photos.take", &json!({"camera": "oneplus"}))).unwrap();
    assert_eq!(said.as_deref(), Some("Take photo"));
    let asked: Vec<(String, String)> = state.effects.iter().filter_map(|e| if let telescope_shell::shell::Effect::TakeStill { plugin, source, .. } = e { Some((plugin.clone(), source.clone())) } else { None }).collect();
    assert_eq!(asked, [("photos".to_string(), "oneplus".to_string())]);
    state.effects.clear();
}

/// A picture on a slow drive: grey, and only there once `open` is called.
struct SlowDrive(std::sync::mpsc::Sender<()>, telescope_effects::shared::PictureReader, Arc<std::sync::atomic::AtomicUsize>);

impl SlowDrive {
    fn new() -> SlowDrive {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let (rx, reads) = (std::sync::Mutex::new(rx), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
        let count = reads.clone();
        SlowDrive(tx, Arc::new(move |_| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            rx.lock().unwrap().recv_timeout(std::time::Duration::from_secs(30)).map_err(|e| e.to_string())?;
            Ok(Frame::new(64, 36, PixelFormat::Rgba, [90, 90, 90, 255].repeat(64 * 36)))
        }), reads)
    }
    fn open(&self) {
        self.0.send(()).unwrap();
    }
    fn reads(&self) -> usize {
        self.2.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The room: dark on the left and light on the right.
fn room() -> Frame {
    let (across, down) = (64usize, 36usize);
    let mut data: Vec<u8> = (0..across * down).map(|i| if i % across < across / 2 { 16 } else { 235 }).collect();
    data.resize(across * down * 3 / 2, 128);
    Frame::new(across as u32, down as u32, PixelFormat::I420, data)
}

/// How hard the room's edge is after the step oneplus has of this plugin: 219 in the clear room, less when it's blurred, 0 behind a picture. None without a step.
fn edge_after(r: &Rig, plugin: &str) -> Option<u8> {
    let w = r.worker(1);
    let mut staged = w.staged.lock().unwrap();
    let mut frame = room();
    match &mut staged.iter_mut().find(|s| s.owner == plugin)?.step {
        FrameStep::Cpu(step) | FrameStep::Either(_, step) => step.process(&mut frame, &Plain),
        FrameStep::Shader(_) => return None,
    }
    frame.data[..64 * 36].chunks(64).flat_map(|row| row.windows(2).map(|p| p[0].abs_diff(p[1]))).max()
}

/// Runs it for oneplus, which must not keep the window waiting for the drive.
fn at_once(r: &Rig, plugin: &str, id: &str, params: &Value) {
    let began = std::time::Instant::now();
    assert!(run(r, plugin, id, params, Some("oneplus")).is_some());
    assert!(began.elapsed() < std::time::Duration::from_secs(10), "the window waited for the file");
}

#[test]
fn a_background_picture_that_takes_long_covers_the_room_and_arrives_by_itself() {
    let picture = json!({"mode": "off", "picture": "/slow/beach.png"});
    let preset = json!({"presets": [{"name": "Beach", "background": {"mode": "picture", "picture": "/slow/beach.png"}}]});
    for (name, plugin, id, params) in [
        ("late-mode", "background", "background.mode", json!({"op": "set", "option": "picture"})),
        ("late-preset", "presets", "presets.apply", json!({"name": "Beach"})),
    ] {
        let drive = SlowDrive::new();
        let r = two_reading(name, "pixel", json!({"background": picture, "presets": preset}), drive.1.clone());
        // The panels were at oneplus once, which reads the file too when they come there
        let before = drive.reads();
        (0..before).for_each(|_| drive.open());
        r.skip(400);
        let here = shown_here(&r);
        at_once(&r, plugin, id, &params);
        for _ in 0..5 {
            assert!(edge_after(&r, "background").is_some_and(|c| c > 0 && c < 100), "{id}: the clear room while the file is read: {:?}", edge_after(&r, "background"));
            r.skip(100);
        }
        // Pressed again meanwhile, it doesn't ask the drive a second time
        at_once(&r, plugin, id, &params);
        assert_eq!(drive.reads(), before + 1, "{id}");
        assert!(edge_after(&r, "background").is_some_and(|c| c > 0 && c < 100), "{id}: still blurred");
        drive.open();
        r.until("the picture", |r| edge_after(r, "background") == Some(0));
        // It stays with the next press, without reading it again
        r.skip(2500);
        at_once(&r, plugin, id, &params);
        assert_eq!((edge_after(&r, "background"), drive.reads()), (Some(0), before + 1), "{id}");
        untouched(&r, &here, id);
    }
}

#[test]
fn a_background_picture_that_cant_be_read_stays_blurred() {
    let r = two_with("late-gone", "pixel", json!({"background": {"mode": "off", "picture": "/gone.png"}}));
    at_once(&r, "background", "background.mode", &json!({"op": "set", "option": "picture"}));
    for _ in 0..10 {
        assert!(edge_after(&r, "background").is_some_and(|c| c > 0 && c < 100));
        r.skip(300);
    }
}

#[test]
fn chroma_keys_picture_arrives_by_itself() {
    let drive = SlowDrive::new();
    let r = two_reading("late-key", "pixel", json!({"chroma_key": {"on": false, "background": "picture", "picture": "/slow/beach.png"}}), drive.1.clone());
    (0..drive.reads()).for_each(|_| drive.open());
    r.skip(400);
    let here = shown_here(&r);
    let behind = |r: &Rig| {
        let w = r.worker(1);
        let staged = w.staged.lock().unwrap();
        staged.iter().find_map(|s| match &s.step {
            FrameStep::Either(shader, _) if s.owner == "chroma_key" => Some(shader.uniforms["backdrop"][3] == 1.0),
            _ => None,
        })
    };
    at_once(&r, "chroma_key", "chroma_key.on", &json!({"mode": "on"}));
    assert_eq!(behind(&r), Some(false), "the colour is behind until then");
    drive.open();
    r.until("the picture", |r| behind(r) == Some(true));
    untouched(&r, &here, "the late picture");
}

#[cfg(unix)]
#[test]
fn a_lut_that_takes_long_arrives_by_itself() {
    // Reading a pipe waits until somebody writes to it
    let pipe = telescope_core::testing::scratch_dir("late-lut").join("slow.cube");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    let r = two_with("late-lut", "pixel", json!({"colour_grading": {"on": false, "lut": pipe.to_str().unwrap()}}));
    let here = shown_here(&r);
    let before = made_of_when_baked(&r, 1);
    at_once(&r, "colour_grading", "colour_grading.on", &json!({"mode": "on"}));
    assert_eq!(made_of_when_baked(&r, 1), before, "it keeps the colours it had");
    let inverted: String = (0..8).map(|i| format!("{} {} {}\n", 1 - (i & 1), 1 - (i >> 1 & 1), 1 - (i >> 2 & 1))).collect();
    std::fs::write(&pipe, format!("LUT_3D_SIZE 2\n{inverted}")).unwrap();
    r.until("the LUT", |r| made_of(r, 1) != before);
    untouched(&r, &here, "the late LUT");
}

#[test]
fn a_held_key_that_came_up_by_itself_is_told_so_on_its_camera_too() {
    let r = two("for-lost", "pixel");
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    r.w.state.borrow_mut().register(Box::new(Hears(heard.clone()))).unwrap();
    for lost in [false, true] {
        for camera in [None, Some("oneplus")] {
            run(&r, "hears", "hears.on", &json!({"mode": "hold"}), camera);
            let params = if lost { json!({"mode": "hold", "lost": true}) } else { json!({"mode": "hold"}) };
            release(&r, "hears", "hears.on", &params, camera);
            assert_eq!(heard.lock().unwrap().pop(), Some(lost), "{camera:?}");
        }
    }
}

/// Notes whether a release said that the key came up by itself.
#[derive(Clone)]
struct Hears(Arc<std::sync::Mutex<Vec<bool>>>);

impl Plugin for Hears {
    fn info(&self) -> telescope_core::plugin::PluginInfo {
        telescope_core::plugin::PluginInfo { name: "hears".into(), title: "hears".into(), follows_focus: true, device_local: true, ..Default::default() }
    }
    fn copy(&self, _camera: &str) -> Option<Box<dyn Plugin>> {
        Some(Box::new(self.clone()))
    }
    fn run_action(&mut self, _host: &mut dyn telescope_core::Host, _id: &str, _params: &Value) -> Option<String> {
        Some("on".into())
    }
    fn release_action(&mut self, _host: &mut dyn telescope_core::Host, _id: &str, params: &Value) {
        self.0.lock().unwrap().push(params["lost"] == true);
    }
}

/// What the shortcut code asks when an action did nothing.
fn why_not(r: &Rig, plugin: &str, id: &str, params: &Value, camera: &str) -> Option<String> {
    let params = with_camera(params, Some(camera));
    host(r, |host| host.why_not(plugin, id, &params))
}

#[test]
fn what_begins_on_the_preview_says_so_instead() {
    let r = two("for-preview", "pixel");
    let before = (shown_here(&r), saved(&r, "oneplus"));
    let params = json!({"mode": "on"});
    assert_eq!(run(&r, "desk", "desk.on", &params, Some("oneplus")), None);
    assert_eq!(why_not(&r, "desk", "desk.on", &params, "oneplus").as_deref(), Some("Show that camera in the preview to mark the sheet"));
    assert_eq!((shown_here(&r), saved(&r, "oneplus")), before);
}

#[test]
fn datamosh_comes_on_and_goes_off_on_the_camera_named() {
    let r = two("datamosh-behind", "pixel");
    use telescope_core::media::PacketTap;
    let moshing = |r: &Rig| [0, 1].map(|n| r.worker(n).packets.on());
    let pick = |option: &str| run(&r, "fun_pack", "fun_pack.effect", &json!({"op": "set", "option": option}), Some("oneplus"));
    assert_eq!(moshing(&r), [false, false]);
    assert!(pick("Datamosh").is_some());
    r.pump();
    assert_eq!(moshing(&r).iter().filter(|on| **on).count(), 1);
    assert_eq!(saved(&r, "oneplus")["fun_pack"]["effect"], "mosh");
    pick("Off");
    r.pump();
    assert_eq!(moshing(&r), [false, false]);
}

fn listed(r: &Rig) -> Vec<(String, ActionSpec)> {
    host(r, |host| host.shortcut_actions())
}
