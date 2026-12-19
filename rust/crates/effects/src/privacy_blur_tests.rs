//! Privacy blur: the people count turns it on and off, and what it does then is blur all of the picture or ask for the wait screen.

use super::*;
use crate::background::tests::Ctx;
use std::sync::Mutex;
use telescope_core::frame::PixelFormat;
use telescope_core::testing::FakeHost;

const EVERY: f64 = 1.0 / 12.0;

fn person(x: f64) -> Person {
    let points = [("nose", x, 0.3), ("left_shoulder", x + 0.05, 0.45), ("right_shoulder", x - 0.05, 0.45), ("left_hip", x + 0.03, 0.8)];
    Person { points: points.iter().map(|(n, px, py)| (n.to_string(), (*px, *py, 0.99))).collect() }
}

fn people_at(xs: &[f64]) -> Vec<Value> {
    xs.iter().map(|x| person(*x).to_value()).collect()
}

#[test]
fn trigger_blurs_at_once_holds_and_handles_flicker() {
    {
        let mut trigger = Trigger::default();
        assert!(!trigger.update(1, 0.0));
        assert!(trigger.update(2, EVERY));
    }
    {
        let mut trigger = Trigger::default();
        trigger.update(3, 0.0);
        assert!(trigger.update(1, 1.0));
        assert!(trigger.update(0, 1.0 + OFF_S - 0.1));
        assert!(!trigger.update(1, 1.0 + OFF_S));
        assert!(!trigger.update(1, 20.0));
        assert!(trigger.update(2, 21.0));
    }
    {
        let mut trigger = Trigger::default();
        trigger.update(2, 0.0);
        for i in 0..100 {
            assert!(trigger.update(if i % 30 == 0 { 2 } else { 1 }, i as f64 * 0.1), "flicker tick {i}");
        }
    }
}

#[test]
fn the_count_is_what_the_model_found_not_the_steadied_one() {
    assert_eq!(found_in(&people_at(&[0.2, 0.7])), 2);
    assert_eq!(found_in(&people_at(&[0.5])), 1);
    assert_eq!(found_in(&[]), 0);
    // someone with no landmarks to make a box from isn't someone
    let blank = Person { points: Default::default() }.to_value();
    assert_eq!(found_in(&[person(0.3).to_value(), blank]), 1);
}

/// Stripes, so a blur shows: the left half and the right half can be checked apart.
fn stripes() -> Rgb {
    let mut f = Rgb::new(640, 360);
    for y in 0..360 {
        for x in (0..640).step_by(4) {
            f.set(x, y, [255, 255, 255]);
        }
    }
    f
}

fn frame_of(rgb: &Rgb) -> Frame {
    let data = rgb.data.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect();
    Frame::new(rgb.w as u32, rgb.h as u32, PixelFormat::Rgba, data)
}

fn sharp(frame: &Rgb, x0: usize, x1: usize) -> bool {
    let mut values = Vec::new();
    for y in 100..260 {
        values.extend_from_slice(&frame.data[(y * frame.w + x0) * 3..(y * frame.w + x1) * 3]);
    }
    let n = values.len() as f64;
    let mean = values.iter().map(|v| *v as f64).sum::<f64>() / n;
    (values.iter().map(|v| (*v as f64 - mean).powi(2)).sum::<f64>() / n).sqrt() > 60.0
}

struct Rig {
    plugin: PrivacyBlurPlugin,
    host: FakeHost,
    ctx: Ctx,
    clock: Arc<Mutex<f64>>,
}

impl Rig {
    fn new() -> Rig {
        let clock = Arc::new(Mutex::new(100.0));
        let reading = clock.clone();
        let mut host = FakeHost::new();
        host.focused = Some("phone".into());
        host.streaming = true;
        host.vision = Some("ready".into());
        let mut rig = Rig { plugin: PrivacyBlurPlugin::with_clock(Box::new(move || *reading.lock().unwrap())), host, ctx: Ctx(None, Default::default()), clock };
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

    fn switch_on(&mut self) {
        self.ui("switch-toggled-by-hand", vec![json!(true)]);
    }

    fn set_mode(&mut self, mode: &str) {
        let i = MODES.iter().position(|(k, _)| *k == mode).unwrap();
        self.ui("mode-picked", vec![json!(i)]);
    }

    /// This many people found in each update for this many seconds, at the quick rate.
    fn see(&mut self, people: usize, seconds: f64) {
        let xs: Vec<f64> = (0..people).map(|i| 0.2 + 0.3 * i as f64).collect();
        for _ in 0..(seconds / EVERY).round_ties_even() as u32 {
            *self.clock.lock().unwrap() += EVERY;
            self.event(Event::PeopleSeen { source_id: self.host.focused.clone().unwrap(), people: people_at(&xs) });
        }
    }

    fn step(&mut self) -> Box<dyn CpuStep> {
        let Some(FrameStep::Cpu(step)) = self.plugin.frame_step() else { panic!("a CPU step") };
        step
    }

    fn through(&self, step: &mut Box<dyn CpuStep>, rgb: &Rgb) -> Rgb {
        let mut frame = frame_of(rgb);
        step.process(&mut frame, &self.ctx);
        Rgb::from_frame(&frame).unwrap()
    }

    /// The frame after the step as it is now.
    fn process(&mut self) -> Rgb {
        let mut step = self.step();
        self.through(&mut step, &stripes())
    }

    fn wanted(&self) -> bool {
        self.host.calls.iter().rev().find_map(|c| c.strip_prefix("want_people Privacy blur ")).is_some_and(|on| on == "true")
    }

    fn shown(&self, key: &str) -> Value {
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props card ")).filter_map(|j| serde_json::from_str::<Value>(j).ok())
            .find_map(|v| v.get(key).cloned()).unwrap_or(Value::Null)
    }

    fn asks(&self) -> Vec<bool> {
        self.host.events.iter().filter_map(|e| if let Event::CoverRequested { on, .. } = e { Some(*on) } else { None }).collect()
    }
}

#[test]
fn the_second_person_blurs_the_whole_picture_at_once_and_it_stops_after_the_hold() {
    let mut rig = Rig::new();
    rig.switch_on();
    assert!(rig.wanted());
    rig.see(1, 0.5);
    assert_eq!(rig.process(), stripes());
    // one update with two people is enough
    rig.see(2, EVERY);
    let out = rig.process();
    assert_eq!(out, blurred(&stripes()));
    assert!(!sharp(&out, 100, 220) && !sharp(&out, 450, 560));
    rig.see(1, OFF_S - 0.5);
    assert_eq!(rig.process(), blurred(&stripes()));
    rig.see(1, 1.0);
    assert_eq!(rig.process(), stripes());
}

#[test]
fn nothing_blurs_with_the_switch_off() {
    let mut rig = Rig::new();
    rig.see(3, 0.5);
    assert_eq!(rig.process(), stripes());
    assert!(!rig.wanted());
}

#[test]
fn blur_now_works_without_anyone_found() {
    let mut rig = Rig::new();
    assert_eq!(rig.plugin.get_config()["on"], json!(false));
    assert!(!rig.wanted());
    rig.ui("now-clicked", vec![]);
    assert!(rig.wanted());
    assert_eq!(rig.process(), blurred(&stripes()));
    rig.ui("now-clicked", vec![]);
    assert!(!rig.wanted());
    assert_eq!(rig.process(), stripes());
}

#[test]
fn the_wait_screen_is_asked_for_and_the_picture_blurred_until_it_answers() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.set_mode("wait");
    rig.see(2, 0.5);
    assert_eq!(rig.asks(), [true]);
    assert!(rig.host.events.iter().any(|e| matches!(e, Event::CoverRequested { on: true, note: Some(note), .. } if note == "Paused for privacy")));
    // nothing answered: Wait screen is off
    assert_eq!(rig.process(), blurred(&stripes()));
    assert!(rig.shown("vision-text").as_str().unwrap().contains("Wait screen"));
    rig.event(Event::StreamCovered { covered: true });
    // the wait screen goes over it further on, so the frame is left alone
    assert_eq!(rig.process(), stripes());
    rig.see(1, OFF_S + 1.0);
    assert_eq!(rig.asks(), [true, false]);
}

#[test]
fn the_blur_mode_never_asks_for_the_wait_screen() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(2, 0.5);
    assert!(rig.asks().is_empty());
}

#[test]
fn streams_behind_the_panels_stay_blurred_and_follow_shown_blur() {
    {
        let mut rig = Rig::new();
        rig.switch_on();
        rig.see(2, 0.5);
        let mut step = rig.step();
        rig.see(1, OFF_S + 1.0);
        assert_eq!(rig.through(&mut step, &stripes()), blurred(&stripes()), "stream left blurred stays blurred");
    }
    {
        let mut rig = Rig::new();
        rig.switch_on();
        rig.see(1, 0.5);
        let mut behind = rig.step();
        let frame = stripes();
        assert_eq!(rig.through(&mut behind, &frame), frame);
        rig.see(2, 0.5);
        assert_eq!(rig.through(&mut behind, &frame), blurred(&frame), "behind blurs when shown blurs");
        rig.see(1, OFF_S + 1.0);
        assert_eq!(rig.through(&mut behind, &frame), frame);
    }
}

#[test]
fn focus_switches_keep_blurred_state_and_seed_from_tracking() {
    {
        let mut rig = Rig::new();
        let stream = StreamInfo { source_id: "x".into(), url: "url".into(), session: 0 };
        rig.switch_on();
        rig.see(2, 0.5);
        rig.plugin.on_focus_lost(&mut rig.host);
        rig.host.focused = Some("laptop".into());
        rig.plugin.on_focus_gained(&mut rig.host, &stream);
        assert_eq!(rig.process(), stripes());
        rig.plugin.on_focus_lost(&mut rig.host);
        rig.host.focused = Some("phone".into());
        rig.plugin.on_focus_gained(&mut rig.host, &stream);
        assert_eq!(rig.process(), blurred(&stripes()), "returning keeps blurred state");
    }
    {
        let mut rig = Rig::new();
        rig.switch_on();
        rig.host.tracked.insert("laptop".into(), (Vec::new(), 2));
        rig.plugin.on_focus_lost(&mut rig.host);
        rig.host.focused = Some("laptop".into());
        rig.plugin.on_focus_gained(&mut rig.host, &StreamInfo { source_id: "laptop".into(), url: "url".into(), session: 0 });
        assert_eq!(rig.process(), blurred(&stripes()), "first-seen stream starts from tracked count");
    }
}

#[test]
fn people_on_a_stream_that_isnt_shown_are_ignored() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.event(Event::PeopleSeen { source_id: "laptop".into(), people: people_at(&[0.2, 0.6]) });
    assert_eq!(rig.process(), stripes());
}

#[test]
fn keys_do_what_the_card_does() {
    let mut rig = Rig::new();
    let ids: Vec<String> = rig.plugin.actions().iter().map(|a| a.id.clone()).collect();
    assert_eq!(ids, ["privacy_blur.now", "privacy_blur.auto", "privacy_blur.mode"]);
    assert_eq!(rig.plugin.run_action(&mut rig.host, "privacy_blur.now", &json!({})).unwrap(), "Blur now: on");
    assert_eq!(rig.plugin.diagnostics(), vec![("Privacy blur".to_string(), "blurring, blur".to_string())]);
    rig.plugin.run_action(&mut rig.host, "privacy_blur.now", &json!({"mode": "off"}));
    rig.plugin.run_action(&mut rig.host, "privacy_blur.auto", &json!({"mode": "on"}));
    assert_eq!(rig.plugin.get_config()["on"], json!(true));
    // saved by the English text
    assert!(rig.plugin.run_action(&mut rig.host, "privacy_blur.mode", &json!({"value": "Show the wait screen"})).is_some());
    assert_eq!(rig.plugin.get_config()["mode"], json!("wait"));
    // a key held flips it, and letting go puts it back
    rig.plugin.run_action(&mut rig.host, "privacy_blur.now", &json!({"mode": "hold"}));
    assert!(rig.plugin.now);
    rig.plugin.release_action(&mut rig.host, "privacy_blur.now", &json!({"mode": "hold"}));
    assert!(!rig.plugin.now);
    rig.event(Event::PhonesChanged { count: 0 });
    assert!(rig.plugin.run_action(&mut rig.host, "privacy_blur.now", &json!({})).is_none());
}

#[test]
fn removed_modes_in_keys_and_config_fall_back_to_whole_picture() {
    for old in ["Blur the others", "Blur all but me"] {
        let mut rig = Rig::new();
        rig.plugin.run_action(&mut rig.host, "privacy_blur.mode", &json!({"op": "set", "option": "Show the wait screen"}));
        assert_eq!(rig.plugin.get_config()["mode"], json!("wait"));
        assert!(rig.plugin.run_action(&mut rig.host, "privacy_blur.mode", &json!({"op": "set", "option": old})).is_some(), "key {old}");
        assert_eq!(rig.plugin.get_config()["mode"], json!("blur"), "key {old}");
    }
    for old in ["others", "background", "", "Blur the others"] {
        let mut rig = Rig::new();
        rig.plugin.set_config(&json!({"on": true, "mode": old})).unwrap();
        assert_eq!(rig.plugin.get_config(), json!({"on": true, "mode": "blur"}), "config {old}");
        rig.event(Event::StreamStopped);
        rig.see(2, 0.5);
        assert_eq!(rig.process(), blurred(&stripes()), "config {old}");
        assert!(rig.asks().is_empty(), "config {old}");
    }
    let mut rig = Rig::new();
    rig.plugin.set_config(&json!({"on": true})).unwrap();
    assert_eq!(rig.plugin.get_config()["mode"], json!("blur"));
    rig.plugin.set_config(&json!({"mode": "wait"})).unwrap();
    assert_eq!(rig.plugin.get_config()["mode"], json!("wait"));
}

#[test]
fn settings_round_trip_reset_absent_vision_and_shutdown() {
    {
        let mut rig = Rig::new();
        rig.plugin.set_config(&json!({"on": true, "mode": "wait"})).unwrap();
        rig.event(Event::StreamStopped);
        assert_eq!(rig.plugin.get_config(), json!({"on": true, "mode": "wait"}));
        assert!(rig.wanted());
        rig.plugin.set_config(&json!({"on": true, "mode": "blur"})).unwrap();
        assert_eq!(rig.plugin.get_config(), json!({"on": true, "mode": "blur"}));
        rig.plugin.set_config(&json!({"on": 1, "mode": "sparkles"})).unwrap();
        assert_eq!(rig.plugin.get_config(), json!({"on": false, "mode": "blur"}));
        rig.plugin.set_config(&json!({"on": true, "mode": "wait"})).unwrap();
        rig.ui("now-clicked", vec![]);
        rig.plugin.shutdown(&mut rig.host);
        assert!(!rig.wanted());
        assert_eq!(rig.host.events.last(), Some(&Event::CoverRequested { owner: "Privacy blur".into(), on: false, note: None }));
    }
    {
        let mut rig = Rig::new();
        rig.host.vision = None;
        rig.switch_on();
        rig.event(Event::VisionStateChanged { state: "missing".into() });
        assert_eq!(rig.process(), stripes());
        rig.ui("now-clicked", vec![]);
        assert_eq!(rig.process(), blurred(&stripes()));
        rig.set_mode("wait");
        assert_eq!(rig.asks(), [true]);
        rig.plugin.shutdown(&mut rig.host);
        assert!(!rig.wanted());
    }
    {
        let mut rig = Rig::new();
        rig.ui("switch-toggled-by-hand", vec![json!(true)]);
        rig.ui("mode-picked", vec![json!(1)]);
        assert!(rig.plugin.reset_shown());
        rig.ui("reset-clicked", vec![]);
        let mut want = PrivacyBlurPlugin::new().get_config();
        want["on"] = json!(true);
        assert_eq!(rig.plugin.get_config(), want);
        assert!(!rig.plugin.reset_shown());
        assert!(rig.host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"reset-shown\":false")));
        assert!(rig.host.calls.iter().any(|c| c == "schedule_save"));
    }
}

#[test]
fn yuv_and_non_yuv_plane_blur_paths() {
    {
        let mut rig = Rig::new();
        rig.ui("now-clicked", vec![]);
        let mut frame = Frame::new(64, 36, PixelFormat::I420, vec![128; PixelFormat::I420.size(64, 36)]);
        frame.data_mut()[..64 * 36].iter_mut().enumerate().for_each(|(i, v)| *v = if i % 2 == 0 { 40 } else { 200 });
        let mut step = rig.step();
        step.process(&mut frame, &rig.ctx);
        let luma = &frame.data[..64 * 36];
        assert!(luma.iter().all(|v| (*v as i32 - 120).abs() < 12), "i420 step: {:?}", &luma[..8]);
    }
    {
        let mut frame = Frame::new(4, 4, PixelFormat::Rgba, vec![9; 64]);
        assert!(!blur_planes(&mut frame), "non-yuv skipped by plane blur");
        assert_eq!(*frame.data, vec![9; 64]);
    }
    for colour in [[200u8, 60, 40], [30, 200, 90], [120, 120, 120], [250, 250, 5], [5, 5, 5]] {
        let mut frame = Frame::new(640, 360, PixelFormat::I420, vec![0; PixelFormat::I420.size(640, 360)]);
        Rgb::filled(640, 360, colour).write_to(&mut frame);
        let before = Rgb::from_frame(&frame).unwrap();
        assert!(blur_planes(&mut frame));
        let after = Rgb::from_frame(&frame).unwrap();
        assert!(before.data.iter().zip(&after.data).all(|(a, b)| a.abs_diff(*b) <= 2), "{colour:?}: {:?} became {:?}", before.at(5, 5), after.at(5, 5));
    }
}

fn i420_scene(w: usize, h: usize) -> Frame {
    let (scene, _) = crate::peek::sample_scene(w, h);
    let mut frame = Frame::new(w as u32, h as u32, PixelFormat::I420, vec![0; PixelFormat::I420.size(w as u32, h as u32)]);
    scene.write_to(&mut frame);
    frame
}

#[test]
fn the_blur_on_yuv_planes_looks_like_the_one_in_rgb() {
    for (w, h) in [(960usize, 540usize), (641, 361)] {
        let frame = i420_scene(w, h);
        let mut want = frame.clone();
        blurred(&Rgb::from_frame(&frame).unwrap()).write_to(&mut want);
        let mut got = frame.clone();
        assert!(blur_planes(&mut got));
        assert_eq!((got.width, got.height, got.data.len()), (frame.width, frame.height, frame.data.len()));
        let (a, b) = (Rgb::from_frame(&got).unwrap(), Rgb::from_frame(&want).unwrap());
        let sum: f64 = a.data.iter().zip(&b.data).map(|(x, y)| (x.abs_diff(*y) as f64).powi(2)).sum();
        let psnr = 10.0 * (255.0f64 * 255.0 / (sum / a.data.len() as f64).max(1e-9)).log10();
        let off = a.data.iter().zip(&b.data).filter(|(x, y)| x.abs_diff(**y) > 3).count() as f64 / a.data.len() as f64;
        let (least, share) = if w % 16 == 0 && h % 4 == 0 { (39.0, 0.17) } else { (37.5, 0.31) };
        assert!(psnr > least && off < share, "{w}x{h}: {psnr:.1} dB, {:.3}% off by more than 3", off * 100.0);
    }
}

#[test]
fn the_automatic_blur_keeps_frames_running_so_nobody_walks_in_unseen() {
    let mut rig = Rig::new();
    assert!(rig.host.frames_wanted.is_empty());
    rig.switch_on();
    assert!(rig.host.frames_wanted.contains("Privacy blur"), "a paused stream would send clear frames on waking");
    rig.ui("switch-toggled-by-hand", vec![json!(false)]);
    assert!(rig.host.frames_wanted.is_empty());
    rig.ui("now-clicked", vec![]);
    assert!(rig.host.frames_wanted.is_empty(), "Blur now needs no people count");
    rig.ui("now-clicked", vec![]);
    rig.switch_on();
    rig.plugin.shutdown(&mut rig.host);
    assert!(rig.host.frames_wanted.is_empty(), "switching the plugin off lets go too");
}

#[test]
fn the_declared_settings_round_trip_and_plugin_tags() {
    let mut plugin = PrivacyBlurPlugin::new();
    let info = plugin.info();
    assert!(info.limited && !info.lab);
    telescope_core::testing::settings_round_trip(&mut plugin, &mut telescope_core::testing::FakeHost::new());
}

#[test]
fn the_host_is_told_when_it_starts_and_stops_hiding_and_not_while_it_only_has_its_step() {
    let told = |rig: &Rig| rig.host.hiding.iter().filter(|(_, id, _)| id.is_some()).cloned().collect::<Vec<_>>();
    let every = |rig: &Rig| rig.host.hiding.iter().rev().find(|(_, id, _)| id.is_none()).map(|(_, _, on)| *on);
    let mut rig = Rig::new();
    assert_eq!(told(&rig), [(NAME.to_string(), Some("phone".to_string()), false)], "its step is there, and hides nothing");
    rig.switch_on();
    rig.see(1, 0.5);
    assert_eq!(told(&rig).len(), 1, "one person, so nothing to hide");
    rig.see(2, EVERY);
    assert_eq!(told(&rig).last(), Some(&(NAME.to_string(), Some("phone".to_string()), true)));
    assert_eq!(every(&rig), Some(true), "streams with no answer of their own read the same");
    rig.see(2, 1.0);
    assert_eq!(told(&rig).len(), 2, "not said again while it carries on");
    rig.see(1, OFF_S + 1.0);
    assert_eq!(told(&rig).last(), Some(&(NAME.to_string(), Some("phone".to_string()), false)));
    assert_eq!(told(&rig).len(), 3);
    // Blur now hides with nobody found
    rig.ui("now-clicked", vec![]);
    assert_eq!(told(&rig).last(), Some(&(NAME.to_string(), Some("phone".to_string()), true)));
    rig.ui("now-clicked", vec![]);
    assert_eq!(told(&rig).last(), Some(&(NAME.to_string(), Some("phone".to_string()), false)));
}

#[test]
fn a_blurred_stream_stays_reported_hidden_while_another_is_in_front() {
    let mut rig = Rig::new();
    let stream = StreamInfo { source_id: "x".into(), url: "url".into(), session: 0 };
    rig.switch_on();
    rig.see(2, 0.5);
    rig.plugin.on_focus_lost(&mut rig.host);
    rig.host.focused = Some("laptop".into());
    rig.plugin.on_focus_gained(&mut rig.host, &stream);
    let told = rig.host.hiding.clone();
    assert_eq!(told.last(), Some(&(NAME.to_string(), Some("laptop".to_string()), false)));
    assert_eq!(told.iter().rev().find(|(_, id, _)| id.is_none()).map(|(_, _, on)| *on), Some(true), "a stream never in front still reads blurring");
    // the phone's last word is still that it hides
    let last_for = |id: &str| told.iter().rev().find(|(_, s, _)| s.as_deref() == Some(id)).map(|(_, _, on)| *on);
    assert_eq!(last_for("phone"), Some(true));
}
