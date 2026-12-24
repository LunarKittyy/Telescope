//! Photos keeps its settings per phone, and a config from before that picks its old global copy up.

use crate::stand_ins::{NoLink, NoTunnels};
use serde_json::{json, Value};
use std::sync::Arc;
use telescope_core::config::ConfigFile;
use telescope_core::event::{Event, SourceName};
use telescope_core::testing::scratch_dir;
use telescope_effects::photos::PhotosPlugin;
use telescope_link::plugin::ConnectionPlugin;
use telescope_link::shared::Shared;
use telescope_shell::shell::State;

fn state_with(name: &str, config: Value) -> State {
    let file = ConfigFile::at(scratch_dir(name).join("telescope_config.json"));
    let mut config = config;
    file.save(&mut config);
    State::new(ConfigFile::at(file.path()))
}

fn value(s: &mut State) -> Value {
    s.plugin_config("photos").expect("a plugin")["timer"].clone()
}

#[test]
fn two_phones_keep_separate_photos_settings() {
    let mut s = state_with("photos-two", json!({"selected_device": "A", "devices": {
        "A": {"plugin_configs": {"photos": {"timer": 10}}},
        "B": {"plugin_configs": {"photos": {"timer": 3}}},
    }}));
    s.register(Box::new(PhotosPlugin::new())).unwrap();
    s.apply_saved_config();
    assert_eq!(value(&mut s), 10);
    s.switch_device(Some("A"), Some("B"));
    assert_eq!(value(&mut s), 3);
    s.switch_device(Some("B"), Some("A"));
    assert_eq!(value(&mut s), 10);
    assert!(s.save_now());
    let saved = s.file.load();
    assert!(saved["plugin_configs"].get("photos").is_none(), "nothing left in the shared section");
    assert_eq!(saved["devices"]["A"]["plugin_configs"]["photos"]["timer"], 10);
    assert_eq!(saved["devices"]["B"]["plugin_configs"]["photos"]["timer"], 3);
}

#[test]
fn a_phone_keeps_its_settings_over_a_start_with_another_source_picked() {
    let saved = || json!({"selected_device": "browser",
        "plugin_configs": {"connection": {"phones": [{"id": "A", "name": "A", "token": "t"}], "selected_phone": "browser"}},
        "devices": {"A": {"plugin_configs": {"photos": {"timer": 10}}}, "browser": {"plugin_configs": {"photos": {"timer": 3}}}},
    });
    let mut s = state_with("photos-picked", saved());
    s.register(Box::new(ConnectionPlugin::new(Arc::new(NoLink), Shared::new(Arc::new(NoTunnels))))).unwrap();
    s.register(Box::new(PhotosPlugin::new())).unwrap();
    s.apply_saved_config();
    assert_eq!(value(&mut s), 10, "the phone is shown until the browser camera is there");
    let sources = vec![SourceName { id: "browser".into(), name: "Browser camera".into(), ..Default::default() }];
    let at = s.index("connection").unwrap();
    s.call(at, |p, host| p.on_event(host, &Event::StreamSourcesChanged { sources })).unwrap();
    assert_eq!(value(&mut s), 3);
    assert!(s.save_now());
    let file = s.file.load();
    assert_eq!(file["devices"]["A"]["plugin_configs"]["photos"]["timer"], 10);
    assert_eq!(file["devices"]["browser"]["plugin_configs"]["photos"]["timer"], 3);
}

/// A webcam or browser that isn't there when Telescope opens: the phone shown until it comes isn't one of the cameras.
#[test]
fn the_cameras_picked_for_the_virtual_cameras_stay_while_the_saved_one_isnt_there() {
    let cameras = json!([{"source": "webcam:desk", "output": 0, "name": "Desk"}, {"source": "webcam:clip", "output": 1, "name": "Clip"}]);
    for picked in ["webcam:desk", "browser"] {
        let mut s = state_with("grid-picked", json!({"selected_device": picked, "cameras": cameras,
            "plugin_configs": {"connection": {"phones": [{"id": "A", "name": "A", "token": "t"}, {"id": "B", "name": "B", "token": "t"}], "selected_phone": picked}},
        }));
        s.register(Box::new(ConnectionPlugin::new(Arc::new(NoLink), Shared::new(Arc::new(NoTunnels))))).unwrap();
        s.apply_saved_config();
        let at = s.index("connection").unwrap();
        assert_eq!(s.selected.as_deref(), Some("A"), "shown until {picked} is there");
        assert_eq!(json!(s.grid.borrow().saved()), cameras, "waiting for {picked}");
        let sources = vec![SourceName { id: picked.into(), name: picked.into(), ..Default::default() }];
        s.call(at, |p, host| p.on_event(host, &Event::StreamSourcesChanged { sources })).unwrap();
        assert_eq!((s.selected.as_deref(), json!(s.grid.borrow().saved())), (Some(picked), cameras.clone()), "{picked} is there");
        s.switch_device(Some(picked), Some("B"));
        assert!(s.grid.borrow().holds("B"), "one picked by hand is");
    }
}

#[test]
fn an_old_shared_config_reaches_the_picked_and_every_paired_phone() {
    let mut s = state_with("photos-old", json!({"selected_device": "A",
        "plugin_configs": {"photos": {"timer": 10}, "connection": {"phones": [{"id": "A"}, {"id": "B"}]}},
        "devices": {"A": {"plugin_configs": {"transforms": {"zoom": 2}}}},
    }));
    s.register(Box::new(PhotosPlugin::new())).unwrap();
    s.apply_saved_config();
    assert_eq!(value(&mut s), 10);
    s.switch_device(Some("A"), Some("B"));
    assert_eq!(value(&mut s), 10, "a paired phone with no settings of its own");
    let saved = s.file.load();
    assert!(saved["plugin_configs"].get("photos").is_none());
}

/// The settings of every paired phone in the real two-phone fixture, which still has the old one-pick bracket and no zoom key.
#[test]
fn both_phones_of_a_real_old_config_end_up_with_the_same_photos_settings() {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/configs/linux-two-phones/telescope_config.json");
    let config: Value = telescope_core::json::loads(&std::fs::read_to_string(fixture).unwrap()).unwrap();
    let (a, b) = ("00000000-0000-4000-8000-000000000001", "00000000-0000-4000-8000-000000000002");
    assert_eq!(config["plugin_configs"]["photos"]["bracket"], "3x1", "the fixture still holds the old key");
    let mut s = state_with("photos-fixture", config);
    s.register(Box::new(PhotosPlugin::new())).unwrap();
    s.apply_saved_config();
    let first = s.plugin_config("photos").unwrap();
    assert_eq!((first["bracket_photos"].clone(), first["bracket_gap"].clone(), first["use_zoom"].clone()), (json!(3), json!(3), json!(false)));
    s.switch_device(Some(a), Some(b));
    let second = s.plugin_config("photos").unwrap();
    assert_eq!(second, first, "the phone that wasn't picked reads the old keys the same way");
    assert!(second.get("bracket").is_none());
    assert_eq!(second["folder"], "/home/sam/Pictures/Telescope");
}
