//! Every optional plugin's card in the real window, with the real Connection and saved phones: each is there and its first switch works, whatever the phone does.
use crate::plugin_removal::every_plugin_on;
use crate::stand_ins::OneCamera;
use crate::rig::{FakeSource, Rig};

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery, ElementRoot};
use serde_json::{json, Value};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use std::sync::Arc;
use telescope_core::event::Event;
use telescope_core::ui::UiEvent;
use telescope_shell::motion::{self, Motion};
use telescope_shell::offscreen;
use telescope_shell::plugins::{in_order, ORDER};

/// Optional plugins with no card while a phone is picked, with why. Any other has to show one.
const NO_CARD: &[(&str, &str)] = &[
    ("spout", "its card is about a Spout sender picked as the source"),
    ("on_air", "it has a tab in Settings"),
    ("mcp", "it has a section in Settings"),
];

/// Cards whose first switch does nothing yet, with why. Any other card's first switch has to reach its plugin.
const NO_SWITCH: &[(&str, &str)] = &[
    ("notes", "Play waits for a script on the phone"),
];

/// Every switch in the window.
fn switches(r: &Rig) -> Vec<ElementHandle> {
    ElementQuery::from_root(&r.w.ui).match_descendants().match_accessible_role(AccessibleRole::Switch).find_all()
}

/// The first of these switches on a plugin's card.
fn first<'a>(r: &Rig, plugin: &str, switches: &'a [ElementHandle]) -> Option<&'a ElementHandle> {
    let (x, y, w, h) = r.w.card_rect(plugin)?;
    let at = |e: &ElementHandle| (e.absolute_position().y, e.absolute_position().x);
    let inside = |e: &&ElementHandle| e.is_valid() && (x..x + w).contains(&at(e).1) && (y..y + h).contains(&at(e).0);
    switches.iter().filter(inside).min_by(|a, b| at(a).partial_cmp(&at(b)).unwrap())
}

/// A real click, which a card that takes none swallows.
fn click(r: &Rig, e: &ElementHandle) {
    let (at, size) = (e.absolute_position(), e.size());
    let position = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    let window = r.w.ui.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    r.w.process();
    r.tick(1000); // what glides after a click is where it stays
}

/// What a plugin knows: its settings and what it writes in diagnostics.
fn knows(r: &Rig, plugin: &str) -> (Option<Value>, Vec<(String, String)>) {
    let state = r.w.state.borrow();
    let slot = &state.slots[state.index(plugin).unwrap()];
    (state.plugin_config(plugin), slot.plugin.as_ref().map(|p| p.diagnostics()).unwrap_or_default())
}

/// What's wrong with the optional cards now, each with when it was.
fn check(r: &Rig, when: &str, wrong: &mut Vec<String>) {
    r.skip(1000);
    let plugins: Vec<String> = r.w.state.borrow().slots.iter().filter(|s| s.info.optional).map(|s| s.info.name.clone()).collect();
    assert!(plugins.len() > 20, "{when}: only {plugins:?} run");
    let all = switches(r);
    for name in &plugins {
        let excused = NO_CARD.iter().any(|(n, _)| n == name);
        if r.w.card_shown(name) == excused {
            wrong.push(format!("{when}: {name}'s card {}", if excused { "shows, drop it from NO_CARD" } else { "isn't there" }));
        }
        if excused || NO_SWITCH.iter().any(|(n, _)| n == name) {
            continue;
        }
        let Some(switch) = first(r, name, &all) else { continue };
        let before = knows(r, name);
        click(r, switch);
        if knows(r, name) == before {
            wrong.push(format!("{when}: {name} never hears its switch {:?}", switch.accessible_label().unwrap_or_default()));
        }
        click(r, switch); // as it was
    }
}

/// A row of the source picker, by its place in the list.
fn pick(r: &Rig, row: usize) {
    let event = UiEvent { ui: "header".into(), callback: "picked".into(), args: vec![json!(row)] };
    let mut state = r.w.state.borrow_mut();
    let at = state.index("connection").unwrap();
    state.call(at, |p, host| p.on_ui(host, &event)).unwrap();
    drop(state);
    r.w.process();
    r.pump();
}

// All of them go through the same evening, and each looks at the cards in one or two of its moments
telescope_core::shares!(every_optional_card_is_there_and_works_with_a_phone: a, b, c, d);

fn every_optional_card_is_there_and_works_with_a_phone(share: telescope_core::testing::Share) {
    const MOMENTS: [&str; 7] = ["at start", "streaming", "with two phones streaming", "after picking the other phone mid-stream", "after the stream",
                                "after picking the first phone again", "back from a browser camera"];
    let mine: Vec<&str> = share.of(MOMENTS).collect();
    let passed = std::cell::Cell::new(0);
    let check = |r: &Rig, when: &str, wrong: &mut Vec<String>| {
        assert_eq!(when, MOMENTS[passed.replace(passed.get() + 1)]);
        if mine.contains(&when) {
            check(r, when, wrong);
        } else {
            r.skip(1000);
        }
    };
    let phone = |id: &str| json!({"id": id, "name": id, "token": "t", "ips": ["10.0.0.2"], "cert_sha256": "ab".repeat(32)});
    let seed = json!({"plugins": {"on": ORDER},
                      "plugin_configs": {"connection": {"phones": [phone("pixel"), phone("oneplus")], "selected_phone": "pixel"}}});
    let r = Rig::seeded_on_bus("cards-with-a-phone", seed, |link, bus| in_order(every_plugin_on(bus, Arc::new(OneCamera), link.clone())));
    r.w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0)); // a card scrolled out of view takes no click
    r.w.ui.show().unwrap();
    r.pump();
    let mut wrong = Vec::new();
    let shown = |id: &str| assert_eq!(r.w.state.borrow().selected.as_deref(), Some(id));

    shown("pixel");
    check(&r, "at start", &mut wrong);
    r.start();
    r.last_worker().says("ok", "Streaming");
    r.pump();
    assert!(r.w.is_streaming());
    check(&r, "streaming", &mut wrong);
    let next = |r: &Rig| r.w.ui.root_element().query_descendants().match_predicate(|e| e.accessible_label().is_some_and(|l| l.starts_with("Now pick Telescope as the camera in your call"))).find_first();
    r.until("the first stream says what's next", |r| {
        r.tick(100);
        next(r).is_some()
    });
    r.skip(1000);
    let picked = next(&r).expect("it stays");
    let (preview, at) = (r.w.card_rect("preview").unwrap(), picked.absolute_position());
    assert!((preview.0..preview.0 + preview.2).contains(&at.x) && (preview.1..preview.1 + preview.3).contains(&at.y), "over the picture, where it moves no card");
    r.add("oneplus");
    check(&r, "with two phones streaming", &mut wrong);
    r.stop(Some("oneplus"));
    r.pump();
    shown("pixel");
    let made = r.workers_made();
    r.pick("oneplus"); // the real link reads Connection's pick
    pick(&r, 1);
    r.until("the other phone's stream", |r| r.workers_made() > made);
    shown("oneplus");
    check(&r, "after picking the other phone mid-stream", &mut wrong);
    r.stop(None);
    r.pump();
    assert!(!r.w.is_streaming());
    check(&r, "after the stream", &mut wrong);

    pick(&r, 0);
    shown("pixel");
    check(&r, "after picking the first phone again", &mut wrong);
    r.offer(FakeSource::new("browser"));
    r.w.emit(Event::SelectSource { source_id: "browser".into() });
    r.pump();
    shown("browser");
    pick(&r, 1);
    shown("oneplus");
    check(&r, "back from a browser camera", &mut wrong);
    assert_eq!(passed.get(), MOMENTS.len());
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// The first phone streams, whatever the last click did, and says this about itself.
fn says(r: &Rig, state: &Value) {
    let up = r.w.streams.flow.borrow().sessions.find(Some("pixel")).is_some_and(|s| s.has_session());
    if !up {
        r.w.stop_all_streams();
        r.pump();
        r.start();
        r.last_worker().says("ok", "Streaming");
        r.pump();
    }
    r.phone_says("pixel", state.clone());
    r.w.process();
}

/// Uses every switch and choice on the cards and names those that end up showing something else than their card holds.
fn disagree(r: &Rig, when: &str, after: &dyn Fn(), wrong: &mut Vec<String>) {
    let look_again = || {
        let Ok(slint_interpreter::Value::Number(count)) = r.w.ui.get_global_property("Answers", "count") else { panic!("no Answers") };
        r.w.ui.set_global_property("Answers", "count", slint_interpreter::Value::Number(count + 1.0)).unwrap();
        r.tick(100);
    };
    for role in [AccessibleRole::Switch, AccessibleRole::RadioButton] {
        let mut all = ElementQuery::from_root(&r.w.ui).match_descendants().match_accessible_role(role).find_all();
        let mut seen = std::collections::BTreeSet::new();
        all.retain(|e| seen.insert(format!("{:?} {:?}", e.accessible_label(), e.absolute_position())));
        let mut used = 0;
        for e in &all {
            if !e.is_valid() || e.accessible_enabled() == Some(false) || e.size().width == 0.0 {
                continue;
            }
            let label = e.accessible_label().unwrap_or_default();
            click(r, e);
            after();
            r.skip(1000);
            let shows = e.is_valid().then(|| e.accessible_checked());
            look_again();
            let holds = e.is_valid().then(|| e.accessible_checked());
            if shows != holds {
                wrong.push(format!("{when}: {role:?} {label:?} shows {shows:?}, its card holds {holds:?}"));
            }
            used += 1;
        }
        assert!(used > 30, "{when}: only {used} {role:?} to use");
    }
}

#[test]
fn a_switch_shows_what_its_card_holds_also_when_the_card_says_no() {
    let phone = |id: &str| json!({"id": id, "name": id, "token": "t", "ips": ["10.0.0.2"], "cert_sha256": "ab".repeat(32)});
    let seed = json!({"plugins": {"on": ORDER},
                      "plugin_configs": {"connection": {"phones": [phone("pixel"), phone("oneplus")], "selected_phone": "pixel"}}});
    let r = Rig::seeded_on_bus("cards-say-no", seed, |link, bus| in_order(every_plugin_on(bus, Arc::new(OneCamera), link.clone())));
    r.w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0));
    r.w.ui.show().unwrap();
    r.pump();
    let mut wrong = Vec::new();
    // A phone that never does what it's asked
    let state: Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/state.json")).unwrap()).unwrap();
    says(&r, &state);
    disagree(&r, "streaming", &|| says(&r, &state), &mut wrong);
    says(&r, &state);
    r.link.hold_wakes(true);
    r.w.with_flow(|flow, host| flow.add_stream(host, "oneplus"));
    r.pump();
    disagree(&r, "while another phone starts", &|| (), &mut wrong);
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// Uses every slider, dial and pad on the cards at once, at one end and then the other: their names, and the ones left showing something else than their card holds.
fn dragged(r: &Rig, after: &dyn Fn()) -> (std::collections::BTreeSet<String>, Vec<String>) {
    let wait = |ms: u64| {
        r.tick(ms);
        offscreen::redraw(r.w.ui.window()); // without this the rows of a card move while they are looked at
        r.w.process();
    };
    let look_again = || {
        for which in ["count", "quiet"] {
            let Ok(slint_interpreter::Value::Number(count)) = r.w.ui.get_global_property("Answers", which) else { panic!("no Answers") };
            r.w.ui.set_global_property("Answers", which, slint_interpreter::Value::Number(count + 1.0)).unwrap();
        }
    };
    let mut all = ElementQuery::from_root(&r.w.ui).match_descendants().match_accessible_role(AccessibleRole::Slider).find_all();
    let mut seen = std::collections::BTreeSet::new();
    all.retain(|e| seen.insert(format!("{:?} {:?}", e.accessible_label(), e.absolute_position())));
    let there = |e: &ElementHandle| e.is_valid() && e.accessible_enabled() != Some(false) && e.size().width > 0.0;
    let (mut used, mut wrong) = (std::collections::BTreeSet::new(), Vec::new());
    for share in [0.98, 0.02] {
        for e in all.iter().filter(|e| there(e)) {
            used.insert(e.accessible_label().unwrap_or_default().to_string());
            press_at(r, e, share);
        }
        wait(500); // a click on a track waits for a second one first
        after();
        // What glides starts with one picture and is there with a later one
        (0..3).for_each(|_| wait(500));
        let shows = handles(r, &all);
        look_again();
        (0..3).for_each(|_| wait(500));
        let holds = handles(r, &all);
        for ((e, shows), holds) in all.iter().zip(shows).zip(holds).filter(|((_, shows), holds)| shows != holds) {
            wrong.push(format!("{:?} shows {shows:?}, its card holds {holds:?}", e.accessible_label().unwrap_or_default()));
        }
    }
    (used, wrong)
}

/// Each control's number and where the handles drawn on it are: the number is the card's own words, while the handle stays where it was put.
fn handles(r: &Rig, controls: &[ElementHandle]) -> Vec<Option<(Option<slint::SharedString>, Vec<(i32, i32)>)>> {
    let drawn: Vec<_> = ["Slider::handle", "RangeSlider::handle", "Pad::handle", "Dial::rt"].iter()
        .flat_map(|id| ElementHandle::find_by_element_id(&r.w.ui, id)).map(|h| h.absolute_position()).collect();
    let on = |control: &ElementHandle| {
        let (at, size) = (control.absolute_position(), control.size());
        let inside = |p: &&LogicalPosition| (at.x - 12.0..at.x + size.width + 12.0).contains(&p.x) && (at.y - 12.0..at.y + size.height + 12.0).contains(&p.y);
        (control.accessible_value(), drawn.iter().filter(inside).map(|p| ((p.x - at.x).round() as i32, (p.y - at.y).round() as i32)).collect())
    };
    controls.iter().map(|c| c.is_valid().then(|| on(c))).collect()
}

/// A click this far along and up a control.
fn press_at(r: &Rig, e: &ElementHandle, share: f32) {
    let (at, size, button) = (e.absolute_position(), e.size(), PointerEventButton::Left);
    let position = LogicalPosition::new(at.x + size.width * share, at.y + size.height * if size.height > 60.0 { share } else { 0.5 });
    let window = r.w.ui.window();
    window.dispatch_event(WindowEvent::PointerMoved { position });
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
}

#[test]
fn a_slider_dial_or_pad_shows_what_its_card_holds() {
    let phone = |id: &str| json!({"id": id, "name": id, "token": "t", "ips": ["10.0.0.2"], "cert_sha256": "ab".repeat(32)});
    let seed = json!({"plugins": {"on": ORDER},
                      "plugin_configs": {"connection": {"phones": [phone("pixel"), phone("oneplus")], "selected_phone": "pixel"}}});
    let r = Rig::seeded_on_bus("sliders", seed, |link, bus| in_order(every_plugin_on(bus, Arc::new(OneCamera), link.clone())));
    r.w.ui.window().set_size(slint::LogicalSize::new(1300.0, 9000.0));
    r.w.ui.show().unwrap();
    r.pump();
    // A phone that never does what it's asked
    let state: Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/state.json")).unwrap()).unwrap();
    says(&r, &state);
    crate::whats_on::set(&r, "camera_control", &json!({"exp_manual": true, "wb_manual": true, "focus_manual": true, "iso": 400, "shutter_ns": 10_000_000}));
    r.skip(1000);
    let mut used = std::collections::BTreeSet::new();
    // Some controls are only on with nothing else on (Zoom) and some only with every effect on
    for (motion, everything) in [(Motion::Reduced, false), (Motion::Full, true)] {
        motion::set(&r.w.ui, motion);
        if everything {
            crate::whats_on::everything_on(&r);
            r.skip(1000);
        }
        let (more, wrong) = dragged(&r, &|| says(&r, &state));
        assert!(wrong.is_empty(), "with {motion:?} motion:\n{}", wrong.join("\n"));
        used.extend(more);
    }
    for label in ["Blur", "Clarity", "Gamma colour", "Speed", "Tolerance", "ISO", "Shutter", "Temperature", "Tint", "Distance", "Zoom"] {
        assert!(used.contains(label), "no {label} in {used:?}");
    }
}
