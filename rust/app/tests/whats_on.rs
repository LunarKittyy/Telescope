//! The list of what's on in the bottom bar: every plugin with a card is in it or says here why not, switching off and on again brings everything
//! back, and a click goes to the card.
use crate::plugin_removal::{every_plugin, every_plugin_on};
use crate::rig::Rig;
use crate::stand_ins::OneCamera;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementRoot};
use serde_json::{json, Value};
use slint::platform::{Key, WindowEvent};
use slint::ComponentHandle;
use std::sync::Arc;
use telescope_shell::offscreen;
use telescope_shell::plugins::{in_order, ORDER};

/// Plugins with a card that are never in the list, with why. A new card has to report through Plugin::switched_on or be added here.
const NOT_LISTED: &[(&str, &str)] = &[
    ("composite", "One picture is turned on and off in the Cameras window"),
    ("connection", "it finds phones and changes no picture"),
    ("setup", "a checklist"),
    ("onboarding", "a checklist"),
    ("preview", "the picture itself"),
    ("camera_control", "a camera's settings, always in use"),
    ("transforms", "a camera's settings, always in use"),
    ("stream_output", "a stream's size, always in use"),
    ("webcam", "a camera's settings, always in use"),
    ("browser_camera", "about a source"),
    ("scrcpy", "about a source"),
    ("spout", "about a source"),
    ("photos", "takes a photo when asked"),
    ("monitoring", "watches the phone's battery and changes no picture"),
    ("stats", "shows numbers"),
];

/// What makes a plugin's card do something, for the ones whose switch alone doesn't.
fn something_on(plugin: &str) -> Option<Value> {
    Some(match plugin {
        "colour_grading" => json!({"on": true, "saturation": 1.4}),
        "filters" => json!({"on": true, "clarity": 40}),
        "fun_pack" => json!({"effect": "vhs"}),
        "cinema" => json!({"zebras": true, "guides": "thirds"}),
        "notes" => json!({"text": "Hello", "sets": [{"name": "One", "text": "Hello"}]}),
        _ => return None,
    })
}

/// Can't be switched on in this test, with why.
const NEEDS_MORE: &[(&str, &str)] = &[("stargazer", "it needs pictures from a phone, see stargazer_tests"), ("notes", "it needs a script on a phone, see notes_tests")];

#[test]
fn every_plugin_with_a_card_says_whether_it_is_on() {
    i_slint_backend_testing::init_no_event_loop();
    let bus = telescope_core::EventBus::default();
    let mut wrong = Vec::new();
    for mut plugin in every_plugin(&bus.sender()) {
        let name = plugin.info().name;
        let excused = NOT_LISTED.iter().any(|(n, _)| *n == name);
        match (plugin.card().is_some(), plugin.switched_on().is_some(), excused) {
            (true, false, false) => wrong.push(format!("{name} has a card and isn't in the list: give it switched_on and set_switched_on")),
            (_, true, true) => wrong.push(format!("{name} is in the list, drop it from NOT_LISTED")),
            (false, true, _) => wrong.push(format!("{name} has no card to go to")),
            _ => {}
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// The real window with every plugin on and a phone streaming.
fn window(name: &str, phones: &[&str]) -> Rig {
    let phone = |id: &&str| json!({"id": id, "name": id, "token": "t", "ips": ["10.0.0.2"], "cert_sha256": "ab".repeat(32)});
    let seed = json!({"plugins": {"on": ORDER},
                      "plugin_configs": {"connection": {"phones": phones.iter().map(phone).collect::<Vec<_>>(), "selected_phone": phones[0]}}});
    let r = Rig::seeded_on_bus(name, seed, |link, bus| in_order(every_plugin_on(bus, Arc::new(OneCamera), link.clone())));
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 900.0));
    r.w.ui.show().unwrap();
    r.pump();
    r.start();
    r.last_worker().says("ok", "Streaming");
    r.pump();
    settle(&r);
    r
}

fn settle(r: &Rig) {
    for _ in 0..12 {
        r.skip(50);
        offscreen::redraw(r.w.ui.window());
        r.w.process();
    }
}

/// Puts settings in as a preset does.
fn set(r: &Rig, plugin: &str, cfg: &Value) {
    let mut st = r.w.state.borrow_mut();
    let i = st.index(plugin).unwrap();
    let mut all = st.plugin_config(plugin).unwrap();
    for (key, value) in cfg.as_object().unwrap() {
        all[key] = value.clone();
    }
    st.call(i, |p, host| p.apply_preset(host, &all).unwrap()).unwrap();
    drop(st);
    r.w.process();
}

fn chips(r: &Rig) -> Vec<String> {
    r.rows("on-chips").iter().map(|c| c["id"].clone()).collect()
}

/// The list's rows as (plugin, on).
fn rows(r: &Rig) -> Vec<(String, bool)> {
    r.rows("on-rows").iter().map(|c| (c["id"].clone(), c["on"] == "true")).collect()
}

fn listed(r: &Rig) -> Vec<String> {
    let st = r.w.state.borrow();
    st.slots.iter().filter(|s| s.plugin.as_ref().is_some_and(|p| p.switched_on().is_some())).map(|s| s.info.name.clone()).collect()
}

fn key(r: &Rig, key: Key) {
    r.w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    r.w.ui.window().dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    settle(r);
}

#[test]
fn everything_switches_off_in_the_list_and_back_on_as_it_was() {
    let r = window("whats-on-switches", &["pixel"]);
    let plugins = listed(&r);
    assert!(plugins.len() > 14, "{plugins:?}");
    for plugin in plugins.iter().filter(|p| !NEEDS_MORE.iter().any(|(n, _)| n == p)) {
        match something_on(plugin) {
            Some(cfg) => set(&r, plugin, &cfg),
            None => r.w.switch_from_bar(plugin, true),
        }
        r.w.process();
        assert!(chips(&r).contains(plugin), "{plugin} is on and the bar doesn't say so: {:?}", chips(&r));
        let before = r.w.state.borrow().plugin_config(plugin);
        r.w.switch_from_bar(plugin, false);
        assert!(!chips(&r).contains(plugin), "{plugin} is still on");
        assert!(rows(&r).contains(&(plugin.clone(), false)), "{plugin} can't be switched back on: {:?}", rows(&r));
        r.w.switch_from_bar(plugin, true);
        assert!(chips(&r).contains(plugin), "{plugin} didn't come back");
        assert_eq!(r.w.state.borrow().plugin_config(plugin), before, "{plugin} came back different");
        r.w.switch_from_bar(plugin, false);
        let _ = r.w.ui.invoke("on-opening", &[]);
        assert!(rows(&r).is_empty(), "the list starts with what's on: {:?}", rows(&r));
    }
}

#[test]
fn a_click_opens_the_card_and_brings_it_into_view() {
    let r = window("whats-on-goes", &["pixel"]);
    for plugin in ["privacy_blur", "name_tag", "desk"] {
        r.w.switch_from_bar(plugin, true);
        let go = |plugin: &str| {
            r.w.go_to_card(plugin);
            settle(&r);
        };
        // A card outside the view has no place a test can read
        let card = || r.w.card_rect(plugin).unwrap_or_else(|| panic!("{plugin} is out of view"));
        go(plugin);
        let open = card().3;
        let title = match r.w.ui.get_property(&format!("p{}-card-title", r.w.state.borrow().index(plugin).unwrap())) { Ok(slint_interpreter::Value::String(s)) => s.to_string(), v => panic!("{v:?}") };
        let _ = r.w.ui.invoke_global("Folds", "toggle", &[slint_interpreter::Value::String(format!("{plugin}/{title}").into())]);
        settle(&r);
        assert!(card().3 < open, "{plugin} is folded");
        for far in ["background", "phototrap", "cinema", "stereo"] {
            go(far);
        }
        go(plugin);
        let (_, y, _, h) = card();
        assert_eq!(h, open, "{plugin} is open again");
        let view = |name: &str| match r.w.ui.get_property(name) { Ok(slint_interpreter::Value::Number(n)) => n as f32, v => panic!("{v:?}") };
        let (top, bottom) = (view("view-top"), view("view-top") + view("view-height"));
        assert!(y >= top - 1.0 && (y + h <= bottom + 1.0 || y < top + 2.0), "{plugin} at {y}..{} in {top}..{bottom}", y + h);
    }
}

#[test]
fn the_list_works_with_the_keyboard() {
    let r = window("whats-on-keys", &["pixel"]);
    set(&r, "background", &json!({"mode": "blur"}));
    r.w.switch_from_bar("name_tag", true);
    settle(&r);
    assert_eq!(chips(&r), ["background", "name_tag"]);
    telescope_shell::input::focus_key(&r.w.ui);
    let _ = r.w.ui.invoke("open-whats-on", &[]);
    settle(&r);
    key(&r, Key::DownArrow);
    key(&r, Key::Space);
    assert_eq!(rows(&r), [("background".to_string(), true), ("name_tag".to_string(), false)]);
    key(&r, Key::Space);
    assert_eq!(chips(&r), ["background", "name_tag"], "and back on");
    let switches: Vec<ElementHandle> = r.w.ui.root_element().query_descendants().match_accessible_role(AccessibleRole::Switch).find_all().into_iter().filter(|e| e.accessible_label().as_deref() == Some("Name tag") && e.accessible_description().is_some_and(|d| d.contains("Enter goes to its card"))).collect();
    assert_eq!(switches.len(), 1, "a screen reader hears one switch per row");
    key(&r, Key::Return);
    let focus = telescope_shell::input::focused_box(&r.w.ui).expect("something has the focus");
    let (x, y, w, h) = r.w.card_rect("name_tag").unwrap();
    assert!(focus.0 >= x && focus.0 < x + w && focus.1 >= y - 1.0 && focus.1 < y + h, "the focus is in the card: {focus:?} in {:?}", (x, y, w, h));
}

#[test]
fn the_bar_gives_names_up_first_and_never_covers_a_pin() {
    let r = window("whats-on-room", &["pixel"]);
    r.last_worker().running("Telescope", (1920, 1080), 30);
    r.last_worker().rate(30.0, (1920, 1080));
    r.last_worker().says("net", "12.4 Mbps");
    for plugin in listed(&r).iter().filter(|p| !NEEDS_MORE.iter().any(|(n, _)| n == p)) {
        match something_on(plugin) {
            Some(cfg) => set(&r, plugin, &cfg),
            None => r.w.switch_from_bar(plugin, true),
        }
    }
    let chips_shown = |width: f32| -> usize {
        r.w.ui.window().set_size(slint::LogicalSize::new(width, 800.0));
        settle(&r);
        let bar_top = 800.0 - 40.0;
        let titles: Vec<String> = r.rows("on-chips").iter().map(|c| c["name"].clone()).collect();
        let boxes: Vec<(String, f32, f32)> = r.w.ui.root_element().query_descendants().match_accessible_role(AccessibleRole::Button).find_all().into_iter()
            .filter(|e| e.absolute_position().y >= bar_top && e.size().width > 1.0 && e.computed_opacity() > 0.0)
            .map(|e| (e.accessible_label().unwrap_or_default().to_string(), e.absolute_position().x, e.absolute_position().x + e.size().width)).collect();
        for (i, a) in boxes.iter().enumerate() {
            assert!(a.2 <= width + 0.5, "{a:?} at {width}");
            for b in &boxes[i + 1..] {
                assert!(a.2 <= b.1 + 0.5 || b.2 <= a.1 + 0.5, "{a:?} over {b:?} at {width}");
            }
        }
        boxes.iter().filter(|b| titles.contains(&b.0)).count()
    };
    let all = chips(&r).len();
    let shown: Vec<usize> = [2600.0, 1380.0, 1000.0, 700.0, 560.0].into_iter().map(chips_shown).collect();
    assert_eq!((shown[0], shown[1]), (all, all), "{shown:?}");
    assert!(shown.windows(2).all(|w| w[0] >= w[1]) && shown[4] < all, "{shown:?}");
}

#[test]
fn cards_for_every_camera_say_so_while_several_stream() {
    let r = window("whats-on-cameras", &["pixel", "oneplus"]);
    // Every card in view: what is scrolled away isn't found
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 9000.0));
    settle(&r);
    let tags = |r: &Rig| ElementHandle::find_by_accessible_label(&r.w.ui, "All cameras").count();
    assert_eq!(tags(&r), 0, "one camera");
    r.w.switch_from_bar("privacy_blur", true);
    r.w.switch_from_bar("name_tag", true);
    r.add("oneplus");
    settle(&r);
    assert!(r.flag("several-cameras"));
    assert_eq!(tags(&r), 3, "Privacy blur, 3D and One picture");
    assert!(!r.text("on-camera").is_empty(), "the list says whose rows come first");
    assert_eq!(chips(&r).last().unwrap(), "privacy_blur", "what goes for every camera comes last");
}
