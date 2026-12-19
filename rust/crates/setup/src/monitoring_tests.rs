//! Tests for the Monitoring plugin.

use super::*;
use telescope_core::host::BackgroundStream;
use telescope_core::testing::FakeHost;

struct Rig {
    plugin: MonitoringPlugin,
    host: FakeHost,
}

impl Rig {
    fn new() -> Rig {
        let mut host = FakeHost::new();
        host.focused = Some("phone-a".into());
        let mut plugin = MonitoringPlugin::new();
        plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
        Rig { plugin, host }
    }

    fn start(&mut self, url: &str) {
        let stream = StreamInfo { source_id: "phone-a".into(), url: url.into(), session: 0 };
        self.plugin.on_stream_start(&mut self.host, &stream);
    }

    fn check(&mut self, level: i64, charging: bool, temp: f64) {
        self.plugin.check_alerts(&mut self.host, level, charging, temp);
    }

    fn event(&mut self, e: Event) {
        self.plugin.on_event(&mut self.host, &e);
    }

    /// Whether a stop was asked for since the stream started, as the Python host's is_streaming() turned false.
    fn stopped(&self) -> Vec<String> {
        self.host.calls.iter().filter(|c| c.starts_with("stop_stream")).cloned().collect()
    }

    fn saves(&self) -> usize {
        self.host.calls.iter().filter(|c| *c == "schedule_save").count()
    }

    fn streaming(&mut self) {
        self.host.streaming = true;
        self.host.calls.clear();
    }

    fn behind(&mut self, sid: &str, name: &str) {
        self.host.background = vec![BackgroundStream { source_id: sid.into(), name: name.into(), session: 1 }];
    }

    fn other(&mut self, sid: &str, state: Value) {
        self.event(Event::PhonePolled { source_id: sid.into(), session: 1, shown: false, state });
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: callback.into(), args });
    }
}

#[test]
fn the_card_is_greyed_out_until_a_phone_is_paired() {
    let mut host = FakeHost::new();
    let mut plugin = MonitoringPlugin::new();
    assert_eq!(plugin.card().unwrap().ui.props["active"], json!(false));
    plugin.on_event(&mut host, &Event::PhonesChanged { count: 1 });
    assert_eq!(plugin.card().unwrap().ui.props["active"], json!(true));
    // Stream output's half of this test is in its tests.rs. A source that isn't a phone takes the card away
    plugin.on_event(&mut host, &Event::SourceSelected { source_id: "browser:1".into() });
    assert_eq!(plugin.card().unwrap().ui.props["phone-only-hidden"], json!(true));
}

#[test]
fn threshold_changes_defaults_clamping_and_odd_saved_values() {
    let mut r = Rig::new();
    let before = r.saves();
    r.ui("batt-moved", vec![json!(30.0)]);
    r.ui("temp-moved", vec![json!(50.0)]);
    assert_eq!(r.saves(), before + 2, "slider changes save");
    assert_eq!((r.plugin.battery_alert, r.plugin.temp_alert), (30, 50));
    r.ui("batt-moved", vec![json!(200)]);
    assert_eq!(r.plugin.battery_alert, 95, "held to the bar's range");
    r.ui("temp-moved", vec![json!(1)]);
    assert_eq!(r.plugin.temp_alert, 35);

    // Defaults and round-trip with type rejection
    let mut r = Rig::new();
    assert_eq!(r.plugin.get_config(), json!({"battery_alert": 20, "temp_alert": 45, "battery_notify": true,
                                             "battery_stop": false, "temp_notify": true, "temp_stop": false}));
    let cfg = json!({"battery_alert": 30, "temp_alert": 50, "battery_notify": false, "battery_stop": true, "temp_notify": false, "temp_stop": true});
    r.plugin.set_config(&cfg).unwrap();
    assert_eq!(r.plugin.get_config(), cfg);
    r.plugin.set_config(&json!({"battery_alert": 30, "temp_alert": 50, "battery_stop": "yes", "temp_notify": 0})).unwrap();
    assert_eq!(r.plugin.get_config()["battery_stop"], json!(false));
    assert_eq!(r.plugin.get_config()["temp_notify"], json!(true));

    // Odd saved values & huge clamping
    let mut p = MonitoringPlugin::new();
    p.set_config(&json!({"battery_alert": "  40 ", "temp_alert": 100})).unwrap();
    assert_eq!((p.battery_alert, p.temp_alert), (40, 65));
    p.set_config(&json!({"battery_alert": 0, "temp_alert": true})).unwrap();
    assert_eq!((p.battery_alert, p.temp_alert), (40, 35), "0 is skipped, True is 1");
    assert!(p.set_config(&json!({"battery_alert": "lots"})).is_err());

    let t = Thresholds::from_saved(&json!({"battery_alert": 4_000_000_000_000_i64, "temp_alert": -5}));
    assert_eq!((t.battery_alert, t.temp_alert), (95, 35));
    assert_eq!(Thresholds::from_saved(&json!({"battery_alert": u64::MAX})).battery_alert, 95, "so battery_alert + 5 can't overflow");
}

#[test]
fn monitoring_stream_lifecycle() {
    let mut r = Rig::new();
    r.plugin.warned = Warned { batt: true, temp: true, last: None };
    r.start("url");
    assert!(r.plugin.polling && r.host.scheduled.iter().any(|(ms, t)| *ms == POLL_MS && t == POLL));
    assert!(!r.plugin.warned.batt && !r.plugin.warned.temp);

    r.plugin.on_stream_stop(&mut r.host);
    assert!(!r.plugin.polling && r.host.scheduled.is_empty());
    assert!(r.plugin.shown.is_none());
    assert_eq!(r.plugin.battery.value, "-");
    assert_eq!(r.plugin.temp.value, "-");
}

#[test]
fn rewarning_suppressed_on_reconnect_handover_and_tile_switch() {
    // Same stream reconnects
    let mut r = Rig::new();
    r.start("url");
    r.check(10, false, 30.0);
    r.start("url");
    r.check(10, false, 30.0);
    assert_eq!(r.host.notifications.len(), 1, "reconnect");

    // Route handover
    let mut r = Rig::new();
    r.start("https://192.168.1.5:8080/v1/video.h264");
    r.check(15, false, 30.0);
    r.start("https://127.0.0.1:41000/v1/video.h264");
    assert_eq!(r.plugin.shown.as_deref(), Some("https://127.0.0.1:41000/v1/video.h264"));
    r.check(10, false, 30.0);
    assert_eq!(r.host.notifications.len(), 1, "route handover");

    // Handover behind the panels
    let mut r = Rig::new();
    r.streaming();
    r.start("https://192.168.1.5:8080/v1/video.h264");
    r.check(15, false, 30.0);
    r.plugin.on_focus_lost(&mut r.host);
    r.plugin.on_focus_gained(&mut r.host, &StreamInfo { source_id: "phone-a".into(), url: "https://127.0.0.1:41000/v1/video.h264".into(), session: 0 });
    r.check(10, false, 30.0);
    assert_eq!(r.host.notifications.len(), 1, "background handover");

    // Tile switch and back
    let mut r = Rig::new();
    r.streaming();
    r.start("url");
    r.check(10, false, 30.0);
    r.plugin.on_focus_lost(&mut r.host);
    assert!(r.plugin.polling, "still watching from behind");
    r.plugin.on_focus_gained(&mut r.host, &StreamInfo { source_id: "phone-a".into(), url: "url".into(), session: 0 });
    r.check(10, false, 30.0);
    assert_eq!(r.host.notifications.len(), 1, "tile switch");
}

#[test]
fn rewarning_fires_afresh_after_stop_or_restart_including_background() {
    // Restarted behind panels before focus returns
    let mut r = Rig::new();
    r.streaming();
    r.start("url");
    r.check(10, false, 30.0);
    r.plugin.on_focus_lost(&mut r.host);
    r.plugin.on_focus_gained(&mut r.host, &StreamInfo { source_id: "phone-a".into(), url: "url".into(), session: 1 });
    r.check(10, false, 30.0);
    assert_eq!(r.host.notifications.len(), 2, "restarted behind panels");

    // Explicit stop and new start
    let mut r = Rig::new();
    r.start("url");
    r.check(15, false, 30.0);
    r.plugin.on_stream_stop(&mut r.host);
    r.start("url");
    r.check(10, false, 30.0);
    assert_eq!(r.host.notifications.len(), 2, "stop then start");

    // Ended while another stream continues, then focused again
    let mut r = Rig::new();
    r.streaming();
    r.start("url");
    r.check(10, false, 30.0);
    r.plugin.on_stream_stop(&mut r.host);
    assert!(r.plugin.polling);
    r.plugin.on_focus_gained(&mut r.host, &StreamInfo { source_id: "phone-a".into(), url: "url".into(), session: 0 });
    r.check(10, false, 30.0);
    assert_eq!(r.host.notifications.len(), 2, "ended then focused");

    // Background stream restarted behind the panels: stale session dropped, new session warns
    let mut r = Rig::new();
    r.streaming();
    r.behind("other", "Pixel");
    let low = json!({"battery": 5, "charging": false, "battery_temp_c": 25.0});
    r.other("other", low.clone());
    assert_eq!(r.host.notifications.len(), 1);
    r.other("other", low.clone());
    assert_eq!(r.host.notifications.len(), 1, "said once");
    r.host.background[0].session = 2;
    r.plugin.others.clear();
    r.event(Event::PhonePolled { source_id: "other".into(), session: 1, shown: false, state: low.clone() });
    assert_eq!(r.host.notifications.len(), 1, "a reading from before the restart is dropped");
    r.event(Event::PhonePolled { source_id: "other".into(), session: 2, shown: false, state: low });
    assert_eq!(r.host.notifications.len(), 2, "the restarted stream's own warning");
}

#[test]
fn monitoring_watches_a_stream_behind_the_panels_by_its_own_settings() {
    let mut r = Rig::new();
    r.streaming();
    r.behind("phone-b", "Pixel");
    r.host.device_configs.insert(("phone-b".into(), NAME.into()), json!({"battery_alert": 10, "temp_stop": true, "battery_stop": "yes"}));
    r.other("phone-b", json!({"battery": 15, "charging": false, "battery_temp_c": 30}));
    assert!(r.host.notifications.is_empty()); // 15% is fine by its own 10% threshold
    r.other("phone-b", json!({"battery": 50, "charging": true, "battery_temp_c": 50}));
    assert_eq!(r.host.notifications, vec![("Telescope - Phone Running Hot".to_string(),
                                           "Pixel: temperature is 50.0 °C. Stopped streaming to let the phone cool down.".to_string(), false)]);
    assert_eq!(r.stopped(), vec!["stop_stream Some(\"phone-b\")"]); // that one, not the one on screen

    r.host.background.clear(); // stopped meanwhile: a late reading is dropped
    r.other("phone-b", json!({"battery": 1, "charging": false, "battery_temp_c": 60}));
    assert_eq!(r.host.notifications.len(), 1);
}

#[test]
fn invalid_and_valid_battery_readings() {
    let mut r = Rig::new();
    for state in [
        json!({"battery": "full", "battery_temp_c": null}),
        json!({"battery_temp_c": 99}),
        json!({"cameras": []}),
        json!(null),
    ] {
        r.event(Event::PhoneStateUpdated { state: state.clone() });
        assert_eq!(r.plugin.battery.value, "-", "ignored invalid state: {state}");
    }
    r.event(Event::PhoneStateUpdated { state: json!({"battery": 80}) });
    assert_eq!(r.plugin.battery.value, "80%");
    assert_eq!(reading(&json!({"battery": 80})), Some((80, true, 0.0)));
}

#[test]
fn display_colours_and_live_bars() {
    for (level, charging, temp, batt, heat) in [
        (10, false, 50.0, "status_err", "status_err"),
        (25, false, 42.0, "status_warn", "status_warn"),
        (80, false, 30.0, "status_ok", "status_ok"),
        (10, true, 30.0, "status_ok", "status_ok"),
    ] {
        let mut r = Rig::new();
        r.plugin.update_display(&mut r.host, level, charging, temp);
        assert_eq!(r.plugin.battery.kind, batt);
        assert_eq!(r.plugin.temp.kind, heat);
        assert_eq!(r.plugin.battery.value, format!("{level}%"));
        assert_eq!(r.plugin.battery.note, if charging { "Charging" } else { "" });
        assert_eq!(r.plugin.temp.value, format!("{temp:.1} °C"));
    }

    let mut r = Rig::new();
    let none = r.plugin.props();
    assert_eq!((none["battery-has-level"].clone(), none["temp-has-level"].clone(), none["battery-value"].clone()), (json!(false), json!(false), json!("-")));
    r.plugin.update_display(&mut r.host, 74, true, 38.5);
    let p = r.plugin.props();
    assert_eq!((p["battery-level"].clone(), p["battery-has-level"].clone(), p["battery-icon"].clone()), (json!(74), json!(true), json!("battery-charging")));
    assert_eq!((p["temp-level"].clone(), p["temp-has-level"].clone(), p["temp-value"].clone()), (json!(38.5), json!(true), json!("38.5 °C")));
    assert_eq!((p["batt-alert"].clone(), p["temp-alert"].clone()), (json!(20), json!(45)));
    r.plugin.on_stream_stop(&mut r.host);
    assert_eq!(r.plugin.props()["battery-has-level"], json!(false), "no stream, no reading: the bar stays, empty");
}

#[test]
fn monitoring_alerts_once_then_rearm_after_hysteresis() {
    let mut r = Rig::new();
    r.check(20, false, 45.0);
    r.check(10, false, 50.0);
    assert_eq!(r.host.notifications.len(), 2);
    assert!(r.host.notifications[0].0.contains("Low Battery"));
    assert!(r.host.notifications[1].0.contains("Running Hot"));

    r.check(26, false, 39.9);
    assert!(!r.plugin.warned.batt && !r.plugin.warned.temp);
    r.check(20, false, 45.0);
    assert_eq!(r.host.notifications.len(), 4);
}

#[test]
fn charging_battery_alert_rules() {
    // Charging suppresses initial low battery, rising, and plateau; falling on charger alerts
    for (name, levels, expect_alert) in [
        ("single low while charging", vec![5], false),
        ("rising while charging", vec![15, 18, 22], false),
        ("plateau while charging", vec![15, 15, 15], false),
        ("falling while charging", vec![25, 19], true),
    ] {
        let mut r = Rig::new();
        for level in levels {
            r.check(level, true, 20.0);
        }
        assert_eq!(!r.host.notifications.is_empty(), expect_alert, "{name}");
        if expect_alert {
            assert_eq!(r.host.notifications.len(), 1, "{name}");
            assert!(r.host.notifications[0].0.contains("Low Battery"), "{name}");
            assert!(r.host.notifications[0].1.contains("plugged in"), "{name}");
        }
    }
}

#[test]
fn monitoring_drops_a_reading_from_a_stream_that_ended() {
    // The window drops a state read before a restart that lands after it (apply_state's session check); what reaches here
    // as another stream's state is dropped once that stream isn't behind the panels any more
    let mut r = Rig::new();
    r.start("url");
    r.other("phone-old", json!({"battery": 3, "charging": false}));
    assert!(r.plugin.battery.value == "-" && r.host.notifications.is_empty());
    r.event(Event::PhoneStateUpdated { state: json!({"battery": 60, "charging": false}) });
    assert_eq!(r.plugin.battery.value, "60%");
}

#[test]
fn auto_stop_for_battery_heat_and_restart() {
    // Low battery only stops when asked
    let mut r = Rig::new();
    r.streaming();
    r.check(10, false, 30.0);
    assert!(r.stopped().is_empty() && r.host.notifications.len() == 1, "battery alert without stop");
    r.plugin.set_switch(&mut r.host, "batt-stop", true);
    r.check(10, false, 30.0);
    assert_eq!(r.stopped(), vec!["stop_stream None"]);
    assert_eq!(r.host.notifications.last().unwrap().1, "Phone battery is at 10%. Stopped streaming.");

    // Heat only stops when asked
    let mut r = Rig::new();
    r.streaming();
    r.plugin.set_switch(&mut r.host, "batt-stop", true);
    r.check(80, false, 50.0);
    assert!(r.stopped().is_empty(), "batt-stop stays out of heat");
    r.plugin.set_switch(&mut r.host, "temp-stop", true);
    r.check(80, false, 50.0);
    assert_eq!(r.stopped().len(), 1);
    assert!(r.host.notifications.last().unwrap().1.contains("Stopped streaming"));

    // Stops again after a restart past the limit
    let mut r = Rig::new();
    r.plugin.set_switch(&mut r.host, "temp-stop", true);
    for n in 0..2 {
        r.streaming();
        r.start(&format!("url-{n}"));
        r.check(80, false, 50.0);
        assert_eq!(r.stopped().len(), 1, "restart round {n}");
        r.host.streaming = false;
        r.plugin.on_stream_stop(&mut r.host);
    }
}

#[test]
fn auto_stop_banner_and_start_anyway_isolation() {
    // Shown stream: banner explains why, Start anyway bypasses until charged past limit
    let mut r = Rig::new();
    r.streaming();
    r.plugin.set_switch(&mut r.host, "batt-notify", false);
    r.plugin.set_switch(&mut r.host, "batt-stop", true);
    r.start("url");
    r.check(15, false, 30.0);
    let (key, issue) = r.host.issues.last().unwrap().clone();
    assert_eq!(key, "stopped:phone-a");
    assert!(issue.title == "The phone's battery is at 15%" && issue.text.contains("20%"));
    assert_eq!(issue.actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Start anyway"]);
    let IssueDoes::StartAgain { source_id, before } = &issue.actions[0].does else { panic!("starts again") };
    assert_eq!(source_id.as_deref(), Some("phone-a"));
    r.plugin.on_issue_action(&mut r.host, &key, before.as_deref().unwrap());

    r.streaming();
    r.host.streaming = false;
    r.plugin.on_stream_stop(&mut r.host);
    r.streaming();
    r.start("url-2");
    r.check(14, false, 30.0);
    assert!(r.stopped().is_empty(), "start anyway keeps going");
    r.check(30, true, 30.0);
    r.check(15, false, 30.0);
    assert_eq!(r.stopped().len(), 1, "charged past limit rearms stop");

    // Background stream: Start anyway for heat still stops for battery
    let mut r = Rig::new();
    r.streaming();
    r.behind("phone-b", "Pixel");
    r.host.device_configs.insert(("phone-b".into(), NAME.into()), json!({"temp_stop": true, "battery_stop": true}));
    r.other("phone-b", json!({"battery": 80, "charging": false, "battery_temp_c": 50}));
    let (key, issue) = r.host.issues.last().unwrap().clone();
    assert!(issue.title == "Pixel is at 50.0 °C" && issue.text.contains("45 °C"));
    let IssueDoes::StartAgain { source_id, before } = &issue.actions[0].does else { panic!("starts again") };
    assert_eq!(source_id.as_deref(), Some("phone-b"));
    r.plugin.on_issue_action(&mut r.host, &key, before.as_deref().unwrap());
    r.streaming();
    r.other("phone-b", json!({"battery": 80, "charging": false, "battery_temp_c": 50}));
    assert!(r.stopped().is_empty(), "heat bypassed");
    r.other("phone-b", json!({"battery": 10, "charging": false, "battery_temp_c": 50}));
    assert_eq!(r.stopped(), vec!["stop_stream Some(\"phone-b\")"]);
}

#[test]
fn auto_stop_quiet_and_charging_rules() {
    // Stops quietly with notify off
    let mut r = Rig::new();
    r.streaming();
    r.plugin.set_switch(&mut r.host, "batt-notify", false);
    r.plugin.set_switch(&mut r.host, "temp-notify", false);
    r.plugin.set_switch(&mut r.host, "batt-stop", true);
    r.check(10, false, 50.0);
    assert!(r.stopped().len() == 1 && r.host.notifications.is_empty(), "quiet stop");

    // Charging and rising never stops, falling on charger does
    let mut r = Rig::new();
    r.streaming();
    r.plugin.set_switch(&mut r.host, "batt-stop", true);
    r.check(10, true, 30.0);
    r.check(12, true, 30.0);
    assert!(r.stopped().is_empty(), "rising on charger");
    r.check(11, true, 30.0);
    assert_eq!(r.stopped().len(), 1, "falling on charger");
}

#[test]
fn monitoring_poll_starts_daemon_fetch_thread() {
    // In place of a thread per stream: each phone stream is asked for its state, the shown one only while there is one
    let mut r = Rig::new();
    r.host.streaming = true;
    r.start("url");
    r.behind("phone-b", "Pixel");
    r.event(Event::TimerFired { owner: NAME.into(), token: POLL.into() });
    let asked: Vec<&String> = r.host.calls.iter().filter(|c| c.starts_with("request_phone_state")).collect();
    assert_eq!(asked, ["request_phone_state None", "request_phone_state Some(\"phone-b\")"]);
    assert!(r.plugin.polling, "polls again in 15 s");

    r.plugin.on_focus_lost(&mut r.host);
    r.host.background.clear();
    r.host.calls.clear();
    r.event(Event::TimerFired { owner: NAME.into(), token: POLL.into() });
    assert!(!r.host.calls.iter().any(|c| c.starts_with("request_phone_state")));
}

#[test]
fn bus_state_update_and_preset_or_device_refresh() {
    let mut r = Rig::new();
    r.plugin.set_config(&json!({"battery_alert": 30, "temp_alert": 50})).unwrap();
    assert_eq!((r.plugin.get_config()["battery_alert"].clone(), r.plugin.get_config()["temp_alert"].clone()), (json!(30), json!(50)));
    r.event(Event::PhoneStateUpdated { state: json!({"battery": 29, "charging": false, "battery_temp_c": 49}) });
    assert_eq!(r.plugin.battery.value, "29%");
    assert_eq!(r.plugin.temp.value, "49.0 °C");

    r.host.calls.clear();
    r.plugin.apply_preset(&mut r.host, &json!({"battery_alert": 33})).unwrap();
    assert_eq!(r.plugin.battery_alert, 33);
    assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props card ") && c.contains("33")));
    r.host.calls.clear();
    r.plugin.on_profile_applied(&mut r.host);
    assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props card ")));
}

#[test]
fn reset_puts_the_alerts_back() {
    let mut r = Rig::new();
    r.ui("batt-moved", vec![json!(40)]);
    r.ui("temp-moved", vec![json!(55)]);
    r.ui("alert-toggled", vec![json!("batt-stop"), json!(true)]);
    assert!(r.plugin.reset_shown());
    r.ui("reset-clicked", vec![]);
    assert_eq!(r.plugin.get_config(), MonitoringPlugin::new().get_config());
    assert!(!r.plugin.reset_shown());
    assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"reset-shown\":false")));
    assert!(r.host.calls.iter().any(|c| c == "schedule_save"));
}

#[test]
fn the_declared_settings_round_trip() {
    let mut r = Rig::new();
    telescope_core::testing::settings_round_trip(&mut r.plugin, &mut r.host);
}

#[test]
fn forgetting_the_shown_stream_forgets_its_session_and_source() {
    let mut r = Rig::new();
    r.start("url");
    assert!(r.plugin.sid.is_some());
    r.plugin.on_stream_stop(&mut r.host);
    assert_eq!((r.plugin.shown_session, r.plugin.sid.clone()), (None, None));
}
