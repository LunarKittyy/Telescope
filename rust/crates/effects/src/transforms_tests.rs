use super::*;
use telescope_core::testing::FakeHost;
use telescope_core::view::{view_to_shown, PhoneZoom};

struct Rig {
    plugin: TransformsPlugin,
    host: FakeHost,
}

impl Rig {
    /// A card with a phone paired and the saved settings loaded, as the window does at startup.
    fn new() -> Rig {
        let mut rig = Rig { plugin: TransformsPlugin::new(), host: FakeHost::new() };
        rig.plugin.setup(&mut rig.host);
        rig.plugin.set_config(&json!({})).unwrap();
        rig.event(Event::PhonesChanged { count: 1 });
        rig
    }

    fn event(&mut self, e: Event) {
        self.plugin.on_event(&mut self.host, &e);
    }

    fn ui(&mut self, callback: &str, args: Vec<Value>) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: callback.into(), args });
    }

    fn zoom(&mut self, steps: i32) {
        self.ui("zoom-moved", vec![json!(steps as f64 / 100.0)]);
    }

    fn saves(&self) -> usize {
        self.host.calls.iter().filter(|c| *c == "schedule_save").count()
    }

    /// The newest value the card was given for a property.
    fn shown(&self, key: &str) -> Value {
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props card ")).filter_map(|j| serde_json::from_str::<Value>(j).ok())
            .find_map(|v| v.get(key).cloned()).unwrap_or(Value::Null)
    }

    fn run(&mut self, id: &str, params: Value) -> Option<String> {
        self.plugin.run_action(&mut self.host, id, &params)
    }

    fn view_status(&mut self, status: &ViewStatus) {
        self.event(Event::ViewStatus { status: serde_json::to_value(status).unwrap() });
    }
}

fn approx(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

#[test]
fn crossing_an_auto_lens_boundary_keeps_the_slider_on_the_family_scale() {
    let mut r = Rig::new();
    let auto = ViewStatus { streaming: true, zoom_auto: true, zoom_min: 0.67, ..ViewStatus::default() };
    r.view_status(&auto);
    r.zoom(90);
    r.view_status(&ViewStatus { zoom_base: 0.67, ..auto });
    assert_eq!(r.shown("zoom"), json!(0.9));
    assert_eq!(r.shown("zoom-min"), json!(0.67));
    assert_eq!(r.shown("zoom-default"), json!(1.0));
    r.zoom(50);
    assert_eq!(r.plugin.zoom(), 0.67);
}

#[test]
fn a_picked_lens_rescales_local_crop_and_displays_adopted_zoom() {
    let mut r = Rig::new();
    r.zoom(150);
    r.view_status(&ViewStatus { streaming: true, zoom_base: 3.8, zoom_min: 3.8, ..ViewStatus::default() });
    assert_eq!(r.shown("zoom"), json!(5.7));
    assert_eq!(r.shown("zoom-min"), json!(3.8));
    assert_eq!(r.shown("zoom-default"), json!(3.8));
    r.event(Event::ViewAdopted { zoom: 2.0, pan_x: 0.25, pan_y: 0.0 });
    assert_eq!(r.shown("zoom"), json!(7.6));
    assert_eq!(r.plugin.pan(), (0.25, 0.0));
    assert_eq!(r.plugin.get_config()["zoom"], json!(1.5));
    r.zoom(100);
    assert_eq!(r.plugin.zoom(), 3.8);
}

#[test]
fn a_phone_lens_change_keeps_the_zoom_the_person_set_on_a_pinned_lens() {
    let mut r = Rig::new();
    r.view_status(&ViewStatus { streaming: true, zoom_base: 0.67, zoom_min: 0.67, ..ViewStatus::default() });
    r.zoom(134);
    assert!(approx(r.plugin.get_config()["zoom"].as_f64().unwrap(), 2.0));
    // The phone goes to 1x: Auto at the main lens, then the phone's framing is adopted
    r.view_status(&ViewStatus { streaming: true, zoom_auto: true, zoom_base: 1.0, zoom_min: 0.67, ..ViewStatus::default() });
    r.event(Event::ViewAdopted { zoom: 1.0, pan_x: 0.0, pan_y: 0.0 });
    r.ui("flip-toggled", vec![json!(0), json!(true)]);
    let saved = r.plugin.get_config();
    assert!(approx(saved["zoom"].as_f64().unwrap(), 2.0), "{saved}");
    assert!(saved.get("zoom_auto").is_none(), "{saved}");
}

#[test]
fn auto_zoom_round_trips_before_the_active_lens_is_known() {
    for (zoom, zoom_base) in [(0.7, 0.67), (5.0, 3.8)] {
        let auto = ViewStatus { streaming: true, zoom_auto: true, zoom_min: 0.67, zoom_base, ..ViewStatus::default() };
        let mut r = Rig::new();
        r.view_status(&auto);
        r.ui("zoom-moved", vec![json!(zoom)]);
        r.event(Event::ViewAdopted { zoom: 1.0, pan_x: 0.0, pan_y: 0.0 });
        assert_eq!(r.shown("zoom"), json!(zoom_base));
        let saved = r.plugin.get_config();
        assert_eq!(saved["zoom"], json!(zoom));

        let mut loaded = Rig::new();
        loaded.plugin.set_config(&saved).unwrap();
        loaded.view_status(&ViewStatus::default());
        assert_eq!(loaded.plugin.get_config(), saved);
        assert_eq!(loaded.host.view_changes.last().unwrap().family_zoom, Some(zoom as f32));
        loaded.view_status(&ViewStatus { zoom_base: 1.0, ..auto.clone() });
        assert_eq!(loaded.shown("zoom"), json!(zoom));
        assert_eq!(loaded.host.view_changes.last().unwrap().family_zoom, Some(zoom as f32));
        loaded.view_status(&auto);
        assert_eq!(loaded.plugin.get_config(), saved);
        loaded.view_status(&ViewStatus::default());
        assert_eq!(loaded.plugin.get_config(), saved);
    }
}

#[test]
fn startup_max_zoom_preserves_saved_auto_zoom_until_the_lens_is_known() {
    let mut r = Rig::new();
    r.plugin.set_config(&json!({"zoom": 5.0, "zoom_auto": true})).unwrap();
    r.event(Event::MaxZoomChanged { max_zoom: 4 });
    assert_eq!(r.plugin.get_config()["zoom"], json!(5.0));
    r.view_status(&ViewStatus {
        streaming: true,
        zoom_auto: true,
        zoom_base: 3.8,
        zoom_min: 0.67,
        ..ViewStatus::default()
    });
    assert_eq!(r.shown("zoom"), json!(5.0));
    assert_eq!(r.host.view_changes.last().unwrap().family_zoom, Some(5.0));
}

#[test]
fn card_pairing_plugin_info_and_shortcuts() {
    crate::shared::tests::run_case("the_card_is_greyed_out_until_a_phone_is_paired", || {
        let mut p = TransformsPlugin::new();
        let mut host = FakeHost::new();
        p.setup(&mut host);
        let card = p.card().unwrap();
        assert_eq!(card.ui.props["active"], json!(false));
        p.on_event(&mut host, &Event::PhonesChanged { count: 1 });
        assert!(host.calls.iter().any(|c| c.contains("\"active\":true")));
    });
    crate::shared::tests::run_case("it_is_a_pinned_built_in_that_rides_in_presets_per_phone", || {
        let info = TransformsPlugin::new().info();
        assert!(info.pinned && info.in_presets && info.device_local && !info.optional && !info.required && info.category == "camera");
    });
    crate::shared::tests::run_case("visible_rotation_and_pan_controls_keep_their_shortcuts", || {
        let mut r = Rig::new();
        r.zoom(200);
        assert!(r.run("transforms.rotation", json!({"op": "set", "option": "90 CW"})).is_some());
        assert!(r.run("transforms.pan_x", json!({"op": "set", "value": 50})).is_some());
        assert!(r.run("transforms.pan_y", json!({"op": "set", "value": -25})).is_some());
        assert_eq!(r.plugin.rotation(), Some(90));
        assert_eq!(r.plugin.pan(), (0.5, -0.25));
    });
    crate::shared::tests::run_case("pan_and_zoom_shortcuts_have_nothing_to_do_while_they_cant_be_used", || {
        let mut r = Rig::new();
        assert!(r.run("transforms.pan_x", json!({"op": "set", "value": 50})).is_none(), "unzoomed there's nothing to pan");
        r.zoom(200);
        r.event(Event::ViewTaken { owner: "Auto framing".into() });
        assert!(r.run("transforms.zoom", json!({"op": "up", "amount": 1})).is_none());
        assert!(r.run("transforms.pan_x", json!({"op": "up", "amount": 1})).is_none());
        assert!(r.run("transforms.stretch_x", json!({"op": "set", "value": 120})).is_some(), "stretch isn't taken");
        let mut unpaired = TransformsPlugin::new();
        let mut host = FakeHost::new();
        assert!(unpaired.run_action(&mut host, "transforms.reset", &json!({})).is_none());
    });
}

#[test]
fn pan_map_crop_quantisation_and_disabled_state() {
    crate::shared::tests::run_case("the_maps_crop_sets_the_pan_that_puts_the_window_there", || {
        let mut r = Rig::new();
        r.zoom(200);
        // At 2x the crop's middle runs from 0.25 to 0.75 of the frame, and the pan from -1 to 1
        r.ui("map-moved", vec![json!(0.625), json!(0.25)]);
        assert_eq!(r.plugin.pan(), (0.5, -1.0));
        assert_eq!((r.host.view.pan_x, r.host.view.pan_y), (0.5, -1.0));
        r.ui("map-moved", vec![json!(0.5), json!(0.5)]);
        assert_eq!(r.plugin.pan(), (0.0, 0.0), "the middle is the middle");
    });
    crate::shared::tests::run_case("the_map_hands_over_values_the_sliders_quantise", || {
        let mut r = Rig::new();
        r.zoom(200);
        r.ui("map-moved", vec![json!(0.5 + 0.5033 / 4.0), json!(0.0)]);
        assert_eq!(r.plugin.pan(), (100.0 / 200.0, -1.0), "a pan in 200ths, and held to the frame");
        assert_eq!((r.shown("pan-x"), r.shown("pan-y")), (json!(0.5), json!(-1.0)));
        r.ui("map-moved", vec![json!(0.5), json!(0.5)]);
        assert_eq!(r.plugin.pan(), (0.0, 0.0));
        r.zoom(100);
        assert_eq!(r.shown("pan-enabled"), json!(false));
    });
    crate::shared::tests::run_case("the_map_does_nothing_while_the_pan_cant_be_used", || {
        let mut r = Rig::new();
        r.ui("map-moved", vec![json!(0.3), json!(0.3)]);
        assert_eq!(r.plugin.pan(), (0.0, 0.0), "unzoomed there is nothing to pan");
        r.zoom(200);
        r.event(Event::ViewTaken { owner: "Auto framing".into() });
        r.ui("map-moved", vec![json!(0.3), json!(0.3)]);
        assert_eq!(r.plugin.pan(), (0.0, 0.0), "the view is someone else's");
    });
    crate::shared::tests::run_case("putting_the_maps_crop_back_in_the_middle_leaves_the_zoom_alone", || {
        // A double-click on the map puts the crop in the middle and on the zoom slider back to 1 (its default), each leaving the other alone
        let mut r = Rig::new();
        r.zoom(420);
        r.ui("map-moved", vec![json!(0.5 + 0.7 * (1.0 - 1.0 / 4.2) / 2.0), json!(0.5)]);
        assert!(r.plugin.pan().0 != 0.0);
        r.ui("map-moved", vec![json!(0.5), json!(0.5)]);
        assert_eq!((r.plugin.pan().0, r.plugin.zoom()), (0.0, 4.2));
        r.ui("map-moved", vec![json!(0.7), json!(0.5)]);
        r.zoom(100);
        assert_eq!((r.plugin.zoom(), r.plugin.pan().0), (1.0, 0.0));
    });
    crate::shared::tests::run_case("the_map_cant_be_dragged_while_something_else_has_the_view", || {
        let mut r = Rig::new();
        r.zoom(250);
        r.event(Event::ViewTaken { owner: "Auto framing".into() });
        assert_eq!(r.shown("pan-enabled"), json!(false));
        r.ui("map-moved", vec![json!(0.7), json!(0.5)]);
        assert_eq!(r.plugin.pan(), (0.0, 0.0));
    });
}

#[test]
fn handlers_zoom_one_reset_and_view_sync() {
    crate::shared::tests::run_case("handlers_update_runtime_state_and_schedule_a_save", || {
        let mut r = Rig::new();
        r.ui("flip-toggled", vec![json!(0), json!(true)]);
        r.ui("rotation-picked", vec![json!(1)]);
        r.zoom(250);
        r.plugin.pan_steps = [100, -50];
        r.plugin.on_pan_changed(&mut r.host);
        assert!(r.plugin.flips().0 && r.plugin.rotation() == Some(90) && r.plugin.zoom() == 2.5 && r.plugin.pan() == (0.5, -0.25));
        assert_eq!(r.shown("pan-enabled"), json!(true));
        assert!(r.saves() >= 4);
        assert!(r.host.view.flip_h && r.host.view.rotation == Some(90) && r.host.view.zoom == 2.5);
    });
    crate::shared::tests::run_case("returning_zoom_to_one_resets_and_disables_pan", || {
        let mut r = Rig::new();
        r.zoom(200);
        r.ui("map-moved", vec![json!(0.5 + 0.75 / 4.0), json!(0.5 - 0.75 / 4.0)]);
        assert_eq!((r.shown("pan-x"), r.shown("pan-y"), r.shown("pan-enabled")), (json!(0.75), json!(-0.75), json!(true)));
        r.zoom(100);
        assert_eq!(r.plugin.pan(), (0.0, 0.0));
        assert_eq!(r.shown("pan-enabled"), json!(false));
        assert_eq!(r.host.view.pan_x, 0.0);
        assert_eq!((r.shown("pan-x"), r.shown("pan-y")), (json!(0.0), json!(0.0)), "the pad's dot is back in the middle");
    });
    crate::shared::tests::run_case("the_view_is_what_the_card_says", || {
        let mut r = Rig::new();
        r.ui("flip-toggled", vec![json!(0), json!(true)]);
        r.ui("rotation-picked", vec![json!(1)]);
        r.ui("stretch-moved", vec![json!(0), json!(150)]);
        r.ui("stretch-moved", vec![json!(1), json!(80)]);
        let v = &r.host.view;
        assert!(v.flip_h && v.rotation == Some(90) && approx(v.stretch_x as f64, 1.5) && approx(v.stretch_y as f64, 0.8));
        assert_eq!(r.shown("stretch-x-text"), json!("150%"));
    });
    crate::shared::tests::run_case("a_plain_button_takes_no_settings_and_clicks", || {
        let mut r = Rig::new();
        let reset = r.plugin.actions().into_iter().find(|a| a.id == "transforms.reset").unwrap();
        assert!(reset.params.is_empty());
        r.zoom(200);
        assert_ne!(r.plugin.get_config()["zoom"], json!(1.0));
        assert_eq!(r.run("transforms.reset", json!({})).as_deref(), Some("Reset transforms"));
        assert_eq!(r.plugin.get_config()["zoom"], json!(1.0));
    });
    crate::shared::tests::run_case("a_reset_clears_everything", || {
        let mut r = Rig::new();
        r.plugin.set_config(&json!({"flip_h": true, "rotation": "90 CW", "zoom": 3.0, "pan_x": 0.4, "stretch_x": 1.5})).unwrap();
        r.event(Event::StreamStopped);
        r.run("transforms.reset", json!({}));
        assert_eq!(r.plugin.get_config(), TransformsPlugin::new().get_config());
        assert!(!r.host.view.flip_h && r.host.view.rotation.is_none() && r.host.view.zoom == 1.0);
    });
}

#[test]
fn config_round_trip_zoom_pan_and_damage_fallback() {
    crate::shared::tests::run_case("config_round_trip_updates_the_card", || {
        let mut r = Rig::new();
        let cfg = json!({"flip_h": true, "flip_v": true, "rotation": "180", "zoom": 3.0, "pan_x": 0.4, "pan_y": -0.6, "stretch_x": 1.5, "stretch_y": 0.75});
        r.plugin.set_config(&cfg).unwrap();
        assert_eq!(r.plugin.get_config(), cfg);
        r.event(Event::StreamStopped);
        assert_eq!(r.shown("pan-enabled"), json!(true));
        assert_eq!(r.shown("rotation"), json!(2));
    });
    crate::shared::tests::run_case("the_settings_keep_the_keys_and_order_python_saved", || {
        let r = Rig::new();
        let cfg = r.plugin.get_config();
        let keys: Vec<&String> = cfg.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["flip_h", "flip_v", "rotation", "zoom", "pan_x", "pan_y", "stretch_x", "stretch_y"]);
        assert_eq!(cfg, json!({"flip_h": false, "flip_v": false, "rotation": "None", "zoom": 1.0, "pan_x": 0.0, "pan_y": 0.0, "stretch_x": 1.0, "stretch_y": 1.0}));
    });
    crate::shared::tests::run_case("a_saved_zoom_loads_exactly", || {
        for zoom in [1.15, 2.03, 2.3, 4.1] {
            let mut r = Rig::new();
            r.plugin.set_config(&json!({"zoom": zoom})).unwrap();
            assert!(approx(r.plugin.get_config()["zoom"].as_f64().unwrap(), zoom), "{zoom}");
        }
    });
    crate::shared::tests::run_case("saved_pan_config_updates_the_runtime_state", || {
        let mut r = Rig::new();
        r.plugin.set_config(&json!({"zoom": 2.0, "pan_x": 0.75, "pan_y": -0.5})).unwrap();
        assert_eq!(r.plugin.pan(), (0.75, -0.5));
        let pan = r.plugin.pan_props();
        assert!(approx(pan["pan-x"].as_f64().unwrap(), 0.75));
    });
    crate::shared::tests::run_case("a_damaged_saved_zoom_or_pan_falls_back_instead_of_breaking_frames", || {
        let mut r = Rig::new();
        r.plugin.set_config(&json!({"zoom": 2.0, "pan_x": "nan", "pan_y": 7})).unwrap();
        assert_eq!(r.plugin.pan(), (0.0, 1.0));
        r.plugin.set_config(&json!({"zoom": "big"})).unwrap();
        assert_eq!(r.plugin.get_config()["zoom"], json!(1.0));
        r.event(Event::StreamStopped);
        assert!(telescope_core::view_step::steps(&r.host.view).is_empty(), "frames go through at their own size: {:?}", r.host.view);
    });
    crate::shared::tests::run_case("a_preset_is_applied_at_once", || {
        let mut r = Rig::new();
        r.host.calls.clear();
        r.plugin.apply_preset(&mut r.host, &json!({"zoom": 2.0, "rotation": "180"})).unwrap();
        assert!(r.host.view.zoom == 2.0 && r.host.view.rotation == Some(180));
    });
    crate::shared::tests::run_case("a_saved_half_step_rounds_to_even_like_pythons_round", || {
        // 112.5 steps: Python's round() gives 112, not 113, and 137.5 gives 138. The zoom is saved as it came in, only the slider rounds it
        let mut r = Rig::new();
        r.plugin.set_config(&json!({"zoom": 1.125, "stretch_x": 1.125, "stretch_y": 1.375})).unwrap();
        let cfg = r.plugin.get_config();
        assert_eq!((cfg["zoom"].as_f64().unwrap(), cfg["stretch_x"].as_f64().unwrap(), cfg["stretch_y"].as_f64().unwrap()), (1.125, 1.12, 1.38));
        // and the pan read-out, which Python rounds the same way (12.5 gives 12, 13.5 gives 14)
        assert_eq!(TransformsPlugin::pan_label(0.125), TransformsPlugin::pan_label(0.12));
        assert_eq!(TransformsPlugin::pan_label(0.135), TransformsPlugin::pan_label(0.14));
    });
}

#[test]
fn stretch_and_lens_correction_config_and_view() {
    crate::shared::tests::run_case("stretch_saves_loads_and_resets", || {
        let mut r = Rig::new();
        r.plugin.set_config(&json!({"stretch_x": 1.25, "stretch_y": 0.7})).unwrap();
        r.event(Event::StreamStopped);
        assert!(approx(r.plugin.get_config()["stretch_x"].as_f64().unwrap(), 1.25) && approx(r.plugin.get_config()["stretch_y"].as_f64().unwrap(), 0.7));
        assert!(approx(r.host.view.stretch_y as f64, 0.7));
        r.plugin.set_config(&json!({"stretch_x": "junk", "stretch_y": 9})).unwrap();
        assert_eq!(r.plugin.stretch(), (1.0, 2.0));
        r.ui("reset-clicked", vec![]);
        assert_eq!((r.host.view.stretch_x, r.host.view.stretch_y), (1.0, 1.0));
        assert_eq!(r.plugin.get_config()["stretch_x"], json!(1.0));
    });
    crate::shared::tests::run_case("lens_correction_saves_loads_resets_and_reaches_the_view", || {
        let mut r = Rig::new();
        assert_eq!((r.plugin.distortion(), r.host.view.distortion), (0.0, 0.0));
        r.ui("distortion-moved", vec![json!(35)]);
        assert!(approx(r.host.view.distortion as f64, 0.35) && approx(r.plugin.distortion(), 0.35));
        assert_eq!(r.shown("distortion-text"), json!("+35%"));
        assert_eq!(r.plugin.get_config()["distortion"], json!(0.35));
        assert!(TransformsPlugin::new().get_config().get("distortion").is_none(), "an unused setting leaves the saved config as it was");
        assert!(r.saves() >= 1);
        // a preset or a saved config brings it back, and a damaged value falls back
        let saved = r.plugin.get_config();
        let mut other = Rig::new();
        other.plugin.apply_preset(&mut other.host, &saved).unwrap();
        assert!(approx(other.host.view.distortion as f64, 0.35), "a preset sets the window's view");
        assert_eq!(other.plugin.get_config(), saved);
        other.plugin.set_config(&json!({"distortion": "junk"})).unwrap();
        assert_eq!(other.plugin.distortion(), 0.0);
        other.plugin.set_config(&json!({"distortion": 9})).unwrap();
        assert_eq!(other.plugin.distortion(), 1.0);
        // a config from before lens correction has none
        other.plugin.set_config(&json!({"zoom": 2.0})).unwrap();
        assert_eq!(other.plugin.distortion(), 0.0);
        // the shortcut action and the reset
        assert!(r.run("transforms.distortion", json!({"op": "set", "value": -20})).is_some());
        assert!(approx(r.host.view.distortion as f64, -0.2));
        r.ui("reset-clicked", vec![]);
        assert_eq!((r.host.view.distortion, r.plugin.distortion()), (0.0, 0.0));
        assert_eq!(r.shown("distortion"), json!(0));
    });
    crate::shared::tests::run_case("loading_a_stretch_sets_the_view_once", || {
        let mut r = Rig::new();
        r.host.view_changes.clear();
        // every phone switch, Transforms being per phone
        r.plugin.set_config(&json!({"stretch_x": 1.25, "stretch_y": 0.7})).unwrap();
        r.event(Event::StreamStopped);
        r.event(Event::StreamStopped);
        let stretched: Vec<&ViewChange> = r.host.view_changes.iter().filter(|c| c.stretch_x.is_some() || c.stretch_y.is_some()).collect();
        // Python's call has the flips, the rotation and the stretch; here it's the whole view in one call, zoom and pan too
        let want = ViewChange { zoom: Some(1.0), family_zoom: None, pan_x: Some(0.0), pan_y: Some(0.0), flip_h: Some(false), flip_v: Some(false), rotation: Some(None), stretch_x: Some(1.25), stretch_y: Some(0.7), distortion: Some(0.0) };
        assert_eq!(stretched, [&want]);
    });
}

// The card's Reset button as a key

#[test]
fn max_zoom_slider_and_action() {
    crate::shared::tests::run_case("the_zoom_slider_follows_max_zoom", || {
        let mut r = Rig::new();
        assert_eq!(r.shown("zoom-max"), json!(10.0));
        r.zoom(800);
        r.event(Event::MaxZoomChanged { max_zoom: 5 });
        assert_eq!(r.shown("zoom-max"), json!(5.0));
        assert_eq!(r.plugin.zoom(), 5.0, "clamped, through the normal handler");
        r.event(Event::MaxZoomChanged { max_zoom: 20 });
        r.zoom(2000);
        assert_eq!(r.plugin.zoom(), 20.0);
    });
    crate::shared::tests::run_case("the_zoom_action_follows_max_zoom", || {
        let mut r = Rig::new();
        let top = |r: &mut Rig| {
            let zoom = r.plugin.actions().into_iter().find(|a| a.id == "transforms.zoom").unwrap();
            zoom.params.iter().find(|p| p["name"] == "value").unwrap()["maximum"].clone()
        };
        assert_eq!(top(&mut r), json!(10.0));
        r.host.calls.clear();
        r.event(Event::MaxZoomChanged { max_zoom: 20 });
        assert_eq!(top(&mut r), json!(20.0));
        assert!(r.host.calls.iter().any(|c| c == "refresh_actions"), "the shortcut list asks for the actions again");
    });
}

// ── What the lens dot says ───────────────────────────────────────────

fn tele() -> PhoneZoomCaps {
    PhoneZoomCaps { ratio_max: 10.0, crop_max: 4.0, freeform: true, lens_zooms: vec![3.7] }
}

#[test]
fn lens_note_messages_across_switch_and_fallback() {
    crate::shared::tests::run_case("lens_note_says_nothing_on_the_default_camera", || {
        assert_eq!(lens_note(2.0, 1.0, Some(&tele()), "~24mm OIS", "~24mm OIS", "", true), ("", String::new()));
        assert_eq!(lens_note(3.0, 1.0, None, "", "", "", true), ("", String::new()));
    });
    crate::shared::tests::run_case("lens_note_says_when_the_phone_switched", || {
        let (level, note) = lens_note(4.0, 3.7, Some(&tele()), "Tele ~85mm", "~24mm OIS", "Tele ~85mm", true);
        assert_eq!(level, "on");
        assert!(note.starts_with("Switched to Tele ~85mm") && note.contains("wobble for a moment"));
    });
    crate::shared::tests::run_case("lens_note_says_when_panning_fell_back_to_the_main_camera", || {
        let (level, note) = lens_note(4.0, 1.0, Some(&tele()), "~24mm OIS", "~24mm OIS", "Tele ~85mm", true);
        assert_eq!(level, "off");
        assert!(note.contains("Panned past what Tele ~85mm can see (~24mm OIS is used)"));
        assert!(lens_note(4.0, 1.0, Some(&tele()), "", "", "", true).1.contains("the telephoto can see"));
    });
    crate::shared::tests::run_case("lens_note_says_when_the_phone_stayed_on_the_main_camera_by_itself", || {
        let (level, note) = lens_note(4.0, 3.7, Some(&tele()), "~24mm OIS", "~24mm OIS", "Tele ~85mm", true);
        assert_eq!(level, "off");
        assert!(note.contains("The phone is still using ~24mm OIS"));
        // not while a switch may still be under way, nor when the phone doesn't say which lens it's on
        assert_eq!(lens_note(4.0, 3.7, Some(&tele()), "~24mm OIS", "~24mm OIS", "", false), ("", String::new()));
        assert_eq!(lens_note(4.0, 3.7, Some(&tele()), "", "", "", true), ("", String::new()));
    });
    crate::shared::tests::run_case("red_wins_when_the_phone_is_off_the_lens_after_switching", || {
        let (level, _) = lens_note(4.0, 1.0, Some(&tele()), "Tele ~85mm", "~24mm OIS", "Tele ~85mm", true);
        assert_eq!(level, "off", "still on the tele, but the pan already asked for the main camera");
    });
}

fn lens_state(active: &str) -> Value {
    json!({"cameras": [{"id": "1", "current": false}, {"id": "0", "current": true, "zoomRatioMax": 10.0, "cropZoomMax": 4.0, "freeformCrop": true, "lensZooms": [3.7]},
                       {"id": "2", "current": false, "label": "Back ~24mm OIS [phys]"}, {"id": "4", "current": false, "label": "Back Telephoto ~85mm OIS [phys]"}],
           "active_lens": active})
}

/// What the window's view controller would say about the zoom, for a phone on a camera with a 3.7x lens.
fn status(sent_ratio: f64, at: f64) -> ViewStatus {
    ViewStatus { streaming: true, caps: Some(tele()), sent: Some(PhoneZoom { ratio: sent_ratio, crop: 1.0, x: 0.5, y: 0.5 }), sent_ratio_at: at, desktop_zoom: 1.0, ..Default::default() }
}

fn stream() -> StreamInfo {
    StreamInfo { source_id: "a".into(), url: "http://phone/v1/video".into(), session: 0 }
}

#[test]
fn lens_dot_indicators_and_zoom_sweep() {
    crate::shared::tests::run_case("the_dot_shows_only_when_the_phone_switched_or_fell_back", || {
        let mut r = Rig::new();
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, 1.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("2"));
        assert_eq!(r.shown("dot-level"), json!(""));
        r.zoom(400);
        r.view_status(&status(3.7, now_s() - 3.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("4"));
        assert_eq!(r.shown("dot-level"), json!("on"));
        assert!(r.shown("dot-tip").as_str().unwrap().starts_with("Switched to Tele ~85mm OIS"));
        r.plugin.pan_steps = [200, 0];
        r.plugin.on_pan_changed(&mut r.host);
        r.view_status(&status(1.0, now_s() - 3.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("2"));
        assert!(r.shown("dot-tip").as_str().unwrap().contains("Panned past what Tele ~85mm OIS can see"));
        assert_eq!(r.shown("dot-level"), json!("off"));
        r.zoom(200);
        assert_eq!(r.shown("dot-level"), json!(""));
        assert!(r.shown("zoom-tip").as_str().unwrap().starts_with("Zoomed on the phone's sensor\nDots mark"));
    });
    crate::shared::tests::run_case("the_dot_goes_red_once_the_phone_had_time_to_switch_and_didnt", || {
        let mut r = Rig::new();
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, now_s() - 3.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("2"));
        r.zoom(400);
        // just asked: give it a moment
        r.view_status(&status(3.7, now_s()));
        r.plugin.on_phone_state(&mut r.host, &lens_state("2"));
        assert_eq!(r.shown("dot-level"), json!(""));
        assert!(r.host.scheduled.iter().any(|(_, t)| t == "settle"), "checked again once it had time");
        r.view_status(&status(3.7, now_s() - 3.0));
        r.event(Event::TimerFired { owner: NAME.into(), token: "settle".into() });
        assert_eq!(r.shown("dot-level"), json!("off"));
        assert!(r.shown("dot-tip").as_str().unwrap().contains("still using ~24mm OIS"));
    });
    crate::shared::tests::run_case("sweeping_the_zoom_under_a_lens_and_back_doesnt_make_the_telephoto_the_unzoomed_lens", || {
        let mut r = Rig::new();
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, now_s() - 3.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("2"));
        r.zoom(500);
        r.view_status(&status(3.7, now_s() - 3.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("4"));
        for _ in 0..3 {
            // quick back and forth, dipping under 3.7x: the phone is still on the tele meanwhile
            r.zoom(350);
            r.view_status(&status(1.0, now_s()));
            r.plugin.on_phone_state(&mut r.host, &lens_state("4"));
            r.zoom(600);
            r.view_status(&status(3.7, now_s()));
            r.plugin.on_phone_state(&mut r.host, &lens_state("4"));
        }
        r.view_status(&status(3.7, now_s() - 3.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("4"));
        assert_eq!(r.shown("dot-level"), json!("on"));
        assert!(r.shown("dot-tip").as_str().unwrap().starts_with("Switched to Tele ~85mm OIS"));
    });
}

#[test]
fn lens_marks_and_handover_retention() {
    crate::shared::tests::run_case("the_zoom_slider_marks_each_lens", || {
        let mut r = Rig::new();
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, 1.0));
        assert_eq!(r.shown("zoom-marks"), json!([3.7]));
        r.view_status(&ViewStatus::default());
        assert_eq!(r.shown("zoom-marks"), json!([]));
    });
    crate::shared::tests::run_case("a_zoom_right_on_a_lens_mark_gets_that_lens", || {
        for lens in [1.51, 2.0, 3.7, 3.9, 5.0, 6.3] {
            let caps = PhoneZoomCaps { ratio_max: 10.0, crop_max: 4.0, freeform: true, lens_zooms: vec![lens] };
            let zoom = lens_step(lens) as f64 / 100.0;
            assert_eq!(view::split_zoom(zoom, 0.0, 0.0, Some(&caps), 1.0).phone.unwrap().ratio, lens);
            // and so the dot doesn't claim it fell back (it did at 3.9x: 1/(1/3.9) is a hair under 3.9)
            assert_eq!(lens_note(zoom, lens, Some(&caps), "Tele", "Main", "Tele", true).0, "on");
        }
    });
    crate::shared::tests::run_case("back_on_a_tile_the_lenses_come_back_but_after_a_real_stop_they_dont", || {
        let mut r = Rig::new();
        r.host.streaming = true;
        r.host.focused = Some("a".into());
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, now_s() - 3.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("2"));
        r.plugin.on_focus_lost(&mut r.host);
        assert_eq!(r.shown("dot-level"), json!(""));
        r.plugin.on_focus_gained(&mut r.host, &stream());
        assert_eq!(r.plugin.default_lens, "~24mm OIS");
        r.plugin.on_focus_lost(&mut r.host);
        r.plugin.on_stream_stop(&mut r.host);
        r.plugin.on_focus_gained(&mut r.host, &stream());
        assert_eq!(r.plugin.default_lens, "~24mm OIS", "kept by the stream the panels left only until it stops");
    });
    crate::shared::tests::run_case("a_hand_over_behind_the_panels_keeps_the_lenses_and_a_new_start_doesnt", || {
        let mut r = Rig::new();
        r.host.streaming = true;
        r.host.focused = Some("a".into());
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, now_s() - 3.0));
        r.plugin.on_phone_state(&mut r.host, &lens_state("2"));
        r.plugin.on_focus_lost(&mut r.host);
        r.plugin.default_lens = String::new();
        let moved = StreamInfo { url: "http://127.0.0.1:41000/v1/video".into(), ..stream() };
        r.plugin.on_focus_gained(&mut r.host, &moved);
        assert_eq!(r.plugin.default_lens, "~24mm OIS");
        r.plugin.on_focus_lost(&mut r.host);
        r.plugin.default_lens = String::new();
        r.plugin.on_focus_gained(&mut r.host, &StreamInfo { session: 1, ..stream() });
        assert_eq!(r.plugin.default_lens, "");
    });
}

// ── Dragging and scrolling the preview ───────────────────────────────

fn drag_rig(rot: &str, flip_h: bool) -> Rig {
    let mut r = Rig::new();
    r.plugin.set_config(&json!({"flip_h": flip_h, "rotation": rot, "zoom": 2.5})).unwrap();
    r.event(Event::StreamStopped);
    r
}

#[test]
fn preview_drag_and_centre_snap() {
    crate::shared::tests::run_case("dragging_the_preview_moves_the_picture_with_the_mouse", || {
        for (rot, flip_h) in [("None", false), ("90 CW", false), ("180", true), ("90 CCW", true)] {
            let mut r = drag_rig(rot, flip_h);
            let spot = shown_to_view(0.4, 0.55, &r.plugin.geometry());
            r.event(Event::ViewDragged { du: 0.1, dv: -0.05 });
            let g = r.plugin.geometry();
            let back = view_to_shown(spot.0, spot.1, &g);
            assert!((back.0 - 0.5).abs() < 1e-5 && (back.1 - 0.5).abs() < 1e-5, "{rot}: {back:?}");
            assert!(r.saves() >= 1);
            assert_eq!(r.plugin.get_config()["pan_x"].as_f64().unwrap(), r.plugin.pan().0, "kept finer than the slider's steps");
        }
    });
    crate::shared::tests::run_case("dragging_stops_at_the_edge_and_does_nothing_unzoomed", || {
        let mut r = drag_rig("None", false);
        r.event(Event::ViewDragged { du: -5.0, dv: 0.0 });
        assert_eq!(r.plugin.pan().0, 1.0);
        assert_eq!(r.shown("pan-x"), json!(1.0));
        r.zoom(100);
        r.event(Event::ViewDragged { du: 0.3, dv: 0.3 });
        assert_eq!(r.plugin.pan(), (0.0, 0.0));
    });
    crate::shared::tests::run_case("dragging_the_preview_sticks_at_the_centre_then_lets_go", || {
        let mut r = drag_rig("None", false);
        // 2.5x: a pan of 1 is 0.75 frames off centre
        r.event(Event::ViewDragged { du: -0.3, dv: 0.0 });
        assert!(approx(r.plugin.pan().0, 0.4));
        let mut seen = Vec::new();
        for _ in 0..60 {
            // back towards the centre and past it, 0.65% of the frame at a time
            r.event(Event::ViewDragged { du: 0.0065, dv: 0.0 });
            seen.push(r.plugin.pan().0);
        }
        let stuck: Vec<usize> = seen.iter().enumerate().filter(|(_, p)| **p == 0.0).map(|(i, _)| i + 1).collect();
        assert_eq!(stuck, (44..50).collect::<Vec<_>>(), "0.3 - 0.0065k within 2% of the frame either side of the centre");
        assert!((seen[49] - (-0.025 / 0.75)).abs() < 1e-6, "lets go right where the drag is, no jump: {}", seen[49]);
        assert_eq!(r.plugin.pan().1, 0.0);
        // moved another way: the next drag starts from there
        r.ui("map-moved", vec![json!(0.65), json!(0.5)]);
        r.event(Event::ViewDragged { du: -0.001, dv: 0.0 });
        assert!(r.plugin.pan().0 > 0.5);
    });
}

#[test]
fn preview_scroll_zoom_and_ownership() {
    crate::shared::tests::run_case("scrolling_zooms_around_the_mouse", || {
        for rot in ["None", "90 CW"] {
            let mut r = drag_rig(rot, false);
            let spot = shown_to_view(0.6, 0.45, &r.plugin.geometry());
            r.event(Event::ViewScrolled { factor: 1.1, u: 0.6, v: 0.45 });
            assert_eq!(r.plugin.zoom(), 2.75);
            let back = view_to_shown(spot.0, spot.1, &r.plugin.geometry());
            assert!((back.0 - 0.6).abs() < 0.01 && (back.1 - 0.45).abs() < 0.01, "the slider's 0.01x steps: {back:?}");
            r.event(Event::ViewScrolled { factor: 1.0 / 1.1f32.powi(20), u: 0.6, v: 0.45 });
            assert!(r.plugin.zoom() == 1.0 && r.plugin.pan().0 == 0.0);
            for _ in 0..40 {
                r.event(Event::ViewScrolled { factor: 1.1, u: 0.5, v: 0.5 });
            }
            assert_eq!(r.plugin.zoom(), 10.0);
        }
    });
    crate::shared::tests::run_case("small_scrolls_add_up_and_stop_on_a_lens", || {
        let mut r = Rig::new();
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, 1.0));
        r.zoom(350);
        for _ in 0..10 {
            // a trackpad: well under a slider step each
            r.event(Event::ViewScrolled { factor: 1.002, u: 0.5, v: 0.5 });
        }
        assert!(r.plugin.zoom() > 3.5);
        r.event(Event::ViewScrolled { factor: 1.1, u: 0.5, v: 0.5 });
        assert_eq!(r.plugin.zoom(), 3.7, "stopped on the lens");
        r.event(Event::ViewScrolled { factor: 1.1, u: 0.5, v: 0.5 });
        assert!(r.plugin.zoom() > 3.7);
    });
    crate::shared::tests::run_case("scrolling_does_nothing_while_something_else_moves_the_view", || {
        let mut r = drag_rig("None", false);
        r.event(Event::ViewTaken { owner: "Auto framing".into() });
        r.event(Event::ViewScrolled { factor: 1.5, u: 0.5, v: 0.5 });
        r.event(Event::ViewDragged { du: 0.2, dv: 0.0 });
        assert_eq!((r.plugin.zoom(), r.plugin.pan()), (2.5, (0.0, 0.0)));
        assert_eq!(r.shown("zoom-free"), json!(false));
        assert!(r.shown("zoom-tip").as_str().unwrap().starts_with("Auto framing is moving the zoom and pan"));
        r.event(Event::ViewTaken { owner: String::new() });
        assert_eq!(r.shown("zoom-free"), json!(true));
    });
}

// ── The zoom and pan map ─────────────────────────────────────────────

#[test]
fn pan_map_frame_shape_and_decoded_size_updates() {
    crate::shared::tests::run_case("the_map_has_the_shape_of_the_frame_the_window_shows_and_no_picture", || {
        let mut r = Rig::new();
        r.host.aspect = 16.0 / 9.0;
        r.plugin.show_all(&mut r.host);
        assert!(approx(r.shown("map-aspect").as_f64().unwrap(), 16.0 / 9.0));
        // turned a quarter, the frame is as tall as it was wide
        r.host.aspect = 9.0 / 16.0;
        r.plugin.on_stream_start(&mut r.host, &stream());
        assert!(approx(r.shown("map-aspect").as_f64().unwrap(), 9.0 / 16.0));
        assert!(!r.host.calls.iter().any(|c| c.starts_with("set_ui_image")), "the map never asks for a picture");
    });
    crate::shared::tests::run_case("the_map_takes_the_frames_shape_once_the_first_frame_has_come", || {
        let mut r = Rig::new();
        r.host.aspect = 0.0;
        r.plugin.on_stream_start(&mut r.host, &stream());
        assert!(approx(r.shown("map-aspect").as_f64().unwrap(), 16.0 / 9.0), "no frame yet, so the usual shape");
        r.host.aspect = 4.0 / 3.0;
        r.event(Event::CameraOpened { source_id: "phone".into(), slot: 0, width: 640, height: 480 });
        assert!(approx(r.shown("map-aspect").as_f64().unwrap(), 4.0 / 3.0), "the first frame's shape is taken up");
        r.host.aspect = 3.0 / 4.0;
        r.event(Event::ViewStatus { status: json!({"streaming": true, "caps": null, "sent": null, "sent_ratio_at": 0.0, "desktop_zoom": 1.0}) });
        assert!(approx(r.shown("map-aspect").as_f64().unwrap(), 3.0 / 4.0), "a new size is followed too");
    });
    crate::shared::tests::run_case("the_map_follows_a_decoded_size_change_that_has_no_event_of_its_own", || {
        let mut r = Rig::new();
        r.host.aspect = 16.0 / 9.0;
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.host.aspect = 4.0 / 3.0;
        r.event(Event::PhoneStateUpdated { state: json!({}) });
        assert!(approx(r.shown("map-aspect").as_f64().unwrap(), 4.0 / 3.0));
        r.host.aspect = 16.0 / 9.0;
        r.event(Event::PhonePolled { source_id: "phone".into(), session: 1, shown: true, state: json!({}) });
        assert!(approx(r.shown("map-aspect").as_f64().unwrap(), 16.0 / 9.0));
    });
    crate::shared::tests::run_case("the_map_follows_any_sources_decoded_size_change", || {
        let mut r = Rig::new();
        r.host.aspect = 16.0 / 9.0;
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.host.aspect = 9.0 / 16.0;
        r.event(Event::FrameSizeChanged { source_id: "browser".into(), width: 720, height: 1280 });
        assert!(approx(r.shown("map-aspect").as_f64().unwrap(), 9.0 / 16.0));
    });
}

fn outlines(r: &Rig) -> Vec<(f64, f64, f64, f64)> {
    r.shown("lens-outlines").as_array().unwrap().iter()
        .map(|o| ["x0", "y0", "x1", "y1"].map(|k| o[k].as_f64().unwrap()))
        .map(|b| (b[0], b[1], b[2], b[3])).collect()
}

fn two_lenses() -> PhoneZoomCaps {
    PhoneZoomCaps { ratio_max: 10.0, crop_max: 4.0, freeform: true, lens_zooms: vec![2.0, 5.0] }
}

// ── Auto-rotate ──

impl Rig {
    /// The phone says how it is held, in a poll of the shown stream.
    fn held(&mut self, state: Value) {
        self.event(Event::PhonePolled { source_id: "p".into(), session: 1, shown: true, state });
    }

    fn turn(&self) -> Option<i32> {
        self.host.view.rotation
    }
}

fn held(degrees: i32) -> Value {
    held_with(degrees, "back", 90)
}

/// A state of a phone held `degrees` whose current camera faces `facing` with its sensor turned `sensor`.
fn held_with(degrees: i32, facing: &str, sensor: i32) -> Value {
    json!({"battery": 80, "orientation": degrees, "cameras": [
        {"id": "9", "facing": "back", "sensorOrientation": 90, "current": false},
        {"id": "1", "facing": facing, "sensorOrientation": sensor, "current": true},
    ]})
}

#[test]
fn auto_rotate_makes_the_picture_upright_as_the_phone_is_held_now() {
    // A back camera's picture is upright with the phone on its side the way its sensor lies (270), and a front camera's with it turned the other way (90 from its 270)
    for (mode, facing, sensor, turns) in [
        (None, "back", 90, [(0, None), (90, Some(180)), (180, None), (270, None)]),
        (None, "front", 270, [(0, None), (90, Some(180)), (180, None), (270, None)]),
        (Some(2), "back", 90, [(0, Some(90)), (90, Some(180)), (180, Some(270)), (270, None)]),
        (Some(2), "front", 270, [(0, Some(270)), (90, Some(180)), (180, Some(90)), (270, None)]),
        (Some(2), "back", 270, [(0, Some(270)), (90, None), (180, Some(90)), (270, Some(180))]),
        (Some(0), "back", 90, [(0, None), (90, None), (180, None), (270, None)]),
    ] {
        let mut r = Rig::new();
        if let Some(mode) = mode {
            r.ui("auto-rotate-picked", vec![json!(mode)]);
        }
        for (orientation, rotation) in turns {
            r.held(held_with(orientation, facing, sensor));
            assert_eq!(r.turn(), rotation, "mode {mode:?}, {facing} camera with its sensor at {sensor}, phone held at {orientation}");
        }
    }
}

#[test]
fn missing_or_zero_sensor_defaults_to_zero_and_external_cameras_never_auto_rotate() {
    let mut r = Rig::new();
    r.ui("auto-rotate-picked", vec![json!(2)]);
    r.held(held_with(0, "back", 0));
    assert_eq!(r.turn(), None);
    r.held(json!({"orientation": 90, "cameras": [{"id": "1", "facing": "back", "current": true}]}));
    assert_eq!(r.turn(), Some(90), "missing sensorOrientation defaults to 0");
    r.held(held_with(90, "external", 0));
    assert_eq!(r.turn(), None, "external camera clears and ignores auto-rotate");
    r.held(held_with(180, "external", 90));
    assert_eq!(r.turn(), None);
}

#[test]
fn applying_a_preset_keeps_the_phones_turn() {
    let mut r = Rig::new();
    r.held(held(90));
    assert_eq!(r.turn(), Some(180));
    r.plugin.apply_preset(&mut r.host, &json!({"zoom": 2.0})).unwrap();
    assert_eq!(r.turn(), Some(180));
    r.plugin.apply_preset(&mut r.host, &json!({"auto_rotate": "Off"})).unwrap();
    assert_eq!(r.turn(), None);
    r.plugin.apply_preset(&mut r.host, &json!({"auto_rotate": "Any way", "rotation": "90 CW"})).unwrap();
    assert_eq!(r.turn(), Some(270));
}

#[test]
fn switching_to_the_front_camera_turns_the_picture_the_other_way() {
    let mut r = Rig::new();
    r.ui("auto-rotate-picked", vec![json!(2)]);
    r.held(held_with(90, "back", 90));
    assert_eq!(r.turn(), Some(180));
    r.held(held_with(180, "back", 90));
    assert_eq!(r.turn(), Some(270));
    r.held(held_with(180, "front", 270));
    assert_eq!(r.turn(), Some(90));
}

#[test]
fn a_state_that_doesnt_say_how_it_is_held_keeps_the_last_turn() {
    let mut r = Rig::new();
    r.held(held(90));
    r.held(json!({"battery": 80}));
    r.held(json!({"battery": 80, "orientation": null}));
    r.event(Event::PhoneStateUpdated { state: json!({}) });
    assert_eq!(r.turn(), Some(180));
    assert_eq!(Rig::new().turn(), None, "and none before the first reading");
}

#[test]
fn the_phone_turn_goes_on_top_of_the_persons_rotation_and_isnt_saved() {
    let mut r = Rig::new();
    r.ui("rotation-picked", vec![json!(1)]);
    r.held(held(90));
    assert_eq!(r.turn(), Some(270));
    assert_eq!(r.plugin.rotation(), Some(90));
    assert_eq!(r.plugin.get_config()["rotation"], json!("90 CW"));
    assert_eq!(r.shown("rotation"), json!(1));
}

#[test]
fn the_choice_is_saved_only_when_it_isnt_the_default() {
    let mut r = Rig::new();
    assert!(r.plugin.get_config().get("auto_rotate").is_none());
    assert_eq!(r.shown("auto-rotate"), json!(1));
    r.ui("auto-rotate-picked", vec![json!(2)]);
    assert_eq!(r.plugin.get_config()["auto_rotate"], json!("Any way"));
    let cfg = r.plugin.get_config();
    r.plugin.set_config(&json!({})).unwrap();
    assert!(r.plugin.get_config().get("auto_rotate").is_none());
    r.plugin.set_config(&cfg).unwrap();
    assert_eq!(r.plugin.get_config()["auto_rotate"], json!("Any way"));
}

#[test]
fn switching_to_off_turns_the_picture_back_and_a_new_stream_is_read_afresh() {
    let mut r = Rig::new();
    r.held(held(90));
    r.ui("auto-rotate-picked", vec![json!(0)]);
    assert_eq!(r.turn(), None);
    r.ui("auto-rotate-picked", vec![json!(1)]);
    assert_eq!(r.turn(), Some(180));
    r.plugin.on_stream_stop(&mut r.host);
    assert_eq!(r.turn(), None);
    r.held(held(90));
    assert_eq!(r.turn(), Some(180), "up is up, however the phone was held when the stream started");
}

// ── What the phone framed and what is saved ──

#[test]
fn a_pan_after_a_phone_zoom_saves_the_pan_and_not_the_zoom() {
    let mut r = Rig::new();
    r.plugin.on_stream_start(&mut r.host, &stream());
    r.event(Event::ViewAdopted { zoom: 2.5, pan_x: 0.4, pan_y: -0.2 });
    assert_eq!(r.plugin.zoom(), 2.5, "the card shows the phone's zoom");
    assert_eq!(r.plugin.get_config()["zoom"], 1.0, "which isn't what is saved");
    r.plugin.on_pan_pad(&mut r.host, 0.6, 0.1);
    let saved = r.plugin.get_config();
    assert_eq!(saved["zoom"], 1.0, "panning didn't make the phone's zoom the person's: {saved}");
    assert_eq!(saved["pan_x"], 0.6);
}

#[test]
fn a_zoom_after_a_phone_zoom_saves_the_zoom_and_keeps_the_saved_pan() {
    let mut r = Rig::new();
    r.plugin.on_stream_start(&mut r.host, &stream());
    r.event(Event::ViewAdopted { zoom: 2.5, pan_x: 0.4, pan_y: -0.2 });
    r.ui("zoom-moved", vec![json!(3.0)]);
    let saved = r.plugin.get_config();
    assert_eq!(saved["zoom"], 3.0);
    assert_eq!(saved["pan_x"], 0.0, "the pan the phone made isn't the person's: {saved}");
}

#[test]
fn a_stop_gives_back_the_persons_zoom_even_after_a_pan() {
    let mut r = Rig::new();
    r.plugin.on_stream_start(&mut r.host, &stream());
    r.event(Event::ViewAdopted { zoom: 2.5, pan_x: 0.4, pan_y: -0.2 });
    r.plugin.on_pan_pad(&mut r.host, 0.6, 0.1);
    r.plugin.on_stream_stop(&mut r.host);
    assert_eq!(r.plugin.zoom(), 1.0);
}

// ── A tile round trip with the phone upside down ──

#[test]
fn back_on_a_tile_the_phone_still_held_upside_down_keeps_its_turn() {
    let mut r = Rig::new();
    r.plugin.on_stream_start(&mut r.host, &stream());
    r.held(held(90));
    assert_eq!(r.turn(), Some(180));
    r.plugin.on_focus_lost(&mut r.host);
    r.plugin.on_focus_gained(&mut r.host, &stream());
    assert_eq!(r.turn(), Some(180), "the correction stays through the round trip");
    // The state that comes in for the stream says the same, and the picture stays
    r.held(held(90));
    assert_eq!(r.turn(), Some(180));
    // A phone turned back while it was behind is followed
    r.held(held(270));
    assert_eq!(r.turn(), None);
}

#[test]
fn a_stream_that_started_again_is_read_afresh_on_its_tile() {
    let mut r = Rig::new();
    r.plugin.on_stream_start(&mut r.host, &stream());
    r.held(held(90));
    r.plugin.on_focus_lost(&mut r.host);
    r.plugin.on_focus_gained(&mut r.host, &StreamInfo { session: 9, ..stream() });
    assert_eq!(r.turn(), None);
    r.held(held(90));
    assert_eq!(r.turn(), Some(180));
}

#[test]
fn pan_map_lens_outlines_and_dedup() {
    crate::shared::tests::run_case("the_pan_map_outlines_the_longer_lenses_the_preview_does", || {
        let mut r = Rig::new();
        r.plugin.on_stream_start(&mut r.host, &stream());
        assert!(r.shown("lens-outlines").as_array().is_none_or(|a| a.is_empty()), "nothing before there is a phone to ask");
        r.view_status(&status(1.0, 1.0));
        let one = outlines(&r);
        assert_eq!(one.len(), 1);
        // the same box the preview draws for it (view::lens_boxes) with nothing zoomed or panned
        let boxes = view::lens_boxes(Some(&tele()), &Geometry::default());
        assert_eq!(one[0], (boxes[0].1, boxes[0].2, boxes[0].3, boxes[0].4));
        assert!((one[0].0 - (0.5 - 0.5 / 3.7)).abs() < 1e-9 && (one[0].2 - (0.5 + 0.5 / 3.7)).abs() < 1e-9);
        // zoom, pan, flip and rotation don't move them: they stand for the views the lenses have
        r.zoom(200);
        r.ui("map-moved", vec![json!(0.6), json!(0.5)]);
        r.run("transforms.rotation", json!({"op": "set", "option": "90 CW"}));
        assert_eq!(outlines(&r), one);
    });
    crate::shared::tests::run_case("the_outlines_follow_the_phones_lenses", || {
        let mut r = Rig::new();
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, 1.0));
        assert_eq!(outlines(&r).len(), 1);
        // another phone with two longer lenses
        r.view_status(&ViewStatus { caps: Some(two_lenses()), ..status(1.0, 1.0) });
        let two = outlines(&r);
        assert_eq!(two.len(), 2);
        assert!(two[1].0 > two[0].0, "the longer lens sees less: {two:?}");
        // a phone with none
        r.view_status(&ViewStatus { caps: Some(PhoneZoomCaps { lens_zooms: vec![], ..two_lenses() }), ..status(1.0, 1.0) });
        assert!(outlines(&r).is_empty());
        // and they go when the stream does, and come back with it
        r.view_status(&ViewStatus { caps: Some(two_lenses()), ..status(1.0, 1.0) });
        r.plugin.on_stream_stop(&mut r.host);
        assert!(outlines(&r).is_empty());
        r.plugin.on_stream_start(&mut r.host, &stream());
        assert_eq!(outlines(&r).len(), 2, "the status it had is still the phone's");
    });
    crate::shared::tests::run_case("the_outlines_are_not_sent_again_for_a_status_that_changes_nothing_about_them", || {
        let mut r = Rig::new();
        r.plugin.on_stream_start(&mut r.host, &stream());
        r.view_status(&status(1.0, 1.0));
        let sent = |r: &Rig| r.host.calls.iter().filter(|c| c.contains("lens-outlines")).count();
        let before = sent(&r);
        r.view_status(&status(3.7, now_s()));
        r.view_status(&status(1.0, now_s()));
        assert_eq!(sent(&r), before);
    });
}
