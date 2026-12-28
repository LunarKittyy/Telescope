//! Connection's dialogs on a real (offscreen) Slint window: how long lists scroll and how popups behave.
//! Not on Windows: connection_dialogs clicks where Linux's fonts put the buttons, and the rest is there for it.
#![cfg(not(windows))]

use i_slint_backend_testing::{AccessibleRole, ElementHandle};
use serde_json::json;
use slint_interpreter::{ComponentHandle, ComponentInstance, Value};
use std::cell::RefCell;
use std::rc::Rc;
use telescope_shell::offscreen;
use telescope_shell::slint_source::from_json;

fn window(doc: &str) -> ComponentInstance {
    offscreen::install();
    let files = vec![("plugin/connection.slint".to_string(), include_str!("../../crates/link/ui/connection.slint").to_string())];
    let w = telescope_shell::compile::compile("wrapper.slint", doc, files, "W").unwrap_or_else(|e| panic!("{e}")).create().unwrap();
    w.show().unwrap();
    w
}

fn length(w: &ComponentInstance, name: &str) -> f64 {
    match w.get_property(name).unwrap() {
        Value::Number(n) => n,
        other => panic!("{name}: {other:?}"),
    }
}

/// What the Sources tab is given for n phones (labels as the plugin words them).
fn rows(n: usize) -> Value {
    from_json(&json!((0..n).map(|i| json!({
        "id": format!("id-{i}"), "name": format!("Phone {i}"), "sub": "Phone with Telescope", "icon": "phone", "status": "", "status-kind": "",
        "editable": true, "removable": true, "hideable": true, "hidden": false,
        "system": "android", "colour": "", "more-label": format!("More for Phone {i}"), "eye-label": format!("Hide Phone {i} from the picker"),
        "confirm-title": "Remove source", "confirm": format!("Remove Phone {i}?"),
    })).collect::<Vec<_>>()))
}

fn a_long_source_list_scrolls_instead_of_growing_off_the_screen() {
    let w = window(r#"import { SourcesTab, SourceRow } from "plugin/connection.slint";
export component W inherits Window {
    width: 600px;
    height: 900px;
    in property <[SourceRow]> rows;
    out property <length> shown: tab.preferred-height;
    tab := SourcesTab { x: 0; y: 0; width: 500px; yours: rows; }
}"#);
    offscreen::draw(w.window(), 600.0, 900.0, 1.0);
    w.set_property("rows", rows(1)).unwrap();
    offscreen::draw(w.window(), 600.0, 900.0, 1.0);
    let short = length(&w, "shown");
    w.set_property("rows", rows(100)).unwrap();
    offscreen::draw(w.window(), 600.0, 900.0, 1.0);
    let long = length(&w, "shown");
    assert!(short < long && long < short + 400.0, "{short} to {long}");
}

fn bool_of(w: &ComponentInstance, name: &str) -> bool {
    w.get_property(name).unwrap() == Value::Bool(true)
}

fn lots_of_phones_scroll_instead_of_growing_the_dialog() {
    let w = window(r#"import { UsbPicks, UsbPick } from "plugin/connection.slint";
export component W inherits Window {
    width: 420px;
    height: 400px;
    in property <[UsbPick]> picks;
    out property <length> shown: list.height;
    out property <bool> scrolls: list.scrolls;
    out property <length> wanted: list.wanted;
    list := UsbPicks { x: 0; y: 0; width: 400px; picks: root.picks; }
}"#);
    let picks = |n: usize| from_json(&json!((0..n).map(|i| json!({"serial": format!("s{i}"), "label": format!("Pair Phone {i}"), "enabled": true})).collect::<Vec<_>>()));
    w.set_property("picks", picks(20)).unwrap();
    offscreen::draw(w.window(), 420.0, 400.0, 1.0);
    let twenty = length(&w, "shown");
    assert!(bool_of(&w, "scrolls"));
    w.set_property("picks", picks(4)).unwrap();
    offscreen::draw(w.window(), 420.0, 400.0, 1.0);
    assert_eq!(length(&w, "shown"), twenty); // four rows show either way
    assert!(!bool_of(&w, "scrolls"), "{} of {twenty}", length(&w, "wanted"));
    w.set_property("picks", picks(1)).unwrap();
    offscreen::draw(w.window(), 420.0, 400.0, 1.0);
    assert!(length(&w, "shown") < twenty);
}

/// How far down the page a dialog's own surface (Theme.card) shows at x, in pixels.
fn bottom(picture: &offscreen::Picture, x: u32) -> u32 {
    (0..picture.height).rev().find(|y| {
        let at = ((y * picture.width + x) * 4) as usize;
        picture.rgba[at..at + 3] == [0x24; 3]
    }).unwrap_or(0)
}

fn plugging_in_after_it_opened_grows_the_dialog_to_fit() {
    let w = window(r#"import { ConnectionCard, UsbPick } from "plugin/connection.slint";
export component W inherits Window {
    width: 600px;
    height: 700px;
    background: red;
    in property <[UsbPick]> picks;
    in property <bool> open;
    ConnectionCard { x: 0; y: 0; width: 500px; height: 10px; visible: true; add-open: open; picks: root.picks; usb-text: "Plug it in"; add-kind: "phone"; }
}"#);
    offscreen::draw(w.window(), 600.0, 700.0, 1.0);
    w.set_property("open", Value::Bool(true)).unwrap();
    wait(&w);
    let before = bottom(&offscreen::draw(w.window(), 600.0, 700.0, 1.0).unwrap(), 300);
    assert!(before > 20);
    let picks = from_json(&json!([{"serial": "s1", "label": "Pair Pixel 7", "enabled": true}]));
    w.set_property("picks", picks).unwrap();
    offscreen::pump();
    let after = bottom(&offscreen::draw(w.window(), 600.0, 700.0, 1.0).unwrap(), 300);
    assert!(after >= before + 16, "{before} to {after}"); // the USB row was taller than its one line of text
    // Not squeezed into a size picked before the button showed
    offscreen::pump();
    assert_eq!(bottom(&offscreen::draw(w.window(), 600.0, 700.0, 1.0).unwrap(), 300), after);
}

fn the_choice_field_says_when_its_list_opens_and_closes() {
    let w = window(r#"import { ChoiceField } from "@ui-kit/ui-kit.slint";
export component W inherits Window {
    width: 400px;
    height: 300px;
    out property <[string]> log;
    callback changed-open(bool);
    ChoiceField { x: 20px; y: 20px; width: 200px; height: 34px; items: ["A", "B"]; changed open => { root.changed-open(self.open); } }
}"#);
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = seen.clone();
    w.set_callback("changed-open", move |args| { s.borrow_mut().push(args[0] == Value::Bool(true)); Value::Void }).unwrap();
    let click = |x: f32, y: f32| click(&w, x, y);
    offscreen::draw(w.window(), 400.0, 300.0, 1.0);
    click(100.0, 37.0);
    assert_eq!(*seen.borrow(), [true]);
    click(350.0, 280.0); // outside
    assert_eq!(*seen.borrow(), [true, false]);
    click(100.0, 37.0);
    click(100.0, 72.0); // on the first item
    assert_eq!(*seen.borrow(), [true, false, true, false]);
}

fn settle(w: &ComponentInstance) {
    offscreen::draw(w.window(), 600.0, 620.0, 1.0);
    for _ in 0..5 {
        offscreen::skip(std::time::Duration::from_millis(3));
        offscreen::redraw(w.window());
    }
}

/// Clicks the middle of what's called this, as a person would, wherever the dialog sits.
fn press(w: &ComponentInstance, label: &str) {
    let found = ElementHandle::find_by_accessible_label(w, label).next().unwrap_or_else(|| panic!("nothing called {label}"));
    let (at, size) = (found.absolute_position(), found.size());
    click(w, at.x + size.width / 2.0, at.y + size.height / 2.0);
}

/// Waits as long as a menu or a bubble takes to come or go.
fn wait(w: &ComponentInstance) {
    for _ in 0..2 {
        offscreen::skip(std::time::Duration::from_millis(300));
        settle(w);
    }
}

/// What does something under this name, not a text with the same words.
fn control(w: &ComponentInstance, label: &str) -> Option<ElementHandle> {
    use i_slint_backend_testing::AccessibleRole::Text;
    ElementHandle::find_by_accessible_label(w, label).find(|e| e.accessible_role().is_some_and(|role| role != Text))
}

/// Picks what's called this in a menu or a bubble, where a place in the window isn't known.
fn pick(w: &ComponentInstance, label: &str) {
    control(w, label).unwrap_or_else(|| panic!("nothing called {label} to pick")).invoke_accessible_default_action();
    settle(w);
}

/// Picks something in the menu of a source's row.
fn from_menu(w: &ComponentInstance, source: &str, what: &str) {
    press(w, &format!("More for {source}"));
    wait(w);
    pick(w, what);
    wait(w);
}

fn click(w: &ComponentInstance, x: f32, y: f32) {
    let position = slint::LogicalPosition::new(x, y);
    let button = slint::platform::PointerEventButton::Left;
    let window = w.window();
    window.dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
    window.dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
    window.dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
    settle(w);
}

const SOURCES: &str = r#"import { SourcesTab, SourceRow } from "plugin/connection.slint";
import { TextCap } from "@ui-kit/ui-kit.slint";
export { TextCap }
export component W inherits Window {
    width: 600px;
    height: 620px;
    in property <[SourceRow]> rows;
    in property <string> computer: "Desk";
    callback said(string, string);
    clip := TextInput { visible: false; width: 0px; height: 0px; text: "yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy"; }
    public function copy-long-text() { clip.select-all(); clip.copy(); }
    SourcesTab {
        x: 0; y: 0; width: 500px;
        yours: root.rows;
        computer-name: root.computer;
        rename(id, name) => { root.said(id, name); }
        rename-computer(name) => { root.said("computer", name); }
        remove(id) => { root.said("remove", id); }
        colour-picked(id, colour) => { root.said(id, colour); }
        visible-changed(id, show) => { root.said(show ? "show" : "hide", id); }
    }
}"#;

fn said_by(w: &ComponentInstance) -> Rc<RefCell<Vec<String>>> {
    let said = Rc::new(RefCell::new(Vec::new()));
    let s = said.clone();
    w.set_callback("said", move |args| {
        let text = |v: &Value| match v { Value::String(t) => t.to_string(), other => format!("{other:?}") };
        s.borrow_mut().push(format!("{} {}", text(&args[0]), text(&args[1])));
        Value::Void
    }).unwrap();
    said
}

fn your_sources_ask_before_they_rename_or_remove() {
    let w = window(SOURCES);
    let said = said_by(&w);
    w.set_property("rows", rows(2)).unwrap();
    settle(&w);
    from_menu(&w, "Phone 0", "Rename");
    press(&w, "OK");
    wait(&w); // for the dialog to go
    assert!(said.borrow().is_empty(), "a name nobody touched isn't a typed one");
    from_menu(&w, "Phone 0", "Rename");
    press_key(&w, "x");
    press(&w, "OK");
    wait(&w);
    assert_eq!(*said.borrow(), ["id-0 x"]);
    from_menu(&w, "Phone 1", "Remove");
    press(&w, "Cancel");
    wait(&w);
    assert_eq!(said.borrow().len(), 1);
    from_menu(&w, "Phone 1", "Remove");
    press(&w, "Remove");
    wait(&w);
    assert_eq!(said.borrow()[1], "remove id-1");
    press(&w, "Hide Phone 0 from the picker");
    assert_eq!(said.borrow()[2], "hide id-0", "a source that isn't hidden is hidden by a press");
}

fn a_colour_is_picked_from_a_rows_menu_with_the_keys_and_the_focus_comes_back() {
    let w = window(SOURCES);
    let said = said_by(&w);
    w.set_property("rows", rows(3)).unwrap();
    settle(&w);
    let key = |k: slint::platform::Key| { press_key(&w, &slint::SharedString::from(k)); settle(&w); };
    // Tab as far as the last row's eye, which says when Enter presses it; its three dots are next
    for _ in 0..20 {
        key(slint::platform::Key::Tab);
        press_key(&w, "\n");
        if said.borrow().last().is_some_and(|s| s == "hide id-2") {
            break;
        }
        if control(&w, "Rename").is_some() {
            wait(&w);
            key(slint::platform::Key::Escape);
            wait(&w);
        }
    }
    assert_eq!(said.borrow().last().unwrap(), "hide id-2");
    said.borrow_mut().clear();
    key(slint::platform::Key::Tab);
    press_key(&w, "\n");
    wait(&w);
    key(slint::platform::Key::DownArrow);
    key(slint::platform::Key::DownArrow);
    press_key(&w, "\n");
    wait(&w);
    let picked = |name: &str| ElementHandle::find_by_accessible_label(&w, &format!("Colour: {name}")).next().unwrap_or_else(|| panic!("no {name}")).accessible_checked();
    assert_eq!(picked("Default"), Some(true));
    key(slint::platform::Key::RightArrow);
    key(slint::platform::Key::DownArrow);
    assert_eq!(*said.borrow(), ["id-2 rose", "id-2 green"], "the arrows pick as they move");
    for (name, colour) in telescope_core::source::SOURCE_COLOURS.map(|c| (format!("{}{}", c[..1].to_uppercase(), &c[1..]), c)) {
        pick(&w, &format!("Colour: {name}"));
        assert_eq!(said.borrow().last().unwrap(), &format!("id-2 {colour}"));
    }
    pick(&w, "Colour: Default");
    assert_eq!(said.borrow().last().unwrap(), "id-2 ", "one click goes back to its kind's");
    key(slint::platform::Key::Escape);
    wait(&w);
    assert!(control(&w, "Colour: Default").is_none());
    // Back on the row's button: Enter opens its menu again
    press_key(&w, "\n");
    wait(&w);
    assert!(control(&w, "Rename").is_some());
}

fn a_right_click_on_a_row_opens_its_menu() {
    let w = window(SOURCES);
    w.set_property("rows", rows(2)).unwrap();
    settle(&w);
    assert!(control(&w, "Remove").is_none());
    let name = place(&w, "Phone 1");
    let position = slint::LogicalPosition::new(name[0] + 20.0, (name[1] + name[3]) / 2.0);
    let button = slint::platform::PointerEventButton::Right;
    w.window().dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
    w.window().dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
    w.window().dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
    wait(&w);
    assert!(control(&w, "Rename").is_some() && control(&w, "Colour").is_some() && control(&w, "Remove").is_some());
}

fn a_rows_menu_opens_upwards_near_the_bottom_of_the_window() {
    let w = window(&SOURCES.replace("export { TextCap }", "import { WindowBox } from \"@ui-kit/ui-kit.slint\";\nexport { TextCap, WindowBox }"));
    w.set_global_property("WindowBox", "height", Value::Number(620.0)).unwrap();
    w.set_property("rows", rows(100)).unwrap();
    settle(&w);
    for (row, up) in [(0, false), (8, true)] {
        let button = place(&w, &format!("More for Phone {row}"));
        if up {
            w.set_global_property("WindowBox", "height", Value::Number(f64::from(button[3]) + 40.0)).unwrap();
        }
        press(&w, &format!("More for Phone {row}"));
        wait(&w);
        assert!(control(&w, "Remove").is_some());
        // Only the menu reaches this far right of the button, in a colour nothing else there has (Theme.menu)
        let after = offscreen::draw(w.window(), 600.0, 620.0, 1.0).unwrap();
        let x = button[2] as u32 + 40;
        let drawn: Vec<u32> = (0..after.height).filter(|y| { let at = ((y * after.width + x) * 4) as usize; after.rgba[at..at + 3] == [0x3a; 3] }).collect();
        let (first, last) = (drawn[0] as f32, drawn[drawn.len() - 1] as f32);
        assert!(if up { last <= button[3] && first < button[1] - 60.0 } else { first >= button[1] && last > button[3] + 60.0 }, "row {row}: {first} to {last} at {button:?}");
        press_key(&w, &slint::SharedString::from(slint::platform::Key::Escape));
        wait(&w);
    }
}

// Python's parent() checks: the picker and the button come with the header widget and nothing else brings them
fn header_holds_the_source_picker_and_manage_button() {
    let w = window(r#"import { PhonePicker } from "plugin/connection.slint";
export component W inherits Window {
    width: 600px;
    height: 100px;
    in property <[string]> names: ["Pixel", "Add a source"];
    callback managed;
    PhonePicker { x: 0; y: 0; width: 300px; height: 40px; names: root.names; current: 0; manage => { root.managed(); } }
}"#);
    let managed = Rc::new(RefCell::new(0));
    let m = managed.clone();
    w.set_callback("managed", move |_| { *m.borrow_mut() += 1; Value::Void }).unwrap();
    offscreen::draw(w.window(), 600.0, 100.0, 1.0);
    assert_eq!(ElementHandle::find_by_accessible_label(&w, "Source").count(), 1);
    ElementHandle::find_by_accessible_label(&w, "Sources").next().expect("the manage button").invoke_accessible_default_action();
    assert_eq!(*managed.borrow(), 1);
}

fn the_source_picker_shows_a_placeholder_while_no_source_is_picked() {
    let w = window(r#"import { PhonePicker } from "plugin/connection.slint";
export component W inherits Window {
    width: 600px;
    height: 100px;
    in property <[string]> names: ["Pixel", "Add a source"];
    in property <int> current: -1;
    PhonePicker { x: 0; y: 0; width: 300px; height: 40px; names: root.names; current: root.current; }
}"#);
    let value = |w: &ComponentInstance| ElementHandle::find_by_accessible_label(w, "Source").find_map(|e| e.accessible_value()).map(|v| v.to_string());
    offscreen::draw(w.window(), 600.0, 100.0, 1.0);
    assert_eq!(value(&w).as_deref(), Some("Pick a source"), "sources to pick from, none picked");
    w.set_property("names", Value::Model(Rc::new(slint::VecModel::from(vec![Value::String("Add a source".into())])).into())).unwrap();
    offscreen::draw(w.window(), 600.0, 100.0, 1.0);
    assert_eq!(value(&w).as_deref(), Some("No source yet"), "only the Add a source entry");
    w.set_property("names", Value::Model(Rc::new(slint::VecModel::from(vec![Value::String("Pixel".into()), Value::String("Add a source".into())])).into())).unwrap();
    w.set_property("current", Value::Number(0.0)).unwrap();
    offscreen::draw(w.window(), 600.0, 100.0, 1.0);
    assert_eq!(value(&w).as_deref(), Some("Pixel"));
}

fn the_help_button_is_named_setup_guide() {
    let w = window(r#"import { ConnectionCard } from "plugin/connection.slint";
export component W inherits Window {
    width: 600px;
    height: 400px;
    callback asked;
    ConnectionCard { x: 0; y: 0; width: 500px; guide => { root.asked(); } }
}"#);
    let asked = Rc::new(RefCell::new(0));
    let a = asked.clone();
    w.set_callback("asked", move |_| { *a.borrow_mut() += 1; Value::Void }).unwrap();
    offscreen::draw(w.window(), 600.0, 400.0, 1.0);
    ElementHandle::find_by_accessible_label(&w, "Setup guide").next().expect("the help button").invoke_accessible_default_action();
    assert_eq!(*asked.borrow(), 1);
}

fn press_key(w: &ComponentInstance, text: &str) {
    let window = w.window();
    window.dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.into() });
    window.dispatch_event(slint::platform::WindowEvent::KeyReleased { text: text.into() });
}

fn rename_dialog_line_edit_has_a_length_cap() {
    let w = window(SOURCES);
    let said = said_by(&w);
    w.set_property("rows", rows(2)).unwrap();
    settle(&w);
    from_menu(&w, "Phone 0", "Rename");
    for _ in 0..70 {
        press_key(&w, "x");
    }
    settle(&w);
    press(&w, "OK");
    assert_eq!(*said.borrow(), [format!("id-0 {}", "x".repeat(telescope_link::util::MAX_NAME_CHARS))]);
}

fn the_computers_name_field_goes_back_to_the_name_it_kept() {
    let w = window(SOURCES);
    let said = said_by(&w);
    settle(&w);
    let field = || ElementHandle::find_by_accessible_label(&w, "Name").find(|e| e.accessible_role() == Some(AccessibleRole::TextInput)).expect("the name field");
    let rename = |text: &str| {
        let (at, size) = (field().absolute_position(), field().size());
        click(&w, at.x + size.width / 2.0, at.y + size.height / 2.0);
        let control: slint::SharedString = slint::platform::Key::Control.into();
        w.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: control.clone() });
        press_key(&w, "a");
        w.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: control });
        text.chars().for_each(|c| press_key(&w, &c.to_string()));
        press_key(&w, slint::SharedString::from(slint::platform::Key::Return).as_str());
        settle(&w);
        field().accessible_value().unwrap().to_string()
    };
    assert_eq!(rename(" "), "Desk", "a blank name isn't taken");
    rename("Lab ");
    w.set_property("computer", Value::String("Lab".into())).unwrap(); // what the app makes of it
    settle(&w);
    assert_eq!(field().accessible_value().unwrap(), "Lab");
    assert_eq!(*said.borrow(), ["computer  ", "computer Lab "]);
}

fn a_paste_past_the_length_cap_is_cut_as_a_line_edit_cuts_it() {
    let w = window(SOURCES);
    w.set_global_callback("TextCap", "fit", |args| match args {
        [Value::String(old), Value::String(new), Value::Number(cap)] => Value::String(telescope_core::names::fit_to_cap(old, new, *cap as usize).into()),
        _ => Value::String("".into()),
    }).unwrap();
    let said = said_by(&w);
    w.set_property("rows", rows(2)).unwrap();
    settle(&w);
    w.invoke("copy-long-text", &[]).unwrap();
    from_menu(&w, "Phone 0", "Rename");
    press_key(&w, "a");
    press_key(&w, "b");
    let control: slint::SharedString = slint::platform::Key::Control.into();
    let window = w.window();
    window.dispatch_event(slint::platform::WindowEvent::KeyPressed { text: control.clone() });
    press_key(&w, "v");
    window.dispatch_event(slint::platform::WindowEvent::KeyReleased { text: control });
    settle(&w);
    press(&w, "OK");
    assert_eq!(*said.borrow(), [format!("id-0 ab{}", "y".repeat(62))]);
}

fn a_remembered_browser_can_be_removed_but_not_renamed_or_hidden() {
    let w = window(SOURCES);
    let browser = from_json(&json!([{
        "id": "browser:1", "name": "Chrome", "sub": "Browser", "icon": "wifi", "status": "", "status-kind": "",
        "editable": false, "removable": true, "hideable": false, "hidden": false,
        "system": "browser", "colour": "", "more-label": "More for Chrome", "eye-label": "Hide Chrome from the picker",
        "confirm-title": "Remove browser", "confirm": "Remove Chrome?",
    }]));
    w.set_property("rows", browser).unwrap();
    settle(&w);
    let there = |label: &str| control(&w, label).is_some();
    assert!(!there("Hide Chrome from the picker"));
    press(&w, "More for Chrome");
    wait(&w);
    assert_eq!((there("Rename"), there("Colour"), there("Remove")), (false, true, true));
}

fn the_virtual_camera_question_comes_with_the_startup_choice() {
    let w = window(r#"import { ConnectionCard } from "plugin/connection.slint";
export component W inherits Window {
    width: 600px;
    height: 620px;
    in property <bool> open;
    callback said(bool, bool);
    ConnectionCard { x: 0; y: 0; width: 500px; height: 10px; vcam-open: open; vcam-answered(ok, persist) => { root.said(ok, persist); } }
}"#);
    let said = Rc::new(RefCell::new(Vec::new()));
    let s = said.clone();
    w.set_callback("said", move |args| { s.borrow_mut().push((args[0].clone(), args[1].clone())); Value::Void }).unwrap();
    w.set_property("open", Value::Bool(true)).unwrap();
    settle(&w);
    let shown = offscreen::draw(w.window(), 600.0, 620.0, 1.0).unwrap();
    assert!(shown.height > 0);
    // By name rather than place: the question's lines wrap where the font says
    press(&w, "Also switch it on at every startup"); // on to begin with
    press(&w, "OK");
    assert_eq!(*said.borrow(), [(Value::Bool(true), Value::Bool(false))]);
}

/// Where something called this shows: left, top, right, bottom.
fn place(w: &ComponentInstance, label: &str) -> [f32; 4] {
    let found = ElementHandle::find_by_accessible_label(w, label).next().unwrap_or_else(|| panic!("nothing called {label}"));
    let (at, size) = (found.absolute_position(), found.size());
    [at.x, at.y, at.x + size.width, at.y + size.height]
}

fn the_phone_step_lines_up_and_keeps_its_rows_apart_in_the_smallest_window() {
    let w = window(r#"import { ConnectionCard } from "plugin/connection.slint";
import { WindowBox } from "@ui-kit/ui-kit.slint";
export { WindowBox }
export component W inherits Window {
    width: 560px;
    height: 520px;
    in property <bool> open;
    in property <string> usb;
    ConnectionCard { x: 0; y: 0; width: 500px; height: 10px; visible: true; add-open: open; add-kind: "phone"; add-title: "Phone";
        qr-size: 57; wifi-text: "Tap Pair"; firewall-text: "Blocked"; firewall-action: "Allow"; usb-text: usb; usb-action: "Get it"; }
}"#);
    let draw = || { for _ in 0..3 { offscreen::pump(); offscreen::draw(w.window(), 560.0, 520.0, 1.0); } };
    w.set_global_property("WindowBox", "width", Value::Number(560.0)).unwrap();
    w.set_global_property("WindowBox", "height", Value::Number(520.0)).unwrap();
    for words in [10, 60, 200] {
        let usb = vec!["words"; words].join(" ");
        w.set_property("usb", Value::String(usb.as_str().into())).unwrap();
        w.set_property("open", Value::Bool(true)).unwrap();
        draw();
        let [code, blocked, allow, cable, get, close] = ["Pairing code", "Blocked", "Allow", &usb, "Get it", "Close"].map(|label| place(&w, label));
        assert!(code[3] < allow[1], "{words}: the code {code:?} runs into Allow {allow:?}");
        assert!(allow[3] < cable[1], "{words}: Allow {allow:?} runs into the USB words {cable:?}");
        assert!(blocked[0] == cable[0] && code[0] < blocked[0], "{words}: {code:?} {blocked:?} {cable:?}");
        assert!(allow[2] == get[2] && get[2] == close[2], "{words}: the buttons end at {allow:?} {get:?} {close:?}");
        assert!(cable[2] <= get[0], "{words}: the USB words {cable:?} run under their button {get:?}");
        assert!(close[3] <= 520.0, "{words}: Close {close:?} is off the window");
        // Short enough to fit without scrolling, the words end above Close
        assert!(words > 60 || cable[3] < close[1], "{words}: the USB words {cable:?} run into Close {close:?}");
    }
}

fn long_rows_in_add_a_source_grow_and_the_keys_stay_in_the_dialog_as_its_pages_turn() {
    let w = window(r#"import { ConnectionCard, AddKind } from "plugin/connection.slint";
import { WindowBox } from "@ui-kit/ui-kit.slint";
export { WindowBox }
export component W inherits Window {
    width: 560px;
    height: 520px;
    in property <bool> open;
    in property <[AddKind]> rows;
    in property <bool> back;
    out property <string> heard;
    ConnectionCard { x: 0; y: 0; width: 500px; height: 10px; visible: true; add-open: open; add-title: "Title"; add-kinds: rows; back-shown: back;
        add-kind-picked(id) => { heard += "picked " + id + ";"; }
        add-back => { heard += "back;"; }
        add-closed => { heard += "closed;"; } }
}"#);
    let draw = || { for _ in 0..3 { offscreen::pump(); offscreen::draw(w.window(), 560.0, 520.0, 1.0); } };
    let heard = || w.get_property("heard").unwrap();
    let press = |key: slint::SharedString| {
        w.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.clone() });
        w.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: key });
        draw();
    };
    w.set_global_property("WindowBox", "width", Value::Number(560.0)).unwrap();
    w.set_global_property("WindowBox", "height", Value::Number(520.0)).unwrap();
    let long = ["Verbindungsmöglichkeiten"; 8].join(" ");
    let row = |id: &str, sub: &str| json!({"id": id, "title": id, "sub": sub, "icon": "phone", "system": "android", "tile": true});
    w.set_property("rows", from_json(&json!([row("short", "Words"), row("long", &long), row("last", "Words")]))).unwrap();
    w.set_property("open", Value::Bool(true)).unwrap();
    draw();
    let [short, grown, last] = ["short", "long", "last"].map(|label| place(&w, label));
    assert!(grown[3] - grown[1] > short[3] - short[1] + 10.0, "{short:?} {grown:?}");
    assert!(last[1] > grown[3], "{grown:?} runs into {last:?}");
    assert!(ElementHandle::find_by_accessible_label(&w, "Back").next().is_none(), "nothing to go back to");

    // A row picked by keyboard leaves the keys with the dialog: the next page starts at its arrow, and Escape closes it
    press(slint::platform::Key::Tab.into());
    press(" ".into());
    assert_eq!(heard(), Value::String("picked short;".into()));
    w.set_property("back", Value::Bool(true)).unwrap();
    w.set_property("rows", from_json(&json!([row("other", "Words")]))).unwrap();
    draw();
    assert_eq!(place(&w, "other")[3] - place(&w, "other")[1], short[3] - short[1]);
    press(slint::platform::Key::Tab.into());
    press(" ".into());
    assert_eq!(heard(), Value::String("picked short;back;".into()));
    press(slint::platform::Key::Escape.into());
    for _ in 0..30 {
        offscreen::skip(std::time::Duration::from_millis(10));
        draw();
    }
    assert_eq!(heard(), Value::String("picked short;back;closed;".into()));
}

fn add_a_source_goes_after_it_was_opened_again_while_it_faded() {
    for tab in [false, true] {
        let card = if tab { "SourcesTab { x: 0; y: 0; width: 500px; add-open: open; }" } else { "ConnectionCard { x: 0; y: 0; width: 500px; height: 10px; visible: true; add-open: open; }" };
        let w = window(&format!(r#"import {{ ConnectionCard, SourcesTab }} from "plugin/connection.slint";
export component W inherits Window {{ width: 560px; height: 520px; in property <bool> open; {card} }}"#));
        offscreen::draw(w.window(), 560.0, 520.0, 1.0);
        let after = |ms: u64| (0..=ms / 10).for_each(|_| offscreen::skip(std::time::Duration::from_millis(10)));
        let up = || ElementHandle::find_by_accessible_label(&w, "Close").count();
        let set = |on: bool| w.set_property("open", Value::Bool(on)).unwrap();
        for between in [0, 30, 110, 600] {
            for on in [true, false, true] {
                set(on);
                after(if on { 30 } else { between });
            }
            assert_eq!(up(), 1, "opened again {between} ms after it was shut");
            set(false);
            after(1000);
            assert_eq!(up(), 0, "shut, and opened again {between} ms after it was shut the last time");
        }
    }
}

// Slint's platform belongs to the thread that set it, so they take turns on one test
#[test]
fn connection_dialogs() {
    add_a_source_goes_after_it_was_opened_again_while_it_faded();
    a_long_source_list_scrolls_instead_of_growing_off_the_screen();
    lots_of_phones_scroll_instead_of_growing_the_dialog();
    plugging_in_after_it_opened_grows_the_dialog_to_fit();
    the_phone_step_lines_up_and_keeps_its_rows_apart_in_the_smallest_window();
    long_rows_in_add_a_source_grow_and_the_keys_stay_in_the_dialog_as_its_pages_turn();
    the_choice_field_says_when_its_list_opens_and_closes();
    your_sources_ask_before_they_rename_or_remove();
    a_colour_is_picked_from_a_rows_menu_with_the_keys_and_the_focus_comes_back();
    a_right_click_on_a_row_opens_its_menu();
    a_rows_menu_opens_upwards_near_the_bottom_of_the_window();
    the_virtual_camera_question_comes_with_the_startup_choice();
    header_holds_the_source_picker_and_manage_button();
    the_source_picker_shows_a_placeholder_while_no_source_is_picked();
    the_help_button_is_named_setup_guide();
    rename_dialog_line_edit_has_a_length_cap();
    the_computers_name_field_goes_back_to_the_name_it_kept();
    a_paste_past_the_length_cap_is_cut_as_a_line_edit_cuts_it();
    a_remembered_browser_can_be_removed_but_not_renamed_or_hidden();
}
