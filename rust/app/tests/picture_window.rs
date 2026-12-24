//! Several cameras in one picture as what goes to the first virtual camera: put on and taken off in the Cameras window, with cameras that have
//! no virtual camera of their own, and its editor in that window.
use crate::rig;

use i_slint_backend_testing::ElementHandle;
use rig::{Picker, Rig};
use serde_json::{json, Value};
use slint::ComponentHandle;
use slint_interpreter::Value as SValue;
use telescope_core::host::HostShell as _;
use telescope_core::plugin::Plugin;
use telescope_core::ui::UiEvent;
use telescope_effects::composite_plugin::CompositePlugin;

/// The number a stream with no virtual camera goes by.
const NOWHERE: u32 = 4;

fn tile(id: &str, x: f64) -> Value {
    json!({"source_id": id, "name": id, "x": x, "y": 0.0, "w": 0.5, "h": 1.0})
}

/// Pixel on Telescope and these besides, with a layout of pixel and oneplus saved. One picture's plugin is there.
fn opened(name: &str, cameras: Value, on: bool) -> Rig {
    opened_with(name, cameras, on, "Both", Vec::new())
}

/// The same with this layout in the picture, and more plugins.
fn opened_with(name: &str, cameras: Value, on: bool, layout: &str, more: Vec<Box<dyn Plugin>>) -> Rig {
    let both = json!({"name": "Both", "tiles": [tile("pixel", 0.0), tile("oneplus", 0.5)]});
    let desk = json!({"name": "Desk", "tiles": [tile("oneplus", 0.0), tile("third", 0.5)]});
    let out = if layout == "Desk" { &desk } else { &both };
    let config = json!({"plugins": {"on": ["composite"]}, "selected_device": "pixel", "cameras": cameras,
        "plugin_configs": {"composite": {"on": on, "layout": out, "layouts": [both, desk]}}});
    let r = Rig::seeded(name, config, |link, _| {
        link.pair("third", "Third");
        [Box::new(CompositePlugin::new()) as Box<dyn Plugin>, Box::new(Picker(link.clone()))].into_iter().chain(more).collect()
    });
    r.w.open_cameras();
    r.pump();
    r
}

fn two() -> Value {
    json!([{"source": "pixel", "output": 0}, {"source": "oneplus", "output": 1}])
}

/// Pixel on Telescope and OnePlus only in the picture.
fn joined() -> Value {
    json!([{"source": "pixel", "output": 0}, {"source": "oneplus"}])
}

fn call(r: &Rig, name: &str, args: &[SValue]) {
    r.w.ui.invoke(name, args).unwrap();
    r.pump();
}

fn pick(r: &Rig, n: u32, id: &str) {
    call(r, "camera-pick", &[SValue::Number(n.into())]);
    call(r, "camera-picked", &[SValue::Number(n.into()), SValue::String(id.into())]);
}

/// What the list calls the joined picture.
fn picture_id(r: &Rig) -> String {
    call(r, "camera-pick", &[SValue::Number(0.0)]);
    let id = r.rows("camera-choices").iter().find(|c| c["name"] == "Several cameras in one picture").expect("it's in the list")["id"].clone();
    call(r, "camera-pick", &[SValue::Number(-1.0)]);
    id
}

fn editor(r: &Rig, callback: &str, args: Vec<Value>) {
    r.w.state.borrow_mut().ui_event("composite", UiEvent { ui: "editor".into(), callback: callback.into(), args });
    r.w.process();
    r.pump();
}

fn is_going(r: &Rig, to: &[(&str, u32)]) {
    r.pump();
    let going: Vec<(String, u32)> = r.w.streams.flow.borrow().sessions.streams.iter().map(|s| (s.id_str().to_string(), s.slot())).collect();
    assert_eq!(going, to.iter().map(|(id, n)| (id.to_string(), *n)).collect::<Vec<_>>());
}

fn stream(r: &Rig, count: usize) {
    r.w.toggle_stream();
    r.until("they stream", |r| r.workers_made() == count);
    r.pump();
}

fn is_on(r: &Rig) -> bool {
    r.w.state.borrow().picture.on
}

fn places(r: &Rig) -> Vec<String> {
    r.w.process();
    r.rows("camera-places").iter().map(|p| if p["joined"] == "true" { "the picture".into() } else { p["name"].clone() }).collect()
}

#[test]
fn it_is_picked_for_telescope_and_goes_out_only_once_it_is_shown() {
    let r = opened("pic-pick", two(), false);
    stream(&r, 2);
    let id = picture_id(&r);
    pick(&r, 0, &id);
    assert!(r.flag("cameras-editing") && !is_on(&r));
    assert_eq!((r.text("picture-title"), r.text("picture-status")), ("One picture".into(), "Telescope still shows Pixel".into()));
    assert!(r.flag("picture-unseen") && r.flag("picture-can-show"));
    call(&r, "picture-show", &[]);
    assert!(is_on(&r) && !r.flag("picture-unseen"));
    assert_eq!(r.text("picture-status"), "On Telescope now");
    call(&r, "picture-back", &[]);
    assert_eq!(places(&r), ["the picture", "OnePlus", "", ""]);
    is_going(&r, &[("pixel", 0), ("oneplus", 1)]);
    assert_eq!(r.workers_made(), 2, "nothing started again");
}

#[test]
fn a_camera_picked_for_telescope_takes_it_off() {
    let r = opened("pic-off", joined(), true);
    stream(&r, 2);
    is_going(&r, &[("pixel", 0), ("oneplus", NOWHERE)]);
    pick(&r, 0, "pixel");
    assert!(!is_on(&r));
    r.until("the other one stops", |r| r.streaming() == ["pixel"]);
    assert_eq!(places(&r), ["Pixel", "", "", ""]);
    // Its cameras are kept: put on again, they come back
    editor(&r, "put-on", vec![]);
    r.until("it streams again", |r| r.streaming().len() == 2);
    is_going(&r, &[("pixel", 0), ("oneplus", NOWHERE)]);
}

#[test]
fn a_camera_only_in_the_picture_needs_no_virtual_camera_and_no_password() {
    use std::sync::atomic::Ordering;
    let r = opened("pic-nowhere", joined(), true);
    r.cameras.extras.store(0, Ordering::SeqCst);
    stream(&r, 2);
    is_going(&r, &[("pixel", 0), ("oneplus", NOWHERE)]);
    assert!(r.w.slots_question().is_none() && r.cameras.asked.lock().unwrap().is_empty());
    let r2 = r.rows("camera-places");
    assert_eq!(r2[1]["filled"], "false");
}

#[test]
fn what_is_hidden_is_hidden_in_a_camera_that_is_only_in_the_picture_too() {
    let r = opened("pic-hide", joined(), true);
    stream(&r, 2);
    let hid = |r: &Rig, n: usize| r.worker(n).hid_at.load(std::sync::atomic::Ordering::SeqCst);
    // The shown one hides through its own steps, the other is told
    r.w.hide_behind();
    assert!(hid(&r, 1) > 0);
    call(&r, "tile-focus", &[SValue::String("oneplus".into())]);
    r.w.hide_behind();
    assert!(hid(&r, 0) > 0);
}

#[test]
fn a_camera_with_its_own_virtual_camera_can_be_left_only_in_the_picture_and_back() {
    let r = opened("pic-both", two(), true);
    stream(&r, 2);
    assert_eq!(r.rows("camera-places")[1]["also"], "true");
    call(&r, "camera-remove", &[SValue::Number(1.0)]);
    is_going(&r, &[("pixel", 0), ("oneplus", NOWHERE)]);
    pick(&r, 2, "oneplus");
    is_going(&r, &[("pixel", 0), ("oneplus", 2)]);
    // The one it's drawn on gets a place of its own: another one carries it
    call(&r, "camera-remove", &[SValue::Number(2.0)]);
    pick(&r, 1, "pixel");
    is_going(&r, &[("pixel", 1), ("oneplus", 0)]);
    assert!(is_on(&r) && r.workers_made() == 2, "all without a new start");
}

#[test]
fn the_editor_runs_the_cameras_it_shows_and_lets_them_go() {
    let r = opened("pic-editor-runs", joined(), false);
    stream(&r, 1);
    is_going(&r, &[("pixel", 0)]);
    call(&r, "picture-edit", &[]);
    r.until("the other one is there to look at", |r| r.streaming().len() == 2);
    is_going(&r, &[("pixel", 0), ("oneplus", NOWHERE)]);
    call(&r, "picture-back", &[]);
    r.until("it stops with the editor", |r| r.streaming() == ["pixel"]);
}

#[test]
fn opening_the_app_or_the_window_starts_no_camera() {
    let r = opened("pic-idle", joined(), true);
    call(&r, "picture-edit", &[]);
    editor(&r, "put-on", vec![]);
    r.skip(500);
    assert!(r.workers_made() == 0 && !r.w.is_streaming());
}

#[test]
fn a_shortcut_switches_the_picture_and_its_layouts_right_away() {
    let r = opened("pic-keys", joined(), true);
    stream(&r, 2);
    call(&r, "picture-edit", &[]);
    editor(&r, "layout-clicked", vec![json!(1)]);
    assert_eq!(r.text("picture-status"), "Telescope still shows Both");
    let run = |id: &str, params: Value| {
        telescope_shell::host::Ctx { state: &mut r.w.state.borrow_mut(), me: "shortcuts".into() }.run_action("composite", id, &params);
        r.pump();
    };
    run("composite.layout", json!({"op": "set", "option": "Desk"}));
    assert_eq!(r.w.state.borrow().picture.layout, "Desk");
    call(&r, "picture-back", &[]);
    run("composite.on", json!({"op": "off"}));
    r.until("it's off with its cameras", |r| r.streaming() == ["pixel"]);
    run("composite.on", json!({"op": "on"}));
    r.until("and back", |r| r.streaming().len() == 2);
}

#[test]
fn a_source_added_from_the_editor_is_in_the_picture() {
    let r = opened("pic-add", joined(), true);
    stream(&r, 2);
    call(&r, "picture-edit", &[]);
    editor(&r, "add-camera", vec![json!(1)]);
    assert!(!r.w.cameras_open(), "Add a source comes up");
    r.link.pair("new", "New phone");
    r.emit(telescope_core::event::Event::AddSourceClosed);
    r.until("it streams", |r| r.streaming().contains(&"new".to_string()));
    assert!(r.flag("cameras-editing"));
    let Some(SValue::Model(rows)) = r.w.ui_property("composite", "editor", "streams") else { panic!("the list") };
    use slint::Model;
    assert_eq!(rows.row_count(), 3);
    is_going(&r, &[("pixel", 0), ("oneplus", NOWHERE), ("new", NOWHERE + 1)]);
}

#[test]
fn the_main_window_has_a_tile_for_it_that_switches_layouts() {
    let r = opened("pic-tile", joined(), true);
    stream(&r, 2);
    let tile = r.rows("tiles")[0].clone();
    assert_eq!(tile["joined"], "true");
    call(&r, "tile-layout", &[SValue::Number(1.0)]);
    assert_eq!(r.w.state.borrow().picture.layout, "Desk");
}

/// The first control with this name in the window, clicked in its middle.
fn click(r: &Rig, label: &str) {
    use slint::platform::{PointerEventButton, WindowEvent};
    let button = ElementHandle::find_by_accessible_label(&r.w.ui, label).next().unwrap_or_else(|| panic!("no {label} among {:?}", ElementHandle::find_by_element_type_name(&r.w.ui, "Button").filter_map(|b| b.accessible_label()).collect::<Vec<_>>()));
    let (p, s) = (button.absolute_position(), button.size());
    let (position, button) = (slint::LogicalPosition::new(p.x + s.width / 2.0, p.y + s.height / 2.0), PointerEventButton::Left);
    for event in [WindowEvent::PointerMoved { position }, WindowEvent::PointerPressed { position, button }, WindowEvent::PointerReleased { position, button }] {
        r.w.ui.window().dispatch_event(event);
    }
    r.pump();
}

#[test]
fn a_layout_is_saved_renamed_and_deleted_with_the_pointer_and_the_keys() {
    let r = opened("pic-names", joined(), true);
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 900.0));
    r.w.ui.show().unwrap();
    call(&r, "picture-edit", &[]);
    r.w.process();
    let flag = |name: &str| r.w.ui_property("composite", "editor", name) == Some(SValue::Bool(true));
    click(&r, "Save as new");
    assert!(flag("asking-name"));
    click(&r, "Cancel");
    assert!(!flag("asking-name"));
    click(&r, "Save as new");
    r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: "\n".into() });
    r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyReleased { text: "\n".into() });
    r.pump();
    assert!(!flag("asking-name") && flag("saved"));
    assert_eq!(r.w.state.borrow().picture.layouts, ["Both", "Desk", "Layout 3"]);
    click(&r, "Rename");
    assert!(flag("asking-name"));
    editor(&r, "name-cancelled", vec![]);
    click(&r, "Delete");
    assert_eq!(r.w.state.borrow().picture.layouts, ["Both", "Desk"]);
    click(&r, "Undo: Layout 3");
    assert_eq!(r.w.state.borrow().picture.layouts, ["Both", "Desk", "Layout 3"]);
}

/// Notes which stream is on the first virtual camera whenever one is about to open it.
struct Watches(std::sync::Arc<std::sync::Mutex<Vec<Option<String>>>>);

impl Plugin for Watches {
    fn info(&self) -> telescope_core::plugin::PluginInfo {
        telescope_core::plugin::PluginInfo { name: "watches".into(), title: "Watches".into(), ..Default::default() }
    }
    fn on_stream_starting(&mut self, host: &mut dyn telescope_core::host::Host) {
        self.0.lock().unwrap().push(host.stream_on_camera(0).map(|(id, ..)| id));
    }
}

#[test]
fn a_camera_taken_out_of_the_picture_carries_it_from_its_first_frame() {
    let told = std::sync::Arc::default();
    let r = opened_with("pic-hidden-start", two(), true, "Desk", vec![Box::new(Watches(std::sync::Arc::clone(&told)))]);
    stream(&r, 2);
    assert_eq!(told.lock().unwrap().first(), Some(&Some("pixel".to_string())), "known before its worker is there");
}

#[test]
fn a_camera_put_on_a_place_takes_the_room_of_the_oldest_one_in_the_picture() {
    let r = opened("pic-room", json!([{"source": "pixel", "output": 0}, {"source": "oneplus"}, {"source": "third"}, {"source": "fourth"}]), true);
    r.link.pair("fourth", "Fourth");
    r.link.pair("fifth", "Fifth");
    stream(&r, 4);
    pick(&r, 1, "fifth");
    r.until("it streams in the place of another", |r| r.streaming().contains(&"fifth".to_string()));
    is_going(&r, &[("pixel", 0), ("third", NOWHERE + 1), ("fourth", NOWHERE + 2), ("fifth", 1)]);
}

#[test]
fn the_editor_says_why_nothing_carries_the_picture() {
    let r = opened("pic-no-carrier", json!([{"source": "pixel", "output": 1}, {"source": "oneplus", "output": 2}]), false);
    stream(&r, 2);
    let id = picture_id(&r);
    pick(&r, 0, &id);
    call(&r, "picture-show", &[]);
    let says = r.text("picture-status");
    assert_eq!(says, "All its cameras go to a virtual camera of their own. Take one of them out there.");
    let there = |name: &str| r.w.ui_property("composite", "editor", name);
    let Some(SValue::Model(layouts)) = there("layouts") else { panic!("the list") };
    use slint::Model;
    assert!(layouts.iter().all(|l| matches!(l, SValue::Struct(l) if l.get_field("on-now") == Some(&SValue::Bool(false)))), "nothing is on now");
    call(&r, "picture-back", &[]);
    assert_eq!(r.rows("camera-places")[0]["problem"], says);
    // One of them taken out of its place carries it
    call(&r, "camera-remove", &[SValue::Number(2.0)]);
    call(&r, "picture-edit", &[]);
    assert_eq!(r.text("picture-status"), "On Telescope now");
}

#[test]
fn the_window_knows_when_the_layout_isnt_saved() {
    let r = opened("pic-unsaved", joined(), true);
    stream(&r, 2);
    call(&r, "picture-edit", &[]);
    assert!(!r.flag("picture-changed"));
    editor(&r, "stream-picked", vec![json!(0)]);
    editor(&r, "radius-moved", vec![json!(30.0)]);
    assert!(r.flag("picture-changed") && !r.flag("picture-unseen"));
}

#[test]
fn the_preview_shows_the_picture_whichever_camera_is_picked() {
    let cameras = json!([{"source": "pixel", "output": 0}, {"source": "oneplus"}, {"source": "third", "output": 1}]);
    let r = opened("pic-preview", cameras, false);
    stream(&r, 2);
    let focus = |id: &str| {
        r.w.with_flow(|flow, host| flow.focus_stream(host, id));
        r.pump();
        assert_eq!(r.shown().as_deref(), Some(id), "the cards are that camera's");
    };
    let drawn = || r.w.preview_source();
    let own = || r.w.state.borrow().preview_own_told;
    focus("third");
    assert!(drawn().as_deref() == Some("third") && own(), "off, it's the camera picked");
    // Just switched on
    editor(&r, "put-on", vec![]);
    r.until("all of its cameras stream", |r| r.streaming().len() == 3);
    assert_eq!((drawn().as_deref(), own()), (Some("pixel"), false));
    for id in ["oneplus", "pixel", "third"] {
        focus(id);
        assert_eq!((drawn().as_deref(), own()), (Some("pixel"), false), "{id} picked in the tiles");
    }
    // The stream it goes out on stops: another one carries it
    call(&r, "tile-stop", &[SValue::String("pixel".into())]);
    r.until("it's gone", |r| r.streaming().len() == 2);
    assert_eq!((drawn().as_deref(), own()), (Some("oneplus"), false));
    // With none left to carry it, it's the camera there is
    call(&r, "tile-stop", &[SValue::String("oneplus".into())]);
    r.until("that too", |r| r.streaming() == ["third"]);
    assert_eq!((drawn().as_deref(), own()), (Some("third"), true));
}

#[test]
fn switched_off_the_preview_is_the_picked_camera_again() {
    let r = opened("pic-preview-off", two(), true);
    stream(&r, 2);
    r.w.with_flow(|flow, host| flow.focus_stream(host, "oneplus"));
    r.pump();
    assert_eq!(r.w.preview_source().as_deref(), Some("pixel"));
    editor(&r, "take-off", vec![]);
    assert_eq!(r.w.preview_source().as_deref(), Some("oneplus"));
    assert!(r.w.state.borrow().preview_own_told);
}
