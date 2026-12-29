//! Settings written on a thread of their own, shortcuts for a camera behind the panels and what mutes and hides, where they meet.
use crate::mic_window::{microphone, Mic};
use crate::rig::{Picker, Rig};
use crate::shortcut_for_camera::{release, run, saved, show, two_with};
use serde_json::{json, Value};
use std::time::Duration;
use telescope_core::host::HostShell as _;
use telescope_core::plugin::Plugin;
use telescope_core::ui::UiEvent;
use telescope_core::Event;
use telescope_shell::plugins::presets::PresetsPlugin;

/// What the file itself says.
fn on_the_drive(r: &Rig) -> Value {
    r.w.state.borrow_mut().save_now();
    let file = r.w.state.borrow().file.clone();
    assert!(file.settle());
    serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap()
}

#[test]
fn a_key_held_for_a_camera_that_gets_removed_brings_none_of_its_settings_back() {
    let r = two_with("meet-removed", "pixel", json!({"transforms": {"flip_h": true}, "name_tag": {"on": true, "name": "Luna"}}));
    let hold = json!({"mode": "hold"});
    for (plugin, id) in [("transforms", "transforms.flip_horizontal"), ("name_tag", "name_tag.on")] {
        assert!(run(&r, plugin, id, &hold, Some("oneplus")).is_some(), "{id}");
    }
    r.stop(Some("oneplus"));
    r.pump();
    let file = r.w.state.borrow().file.clone();
    file.slow_down(Duration::ZERO, Duration::from_millis(300));
    r.w.state.borrow_mut().save_now();
    r.w.state.borrow_mut().forget_device_settings("oneplus"); // while that is being written
    file.slow_down(Duration::ZERO, Duration::ZERO);
    for (plugin, id) in [("transforms", "transforms.flip_horizontal"), ("name_tag", "name_tag.on")] {
        release(&r, plugin, id, &hold, Some("oneplus"));
    }
    assert_eq!(on_the_drive(&r)["devices"].get("oneplus"), None);
}

#[test]
fn a_key_held_for_a_camera_that_is_paired_again_doesnt_stay_down_there() {
    let r = two_with("meet-paired-again", "pixel", json!({"transforms": {"flip_h": false}}));
    let hold = json!({"mode": "hold"});
    assert!(run(&r, "transforms", "transforms.flip_horizontal", &hold, Some("oneplus")).is_some());
    assert_eq!(saved(&r, "oneplus")["transforms"]["flip_h"], true);
    r.stop(Some("oneplus"));
    r.pump();
    r.w.state.borrow_mut().move_device_settings("oneplus", "new");
    r.w.process();
    release(&r, "transforms", "transforms.flip_horizontal", &hold, Some("oneplus"));
    let file = on_the_drive(&r);
    assert_eq!(file["devices"]["new"]["plugin_configs"]["transforms"]["flip_h"], false);
    assert_eq!(on_the_drive(&r)["devices"].get("oneplus"), None, "its old entry stays gone");
    show(&r, "pixel");
}

/// pixel and oneplus in the Cameras window and the real microphone, from this file.
fn with_mic(name: &str, config: Value) -> Mic {
    let (mic, workers, backend) = microphone();
    let r = Rig::seeded(name, config, move |link, _| vec![Box::new(mic) as Box<dyn Plugin>, Box::new(PresetsPlugin::new()), Box::new(Picker(link.clone()))]);
    r.emit(Event::PhonesChanged { count: 2 });
    for (id, place) in [("pixel", 0), ("oneplus", 1)] {
        r.w.state.borrow().grid.borrow_mut().put(id, place);
    }
    let m = Mic { r, workers, backend };
    m.settle();
    m
}

fn both_stream(m: &Mic) {
    m.r.w.toggle_stream();
    m.r.until("both", |r| r.streaming().len() == 2);
    m.settle();
}

fn click(m: &Mic, callback: &str, on: bool) {
    m.r.w.state.borrow_mut().ui_event("microphone", UiEvent { ui: "card".into(), callback: callback.into(), args: vec![json!(on)] });
    m.settle();
}

fn mic_on() -> Value {
    let on = json!({"plugin_configs": {"microphone": {"enabled": true}}});
    json!({"version": 3, "selected_device": "pixel", "devices": {"pixel": on, "oneplus": on}})
}

#[test]
fn a_preset_for_another_camera_doesnt_switch_on_a_mic_somebody_switched_off() {
    let mut config = mic_on();
    config["devices"]["oneplus"]["plugin_configs"]["presets"] = json!({"presets": [{"name": "Loud", "microphone": {"enabled": true, "gain_db": 6}}]});
    let m = with_mic("meet-preset-mic", config);
    both_stream(&m);
    m.focus("pixel");
    assert!(m.heard());
    click(&m, "toggled", false);
    let said = telescope_shell::host::Ctx { state: &mut m.r.w.state.borrow_mut(), me: "shortcuts".into() }
        .run_action("presets", "presets.apply", &json!({"name": "Loud", "camera": "oneplus"}));
    assert_eq!(said.as_deref(), Some("Preset: Loud"));
    m.settle();
    let mic = on_the_drive(&m.r)["devices"]["oneplus"]["plugin_configs"]["microphone"].clone();
    assert_eq!((&mic["enabled"], &mic["gain_db"]), (&json!(false), &json!(6)));
}

#[test]
fn mute_outlives_a_crash_whichever_camera_the_panels_were_on() {
    for shown in ["pixel", "oneplus"] {
        let m = with_mic("meet-mute-crash", mic_on());
        both_stream(&m);
        m.focus(shown);
        assert!(m.heard());
        click(&m, "mute-toggled", true);
        let file = on_the_drive(&m.r);
        drop(m);
        let m = with_mic("meet-mute-after", file);
        both_stream(&m);
        assert!(!m.heard(), "the panels were on {shown}");
        click(&m, "mute-toggled", false);
        assert!(m.heard(), "a hand unmutes it");
        let file = on_the_drive(&m.r);
        drop(m);
        let m = with_mic("meet-mute-lifted", file);
        both_stream(&m);
        assert!(m.heard(), "unmuted for good, the panels were on {shown}");
    }
}
