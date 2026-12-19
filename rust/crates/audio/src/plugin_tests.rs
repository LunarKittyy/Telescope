//! Tests for the Microphone plugin and the card half of the VB-Cable question.

use super::*;
use crate::backend::{Problem, WindowsMic};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

/// The window as the plugin sees it: which stream the mic is on and which one the panels show.
#[derive(Default)]
struct TestHost {
    saves: u32,
    card: serde_json::Map<String, Value>,
    tray: Option<TrayAction>,
    events: Vec<Event>,
    main: Option<(String, String)>,
    shown: Option<String>,
    not_streaming: bool,
    streams: u32,
    refuse_main: bool,
    scheduled: Vec<String>,
}

impl TestHost {
    fn prop(&self, k: &str) -> Value {
        self.card.get(k).cloned().unwrap_or(Value::Null)
    }
    fn text(&self, k: &str) -> String {
        self.prop(k).as_str().unwrap_or_default().to_string()
    }
    fn on(&self, k: &str) -> bool {
        self.prop(k).as_bool().unwrap_or(false)
    }
    fn status(&self) -> String {
        self.text("status-text")
    }
}

impl MicHost for TestHost {
    fn schedule_save(&mut self) {
        self.saves += 1;
    }
    fn set_card(&mut self, props: &Value) {
        for (k, v) in props.as_object().into_iter().flatten() {
            self.card.insert(k.clone(), v.clone());
        }
    }
    fn update_tray(&mut self, action: &TrayAction) {
        self.tray = Some(action.clone());
    }
    fn emit(&mut self, event: Event) {
        self.events.push(event);
    }
    fn main_stream(&self) -> Option<(String, String)> {
        self.main.clone()
    }
    fn focused_source_id(&self) -> Option<String> {
        self.shown.clone()
    }
    fn is_streaming_from(&self, _source_id: Option<&str>) -> bool {
        !self.not_streaming
    }
    fn stream_count(&self) -> u32 {
        self.streams
    }
    fn make_main(&mut self, source_id: &str) -> bool {
        if self.refuse_main {
            return false;
        }
        self.main = Some((source_id.to_string(), source_id.to_string()));
        true
    }
    fn schedule(&mut self, _after_ms: u64, token: &str) {
        self.scheduled.retain(|t| t != token);
        self.scheduled.push(token.into());
    }
    fn cancel_schedule(&mut self, token: &str) {
        self.scheduled.retain(|t| t != token);
    }
}

#[derive(Default, Debug)]
struct WorkerState {
    url: String,
    started: bool,
    stopped: bool,
    muted: bool,
    gain: f32,
    limit: bool,
    auto_level: bool,
    noise_reduction: bool,
    level: (f32, f32, bool),
    handed_over: u32,
}

type Shared<T> = Arc<Mutex<T>>;

struct FakeWorker(Shared<WorkerState>);

impl MicWorker for FakeWorker {
    fn start(&mut self) {
        self.0.lock().unwrap().started = true;
    }
    fn stop(&mut self) {
        self.0.lock().unwrap().stopped = true;
    }
    fn hand_over(&self, url: &str, _open: Opener) {
        let mut s = self.0.lock().unwrap();
        s.url = url.into();
        s.handed_over += 1;
    }
    fn set_gain(&self, gain: f32) {
        self.0.lock().unwrap().gain = gain;
    }
    fn set_muted(&self, on: bool) {
        self.0.lock().unwrap().muted = on;
    }
    fn set_limit(&self, on: bool) {
        self.0.lock().unwrap().limit = on;
    }
    fn set_auto_level(&self, on: bool) {
        self.0.lock().unwrap().auto_level = on;
    }
    fn set_noise_reduction(&self, on: bool) {
        self.0.lock().unwrap().noise_reduction = on;
    }
    fn take_level(&self) -> (f32, f32, bool) {
        self.0.lock().unwrap().level
    }
}

#[derive(Default)]
struct FakeBackend {
    problem: Option<Problem>,
    prepare_err: String,
    prepared: AtomicU32,
    torn_down: AtomicU32,
}

impl MicBackend for FakeBackend {
    fn pick_name(&self) -> String {
        "Telescope Microphone".into()
    }
    fn problem(&self) -> Option<Problem> {
        self.problem.clone()
    }
    fn prepare(&self) -> String {
        self.prepared.fetch_add(1, Ordering::SeqCst);
        self.prepare_err.clone()
    }
    fn open_sink(&self) -> OpenSink {
        Arc::new(|| Err("none".into()))
    }
    fn teardown(&self) {
        self.torn_down.fetch_add(1, Ordering::SeqCst);
    }
}

/// Each source's audio: phones at their route's URL, nothing for a webcam.
#[derive(Default)]
struct Routes(Mutex<HashMap<String, String>>);

impl Routes {
    fn set(&self, sid: &str, url: &str) {
        self.0.lock().unwrap().insert(sid.into(), url.into());
    }
}

impl AudioRoutes for Routes {
    fn audio(&self, source_id: &str) -> Option<(String, Opener)> {
        let url = self.0.lock().unwrap().get(source_id).cloned()?;
        let sid = source_id.to_string();
        Some((url, Arc::new(move |_| Err(format!("not in tests: {sid}")))))
    }
}

#[derive(Default)]
struct Posts(Mutex<Vec<(String, Value)>>);

impl Poster for Posts {
    fn post(&self, token: &str, data: Value) {
        self.0.lock().unwrap().push((token.into(), data));
    }
}

struct Rig {
    p: MicrophonePlugin,
    h: TestHost,
    made: Shared<Vec<Shared<WorkerState>>>,
    jobs: Shared<Vec<Job>>,
    posts: Arc<Posts>,
    routes: Arc<Routes>,
    clock: Shared<f64>,
    opened: Shared<Vec<String>>,
    /// What each worker was given to open the audio with (how it signs in to the phone).
    openers: Shared<Vec<Opener>>,
}

const WIFI: &str = "https://10.0.0.5:8080/v1/audio";

const USB: &str = "https://127.0.0.1:41000/v1/audio";

impl Rig {
    fn new(backend: Arc<dyn MicBackend>) -> Rig {
        Rig::build(backend, true, "")
    }

    /// inline: jobs run at once (run_job=lambda fn: fn()); otherwise they queue in jobs.
    fn build(backend: Arc<dyn MicBackend>, inline: bool, denoise_problem: &str) -> Rig {
        let made: Shared<Vec<Shared<WorkerState>>> = Default::default();
        let jobs: Shared<Vec<Job>> = Default::default();
        let routes = Arc::new(Routes::default());
        routes.set("phone", WIFI);
        let m = made.clone();
        let openers: Shared<Vec<Opener>> = Default::default();
        let given = openers.clone();
        let make_worker: MakeWorker = Box::new(move |url, open, _sink, _status| {
            let state = Arc::new(Mutex::new(WorkerState { url: url.into(), gain: 1.0, limit: true, ..Default::default() }));
            m.lock().unwrap().push(state.clone());
            given.lock().unwrap().push(open);
            Box::new(FakeWorker(state))
        });
        let j = jobs.clone();
        let run_job: RunJob = if inline { Box::new(|job| job()) } else { Box::new(move |job| j.lock().unwrap().push(job)) };
        let problem = denoise_problem.to_string();
        let clock = Arc::new(Mutex::new(100.0));
        let c = clock.clone();
        let opened: Shared<Vec<String>> = Default::default();
        let o = opened.clone();
        let mut p = MicrophonePlugin::new(backend.clone(), Some(routes.clone() as Arc<dyn AudioRoutes>))
            .with_parts(make_worker, run_job, Box::new(move || problem.clone()))
            .with_meter_clock(Box::new(move || *c.lock().unwrap()))
            .with_link_opener(Box::new(move |url| o.lock().unwrap().push(url.into())))
            .with_source_audio(Arc::new(Browsers));
        let posts = Arc::new(Posts::default());
        p.poster = Some(posts.clone());
        p.nr_problem = (p.denoise_problem)();
        let mut h = TestHost { shown: Some("phone".into()), ..Default::default() };
        p.render(&mut h);
        Rig { p, h, made, jobs, posts, routes, clock, opened, openers }
    }

    /// Hands the plugin what its threads posted, as the window does.
    fn deliver(&mut self) {
        loop {
            let posts: Vec<(String, Value)> = std::mem::take(&mut *self.posts.0.lock().unwrap());
            if posts.is_empty() {
                return;
            }
            for (token, data) in posts {
                self.p.handle_event(&mut self.h, &Event::Posted { owner: NAME.into(), token, data });
            }
        }
    }

    fn run_jobs(&mut self) {
        let jobs: Vec<Job> = std::mem::take(&mut *self.jobs.lock().unwrap());
        for job in jobs {
            job();
        }
        self.deliver();
    }

    fn set_config(&mut self, cfg: Value) {
        self.p.set_config(&cfg).unwrap();
        self.p.catch_up(&mut self.h);
        self.deliver();
    }

    fn toggle(&mut self, on: bool) {
        self.ui("toggled", vec![json!(on)]);
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.p.handle_ui(&mut self.h, &UiEvent { ui: "card".into(), callback: callback.into(), args });
        self.deliver();
    }

    fn event(&mut self, e: Event) {
        self.p.handle_event(&mut self.h, &e);
        self.deliver();
    }

    fn start(&mut self, sid: &str) {
        self.p.stream_started(&mut self.h, sid);
        self.deliver();
    }

    fn stop(&mut self) {
        self.p.stream_stopped(&mut self.h);
        self.deliver();
    }

    fn worker(&self) -> Shared<WorkerState> {
        self.made.lock().unwrap().last().cloned().expect("a worker")
    }

    fn made(&self) -> usize {
        self.made.lock().unwrap().len()
    }

    fn running_urls(&self) -> Vec<String> {
        self.made.lock().unwrap().iter().filter(|w| !w.lock().unwrap().stopped).map(|w| w.lock().unwrap().url.clone()).collect()
    }

    fn status_from_worker(&mut self, kind: &str, text: &str) {
        let gen = self.p.gen;
        self.p.on_worker_status(&mut self.h, gen, kind, text);
    }
}

fn backend() -> Arc<FakeBackend> {
    Arc::new(FakeBackend::default())
}

fn config(enabled: bool, gain: i64, auto: bool, nr: bool) -> Value {
    json!({"enabled": enabled, "gain_db": gain, "auto_level": auto, "noise_reduction": nr})
}

#[test]
fn a_camera_app_with_a_mic_of_its_own_is_a_phone_mic() {
    let mut r = Rig::new(backend());
    r.event(Event::SourceSelected { source_id: "browser:b1".into() });
    assert_eq!(r.h.text("mic-label"), "Browser mic");
    r.p = r.p.with_source_audio(Arc::new(CameraApp));
    r.event(Event::SourceSelected { source_id: "cameraapp:camera".into() });
    assert!(r.h.text("mic-label") == "Phone mic" && r.h.on("toggle-enabled"));
    r.event(Event::SourceSelected { source_id: "webcam:usb-c920".into() });
    assert_eq!(r.h.text("mic-label"), "Camera mic");
}

#[test]
fn card_activation_and_source_naming() {
    let mut r = Rig::new(backend());
    assert!(!r.h.on("active"), "greyed out initially");
    r.event(Event::PhonesChanged { count: 1 });
    assert!(r.h.on("active"), "active once phone paired");

    let mut r = Rig::new(backend());
    assert!(!r.h.on("active"), "nothing paired yet");
    r.event(Event::SourceSelected { source_id: "browser".into() });
    assert!(r.h.on("active"), "picked browser source activates card");
    r.event(Event::SourceSelected { source_id: String::new() });
    assert!(!r.h.on("active"), "clearing source deactivates card");

    let mut r = Rig::new(backend());
    assert!(r.h.text("mic-label") == "Phone mic" && r.h.text("toggle-tip").contains("phone"), "default phone label");
    r.event(Event::SourceSelected { source_id: "browser:abc".into() });
    assert!(r.h.text("mic-label") == "Browser mic" && r.h.text("toggle-tip").contains("browser"), "browser label");
    assert!(!r.h.text("gain-tip").contains("phone"), "browser gain tip drops phone");
    r.event(Event::SourceSelected { source_id: String::new() });
    assert!(r.h.text("mic-label") == "Phone mic" && r.h.text("gain-tip").contains("phone"), "restored phone label");
}

#[test]
fn plugins_ready_announcement_and_on_follows_stream() {
    let mut r = Rig::new(backend());
    let mut host = telescope_core::testing::FakeHost::new();
    r.p.on_plugins_ready(&mut host);
    assert_eq!(host.events, [Event::MicChanged { enabled: false, muted: false }], "on_plugins_ready emits MicChanged");

    let mut r = Rig::new(backend());
    r.toggle(true);
    assert_eq!(r.h.status(), "");
    r.start("phone");
    let w = r.worker();
    assert!(w.lock().unwrap().started && w.lock().unwrap().url == WIFI, "worker started on wifi");
    // Signing in is the route's: the worker opens through the opener of the stream's own route, and audio.rs sends the token
    let open = r.openers.lock().unwrap().last().unwrap().clone();
    assert_eq!(open(&Default::default()).err().unwrap(), "not in tests: phone", "route opener passed to worker");
    r.status_from_worker("ok", "");
    assert_eq!(r.h.status(), "", "ok status clears status text");
    r.stop();
    assert!(w.lock().unwrap().stopped, "worker stopped with stream");
    assert_eq!(r.p.get_config(), config(true, 0, false, false), "enabled stays saved after stop");
}

#[test]
fn audio_follows_route_changes_on_restart_and_stream_connected() {
    let mut r = Rig::new(backend());
    r.toggle(true);
    r.start("phone");
    r.start("phone"); // reconnected over the same route: keep listening
    assert_eq!(r.made(), 1, "same route reuses worker");
    r.routes.set("phone", USB);
    r.start("phone");
    // the same worker moves over without a gap rather than a new one starting from silence
    let w = r.worker();
    assert!(r.made() == 1 && !w.lock().unwrap().stopped && w.lock().unwrap().handed_over == 1, "handed over on route change");
    assert_eq!(w.lock().unwrap().url, USB, "url updated to usb");
    r.start("phone");
    assert_eq!(w.lock().unwrap().handed_over, 1, "no duplicate handover");

    let mut r = Rig::new(backend());
    r.routes.set("phone", USB);
    r.toggle(true);
    r.start("phone");
    let usb = r.worker();
    r.routes.set("phone", WIFI); // retargeted onto Wi-Fi while the stream carries on
    r.event(Event::StreamConnected { source_id: "phone".into() });
    let s = usb.lock().unwrap();
    assert!(!s.stopped && s.handed_over == 1 && s.url == WIFI, "retargeted via StreamConnected");
}

#[test]
fn switching_off_mid_stream_stops_and_queues_teardown() {
    let b = backend();
    let mut r = Rig::new(b.clone());
    r.start("phone");
    assert_eq!(r.made(), 0, "off listens to nothing");
    r.toggle(true);
    let w = r.worker();
    r.toggle(false);
    assert!(w.lock().unwrap().stopped && b.torn_down.load(Ordering::SeqCst) == 1, "inline stop and teardown");
    assert_eq!(r.h.status(), "");

    let b = backend();
    let mut r = Rig::build(b.clone(), false, "");
    r.start("phone");
    r.toggle(true);
    r.run_jobs();
    let w = r.worker();
    r.toggle(false);
    assert!(!w.lock().unwrap().stopped && b.torn_down.load(Ordering::SeqCst) == 0, "nothing ran on UI thread");
    r.run_jobs();
    assert!(w.lock().unwrap().stopped && b.torn_down.load(Ordering::SeqCst) == 1, "queued job stopped and tore down");
}

#[test]
fn source_without_audio_route_disables_switch_and_explains_where_to_pick_mic() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.start("webcam:usb-c920"); // a webcam: no audio route
    assert_eq!(r.made(), 0, "webcam starts no worker");
    assert!(r.h.status().contains("app that uses the camera"), "webcam start status");

    let mut r = Rig::new(backend());
    r.event(Event::SourceSelected { source_id: "webcam:usb-c920".into() });
    assert_eq!(r.h.text("mic-label"), "Camera mic", "webcam label");
    assert!(!r.h.on("toggle-enabled"), "webcam disables switch");
    assert!(r.h.status().contains("app that uses the camera"), "webcam selected status");
    r.event(Event::SourceSelected { source_id: "browser:b1".into() });
    assert!(r.h.text("mic-label") == "Browser mic" && r.h.on("toggle-enabled"), "browser re-enables switch");
    r.event(Event::SourceSelected { source_id: String::new() });
    assert_eq!(r.h.text("mic-label"), "Phone mic", "default label restored");
}

/// A backend whose setup and install fail with an error, as Python's raised exceptions did.
struct Crashing;

impl MicBackend for Crashing {
    fn pick_name(&self) -> String {
        "Telescope Microphone".into()
    }
    fn problem(&self) -> Option<Problem> {
        None
    }
    fn prepare(&self) -> String {
        panic!("pactl is not responding")
    }
    fn open_sink(&self) -> OpenSink {
        Arc::new(|| Err("none".into()))
    }
    fn teardown(&self) {}
    fn install(&self) -> String {
        panic!("no disk")
    }
}

#[test]
fn phone_refusal_setup_failure_and_backend_panics_are_shown() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    r.status_from_worker("err", "Allow the microphone in Telescope on the phone");
    assert_eq!(r.h.status(), "Allow the microphone in Telescope on the phone.", "phone refusal text");
    assert_eq!(r.h.text("status-kind"), "status_err", "phone refusal kind");

    let b = Arc::new(FakeBackend { prepare_err: "Couldn't create the virtual microphone: no pulse".into(), ..Default::default() });
    let mut r = Rig::new(b);
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert!(r.made() == 0 && r.h.status().contains("no pulse"), "prepare failure");

    let mut r = Rig::new(Arc::new(Crashing));
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert_eq!(r.h.status(), "Couldn't create the virtual microphone: pactl is not responding", "prepare panic");
    r.p.action_url = INSTALL.into();
    r.ui("fix-clicked", vec![]);
    r.ui("confirm-answered", vec![json!(true)]);
    assert_eq!(r.h.status(), "Couldn't install VB-Cable: no disk", "install panic");
}

#[test]
fn shutdown_stops_and_tears_down() {
    let b = backend();
    let mut r = Rig::new(b.clone());
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    r.p.shutdown(&mut telescope_core::testing::FakeHost::new());
    assert!(r.worker().lock().unwrap().stopped && b.torn_down.load(Ordering::SeqCst) == 1);
}

#[test]
fn setup_runs_off_the_ui_thread_and_a_late_result_is_ignored() {
    let b = backend();
    let mut r = Rig::build(b.clone(), false, "");
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert!(b.prepared.load(Ordering::SeqCst) == 0 && r.h.status() == "Setting up…"); // queued, not run here
    r.stop(); // the stream ends before setup finishes
    r.run_jobs(); // setup finishes late
    assert!(r.made() == 0 && b.prepared.load(Ordering::SeqCst) == 1);
    r.start("phone");
    r.run_jobs();
    assert!(r.worker().lock().unwrap().started);
}

#[test]
fn mute_tray_sync_and_diagnostics() {
    let mut r = Rig::new(backend());
    assert_eq!(r.p.diagnostics(), vec![("Microphone".to_string(), "off".to_string())], "diagnostics when off");
    assert!(!r.h.on("here"), "off: nothing to mute");
    assert!(!r.p.tray_actions()[0].visible, "tray hidden when off");
    r.toggle(true);
    assert!(r.h.on("here"), "here when on");
    r.ui("mute-toggled", vec![json!(true)]); // before the stream: the worker starts muted
    r.start("phone");
    let w = r.worker();
    assert!(w.lock().unwrap().muted && !w.lock().unwrap().stopped, "worker starts muted");
    assert!(r.h.text("mute-text") == "Unmute" && r.h.prop("meter")["readout"] == "Muted", "muted card props");
    r.ui("mute-toggled", vec![json!(false)]);
    assert!(!w.lock().unwrap().muted && r.h.text("mute-text") == "Mute", "unmuted card props");
    assert_eq!(r.p.get_config(), config(true, 0, false, false), "mute is not saved");

    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 6}));
    let tray = r.h.tray.clone().unwrap();
    assert!(tray.visible && !tray.checked, "tray visible when enabled");
    let mut host = telescope_core::testing::FakeHost::new();
    r.p.on_tray_action(&mut host, "microphone.mute");
    assert!(r.p.muted, "tray action mutes");
    assert!(host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"mute-text\":\"Unmute\"")), "tray updates card");
    assert_eq!(r.p.diagnostics()[0].1, "on, not running, gain +6 dB, muted", "diagnostics when on and muted");
    r.ui("mute-toggled", vec![json!(false)]);
    assert!(!r.h.tray.clone().unwrap().checked, "card unmute updates tray");
}

#[test]
fn meter_and_limiter_follow_worker_and_clear_on_stop() {
    let mut r = Rig::new(backend());
    r.event(Event::LimiterChanged { on: false });
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    let w = r.worker();
    assert!(!w.lock().unwrap().limit, "limiter off before stream");
    assert!(r.h.scheduled.contains(&T_METER.to_string()), "meter timer scheduled");
    w.lock().unwrap().level = (0.5, 0.2, false);
    r.event(Event::TimerFired { owner: NAME.into(), token: T_METER.into() });
    assert_eq!(r.h.prop("meter")["readout"], "-6 dB", "meter readout updated");

    r.event(Event::LimiterChanged { on: true });
    assert!(w.lock().unwrap().limit, "limiter switched on");
    w.lock().unwrap().level = (0.89, 0.3, true);
    r.event(Event::TimerFired { owner: NAME.into(), token: T_METER.into() });
    assert!(r.p.meter.limiting() && !r.p.meter.clipping(), "limiting indicator set");
    *r.clock.lock().unwrap() += 10.0;
    assert!(!r.p.meter.limiting(), "limiting indicator expires");

    r.stop();
    assert!(!r.h.scheduled.contains(&T_METER.to_string()) && r.h.prop("meter")["readout"] == "", "meter clears on stop");
}

#[test]
fn gain_slider_typing_and_max_gain_range() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 6}));
    assert!(r.h.text("gain-text") == "+6 dB" && r.h.on("here"), "saved gain shown");
    r.start("phone");
    let w = r.worker();
    assert!((w.lock().unwrap().gain - 1.995).abs() < 0.001, "gain sent to worker");
    r.ui("gain-moved", vec![json!(-30)]); // past the end: held at the minimum
    assert!((w.lock().unwrap().gain - 10f32.powf(-24.0 / 20.0)).abs() < 1e-6 && r.h.text("gain-text") == "-24 dB", "clamped at min");
    assert_eq!(r.p.get_config(), config(true, -24, false, false), "clamped gain saved");
    r.set_config(json!({"enabled": true, "gain_db": "junk"}));
    assert!(w.lock().unwrap().gain == 1.0 && r.h.text("gain-text") == "0 dB", "junk gain resets to 0");

    r.ui("gain-typed", vec![json!("+9")]); // what Enter does after typing +9
    assert!(r.h.prop("gain") == 9 && r.p.get_config()["gain_db"] == 9, "typed +9");
    r.ui("gain-typed", vec![json!("-3 dB")]);
    assert_eq!(r.p.get_config()["gain_db"], -3, "typed -3 dB");

    let mut r = Rig::new(backend());
    r.h.card.clear();
    r.event(Event::MaxGainChanged { max_gain: 48 }); // Setup's config loads before the card is built
    let card = Plugin::card(&mut r.p).unwrap();
    assert_eq!(card.ui.props["gain-max"], 48, "card built with max gain 48");
    r.set_config(json!({"enabled": true, "gain_db": 40}));
    assert!(r.h.prop("gain-max") == 48 && r.p.get_config()["gain_db"] == 40, "high gain allowed up to 48");
    r.event(Event::MaxGainChanged { max_gain: 12 });
    assert!(r.h.prop("gain-max") == 12 && r.p.get_config()["gain_db"] == 12 && r.h.prop("gain") == 12, "lower max pulls gain down");
}

// Several streams: one mic, on the stream whose card has it on

/// Two phones streaming, the mic on for the front one, and the panels moved to the back one.
fn two_cams(b: Arc<FakeBackend>) -> Rig {
    let mut r = Rig::new(b);
    r.routes.set("front", "https://10.0.0.5/v1/audio");
    r.routes.set("back", "https://10.0.0.6/v1/audio");
    r.h.streams = 2;
    r.h.shown = Some("front".into());
    r.event(Event::PhonesChanged { count: 2 });
    r.toggle(true); // on for the first
    r.h.main = Some(("front".into(), "Front".into()));
    r.start("front");
    r.h.shown = Some("back".into()); // the panels move to the back camera
    r.event(Event::StreamsChanged { count: 2 });
    r
}

#[test]
fn another_streams_card_shows_its_mic_off_and_turning_it_on_moves_the_mic() {
    let b = backend();
    let mut r = two_cams(b.clone());
    assert!(!r.h.on("on") && r.h.on("toggle-enabled"));
    assert!(!r.h.on("here") && r.h.status().contains("On for Front"));
    assert_eq!(r.running_urls(), vec!["https://10.0.0.5/v1/audio".to_string()]);

    r.toggle(true); // the mic moves to the back camera
    assert_eq!(r.h.main, Some(("back".into(), "back".into())));
    assert!(r.running_urls().is_empty());
    r.stop(); // the window moves the hooks: focus lost on the front one, gained on the back one
    r.start("back");
    assert!(r.h.on("on") && r.h.on("here") && r.h.status() == "Connecting…");
    assert_eq!(r.running_urls(), vec!["https://10.0.0.6/v1/audio".to_string()]);
    assert_eq!(b.torn_down.load(Ordering::SeqCst), 0); // apps keep the same microphone throughout

    r.h.shown = Some("front".into());
    r.event(Event::StreamsChanged { count: 2 });
    assert!(!r.h.on("on") && r.h.status().contains("On for back"));

    r.h.shown = Some("back".into());
    r.event(Event::StreamsChanged { count: 2 });
    r.toggle(false); // off on the one that has it: off, and it stays there
    assert!(r.h.main.as_ref().unwrap().0 == "back" && !r.p.enabled);
    r.h.shown = Some("front".into());
    r.event(Event::StreamsChanged { count: 2 });
    assert!(!r.h.on("on") && r.h.status().is_empty());
    r.toggle(true); // on again, here
    r.stop();
    r.start("front");
    assert!(r.h.main.as_ref().unwrap().0 == "front" && r.p.enabled);

    let mut r = two_cams(backend());
    r.h.not_streaming = true; // the back one is still starting
    r.event(Event::StreamsChanged { count: 2 });
    assert!(!r.h.on("on") && !r.h.on("toggle-enabled"), "still-starting camera cannot take mic");
}

#[test]
fn the_mic_stays_on_when_the_stream_with_it_stops() {
    let mut r = two_cams(backend());
    r.h.streams = 1; // the front one stops; the back one carries on
    r.stop();
    assert!(r.p.handing_on);
    r.set_config(json!({"enabled": false})); // the next stream's settings come in, saved with it off
    assert!(r.p.enabled);
    r.h.main = Some(("back".into(), "Back".into()));
    r.start("back");
    assert_eq!(r.running_urls(), vec!["https://10.0.0.6/v1/audio".to_string()]);
}

#[test]
fn auto_level_and_noise_reduction_reach_worker_and_save_per_phone() {
    let cases: &[(&str, &str, &str, &str, fn(&WorkerState) -> bool)] = &[
        ("auto-level", "auto-toggled", "auto_level", "auto level", |w| w.auto_level),
        ("nr", "nr-toggled", "noise_reduction", "noise reduction", |w| w.noise_reduction),
    ];
    for &(prop, cb, cfg_key, diag, read) in cases {
        let mut r = Rig::new(backend());
        r.set_config(json!({"enabled": true}));
        assert!(!r.h.on(prop) && r.h.on("here"), "{cfg_key} off by default");
        if prop == "nr" {
            assert!(r.h.on("nr-enabled"), "nr enabled when library present");
        }
        r.start("phone");
        let w = r.worker();
        assert!(!read(&w.lock().unwrap()), "{cfg_key} initially false on worker");
        r.ui(cb, vec![json!(true)]);
        assert!(read(&w.lock().unwrap()) && r.p.get_config()[cfg_key] == true, "{cfg_key} saved and applied");
        assert!(r.p.diagnostics()[0].1.contains(diag), "{cfg_key} in diagnostics");
        r.set_config(json!({"enabled": true, cfg_key: false}));
        assert!(!read(&w.lock().unwrap()), "{cfg_key} turned off via config");
    }
}

#[test]
fn without_rnnoise_the_switch_is_greyed_out_with_the_reason_and_the_audio_runs_as_before() {
    let mut r = Rig::build(backend(), true, "RNNoise is missing from this copy of Telescope. Reinstall Telescope to get it back.");
    r.set_config(json!({"enabled": true, "noise_reduction": true}));
    assert!(!r.h.on("nr-enabled") && !r.h.on("nr"));
    assert_eq!(r.h.text("nr-note"), "RNNoise is missing from this copy of Telescope. Reinstall Telescope to get it back.");
    r.start("phone");
    let w = r.worker();
    assert!(w.lock().unwrap().started && !w.lock().unwrap().noise_reduction);
    assert_eq!(r.p.get_config()["noise_reduction"], true); // still on for when it can be loaded again
    assert!(r.p.diagnostics()[0].1.contains("noise reduction unavailable"));
}

// Shortcuts

#[test]
fn mute_and_gain_shortcut_actions() {
    let mut r = Rig::new(backend());
    let mut host = telescope_core::testing::FakeHost::new();
    assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "toggle"})), None, "off: nothing to mute");
    r.set_config(json!({"enabled": true}));
    assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "toggle"})).as_deref(), Some("Mute: muted"));
    assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "off"})).as_deref(), Some("Mute: unmuted"));
    // push to talk while muted: held, it unmutes; let go, it mutes again
    r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "on"}));
    assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "hold"})).as_deref(), Some("Mute: unmuted"));
    r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "hold"})); // the key repeats
    assert!(!r.p.muted, "key repeat keeps unmuted");
    r.p.release_action(&mut host, "microphone.mute", &json!({"mode": "hold"}));
    assert!(r.p.muted, "release re-mutes");
    // a release without a press does nothing
    r.p.release_action(&mut host, "microphone.mute", &json!({"mode": "hold"}));
    assert!(r.p.muted, "extra release no-op");

    assert_eq!(r.p.run_action(&mut host, "microphone.gain", &json!({"op": "up", "amount": 3})).as_deref(), Some("Gain: +3 dB"));
    r.p.run_action(&mut host, "microphone.gain", &json!({"op": "set", "value": 40}));
    assert_eq!(r.p.gain_db, 12, "gain clamped to max");
    assert_eq!(r.p.run_action(&mut host, "microphone.gain", &json!({"op": "reset"})).as_deref(), Some("Gain: 0 dB"));
    let actions = r.p.actions();
    assert_eq!(actions.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["microphone.mute", "microphone.on", "microphone.gain"]);
    assert_eq!(actions[0].keywords, "push to talk silence");
}

// VB-Cable from the card

fn windows_mic(downloaded: Result<std::path::PathBuf, String>, opened: &'static str, calls: &Shared<Vec<String>>) -> Arc<WindowsMic> {
    let (c1, c2) = (calls.clone(), calls.clone());
    Arc::new(WindowsMic::new(
        Box::new(|| vec![("Speakers (Realtek)".to_string(), 2)]),
        Box::new(move || {
            c1.lock().unwrap().push("download".into());
            downloaded.clone()
        }),
        Box::new(move |setup| {
            c2.lock().unwrap().push(format!("run {}", setup.display()));
            opened.to_string()
        }),
    ))
}

#[test]
fn missing_piece_fix_link_and_vb_cable_install_confirmation() {
    let b = Arc::new(FakeBackend {
        problem: Some(("Needs VB-Audio Virtual Cable (free).".into(), Some(("Get VB-Cable".into(), "https://vb-audio.com/Cable/".into())))),
        ..Default::default()
    });
    let mut r = Rig::new(b);
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert_eq!(r.made(), 0, "missing piece prevents start");
    assert!(r.h.status().contains("VB-Audio"));
    assert!(r.h.text("fix-text") == "Get VB-Cable" && r.h.on("fix-shown"));
    r.ui("fix-clicked", vec![]);
    assert_eq!(*r.opened.lock().unwrap(), vec!["https://vb-audio.com/Cable/".to_string()], "fix link opened");

    let calls: Shared<Vec<String>> = Default::default();
    let mut r = Rig::new(windows_mic(Ok("setup.exe".into()), "", &calls));
    r.event(Event::PhonesChanged { count: 1 });
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert_eq!(r.h.text("fix-text"), "Install VB-Cable");
    assert!(r.h.status().contains("VB-Audio"));
    r.ui("fix-clicked", vec![]);
    assert_eq!(r.h.prop("confirm-asked"), 1, "asks before downloading");
    r.ui("confirm-answered", vec![json!(false)]);
    assert!(calls.lock().unwrap().is_empty(), "declining does not download");
    r.ui("fix-clicked", vec![]);
    assert_eq!(r.h.prop("confirm-asked"), 2, "asks again each time");
    r.ui("confirm-answered", vec![json!(true)]);
    assert_eq!(*calls.lock().unwrap(), vec!["download".to_string(), "run setup.exe".into()]);
    assert!(r.h.status().contains("Restart the computer"));
    assert_eq!(r.h.text("fix-text"), "Open setup again");
    r.ui("fix-clicked", vec![]);
    r.ui("confirm-answered", vec![json!(true)]);
    assert_eq!(calls.lock().unwrap().join(" / "), "download / run setup.exe / download / run setup.exe");
    r.ui("donate", vec![]);
    assert_eq!(*r.opened.lock().unwrap(), vec![VB_CABLE_URL.to_string()], "donate link opens vb-audio");
}

#[test]
fn failed_install_falls_back_to_link_and_stays_quiet_when_switched_off() {
    let calls: Shared<Vec<String>> = Default::default();
    let backend = windows_mic(Err("Couldn't download VB-Cable: offline".into()), "", &calls);
    let mut r = Rig::new(backend.clone());
    r.event(Event::PhonesChanged { count: 1 });
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    r.ui("fix-clicked", vec![]);
    r.ui("confirm-answered", vec![json!(true)]);
    assert_eq!(r.h.status(), "Couldn't download VB-Cable: offline");
    assert!(r.h.text("fix-text") == "Get VB-Cable" && r.p.action_url == VB_CABLE_URL);
    assert!(!backend.setup_opened.load(std::sync::atomic::Ordering::SeqCst));

    let calls: Shared<Vec<String>> = Default::default();
    let mut r = Rig::new(windows_mic(Ok("setup.exe".into()), "", &calls));
    r.event(Event::PhonesChanged { count: 1 });
    r.set_config(json!({"enabled": true}));
    r.p.installing = true;
    r.toggle(false);
    r.p.on_installed(&mut r.h, "Couldn't download VB-Cable: offline");
    assert!(r.h.status().is_empty() && !r.p.installing, "failure after switching off stays quiet");
}

/// A browser's mic as Browser camera offers it.
struct Browsers;

impl telescope_core::audio::SourceAudio for Browsers {
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn telescope_core::audio::AudioFeed>, String>> {
        self.has(source_id).then(|| Err("The browser didn't allow the microphone.".to_string()))
    }
    fn has(&self, source_id: &str) -> bool {
        source_id.starts_with("browser:")
    }
    fn mic_of(&self, source_id: &str) -> Option<MicOf> {
        source_id.starts_with("browser").then_some(MicOf::Browser)
    }
    fn key(&self, _source_id: &str) -> String {
        "browser:/audio".into()
    }
}

/// A camera app's source that brings the phone's mic along.
struct CameraApp;

impl telescope_core::audio::SourceAudio for CameraApp {
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn telescope_core::audio::AudioFeed>, String>> {
        self.has(source_id).then(|| Err("The phone's mic is off.".to_string()))
    }
    fn has(&self, source_id: &str) -> bool {
        source_id == "cameraapp:camera"
    }
    fn key(&self, _source_id: &str) -> String {
        "cameraapp:/audio".into()
    }
}

#[test]
fn a_source_with_a_mic_of_its_own_comes_before_the_phones_routes() {
    let phones = Arc::new(Routes(Mutex::default()));
    phones.set("phone-1", "https://10.0.0.5/v1/audio");
    let routes = WithSources { sources: Arc::new(Browsers), rest: Some(phones) };
    let (key, open) = routes.audio("browser:b1").unwrap();
    assert_eq!(key, "browser:/audio"); // what the jitter buffer takes for a browser
    assert_eq!(open(&Default::default()).err().as_deref(), Some("The browser didn't allow the microphone."));
    assert_eq!(routes.audio("phone-1").unwrap().0, "https://10.0.0.5/v1/audio");
    assert!(routes.audio("nobody").is_none());
}

#[test]
fn the_compact_label_follows_the_status_in_any_language() {
    telescope_core::i18n::set_translator(|key| match key {
        "Downloading VB-Cable from vb-audio.com…" => Some("VB-Cable wird von vb-audio.com heruntergeladen…".to_string()),
        "Downloading…" => Some("Wird geladen…".to_string()),
        "Connecting…" => Some("Verbindung wird hergestellt, einen Moment bitte…".to_string()),
        _ => None,
    });
    assert_eq!(short_of(&tr(DOWNLOADING), "dim", None), "Wird geladen…");
    assert_eq!(short_of(&tr(CONNECTING), "dim", None), tr(CONNECTING));
    assert_eq!(short_of("something else", "dim", None), tr("On elsewhere"));
}

#[test]
fn reset_puts_the_sound_settings_back_and_keeps_the_switch_and_mute() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 6, "auto_level": true}));
    r.start("phone");
    r.ui("mute-toggled", vec![json!(true)]);
    r.ui("gain-moved", vec![json!(5)]);
    assert!(r.p.reset_shown() && r.h.on("reset-shown"));
    r.ui("reset-clicked", vec![]);
    assert_eq!(r.p.get_config(), config(true, 0, false, false));
    assert!(r.p.muted, "mute stays");
    let w = r.worker();
    assert!(w.lock().unwrap().gain == 1.0 && !w.lock().unwrap().auto_level);
    assert!(!r.p.reset_shown() && !r.h.on("reset-shown"));
}

#[test]
fn the_declared_settings_round_trip() {
    telescope_core::testing::settings_round_trip(&mut MicrophonePlugin::new(backend(), None), &mut telescope_core::testing::FakeHost::new());
}

#[test]
fn presets_apply_sound_settings_for_matching_source_only_without_toggling_switch() {
    let info = Rig::new(backend()).p.info();
    assert!(info.in_presets && info.device_local, "preset flags");
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 9, "auto_level": true, "noise_reduction": false}));
    let saved = r.p.get_config();
    r.set_config(json!({"enabled": true, "gain_db": -6, "auto_level": false, "noise_reduction": true}));
    let mut host = telescope_core::testing::FakeHost::new();
    // The preset says it was off; applying it doesn't switch the microphone
    let mut preset = saved.clone();
    preset["enabled"] = json!(false);
    r.p.apply_preset(&mut host, &preset).unwrap();
    assert_eq!(r.p.get_config(), config(true, 9, true, false), "restores sound settings without turning off");

    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 4, "auto_level": true, "noise_reduction": true}));
    let mut host = telescope_core::testing::FakeHost::new();
    r.p.apply_preset(&mut host, &json!({"gain_db": -2})).unwrap();
    assert_eq!(r.p.get_config(), config(true, -2, true, true), "partial preset preserves omitted settings");
    r.p.apply_preset(&mut host, &json!({})).unwrap();
    assert_eq!(r.p.get_config(), config(true, -2, true, true), "empty preset leaves settings unchanged");

    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 5}));
    r.start("phone");
    let mut host = telescope_core::testing::FakeHost::new();
    host.focused = Some("webcam:b".into());
    r.p.apply_preset(&mut host, &json!({"gain_db": -9})).unwrap();
    assert_eq!(r.p.get_config()["gain_db"], 5, "another source leaves mic alone");
    host.focused = Some("phone".into());
    r.p.apply_preset(&mut host, &json!({"gain_db": -9})).unwrap();
    assert_eq!(r.p.get_config()["gain_db"], -9, "matching source applies preset");
}
