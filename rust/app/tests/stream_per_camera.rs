// Settings that belong to one camera, with real plugins on two streams: effects, presets, and coming back to a stream.
use crate::rig;

use rig::{state_with, Listener, Rig};
use serde_json::{json, Value};
use std::sync::Arc;
use telescope_core::frame::{Frame, FrameContext, FrameStep, PixelFormat};
use telescope_core::balance::{Balance, Place};
use telescope_core::media::FramePipeline;
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::{Event, Host};
use telescope_core::ui::UiEvent;
use telescope_effects::background::BackgroundPlugin;
use telescope_effects::colour_grading::ColourGradingPlugin;
use telescope_effects::composite::{layout_dict, Layout, Tile};
use telescope_effects::composite_plugin::CompositePlugin;
use telescope_effects::fun_pack::{FunPackPlugin, EFFECTS};
use i_slint_backend_testing::ElementHandle;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use telescope_media::pipeline::Pipeline;
use telescope_shell::plugins::camera_control::CameraControl;
use telescope_shell::plugins::presets::PresetsPlugin;
use telescope_shell::worker::VideoWorker;

fn with(name: &str, optional: Vec<Box<dyn Plugin>>) -> Rig {
    let r = Rig::with(name, |link, heard| {
        let list: Vec<Box<dyn Plugin>> = vec![Box::new(Listener::new("panel", heard)), Box::new(rig::Picker(link.clone()))];
        list
    });
    for plugin in optional {
        r.w.state.borrow_mut().register(plugin).unwrap(); // optional ones aren't loaded with the others
    }
    r
}

fn per_camera(name: &str) -> Rig {
    with(name, vec![Box::new(FunPackPlugin::new()), Box::new(ColourGradingPlugin::new()), Box::new(PresetsPlugin::new())])
}

fn ui(r: &Rig, plugin: &str, id: &str, callback: &str, args: Vec<Value>) {
    r.w.state.borrow_mut().ui_event(plugin, UiEvent { ui: id.into(), callback: callback.into(), args });
    r.w.process();
    r.pump();
}

fn config(r: &Rig, plugin: &str) -> Value {
    r.w.state.borrow().plugin_config(plugin).unwrap()
}

fn grade(r: &Rig, key: &str) -> f64 {
    config(r, "colour_grading")[key].as_f64().unwrap()
}

fn pick_effect(r: &Rig, effect: &str) {
    ui(r, "fun_pack", "card", "effect-picked", vec![json!(EFFECTS.iter().position(|(k, _)| *k == effect).unwrap())]);
}

fn effect(r: &Rig) -> Value {
    config(r, "fun_pack")["effect"].clone()
}

fn save_preset(r: &Rig, name: &str) {
    ui(r, "presets", "header", "save-clicked", vec![]);
    ui(r, "presets", "header", "name-accepted", vec![json!(name)]);
}

fn apply_preset(r: &Rig, name: &str) {
    ui(r, "presets", "header", "apply", vec![json!(name)]);
}

fn presets(r: &Rig) -> Vec<String> {
    config(r, "presets")["presets"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap().to_string()).collect()
}

fn on(r: &Rig, id: &str) {
    r.w.with_flow(|flow, host| flow.focus_stream(host, id));
    r.pump();
}

fn second(r: &Rig) {
    r.add("oneplus");
    r.until("the second stream", |r| r.workers_made() == 2);
    r.pump();
}

/// What a worker runs now, by who gave each step.
fn running(r: &Rig, worker: usize) -> Vec<String> {
    let w = r.worker(worker);
    let steps = w.steps.lock().unwrap();
    steps.last().unwrap_or(&w.first_steps).clone()
}

fn runs(r: &Rig, worker: usize, owner: &str) -> bool {
    running(r, worker).iter().any(|o| o == owner)
}

struct Plain(&'static str);

impl FrameContext for Plain {
    fn source_id(&self) -> &str {
        self.0
    }
    fn person_mask(&self, _frame: &Frame) -> Option<Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// A picture with something in it to change.
fn picture() -> Frame {
    let (w, h) = (64, 36);
    let mut data: Vec<u8> = (0..w * h).map(|i| (i % w * 255 / w) as u8).collect();
    data.extend(std::iter::repeat_n(90, w * h / 2));
    Frame::new(w as u32, h as u32, PixelFormat::I420, data)
}

/// picture() through the steps a worker runs now, as bytes. Each CPU step is real; a shader needs a graphics card, so a test
/// picks an effect that has none.
fn through(r: &Rig, worker: usize) -> Vec<u8> {
    through_with(r, worker, picture())
}

/// The same for this picture.
fn through_with(r: &Rig, worker: usize, mut frame: Frame) -> Vec<u8> {
    let w = r.worker(worker);
    for staged in w.staged.lock().unwrap().iter_mut() {
        match &mut staged.step {
            FrameStep::Cpu(step) => step.process(&mut frame, &Plain(["pixel", "oneplus"][worker])),
            FrameStep::Shader(_) | FrameStep::Either(..) => assert_ne!(staged.owner, "fun_pack", "pick a CPU effect"),
        }
    }
    frame.data.to_vec()
}

#[test]
fn a_fun_pack_effect_stays_on_the_camera_it_was_turned_on_for() {
    let r = per_camera("fun-stays");
    r.start();
    pick_effect(&r, "webcam");
    second(&r);
    assert_eq!(effect(&r), "off");
    assert_eq!(through(&r, 1), *picture().data, "the camera it wasn't turned on for");
    assert!(!runs(&r, 1, "fun_pack"));
    assert_ne!(through(&r, 0), *picture().data, "still on behind the panels");
    on(&r, "pixel");
    assert_eq!(effect(&r), "webcam");
    assert_ne!(through(&r, 0), *picture().data);
    assert_eq!(through(&r, 1), *picture().data);
    on(&r, "oneplus");
    assert_eq!(effect(&r), "off");
    r.w.stop_all_streams();
    r.pump();
}

/// picture() with someone standing in it.
fn someone() -> Frame {
    let mut frame = picture();
    for y in 8..30 {
        frame.data_mut()[y * 64 + 20..y * 64 + 40].fill(255);
    }
    frame
}

/// Takes the empty room on the camera the panels show.
fn take_room(r: &Rig, worker: usize) {
    ui(r, "fun_pack", "card", "plate-clicked", vec![]);
    for _ in 0..3 {
        r.w.state.borrow_mut().deliver_to("fun_pack", &Event::TimerFired { owner: "fun_pack".into(), token: "tick".into() });
    }
    through(r, worker);
    r.w.process();
    r.pump();
}

#[test]
fn a_cloak_stays_on_its_camera_through_selecting_stopping_and_starting_again() {
    let r = per_camera("cloak-stays");
    r.start();
    pick_effect(&r, "cloak");
    take_room(&r, 0);
    let gone = through_with(&r, 0, someone());
    let (seen, room) = (someone(), picture());
    let far = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(a, b)| a.abs_diff(**b) > 40).count();
    assert!(far(&gone, &room.data) < 40 && far(&seen.data, &room.data) > 300, "{}", far(&gone, &room.data));
    second(&r);
    for id in ["pixel", "oneplus", "pixel", "oneplus"] {
        assert_eq!(through_with(&r, 0, someone()), gone, "before {id} is selected");
        on(&r, id);
        assert_eq!(through_with(&r, 0, someone()), gone, "{id} is selected");
        assert_eq!(through_with(&r, 1, someone()), *seen.data, "the other camera has nothing on");
    }
    // Off on the other camera alone, and a reset there
    pick_effect(&r, "cloak");
    pick_effect(&r, "off");
    ui(&r, "fun_pack", "card", "reset-clicked", vec![]);
    assert_eq!(through_with(&r, 0, someone()), gone);
    // Its stream ends and starts again
    on(&r, "pixel");
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some("pixel")));
    r.until("it's back", |r| r.workers_made() == 3);
    r.pump();
    let w = r.worker(2);
    let mut frame = someone();
    for staged in w.staged.lock().unwrap().iter_mut() {
        if let FrameStep::Cpu(step) = &mut staged.step {
            step.process(&mut frame, &Plain("pixel"));
        }
    }
    assert_eq!(*frame.data, gone, "after a new start");
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn a_preset_saved_with_two_cameras_streaming_is_the_shown_ones() {
    let r = per_camera("preset-shown");
    r.start();
    second(&r);
    pick_effect(&r, "vhs");
    r.configure("colour_grading", json!({"temperature": 40}));
    save_preset(&r, "Retro");
    on(&r, "pixel");
    assert!(presets(&r).is_empty(), "presets are per phone");
    assert_eq!(effect(&r), "off");
    assert_eq!(grade(&r, "temperature"), 0.0);
    on(&r, "oneplus");
    pick_effect(&r, "off");
    r.configure("colour_grading", json!({}));
    apply_preset(&r, "Retro");
    assert_eq!(effect(&r), "vhs");
    assert_eq!(grade(&r, "temperature"), 40.0);
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn a_preset_applied_on_one_camera_leaves_the_others_alone() {
    let r = per_camera("preset-alone");
    r.start();
    save_preset(&r, "Plain");
    pick_effect(&r, "crt");
    save_preset(&r, "Telly");
    second(&r);
    on(&r, "pixel");
    apply_preset(&r, "Plain");
    assert_eq!(effect(&r), "off");
    assert!(!runs(&r, 1, "fun_pack"), "oneplus: nothing on");
    on(&r, "oneplus");
    assert_eq!(effect(&r), "off");
    assert!(presets(&r).is_empty());
    on(&r, "pixel");
    apply_preset(&r, "Telly");
    assert!(r.w.state.borrow_mut().save_now());
    let devices = r.w.state.borrow().file.load()["devices"].clone();
    assert_eq!(devices["pixel"]["plugin_configs"]["fun_pack"]["effect"], "crt");
    assert_eq!(devices["oneplus"]["plugin_configs"]["fun_pack"]["effect"], "off");
    r.w.stop_all_streams();
    r.pump();
}

/// Does what comes in from outside the window, like `--action`: a camera to pick, or an action's request.
struct Remote(std::sync::mpsc::Sender<String>);

impl Plugin for Remote {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "remote".into(), title: "remote".into(), ..Default::default() }
    }
    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        let Event::Posted { token, data, .. } = event else { return };
        let said = match token.as_str() {
            "pick" => host.pick_source(data.as_str()).to_string(),
            "switch" => {
                host.switch_device(Some("pixel"), data.as_str());
                "switched".into()
            }
            _ => telescope_system::remote::handle_remote(host, data)["text"].as_str().unwrap().into(),
        };
        self.0.send(said).unwrap();
    }
}

#[test]
fn an_action_right_behind_a_pick_goes_to_the_camera_picked() {
    let (tell, told) = std::sync::mpsc::channel();
    let r = with("action-behind-pick", vec![Box::new(FunPackPlugin::new()), Box::new(ColourGradingPlugin::new()), Box::new(PresetsPlugin::new()), Box::new(Remote(tell))]);
    r.start();
    pick_effect(&r, "vhs");
    save_preset(&r, "Retro");
    pick_effect(&r, "off");
    second(&r);
    save_preset(&r, "Plain");
    let posts = r.w.state.borrow().posts.clone();
    posts.push("remote", "pick", json!("pixel"));
    posts.push("remote", "action", json!({"action": "presets.apply", "params": {"name": "Retro"}}));
    r.w.process();
    assert_eq!(told.try_iter().collect::<Vec<_>>(), ["true", "Preset: Retro"]);
    assert_eq!(effect(&r), "vhs");
    on(&r, "oneplus");
    assert_eq!(effect(&r), "off");
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn a_stop_right_behind_a_pick_stops_the_camera_picked() {
    let (tell, told) = std::sync::mpsc::channel();
    let r = with("stop-behind-pick", vec![Box::new(Remote(tell))]);
    r.start();
    let posts = r.w.state.borrow().posts.clone();
    posts.push("remote", "switch", json!("oneplus"));
    posts.push("remote", "action", json!({"action": "streaming.start_stop", "params": {"mode": "stop"}}));
    r.w.process();
    r.pump();
    assert_eq!(told.try_iter().collect::<Vec<_>>(), ["switched", "Streaming: stopped"]);
    assert!(!r.w.is_streaming(), "{:?}", r.streaming());
    assert_eq!(r.w.state.borrow().selected.as_deref(), Some("oneplus"));
}

#[test]
fn a_camera_of_the_layout_picked_while_the_others_start_takes_no_ones_place() {
    let (tell, told) = std::sync::mpsc::channel();
    let r = with("pick-while-starting", vec![Box::new(Remote(tell))]);
    {
        let state = r.w.state.borrow();
        let mut grid = state.grid.borrow_mut();
        grid.show(None, Some("pixel"));
        grid.keep_in_picture("oneplus");
        grid.set_joined(true, true);
    }
    let posts = r.w.state.borrow().posts.clone();
    r.w.toggle_stream();
    posts.push("remote", "pick", json!("oneplus"));
    r.w.process();
    assert_eq!(told.try_iter().collect::<Vec<_>>(), ["true"]);
    r.until("both stream", |r| r.streaming().len() == 2);
    r.pump();
    assert_eq!(r.w.state.borrow().grid.borrow().at(0).map(|c| c.source.clone()).as_deref(), Some("pixel"));
    assert_eq!(r.shown().as_deref(), Some("oneplus"));
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn a_preset_from_before_per_camera_effects_applies_to_the_shown_camera() {
    let r = per_camera("preset-old");
    r.w.state.borrow().file.save(&mut json!({
        "plugin_configs": {"fun_pack": {"effect": "vhs"}},
        "selected_device": "pixel",
        "devices": {"pixel": {"plugin_configs": {"presets": {"presets": [{"name": "Old", "fun_pack": {"effect": "ascii"}, "colour_grading": {"tint": 30}}]}}}},
    }));
    r.w.state.borrow_mut().apply_saved_config();
    r.w.process();
    assert_eq!(effect(&r), "vhs");
    assert_eq!(presets(&r), ["Old"]);
    r.start();
    second(&r);
    assert_eq!(effect(&r), "off", "a phone with nothing saved starts plain");
    on(&r, "pixel");
    apply_preset(&r, "Old");
    assert_eq!(effect(&r), "ascii");
    assert_eq!(grade(&r, "tint"), 30.0);
    on(&r, "oneplus");
    assert_eq!(effect(&r), "off");
    assert_eq!(grade(&r, "tint"), 0.0);
    r.w.stop_all_streams();
    r.pump();
}

fn stays_on_its_camera(name: &str, plugin: Box<dyn Plugin>, id: &str, on_it: Value) {
    let r = with(name, vec![plugin]);
    let off = config(&r, id);
    let mut set = off.clone();
    set.as_object_mut().unwrap().extend(on_it.as_object().unwrap().clone());
    r.start();
    r.configure(id, set.clone());
    second(&r);
    assert_eq!(config(&r, id), off);
    on(&r, "pixel");
    assert_eq!(config(&r, id), set);
    r.configure(id, off); // Auto framing's timer would outlive the window
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn turning_a_camera_effect_on_leaves_the_other_cameras_alone() {
    stays_on_its_camera("own-background", Box::new(BackgroundPlugin::new()), "background", json!({"mode": "blur"}));
    stays_on_its_camera("own-chroma", Box::new(telescope_effects::chroma_key::ChromaKeyPlugin::new()), "chroma_key", json!({"on": true}));
    stays_on_its_camera("own-framing", Box::new(telescope_effects::framing::FramingPlugin::new()), "framing", json!({"on": true}));
    stays_on_its_camera("own-face", Box::new(telescope_effects::face_exposure::FaceExposurePlugin::new()), "face_exposure", json!({"on": true}));
    stays_on_its_camera("own-tag", Box::new(telescope_effects::name_tag::NameTagPlugin::new()), "name_tag", json!({"on": true, "name": "Luna"}));
}

// ── Coming back to a stream ──

fn camera_state(camera: Value, more: Value) -> Value {
    let mut lens = json!({
        "id": "0", "logicalId": null, "label": "Back", "current": true, "hasOis": true, "isoMin": 50, "isoMax": 3200,
        "shutterMinNs": 100_000, "shutterMaxNs": 1_000_000_000i64, "supportsManualSensor": true, "supportsManualWB": true,
        "supportsManualFocus": false, "minFocusDistance": 0.0, "aeCompMin": -8, "aeCompMax": 8, "aeCompStep": 0.167,
        "supportsFlash": true, "hwLevel": "FULL",
    });
    lens.as_object_mut().unwrap().extend(camera.as_object().unwrap().clone());
    let mut state = json!({"cameras": [lens], "codecs": ["mjpeg", "h264"]});
    state.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    state_with(state)
}

fn with_camera(name: &str) -> Rig {
    let r = Rig::with(name, |link, heard| {
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(rig::Picker(link.clone())), Box::new(CameraControl::new())]
    });
    r.emit(telescope_core::event::Event::PhonesChanged { count: 2 });
    r.pump();
    r
}

fn sent(r: &Rig, id: &str) -> Vec<Value> {
    r.link.control(id).sent.lock().unwrap().clone()
}

fn forget_sent(r: &Rig, id: &str) {
    r.link.control(id).sent.lock().unwrap().clear();
}

fn exposed(name: &str) -> Rig {
    let r = with_camera(name);
    r.start();
    r.phone_says("pixel", camera_state(json!({"isoMax": 6400}), json!({"auto": false, "iso": 6400, "shutter_ns": 10_000_000})));
    r.pump();
    second(&r);
    r.phone_says("oneplus", camera_state(json!({"isoMax": 800}), json!({}))); // a lens that stops at ISO 800
    r.pump();
    r
}

#[test]
fn coming_back_to_a_stream_keeps_its_exposure_and_sends_nothing() {
    let r = exposed("back-exposure");
    forget_sent(&r, "pixel");
    on(&r, "pixel");
    assert!(config(&r, "camera_control")["iso"].as_f64().unwrap() < 6390.0, "the 6400 is the phone's, not saved");
    assert_eq!(sent(&r, "pixel"), [] as [Value; 0], "the phone still has them");
    ui(&r, "camera_control", "card", "iso-picked", vec![json!(3)]);
    let picked = config(&r, "camera_control")["iso"].as_f64().unwrap();
    assert!(picked > 50.0 && picked < 6390.0, "the person's own pick is what gets saved: {picked}");
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn coming_back_to_a_stream_that_changed_route_meanwhile_keeps_its_exposure() {
    let r = exposed("back-route");
    // recovery has begun before the move opens, so the move can't land first and be taken for a late one
    r.worker(0).says("reconnecting", "Connection lost");
    r.pump();
    r.source("pixel").kind.as_phone().unwrap().move_to(r.session_id("pixel"), telescope_core::source::RouteSpec::Network { address: "192.168.1.20".into() });
    r.until("it moved", |r| r.source("pixel").session().unwrap().url.contains("192.168.1.20"));
    forget_sent(&r, "pixel");
    on(&r, "pixel");
    assert!(config(&r, "camera_control")["iso"].as_f64().unwrap() < 6390.0, "the 6400 is the phone's, not saved");
    assert_eq!(sent(&r, "pixel"), [] as [Value; 0]);
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn coming_back_to_a_stream_keeps_its_focus_point() {
    let r = with_camera("back-focus");
    r.start();
    r.phone_says("pixel", camera_state(json!({"supportsFocusPoint": true}), json!({})));
    r.pump();
    r.emit(telescope_core::event::Event::FocusPoint { x: 0.25, y: 0.75 });
    r.pump();
    second(&r);
    let focus = |r: &Rig| r.heard().into_iter().rfind(|l| l.starts_with("panel focus mode "));
    assert_eq!(focus(&r).as_deref(), Some("panel focus mode auto"), "oneplus's panel");
    forget_sent(&r, "pixel");
    on(&r, "pixel");
    assert_eq!(focus(&r).as_deref(), Some("panel focus mode point"));
    let picked = r.w.ui.definition().properties().map(|p| p.0).find(|n| n.ends_with("-focus-mode")).expect("the camera card");
    assert_eq!(r.w.ui.get_property(&picked), Ok(slint_interpreter::Value::Number(1.0)), "the Point choice is selected");
    assert_eq!(sent(&r, "pixel"), [] as [Value; 0]);
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn coming_back_to_a_zoomed_phone_doesnt_crop_its_crop_again() {
    let r = with("back-zoom", vec![Box::new(telescope_effects::transforms::TransformsPlugin::new())]);
    r.start();
    r.phone_says("pixel", camera_state(json!({"zoomRatioMax": 10.0, "cropZoomMax": 4.0, "freeformCrop": true}), json!({})));
    r.pump();
    ui(&r, "transforms", "card", "zoom-moved", vec![json!(2.0)]);
    let crop = |r: &Rig| {
        let st = r.w.state.borrow();
        let shown = st.vc.shown(&st.view);
        (shown.zoom, shown.pan_x, shown.pan_y)
    };
    assert_eq!(crop(&r), (1.0, 0.0, 0.0), "the phone crops it all");
    second(&r);
    forget_sent(&r, "pixel");
    on(&r, "pixel");
    assert_eq!(crop(&r), (1.0, 0.0, 0.0));
    assert_eq!(sent(&r, "pixel"), [] as [Value; 0]);
    r.w.stop_all_streams();
    r.pump();
}

// LogSliderRow and LensPanel on the real Camera card in the real window, with the real mouse.

fn shown(name: &str) -> Rig {
    let r = with_camera(name);
    r.w.ui.window().set_size(slint::LogicalSize::new(1400.0, 1400.0));
    r.w.ui.show().unwrap();
    r
}

fn found(r: &Rig, label: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(&r.w.ui, label).next()
}

fn click_at(r: &Rig, position: LogicalPosition) {
    let window = r.w.ui.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    r.w.process();
    r.pump();
}

fn click_on(r: &Rig, e: &ElementHandle) {
    let (p, s) = (e.absolute_position(), e.size());
    click_at(r, LogicalPosition::new(p.x + s.width / 2.0, p.y + s.height / 2.0));
}

/// The named slider, and a click at its right-hand end.
fn slider(r: &Rig, label: &str) -> ElementHandle {
    ElementHandle::find_by_accessible_label(&r.w.ui, label).find(|e| e.accessible_value_maximum().is_some()).unwrap_or_else(|| panic!("no {label} slider"))
}

/// A dial turns a stop at a time: as many turns as it has stops, which is more than any lens has.
fn to_the_top(r: &Rig, label: &str) {
    for _ in 0..60 {
        slider(r, label).invoke_accessible_increment_action();
    }
    r.w.process();
    r.pump();
}

fn iso_sent(r: &Rig) -> Vec<i64> {
    sent(r, "pixel").iter().filter(|m| m["action"] == "iso" || m["action"] == "exposure").filter_map(|m| m["value"].as_i64().or(m["iso"].as_i64())).collect()
}

fn manual(name: &str, min: i64, max: i64) -> Rig {
    let r = shown(name);
    r.start();
    r.phone_says("pixel", camera_state(json!({"isoMin": min, "isoMax": max}), json!({"auto": false, "iso": 100})));
    r.pump();
    r
}

#[test]
fn integer_log_slider_syncs_slider_spin_and_signal() {
    let r = manual("log-sync", 10, 1000);
    assert_eq!(slider(&r, "ISO").accessible_value().as_deref(), Some("100"), "a screen reader hears the stop the dial is on");
    forget_sent(&r, "pixel");
    to_the_top(&r, "ISO");
    assert_eq!(slider(&r, "ISO").accessible_value().as_deref(), Some("1000"));
    assert_eq!(iso_sent(&r).last(), Some(&1000), "the stop's value, the lens's top and no further");
    assert!(iso_sent(&r).windows(2).all(|w| w[0] < w[1]), "one stop at a time, each sent: {:?}", iso_sent(&r));
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn log_slider_range_and_enabled_state() {
    let r = manual("log-range", 10, 1000);
    r.phone_says("pixel", camera_state(json!({"isoMin": 20, "isoMax": 2000}), json!({"auto": false, "iso": 100})));
    r.pump();
    forget_sent(&r, "pixel");
    to_the_top(&r, "ISO");
    assert_eq!(iso_sent(&r).last(), Some(&2000), "the dial's top is the lens's top");
    // The lens can't do manual exposure: the Manual segment is off, and the dial stays where it is, dim
    r.phone_says("pixel", camera_state(json!({"supportsManualSensor": false}), json!({})));
    r.pump();
    forget_sent(&r, "pixel");
    to_the_top(&r, "ISO");
    assert_eq!(iso_sent(&r), [] as [i64; 0], "the dial is off");
    r.phone_says("pixel", camera_state(json!({"isoMin": 20, "isoMax": 2000}), json!({"auto": false, "iso": 100})));
    r.pump();
    // With no phone the card's controls are off, slider and all
    r.w.stop_all_streams();
    r.pump();
    r.emit(telescope_core::event::Event::PhonesChanged { count: 0 });
    r.pump();
    forget_sent(&r, "pixel");
    let before = slider(&r, "ISO").accessible_value();
    to_the_top(&r, "ISO");
    assert_eq!(slider(&r, "ISO").accessible_value(), before, "a disabled dial doesn't move");
    assert_eq!(iso_sent(&r), [] as [i64; 0]);
}

fn tiles(lenses: Value) -> Value {
    let mut state = camera_state(json!({}), json!({}));
    state["cameras"] = lenses;
    state
}

fn lens(id: &str, label: &str, current: bool) -> Value {
    camera_state(json!({"id": id, "label": label, "current": current}), json!({}))["cameras"][0].clone()
}

fn card_prop(r: &Rig, name: &str) -> slint_interpreter::Value {
    let id = r.w.ui.definition().properties().map(|p| p.0).find(|n| n.ends_with("-lens-placeholder")).expect("the camera card");
    r.w.ui.get_property(&format!("{}{name}", id.trim_end_matches("lens-placeholder"))).unwrap()
}

#[test]
fn empty_lenses_show_a_placeholder() {
    let r = shown("lens-empty");
    r.start();
    r.phone_says("pixel", tiles(json!([])));
    r.pump();
    assert_eq!(card_prop(&r, "lens-placeholder"), slint_interpreter::Value::String("No cameras available".into()), "it's what the dim tiles say");
    assert!(ElementHandle::find_by_accessible_label(&r.w.ui, "Back").next().is_none(), "with no tiles");
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn lens_panel_load_select_placeholder_and_clear() {
    let r = shown("lens-panel");
    assert_eq!(card_prop(&r, "lens-placeholder"), slint_interpreter::Value::String("Start streaming to load lenses".into()));
    r.start();
    r.phone_says("pixel", tiles(json!([lens("wide", "Wide", false), lens("tele", "Tele", true)])));
    r.pump();
    // The row changes with motion, then the control takes it over
    for _ in 0..4 {
        // Animations start when the window is next drawn
        telescope_shell::offscreen::draw(r.w.ui.window(), 1300.0, 900.0, 1.0);
        telescope_shell::offscreen::skip(std::time::Duration::from_millis(200));
        r.pump();
    }
    assert!(found(&r, "Loading lenses...").is_none(), "tiles in its place");
    let tile = |name: &str| ElementHandle::find_by_accessible_label(&r.w.ui, &format!("Lens: {name}")).find(|e| e.accessible_checked().is_some()).unwrap_or_else(|| panic!("no {name} tile"));
    assert_eq!((tile("Wide").accessible_checked(), tile("Tele").accessible_checked()), (Some(false), Some(true)));
    forget_sent(&r, "pixel");
    click_on(&r, &tile("Wide"));
    assert_eq!(sent(&r, "pixel").iter().filter(|m| m["action"] == "camera").map(|m| m["id"].clone()).collect::<Vec<_>>(), [json!("wide")], "the lens the tile was for");
    assert_eq!((tile("Wide").accessible_checked(), tile("Tele").accessible_checked()), (Some(true), Some(false)));
    assert_eq!(card_prop(&r, "current-lens"), slint_interpreter::Value::Number(0.0));
    r.w.stop_all_streams();
    r.pump();
    for _ in 0..12 {
        // Animations start when the window is next drawn
        telescope_shell::offscreen::draw(r.w.ui.window(), 1300.0, 900.0, 1.0);
        telescope_shell::offscreen::skip(std::time::Duration::from_millis(200));
        r.pump();
    }
    assert_eq!(card_prop(&r, "lens-placeholder"), slint_interpreter::Value::String("Start streaming to load lenses".into()), "cleared");
    assert!(ElementHandle::find_by_accessible_label(&r.w.ui, "Wide").next().is_none());
}

fn two_lenses(current: usize, lens_rev: u64, origin: &str) -> Value {
    let lens = |i: usize, id: &str| camera_state(json!({"id": id, "label": id, "current": current == i}), json!({}))["cameras"][0].clone();
    let mut state = camera_state(json!({}), json!({"revs": {"lens": lens_rev}, "origin": {"lens": origin}}));
    state["cameras"] = json!([lens(0, "0"), lens(1, "2")]);
    state
}

#[test]
fn a_phone_zoom_crossing_an_auto_lens_stop_keeps_the_framing_without_echoing_the_switch() {
    let r = with_camera("phone-auto-zoom");
    r.w.state.borrow_mut().register(Box::new(telescope_effects::transforms::TransformsPlugin::new())).unwrap();
    let state = |rev: u64, origin: &str, mut fields: Value| {
        fields["revs"] = json!({"zoom": rev});
        fields["origin"] = json!({"zoom": origin});
        camera_state(
            json!({"lensKind": "auto", "zoomRatioMax": 10.0, "lensZooms": [3.0], "cropTags": true, "freeformCrop": true, "cropZoomMax": 4.0}),
            fields,
        )
    };
    r.start();
    r.phone_says("pixel", state(0, "computer", json!({})));
    r.pump();
    forget_sent(&r, "pixel");
    let poll = |state| {
        r.answers("pixel", telescope_shell::sources::Run::Stream(r.session_id("pixel")), telescope_shell::sources::Answer::Polled(state));
        r.pump();
        let s = r.w.state.borrow();
        (s.view.zoom, s.vc.shown(&s.view).zoom)
    };
    // Android omits every field at its default, including both centre coordinates.
    assert_eq!(poll(state(1, "phone", json!({"zoom_crop": 2.5}))), (2.5, 1.0));
    assert_eq!(poll(state(2, "phone", json!({"zoom_ratio": 3.0}))), (3.0, 1.0));
    assert_eq!(poll(state(3, "phone", json!({"zoom_ratio": 3.0, "preview_crop": 1.5}))), (4.5, 1.5));
    assert_eq!(poll(state(4, "phone", json!({"zoom_ratio": 3.0, "preview_crop": 2.0}))), (6.0, 2.0));
    assert_eq!(poll(state(5, "phone", json!({}))), (1.0, 1.0));
    assert!(sent(&r, "pixel").is_empty());

    // A dial that sends continuous ratios needs the lens choice just once in each direction.
    assert_eq!(poll(state(6, "phone", json!({"zoom_ratio": 4.5}))), (4.5, 1.5));
    assert_eq!(poll(state(7, "computer", json!({"zoom_ratio": 3.0, "preview_crop": 1.5}))), (4.5, 1.5));
    assert_eq!(poll(state(8, "phone", json!({"zoom_ratio": 4.75}))), (4.75, 1.0));
    assert_eq!(poll(state(9, "phone", json!({"zoom_ratio": 5.0}))), (5.0, 1.0));
    assert_eq!(poll(state(10, "phone", json!({"zoom_ratio": 2.5}))), (2.5, 1.0));
    assert_eq!(sent(&r, "pixel"), [
        json!({"action": "zoom", "ratio": 3.0, "crop": 1.0, "x": 0.5, "y": 0.5, "preview_crop": 1.5, "preview_x": 0.5, "preview_y": 0.5}),
        json!({"action": "zoom", "ratio": 1.0, "crop": 2.5, "x": 0.5, "y": 0.5, "preview_crop": 1.0, "preview_x": 0.5, "preview_y": 0.5}),
    ]);
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn a_phone_change_from_before_a_lens_was_picked_here_doesnt_take_the_pick_back() {
    let r = with_camera("phone-lens-late");
    r.w.state.borrow_mut().register(Box::new(telescope_effects::transforms::TransformsPlugin::new())).unwrap();
    r.start();
    // The phone echoes the last lens or zoom command it took in
    let echoing = |mut state: Value, applied: u64| {
        state["applied_seq"] = json!(applied);
        // the test rig's client has an empty session
        state["applied_session"] = json!("");
        state
    };
    r.phone_says("pixel", echoing(two_lenses(0, 0, "computer"), 0));
    r.pump();
    ui(&r, "camera_control", "card", "lens-picked", vec![json!(1)]);
    let poll = |state| {
        r.answers("pixel", telescope_shell::sources::Run::Stream(r.session_id("pixel")), telescope_shell::sources::Answer::Polled(state));
        r.pump();
    };
    // Pinched on the first lens, and read before the phone got the pick
    let mut late = echoing(two_lenses(0, 1, "phone"), 0);
    late["revs"]["zoom"] = json!(1);
    late["origin"]["zoom"] = json!("phone");
    late["zoom_crop"] = json!(2.5);
    r.forget_heard();
    poll(late);
    // A whole state from before the pick, too
    r.phone_says("pixel", echoing(two_lenses(0, 0, "computer"), 0));
    r.pump();
    assert!(!r.did_hear("panel camera switched 0"), "{:?}", r.heard());
    assert_eq!(r.w.state.borrow().view.zoom, 1.0);
    assert_eq!(card_prop(&r, "current-lens"), slint_interpreter::Value::Number(1.0));
    // The phone has the pick, and a switch made on it afterwards is heard
    let applied = r.link.control("pixel").order.lock().unwrap().0;
    poll(echoing(two_lenses(1, 2, "computer"), applied));
    poll(echoing(two_lenses(0, 3, "phone"), applied));
    assert!(r.did_hear("panel camera switched 0"), "{:?}", r.heard());
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn a_lens_switched_on_the_phone_is_a_camera_switch_here_and_nothing_is_sent_back() {
    let r = with_camera("phone-lens");
    r.start();
    r.phone_says("pixel", two_lenses(0, 0, "computer"));
    r.pump();
    forget_sent(&r, "pixel");
    r.forget_heard();
    r.answers("pixel", telescope_shell::sources::Run::Stream(r.session_id("pixel")), telescope_shell::sources::Answer::Polled(two_lenses(1, 1, "phone")));
    r.pump();
    assert!(r.did_hear("panel camera switched 2"), "{:?}", r.heard());
    assert!(r.did_hear("panel polled pixel true"));
    assert_eq!(sent(&r, "pixel"), [] as [Value; 0], "the phone made the switch");
    r.w.stop_all_streams();
    r.pump();
}

/// The person fills the left half, once vision has found them.
struct Watched(bool);

impl FrameContext for Watched {
    fn source_id(&self) -> &str {
        "pixel"
    }
    fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        let w = frame.width as usize;
        self.0.then(|| Arc::new((0..w * frame.height as usize).map(|i| if i % w < w / 2 { 255 } else { 0 }).collect()))
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// Cut out on and off again for the camera behind the panels, whose steps run here.
fn cut_out_behind_the_panels(name: &str, place: Place) {
    let r = with(name, vec![Box::new(BackgroundPlugin::new()), Box::new(CompositePlugin::new())]);
    // The vision service's mask is the High quality cutout's: the normal one looks for the person in the picture itself
    r.configure("background", json!({"high_quality": true}));
    r.start();
    second(&r);
    assert_eq!(r.shown().as_deref(), Some("oneplus"));
    let grey = |luma: u8| {
        let mut data = vec![luma; 320 * 180];
        data.extend(std::iter::repeat_n(128, 320 * 90));
        let mut frame = Frame::new(320, 180, PixelFormat::I420, data);
        frame.time_ns = telescope_core::time::monotonic_ns();
        frame
    };
    let tiles = vec![Tile { cut_out: true, ..Tile::boxed("pixel", "Pixel", 0.0, 0.0, 1.0, 0.8) }, Tile::boxed("oneplus", "OnePlus", 0.4, 0.85, 0.1, 0.1)];
    r.configure("composite", json!({"on": false, "layout": layout_dict(&Layout { background: "#000000".into(), ..Layout::of(tiles) })}));
    let behind = r.worker(0);
    let handed = behind.steps.lock().unwrap().len();
    let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(place)));
    pipeline.set_steps(std::mem::take(&mut *behind.staged.lock().unwrap()));
    let mut out = |found: bool, other: bool| {
        if other {
            r.worker(1).slot().publish(grey(90));
        }
        let picture = pipeline.process(grey(200), &Watched(found));
        let (w, h) = (picture.width as usize, picture.height as usize);
        // the person, then the room beside them
        (picture.data[h / 3 * w + w / 4], picture.data[h / 3 * w + w * 3 / 4])
    };
    let one_picture = |on: bool| ui(&r, "composite", "editor", if on { "put-on" } else { "take-off" }, vec![]);
    assert_eq!(out(true, false), (200, 200), "Background is off and nothing asks for a cut-out");
    one_picture(true);
    // Before the other camera has sent anything, and with both
    for other in [false, true] {
        assert_eq!(out(false, other), (16, 16), "nobody found yet: empty, not the room");
        let (person, room) = out(true, other);
        assert!(person > 180 && room == 16, "{person} {room}");
    }
    one_picture(false);
    assert_eq!(out(true, true), (200, 200), "and no blur stays on it");
    assert_eq!(behind.steps.lock().unwrap().len(), handed, "all with the steps it had");
    r.w.stop_all_streams();
    r.pump();
}

/// The app's own drawn portrait, with which of its pixels are the person's (255) and the room's (0).
fn drawn_person() -> (Frame, Vec<u8>) {
    let (w, h) = (1920, 1080);
    let (scene, mask) = telescope_effects::peek::sample_scene(w, h);
    let mut data = vec![0; PixelFormat::I420.size(w as u32, h as u32)];
    telescope_core::image::rgb_to_420(&scene.data, w, h, &mut data, false);
    (Frame::new(w as u32, h as u32, PixelFormat::I420, data), mask.data.to_vec())
}

/// A picture `w` wide moved `by` pixels to the side, with its first column in what that leaves open.
fn moved(plane: &[u8], w: usize, by: usize) -> Vec<u8> {
    let mut out = plane.to_vec();
    for (to, from) in out.chunks_exact_mut(w).zip(plane.chunks_exact(w)) {
        to[..by].fill(from[0]);
        to[by..].copy_from_slice(&from[..w - by]);
    }
    out
}

/// The normal cutout, which looks for the person itself: they are there and their room isn't, from the first frame on.
fn normal_cut_out_behind_the_panels(name: &str, place: Place) {
    let r = with(name, vec![Box::new(BackgroundPlugin::new()), Box::new(CompositePlugin::new())]);
    r.start();
    second(&r);
    let tiles = vec![Tile { cut_out: true, ..Tile::boxed("pixel", "Pixel", 0.0, 0.0, 1.0, 1.0) }, Tile::boxed("oneplus", "OnePlus", 0.9, 0.9, 0.1, 0.1)];
    r.configure("composite", json!({"on": false, "layout": layout_dict(&Layout { background: "#000000".into(), ..Layout::of(tiles) })}));
    ui(&r, "composite", "editor", "put-on", vec![]);
    let mut pipeline = Pipeline::with_balance(Arc::new(Balance::pinned_to(place)));
    pipeline.set_steps(std::mem::take(&mut *r.worker(0).staged.lock().unwrap()));
    let (drawn, person_in) = drawn_person();
    let (w, h) = (drawn.width as usize, drawn.height as usize);
    for number in 0..6 {
        let (by, (luma, chroma)) = (number * 48, drawn.data.split_at(w * h));
        let mut frame = Frame::new(drawn.width, drawn.height, PixelFormat::I420, [moved(luma, w, by), moved(chroma, w / 2, by / 2)].concat());
        frame.time_ns = telescope_core::time::monotonic_ns();
        let mask = moved(&person_in, w, by);
        r.worker(1).slot().publish(frame.clone());
        let picture = pipeline.process(frame.clone(), &Watched(false));
        assert_eq!((picture.width as usize, picture.height as usize), (w, h));
        // A grid of points, each EDGE pixels away from the outline, and clear of the small tile in the corner
        const GRID: usize = 16;
        const EDGE: usize = 32;
        let all = |x: usize, y: usize, of: u8| (y - EDGE..=y + EDGE).step_by(GRID).all(|y| (x - EDGE..=x + EDGE).step_by(GRID).all(|x| mask[y * w + x] == of));
        let (mut person, mut lost, mut room, mut shown) = (0, 0, 0, 0);
        for (x, y) in (EDGE..h * 17 / 20).step_by(GRID).flat_map(|y| (EDGE..w - EDGE).step_by(GRID).map(move |x| (x, y))) {
            let (now, before) = (picture.data[y * w + x], frame.data[y * w + x]);
            if all(x, y, 255) {
                person += 1;
                lost += usize::from(now.abs_diff(before) > 3);
            } else if all(x, y, 0) {
                room += 1;
                shown += usize::from(now != 16);
            }
        }
        assert!(person > 500 && room > 500, "{person} {room}");
        assert_eq!((lost, shown), (0, 0), "frame {number}: {lost} of {person} of the person gone, {shown} of {room} of the room there");
    }
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn cut_out_works_for_a_camera_behind_the_panels_and_never_shows_its_room() {
    cut_out_behind_the_panels("cut-out-behind", Place::Cpu);
    normal_cut_out_behind_the_panels("normal-cut-out-behind", Place::Cpu);
}

#[test]
fn cut_out_works_on_the_card_for_a_camera_behind_the_panels_and_never_shows_its_room() {
    let card = telescope_media::gpu::Gpu::shared().is_some();
    let before = telescope_media::transfers::totals().up;
    cut_out_behind_the_panels("cut-out-behind-card", Place::Card);
    normal_cut_out_behind_the_panels("normal-cut-out-behind-card", Place::Card);
    assert_eq!(telescope_media::transfers::totals().up > before, card, "the blur ran on the card where there is one");
}
