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
    r.skip(1000); // what glides after a click is where it stays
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

#[test]
fn every_optional_card_is_there_and_works_with_a_phone() {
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
    let picked = r.w.ui.root_element().query_descendants().match_predicate(|e| e.accessible_label().is_some_and(|l| l.starts_with("Now pick Telescope as the camera in your call"))).find_first().expect("the first stream says what's next");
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
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}
