use super::*;
use std::sync::Mutex;
use telescope_core::host::HostCamera;
use telescope_core::testing::FakeHost;

#[derive(Default)]
struct FakeAutostart {
    on: Mutex<bool>,
    calls: Mutex<Vec<String>>,
    /// What turning it on or off answers with instead of working.
    refuse: Mutex<Option<String>>,
}

impl Autostart for FakeAutostart {
    fn enabled(&self) -> bool {
        *self.on.lock().unwrap()
    }
    fn set_enabled(&self, on: bool, minimized: bool) -> Result<(), String> {
        self.calls.lock().unwrap().push(format!("{} {minimized}", if on { "on" } else { "off" }));
        match self.refuse.lock().unwrap().clone() {
            Some(why) => Err(why),
            None => {
                *self.on.lock().unwrap() = on;
                Ok(())
            }
        }
    }
}

struct Rig {
    plugin: StartupPlugin,
    host: FakeHost,
    autostart: Arc<FakeAutostart>,
}

impl Rig {
    fn new() -> Rig {
        let autostart = Arc::new(FakeAutostart::default());
        // The phone mic is off unless a test says so: the idle stop then stops, as it always did
        Rig { plugin: StartupPlugin::new(autostart.clone()), host: FakeHost::new(), autostart }
    }

    /// Where the Python tests had a plugin watching for apps: start when one opens the camera, stop when none has for a while.
    fn watching() -> Rig {
        let mut r = Rig::new();
        r.plugin.set_start_on(&mut r.host, "watched");
        r.plugin.set_stop_idle(&mut r.host, "own");
        r.ready("p1", true);
        r
    }

    fn event(&mut self, e: Event) {
        self.plugin.on_event(&mut self.host, &e);
    }

    fn ready(&mut self, phone: &str, ready: bool) {
        self.event(Event::PhoneReady { phone_id: phone.into(), ready });
    }

    fn watched(&mut self, watched: bool) {
        self.event(Event::CameraWatched { watched });
    }

    fn start_on(&mut self, mode: &str) {
        self.plugin.set_start_on(&mut self.host, mode);
    }

    fn stop_idle(&mut self, mode: &str) {
        self.plugin.set_stop_idle(&mut self.host, mode);
    }

    /// The stream the host was asked for is up.
    fn stream_runs(&mut self) {
        self.host.starting = false;
        self.host.streaming = true;
        self.event(Event::StreamStarted { url: "url".into() });
    }

    fn stream_ends(&mut self) {
        self.host.streaming = false;
        self.event(Event::StreamStopped);
    }

    fn start_fails(&mut self) {
        self.host.starting = false;
        self.event(Event::StreamStartFailed);
    }

    /// The saved settings loaded, and the host told, as at startup.
    fn configure(&mut self, cfg: Value) {
        self.plugin.set_config(&cfg).unwrap();
        self.plugin.on_plugins_ready(&mut self.host);
    }

    fn starts(&self) -> Vec<bool> {
        self.host.calls.iter().filter_map(|c| c.strip_prefix("start_stream ")).map(|v| v == "true").collect()
    }

    fn stops(&self) -> usize {
        self.host.calls.iter().filter(|c| c.starts_with("stop_stream")).count()
    }

    fn camera_calls(&self) -> Vec<&str> {
        self.host.calls.iter().filter_map(|c| c.strip_prefix("set_camera_on ")).collect()
    }

    fn keep(&self) -> Option<bool> {
        self.host.calls.iter().rev().find_map(|c| c.strip_prefix("set_keep_in_tray ")).map(|v| v == "true")
    }

    fn wanted(&self) -> Vec<(bool, bool)> {
        self.host.events.iter().filter_map(|e| match e { Event::PhoneWanted { wanted, held } => Some((*wanted, *held)), _ => None }).collect()
    }

    fn counting(&self) -> bool {
        self.host.is_scheduled(IDLE_STOP)
    }

    /// The wait runs out.
    fn fire(&mut self) {
        assert!(self.counting(), "no wait is counting");
        self.host.scheduled.retain(|(_, t)| t != IDLE_STOP);
        self.event(Event::TimerFired { owner: NAME.into(), token: IDLE_STOP.into() });
    }

    fn wait_ms(&self) -> u64 {
        self.host.scheduled.iter().find(|(_, t)| t == IDLE_STOP).map(|(ms, _)| *ms).unwrap()
    }

    fn ui(&mut self, ui: &str, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: ui.into(), callback: callback.into(), args });
    }

    /// The newest value the section was given for a property.
    fn shown(&self, ui: &str, prop: &str) -> Value {
        let head = format!("set_ui_props {ui} ");
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix(&head)).filter_map(|p| serde_json::from_str::<Value>(p).ok())
            .find_map(|p| p.get(prop).cloned()).unwrap_or(Value::Null)
    }
}

// ── Starting when the phone is ready ──────────────────────────────────

#[test]
fn phone_ready_off_by_default_and_blocks_while_starting_or_streaming() {
    let mut r = Rig::new();
    r.ready("p1", true);
    assert!(r.starts().is_empty(), "off by default");

    let mut r = Rig::new();
    r.start_on("ready");
    r.host.starting = true;
    r.ready("p1", true);
    assert!(r.starts().is_empty() && !r.plugin.starting_own, "waking phone not claimed");

    let mut r = Rig::new();
    r.start_on("ready");
    r.host.streaming = true;
    r.ready("p1", true);
    assert!(r.starts().is_empty(), "already streaming");
}

#[test]
fn phone_ready_arrival_stop_stickiness_and_phone_switch() {
    // Starts once per arrival, does not retry failed start until phone leaves & returns
    let mut r = Rig::new();
    r.start_on("ready");
    assert_eq!(r.keep(), Some(true));
    r.ready("p1", true);
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);
    r.start_fails();
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);
    r.ready("p1", false);
    r.ready("p1", true);
    assert_eq!(r.starts(), [false, false]);

    // Switching to another phone counts as a new arrival
    r.start_fails();
    r.ready("p2", true);
    assert_eq!(r.starts(), [false, false, false]);

    // Manual stop sticks until phone leaves and returns
    let mut r = Rig::new();
    r.start_on("ready");
    r.event(Event::StreamStopped);
    r.ready("p1", true);
    assert!(r.starts().is_empty());
    r.ready("p1", false);
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);
}

#[test]
fn legacy_checkboxes_config_round_trip_and_stop_idle_defaults() {
    // Legacy checkbox migration
    for (old, start_on, stop_idle) in [
        (json!({}), "off", "own"),
        (json!({"auto_stream": true}), "ready", "off"),
        (json!({"watch_stream": true}), "watched", "own"),
        (json!({"auto_stream": true, "watch_stream": true}), "watched", "own"),
        (json!({"auto_stream": "yes", "watch_stream": 1}), "off", "own"),
    ] {
        let mut r = Rig::new();
        r.configure(old.clone());
        assert_eq!((r.plugin.start_on, r.plugin.stop_idle, r.plugin.stop_delay_s, r.plugin.notify_stop), (start_on, stop_idle, 15, true), "{old}");
        assert_eq!(r.keep(), Some(start_on != "off"), "{old}");
    }

    // Config round-trip, bad value fallback, clamping
    let mut r = Rig::new();
    assert_eq!((r.plugin.stop_idle, r.plugin.get_config()["stop_idle"].clone()), ("own", json!("own")));
    let cfg = json!({"start_on": "watched", "stop_idle": "any", "stop_delay_s": 300, "notify_stop": false});
    r.configure(cfg.clone());
    assert_eq!((r.plugin.get_config(), r.keep()), (cfg, Some(true)));
    r.configure(json!({"start_on": "sometimes", "stop_idle": null, "stop_delay_s": "5", "notify_stop": "no"}));
    assert_eq!((r.plugin.get_config(), r.keep()), (json!({"start_on": "off", "stop_idle": "own", "stop_delay_s": 15, "notify_stop": true}), Some(false)));
    r.configure(json!({"stop_idle": "own", "stop_delay_s": 2, "auto_stream": true}));
    assert_eq!((r.plugin.start_on, r.plugin.stop_idle, r.plugin.stop_delay_s), ("off", "own", 10));
    r.configure(json!({"start_on": "ready", "stop_delay_s": 99_999}));
    assert_eq!(r.plugin.stop_delay_s, 3600);
    r.configure(json!({"start_on": "ready", "stop_delay_s": true}));
    assert_eq!(r.plugin.stop_delay_s, 15);
    r.configure(json!({"start_on": "ready", "stop_delay_s": 30.0}));
    assert_eq!(r.plugin.stop_delay_s, 15);

    for (saved, stop_idle) in [(json!({}), "own"), (json!({"start_on": "ready"}), "own"), (json!({"stop_idle": "off"}), "off"), (json!({"start_on": "ready", "stop_idle": "any"}), "any")] {
        let mut r = Rig::new();
        r.configure(saved.clone());
        assert_eq!(r.plugin.stop_idle, stop_idle, "{saved}");
    }
}

#[test]
fn diagnostics_say_what_is_on_and_who_owns_the_stream() {
    let mut r = Rig::new();
    r.start_on("watched");
    r.stop_idle("own");
    r.ready("p1", true);
    r.watched(true);
    r.event(Event::StreamStarted { url: "u".into() });
    let lines: Vec<(&str, &str)> = vec![
        ("Start streaming", "When an app opens the camera"),
        ("Stop streaming", "When no app uses the camera (only if Telescope started the stream)"),
        ("Wait before stopping", "15 s"),
        ("Tell me when it stops a stream", "on"),
        ("Stream started automatically", "yes"),
    ];
    assert_eq!(r.plugin.diagnostics(), lines.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>());
}

#[test]
fn ready_tray_start_and_phone_wanted_polling_states() {
    // Tray start works while window hidden
    let mut r = Rig::new();
    r.start_on("ready");
    r.event(Event::WindowShown { shown: false });
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);

    // PhoneWanted toggles between ready and watched modes
    let mut r = Rig::new();
    r.start_on("ready");
    r.start_on("watched");
    r.configure(json!({"start_on": "ready"}));
    assert_eq!(r.wanted(), [(true, false), (false, false), (true, false)]);

    // Ready reports held=true after stream ends until phone departs
    let mut r = Rig::new();
    r.start_on("ready");
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);
    r.stream_runs();
    r.stream_ends();
    r.ready("p1", true);
    assert_eq!(r.wanted(), [(true, false), (true, true)]);
    r.ready("p1", false);
    assert_eq!(r.wanted().last(), Some(&(true, false)));
}

// ── Streaming while an app uses the camera ────────────────────────────

#[test]
fn starting_for_an_app_turns_a_mic_only_camera_on_first() {
    let mut r = Rig::new();
    r.start_on("watched");
    r.host.camera_off = true;
    r.ready("p1", true);
    r.watched(true);
    let calls = r.host.calls.join(",");
    assert!(calls.contains("set_camera_on true true,start_stream"), "{calls}");
}

#[test]
fn hidden_window_waits_for_fresh_phone_check_before_watching_start() {
    // Hidden -> watched waits for fresh ready(true)
    let mut r = Rig::watching();
    r.event(Event::WindowShown { shown: false });
    r.watched(true);
    assert!(r.starts().is_empty());
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);

    // Hidden -> watched with phone gone does not start
    let mut r = Rig::watching();
    r.event(Event::WindowShown { shown: false });
    r.watched(true);
    r.ready("p1", false);
    assert!(r.starts().is_empty());

    // Hidden -> shown -> watched still waits for fresh check
    let mut r = Rig::watching();
    r.event(Event::WindowShown { shown: false });
    r.event(Event::WindowShown { shown: true });
    r.watched(true);
    assert!(r.starts().is_empty());
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);
}

#[test]
fn camera_watch_lifecycle_default_off_start_cancel_and_phone_wait() {
    // Off by default
    let mut r = Rig::new();
    r.ready("p1", true);
    r.watched(true);
    assert!(r.starts().is_empty());

    // Starts on watch, waits on release, cancels if app returns, stops when timer fires
    let mut r = Rig::watching();
    assert!(r.starts().is_empty());
    r.watched(true);
    assert_eq!(r.starts(), [false]);
    r.stream_runs();
    r.watched(false);
    assert!(r.counting() && r.stops() == 0);
    r.watched(true);
    assert!(!r.counting() && r.starts() == [false]);
    r.watched(false);
    assert!(r.counting());
    r.fire();
    assert_eq!(r.stops(), 1);

    // Waits for phone when app opens camera first; does not retry on repeated ready
    let mut r = Rig::new();
    r.start_on("watched");
    r.stop_idle("own");
    r.watched(true);
    assert!(r.starts().is_empty());
    r.ready("p1", true);
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);
}

#[test]
fn camera_watch_respects_manual_stream_waking_start_and_switching_off() {
    // Manual stream is not stopped under own
    let mut r = Rig::watching();
    r.stream_runs();
    r.watched(true);
    r.watched(false);
    assert!(!r.counting() && r.starts().is_empty() && r.stops() == 0);

    // Already waking start is not claimed
    let mut r = Rig::watching();
    r.host.starting = true;
    r.watched(true);
    r.host.starting = false;
    r.stream_runs();
    r.watched(false);
    assert!(r.starts().is_empty() && !r.counting());

    // Switching start_on off hands stream to user
    let mut r = Rig::watching();
    r.watched(true);
    r.stream_runs();
    r.start_on("off");
    r.watched(false);
    assert!(!r.counting() && r.stops() == 0);
}

#[test]
fn camera_watch_stop_stickiness_and_early_leave_while_waking() {
    // Stop sticks while app still reads, then new call restarts
    let mut r = Rig::watching();
    r.watched(true);
    r.stream_runs();
    r.stream_ends();
    r.ready("p1", true);
    assert_eq!(r.starts(), [false]);
    r.watched(false);
    r.watched(true);
    assert_eq!(r.starts(), [false, false]);

    // App leaving while phone is waking still schedules and fires stop
    let mut r = Rig::watching();
    r.watched(true);
    r.watched(false);
    assert!(r.counting());
    r.fire();
    assert_eq!(r.stops(), 1);
}

#[test]
fn a_reconnect_keeps_the_stream_its_own() {
    let mut r = Rig::watching();
    r.watched(true);
    r.stream_runs();
    r.host.restarting = true;
    r.stream_ends();
    r.host.restarting = false;
    r.stream_runs();
    r.watched(false);
    r.fire();
    assert_eq!(r.starts(), [false]);
    assert_eq!(r.stops(), 1);
}

// ── Stopping once nothing reads the camera ────────────────────────────

#[test]
fn idle_stop_modes_delay_updates_and_notification_toggle() {
    // Manual stream stops only under "any" and notifies once
    let mut r = Rig::new();
    r.watched(false);
    for (mode, stops) in [("off", 0), ("own", 0), ("any", 1)] {
        r.stop_idle(mode);
        r.stream_runs();
        if stops > 0 { r.fire(); } else { assert!(!r.counting()); }
        assert_eq!(r.stops(), stops, "mode {mode}");
        r.stream_ends();
    }
    assert_eq!(r.host.notifications, [("Telescope stopped streaming".to_string(), "No app used the camera for 15 s.".to_string(), false)]);

    // Configured delay, live delay update, floor clamping, and notify off
    let mut r = Rig::new();
    r.watched(false);
    r.configure(json!({"stop_idle": "any", "stop_delay_s": 300}));
    r.stream_runs();
    assert_eq!(r.wait_ms(), 300_000);
    r.plugin.set_stop_delay(&mut r.host, 60);
    assert!(r.counting() && r.wait_ms() == 60_000);
    r.plugin.set_stop_delay(&mut r.host, 3);
    assert_eq!((r.plugin.stop_delay_s, r.wait_ms()), (10, 10_000));
    r.plugin.set_notify_stop(&mut r.host, false);
    r.fire();
    assert!(r.stops() == 1 && r.host.notifications.is_empty());
}

#[test]
fn idle_stop_guards_watch_report_cancel_recheck_restart_and_shutdown() {
    // Does not count before watch reports, starts once reported, cancels on watch(true)
    let mut r = Rig::new();
    r.stop_idle("any");
    r.stream_runs();
    assert!(!r.counting());
    r.watched(false);
    assert!(r.counting());
    r.watched(true);
    assert!(!r.counting());

    // Timer firing rechecks watched state
    r.watched(false);
    r.plugin.watched = true;
    r.fire();
    assert_eq!(r.stops(), 0);

    // Restart does not stop or cancel wait; switching stop off or shutdown cancels wait
    let mut r = Rig::new();
    r.watched(false);
    r.stop_idle("any");
    r.stream_runs();
    r.host.restarting = true;
    r.stream_ends();
    r.host.restarting = false;
    r.stream_runs();
    assert!(r.counting() && r.stops() == 0);
    r.stop_idle("off");
    assert!(!r.counting());
    r.stop_idle("any");
    assert!(r.counting());
    r.plugin.shutdown(&mut r.host);
    assert!(!r.counting());
}

#[test]
fn idle_stop_failed_start_and_off_mode_keep_stream() {
    // Failed auto start does not claim subsequent manual stream
    let mut r = Rig::watching();
    r.watched(true);
    assert_eq!(r.starts(), [false]);
    r.start_fails();
    r.stream_runs();
    r.watched(false);
    assert!(!r.counting() && r.stops() == 0);

    // Watch start with stop_idle off keeps streaming
    let mut r = Rig::watching();
    r.stop_idle("off");
    r.watched(true);
    r.stream_runs();
    r.watched(false);
    assert!(!r.counting() && r.stops() == 0);
}

#[test]
fn idle_stop_ready_no_loop_and_next_app_restart() {
    // Ready start + idle stop does not loop until phone leaves and returns
    let mut r = Rig::new();
    r.watched(false);
    r.start_on("ready");
    r.stop_idle("own");
    r.ready("p1", true);
    r.stream_runs();
    r.fire();
    r.stream_ends();
    r.ready("p1", true);
    assert_eq!((r.starts(), r.stops()), (vec![false], 1));
    r.ready("p1", false);
    r.ready("p1", true);
    assert_eq!(r.starts(), [false, false]);

    // Idle stop under watching lets next app start it again
    let mut r = Rig::watching();
    r.watched(true);
    r.stream_runs();
    r.watched(false);
    r.fire();
    r.stream_ends();
    r.watched(true);
    assert_eq!(r.starts(), [false, false]);
}

#[test]
fn once_a_second_camera_streamed_nothing_stops_by_itself_until_all_stop() {
    let mut r = Rig::watching();
    r.watched(true);
    r.stream_runs();
    r.watched(false);
    assert!(r.counting());
    r.host.streams = Some(2);
    r.event(Event::StreamsChanged { count: 2 });
    assert!(!r.counting());
    r.host.streams = Some(1);
    r.event(Event::StreamsChanged { count: 1 });
    assert!(!r.counting());
    r.stream_ends();
    assert!(!r.plugin.several);
}

// ── With the phone mic on, only the camera turns off ──────────────────

#[test]
fn mic_on_turns_camera_off_and_restores_when_app_returns() {
    let mut r = Rig::watching();
    r.host.can_turn_off = Some((true, String::new()));
    r.watched(true);
    r.stream_runs();
    r.watched(false);
    r.fire();
    assert_eq!(r.stops(), 0);
    assert_eq!(r.camera_calls(), ["false true"]);
    assert!(!r.counting() && r.host.notifications.is_empty());
    r.watched(true);
    assert_eq!(r.camera_calls(), ["false true", "true true"]);
    assert_eq!(r.starts(), [false]);
    r.watched(false);
    assert!(r.counting());
}

#[test]
fn a_camera_turned_off_by_hand_stays_off_when_an_app_opens_it() {
    let mut r = Rig::watching();
    r.host.can_turn_off = Some((true, String::new()));
    r.stream_runs();
    r.host.set_camera_on(false, false);
    r.watched(true);
    assert_eq!(r.camera_calls(), ["false false"]);
}

// ── The settings window ───────────────────────────────────────────────

#[test]
fn it_is_a_streaming_plugin_that_can_be_switched_off() {
    let info = StartupPlugin::new(Arc::new(FakeAutostart::default())).info();
    assert_eq!((info.name.as_str(), info.category.as_str(), info.icon.as_str()), ("startup", "streaming", "power"));
    assert!(!info.required && !info.optional && !info.device_local);
}

#[test]
fn sign_in_switch_autostart_and_dev_profile_gate() {
    let mut r = Rig::new();
    let props = r.plugin.sign_in_props();
    let dev = telescope_core::config::dev_profile().is_some();
    assert_eq!(props["open-enabled"], json!(!dev));
    assert_eq!(props["open-tip"] == json!("Not available in a dev profile."), dev);

    r.ui("sign-in", "shown", vec![]);
    assert_eq!(r.shown("sign-in", "open-checked"), json!(false));
    r.ui("sign-in", "open-toggled", vec![json!(true)]);
    assert!(r.autostart.enabled());
    *r.autostart.refuse.lock().unwrap() = Some("denied".into());
    r.ui("sign-in", "open-toggled", vec![json!(false)]);
    assert_eq!(*r.autostart.calls.lock().unwrap(), ["on true", "off true"]);
    assert!(r.host.calls.iter().any(|c| c == "show_issue startup denied"));
    *r.autostart.on.lock().unwrap() = true;
    r.ui("sign-in", "shown", vec![]);
    assert_eq!((r.shown("sign-in", "open-checked"), r.autostart.calls.lock().unwrap().len()), (json!(true), 2));
    *r.autostart.refuse.lock().unwrap() = None;
    r.ui("sign-in", "open-toggled", vec![json!(true)]);
    assert!(r.host.calls.iter().any(|c| c == "clear_issue Some(\"startup\")"));
}

#[test]
fn settings_sections_and_start_stop_choices() {
    let mut r = Rig::new();
    let sections = r.plugin.settings_sections();
    assert_eq!(sections.iter().map(|s| s.tab.as_str()).collect::<Vec<_>>(), ["general", "streaming"]);
    assert_eq!(sections.iter().map(|s| s.ui.component.as_str()).collect::<Vec<_>>(), ["StartupSettings", "AutomaticSettings"]);
    for (id, shows) in [("sign-in", "open-checked"), ("automatic", "start-current")] {
        assert!(sections.iter().any(|s| s.id == id), "{id}");
        r.host.calls.clear();
        r.ui(id, "shown", vec![]);
        assert!(r.host.calls.iter().any(|c| c.contains(&format!("set_ui_props {id} ")) && c.contains(shows)), "{id}");
    }

    r.ui("automatic", "shown", vec![]);
    let (start, stop) = (r.shown("automatic", "start-items"), r.shown("automatic", "stop-items"));
    assert_eq!(start[r.shown("automatic", "start-current").as_u64().unwrap() as usize], "Only when I press Start");
    assert_eq!(stop[r.shown("automatic", "stop-current").as_u64().unwrap() as usize], "When no app uses the camera (only if Telescope started the stream)");
    assert_eq!(r.shown("automatic", "stops"), json!(true));
    r.ui("automatic", "start-picked", vec![json!(2)]);
    assert_eq!((r.plugin.start_on, r.keep()), ("watched", Some(true)));
    r.ui("automatic", "start-picked", vec![json!(1)]);
    assert_eq!(r.plugin.start_on, "ready");
    r.ui("automatic", "stop-picked", vec![json!(2)]);
    assert_eq!((r.plugin.stop_idle, r.shown("automatic", "stops")), ("any", json!(true)));
    r.plugin.set_config(&json!({"start_on": "watched", "stop_idle": "off"})).unwrap();
    r.ui("automatic", "shown", vec![]);
    assert_eq!((r.shown("automatic", "start-current"), r.shown("automatic", "stops")), (json!(2), json!(false)));
    r.ui("automatic", "notify-toggled", vec![json!(false)]);
    assert!(!r.plugin.notify_stop);
    r.ui("automatic", "shown", vec![]);
    assert_eq!(r.shown("automatic", "notify-checked"), json!(false));
}

#[test]
fn wait_fields_delay_text_and_spin_box_bounds() {
    assert_eq!((delay_text(15), delay_text(90), delay_text(120), delay_text(3600)), ("15 s".to_string(), "90 s".to_string(), "2 min".to_string(), "60 min".to_string()));

    let mut r = Rig::new();
    r.configure(json!({"stop_idle": "any", "stop_delay_s": 120}));
    r.ui("automatic", "shown", vec![]);
    assert_eq!((r.shown("automatic", "unit-current"), r.shown("automatic", "delay-text")), (json!(1), json!("2")));
    assert_eq!(r.shown("automatic", "unit-items"), json!(["seconds", "minutes"]));
    r.ui("automatic", "unit-picked", vec![json!(0)]);
    assert_eq!((r.shown("automatic", "delay-text"), r.plugin.stop_delay_s), (json!("120"), 120));
    r.ui("automatic", "delay-committed", vec![json!("90")]);
    assert_eq!(r.plugin.stop_delay_s, 90);
    r.ui("automatic", "unit-picked", vec![json!(1)]);
    assert_eq!((r.shown("automatic", "delay-text"), r.plugin.stop_delay_s), (json!("2"), 120));
    r.ui("automatic", "unit-picked", vec![json!(0)]);
    assert_eq!(r.plugin.range(), (10, 3600));
    r.ui("automatic", "delay-committed", vec![json!("45")]);
    assert_eq!(r.plugin.stop_delay_s, 45);
    assert!(r.host.calls.iter().any(|c| c == "schedule_save"));
    r.ui("automatic", "shown", vec![]);
    assert_eq!((r.shown("automatic", "unit-current"), r.shown("automatic", "delay-text")), (json!(0), json!("45")));
    r.ui("automatic", "unit-picked", vec![json!(1)]);
    assert_eq!(r.plugin.range(), (1, 60));

    // Spin box clamping, non-number revert, and stepping in seconds/minutes
    let mut r = Rig::new();
    r.configure(json!({"stop_idle": "any", "stop_delay_s": 30}));
    r.ui("automatic", "shown", vec![]);
    r.ui("automatic", "delay-committed", vec![json!("3")]);
    assert_eq!((r.plugin.stop_delay_s, r.shown("automatic", "delay-text")), (10, json!("10")));
    r.ui("automatic", "delay-committed", vec![json!(" 99999 ")]);
    assert_eq!((r.plugin.stop_delay_s, r.shown("automatic", "delay-text")), (3600, json!("3600")));
    r.ui("automatic", "delay-committed", vec![json!("soon")]);
    assert_eq!((r.plugin.stop_delay_s, r.shown("automatic", "delay-text")), (3600, json!("3600")));
    r.ui("automatic", "delay-step", vec![json!(-1)]);
    assert_eq!(r.plugin.stop_delay_s, 3599);
    r.ui("automatic", "delay-step", vec![json!(1)]);
    r.ui("automatic", "delay-step", vec![json!(1)]);
    assert_eq!(r.plugin.stop_delay_s, 3600);
    r.ui("automatic", "unit-picked", vec![json!(1)]);
    assert_eq!(r.shown("automatic", "delay-text"), json!("60"));
    r.ui("automatic", "delay-step", vec![json!(-1)]);
    assert_eq!(r.plugin.stop_delay_s, 3540);
}

#[test]
fn reset_restores_automatic_settings_and_sign_in_switch() {
    let mut r = Rig::new();
    r.ui("automatic", "start-picked", vec![json!(1)]);
    r.ui("automatic", "notify-toggled", vec![json!(false)]);
    r.plugin.set_stop_delay(&mut r.host, 600);
    assert_eq!(r.shown("automatic", "reset-shown"), json!(true));
    r.ui("automatic", "reset-clicked", vec![]);
    assert_eq!(r.plugin.get_config(), StartupPlugin::new(r.autostart.clone()).get_config());
    assert_eq!((r.shown("automatic", "reset-shown"), r.keep()), (json!(false), Some(false)));
    assert!(r.host.calls.iter().any(|c| c == "schedule_save"));

    let mut r = Rig::new();
    r.ui("sign-in", "open-toggled", vec![json!(true)]);
    assert!(r.autostart.enabled() && r.shown("sign-in", "reset-shown") == json!(true));
    r.ui("sign-in", "reset-clicked", vec![]);
    assert!(!r.autostart.enabled() && r.shown("sign-in", "reset-shown") == json!(false));
    assert_eq!(*r.autostart.calls.lock().unwrap(), ["on true", "off true"]);
}

#[test]
fn the_declared_settings_round_trip() {
    let mut r = Rig::new();
    telescope_core::testing::settings_round_trip(&mut r.plugin, &mut r.host);
}
