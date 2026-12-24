use super::*;
use telescope_core::testing::FakeHost;

struct Rig {
    plugin: PresetsPlugin,
    host: FakeHost,
}

impl Rig {
    /// The plugin with these plugins in presets (name, settings), in registration order.
    fn new(plugins: &[(&str, Value)]) -> Rig {
        let mut host = FakeHost::new();
        for (name, cfg) in plugins {
            host.preset_plugins.push(name.to_string());
            host.plugin_configs.insert(name.to_string(), cfg.clone());
        }
        Rig { plugin: PresetsPlugin::new(), host }
    }

    fn set(&mut self, plugin: &str, cfg: Value) {
        self.host.plugin_configs.insert(plugin.to_string(), cfg);
    }

    fn config_of(&self, plugin: &str) -> Value {
        self.host.plugin_configs[plugin].clone()
    }

    fn save(&mut self, name: &str) {
        self.plugin.save(&mut self.host, name);
    }

    fn load(&mut self, presets: Value) {
        self.plugin.set_config(&json!({"presets": presets})).unwrap();
    }

    fn saves(&self) -> usize {
        self.host.calls.iter().filter(|c| *c == "schedule_save").count()
    }

    /// The applies the host was asked for, as plugin names.
    fn applied(&self) -> Vec<String> {
        self.host.calls.iter().filter_map(|c| c.strip_prefix("apply_preset ")).map(|c| c.split(' ').next().unwrap().to_string()).collect()
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "header".into(), callback: callback.into(), args });
    }

    /// The newest value the header was given for a property.
    fn shown(&self, prop: &str) -> Value {
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props header ")).filter_map(|p| serde_json::from_str::<Value>(p).ok())
            .find_map(|p| p.get(prop).cloned()).unwrap_or(Value::Null)
    }

    fn names(&self) -> Vec<String> {
        self.plugin.names()
    }
}

#[test]
fn save_snapshots_each_section_and_replaces_by_name() {
    let mut r = Rig::new(&[("camera_control", json!({"iso": 100})), ("transforms", json!({"zoom": 2.0}))]);
    r.save("  Desk  ");
    r.set("camera_control", json!({"iso": 800}));
    r.save("Night");
    r.set("camera_control", json!({"iso": 200}));
    r.save("Desk");

    assert_eq!(r.names(), ["Desk", "Night"]);
    assert_eq!(Value::Object(r.plugin.find("Desk").unwrap().clone()), json!({"name": "Desk", "camera": {"iso": 200}, "transforms": {"zoom": 2.0}}));
    assert_eq!(r.plugin.find("Night").unwrap()["camera"], json!({"iso": 800}));
    assert_eq!(r.saves(), 3);
}

#[test]
fn any_plugin_in_presets_is_saved_and_an_older_preset_leaves_it_alone() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 2.0})), ("framing", json!({"on": true}))]);
    // A plugin that isn't in presets has settings the host knows but presets never save
    r.host.plugin_configs.insert("microphone".into(), json!({"gain": 3}));
    r.save("Talking");
    assert_eq!(r.plugin.get_config()["presets"][0], json!({"name": "Talking", "transforms": {"zoom": 2.0}, "framing": {"on": true}}));
    r.load(json!([{"name": "Old", "transforms": {"zoom": 1.0}},
                  {"name": "Talking", "framing": {"on": true}, "gone": {"x": 1}, "junk": 3}]));
    assert_eq!(Value::Object(r.plugin.find("Talking").unwrap().clone()), json!({"name": "Talking", "framing": {"on": true}, "gone": {"x": 1}}));
    r.set("framing", json!({"on": false}));
    r.plugin.apply(&mut r.host, "Old");
    assert_eq!(r.applied(), ["transforms"]);
    assert_eq!(r.config_of("framing"), json!({"on": false}));
    assert_eq!(r.config_of("transforms"), json!({"zoom": 1.0}));
}

#[test]
fn blank_names_are_ignored() {
    let mut r = Rig::new(&[]);
    r.save("   ");
    assert!(r.names().is_empty());
    assert_eq!(r.saves(), 0);
}

#[test]
fn overwriting_a_preset_keeps_the_settings_of_plugins_that_are_off() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 3.0}))]);
    r.load(json!([{"name": "Desk", "transforms": {"zoom": 2.0}, "background": {"mode": "picture", "picture": "desk.png"}}]));
    r.save("Desk");
    assert_eq!(Value::Object(r.plugin.find("Desk").unwrap().clone()),
               json!({"name": "Desk", "transforms": {"zoom": 3.0}, "background": {"mode": "picture", "picture": "desk.png"}}));
    // Background is back on: its saved section applies
    r.host.preset_plugins.push("background".into());
    r.host.plugin_configs.insert("background".into(), json!({}));
    r.plugin.apply(&mut r.host, "Desk");
    assert_eq!(r.config_of("background"), json!({"mode": "picture", "picture": "desk.png"}));
}

#[test]
fn names_lose_control_characters_when_saved_renamed_and_loaded() {
    let mut r = Rig::new(&[]);
    r.save("Des\u{0}k\n<b>");
    assert_eq!(r.names(), ["Desk b"]);
    r.plugin.rename(&mut r.host, "Desk b", &format!("Ni\u{7}ght\t{}", "x".repeat(80)));
    let names = r.names();
    assert_eq!(names.len(), 1);
    assert!(names[0].starts_with("Night x") && names[0].chars().count() == 40 && !names[0].chars().any(char::is_control), "{names:?}");
    r.load(json!([{"name": "Lo\u{0}ad\u{1b}"}, {"name": "\u{0}\u{1}"}]));
    assert_eq!(r.names(), ["Load"]);
}

#[test]
fn apply_hands_sections_to_the_host_in_registration_order() {
    let mut r = Rig::new(&[("camera_control", json!({})), ("stream_output", json!({})), ("transforms", json!({}))]);
    r.load(json!([{"name": "A", "transforms": {"zoom": 3.0}, "stream": {"fps": 24}, "camera": {"iso": 400}}]));

    r.plugin.apply(&mut r.host, "A");
    r.plugin.apply(&mut r.host, "missing");

    assert_eq!(r.applied(), ["camera_control", "stream_output", "transforms"]);
    assert_eq!(r.config_of("camera_control"), json!({"iso": 400}));
    assert_eq!(r.config_of("stream_output"), json!({"fps": 24}));
    assert_eq!(r.config_of("transforms"), json!({"zoom": 3.0}));
    assert_eq!(r.saves(), 1, "only the preset that exists is saved");
}

#[test]
fn rename_and_delete() {
    let mut r = Rig::new(&[]);
    r.load(json!([{"name": "A"}, {"name": "B"}, {"name": "C"}]));

    r.plugin.rename(&mut r.host, "A", "Desk");
    r.plugin.rename(&mut r.host, "B", "C"); // taken
    r.plugin.delete(&mut r.host, "Desk");
    r.plugin.delete(&mut r.host, "nope");

    assert_eq!(r.names(), ["B", "C"]);
    assert_eq!(r.plugin.get_config(), json!({"presets": [{"name": "B"}, {"name": "C"}]}));
}

#[test]
fn a_rename_is_announced_so_shortcuts_can_follow_it() {
    let mut r = Rig::new(&[]);
    r.load(json!([{"name": "Desk"}, {"name": "Night"}]));
    r.host.events.clear();
    r.plugin.rename(&mut r.host, "Desk", "Studio");
    assert_eq!(r.host.events, [Event::Custom { name: "presets.renamed".into(), data: json!({"old": "Desk", "new": "Studio"}) }]);
    r.host.events.clear();
    r.plugin.rename(&mut r.host, "Studio", "Studio");
    r.plugin.rename(&mut r.host, "Nothing", "Else");
    assert!(r.host.events.is_empty(), "nothing renamed, nothing said");
}

#[test]
fn clean_presets_drops_malformed_and_duplicate_entries() {
    let raw = json!([{"name": "A", "camera": {"iso": 1}, "stream": "bad"}, {"name": ""}, "junk", {"name": "A"}, {"name": "B", "extra": 1}]);
    assert_eq!(Value::Array(clean_presets(Some(&raw)).into_iter().map(Value::Object).collect()), json!([{"name": "A", "camera": {"iso": 1}}, {"name": "B"}]));
    assert!(clean_presets(None).is_empty());
    assert!(clean_presets(Some(&json!("not a list"))).is_empty());
    // A name that isn't text is read the way str() reads it
    assert_eq!(clean_presets(Some(&json!([{"name": 5}, {"x": 1}]))).len(), 1);
}

#[test]
fn an_ampersand_in_a_name_shows_in_the_menu() {
    // Qt's menus read "&" as a shortcut marker, which Slint's don't, so the name goes in as it is
    let mut r = Rig::new(&[]);
    r.load(json!([{"name": "Desk & window"}]));
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!(r.shown("names"), json!(["Desk & window"]));
}

#[test]
fn save_suggests_a_name_no_preset_has() {
    let mut r = Rig::new(&[]);
    r.save("Preset 2");
    assert_eq!(r.plugin.unused_name(), "Preset 3");
    r.save("Preset 3");
    r.plugin.delete(&mut r.host, "Preset 2");
    assert_eq!(r.plugin.unused_name(), "Preset 2");
    r.ui("save-clicked", vec![]);
    assert_eq!((r.shown("dialog"), r.shown("dialog-text")), (json!("name"), json!("Preset 2")));
}

#[test]
fn cancelling_the_name_question_does_nothing() {
    let mut r = Rig::new(&[]);
    r.ui("save-clicked", vec![]);
    r.ui("dialog-cancelled", vec![]);
    assert_eq!(r.shown("dialog"), "");
    // An answer that arrives with no question open is ignored
    r.ui("name-accepted", vec![json!("Late")]);
    assert!(r.names().is_empty());
    // A blank name closes the question and saves nothing
    r.ui("save-clicked", vec![]);
    r.ui("name-accepted", vec![json!("   ")]);
    assert!(r.names().is_empty());
    assert_eq!(r.shown("dialog"), "");
}

#[test]
fn the_header_and_the_shortcuts_hear_the_presets_that_were_loaded() {
    let mut r = Rig::new(&[]);
    r.load(json!([{"name": "Desk"}]));
    // set_config has no host: the next hook that has one passes it on
    r.plugin.on_event(&mut r.host, &Event::DeviceChanged { source_id: "phone".into() });
    assert_eq!(r.shown("names"), json!(["Desk"]));
    assert!(r.host.calls.iter().any(|c| c == "refresh_actions"));
    let actions = r.plugin.actions();
    assert_eq!(actions[0].params[0]["choices"], json!([["Desk", "Desk"]]));
}

#[test]
fn the_config_is_what_python_saves() {
    let mut r = Rig::new(&[]);
    assert_eq!(r.plugin.get_config(), json!({"presets": []}));
    let cfg = json!({"presets": [{"name": "Desk", "camera": {"iso": 100, "lens": "0"}, "stream": {"fps": 30}}]});
    r.plugin.set_config(&cfg).unwrap();
    assert_eq!(r.plugin.get_config(), cfg);
    // Nothing to say about presets: none
    r.plugin.set_config(&json!({})).unwrap();
    assert_eq!(r.plugin.get_config(), json!({"presets": []}));
}

#[test]
fn it_lives_in_the_header_on_the_left_and_is_kept_per_phone() {
    let info = PresetsPlugin::new().info();
    assert_eq!((info.name.as_str(), info.category.as_str(), info.icon.as_str(), info.header_side.as_str()), ("presets", "extras", "preset", "left"));
    assert!(info.device_local && !info.in_presets && !info.optional && !info.required);
}

#[test]
fn the_shortcuts_apply_a_preset_or_go_round_them() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 1.0}))]);
    r.load(json!([{"name": "A", "transforms": {"zoom": 2.0}}, {"name": "B", "transforms": {"zoom": 3.0}}, {"name": "C"}]));
    let ids: Vec<String> = r.plugin.actions().into_iter().map(|a| a.id).collect();
    assert_eq!(ids, ["presets.apply", "presets.cycle"]);

    assert_eq!(r.plugin.run_action(&mut r.host, "presets.apply", &json!({"name": "gone"})), None);
    assert_eq!(r.plugin.run_action(&mut r.host, "presets.apply", &json!({"name": "B"})), Some("Preset: B".into()));
    assert_eq!(r.config_of("transforms"), json!({"zoom": 3.0}));
    // Next goes on from the one applied last, round the end, and Previous back
    assert_eq!(r.plugin.run_action(&mut r.host, "presets.cycle", &json!({"op": "next"})), Some("Preset: C".into()));
    assert_eq!(r.plugin.run_action(&mut r.host, "presets.cycle", &json!({"op": "next"})), Some("Preset: A".into()));
    assert_eq!(r.config_of("transforms"), json!({"zoom": 2.0}));
    assert_eq!(r.plugin.run_action(&mut r.host, "presets.cycle", &json!({"op": "previous"})), Some("Preset: C".into()));
    // With nothing applied yet, Next starts at the first and Previous at the last
    let mut fresh = Rig::new(&[]);
    fresh.load(json!([{"name": "A"}, {"name": "B"}]));
    assert_eq!(fresh.plugin.run_action(&mut fresh.host, "presets.cycle", &json!({"op": "previous"})), Some("Preset: B".into()));
    let mut fresh = Rig::new(&[]);
    fresh.load(json!([{"name": "A"}, {"name": "B"}]));
    assert_eq!(fresh.plugin.run_action(&mut fresh.host, "presets.cycle", &json!({"op": "next"})), Some("Preset: A".into()));
    assert_eq!(Rig::new(&[]).plugin.run_action(&mut FakeHost::new(), "presets.cycle", &json!({"op": "next"})), None);
}

#[test]
fn next_goes_on_from_a_preset_renamed_after_it_was_applied() {
    let mut r = Rig::new(&[]);
    r.load(json!([{"name": "A"}, {"name": "B"}, {"name": "C"}]));
    r.plugin.apply(&mut r.host, "B");
    r.plugin.rename(&mut r.host, "B", "Desk");
    assert_eq!(r.plugin.run_action(&mut r.host, "presets.cycle", &json!({"op": "next"})), Some("Preset: C".into()));
}

#[test]
fn presets_keep_a_phone_that_was_paired_again() {
    let mut r = Rig::new(&[]);
    let layout = |ids: &[&str]| json!({"layout": {"name": "Show", "tiles": ids.iter().map(|id| json!({"source_id": id, "x": 0.5})).collect::<Vec<_>>()}});
    r.load(json!([{"name": "Desk", "composite": layout(&["old", "webcam"])}, {"name": "Both", "composite": layout(&["old", "new"])}, {"name": "old"}]));
    let moved = |old: &str, new: &str| Event::Custom { name: telescope_core::event::SOURCE_MOVED.into(), data: json!({"old": old, "new": new}) };
    r.plugin.on_event(&mut r.host, &moved("someone", "else"));
    assert_eq!(r.saves(), 0, "no preset has it");
    r.plugin.on_event(&mut r.host, &moved("old", "new"));
    assert_eq!(r.saves(), 1);
    assert_eq!(r.plugin.find("Desk").unwrap()["composite"], layout(&["new", "webcam"]));
    assert_eq!(r.plugin.find("Both").unwrap()["composite"], layout(&["old", "new"]), "a stream is in a picture once");
    assert_eq!(r.names(), ["Desk", "Both", "old"]);
}

#[test]
fn saving_onto_another_preset_asks_first() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 1.0}))]);
    r.save("Desk");
    r.set("transforms", json!({"zoom": 2.0}));
    let saves = r.saves();
    r.ui("save-clicked", vec![]);
    r.ui("name-accepted", vec![json!("Desk ")]);
    assert_eq!((r.shown("dialog"), r.shown("confirm-text")), (json!("replace"), json!("There's already a preset called \"Desk\". Replace it?")));
    r.ui("replace-answered", vec![json!(false)]);
    assert_eq!((r.shown("dialog"), r.saves()), (json!(""), saves));
    assert_eq!(r.plugin.find("Desk").unwrap()["transforms"], json!({"zoom": 1.0}));
    r.ui("save-clicked", vec![]);
    r.ui("name-accepted", vec![json!("Desk")]);
    r.ui("replace-answered", vec![json!(true)]);
    assert_eq!(r.plugin.find("Desk").unwrap()["transforms"], json!({"zoom": 2.0}));
    r.ui("save-clicked", vec![]);
    r.ui("name-accepted", vec![json!("Sofa")]);
    assert_eq!((r.names(), r.shown("dialog")), (vec!["Desk".to_string(), "Sofa".into()], json!("")));
}

#[test]
fn the_button_says_which_preset_is_in_use_and_whether_something_changed() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 1.0}))]);
    let state = |r: &Rig| (r.shown("current-name"), r.shown("changed-since"));
    r.save("Desk");
    assert_eq!(state(&r), (json!("Desk"), json!(false)));
    r.set("transforms", json!({"zoom": 2.0}));
    r.plugin.on_event(&mut r.host, &Event::SettingsSaved);
    assert_eq!(state(&r), (json!("Desk"), json!(true)));
    r.set("transforms", json!({"zoom": 1.0}));
    r.plugin.on_event(&mut r.host, &Event::SettingsSaved);
    assert_eq!(state(&r), (json!("Desk"), json!(false)), "put back by hand");
    r.set("transforms", json!({"zoom": 3.0}));
    r.plugin.on_event(&mut r.host, &Event::SettingsSaved);
    r.ui("update-clicked", vec![]);
    assert_eq!(state(&r), (json!("Desk"), json!(false)));
    assert_eq!(r.plugin.find("Desk").unwrap()["transforms"], json!({"zoom": 3.0}));

    // The next start knows it, and sees what changed in between
    let saved = r.plugin.get_config();
    assert_eq!(saved["in_use"], "Desk");
    let mut next = Rig::new(&[("transforms", json!({"zoom": 9.0}))]);
    next.plugin.set_config(&saved).unwrap();
    next.plugin.on_plugins_ready(&mut next.host);
    assert_eq!(state(&next), (json!("Desk"), json!(true)));
    // One that is gone from the file isn't in use
    next.plugin.set_config(&json!({"presets": [{"name": "A"}], "in_use": "Desk"})).unwrap();
    assert_eq!(next.plugin.get_config(), json!({"presets": [{"name": "A"}]}));
}

#[test]
fn what_a_plugin_could_not_take_is_no_change() {
    let mut r = Rig::new(&[("stream_output", json!({"fps": 30}))]);
    r.host.preset_rules = Some(|_, cfg| cfg["fps"] = json!(30));
    r.load(json!([{"name": "Fast", "stream": {"fps": 240}}]));
    r.plugin.apply(&mut r.host, "Fast");
    assert_eq!(r.shown("changed-since"), json!(false));
    let saved = r.plugin.get_config();
    r.plugin.set_config(&saved).unwrap();
    r.plugin.on_plugins_ready(&mut r.host);
    assert_eq!(r.shown("changed-since"), json!(false), "after a restart too");
    r.set("stream_output", json!({"fps": 24}));
    r.plugin.on_event(&mut r.host, &Event::SettingsSaved);
    assert_eq!(r.shown("changed-since"), json!(true));
}

fn look(name: &str, all: bool) -> PluginLook {
    PluginLook { name: name.into(), title: name.into(), icon: "plug".into(), group: "look".into(), presets_for_all: all }
}

#[test]
fn a_new_preset_leaves_out_what_is_for_every_camera_and_an_old_one_keeps_it() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 1.0})), ("composite", json!({"on": true})), ("webcam", json!({"cameras": {}}))]);
    r.host.looks = vec![look("transforms", false), look("composite", true), look("webcam", false)];
    r.host.preset_words.insert("webcam".into(), String::new());
    r.load(json!([{"name": "Old", "composite": {"on": false}}]));
    r.save("New");
    assert_eq!(Value::Object(r.plugin.find("New").unwrap().clone()), json!({"name": "New", "transforms": {"zoom": 1.0}}));
    r.plugin.apply(&mut r.host, "Old");
    assert_eq!(r.config_of("composite"), json!({"on": false}));
    r.set("composite", json!({"on": true}));
    r.ui("update-clicked", vec![]);
    assert_eq!(Value::Object(r.plugin.find("Old").unwrap().clone()), json!({"name": "Old", "composite": {"on": true}}), "Update leaves out what the preset did");
}

#[test]
fn the_window_moves_copies_renames_and_deletes_with_undo() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 1.0}))]);
    r.load(json!([{"name": "A", "transforms": {"zoom": 1.0}}, {"name": "B"}, {"name": "C"}]));
    r.plugin.apply(&mut r.host, "A");
    r.ui("edit-clicked", vec![]);
    assert_eq!((r.shown("window-open"), r.shown("picked")), (json!(true), json!(0)));
    let title = |r: &Rig, row: usize| r.shown("rows")[row]["title"].clone();

    // A row keeps its number while it moves
    r.ui("moved-row", vec![json!(0), json!(2)]);
    assert_eq!((r.names(), r.shown("places"), r.shown("order")), (vec!["B".to_string(), "C".into(), "A".into()], json!([2, 0, 1]), json!([1, 2, 0])));
    assert_eq!(title(&r, 0), "A");

    r.ui("copy-clicked", vec![]);
    assert_eq!((r.names().join(" "), r.shown("picked-name")), ("B C A A 2".into(), json!("A 2")));
    r.ui("rename-clicked", vec![]);
    r.ui("renamed", vec![json!("B")]);
    assert_eq!((r.shown("renaming"), r.shown("rename-problem")), (json!(true), json!("Another preset has this name")));
    r.ui("renamed", vec![json!("D")]);
    assert_eq!((r.names().join(" "), r.shown("renaming")), ("B C A D".into(), json!(false)));

    // Deleted, it's gone from everything but the window's row, and Undo puts it back where it was and in use
    r.ui("remove-row", vec![json!(0)]);
    assert_eq!((r.names().join(" "), r.shown("current-name"), r.plugin.get_config()["presets"].as_array().unwrap().len()), ("B C D".into(), json!(""), 3));
    assert_eq!(r.shown("rows")[0]["gone"], true);
    r.ui("picked-row", vec![json!(0)]);
    r.ui("undo-clicked", vec![]);
    assert_eq!((r.names().join(" "), r.shown("current-name")), ("B C A D".into(), json!("A")));
    r.ui("remove-row", vec![json!(0)]);
    r.ui("window-closed", vec![]);
    r.ui("edit-clicked", vec![]);
    assert_eq!(r.shown("rows").as_array().unwrap().len(), 3, "closing the window lets go of it");
}

#[test]
fn a_deleted_preset_whose_name_was_taken_comes_back_under_another() {
    let mut r = Rig::new(&[]);
    r.load(json!([{"name": "Preset 1"}]));
    r.plugin.on_plugins_ready(&mut r.host);
    r.ui("edit-clicked", vec![]);
    r.ui("remove-row", vec![json!(0)]);
    r.ui("new-clicked", vec![]);
    assert_eq!((r.names(), r.shown("renaming")), (vec!["Preset 1".to_string()], json!(true)));
    r.ui("picked-row", vec![json!(0)]);
    r.ui("undo-clicked", vec![]);
    assert_eq!(r.names(), ["Preset 2", "Preset 1"]);
}

#[test]
fn a_card_switched_off_in_a_preset_is_left_alone_and_comes_back_as_it_was() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 1.0})), ("framing", json!({"on": false}))]);
    r.host.looks = vec![look("transforms", false), look("framing", false)];
    r.load(json!([{"name": "A", "transforms": {"zoom": 4.0}}]));
    r.plugin.on_plugins_ready(&mut r.host);
    r.ui("edit-clicked", vec![]);
    let on = |r: &Rig| r.shown("parts").as_array().unwrap().iter().map(|p| p["on"] == true).collect::<Vec<_>>();
    assert_eq!(on(&r), [true, false]);
    r.ui("part-toggled", vec![json!("transforms"), json!(false)]);
    r.ui("part-toggled", vec![json!("framing"), json!(true)]);
    assert_eq!(Value::Object(r.plugin.find("A").unwrap().clone()), json!({"name": "A", "framing": {"on": false}}));
    r.ui("part-toggled", vec![json!("transforms"), json!(true)]);
    assert_eq!((on(&r), r.plugin.find("A").unwrap()["transforms"].clone()), (vec![true, true], json!({"zoom": 4.0})));
}

#[test]
fn an_update_in_the_window_can_be_undone_until_it_closes() {
    let mut r = Rig::new(&[("transforms", json!({"zoom": 1.0}))]);
    r.load(json!([{"name": "A", "transforms": {"zoom": 1.0}}, {"name": "B", "transforms": {"zoom": 4.0}}, {"name": "C", "transforms": {"zoom": 5.0}}]));
    r.plugin.apply(&mut r.host, "A");
    let zoom = |r: &Rig, name: &str| r.plugin.find(name).unwrap()["transforms"]["zoom"].clone();
    let buttons = |r: &Rig| (r.shown("can-update"), r.shown("can-undo"));
    r.ui("edit-clicked", vec![]);
    r.ui("picked-row", vec![json!(1)]);
    assert_eq!(buttons(&r), (json!(true), json!(false)));
    r.ui("update-picked", vec![]);
    assert_eq!((zoom(&r, "B"), r.shown("current-name"), buttons(&r)), (json!(1.0), json!("B"), (json!(false), json!(true))));

    // Something changes, Update again: Undo still goes back to the first
    r.set("transforms", json!({"zoom": 2.0}));
    r.plugin.on_event(&mut r.host, &Event::SettingsSaved);
    assert_eq!(buttons(&r), (json!(true), json!(false)));
    r.ui("update-picked", vec![]);
    r.ui("rename-clicked", vec![]);
    r.ui("renamed", vec![json!("Mine")]);
    r.ui("picked-row", vec![json!(0)]);
    assert_eq!(r.shown("can-undo"), json!(false), "only the one that was updated");
    r.ui("picked-row", vec![json!(1)]);
    r.ui("undo-update", vec![]);
    assert_eq!((zoom(&r, "Mine"), r.shown("current-name"), r.shown("changed-since")), (json!(4.0), json!("A"), json!(true)));
    assert_eq!(r.plugin.get_config()["in_use"], "A");

    // Another preset picked since stays in use, and a card switched off since gets its old settings back too
    r.ui("update-picked", vec![]);
    r.ui("part-toggled", vec![json!("transforms"), json!(false)]);
    r.plugin.apply(&mut r.host, "C");
    r.ui("undo-update", vec![]);
    r.ui("part-toggled", vec![json!("transforms"), json!(true)]);
    assert_eq!((zoom(&r, "Mine"), r.shown("current-name")), (json!(4.0), json!("C")));

    r.ui("update-picked", vec![]);
    r.ui("window-closed", vec![]);
    r.ui("edit-clicked", vec![]);
    assert_eq!(r.shown("can-undo"), json!(false));
    r.ui("window-closed", vec![]);
    r.set("transforms", json!({"zoom": 7.0}));
    r.ui("update-clicked", vec![]);
    r.ui("edit-clicked", vec![]);
    assert_eq!(r.shown("can-undo"), json!(false), "the header's Update has none");
}

#[test]
fn a_name_being_typed_is_kept_whatever_is_clicked_next() {
    for (next, args) in [("window-closed", vec![]), ("picked-row", vec![json!(0)]), ("part-toggled", vec![json!("transforms"), json!(true)]), ("new-clicked", vec![]), ("rename-clicked", vec![])] {
        let mut r = Rig::new(&[("transforms", json!({"zoom": 1.0}))]);
        r.load(json!([{"name": "A"}]));
        r.plugin.on_plugins_ready(&mut r.host);
        r.ui("edit-clicked", vec![]);
        r.ui("new-clicked", vec![]);
        r.ui("name-typed", vec![json!("Even")]);
        r.ui("name-typed", vec![json!("Evening")]);
        r.ui(next, args.clone());
        assert_eq!(r.names()[..2], ["A", "Evening"], "{next}");
        assert_eq!(r.plugin.get_config()["in_use"], if next == "new-clicked" { "Preset 3" } else { "Evening" }, "{next}");
    }
    let mut r = Rig::new(&[]);
    r.load(json!([{"name": "A"}, {"name": "B"}]));
    r.plugin.on_plugins_ready(&mut r.host);
    r.ui("edit-clicked", vec![]);
    let problem = |r: &Rig| r.shown("rename-problem").as_str().unwrap().to_string();
    // Empty or taken it keeps its old name, and only Enter says why
    for (typed, why) in [(" ", "Type a name"), ("B", "Another preset has this name")] {
        r.ui("rename-clicked", vec![]);
        r.ui("name-typed", vec![json!(typed)]);
        r.ui("renamed", vec![json!(typed)]);
        assert_eq!((problem(&r), r.shown("renaming")), (why.to_string(), json!(true)));
        r.ui("picked-row", vec![json!(0)]);
        assert_eq!((r.names().join(" "), problem(&r), r.shown("renaming")), ("A B".into(), String::new(), json!(false)));
    }
    r.ui("rename-clicked", vec![]);
    r.ui("name-typed", vec![json!("C")]);
    r.ui("rename-cancelled", vec![]);
    r.ui("window-closed", vec![]);
    assert_eq!(r.names(), ["A", "B"], "Escape and Cancel drop it");
}

#[test]
fn what_the_window_keeps_aside_follows_a_source_that_moved() {
    let mut r = Rig::new(&[("composite", json!({"layers": [{"source_id": "old"}]}))]);
    r.host.preset_rules = Some(|_, cfg| cfg["size"] = json!(2));
    r.load(json!([{"name": "A", "composite": {"layers": [{"source_id": "old"}], "size": 9}}]));
    r.plugin.apply(&mut r.host, "A");
    r.ui("edit-clicked", vec![]);
    r.ui("update-picked", vec![]);
    r.ui("part-toggled", vec![json!("composite"), json!(false)]);
    let moved = Event::Custom { name: telescope_core::event::SOURCE_MOVED.into(), data: json!({"old": "old", "new": "new"}) };
    r.plugin.on_event(&mut r.host, &moved);
    r.ui("part-toggled", vec![json!("composite"), json!(true)]);
    assert_eq!(r.plugin.find("A").unwrap()["composite"], json!({"layers": [{"source_id": "new"}], "size": 2}));
    r.ui("undo-update", vec![]);
    let saved = r.plugin.get_config();
    assert_eq!(saved["presets"][0]["composite"], json!({"layers": [{"source_id": "new"}], "size": 9}));
    assert_eq!(saved["in_use_took"]["composite"], json!({"layers": [{"source_id": "new"}], "size": 2}));
    // The plugin's own settings follow too, and nothing counts as changed
    r.set("composite", json!({"layers": [{"source_id": "new"}], "size": 2}));
    r.plugin.on_event(&mut r.host, &Event::SettingsSaved);
    assert_eq!(r.shown("changed-since"), json!(false));
}
