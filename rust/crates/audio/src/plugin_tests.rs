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
    sent: Vec<Value>,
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
    fn is_up(&self, _source_id: Option<&str>) -> bool {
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
    fn phone_control(&mut self, _source_id: Option<&str>, body: &Value) {
        self.sent.push(body.clone());
    }
    fn refresh_actions(&mut self) {}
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
fn the_card_is_greyed_out_until_a_phone_is_paired() {
    let mut r = Rig::new(backend());
    assert!(!r.h.on("active"));
    r.event(Event::PhonesChanged { count: 1 });
    assert!(r.h.on("active"));
}

// The Microphone card's part
#[test]
fn a_picked_source_counts_as_a_paired_phone() {
    let mut r = Rig::new(backend());
    assert!(!r.h.on("active")); // nothing paired yet
    r.event(Event::SourceSelected { source_id: "browser".into() });
    assert!(r.h.on("active"), "the browser has a mic too");
    r.event(Event::SourceSelected { source_id: String::new() });
    assert!(!r.h.on("active"));
}

#[test]
fn once_every_plugin_is_in_the_mic_says_again_whether_its_on() {
    let mut r = Rig::new(backend());
    let mut host = telescope_core::testing::FakeHost::new();
    r.p.on_plugins_ready(&mut host);
    assert_eq!(host.events, [Event::MicChanged { enabled: false, muted: false }]);
}

#[test]
fn on_follows_the_stream() {
    let mut r = Rig::new(backend());
    r.toggle(true);
    assert_eq!(r.h.status(), "");
    r.start("phone");
    let w = r.worker();
    assert!(w.lock().unwrap().started && w.lock().unwrap().url == WIFI);
    // Signing in is the route's: the worker opens through the opener of the stream's own route, and audio.rs sends the token
    let open = r.openers.lock().unwrap().last().unwrap().clone();
    assert_eq!(open(&Default::default()).err().unwrap(), "not in tests: phone");
    r.status_from_worker("ok", "");
    assert_eq!(r.h.status(), ""); // the meter shows it's working
    r.stop();
    assert!(w.lock().unwrap().stopped);
    assert_eq!(r.p.get_config(), config(true, 0, false, false));
}

#[test]
fn audio_follows_the_stream_onto_another_route() {
    let mut r = Rig::new(backend());
    r.toggle(true);
    r.start("phone");
    r.start("phone"); // reconnected over the same route: keep listening
    assert_eq!(r.made(), 1);
    r.routes.set("phone", USB);
    r.start("phone");
    // the same worker moves over without a gap rather than a new one starting from silence
    let w = r.worker();
    assert!(r.made() == 1 && !w.lock().unwrap().stopped && w.lock().unwrap().handed_over == 1);
    assert_eq!(w.lock().unwrap().url, USB);
    r.start("phone");
    assert_eq!(w.lock().unwrap().handed_over, 1); // already there
}

#[test]
fn audio_follows_a_route_change_on_the_same_control_client() {
    let mut r = Rig::new(backend());
    r.routes.set("phone", USB);
    r.toggle(true);
    r.start("phone");
    let usb = r.worker();
    r.routes.set("phone", WIFI); // retargeted onto Wi-Fi while the stream carries on
    r.event(Event::StreamConnected { source_id: "phone".into() });
    let s = usb.lock().unwrap();
    assert!(!s.stopped && s.handed_over == 1 && s.url == WIFI);
}

#[test]
fn switching_off_mid_stream_stops_and_removes_the_virtual_mic() {
    let b = backend();
    let mut r = Rig::new(b.clone());
    r.start("phone");
    assert_eq!(r.made(), 0); // off: nothing listens
    r.toggle(true);
    let w = r.worker();
    r.toggle(false);
    assert!(w.lock().unwrap().stopped && b.torn_down.load(Ordering::SeqCst) == 1);
    assert_eq!(r.h.status(), "");
}

#[test]
fn a_missing_piece_is_shown_with_its_fix_and_nothing_starts() {
    let b = Arc::new(FakeBackend {
        problem: Some(("Needs VB-Audio Virtual Cable (free).".into(), Some(("Get VB-Cable".into(), "https://vb-audio.com/Cable/".into())))),
        ..Default::default()
    });
    let mut r = Rig::new(b);
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert_eq!(r.made(), 0);
    assert!(r.h.status().contains("VB-Audio"));
    assert!(r.h.text("fix-text") == "Get VB-Cable" && r.h.on("fix-shown"));
    r.ui("fix-clicked", vec![]);
    assert_eq!(*r.opened.lock().unwrap(), vec!["https://vb-audio.com/Cable/".to_string()]);
}

#[test]
fn a_source_with_no_mic_to_bring_over_starts_nothing_and_says_where_to_pick_it() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.start("webcam:usb-c920"); // a webcam: no audio route
    assert_eq!(r.made(), 0);
    assert!(r.h.status().contains("app that uses the camera"));
}

#[test]
fn a_webcam_picked_greys_the_switch_out_and_says_where_its_mic_is() {
    let mut r = Rig::new(backend());
    r.event(Event::SourceSelected { source_id: "webcam:usb-c920".into() });
    assert_eq!(r.h.text("mic-label"), "Camera mic");
    assert!(!r.h.on("toggle-enabled"));
    assert!(r.h.status().contains("app that uses the camera"));
    r.event(Event::SourceSelected { source_id: "browser:b1".into() });
    assert!(r.h.text("mic-label") == "Browser mic" && r.h.on("toggle-enabled"));
    r.event(Event::SourceSelected { source_id: String::new() });
    assert_eq!(r.h.text("mic-label"), "Phone mic");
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
fn phone_refusal_is_shown() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    r.status_from_worker("err", "Allow the microphone in Telescope on the phone");
    assert_eq!(r.h.status(), "Allow the microphone in Telescope on the phone.");
    assert_eq!(r.h.text("status-kind"), "status_err");
}

#[test]
fn a_mic_the_phone_silences_says_so_until_the_sound_is_back() {
    let polled = |silenced: bool| Event::PhonePolled { source_id: "phone".into(), session: 1, shown: true, state: json!({"cameras": [], "mic_silenced": silenced}) };
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    r.event(polled(true));
    assert_eq!(r.h.status(), tr(CONNECTING), "what is wrong with the connection comes first");
    r.status_from_worker("ok", "");
    assert_eq!((r.h.status(), r.h.text("status-kind")), (tr(PHONE_SILENT), "status_warn".into()));
    assert_eq!(r.h.text("status-short"), "Silenced by the phone");
    r.event(polled(false));
    assert_eq!(r.h.status(), "");
    r.event(polled(true));
    assert_eq!(r.h.status(), tr(PHONE_SILENT));
    r.toggle(false);
    assert_eq!(r.h.status(), "", "a mic that is off has no problem");
    r.toggle(true);
    r.stop();
    r.start("phone");
    r.status_from_worker("ok", "");
    assert_eq!(r.h.status(), "", "another stream starts without it");
}

#[test]
fn setup_failure_is_shown() {
    let b = Arc::new(FakeBackend { prepare_err: "Couldn't create the virtual microphone: no pulse".into(), ..Default::default() });
    let mut r = Rig::new(b);
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert!(r.made() == 0 && r.h.status().contains("no pulse"));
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
fn a_setup_or_install_that_fails_with_an_error_says_so() {
    let mut r = Rig::new(Arc::new(Crashing));
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert_eq!(r.h.status(), "Couldn't create the virtual microphone: pactl is not responding");
    r.p.action_url = INSTALL.into();
    r.ui("fix-clicked", vec![]);
    r.ui("confirm-answered", vec![json!(true)]);
    assert_eq!(r.h.status(), "Couldn't install VB-Cable: no disk");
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
fn the_card_calls_the_mic_by_the_source_picked() {
    let mut r = Rig::new(backend());
    assert!(r.h.text("mic-label") == "Phone mic" && r.h.text("toggle-tip").contains("phone"));
    r.event(Event::SourceSelected { source_id: "browser:abc".into() });
    assert!(r.h.text("mic-label") == "Browser mic" && r.h.text("toggle-tip").contains("browser"));
    assert!(!r.h.text("gain-tip").contains("phone"));
    r.event(Event::SourceSelected { source_id: String::new() });
    assert!(r.h.text("mic-label") == "Phone mic" && r.h.text("gain-tip").contains("phone"));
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
fn switching_off_queues_teardown_after_the_stop() {
    let b = backend();
    let mut r = Rig::build(b.clone(), false, "");
    r.start("phone");
    r.toggle(true);
    r.run_jobs();
    let w = r.worker();
    r.toggle(false);
    assert!(!w.lock().unwrap().stopped && b.torn_down.load(Ordering::SeqCst) == 0); // nothing ran on the UI thread
    r.run_jobs();
    assert!(w.lock().unwrap().stopped && b.torn_down.load(Ordering::SeqCst) == 1);
}

#[test]
fn mute_writes_silence_without_dropping_the_mic_and_isnt_saved() {
    let mut r = Rig::new(backend());
    assert!(!r.h.on("here")); // off: nothing to mute
    r.toggle(true);
    assert!(r.h.on("here"));
    r.ui("mute-toggled", vec![json!(true)]); // before the stream: the worker starts muted
    r.start("phone");
    let w = r.worker();
    assert!(w.lock().unwrap().muted && !w.lock().unwrap().stopped);
    assert!(r.h.text("mute-text") == "Unmute" && r.h.prop("meter")["readout"] == "Muted");
    r.ui("mute-toggled", vec![json!(false)]);
    assert!(!w.lock().unwrap().muted && r.h.text("mute-text") == "Mute");
    assert_eq!(r.p.get_config(), config(true, 0, false, false));
}

#[test]
fn meter_follows_the_worker_and_clears_when_the_stream_stops() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert!(r.h.scheduled.contains(&T_METER.to_string()));
    r.worker().lock().unwrap().level = (0.5, 0.2, false);
    r.event(Event::TimerFired { owner: NAME.into(), token: T_METER.into() });
    assert_eq!(r.h.prop("meter")["readout"], "-6 dB");
    r.stop();
    assert!(!r.h.scheduled.contains(&T_METER.to_string()) && r.h.prop("meter")["readout"] == "");
}

#[test]
fn gain_reaches_the_worker_and_is_saved_per_phone() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 6}));
    assert!(r.h.text("gain-text") == "+6 dB" && r.h.on("here"));
    r.start("phone");
    let w = r.worker();
    assert!((w.lock().unwrap().gain - 1.995).abs() < 0.001);
    r.ui("gain-moved", vec![json!(-30)]); // past the end: held at the minimum
    assert!((w.lock().unwrap().gain - 10f32.powf(-24.0 / 20.0)).abs() < 1e-6 && r.h.text("gain-text") == "-24 dB");
    assert_eq!(r.p.get_config(), config(true, -24, false, false));
    r.set_config(json!({"enabled": true, "gain_db": "junk"}));
    assert!(w.lock().unwrap().gain == 1.0 && r.h.text("gain-text") == "0 dB");
}

#[test]
fn typing_a_gain_moves_the_slider() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.ui("gain-typed", vec![json!("+9")]); // what Enter does after typing +9
    assert!(r.h.prop("gain") == 9 && r.p.get_config()["gain_db"] == 9);
    r.ui("gain-typed", vec![json!("-3 dB")]);
    assert_eq!(r.p.get_config()["gain_db"], -3);
}

#[test]
fn a_loud_gain_survives_a_start_of_telescope() {
    let mut r = Rig::new(backend());
    // At a start the card's settings come first and Setup's Max mic gain after them
    r.set_config(json!({"enabled": true, "gain_db": 24}));
    r.event(Event::MaxGainChanged { max_gain: 48 });
    assert_eq!(r.p.get_config()["gain_db"], 24);
    r.event(Event::MaxGainChanged { max_gain: 12 });
    assert_eq!(r.p.get_config()["gain_db"], 12);
}

#[test]
fn max_gain_from_advanced_sets_the_range_and_pulls_a_higher_gain_down() {
    let mut r = Rig::new(backend());
    r.h.card.clear();
    r.event(Event::MaxGainChanged { max_gain: 48 }); // Setup's config loads before the card is built
    let card = Plugin::card(&mut r.p).unwrap();
    assert_eq!(card.ui.props["gain-max"], 48);
    r.set_config(json!({"enabled": true, "gain_db": 40}));
    assert!(r.h.prop("gain-max") == 48 && r.p.get_config()["gain_db"] == 40);
    r.event(Event::MaxGainChanged { max_gain: 12 });
    assert!(r.h.prop("gain-max") == 12 && r.p.get_config()["gain_db"] == 12 && r.h.prop("gain") == 12);
}

#[test]
fn tray_mute_follows_the_card_both_ways() {
    let mut r = Rig::new(backend());
    assert!(!r.p.tray_actions()[0].visible); // mic off: nothing to mute
    r.set_config(json!({"enabled": true}));
    let tray = r.h.tray.clone().unwrap();
    assert!(tray.visible && !tray.checked);
    let mut host = telescope_core::testing::FakeHost::new();
    r.p.on_tray_action(&mut host, "microphone.mute");
    assert!(r.p.muted);
    assert!(host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"mute-text\":\"Unmute\"")));
    r.ui("mute-toggled", vec![json!(false)]);
    assert!(!r.h.tray.clone().unwrap().checked);
}

#[test]
fn limiter_switch_from_advanced_reaches_the_worker() {
    let mut r = Rig::new(backend());
    r.event(Event::LimiterChanged { on: false });
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    let w = r.worker();
    assert!(!w.lock().unwrap().limit);
    r.event(Event::LimiterChanged { on: true });
    assert!(w.lock().unwrap().limit);
    w.lock().unwrap().level = (0.89, 0.3, true);
    r.event(Event::TimerFired { owner: NAME.into(), token: T_METER.into() });
    assert!(r.p.meter.limiting() && !r.p.meter.clipping());
    *r.clock.lock().unwrap() += 10.0;
    assert!(!r.p.meter.limiting());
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
fn a_card_whose_camera_is_still_starting_cant_take_the_mic() {
    let mut r = two_cams(backend());
    r.h.not_streaming = true; // the back one is still starting
    r.event(Event::StreamsChanged { count: 2 });
    assert!(!r.h.on("on") && !r.h.on("toggle-enabled"));
}

#[test]
fn auto_level_reaches_the_worker_and_is_saved_per_phone() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    assert!(!r.h.on("auto-level") && r.h.on("here")); // off until asked for
    r.start("phone");
    let w = r.worker();
    assert!(!w.lock().unwrap().auto_level);
    r.ui("auto-toggled", vec![json!(true)]);
    assert!(w.lock().unwrap().auto_level && r.p.get_config()["auto_level"] == true);
    assert!(r.p.diagnostics()[0].1.contains("auto level"));
    r.set_config(json!({"enabled": true, "auto_level": false}));
    assert!(!w.lock().unwrap().auto_level);
}

#[test]
fn noise_reduction_reaches_the_worker_and_is_saved_per_phone() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    assert!(!r.h.on("nr") && r.h.on("here") && r.h.on("nr-enabled")); // off until asked for
    r.start("phone");
    let w = r.worker();
    assert!(!w.lock().unwrap().noise_reduction);
    r.ui("nr-toggled", vec![json!(true)]);
    assert!(w.lock().unwrap().noise_reduction && r.p.get_config()["noise_reduction"] == true);
    assert!(r.p.diagnostics()[0].1.contains("noise reduction"));
    r.set_config(json!({"enabled": true, "noise_reduction": false}));
    assert!(!w.lock().unwrap().noise_reduction);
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

#[test]
fn diagnostics_say_off_and_on() {
    let mut r = Rig::new(backend());
    assert_eq!(r.p.diagnostics(), vec![("Microphone".to_string(), "off".to_string())]);
    r.set_config(json!({"enabled": true, "gain_db": 6}));
    r.ui("mute-toggled", vec![json!(true)]);
    assert_eq!(r.p.diagnostics()[0].1, "on, not running, gain +6 dB, muted");
}

// Shortcuts

#[test]
fn the_mute_key_toggles_holds_and_says_what_it_did() {
    let mut r = Rig::new(backend());
    let mut host = telescope_core::testing::FakeHost::new();
    // With the mic off it is remembered, pressed again it still mutes, and only a live mic can be unmuted
    for mode in ["toggle", "toggle", "on"] {
        assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": mode})).as_deref(), Some("Mute: muted"));
    }
    for mode in ["off", "hold"] {
        assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": mode})), None);
        assert_eq!(r.p.why_not(&mut host, "microphone.mute", &json!({"mode": mode})).as_deref(), Some("Turn the microphone on to use this"));
    }
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert!(r.worker().lock().unwrap().muted, "it comes on muted");
    assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "off"})).as_deref(), Some("Mute: unmuted"));
    // push to talk while muted: held, it unmutes; let go, it mutes again
    r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "on"}));
    assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "hold"})).as_deref(), Some("Mute: unmuted"));
    r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "hold"})); // the key repeats
    assert!(!r.p.muted);
    r.p.release_action(&mut host, "microphone.mute", &json!({"mode": "hold"}));
    assert!(r.p.muted);
    // a release without a press does nothing
    r.p.release_action(&mut host, "microphone.mute", &json!({"mode": "hold"}));
    assert!(r.p.muted);
}

#[test]
fn a_mic_switched_off_while_it_is_handed_on_stays_off() {
    let mut r = two_cams(backend());
    r.h.streams = 1;
    r.stop();
    assert!(r.p.handing_on);
    r.p.set_switched_on(&mut telescope_core::testing::FakeHost::new(), false, &Value::Null); // before the next camera's settings are in
    r.set_config(json!({"enabled": false}));
    assert!(!r.p.enabled);
}

#[test]
fn every_way_to_switch_the_mic_off_by_hand_says_so() {
    let ways: [fn(&mut MicrophonePlugin, &mut telescope_core::testing::FakeHost); 4] = [
        |p, h| p.on_toggled(&mut Hosted(h), false),
        |p, h| p.set_switched_on(h, false, &Value::Null),
        |p, h| p.put_back(h, &json!({"enabled": false})).unwrap(),
        |p, h| drop(p.run_action(h, "microphone.on", &json!({"mode": "off"}))),
    ];
    for (i, way) in ways.into_iter().enumerate() {
        let mut r = two_cams(backend());
        let mut host = telescope_core::testing::FakeHost::new();
        assert!(r.p.enabled);
        r.p.elsewhere = None;
        way(&mut r.p, &mut host);
        assert!(!r.p.enabled && host.events.contains(&Event::MicSwitched { on: false }), "way {i}: {:?}", host.events);
    }
}

#[test]
fn letting_go_of_a_held_key_puts_the_mic_back_after_the_panels_moved() {
    let mut r = two_cams(backend());
    let mut host = telescope_core::testing::FakeHost::new();
    let hold = json!({"mode": "hold"});
    let look = |r: &mut Rig, at: &str| {
        r.h.shown = Some(at.into());
        r.event(Event::StreamsChanged { count: 2 });
    };
    look(&mut r, "front");
    r.ui("mute-toggled", vec![json!(true)]);
    r.p.run_action(&mut host, "microphone.mute", &hold);
    assert!(!r.p.muted, "held: talking");
    look(&mut r, "back");
    r.p.release_action(&mut host, "microphone.mute", &hold);
    assert!(r.p.muted, "the key is up");
    // The same for a mic held off: it comes back on for the camera it was on for
    look(&mut r, "front");
    r.p.run_action(&mut host, "microphone.on", &hold);
    assert!(!r.p.enabled);
    look(&mut r, "back");
    r.p.release_action(&mut host, "microphone.on", &hold);
    assert!(r.p.enabled && r.h.main.as_ref().is_some_and(|m| m.0 == "front"));
}

#[test]
fn the_mute_key_and_the_tray_work_while_the_panels_show_the_other_camera() {
    let mut r = two_cams(backend());
    let mut host = telescope_core::testing::FakeHost::new();
    assert_eq!(r.running_urls().len(), 1, "the first camera's mic is live");
    assert!(r.p.tray_actions()[0].visible);
    assert_eq!(r.p.run_action(&mut host, "microphone.mute", &json!({"mode": "toggle"})).as_deref(), Some("Mute: muted"));
    assert!(r.p.muted);
}

#[test]
fn the_gain_key_steps_sets_and_resets_within_the_range() {
    let mut r = Rig::new(backend());
    let mut host = telescope_core::testing::FakeHost::new();
    r.set_config(json!({"enabled": true}));
    assert_eq!(r.p.run_action(&mut host, "microphone.gain", &json!({"op": "up", "amount": 3})).as_deref(), Some("Gain: +3 dB"));
    r.p.run_action(&mut host, "microphone.gain", &json!({"op": "set", "value": 40}));
    assert_eq!(r.p.gain_db, 12);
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
fn the_card_offers_the_install_and_asks_first() {
    let calls: Shared<Vec<String>> = Default::default();
    let mut r = Rig::new(windows_mic(Ok("setup.exe".into()), "", &calls));
    r.event(Event::PhonesChanged { count: 1 });
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    assert_eq!(r.h.text("fix-text"), "Install VB-Cable");
    assert!(r.h.status().contains("VB-Audio"));
    r.ui("fix-clicked", vec![]);
    assert_eq!(r.h.prop("confirm-asked"), 1); // it asks first
    r.ui("confirm-answered", vec![json!(false)]);
    assert!(calls.lock().unwrap().is_empty()); // nothing downloads without a yes
    r.ui("fix-clicked", vec![]);
    assert_eq!(r.h.prop("confirm-asked"), 2, "asks again each time");
    r.ui("confirm-answered", vec![json!(true)]);
    assert_eq!(*calls.lock().unwrap(), vec!["download".to_string(), "run setup.exe".into()]);
    assert!(r.h.status().contains("wait a few seconds"));
    assert_eq!(r.h.text("fix-text"), "Open setup again"); // in case it was closed without installing
    r.ui("fix-clicked", vec![]);
    r.ui("confirm-answered", vec![json!(true)]);
    assert_eq!(calls.lock().unwrap().join(" / "), "download / run setup.exe / download / run setup.exe");
}

#[test]
fn quitting_while_vb_cable_downloads_doesnt_open_its_setup() {
    let calls: Shared<Vec<String>> = Default::default();
    let backend = windows_mic(Ok("setup.exe".into()), "", &calls);
    backend.closing();
    assert_eq!(backend.install(), "");
    assert_eq!(*calls.lock().unwrap(), ["download"]);
}

#[test]
fn quitting_stops_a_vb_cable_download_at_once_and_leaves_nothing_of_it() {
    /// Part of a pack, then a connection that hangs.
    struct Hangs(bool);
    impl std::io::Read for Hangs {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if std::mem::replace(&mut self.0, true) {
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
            buf[..3].copy_from_slice(b"PK\x03");
            Ok(3)
        }
    }
    let temp = crate::vb_cable::tests::scratch("quit");
    let backend = Arc::new(WindowsMic::fetching(temp.clone(), Arc::new(|_, _| Ok(Box::new(Hangs(false))))));
    let mut p = MicrophonePlugin::new(backend.clone(), None);
    p.jobs.as_ref().unwrap().run(Box::new(move || drop(backend.install())));
    let started = std::time::Instant::now();
    let half = || std::fs::read_dir(&temp).unwrap().flatten().next().and_then(|d| std::fs::metadata(d.path().join("VBCABLE_Driver_Pack.zip")).ok()).is_some_and(|f| f.len() > 0);
    while !half() {
        assert!(started.elapsed().as_secs() < 10, "the download never began");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let quit = std::time::Instant::now();
    p.shutdown(&mut telescope_core::testing::FakeHost::new());
    assert!(quit.elapsed().as_secs() < 3, "{:?}", quit.elapsed());
    assert_eq!(std::fs::read_dir(&temp).unwrap().count(), 0);
}

#[test]
fn the_download_is_gone_once_the_setup_has_started() {
    let folder = crate::vb_cable::tests::scratch("gone").join("telescope-vbcable-1");
    std::fs::create_dir(&folder).unwrap();
    let pack = folder.join("pack.zip");
    std::fs::write(&pack, "pack").unwrap();
    let backend = crate::backend::WindowsMic::new(Box::new(Vec::new), Box::new(move || Ok(pack.clone())), Box::new(|pack| if pack.exists() { String::new() } else { "no pack".into() }));
    assert_eq!(backend.install(), "");
    assert!(!folder.exists());
}

#[test]
fn a_failed_install_falls_back_to_the_link() {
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
}

#[test]
fn a_failure_after_the_mic_was_switched_off_stays_quiet() {
    let calls: Shared<Vec<String>> = Default::default();
    let mut r = Rig::new(windows_mic(Ok("setup.exe".into()), "", &calls));
    r.event(Event::PhonesChanged { count: 1 });
    r.set_config(json!({"enabled": true}));
    r.p.installing = true;
    r.toggle(false);
    r.p.on_installed(&mut r.h, "Couldn't download VB-Cable: offline");
    assert!(r.h.status().is_empty() && !r.p.installing);
}

#[test]
fn the_question_names_vb_audio_and_says_what_they_ask() {
    let mut r = Rig::new(backend());
    let card = r.p.card().unwrap();
    assert_eq!(card.ui.props["origin"], VB_CABLE_ORIGIN);
    assert_eq!(card.ui.props["donationware"], VB_CABLE_DONATIONWARE);
    assert_eq!(card.ui.props["donate-text"], "Donate or read more");
    assert!(UI.contains("@tr(\"Download and install\")"));
    r.ui("donate", vec![]);
    assert_eq!(*r.opened.lock().unwrap(), vec![VB_CABLE_URL.to_string()]);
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
    assert_eq!(short_of("something else", "dim", None), "something else");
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
    let mut muted = config(true, 0, false, false);
    muted["muted"] = json!(true);
    assert_eq!(r.p.get_config(), muted, "mute stays");
    let w = r.worker();
    assert!(w.lock().unwrap().gain == 1.0 && !w.lock().unwrap().auto_level);
    assert!(!r.p.reset_shown() && !r.h.on("reset-shown"));
}

#[test]
fn the_declared_settings_round_trip() {
    telescope_core::testing::settings_round_trip(&mut MicrophonePlugin::new(backend(), None), &mut telescope_core::testing::FakeHost::new());
}

#[test]
fn a_preset_brings_back_the_sound_settings_and_leaves_the_microphone_switch_alone() {
    let info = Rig::new(backend()).p.info();
    assert!(info.in_presets && info.device_local);
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 9, "auto_level": true, "noise_reduction": false}));
    let saved = r.p.get_config();
    r.set_config(json!({"enabled": true, "gain_db": -6, "auto_level": false, "noise_reduction": true}));
    let mut host = telescope_core::testing::FakeHost::new();
    // The preset says it was off; applying it doesn't switch the microphone
    let mut preset = saved.clone();
    preset["enabled"] = json!(false);
    r.p.apply_preset(&mut host, &preset).unwrap();
    assert_eq!(r.p.get_config(), config(true, 9, true, false));
}

#[test]
fn an_undo_switches_the_microphone_back_too() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": false, "gain_db": 3}));
    let before = r.p.get_config();
    let mut host = telescope_core::testing::FakeHost::new();
    r.p.run_action(&mut host, "microphone.on", &json!({"mode": "on"})).unwrap();
    assert_eq!(r.p.get_config()["enabled"], true);
    r.p.put_back(&mut host, &before).unwrap();
    assert_eq!(r.p.get_config(), before);
    // On another camera's stream by now, it's that one's
    r.p.run_action(&mut host, "microphone.on", &json!({"mode": "on"})).unwrap();
    r.start("phone");
    host.focused = Some("webcam:b".into());
    r.p.put_back(&mut host, &before).unwrap();
    assert_eq!(r.p.get_config()["enabled"], true);
}

#[test]
fn a_preset_without_a_sound_setting_leaves_it_as_it_is() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 4, "auto_level": true, "noise_reduction": true}));
    let mut host = telescope_core::testing::FakeHost::new();
    r.p.apply_preset(&mut host, &json!({"gain_db": -2})).unwrap();
    assert_eq!(r.p.get_config(), config(true, -2, true, true));
    r.p.apply_preset(&mut host, &json!({})).unwrap();
    assert_eq!(r.p.get_config(), config(true, -2, true, true));
}

#[test]
fn a_preset_of_another_source_leaves_the_microphone_alone() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "gain_db": 5}));
    r.start("phone");
    let mut host = telescope_core::testing::FakeHost::new();
    host.focused = Some("webcam:b".into());
    r.p.apply_preset(&mut host, &json!({"gain_db": -9})).unwrap();
    assert_eq!(r.p.get_config()["gain_db"], 5);
    host.focused = Some("phone".into());
    r.p.apply_preset(&mut host, &json!({"gain_db": -9})).unwrap();
    assert_eq!(r.p.get_config()["gain_db"], -9);
}

#[test]
fn a_phone_that_lists_its_mics_gets_the_picked_one_and_one_already_there_nothing() {
    let listed = |current: &str| json!({"cameras": [], "mic": current, "mics": [{"id": "auto", "name": "Automatic"}, {"id": "builtin:2", "name": "Front"}]});
    let mut r = Rig::new(backend());
    r.start("phone");
    r.p.phone_state(&mut r.h, &json!({"cameras": []}));
    // Its sound was turned on after the first state
    r.event(Event::PhonePolled { source_id: "phone".into(), session: 1, shown: true, state: listed("auto") });
    assert_eq!((r.h.prop("inputs"), r.h.prop("input"), r.h.sent.len()), (json!(["Automatic", "Front"]), json!(0), 0));
    assert!(telescope_core::testing::is_phone_action(NAME, &r.p.actions(), "microphone.input"));
    r.ui("input-picked", vec![json!(1)]);
    assert_eq!(r.h.sent, [json!({"action": "mic", "value": "builtin:2"})]);
    assert_eq!(r.p.get_config()["phone_mic"], "builtin:2");
    // A new stream: asked once when the phone lists it, not when it's already on it
    for (current, sent) in [("auto", 1), ("builtin:2", 0)] {
        r.stop();
        assert_eq!(r.h.prop("inputs"), json!([]));
        r.start("phone");
        r.h.sent.clear();
        r.p.phone_state(&mut r.h, &listed(current));
        r.p.phone_state(&mut r.h, &listed(current));
        assert_eq!(r.h.sent.len(), sent, "{current}");
    }
    // A pick the phone doesn't list, and a phone that lists none
    r.stop();
    r.set_config(json!({"phone_mic": "port:gone"}));
    r.start("phone");
    r.h.sent.clear();
    r.p.phone_state(&mut r.h, &listed("auto"));
    r.p.phone_state(&mut r.h, &json!({"cameras": []}));
    assert_eq!((r.h.sent.len(), r.h.prop("inputs")), (0, json!([])));
}

/// A network stream, which has sound once some arrived.
struct Stream(Arc<std::sync::atomic::AtomicBool>);

impl telescope_core::audio::SourceAudio for Stream {
    fn open(&self, source_id: &str) -> Option<Result<Box<dyn telescope_core::audio::AudioFeed>, String>> {
        self.has(source_id).then(|| Err("silent".to_string()))
    }
    fn has(&self, source_id: &str) -> bool {
        source_id == "network:1" && self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
    fn mic_of(&self, source_id: &str) -> Option<MicOf> {
        self.has(source_id).then_some(MicOf::Stream)
    }
    fn key(&self, _source_id: &str) -> String {
        "network://wifi/audio".into()
    }
}

#[test]
fn looking_at_a_webcam_and_back_leaves_no_note_that_there_is_no_mic() {
    let mut r = Rig::new(backend());
    r.h.streams = 2;
    r.set_config(json!({"enabled": true}));
    r.h.main = Some(("phone".into(), "Phone".into()));
    r.start("phone");
    r.status_from_worker("ok", "");
    let before = r.h.status();
    let mut look = |shown: &str, picked: &str| {
        r.h.shown = Some(shown.into());
        r.event(Event::StreamsChanged { count: 2 });
        r.event(Event::SourceSelected { source_id: picked.into() });
        (r.h.status(), r.h.on("here"))
    };
    assert!(!look("webcam:b", "webcam:b").1);
    assert_eq!(look("phone", ""), (before, true));
}

#[test]
fn a_network_stream_looks_like_a_webcam_until_its_first_sound() {
    let sound = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut r = Rig::new(backend());
    r.p = r.p.with_source_audio(Arc::new(Stream(sound.clone())));
    r.set_config(json!({"enabled": true}));
    r.event(Event::SourceSelected { source_id: "network:1".into() });
    r.start("network:1");
    assert_eq!((r.h.text("mic-label").as_str(), r.h.on("toggle-enabled"), r.made()), ("Camera mic", false, 0));

    sound.store(true, std::sync::atomic::Ordering::SeqCst);
    r.event(Event::SourceSoundFound { source_id: "network:2".into() });
    assert_eq!(r.made(), 0, "another stream's sound");
    r.event(Event::SourceSoundFound { source_id: "network:1".into() });
    r.run_jobs();
    assert_eq!((r.h.text("mic-label").as_str(), r.h.on("toggle-enabled"), r.made()), ("Stream sound", true, 1));
}

#[test]
fn the_microphone_starts_by_itself_once_vb_cables_setup_is_through() {
    let devices: Shared<Vec<(String, u32)>> = Default::default();
    let listed = devices.clone();
    let backend = crate::backend::WindowsMic::new(Box::new(move || listed.lock().unwrap().clone()), Box::new(|| Ok("setup.exe".into())), Box::new(|_| String::new()));
    let mut r = Rig::new(Arc::new(backend));
    r.set_config(json!({"enabled": true}));
    r.start("phone");
    r.ui("fix-clicked", vec![]);
    r.ui("confirm-answered", vec![json!(true)]);
    let look = |r: &mut Rig| r.event(Event::TimerFired { owner: NAME.into(), token: T_CABLE.into() });
    look(&mut r);
    assert_eq!(r.made(), 0, "the setup is still open");
    devices.lock().unwrap().push(("Speakers (VB-Audio Virtual Cable)".into(), 2));
    look(&mut r);
    assert_eq!(r.made(), 1);
    assert!(!r.h.on("fix-shown"), "nothing left to install");
}

#[test]
fn no_cameras_settings_bring_or_lift_a_mute() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.ui("mute-toggled", vec![json!(true)]);
    let saved = r.p.get_config();
    let mut next = MicrophonePlugin::new(backend(), None);
    let mut host = telescope_core::testing::FakeHost::new();
    next.set_config(&saved).unwrap();
    assert!(!next.muted);
    next.run_action(&mut host, "microphone.mute", &json!({"mode": "on"})).unwrap();
    next.on_plugins_ready(&mut host);
    next.set_config(&json!({"enabled": true})).unwrap();
    assert!(next.muted);
    next.run_action(&mut host, "microphone.mute", &json!({"mode": "off"})).unwrap();
    next.set_config(&saved).unwrap();
    assert!(!next.muted && next.get_config().get("muted").is_none());
}

#[test]
fn a_key_that_never_came_up_leaves_the_mic_silent() {
    let mut host = telescope_core::testing::FakeHost::new();
    let (hold, lost) = (json!({"mode": "hold"}), json!({"mode": "hold", "lost": true}));
    for (before, held, after) in [(false, true, true), (true, false, true)] {
        let mut r = Rig::new(backend());
        r.set_config(json!({"enabled": true}));
        r.ui("mute-toggled", vec![json!(before)]);
        r.p.run_action(&mut host, "microphone.mute", &hold);
        assert_eq!(r.p.muted, held);
        r.p.release_action(&mut host, "microphone.mute", &lost);
        assert_eq!(r.p.muted, after);
    }
    // Mute pressed in the window while a push to mute is held stays when that key comes up
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true}));
    r.p.run_action(&mut host, "microphone.mute", &hold);
    r.ui("mute-toggled", vec![json!(true)]);
    r.p.release_action(&mut host, "microphone.mute", &hold);
    assert!(r.p.muted);
}

#[test]
fn a_picked_phone_mic_doesnt_leave_a_reset_that_does_nothing() {
    let mut r = Rig::new(backend());
    r.set_config(json!({"enabled": true, "phone_mic": "builtin:2"}));
    assert!(!r.p.reset_shown());
    r.ui("gain-moved", vec![json!(5)]);
    assert!(r.p.reset_shown());
    r.ui("reset-clicked", vec![]);
    assert!(!r.p.reset_shown() && !r.h.on("reset-shown"));
    assert_eq!(r.p.get_config()["phone_mic"], "builtin:2");
}
