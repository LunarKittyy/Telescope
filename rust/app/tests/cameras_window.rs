//! The Cameras window: what goes to each virtual camera, picked, swapped and taken out, and what Start does with it.
use crate::rig;

use i_slint_backend_testing::ElementHandle;
use rig::{FakeSource, Listener, Picker, Rig};
use serde_json::{json, Value};
use slint::ComponentHandle;
use slint_interpreter::Value as SValue;
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use telescope_core::frame::{Frame, FrameContext, FrameStep, PixelFormat};
use telescope_core::plugin::Plugin;
use telescope_effects::privacy_blur::PrivacyBlurPlugin;
use telescope_shell::worker::VideoWorker as _;

/// A window with pixel picked, oneplus and third paired, from settings that say this too.
fn opened(name: &str, more: Value) -> Rig {
    let mut config = json!({"selected_device": "pixel"});
    config.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap_or_default());
    let r = Rig::seeded(name, config, |link, heard| {
        link.pair("third", "Third");
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(Listener::new("microphone", heard)), Box::new(Picker(link.clone()))]
    });
    r.w.open_cameras();
    r
}

/// Two of the phones in the grid.
fn with_two(name: &str) -> Rig {
    opened(name, json!({"cameras": [{"source": "pixel", "output": 0}, {"source": "oneplus", "output": 2}]}))
}

fn call(r: &Rig, name: &str, args: &[SValue]) {
    r.w.ui.invoke(name, args).unwrap();
    r.pump();
}

fn place(r: &Rig, n: usize) -> BTreeMap<String, String> {
    r.w.process();
    r.rows("camera-places")[n].clone()
}

/// The names on the places, blank for an empty one.
fn names(r: &Rig) -> Vec<String> {
    (0..4).map(|n| place(r, n)["name"].clone()).collect()
}

fn pick(r: &Rig, n: u32, id: &str) {
    call(r, "camera-pick", &[SValue::Number(n.into())]);
    call(r, "camera-picked", &[SValue::Number(n.into()), SValue::String(id.into())]);
}

/// Each stream and the virtual camera it goes to.
fn going(r: &Rig) -> Vec<(String, u32)> {
    r.w.streams.flow.borrow().sessions.streams.iter().map(|s| (s.id_str().to_string(), s.slot())).collect()
}

fn is_going(r: &Rig, to: &[(&str, u32)]) {
    r.pump();
    assert_eq!(going(r), to.iter().map(|(id, n)| (id.to_string(), *n)).collect::<Vec<_>>());
}

fn saved(r: &Rig) -> Value {
    assert!(r.w.state.borrow_mut().save_now());
    r.w.state.borrow().file.load().get("cameras").cloned().unwrap_or_default()
}

#[test]
fn before_anything_streams_the_picked_source_is_on_the_first_one_and_nothing_new_is_saved() {
    let r = opened("cams-first", json!({}));
    let rows = r.rows("camera-places");
    assert_eq!(rows.iter().map(|p| p["output"].as_str()).collect::<Vec<_>>(), ["Telescope", "Telescope #2", "Telescope #3", "Telescope #4"]);
    assert_eq!(names(&r), ["Pixel", "", "", ""]);
    assert_eq!((place(&r, 0)["can-remove"].as_str(), place(&r, 0)["state"].as_str()), ("false", ""));
    assert_eq!(saved(&r), Value::Null, "one camera leaves the file as 5.5 wrote it");
}

#[test]
fn picking_for_an_empty_place_while_idle_starts_nothing_and_comes_back_after_a_restart() {
    let r = opened("cams-pick", json!({}));
    call(&r, "camera-pick", &[SValue::Number(2.0)]);
    let list: Vec<_> = r.rows("camera-choices").iter().map(|c| (c["name"].clone(), c["detail"].clone())).collect();
    assert_eq!(list.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["Pixel", "OnePlus", "Third"]);
    assert_eq!(list[0].1, "Telescope", "where it goes now");
    call(&r, "camera-picked", &[SValue::Number(2.0), SValue::String("oneplus".into())]);
    assert_eq!(names(&r), ["Pixel", "", "OnePlus", ""]);
    assert!(r.workers_made() == 0 && !r.w.is_streaming());
    assert_eq!(r.link.picked_now().as_deref(), Some("pixel"), "the picker stays where it was");
    let kept = saved(&r);
    assert_eq!(kept, json!([{"source": "pixel", "output": 0, "name": "Pixel"}, {"source": "oneplus", "output": 2, "name": "OnePlus"}]));
    drop(r);

    let again = opened("cams-pick-again", json!({"cameras": kept}));
    assert_eq!(names(&again), ["Pixel", "", "OnePlus", ""]);
    assert_eq!(again.workers_made(), 0, "opening the app starts nothing");
    again.w.toggle_stream();
    again.until("both stream", |r| r.workers_made() == 2);
    is_going(&again, &[("pixel", 0), ("oneplus", 2)]);
    assert_eq!(again.shown().as_deref(), Some("pixel"));
}

#[test]
fn picking_while_others_stream_starts_it_there() {
    let r = opened("cams-live", json!({}));
    r.start();
    pick(&r, 3, "oneplus");
    r.until("it streams", |r| r.workers_made() == 2);
    is_going(&r, &[("pixel", 0), ("oneplus", 3)]);
    pick(&r, 3, "third");
    r.until("the other one streams in its place", |r| r.workers_made() == 3);
    is_going(&r, &[("pixel", 0), ("third", 3)]);
    assert_eq!(names(&r), ["Pixel", "", "", "Third"]);
}

/// A layout that is off leaves its cameras in the grid without a place.
#[test]
fn a_camera_left_from_a_layout_takes_over_from_the_only_one_that_streams() {
    let r = opened("cams-from-layout", json!({"cameras": [{"source": "pixel", "output": 0}, {"source": "oneplus"}]}));
    r.start();
    pick(&r, 0, "oneplus");
    r.until("it streams in its place", |r| r.workers_made() == 2);
    is_going(&r, &[("oneplus", 0)]);
}

#[test]
fn one_phone_that_is_away_says_so_on_its_place_and_the_other_streams() {
    let r = with_two("cams-away");
    r.link.hold_wakes_of("pixel", true);
    r.w.toggle_stream();
    r.until("the first wake", |r| r.link.logged("wake pixel") == 1);
    *r.link.wake_error.lock().unwrap() = Some("Its camera is off".into());
    r.link.hold_wakes_of("oneplus", true);
    r.link.hold_wakes_of("pixel", false);
    r.until("the second one's turn", |r| r.link.logged("wake oneplus") == 1);
    *r.link.wake_error.lock().unwrap() = None;
    r.link.hold_wakes_of("oneplus", false);
    r.until("it streams", |r| r.workers_made() == 1);
    is_going(&r, &[("oneplus", 2)]);
    let away = place(&r, 0);
    assert_eq!((away["problem"].as_str(), away["can-start"].as_str()), ("Its camera is off", "true"));
    assert_eq!(r.banner("start").unwrap()["title"], "Couldn't start Pixel", "which one it was");
    r.worker(0).says("ok", "Streaming");
    r.pump();
    assert!(r.banner("start").is_some(), "the other one connecting is no news about this one");
    call(&r, "camera-start", &[SValue::Number(0.0)]);
    r.until("it streams too", |r| r.workers_made() == 2);
    is_going(&r, &[("oneplus", 2), ("pixel", 0)]);
    assert_eq!(place(&r, 0)["problem"], "");
}

#[test]
fn taking_one_out_stops_it_and_the_last_one_stays() {
    let r = with_two("cams-remove");
    r.w.toggle_stream();
    r.until("both stream", |r| r.workers_made() == 2);
    r.pump();
    call(&r, "camera-remove", &[SValue::Number(2.0)]);
    is_going(&r, &[("pixel", 0)]);
    assert_eq!(names(&r), ["Pixel", "", "", ""]);
    call(&r, "camera-remove", &[SValue::Number(0.0)]);
    is_going(&r, &[("pixel", 0)]);
    assert_eq!(names(&r), ["Pixel", "", "", ""]);
}

#[test]
fn taking_out_the_one_the_picker_shows_moves_it_to_another() {
    let r = with_two("cams-remove-picked");
    call(&r, "camera-remove", &[SValue::Number(0.0)]);
    assert_eq!(names(&r), ["", "", "OnePlus", ""]);
    assert_eq!(r.link.picked_now().as_deref(), Some("oneplus"));
    assert_eq!(saved(&r), json!([{"source": "oneplus", "output": 2, "name": "OnePlus"}]), "not on the first one, so it's written down");
}

#[test]
fn stopping_leaves_the_places_as_they_were() {
    let r = with_two("cams-stop");
    r.w.toggle_stream();
    r.until("both stream", |r| r.workers_made() == 2);
    r.pump();
    call(&r, "tile-stop", &[SValue::String("oneplus".into())]);
    let stopped = place(&r, 2);
    assert_eq!((stopped["name"].as_str(), stopped["state"].as_str(), stopped["can-start"].as_str()), ("OnePlus", "", "true"));
    r.w.toggle_stream();
    r.pump();
    assert!(!r.w.is_streaming());
    assert_eq!(names(&r), ["Pixel", "", "OnePlus", ""]);
    assert_eq!(place(&r, 2)["can-start"], "false", "Start in the main window starts them all");
}

#[test]
fn swapping_while_they_stream_moves_the_virtual_cameras_and_starts_nothing_again() {
    let r = with_two("cams-swap");
    r.w.toggle_stream();
    r.until("both stream", |r| r.workers_made() == 2);
    r.pump();
    call(&r, "camera-swap", &[SValue::Number(0.0), SValue::Number(2.0)]);
    is_going(&r, &[("pixel", 2), ("oneplus", 0)]);
    call(&r, "camera-swap", &[SValue::Number(0.0), SValue::Number(1.0)]);
    is_going(&r, &[("pixel", 2), ("oneplus", 1)]);
    assert_eq!((names(&r), r.workers_made()), (vec![String::new(), "OnePlus".into(), "Pixel".into(), String::new()], 2));
}

#[test]
fn a_place_past_the_first_asks_once_for_more_virtual_cameras_and_a_start_never_does() {
    let r = opened("cams-setup", json!({}));
    r.cameras.extras.store(0, Ordering::SeqCst);
    pick(&r, 1, "oneplus");
    let answer = |r: &Rig, yes: bool| {
        assert!(r.w.asks_for_slots());
        r.w.ui.invoke("slots-answered", &[SValue::Bool(yes)]).unwrap();
        r.pump();
    };
    answer(&r, false);
    assert_eq!((names(&r)[1].as_str(), place(&r, 1)["can-set-up"].as_str()), ("OnePlus", "true"), "a no keeps what was picked");
    pick(&r, 2, "third");
    assert!(!r.w.asks_for_slots(), "asked once");
    r.start();
    is_going(&r, &[("pixel", 0)]);
    assert!(!r.w.asks_for_slots());
    call(&r, "camera-set-up", &[SValue::Number(1.0)]);
    answer(&r, true);
    r.until("they're set up", |r| place(r, 1)["can-set-up"] == "false");
    assert_eq!(place(&r, 1)["can-start"], "true");
}

#[test]
fn where_there_are_no_virtual_cameras_several_stream_and_nothing_is_set_up() {
    let r = opened("cams-none", json!({}));
    r.cameras.none.store(true, Ordering::SeqCst);
    r.cameras.extras.store(0, Ordering::SeqCst);
    r.start();
    pick(&r, 1, "oneplus");
    assert!(!r.w.asks_for_slots());
    r.until("both stream", |r| r.workers_made() == 2);
    is_going(&r, &[("pixel", 0), ("oneplus", 1)]);
}

#[test]
fn escape_closes_the_window_after_a_pick() {
    let r = opened("cams-escape", json!({}));
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 900.0));
    r.w.ui.show().unwrap();
    r.skip(500);
    call(&r, "camera-pick", &[SValue::Number(1.0)]);
    r.skip(500);
    // Looking for the list also builds it, and it takes the keys
    assert!(i_slint_backend_testing::ElementHandle::find_by_accessible_label(&r.w.ui, "Close the list").next().is_some());
    call(&r, "camera-picked", &[SValue::Number(1.0), SValue::String("oneplus".into())]);
    r.skip(500);
    r.w.ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: slint::platform::Key::Escape.into() });
    r.skip(500);
    r.skip(500);
    assert!(!r.w.cameras_open());
}

#[test]
fn a_webcam_that_is_unplugged_keeps_its_place_and_its_name() {
    let r = opened("cams-unplugged", json!({"cameras": [{"source": "pixel", "output": 0}, {"source": "webcam:desk", "output": 1, "name": "Desk cam"}]}));
    let gone = place(&r, 1);
    assert_eq!((gone["name"].as_str(), gone["problem"].as_str()), ("Desk cam", "It isn't connected."));
    r.start();
    is_going(&r, &[("pixel", 0)]);
    assert_eq!(place(&r, 1)["can-start"], "false");
    assert_eq!(r.w.state.borrow().banners.keys(), ["start"], "Start says it isn't there");
    r.offer(FakeSource { name: "Desk cam".into(), ..FakeSource::new("webcam:desk") });
    assert_eq!((place(&r, 1)["can-start"].as_str(), place(&r, 1)["problem"].as_str()), ("true", ""));
    assert!(r.w.state.borrow().banners.keys().is_empty(), "and stops saying so once it is");
    r.w.stop_all_streams();
    r.w.remove_plugin_source("webcam:desk");
    assert_eq!(names(&r), ["Pixel", "Desk cam", "", ""]);
}

#[test]
fn a_phone_that_is_unpaired_leaves_its_place() {
    let r = with_two("cams-unpaired");
    r.w.state.borrow_mut().forget_device_settings("oneplus");
    assert_eq!(names(&r), ["Pixel", "", "", ""]);
    assert_eq!(saved(&r), Value::Null);
}

#[test]
fn a_browser_that_joins_shows_on_its_place_only_while_it_streams() {
    let r = opened("cams-joins", json!({}));
    r.offer(FakeSource::new("browser:x"));
    r.start();
    r.w.stream_plugin_source("browser:x");
    r.until("it streams", |r| r.workers_made() == 2);
    r.pump();
    assert_eq!(names(&r), ["Pixel", "Browser camera", "", ""]);
    assert_eq!(saved(&r), Value::Null, "nobody picked it");
    call(&r, "camera-remove", &[SValue::Number(1.0)]);
    is_going(&r, &[("pixel", 0)]);
    assert_eq!(names(&r), ["Pixel", "", "", ""]);
}

#[test]
fn a_source_added_from_a_place_goes_there() {
    let r = opened("cams-add", json!({}));
    call(&r, "camera-add", &[SValue::Number(1.0)]);
    r.link.pair("new", "New phone");
    r.emit(telescope_core::event::Event::AddSourceClosed);
    r.pump();
    assert_eq!(names(&r), ["Pixel", "New phone", "", ""]);
    assert_eq!(r.link.picked_now().as_deref(), Some("new"), "its cards are shown");
    r.w.toggle_stream();
    r.until("both stream", |r| r.workers_made() == 2);
    r.pump();
    is_going(&r, &[("new", 1), ("pixel", 0)]);
}

#[test]
fn a_source_added_while_nothing_streams_is_the_one_the_cards_show() {
    let tile = |id: &str| json!({"source_id": id, "name": id, "x": 0.0, "y": 0.0, "w": 0.5, "h": 1.0});
    for on in [false, true] {
        let both = json!({"name": "Both", "tiles": [tile("pixel"), tile("third")]});
        let r = Rig::seeded(if on { "cams-add-shown-picture" } else { "cams-add-shown" }, json!({"selected_device": "pixel", "plugins": {"on": ["composite"]},
            "cameras": [{"source": "pixel", "output": 0}, {"source": "third", "output": 1}],
            "plugin_configs": {"composite": {"on": on, "layout": both, "layouts": [both]}}}), |link, _| {
            link.pair("third", "Third");
            vec![Box::new(telescope_effects::composite_plugin::CompositePlugin::new()) as Box<dyn Plugin>, Box::new(Asks(link.clone()))]
        });
        r.w.open_cameras();
        call(&r, "camera-add", &[SValue::Number(2.0)]);
        r.emit(telescope_core::event::Event::SelectSource { source_id: "oneplus".into() });
        r.emit(telescope_core::event::Event::AddSourceClosed);
        r.pump();
        assert_eq!(r.w.state.borrow().picture.on, on);
        assert_eq!(names(&r), [if on { "One picture" } else { "Pixel" }, "Third", "OnePlus", ""]);
        assert_eq!(r.link.picked_now().as_deref(), Some("oneplus"), "with a layout on: {on}");
    }
}

/// The source picker as Connection does it: a pick goes to the host first.
struct Asks(std::sync::Arc<rig::FakeLink>);

impl Plugin for Asks {
    fn info(&self) -> telescope_core::plugin::PluginInfo {
        telescope_core::plugin::PluginInfo { name: "asks".into(), title: "Asks".into(), ..Default::default() }
    }
    fn on_event(&mut self, host: &mut dyn telescope_core::host::Host, event: &telescope_core::event::Event) {
        if let telescope_core::event::Event::SelectSource { source_id } = event {
            if !host.pick_source(Some(source_id)) {
                *self.0.picked.lock().unwrap() = Some(source_id.clone());
            }
        }
    }
}

#[test]
fn a_source_added_for_the_only_place_is_the_one_the_picker_shows() {
    let r = Rig::seeded("cams-add-first", json!({"selected_device": "pixel"}), |link, _| vec![Box::new(Asks(link.clone())) as Box<dyn Plugin>]);
    r.w.open_cameras();
    call(&r, "camera-add", &[SValue::Number(0.0)]);
    r.emit(telescope_core::event::Event::SelectSource { source_id: "oneplus".into() });
    r.emit(telescope_core::event::Event::AddSourceClosed);
    r.pump();
    assert_eq!((names(&r)[0].as_str(), r.link.picked_now().as_deref()), ("OnePlus", Some("oneplus")));
}

#[test]
fn a_file_from_5_5_keeps_the_picked_source_and_puts_where_one_went_last_on_top() {
    let r = opened("cams-5-5", json!({"output_slots": {"third": 1, "oneplus": 2}}));
    assert_eq!(names(&r), ["Pixel", "", "", ""], "nobody asked for those to start");
    call(&r, "camera-pick", &[SValue::Number(1.0)]);
    assert_eq!(r.rows("camera-choices")[0]["name"], "Third");
}

#[test]
fn one_taken_out_before_its_turn_doesnt_start() {
    let r = with_two("cams-remove-queued");
    r.link.hold_wakes_of("pixel", true);
    r.w.toggle_stream();
    r.until("the first wake", |r| r.link.logged("wake pixel") == 1);
    call(&r, "camera-remove", &[SValue::Number(2.0)]);
    r.link.hold_wakes_of("pixel", false);
    r.until("the first streams", |r| r.workers_made() == 1);
    r.pump();
    is_going(&r, &[("pixel", 0)]);
    assert_eq!(r.link.logged("wake oneplus"), 0);
}

/// All four virtual cameras have a phone and a fifth has the first place past them.
fn with_five(name: &str) -> Rig {
    let ids = ["pixel", "oneplus", "third", "p4", "p5"];
    let cameras: Vec<Value> = ids.iter().enumerate().map(|(n, id)| json!({"source": id, "output": n})).collect();
    let r = Rig::seeded(name, json!({"selected_device": "pixel", "cameras": cameras}), |link, heard| {
        ids[2..].iter().for_each(|id| link.pair(id, id));
        link.pair("p6", "p6");
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(Listener::new("microphone", heard)), Box::new(Picker(link.clone()))]
    });
    r.w.open_cameras();
    r
}

fn start_all(r: &Rig, count: usize) {
    r.w.toggle_stream();
    r.until("they all stream", |r| going(r).len() == count && !r.w.streams.flow.borrow().sessions.is_starting());
    r.pump();
}

fn shown_places(r: &Rig) -> usize {
    r.w.process();
    r.rows("camera-places").len()
}

/// What a plugin that sends streams on says it sends.
fn sends(r: &Rig, ids: &[&str]) {
    r.w.state.borrow_mut().sends.insert("sender".into(), ids.iter().map(|id| id.to_string()).collect());
    r.w.state.borrow_mut().effects.push(telescope_shell::shell::Effect::SendsChanged);
    r.pump();
}

#[test]
fn there_are_four_places_until_they_are_all_taken_and_someone_asks_for_more() {
    let r = with_two("cams-more");
    assert_eq!((shown_places(&r), r.flag("cameras-can-add")), (4, false));
    pick(&r, 1, "third");
    assert!(!r.flag("cameras-can-add"));
    r.link.pair("p4", "p4");
    r.pump();
    pick(&r, 3, "p4");
    assert_eq!((shown_places(&r), r.flag("cameras-can-add")), (4, true));
    call(&r, "cameras-more", &[]);
    assert_eq!((shown_places(&r), r.flag("cameras-can-add")), (9, false));
    assert_eq!(place(&r, 8)["output"], "Camera 9");
}

/// Only the second to the fourth can be set up, so nothing about the fifth place offers a virtual camera.
#[test]
fn the_question_is_only_about_the_virtual_cameras_there_are() {
    let r = with_five("cams-fifth-set-up");
    r.cameras.extras.store(0, Ordering::SeqCst);
    let (fourth, fifth) = (place(&r, 3), place(&r, 4));
    assert!(fourth["can-set-up"] == "true" && !fourth["asks"].is_empty() && fourth["hint"].contains("Press Set up"));
    assert_eq!((fifth["can-set-up"].as_str(), fifth["asks"].as_str()), ("false", ""));
    assert!(fifth["hint"].starts_with("Only the first 4 cameras get a virtual camera."), "{}", fifth["hint"]);
    r.link.pair("p6", "p6");
    r.pump();
    pick(&r, 5, "p6");
    assert!(!r.w.asks_for_slots(), "a camera picked past them needs none");
    call(&r, "camera-set-up", &[SValue::Number(3.0)]);
    assert!(r.w.asks_for_slots());
    let Ok(SValue::String(text)) = r.w.ui.get_property("slots-text") else { panic!("no text") };
    assert!(text.contains("(Telescope #2 to Telescope #4)"), "{text}");
}

#[test]
fn a_fifth_camera_stays_off_and_says_so_until_something_shows_it() {
    let r = with_five("cams-fifth");
    r.cameras.extras.store(3, Ordering::SeqCst);
    let fifth = place(&r, 4);
    assert_eq!((fifth["name"].as_str(), fifth["unused"].as_str()), ("p5", "true"));
    assert_eq!(fifth["problem"], "Off until you pick where it goes.");
    start_all(&r, 4);
    assert_eq!(place(&r, 4)["can-start"], "false");
    sends(&r, &["p5"]);
    r.until("it streams", |r| going(r).len() == 5);
    assert_eq!(going(&r).last(), Some(&("p5".to_string(), 4)));
    assert_eq!((place(&r, 4)["sent"].as_str(), place(&r, 4)["problem"].as_str()), ("true", ""));
    sends(&r, &[]);
    r.until("it stops", |r| going(r).len() == 4);
    assert!(!r.w.asks_for_slots(), "none of it asks for a password");
}

#[test]
fn cameras_five_and_six_start_and_change_places_while_the_virtual_ones_are_set_up() {
    let r = with_five("cams-six-setup");
    pick(&r, 5, "p6");
    r.cameras.extras.store(0, Ordering::SeqCst);
    sends(&r, &["p5"]);
    r.cameras.held.store(true, Ordering::SeqCst);
    call(&r, "camera-set-up", &[SValue::Number(1.0)]);
    assert!(r.w.asks_for_slots());
    r.w.ui.invoke("slots-answered", &[SValue::Bool(true)]).unwrap();
    r.until("the setup runs", |r| !r.cameras.asked.lock().unwrap().is_empty());
    start_all(&r, 2);
    is_going(&r, &[("pixel", 0), ("p5", 4)]);
    assert_eq!(place(&r, 4)["problem"], "");
    let swap = |a: f64, b: f64| call(&r, "camera-swap", &[SValue::Number(a), SValue::Number(b)]);
    // One that streams waits: there is no virtual camera to go to yet
    swap(1.0, 4.0);
    is_going(&r, &[("pixel", 0), ("p5", 4)]);
    assert_eq!(names(&r)[1], "OnePlus");
    // One that is off waits in the other's place, and that one is off now
    swap(2.0, 5.0);
    assert_eq!((names(&r)[2].as_str(), place(&r, 5)["name"].as_str(), place(&r, 5)["problem"].as_str()), ("p6", "third", "Off until you pick where it goes."));
    // Sent on, it starts without the setup
    sends(&r, &["p5", "third"]);
    r.until("it streams", |r| going(r).len() == 3);
    is_going(&r, &[("pixel", 0), ("p5", 4), ("third", 5)]);
    r.cameras.held.store(false, Ordering::SeqCst);
    // Nothing shows OnePlus where it is after the swap
    let all = [("pixel", 0), ("p5", 1), ("p6", 2), ("p4", 3), ("third", 5)].map(|(id, n)| (id.to_string(), n));
    r.until("the rest stream", |r| {
        let mut now = going(r);
        now.sort_by_key(|(_, n)| *n);
        now == all
    });
    assert_eq!(place(&r, 4)["name"], "OnePlus");
}

#[test]
fn a_camera_taken_out_takes_what_said_its_virtual_camera_is_missing_with_it() {
    let r = with_two("cams-out-missing");
    r.cameras.extras.store(0, Ordering::SeqCst);
    r.start();
    r.until("Start says why one didn't", |r| r.banner("start").is_some());
    call(&r, "camera-remove", &[SValue::Number(2.0)]);
    r.pump();
    assert_eq!(r.banner("start"), None, "there is nothing left to set up for it");
}

/// Telescope #3 isn't set up, #2 streams and nothing goes to the first one.
#[test]
fn a_camera_whose_virtual_one_is_missing_starts_once_its_put_on_one_that_is_there() {
    let r = opened("cams-missing-moved", json!({"cameras": [{"source": "pixel", "output": 1}, {"source": "oneplus", "output": 2}]}));
    r.cameras.extras.store(1, Ordering::SeqCst);
    start_all(&r, 1);
    r.until("Start says why the other one didn't", |r| r.banner("start").is_some());
    pick(&r, 0, "oneplus");
    r.until("it streams there", |r| going(r) == [("pixel".to_string(), 1), ("oneplus".into(), 0)]);
    assert_eq!(r.banner("start"), None);
}

/// The first camera to move to a second virtual camera, asked for while it streams.
#[test]
fn a_running_camera_moved_to_one_that_isnt_set_up_goes_there_after_the_password() {
    let r = opened("cams-move-setup", json!({}));
    r.start();
    r.cameras.extras.store(0, Ordering::SeqCst);
    pick(&r, 1, "pixel");
    is_going(&r, &[("pixel", 0)]);
    assert!(r.w.asks_for_slots());
    r.w.ui.invoke("slots-answered", &[SValue::Bool(true)]).unwrap();
    r.until("it is where it was put", |r| going(r) == [("pixel".to_string(), 1)]);
    assert_eq!((names(&r), r.workers_made()), (vec![String::new(), "Pixel".into(), String::new(), String::new()], 1));
}

#[test]
fn a_no_to_the_password_leaves_a_moved_camera_where_it_was() {
    let r = opened("cams-move-no", json!({}));
    r.start();
    r.cameras.extras.store(0, Ordering::SeqCst);
    pick(&r, 1, "pixel");
    r.w.ui.invoke("slots-answered", &[SValue::Bool(false)]).unwrap();
    r.pump();
    call(&r, "camera-set-up", &[SValue::Number(1.0)]);
    r.w.ui.invoke("slots-answered", &[SValue::Bool(true)]).unwrap();
    r.until("they're set up", |r| r.cameras.extras.load(Ordering::SeqCst) > 0);
    r.pump();
    is_going(&r, &[("pixel", 0)]);
}

#[test]
fn a_camera_whose_place_another_took_during_the_setup_doesnt_start_after_it() {
    let r = opened("cams-setup-replaced", json!({"cameras": [{"source": "pixel", "output": 0}, {"source": "oneplus", "output": 1}]}));
    r.cameras.extras.store(0, Ordering::SeqCst);
    r.cameras.held.store(true, Ordering::SeqCst);
    call(&r, "camera-set-up", &[SValue::Number(1.0)]);
    assert!(r.w.asks_for_slots());
    r.w.ui.invoke("slots-answered", &[SValue::Bool(true)]).unwrap();
    start_all(&r, 1);
    pick(&r, 1, "third");
    r.cameras.held.store(false, Ordering::SeqCst);
    r.until("the other one streams", |r| going(r).len() == 2);
    is_going(&r, &[("pixel", 0), ("third", 1)]);
}

#[test]
fn swapped_with_a_virtual_camera_the_fifth_starts_and_the_other_stops() {
    let r = with_five("cams-fifth-swap");
    start_all(&r, 4);
    call(&r, "camera-swap", &[SValue::Number(1.0), SValue::Number(4.0)]);
    r.until("they changed places", |r| going(r).iter().any(|(id, n)| id == "p5" && *n == 1));
    r.pump();
    assert!(!going(&r).iter().any(|(id, _)| id == "oneplus"));
    assert_eq!((place(&r, 1)["name"].as_str(), place(&r, 4)["name"].as_str()), ("p5", "OnePlus"));
}

#[test]
fn one_that_joins_as_the_fifth_stays_off_and_its_banner_gives_it_a_place() {
    let r = with_five("cams-fifth-joins");
    start_all(&r, 4);
    call(&r, "cameras-closed", &[]);
    r.offer(FakeSource::new("browser:x"));
    r.w.stream_plugin_source("browser:x");
    r.pump();
    assert_eq!(going(&r).len(), 4);
    assert!(r.banner("nowhere:browser:x").is_some() && !r.w.cameras_open());
    r.w.start_source(Some("browser:x".into()), None);
    r.pump();
    assert!(r.w.cameras_open());
    assert_eq!((going(&r).len(), place(&r, 5)["name"].as_str()), (4, "Browser camera"));
}

struct Plain;

impl FrameContext for Plain {
    fn source_id(&self) -> &str {
        ""
    }
    fn person_mask(&self, _frame: &Frame) -> Option<std::sync::Arc<Vec<u8>>> {
        None
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

#[test]
fn blur_now_covers_the_cameras_past_the_virtual_ones_from_their_first_picture() {
    let ids = ["pixel", "oneplus", "third", "p4", "p5", "p6"];
    let cameras: Vec<Value> = ids.iter().enumerate().map(|(n, id)| json!({"source": id, "output": n})).collect();
    let config = json!({"selected_device": "pixel", "cameras": cameras, "plugins": {"on": ["privacy_blur"]}, "plugin_configs": {"privacy_blur": {"now": true}}});
    let r = Rig::seeded("cams-hidden", config, |link, _| {
        ids[2..].iter().for_each(|id| link.pair(id, id));
        vec![Box::new(PrivacyBlurPlugin::new()) as Box<dyn Plugin>, Box::new(Picker(link.clone()))]
    });
    r.cameras.extras.store(3, Ordering::SeqCst);
    sends(&r, &["p5", "p6"]);
    start_all(&r, 6);
    let workers = r.workers.lock().unwrap().clone();
    assert_eq!(workers.len(), 6);
    for w in workers {
        assert!(w.first_steps.iter().any(|owner| owner == "privacy_blur"), "{:?} started without it", w.source_id());
        let stripes: Vec<u8> = (0..64 * 36).map(|i| if i % 8 < 4 { 0 } else { 255 }).chain(std::iter::repeat_n(128, 64 * 18)).collect();
        let mut frame = Frame::new(64, 36, PixelFormat::I420, stripes.clone());
        for staged in w.staged.lock().unwrap().iter_mut().filter(|s| s.owner == "privacy_blur") {
            match &mut staged.step {
                FrameStep::Cpu(step) | FrameStep::Either(_, step) => step.process(&mut frame, &Plain),
                FrameStep::Shader(_) => panic!("Blur now works without a graphics card"),
            }
        }
        assert!(frame.data[..] != stripes[..], "{:?} is clear", w.source_id());
    }
}

#[test]
fn the_button_that_sends_a_camera_on_is_lit_while_it_does() {
    let r = with_five("cams-send-lit");
    r.w.state.borrow_mut().register(Box::new(Sender)).unwrap();
    r.cameras.extras.store(3, Ordering::SeqCst);
    sends(&r, &["p5"]);
    pick(&r, 5, "p6");
    r.w.state.borrow_mut().grid.borrow_mut().set_joined(true, true); // both have a use, so both have the button
    r.w.ui.window().set_size(slint::LogicalSize::new(1400.0, 900.0));
    r.w.ui.show().unwrap();
    r.pump();
    let lit = || {
        r.w.process();
        ElementHandle::find_by_accessible_label(&r.w.ui, "Test sender").filter_map(|b| b.accessible_checked()).collect::<Vec<_>>()
    };
    assert_eq!((place(&r, 4)["sent"].as_str(), place(&r, 5)["sent"].as_str()), ("true", "false"));
    assert_eq!(lit(), [true, false]);
    sends(&r, &["p5", "p6"]);
    assert_eq!(lit(), [true, true]);
    sends(&r, &["p6"]);
    assert_eq!(lit(), [false, true]);
}

#[test]
fn a_camera_is_sent_on_under_its_name_and_a_new_one_reaches_that() {
    use telescope_outputs::spout_send::{Backend, Sender, SpoutSendPlugin, NAME};
    struct Nobody;
    impl Backend for Nobody {
        fn open(&self, _name: &str, _width: u32, _height: u32) -> Result<Box<dyn Sender>, String> {
            Err("nobody reads it".into())
        }
    }
    let r = with_five("cams-send-name");
    r.w.state.borrow_mut().register(Box::new(SpoutSendPlugin::new(Some(std::sync::Arc::new(Nobody))))).unwrap();
    r.cameras.extras.store(3, Ordering::SeqCst);
    call(&r, "camera-send", &[SValue::Number(4.0)]);
    start_all(&r, 5);
    let sent = |r: &Rig| {
        r.w.state.borrow_mut().deliver_to(NAME, &telescope_core::event::Event::TimerFired { owner: NAME.into(), token: "status".into() });
        r.w.state.borrow().plugin_config(NAME).unwrap()["streams"]["p5"]["name"].clone()
    };
    assert_eq!(sent(&r), "p5");
    r.link.rename("p5", "Stage left");
    r.pump();
    r.w.process();
    assert_eq!(sent(&r), "Stage left");
}

/// Offers to send cameras on.
struct Sender;

impl Plugin for Sender {
    fn info(&self) -> telescope_core::plugin::PluginInfo {
        telescope_core::plugin::PluginInfo { name: "sender".into(), title: "Test sender".into(), ..Default::default() }
    }
    fn stream_sender(&mut self) -> Option<telescope_core::joined::StreamSender> {
        Some(telescope_core::joined::StreamSender { name: "Test sender".into(), icon: "grid".into() })
    }
}
