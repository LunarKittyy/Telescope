//! Edit buttons: everything in the window's three bars can be hidden or says why it stays, also a button nobody thought of here, and what's hidden
//! goes, comes back and keeps working through its shortcut.
use crate::plugin_removal::every_plugin_on;
use crate::rig::Rig;
use crate::stand_ins::OneCamera;

use i_slint_backend_testing::{ElementHandle, ElementRoot};
use serde_json::{json, Value};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::ComponentHandle;
use slint_interpreter::Value as SValue;
use std::sync::Arc;
use telescope_core::event::Event;
use telescope_core::load::{Load, Part as LoadPart, PartLoad};
use telescope_shell::controls::{self, Control};
use telescope_shell::offscreen;
use telescope_shell::plugins::{in_order, ORDER};

/// Controls of the bars that are no part of their own, with why.
const NO_PART: &[(&str, &str)] = &[
    ("More", "holds the pins that didn't fit and goes with them"),
    ("On air", "only there while the sign is lit"),
    ("Adjusting", "only there while something is turned down"),
    ("Update", "only there while an update waits"),
];

fn window(name: &str, extra: Value) -> Rig {
    let mut seed = json!({"plugins": {"on": ORDER}, "plugin_configs": {"mcp": {"enabled": true}, "connection": {"phones": [{"id": "pixel", "name": "Pixel", "token": "t", "ips": ["10.0.0.2"], "cert_sha256": "ab".repeat(32)}], "selected_phone": "pixel"}}});
    seed.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let r = Rig::seeded_on_bus(name, seed, |link, bus| in_order(every_plugin_on(bus, Arc::new(OneCamera), link.clone())));
    resize(&r, 1380.0);
    r.w.ui.show().unwrap();
    r.start();
    r.last_worker().running("Telescope", (1920, 1080), 30);
    r.last_worker().says("ok", "Streaming");
    r.last_worker().rate(30.0, (1920, 1080));
    r.last_worker().says("net", "12.4 Mbps");
    r.w.switch_from_bar("name_tag", true);
    settle(&r);
    r
}

fn resize(r: &Rig, width: f32) {
    r.w.ui.window().set_size(slint::LogicalSize::new(width, 900.0));
    settle(r);
}

fn settle(r: &Rig) {
    for _ in 0..12 {
        r.tick(50);
        offscreen::redraw(r.w.ui.window());
        r.w.process();
    }
}

fn key(r: &Rig, key: Key) {
    r.w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    r.w.ui.window().dispatch_event(WindowEvent::KeyReleased { text: key.into() });
    settle(r);
}

fn click(r: &Rig, x: f32, y: f32, button: PointerEventButton) {
    let position = slint::LogicalPosition::new(x, y);
    for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
        r.w.ui.window().dispatch_event(event);
    }
    settle(r);
}

/// A row of the overlay's list: id, name, whether it can be hidden, what its tooltip adds, whether it's hidden, and its box.
#[derive(Clone, Debug)]
struct Part { id: String, name: String, can: bool, detail: String, hidden: bool, x: f32, y: f32, w: f32, h: f32 }

impl Part {
    fn holds(&self, c: &Control) -> bool {
        let (x, y) = (c.x + c.width / 2.0, c.y + c.height / 2.0);
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

fn parts(r: &Rig) -> Vec<Part> {
    let n = |v: &str| v.parse::<f32>().unwrap();
    r.rows("edit-parts").into_iter().map(|p| Part { id: p["id"].clone(), name: p["name"].clone(), can: p["can"] == "true", detail: p["detail"].clone(), hidden: p["hidden"] == "true", x: n(&p["x"]), y: n(&p["y"]), w: n(&p["w"]), h: n(&p["h"]) }).collect()
}

fn part(r: &Rig, id: &str) -> Part {
    parts(r).into_iter().find(|p| p.id == id).unwrap_or_else(|| panic!("no {id} in {:?}", parts(r)))
}

fn click_part(r: &Rig, id: &str) {
    let p = part(r, id);
    click(r, p.x + p.w / 2.0, p.y + p.h / 2.0, PointerEventButton::Left);
}

/// The controls of the window itself (not of what lies over it) someone can press.
fn pressable(r: &Rig) -> Vec<Control> {
    controls::of(r.w.ui.window()).into_iter().filter(|c| c.layer == 0 && ["button", "switch", "combobox", "checkbox", "slider"].contains(&c.role.as_str())).collect()
}

fn there(r: &Rig, name: &str) -> bool {
    pressable(r).iter().any(|c| c.text == name && (c.y < 60.0 || c.y > 400.0))
}

fn edit(r: &Rig) {
    r.w.edit_buttons();
    settle(r);
    assert!(r.w.editing_buttons());
}

fn done(r: &Rig) {
    key(r, Key::Escape);
    assert!(!r.w.editing_buttons());
}

#[test]
fn everything_in_the_bars_can_be_hidden_or_says_why_it_stays() {
    let r = window("edit-buttons-all", json!({}));
    edit(&r);
    let (bars, parts): (Vec<Part>, Vec<Part>) = parts(&r).into_iter().partition(|p| p.name.is_empty());
    assert_eq!(bars.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["bar:header", "bar:preview", "bar:status"]);
    let buttons: Vec<Control> = pressable(&r).into_iter().filter(|c| bars.iter().any(|b| b.holds(c))).collect();
    assert!(buttons.len() > 12, "{buttons:?}");
    let lost: Vec<String> = buttons.iter().filter(|c| !parts.iter().any(|p| p.holds(c)) && !NO_PART.iter().any(|(n, _)| *n == c.text))
        .map(|c| format!("{} ({}) is in a bar and Edit buttons doesn't know it: put it in a ButtonSlot, with `stays` if it can't be hidden or `comes-up` if it's only there when it matters", c.text, c.kind)).collect();
    assert!(lost.is_empty(), "\n{}", lost.join("\n"));
    let staying: Vec<&str> = parts.iter().filter(|p| !p.can).map(|p| p.id.as_str()).collect();
    assert_eq!(staying, ["connection.source", "settings", "start"], "a new one here needs a good reason");
    assert!(parts.iter().all(|p| p.can || !p.detail.is_empty()), "and says it");
    let mut ids: Vec<&str> = parts.iter().map(|p| p.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), parts.len(), "two parts with one id");
}

#[test]
fn a_hidden_button_goes_and_comes_back_and_nothing_under_the_overlay_is_pressed() {
    let r = window("edit-buttons-hide", json!({}));
    let sources = |r: &Rig| pressable(r).into_iter().find(|c| c.text == "Sources" && c.y < 60.0).map(|c| c.x);
    let presets = |r: &Rig| pressable(r).into_iter().find(|c| c.text == "Presets").map(|c| c.x).unwrap();
    let (before, at) = (presets(&r), sources(&r).unwrap());
    edit(&r);
    click_part(&r, "connection.sources");
    assert!(part(&r, "connection.sources").hidden);
    assert_eq!(presets(&r), before, "nothing moves while editing");
    click_part(&r, "start");
    assert_eq!(r.streaming().len(), 1, "the stream goes on");
    assert!(!part(&r, "start").hidden);
    done(&r);
    assert_eq!((sources(&r), presets(&r)), (None, at), "Presets takes its place");
    edit(&r);
    assert!(part(&r, "connection.sources").hidden, "it's back as a ghost");
    click_part(&r, "connection.sources");
    done(&r);
    assert_eq!((sources(&r), presets(&r)), (Some(at), before));
}

#[test]
fn the_keyboard_alone_hides_shows_and_leaves() {
    let r = window("edit-buttons-keys", json!({}));
    telescope_shell::input::focus_key(&r.w.ui);
    edit(&r);
    let mut reached = Vec::new();
    for _ in 0..parts(&r).len() + 4 {
        key(&r, Key::Tab);
        let Some((x, y, w, h)) = telescope_shell::input::focused_box(&r.w.ui) else { continue };
        if let Some(p) = parts(&r).into_iter().find(|p| !p.name.is_empty() && (p.x - x).abs() < 1.0 && (p.y - y).abs() < 1.0 && (p.w - w).abs() < 1.0 && (p.h - h).abs() < 1.0) {
            if p.id == "presets" && !reached.contains(&p.id) {
                let said = || controls::of(r.w.ui.window()).into_iter().find(|c| c.layer > 0 && c.text == "Presets").unwrap();
                assert_eq!((said().role.as_str(), said().checked), ("switch", Some(true)));
                key(&r, Key::Space);
                assert_eq!(said().checked, Some(false), "a screen reader hears that it's off");
            }
            reached.push(p.id);
        }
    }
    for p in parts(&r).iter().filter(|p| !p.name.is_empty()) {
        assert_eq!(reached.contains(&p.id), p.can, "Tab stops at what can be hidden: {} in {reached:?}", p.id);
    }
    done(&r);
    assert!(!there(&r, "Presets"));
}

#[test]
fn what_tells_people_something_is_there_even_when_it_is_hidden() {
    let r = window("edit-buttons-speaks", json!({"hidden_parts": ["preview.show", "preview.camera", "gone_plugin", "settings", "start"]}));
    assert!(!there(&r, "Hide") && !there(&r, "Device camera"), "both are hidden");
    assert!(r.streaming().len() == 1 && pressable(&r).iter().any(|c| c.text == "Stop streaming") && there(&r, "Settings"), "these stay, whatever a settings file says");
    let run = |id: &str| {
        let mut st = r.w.state.borrow_mut();
        let i = st.index("preview").unwrap();
        st.call(i, |p, host| p.run_action(host, id, &json!({})));
        drop(st);
        r.w.process();
        settle(&r);
    };
    run("show_hide");
    assert!(pressable(&r).iter().any(|c| c.text == "Show"), "the shortcut works, and the button is back while the preview is off");
    run("show_hide");
    assert!(!pressable(&r).iter().any(|c| c.text == "Show"));
    r.w.hide_part("cameras", true);
    r.skip(5000);
    let saved = r.w.state.borrow().file.load()["hidden_parts"].clone();
    assert!(saved.as_array().unwrap().contains(&json!("gone_plugin")), "one of a plugin that's gone is kept: {saved}");
    edit(&r);
    assert!(r.text("edit-hidden-text").starts_with("3 hidden"), "only what's a ghost now counts: {}", r.text("edit-hidden-text"));
    let _ = r.w.ui.invoke("edit-show-all", &[]);
    done(&r);
    r.skip(5000);
    assert!(r.w.state.borrow().file.load().get("hidden_parts").is_none(), "Show everything leaves nothing behind");
}

#[test]
fn a_pin_is_hidden_and_its_star_brings_it_back() {
    let r = window("edit-buttons-pins", json!({}));
    let mut snapshot = telescope_core::stats::Snapshot::default();
    snapshot.app.load = Some(Load { percent: 45, limit: LoadPart::Card, parts: vec![PartLoad { part: LoadPart::Card, percent: 45 }] });
    r.emit(Event::StatsUpdated { snapshot });
    r.w.process();
    settle(&r);
    let pinned = |r: &Rig| r.w.state.borrow().bar.pinned();
    for id in ["load", "fps", "throughput"] {
        assert!(pinned(&r).iter().any(|p| p == id), "{id}");
        edit(&r);
        let name = part(&r, &format!("pin.{id}")).name;
        click_part(&r, &format!("pin.{id}"));
        done(&r);
        assert!(!there(&r, &name) && !pinned(&r).iter().any(|p| p == id), "{name}");
        r.w.state.borrow_mut().pin_to_bar(id, true);
        r.w.process();
        settle(&r);
        assert!(there(&r, &name), "{name}");
        assert_eq!(r.w.state.borrow().bar.persisted().1, ["load", "fps", "throughput"], "where it was");
    }
}

/// The eye sticks out over the top of what it belongs to, and that part of it works too.
#[test]
fn a_click_on_the_eye_itself_counts() {
    let r = window("edit-buttons-eye", json!({}));
    edit(&r);
    for (id, right) in [("pin.throughput", 12.0), ("active-cards", 6.0), ("plugins", 6.0), ("preview.show", 6.0)] {
        for hidden in [true, false] {
            let p = part(&r, id);
            let pins: Vec<f32> = parts(&r).iter().map(|p| p.x).collect();
            click(&r, p.x + p.w - right, p.y - 3.0, PointerEventButton::Left);
            assert_eq!(part(&r, id).hidden, hidden, "{p:?}");
            assert_eq!(parts(&r).iter().map(|p| p.x).collect::<Vec<_>>(), pins, "nothing moves");
        }
    }
}

#[test]
fn the_window_never_has_to_grow_for_the_ghosts() {
    let r = window("edit-buttons-narrow", json!({"hidden_parts": ["connection.sources", "presets", "plugins", "cameras", "mcp"]}));
    let least = |r: &Rig| match r.w.ui.get_property("narrowest") { Ok(SValue::Number(n)) => n, v => panic!("{v:?}") };
    for width in [1380.0, 760.0, 560.0f32] {
        resize(&r, width);
        let before = least(&r);
        edit(&r);
        assert!((least(&r) - before).abs() < 1.0, "{before} became {} at {width}", least(&r));
        let start = part(&r, "start");
        assert!(start.x + start.w <= width.max(before as f32) + 0.5, "{start:?} at {width}");
        done(&r);
    }
}

#[test]
fn a_right_click_on_a_button_or_on_empty_room_leads_there() {
    let r = window("edit-buttons-menu", json!({}));
    let (presets, stop) = (pressable(&r).into_iter().find(|c| c.text == "Presets").unwrap(), pressable(&r).into_iter().find(|c| c.text == "Stop streaming").unwrap());
    let (throughput, active) = (pressable(&r).into_iter().find(|c| c.text == "Throughput").unwrap(), pressable(&r).into_iter().find(|c| c.text == "1 on").unwrap());
    let middle = |c: &Control| (c.x + c.width / 2.0, c.y + c.height / 2.0);
    for (what, (x, y)) in [("a button", middle(&presets)), ("one that stays", middle(&stop)), ("the header", (700.0, 8.0)), ("the status bar", (900.0, 895.0)), ("a pin", middle(&throughput)), ("the active cards", middle(&active))] {
        click(&r, x, y, PointerEventButton::Right);
        let row = controls::of(r.w.ui.window()).into_iter().find(|c| c.layer > 0 && c.text == "Edit buttons").unwrap_or_else(|| panic!("no menu on {what}"));
        click(&r, row.x + row.width / 2.0, row.y + row.height / 2.0, PointerEventButton::Left);
        assert!(r.w.editing_buttons(), "from {what}");
        done(&r);
    }
    assert_eq!(r.streaming().len(), 1);
}

/// Up to 5.4 the active cards had a switch in Settings, saved by itself.
#[test]
fn active_cards_hidden_before_the_update_stay_hidden_and_have_an_eye() {
    let r = window("edit-buttons-active", json!({"active_cards": false}));
    let chip = |r: &Rig| pressable(r).iter().any(|c| c.text == "Name tag" && c.y > 860.0);
    assert!(!chip(&r), "still hidden");
    edit(&r);
    assert!(part(&r, "active-cards").hidden && chip(&r), "a ghost");
    r.w.switch_from_bar("name_tag", false);
    settle(&r);
    click_part(&r, "active-cards");
    assert!(!part(&r, "active-cards").hidden, "also with nothing on");
    click_part(&r, "active-cards");
    done(&r);
    r.skip(5000);
    let saved = r.w.state.borrow().file.load();
    assert_eq!((saved.get("active_cards"), &saved["hidden_parts"]), (None, &json!(["active-cards"])));
    r.w.switch_from_bar("name_tag", true);
    settle(&r);
    assert!(!chip(&r));
    edit(&r);
    click_part(&r, "active-cards");
    done(&r);
    assert!(chip(&r), "and back");
}

/// Whatever is on screen, hiding every button and showing them again leaves the cards where they were.
#[test]
fn no_card_moves_or_changes_its_height() {
    let r = window("edit-buttons-cards", json!({}));
    let cards = |r: &Rig| -> Vec<String> {
        // One look through the window for all of them
        let card = |e: &ElementHandle| e.id().is_some_and(|id| id.strip_prefix("TelescopeWindow::p").is_some_and(|n| n.parse::<u32>().is_ok()));
        r.w.ui.root_element().query_descendants().match_predicate(card).find_all().iter().map(|e| format!("{:?} {:?}", e.absolute_position(), e.size())).collect()
    };
    let before = cards(&r);
    assert!(before.len() > 5);
    edit(&r);
    assert_eq!(cards(&r), before, "while editing");
    for p in parts(&r).into_iter().filter(|p| p.can) {
        r.w.hide_part(&p.id, true);
    }
    done(&r);
    assert_eq!(cards(&r), before, "with everything hidden");
}

/// A plugin that stops takes its button along, ghost and all.
#[test]
fn a_plugin_that_stops_leaves_no_ghost() {
    let r = window("edit-buttons-stopped", json!({"hidden_parts": ["presets"]}));
    // The only header widget with this property
    let id = (0..80).map(|i| format!("h{i}")).find(|id| r.w.ui.get_property(&format!("{id}-longest")).is_ok()).unwrap();
    edit(&r);
    assert!(part(&r, "presets").hidden);
    let _ = r.w.ui.set_property(&format!("{id}-visible"), SValue::Bool(false));
    settle(&r);
    assert!(!parts(&r).iter().any(|p| p.id == "presets"));
    assert!(r.text("edit-hidden-text").starts_with("Click"), "{}", r.text("edit-hidden-text"));
}
