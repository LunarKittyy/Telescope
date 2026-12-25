//! Tests for the Camera card.

use super::*;
use telescope_core::testing::FakeHost;

struct Rig {
    cam: CameraControl,
    host: FakeHost,
}

impl Rig {
    /// A card with a phone paired, as the Python fixture's phones_changed(1).
    fn new() -> Rig {
        let mut r = Rig { cam: CameraControl::new(), host: FakeHost::new() };
        r.cam.on_event(&mut r.host, &Event::PhonesChanged { count: 1 });
        r.host.calls.clear();
        r
    }

    /// plugin._ctrl = ctrl: a stream to send to, without starting one.
    fn streaming(&mut self) {
        self.cam.stream = Some("url".into());
    }

    /// What the handlers queued goes to the host.
    fn flush(&mut self) {
        self.cam.refresh(&mut self.host);
    }

    fn sent(&self) -> Vec<Value> {
        self.host.calls.iter().filter_map(|c| c.strip_prefix("phone_control None ")).map(|b| serde_json::from_str(b).unwrap()).collect()
    }

    fn actions_sent(&self) -> Vec<String> {
        self.sent().iter().map(|b| b["action"].as_str().unwrap().to_string()).collect()
    }

    fn clear(&mut self) {
        self.host.calls.clear();
    }

    fn saves(&self) -> usize {
        self.host.calls.iter().filter(|c| *c == "schedule_save").count()
    }

    fn start(&mut self) {
        self.cam.on_stream_start(&mut self.host, &StreamInfo { source_id: String::new(), url: "url".into(), session: 0 });
    }

    fn gained(&mut self) {
        self.cam.on_focus_gained(&mut self.host, &StreamInfo { source_id: String::new(), url: "url".into(), session: 0 });
    }

    fn state(&mut self, state: Value) {
        self.cam.on_phone_state(&mut self.host, &state);
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.cam.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: callback.into(), args });
    }

    fn event(&mut self, event: Event) {
        self.cam.on_event(&mut self.host, &event);
    }

    fn props(&self) -> Value {
        self.cam.props()
    }

    fn modes(&self) -> Vec<String> {
        self.host.events.iter().filter_map(|e| match e { Event::FocusModeChanged { mode } => Some(mode.clone()), _ => None }).collect()
    }

    fn picked_modes(&self) -> Vec<String> {
        self.host.events.iter().filter_map(|e| match e { Event::FocusModePicked { mode } => Some(mode.clone()), _ => None }).collect()
    }

    fn focus_available(&self) -> Vec<bool> {
        self.host.events.iter().filter_map(|e| match e { Event::FocusPointAvailable { available } => Some(*available), _ => None }).collect()
    }

    fn meter_available(&self) -> Vec<bool> {
        self.host.events.iter().filter_map(|e| match e { Event::MeterPointAvailable { available } => Some(*available), _ => None }).collect()
    }
}

fn close(a: f64, b: f64, rel: f64) -> bool {
    (a - b).abs() <= rel * b.abs()
}

#[test]
fn the_card_is_greyed_out_until_a_phone_is_paired() {
    let mut r = Rig { cam: CameraControl::new(), host: FakeHost::new() };
    assert_eq!(r.props()["active"], false);
    r.event(Event::PhonesChanged { count: 1 });
    assert_eq!(r.props()["active"], true);
    r.event(Event::PhonesChanged { count: 0 });
    assert_eq!(r.props()["active"], false);
}

#[test]
fn derive_camera_control_view_returns_none_for_empty_state() {
    assert!(derive_camera_control_view(&json!({})).is_none());
    assert!(derive_camera_control_view(&Value::Null).is_none());
}

#[test]
fn derive_camera_control_view_maps_auto_and_manual_flags() {
    let view = derive_camera_control_view(&json!({"cameras": [], "auto": false, "wb_manual": true, "focus_mode": "manual"})).unwrap();
    assert!(view.manual_exposure && view.manual_wb && view.manual_focus);
}

#[test]
fn derive_camera_control_view_picks_current_camera_and_its_ranges() {
    let view = derive_camera_control_view(&json!({
        "cameras": [
            {"id": "0", "current": false, "aeCompMin": -8, "aeCompMax": 8},
            {"id": "1", "current": true, "aeCompMin": -3, "aeCompMax": 3, "aeCompStep": 0.5},
        ],
        "auto": true,
    })).unwrap();
    assert_eq!(view.current_camera.unwrap()["id"], "1");
    assert_eq!(view.ae_comp_range, (-3, 3));
    assert_eq!(view.ae_comp_step, 0.5);
}

#[test]
fn derive_camera_control_view_defaults_ae_range_without_current_camera() {
    let view = derive_camera_control_view(&json!({"cameras": [], "auto": true})).unwrap();
    assert!(view.current_camera.is_none());
    assert_eq!((view.ae_comp_range, view.ae_comp_step), ((-8, 8), 0.167));
}

#[test]
fn derive_camera_control_view_maps_nr_and_edge_mode_indices() {
    let view = derive_camera_control_view(&json!({"cameras": [], "auto": true, "nr_mode": 2, "edge_mode": 0})).unwrap();
    assert_eq!((view.nr_mode_index, view.edge_mode_index), (2, 0));
    // An unrecognized mode value falls back to index 1 ("Fast")
    assert_eq!(derive_camera_control_view(&json!({"cameras": [], "auto": true, "nr_mode": 99})).unwrap().nr_mode_index, 1);
}

#[test]
fn diopters_label() {
    // The phone's own focus number, since few phones get metres right
    for (d, expected) in [(0.0, "∞"), (0.004, "∞"), (0.5, "0.50"), (2.0, "2.00")] {
        assert_eq!(diopters_to_label(d), expected);
    }
}

#[test]
fn stream_start_pushes_all_default_settings() {
    let mut r = Rig::new();
    r.start();
    assert_eq!(r.actions_sent(), ["auto", "wb_auto", "ois", "focus_mode", "ae_comp", "nr_mode", "edge_mode", "black_level_lock"]);
    assert_eq!(r.props()["lens-placeholder"], "Loading lenses...");
}

#[test]
fn manual_handlers_send_controls_and_schedule_saves() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.set_exp(true);
    r.cam.on_exp_mode();
    let iso = r.cam.iso.get_value() as i64;
    let shutter = r.cam.shutter.get_value() as i64;
    r.cam.on_iso_changed(321.9);
    r.cam.on_shutter_changed(2_000_000.9);
    r.cam.set_wb_mode(true);
    r.cam.on_wb_mode();
    r.cam.on_wb_changed(6200);
    r.cam.on_tint_changed(25);
    r.flush();
    let actions = r.actions_sent();
    assert_eq!(r.sent()[..3], [
        json!({"action": "exposure_hold"}),
        json!({"action": "exposure", "iso": 321, "shutter": shutter}),
        json!({"action": "exposure", "iso": iso, "shutter": 2_000_000}),
    ]);
    assert_eq!(actions.iter().filter(|a| *a == "wb_kelvin").count(), 2, "the temperature and the tint");
    assert_eq!(actions.iter().filter(|a| *a == "wb_hold").count(), 1, "Manual freezes the white balance where it is");
    assert!(r.saves() >= 6);
}

#[test]
fn auto_mode_handlers_send_reset_commands() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.set_exp(false);
    r.cam.on_exp_mode();
    r.cam.set_wb_mode(false);
    r.cam.on_wb_mode();
    r.cam.focus.index = 0;
    r.cam.on_focus_mode();
    r.flush();
    assert_eq!(r.actions_sent(), ["auto", "wb_auto", "focus_mode"]);
    assert_eq!(r.sent().last().unwrap()["value"], "continuous");
}

#[test]
fn manual_controls_are_progressively_disclosed() {
    let mut r = Rig::new();
    let shown = |p: &Value| (p["show-manual-exposure"].clone(), p["show-manual-wb"].clone(), p["show-manual-focus"].clone());
    assert_eq!(shown(&r.props()), (json!(false), json!(false), json!(false)));
    r.ui("exposure-picked", vec![json!(1)]);
    r.ui("wb-picked", vec![json!(1)]);
    r.ui("focus-picked", vec![json!(2)]);
    assert_eq!(shown(&r.props()), (json!(true), json!(true), json!(true)));
}

#[test]
fn discrete_control_handlers_send_selected_values() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.on_ois(false);
    r.cam.on_ae_comp_changed(3);
    r.cam.on_nr_mode_changed(2);
    r.cam.on_edge_mode_changed(0);
    r.cam.on_bll_changed(true);
    r.cam.on_torch_toggled(true);
    r.flush();
    assert_eq!(r.sent(), [
        json!({"action": "ois", "value": "0"}),
        json!({"action": "ae_comp", "value": 3}),
        json!({"action": "nr_mode", "value": 2}),
        json!({"action": "edge_mode", "value": 0}),
        json!({"action": "black_level_lock", "value": "1"}),
        json!({"action": "torch", "value": "1"}),
    ]);
    assert_eq!(r.saves(), 5); // torch is intentionally live-only, not persisted
}

#[test]
fn phone_state_populates_camera_capabilities_and_controls() {
    let mut r = Rig::new();
    r.state(json!({
        "cameras": [{
            "id": "tele", "label": "Tele", "current": true, "isoMin": 100, "isoMax": 1600, "shutterMinNs": 200_000,
            "shutterMaxNs": 500_000_000, "supportsManualSensor": true, "supportsManualWB": true, "supportsManualFocus": true,
            "minFocusDistance": 5.0, "supportsFlash": true, "hasOis": false, "hwLevel": "FULL", "aeCompMin": -3, "aeCompMax": 4,
            "aeCompStep": 0.5,
        }],
        "auto": false, "iso": 400, "shutter_ns": 10_000_000, "wb_manual": true, "ois": false, "focus_mode": "manual",
        "focus_distance": 2.5, "ae_comp": 2, "nr_mode": 2, "edge_mode": 0, "black_level_lock": true, "torch": true,
    }));
    let c = &r.cam;
    assert_eq!(c.lenses.checked, Some(0));
    assert!(c.manual_exp && c.manual_wb && c.manual_focus);
    assert!(close(c.iso.get_value(), 400.0, 0.01));
    assert!(close(c.shutter.get_value(), 10_000_000.0, 0.01));
    assert_eq!((c.ae.min, c.ae.max), (-3, 4));
    assert_eq!(c.ae_text, "+1.0 EV");
    assert_eq!(c.focus_slider.value, 500);
    assert!(!c.ois.enabled && c.torch.enabled);
    assert_eq!(c.info_text, "Full manual control");
}

#[test]
fn a_poll_that_finds_the_exposure_changed_updates_the_card_and_one_that_doesnt_leaves_it() {
    let mut r = Rig::new();
    let phone = |auto: bool, iso: i64, shutter: i64| json!({
        "cameras": [{"id": "wide", "current": true, "isoMin": 100, "isoMax": 1600, "shutterMinNs": 200_000, "shutterMaxNs": 500_000_000, "supportsManualSensor": true}],
        "auto": auto, "iso": iso, "shutter_ns": shutter,
    });
    let poll = |state: Value, shown: bool| Event::PhonePolled { source_id: String::new(), session: 1, shown, state };
    r.state(phone(true, 0, 0));
    assert!(!r.cam.manual_exp);
    // Match put the phone on a manual exposure: the card follows
    r.event(poll(phone(false, 640, 8_000_000), true));
    assert!(r.cam.manual_exp, "the card shows manual now");
    assert!(close(r.cam.iso.get_value(), 640.0, 0.01) && close(r.cam.shutter.get_value(), 8_000_000.0, 0.01));
    // the same exposure again changes nothing, even with a value the card was moved to meanwhile
    r.cam.iso.set_value(900.0);
    r.event(poll(phone(false, 640, 8_000_000), true));
    assert!(close(r.cam.iso.get_value(), 900.0, 0.01), "a poll with nothing new doesn't reload the card");
    // and a stream behind the panels isn't the card's
    r.event(poll(phone(false, 100, 1_000_000), false));
    assert!(close(r.cam.iso.get_value(), 900.0, 0.01));
}

#[test]
fn a_poll_answer_cannot_put_the_card_back_after_a_newer_edit_of_its_own() {
    let mut r = Rig::new();
    r.streaming();
    let phone = |iso: i64| json!({
        "cameras": [{"id": "wide", "current": true, "isoMin": 100, "isoMax": 1600, "shutterMinNs": 200_000, "shutterMaxNs": 500_000_000, "supportsManualSensor": true}],
        "auto": false, "iso": iso, "shutter_ns": 8_000_000,
    });
    let poll = |iso: i64| Event::PhonePolled { source_id: String::new(), session: 1, shown: true, state: phone(iso) };
    r.state(phone(100));
    // the person picks 400 and the poll that was asked for while it was 200 answers after
    assert!(r.cam.set_dial_value(true, 400.0));
    r.event(poll(200));
    assert!(close(r.cam.iso.get_value(), 400.0, 0.01), "the answer from before the edit doesn't roll it back");
    // a while later the same answer is news again: Match (or another card) really changed the phone
    r.cam.last_edit = Some(std::time::Instant::now() - POLL_QUIET - std::time::Duration::from_millis(100));
    r.event(poll(200));
    assert!(close(r.cam.iso.get_value(), 200.0, 0.01), "once the quiet is over the card follows the phone again");
}

#[test]
fn a_poll_answer_dropped_for_the_quiet_is_asked_for_again_once_it_is_over() {
    let mut r = Rig::new();
    r.streaming();
    let phone = |iso: i64| json!({
        "cameras": [{"id": "wide", "current": true, "isoMin": 100, "isoMax": 1600, "shutterMinNs": 200_000, "shutterMaxNs": 500_000_000, "supportsManualSensor": true}],
        "auto": false, "iso": iso, "shutter_ns": 8_000_000,
    });
    let poll = |iso: i64| Event::PhonePolled { source_id: String::new(), session: 1, shown: true, state: phone(iso) };
    r.state(phone(100));
    assert!(r.cam.set_dial_value(true, 400.0));
    r.event(poll(200));
    assert!(close(r.cam.iso.get_value(), 400.0, 0.01));
    assert!(r.host.is_scheduled("repoll"), "the dropped answer is asked for again when the quiet is over");
    // a poll with nothing new schedules nothing
    let mut calm = Rig::new();
    calm.streaming();
    calm.state(phone(100));
    calm.cam.last_edit = Some(std::time::Instant::now());
    calm.event(poll(100));
    assert!(!calm.host.is_scheduled("repoll"));
    // the timer asks the phone for its state
    r.host.calls.clear();
    r.event(Event::TimerFired { owner: "camera_control".into(), token: "repoll".into() });
    assert!(r.host.calls.iter().any(|c| c.starts_with("request_phone_state")), "{:?}", r.host.calls);
}

#[test]
fn a_poll_takes_in_a_torch_switched_elsewhere_but_not_over_a_newer_click() {
    let mut r = Rig::new();
    r.streaming();
    let poll = |torch: bool| Event::PhonePolled { source_id: String::new(), session: 1, shown: true,
        state: json!({"cameras": [{"id": "wide", "current": true, "supportsFlash": true}], "torch": torch}) };
    r.state(json!({"cameras": [{"id": "wide", "current": true, "supportsFlash": true}], "torch": false}));
    r.clear();
    r.event(poll(true));
    assert!(r.cam.torch.checked && r.sent().is_empty(), "shown, not sent back");
    r.cam.set_torch(false, false);
    r.event(poll(true));
    assert!(!r.cam.torch.checked, "that answer may be from before the click");
    assert!(r.host.is_scheduled("repoll"));
}

#[test]
fn empty_phone_state_and_stop_clear_camera_ui() {
    let mut r = Rig::new();
    r.state(json!({}));
    assert_eq!(r.cam.lenses.placeholder, "Unavailable");
    r.streaming();
    r.cam.on_stream_stop(&mut r.host);
    assert!(r.cam.stream.is_none() && r.cam.lenses.cameras.is_empty());
    assert_eq!(r.props()["lens-placeholder"], "Start streaming to load lenses");
    assert_eq!(r.props()["info"], ""); // an empty note doesn't show
}

#[test]
fn capability_line_names_only_what_the_lens_supports() {
    let mut r = Rig::new();
    r.cam.update_cam_info(&json!({"hwLevel": "LEVEL_3", "supportsManualSensor": true, "supportsManualWB": false,
                                   "supportsManualFocus": true, "hasOis": false}));
    assert_eq!(r.cam.info_text, "Limited manual control");
    let tip = &r.cam.info_tip;
    assert!(tip.contains("Camera level: Level 3") && tip.contains("Supports: Manual exposure, Manual focus"), "{tip}");
    assert!(tip.contains("Not supported: Manual WB, Point focus, OIS"), "{tip}");
}

#[test]
fn capability_line_is_rebuilt_not_appended() {
    let mut r = Rig::new();
    let cam = json!({"hwLevel": "FULL", "supportsManualSensor": true, "supportsManualWB": true, "supportsManualFocus": true});
    r.cam.update_cam_info(&cam);
    r.cam.update_cam_info(&cam);
    assert_eq!(r.cam.info_text, "Full manual control");
    assert_eq!(r.cam.info_tip.matches("Supports:").count(), 1);
}

#[test]
fn saved_point_focus_shortcuts_accept_the_previous_name() {
    let mut r = Rig::new();
    r.event(Event::PhonesChanged { count: 1 });
    r.cam.focus.enabled[1] = true;
    assert!(r.cam.run_action(&mut r.host, "camera.focus_mode", &json!({"op": "set", "option": "Point"})).is_some());
    assert_eq!(r.cam.focus.index, 1);
}

#[test]
fn unknown_hardware_level_passes_through_verbatim() {
    let mut r = Rig::new();
    r.cam.update_cam_info(&json!({"hwLevel": "WHO_KNOWS"}));
    assert!(r.cam.info_tip.contains("Camera level: WHO_KNOWS"));
}

#[test]
fn capability_gating_forces_unsupported_modes_off() {
    let mut r = Rig::new();
    r.cam.set_exp(true);
    r.cam.set_wb_mode(true);
    r.cam.focus.index = 2;
    r.cam.update_camera_caps(Caps { manual_sensor: false, manual_wb: false, manual_focus: false, ae_lock: false, awb_lock: false, af_lock: false,
                                    min_focus_distance: 0.0, flash: false, ois: false });
    let c = &r.cam;
    // Manual reads Hold there: the buttons stay on, the dials don't
    assert!(c.exp.enabled[1] && c.exp.index == 0 && !c.manual_exp);
    assert!(c.hold_exp && c.hold_wb && c.hold_focus && !c.manual_wb && !c.manual_focus && !c.focus_slider.enabled);
    assert!(!c.exp.tips[1].is_empty() && !c.wb.tips[1].is_empty() && !c.focus.tips[2].is_empty());
    assert!(!c.torch.enabled && !c.ois.enabled);
    assert_eq!(c.focus_max_diopters, 10.0);
}

#[test]
fn lens_selection_updates_ranges_caps_and_sends_camera() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.on_lens_selected(&json!({"id": "wide", "label": "Wide", "isoMin": 80, "isoMax": 800, "shutterMinNs": 300_000,
                                    "shutterMaxNs": 300_000_000, "aeCompMin": -2, "aeCompMax": 2, "aeCompStep": 1.0}));
    r.flush();
    assert_eq!(r.sent()[0], json!({"action": "camera", "id": "wide"}));
    assert_eq!((r.cam.iso.v_min, r.cam.iso.v_max), (80.0, 800.0));
    assert_eq!((r.cam.ae.min, r.cam.ae.max), (-2, 2));
}

#[test]
fn focus_slider_conversion_and_manual_send() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.focus_max_diopters = 8.0;
    r.cam.manual_focus = true;
    r.cam.on_focus_slider(250);
    r.flush();
    assert_eq!(r.cam.slider_to_diopters(250), 2.0);
    assert_eq!(r.cam.focus_text, "2.00");
    assert_eq!(r.sent().last().unwrap(), &json!({"action": "focus_distance", "value": 2.0}));
    r.cam.set_focus_slider_value(100.0);
    assert_eq!(r.cam.focus_slider.value, 1000);
}

#[test]
fn camera_config_round_trip_for_supported_values() {
    let mut r = Rig::new();
    r.cam.focus_max_diopters = 10.0;
    let cfg = json!({"exp_manual": true, "iso": 500, "shutter_ns": 12_000_000, "ois": false, "focus_manual": true, "focus_diopters": 3,
                     "wb_manual": true, "wb_kelvin": 6500, "wb_tint": -20, "ae_comp": 2, "nr_mode": 2, "edge_mode": 0, "bll": true});
    r.cam.set_config(&cfg).unwrap();
    let got = r.cam.get_config();
    for key in ["exp_manual", "ois", "focus_manual", "wb_manual", "wb_kelvin", "wb_tint", "ae_comp", "nr_mode", "edge_mode", "bll"] {
        assert_eq!(got[key], cfg[key], "{key}");
    }
    for key in ["iso", "shutter_ns", "focus_diopters"] {
        assert!(close(got[key].as_f64().unwrap(), cfg[key].as_f64().unwrap(), 0.01), "{key}");
    }
}

#[test]
fn saved_manual_modes_are_pushed_to_phone_on_stream_start() {
    let mut r = Rig::new();
    r.cam.set_config(&json!({"exp_manual": true, "iso": 400, "shutter_ns": 5_000_000, "focus_manual": true, "focus_diopters": 2})).unwrap();
    r.start();
    let sent = r.sent();
    let exposure = sent.iter().find(|m| m["action"] == "exposure").unwrap();
    assert!(close(exposure["iso"].as_f64().unwrap(), 400.0, 0.02));
    assert!(close(exposure["shutter"].as_f64().unwrap(), 5_000_000.0, 0.02));
    assert!(sent.contains(&json!({"action": "focus_mode", "value": "manual"})));
}

#[test]
fn default_config_resets_boolean_camera_settings() {
    let mut r = Rig::new();
    r.cam.set_config(&json!({"exp_manual": true, "focus_manual": true, "wb_manual": true, "bll": true})).unwrap();
    r.cam.set_config(&json!({"exp_manual": false, "focus_manual": false, "wb_manual": false, "bll": false})).unwrap();
    let cfg = r.cam.get_config();
    assert_eq!((cfg["exp_manual"].clone(), cfg["focus_manual"].clone(), cfg["wb_manual"].clone(), cfg["bll"].clone()),
               (json!(false), json!(false), json!(false), json!(false)));
}

fn point_state(focus_mode: &str, supports: bool, meter: bool) -> Value {
    json!({
        "cameras": [{"id": "0", "label": "Main", "current": true, "supportsManualSensor": true, "supportsManualWB": true,
                     "supportsManualFocus": true, "minFocusDistance": 10.0, "supportsFocusPoint": supports, "supportsMeterPoint": meter}],
        "auto": true, "focus_mode": focus_mode,
    })
}

#[test]
fn focus_on_a_point_from_the_preview_or_the_point_button() {
    let mut r = Rig::new();
    r.start();
    r.state(point_state("continuous", true, false));
    assert!(r.cam.focus.enabled[1] && r.focus_available().last() == Some(&true));

    r.clear();
    r.event(Event::FocusPoint { x: 0.25, y: 0.75 });
    assert_eq!(r.sent(), [json!({"action": "focus_point", "x": 0.25, "y": 0.75})]);
    assert_eq!(r.cam.focus.index, 1);

    r.host.events.clear();
    r.ui("focus-picked", vec![json!(0)]);
    assert_eq!(r.sent().last().unwrap(), &json!({"action": "focus_mode", "value": "continuous"}));
    r.ui("focus-picked", vec![json!(1)]);
    // the centre of what's shown, mapped by transforms like a click
    let picked: Vec<(f32, f32)> = r.host.events.iter().filter_map(|e| match e { Event::FocusPointPicked { x, y } => Some((*x, *y)), _ => None }).collect();
    assert_eq!(picked, [(0.5, 0.5)]);
}

#[test]
fn point_focus_follows_the_phone_and_the_lens() {
    let mut r = Rig::new();
    r.start();
    r.state(point_state("point", true, false));
    assert_eq!(r.cam.focus.index, 1);
    r.state(point_state("continuous", false, false));
    assert!(!r.cam.focus.enabled[1] && r.cam.focus.index == 0);
    r.clear();
    r.event(Event::FocusPoint { x: 0.5, y: 0.5 });
    assert!(r.sent().is_empty()); // this lens can't
    r.cam.on_stream_stop(&mut r.host);
    assert!(!r.cam.focus.enabled[1]);
}

#[test]
fn a_lens_that_can_only_meter_takes_a_meter_point_and_tap_a_point_stays_off() {
    let mut r = Rig::new();
    r.start();
    r.state(point_state("continuous", false, true));
    assert!(r.focus_available().last() == Some(&false) && r.meter_available().last() == Some(&true) && !r.cam.focus.enabled[1]);
    r.clear();
    r.event(Event::MeterPoint { x: 0.25, y: 0.75 });
    assert_eq!(r.sent(), [json!({"action": "meter_point", "x": 0.25, "y": 0.75})]);
    assert_eq!(r.cam.focus.index, 0);
    r.clear();
    r.event(Event::FocusPoint { x: 0.25, y: 0.75 });
    assert!(r.sent().is_empty()); // Tap a point works as before: not on this lens
    r.state(point_state("continuous", false, false));
    r.event(Event::MeterPoint { x: 0.5, y: 0.5 });
    assert!(r.sent().is_empty() && r.meter_available().last() == Some(&false));
    r.state(point_state("continuous", false, true));
    r.cam.on_stream_stop(&mut r.host);
    assert_eq!(r.meter_available().last(), Some(&false));
}

#[test]
fn compensation_moves_freely_and_all_three_reset_on_a_double_click() {
    // Brightness doesn't snap to 0 (its centre line shows where 0 is); all three have a default a double-click goes back to (the slider's own job in ui-kit)
    let card = include_str!("../../ui/cards/camera.slint");
    let brightness = &card[card.find("shortcut: \"camera.compensation\";").unwrap()..];
    let brightness = &brightness[..brightness.find("moved(v)").unwrap()];
    assert!(!brightness.contains("marks:") && brightness.contains("default-value: 0;"));
    assert_eq!(card.matches("has-default: true;").count(), 3);
    assert_eq!(card.matches("marks:").count(), 0);
    let mut r = Rig::new();
    r.streaming();
    r.cam.kelvin.enabled = true;
    r.cam.tint.enabled = true;
    r.ui("ae-moved", vec![json!(3)]);
    r.ui("tint-moved", vec![json!(40)]);
    r.ui("kelvin-moved", vec![json!(3300)]);
    r.clear();
    // A double-click comes back as a move to the default, through the normal handlers
    r.ui("ae-moved", vec![json!(0)]);
    r.ui("kelvin-moved", vec![json!(5500)]);
    r.ui("tint-moved", vec![json!(0)]);
    assert_eq!((r.cam.ae.value, r.cam.kelvin.value, r.cam.tint.value), (0, 5500, 0));
    assert!(r.sent().contains(&json!({"action": "ae_comp", "value": 0})));
}

#[test]
fn a_lens_switch_keeps_iso_and_shutter_clamped_to_the_new_lens() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.on_lens_selected(&json!({"id": "0", "label": "Main", "isoMin": 50, "isoMax": 6400, "shutterMinNs": 100_000,
                                    "shutterMaxNs": 1_000_000_000}));
    r.cam.iso.set_value(400.0);
    r.cam.shutter.set_value(16_666_667.0);
    r.cam.on_lens_selected(&json!({"id": "2", "label": "Wide", "isoMin": 100, "isoMax": 3200, "shutterMinNs": 20_000,
                                    "shutterMaxNs": 10_000_000}));
    assert!(close(r.cam.iso.get_value(), 400.0, 0.02));
    assert_eq!(r.cam.iso.spin, 400.0);
    assert!(close(r.cam.shutter.get_value(), 10_000_000.0, 0.02)); // past the new maximum
}

#[test]
fn manual_focus_at_infinity_loads_from_a_preset() {
    let mut r = Rig::new();
    r.cam.focus_max_diopters = 10.0;
    r.cam.set_config(&json!({"focus_manual": true, "focus_diopters": 2.0})).unwrap();
    r.cam.set_config(&json!({"focus_manual": true, "focus_diopters": 0.0})).unwrap();
    assert_eq!(r.cam.focus_slider.value, 0);
}

#[test]
fn low_light_waits_for_a_phone_and_then_follows_it() {
    let mut r = Rig::new();
    let tile = |r: &Rig| (r.props()["low-light"]["enabled"].clone(), r.props()["low-light"]["tip"].as_str().unwrap().to_string());
    assert!(tile(&r).0 == false && !tile(&r).1.is_empty(), "greyed out, with why");
    r.streaming();
    assert_eq!(r.cam.run_action(&mut r.host, "camera.low_light", &json!({})), None);
    r.state(one_lens_state(true));
    r.clear();
    assert_eq!(tile(&r).0, true);
    r.state(with(one_lens_state(true), json!({"low_light": true})));
    assert!(r.cam.low_light.checked && r.sent().is_empty(), "following the phone isn't a new request");
    assert_eq!(r.cam.run_action(&mut r.host, "camera.low_light", &json!({})).as_deref(), Some("Low light: off"));
    assert_eq!(r.sent(), [json!({"action": "low_light", "value": "0"})]);
    r.cam.on_stream_stop(&mut r.host);
    assert_eq!(tile(&r).0, false);
}

#[test]
fn low_light_toggle_sends_and_saves() {
    let mut r = Rig::new();
    r.streaming();
    r.ui("low-light-toggled", vec![json!(true)]);
    r.ui("low-light-toggled", vec![json!(false)]);
    assert_eq!(r.sent(), [json!({"action": "low_light", "value": "1"}), json!({"action": "low_light", "value": "0"})]);
    assert_eq!(r.saves(), 2);
}

#[test]
fn low_light_is_saved_and_sent_at_stream_start_only_when_on() {
    let mut r = Rig::new();
    assert_eq!(r.cam.get_config()["low_light"], false);
    r.cam.set_config(&json!({"low_light": true})).unwrap();
    assert_eq!(r.cam.get_config()["low_light"], true);
    r.start();
    assert_eq!(r.sent().last().unwrap(), &json!({"action": "low_light", "value": "1"}));
    r.cam.on_stream_stop(&mut r.host);
    r.cam.set_config(&json!({"low_light": false})).unwrap();
    r.clear();
    r.start();
    assert!(!r.actions_sent().contains(&"low_light".to_string()));
}

#[test]
fn what_is_changed_before_the_phones_first_state_stays() {
    let mut r = Rig::new();
    r.start();
    r.clear();
    r.ui("ois-toggled", vec![json!(false)]);
    r.ui("edge-picked", vec![json!(0.0)]);
    // Asked for before the changes got there
    r.state(json!({"cameras": [{"id": "0", "label": "Back", "current": true, "hasOis": true}], "auto": true, "ois": true, "edge_mode": 1, "nr_mode": 2}));
    let config = r.cam.config();
    assert_eq!((&config["ois"], &config["edge_mode"], &config["nr_mode"]), (&json!(false), &json!(0), &json!(2)));
    assert_eq!(r.sent().iter().rfind(|b| b["action"] == "ois").unwrap()["value"], "0");
    assert_eq!((&r.cam.get_config()["ois"], &r.cam.get_config()["nr_mode"]), (&json!(false), &json!(1)));
    // The next state is the phone's again
    r.state(json!({"cameras": [{"id": "0", "label": "Back", "current": true, "hasOis": true}], "auto": true, "ois": true, "edge_mode": 1, "nr_mode": 1}));
    assert_eq!(r.cam.config()["ois"], true);
}

#[test]
fn back_on_a_tile_nothing_is_sent_but_after_a_real_stop_everything_is() {
    let mut r = Rig::new();
    r.start();
    r.state(json!({"cameras": [{"id": "0", "label": "Back", "current": true}], "auto": true}));
    r.cam.on_focus_lost(&mut r.host);
    r.clear();
    r.gained();
    assert!(r.sent().is_empty()); // the phone still has its settings
    r.cam.on_stream_stop(&mut r.host);
    r.gained();
    assert!(!r.sent().is_empty()); // nothing kept from a stream that ended
}

#[test]
fn a_hand_over_behind_the_panels_sends_nothing_and_a_new_start_sends_everything() {
    let mut r = Rig::new();
    r.start();
    r.state(json!({"cameras": [{"id": "0", "label": "Back", "current": true}], "auto": true}));
    r.cam.on_focus_lost(&mut r.host);
    r.clear();
    r.cam.on_focus_gained(&mut r.host, &StreamInfo { source_id: String::new(), url: "moved".into(), session: 0 });
    assert!(r.sent().is_empty(), "the url moved with the route: the phone still has its settings");
    r.cam.on_focus_lost(&mut r.host);
    r.cam.on_focus_gained(&mut r.host, &StreamInfo { source_id: String::new(), url: "moved".into(), session: 1 });
    assert!(!r.sent().is_empty(), "the same url, but it started again");
}

#[test]
fn the_focus_mode_is_published_however_it_changes() {
    let mut r = Rig::new();
    r.cam.on_plugins_ready(&mut r.host);
    assert_eq!(r.modes(), ["auto"]);
    r.cam.set_config(&json!({"focus_manual": true})).unwrap(); // a saved Manual focus coming back
    r.flush(); // set_config has no host: it's said with the next call that has one
    assert_eq!(r.modes().last().unwrap(), "manual");
    assert!(r.picked_modes().is_empty());
    r.start();
    assert_eq!(r.modes()[r.modes().len() - 2..], ["manual", "manual"]); // said again for the new stream
    r.ui("focus-picked", vec![json!(0)]);
    assert_eq!(r.modes().last().unwrap(), "auto");
    assert_eq!(r.picked_modes(), ["auto"]);
}

#[test]
fn lens_labels_become_tiles() {
    assert_eq!(split_lens_label("Auto ~24mm OIS"), ("24".into(), "mm".into(), "Auto · OIS".into()));
    assert_eq!(split_lens_label("2x"), ("2".into(), "x".into(), String::new()));
    assert_eq!(split_lens_label("Main"), ("Main".into(), String::new(), String::new()));
}

#[test]
fn ns_to_display_reads_exposure_times() {
    for (value, expected) in [(0, "?"), (-1, "?"), (1_000_000_000, "1.0 s"), (2_500_000_000, "2.5 s"), (500_000_000, "1/2"), (1_000_000, "1/1,000")] {
        assert_eq!(ns_to_display(value), expected, "{value}");
    }
}

#[test]
fn integer_log_slider_syncs_slider_spin_and_signal() {
    let mut row = LogRow::new(10.0, 1000.0, 1.0, false, false);
    row.set_value(100.0);
    assert!(close(row.get_value(), 100.0, 0.01));
    assert_eq!(row.spin, 100.0);
    assert_eq!(row.text(), "ISO 100");
    row.pos = LOG_STEPS;
    assert!(close(row.get_value(), 1000.0, 0.001));
    assert_eq!(row.to_spin(row.get_value()), 1000.0);
}

#[test]
fn double_log_slider_converts_scaled_spin_value() {
    let mut row = LogRow::new(100_000.0, 1_000_000_000.0, 1e-6, true, true);
    let val = row.typed("20.5").unwrap();
    assert!(close(val, 20_500_000.0, 1e-9), "{val}");
    assert!(close(row.get_value(), 20_500_000.0, 0.01));
    assert_eq!((row.spin, row.spin_text().as_str()), (20.5, "20.50"));
    assert_eq!(row.text(), ns_to_display(20_500_000));
    row.typed("0,5");
    assert_eq!(row.spin, 0.5, "a comma is a point too");
    row.typed("9999");
    assert_eq!(row.spin, 1000.0, "held to the box's range");
    row.typed("0.0044");
    assert!(close(row.spin, 0.1, 1e-9), "and to its range after two decimals");
    assert_eq!(row.typed("soon"), None);
    assert!(close(row.spin, 0.1, 1e-9), "not a number: nothing moves");
    let mut iso = LogRow::new(50.0, 6400.0, 1.0, false, false);
    assert_eq!(iso.typed("400.4"), Some(400.0));
    assert_eq!(iso.spin_text(), "400");
}

#[test]
fn log_slider_range_and_enabled_state() {
    let mut row = LogRow::new(10.0, 1000.0, 1.0, false, false);
    row.set_value(100.0);
    row.set_range(20.0, 2000.0);
    row.enabled = false;
    assert_eq!((row.v_min, row.v_max), (20.0, 2000.0));
    assert_eq!((row.to_spin(1.0), row.to_spin(1e9)), (20.0, 2000.0));
    assert!(!row.enabled);
    assert!(close(row.get_value(), 100.0, 0.01));
}

#[test]
fn empty_lenses_show_a_placeholder() {
    let mut lenses = Lenses::new();
    lenses.load(&[]);
    assert!(lenses.cameras.is_empty());
    assert_eq!(lenses.placeholder, "No cameras available");
}

#[test]
fn lens_panel_load_select_placeholder_and_clear() {
    let mut lenses = Lenses::new();
    let cameras = [json!({"id": "wide", "label": "Wide", "current": false}), json!({"id": "tele", "label": "Tele", "current": true})];
    lenses.load(&cameras);
    assert_eq!(lens_label(&lenses.cameras[0]), "Wide");
    assert_eq!(lenses.checked, Some(1));
    assert_eq!(lenses.select_id("wide"), Some(cameras[0].clone()));
    assert_eq!(lenses.checked, Some(0));
    assert_eq!(lenses.select_id("none"), None);
    lenses.set_placeholder("Unavailable".into());
    assert_eq!(lenses.placeholder, "Unavailable");
    lenses.clear();
    assert!(lenses.cameras.is_empty());
    assert_eq!(lenses.placeholder, "Start streaming to load lenses");
}

#[test]
fn lens_labels_keep_the_zoom_factor_when_shortened() {
    assert_eq!(shorten_lens_label("Back Telephoto 3x [phys]", true), "Tele 3x");
    assert_eq!(shorten_lens_label("Back ~24mm OIS [auto]", true), "Auto ~24mm OIS");
}

#[test]
fn lens_tiles_split_the_focal_length_from_the_rest_and_stay_in_even_rows() {
    assert_eq!(split_lens_label("Auto ~24mm OIS"), ("24".into(), "mm".into(), "Auto · OIS".into()));
    assert_eq!(split_lens_label("F/~25mm"), ("25".into(), "mm".into(), "Front".into()));
    assert_eq!(split_lens_label("Tele 3x"), ("3".into(), "x".into(), "Tele".into()));
    assert_eq!(split_lens_label("Wide"), ("Wide".into(), String::new(), String::new()));
    assert_eq!([1, 3, 5, 6, 7, 10, 11].map(lens_columns), [1, 3, 5, 3, 4, 5, 4]);
    assert_eq!(lens_columns(0), 1);
}

#[test]
fn the_card_compiles_and_has_every_property_the_plugin_sets() {
    let def = crate::compile::compile("camera.slint", include_str!("../../ui/cards/camera.slint"), vec![], "CameraCard").unwrap();
    let names: Vec<String> = def.properties().map(|(name, _)| name.replace('_', "-")).collect();
    for key in Rig::new().props().as_object().unwrap().keys() {
        assert!(names.contains(key), "camera.slint has no {key}");
    }
    let callbacks: Vec<String> = def.callbacks().map(|c| c.replace('_', "-")).collect();
    for cb in ["lens-picked", "exposure-picked", "iso-picked", "shutter-picked", "ae-moved", "wb-picked", "kelvin-moved", "tint-moved",
               "focus-picked", "focus-moved", "zoom-moved", "ois-toggled", "low-light-toggled", "bll-toggled", "torch-toggled", "nr-picked", "edge-picked",
               "iso-fine", "shutter-fine", "iso-typed", "shutter-typed", "ae-typed", "focus-typed", "anti-flicker-picked", "wb-point-clicked"] {
        assert!(callbacks.contains(&cb.to_string()), "camera.slint has no {cb}");
    }
}

#[test]
fn another_apps_phone_has_an_anti_flicker_shortcut_and_a_spot_for_the_white_balance() {
    let mut r = Rig::new();
    let listed = |r: &mut Rig| r.cam.actions().iter().any(|a| a.id == "camera.anti_flicker");
    r.streaming();
    r.state(json!({"cameras": cams(), "wb_manual": false}));
    assert!(!listed(&mut r) && r.props()["has-wb-point"] == false, "our own app has neither");
    r.event(Event::SourceSelected { source_id: "lenslink:1".into() });
    let theirs = json!({"missing_controls": [], "cameras": cams(), "anti_flicker": "auto", "wb_point": true});
    r.event(Event::StreamState { source_id: "lenslink:1".into(), state: theirs.clone() });
    r.state(theirs);
    assert!(listed(&mut r) && r.props()["has-wb-point"] == true);
    assert!(telescope_core::testing::is_phone_action("camera_control", &r.cam.actions(), "camera.anti_flicker"));
    r.clear();
    assert!(r.cam.run_action(&mut r.host, "camera.anti_flicker", &json!({"op": "set", "option": "50"})).is_some());
    r.event(Event::WbPoint { x: 0.25, y: 0.75 });
    r.flush();
    assert_eq!(r.sent(), [json!({"action": "anti_flicker", "value": "50"}), json!({"action": "wb_point_hold", "x": 0.25, "y": 0.75})]);
}

// ── Presets, the ones about the Camera card ──

fn cams() -> Value {
    json!([{"id": "0", "label": "Back camera", "current": true}, {"id": "2", "label": "Back camera (wide)", "current": false}])
}

fn wide_range_cams() -> Value {
    json!([
        {"id": "0", "label": "Back camera", "current": true, "supportsManualFocus": true, "minFocusDistance": 5.0, "aeCompMin": -8, "aeCompMax": 8},
        {"id": "2", "label": "Back camera (macro)", "current": false, "supportsManualFocus": true, "minFocusDistance": 10.0,
         "aeCompMin": -12, "aeCompMax": 12},
    ])
}

fn with(cfg: Value, extra: Value) -> Value {
    let mut cfg = cfg;
    cfg.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    cfg
}

fn preset(r: &mut Rig, cfg: Value) {
    r.cam.apply_preset(&mut r.host, &cfg).unwrap();
}

#[test]
fn camera_saves_the_lens_and_applying_switches_it_before_sending_settings() {
    let mut r = Rig::new();
    r.start();
    r.state(json!({"cameras": cams(), "auto": true, "wb_mode": "auto"}));
    assert_eq!(r.cam.get_config()["lens"], Value::Null, "the lens the phone came on with isn't the person's pick");
    r.ui("lens-picked", vec![json!(0)]);
    assert_eq!(r.cam.get_config()["lens"], "0");
    let saved = with(r.cam.get_config(), json!({"lens": "2", "exp_manual": true, "iso": 400, "shutter_ns": 10_000_000}));
    r.clear();
    preset(&mut r, saved);
    let sent = r.sent();
    assert_eq!(sent[0], json!({"action": "camera", "id": "2"}));
    let exposure = sent.iter().find(|m| m["action"] == "exposure").unwrap();
    assert!(close(exposure["iso"].as_f64().unwrap(), 400.0, 0.02));
    assert!(close(exposure["shutter"].as_f64().unwrap(), 10_000_000.0, 0.02));
    assert!(!sent.contains(&json!({"action": "auto"})));
    assert_eq!(r.cam.get_config()["lens"], "2");
    assert_eq!(r.cam.exp.index, 1);
    // One saved with only the ISO by hand, on a phone that can't split the two
    let halved = with(r.cam.get_config(), json!({"exp_manual": true, "exp_half": "iso"}));
    r.clear();
    preset(&mut r, halved);
    assert!(r.sent().iter().all(|m| m.get("half").is_none()), "{:?}", r.sent());
    assert_eq!(r.cam.props()["exposure-mode"], 1, "Manual shows as picked");
    assert!(r.cam.iso.enabled && r.cam.shutter.enabled);
}

#[test]
fn a_preset_for_another_lens_sends_its_own_values_not_the_live_lens_limits() {
    let mut r = Rig::new();
    r.start();
    r.state(json!({"cameras": wide_range_cams(), "auto": true}));
    r.clear();
    let cfg = with(r.cam.get_config(), json!({"lens": "2", "focus_manual": true, "focus_diopters": 8.0, "ae_comp": 12}));
    preset(&mut r, cfg);
    let sent = r.sent();
    let focus: Vec<f64> = sent.iter().filter(|m| m["action"] == "focus_distance").map(|m| m["value"].as_f64().unwrap()).collect();
    let ae: Vec<i64> = sent.iter().filter(|m| m["action"] == "ae_comp").map(|m| m["value"].as_i64().unwrap()).collect();
    assert!((focus.last().unwrap() - 8.0).abs() <= 0.05 && *ae.last().unwrap() == 12, "{sent:?}");
}

#[test]
fn switching_lens_keeps_the_manual_focus_distance() {
    let mut r = Rig::new();
    r.start();
    r.state(json!({"cameras": wide_range_cams(), "auto": true}));
    let cfg = with(r.cam.get_config(), json!({"focus_manual": true, "focus_diopters": 2.0}));
    r.cam.set_config(&cfg).unwrap();
    r.cam.on_lens_selected(&wide_range_cams()[1]);
    assert!((r.cam.get_config()["focus_diopters"].as_f64().unwrap() - 2.0).abs() <= 0.05);
}

#[test]
fn camera_preset_for_the_live_lens_sends_no_switch() {
    let mut r = Rig::new();
    r.start();
    r.state(json!({"cameras": cams(), "auto": true}));
    r.clear();
    let cfg = with(r.cam.get_config(), json!({"lens": "0"}));
    preset(&mut r, cfg);
    let cfg = with(r.cam.get_config(), json!({"lens": "gone"}));
    preset(&mut r, cfg);
    assert!(r.sent().iter().all(|m| m["action"] != "camera"));
    assert!(r.sent().contains(&json!({"action": "auto"})));
}

#[test]
fn camera_preset_while_idle_only_loads() {
    let mut r = Rig::new();
    let cfg = with(r.cam.get_config(), json!({"wb_manual": true, "wb_kelvin": 3200, "lens": "2"}));
    preset(&mut r, cfg);
    assert_eq!(r.cam.wb.index, 1);
    assert_eq!(r.cam.get_config()["lens"], "2");
    assert!(r.sent().is_empty());
}

#[test]
fn a_lens_from_a_preset_applied_while_idle_goes_out_when_the_stream_starts() {
    let mut r = Rig::new();
    let cfg = with(r.cam.get_config(), json!({"lens": "2"}));
    preset(&mut r, cfg);
    r.start();
    r.state(json!({"cameras": cams(), "auto": true}));
    r.state(json!({"cameras": cams(), "auto": true})); // a later state from the old lens doesn't switch again
    let switches: Vec<Value> = r.sent().into_iter().filter(|m| m["action"] == "camera").collect();
    assert_eq!(switches, [json!({"action": "camera", "id": "2"})]);
}

#[test]
fn only_a_preset_that_changes_lens_holds_the_view_for_it() {
    let mut r = Rig::new();
    let cfg = with(r.cam.get_config(), json!({"lens": "2"}));
    preset(&mut r, cfg.clone());
    assert_eq!(r.host.held_lenses, [Some("2".to_string())], "for the next stream");
    r.start();
    r.state(json!({"cameras": cams(), "auto": true}));
    r.host.held_lenses.clear();
    preset(&mut r, cfg.clone()); // the lens that streams
    let other = with(cfg.clone(), json!({"lens": "gone"}));
    preset(&mut r, other);
    assert!(r.host.held_lenses.is_empty(), "{:?}", r.host.held_lenses);
    preset(&mut r, with(cfg, json!({"lens": "0"})));
    assert_eq!(r.host.held_lenses, [Some("0".to_string())]);
}

#[test]
fn a_stream_starting_with_no_lens_to_switch_to_ends_the_views_wait() {
    let mut r = Rig::new();
    let cfg = r.cam.get_config();
    preset(&mut r, with(cfg.clone(), json!({"lens": "2"})));
    preset(&mut r, with(cfg, json!({"lens": null})));
    r.start();
    assert_eq!(r.host.held_lenses.last(), Some(&None), "{:?}", r.host.held_lenses);
}

#[test]
fn a_preset_without_a_lens_before_the_phones_first_state_ends_the_views_wait() {
    let mut r = Rig::new();
    let cfg = r.cam.get_config();
    preset(&mut r, with(cfg.clone(), json!({"lens": "2"})));
    r.start();
    preset(&mut r, with(cfg, json!({"lens": null})));
    assert_eq!(r.host.held_lenses.last(), Some(&None), "{:?}", r.host.held_lenses);
}

#[test]
fn a_reconnect_leaves_the_views_wait_alone() {
    let mut r = Rig::new();
    r.start();
    r.host.held_lenses.clear();
    r.start();
    assert!(r.host.held_lenses.is_empty(), "{:?}", r.host.held_lenses);
}

#[test]
fn a_stream_starting_with_a_presets_lens_keeps_the_views_wait() {
    let mut r = Rig::new();
    let cfg = with(r.cam.get_config(), json!({"lens": "2"}));
    preset(&mut r, cfg);
    r.start();
    assert_eq!(r.host.held_lenses, [Some("2".to_string())]);
}

// The Camera card's part (the mic's is the
// Microphone card's)
#[test]
fn phone_only_cards_hide_while_a_source_is_picked() {
    let mut r = Rig { cam: CameraControl::new(), host: FakeHost::new() };
    assert_eq!(r.props()["active"], false); // nothing paired yet
    r.event(Event::SourceSelected { source_id: "browser".into() });
    assert_eq!(r.props()["phone-only-hidden"], true);
    r.event(Event::SourceSelected { source_id: String::new() });
    assert_eq!((r.props()["phone-only-hidden"].clone(), r.props()["active"].clone()), (json!(false), json!(false)));
}

/// scrcpy's state: every control but the torch is missing, and that too on a camera without one.
fn controls(torch: Option<bool>, zoom: Option<(i32, i32, i32)>) -> Event {
    let missing: Vec<&str> = CONTROLS.into_iter().filter(|c| *c != "torch" || torch.is_none()).collect();
    let zoom = zoom.map(|(min, max, now)| ZoomSteps { min, max, now });
    Event::StreamState { source_id: "scrcpy".into(), state: json!({"missing_controls": missing, "torch": torch == Some(true), "own_zoom": zoom}) }
}

/// A card with scrcpy's camera picked and streaming, told what it can do.
fn scrcpy_rig(controls: Event) -> Rig {
    let mut r = Rig { cam: CameraControl::new(), host: FakeHost::new() };
    r.event(controls);
    r.event(Event::SourceSelected { source_id: "scrcpy".into() });
    r.cam.on_stream_start(&mut r.host, &StreamInfo { source_id: "scrcpy".into(), url: "scrcpy://".into(), session: 1 });
    r.host.calls.clear();
    r
}

#[test]
fn a_source_with_a_torch_and_zoom_shows_only_those() {
    let r = scrcpy_rig(controls(Some(false), Some((0, 34, 0))));
    let props = r.props();
    assert_eq!((&props["phone-only-hidden"], &props["active"], &props["torch"]["enabled"]), (&json!(false), &json!(true), &json!(true)));
    let shown: Vec<&str> = CONTROLS.into_iter().filter(|c| props[format!("has-{}", c.replace('_', "-"))] == true).collect();
    assert_eq!((shown, &props["has-zoom"]), (vec!["torch"], &json!(true)));
    assert_eq!(props["zoom"], json!({"min": 0, "max": 34, "value": 0, "text": "1.0×", "tip": props["zoom"]["tip"]}));
}

#[test]
fn a_source_with_neither_keeps_the_card_hidden() {
    let r = scrcpy_rig(controls(None, None));
    assert_eq!(r.props()["phone-only-hidden"], true);
    // A source that never said anything is the same
    let mut other = Rig { cam: CameraControl::new(), host: FakeHost::new() };
    other.event(Event::SourceSelected { source_id: "webcam:1".into() });
    assert_eq!(other.props()["phone-only-hidden"], true);
}

#[test]
fn a_front_camera_offers_zoom_without_a_torch() {
    let r = scrcpy_rig(controls(None, Some((0, 22, 0))));
    let props = r.props();
    assert_eq!((&props["phone-only-hidden"], &props["has-zoom"], &props["has-torch"]), (&json!(false), &json!(true), &json!(false)));
}

#[test]
fn the_torch_and_zoom_of_a_source_go_to_its_camera() {
    let mut r = scrcpy_rig(controls(Some(false), Some((0, 34, 0))));
    r.ui("torch-toggled", vec![json!(true)]);
    r.ui("zoom-moved", vec![json!(5.0)]);
    r.ui("zoom-moved", vec![json!(5.2)]);
    r.ui("zoom-moved", vec![json!(99.0)]);
    r.flush();
    assert_eq!(r.sent(), [json!({"action": "torch", "value": "1"}), json!({"action": "camera_zoom", "step": 5}),
                          json!({"action": "camera_zoom", "step": 34})]);
    assert_eq!(r.props()["zoom"]["text"], json!(ZoomSteps::text(34)));
    // The torch's shortcut works like the card. The others have nothing to change
    assert!(r.cam.run_action(&mut r.host, "camera.torch", &json!({"op": "off"})).is_some());
    assert_eq!((r.props()["torch"]["checked"].clone(), r.cam.run_action(&mut r.host, "camera.lens", &json!({}))), (json!(false), None));
    // The camera's own answer brings the card back to where it is once the person has stopped
    r.cam.last_edit = None;
    r.event(controls(Some(false), Some((0, 34, 0))));
    assert_eq!((r.props()["zoom"]["value"].clone(), r.props()["torch"]["checked"].clone()), (json!(0), json!(false)));
}

#[test]
fn what_a_source_offers_goes_when_its_stream_ends() {
    let mut r = scrcpy_rig(controls(Some(true), Some((0, 34, 7))));
    assert_eq!((r.props()["zoom"]["value"].clone(), r.props()["torch"]["checked"].clone()), (json!(7), json!(true)));
    r.cam.on_stream_stop(&mut r.host);
    assert_eq!((r.props()["torch"]["enabled"].clone(), r.props()["active"].clone()), (json!(false), json!(false)));
}

// Switched on while a webcam is in focus: the card is hidden from the start, not only after another stream is picked
#[test]
fn switched_on_with_a_source_in_focus_the_card_stays_hidden() {
    let mut host = FakeHost::new();
    host.focused = Some("webcam:1".into());
    let mut cam = CameraControl::new();
    cam.setup(&mut host);
    assert_eq!(cam.props()["phone-only-hidden"], true);
    assert!(host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"phone-only-hidden\":true")), "{:?}", host.calls);
}

// Sol's review, finding 1: the panels go A, B, A through the real window state, which tells the plugins about a focus
// change before it updates its own picture of what's shown (streams.rs syncs it once the flow is through)
#[test]
fn back_on_a_after_b_nothing_is_sent_and_a_keeps_its_own_range() {
    use crate::stream_flow::Hook;
    let path = telescope_core::testing::scratch_dir("camera-focus").join("telescope_config.json");
    let mut state = crate::shell::State::new(telescope_core::config::ConfigFile::at(&path));
    state.register(Box::new(CameraControl::new())).unwrap();
    let names = vec!["camera_control".to_string()];
    let info = |sid: &str| StreamInfo { source_id: sid.into(), url: format!("http://{sid}/"), session: 0 };
    let lens = |max: i64| json!({"cameras": [{"id": "0", "label": "Back", "current": true, "isoMin": 50, "isoMax": max}],
                                 "auto": false, "iso": max});
    let i = state.index("camera_control").unwrap();
    (state.streams.streaming, state.streams.source_id) = (true, Some("A".into()));
    state.call_hook(&names, &Hook::StreamStart(info("A")));
    state.call(i, |p, host| p.on_phone_state(host, &lens(10000)));
    // A to B: the window's snapshot still says A while both hooks run
    state.call_hook(&names, &Hook::FocusLost);
    state.call_hook(&names, &Hook::FocusGained(info("B")));
    state.streams.source_id = Some("B".into());
    state.call(i, |p, host| p.on_phone_state(host, &lens(6400)));
    // B to A, the same way round
    state.call_hook(&names, &Hook::FocusLost);
    state.effects.clear();
    state.call_hook(&names, &Hook::FocusGained(info("A")));
    state.streams.source_id = Some("A".into());
    let sent: Vec<String> = state.effects.iter().filter_map(|e| match e {
        crate::shell::Effect::PhoneControl { body, .. } => Some(body.to_string()),
        _ => None,
    }).collect();
    assert!(sent.is_empty(), "A still has its settings, yet these went: {sent:?}");
    // What the phone showed isn't a setting of the person's, so none of it was saved
    let iso = state.plugin_config("camera_control").unwrap()["iso"].as_f64().unwrap();
    assert_eq!(iso, 50.0, "the phones' ISOs went into the saved settings");
}

// Sol's review, finding 6: ISO and shutter run over LogSliderRow's 2000 positions and manual focus over 1000, one at a
// time as in Qt (the step also quantises a drag in ui-kit's Slider)
#[test]
fn iso_shutter_and_focus_move_a_position_at_a_time() {
    let card = include_str!("../../ui/cards/camera.slint");
    {
        let label = "shortcut: \"camera.focus\";";
        let at = card.find(label).unwrap_or_else(|| panic!("no {label}"));
        let slider = &card[at..at + card[at..].find("moved(v)").unwrap()];
        assert!(slider.contains("step: 1;"), "{label}: {slider}");
    }
}

// Sol's review, finding 7: the readout says the value it was given (LogSliderRow.set_value), not the one the nearest
// of its 2000 positions comes to
#[test]
fn the_log_readouts_say_the_value_they_were_given() {
    let mut r = Rig::new();
    r.cam.iso.set_value(1234.0);
    assert_eq!(r.cam.iso.text(), "ISO 1234");
    r.cam.shutter.set_value(33_333_333.0);
    assert_eq!(r.cam.shutter.text(), "1/30");
    // Turned to the last stop by hand, it says that stop
    r.cam.iso.enabled = true;
    r.cam.manual_exp = true;
    r.ui("iso-picked", vec![json!(1000)]);
    assert_eq!(r.cam.iso.text(), "ISO 6400");
}

#[test]
fn a_keys_range_and_choices_move_with_the_lens() {
    let mut r = Rig::new();
    r.streaming();
    r.flush();
    assert!(!r.host.calls.iter().any(|c| c == "refresh_actions"), "nothing moved yet");
    r.cam.on_lens_selected(&json!({"id": "wide", "label": "Wide", "isoMin": 80, "isoMax": 800, "shutterMinNs": 300_000, "shutterMaxNs": 500_000_000}));
    r.flush();
    assert_eq!(r.host.calls.iter().filter(|c| *c == "refresh_actions").count(), 1, "{:?}", r.host.calls);
    let iso = r.cam.actions().into_iter().find(|a| a.id == "camera.iso").unwrap();
    assert!(iso.params.iter().any(|p| p["maximum"] == 800.0), "{:?}", iso.params);
    r.clear();
    r.flush();
    assert!(!r.host.calls.iter().any(|c| c == "refresh_actions"), "only when something moved");
}

// Every action gets its widgets: the control is where a right-click offers it
#[test]
fn every_camera_action_is_offered_on_its_control() {
    let mut r = Rig::new();
    let card = include_str!("../../ui/cards/camera.slint");
    for action in r.cam.actions() {
        assert!(card.contains(&format!("shortcut: \"{}\"", action.id)) || card.contains(&format!("action: \"{}\"", action.id)), "{}", action.id);
    }
}

// ── The dials: a lens's ISO and shutter times as stops ──

#[test]
fn the_iso_dial_has_the_stops_inside_the_lens_range() {
    let stops = dial_stops(false, 50.0, 1600.0);
    let names: Vec<&str> = stops.iter().map(|s| s.name.as_str()).collect();
    assert_eq!((names[0], names[names.len() - 1], names.contains(&"400")), ("50", "1600", true));
    assert!(stops.windows(2).all(|w| w[0].value < w[1].value), "low to high");
    // A lens that stops a hair under a stop still gets it, held to its own end
    assert_eq!(dial_stops(false, 50.0, 3199.0).last().unwrap().name, "3200");
    assert!(dial_stops(false, 7.0, 9.0).is_empty(), "no stop in a range this small");
}

#[test]
fn the_shutter_dial_goes_from_slow_to_fast() {
    let stops = dial_stops(true, 100_000.0, 1_000_000_000.0);
    assert!(stops.windows(2).all(|w| w[0].value > w[1].value), "slow to fast, so right is faster");
    let names: Vec<&str> = stops.iter().map(|s| s.name.as_str()).collect();
    assert_eq!((names[0], names[names.len() - 1]), ("1 s", "1/8000"));
    assert!(names.contains(&"1/60") && names.contains(&"1/4"));
    assert_eq!(nearest_stop(&stops, 16_666_667.0), names.iter().position(|n| *n == "1/60").unwrap());
}

#[test]
fn turning_a_dial_sends_that_stop_and_a_disabled_dial_sends_nothing() {
    let mut r = Rig::new();
    r.streaming();
    let stops = dial_stops(false, r.cam.iso.v_min, r.cam.iso.v_max);
    let at = stops.iter().position(|s| s.name == "800").unwrap();
    r.ui("iso-picked", vec![json!(at)]);
    assert!(r.sent().is_empty(), "auto exposure: the dial is off");
    r.ui("exposure-picked", vec![json!(1)]);
    r.clear();
    let shutter = r.cam.shutter.get_value() as i64;
    r.ui("iso-picked", vec![json!(at)]);
    assert_eq!(r.sent(), [json!({"action": "exposure", "iso": 800, "shutter": shutter})]);
    assert_eq!(r.props()["iso-index"], at);
    let slow = dial_stops(true, r.cam.shutter.v_min, r.cam.shutter.v_max);
    let eighth = slow.iter().position(|s| s.name == "1/125").unwrap();
    r.clear();
    let iso = r.cam.iso.get_value() as i64;
    r.ui("shutter-picked", vec![json!(eighth)]);
    assert_eq!(r.sent(), [json!({"action": "exposure", "iso": iso, "shutter": 8_000_000})]);
    assert_eq!(r.props()["shutter-stops"][eighth], "1/125");
}

#[test]
fn every_third_stop_is_a_full_stop_and_the_dial_says_where_the_first_one_is() {
    let iso = dial_stops(false, 50.0, 1600.0);
    let majors: Vec<&str> = iso.iter().filter(|s| s.major).map(|s| s.name.as_str()).collect();
    assert_eq!(majors, ["50", "100", "200", "400", "800", "1600"], "a doubling each");
    assert_eq!(first_major(&iso), 0);
    // A range that starts on a third: the first full stop is later
    let from_64 = dial_stops(false, 64.0, 1600.0);
    assert_eq!((from_64[0].name.as_str(), first_major(&from_64)), ("64", 2));
    let shutter = dial_stops(true, 100_000.0, 1_000_000_000.0);
    let majors: Vec<&str> = shutter.iter().filter(|s| s.major).map(|s| s.name.as_str()).collect();
    assert_eq!(majors, ["1 s", "0.5 s", "1/4", "1/8", "1/15", "1/30", "1/60", "1/125", "1/250", "1/500", "1/1000", "1/2000", "1/4000", "1/8000"], "{majors:?}");
}

#[test]
fn a_value_between_two_ticks_is_a_place_on_the_dial_and_back() {
    let stops = dial_stops(false, 50.0, 1600.0);
    let at = |name: &str| stops.iter().position(|s| s.name == name).unwrap();
    assert_eq!(dial_place(&stops, 400.0), (at("400"), 0.0));
    assert_eq!(dial_place(&stops, 400.2), (at("400"), 0.0), "a rounding of the phone's is still the tick");
    // 450 is on the log scale about half way from 400 to 500
    let (i, off) = dial_place(&stops, 447.0);
    assert_eq!(i, at("400"));
    assert!(off > 0.4 && off <= 0.5, "{off}");
    let (i, off) = dial_place(&stops, 360.0);
    assert_eq!(i, at("400"));
    assert!((-0.5..0.0).contains(&off), "{off}");
    // And back: the place gives the value again
    let (i, off) = dial_place(&stops, 430.0);
    let back = dial_value(&stops, i, off).unwrap();
    assert!((back - 430.0).abs() < 1.0, "{back}");
    // Past the last tick it is held to half a tick
    let (i, off) = dial_place(&stops, 1700.0);
    assert_eq!(i, stops.len() - 1);
    assert!(off > 0.0 && off <= 0.5);
    // Shutter times run the other way, and the value comes back in nanoseconds
    let slow = dial_stops(true, 100_000.0, 1_000_000_000.0);
    let thirty = slow.iter().position(|s| s.name == "1/30").unwrap();
    let (i, off) = dial_place(&slow, 1e9 / 33.0);
    assert_eq!(i, thirty, "1/33 is nearer 1/30 than 1/40");
    assert!(off > 0.0, "towards the faster one: {off}");
    let back = dial_value(&slow, i, off).unwrap();
    assert!((back - 1e9 / 33.0).abs() < 1e5, "{back}");
}

#[test]
fn exposure_times_and_isos_are_read_as_they_are_written() {
    assert_eq!(parse_shutter("1/250"), Some(4_000_000.0));
    assert_eq!(parse_shutter(" 1/33 "), Some((1e9_f64 / 33.0).round()));
    assert_eq!(parse_shutter("250"), Some(4_000_000.0), "a bare number from 1 up is the n of 1/n");
    assert_eq!(parse_shutter("0.5"), Some(500_000_000.0));
    assert_eq!(parse_shutter("0,5 s"), Some(500_000_000.0));
    assert_eq!(parse_shutter("2s"), Some(2_000_000_000.0));
    assert_eq!(parse_shutter("30\""), Some(30_000_000_000.0));
    assert_eq!(parse_shutter("8 ms"), Some(8_000_000.0));
    for bad in ["", "fast", "1/", "1/0", "-3", "1/x", "s"] {
        assert_eq!(parse_shutter(bad), None, "{bad:?}");
    }
    assert_eq!(parse_iso("400"), Some(400.0));
    assert_eq!(parse_iso("ISO 640"), Some(640.0));
    assert_eq!(parse_iso("412.4"), Some(412.0));
    for bad in ["", "iso", "-100", "0", "lots"] {
        assert_eq!(parse_iso(bad), None, "{bad:?}");
    }
}

#[test]
fn a_dial_between_ticks_sends_that_value_and_reads_it_in_its_own_words() {
    let mut r = Rig::new();
    r.streaming();
    r.ui("exposure-picked", vec![json!(1)]);
    let stops = dial_stops(false, r.cam.iso.v_min, r.cam.iso.v_max);
    let at = stops.iter().position(|s| s.name == "400").unwrap();
    r.clear();
    let shutter = r.cam.shutter.get_value() as i64;
    r.ui("iso-fine", vec![json!(at), json!(0.25)]);
    let sent = r.sent();
    let value = sent[0]["iso"].as_i64().unwrap();
    assert_eq!(sent, [json!({"action": "exposure", "iso": value, "shutter": shutter})]);
    assert!((400..500).contains(&value) && value != 400, "a quarter of the way from 400 to 500: {value}");
    let p = r.props();
    assert_eq!(p["iso-index"], at);
    assert!(p["iso-between"].as_f64().unwrap() > 0.2 && p["iso-between"].as_f64().unwrap() < 0.3);
    assert_eq!(p["iso-text"], value.to_string());
    // On a tick again it reads as the tick
    r.ui("iso-picked", vec![json!(at)]);
    assert_eq!((r.props()["iso-between"].as_f64(), r.props()["iso-text"].as_str()), (Some(0.0), Some("")));
    // The shutter, in nanoseconds
    let slow = dial_stops(true, r.cam.shutter.v_min, r.cam.shutter.v_max);
    let thirty = slow.iter().position(|s| s.name == "1/30").unwrap();
    r.clear();
    let iso = r.cam.iso.get_value() as i64;
    r.ui("shutter-fine", vec![json!(thirty), json!(0.4)]);
    let sent = r.sent();
    let ns = sent[0]["shutter"].as_i64().unwrap();
    assert_eq!(sent, [json!({"action": "exposure", "iso": iso, "shutter": ns})]);
    assert!(ns < 33_333_333 && ns > 25_000_000, "between 1/30 and 1/40: {ns}");
    assert!(r.props()["shutter-text"].as_str().unwrap().starts_with("1/3") || r.props()["shutter-text"].as_str().unwrap().starts_with("1/4"));
}

#[test]
fn a_typed_value_is_set_clamped_to_the_range_and_a_bad_one_counts_for_the_shake() {
    let mut r = Rig::new();
    r.streaming();
    r.ui("exposure-picked", vec![json!(1)]);
    r.clear();
    let iso = r.cam.iso.get_value() as i64;
    r.ui("shutter-typed", vec![json!("1/250")]);
    assert_eq!(r.sent(), [json!({"action": "exposure", "iso": iso, "shutter": 4_000_000})]);
    assert_eq!(r.props()["shutter-text"], "");
    r.clear();
    r.ui("shutter-typed", vec![json!("1/33")]);
    assert_eq!(r.sent(), [json!({"action": "exposure", "iso": iso, "shutter": 30_303_030})]);
    assert_eq!(r.props()["shutter-text"], "1/33");
    r.clear();
    let shutter = r.cam.shutter.get_value() as i64;
    r.ui("iso-typed", vec![json!("400")]);
    assert_eq!(r.sent(), [json!({"action": "exposure", "iso": 400, "shutter": shutter})]);
    // Past the lens's range it is held to it
    r.clear();
    r.ui("iso-typed", vec![json!("999999")]);
    assert_eq!(r.sent(), [json!({"action": "exposure", "iso": r.cam.iso.v_max as i64, "shutter": shutter})]);
    let before = r.props()["shutter-rejected"].as_i64().unwrap();
    r.clear();
    r.ui("shutter-typed", vec![json!("fast")]);
    assert!(r.sent().is_empty(), "nothing changed");
    assert_eq!(r.props()["shutter-rejected"].as_i64().unwrap(), before + 1);
}

#[test]
fn a_dial_that_is_off_takes_nothing_typed_or_between() {
    let mut r = Rig::new();
    r.streaming();
    r.clear();
    r.ui("iso-typed", vec![json!("400")]);
    r.ui("iso-fine", vec![json!(5), json!(0.2)]);
    assert!(r.sent().is_empty(), "auto exposure: the dial is off");
    assert_eq!(r.props()["iso-rejected"], 0, "and it does not shake: it is not asking");
}

#[test]
fn the_noise_and_sharpening_rows_say_which_row_they_are_on_hover() {
    let r = Rig::new();
    let p = r.props();
    assert_eq!(p["noise-tip-details"][2], "Reduce noise as much as possible, even if the frame rate drops.");
    assert_eq!(p["sharpening-tip-details"][0], "");
}

#[test]
fn brightness_readout_moves_by_the_phones_step_with_every_unit() {
    for step in [0.167, 0.333, 0.5, 1.0] {
        let mut r = Rig::new();
        r.cam.ae_step = step;
        let mut last: Option<f64> = None;
        for units in -6..=6_i64 {
            r.cam.on_ae_comp_changed(units);
            let shown: f64 = r.cam.ae_text.trim_end_matches(" EV").parse().unwrap();
            if let Some(before) = last {
                assert!((shown - before - step).abs() < 0.011, "step {step}: {before} to {shown} at {units} is not one step ({})", r.cam.ae_text);
            }
            last = Some(shown);
        }
    }
}

// ── typed values in the Brightness and Focus boxes ──

#[test]
fn typed_brightness_is_read_in_ev_and_lands_on_the_nearest_step() {
    for text in ["1", "+1", "1 EV", "1ev", " +1.0 EV ", "1,0"] {
        assert_eq!(parse_ev_steps(text, 0.5, -6, 6), Some(2), "{text}");
    }
    assert_eq!(parse_ev_steps("-0.7", 0.5, -6, 6), Some(-1));
    assert_eq!(parse_ev_steps("-0.7", 0.167, -12, 12), Some(-4));
    assert_eq!(parse_ev_steps("1,5", 1.0 / 3.0, -12, 12), Some(5));
    assert_eq!(parse_ev_steps("\u{2212}0,5 EV", 0.5, -6, 6), Some(-1), "the minus sign Swedish writes and a decimal comma");
    assert_eq!(parse_ev_steps("0", 0.5, -6, 6), Some(0));
    assert_eq!(parse_ev_steps("40", 0.5, -6, 6), Some(6), "past the range is held to it");
    assert_eq!(parse_ev_steps("-40", 0.5, -6, 6), Some(-6));
    for bad in ["", "EV", "abc", "inf", "nan", "1e999", "1 m"] {
        assert_eq!(parse_ev_steps(bad, 0.5, -6, 6), None, "{bad:?}");
    }
    assert_eq!(parse_ev_steps("1", 0.0, -6, 6), None, "a phone with no step has nothing to land on");
}

#[test]
fn a_brightness_readout_typed_back_lands_on_the_same_step() {
    for step in [0.1_f64, 0.167, 1.0 / 6.0, 0.25, 0.333, 1.0 / 3.0, 0.5, 1.0] {
        let max = (3.0 / step).round() as i64;
        for steps in -max..=max {
            let readout = ev_text(steps, step);
            assert_eq!(parse_ev_steps(&readout, step, -max, max), Some(steps), "step {step}: {readout}");
        }
    }
}

#[test]
fn typing_brightness_sets_the_step_and_the_readout_follows() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.ae_step = 0.5;
    r.cam.ae.set_range(-4, 4);
    r.clear();
    r.ui("ae-typed", vec![json!("1")]);
    assert!(r.sent().contains(&json!({"action": "ae_comp", "value": 2})));
    assert_eq!(r.props()["ae-comp"], 2);
    assert_eq!(r.props()["ae-text"], "+1.0 EV");
    r.clear();
    r.ui("ae-typed", vec![json!("99")]);
    assert_eq!(r.props()["ae-comp"], 4);
    assert_eq!(r.props()["ae-text"], "+2.0 EV");
    r.clear();
    r.ui("ae-typed", vec![json!("nonsense")]);
    assert!(r.sent().is_empty(), "nothing changed");
    assert_eq!(r.props()["ae-comp"], 4);
}

#[test]
fn typed_focus_is_read_in_the_phones_numbers_and_lands_on_the_nearest_position() {
    // A lens that focuses as near as 10: 10 across 1000 positions
    for text in ["2", "2,0", " 2.00 ", "2.004"] {
        assert_eq!(parse_focus_position(text, 10.0), Some(200), "{text}");
    }
    assert_eq!(parse_focus_position("0.5", 10.0), Some(50));
    assert_eq!(parse_focus_position("10", 10.0), Some(1000), "the near limit");
    assert_eq!(parse_focus_position("100", 10.0), Some(1000), "nearer than the lens goes is held to the limit");
    for text in ["inf", "INF", "Infinity", "∞", "0", "0.004"] {
        assert_eq!(parse_focus_position(text, 10.0), Some(0), "{text}: infinity");
    }
    for bad in ["", "m", "-1", "2 m", "abc", "nan", "1 EV"] {
        assert_eq!(parse_focus_position(bad, 10.0), None, "{bad:?}");
    }
    assert_eq!(parse_focus_position("1", 0.0), None, "no scale, no focus");
}

#[test]
fn a_focus_readout_typed_back_reads_the_same_and_lands_on_the_same_position_where_it_can_tell() {
    for max_diopters in [2.0, 5.0, 8.0, 10.0, 12.5, 20.0] {
        let mut r = Rig::new();
        r.cam.focus_max_diopters = max_diopters;
        for pos in 0..=FOCUS_STEPS {
            r.cam.on_focus_slider(pos);
            let readout = r.cam.focus_text.clone();
            let back = parse_focus_position(&readout, max_diopters).unwrap_or_else(|| panic!("{readout} is not read"));
            r.cam.on_focus_slider(back);
            assert_eq!(r.cam.focus_text, readout, "max {max_diopters}: {pos} reads {readout} but comes back as {back}");
            // A readout with two decimals can't tell positions closer than 0.01 apart, so exact where they're further apart
            if readout != "∞" && max_diopters / FOCUS_STEPS as f64 > 0.01 {
                assert_eq!(back, pos, "max {max_diopters}: {readout}");
            }
        }
    }
}

#[test]
fn typing_a_focus_moves_the_slider_and_the_readout_follows() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.focus_max_diopters = 8.0;
    r.cam.manual_focus = true;
    r.cam.focus_slider.enabled = true;
    r.clear();
    r.ui("focus-typed", vec![json!("2")]);
    assert_eq!(r.props()["focus-pos"], 250);
    assert_eq!(r.props()["focus-text"], "2.00");
    assert!(r.sent().contains(&json!({"action": "focus_distance", "value": 2.0})));
    r.ui("focus-typed", vec![json!("inf")]);
    assert_eq!(r.props()["focus-pos"], 0);
    assert_eq!(r.props()["focus-text"], "∞");
    r.clear();
    r.ui("focus-typed", vec![json!("far away")]);
    assert!(r.sent().is_empty(), "nothing changed");
    assert_eq!(r.props()["focus-pos"], 0);
}

#[test]
fn a_focus_slider_that_is_off_takes_nothing_typed() {
    let mut r = Rig::new();
    r.streaming();
    r.clear();
    r.ui("focus-typed", vec![json!("0.5")]);
    assert!(r.sent().is_empty());
    assert_eq!(r.props()["focus-pos"], 0);
}

#[test]
fn reset_goes_back_to_automatic_and_keeps_the_lens() {
    let mut r = Rig::new();
    r.streaming();
    r.cam.lens_id = Some("back".into());
    r.ui("exposure-picked", vec![json!(1)]);
    r.ui("wb-picked", vec![json!(1)]);
    r.ui("ae-moved", vec![json!(3)]);
    r.ui("nr-picked", vec![json!(2)]);
    assert!(r.props()["reset-shown"] == true);
    r.clear();
    r.ui("reset-clicked", vec![]);
    let mut want = CameraControl::new().config();
    want["lens"] = json!("back");
    assert_eq!(r.cam.get_config(), want);
    let sent = r.actions_sent();
    assert!(sent.contains(&"auto".to_string()) && sent.contains(&"wb_auto".to_string()), "the phone is told to go automatic: {sent:?}");
    assert_eq!(r.props()["reset-shown"], false);
    assert!(r.host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"reset-shown\":false")));
    assert!(r.saves() >= 1);
}

#[test]
fn the_declared_settings_round_trip() {
    let mut r = Rig::new();
    telescope_core::testing::settings_round_trip(&mut r.cam, &mut r.host);
}

// ── Controls the phone changes itself ──

fn phone_cam() -> Value {
    json!([{"id": "wide", "label": "Back camera", "current": true, "isoMin": 100, "isoMax": 1600, "shutterMinNs": 200_000, "shutterMaxNs": 500_000_000,
            "supportsManualSensor": true, "supportsManualWB": true, "supportsManualFocus": true, "minFocusDistance": 5.0, "hasOis": true}])
}

fn grouped_state(revs: [u64; 5], phone: &[&str], extra: Value) -> Value {
    let names = ["exposure", "wb", "focus", "zoom", "lens"];
    let origin: serde_json::Map<String, Value> = names.iter().map(|g| (g.to_string(), json!(if phone.contains(g) { "phone" } else { "computer" }))).collect();
    let revs: serde_json::Map<String, Value> = names.iter().zip(revs).map(|(g, n)| (g.to_string(), json!(n))).collect();
    with(json!({"cameras": phone_cam(), "auto": true, "ois": true, "nr_mode": 1, "revs": revs, "origin": origin}), extra)
}

fn polled(state: Value) -> Event {
    Event::PhonePolled { source_id: String::new(), session: 1, shown: true, state }
}

#[test]
fn phone_state_sends_nothing_back_and_saves_nothing() {
    let mut r = Rig::new();
    r.start();
    r.clear();
    // The phone has stabilisation off and the card has it on: the card shows the phone, it doesn't send its own
    r.state(grouped_state([0; 5], &[], json!({"ois": false})));
    r.flush();
    assert!(!r.cam.ois.checked);
    assert!(r.sent().is_empty(), "{:?}", r.sent());
    assert_eq!(r.saves(), 0);
    assert_eq!(r.cam.get_config()["ois"], true, "what the phone shows isn't what is saved");
}

#[test]
fn a_group_the_phone_changed_is_taken_in_and_nothing_else_is() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([1, 0, 0, 0, 0], &[], json!({})));
    r.cam.set_config(&json!({"ois": true, "nr_mode": 2, "exp_manual": false})).unwrap();
    r.cam.set_nr(2, true);
    r.flush();
    r.clear();
    // The phone person set ISO and shutter by hand, and (in the same state) the phone shows other desktop-only values
    let moved = grouped_state([2, 0, 0, 0, 0], &["exposure"], json!({"auto": false, "iso": 800, "shutter_ns": 8_000_000, "ois": false, "nr_mode": 0}));
    r.event(polled(moved));
    assert!(r.cam.manual_exp && close(r.cam.iso.get_value(), 800.0, 0.01) && close(r.cam.shutter.get_value(), 8_000_000.0, 0.01));
    assert!(r.cam.ois.checked && r.cam.nr == 2, "stabilisation and noise reduction have no group: they stay the person's");
    assert!(r.sent().is_empty());
    assert_eq!(r.saves(), 0);
    let saved = r.cam.get_config();
    assert_eq!(saved["exp_manual"], false, "adopted values aren't saved");
    assert!(saved["iso"].as_f64().unwrap() < 200.0, "the 800 the phone shows isn't saved");
    // The person's own edit afterwards is saved, with the rest of the person's settings as they were
    r.ui("exposure-picked", vec![json!(0)]);
    assert_eq!(r.cam.get_config()["exp_manual"], false);
    r.ui("ae-moved", vec![json!(2.0)]);
    assert_eq!(r.cam.get_config()["ae_comp"], 2);
    assert_eq!(r.cam.get_config()["nr_mode"], 2);
}

#[test]
fn a_poll_with_no_group_the_phone_moved_leaves_the_card_alone() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([1, 1, 1, 0, 0], &[], json!({})));
    r.cam.iso.set_value(900.0);
    // Revisions that rose from this computer's own controls are no news
    r.event(polled(grouped_state([2, 1, 3, 0, 0], &[], json!({"auto": true}))));
    assert!(close(r.cam.iso.get_value(), 900.0, 0.01));
}

#[test]
fn a_white_balance_and_a_focus_the_phone_set_show_on_the_card() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({})));
    r.clear();
    let state = grouped_state([0, 1, 1, 0, 0], &["wb", "focus"], json!({"wb_manual": true, "wb_mode": "kelvin", "wb_kelvin": 3800, "wb_tint": -20,
                                                                           "focus_mode": "manual", "focus_distance": 2.5}));
    r.event(polled(state));
    assert!(r.cam.manual_wb && r.cam.kelvin.value == 3800 && r.cam.tint.value == -20);
    assert!(r.cam.manual_focus && r.cam.focus_slider.value == 500);
    assert!(r.sent().is_empty());
}

fn hold_cam() -> Value {
    json!([{"id": "front", "label": "Front camera", "current": true, "isoMin": 100, "isoMax": 1600, "shutterMinNs": 200_000, "shutterMaxNs": 500_000_000,
            "supportsManualSensor": false, "supportsManualWB": false, "supportsManualFocus": false, "minFocusDistance": 0.0}])
}

fn with_cams(mut state: Value, cams: Value) -> Value {
    state["cameras"] = cams;
    state
}

#[test]
fn a_lens_without_manual_control_holds_with_the_cameras_locks() {
    let mut r = Rig::new();
    r.start();
    r.state(with_cams(grouped_state([0; 5], &[], json!({})), hold_cam()));
    r.clear();
    let props = r.props();
    assert_eq!((props["exposure-hold"].clone(), props["wb-hold"].clone(), props["focus-hold"].clone()), (json!(true), json!(true), json!(true)));
    assert_eq!(props["exposure-disabled"], json!([false, false]), "Hold can be picked");
    r.ui("exposure-picked", vec![json!(1)]);
    r.ui("wb-picked", vec![json!(1)]);
    r.ui("focus-picked", vec![json!(2)]);
    assert_eq!(r.sent(), [json!({"action": "ae_lock", "value": "1"}), json!({"action": "awb_lock", "value": "1"}), json!({"action": "af_lock", "value": "1"})]);
    assert!(!r.cam.manual_exp && !r.cam.iso.enabled && !r.cam.manual_wb && !r.cam.manual_focus && !r.cam.focus_slider.enabled, "the dials stay off");
    assert_eq!(r.cam.get_config()["exp_manual"], false, "a hold isn't a saved manual mode");
    r.clear();
    r.ui("exposure-picked", vec![json!(0)]);
    r.ui("wb-picked", vec![json!(0)]);
    r.ui("focus-picked", vec![json!(0)]);
    assert_eq!(r.sent(), [json!({"action": "ae_lock", "value": "0"}), json!({"action": "awb_lock", "value": "0"}), json!({"action": "af_lock", "value": "0"})]);
}

#[test]
fn a_lock_the_phone_holds_shows_as_hold_and_sends_nothing() {
    let mut r = Rig::new();
    r.start();
    r.state(with_cams(grouped_state([0; 5], &[], json!({})), hold_cam()));
    r.clear();
    r.event(polled(with_cams(grouped_state([1, 0, 1, 0, 0], &["exposure", "focus"], json!({"ae_lock": true, "af_lock": true})), hold_cam())));
    assert!(r.cam.exp.index == 1 && r.cam.focus.index == 2 && r.cam.wb.index == 0);
    assert!(!r.cam.manual_exp && !r.cam.manual_focus);
    assert!(r.sent().is_empty());
    r.event(polled(with_cams(grouped_state([2, 0, 2, 0, 0], &["exposure", "focus"], json!({"ae_lock": false, "af_lock": false})), hold_cam())));
    assert!(r.cam.exp.index == 0 && r.cam.focus.index == 0);
}

#[test]
fn focus_regained_shows_the_phones_live_state_and_not_the_saved_settings() {
    let mut r = Rig::new();
    r.start();
    // The phone person went manual focus on this stream
    r.state(grouped_state([0, 0, 1, 0, 0], &["focus"], json!({"focus_mode": "manual", "focus_distance": 2.0})));
    r.cam.on_focus_lost(&mut r.host);
    // The panels showed another stream meanwhile, and this stream's saved settings come back with it
    r.cam.set_config(&json!({"focus_manual": false})).unwrap();
    assert!(!r.cam.manual_focus);
    r.clear();
    r.gained();
    assert!(r.cam.manual_focus && r.cam.focus_slider.value == 400, "the card shows the manual focus the phone has");
    assert!(r.sent().is_empty());
    assert_eq!(r.cam.get_config()["focus_manual"], false, "the saved settings stay the person's");
}

#[test]
fn a_lens_the_phone_switched_is_shown_without_telling_it_or_saving_it() {
    let mut r = Rig::new();
    r.start();
    let two = |current: usize, rev: u64, origin: &[&str]| {
        let mut s = grouped_state([0, 0, 0, 0, rev], origin, json!({}));
        s["cameras"] = json!([{"id": "wide", "label": "Back camera", "current": current == 0}, {"id": "tele", "label": "Back camera (tele)", "current": current == 1}]);
        s
    };
    r.state(two(0, 0, &[]));
    r.clear();
    r.event(polled(two(1, 1, &["lens"])));
    assert_eq!(r.cam.lenses.checked, Some(1));
    assert!(r.sent().is_empty());
    assert!(!r.host.events.iter().any(|e| matches!(e, Event::CameraSwitched { .. })), "the window announces it, once, from the state it keeps");
    assert_eq!(r.cam.get_config()["lens"], Value::Null);
}

#[test]
fn manual_exposure_and_white_balance_go_out_in_one_control_each() {
    let mut r = Rig::new();
    r.streaming();
    r.ui("exposure-picked", vec![json!(1)]);
    let stops = dial_stops(false, r.cam.iso.v_min, r.cam.iso.v_max);
    let at = stops.iter().position(|s| s.name == "400").unwrap();
    r.clear();
    r.ui("iso-picked", vec![json!(at)]);
    let exposure = r.sent().pop().unwrap();
    assert_eq!(exposure["action"], "exposure");
    assert!(close(exposure["iso"].as_f64().unwrap(), 400.0, 0.02) && exposure["shutter"].as_i64().unwrap() > 0);
    r.ui("wb-picked", vec![json!(1)]);
    r.clear();
    r.ui("kelvin-moved", vec![json!(4200.0)]);
    assert_eq!(r.sent(), [json!({"action": "wb_kelvin", "kelvin": 4200, "tint": 0})]);
}

// ── Streams the panels leave and come back to ──

fn polled_behind(state: Value) -> Event {
    Event::PhonePolled { source_id: String::new(), session: 0, shown: false, state }
}

#[test]
fn back_on_a_tile_the_card_shows_what_the_phone_did_meanwhile() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({})));
    r.cam.on_focus_lost(&mut r.host);
    // The phone person went manual with ISO and shutter while the panels showed another stream
    r.event(polled_behind(grouped_state([1, 0, 0, 0, 0], &["exposure"], json!({"auto": false, "iso": 640, "shutter_ns": 8_000_000}))));
    r.clear();
    r.gained();
    assert!(r.cam.manual_exp && close(r.cam.iso.get_value(), 640.0, 0.01), "the card shows the state from after it left");
    assert!(r.sent().is_empty());
}

#[test]
fn the_first_focus_on_a_stream_already_running_shows_its_state_and_sends_nothing() {
    let mut r = Rig::new();
    r.cam.set_config(&json!({"exp_manual": false, "iso": 100, "ois": true, "nr_mode": 2})).unwrap();
    // A stream that started behind the panels: its state came in, and the card never heard it start
    r.event(Event::StreamState { source_id: String::new(), state: grouped_state([3, 0, 0, 0, 0], &["exposure"], json!({"auto": false, "iso": 800, "shutter_ns": 4_000_000})) });
    r.clear();
    r.gained();
    assert!(r.sent().is_empty(), "the phone has its own values, the saved profile doesn't go over them: {:?}", r.sent());
    assert!(r.cam.manual_exp && close(r.cam.iso.get_value(), 800.0, 0.01));
    assert_eq!(r.cam.get_config()["iso"].as_f64().map(|v| v.round()), Some(100.0), "and none of it is saved");
}

#[test]
fn the_first_focus_on_a_stream_nothing_is_known_of_starts_it_as_before() {
    let mut r = Rig::new();
    r.clear();
    r.gained();
    assert!(!r.sent().is_empty(), "no state yet, so the card starts it from the person's settings");
}

// ── What a stop leaves behind ──

#[test]
fn what_the_phone_changed_isnt_sent_back_as_startup_settings_after_a_stop() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({})));
    r.event(polled(grouped_state([1, 0, 0, 0, 0], &["exposure"], json!({"auto": false, "iso": 800, "shutter_ns": 8_000_000}))));
    assert!(r.cam.manual_exp, "adopted while it ran");
    r.cam.on_stream_stop(&mut r.host);
    assert!(!r.cam.manual_exp && !r.cam.iso.enabled, "the card is back to what the person set");
    r.clear();
    r.start();
    let sent = r.actions_sent();
    assert!(sent.contains(&"auto".to_string()) && !sent.contains(&"exposure".to_string()), "{sent:?}");
}

#[test]
fn a_stop_keeps_what_the_person_set() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({})));
    r.ui("ae-moved", vec![json!(3.0)]);
    r.flush();
    r.cam.on_stream_stop(&mut r.host);
    assert_eq!(r.cam.ae.value, 3);
    assert_eq!(r.cam.get_config()["ae_comp"], 3);
}

// ── Readings Manual starts from ──

#[test]
fn manual_starts_from_the_latest_frame_readings() {
    let readings = |iso, shutter, focus| grouped_state([0; 5], &[], json!({"frame_iso": iso, "frame_shutter_ns": shutter, "lens_focus": focus}));
    for (after_poll, iso, shutter, focus) in [(false, 640, 8_000_000, 2.0), (true, 800, 2_000_000, 3.0)] {
        let mut r = Rig::new();
        r.start();
        r.state(readings(640, 8_000_000, 2.0));
        if after_poll {
            r.event(polled(readings(iso, shutter, focus)));
        }
        r.clear();
        r.ui("exposure-picked", vec![json!(1)]);
        let sent = r.sent();
        assert_eq!(sent, [json!({"action": "exposure_hold"})]);
        assert!(close(r.cam.iso.get_value(), f64::from(iso), 0.02));
        assert!(close(r.cam.shutter.get_value(), f64::from(shutter), 0.02));
        assert!(!r.cam.ae.enabled);
        r.clear();
        r.ui("wb-picked", vec![json!(1)]);
        assert_eq!(r.sent(), [json!({"action": "wb_hold"})]);
        r.clear();
        r.ui("focus-picked", vec![json!(2)]);
        let sent = r.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["action"], "focus_distance");
        assert!(close(sent[0]["value"].as_f64().unwrap(), focus, 0.05), "{sent:?}");
        assert_eq!(sent[1], json!({"action": "focus_mode", "value": "manual"}));
    }
}

#[test]
fn readings_of_another_lens_dont_move_manuals_start() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({"frame_iso": 100, "frame_shutter_ns": 20_000_000})));
    let mut other = grouped_state([0; 5], &[], json!({"frame_iso": 1600, "frame_shutter_ns": 1_000_000}));
    other["cameras"][0]["id"] = json!("tele");
    r.event(polled(other));
    r.clear();
    r.ui("exposure-picked", vec![json!(1)]);
    assert_eq!(r.sent(), [json!({"action": "exposure_hold"})]);
    assert!(close(r.cam.iso.get_value(), 100.0, 0.02));
}

#[test]
fn wb_hold_populates_desktop_kelvin_from_measured_gains() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({"wb_mode": "auto", "wb_r": 2.4, "wb_b": 1.2})));
    r.clear();
    r.event(polled(grouped_state([0, 1, 0, 0, 0], &["wb"], json!({"wb_mode": "hold", "wb_manual": true, "wb_r": 2.4, "wb_b": 1.2}))));
    assert!(r.cam.manual_wb);
    assert!(r.cam.kelvin.value > 5500, "warm gains should raise Kelvin above default 5500: {}", r.cam.kelvin.value);
    assert_eq!(r.cam.tint.value, 0);
}

#[test]
fn manual_white_balance_shows_what_the_phone_holds_not_an_old_reading() {
    let held = |revs, wb_mode: &str, r: f64, b: f64| grouped_state(revs, &[], json!({"wb_mode": wb_mode, "wb_manual": wb_mode != "auto", "wb_r": r, "wb_b": b}));
    let mut r = Rig::new();
    r.start();
    // The last state was read while 4000 K was set by hand; auto has moved on since
    r.state(grouped_state([0; 5], &[], json!({"wb_mode": "kelvin", "wb_manual": true, "wb_kelvin": 4000, "wb_tint": 0, "wb_r": 1.4, "wb_b": 2.1})));
    r.ui("wb-picked", vec![json!(0)]);
    r.ui("wb-picked", vec![json!(1)]);
    r.event(polled(held([0, 2, 0, 0, 0], "hold", 2.0, 2.0)));
    assert_eq!((r.cam.kelvin.value, r.cam.tint.value), (5500, 0));
    assert_eq!(r.props()["kelvin"], 5500);
    assert_eq!((r.cam.get_config()["wb_manual"].clone(), r.cam.get_config()["wb_kelvin"].clone()), (json!(true), json!(5500)));
    r.clear();
    r.ui("kelvin-moved", vec![json!(4000)]);
    assert_eq!(r.sent(), [json!({"action": "wb_kelvin", "kelvin": 4000, "tint": 0})]);
    // A state read before that says nothing about what is set now
    r.event(polled(held([0, 2, 0, 0, 0], "hold", 2.0, 2.0)));
    assert_eq!(r.cam.kelvin.value, 4000);
}

// ── A lens the phone switched while holding ──

#[test]
fn a_lens_switch_and_a_hold_in_the_same_state_leave_hold_selected() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({})));
    r.clear();
    // Revisions rose for exposure and lens together: the lens can't go manual and the phone holds the exposure on it
    r.event(polled(with_cams(grouped_state([1, 0, 0, 0, 1], &["exposure", "lens"], json!({"ae_lock": true})), hold_cam())));
    assert!(r.cam.hold_exp && r.cam.exp.index == 1, "Hold is what the card shows: {}", r.cam.exp.index);
    assert!(r.sent().is_empty());
}

// ── White balance Hold the phone couldn't take ──

#[test]
fn a_hold_the_phone_refused_puts_the_card_back_to_automatic() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({})));
    r.ui("wb-picked", vec![json!(1)]);
    assert!(r.cam.manual_wb && r.sent().contains(&json!({"action": "wb_hold"})));
    r.clear();
    r.event(Event::PhoneControlRefused {
        source_id: String::new(), session: 1, shown: true, action: "wb_hold".into(), error: "no_measurement".into(),
    });
    assert!(!r.cam.manual_wb && r.cam.wb.index == 0 && !r.cam.kelvin.enabled, "Auto again");
    assert_eq!(r.cam.get_config()["wb_manual"], false);
    assert!(r.sent().is_empty());
    assert!(r.saves() >= 1, "the person's mode is automatic again, and that is saved");
}

#[test]
fn an_exposure_hold_the_phone_refused_sends_the_dials_instead() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({"frame_iso": 400, "frame_shutter_ns": 10_000_000})));
    r.ui("exposure-picked", vec![json!(1)]);
    assert!(r.cam.manual_exp && r.sent().contains(&json!({"action": "exposure_hold"})));
    r.clear();
    r.event(Event::PhoneControlRefused {
        source_id: String::new(), session: 1, shown: true, action: "exposure_hold".into(), error: "no_measurement".into(),
    });
    assert!(r.cam.manual_exp && r.cam.exp.index == 1, "still Manual");
    assert_eq!(r.sent(), vec![json!({"action": "exposure", "iso": 400, "shutter": 10_000_000})]);
}

#[test]
fn a_poll_without_a_refusal_leaves_the_manual_white_balance_alone() {
    let mut r = Rig::new();
    r.start();
    r.state(grouped_state([0; 5], &[], json!({})));
    r.ui("wb-picked", vec![json!(1)]);
    r.event(polled(grouped_state([0; 5], &[], json!({"wb_mode": "auto", "wb_manual": false}))));
    assert!(r.cam.manual_wb, "the phone may only not have taken the hold yet");
}

// ── Reset ──

#[test]
fn reset_leaves_the_saved_lens_alone_when_the_phone_is_on_another() {
    let mut r = Rig::new();
    r.start();
    let two = |current: usize| {
        let mut s = grouped_state([0, 0, 0, 0, current as u64], if current == 1 { &["lens"] } else { &[] }, json!({}));
        s["cameras"] = json!([{"id": "wide", "label": "Back camera", "current": current == 0}, {"id": "tele", "label": "Back camera (tele)", "current": current == 1}]);
        s
    };
    r.state(two(0));
    r.cam.set_config(&json!({"lens": "wide", "ae_comp": 2})).unwrap();
    r.event(polled(two(1)));
    assert_eq!(r.cam.lens_id.as_deref(), Some("tele"), "the phone is on the tele");
    r.clear();
    r.cam.reset();
    r.flush();
    assert_eq!(r.cam.get_config()["lens"], "wide", "the lens the person picked is still the saved one");
    assert!(!r.sent().iter().any(|b| b["action"] == "camera"), "and the phone isn't switched back");
}

fn one_lens_state(auto: bool) -> Value {
    json!({
        "cameras": [{"id": "wide", "label": "Wide", "current": true, "isoMin": 100, "isoMax": 1600, "shutterMinNs": 200_000, "shutterMaxNs": 500_000_000,
            "supportsManualSensor": true, "supportsManualWB": true}],
        "auto": auto, "iso": 100, "shutter_ns": 10_000_000,
    })
}

#[test]
fn an_iso_edit_made_while_the_phone_is_manual_saves_manual() {
    let mut r = Rig::new();
    r.start();
    let mut state = one_lens_state(false);
    state["wb_manual"] = json!(true);
    state["wb_mode"] = json!("kelvin");
    state["wb_kelvin"] = json!(5000);
    state["wb_tint"] = json!(0);
    state["revs"] = json!({"exposure": 1});
    r.state(state);
    assert!(r.cam.manual_exp && r.cam.manual_wb);
    r.cam.iso.set_value(800.0);
    r.cam.on_iso_changed(800.0);
    r.cam.kelvin.set(4000);
    r.cam.on_wb_changed(4000);
    r.flush();
    let saved = r.cam.get_config();
    assert_eq!(saved["exp_manual"], true);
    assert_eq!(saved["wb_manual"], true);
}

#[test]
fn an_iso_edit_on_a_phone_set_manual_saves_the_shutter_that_went_out_with_it() {
    let mut r = Rig::new();
    r.cam.set_config(&json!({"exp_manual": false, "iso": 200, "shutter_ns": 2_000_000})).unwrap();
    r.start();
    r.state(grouped_state([1, 0, 0, 0, 0], &[], json!({})));
    r.event(polled(grouped_state([2, 0, 0, 0, 0], &["exposure"], json!({"auto": false, "iso": 800, "shutter_ns": 8_000_000}))));
    r.cam.iso.set_value(400.0);
    r.cam.on_iso_changed(400.0);
    r.flush();
    let sent = r.sent().into_iter().rev().find(|m| m["action"] == "exposure").unwrap();
    assert!(close(sent["shutter"].as_f64().unwrap(), 8_000_000.0, 0.01));
    let saved = r.cam.get_config();
    assert_eq!(saved["exp_manual"], true);
    assert!(close(saved["iso"].as_f64().unwrap(), 400.0, 0.02));
    assert!(close(saved["shutter_ns"].as_f64().unwrap(), 8_000_000.0, 0.02), "{saved}");
}

#[test]
fn a_tint_edit_on_a_phone_set_manual_saves_the_kelvin_that_went_out_with_it() {
    let mut r = Rig::new();
    r.cam.set_config(&json!({"wb_manual": false, "wb_kelvin": 5000, "wb_tint": 0})).unwrap();
    r.start();
    r.state(grouped_state([0, 1, 0, 0, 0], &[], json!({})));
    r.event(polled(grouped_state([0, 2, 0, 0, 0], &["wb"], json!({"wb_mode": "kelvin", "wb_kelvin": 3300, "wb_tint": 0, "wb_manual": true}))));
    r.cam.tint.set(15);
    r.cam.on_tint_changed(15);
    r.flush();
    let saved = r.cam.get_config();
    assert_eq!((saved["wb_manual"].clone(), saved["wb_kelvin"].clone(), saved["wb_tint"].clone()), (json!(true), json!(3300), json!(15)));
}

/// A LensLink phone's state, as its source tells it.
fn other_app() -> Value {
    json!({
        "missing_controls": ["low_light", "black_level_lock", "noise_reduction", "sharpening"],
        "cameras": [{"id": "Main (Wide)", "logicalId": null, "label": "1x Main", "current": true, "hwLevel": "", "isoMin": 34, "isoMax": 3264,
                     "shutterMinNs": 100_000, "shutterMaxNs": 33_000_000, "aeCompMin": -30, "aeCompMax": 30, "aeCompStep": 0.1,
                     "supportsManualSensor": true, "supportsAeLock": false, "supportsManualWB": true, "supportsAwbLock": false, "supportsManualFocus": true,
                     "supportsAfLock": false, "minFocusDistance": 10.0, "supportsFlash": true, "hasOis": true}],
        "auto": true, "exposure_half": "", "exposure_halves": true, "iso": null, "shutter_ns": null, "frame_iso": 320, "frame_shutter_ns": 10_000_000,
        "wb_manual": false, "wb_mode": "auto", "focus_mode": "continuous", "focus_distance": 0.0, "lens_focus": 6.0, "ae_comp": 0, "ois": true,
        "nr_mode": 1, "edge_mode": 1, "black_level_lock": false, "torch": false, "stabilization": "standard", "anti_flicker": "auto",
        "revs": {"exposure": 1, "wb": 1, "focus": 1, "zoom": 1, "lens": 1}, "origin": {},
    })
}

#[test]
fn a_phone_with_another_app_gets_the_controls_it_has() {
    let mut h = telescope_core::testing::FakeHost::new();
    let mut c = CameraControl::new();
    c.on_event(&mut h, &Event::SourceSelected { source_id: "lenslink:1".into() });
    assert_eq!(c.props()["phone-only-hidden"], true, "nothing is known of it yet");
    c.set_config(&json!({"ae_comp": 20, "anti_flicker": "50"})).unwrap();
    c.stream = Some("lenslink://phone".into());
    c.push_settings_to_phone();
    assert!(c.out.bodies.contains(&json!({"action": "ae_comp", "value": 20})), "not held to another phone's range");
    assert!(c.out.bodies.contains(&json!({"action": "anti_flicker", "value": "50"})));
    let state = other_app();
    c.on_event(&mut h, &Event::StreamState { source_id: "lenslink:1".into(), state: state.clone() });
    c.on_phone_state(&mut h, &state);
    let props = c.props();
    for (prop, value) in [("phone-only-hidden", false), ("has-low-light", false), ("has-sharpening", false), ("has-exposure", true), ("has-torch", true),
                          ("has-anti-flicker", true), ("stabilization-modes", true), ("exposure-halves", true)] {
        assert_eq!(props[prop], value, "{prop}");
    }
    assert_eq!(c.run_action(&mut h, "camera.low_light", &json!({})), None);

    // ISO by hand: what the phone froze is what the card shows and saves
    c.out = Outbox::default();
    c.pick_exposure(2);
    assert_eq!(c.out.bodies, [json!({"action": "exposure_hold", "half": "iso"})]);
    assert!(c.iso.enabled && !c.shutter.enabled && c.ae.enabled);
    c.refresh(&mut h);
    let mut frozen = state.clone();
    for (key, value) in [("auto", json!(false)), ("exposure_half", json!("iso")), ("iso", json!(250)), ("revs", json!({"exposure": 2})), ("origin", json!({"exposure": "phone"}))] {
        frozen[key] = value;
    }
    c.on_event(&mut h, &Event::PhonePolled { source_id: "lenslink:1".into(), session: 1, shown: true, state: frozen.clone() });
    let saved = c.get_config();
    assert_eq!((&saved["exp_manual"], &saved["exp_half"]), (&json!(true), &json!("iso")));
    assert!((saved["iso"].as_f64().unwrap() - 250.0).abs() < 2.0);

    // A change made on the phone shows, but isn't what the person set here
    c.last_edit = None;
    frozen["stabilization"] = json!("cinematic");
    c.on_event(&mut h, &Event::PhonePolled { source_id: "lenslink:1".into(), session: 1, shown: true, state: frozen });
    assert_eq!(c.props()["stabilization-mode"], 2);
    assert_ne!(c.get_config()["stabilization"], "cinematic");

    // Back on Auto the half is gone from the settings too
    c.pick_exposure(0);
    c.refresh(&mut h);
    assert_eq!((c.get_config()["exp_manual"].clone(), c.get_config().get("exp_half")), (json!(false), None));
}

/// The phone with a back lens that does everything, in its usual mode or with Overdrive running it; `auto` is what it shows of the exposure.
fn overdrive_phone(on: bool, auto: bool, revs: i64) -> Value {
    json!({"cameras": [{"id": "0", "current": true, "supportsManualSensor": !on, "supportsManualWB": !on, "supportsManualFocus": !on,
                        "supportsAeLock": true, "supportsAwbLock": true, "supportsAfLock": true, "minFocusDistance": 10.0, "isoMin": 50, "isoMax": 3200,
                        "shutterMinNs": 100_000, "shutterMaxNs": 1_000_000_000}],
           "overdrive_active": on, "auto": auto, "iso": 400, "shutter_ns": 10_000_000, "wb_manual": false, "wb_mode": "auto", "focus_mode": "continuous",
           "nr_mode": 2, "low_light_toggle": true, "revs": {"exposure": revs, "wb": revs, "focus": revs, "zoom": 0, "lens": 0},
           "origin": {"exposure": "phone", "wb": "phone", "focus": "phone", "zoom": "computer", "lens": "computer"}})
}

fn overdriven_rig() -> Rig {
    let mut r = Rig::new();
    r.cam.load_config(&json!({"exp_manual": true, "iso": 400, "shutter_ns": 10_000_000, "nr_mode": 2, "lens": "0"})).unwrap();
    r.start();
    r.state(overdrive_phone(false, false, 0));
    r.event(poll_of(overdrive_phone(true, true, 1)));
    r
}

fn poll_of(state: Value) -> Event {
    Event::PhonePolled { source_id: String::new(), session: 0, shown: true, state }
}

#[test]
fn overdrive_locks_what_it_takes_over_and_says_so_and_gives_the_old_values_back() {
    let mut r = overdriven_rig();
    let shown = r.props();
    assert_eq!((&shown["exposure-mode"], &shown["exposure-hold"], &shown["wb-hold"], &shown["focus-hold"]), (&json!(0), &json!(true), &json!(true), &json!(true)));
    assert_eq!(shown["exposure-tips"][1], "No manual exposure at this frame rate. Pick 30 fps for it. Hold freezes the current exposure.");
    assert_eq!((&shown["clean-up-locked"], &shown["noise-reduction"], &shown["noise-tip-details"][0]), (&json!(true), &json!(2), &json!(OVERDRIVE_LOCKS_TIP)));
    assert_eq!((&shown["black-level-lock"]["enabled"], &shown["low-light"]["enabled"], &shown["low-light"]["tip"]), (&json!(false), &json!(false), &json!(OVERDRIVE_LOCKS_TIP)));
    assert_eq!((&shown["ae-enabled"], &shown["ois"]["enabled"]), (&json!(true), &json!(true)));
    let saved = r.cam.get_config();
    assert_eq!((&saved["exp_manual"], saved["iso"].as_f64().unwrap().round(), &saved["nr_mode"]), (&json!(true), 400.0, &json!(2)), "what was set by hand stays saved");
    r.clear();
    r.ui("nr-picked", vec![json!(0)]);
    r.ui("low-light-toggled", vec![json!(true)]);
    r.cam.run_action(&mut r.host, "camera.noise_reduction", &json!({"op": "next"}));
    assert_eq!(r.sent(), Vec::<Value>::new());
    // Hold and letting go never clear what the phone keeps for later
    r.ui("exposure-picked", vec![json!(1)]);
    r.ui("exposure-picked", vec![json!(0)]);
    assert_eq!(r.sent(), [json!({"action": "ae_lock", "value": "1"}), json!({"action": "ae_lock", "value": "0"})]);
    r.event(poll_of(overdrive_phone(false, false, 2)));
    let shown = r.props();
    assert_eq!((&shown["show-manual-exposure"], &shown["wb-hold"], &shown["clean-up-locked"], &shown["low-light"]["enabled"]), (&json!(true), &json!(false), &json!(false), &json!(true)));
}

#[test]
fn a_preset_with_manual_exposure_waits_for_overdrive_to_end() {
    let mut r = overdriven_rig();
    r.clear();
    let mut host = std::mem::replace(&mut r.host, FakeHost::new());
    r.cam.apply_preset(&mut host, &json!({"exp_manual": true, "iso": 800, "shutter_ns": 5_000_000, "lens": "0"})).unwrap();
    r.host = host;
    assert!(r.actions_sent().contains(&"exposure".to_string()), "the phone keeps it: {:?}", r.sent());
    assert_eq!((r.props()["exposure-mode"].clone(), r.props()["exposure-hold"].clone()), (json!(0), json!(true)));
    let saved = r.cam.get_config();
    assert!(saved["exp_manual"] == true && (saved["iso"].as_f64().unwrap() - 800.0).abs() < 2.0, "{saved}");
}

#[test]
fn a_reconnect_under_overdrive_sends_the_manual_values_again() {
    let mut r = overdriven_rig();
    r.clear();
    r.start();
    assert!(r.sent().contains(&json!({"action": "exposure", "iso": 400, "shutter": 10_000_000})), "{:?}", r.sent());
}

#[test]
fn a_stopped_stream_leaves_nothing_locked_by_overdrive() {
    let mut r = overdriven_rig();
    assert_eq!(r.cam.why("camera.noise_reduction", &json!({})), OVERDRIVE_LOCKS_TIP);
    assert_eq!(r.cam.why("camera.low_light", &json!({})), OVERDRIVE_LOCKS_TIP);
    assert_eq!(r.cam.why("camera.iso", &json!({})), "No manual exposure at this frame rate. Pick 30 fps for it. Hold freezes the current exposure.");
    assert!(!r.cam.info_tip.contains("Not supported: Manual exposure"), "the lens can, only not now: {}", r.cam.info_tip);
    r.clear();
    r.cam.on_stream_stop(&mut r.host);
    let shown = r.props();
    assert_eq!((&shown["clean-up-locked"], &shown["exposure-hold"], &shown["black-level-lock"]["enabled"]), (&json!(false), &json!(false), &json!(true)));
    assert_eq!((&shown["exposure-tips"][1], &shown["show-manual-exposure"]), (&json!(""), &json!(true)), "what was set by hand is back on the card");
    assert_eq!(r.sent(), Vec::<Value>::new());
    assert_eq!(r.cam.get_config()["exp_manual"], true);
}

/// A camera with Telescope's camera API, as its source tells it: an aperture, a torch and two controls of its own.
fn api_camera(aperture: f64, night_light: i64) -> Value {
    let mut state = other_app();
    for (key, value) in [
        ("missing_controls", json!(["lens_choice", "stabilization", "anti_flicker", "low_light", "black_level_lock", "noise_reduction", "sharpening", "tint", "iso"])),
        ("exposure_halves", json!(false)), ("aperture_stops", json!([1.8, 2.8, 4.0])), ("aperture", json!(aperture)), ("disabled", json!([])), ("refused_text", json!("")),
        ("own_controls", json!([{"name": "nightLight", "label": "Night light", "unit": "%", "disabled": false, "value": night_light, "min": 0, "max": 100, "step": 5, "decimals": 0},
                                {"name": "mode", "label": "Mode", "unit": "", "disabled": true, "value": "day", "options": ["night", "day"]}])),
    ] {
        state[key] = value;
    }
    state
}

fn api_polled(state: Value) -> Event {
    Event::PhonePolled { source_id: "network:1".into(), session: 1, shown: true, state }
}

#[test]
fn a_cameras_aperture_is_a_setting_like_the_others_and_its_own_controls_are_only_live() {
    let mut r = Rig { cam: CameraControl::new(), host: FakeHost::new() };
    r.event(Event::SourceSelected { source_id: "network:1".into() });
    r.cam.on_stream_start(&mut r.host, &StreamInfo { source_id: "network:1".into(), url: "http://camera".into(), session: 1 });
    assert!(r.cam.actions().iter().all(|a| a.id != "camera.aperture"), "nothing says there is one yet");
    r.event(Event::StreamState { source_id: "network:1".into(), state: api_camera(2.8, 40) });
    r.state(api_camera(2.8, 40));
    r.clear();
    let props = r.props();
    for (prop, value) in [("has-lens", false), ("has-iso", false), ("has-shutter", true), ("has-tint", false), ("needs-key", false), ("aperture-enabled", true)] {
        assert_eq!(props[prop], value, "{prop}");
    }
    assert_eq!((props["f-stops"].clone(), props["f-stop"].clone()), (json!(["f/1.8", "f/2.8", "f/4"]), json!(1)));
    assert_eq!(props["f-label-from"], 1, "f/2.8 is the first full stop");
    assert_eq!((props["own-places"].clone(), props["own-texts"].clone()), (json!([8.0, 1]), json!(["40%", "day"])));
    assert_eq!((props["own-rows"][0]["steps"].clone(), props["own-rows"][1]["enabled"].clone()), (json!(20.0), json!(false)));
    assert!(r.cam.get_config().get("aperture").is_none(), "what the camera is at isn't what the person set");
    assert_eq!(props["reset-shown"], false, "nobody changed anything");

    // From the card, a shortcut (which is how the MCP server gets there too) and a preset
    let ui = |callback: &str, args: Vec<Value>| UiEvent { ui: "card".into(), callback: callback.into(), args };
    r.cam.on_ui(&mut r.host, &ui("aperture-picked", vec![json!(0)]));
    assert_eq!(r.cam.run_action(&mut r.host, "camera.aperture", &json!({"op": "set", "option": "4"})).as_deref(), Some("Aperture: f/4"));
    assert_eq!(r.sent(), [json!({"action": "aperture", "value": 1.8}), json!({"action": "aperture", "value": 4.0})]);
    let saved = r.cam.get_config();
    assert_eq!(saved["aperture"], 4.0);
    r.clear();
    let mut preset = saved.clone();
    preset["aperture"] = json!(1.8);
    r.cam.apply_preset(&mut r.host, &preset).unwrap();
    assert!(r.sent().contains(&json!({"action": "aperture", "value": 1.8})), "{:?}", r.sent());
    (preset["exp_manual"], preset["iso"], preset["shutter_ns"]) = (json!(true), json!(400), json!(20_000_000));
    assert_eq!(r.cam.preset_words(&preset), "1/50 s, f/1.8", "this camera has no ISO");

    // A drag keeps its place against answers from before it, and nothing of the camera's own is saved
    r.clear();
    r.cam.on_ui(&mut r.host, &ui("own-moved", vec![json!("nightLight"), json!(12)]));
    r.cam.on_ui(&mut r.host, &ui("own-moved", vec![json!("gone"), json!(1)]));
    assert_eq!(r.sent(), [json!({"action": "own_control", "name": "nightLight", "value": 60.0})]);
    r.event(api_polled(api_camera(1.8, 40)));
    assert_eq!(r.props()["own-texts"][0], "60%");
    r.cam.last_edit = None;
    r.event(api_polled(api_camera(2.8, 15)));
    assert_eq!((r.props()["own-texts"][0].clone(), r.props()["f-stop"].clone()), (json!("15%"), json!(1)));
    assert!(!r.cam.get_config().to_string().contains("nightLight"));

    // The key goes to the camera alone
    r.clear();
    r.event(api_polled(json!({"missing_controls": CONTROLS, "needs_key": true, "key_refused": true})));
    let props = r.props();
    assert_eq!((props["needs-key"].clone(), props["key-refused"].clone(), props["phone-only-hidden"].clone(), props["has-exposure"].clone()), (json!(true), json!(true), json!(false), json!(false)));
    r.cam.on_ui(&mut r.host, &ui("key-entered", vec![json!("sesame")]));
    assert_eq!(r.sent(), [json!({"action": "camera_key", "value": "sesame"})]);
    assert!(!r.cam.get_config().to_string().contains("sesame"));
}

#[test]
fn a_camera_offers_only_what_it_has_to_shortcuts_and_presets() {
    let mut r = Rig { cam: CameraControl::new(), host: FakeHost::new() };
    r.event(Event::SourceSelected { source_id: "network:1".into() });
    r.cam.on_stream_start(&mut r.host, &StreamInfo { source_id: "network:1".into(), url: "http://camera".into(), session: 1 });
    let mut state = api_camera(2.8, 40);
    (state["disabled"], state["auto"]) = (json!(["torch", "aperture"]), json!(false));
    r.event(Event::StreamState { source_id: "network:1".into(), state: state.clone() });
    r.state(state.clone());
    r.clear();
    for id in ["camera.lens", "camera.iso", "camera.tint"] {
        assert_eq!(r.cam.why_not(&mut r.host, id, &json!({})).as_deref(), Some("This camera doesn't have this control"), "{id}");
        assert_eq!(r.cam.run_action(&mut r.host, id, &json!({"op": "set", "value": 100})), None, "{id}");
    }
    assert_eq!(r.cam.why_not(&mut r.host, "camera.shutter", &json!({})), None);
    for id in ["camera.torch", "camera.aperture"] {
        assert_eq!(r.cam.why_not(&mut r.host, id, &json!({})).as_deref(), Some(NOT_NOW), "{id}");
    }
    assert_eq!((r.props()["torch"]["enabled"].clone(), r.props()["torch"]["tip"].clone()), (json!(false), json!(NOT_NOW)));
    assert_eq!(r.sent(), Vec::<Value>::new());

    // A preset from a camera with an aperture leaves no trace on one without
    let mut preset = r.cam.get_config();
    preset["aperture"] = json!(1.8);
    state.as_object_mut().unwrap().retain(|key, _| !key.starts_with("aperture"));
    r.event(Event::StreamState { source_id: "network:1".into(), state: state.clone() });
    r.state(state);
    r.clear();
    r.cam.apply_preset(&mut r.host, &preset).unwrap();
    assert!(r.sent().iter().all(|body| body["action"] != "aperture"), "{:?}", r.sent());
    assert!(r.cam.get_config().get("aperture").is_none());

    // One with nothing to control has no card
    r.event(Event::StreamState { source_id: "network:1".into(), state: json!({"missing_controls": CONTROLS}) });
    assert_eq!(r.props()["phone-only-hidden"], true);
}
