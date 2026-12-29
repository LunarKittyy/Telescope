//! Settings written on a thread of their own, shortcuts for a camera behind the panels and what mutes and hides, where they meet.
use crate::always_mutes::Keys;
use crate::mic_window::{microphone, Mic};
use crate::rig::{Picker, Rig};
use crate::shortcut_for_camera::{release, run, saved, show, two_with};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telescope_core::host::HostShell as _;
use telescope_core::plugin::Plugin;
use telescope_core::ui::UiEvent;
use telescope_core::Event;
use telescope_effects::filters::FiltersPlugin;
use telescope_shell::plugins::presets::PresetsPlugin;
use telescope_system::hotkeys::Signals;
use telescope_system::shortcuts::{RemoteActions, ShortcutsPlugin};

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

/// Two cameras stream with the panels on pixel, Telescope quits while this key is held for `camera` ("" for no camera), and this is the file.
fn quit_with_a_key_held(action: &str, camera: &str, muted: bool, mic: bool) -> Value {
    let mut params = json!({"mode": "hold"});
    if !camera.is_empty() {
        params["camera"] = json!(camera);
    }
    let mut config = mic_on();
    config["mic_muted"] = json!(muted);
    for id in ["pixel", "oneplus"] {
        config["devices"][id]["plugin_configs"]["microphone"]["enabled"] = json!(mic);
    }
    config["plugins"] = json!({"on": ["filters"]});
    config["plugin_configs"] = json!({"shortcuts": {"bindings": [{"id": "held", "keys": "Ctrl+Alt+F1", "action": action, "params": params, "global": true}]}});
    let (mic, workers, backend) = microphone();
    let keys = Arc::<Mutex<Option<Signals>>>::default();
    let taken = keys.clone();
    let r = Rig::seeded("meet-quit", config, move |link, _| {
        let shortcuts = ShortcutsPlugin::with_backend(RemoteActions::default(), Box::new(move |signals| {
            *taken.lock().unwrap() = Some(signals);
            Some(Box::new(Keys))
        }));
        vec![Box::new(mic) as Box<dyn Plugin>, Box::new(FiltersPlugin::new()), Box::new(Picker(link.clone())), Box::new(shortcuts)]
    });
    r.emit(Event::PhonesChanged { count: 2 });
    let m = Mic { r, workers, backend };
    m.r.start();
    m.r.add("oneplus");
    m.focus("pixel");
    let before = on_the_drive(&m.r);
    keys.lock().unwrap().as_ref().unwrap().pressed("held");
    m.settle();
    assert_ne!(on_the_drive(&m.r), before, "{action} does something while it's held");
    m.r.w.shut_down();
    let file = m.r.w.state.borrow().file.clone();
    serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap()
}

#[test]
fn a_filter_held_while_telescope_quits_goes_back() {
    for (camera, id) in [("", "pixel"), ("pixel", "pixel"), ("oneplus", "oneplus")] {
        let file = quit_with_a_key_held("filters.on", camera, false, true);
        assert_eq!(file["devices"][id]["plugin_configs"]["filters"]["on"], true, "held off for {camera:?}");
    }
}

#[test]
fn quitting_with_a_key_held_leaves_nobody_heard_next_time() {
    let mic = |file: &Value| file["devices"]["pixel"]["plugin_configs"]["microphone"]["enabled"].clone();
    assert_eq!(quit_with_a_key_held("microphone.mute", "", false, true)["mic_muted"], true, "push to mute stays muted");
    assert_eq!(quit_with_a_key_held("microphone.mute", "", true, true)["mic_muted"], true, "push to talk is muted again");
    assert_eq!(mic(&quit_with_a_key_held("microphone.on", "", false, true)), false, "held off stays off");
    assert_eq!(mic(&quit_with_a_key_held("microphone.on", "", false, false)), false, "held on goes off again");
}
