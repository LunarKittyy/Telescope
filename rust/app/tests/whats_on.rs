//! The list of what's on in the status bar: every plugin with a card is in it or says here why not, switching off and on again brings everything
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
        "background" => json!({"mode": "blur"}),
        "privacy_blur" => json!({"on": true}),
        "colour_grading" => json!({"on": true, "saturation": 1.4}),
        "filters" => json!({"on": true, "clarity": 40}),
        "fun_pack" => json!({"effect": "vhs"}),
        "cinema" => json!({"zebras": true, "guides": "thirds"}),
        "notes" => json!({"text": "Hello", "sets": [{"name": "One", "text": "Hello"}]}),
        _ => return None,
    })
}

/// Can't be switched on in this test, with why.
const NEEDS_MORE: &[(&str, &str)] = &[("stargazer", "it needs pictures from a phone, see stargazer_tests"), ("notes", "it needs a phone that answers, see notes_tests")];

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

/// A row of the open list, where it is in the window.
fn in_list(r: &Rig, name: &str) -> telescope_shell::controls::Control {
    telescope_shell::controls::of(r.w.ui.window()).into_iter().find(|c| c.layer > 0 && c.text == name).unwrap_or_else(|| panic!("no {name} in the list"))
}

/// The bar as full as it gets: the stream's numbers and every effect on.
fn everything_on(r: &Rig) {
    r.last_worker().running("Telescope", (1920, 1080), 30);
    r.last_worker().rate(30.0, (1920, 1080));
    r.last_worker().says("net", "12.4 Mbps");
    for plugin in listed(r).iter().filter(|p| !NEEDS_MORE.iter().any(|(n, _)| n == p)) {
        match something_on(plugin) {
            Some(cfg) => set(r, plugin, &cfg),
            None => r.w.switch_from_bar(plugin, true),
        }
    }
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

/// The settings of a plugin as the settings file has them, once the save that's due was made.
fn saved(r: &Rig, plugin: &str) -> Value {
    r.skip(5000);
    let cfg = r.w.state.borrow().file.load();
    let kept = &cfg["devices"]["pixel"]["plugin_configs"][plugin];
    if kept.is_null() { cfg["plugin_configs"][plugin].clone() } else { kept.clone() }
}

#[test]
fn blur_now_is_kept_over_a_restart_both_ways() {
    let r = window("whats-on-blur-now", &["pixel"]);
    let now = |r: &Rig| {
        let mut st = r.w.state.borrow_mut();
        let i = st.index("privacy_blur").unwrap();
        st.call(i, |p, host| p.run_action(host, "privacy_blur.now", &json!({})));
        drop(st);
        r.w.process();
    };
    now(&r);
    assert_eq!(saved(&r, "privacy_blur")["now"], true, "the card's own button");
    r.w.switch_from_bar("privacy_blur", false);
    assert_ne!(saved(&r, "privacy_blur")["now"], true);
    r.w.switch_from_bar("privacy_blur", true);
    let kept = saved(&r, "privacy_blur");
    assert_eq!((&kept["now"], kept["on"] == true), (&json!(true), false), "and the automatic one stays off");
}

#[test]
fn what_something_else_switched_off_comes_back_as_it_was_too() {
    let r = window("whats-on-elsewhere", &["pixel"]);
    for (plugin, on, off) in [
        ("background", json!({"mode": "picture"}), json!({"mode": "off"})),
        ("fun_pack", json!({"effect": "vhs"}), json!({"effect": "off"})),
        ("cinema", json!({"zebras": true, "guides": "thirds"}), json!({"zebras": false, "guides": "off"})),
        ("privacy_blur", json!({"on": true}), json!({"on": false})),
        ("filters", json!({"on": true, "clarity": 40}), json!({"clarity": 0})),
        ("colour_grading", json!({"on": true, "saturation": 1.4}), json!({"saturation": 1.0})),
    ] {
        set(&r, plugin, &on);
        let before = r.w.state.borrow().plugin_config(plugin);
        assert_eq!(rows(&r), [(plugin.to_string(), true)]);
        set(&r, plugin, &off);
        assert_eq!(rows(&r), [(plugin.to_string(), false)], "{plugin} is still listed");
        r.w.switch_from_bar(plugin, true);
        assert_eq!(r.w.state.borrow().plugin_config(plugin), before, "{plugin} came back different");
        r.w.switch_from_bar(plugin, false);
        let _ = r.w.ui.invoke("on-opening", &[]);
    }
}

#[test]
fn nothing_of_one_camera_comes_back_on_another() {
    let r = window("whats-on-two", &["pixel", "oneplus"]);
    r.add("oneplus");
    r.last_worker().says("ok", "Streaming");
    settle(&r);
    let show = |id: &str| {
        r.w.with_flow(|flow, host| flow.focus_stream(host, id));
        assert_eq!(r.shown().as_deref(), Some(id));
    };
    let mode = |r: &Rig| r.w.state.borrow().plugin_config("background").unwrap()["mode"].clone();
    show("pixel");
    set(&r, "background", &json!({"mode": "picture"}));
    r.w.switch_from_bar("background", false);
    show("oneplus");
    settle(&r);
    assert!(rows(&r).is_empty(), "the other camera's list: {:?}", rows(&r));
    set(&r, "background", &json!({"mode": "blur"}));
    r.w.switch_from_bar("background", false);
    show("pixel");
    settle(&r);
    assert_eq!((rows(&r), mode(&r)), (vec![], json!("off")));
    // Even a click that was on its way
    r.w.switch_from_bar("background", true);
    assert_eq!(mode(&r), "off");
}

/// Every control of the bar's list, and the two tags, has a tooltip with more than its label.
#[test]
fn everything_new_has_a_tooltip() {
    let r = window("whats-on-tips", &["pixel", "oneplus"]);
    r.add("oneplus");
    r.w.switch_from_bar("name_tag", true);
    set(&r, "privacy_blur", &json!({"on": true}));
    settle(&r);
    let at = |label: &str, role: AccessibleRole| {
        let e = r.w.ui.root_element().query_descendants().match_accessible_role(role).find_all().into_iter().find(|e| e.accessible_label().as_deref() == Some(label)).unwrap_or_else(|| panic!("no {label}"));
        slint::LogicalPosition::new(e.absolute_position().x + 6.0, e.absolute_position().y + e.size().height / 2.0)
    };
    // Where the tip points, for the pop-ups too
    let points_at = |position: slint::LogicalPosition| {
        let get = |name: &str| match r.w.ui.get_global_property("Tips", name) { Ok(slint_interpreter::Value::Number(n)) => n as f32, v => panic!("{name}: {v:?}") };
        let (x, y, w, h) = (get("ax"), get("ay"), get("aw"), get("ah"));
        assert!((x..=x + w).contains(&position.x) && (y..=y + h).contains(&position.y), "{position:?} isn't in {:?}", (x, y, w, h));
    };
    let tip = |position| {
        r.w.ui.window().dispatch_event(WindowEvent::PointerMoved { position: slint::LogicalPosition::new(700.0, 5.0) });
        settle(&r);
        r.w.ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        r.skip(1500);
        settle(&r);
        assert_eq!(r.w.ui.get_global_property("Tips", "shown"), Ok(slint_interpreter::Value::Bool(true)));
        points_at(position);
        let get = |name: &str| match r.w.ui.get_global_property("Tips", name) { Ok(slint_interpreter::Value::String(s)) => s.to_string(), v => panic!("{name}: {v:?}") };
        (get("says"), get("detail"))
    };
    assert_eq!(tip(at("2 on", AccessibleRole::Button)).0, "Active cards");
    assert_eq!(tip(at("Name tag", AccessibleRole::Button)).0, "Go to its card");
    let _ = r.w.ui.invoke("open-whats-on", &[]);
    settle(&r);
    let row = in_list(&r, "Name tag");
    let middle = row.y + row.height / 2.0;
    assert_eq!(tip(slint::LogicalPosition::new(row.x + 40.0, middle)).0, "Go to its card", "a row of the list");
    assert_eq!(tip(slint::LogicalPosition::new(row.x + row.width - 25.0, middle)).0, "Switch off");
    key(&r, Key::Escape);
    click_first(&r, "2 on", slint::platform::PointerEventButton::Right);
    let hide = in_list(&r, "Hide active cards");
    let (says, detail) = tip(slint::LogicalPosition::new(hide.x + 20.0, hide.y + 10.0));
    assert!(says == "Hide active cards" && detail.contains("Settings"), "{says}: {detail}");
    key(&r, Key::Escape);
    r.w.go_to_card("privacy_blur");
    settle(&r);
    let (says, detail) = tip(at("All cameras", AccessibleRole::Text));
    assert!(says == "All cameras" && detail.contains("the camera you're viewing"), "{says}: {detail}");
    let (says, detail) = tip(at("All phones", AccessibleRole::Text));
    assert!(says == "All phones" && !detail.is_empty(), "{says}: {detail}");
    // Too narrow for the names and for every icon
    everything_on(&r);
    let more = |r: &Rig| ElementHandle::find_by_accessible_label(&r.w.ui, "More").next().is_some();
    let narrow = (560..1380).step_by(40).find(|width| {
        r.w.ui.window().set_size(slint::LogicalSize::new(*width as f32, 800.0));
        settle(&r);
        more(&r)
    });
    assert!(narrow.is_some(), "a width where some icons don't fit");
    let (first, on) = (r.rows("on-chips")[0].clone(), chips(&r).len());
    assert_eq!(tip(at(&first["name"], AccessibleRole::Button)).0, first["name"]);
    let (says, detail) = tip(at("More", AccessibleRole::Button));
    assert!(says == "More" && detail.split(", ").count() > 0 && detail.split(", ").count() < on, "{says}: {detail}");
}

#[test]
fn a_click_opens_the_card_and_brings_it_into_view() {
    let r = window("whats-on-goes", &["pixel"]);
    set(&r, "privacy_blur", &json!({"on": true}));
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
fn a_click_on_a_row_goes_to_its_card_and_one_on_its_switch_does_not() {
    let r = window("whats-on-clicks", &["pixel"]);
    r.w.switch_from_bar("name_tag", true);
    r.w.switch_from_bar("qr_reader", true);
    settle(&r);
    let _ = r.w.ui.invoke("open-whats-on", &[]);
    settle(&r);
    let click = |dx: f32, from_right: bool| {
        let row = in_list(&r, "Name tag");
        let position = slint::LogicalPosition::new(if from_right { row.x + row.width - dx } else { row.x + dx }, row.y + row.height / 2.0);
        let button = slint::platform::PointerEventButton::Left;
        for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
            r.w.ui.window().dispatch_event(event);
        }
        settle(&r);
    };
    click(25.0, true);
    assert!(rows(&r).contains(&("name_tag".into(), false)), "its switch: {:?}", rows(&r));
    click(25.0, true);
    assert!(rows(&r).contains(&("name_tag".into(), true)));
    let in_view = |r: &Rig| r.w.card_rect("name_tag").is_some();
    assert!(!in_view(&r), "still further down");
    // On its name
    click(40.0, false);
    assert!(in_view(&r));
}

/// What Tab stops at that belongs to the active cards.
fn stops(r: &Rig) -> Vec<String> {
    telescope_shell::walk::walk(&r.w.ui).stops.into_iter().filter(|s| s.contains(" on\"") || s.contains("Active cards")).collect()
}

fn bar_free(r: &Rig) -> f32 {
    match r.w.ui.get_property("bar-free") { Ok(slint_interpreter::Value::Number(n)) => n as f32, v => panic!("{v:?}") }
}

/// Where the pins are: id, x and width.
fn pins(r: &Rig) -> Vec<(String, String, String)> {
    r.rows("bar-pins").iter().map(|p| (p["id"].clone(), p["x"].clone(), p["w"].clone())).collect()
}

/// A press and release on the bar's first active card, with this button.
fn click_first(r: &Rig, label: &str, button: slint::platform::PointerEventButton) {
    let at = telescope_shell::controls::of(r.w.ui.window()).into_iter().rfind(|c| c.text == label).unwrap_or_else(|| panic!("no {label}"));
    let position = slint::LogicalPosition::new(at.x + 12.0, at.y + at.height / 2.0);
    for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
        r.w.ui.window().dispatch_event(event);
    }
    settle(r);
}

#[test]
fn hidden_in_settings_they_leave_the_bar_to_the_pins() {
    let r = window("whats-on-hidden", &["pixel"]);
    r.w.ui.window().set_size(slint::LogicalSize::new(560.0, 800.0));
    settle(&r);
    let before = pins(&r);
    everything_on(&r);
    settle(&r);
    assert!(bar_free(&r) > 0.0 && stops(&r).len() == 2, "{:?}", stops(&r));
    // The switch in Settings, under Layout
    telescope_shell::settings::open(&r.w, "general");
    let settings = telescope_shell::settings::current().expect("the settings window");
    settings.ui.window().set_size(slint::LogicalSize::new(940.0, 9000.0));
    settle(&r);
    let switch = || ElementHandle::find_by_accessible_label(&settings.ui, "Active cards").find(|e| e.accessible_checkable() == Some(true)).expect("its switch");
    let show = |on: bool| {
        assert_eq!(switch().accessible_checked(), Some(!on));
        switch().invoke_accessible_default_action();
        assert_eq!(switch().accessible_checked(), Some(on));
    };
    let on = chips(&r);
    // Even with the list open
    let _ = r.w.ui.invoke("open-whats-on", &[]);
    settle(&r);
    show(false);
    assert!(chips(&r).is_empty() && rows(&r).is_empty(), "at once");
    settle(&r);
    assert!(!telescope_shell::controls::of(r.w.ui.window()).iter().any(|c| c.layer > 0), "the list has closed");
    assert_eq!((stops(&r), bar_free(&r)), (vec![], 0.0));
    let alone = pins(&r);
    assert_eq!(alone.iter().map(|p| &p.0).collect::<Vec<_>>(), before.iter().map(|p| &p.0).collect::<Vec<_>>());
    // Nothing is read for them: what a card does now leaves no trace
    r.w.switch_from_bar("name_tag", false);
    settle(&r);
    assert!(r.w.state.borrow().whats_on.camera().is_none() && r.w.state.borrow().whats_on.rows().is_empty());
    assert_eq!(pins(&r), alone);
    show(true);
    assert_eq!(chips(&r), on.into_iter().filter(|c| c != "name_tag").collect::<Vec<_>>(), "back at once, as things are now");
    settle(&r);
    assert!(bar_free(&r) > 0.0);
    // Hidden from the bar, the switch goes with it
    r.w.show_active_cards(false);
    assert_eq!(switch().accessible_checked(), Some(false));
    telescope_shell::settings::forget();
}

/// The status text stays whole while there is a pin left to fold.
#[test]
fn a_warning_stays_readable_in_a_narrow_window() {
    use telescope_core::bar::BarStat;
    let r = window("whats-on-warning", &["pixel"]);
    everything_on(&r);
    let stats: Vec<BarStat> = (0..9).map(|i| BarStat::new(&format!("probe.{i}"), &format!("Number {i}"), "gauge", "29.4 fps")).collect();
    {
        let mut st = r.w.state.borrow_mut();
        st.bar.offer("probe", &stats);
        for (i, stat) in stats.iter().enumerate() {
            st.bar.pin(&stat.id, true);
            if i % 3 == 0 {
                st.bar.drag_start(&stat.id);
                st.bar.drag_to(&stat.id, 1.0);
                st.bar.drag_end(&stat.id);
            }
        }
    }
    for (width, text) in [(760.0, "The phone is getting too hot"), (760.0, "Lost the connection to the phone"), (560.0, "No picture from the phone yet"), (1380.0, "The phone is getting too hot")] {
        r.w.ui.window().set_size(slint::LogicalSize::new(width, 800.0));
        // It stands in the camera's place
        r.last_worker().says("warn", text);
        r.pump();
        settle(&r);
        assert!(r.flag("bar-status-shown") && r.text("status") == text, "{:?}", (r.text("status"), r.text("status-camera")));
        let count = |state: &str| r.rows("bar-pins").iter().filter(|p| p["state"] == state).count();
        let (shown, folded) = (count("0"), count("1"));
        assert!(!r.flag("bar-word-cut"), "{text} is cut at {width} with {shown} pins beside it");
        let word = ElementHandle::find_by_accessible_label(&r.w.ui, text).next().unwrap_or_else(|| panic!("no {text}"));
        let end = word.absolute_position().x + word.size().width;
        let button = format!("{} on", chips(&r).len());
        let next = telescope_shell::controls::of(r.w.ui.window()).into_iter().rfind(|c| c.text == button).unwrap();
        assert!(end <= next.x + 0.5, "{text} ends at {end}, the button starts at {}", next.x);
        assert!(shown + folded >= stats.len() && (width > 1000.0 || folded > 3) && (width < 1000.0 || shown > 5), "{shown} pins shown and {folded} folded at {width}");
    }
}

/// The One picture tile beside the bar: the active cards are still those of the camera the cards show.
#[test]
fn one_picture_leaves_the_active_cards_to_the_shown_camera() {
    let r = window("whats-on-picture", &["pixel", "oneplus"]);
    r.add("oneplus");
    r.last_worker().says("ok", "Streaming");
    settle(&r);
    r.w.with_flow(|flow, host| flow.focus_stream(host, "oneplus"));
    r.w.switch_from_bar("name_tag", true);
    let tile = |id: &str, x: f64| json!({"source_id": id, "name": id, "x": x, "y": 0.0, "w": 0.5, "h": 1.0});
    set(&r, "composite", &json!({"on": true, "layout": {"name": "Both", "tiles": [tile("pixel", 0.0), tile("oneplus", 0.5)]}}));
    r.pump();
    settle(&r);
    assert!(r.w.state.borrow().picture.on && r.rows("tiles").iter().any(|t| t["joined"] == "true"), "its tile is there: {:?}", r.rows("tiles"));
    assert_eq!(chips(&r), ["name_tag"], "no chip for the picture itself");
    let heading = r.text("on-camera");
    assert!(!heading.is_empty());
    // Its tile opens the picture's editor over the window, and the cards stay with their camera
    let _ = r.w.ui.invoke("tile-focus", &[slint_interpreter::Value::String("\u{1}picture".into())]);
    settle(&r);
    assert_eq!((r.shown().as_deref(), chips(&r), r.text("on-camera")), (Some("oneplus"), vec!["name_tag".to_string()], heading));
    r.w.switch_from_bar("name_tag", false);
    r.w.with_flow(|flow, host| flow.focus_stream(host, "pixel"));
    settle(&r);
    assert!(chips(&r).is_empty() && rows(&r).is_empty());
}

#[test]
fn a_right_click_or_the_menu_key_hides_them_for_good() {
    let r = window("whats-on-menu", &["pixel"]);
    let setting = |r: &Rig| {
        r.skip(5000);
        r.w.state.borrow().file.load()["active_cards"].clone()
    };
    let show = || {
        r.w.show_active_cards(true);
        settle(&r);
    };
    r.w.switch_from_bar("name_tag", true);
    r.w.switch_from_bar("desk", true);
    settle(&r);
    for label in ["2 on", "Name tag"] {
        click_first(&r, label, slint::platform::PointerEventButton::Right);
        assert_eq!(chips(&r).len(), 2, "the menu only asks");
        click_first(&r, "Hide active cards", slint::platform::PointerEventButton::Left);
        assert_eq!((chips(&r), setting(&r)), (vec![], json!(false)), "{label}");
        show();
        assert_eq!((chips(&r).len(), setting(&r)), (2, Value::Null), "and back");
    }
    // The Menu key, on the button and on the cards
    for stop in 0..2 {
        let first = telescope_shell::controls::of(r.w.ui.window()).into_iter().rfind(|c| c.text == "2 on").unwrap();
        // The cards are the stop after the button and wider than it; both boxes start where the button does
        let on_it = |r: &Rig| telescope_shell::input::focused_box(&r.w.ui).is_some_and(|(x, y, w, _)| (x - first.x).abs() < 1.0 && (y - first.y).abs() < 1.0 && (w > first.width + 1.0) == (stop == 1));
        for _ in 0..1500 {
            telescope_shell::walk::press(&r.w.ui, Key::Tab);
            if on_it(&r) { break; }
        }
        assert!(on_it(&r), "stop {stop}");
        key(&r, Key::Menu);
        let open: Vec<String> = telescope_shell::controls::of(r.w.ui.window()).into_iter().filter(|c| c.layer > 0).map(|c| c.text).collect();
        assert!(open.iter().any(|t| t == "Hide active cards"), "stop {stop}: {open:?}");
        key(&r, Key::Return);
        assert_eq!((chips(&r), setting(&r)), (vec![], json!(false)), "stop {stop}");
        show();
    }
    // After a restart they stay away
    click_first(&r, "2 on", slint::platform::PointerEventButton::Right);
    click_first(&r, "Hide active cards", slint::platform::PointerEventButton::Left);
    assert_eq!(setting(&r), false);
    r.w.state.borrow_mut().hides_active_cards = false;
    r.w.state.borrow_mut().apply_saved_config();
    r.w.switch_from_bar("qr_reader", true);
    settle(&r);
    assert!(r.w.state.borrow().hides_active_cards && chips(&r).is_empty());
}

#[test]
fn the_bar_gives_names_up_first_and_never_covers_a_pin() {
    let r = window("whats-on-room", &["pixel"]);
    everything_on(&r);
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
    set(&r, "privacy_blur", &json!({"on": true}));
    r.w.switch_from_bar("name_tag", true);
    r.add("oneplus");
    settle(&r);
    assert!(r.flag("several-cameras"));
    assert_eq!(tags(&r), 3, "Privacy blur, 3D and One picture");
    assert!(!r.text("on-camera").is_empty(), "the list says whose rows come first");
    assert_eq!(chips(&r).last().unwrap(), "privacy_blur", "what goes for every camera comes last");
}

#[test]
fn a_renamed_camera_has_its_new_name_over_the_active_cards() {
    let r = window("whats-on-renamed", &["pixel", "oneplus"]);
    r.add("oneplus");
    r.last_worker().says("ok", "Streaming");
    r.pump();
    set(&r, "name_tag", &json!({"on": true, "name": "Me"}));
    settle(&r);
    assert_eq!((r.shown().as_deref(), r.text("on-camera").as_str()), (Some("oneplus"), "OnePlus"));
    r.link.rename("oneplus", "Desk");
    r.emit(telescope_core::event::Event::PhonesChanged { count: 2 });
    r.w.process();
    settle(&r);
    assert_eq!(r.text("on-camera"), "Desk");
}
