use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Instant;
use telescope_core::output::{Held, Slot};
use telescope_core::testing::{scratch_dir, FakeHost, FakeWeb};
use telescope_core::web::Request;

/// An output set that only has a camera watch to hand out: the callback it was given, and whether it runs.
#[derive(Default)]
struct WatchState {
    on_change: Option<Box<dyn Fn(bool) + Send + Sync>>,
    started: bool,
    stopped: bool,
}

struct FakeWatch(Arc<Mutex<WatchState>>);

impl Held for FakeWatch {
    fn start(&self) {
        self.0.lock().unwrap().started = true;
    }
    fn stop(&self) {
        self.0.lock().unwrap().stopped = true;
    }
    fn running(&self) -> bool {
        self.0.lock().unwrap().started
    }
}

struct FakeOutputs(Arc<Mutex<WatchState>>, Arc<Mutex<u32>>);

impl Outputs for FakeOutputs {
    fn slots(&self) -> Vec<Slot> {
        Vec::new()
    }
    fn formats(&self) -> Vec<telescope_core::frame::PixelFormat> {
        Vec::new()
    }
    fn open(&self, _slot: u32, _width: u32, _height: u32, _fps: u32) -> Result<Box<dyn telescope_core::output::VideoOutput>, String> {
        Err("no camera here".into())
    }
    fn watch(&self, on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn Held>> {
        *self.1.lock().unwrap() += 1;
        self.0.lock().unwrap().on_change = Some(on_change);
        Some(Box::new(FakeWatch(self.0.clone())))
    }
}

struct Rig {
    plugin: OnAirPlugin,
    host: FakeHost,
    web: Arc<FakeWeb>,
    now: Arc<Mutex<f64>>,
    sent: Arc<Mutex<Vec<WebhookRequest>>>,
    /// Sends wait while this is on: a hub that takes its time.
    hold: Arc<AtomicBool>,
    refuse: Arc<AtomicBool>,
    watch: Arc<Mutex<WatchState>>,
    watches: Arc<Mutex<u32>>,
}

impl Rig {
    fn new(cfg: Value) -> Rig {
        Rig::with(cfg, true)
    }

    fn with(cfg: Value, wait_screen: bool) -> Rig {
        let web = Arc::new(FakeWeb::default());
        *web.addresses.lock().unwrap() = vec!["192.168.1.20".into()];
        let (now, sent) = (Arc::new(Mutex::new(100.0)), Arc::new(Mutex::new(Vec::new())));
        let (watch, watches) = (Arc::new(Mutex::new(WatchState::default())), Arc::new(Mutex::new(0)));
        let (clock, record) = (now.clone(), sent.clone());
        let held = Arc::new(AtomicBool::new(false));
        let holding = held.clone();
        let refuse = Arc::new(AtomicBool::new(false));
        let refusing = refuse.clone();
        let mut plugin = OnAirPlugin::for_test(
            web.clone(), Some(Arc::new(FakeOutputs(watch.clone(), watches.clone()))), scratch_dir("on-air"),
            move || *clock.lock().unwrap(),
            move |request| {
                record.lock().unwrap().push(request.clone());
                while holding.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                if refusing.load(Ordering::SeqCst) { "Connection refused".into() } else { String::new() }
            },
        );
        let mut host = FakeHost::new();
        if wait_screen {
            host.plugin_configs.insert("wait_screen".into(), json!({}));
        }
        plugin.setup(&mut host);
        plugin.set_config(&cfg).unwrap();
        plugin.on_plugins_ready(&mut host);
        plugin.sender.as_ref().unwrap().wait_idle(Duration::from_secs(2));
        Rig { plugin, host, web, now, sent, hold: held, refuse, watch, watches }
    }

    fn event(&mut self, event: Event) {
        self.plugin.on_event(&mut self.host, &event);
        // What went out goes before the next thing happens, as it would a moment later in life
        self.plugin.sender.as_ref().unwrap().wait_idle(Duration::from_secs(2));
    }

    fn watched(&mut self, watched: bool) {
        self.event(Event::CameraWatched { watched });
    }

    /// Time passes and the settle timer fires.
    fn later(&mut self, seconds: f64) {
        *self.now.lock().unwrap() += seconds;
        self.event(Event::TimerFired { owner: NAME.into(), token: "settle".into() });
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: TAB.into(), callback: callback.into(), args });
    }

    /// Waits for the webhook thread to be through, then gives what it sent.
    fn bodies(&self) -> Vec<String> {
        self.plugin.sender.as_ref().unwrap().wait_idle(Duration::from_secs(2));
        self.sent.lock().unwrap().iter().map(|r| String::from_utf8_lossy(r.body.as_deref().unwrap_or(b"")).into_owned()).collect()
    }

    /// The tag each send went out under, oldest first (the sender gives it back with the result).
    fn tags(&self) -> Vec<String> {
        self.plugin.sender.as_ref().unwrap().wait_idle(Duration::from_secs(2));
        self.host.posted.lock().unwrap().iter().filter(|(token, _)| token == "webhook").map(|(_, data)| data["tag"].as_str().unwrap().to_string()).collect()
    }

    fn sent_count(&self) -> usize {
        self.plugin.sender.as_ref().unwrap().wait_idle(Duration::from_secs(2));
        self.sent.lock().unwrap().len()
    }

    /// The webhook answers for the state sent last.
    fn answered(&mut self, error: &str) {
        let tag = self.plugin.state_tag();
        self.answer(&tag, error);
    }

    fn answer(&mut self, tag: &str, error: &str) {
        self.event(Event::Posted { owner: NAME.into(), token: "webhook".into(), data: json!({"tag": tag, "error": error}) });
    }

    fn retry_timer(&self) -> Option<u64> {
        self.host.scheduled.iter().find(|(_, t)| t == T_RETRY).map(|(ms, _)| *ms)
    }

    fn url_timer(&self) -> Option<u64> {
        self.host.scheduled.iter().find(|(_, t)| t == T_URL).map(|(ms, _)| *ms)
    }

    fn fire_url(&mut self) {
        assert!(self.url_timer().is_some(), "a try was scheduled");
        self.event(Event::TimerFired { owner: NAME.into(), token: T_URL.into() });
    }

    fn fire_retry(&mut self) {
        self.event(Event::TimerFired { owner: NAME.into(), token: "retry".into() });
    }

    fn issue(&self) -> Option<&Issue> {
        self.host.issues.iter().find(|(k, _)| k == ISSUE).map(|(_, i)| i)
    }

    fn saves(&self) -> usize {
        self.host.calls.iter().filter(|c| *c == "schedule_save").count()
    }

    /// What the sign page tells a device that asks (the state it was last handed).
    fn page_state(&self) -> Value {
        let served = self.web.served.lock().unwrap();
        let request = Request {
            method: "GET".into(),
            target: "/state?after=-1".into(),
            headers: vec![("Authorization".into(), format!("Bearer {}", self.plugin.token()))],
        };
        let stats = served[0].stats.clone();
        let reply = served[0].handler.handle(&request, &stats);
        assert_eq!(reply.status, 200);
        serde_json::from_slice(&reply.body).unwrap()
    }

    fn props(&self, ui: &str) -> Value {
        let mut all = serde_json::Map::new();
        let prefix = format!("set_ui_props {ui} ");
        for call in self.host.calls.iter().filter(|c| c.starts_with(&prefix)) {
            let Value::Object(props) = serde_json::from_str::<Value>(&call[prefix.len()..]).unwrap() else { panic!() };
            all.extend(props);
        }
        Value::Object(all)
    }
}

#[test]
fn camera_and_mic_triggers_and_watch_ownership() {
    crate::shared::tests::run_case("an_app_watching_the_camera_puts_the_sign_on_after_a_moment", || {
        let mut rig = Rig::new(json!({}));
        rig.watched(true);
        assert!(!rig.plugin.on());
        assert!(rig.host.is_scheduled("settle"), "it looks again once the moment is up");
        rig.later(on_air::ON_AFTER_S);
        assert!(rig.plugin.on());
        assert_eq!(rig.page_state()["on"], true);
        rig.watched(false);
        rig.later(2.0);
        assert!(rig.plugin.on(), "still on: an app closing and reopening the camera doesn't flap it");
        rig.later(on_air::OFF_AFTER_S);
        assert!(!rig.plugin.on() && rig.page_state()["on"] == false);
        assert!(!rig.host.is_scheduled("settle"));
    });
    crate::shared::tests::run_case("the_page_is_told_in_the_current_language", || {
        let mut rig = Rig::new(json!({}));
        rig.watched(true);
        rig.later(2.0);
        let state = rig.page_state();
        assert_eq!((state["text"].as_str(), state["title"].as_str()), (Some("On air"), Some("On Air")));
    });
    crate::shared::tests::run_case("the_mic_trigger_follows_the_mic_while_streaming", || {
        let mut rig = Rig::new(json!({"trigger": "camera_mic"}));
        rig.event(Event::MicChanged { enabled: true, muted: false });
        rig.later(2.0);
        assert!(!rig.plugin.on(), "not streaming yet");
        rig.host.streaming = true;
        rig.event(Event::StreamStarted { url: "url".into() });
        rig.later(2.0);
        assert!(rig.plugin.on());
        rig.event(Event::MicChanged { enabled: true, muted: true });
        rig.later(on_air::OFF_AFTER_S + 1.0);
        assert!(!rig.plugin.on());
    });
    crate::shared::tests::run_case("a_stream_stopping_or_another_starting_is_looked_at_again", || {
        let mut rig = Rig::new(json!({"trigger": "streaming"}));
        rig.host.streaming = true;
        rig.event(Event::StreamsChanged { count: 1 });
        rig.later(2.0);
        assert!(rig.plugin.on());
        rig.host.streaming = false;
        rig.event(Event::StreamStopped);
        rig.later(on_air::OFF_AFTER_S + 1.0);
        assert!(!rig.plugin.on());
    });
    crate::shared::tests::run_case("without_wait_screen_it_watches_the_camera_itself", || {
        let mut rig = Rig::with(json!({}), false);
        assert!(rig.watch.lock().unwrap().started);
        // From the watch's thread, through the host's post
        (rig.watch.lock().unwrap().on_change.as_ref().unwrap())(true);
        let posted = rig.host.take_posted();
        assert_eq!(posted.len(), 1);
        let (token, data) = posted.into_iter().next().unwrap();
        rig.event(Event::Posted { owner: NAME.into(), token, data });
        rig.later(2.0);
        assert!(rig.plugin.on());
        rig.plugin.shutdown(&mut rig.host);
        assert!(rig.watch.lock().unwrap().stopped);
    });
    crate::shared::tests::run_case("with_wait_screen_there_is_no_second_watch", || {
        let rig = Rig::new(json!({}));
        assert_eq!(*rig.watches.lock().unwrap(), 0);
    });
    crate::shared::tests::run_case("the_trigger_is_picked_from_the_list", || {
        let mut rig = Rig::new(json!({}));
        rig.host.streaming = true;
        rig.ui("trigger-picked", vec![json!(3)]);
        assert_eq!(rig.plugin.get_config()["trigger"], "streaming");
        rig.later(2.0);
        assert!(rig.plugin.on(), "the new choice is looked at straight away");
    });
}

#[test]
fn webhook_dispatch_banners_and_test_send() {
    crate::shared::tests::run_case("each_change_goes_to_the_webhook", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook", "webhook_on": "on", "webhook_off": "off"}));
        rig.watched(true);
        rig.later(2.0);
        rig.watched(false);
        rig.later(on_air::OFF_AFTER_S + 1.0);
        assert_eq!(rig.bodies(), ["off", "on", "off"], "startup first");
        assert_eq!(rig.tags().iter().map(|t| t.split(':').next().unwrap()).collect::<Vec<_>>(), ["state", "state", "state"]);
    });
    crate::shared::tests::run_case("no_webhook_without_a_usable_address", || {
        let mut rig = Rig::new(json!({"webhook_url": "hub.local/hook"}));
        rig.watched(true);
        rig.later(2.0);
        assert!(rig.plugin.on() && rig.sent_count() == 0);
    });
    crate::shared::tests::run_case("webhook_failures_make_one_quiet_banner_until_one_works", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.answered("Connection refused");
        let first = rig.issue().unwrap().clone();
        assert!(first.kind == "warn" && first.text.contains("Connection refused"));
        rig.host.issues.clear(); // dismissed
        rig.answered("Connection refused");
        assert!(rig.issue().is_none(), "not again for the same run of failures");
        rig.answered("");
        rig.answered("HTTP 500");
        assert!(rig.issue().is_some());
        rig.answered("");
        assert!(rig.issue().is_none());
        assert_eq!(first.actions[0].does, IssueDoes::OpenSettings { tab: "on_air".into() });
    });
    crate::shared::tests::run_case("a_test_send_shows_its_result_but_never_a_banner", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.ui("test-clicked", vec![json!(true)]);
        assert_eq!(rig.props(TAB)["test-text"], "Sending…");
        assert_eq!(rig.tags().last().map(String::as_str), Some("test"));
        rig.answer("test", "HTTP 404");
        let p = rig.props(TAB);
        assert!(p["test-text"].as_str().unwrap().contains("HTTP 404") && p["test-kind"] == "status_err" && rig.issue().is_none());
        rig.ui("test-clicked", vec![json!(false)]);
        rig.answer("test", "");
        assert_eq!((rig.props(TAB)["test-text"].as_str(), rig.props(TAB)["test-kind"].as_str()), (Some("Test request succeeded."), Some("status_ok")));
        // Without a usable address there's nothing to send
        rig.ui("url-edited", vec![json!("nope")]);
        let before = rig.sent_count();
        rig.ui("test-clicked", vec![json!(true)]);
        assert_eq!(rig.props(TAB)["test-text"], "Enter an address starting with http:// or https:// first.");
        assert_eq!(rig.sent_count(), before);
    });
}

#[test]
fn sign_server_link_cert_and_network_changes() {
    crate::shared::tests::run_case("the_link_survives_a_restart_and_a_new_link_replaces_it", || {
        let rig = Rig::new(json!({}));
        let token = rig.plugin.token().to_string();
        assert!(rig.saves() > 0, "a link made fresh is saved at once");
        let cfg = rig.plugin.get_config();
        let mut again = Rig::new(cfg);
        assert_eq!(again.plugin.token(), token);
        assert_eq!(again.plugin.url(), format!("https://192.168.1.20:7482/#{token}"));
        again.page_state(); // the restarted server takes it
        again.ui("new-link-clicked", vec![]);
        assert_ne!(again.plugin.token(), token);
        again.page_state(); // and the new one once it's made
        assert_eq!(again.plugin.url(), format!("https://192.168.1.20:7482/#{}", again.plugin.token()));
        // A device on the old link is refused from its next request on
        let served = again.web.served.lock().unwrap();
        let old = Request { method: "GET".into(), target: "/state?after=-1".into(), headers: vec![("Authorization".into(), format!("Bearer {token}"))] };
        assert_eq!(served[0].handler.handle(&old, &served[0].stats).status, 403);
    });
    crate::shared::tests::run_case("the_certificate_is_asked_for_with_this_computers_addresses", || {
        let rig = Rig::new(json!({}));
        let asked = rig.web.certificates.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, ["192.168.1.20"]);
        let served = rig.web.served.lock().unwrap();
        assert_eq!((served[0].serve.port, served[0].serve.host.as_str()), (7482, ""));
    });
    crate::shared::tests::run_case("a_sign_that_wont_start_says_why", || {
        let web = FakeWeb::default();
        *web.certificate_error.lock().unwrap() = Some("no disk".into());
        let mut plugin = OnAirPlugin::for_test(Arc::new(web), None, scratch_dir("on-air"), || 0.0, |_| String::new());
        let mut host = FakeHost::new();
        plugin.setup(&mut host);
        plugin.set_config(&json!({})).unwrap();
        plugin.on_plugins_ready(&mut host);
        assert_eq!(plugin.url(), "");
        let sections = plugin.settings_sections();
        assert_eq!(sections[0].ui.props["problem"], "Couldn't start: no disk");
        assert_eq!(plugin.diagnostics()[2].1, "not running");
    });
    crate::shared::tests::run_case("switching_the_page_off_stops_the_server", || {
        let mut rig = Rig::new(json!({}));
        rig.ui("page-toggled", vec![json!(false)]);
        assert_eq!(rig.web.served.lock().unwrap()[0].stopped.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(rig.plugin.url(), "");
        assert_eq!(rig.plugin.diagnostics()[2].1, "off");
        assert_eq!(Rig::new(json!({"page": false})).web.served.lock().unwrap().len(), 0);
        // And on again starts one
        rig.ui("page-toggled", vec![json!(true)]);
        assert!(rig.plugin.url().starts_with("https://192.168.1.20:"));
        assert_eq!(rig.web.served.lock().unwrap().len(), 2);
    });
    crate::shared::tests::run_case("the_link_can_be_copied", || {
        let mut rig = Rig::new(json!({}));
        rig.ui("copy-clicked", vec![]);
        let url = rig.plugin.url();
        assert!(rig.host.calls.contains(&format!("copy_text {url}")));
    });
    crate::shared::tests::run_case("the_link_follows_a_network_change", || {
        let mut rig = Rig::new(json!({}));
        *rig.web.addresses.lock().unwrap() = vec!["10.0.0.7".into()];
        let saves = rig.saves();
        rig.ui("shown", vec![]);
        assert!(rig.plugin.url().starts_with("https://10.0.0.7:") && rig.saves() > saves);
    });
    crate::shared::tests::run_case("several_addresses_offer_a_choice_and_a_pick_moves_the_link", || {
        let mut rig = Rig::new(json!({}));
        *rig.web.addresses.lock().unwrap() = vec!["192.168.1.20".into(), "100.90.1.2".into()];
        rig.ui("shown", vec![]);
        let p = rig.props(TAB);
        assert_eq!((p["address-shown"].as_bool(), p["addresses"].as_array().unwrap().len()), (Some(true), 2));
        rig.ui("address-picked", vec![json!(1)]);
        assert!(rig.plugin.url().starts_with("https://100.90.1.2:"));
        assert_eq!(rig.plugin.get_config()["address"], "100.90.1.2");
    });
}

#[test]
fn config_header_diagnostics_reset_and_round_trip() {
    crate::shared::tests::run_case("bad_config_falls_back_to_the_defaults", || {
        let rig = Rig::new(json!({"trigger": "moon", "token": "x", "webhook_method": "PUT", "webhook_url": 5}));
        let cfg = rig.plugin.get_config();
        assert_eq!((&cfg["trigger"], &cfg["webhook_method"], &cfg["webhook_url"]), (&json!("camera"), &json!("POST"), &json!("")));
        assert!(rig.plugin.token().len() >= 16);
    });
    crate::shared::tests::run_case("the_settings_section_and_the_header_follow_the_state", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        let section = rig.plugin.settings_sections().remove(0);
        assert_eq!((section.tab.as_str(), section.tab_title.as_str()), ("on_air", "On Air"));
        assert_eq!(rig.plugin.header_widget().unwrap().props["shown"], false);
        rig.ui("shown", vec![]);
        rig.watched(true);
        rig.later(2.0);
        assert_eq!(rig.props("header")["shown"], true);
        let p = rig.props(TAB);
        assert_eq!((p["state-text"].as_str(), p["state-kind"].as_str()), (Some("On air"), Some("status_err")));
        assert_eq!(p["url-text"], rig.plugin.url().as_str());
        assert!(p["qr-size"].as_u64().unwrap() > 20 && !p["qr-cells"].as_array().unwrap().is_empty());
        rig.ui("url-edited", vec![json!("ftp://nope")]);
        assert_eq!(rig.plugin.get_config()["webhook_url"], "ftp://nope");
        assert!(!rig.props(TAB)["url-problem"].as_str().unwrap().is_empty());
        rig.ui("method-picked", vec![json!(1)]);
        assert_eq!(rig.props(TAB)["on-placeholder"], "on_air=true");
        assert_eq!(rig.plugin.get_config()["webhook_method"], "GET");
        // The header's button opens the tab
        rig.plugin.on_ui(&mut rig.host, &UiEvent { ui: "header".into(), callback: "clicked".into(), args: vec![] });
        assert!(rig.host.calls.contains(&"open_settings on_air".to_string()));
    });
    crate::shared::tests::run_case("what_it_says_in_diagnostics", || {
        let rig = Rig::new(json!({"webhook_url": "http://hub.local/hook", "webhook_method": "GET"}));
        let d: std::collections::HashMap<_, _> = rig.plugin.diagnostics().into_iter().collect();
        assert_eq!((d["On Air"].as_str(), d["On Air when"].as_str()), ("off", "camera"));
        assert_eq!((d["On Air sign page"].as_str(), d["On Air webhook"].as_str()), ("on, port 7482", "set (GET)"));
    });
    crate::shared::tests::run_case("each_reset_puts_back_its_own_card_and_keeps_the_link_and_address", || {
        let mut r = Rig::new(json!({"trigger": "mic", "webhook_url": "http://hub.local/hook", "webhook_method": "GET", "webhook_on": "lit", "webhook_off": "dark"}));
        let token = r.plugin.token().to_string();
        assert!(r.plugin.sign_reset_shown() && r.plugin.webhook_reset_shown());
        r.ui("sign-reset-clicked", vec![]);
        let config = r.plugin.get_config();
        assert_eq!(config["trigger"], DEFAULT_TRIGGER);
        assert_eq!(config["webhook_method"], "GET", "the webhook card is not touched");
        assert!(!r.plugin.sign_reset_shown() && r.plugin.webhook_reset_shown());
        r.ui("webhook-reset-clicked", vec![]);
        let config = r.plugin.get_config();
        assert_eq!((config["webhook_method"].as_str(), config["webhook_on"].as_str(), config["webhook_off"].as_str()), (Some("POST"), Some(""), Some("")));
        assert_eq!(config["webhook_url"], "http://hub.local/hook");
        assert_eq!(r.plugin.token(), token);
        assert!(!r.plugin.webhook_reset_shown());
        assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props on_air") && c.contains("\"webhook-reset-shown\":false")));
        assert!(r.host.calls.iter().any(|c| c == "schedule_save"));
    });
    crate::shared::tests::run_case("the_declared_settings_round_trip", || {
        let mut r = Rig::new(json!({}));
        telescope_core::testing::settings_round_trip(&mut r.plugin, &mut r.host);
    });
}

#[test]
fn quitting_turns_light_off_and_waits_for_in_flight_off() {
    crate::shared::tests::run_case("quitting_while_on_air_turns_the_light_off", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.watched(true);
        rig.later(2.0);
        rig.bodies();
        rig.sent.lock().unwrap().clear();
        rig.plugin.shutdown(&mut rig.host);
        assert_eq!(rig.sent.lock().unwrap().iter().map(|r| r.body.clone().unwrap()).collect::<Vec<_>>(), [b"{\"on_air\": false}".to_vec()]);
        assert_eq!(rig.web.served.lock().unwrap()[0].stopped.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(rig.tags().last().map(String::as_str), Some("quit"));

        // A hub that doesn't answer is given three seconds and no more
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.watched(true);
        rig.later(2.0);
        rig.bodies();
        rig.hold.store(true, Ordering::SeqCst);
        let started = Instant::now();
        rig.plugin.shutdown(&mut rig.host);
        assert!((2.9..3.5).contains(&started.elapsed().as_secs_f64()), "{:?}", started.elapsed());
        rig.hold.store(false, Ordering::SeqCst);
    });
    crate::shared::tests::run_case("quitting_off_air_sends_nothing", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.bodies();
        rig.sent.lock().unwrap().clear();
        rig.plugin.shutdown(&mut rig.host);
        assert_eq!(rig.sent_count(), 0);

        // Nor does it wait for an off still on its way
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.hold.store(true, Ordering::SeqCst);
        rig.ui("test-clicked", vec![json!(false)]);
        let started = Instant::now();
        rig.plugin.shutdown(&mut rig.host);
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        rig.hold.store(false, Ordering::SeqCst);
    });
    crate::shared::tests::run_case("quitting_after_a_test_turned_the_light_on_sends_a_final_off", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.bodies();
        rig.ui("test-clicked", vec![json!(true)]);
        rig.bodies();
        rig.sent.lock().unwrap().clear();
        rig.plugin.shutdown(&mut rig.host);
        assert_eq!(rig.bodies(), ["{\"on_air\": false}"]);
    });
}

#[test]
fn quitting_waits_and_retries_failed_or_pending_off() {
    crate::shared::tests::run_case("quitting_while_the_off_request_is_still_going_out_waits_for_it", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.watched(true);
        rig.later(2.0);
        rig.bodies();
        rig.sent.lock().unwrap().clear();
        // Off air, with its webhook held up by a slow hub
        rig.hold.store(true, Ordering::SeqCst);
        rig.plugin.on_event(&mut rig.host, &Event::CameraWatched { watched: false });
        *rig.now.lock().unwrap() += 30.0;
        rig.plugin.on_event(&mut rig.host, &Event::TimerFired { owner: NAME.into(), token: "settle".into() });
        assert!(!rig.plugin.on());
        // The off request has to be on its way before quitting, or the quit one would only replace it while it waits for the thread
        let waited = Instant::now();
        while rig.sent.lock().unwrap().is_empty() && waited.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let release = rig.hold.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            release.store(false, Ordering::SeqCst);
        });
        let started = Instant::now();
        rig.plugin.shutdown(&mut rig.host);
        assert!(started.elapsed() >= Duration::from_millis(250), "{:?}", started.elapsed());
        assert_eq!(rig.sent.lock().unwrap().len(), 1, "the off request that was going out is not sent twice");
    });
    crate::shared::tests::run_case("quitting_while_the_off_request_fails_sends_it_once_more", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.watched(true);
        rig.later(2.0);
        rig.bodies();
        rig.sent.lock().unwrap().clear();
        rig.hold.store(true, Ordering::SeqCst);
        rig.refuse.store(true, Ordering::SeqCst);
        rig.plugin.on_event(&mut rig.host, &Event::CameraWatched { watched: false });
        *rig.now.lock().unwrap() += 30.0;
        rig.plugin.on_event(&mut rig.host, &Event::TimerFired { owner: NAME.into(), token: "settle".into() });
        let waited = Instant::now();
        while rig.sent.lock().unwrap().is_empty() && waited.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let release = rig.hold.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            release.store(false, Ordering::SeqCst);
        });
        rig.plugin.shutdown(&mut rig.host);
        assert_eq!(rig.sent.lock().unwrap().len(), 2, "the failed off request and one more");
    });
    crate::shared::tests::run_case("quitting_with_a_failure_waiting_to_be_retried_still_turns_the_light_off", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.answered("Connection refused");
        rig.bodies();
        rig.sent.lock().unwrap().clear();
        rig.plugin.shutdown(&mut rig.host);
        assert_eq!(rig.sent_count(), 1);
    });
}

#[test]
fn webhook_retry_backoff_and_new_address_handling() {
    crate::shared::tests::run_case("a_failed_state_is_sent_again_with_backoff_until_it_works", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        let tag = rig.plugin.state_tag();
        let mut delays = Vec::new();
        for _ in 0..6 {
            rig.answered("Connection refused");
            delays.push(rig.retry_timer().unwrap() / 1000);
            rig.fire_retry(); // the retry goes out
            assert_eq!(rig.plugin.state_tag(), tag, "always the same change, sent again");
        }
        assert_eq!(delays, [5, 15, 60, 300, 300, 300]);
        assert_eq!(rig.sent_count(), 7);
        assert_eq!(rig.tags(), vec![tag; 7]); // always the same change, sent again
        rig.answered("");
        assert!(rig.retry_timer().is_none() && rig.issue().is_none());
    });
    crate::shared::tests::run_case("a_new_address_is_tried_right_away_and_ends_the_failure_before_it", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://old.local/hook", "webhook_on": "on", "webhook_off": "off"}));
        rig.answered("Connection refused");
        assert!(rig.issue().is_some() && rig.retry_timer() == Some(5000));
        rig.ui("url-edited", vec![json!("http://hub.local/hook")]);
        // Once typing has stopped, not on each key
        assert_eq!(rig.sent_count(), 1);
        rig.fire_url();
        assert_eq!((rig.sent_count(), rig.sent.lock().unwrap()[1].url.as_str()), (2, "http://hub.local/hook"));
        assert!(rig.retry_timer().is_none() && rig.issue().is_none());
        rig.answered("");
        assert!(rig.issue().is_none() && rig.retry_timer().is_none());
    });
    crate::shared::tests::run_case("an_address_entered_while_on_air_gets_the_state_it_missed", || {
        let mut rig = Rig::new(json!({"webhook_on": "on", "webhook_off": "off"}));
        rig.watched(true);
        rig.later(2.0);
        assert!(rig.plugin.on() && rig.sent_count() == 0);
        rig.ui("url-edited", vec![json!("http://hub.local/hook")]);
        rig.ui("url-edited", vec![json!("http://hub.local/hook2")]);
        rig.fire_url();
        assert_eq!(rig.bodies(), ["on"]);
        // Typing it again changes nothing
        rig.host.scheduled.clear();
        rig.ui("url-edited", vec![json!("http://hub.local/hook2")]);
        assert!(rig.url_timer().is_none());
    });
    crate::shared::tests::run_case("a_newer_change_replaces_the_retries", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        let old = rig.plugin.state_tag();
        rig.answer(&old, "Connection refused");
        assert!(rig.retry_timer().is_some());
        rig.watched(true);
        rig.later(2.0);
        assert!(rig.retry_timer().is_none() && rig.plugin.state_tag() != old);
        rig.answer(&old, "Connection refused"); // a late answer about the old one changes nothing
        assert!(rig.retry_timer().is_none());
    });
}

#[test]
fn address_clearing_editing_and_half_typed_guards() {
    crate::shared::tests::run_case("an_address_that_stops_being_usable_before_its_try_is_not_tried", || {
        let mut rig = Rig::new(json!({}));
        rig.ui("url-edited", vec![json!("http://hub.local/hook")]);
        rig.ui("url-edited", vec![json!("")]);
        assert!(rig.url_timer().is_none());
    });
    crate::shared::tests::run_case("clearing_the_address_ends_the_retries_and_the_banner", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.answered("Connection refused");
        assert!(rig.issue().is_some() && rig.retry_timer().is_some());
        rig.ui("url-edited", vec![json!("")]);
        assert!(rig.issue().is_none() && rig.retry_timer().is_none());
        assert_eq!(rig.plugin.diagnostics()[3].1, "not set");
    });
    crate::shared::tests::run_case("a_late_failure_after_the_address_was_cleared_brings_back_no_banner_or_retry", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        let old = rig.plugin.state_tag();
        rig.ui("url-edited", vec![json!("")]);
        rig.answer(&old, "Connection refused");
        assert!(rig.issue().is_none() && rig.retry_timer().is_none());
    });
    crate::shared::tests::run_case("an_address_half_typed_is_a_problem_not_a_crash", || {
        let mut rig = Rig::new(json!({}));
        rig.ui("url-edited", vec![json!("http://[")]);
        assert!(!rig.plugin.webhook_ready());
        assert!(!rig.props(TAB)["url-problem"].as_str().unwrap().is_empty());
    });
    crate::shared::tests::run_case("editing_the_address_while_a_retry_waits_sends_once_when_the_box_is_quiet", || {
        let mut rig = Rig::new(json!({"webhook_url": "http://hub.local/hook"}));
        rig.answered("Connection refused");
        assert!(rig.retry_timer().is_some());
        let before = rig.sent_count();
        rig.ui("url-edited", vec![json!("http://hub.local/hook2")]);
        assert!(rig.retry_timer().is_none(), "the old retry doesn't go to the address as typed so far");
        assert_eq!(rig.sent_count(), before);
        rig.fire_url();
        assert_eq!(rig.sent_count(), before + 1);
    });
}

