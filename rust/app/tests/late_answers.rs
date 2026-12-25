//! Something that takes a while (a number being typed, a file dialog) is for the camera it was started on, also when the panels show another by then.
use crate::plugin_removal::every_plugin_on;
use crate::rig::Rig;
use crate::stand_ins::OneCamera;

use serde_json::{json, Value};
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
