//! Picking lens tiles on the computer, through the Camera card, the Transforms card and the window's view: what the slider shows,
//! what's saved and what the phone is told to crop.

use serde_json::{json, Value};
use telescope_core::config::ConfigFile;
use telescope_core::event::Event;
use telescope_core::plugin::StreamInfo;
use telescope_core::testing::scratch_dir;
use telescope_core::ui::UiEvent;
use telescope_effects::transforms::TransformsPlugin;
use telescope_shell::plugins::camera_control::CameraControl;
use telescope_shell::plugins::presets::PresetsPlugin;
use telescope_shell::shell::{Effect, State};
use telescope_shell::stream_flow::Hook;

/// A phone with separate 13, 26 and 51mm cameras, on `current`, as it lists them.
fn phone(current: &str) -> Value {
    let lens = |id: &str, mm: i64| json!({"id": id, "current": id == current, "facing": "back", "focalMm": mm, "label": format!("Back ~{mm}mm"),
        "zoomRatioMax": 8.0, "cropZoomMax": 4.0, "freeformCrop": true});
    json!({"cameras": [lens("0", 26), lens("2", 13), lens("4", 51)]})
}

/// A phone whose 26mm camera is the multi-lens one (Auto), with a 51mm it doesn't reach by itself.
fn logical(current: &str) -> Value {
    let lens = |id: &str, mm: i64, kind: &str, ratio: f64| json!({"id": id, "current": id == current, "facing": "back", "focalMm": mm, "lensKind": kind,
        "logicalId": (id != "0").then_some("0"), "label": format!("Back ~{mm}mm"), "zoomRatioMax": ratio, "cropZoomMax": 4.0, "freeformCrop": true});
    json!({"cameras": [lens("0", 26, "auto", 1.5), lens("4", 51, "physical", 8.0)]})
}

/// The three back cameras and a fixed front one, on `current`.
fn with_front(current: &str) -> Value {
    let mut state = phone(current);
    state["cameras"].as_array_mut().unwrap().push(json!({"id": "9", "current": current == "9", "facing": "front", "focalMm": 22, "label": "Front",
        "zoomRatioMax": 1.0, "cropZoomMax": 4.0, "freeformCrop": true}));
    state
}

/// The lens is flipped on the phone itself, unzoomed, the way a poll takes it in.
fn flip_on_phone(s: &mut State, state: Value) {
    let said = s.vc.phone_lens_zoomed(&mut s.view, &state, 0.0);
    s.apply_said(said);
    let camera = state["cameras"].as_array().unwrap().iter().find(|c| c["current"] == true).unwrap().clone();
    s.vc.note_phone_lens(camera["id"].as_str().unwrap());
    s.bus.emit(Event::PhoneStateUpdated { state: state.clone() });
    s.bus.emit(Event::CameraSwitched { camera });
    s.deliver_events();
}

fn max_zoom(s: &mut State, max_zoom: i32) {
    s.bus.emit(Event::MaxZoomChanged { max_zoom });
    s.deliver_events();
}

const NAMES: [&str; 4] = ["view", "camera_control", "transforms", "presets"];

fn streaming(state: Value) -> State {
    let file = ConfigFile::at(scratch_dir("lens-pick").join("telescope_config.json"));
    let mut config = json!({"selected_device": "phone"});
    file.save(&mut config);
    let mut s = State::new(ConfigFile::at(file.path()));
    s.register(Box::new(CameraControl::new())).unwrap();
    s.register(Box::new(TransformsPlugin::new())).unwrap();
    s.register(Box::new(PresetsPlugin::new())).unwrap();
    s.apply_saved_config();
    s.deliver_events();
    start(&mut s, state);
    s.bus.emit(Event::PhonesChanged { count: 1 });
    s.deliver_events();
    s
}

fn start(s: &mut State, state: Value) {
    s.call_hook(&NAMES.map(String::from), &Hook::StreamStart(StreamInfo { source_id: "phone".into(), url: "url".into(), session: 1 }));
    let said = s.vc.phone_state(&s.view, &state, 0.0);
    s.apply_said(said);
    s.each(|p, host| p.on_phone_state(host, &state));
    s.deliver_events();
}

fn stop(s: &mut State) {
    s.call_hook(&NAMES.map(String::from), &Hook::StreamStop);
    s.deliver_events();
}

fn ui(s: &mut State, plugin: &str, callback: &str, args: Vec<Value>) {
    s.ui_event(plugin, UiEvent { ui: "card".into(), callback: callback.into(), args });
}

fn pick(s: &mut State, tile: usize) {
    ui(s, "camera_control", "lens-picked", vec![json!(tile)]);
}

fn zoom_to(s: &mut State, zoom: f64) {
    ui(s, "transforms", "zoom-moved", vec![json!(zoom)]);
}

fn save(s: &mut State, name: &str) {
    s.ui_event("presets", UiEvent { ui: "header".into(), callback: "save-clicked".into(), args: vec![] });
    s.ui_event("presets", UiEvent { ui: "header".into(), callback: "name-accepted".into(), args: vec![json!(name)] });
}

fn apply(s: &mut State, name: &str) {
    s.ui_event("presets", UiEvent { ui: "header".into(), callback: "apply".into(), args: vec![json!(name)] });
}

/// The newest value the Transforms card was given.
fn shown(s: &State, key: &str) -> Value {
    s.effects.iter().rev().find_map(|e| match e {
        Effect::Props { plugin, props, .. } if plugin == "transforms" => props.get(key).cloned(),
        _ => None,
    }).unwrap_or(Value::Null)
}

/// The last zoom the phone was told.
fn sent(s: &State) -> Value {
    s.effects.iter().rev().find_map(|e| match e {
        Effect::PhoneControl { body, .. } if body["action"] == "zoom" => Some(body.clone()),
        _ => None,
    }).expect("the phone was told a zoom")
}

/// The slider, the zoom that's saved and the zoom the phone is left with.
fn framing(s: &State) -> (Value, Value, Value, Value) {
    let zoom = sent(s);
    // The slider moves in hundredths, so a crop on a 1.96x lens comes out a hair off them
    let crop = (zoom["crop"].as_f64().unwrap() * 100.0).round() / 100.0;
    (shown(s, "zoom"), s.plugin_config("transforms").unwrap()["zoom"].clone(), zoom["ratio"].clone(), json!(crop))
}

#[test]
fn a_picked_lens_starts_on_its_own_picture() {
    let mut s = streaming(phone("0"));
    ui(&mut s, "transforms", "reset-clicked", vec![]);
    // 26, 13, 51mm are the tiles 0, 1, 2
    for (tile, slider) in [(2, 1.96), (0, 1.0), (1, 0.5)] {
        pick(&mut s, tile);
        assert_eq!(framing(&s), (json!(slider), json!(1.0), json!(1.0), json!(1.0)), "tile {tile}");
    }
}

#[test]
fn a_zoom_set_on_one_lens_isnt_carried_to_the_next_one_picked() {
    let mut s = streaming(phone("0"));
    zoom_to(&mut s, 2.0);
    assert_eq!(framing(&s), (json!(2.0), json!(2.0), json!(1.0), json!(2.0)));
    pick(&mut s, 2);
    assert_eq!(framing(&s), (json!(1.96), json!(1.0), json!(1.0), json!(1.0)));
    // The lens it's on already, picked again, leaves the zoom alone
    zoom_to(&mut s, 3.0);
    pick(&mut s, 2);
    assert_eq!(shown(&s, "zoom"), json!(3.0));
}

#[test]
fn a_preset_for_a_wider_lens_doesnt_keep_the_longer_ones_framing() {
    let mut s = streaming(phone("0"));
    pick(&mut s, 2);
    pick(&mut s, 0);
    save(&mut s, "wide");
    pick(&mut s, 2);
    for _ in 0..2 {
        apply(&mut s, "wide");
        assert_eq!(framing(&s), (json!(1.0), json!(1.0), json!(1.0), json!(1.0)));
    }
}

#[test]
fn a_preset_for_a_longer_lens_comes_back_as_saved() {
    let mut s = streaming(phone("0"));
    pick(&mut s, 2);
    zoom_to(&mut s, 2.5);
    save(&mut s, "tele");
    pick(&mut s, 0);
    for _ in 0..2 {
        apply(&mut s, "tele");
        // 2.5x on the 51mm is saved as 1.2745 of its picture
        assert_eq!(framing(&s), (json!(2.5), json!(1.2745), json!(1.0), json!(1.27)));
    }
}

#[test]
fn a_preset_zoomed_far_in_isnt_cut_down_by_the_lens_it_comes_from() {
    let mut s = streaming(phone("0"));
    pick(&mut s, 0);
    zoom_to(&mut s, 6.0);
    save(&mut s, "close");
    pick(&mut s, 2);
    apply(&mut s, "close");
    assert_eq!((shown(&s, "zoom"), s.plugin_config("transforms").unwrap()["zoom"].clone()), (json!(6.0), json!(6.0)));
}

#[test]
fn a_preset_cut_by_max_zoom_leaves_nothing_behind_for_a_lens_flipped_on_the_phone() {
    let mut s = streaming(with_front("0"));
    pick(&mut s, 2);
    zoom_to(&mut s, 6.0);
    save(&mut s, "close");
    max_zoom(&mut s, 4);
    apply(&mut s, "close");
    apply(&mut s, "close");
    flip_on_phone(&mut s, with_front("9"));
    assert_eq!((shown(&s, "zoom"), s.view.zoom), (json!(1.0), 1.0));
}

#[test]
fn a_preset_for_a_longer_lens_stops_at_max_zoom() {
    let mut s = streaming(phone("0"));
    pick(&mut s, 2);
    zoom_to(&mut s, 6.0);
    save(&mut s, "close");
    pick(&mut s, 0);
    max_zoom(&mut s, 4);
    apply(&mut s, "close");
    // 4x on the 51mm is 2.04 of its picture
    assert_eq!(framing(&s), (json!(4.0), json!(2.0392), json!(1.0), json!(2.04)));
}

#[test]
fn a_lens_picked_under_a_low_max_zoom_still_starts_unzoomed() {
    let mut s = streaming(phone("0"));
    max_zoom(&mut s, 4);
    zoom_to(&mut s, 3.0);
    pick(&mut s, 2);
    assert_eq!(framing(&s), (json!(1.96), json!(1.0), json!(1.0), json!(1.0)));
}

#[test]
fn a_preset_applied_while_stopped_stops_at_max_zoom_when_its_lens_lands() {
    let mut s = streaming(phone("0"));
    pick(&mut s, 2);
    zoom_to(&mut s, 6.0);
    save(&mut s, "close");
    pick(&mut s, 0);
    stop(&mut s);
    max_zoom(&mut s, 4);
    apply(&mut s, "close");
    start(&mut s, phone("0"));
    assert_eq!((shown(&s, "zoom"), (f64::from(s.view.zoom) * 100.0).round() / 100.0), (json!(4.0), 2.04));
}

#[test]
fn presets_change_lens_from_and_to_auto_zoom() {
    let mut s = streaming(logical("0"));
    // A preset holds the lens once one has been picked
    pick(&mut s, 0);
    zoom_to(&mut s, 1.25);
    save(&mut s, "auto");
    pick(&mut s, 1);
    zoom_to(&mut s, 4.9);
    save(&mut s, "tele");
    pick(&mut s, 0);
    for (name, slider, saved, crop) in [("tele", 4.9, 2.498, 2.498), ("auto", 1.25, 1.25, 1.25), ("tele", 4.9, 2.498, 2.498)] {
        apply(&mut s, name);
        let config = s.plugin_config("transforms").unwrap();
        assert_eq!((shown(&s, "zoom"), config["zoom"].clone(), sent(&s)["crop"].clone()), (json!(slider), json!(saved), json!(crop)), "{name}");
        assert_eq!(config["zoom_auto"].as_bool().unwrap_or(false), name == "auto", "{name}");
    }
}
