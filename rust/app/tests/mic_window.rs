//! Two cameras: the real Microphone plugin in the window, moved by the window's own flow.
use crate::browser_camera_window::{self, arrive, reconnect, Browsers};
use crate::rig;

use rig::{FakeLink, Listener, Rig};
use i_slint_backend_testing::ElementHandle;
use serde_json::{json, Value};
use slint::platform::{PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition};
use slint_interpreter::Value as SValue;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use telescope_audio::backend::{MicBackend, Problem};
use telescope_audio::plugin::{AudioRoutes, MakeWorker, MicWorker, MicrophonePlugin};
use telescope_audio::worker::{OpenSink, Opener};
use telescope_core::host::{Host, HostShell as _};
use telescope_core::plugin::{Plugin, PluginInfo};
use telescope_core::ui::UiEvent;
use telescope_core::Event;
use telescope_link::browser::plugin::SOURCE_ID;

const BROWSER_AUDIO: &str = "http://browser/v1/audio";

#[derive(Default)]
pub struct Backend {
    torn_down: AtomicU32,
}

impl MicBackend for Backend {
    fn pick_name(&self) -> String {
        "Telescope Microphone".into()
    }
    fn problem(&self) -> Option<Problem> {
        None
    }
    fn prepare(&self) -> String {
        String::new()
    }
    fn open_sink(&self) -> OpenSink {
        Arc::new(|| Err("none".into()))
    }
    fn teardown(&self) {
        self.torn_down.fetch_add(1, Ordering::SeqCst);
    }
}

struct Routes;

impl AudioRoutes for Routes {
    fn audio(&self, source_id: &str) -> Option<(String, Opener)> {
        if source_id == "webcam" {
            return None;
        }
        Some((format!("http://{source_id}/v1/audio"), Arc::new(|_| Err("not in tests".into()))))
    }
}

/// Each worker's url and whether it stopped, the level every worker reports, and which are muted.
#[derive(Default)]
pub struct Running(Mutex<Vec<(String, bool)>>, Mutex<(f32, f32, bool)>, Mutex<BTreeMap<usize, bool>>);

struct Worker(Arc<Running>, usize);

impl MicWorker for Worker {
    fn start(&mut self) {}
    fn stop(&mut self) {
        self.0.0.lock().unwrap()[self.1].1 = true;
    }
    fn hand_over(&self, _url: &str, _open: Opener) {}
    fn set_gain(&self, _gain: f32) {}
    fn set_muted(&self, on: bool) {
        self.0.2.lock().unwrap().insert(self.1, on);
    }
    fn set_limit(&self, _on: bool) {}
    fn set_auto_level(&self, _on: bool) {}
    fn set_noise_reduction(&self, _on: bool) {}
    fn take_level(&self) -> (f32, f32, bool) {
        *self.0.1.lock().unwrap()
    }
}

/// The picker as Connection has it: a pick with nothing streaming brings that camera's settings.
struct Picks(Arc<FakeLink>);

impl Plugin for Picks {
    fn info(&self) -> PluginInfo {
        PluginInfo { name: "picks".into(), title: "picks".into(), ..Default::default() }
    }
    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        let (Event::SelectSource { source_id } | Event::SourceShown { source_id }) = event else { return };
        let new = Some(source_id.clone()).filter(|s| !s.is_empty());
        let prev = std::mem::replace(&mut *self.0.picked.lock().unwrap(), new.clone());
        if matches!(event, Event::SelectSource { .. }) && prev != new {
            host.switch_device(prev.as_deref(), new.as_deref());
        }
    }
}

pub struct Mic {
    pub r: Rig,
    pub workers: Arc<Running>,
    pub backend: Arc<Backend>,
}

impl Mic {
    /// The Start and Stop button.
    fn press_start_stop(&self) {
        self.r.w.toggle_stream();
        self.settle();
    }

    fn until_streaming(&self, ids: [&str; 2]) {
        self.r.until("both streaming", |r| ids.iter().all(|id| r.streaming().iter().any(|s| s == id)));
        self.settle();
    }

    /// A property of the mic's card, as the window has it.
    fn prop(&self, name: &str) -> SValue {
        let ui = &self.r.w.ui;
        let piece = (0..20).find(|i| ui.get_property(&format!("p{i}-toggle-enabled")).is_ok()).expect("the card");
        ui.get_property(&format!("p{piece}-{name}")).unwrap()
    }

    fn flag(&self, name: &str) -> bool {
        self.prop(name) == SValue::Bool(true)
    }

    fn status(&self) -> String {
        match self.prop("status-text") {
            SValue::String(s) => s.to_string(),
            other => panic!("{other:?}"),
        }
    }

    /// The switch, clicked.
    fn toggle(&self, on: bool) {
        self.r.w.state.borrow_mut().ui_event("microphone", UiEvent { ui: "card".into(), callback: "toggled".into(), args: vec![json!(on)] });
        self.settle();
    }

    /// A shortcut's action, and what it answers.
    fn act(&self, id: &str, mode: &str) -> Option<String> {
        let mut state = self.r.w.state.borrow_mut();
        telescope_shell::host::Ctx { state: &mut state, me: "shortcuts".into() }.run_action("microphone", id, &json!({"mode": mode}))
    }

    pub fn settle(&self) {
        self.r.w.process();
        self.r.pump();
    }

    /// Whether any microphone can be heard now.
    pub fn heard(&self) -> bool {
        let muted = self.workers.2.lock().unwrap();
        self.workers.0.lock().unwrap().iter().enumerate().any(|(i, (_, stopped))| !stopped && !muted.get(&i).copied().unwrap_or(false))
    }

    /// Whether these cameras' saved settings have the microphone on, as an earlier day left it.
    fn left<const N: usize>(&self, cameras: [(&str, bool); N]) {
        let mut state = self.r.w.state.borrow_mut();
        state.save_now();
        let mut cfg = state.file.load();
        for (id, on) in cameras {
            cfg["devices"][id]["plugin_configs"]["microphone"]["enabled"] = json!(on);
        }
        assert!(state.file.save(&mut cfg));
    }

    fn start_next(&self, id: &str) {
        self.r.w.with_flow(|flow, host| flow.add_stream(host, id));
        self.settle();
    }

    fn running(&self) -> Vec<String> {
        self.workers.0.lock().unwrap().iter().filter(|(_, stopped)| !stopped).map(|(url, _)| url.clone()).collect()
    }

    fn main(&self) -> Option<String> {
        self.r.w.state.borrow().streams.main.clone().map(|m| m.0)
    }

    fn enabled(&self) -> bool {
        self.r.w.state.borrow().plugin_config("microphone").unwrap()["enabled"] == true
    }

    pub fn focus(&self, id: &str) {
        self.r.w.with_flow(|flow, host| flow.focus_stream(host, id));
        self.settle();
    }

    /// What the saved settings say about this phone's mic.
    fn saved(&self, id: &str) -> Value {
        let mut state = self.r.w.state.borrow_mut();
        state.save_now();
        state.file.load()["devices"][id]["plugin_configs"]["microphone"]["enabled"].clone()
    }
}

/// two_cams with both in the grid, as a window with several cameras has them.
fn two_in_the_grid(name: &str) -> Mic {
    let m = two_cams(name);
    for (id, place) in [("pixel", 0), ("oneplus", 1)] {
        m.r.w.state.borrow().grid.borrow_mut().put(id, place);
    }
    m
}

/// The real plugin, the workers it makes and its backend.
pub fn microphone() -> (MicrophonePlugin, Arc<Running>, Arc<Backend>) {
    let (backend, workers) = (Arc::new(Backend::default()), Arc::new(Running::default()));
    let made = workers.clone();
    let make_worker: MakeWorker = Box::new(move |url, _open, _sink, _status| {
        let mut all = made.0.lock().unwrap();
        all.push((url.to_string(), false));
        Box::new(Worker(made.clone(), all.len() - 1))
    });
    let mic = MicrophonePlugin::new(backend.clone(), Some(Arc::new(Routes) as Arc<dyn AudioRoutes>))
        .with_parts(make_worker, Box::new(|job| job()), Box::new(String::new));
    (mic, workers, backend)
}

/// A phone streams next to a browser camera, which has the mic and the panels.
fn phone_and_browser(name: &str) -> (Mic, Browsers) {
    let (mic, workers, backend) = microphone();
    let (r, b) = browser_camera_window::window_with(name, vec![Box::new(mic)]);
    r.emit(Event::PhonesChanged { count: 2 });
    r.start();
    r.w.with_flow(|flow, host| flow.add_stream(host, SOURCE_ID));
    arrive(&r, &b, SOURCE_ID, "Chrome on Android");
    let m = Mic { r, workers, backend };
    m.until_streaming(["pixel", SOURCE_ID]);
    m.focus(SOURCE_ID);
    m.toggle(true);
    assert_eq!(m.running(), [BROWSER_AUDIO]);
    (m, b)
}

/// pixel streams and has the mic; oneplus started next to it and has the panels.
fn two_cams(name: &str) -> Mic {
    let (mic, workers, backend) = microphone();
    let r = Rig::with(name, move |link, heard| {
        vec![Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>, Box::new(mic), Box::new(Picks(link.clone()))]
    });
    r.emit(Event::PhonesChanged { count: 2 }); // the card is greyed out until then
    r.pump();
    r.start();
    let mic = Mic { r, workers, backend };
    mic.toggle(true); // on for the first
    mic.r.worker(0).says("ok", "Streaming");
    mic.r.add("oneplus"); // the panels move to it
    mic.r.worker(1).says("ok", "Streaming");
    mic.settle();
    mic
}

// The click itself, on the card's real meter
#[test]
fn a_click_on_the_meter_clears_the_clip_light() {
    let m = two_cams("mic-meter");
    m.toggle(true); // the mic comes to the shown card
    let lit = |m: &Mic| match m.prop("meter") {
        SValue::Struct(meter) => meter.get_field("lit").cloned(),
        other => panic!("{other:?}"),
    };
    *m.workers.1.lock().unwrap() = (1.0, 0.5, false);
    m.r.skip(telescope_audio::plugin::METER_MS);
    assert_eq!(lit(&m), Some(SValue::String("clip".into())));
    *m.workers.1.lock().unwrap() = (0.0, 0.0, false);
    m.r.skip(telescope_audio::plugin::METER_MS);
    assert_eq!(lit(&m), Some(SValue::String("clip".into())), "it latches");

    let ui = &m.r.w.ui;
    assert!(m.flag("here"));
    telescope_shell::offscreen::draw(ui.window(), 1280.0, 900.0, 1.0).expect("a picture"); // what the card builds, it builds when drawn
    let meter = ElementHandle::find_by_element_type_name(ui, "LevelMeter").next().expect("the meter");
    let (at, size) = (meter.absolute_position(), meter.size());
    assert!(size.width > 0.0 && size.height > 0.0, "{size:?}");
    let position = LogicalPosition::new(at.x + size.width / 2.0, at.y + size.height / 2.0);
    ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    m.settle();
    assert_eq!(lit(&m), Some(SValue::String("".into())));
}

#[test]
fn another_streams_card_shows_its_mic_off_and_turning_it_on_moves_the_mic() {
    let m = two_cams("mic-moves");
    assert_eq!(m.r.shown().as_deref(), Some("oneplus"));
    assert_eq!(m.main().as_deref(), Some("pixel"));
    assert!(!m.flag("on") && m.flag("toggle-enabled"));
    assert!(!m.flag("here") && m.status().contains("On for Pixel"), "{}", m.status());
    assert_eq!(m.running(), ["http://pixel/v1/audio"]);

    m.toggle(true);
    assert_eq!(m.main().as_deref(), Some("oneplus"));
    assert!(m.flag("on") && m.flag("here") && m.status() == "Connecting…", "{}", m.status());
    assert_eq!(m.running(), ["http://oneplus/v1/audio"]);
    assert_eq!(m.saved("pixel"), false, "the one it left keeps it off");
    assert_eq!(m.backend.torn_down.load(Ordering::SeqCst), 0, "apps keep the same microphone throughout");

    m.focus("pixel");
    assert!(!m.flag("on") && m.status().contains("On for OnePlus"), "{}", m.status());

    m.focus("oneplus");
    m.toggle(false); // off on the one that has it: off, and it stays there
    assert!(m.main().as_deref() == Some("oneplus") && !m.enabled());
    m.focus("pixel");
    assert!(!m.flag("on") && m.status().is_empty(), "{}", m.status());
    m.toggle(true); // on again, here
    assert!(m.main().as_deref() == Some("pixel") && m.enabled());
    assert_eq!(m.running(), ["http://pixel/v1/audio"]);
}

#[test]
fn the_mic_stays_on_when_the_stream_with_it_stops() {
    let m = two_cams("mic-stays");
    m.toggle(true); // moved to oneplus; pixel keeps it off
    m.r.stop(Some("oneplus"));
    m.settle();
    assert_eq!(m.main().as_deref(), Some("pixel"));
    assert!(m.enabled() && m.flag("on"));
    assert_eq!(m.running(), ["http://pixel/v1/audio"]);
}

#[test]
fn a_card_whose_camera_is_still_starting_cant_take_the_mic() {
    let m = two_cams("mic-starting");
    m.r.stop(Some("oneplus"));
    m.settle();
    let source = m.r.source("oneplus");
    m.r.w.with_flow(|flow, host| flow.move_focus(host, &source)); // as + does, before its stream is up
    m.settle();
    assert!(!m.flag("on") && !m.flag("toggle-enabled"));
}

#[test]
fn the_mic_can_move_to_a_camera_once_it_streams_not_while_it_starts() {
    let m = two_cams("mic-to-waking");
    m.focus("pixel");
    m.toggle(true);
    m.r.link.pair("third", "Third");
    m.r.link.hold_wakes(true);
    m.r.w.with_flow(|flow, host| flow.add_stream(host, "third"));
    m.settle();
    assert!(!m.flag("toggle-enabled"), "it isn't up yet");
    m.toggle(true);
    assert_eq!((m.main().as_deref(), m.enabled(), m.running().len()), (Some("pixel"), true, 1), "the mic stays where it was");
    m.r.link.hold_wakes(false);
    m.r.until("the third stream", |r| r.workers_made() == 3);
    m.settle();
    assert!(m.flag("toggle-enabled"));
    m.toggle(true);
    assert_eq!((m.main().as_deref(), m.enabled()), (Some("third"), true));
}

#[test]
fn after_stop_and_start_the_mic_is_on_for_the_camera_it_was_on_for() {
    for shown in ["pixel", "oneplus"] {
        let m = two_in_the_grid("mic-stop-start");
        m.focus(shown);
        m.press_start_stop();
        assert!(m.running().is_empty());
        m.press_start_stop();
        m.until_streaming(["pixel", "oneplus"]);
        assert_eq!(m.running(), ["http://pixel/v1/audio"], "with {shown} on the panels");
        assert_eq!((m.r.shown().as_deref(), m.main().as_deref()), (Some(shown), Some("pixel")));
        assert_ne!(m.saved("oneplus"), true, "only one of them has it");
    }
}

#[test]
fn a_stop_in_the_middle_of_a_start_leaves_the_picked_camera_and_its_mic() {
    let m = two_in_the_grid("mic-stop-in-start");
    m.focus("pixel");
    m.press_start_stop();
    m.r.link.hold_wakes_of("oneplus", true);
    m.press_start_stop();
    m.r.until("the first one", |r| r.streaming() == ["pixel"]);
    m.settle();
    assert_eq!(m.r.shown().as_deref(), Some("oneplus"), "it starts with its own settings");
    let taken_away = m.backend.torn_down.load(Ordering::SeqCst);
    m.press_start_stop();
    m.r.link.hold_wakes_of("oneplus", false);
    m.settle();
    assert!(m.r.streaming().is_empty());
    assert_eq!(m.r.w.state.borrow().selected.as_deref(), Some("pixel"));
    m.press_start_stop();
    m.until_streaming(["pixel", "oneplus"]);
    assert_eq!(m.running(), ["http://pixel/v1/audio"]);
    assert_eq!(m.backend.torn_down.load(Ordering::SeqCst), taken_away, "apps keep the same microphone throughout");
}

#[test]
fn a_stop_in_the_middle_of_a_start_leaves_a_camera_picked_before_its_turn() {
    let m = two_in_the_grid("mic-picked-in-start");
    m.focus("pixel");
    m.press_start_stop();
    m.r.link.hold_wakes_of("pixel", true);
    m.r.w.toggle_stream();
    m.r.w.with_flow(|flow, host| assert!(flow.pick_source(host, Some("oneplus"))));
    m.settle();
    m.press_start_stop();
    m.r.link.hold_wakes_of("pixel", false);
    m.settle();
    assert!(m.r.streaming().is_empty() && m.running().is_empty());
    assert_eq!(m.r.w.state.borrow().selected.as_deref(), Some("oneplus"));
    assert_eq!((m.saved("pixel"), m.saved("oneplus")), (json!(true), json!(false)));
}

#[test]
fn turn_off_switches_the_mic_off_whichever_camera_has_it() {
    for starting in [false, true] {
        let m = two_cams("mic-turn-off");
        if starting {
            m.r.stop(Some("oneplus"));
            m.settle();
            let source = m.r.source("oneplus");
            m.r.w.with_flow(|flow, host| flow.move_focus(host, &source)); // shown before its stream is up
            m.settle();
        }
        assert_eq!((m.main().as_deref(), m.r.shown().as_deref()), (Some("pixel"), Some("oneplus")));
        assert_eq!(m.act("microphone.on", "off").as_deref(), Some("Phone mic: off"));
        m.settle();
        assert!(m.running().is_empty() && m.status().is_empty() && !m.flag("on"), "{}", m.status());
        assert_eq!((m.saved("pixel"), m.r.w.state.borrow().mic_put_off), (json!(false), true));
    }
}

#[test]
fn mic_off_leaves_a_phone_that_isnt_in_use_with_its_own_setting() {
    let on = json!({"plugin_configs": {"microphone": {"enabled": true}}});
    let config = rig::state_with(json!({"selected_device": "pixel", "devices": {"pixel": on, "oneplus": on, "tablet": on}}));
    let (mic, workers, backend) = microphone();
    let r = Rig::seeded("mic-off-own-setting", config, |_, _| vec![Box::new(mic) as Box<dyn Plugin>]);
    r.emit(Event::PhonesChanged { count: 3 });
    let m = Mic { r, workers, backend };
    m.r.start();
    m.r.add("oneplus");
    m.settle();
    assert_eq!(m.act("microphone.on", "off").as_deref(), Some("Phone mic: off"));
    m.settle();
    assert_eq!((m.saved("pixel"), m.saved("oneplus"), m.saved("tablet")), (json!(false), json!(false), json!(true)));
}

#[test]
fn a_shortcut_says_on_when_the_mic_moves_to_the_shown_camera() {
    let m = two_cams("mic-shortcut-moves");
    assert_eq!(m.act("microphone.on", "on").as_deref(), Some("Phone mic: on"));
    m.settle();
    assert_eq!(m.running(), ["http://oneplus/v1/audio"]);
}

#[test]
fn a_key_that_switches_the_mic_turns_off_one_behind_the_panels() {
    let m = two_cams("mic-shortcut-cant");
    assert_eq!((m.act("microphone.on", "toggle").as_deref(), m.running()), (Some("Phone mic: off"), vec![]));
}

#[test]
fn a_key_held_to_silence_the_mic_never_moves_it() {
    let m = two_cams("mic-key-let-go");
    m.act("microphone.on", "hold");
    m.settle();
    assert!(m.running().is_empty());
    {
        let mut state = m.r.w.state.borrow_mut();
        let i = state.index("microphone").unwrap();
        state.call(i, |p, host| p.release_action(host, "microphone.on", &json!({"mode": "hold"})));
    }
    m.settle();
    assert_eq!(m.running(), ["http://pixel/v1/audio"], "back where it was");
}

#[test]
fn muted_means_nobody_is_heard_whichever_camera_has_the_mic() {
    let m = two_cams("mic-mute-elsewhere");
    assert_eq!(m.act("microphone.mute", "on").as_deref(), Some("Mute: muted"));
    assert!(!m.heard(), "the panels show the other camera");
    m.act("microphone.on", "on"); // it moves over, on a new worker
    m.settle();
    assert!(m.running() == ["http://oneplus/v1/audio"] && !m.heard());
    m.r.stop(Some("oneplus"));
    m.settle();
    assert!(m.running() == ["http://pixel/v1/audio"] && !m.heard());
}

#[test]
fn a_mic_switched_off_during_a_start_doesnt_come_on_with_a_later_camera() {
    let m = two_in_the_grid("mic-off-in-start");
    m.focus("oneplus");
    m.press_start_stop();
    m.r.link.hold_wakes_of("pixel", true);
    m.press_start_stop();
    m.r.until("the first one", |r| r.streaming() == ["oneplus"]);
    m.settle();
    assert!(!m.enabled(), "the mic's camera is still starting");
    assert_eq!(m.act("microphone.on", "off").as_deref(), Some("Phone mic: off"));
    m.r.link.hold_wakes_of("pixel", false);
    m.until_streaming(["pixel", "oneplus"]);
    assert!(m.running().is_empty());
}

#[test]
fn a_browser_stopped_here_and_started_again_brings_no_mic_back_that_was_switched_off() {
    for off in [true, false] {
        let (m, b) = phone_and_browser("mic-browser-stopped");
        m.r.stop(Some(SOURCE_ID));
        reconnect(&m.r, &b, SOURCE_ID, "Chrome on Android");
        assert_eq!((m.r.streaming(), m.running()), (vec!["pixel".to_string()], vec!["http://pixel/v1/audio".to_string()]));
        if off {
            m.toggle(false);
        }
        m.start_next(SOURCE_ID);
        m.until_streaming(["pixel", SOURCE_ID]);
        assert_eq!(m.running(), if off { vec![] } else { vec!["http://pixel/v1/audio"] });
    }
}

#[test]
fn a_removed_camera_leaves_no_mic_on_behind() {
    for shown in ["pixel", SOURCE_ID] {
        let (m, _b) = phone_and_browser("mic-camera-removed");
        m.focus(shown);
        m.r.stop(Some(SOURCE_ID)); // Remove stops it first
        m.r.emit(Event::ForgetSourceRequested { source_id: SOURCE_ID.into() });
        m.settle();
        assert_eq!((m.r.streaming(), m.running()), (vec!["pixel".to_string()], vec!["http://pixel/v1/audio".to_string()]));
        assert_eq!(m.saved(SOURCE_ID), Value::Null, "with {shown} on the panels");
        m.toggle(false);
        assert_eq!(m.saved(SOURCE_ID), Value::Null, "with {shown} on the panels, switched off after");
    }
}

#[test]
fn off_by_hand_is_off_for_every_camera_that_had_the_mic() {
    for all_stop in [false, true] {
        let m = two_in_the_grid("mic-off-by-hand");
        m.toggle(true); // on for oneplus
        m.r.stop(Some("oneplus"));
        m.settle();
        assert_eq!(m.running(), ["http://pixel/v1/audio"], "handed on");
        m.toggle(false);
        if all_stop {
            m.press_start_stop();
            m.press_start_stop();
        } else {
            m.start_next("oneplus");
        }
        m.until_streaming(["pixel", "oneplus"]);
        assert!(m.running().is_empty() && !m.enabled(), "oneplus comes back");
        assert_eq!((m.saved("pixel"), m.saved("oneplus")), (json!(false), json!(false)));
        m.focus("oneplus");
        m.toggle(true);
        assert_eq!(m.running(), ["http://oneplus/v1/audio"], "a hand switches it on again");
    }
}

#[test]
fn a_camera_from_an_earlier_day_doesnt_bring_back_a_mic_somebody_switched_off() {
    for by_hand in [true, false] {
        let m = two_in_the_grid("mic-earlier-day");
        m.focus("pixel");
        m.toggle(false);
        if !by_hand {
            m.toggle(true); // on again and off with its camera's settings: not by hand
            m.press_start_stop();
            m.left([("pixel", false)]);
            m.r.w.state.borrow_mut().finish_switch(Some("pixel"), false);
            m.press_start_stop();
            m.until_streaming(["pixel", "oneplus"]);
        }
        m.r.link.pair("third", "Third");
        m.left([("third", true)]);
        m.start_next("third");
        m.r.until("the third stream", |r| r.streaming().contains(&"third".to_string()));
        m.settle();
        assert_eq!(m.running().len(), !by_hand as usize, "by hand: {by_hand}");
    }
}

#[test]
fn a_restart_of_another_camera_never_switches_its_mic_on() {
    let m = two_in_the_grid("mic-restart");
    m.focus("pixel");
    m.toggle(false);
    m.left([("oneplus", true)]);
    m.r.w.with_flow(|flow, host| flow.reconnect_stream(host, Some("oneplus")));
    m.until_streaming(["pixel", "oneplus"]);
    assert_eq!((m.main().as_deref(), m.running().len()), (Some("pixel"), 0));
}

#[test]
fn a_muted_mic_stays_muted_after_stop_and_start() {
    for shown in ["pixel", "oneplus"] {
        let m = two_in_the_grid("mic-muted");
        m.r.w.state.borrow_mut().ui_event("microphone", UiEvent { ui: "card".into(), callback: "mute-toggled".into(), args: vec![json!(true)] });
        m.focus(shown);
        assert!(!m.heard());
        m.press_start_stop();
        m.press_start_stop();
        m.until_streaming(["pixel", "oneplus"]);
        assert_eq!(m.running(), ["http://pixel/v1/audio"]);
        assert!(!m.heard(), "with {shown} on the panels");
    }
}

#[test]
fn a_mic_left_on_for_a_camera_goes_live_with_it_and_the_other_card_says_so() {
    for (pixel, picked, gets) in [(false, "pixel", "oneplus"), (true, "pixel", "pixel"), (true, "oneplus", "oneplus"), (true, "pixel", "pixel")] {
        let m = two_in_the_grid("mic-left-on");
        m.focus(picked);
        m.press_start_stop();
        m.left([("pixel", pixel), ("oneplus", true)]);
        m.r.w.state.borrow_mut().finish_switch(Some(picked), false); // reads what was saved
        m.press_start_stop();
        m.until_streaming(["pixel", "oneplus"]);
        assert_eq!(m.running(), [format!("http://{gets}/v1/audio")], "pixel {pixel}, {picked} picked");
        assert_eq!(m.r.shown().as_deref(), Some(picked));
        if gets != picked {
            assert!(!m.flag("on") && m.status().starts_with("On for OnePlus"), "{}", m.status());
            if let Ok(to) = std::env::var("MIC_SHOT") {
                let picture = telescope_shell::offscreen::draw(m.r.w.ui.window(), 1280.0, 900.0, 3.0).unwrap();
                image::save_buffer(to, &picture.rgba, picture.width, picture.height, image::ColorType::Rgba8).unwrap();
            }
        }
    }
}

#[test]
fn a_source_without_an_id_has_no_saved_mic() {
    let m = two_in_the_grid("mic-no-id");
    m.left([("oneplus", true)]);
    let mut cfg = m.r.w.state.borrow().file.load();
    cfg["devices"][""] = cfg["devices"]["oneplus"].clone();
    cfg["plugin_configs"]["microphone"] = json!({"enabled": true});
    assert!(m.r.w.state.borrow().file.save(&mut cfg));
    m.r.w.with_flow(|_, host| assert!(host.mic_saved_on("oneplus") && !host.mic_saved_on("")));
}

#[test]
fn a_camera_without_sound_doesnt_keep_the_mic_from_the_one_that_comes_back() {
    let m = two_in_the_grid("mic-webcam");
    m.r.stop(Some("oneplus"));
    m.r.link.pair("webcam", "Webcam");
    m.r.w.with_flow(|flow, host| flow.add_stream(host, "webcam"));
    m.until_streaming(["pixel", "webcam"]);
    assert_eq!(m.running(), ["http://pixel/v1/audio"]);
    m.r.stop(Some("pixel"));
    m.settle();
    assert_eq!((m.main().as_deref(), m.running().len(), m.enabled()), (Some("webcam"), 0, false));
    m.r.w.with_flow(|flow, host| flow.add_stream(host, "pixel"));
    m.until_streaming(["pixel", "webcam"]);
    assert_eq!(m.running(), ["http://pixel/v1/audio"]);
}
