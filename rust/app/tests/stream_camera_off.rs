// Streaming the mic alone: the camera goes off and comes back while the stream carries on.
use crate::rig;

use rig::{state_with, Listener, Rig};
use serde_json::{json, Value};
use slint::ComponentHandle;
use slint_interpreter::Value as SValue;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use telescope_core::event::Event;
use telescope_core::config::CONFIG_FILENAME;
use telescope_core::frame::PixelFormat;
use telescope_core::host::{Host, HostStreams};
use telescope_core::link::{PhoneStatus, Resolution};
use telescope_core::output::{Held, Outputs, Slot, VideoOutput, WaitScreen};
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::source::RouteSpec;
use telescope_outputs::wait_screen_plugin::WaitScreenPlugin;
use telescope_shell::plugins::preview::Preview;
use telescope_shell::sources::{Answer, Run};
use telescope_shell::worker::VideoWorker as _;

fn with_mic(name: &str, enabled: bool) -> Rig {
    Rig::with(name, move |_, heard| {
        let mut mic = Listener::new("microphone", heard);
        mic.config = json!({"enabled": enabled});
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(mic)]
    })
}

fn on_air(name: &str) -> Rig {
    let r = with_mic(name, true);
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r
}

/// The real Preview next to a mic, as what's asked is what it shows.
fn previewing(name: &str, enabled: bool) -> Rig {
    Rig::with(name, move |_, heard| {
        let mut mic = Listener::new("microphone", heard);
        mic.config = json!({"enabled": enabled});
        vec![Box::new(Preview::default()) as Box<dyn Plugin>, Box::new(mic)]
    })
}

/// A plugin that turns the camera off from its tray action and says what it reads back.
struct Asks(Arc<Mutex<Vec<bool>>>);

impl Plugin for Asks {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "asks".into(), title: "Asks".into(), ..Default::default() }
    }
    fn on_tray_action(&mut self, host: &mut dyn Host, _action: &str) {
        host.set_camera_on(false, false);
        self.0.lock().unwrap().push(host.is_camera_on());
    }
}

fn sent(r: &Rig) -> Vec<Value> {
    r.link.control("pixel").actions().into_iter().filter(|(a, _)| a == "camera_on").map(|(_, v)| v).collect()
}

/// The mic's camera hooks, in order.
fn mic_calls(r: &Rig) -> Vec<String> {
    r.heard().into_iter().filter_map(|l| match l.as_str() {
        "microphone starting" => Some("starting".to_string()),
        "microphone camera off" => Some("off".to_string()),
        "microphone camera on" => Some("on".to_string()),
        _ => None,
    }).collect()
}

fn changes(r: &Rig) -> Vec<String> {
    r.heard().into_iter().filter_map(|l| l.strip_prefix("panel camera_on_changed ").map(String::from)).collect()
}

fn can_turn_off(r: &Rig) -> (bool, String) {
    r.w.state.borrow().streams.can_turn_off.clone()
}

#[test]
fn the_camera_goes_off_and_on_while_the_stream_and_mic_carry_on() {
    let r = on_air("camera-off-on");
    assert_eq!(mic_calls(&r), ["starting"]);
    r.w.set_camera_on(false, false);
    r.pump();
    assert_eq!(sent(&r), [json!(0)]);
    assert!(r.worker(0).stops() && r.source("pixel").session().unwrap().worker.is_none());
    assert_eq!(r.streaming(), ["pixel"]);
    assert!(!r.host_says_camera_on());
    assert_eq!(mic_calls(&r), ["starting", "off"]);
    assert_eq!(changes(&r), ["false"]);
    assert_eq!(r.text("status"), "Streaming the mic, camera off");
    let control = r.link.control("pixel");
    let asked = control.asked.load(Ordering::SeqCst);
    r.skip(5_000);
    r.until("no video, so the phone is asked it's there", |_| control.asked.load(Ordering::SeqCst) == asked + 1);

    r.w.set_camera_on(true, false);
    r.pump();
    assert_eq!(sent(&r).last(), Some(&json!(1)));
    assert_eq!(r.workers_made(), 2);
    assert!(r.source("pixel").session().unwrap().worker.is_some());
    assert_eq!((r.w.workers_running(), r.worker(1).is_stopped()), (1, false), "the new worker is the stream's");
    assert_eq!(mic_calls(&r)[2..], ["starting", "on"], "the wait screen lets go before the new worker opens the camera");
    assert_eq!(changes(&r), ["false", "true"]);
    assert!(r.host_says_camera_on());
    let asked = control.asked.load(Ordering::SeqCst);
    r.skip(5_000);
    assert_eq!(control.asked.load(Ordering::SeqCst), asked, "video says the phone is there now");
}

#[test]
fn without_the_mic_the_phone_films_on_under_the_wait_screen() {
    let r = with_mic("camera-no-mic", false);
    r.start();
    r.pump();
    assert!(!can_turn_off(&r).0);
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(!r.host_says_camera_on() && sent(&r).is_empty() && r.w.state.borrow().streams.covered);
}

#[test]
fn start_mic_only_opens_the_phone_with_its_camera_off() {
    let r = with_mic("camera-mic-only", true);
    r.pump();
    r.w.set_camera_on(false, false);
    r.pump();
    assert_eq!(changes(&r), ["false"]);
    assert_eq!(r.text("start-text"), "Start mic only");
    r.w.toggle_stream();
    r.until("the stream", |r| r.streaming() == ["pixel"]);
    assert!(r.link.openings.lock().unwrap().last().expect("an opening").1.camera_off);
    assert_eq!(r.workers_made(), 0);
    assert_eq!(mic_calls(&r), ["off"]);
    assert_eq!(r.text("start-text"), "Stop streaming");
    r.stop(None);
    r.pump();
    assert!(!r.host_says_camera_on(), "the next stream is mic only too");
    assert_eq!(changes(&r), ["false"]);
    assert_eq!(r.text("start-text"), "Start mic only");
    r.w.toggle_stream();
    r.until("the next stream", |r| r.streaming() == ["pixel"]);
    assert!(r.link.openings.lock().unwrap().last().expect("an opening").1.camera_off);
    assert_eq!(r.workers_made(), 0);
}

/// Starts a stream that may have no video worker to wait for.
fn begin(r: &Rig) {
    r.w.toggle_stream();
    r.until("the stream", |r| r.streaming() == ["pixel"]);
    r.pump();
}

/// The window with a mic, started mic only by hand and stopped again.
fn after_a_mic_only_stream(name: &str) -> Rig {
    let r = with_mic(name, true);
    r.w.set_camera_on(false, false);
    r.pump();
    begin(&r);
    r.stop(None);
    r.pump();
    r
}

#[test]
fn a_camera_turned_off_during_a_stream_is_on_for_the_next_one() {
    for (name, auto) in [("camera-off-midway", false), ("camera-off-rule", true)] {
        let r = on_air(name);
        r.w.set_camera_on(false, auto);
        r.pump();
        r.w.with_flow(|flow, host| flow.reconnect_stream(host, None));
        r.until("the stream's back", |r| r.streaming() == ["pixel"]);
        r.stop(None);
        r.pump();
        assert!(r.host_says_camera_on(), "{name}");
        assert_eq!(r.text("start-text"), "Start streaming", "{name}");
    }
}

#[test]
fn turning_the_camera_on_by_hand_forgets_mic_only() {
    let r = after_a_mic_only_stream("camera-mic-only-on-idle");
    r.w.set_camera_on(true, false);
    r.pump();
    r.start();
    r.pump();
    r.stop(None);
    r.pump();
    assert!(r.host_says_camera_on());
    drop(r);

    let r = after_a_mic_only_stream("camera-mic-only-on-midway");
    begin(&r);
    r.w.set_camera_on(true, false);
    r.pump();
    r.stop(None);
    r.pump();
    assert!(r.host_says_camera_on());
    assert_eq!(r.text("start-text"), "Start streaming");
}

#[test]
fn a_camera_turned_on_for_an_app_leaves_mic_only_for_the_next_stream() {
    let r = after_a_mic_only_stream("camera-mic-only-watched");
    r.w.set_camera_on(true, true); // what starting for an app that opened the camera does
    r.pump();
    r.start();
    r.pump();
    assert!(!r.link.openings.lock().unwrap().last().expect("an opening").1.camera_off);
    r.stop(None);
    r.pump();
    assert!(!r.host_says_camera_on());
    assert_eq!(r.text("start-text"), "Start mic only");
}

#[test]
fn mic_only_survives_a_restart_of_the_app() {
    let r = after_a_mic_only_stream("camera-mic-only-saved");
    assert!(r.w.state.borrow_mut().save_now() && r.w.state.borrow().file.settle());
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(r.dir.join(CONFIG_FILENAME)).unwrap()).unwrap();
    assert_eq!(saved["devices"]["pixel"]["mic_only"], json!(true));
    drop(r);

    let r = Rig::seeded("camera-mic-only-reopened", saved, |_, heard| {
        let mut mic = Listener::new("microphone", heard);
        mic.config = json!({"enabled": true});
        vec![Box::new(mic) as Box<dyn Plugin>]
    });
    r.pump();
    assert!(!r.host_says_camera_on());
    assert_eq!(r.text("start-text"), "Start mic only");
    begin(&r);
    assert!(r.link.openings.lock().unwrap().last().expect("an opening").1.camera_off);
    assert_eq!(r.workers_made(), 0);
}

#[test]
fn without_the_mic_a_remembered_mic_only_starts_with_the_camera() {
    // The mic switched off on its card, and the Microphone plugin off with its saved "on" left behind
    for (name, plugin) in [("camera-mic-only-no-mic", true), ("camera-mic-only-no-plugin", false)] {
        let mut seed = json!({"version": 3, "devices": {"pixel": {"mic_only": true}}});
        if !plugin {
            seed["plugin_configs"]["microphone"] = json!({"enabled": true});
        }
        let r = Rig::seeded(name, seed, |_, heard| {
            let other = if plugin { "microphone" } else { "panel" };
            vec![Box::new(Listener::new(other, heard)) as Box<dyn Plugin>]
        });
        r.pump();
        assert_eq!(r.text("start-text"), "Start streaming", "{name}");
        assert!(r.host_says_camera_on(), "{name}");
        r.start();
        r.pump();
        assert!(!r.link.openings.lock().unwrap().last().expect("an opening").1.camera_off, "{name}");
        assert_eq!(r.workers_made(), 1, "{name}");
        r.stop(None);
        r.pump();
        assert_eq!(r.text("start-text"), "Start streaming", "{name}");
        r.w.state.borrow_mut().save_now();
        let saved = telescope_core::config::ConfigFile::at(r.dir.join(telescope_core::config::CONFIG_FILENAME)).load();
        assert_eq!(saved["devices"]["pixel"]["mic_only"], json!(true), "{name}: kept for when the mic is back");
    }
}

#[test]
fn a_restart_keeps_the_camera_off() {
    let r = on_air("camera-restart");
    r.w.set_camera_on(false, false);
    r.pump();
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, None));
    r.until("the stream's back", |r| r.streaming() == ["pixel"]);
    r.pump();
    assert!(!r.host_says_camera_on());
    assert_eq!(r.workers_made(), 1, "no video worker for the restarted stream either");
}

#[test]
fn a_phone_left_with_its_camera_on_or_off_is_matched() {
    let r = on_air("camera-matched");
    r.phone_says("pixel", state_with(json!({"camera_off": true})));
    r.pump();
    assert_eq!(sent(&r), [json!(1)]);
}

#[test]
fn a_camera_that_wont_come_back_on_stays_off_and_says_why() {
    let r = on_air("camera-wont-return");
    r.w.set_camera_on(false, false);
    r.pump();
    r.w.set_camera_on(true, false);
    r.pump();
    let session_id = r.session_id("pixel");
    r.answers("pixel", Run::Stream(session_id), Answer::CameraCheck(
        Some(json!({"camera_off": true, "camera_error_code": "camera_in_use"}))));
    r.pump();
    assert!(!r.host_says_camera_on());
    assert!(r.source("pixel").session().unwrap().worker.is_none() && r.worker(1).stops());
    assert_eq!(changes(&r), ["false", "true", "false"]);
    assert!(r.banner("camera:pixel").is_some());
}

#[test]
fn the_preview_follows_the_camera_off_and_back_on() {
    let r = previewing("camera-preview", true);
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    assert!(r.flag("p0-camera-on") && !r.flag("p0-camera-off"));
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(!r.flag("p0-camera-on") && r.flag("p0-camera-off"));
    r.w.set_camera_on(true, false);
    r.pump();
    assert!(r.flag("p0-camera-on") && !r.flag("p0-camera-off"), "paint_preview turns frames away otherwise");
}

#[test]
fn hooks_and_events_about_the_camera_read_it_as_it_is_now() {
    let r = on_air("camera-hooks-read");
    r.forget_heard();
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(r.did_hear("panel sees streaming true camera false"), "{:?}", r.heard());
    assert!(r.did_hear("panel sees camera false can turn off true"), "{:?}", r.heard());
    r.forget_heard();
    r.w.set_camera_on(true, false);
    r.pump();
    assert!(r.did_hear("panel sees camera true can turn off true"), "{:?}", r.heard());
}

#[test]
fn the_mic_coming_on_lets_the_phones_camera_go_off() {
    let r = previewing("camera-mic-enables", false);
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    assert!(r.text("p0-camera-tip").contains("every app"), "nothing would stream with the phone's camera off");
    {
        let mut state = r.w.state.borrow_mut();
        let mic = state.index("microphone").unwrap();
        state.slots[mic].plugin.as_mut().unwrap().set_config(&json!({"enabled": true})).unwrap();
    }
    r.emit(Event::MicChanged { enabled: true, muted: false });
    r.pump();
    assert!(r.text("p0-camera-tip").contains("phone's camera off"), "{}", r.text("p0-camera-tip"));
}

#[test]
fn a_plugin_reads_back_the_camera_it_just_turned_off() {
    let said = Arc::<Mutex<Vec<bool>>>::default();
    let asks = Asks(said.clone());
    let r = Rig::built_tray("camera-reads-back", move |_, heard| {
        let mut mic = Listener::new("microphone", heard);
        mic.config = json!({"enabled": true});
        vec![Box::new(mic) as Box<dyn Plugin>, Box::new(asks)]
    });
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    r.tray.lock().unwrap().clicks.push("asks/off".into());
    r.w.poll_tray();
    r.pump();
    assert_eq!(*said.lock().unwrap(), [false]);
    assert!(!r.host_says_camera_on());
    assert_eq!(sent(&r), [json!(0)]);
}

#[test]
fn the_banners_try_again_turns_the_camera_back_on() {
    let r = on_air("camera-try-again");
    r.w.set_camera_on(false, false);
    r.pump();
    r.w.set_camera_on(true, false);
    r.pump();
    let session_id = r.session_id("pixel");
    r.answers("pixel", Run::Stream(session_id), Answer::CameraCheck(
        Some(json!({"camera_off": true, "camera_error_code": "camera_in_use"}))));
    r.pump();
    assert!(!r.host_says_camera_on());
    r.w.ui.invoke("banner-action", &[SValue::String("camera:pixel".into()), SValue::Number(0.0)]).unwrap();
    r.pump();
    assert!(r.host_says_camera_on());
    assert_eq!(sent(&r).last(), Some(&json!(1)));
    assert_eq!(r.workers_made(), 3);
    assert!(r.banner("camera:pixel").is_none());
}

#[test]
fn a_mic_stream_that_moves_route_says_so_and_the_mic_goes_with_it() {
    let r = on_air("camera-off-moves");
    r.w.set_camera_on(false, false);
    r.pump();
    let wifi = RouteSpec::Network { address: "192.168.1.20".into() };
    r.link.answers_recovery("pixel", Resolution { route: Some(wifi.clone()), streaming: true, ..Resolution::new(PhoneStatus::Ready) });
    let session_id = r.session_id("pixel");
    r.forget_heard();
    r.answers("pixel", Run::Stream(session_id), Answer::Alive(false));
    r.answers("pixel", Run::Stream(session_id), Answer::Alive(false));
    r.until("the mic moved", |r| r.did_hear("microphone start pixel"));
    assert_eq!(r.link.logged(&format!("adopt pixel {wifi:?}")), 1);
    assert_eq!(r.source("pixel").session().unwrap().url, "https://192.168.1.20:8080/v1/video.h264");
    assert_eq!(r.text("status"), "Streaming the mic, camera off");
}

#[test]
fn mic_only_session_can_hand_over_to_usb() {
    const USB: &str = "https://usb-SER:8080/v1/video";
    let r = with_mic("camera-off-hand-over", true);
    r.pump();
    r.w.set_camera_on(false, false);
    r.pump();
    r.w.toggle_stream();
    r.until("the stream", |r| r.streaming() == ["pixel"]);
    *r.link.prepared.lock().unwrap() = Some(USB.into());
    r.forget_heard();
    let at = r.w.state.borrow().index("panel").unwrap();
    let usb = RouteSpec::Usb { serial: "SER".into() };
    assert!(r.w.state.borrow_mut().call(at, |_, host| host.hand_over_stream(&usb, Some("pixel"))).unwrap());
    r.w.process();
    r.until("the mic moved", |r| r.did_hear("microphone start pixel"));
    let session = r.source("pixel").session().unwrap();
    assert_eq!(session.url, USB);
    assert!(session.worker.is_none());
    assert_eq!(r.workers_made(), 0);
    assert_eq!(r.link.logged("commit pixel"), 1);
    assert_eq!(*r.link.control("pixel").retargeted.lock().unwrap(), [USB]);
    assert_eq!(r.text("status"), "Streaming the mic, camera off");
}

#[test]
fn turning_the_camera_off_during_a_hand_over_leaves_the_stream_free_to_move_again() {
    const USB: &str = "https://usb-SER:8080/v1/video";
    let r = on_air("camera-off-mid-hand-over");
    *r.link.prepared.lock().unwrap() = Some(USB.into());
    let at = r.w.state.borrow().index("panel").unwrap();
    let usb = RouteSpec::Usb { serial: "SER".into() };
    assert!(r.w.state.borrow_mut().call(at, |_, host| host.hand_over_stream(&usb, Some("pixel"))).unwrap());
    r.w.process();
    r.pump();
    assert!(r.worker(0).did(&format!("hand_over {USB}")));
    // Its worker goes with the camera, so nothing says how the move went
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(r.worker(0).stops());
    assert_eq!(r.link.logged("drop_route pixel false"), 1, "the route the move prepared is let go");
    r.w.with_flow(|_, _| ());
    assert!(r.w.state.borrow_mut().call(at, |_, host| host.hand_over_stream(&usb, Some("pixel"))).unwrap(), "a cable can still take the stream");
}

#[test]
fn the_camera_coming_on_during_the_mics_hand_over_keeps_the_video_on_the_streams_route() {
    const USB: &str = "https://usb-SER:8080/v1/video";
    let r = with_mic("camera-on-mid-mic-hand-over", true);
    r.pump();
    r.w.set_camera_on(false, false);
    r.pump();
    r.w.toggle_stream();
    r.until("the stream", |r| r.streaming() == ["pixel"]);
    *r.link.prepared.lock().unwrap() = Some(USB.into());
    let at = r.w.state.borrow().index("panel").unwrap();
    let usb = RouteSpec::Usb { serial: "SER".into() };
    assert!(r.w.state.borrow_mut().call(at, |_, host| host.hand_over_stream(&usb, Some("pixel"))).unwrap());
    r.w.process();
    // The camera comes back before the mic's move reports: the new worker opens the route the stream is on now
    r.w.set_camera_on(true, false);
    r.pump();
    assert_eq!(r.workers_made(), 1);
    r.until("the move is through", |r| !r.source("pixel").kind.as_phone().unwrap().handing_over());
    r.pump();
    let session = r.source("pixel").session().unwrap();
    assert_eq!(session.url, *r.worker(0).url.lock().unwrap(), "the video and the stream agree on the route");
}

#[test]
fn switching_the_mic_off_leaves_the_camera_off() {
    let r = on_air("camera-mic-gone");
    r.w.set_camera_on(false, false);
    r.pump();
    r.w.state.borrow_mut().apply_device_profile(Some("pixel"), &json!({"devices": {"pixel": {"plugin_configs": {"microphone": {"enabled": false}}}}}));
    r.emit(Event::MicChanged { enabled: false, muted: false });
    r.pump();
    assert!(!r.host_says_camera_on() && r.workers_made() == 1);
    assert_eq!(r.text("status"), "Camera and mic off");
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, None));
    r.pump();
    assert!(!r.host_says_camera_on() && r.workers_made() == 1, "nor does a reconnect show anybody");
}

#[test]
fn a_camera_turned_off_stays_off_when_another_one_joins() {
    let r = on_air("camera-off-joined");
    r.w.set_camera_on(false, false);
    r.pump();
    r.add("oneplus");
    r.pump();
    assert!(r.source("pixel").camera_off() && r.source("pixel").session().unwrap().worker.is_none());
    assert_eq!(r.workers_made(), 2, "only the new one has a picture");
    r.worker(1).says("ok", "Streaming");
    r.w.open_cameras();
    r.pump();
    let says = |row: &std::collections::BTreeMap<String, String>| (row["state"].clone(), row["kind"].clone());
    let (off, live) = (("Camera off".to_string(), "status_dim".to_string()), ("Live".to_string(), "status_ok".to_string()));
    assert_eq!([says(&r.tile("pixel").unwrap()), says(&r.tile("oneplus").unwrap())], [off.clone(), live.clone()]);
    assert_eq!([0, 1].map(|n| says(&r.rows("camera-places")[n])), [off, live]);
}

#[test]
fn with_the_camera_off_a_phone_that_stops_answering_is_looked_for() {
    let r = on_air("camera-alive");
    r.w.set_camera_on(false, false);
    r.pump();
    let session_id = r.session_id("pixel");
    let alive = |ok| r.answers("pixel", Run::Stream(session_id), Answer::Alive(ok));
    alive(false);
    assert!(!r.source("pixel").recovering(), "one miss can be a blip");
    alive(false);
    r.pump();
    assert!(r.source("pixel").recovering());
    assert!(r.did_hear("panel lost pixel"));
    alive(true);
    r.pump();
    assert!(!r.source("pixel").recovering());
    assert_eq!(r.text("status"), "Streaming the mic, camera off");
    alive(false); // the count started over
    r.pump();
    assert!(!r.source("pixel").recovering());
}

#[test]
fn a_phone_behind_the_panels_with_its_camera_off_leaves_the_status_of_the_shown_camera_alone() {
    let r = on_air("camera-alive-behind");
    r.w.set_camera_on(false, false);
    r.add("oneplus");
    r.worker(1).says("ok", "Streaming oneplus");
    r.pump();
    let session_id = r.session_id("pixel");
    let alive = |ok| r.answers("pixel", Run::Stream(session_id), Answer::Alive(ok));
    alive(false);
    alive(false);
    r.pump();
    assert!(r.source("pixel").recovering());
    assert_eq!((r.text("status"), r.text("status-kind")), ("Streaming oneplus".to_string(), "status_dim".to_string()), "oneplus lost nothing");
    r.w.with_flow(|flow, host| flow.focus_stream(host, "pixel"));
    assert!(r.text("status").starts_with("Lost the phone"), "{}", r.text("status"));
    r.w.with_flow(|flow, host| flow.focus_stream(host, "oneplus"));
    alive(true);
    r.pump();
    assert!(!r.source("pixel").recovering());
    assert_eq!(r.text("status"), "Streaming oneplus");
    r.w.with_flow(|flow, host| flow.focus_stream(host, "pixel"));
    assert_eq!(r.text("status"), "Streaming the mic, camera off");
}

#[test]
fn a_start_by_itself_shows_nobody_after_a_stream_with_camera_and_mic_off_ended_by_itself() {
    use telescope_shell::stream_flow::{ENDED_BY_ITSELF, PHONE_GONE};
    for (name, why) in [("camera-mic-off-gone", PHONE_GONE), ("camera-mic-off-ended", ENDED_BY_ITSELF)] {
        let r = on_air(name);
        r.w.set_camera_on(false, false);
        r.pump();
        r.w.state.borrow_mut().apply_device_profile(Some("pixel"), &json!({"devices": {"pixel": {"plugin_configs": {"microphone": {"enabled": false}}}}}));
        r.emit(Event::MicChanged { enabled: false, muted: false });
        r.pump();
        for time in ["first", "second"] {
            let source = r.source("pixel");
            r.w.with_flow(|flow, host| {
                flow.stop_reason = why;
                flow.stop(host, false, Some(source), false);
            });
            r.pump();
            r.w.with_flow(|flow, host| flow.start_all(host, false)); // as Automatic streaming does once the phone is ready
            r.until("the stream", |r| r.streaming() == ["pixel"]);
            r.pump();
            assert!(!r.host_says_camera_on() && r.workers_made() == 1, "{name}: the camera came on by itself the {time} time");
        }
        r.w.set_camera_on(true, false);
        r.pump();
        assert!(r.host_says_camera_on() && r.workers_made() == 2, "{name}: a hand turns it on");
    }
}

fn settings(r: &Rig) -> Value {
    assert!(r.w.state.borrow_mut().save_now() && r.w.state.borrow().file.settle());
    serde_json::from_str(&std::fs::read_to_string(r.dir.join(CONFIG_FILENAME)).unwrap()).unwrap()
}

/// The camera is off for every picture, which photos keep to as well.
fn covered(r: &Rig) -> bool {
    let state = r.w.state.borrow();
    state.streams.covered && r.streaming().iter().all(|id| state.picture_hidden_for(id))
}

#[test]
fn with_two_cameras_the_camera_goes_off_for_both_and_the_sound_carries_on() {
    let r = on_air("camera-two");
    r.add("oneplus");
    r.emit(Event::MicChanged { enabled: true, muted: false });
    r.worker(1).says("ok", "Streaming");
    r.pump();
    assert!(!can_turn_off(&r).0 && !covered(&r));
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(covered(&r) && !r.host_says_camera_on());
    assert_eq!((r.streaming(), r.workers_made()), (vec!["pixel".to_string(), "oneplus".to_string()], 2), "both stream on");
    assert_eq!(r.text("status"), "Camera off");
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, None));
    r.until("it's back", |r| r.source("pixel").has_session());
    r.pump();
    assert!(covered(&r), "a reconnect shows nobody");
    r.stop(Some("oneplus"));
    r.pump();
    assert!(covered(&r));
    r.w.set_camera_on(true, false);
    r.pump();
    assert!(!covered(&r) && r.host_says_camera_on());
    assert!(!r.w.state.borrow().picture_hidden_for("pixel"));
}

#[test]
fn turned_off_with_nothing_streaming_every_camera_that_starts_is_covered_after_a_restart_too() {
    let r = with_mic("camera-off-idle", false);
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(!r.host_says_camera_on());
    assert_eq!(r.text("start-text"), "Start streaming", "it has a picture to cover");
    r.start();
    r.add("oneplus");
    r.pump();
    assert!(covered(&r) && r.streaming().len() == 2);
    let saved = settings(&r);
    assert_eq!(saved["cameras_off"], true);
    drop(r);
    let again = Rig::seeded("camera-off-idle-again", saved, |_, _| Vec::new());
    again.start();
    again.pump();
    assert!(covered(&again));
    again.w.set_camera_on(true, false);
    again.pump();
    assert!(settings(&again).get("cameras_off").is_none());
}

struct NoSignIn;

impl telescope_core::system::Autostart for NoSignIn {
    fn enabled(&self) -> bool {
        false
    }
    fn set_enabled(&self, _on: bool, _minimized: bool) -> Result<(), String> {
        Ok(())
    }
}

/// Automatic streaming that starts for an app, a mic and the real Preview.
fn starts_for_apps(name: &str, mut seed: Value, mic: bool) -> Rig {
    seed["plugin_configs"]["startup"] = json!({"start_on": "watched", "stop_idle": "own"});
    let r = Rig::seeded(name, seed, move |_, heard| {
        let mut microphone = Listener::new("microphone", heard);
        microphone.config = json!({"enabled": mic});
        vec![Box::new(Preview::default()) as Box<dyn Plugin>, Box::new(microphone), Box::new(telescope_system::startup::StartupPlugin::new(Arc::new(NoSignIn)))]
    });
    r.emit(Event::MicChanged { enabled: mic, muted: false });
    r.pump();
    r
}

fn an_app_opens_the_camera(r: &Rig) {
    r.emit(Event::CameraWatched { watched: true });
    r.emit(Event::PhoneReady { phone_id: "pixel".into(), ready: true });
    r.until("the stream it started", |r| r.streaming() == ["pixel"]);
    r.pump();
}

#[test]
fn an_app_that_opens_the_camera_starts_it_under_the_wait_screen_after_a_restart_too() {
    let r = starts_for_apps("camera-off-watched", json!({"version": 3, "selected_device": "pixel"}), true);
    let two = json!([{"source": "pixel", "output": 0}, {"source": "oneplus", "output": 1}]);
    r.w.with_flow(|flow, host| flow.start(host, true, None));
    r.until("a stream", |r| r.streaming() == ["pixel"]);
    r.add("oneplus");
    r.w.set_camera_on(false, false);
    r.stop(None);
    r.stop(None);
    r.pump();
    let mut saved = settings(&r);
    assert_eq!(saved["cameras_off"], true);
    drop(r);
    saved["cameras"] = two;
    for (name, mic) in [("camera-off-watched-again", true), ("camera-off-watched-no-mic", false)] {
        let r = starts_for_apps(name, saved.clone(), mic);
        an_app_opens_the_camera(&r);
        assert!(covered(&r) && !r.host_says_camera_on() && r.workers_made() > 0, "{name}");
        assert!(r.text("p0-stage-text").starts_with("Camera") && r.flag("p0-camera-off"), "{name}: {}", r.text("p0-stage-text"));
        assert_eq!(settings(&r)["cameras_off"], true, "{name}");
        r.w.set_camera_on(true, false);
        r.pump();
        assert!(!covered(&r) && r.host_says_camera_on(), "{name}: a hand lifts it");
    }
}

#[test]
fn a_camera_that_automatic_streaming_turned_off_comes_back_for_an_app_and_stays_covered() {
    for hand in [false, true] {
        let r = starts_for_apps(if hand { "camera-auto-covered" } else { "camera-auto" }, json!({"version": 3, "selected_device": "pixel"}), true);
        if hand {
            r.w.state.borrow().camera_cover.set(true);
        }
        r.start();
        r.w.set_camera_on(false, true);
        r.emit(Event::CameraWatched { watched: false });
        r.pump();
        assert!(r.source("pixel").camera_off() && r.source("pixel").session().unwrap().worker.is_none());
        let says = r.text("p0-stage-text");
        assert_eq!(says.contains("when an app opens it"), !hand, "{says}");
        r.emit(Event::CameraWatched { watched: true });
        r.pump();
        assert!(!r.source("pixel").camera_off() && r.source("pixel").session().unwrap().worker.is_some());
        assert_eq!(r.host_says_camera_on(), !hand);
    }
}

#[test]
fn covered_cameras_say_so_on_their_tiles_and_places_and_lose_the_picture_of_the_room() {
    let r = on_air("camera-off-tiles");
    r.w.ui.show().unwrap();
    r.add("oneplus");
    r.worker(1).says("ok", "Streaming");
    r.w.open_cameras();
    r.pump();
    let shows = |r: &Rig| {
        let place = |n: usize| (r.rows("camera-places")[n]["state"].clone(), r.rows("camera-places")[n]["kind"].clone());
        let tile = |id: &str| (r.tile(id).unwrap()["state"].clone(), r.tile(id).unwrap()["kind"].clone());
        [place(0), place(1), tile("pixel"), tile("oneplus")]
    };
    let live = ("Live".to_string(), "status_ok".to_string());
    assert_eq!(shows(&r)[2..], [live.clone(), live.clone()]);
    let room = || telescope_core::frame::Frame::new(64, 36, PixelFormat::Rgba, [230, 230, 230, 255].repeat(64 * 36));
    (0..2).for_each(|n| { r.worker(n).slot().publish(room()); });
    r.w.update_thumbnails();
    r.until("their pictures", |r| r.tile_pictured("pixel") && r.tile_pictured("oneplus"));
    r.w.set_camera_on(false, false);
    assert!(!r.tile_pictured("pixel") && !r.tile_pictured("oneplus"), "the room stayed on the tiles");
    r.pump();
    assert_eq!(shows(&r), [(); 4].map(|_| ("Camera off".to_string(), "status_dim".to_string())));
    // Nothing new has come from either, so what they last sent must not come back
    for _ in 0..5 {
        r.w.update_thumbnails();
        std::thread::sleep(std::time::Duration::from_millis(20));
        r.pump();
        assert!(!r.tile_pictured("pixel") && !r.tile_pictured("oneplus"), "the room came back");
    }
    (0..2).for_each(|n| {
        let slot = r.worker(n).slot();
        slot.publish_at(room(), slot.epoch());
    });
    r.w.update_thumbnails();
    r.until("what goes out now", |r| r.tile_pictured("pixel") && r.tile_pictured("oneplus"));
    r.w.set_camera_on(true, false);
    r.pump();
    assert_eq!(shows(&r)[2..], [live.clone(), live]);
}

#[test]
fn turning_the_camera_off_also_covers_one_streaming_next_to_a_phone_with_its_camera_off() {
    let r = on_air("camera-off-other");
    r.w.set_camera_on(false, false);
    r.add("oneplus");
    r.pump();
    assert!(!r.w.state.borrow().streams.covered, "adding it was somebody's wish");
    for shown in ["pixel", "oneplus"] {
        r.w.with_flow(|flow, host| flow.focus_stream(host, shown));
        r.w.set_camera_on(false, false);
        r.pump();
        assert!(r.w.state.borrow().picture_hidden_for("oneplus"), "with the panels on {shown}");
        r.w.with_flow(|flow, host| flow.focus_stream(host, "oneplus"));
        r.w.set_camera_on(true, false);
        r.pump();
        assert!(!r.w.state.borrow().picture_hidden_for("oneplus"));
    }
}

#[test]
fn reconnecting_the_mics_stream_keeps_the_mic_on_it() {
    let r = on_air("camera-mic-stays");
    r.add("oneplus");
    r.pump();
    let source = r.source("pixel");
    r.w.with_flow(|flow, host| flow.move_focus(host, &source));
    r.forget_heard();
    r.w.with_flow(|flow, host| flow.reconnect_stream(host, None));
    r.until("both stream again", |r| r.streaming().len() == 2);
    r.pump();
    assert_eq!(r.w.streams.flow.borrow().sessions.main.as_ref().map(|m| m.id_str().to_string()).as_deref(), Some("pixel"));
    assert_eq!(r.times_heard("microphone start pixel"), 1, "{:?}", r.heard());
    assert!(r.heard().iter().any(|l| l.starts_with("microphone url https://pixel:8080/v1/video.h264 ")), "{:?}", r.heard());
}

/// The extra cameras' wait screens: which slots were shown and stopped.
#[derive(Default)]
struct Screens {
    shown: Arc<Mutex<Vec<u32>>>,
    stopped: Arc<Mutex<Vec<u32>>>,
}

struct Screen {
    slot: u32,
    shown: Arc<Mutex<Vec<u32>>>,
    stopped: Arc<Mutex<Vec<u32>>>,
}

impl Held for Screen {
    fn start(&self) {}
    fn stop(&self) {
        self.stopped.lock().unwrap().push(self.slot);
    }
    fn running(&self) -> bool {
        true
    }
}

impl WaitScreen for Screen {
    fn show(&self, _width: u32, _height: u32, _what: &telescope_core::output::Shown, _mirror: bool) {
        self.shown.lock().unwrap().push(self.slot);
    }
    fn set_watched(&self, _watched: bool) {}
}

impl Outputs for Screens {
    fn slots(&self) -> Vec<Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<PixelFormat> {
        vec![PixelFormat::I420]
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn VideoOutput>, String> {
        Err("no camera".into())
    }
    fn wait_screen(&self, slot: u32) -> Option<Box<dyn WaitScreen>> {
        Some(Box::new(Screen { slot, shown: self.shown.clone(), stopped: self.stopped.clone() }))
    }
}

#[test]
fn a_camera_off_stream_on_an_extra_camera_gets_its_wait_screen() {
    let screens = Arc::new(Screens::default());
    let outputs: Arc<dyn Outputs> = screens.clone();
    let r = Rig::with("camera-off-extra", move |_, heard| {
        let mut mic = Listener::new("microphone", heard);
        mic.config = json!({"enabled": true});
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(mic), Box::new(WaitScreenPlugin::new(outputs))]
    });
    r.start();
    r.add("oneplus");
    r.pump();
    r.stop(Some("pixel"));
    r.pump();
    assert_eq!(r.streaming(), ["oneplus"]);
    assert_eq!(r.source("oneplus").slot(), 1);
    let idle = |r: &Rig| serde_json::from_str::<Vec<u32>>(&r.idle_outputs()).unwrap();
    let count = |list: &Mutex<Vec<u32>>| list.lock().unwrap().iter().filter(|s| **s == 1).count();
    let shown = count(&screens.shown);
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(idle(&r).contains(&1), "{}", r.idle_outputs());
    assert!(count(&screens.shown) > shown);
    let stops = count(&screens.stopped);
    r.w.set_camera_on(true, false);
    r.pump();
    assert!(!idle(&r).contains(&1), "the camera has it back: {}", r.idle_outputs());
    assert!(count(&screens.stopped) > stops);
}

#[test]
fn the_mic_switched_on_from_its_card_changes_the_camera_button_at_once() {
    let r = previewing("camera-mic-card", false);
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    assert!(r.text("p0-camera-tip").contains("every app"));
    {
        let mut state = r.w.state.borrow_mut();
        let mic = state.index("microphone").unwrap();
        state.slots[mic].plugin.as_mut().unwrap().set_config(&json!({"enabled": true})).unwrap();
    }
    // A card's callback delivers its events straight away, before the window reads the camera again
    r.w.state.borrow_mut().bus.emit(Event::MicChanged { enabled: true, muted: false });
    r.w.state.borrow_mut().deliver_events();
    r.w.process();
    r.pump();
    assert!(r.text("p0-camera-tip").contains("phone's camera off"), "{}", r.text("p0-camera-tip"));
}

#[test]
fn the_preview_button_follows_the_camera_off_and_on_with_the_mic_running() {
    let r = previewing("camera-button-cycle", true);
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    assert!(r.flag("p0-camera-on"));
    r.w.set_camera_on(false, false);
    r.pump();
    assert!(!r.flag("p0-camera-on"));
    r.w.set_camera_on(true, false);
    r.pump();
    assert!(r.flag("p0-camera-on"));
    assert_eq!(r.streaming(), ["pixel"]);
    assert!(r.source("pixel").session().unwrap().worker.is_some());
}

#[test]
fn the_preview_button_follows_a_second_camera_starting() {
    let r = previewing("camera-button-two", true);
    r.start();
    r.worker(0).says("ok", "Streaming");
    r.pump();
    assert!(r.text("p0-camera-tip").contains("phone's camera off"), "{}", r.text("p0-camera-tip"));
    r.add("oneplus");
    r.pump();
    assert!(r.text("p0-camera-tip").contains("every app"), "one alone can't go off any more");
}
