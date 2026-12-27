//! Something that takes a while (a number being typed, a file dialog) is for the camera it was started on, also when the panels show another by then.
use crate::plugin_removal::every_plugin_on;
use crate::rig::Rig;
use crate::stand_ins::OneCamera;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use serde_json::{json, Value};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::ComponentHandle;
use std::sync::Arc;
use telescope_core::ui::UiEvent;
use telescope_shell::plugins::in_order;

/// Two phones that stream, with the first in the panels.
fn two(name: &str, plugins: &[&str]) -> Rig {
    let phone = |id: &str, name: &str| json!({"id": id, "name": name, "token": "t", "ips": ["10.0.0.2"], "cert_sha256": "ab".repeat(32)});
    let phones = json!({"phones": [phone("pixel", "Pixel"), phone("oneplus", "OnePlus")], "selected_phone": "pixel"});
    let r = Rig::seeded_on_bus(name, json!({"plugins": {"on": plugins}, "plugin_configs": {"connection": phones}}), |link, bus| {
        let mut all = every_plugin_on(bus, Arc::new(OneCamera), link.clone());
        all.retain(|p| plugins.contains(&p.info().name.as_str()));
        in_order(all)
    });
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 1600.0));
    r.w.ui.show().unwrap();
    r.start();
    r.add("oneplus");
    r.worker(0).says("ok", "Streaming");
    r.worker(1).says("ok", "Streaming");
    show(&r, "pixel");
    r
}

fn show(r: &Rig, id: &str) {
    r.w.with_flow(|flow, host| flow.focus_stream(host, id));
    r.until("it's shown", |r| r.shown().as_deref() == Some(id));
    settle(r);
}

fn settle(r: &Rig) {
    for _ in 0..8 {
        r.tick(50);
        telescope_shell::offscreen::redraw(r.w.ui.window());
        r.w.process();
    }
}

fn setting(r: &Rig, plugin: &str, key: &str) -> Value {
    r.w.state.borrow().plugin_config(plugin).unwrap()[key].clone()
}

fn press(r: &Rig, text: impl Into<slint::SharedString>) {
    let text = text.into();
    r.w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    r.w.ui.window().dispatch_event(WindowEvent::KeyReleased { text });
}

fn click(r: &Rig, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
    let button = PointerEventButton::Left;
    for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
        r.w.ui.window().dispatch_event(event);
        settle(r);
    }
}

fn sliders(r: &Rig) -> Vec<ElementHandle> {
    ElementQuery::from_root(&r.w.ui).match_accessible_role(AccessibleRole::Slider).find_all()
}

/// Clicks the number beside a slider and types one over it.
fn type_over(r: &Rig, slider: &ElementHandle, number: &str) {
    let (at, size) = (slider.absolute_position(), slider.size());
    click(r, at.x + size.width + 58.0, at.y + size.height / 2.0);
    number.chars().for_each(|c| press(r, c));
    settle(r);
}

#[test]
fn a_number_typed_for_one_camera_never_lands_on_the_next() {
    let r = two("late-typing", &["connection", "filters"]);
    type_over(&r, &sliders(&r)[0], "25");
    show(&r, "oneplus");
    press(&r, Key::Return);
    settle(&r);
    assert_eq!(setting(&r, "filters", "denoise"), 0);
    // With the panels staying where they are it's taken, and a click on the other camera's tile is one that takes it
    type_over(&r, &sliders(&r)[0], "30");
    press(&r, Key::Return);
    settle(&r);
    assert_eq!(setting(&r, "filters", "denoise"), 30);
    type_over(&r, &sliders(&r)[0], "40");
    let tile = ElementHandle::find_by_accessible_label(&r.w.ui, "Pixel").next().expect("its tile");
    click(&r, tile.absolute_position().x + 40.0, tile.absolute_position().y + 40.0);
    r.until("a click shows it", |r| r.shown().as_deref() == Some("pixel"));
    assert_eq!(setting(&r, "filters", "denoise"), 0);
    show(&r, "oneplus");
    assert_eq!(setting(&r, "filters", "denoise"), 40, "typed for it before the click");
}

/// One event of the pointer, with no time passing after it.
fn pointer(r: &Rig, event: WindowEvent) {
    r.w.ui.window().dispatch_event(event);
    telescope_shell::offscreen::pump();
}

#[test]
fn a_click_or_drag_on_a_slider_stays_with_its_camera() {
    let r = two("late-clicks", &["connection", "filters"]);
    let denoise = |r: &Rig| setting(r, "filters", "denoise").as_i64().unwrap();
    let button = PointerEventButton::Left;
    let along = |r: &Rig, part: f32| {
        let slider = &sliders(r)[0];
        let (at, size) = (slider.absolute_position(), slider.size());
        slint::LogicalPosition::new(at.x + size.width * part, at.y + size.height / 2.0)
    };
    // A click waits a moment for a second one, and the other camera's tile is clicked in that moment
    let position = along(&r, 0.6);
    let tile = ElementHandle::find_by_accessible_label(&r.w.ui, "OnePlus").next().expect("its tile");
    let tile = slint::LogicalPosition::new(tile.absolute_position().x + 40.0, tile.absolute_position().y + 40.0);
    for position in [position, tile] {
        pointer(&r, WindowEvent::PointerMoved { position });
        pointer(&r, WindowEvent::PointerPressed { position, button });
        pointer(&r, WindowEvent::PointerReleased { position, button });
    }
    r.until("the click shows it", |r| r.shown().as_deref() == Some("oneplus"));
    r.tick(600);
    settle(&r);
    assert_eq!(denoise(&r), 0, "the click landed on the other camera");
    show(&r, "pixel");
    let clicked = denoise(&r);
    assert!((45..75).contains(&clicked), "its own camera got {clicked}");
    // A shortcut shows the other camera while the handle is held
    let position = along(&r, clicked as f32 / 100.0);
    pointer(&r, WindowEvent::PointerMoved { position });
    pointer(&r, WindowEvent::PointerPressed { position, button });
    show(&r, "oneplus");
    let position = along(&r, 0.9);
    pointer(&r, WindowEvent::PointerMoved { position });
    pointer(&r, WindowEvent::PointerReleased { position, button });
    settle(&r);
    assert_eq!(denoise(&r), 0, "the drag went on on the other camera");
}

/// Answers the newest file dialog of a plugin, as its thread does.
fn answer(r: &Rig, plugin: &str, path: &str) {
    let mut state = r.w.state.borrow_mut();
    let request = state.asked_for_files.last().expect("a dialog").0;
    state.file_picked(plugin, request, false, (true, String::new(), json!({"path": path})));
    drop(state);
    r.w.process();
    settle(r);
}

fn ask(r: &Rig, plugin: &str, callback: &str) {
    r.w.state.borrow_mut().ui_event(plugin, UiEvent { ui: "card".into(), callback: callback.into(), args: vec![] });
    r.w.state.borrow_mut().effects.retain(|e| !matches!(e, telescope_shell::shell::Effect::PickFile { .. })); // no real dialog
}

#[test]
fn a_file_goes_to_the_camera_its_dialog_was_opened_for() {
    let r = two("late-files", &["connection", "background", "chroma_key", "colour_grading"]);
    let picture = r.dir.join("sea.png").display().to_string();
    let lut = r.dir.join("warm.cube").display().to_string();
    for (plugin, callback, path, key) in [("background", "picture-clicked", &picture, "picture"), ("chroma_key", "picture-clicked", &picture, "picture"), ("colour_grading", "load-clicked", &lut, "lut")] {
        let before = setting(&r, plugin, key);
        ask(&r, plugin, callback);
        show(&r, "oneplus");
        answer(&r, plugin, path);
        assert_eq!(setting(&r, plugin, key), before, "{plugin}: it landed on the other camera");
        show(&r, "pixel");
        r.until("its own camera gets it", |r| setting(r, plugin, key) == json!(path)); // Background reads it first
        show(&r, "oneplus");
        assert_eq!(setting(&r, plugin, key), before);
        show(&r, "pixel");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_lut_from_a_slow_drive_reaches_the_camera_it_is_for() {
    let dir = telescope_core::testing::scratch_dir("late-lut");
    let (slow, quick) = (dir.join("slow.cube"), dir.join("quick.cube"));
    let lattice = telescope_core::colour::lattice(5);
    let inverted: Vec<f32> = lattice.iter().map(|v| 1.0 - v).collect();
    let red: Vec<f32> = lattice.chunks(3).flat_map(|v| [v[0], 0.0, 0.0]).collect();
    telescope_effects::cube::write_cube(&quick, &red, 5, "").unwrap();
    let r = two("late-lut-rig", &["connection", "colour_grading"]);
    for (id, path) in [("oneplus", &quick), ("pixel", &slow)] {
        show(&r, id);
        std::fs::copy(&quick, &slow).unwrap();
        ask(&r, "colour_grading", "load-clicked");
        answer(&r, "colour_grading", &path.to_string_lossy());
        assert_eq!(setting(&r, "colour_grading", "lut"), json!(path.to_string_lossy()));
    }
    show(&r, "oneplus");
    std::fs::remove_file(&slow).unwrap();
    // Reading a pipe waits until somebody writes to it, and the panels go on to the other phone before that
    assert!(std::process::Command::new("mkfifo").arg(&slow).status().unwrap().success());
    show(&r, "pixel");
    show(&r, "oneplus");
    let grade = |r: &Rig, id: &str| {
        let mut state = r.w.state.borrow_mut();
        state.colour.lut(Some(id));
        state.colour.settle(std::time::Duration::from_secs(5));
        state.colour.lut(Some(id)).map(|lut| lut.apply([200, 100, 50]))
    };
    assert_eq!((grade(&r, "pixel"), grade(&r, "oneplus")), (None, Some([200, 0, 0])));
    let before = r.worker(0).log.lock().unwrap().len();
    telescope_effects::cube::write_cube(&dir.join("made.cube"), &inverted, 5, "").unwrap();
    std::thread::spawn(move || std::fs::write(slow, std::fs::read(dir.join("made.cube")).unwrap()));
    r.until("the picture of the camera behind the panels has it", |r| r.worker(0).log.lock().unwrap()[before..].iter().any(|l| l == "colour 1"));
    let near = |got: Option<[u8; 3]>, want: [u8; 3]| got.is_some_and(|got| (0..3).all(|c| got[c].abs_diff(want[c]) <= 1));
    assert!(near(grade(&r, "pixel"), [55, 155, 205]), "{:?}", grade(&r, "pixel"));
    assert_eq!(grade(&r, "oneplus"), Some([200, 0, 0]), "the one in the panels keeps its own");
}
