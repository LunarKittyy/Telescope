//! Several cameras in one picture as what goes to the first virtual camera: put on and taken off in the Cameras window, with cameras that have
//! no virtual camera of their own, and its editor in that window.
use crate::rig;

use i_slint_backend_testing::ElementHandle;
use rig::{Listener, Picker, Rig};
use serde_json::{json, Value};
use slint::ComponentHandle;
use slint_interpreter::Value as SValue;
use telescope_core::host::{HostSettings, HostShell as _};
use telescope_core::plugin::Plugin;
use telescope_core::ui::UiEvent;
use telescope_shell::worker::VideoWorker as _;
use telescope_effects::composite_plugin::CompositePlugin;

/// The number a stream with no virtual camera goes by.
const NOWHERE: u32 = 9;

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
    let r = Rig::seeded_with_tray(name, config, |link, _| {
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
fn a_camera_nobody_picked_for_telescope_only_carries_the_picture_there() {
    let r = opened("pic-only-carries", json!([{"source": "pixel"}, {"source": "oneplus", "output": 1}]), true);
    stream(&r, 2);
    let carries = |id: &str| (0..r.workers_made()).map(|n| r.worker(n)).rfind(|w| w.source_id() == Some(id)).unwrap().only_carries.load(std::sync::atomic::Ordering::SeqCst);
    is_going(&r, &[("pixel", 0), ("oneplus", 1)]);
    assert_eq!((carries("pixel"), carries("oneplus")), (true, false));
    pick(&r, 0, "pixel");
    assert_eq!((is_on(&r), carries("pixel")), (false, false), "it goes there by itself now");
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
fn escape_closes_the_editor_after_the_picture_was_shown() {
    use slint::platform::{Key, WindowEvent};
    let press = |r: &Rig, key: Key| {
        r.w.ui.window().dispatch_event(WindowEvent::KeyPressed { text: key.into() });
        r.w.ui.window().dispatch_event(WindowEvent::KeyReleased { text: key.into() });
        r.skip(500);
    };
    let r = opened("picture-escape", two(), false);
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 900.0));
    r.w.ui.show().unwrap();
    stream(&r, 2);
    let id = picture_id(&r);
    call(&r, "camera-pick", &[SValue::Number(0.0)]);
    r.skip(500);
    assert!(ElementHandle::find_by_accessible_label(&r.w.ui, "Close the list").next().is_some());
    call(&r, "camera-picked", &[SValue::Number(0.0), SValue::String(id.into())]);
    r.skip(500);
    for key in [Key::Backtab, Key::Return] {
        press(&r, key);
    }
    r.until("it goes out", is_on);
    r.skip(500);
    r.skip(500);
    assert!(r.w.cameras_open());
    press(&r, Key::Escape);
    r.skip(500);
    r.skip(500);
    assert!(!r.w.cameras_open());
}

#[test]
fn a_tile_the_rows_layout_depends_on_follows_its_picture() {
    use slint::{Model, ModelRc, VecModel};
    let r = opened("picture-tile", joined(), true);
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 900.0));
    r.w.ui.show().unwrap();
    stream(&r, 2);
    let Ok(SValue::Model(now)) = r.w.ui.get_property("tiles") else { panic!("tiles") };
    // The picture and four cameras: only then does the row look at what the first tile is
    let tiles = std::rc::Rc::new(VecModel::from([0, 1, 1, 1, 1].map(|n| now.row_data(n).unwrap()).to_vec()));
    r.w.ui.set_property("tiles", SValue::Model(ModelRc::from(tiles.clone()))).unwrap();
    // Looking also builds what is there
    let drawn = || {
        let first = ElementHandle::find_by_element_type_name(&r.w.ui, "StreamTile").next().expect("the first tile").absolute_position();
        ElementHandle::find_by_element_type_name(&r.w.ui, "Image").any(|i| i.size().width > 100.0 && i.absolute_position().y > first.y && (i.absolute_position().x - first.x).abs() < 20.0)
    };
    assert!(!drawn(), "nothing to show yet");
    let picture = SValue::Image(slint::Image::from_rgb8(slint::SharedPixelBuffer::new(16, 9)));
    r.w.ui.set_property("tile-thumbs", SValue::Model(ModelRc::new(VecModel::from(vec![picture])))).unwrap();
    assert!(drawn());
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
    assert!(!r.w.asks_for_slots() && r.cameras.asked.lock().unwrap().is_empty());
    let r2 = r.rows("camera-places");
    assert_eq!(r2[1]["filled"], "false");
}

#[test]
fn a_running_fifth_camera_never_goes_to_a_virtual_camera_that_isnt_there() {
    let r = opened("pic-fifth", json!([{"source": "pixel", "output": 0}, {"source": "oneplus", "output": 1}, {"source": "third", "output": 4}]), true);
    r.cameras.extras.store(0, std::sync::atomic::Ordering::SeqCst);
    stream(&r, 2);
    is_going(&r, &[("pixel", 0), ("third", 4)]);
    pick(&r, 4, "oneplus");
    is_going(&r, &[("pixel", 0), ("third", 4)]);
    assert!(r.w.asks_for_slots(), "it asks to set that one up");
}

#[test]
fn a_camera_picked_beside_the_picture_is_there_after_the_password_it_took() {
    use std::sync::atomic::Ordering;
    let r = opened("pic-pick-setup", joined(), true);
    r.cameras.extras.store(0, Ordering::SeqCst);
    stream(&r, 2);
    pick(&r, 2, "third");
    assert!(r.w.asks_for_slots());
    r.w.ui.invoke("slots-answered", &[SValue::Bool(true)]).unwrap();
    r.until("it streams there", |r| r.streaming().len() == 3);
    assert_eq!(r.rows("camera-places")[2]["name"], "Third");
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
fn a_camera_only_the_editor_shows_stops_while_telescope_is_in_the_tray() {
    let r = opened("pic-editor-tray", joined(), false);
    r.w.show_window();
    stream(&r, 1);
    call(&r, "picture-edit", &[]);
    r.until("the other one is there to look at", |r| r.streaming().len() == 2);
    r.w.ui.hide().unwrap();
    r.w.report_shown();
    r.skip(10_100);
    r.until("nobody sees it", |r| r.streaming() == ["pixel"]);
    r.w.show_window();
    r.until("the editor is up again", |r| r.streaming().len() == 2);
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
    r.until("its other camera comes along", |r| r.streaming().len() == 3);
    call(&r, "picture-back", &[]);
    run("composite.on", json!({"op": "off"}));
    r.until("it's off with its cameras", |r| r.streaming() == ["pixel"]);
    run("composite.on", json!({"op": "on"}));
    r.until("and back", |r| r.streaming().len() == 3);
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

#[test]
fn a_layout_goes_out_on_another_camera_while_the_one_that_carries_it_is_gone() {
    use telescope_shell::worker::WorkerEvent;
    let r = opened("pic-carrier-gone", json!([{"source": "pixel", "output": 0}, {"source": "oneplus"}, {"source": "third", "output": 1}]), true);
    stream(&r, 3);
    is_going(&r, &[("pixel", 0), ("third", 1), ("oneplus", NOWHERE)]);
    let gone = || {
        r.worker(0).says("ok", "Streaming");
        r.pump();
        r.worker(0).says("reconnecting", "Stream dropped - reconnecting");
        r.pump();
        r.w.with_flow(|flow, host| flow.park(host, &r.source("pixel")));
    };
    gone();
    is_going(&r, &[("pixel", NOWHERE + 1), ("third", 1), ("oneplus", 0)]);
    assert!(!r.worker(2).is_parked());
    r.worker(0).event(WorkerEvent::Reconnected);
    is_going(&r, &[("pixel", 0), ("third", 1), ("oneplus", NOWHERE)]);
    assert!(!r.worker(0).is_parked() && !r.worker(2).is_parked());
    // Off while it's gone, Telescope is still that camera's
    gone();
    telescope_shell::host::Ctx { state: &mut r.w.state.borrow_mut(), me: "shortcuts".into() }.run_action("composite", "composite.on", &json!({"op": "off"}));
    r.w.process();
    r.until("only the two with a virtual camera are left", |r| r.streaming().len() == 2);
    is_going(&r, &[("pixel", 0), ("third", 1)]);
}

#[test]
fn its_tile_says_when_no_camera_carries_it_any_more_and_drops_the_old_picture() {
    let r = opened("pic-tile-gone", json!([{"source": "pixel", "output": 0}, {"source": "oneplus", "output": 1}, {"source": "third", "output": 2}]), true);
    r.w.ui.show().unwrap();
    stream(&r, 3);
    let id = r.rows("tiles")[0]["id"].clone();
    let tile = || r.tile(&id).expect("the picture's tile");
    assert_eq!((tile()["output"].as_str(), tile()["state"].as_str()), ("to Telescope", ""));
    r.worker(0).slot().publish(rig::frame());
    r.w.update_thumbnails();
    r.until("its picture", |r| r.tile_pictured(&id));
    r.w.with_flow(|flow, host| flow.stop_stream(host, Some("pixel")));
    r.pump();
    assert_eq!(tile()["output"], "not going out");
    assert_eq!(tile()["state"], "All its cameras go to a virtual camera of their own. Take one of them out there.");
    assert!(!r.tile_pictured(&id), "the last picture stayed on the tile");
    r.w.with_flow(|flow, host| flow.start_next_to(host, "pixel"));
    r.until("it goes out again", |_| tile()["output"] == "to Telescope" && tile()["state"].is_empty());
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

#[test]
fn the_name_of_a_deleted_layout_that_doesnt_fit_is_in_a_tooltip() {
    let r = opened("pic-long-name", joined(), true);
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 900.0));
    r.w.ui.show().unwrap();
    call(&r, "picture-edit", &[]);
    r.w.process();
    let long = "Everybody round the big table with the whiteboard behind them";
    for name in ["Desk", long] {
        click(&r, "Save as new");
        editor(&r, "name-entered", vec![json!(name.replace("Desk", "Short"))]);
        r.pump();
        click(&r, "Delete");
        r.skip(400);
        // As it was saved, which cuts off a name that goes on for too long
        let Some(SValue::String(saved)) = r.w.ui_property("composite", "editor", "lost-name") else { panic!("nothing was deleted") };
        assert_eq!(r.tip_over(&format!("Deleted: {saved}")), name == long, "{saved}");
    }
    if let Some(dir) = std::env::var_os("PICTURE_SHOTS") {
        r.skip(400);
        telescope_shell::offscreen::draw(r.w.ui.window(), 1380.0, 900.0, 3.0).expect("a picture").save_png(&std::path::Path::new(&dir).join("deleted-layout-tooltip.png")).unwrap();
    }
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
    let more = ["p4", "p5", "p6", "p7", "p8", "p9"];
    let cameras = [json!({"source": "pixel", "output": 0})].into_iter().chain(["oneplus", "third"].iter().chain(&more).map(|id| json!({"source": id}))).collect();
    let r = opened("pic-room", cameras, true);
    more.iter().chain(&["tenth"]).for_each(|id| r.link.pair(id, id));
    stream(&r, 9);
    pick(&r, 1, "tenth");
    r.until("it streams in the place of another", |r| r.streaming().contains(&"tenth".to_string()));
    let (places, streaming) = ((NOWHERE + 1..).zip(["third"].iter().chain(&more)), r.streaming());
    assert_eq!(streaming.len(), 9);
    let stayed: Vec<(&str, u32)> = places.map(|(n, id)| (*id, n)).collect();
    is_going(&r, &[&[("pixel", 0)], &stayed[..], &[("tenth", 1)]].concat());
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

/// A part of the example scene as a camera's frame: where it starts and how wide it is, of 1.
fn camera_picture(x: f32, y: f32, part: f32) -> telescope_core::frame::Frame {
    use telescope_core::frame::{Frame, PixelFormat};
    let image = image::open(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/effects/assets/framing-scene.jpg")).unwrap().to_rgb8();
    let of = |whole: u32, part: f32| (whole as f32 * part) as u32 & !1;
    let (w, h) = (of(image.width(), part), of(image.height(), part));
    let rgb = image::imageops::crop_imm(&image, of(image.width(), x), of(image.height(), y), w, h).to_image().into_raw();
    let mut data = vec![0; PixelFormat::I420.size(w, h)];
    telescope_core::image::rgb_to_420(&rgb, w as usize, h as usize, &mut data, false);
    let mut frame = Frame::new(w, h, PixelFormat::I420, data);
    frame.time_ns = telescope_core::time::monotonic_ns();
    frame
}

/// Waits until the list has every layout's small picture.
fn small_pictures_drawn(r: &Rig) {
    r.until("the small pictures", |r| {
        r.skip(100);
        telescope_shell::scenes::layouts_drawn(&r.w, "composite")
    });
}

/// PICTURE_SHOTS=dir: the editor with four layouts, in Dark and Light.
#[test]
fn shots_of_the_editor() {
    let Ok(dir) = std::env::var("PICTURE_SHOTS") else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let t = |id: &str, x: f64, y: f64, w: f64, h: f64| json!({"source_id": id, "name": id, "x": x, "y": y, "w": w, "h": h});
    let with = |mut a: Value, more: Value| { a.as_object_mut().unwrap().extend(more.as_object().unwrap().clone()); a };
    let layouts = json!([
        {"name": "Desk and me", "tiles": [t("oneplus", 0.0, 0.0, 1.0, 1.0), with(t("pixel", 0.70, 0.64, 0.27, 0.31), json!({"radius": 40, "border": 6}))]},
        {"name": "Side by side", "tiles": [t("pixel", 0.02, 0.2, 0.47, 0.6), t("oneplus", 0.51, 0.2, 0.47, 0.6)], "background": "#3b2a63"},
        {"name": "All three", "tiles": [t("oneplus", 0.0, 0.0, 0.62, 1.0), t("pixel", 0.62, 0.0, 0.38, 0.5), t("third", 0.62, 0.5, 0.38, 0.5)]},
        {"name": "On a photo", "tiles": [with(t("pixel", 0.06, 0.12, 0.4, 0.76), json!({"radius": 90, "crop_l": 0.2, "crop_r": 0.2})), t("third", 0.55, 0.3, 0.4, 0.4)],
         "picture": std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates/effects/tests/fixtures/backdrop_small.png")},
    ]);
    let config = json!({"plugins": {"on": ["composite"]}, "selected_device": "fourth", "cameras": [{"source": "fourth", "output": 0}, {"source": "pixel"}, {"source": "oneplus"}, {"source": "third"}],
        "plugin_configs": {"composite": {"on": true, "layout": layouts[0], "layouts": layouts}}});
    let r = Rig::seeded("pic-shots", config, |link, _| {
        link.pair("third", "Third");
        link.pair("fourth", "Fourth");
        let reader: telescope_effects::shared::PictureReader = std::sync::Arc::new(|path: &str| {
            let image = image::open(path).map_err(|e| e.to_string())?.to_rgba8();
            Ok(telescope_core::frame::Frame::new(image.width(), image.height(), telescope_core::frame::PixelFormat::Rgba, image.into_raw()))
        });
        vec![Box::new(CompositePlugin::with(reader, None)) as Box<dyn Plugin>, Box::new(Picker(link.clone()))]
    });
    stream(&r, 4);
    let feed = || for (n, (x, y, part)) in [(0.0, 0.0, 1.0), (0.32, 0.0, 0.36), (0.0, 0.0, 1.0), (0.55, 0.0, 0.45)].into_iter().enumerate() {
        r.worker(n).slot().publish(camera_picture(x, y, part));
    };
    feed();
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 950.0));
    r.w.ui.show().unwrap();
    r.w.open_cameras();
    call(&r, "picture-edit", &[]);
    for (look, theme) in [(0, "dark"), (3, "light")] {
        r.w.ui.set_global_property("Theme", "look", SValue::Number(look.into())).unwrap();
        for n in 0..4 {
            feed();
            editor(&r, "layout-clicked", vec![json!(n)]);
            for _ in 0..8 {
                r.tick(100);
            }
            small_pictures_drawn(&r);
            let shot = telescope_shell::offscreen::draw(r.w.ui.window(), 1380.0, 950.0, 1.0).expect("a picture");
            shot.save_png(&std::path::Path::new(&dir).join(format!("{theme}-{}.png", n + 1))).unwrap();
        }
    }
}

/// How the solid green picture sits in a drawn window: its width and height, and whether anything but the dialog is right around it.
fn stage(shot: &telescope_shell::offscreen::Picture) -> (u32, u32, Vec<String>) {
    let (w, h) = (shot.width as usize, shot.height as usize);
    let at = |x: usize, y: usize| -> [u8; 3] { shot.rgba[(y * w + x) * 4..][..3].try_into().unwrap() };
    let green = |x: usize, y: usize| at(x, y) == [0, 255, 0];
    let (x0, y0) = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).find(|&(x, y)| green(x, y)).expect("the picture");
    let x1 = (x0..w).take_while(|&x| green(x, y0)).last().unwrap();
    let y1 = (y0..h).take_while(|&y| green(x0, y)).last().unwrap();
    let mut wrong = Vec::new();
    let missing = (y0..=y1).flat_map(|y| (x0..=x1).map(move |x| (x, y))).filter(|&(x, y)| !green(x, y)).count();
    if missing > 0 {
        wrong.push(format!("{missing} pixels of it are missing"));
    }
    let dialog = at(x0, y0 - 6);
    for d in 1..=6 {
        for (side, there) in [("above", (x0..=x1).all(|x| at(x, y0 - d) == dialog)), ("below", (x0..=x1).all(|x| at(x, y1 + d) == dialog)),
            ("left", (y0..=y1).all(|y| at(x0 - d, y) == dialog)), ("right", (y0..=y1).all(|y| at(x1 + d, y) == dialog))] {
            if !there {
                wrong.push(format!("something {side}, {d} px away"));
            }
        }
    }
    ((x1 + 1 - x0) as u32, (y1 + 1 - y0) as u32, wrong)
}

telescope_core::shares!(the_picture_in_the_editor_has_its_own_shape_with_nothing_around_it: a, b, c, d);

fn the_picture_in_the_editor_has_its_own_shape_with_nothing_around_it(share: telescope_core::testing::Share) {
    let mut wrong = Vec::new();
    for (w, h) in share.of([(1920, 1080), (1440, 1080), (1080, 1080), (1080, 1920)]) {
        let green = json!({"name": "Green", "tiles": [], "background": "#00ff00"});
        let config = json!({"plugins": {"on": ["composite"]}, "selected_device": "pixel", "cameras": joined(),
            "plugin_configs": {"composite": {"on": true, "layout": green, "layouts": [green]}}});
        let r = Rig::seeded(&format!("pic-stage-{w}-{h}"), config, |link, heard| {
            let mut setup = Listener::new("setup", heard);
            setup.config = json!({"canvas_preset": telescope_core::canvas::CUSTOM, "custom_canvas_w": w, "custom_canvas_h": h});
            vec![Box::new(setup) as Box<dyn Plugin>, Box::new(CompositePlugin::new()), Box::new(Picker(link.clone()))]
        });
        r.w.ui.show().unwrap();
        r.w.open_cameras();
        call(&r, "picture-edit", &[]);
        r.until("the picture in the editor", |r| {
            r.skip(100);
            let shot = telescope_shell::offscreen::draw(r.w.ui.window(), 1380.0, 950.0, 1.0).expect("a picture");
            shot.rgba.as_chunks::<4>().0.contains(&[0, 255, 0, 255])
        });
        for (width, height) in [(1380.0, 950.0), (1213.0, 871.0), (1537.0, 1101.0), (1001.0, 1303.0)] {
            for scale in [1.0, 1.25, 1.5] {
                let shot = telescope_shell::offscreen::draw(r.w.ui.window(), width, height, scale).expect("a picture");
                let (pw, ph, mut faults) = stage(&shot);
                if (f64::from(ph) - f64::from(pw) * f64::from(h) / f64::from(w)).abs() > 0.51 {
                    faults.push("another shape".into());
                }
                println!("{w} x {h} in {width} x {height} at {scale}: {pw} x {ph} px {faults:?}");
                if !faults.is_empty() {
                    wrong.push(format!("{w} x {h} in {width} x {height} at {scale}: {pw} x {ph}, {faults:?}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// The layouts' small pictures as the list has them: (image size, how many pixels each has).
fn small_pictures(r: &Rig) -> ((u32, u32), (f64, f64)) {
    let prop = |name: &str| r.w.ui_property("composite", "editor", name);
    let Some(SValue::Image(sheet)) = prop("thumbs") else { panic!("the pictures") };
    let number = |name: &str| match prop(name) { Some(SValue::Number(n)) => n, other => panic!("{name}: {other:?}") };
    let size = sheet.size();
    ((size.width, size.height), (number("thumb-w"), number("thumb-h")))
}

#[test]
fn the_list_has_a_small_picture_of_each_layout_at_the_screens_own_pixels() {
    let r = opened("pic-thumbs", joined(), true);
    r.w.ui.show().unwrap();
    // The window is at that scale before the editor is there the first time
    let draw = |scale| telescope_shell::offscreen::draw(r.w.ui.window(), 1380.0, 950.0, scale).expect("a picture");
    draw(1.5);
    call(&r, "picture-edit", &[]);
    draw(1.5);
    r.until("their size is told", |r| {
        r.skip(20);
        small_pictures(r).1.1 == 51.0
    });
    for scale in [1.0_f32, 1.5] {
        draw(scale);
        r.pump();
        let ((w, h), one) = small_pictures(&r);
        assert_eq!((f64::from(w), f64::from(h)), (one.0, one.1 * 2.0), "one under another");
        assert_eq!(one.1, f64::from(34.0 * scale), "as many pixels as the list has for it");
        small_pictures_drawn(&r);
    }
    call(&r, "picture-back", &[]);
    call(&r, "picture-edit", &[]);
    assert_eq!(small_pictures(&r).0.1, 102, "and they're there when it opens again");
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

/// The cards were OnePlus's when everything was stopped, which is only in the picture.
#[test]
fn switched_off_while_stopped_telescope_has_the_camera_picked_for_it() {
    let r = opened("pic-off-stopped", joined(), true);
    stream(&r, 2);
    r.w.with_flow(|flow, host| flow.focus_stream(host, "oneplus"));
    r.w.stop_all_streams();
    r.pump();
    assert_eq!(r.w.state.borrow().selected.as_deref(), Some("oneplus"));
    editor(&r, "take-off", vec![]);
    assert_eq!((places(&r)[0].as_str(), r.w.state.borrow().selected.as_deref()), ("Pixel", Some("pixel")));
    stream(&r, 3);
    is_going(&r, &[("pixel", 0)]);
}

/// A preset of the picture with these cameras in it, picked the way the Presets window does.
fn preset(r: &Rig, cameras: &[&str]) {
    let tiles: Vec<Value> = cameras.iter().enumerate().map(|(i, id)| tile(id, i as f64 * 0.2)).collect();
    let cfg = json!({"on": true, "layout": {"name": "", "tiles": tiles}});
    telescope_shell::host::Ctx { state: &mut r.w.state.borrow_mut(), me: "presets".into() }.apply_preset("composite", &cfg);
}

#[test]
fn a_preset_that_brings_the_picture_brings_its_cameras() {
    let r = opened("pic-preset", json!([{"source": "pixel", "output": 0}]), false);
    stream(&r, 1);
    // Picked twice before the window got to the first
    preset(&r, &["pixel", "oneplus"]);
    preset(&r, &["pixel", "oneplus"]);
    r.w.process();
    assert!(is_on(&r));
    r.until("the layout's other camera streams", |r| r.streaming().contains(&"oneplus".to_string()));
    r.skip(500);
    assert_eq!((r.workers_made(), r.streaming().len()), (2, 2), "started once");
    // An undo leaves everything as it was
    undo_preset(&r);
    r.until("the camera it brought stops", |r| r.streaming() == ["pixel"]);
    assert!(!is_on(&r) && !r.w.state.borrow().grid.borrow().keeps("oneplus"));
}

#[test]
fn a_preset_picked_while_nothing_streams_starts_no_camera_until_start() {
    let r = opened("pic-preset-idle", json!([{"source": "pixel", "output": 0}]), false);
    preset(&r, &["pixel", "oneplus"]);
    r.w.process();
    r.skip(500);
    assert!(is_on(&r) && r.workers_made() == 0 && r.streaming().is_empty());
    assert!(r.w.state.borrow().grid.borrow().only_in_picture("oneplus"));
    stream(&r, 2);
    r.until("both stream", |r| r.streaming().len() == 2);
}

#[test]
fn a_preset_picked_while_a_camera_starts_brings_the_others_after_it() {
    let r = opened("pic-preset-starting", json!([{"source": "pixel", "output": 0}]), false);
    r.link.hold_wakes(true);
    r.w.toggle_stream();
    r.pump();
    preset(&r, &["pixel", "oneplus"]);
    r.w.process();
    r.pump();
    r.link.hold_wakes(false);
    r.until("both stream", |r| r.streaming().len() == 2);
    r.skip(500);
    assert_eq!(r.workers_made(), 2);
    let slots: Vec<(String, u32)> = r.w.streams.flow.borrow().sessions.streams.iter().map(|s| (s.id_str().to_string(), s.slot())).collect();
    assert!(slots.contains(&("pixel".into(), 0)), "{slots:?}");
}

#[test]
fn a_preset_works_without_the_cameras_that_are_away_and_says_which() {
    let r = opened("pic-preset-away", json!([{"source": "pixel", "output": 0}]), false);
    stream(&r, 1);
    preset(&r, &["pixel", "webcam:gone", "webcam:lost", "oneplus"]);
    r.w.process();
    r.until("those that are there stream", |r| r.streaming().len() == 2);
    r.skip(500);
    assert!(is_on(&r) && r.streaming().iter().all(|id| ["pixel", "oneplus"].contains(&id.as_str())));
    assert!(r.banners_up().is_empty(), "{:?}", r.banners_up());
    let place = r.rows("camera-places").remove(0);
    assert!(["webcam:gone", "webcam:lost"].iter().all(|id| place["missing"].contains(&format!("{id} isn't streaming."))), "{place:?}");
}

#[test]
fn a_preset_with_phones_that_dont_answer_shows_one_banner_and_goes_on() {
    let r = opened("pic-preset-off", json!([{"source": "pixel", "output": 0}]), false);
    stream(&r, 1);
    *r.link.wake_error.lock().unwrap() = Some("The phone doesn't answer.".into());
    preset(&r, &["pixel", "oneplus", "third"]);
    r.w.process();
    r.until("it says so", |r| !r.banners_up().is_empty());
    r.skip(1000);
    assert!(is_on(&r) && r.streaming() == ["pixel"]);
    assert_eq!(r.banners_up().len(), 1, "{:?}", r.banners_up());
    let place = r.rows("camera-places").remove(0);
    assert!(["OnePlus", "Third"].iter().all(|name| place["missing"].contains(&format!("{name} isn't streaming."))), "{place:?}");
    // Back again, the next pick starts them
    *r.link.wake_error.lock().unwrap() = None;
    preset(&r, &["pixel", "oneplus", "third"]);
    r.w.process();
    r.until("all three stream", |r| r.streaming().len() == 3);
}

/// Takes the picture off again the way an undo of the preset does.
fn undo_preset(r: &Rig) {
    let before = json!({"on": false, "layout": {"name": "", "tiles": [tile("pixel", 0.0), tile("oneplus", 0.5)]}});
    telescope_shell::host::Ctx { state: &mut r.w.state.borrow_mut(), me: "mcp".into() }.put_back("composite", &before);
    r.w.process();
}

#[test]
fn a_preset_starts_a_camera_on_a_place_with_no_virtual_camera_and_leaves_it_there() {
    let r = opened("pic-preset-place", json!([{"source": "pixel", "output": 0}, {"source": "oneplus", "output": 5}]), false);
    let place = || r.w.state.borrow().grid.borrow().output_of("oneplus");
    stream(&r, 1);
    *r.link.wake_error.lock().unwrap() = Some("The phone doesn't answer.".into());
    preset(&r, &["pixel", "oneplus"]);
    r.w.process();
    r.until("it says why", |r| !r.banners_up().is_empty() || r.rows("camera-places").iter().any(|p| !p["missing"].is_empty() || !p["problem"].is_empty()));
    r.skip(1000);
    assert_eq!((r.streaming(), place()), (vec!["pixel".to_string()], Some(5)));
    // On again, the next pick starts it
    *r.link.wake_error.lock().unwrap() = None;
    preset(&r, &["pixel", "oneplus"]);
    r.w.process();
    r.until("both stream", |r| r.streaming().len() == 2);
    is_going(&r, &[("pixel", 0), ("oneplus", 5)]);
    undo_preset(&r);
    r.until("nothing takes it any more", |r| r.streaming() == ["pixel"]);
    assert_eq!(place(), Some(5), "the place was there before the preset");
}

#[test]
fn a_camera_a_preset_brought_stays_once_it_has_a_place() {
    for output in [1, 6] {
        let r = opened("pic-preset-kept", json!([{"source": "pixel", "output": 0}]), false);
        stream(&r, 1);
        preset(&r, &["pixel", "oneplus"]);
        r.w.process();
        r.until("both stream", |r| r.streaming().len() == 2);
        pick(&r, output, "oneplus");
        r.w.process();
        r.pump();
        assert_eq!(r.w.state.borrow().grid.borrow().output_of("oneplus"), Some(output));
        undo_preset(&r);
        r.skip(500);
        assert_eq!(r.w.state.borrow().grid.borrow().output_of("oneplus"), Some(output), "it was put there by hand");
        assert_eq!(r.streaming().len(), if output == 1 { 2 } else { 1 });
    }
}

#[test]
fn a_preset_brings_no_more_cameras_than_there_is_room_for() {
    let full: Vec<Value> = (0..telescope_core::output::MAX_STREAMS).map(|n| json!({"source": if n == 0 { "pixel".into() } else { format!("webcam:{n}") }, "output": n})).collect();
    let r = opened("pic-preset-full", json!(full), false);
    let kept = r.w.state.borrow().grid.borrow().kept();
    r.w.toggle_stream();
    r.until("the one that is there streams", |r| r.streaming() == ["pixel"]);
    preset(&r, &["pixel", "oneplus"]);
    r.w.process();
    r.skip(500);
    assert!(is_on(&r) && r.streaming() == ["pixel"]);
    assert_eq!(r.w.state.borrow().grid.borrow().kept(), kept, "nobody's camera gave way");
}

#[test]
fn a_shortcut_pressed_on_and_off_again_at_once_starts_no_camera() {
    let r = opened("pic-keys-quick", json!([{"source": "pixel", "output": 0}]), false);
    stream(&r, 1);
    let run = |op: &str| {
        telescope_shell::host::Ctx { state: &mut r.w.state.borrow_mut(), me: "shortcuts".into() }.run_action("composite", "composite.on", &json!({"op": op}));
    };
    run("on");
    run("off");
    r.w.process();
    r.skip(500);
    assert!(!is_on(&r) && r.workers_made() == 1 && r.streaming() == ["pixel"]);
    run("on");
    r.w.process();
    r.until("on again it has its camera", |r| r.streaming().len() == 2);
}

/// Why a source can't be picked for a place, "" when it can.
fn why_not(r: &Rig, n: u32, id: &str) -> String {
    call(r, "camera-pick", &[SValue::Number(n.into())]);
    let why = r.rows("camera-choices").iter().find(|c| c["id"] == id).expect("it's in the list")["why"].clone();
    call(r, "camera-pick", &[SValue::Number(-1.0)]);
    why
}

const NEEDS_ONE: &str = "The picture needs a camera that has no virtual camera of its own.";

#[test]
fn the_last_camera_that_can_carry_the_picture_stays_there_whether_it_has_telescope_or_nothing() {
    for (name, cameras) in [("pic-last-own", json!([{"source": "oneplus", "output": 1}, {"source": "pixel", "output": 0}])), ("pic-last-only", json!([{"source": "oneplus", "output": 1}, {"source": "pixel"}]))] {
        let r = opened(name, cameras, true);
        stream(&r, 2);
        assert_eq!((why_not(&r, 2, "pixel").as_str(), why_not(&r, 1, "pixel").as_str()), (NEEDS_ONE, ""), "{name}");
        // Where another one is, that carries the picture from then on
        pick(&r, 1, "pixel");
        let carried = r.w.streams.flow.borrow().sessions.streams.iter().any(|s| s.id_str() == "oneplus" && s.slot() != 1);
        assert!(carried && places(&r)[1] == "Pixel" && r.rows("camera-places")[0]["problem"].is_empty(), "{name}");
    }
}

#[test]
fn the_editor_doesnt_take_out_the_last_camera_that_can_carry_the_picture() {
    use slint::Model;
    let only = [("pic-trash-only", json!([{"source": "oneplus", "output": 1}, {"source": "pixel"}])), ("pic-trash-own", json!([{"source": "oneplus", "output": 1}, {"source": "pixel", "output": 0}]))];
    for (name, cameras) in only {
        let r = opened(name, cameras, true);
        stream(&r, 2);
        call(&r, "picture-edit", &[]);
        let row = |name: &str| {
            let Some(SValue::Model(rows)) = r.w.ui_property("composite", "editor", "streams") else { panic!("the list") };
            let its = |i: usize, key: &str| match rows.row_data(i) { Some(SValue::Struct(row)) => row.get_field(key).cloned(), _ => None };
            let at = (0..rows.row_count()).find(|i| its(*i, "text") == Some(SValue::String(name.into()))).expect("it's in the list");
            (at, its(at, "needed") == Some(SValue::Bool(true)))
        };
        // Out of the picture, but it's still drawn on that camera
        editor(&r, "stream-toggled", vec![json!(row("Pixel").0), json!(false)]);
        assert_eq!((row("Pixel").1, row("OnePlus").1), (true, false), "{name}");
        editor(&r, "take-out", vec![json!(row("Pixel").0)]);
        assert!(r.streaming().contains(&"pixel".to_string()), "{name}");
        // With another one that has no virtual camera of its own it can go
        editor(&r, "add-camera", vec![json!(0)]);
        r.until("another one streams", |r| r.streaming().contains(&"third".to_string()));
        assert!(!row("Pixel").1, "{name}");
        editor(&r, "take-out", vec![json!(row("Pixel").0)]);
        r.until("it's out", |r| !r.streaming().contains(&"pixel".to_string()));
    }
}

#[test]
fn a_camera_the_layout_doesnt_show_carries_the_picture_after_the_last_one_took_its_place() {
    let r = opened("pic-last-hidden", json!([{"source": "third", "output": 1}, {"source": "pixel"}]), true);
    stream(&r, 2);
    pick(&r, 1, "pixel");
    is_going(&r, &[("pixel", 1), ("third", 0)]);
}

#[test]
fn the_only_camera_under_the_picture_is_neither_dragged_nor_taken_from_a_place_past_the_virtual_ones() {
    let r = opened("pic-last-past", json!([{"source": "pixel", "output": 1}, {"source": "third", "output": 4}]), true);
    stream(&r, 2);
    assert_eq!((r.rows("camera-places")[4]["can-remove"].as_str(), why_not(&r, 2, "third").as_str()), ("false", NEEDS_ONE));
    call(&r, "camera-swap", &[SValue::Number(4.0), SValue::Number(2.0)]);
    call(&r, "camera-remove", &[SValue::Number(4.0)]);
    assert_eq!(places(&r)[4], "Third");
    // Dragged onto another camera it changes places with that one, which carries the picture then
    call(&r, "camera-swap", &[SValue::Number(4.0), SValue::Number(1.0)]);
    assert_eq!((places(&r)[1].as_str(), places(&r)[4].as_str()), ("Third", "Pixel"));
}

#[test]
fn a_camera_that_isnt_there_doesnt_count_as_one_that_can_carry_the_picture() {
    // Unplugged, or a phone that isn't reached
    for (name, away) in [("pic-away-gone", "gone"), ("pic-away-off", "third")] {
        let r = opened(name, json!([{"source": "pixel"}, {"source": "oneplus", "output": 1}, {"source": away}]), true);
        stream(&r, if away == "gone" { 2 } else { 3 });
        if away == "third" {
            call(&r, "tile-stop", &[SValue::String(away.into())]);
            r.until("it's off", |r| r.streaming().len() == 2);
        }
        assert_eq!(why_not(&r, 2, "pixel"), NEEDS_ONE, "{away}");
        call(&r, "camera-swap", &[SValue::Number(1.0), SValue::Number(2.0)]);
        assert!(r.w.streams.flow.borrow().sessions.streams.iter().any(|s| s.id_str() == "pixel" && s.slot() == 0), "{away}");
    }
}
