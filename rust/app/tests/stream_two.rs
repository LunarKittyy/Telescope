// Two cameras at once: each has its own virtual camera, the panels show one, and the mic stays with the first.
use crate::rig;

use rig::{state_with, Listener, Rig};
use serde_json::{json, Value};
use slint_interpreter::Value as SValue;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use telescope_core::host::{ColourStage, RequestId};
use telescope_core::plugin::Plugin;
use telescope_core::ui::{Issue, IssueAction, IssueDoes, Until};
use telescope_outputs::stream_output::StreamOutputPlugin;
use telescope_shell::worker::WorkerEvent;

/// pixel streams and has the mic, oneplus streams and has the panels.
fn two_streams(name: &str) -> Rig {
    two_of(Rig::new(name))
}

fn two_of(r: Rig) -> Rig {
    r.start();
    r.add("oneplus");
    r.worker(0).says("ok", "Streaming");
    r.worker(1).says("ok", "Streaming");
    r.pump();
    r.forget_heard();
    r
}

/// Rig::new, with settings of its own for each phone.
fn settled(name: &str) -> Rig {
    let r = Rig::new(name);
    r.w.state.borrow().file.save(&mut json!({"devices": {
        "pixel": {"plugin_configs": {"panel": {"zoom": 2}, "microphone": {"gain": 2}}},
        "oneplus": {"plugin_configs": {"panel": {"zoom": 3}, "microphone": {"gain": 3}}},
    }}));
    r.w.state.borrow_mut().switch_device(None, Some("pixel"));
    r.w.process();
    two_of(r)
}

/// As Python's two_streams: oneplus has a saved zoom of 3, pixel's zoom changes to 2 while it streams, then oneplus starts next to it.
fn moved_on(name: &str) -> Rig {
    let r = Rig::with(name, |link, heard| {
        let mut panel = Listener::new("panel", heard);
        panel.config = json!({"zoom": 1});
        vec![Box::new(panel) as Box<dyn Plugin>, Box::new(Listener::new("microphone", heard)), Box::new(rig::Picker(link.clone()))]
    });
    r.w.state.borrow().file.save(&mut json!({"devices": {"oneplus": {"plugin_configs": {"panel": {"zoom": 3}}}}}));
    r.start();
    r.configure("panel", json!({"zoom": 2}));
    r.add("oneplus");
    r.worker(0).says("ok", "Streaming");
    r.worker(1).says("ok", "Streaming");
    r.pump();
    r
}

/// A banner's Start for id, with a plugin to hear of it once the panels show it.
fn press_start_again(r: &Rig, id: &str) {
    let actions = vec![IssueAction { label: "Start".into(), does: IssueDoes::StartAgain { source_id: Some(id.into()), before: Some("go".into()) } }];
    r.w.state.borrow_mut().banners.show("again", Issue { actions, ..rig::issue("Stopped") }, Until::Connected);
    r.w.show_banners();
    r.w.ui.invoke("banner-action", &[SValue::String("again".into()), SValue::Number(0.0)]).unwrap();
}

fn zoom(r: &Rig) -> serde_json::Value {
    r.w.state.borrow().plugin_config("panel").unwrap()["zoom"].clone()
}

fn focus(r: &Rig, id: &str) {
    r.w.with_flow(|flow, host| flow.focus_stream(host, id));
    r.pump();
}

/// What plugin heard of streams starting, stopping and the panels moving.
fn hooks(r: &Rig, plugin: &str) -> Vec<String> {
    let of_interest = |l: &&String| ["start ", "focus "].iter().any(|h| l.contains(h)) || l.ends_with(" stop") || l.ends_with(" left");
    r.heard().iter().filter(|l| l.starts_with(&format!("{plugin} "))).filter(of_interest).cloned().collect()
}

#[test]
fn a_tile_names_its_camera_the_way_other_apps_list_it() {
    let r = Rig::new("tile-camera");
    r.start();
    r.add("oneplus");
    r.until("both stream", |r| r.workers_made() == 2);
    r.pump();
    r.w.process();
    assert_eq!(r.rows("tiles").iter().map(|t| t["output"].clone()).collect::<Vec<_>>(), ["to Telescope", "to Telescope #2"]);
}

#[test]
fn a_stream_left_behind_keeps_its_own_colour() {
    let r = two_of(Rig::new("freeze-colour"));
    focus(&r, "pixel");
    {
        let mut state = r.w.state.borrow_mut();
        state.colour = telescope_core::colour::ColourPipeline::inline();
        state.colour.set_stage("grade", Some(ColourStage::new(2, Arc::new(vec![0.5; 24]), None)), 0, Some("pixel"));
    }
    focus(&r, "oneplus");
    assert!(r.worker(0).steps.lock().unwrap().last().unwrap().iter().any(|o| o == "colour"), "frozen with the grade made for it");
}

#[test]
fn a_lut_baked_after_the_panels_moved_on_reaches_the_stream_left_behind() {
    let r = two_of(Rig::new("bake-behind"));
    focus(&r, "oneplus");
    let stage = ColourStage::new(2, Arc::new(vec![0.5; 24]), None);
    {
        let mut state = r.w.state.borrow_mut();
        state.colour.set_stage("grade", Some(stage), 0, Some("pixel"));
        assert!(state.colour.lut(Some("pixel")).is_none(), "the bake isn't through yet, so that's what the freeze got");
    }
    r.until("the LUT reached it", |r| r.worker(0).did("colour 1"));
    assert!(!r.worker(1).did("colour 1"));
}

#[test]
fn the_telescope_cameras_stream_hides_after_the_ones_its_combined_picture_is_made_of() {
    let r = Rig::new("two-hide-order");
    r.link.pair("third", "Third");
    let r = two_of(r);
    r.add("third");
    r.until("three streams", |r| r.workers_made() == 3);
    r.pump();
    focus(&r, "oneplus"); // pixel, on the Telescope camera, and third are behind
    r.w.hide_behind();
    let hid = |i: usize| r.worker(i).hid_at.load(Ordering::SeqCst);
    let shown = r.worker(1).steps_at.load(Ordering::SeqCst);
    assert!(0 < hid(2) && hid(2) < shown && shown < hid(0), "third {}, shown {shown}, pixel {}", hid(2), hid(0));
}

#[test]
fn a_name_given_in_settings_shows_on_the_tile_while_it_streams_and_in_the_cameras_list() {
    let r = Rig::new("two-renamed");
    r.offer(rig::FakeSource::new("webcam:desk"));
    r.offer(rig::FakeSource::new("webcam:unused"));
    r.start();
    let choices = |r: &Rig| r.w.source_choices().into_iter().map(|(_, name)| name).collect::<Vec<_>>();
    assert_eq!(choices(&r), ["Pixel", "OnePlus", "Browser camera", "Browser camera"]);
    r.link.given_names.lock().unwrap().insert("webcam:desk".into(), "Desk cam".into());
    r.link.hidden.lock().unwrap().push("webcam:unused".into());
    assert_eq!(choices(&r), ["Pixel", "OnePlus", "Desk cam"], "the hidden one stays out");
    r.add("webcam:desk");
    r.pump();
    assert_eq!(r.tile("webcam:desk").unwrap()["name"], "Desk cam");
    r.link.given_names.lock().unwrap().insert("webcam:desk".into(), "Top view".into());
    r.emit(telescope_core::event::Event::PhonesChanged { count: 2 }); // what Connection says when its list changes
    r.pump();
    assert_eq!(r.tile("webcam:desk").unwrap()["name"], "Top view");
}

fn press_tile_stop(r: &Rig, id: &str) {
    r.w.ui.invoke("tile-stop", &[SValue::String(id.into())]).unwrap();
    r.pump();
}

fn tiles(r: &Rig) -> Vec<String> {
    r.rows("tiles").iter().map(|t| t["id"].clone()).collect()
}

fn slots(r: &Rig) -> Vec<u32> {
    r.workers.lock().unwrap().iter().map(|w| w.camera_slot).collect()
}

#[test]
fn a_second_camera_streams_next_to_the_first_to_a_camera_of_its_own() {
    let r = moved_on("two-second");
    assert_eq!(slots(&r), [0, 1]);
    assert_eq!(r.worker(1).canvas, (Some(1920), Some(1080)), "an extra camera keeps a fixed size");
    assert_eq!(r.streaming(), ["pixel", "oneplus"]);
    assert_eq!(r.shown().as_deref(), Some("oneplus"));
    assert_eq!(r.link.picked_now().as_deref(), Some("oneplus"));
    assert_eq!(r.worker(0).steps.lock().unwrap().len(), 1, "frozen at the phone's settings when the panels moved on");
    assert_eq!(tiles(&r), ["pixel", "oneplus"]);
    assert_eq!(zoom(&r), 3);
    assert_eq!(r.times_heard("panel left"), 1);
    assert!(r.heard().iter().rfind(|l| l.starts_with("panel start ") || l.starts_with("panel focus ")).is_some_and(|l| l.ends_with("oneplus")));
    let mic: Vec<String> = r.heard().into_iter().filter(|l| l.starts_with("microphone start ") || l.starts_with("microphone focus ")).collect();
    assert_eq!(mic, ["microphone start pixel"], "the mic stays with the first phone");
}

#[test]
fn clicking_a_tile_brings_its_settings_back() {
    let r = moved_on("two-tile-settings");
    r.forget_heard();
    focus(&r, "pixel");
    assert_eq!(r.shown().as_deref(), Some("pixel"));
    assert_eq!(r.link.picked_now().as_deref(), Some("pixel"));
    assert_eq!(zoom(&r), 2, "changed while it streamed, and kept when the panels moved on");
    assert!(r.did_hear("panel focus pixel"));
    assert!(r.heard().iter().any(|l| l.starts_with("panel url https://pixel:8080/v1/video.h264 ")), "{:?}", r.heard());
    assert_eq!(r.w.state.borrow().file.load()["devices"]["oneplus"]["plugin_configs"]["panel"]["zoom"], 3);
    assert_eq!(r.worker(1).steps.lock().unwrap().len(), 1, "the one left is frozen");
    assert_eq!(r.worker(0).steps.lock().unwrap().len(), 2, "the one shown gets the panels' steps again");
}

#[test]
fn what_changed_while_the_disk_was_full_is_there_again_and_saved_once_there_is_room() {
    let r = moved_on("two-full-disk");
    let zooms = |r: &Rig| {
        let file = r.w.state.borrow().file.clone();
        file.settle();
        let saved: Value = serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
        ["pixel", "oneplus"].map(|id| saved["devices"][id]["plugin_configs"]["panel"]["zoom"].clone())
    };
    assert_eq!(zooms(&r), [json!(2), json!(3)], "written before saving is refused");
    r.w.state.borrow().file.refuse_saves(true);
    r.configure("panel", json!({"zoom": 5}));
    focus(&r, "pixel");
    assert_eq!(zoom(&r), 2);
    r.configure("panel", json!({"zoom": 6}));
    focus(&r, "oneplus");
    assert_eq!(zoom(&r), 5, "back on it");
    r.configure("panel", json!({"zoom": 7}));
    focus(&r, "pixel");
    assert_eq!(zoom(&r), 6);
    assert_eq!(zooms(&r), [json!(2), json!(3)], "nothing could be saved yet");
    r.w.state.borrow().file.refuse_saves(false);
    r.until("it is saved by itself", |r| zooms(r) == [json!(6), json!(7)]);
    // An older change that waited doesn't come back over what was saved since
    r.configure("panel", json!({"zoom": 8}));
    focus(&r, "oneplus");
    assert!(r.w.state.borrow_mut().save_now());
    assert_eq!(zooms(&r), [json!(8), json!(7)]);
}

#[test]
fn a_stream_behind_the_panels_keeps_its_own_zoom() {
    let r = Rig::with("two-own-zoom", |link, _| {
        vec![Box::new(telescope_effects::transforms::TransformsPlugin::default()) as Box<dyn Plugin>, Box::new(rig::Picker(link.clone()))]
    });
    r.start();
    r.w.state.borrow_mut().ui_event("transforms", telescope_core::ui::UiEvent { ui: "card".into(), callback: "zoom-moved".into(), args: vec![json!(2.0)] });
    r.pump();
    assert_eq!(r.w.state.borrow().view.zoom, 2.0);
    let before = r.worker(0).steps.lock().unwrap().len();
    r.add("oneplus");
    r.until("the second stream", |r| r.workers_made() == 2);
    r.pump();
    assert!(r.worker(0).steps.lock().unwrap().len() > before, "given its own steps as it goes behind");
    let view = |list: &[String]| list.iter().any(|owner| owner == "view");
    assert!(view(r.worker(0).steps.lock().unwrap().last().unwrap()), "frozen with the zoom it had");
    assert!(!view(&r.worker(1).first_steps), "the next phone has its own settings: not zoomed");
    assert_eq!(r.w.state.borrow().view.zoom, 1.0);
    focus(&r, "pixel");
    assert_eq!(r.w.state.borrow().view.zoom, 2.0);
    r.w.stop_all_streams();
    r.pump();
}

#[test]
fn clicking_a_tile_is_a_focus_change_not_a_stop_and_start() {
    let r = two_streams("two-tile-focus");
    focus(&r, "pixel");
    let panel = hooks(&r, "panel");
    assert_eq!(panel, ["panel left", "panel focus pixel"]);
}

#[test]
fn stopping_the_first_camera_hands_the_mic_to_the_next() {
    let r = two_streams("two-stop-first");
    r.stop(Some("pixel"));
    r.pump();
    assert_eq!(r.streaming(), ["oneplus"]);
    assert_eq!(r.shown().as_deref(), Some("oneplus"));
    assert!(r.rows("tiles").is_empty());
    assert!(r.did_hear("microphone stop") && r.did_hear("microphone focus oneplus"), "{:?}", r.heard());
    assert!(!r.did_hear("panel stream_stopped"));
    r.w.toggle_stream();
    r.pump();
    assert!(r.streaming().is_empty() && r.shown().is_none());
    assert_eq!(r.times_heard("panel stream_stopped"), 1);
}

#[test]
fn stop_stops_every_camera() {
    let r = two_streams("two-stop-all");
    r.w.toggle_stream();
    r.pump();
    assert!(r.streaming().is_empty() && r.worker(0).stops() && r.worker(1).stops());
    assert_eq!(r.heard().iter().filter(|l| *l == "microphone stop").count(), 1);
}

#[test]
fn stopping_the_shown_stream_stops_it_then_moves_the_panels_on() {
    let r = two_streams("two-stop-shown");
    r.stop(Some("oneplus"));
    r.pump();
    let panel = hooks(&r, "panel");
    assert_eq!(panel, ["panel stop", "panel focus pixel"]);
}

#[test]
fn the_panels_dont_hear_their_stream_start_again_when_the_mic_moves_onto_it() {
    let r = two_streams("two-mic-moves");
    r.stop(Some("pixel")); // the mic's stream; the panels show the other, which carries on
    r.pump();
    let panel = hooks(&r, "panel");
    assert!(panel.is_empty(), "{panel:?}");
    let mic = hooks(&r, "microphone");
    assert_eq!(mic, ["microphone stop", "microphone focus oneplus"]);
}

#[test]
fn moving_the_mic_to_another_stream_is_a_focus_change_for_it() {
    let r = two_streams("two-make-main");
    r.w.with_flow(|flow, host| assert!(flow.make_main(host, "oneplus")));
    r.pump();
    let mic = hooks(&r, "microphone");
    assert_eq!(mic, ["microphone left", "microphone focus oneplus"]);
}

#[test]
fn picking_another_source_with_two_streaming_replaces_the_one_shown() {
    let r = two_streams("two-pick");
    r.link.pair("third", "Third");
    r.w.with_flow(|flow, host| assert!(flow.pick_source(host, Some("third"))));
    r.until("the new stream", |r| r.workers_made() == 3);
    r.pump();
    let mut streaming = r.streaming();
    streaming.sort();
    assert_eq!(streaming, ["pixel", "third"]);
    assert!(r.worker(1).stops());
    assert_eq!(r.worker(2).camera_slot, 1, "it takes over that camera");
    assert_eq!(r.shown().as_deref(), Some("third"));
    r.w.with_flow(|flow, host| assert!(flow.pick_source(host, Some("pixel"))));
    assert_eq!(r.shown().as_deref(), Some("pixel"));
}

#[test]
fn stop_keeps_the_mics_settings_with_its_own_phone() {
    let r = settled("two-stop-mic");
    r.configure("microphone", json!({"gain": 7})); // while pixel has the mic and the panels show the other phone
    r.w.toggle_stream();
    r.pump();
    let devices = r.w.state.borrow().file.load()["devices"].clone();
    assert_eq!(devices["pixel"]["plugin_configs"]["microphone"]["gain"], 7);
    assert_eq!(devices["oneplus"]["plugin_configs"]["microphone"]["gain"], 3);
}

#[test]
fn back_on_a_tile_its_state_is_asked_for_again() {
    let r = two_streams("two-state-again");
    let control = r.link.control("pixel");
    let state = state_with(json!({"battery": 12}));
    *control.refresh_answer.lock().unwrap() = Some(state.clone());
    control.asked_soon.store(true, Ordering::SeqCst);
    focus(&r, "pixel");
    r.until("the phone answered, for this stream", |r| r.did_hear(&format!("panel bus state {state}"))); // as it is now, not as it was when the stream started
    assert_eq!(control.refreshed.load(Ordering::SeqCst), 1);
}

#[test]
fn the_main_camera_counts_as_free_while_only_an_extra_one_streams() {
    let r = two_streams("two-idle-cameras");
    r.stop(Some("pixel"));
    r.pump();
    assert_eq!(r.idle_outputs(), "[0, 2, 3]");
    r.w.toggle_stream();
    r.pump();
    assert_eq!(r.idle_outputs(), "[1, 2, 3]", "nothing streams: the main camera's wait screen follows the stop itself");
}

#[test]
fn the_wait_screen_hears_which_extra_cameras_are_free() {
    let r = two_streams("two-free-cameras");
    r.w.with_flow(|flow, host| flow.streams_changed(host));
    r.pump();
    assert_eq!(r.idle_outputs(), "[2, 3]");
    r.stop(Some("oneplus"));
    r.pump();
    assert_eq!(r.idle_outputs(), "[1, 2, 3]");
}

#[test]
fn a_restart_next_to_another_stream_keeps_its_camera_over_a_remembered_one() {
    let r = Rig::new("two-remembered-camera");
    r.w.streams.flow.borrow().slot_memory.borrow_mut().insert("pixel".into(), 2); // camera 3 in an earlier run; alone it starts on camera 1
    r.start();
    r.add("oneplus");
    focus(&r, "pixel");
    assert_eq!(r.source("pixel").slot(), 0);
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, None));
    r.until("the restart", |r| r.workers_made() == 3);
    r.pump();
    assert_eq!(r.last_worker().camera_slot, 0);
}

#[test]
fn re_pairing_a_phone_while_another_starts_restarts_it_after() {
    let r = two_streams("two-repair");
    r.link.pair("third", "Third");
    r.link.hold_wakes(true);
    r.w.with_flow(|flow, host| flow.add_stream(host, "third"));
    r.until("the wake", |r| r.link.logged("wake third") == 1);
    r.link.set_token("pixel", "new-token");
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some("pixel")));
    r.pump();
    assert_eq!(r.workers_made(), 2, "it waits for the start under way");
    r.link.hold_wakes(false);
    r.until("the restart too", |r| r.workers_made() == 4);
    r.pump();
    assert_eq!(r.streaming().len(), 3);
    assert!(r.worker(0).stops());
    assert_eq!(r.link.logged("open pixel with new-token"), 1, "on the new pairing");
}

#[test]
fn a_canvas_change_waits_while_a_second_camera_starts_or_waits_to_join() {
    let refused = |r: &Rig| r.heard().iter().any(|l| l.starts_with("panel done false Stop all but one camera first"));
    let r = Rig::new("two-canvas-waking");
    r.start();
    r.link.hold_wakes(true);
    r.w.with_flow(|flow, host| flow.add_stream(host, "oneplus"));
    r.w.restart_canvas("panel", RequestId(1), true);
    r.pump();
    assert!(refused(&r) && !r.worker(0).is_stopped(), "{:?}", r.heard());
    r.link.hold_wakes(false);
    r.until("both stream", |r| r.workers_made() == 2);
    drop(r);

    let r = Rig::new("two-canvas-waiting");
    r.offer(rig::FakeSource { waits: true, ..rig::FakeSource::new("browser") });
    r.start();
    r.w.with_flow(|flow, host| flow.add_stream(host, "browser"));
    r.w.restart_canvas("panel", RequestId(1), true);
    r.pump();
    assert!(refused(&r) && !r.worker(0).is_stopped(), "{:?}", r.heard());
    assert_eq!(r.streaming(), ["pixel"]);
}

#[test]
fn a_canvas_change_waits_for_one_camera() {
    let r = two_streams("two-canvas");
    r.w.restart_canvas("panel", RequestId(1), true);
    r.pump();
    assert!(r.heard().iter().any(|l| l.starts_with("panel done false Stop all but one camera first")), "{:?}", r.heard());
    assert_eq!(r.streaming().len(), 2);
}

#[test]
fn a_starting_tiles_stop_cancels_its_start() {
    let r = two_streams("two-starting-tile");
    r.link.pair("third", "Third");
    r.link.hold_wakes(true);
    r.w.with_flow(|flow, host| flow.add_stream(host, "third"));
    r.until("the wake", |r| r.link.logged("wake third") == 1);
    assert!(tiles(&r).contains(&"third".to_string()));
    assert_eq!(r.tile("third").unwrap()["state"], "Starting");
    press_tile_stop(&r, "third");
    {
        let flow = r.w.streams.flow.borrow();
        assert!(!flow.sessions.waking && flow.sessions.wake_source.is_none());
    }
    assert_eq!(r.streaming().len(), 2);
    assert_ne!(r.shown().as_deref(), Some("third"));
    r.link.hold_wakes(false);
    r.until("the phone was stopped twice", |r| r.link.logged("stop third") == 2);
}

#[test]
fn stop_cancels_a_stream_restarting_next_to_the_shown_one() {
    let r = two_streams("two-stop-restart");
    r.link.hold_wakes(true);
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some("pixel")));
    r.until("the restart's wake", |r| r.link.logged("wake pixel") == 2);
    r.w.toggle_stream(); // the Stop button
    {
        let flow = r.w.streams.flow.borrow();
        assert!(flow.sessions.streams.is_empty() && !flow.sessions.waking);
    }
    let workers = r.workers_made();
    r.link.hold_wakes(false);
    r.pump();
    r.pump();
    assert!(!r.w.is_streaming());
    assert_eq!(r.workers_made(), workers);
}

#[test]
fn restarting_the_only_stream_left_keeps_its_virtual_camera() {
    let r = two_streams("two-restart-only");
    r.stop(Some("pixel"));
    r.pump();
    assert_eq!(r.source("oneplus").slot(), 1);
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, None));
    r.until("the restart", |r| r.workers_made() == 3);
    r.pump();
    assert_eq!(r.last_worker().camera_slot, 1);
    r.stop(None);
    r.pump();
    *r.link.picked.lock().unwrap() = Some("oneplus".into());
    r.w.toggle_stream();
    r.until("the next start", |r| r.workers_made() == 4);
    assert_eq!(r.last_worker().camera_slot, 0, "a real stop and start alone goes back to the usual camera");
}

#[test]
fn a_stopped_cameras_start_brings_it_back_next_to_the_others() {
    let r = moved_on("two-start-again");
    r.stop(Some("oneplus"));
    r.pump();
    assert_eq!(r.streaming(), ["pixel"]);
    press_start_again(&r, "oneplus");
    r.until("it's back", |r| r.streaming().len() == 2);
    assert_eq!(r.shown().as_deref(), Some("oneplus"));
    assert_eq!(zoom(&r), 3);
    assert!(r.did_hear("panel issue again go on oneplus zoom 3"), "before ran on its own settings: {:?}", r.heard());
}

#[test]
fn a_banners_start_alone_tells_its_plugin_once_the_source_is_picked() {
    let r = moved_on("two-start-alone");
    r.w.toggle_stream();
    r.pump();
    assert!(r.streaming().is_empty());
    press_start_again(&r, "oneplus");
    r.until("it's back", |r| r.streaming() == ["oneplus"]);
    assert!(r.did_hear("panel issue again go on oneplus zoom 3"), "{:?}", r.heard());
    let heard = r.heard();
    let told = heard.iter().position(|l| l.starts_with("panel issue again")).unwrap();
    let started = heard.iter().rposition(|l| l == "panel start oneplus").unwrap();
    assert!(told < started, "{heard:?}");
}

#[test]
fn another_cameras_start_working_keeps_a_stopped_ones_banner() {
    let r = two_streams("two-keeps-banner");
    r.show_issue("stopped:pixel", "Pixel stopped streaming", Until::CameraConnects("pixel".into()));
    r.worker(1).says("ok", "Streaming");
    r.pump();
    assert!(r.banner("stopped:pixel").is_some());
}

#[test]
fn a_camera_that_connects_leaves_the_other_ones_banners() {
    let r = two_streams("two-other-banners");
    r.show_issue("heat:pixel", "About Pixel", Until::CameraStops("pixel".into()));
    r.show_issue("camera_gone:pixel", "About Pixel", Until::CameraConnectsOrStops("pixel".into()));
    r.worker(1).says("ok", "Stream reconnected");
    r.pump();
    assert_eq!(r.banners_up().len(), 2, "{:?}", r.banners_up());
    r.stop(Some("pixel"));
    r.pump();
    assert!(r.banners_up().is_empty(), "{:?}", r.banners_up());
}

#[test]
fn a_virtual_camera_problem_stays_until_that_camera_works_or_its_stream_stops() {
    let r = two_streams("two-camera-problem");
    let fails = || r.worker(0).event(WorkerEvent::CameraFailed("held at another size".into()));
    fails();
    r.worker(1).says("ok", "Stream reconnected");
    r.worker(1).event(WorkerEvent::VcamOpened(1280, 720));
    r.worker(1).running("Second camera", (1280, 720), 30);
    r.worker(0).says("ok", "Stream reconnected");
    r.pump();
    assert_eq!(r.banner("vcam:pixel").unwrap()["text"], "held at another size");
    r.worker(0).event(WorkerEvent::VcamOpened(1280, 720));
    r.pump();
    assert!(r.banner("vcam:pixel").is_none(), "it opened");
    fails();
    r.pump();
    r.stop(Some("pixel"));
    r.pump();
    assert!(r.banner("vcam:pixel").is_none(), "stopped");
}

#[test]
fn restarting_a_background_stream_starts_it_with_its_own_settings() {
    let r = Rig::with("two-restart-settings", |_, heard| {
        vec![Box::new(StreamOutputPlugin::new(true)) as Box<dyn Plugin>, Box::new(Listener::new("panel", heard))]
    });
    r.w.state.borrow().file.save(&mut json!({"devices": {
        "pixel": {"plugin_configs": {"stream_output": {"fps": 15}}},
        "oneplus": {"plugin_configs": {"stream_output": {"fps": 60}}},
    }}));
    r.w.state.borrow_mut().switch_device(None, Some("pixel"));
    r.w.process();
    r.start();
    r.add("oneplus");
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some("pixel")));
    r.until("the restart", |r| r.workers_made() == 3);
    r.pump();
    assert_eq!(r.shown().as_deref(), Some("pixel"));
    assert_eq!(r.last_worker().fps, 15);
    assert_eq!(r.link.openings.lock().unwrap().last().unwrap().1.fps, 15);
}

#[test]
fn a_codec_error_while_another_start_prepares_waits_for_it() {
    let r = Rig::new("two-codec-waits");
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r.link.pair("third", "Third");
    r.link.hold_wakes(true);
    r.w.with_flow(|flow, host| flow.add_stream(host, "third"));
    r.until("the wake", |r| r.link.logged("wake third") == 1);
    r.phone_says("pixel", state_with(json!({"codec_error_code": "encoder_stopped"})));
    r.pump();
    assert_eq!(r.shown().as_deref(), Some("third"), "the panels stay on the start, so it opens with its own settings");
    r.link.hold_wakes(false);
    r.until("the stream with the error gets them", |r| r.shown().as_deref() == Some("pixel"));
}

/// Only the main camera is set up, and pixel streams to it.
fn one_camera(name: &str) -> Rig {
    let r = Rig::new(name);
    r.cameras.extras.store(0, Ordering::SeqCst);
    r.link.pair("third", "Third");
    r.start();
    r.w.with_flow(|flow, host| flow.add_stream(host, "oneplus"));
    r.pump();
    r
}

fn answer(r: &Rig, yes: bool) {
    assert!(r.w.asks_for_slots());
    r.w.ui.invoke("slots-answered", &[SValue::Bool(yes)]).unwrap();
}

#[test]
fn an_extra_camera_that_isnt_set_up_asks_first() {
    let r = one_camera("extra-asks");
    assert!(r.w.asks_for_slots());
    assert_eq!(r.workers_made(), 1);
    assert_eq!(r.shown().as_deref(), Some("pixel"));
    answer(&r, false);
    r.pump();
    assert!(!r.w.asks_for_slots());
    assert_eq!(r.workers_made(), 1, "the answer was no");
}

#[test]
fn a_banners_action_goes_with_the_no_to_extra_cameras() {
    let r = one_camera("extra-banner-no");
    answer(&r, false);
    r.pump();
    press_start_again(&r, "oneplus");
    r.pump();
    answer(&r, false);
    r.pump();
    r.cameras.extras.store(3, Ordering::SeqCst);
    r.forget_heard();
    r.add("oneplus");
    r.pump();
    assert!(!r.heard().iter().any(|l| l.starts_with("panel issue again")), "a plain start next to it: {:?}", r.heard());
}

#[test]
fn two_phones_waiting_for_the_extra_cameras_both_start() {
    let r = one_camera("extra-both");
    r.cameras.held.store(true, Ordering::SeqCst);
    r.link.hold_wakes_of("oneplus", true);
    r.link.hold_wakes_of("third", true);
    answer(&r, true);
    r.until("the cameras are being set up", |r| !r.cameras.asked.lock().unwrap().is_empty());
    r.w.with_flow(|flow, host| flow.add_stream(host, "third")); // while that's under way
    r.pump();
    r.cameras.held.store(false, Ordering::SeqCst);
    let waking = |r: &Rig| r.w.streams.flow.borrow().sessions.wake_source.as_ref().map(|w| w.id_str().to_string());
    r.until("the first wakes", |r| r.link.logged("wake oneplus") == 1);
    assert_eq!(waking(&r).as_deref(), Some("oneplus"));
    r.pump();
    assert_eq!(r.link.logged("wake third"), 0, "one at a time");
    r.link.hold_wakes_of("oneplus", false);
    r.until("the next wakes once it's through", |r| r.link.logged("wake third") == 1);
    assert_eq!(waking(&r).as_deref(), Some("third"));
    r.link.hold_wakes_of("third", false);
    r.until("all three stream", |r| r.streaming().len() == 3);
    assert_eq!(slots(&r), [0, 1, 2]);
}

#[test]
fn stop_drops_starts_waiting_for_the_extra_cameras() {
    let r = one_camera("extra-stop");
    r.cameras.held.store(true, Ordering::SeqCst);
    answer(&r, true);
    r.until("the cameras are being set up", |r| !r.cameras.asked.lock().unwrap().is_empty());
    r.w.with_flow(|flow, host| flow.add_stream(host, "third"));
    r.pump();
    r.w.toggle_stream();
    r.pump();
    r.cameras.held.store(false, Ordering::SeqCst);
    r.until("the cameras are there", |r| r.cameras.extras.load(Ordering::SeqCst) == 3);
    r.pump();
    r.pump();
    assert!(!r.w.is_streaming() && !r.w.streams.flow.borrow().sessions.waking);
    assert_eq!(r.workers_made(), 1);
}

/// Pixel streams to the only virtual camera, `wait` brings another to wait for more, and those are being set up.
fn waiting(name: &str, wait: fn(&Rig)) -> Rig {
    let r = Rig::new(name);
    r.cameras.extras.store(0, Ordering::SeqCst);
    r.link.pair("third", "Third");
    r.start();
    wait(&r);
    r.pump();
    r.cameras.held.store(true, Ordering::SeqCst);
    answer(&r, true);
    r.until("the cameras are being set up", |r| !r.cameras.asked.lock().unwrap().is_empty());
    r
}

fn set_up(r: &Rig) {
    r.cameras.held.store(false, Ordering::SeqCst);
    r.until("the cameras are there", |r| r.cameras.extras.load(Ordering::SeqCst) == 3);
    (0..3).for_each(|_| r.pump());
}

/// In the Cameras window, next to Pixel on the first virtual camera.
fn pick_oneplus(r: &Rig) {
    r.w.state.borrow().grid.borrow_mut().put("pixel", 0);
    r.w.put_camera(1, "oneplus");
}

/// How a camera comes to wait, and what a Start after the Stop streams.
type Way = (&'static str, fn(&Rig), &'static [&'static str]);

const WAYS: [Way; 4] = [
    ("picked", pick_oneplus, &["pixel", "oneplus"]),
    ("arrives", |r| r.w.with_flow(|flow, host| flow.start_next_to(host, "third")), &["pixel"]),
    ("banner", |r| press_start_again(r, "oneplus"), &["pixel"]),
    ("picture", |r| {
        r.w.state.borrow().grid.borrow_mut().put("pixel", 0);
        r.w.state.borrow().grid.borrow_mut().put("oneplus", 1);
        r.w.with_flow(|flow, host| flow.settle(host, &[], &["oneplus".into()]));
    }, &["pixel", "oneplus"]),
];

#[test]
fn stop_ends_whatever_waits_for_the_extra_cameras() {
    for (way, wait, _) in WAYS {
        let r = waiting(&format!("extra-stop-{way}"), wait);
        r.w.toggle_stream();
        r.pump();
        set_up(&r);
        assert!(!r.w.is_streaming(), "{way}: {:?}", r.streaming());
        assert_eq!(r.workers_made(), 1, "{way}");
    }
}

#[test]
fn a_start_after_the_stop_starts_only_what_it_is_for() {
    for (way, wait, streams) in WAYS {
        let r = waiting(&format!("extra-again-{way}"), wait);
        r.w.toggle_stream();
        r.pump();
        r.w.toggle_stream();
        r.until("pixel is back", |r| r.streaming() == ["pixel"]);
        r.pump();
        set_up(&r);
        r.until(way, |r| r.streaming().len() >= streams.len());
        (0..3).for_each(|_| r.pump());
        assert_eq!(r.streaming(), streams, "{way}");
        assert!(!r.heard().iter().any(|l| l.starts_with("panel issue again")), "{way}: the banner's action went with the Stop");
    }
}

#[test]
fn a_camera_picked_again_after_the_stop_starts_once_the_extra_cameras_are_there() {
    let r = waiting("extra-again-by-hand", |r| r.w.with_flow(|flow, host| flow.start_next_to(host, "third")));
    r.w.toggle_stream();
    r.pump();
    r.w.toggle_stream();
    r.until("pixel is back", |r| r.streaming() == ["pixel"]);
    r.w.with_flow(|flow, host| flow.start_next_to(host, "third"));
    set_up(&r);
    r.until("both stream", |r| r.streaming() == ["pixel", "third"]);
}

#[test]
fn stop_all_with_nothing_streaming_ends_what_waits_too() {
    let r = waiting("extra-stop-idle", pick_oneplus);
    r.w.with_flow(|flow, host| flow.stop_stream(host, Some("pixel")));
    r.pump();
    assert!(!r.w.is_streaming());
    r.w.stop_all_streams();
    set_up(&r);
    assert_eq!((r.w.is_streaming(), r.workers_made()), (false, 1));
}

#[test]
fn stop_ends_what_waits_for_the_extra_cameras_to_be_removed() {
    let r = Rig::new("extra-stop-removing");
    r.start();
    r.pump();
    r.cameras.held.store(true, Ordering::SeqCst);
    r.w.remove_extras("panel", RequestId(1));
    r.until("they are being removed", |r| !r.cameras.asked.lock().unwrap().is_empty());
    r.w.with_flow(|flow, host| flow.start_next_to(host, "oneplus"));
    r.w.toggle_stream();
    r.pump();
    r.w.toggle_stream();
    r.until("pixel is back", |r| r.streaming() == ["pixel"]);
    r.cameras.held.store(false, Ordering::SeqCst);
    r.until("they are gone", |r| r.cameras.extras.load(Ordering::SeqCst) == 0);
    (0..3).for_each(|_| r.pump());
    assert_eq!(r.streaming(), ["pixel"]);
    assert!(!r.w.asks_for_slots(), "nobody waits, so nothing asks");
}

#[test]
fn nothing_that_waited_starts_after_a_no_or_a_failed_setup_when_the_cameras_come_later() {
    for (way, wait, _) in WAYS {
        for no in [true, false] {
            let r = Rig::new(&format!("extra-later-{way}-{no}"));
            r.cameras.extras.store(0, Ordering::SeqCst);
            r.link.pair("third", "Third");
            r.start();
            wait(&r);
            r.pump();
            *r.cameras.fails.lock().unwrap() = (!no).then(|| ("too old".into(), String::new()));
            answer(&r, !no);
            r.pump();
            if !no {
                r.until("the banner", |r| r.banner("vcam").is_some());
            }
            *r.cameras.fails.lock().unwrap() = None;
            r.w.ui.invoke("camera-set-up", &[slint_interpreter::Value::Number(1.0)]).unwrap();
            r.pump();
            answer(&r, true);
            set_up(&r);
            assert_eq!(r.streaming(), ["pixel"], "{way}, a no: {no}");
        }
    }
}

#[test]
fn extra_cameras_ready_carries_on_and_a_failure_says_why() {
    let r = one_camera("extra-fails");
    *r.cameras.fails.lock().unwrap() = Some(("too old".into(), "sudo modprobe".into()));
    answer(&r, true);
    r.until("the banner", |r| r.banner("vcam").is_some());
    assert_eq!(r.banner("vcam").unwrap()["title"], "Couldn't add more virtual cameras");
    assert_eq!(r.workers_made(), 1);
}

#[test]
fn extra_cameras_stay_while_a_stream_goes_to_one() {
    let r = two_streams("extra-stay");
    r.w.remove_extras("panel", RequestId(1));
    r.pump();
    assert!(r.heard().iter().any(|l| l.starts_with("panel done false Stop the streams going to them first")), "{:?}", r.heard());
}

#[test]
fn a_camera_started_while_the_extra_ones_are_removed_waits_for_that() {
    let r = Rig::new("extra-removing");
    r.start();
    r.pump();
    r.link.hold_wakes(true);
    r.w.with_flow(|flow, host| flow.add_stream(host, "oneplus"));
    r.w.remove_extras("panel", RequestId(1));
    r.pump();
    assert!(r.cameras.asked.lock().unwrap().is_empty(), "one that is starting is about to use one");
    r.w.with_flow(|flow, host| flow.stop_stream(host, Some("oneplus")));
    r.link.hold_wakes(false);
    r.pump();
    let made = r.workers_made();

    r.cameras.held.store(true, Ordering::SeqCst);
    r.w.remove_extras("panel", RequestId(2));
    r.until("they are being removed", |r| !r.cameras.asked.lock().unwrap().is_empty());
    r.w.with_flow(|flow, host| flow.add_stream(host, "oneplus"));
    r.pump();
    assert_eq!((r.workers_made(), r.w.asks_for_slots()), (made, false), "nothing opens a camera that is going");
    r.cameras.held.store(false, Ordering::SeqCst);
    r.until("the cameras are gone and it asks for new ones", |r| r.w.asks_for_slots());
    assert_eq!(r.workers_made(), made);
    answer(&r, true);
    r.until("both stream", |r| r.streaming().len() == 2);
}

fn with_output(name: &str) -> Rig {
    Rig::with(name, |_, heard| vec![Box::new(StreamOutputPlugin::new(true)) as Box<dyn Plugin>, Box::new(Listener::new("panel", heard))])
}

fn too_big() -> serde_json::Value {
    state_with(json!({"codecs": ["mjpeg", "h264"], "codec": "mjpeg", "codec_unsupported": true,
                      "codec_error_code": "h264_unavailable", "codec_error_width": 4096, "codec_error_height": 3072}))
}

#[test]
fn a_background_phone_without_h264_falls_back_to_mjpeg() {
    let r = two_of(with_output("codec-fallback"));
    assert!(r.link.formats.lock().unwrap().last().unwrap().h264);
    let session = r.session_id("pixel");
    r.phone_says("pixel", state_with(json!({"codecs": ["mjpeg"]})));
    r.until("it restarted on the MJPEG route", |r| r.source("pixel").session().is_some_and(|s| s.id != session));
    assert_eq!(r.shown().as_deref(), Some("pixel"));
    assert!(!r.link.formats.lock().unwrap().last().unwrap().h264);
}

#[test]
fn a_background_stream_the_encoder_cant_do_gets_the_panels_and_stops() {
    let r = two_of(with_output("codec-background"));
    r.phone_says("pixel", too_big());
    r.until("it stopped", |r| r.source("pixel").session().is_none());
    assert!(r.banner("encoder").is_some());
}

#[test]
fn h264_too_much_for_the_phone_stops_the_stream_with_a_note_that_stays() {
    let r = with_output("codec-too-much");
    r.start();
    r.pump();
    r.worker(0).says("reconnecting", "Stream dropped - reconnecting");
    r.pump();
    r.phone_says("pixel", too_big());
    r.until("it stopped", |r| r.streaming().is_empty());
    r.pump();
    assert_eq!(r.banner("encoder").expect("the note stays")["title"], "Too much for the phone's H.264 encoder");
    assert_eq!(r.w.state.borrow().plugin_config("stream_output").unwrap()["format"], "h264", "the choice is left to the person");
}
