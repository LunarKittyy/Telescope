//! What a person is about to click stays under the pointer, whatever Telescope does by itself.
use crate::rig::Rig;

use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use serde_json::json;
use slint::platform::WindowEvent;
use slint::{ComponentHandle, LogicalPosition};
use telescope_core::ui::{Issue, Until};
use telescope_shell::motion::{self, Motion};
use telescope_shell::{offscreen, steady};

const ROLES: [AccessibleRole; 4] = [AccessibleRole::Button, AccessibleRole::Switch, AccessibleRole::Slider, AccessibleRole::RadioButton];

fn controls(r: &Rig) -> Vec<(String, ElementHandle)> {
    let mut out: Vec<(String, ElementHandle)> = Vec::new();
    for role in ROLES {
        for e in ElementQuery::from_root(&r.w.ui).match_descendants().match_accessible_role(role).find_all() {
            let name = format!("{role:?} {}", e.accessible_label().unwrap_or_default());
            if e.size().width > 0.0 && !out.iter().any(|(n, o)| *n == name && o.absolute_position() == e.absolute_position()) {
                out.push((name, e));
            }
        }
    }
    out
}

fn settle(r: &Rig) {
    for _ in 0..5 {
        r.w.process();
        frames(r, 2);
    }
}

/// Frames as the window draws them, 50 ms apart.
fn frames(r: &Rig, count: usize) {
    for _ in 0..count {
        offscreen::skip(std::time::Duration::from_millis(50));
        steady::of(&r.w.ui).keep(&r.w.ui);
    }
}

/// The pointer goes there, as the window's input watch does it.
fn point(r: &Rig, to: Option<LogicalPosition>) {
    let s = steady::of(&r.w.ui);
    s.keep(&r.w.ui);
    s.pointer_at(to);
    r.w.ui.window().dispatch_event(match to { Some(position) => WindowEvent::PointerMoved { position }, None => WindowEvent::PointerExited });
    s.keep(&r.w.ui);
}

fn banner(title: &str) -> Issue {
    Issue { title: title.into(), text: "Something to read.".into(), actions: vec![], kind: "warn".into(), details: String::new(), tell_dismiss: false }
}

fn few_cards(name: &str) -> Rig {
    use telescope_core::plugin::Plugin;
    let r = Rig::seeded(name, json!({"plugins": {"on": ["colour_grading", "name_tag"]}}), |_, _| vec![
        Box::new(telescope_effects::colour_grading::ColourGradingPlugin::new()) as Box<dyn Plugin>,
        Box::new(telescope_effects::name_tag::NameTagPlugin::new()),
    ]);
    r.w.ui.window().set_size(slint::LogicalSize::new(1300.0, 700.0));
    r.w.ui.show().unwrap();
    r.pump();
    r
}

fn middle(e: &ElementHandle) -> LogicalPosition {
    let (at, size) = (e.absolute_position(), e.size());
    LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0)
}

/// How far a control gets from this place at most over the next frames.
fn strays(r: &Rig, e: &ElementHandle, from: LogicalPosition) -> f32 {
    (0..9).map(|_| {
        frames(r, 1);
        assert!(!steady::of(&r.w.ui).refuses(), "it is still what the pointer is on");
        let now = middle(e);
        (now.y - from.y).abs().max((now.x - from.x).abs())
    }).fold(0.0, f32::max)
}

#[test]
fn a_card_stays_under_the_pointer_when_something_comes_up_above_it() {
    let _still = offscreen::freeze_clock();
    let r = few_cards("steady-cards");
    let of_a_card: Vec<ElementHandle> = controls(&r).into_iter().filter(|(_, e)| middle(e).y > 80.0).map(|(_, e)| e).collect();
    assert!(of_a_card.len() > 10);
    let show = |on: bool| {
        let mut state = r.w.state.borrow_mut();
        if on { state.banners.show("one", banner("One"), Until::Cleared) } else { state.banners.clear(Some("one"), None) }
        drop(state);
        r.w.process();
    };
    // Without animations a strip has its whole room at once
    let motions = [Motion::Full, Motion::Reduced];
    for (motion, e) in motions.into_iter().flat_map(|m| of_a_card.iter().step_by(8).map(move |e| (m, e))).filter(|(_, e)| middle(e).y < 520.0) {
        motion::set(&r.w.ui, motion);
        let first = middle(e);
        let from = first;
        point(&r, Some(from));
        show(true);
        assert!(strays(&r, e, from) < 0.5, "from {from:?} to {:?}", middle(e));
        point(&r, None);
        frames(&r, 9);
        if from.y > 300.0 {
            assert!(middle(e).y > from.y + 30.0, "the banner has its room once the pointer has left");
        }
        point(&r, Some(middle(e)));
        let from = middle(e);
        show(false);
        assert!(strays(&r, e, from) < 0.5, "from {from:?} to {:?}", middle(e));
        point(&r, None);
        frames(&r, 9);
        assert_eq!(middle(e).y, first.y);
    }
    let low = of_a_card.iter().find(|e| (300.0..520.0).contains(&middle(e).y)).unwrap();
    let first = middle(low);
    point(&r, Some(first));
    show(true);
    frames(&r, 9);
    steady::of(&r.w.ui).person_moved(&r.w.ui);
    r.w.ui.window().dispatch_event(WindowEvent::PointerScrolled { position: first, delta_x: 0.0, delta_y: 600.0 });
    frames(&r, 9);
    assert!(middle(low).y > first.y + 30.0, "the wheel gets to the top of the cards");
}

#[test]
fn the_tiles_stay_under_the_pointer_and_a_banner_that_is_pointed_at_waits_to_go() {
    let _still = offscreen::freeze_clock();
    let r = few_cards("steady-strips");
    r.start();
    r.add("oneplus");
    settle(&r);
    let find = |name: &str| ElementHandle::find_by_accessible_label(&r.w.ui, name).next();
    let tile = controls(&r).into_iter().find(|(n, _)| n.contains("Stop streaming")).unwrap().1;
    let from = middle(&tile);
    point(&r, Some(from));
    r.w.state.borrow_mut().banners.show("one", banner("One"), Until::Cleared);
    r.w.process();
    assert!(strays(&r, &tile, from) < 0.5);
    let x = find("Dismiss").expect("the banner is there at once");
    assert!(middle(&x).y > 550.0, "under the cards: {:?}", middle(&x));
    // Its X shuts it at once, which counts for this time only: it comes back while the strip still shuts, then after it has
    let mut x = x;
    for wait in [2, 20] {
        point(&r, Some(middle(&x)));
        x.invoke_accessible_default_action();
        frames(&r, wait);
        assert!(find("Dismiss").is_none(), "shut by its X");
        r.w.state.borrow_mut().banners.clear(Some("one"), None);
        point(&r, Some(middle(&tile)));
        r.w.state.borrow_mut().banners.show("one", banner("One"), Until::Cleared);
        r.w.process();
        frames(&r, 9);
        x = find("Dismiss").expect("it came up again");
        assert!(r.w.banner_used().is_none());
    }
    point(&r, Some(middle(&x)));
    r.w.state.borrow_mut().banners.clear(Some("one"), None);
    r.w.process();
    frames(&r, 9);
    r.w.process();
    assert!(x.is_valid() && middle(&x).y > 0.0 && find("Dismiss").is_some(), "it stays while the pointer is on it");
    point(&r, None);
    r.pump();
    settle(&r);
    assert!(find("Dismiss").is_none(), "gone once the pointer has left");
}

#[test]
fn a_banner_that_goes_and_comes_right_back_is_read_out_once() {
    use slint::Model;
    use slint_interpreter::Value as SValue;
    let _still = offscreen::freeze_clock();
    let r = few_cards("steady-read-once");
    let spoken = |name: &str| {
        let Ok(SValue::Model(texts)) = r.w.ui.get_global_property("Spoken", name) else { panic!("{name} isn't a list") };
        texts.iter().any(|text| matches!(text, SValue::String(text) if text.starts_with("One")))
    };
    let heard = || spoken("said") || spoken("said-at-once");
    let banner_goes = |on: bool| {
        match on {
            true => r.w.state.borrow_mut().banners.show("one", banner("One"), Until::Cleared),
            false => r.w.state.borrow_mut().banners.clear(Some("one"), None),
        }
        r.w.process();
        frames(&r, 9);
    };
    banner_goes(true);
    assert!(heard(), "it's read out when it comes up");
    // Other news takes its place in what was said last
    for (text, urgent) in [("Ready", false), ("Streaming", false), ("Wrong", true), ("Worse", true)] {
        r.w.ui.invoke_global("Spoken", "say", &[SValue::String(text.into()), SValue::Bool(urgent)]).unwrap();
    }
    assert!(!heard());
    banner_goes(false);
    banner_goes(true);
    assert!(!heard(), "read out again though it was only gone for a moment");
    r.w.ui.invoke_global("Spoken", "hush", &[]).unwrap();
    banner_goes(false);
    banner_goes(true);
    assert!(heard(), "later it's news again");
}

const KIT: &str = r#"
import { Theme, Button, ChoiceField, DialogFrame, WindowBox } from "@ui-kit/ui-kit.slint";
export { WindowBox, Motion, Tips } from "@ui-kit/ui-kit.slint";
export component Test inherits Window {
    width: 500px; height: 500px;
    in property <length> grows;
    in property <bool> dialog;
    in property <[string]> items;
    out property <string> picked;
    init => { WindowBox.width = 500px; WindowBox.height = 500px; }
    Flickable {
        interactive: false;
        viewport-width: self.width; viewport-height: self.height;
        VerticalLayout {
            alignment: start;
            Rectangle { height: grows; }
            Button { text: "Under it"; }
            field := ChoiceField { name: "Field"; items: root.items; current: 0; picked(i) => { root.picked = root.items[i]; } }
        }
    }
    if dialog: DialogFrame {
        x: 50px; y: WindowBox.top(self.height); width: 300px; height: self.preferred-height;
        VerticalLayout { alignment: start; Rectangle { height: 60px + grows; } Button { text: "In the dialog"; } }
    }
}
"#;

#[test]
fn a_page_a_dialog_and_an_open_list_keep_what_is_under_the_pointer() {
    use slint_interpreter::{Value as V};
    offscreen::install();
    let _still = offscreen::freeze_clock();
    let ui = telescope_shell::compile::compile("steady.slint", KIT, Vec::new(), "Test").unwrap().create().unwrap();
    ui.show().unwrap();
    let s = steady::of(&ui);
    let frame = || { offscreen::skip(std::time::Duration::from_millis(50)); s.keep(&ui); };
    let find = |name: &str| ElementHandle::find_by_accessible_label(&ui, name).find(|e| e.size().width > 0.0).unwrap_or_else(|| panic!("no {name}"));
    let to = |at: Option<LogicalPosition>| {
        s.keep(&ui);
        s.pointer_at(at);
        ui.window().dispatch_event(match at { Some(position) => WindowEvent::PointerMoved { position }, None => WindowEvent::PointerExited });
        s.keep(&ui);
    };
    let grow = |px: f64| { ui.set_property("grows", V::Number(px)).unwrap(); s.keep(&ui); };
    (0..10).for_each(|_| frame());
    let e = find("Under it");
    let from = middle(&e);
    to(Some(from));
    grow(80.0);
    assert_eq!(middle(&e), from, "on a page");
    to(None);
    (0..14).for_each(|_| frame());
    assert_eq!(middle(&e).y, from.y + 80.0);

    ui.set_property("dialog", V::Bool(true)).unwrap();
    (0..14).for_each(|_| frame());
    let e = find("In the dialog");
    let from = middle(&e);
    to(Some(from));
    grow(0.0);
    assert!((middle(&e).y - from.y).abs() < 0.01, "in a dialog: {from:?} {:?}", middle(&e));
    to(None);
    ui.set_property("dialog", V::Bool(false)).unwrap();
    (0..14).for_each(|_| frame());

    let list = |names: &[&str]| {
        let names: Vec<V> = names.iter().map(|n| V::String((*n).into())).collect();
        telescope_shell::same::set_for(&ui, "items", V::Model(slint::ModelRc::new(slint::VecModel::from(names))), "x", "card");
    };
    list(&["Beta", "Delta", "Epsilon"]);
    find("Field").invoke_accessible_default_action();
    (0..14).for_each(|_| frame());
    let e = find("Delta");
    let from = middle(&e);
    to(Some(from));
    list(&["Alpha", "Beta", "Delta", "Epsilon"]);
    s.keep(&ui);
    assert!((middle(&find("Delta")).y - from.y).abs() < 0.5, "in an open list: {from:?} {:?}", middle(&find("Delta")));
    use slint::platform::PointerEventButton;
    ui.window().dispatch_event(WindowEvent::PointerPressed { position: from, button: PointerEventButton::Left });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position: from, button: PointerEventButton::Left });
    assert_eq!(ui.get_property("picked").unwrap(), V::String("Delta".into()));
}

/// Rows without a name of their own, as a plugin may set them, are all made anew.
const ROWS: &str = r#"
import { Theme, Button } from "@ui-kit/ui-kit.slint";
export { WindowBox, Motion, Tips } from "@ui-kit/ui-kit.slint";
export component Test inherits Window {
    width: 500px; height: 500px;
    in property <[{says: string}]> rows;
    Flickable {
        interactive: false;
        viewport-width: self.width; viewport-height: self.height;
        VerticalLayout { alignment: start; for r in rows: Button { text: r.says; } }
    }
}
"#;

#[test]
fn a_press_right_after_the_control_under_it_went_is_refused() {
    use slint_interpreter::{Struct, Value as V};
    offscreen::install();
    let _still = offscreen::freeze_clock();
    let ui = telescope_shell::compile::compile("rows.slint", ROWS, Vec::new(), "Test").unwrap().create().unwrap();
    ui.show().unwrap();
    let s = steady::of(&ui);
    let wait = |ms: u64| { offscreen::skip(std::time::Duration::from_millis(ms)); s.keep(&ui); };
    let rows = |names: &[&str]| {
        let rows: Vec<V> = names.iter().map(|n| V::Struct(Struct::from_iter([("says".to_string(), V::String((*n).into()))]))).collect();
        telescope_shell::same::set_for(&ui, "rows", V::Model(slint::ModelRc::new(slint::VecModel::from(rows))), "x", "card");
        s.keep(&ui);
    };
    let at = |name: &str| middle(&ElementHandle::find_by_accessible_label(&ui, name).find(|e| e.size().width > 0.0).unwrap());
    let to = |at: LogicalPosition| {
        s.keep(&ui);
        s.pointer_at(Some(at));
        ui.window().dispatch_event(WindowEvent::PointerMoved { position: at });
        s.keep(&ui);
    };
    rows(&["Stop", "Forget", "Rename"]);
    wait(50);
    let here = at("Forget");
    to(here);
    rows(&["Stop", "Forget", "Rename it"]);
    assert!(!s.refuses(), "the same row made anew");
    rows(&["Stop", "Rename it"]);
    assert!(s.refuses(), "another row came up to the pointer");
    to(LogicalPosition::new(here.x + 2.0, here.y));
    assert!(s.refuses(), "the hand shook");
    wait(500);
    assert!(!s.refuses(), "long enough to see it");
    rows(&["Stop", "Forget"]);
    assert!(s.refuses());
    to(at("Stop"));
    assert!(!s.refuses(), "the person has gone to another one");
    s.pressed(true);
    s.pressed(false);
    rows(&["Forget"]);
    assert!(!s.refuses(), "it went because of the press");
}

/// Every kind of control that shows a pick before its card has answered, on a card that never takes one.
const REFUSED: &str = r#"
import { Slider, RangeSlider, Pad, Dial, Switch, ToggleTile, Segmented, PictureSegmented } from "@ui-kit/ui-kit.slint";
export { WindowBox, Motion, Tips, Answers } from "@ui-kit/ui-kit.slint";
export component Test inherits Window {
    width: 500px; height: 900px;
    callback used(float);
    VerticalLayout {
        alignment: start;
        slider := Slider { label: "Slider"; value: 50; moved(v) => { root.used(v); } }
        r := RangeSlider { label: "Range"; low-text: "\{self.shown-low}"; high-text: "\{self.shown-high}"; low: 20; high: 80; moved(a, b) => { root.used(a); } }
        Pad { height: 100px; label: "Pad"; spoken: "\{self.shown-x}"; value-x: 50; value-y: 50; moved(x, y) => { root.used(x); } }
        Dial { label: "Dial"; stops: ["1", "2", "3", "4", "5"]; current: 2; moved(i) => { root.used(i); } }
        Switch { label: "Switch"; toggled(on) => { root.used(1); } }
        ToggleTile { text: "Tile"; toggled(on) => { root.used(1); } }
        Segmented { label: "Segments"; items: ["a", "b"]; picked(i) => { root.used(i); } }
        PictureSegmented { label: "Pictures"; items: ["c", "d"]; picked(i) => { root.used(i); } }
    }
}
"#;

#[test]
fn a_control_shows_what_its_card_holds_when_the_card_takes_nothing() {
    use slint::platform::PointerEventButton;
    offscreen::install();
    let _still = offscreen::freeze_clock();
    let ui = telescope_shell::compile::compile("refused.slint", REFUSED, Vec::new(), "Test").unwrap().create().unwrap();
    ui.show().unwrap();
    let weak = ui.as_weak();
    let used = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = used.clone();
    ui.set_callback("used", move |args| {
        count.set(count.get() + 1);
        telescope_shell::same::asked(&weak.unwrap(), "x", args);
        slint_interpreter::Value::Void
    }).unwrap();
    let wait = |ms: u64| (0..ms / 50).for_each(|_| offscreen::skip(std::time::Duration::from_millis(50)));
    let find = |role| ElementQuery::from_root(&ui).match_descendants().match_accessible_role(role).find_all().into_iter().filter(|e| e.size().width > 0.0).collect::<Vec<_>>();
    let shows = |e: &ElementHandle| (e.accessible_value(), e.accessible_checked());
    wait(100);
    let mut kinds = std::collections::BTreeSet::new();
    for role in [AccessibleRole::Slider, AccessibleRole::Switch, AccessibleRole::RadioButton] {
        for e in find(role) {
            if e.accessible_checked() == Some(true) {
                continue;
            }
            let (name, holds, before) = (e.accessible_label(), shows(&e), used.get());
            if role == AccessibleRole::Slider { e.invoke_accessible_increment_action() } else { e.invoke_accessible_default_action() }
            wait(100);
            assert!(used.get() > before && shows(&e) != holds, "{name:?} shows the pick at once");
            wait(1000);
            assert_eq!(shows(&e), holds, "{name:?} once the card had time to answer");
            kinds.insert(format!("{name:?} {:?}", e.absolute_position()));
        }
    }
    assert_eq!(kinds.len(), 9, "each of them: {kinds:?}");
    let slider = find(AccessibleRole::Slider).remove(0);
    let (at, size, button) = (slider.absolute_position(), slider.size(), PointerEventButton::Left);
    let to = |x: f32| LogicalPosition::new(at.x + size.width * x, at.y + size.height / 2.0);
    let press = |down| steady::of(&ui).pressed(down);
    press(true);
    ui.window().dispatch_event(WindowEvent::PointerPressed { position: to(0.5), button });
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: to(0.8) });
    let held = slider.accessible_value();
    wait(1500);
    assert_eq!(slider.accessible_value(), held, "it stays with the pointer that holds it");
    press(false);
    ui.window().dispatch_event(WindowEvent::PointerReleased { position: to(0.8), button });
    wait(1500);
    assert_eq!(slider.accessible_value().as_deref(), Some("50"));
}

/// A control of the kit that keeps a pick of its own lets go of it when its card has answered, so a new one can't be left showing it.
#[test]
fn every_control_that_keeps_a_pick_listens_for_the_answer() {
    // A colour is taken as it is, and grey has no hue to come back to
    let whole = ["colour.slint"];
    let widgets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/ui-kit/ui/widgets");
    let mut kept = 0;
    for file in std::fs::read_dir(widgets).unwrap().map(|f| f.unwrap().path()) {
        let (name, text) = (file.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read_to_string(&file).unwrap());
        let picks = text.matches("property <bool> touched;").count();
        if !whole.contains(&name.as_str()) {
            let answered = [": Answers.count", ": Answers.quiet"].map(|a| text.matches(a).count()).iter().sum::<usize>();
            assert_eq!(picks, answered, "{name} keeps a pick without looking at Answers");
            kept += picks;
        }
    }
    assert!(kept > 8, "{kept}");
}
