//! Privacy blur: the people count turns it on and off, and what it does then is blur all of the picture or ask for the wait screen.

use super::*;
use crate::background::tests::Ctx;
use crate::cpu::Rgb;
use crate::whole_blur::{blur_planes, blurred};
use std::sync::Mutex;
use telescope_core::frame::PixelFormat;
use telescope_core::host::BackgroundStream;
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
fn it_blurs_on_the_first_update_with_two_people() {
    let mut trigger = Trigger::default();
    assert!(!trigger.update(1, 0.0));
    assert!(trigger.update(2, EVERY));
}

#[test]
fn it_stops_only_after_the_hold_with_one_or_none() {
    let mut trigger = Trigger::default();
    trigger.update(3, 0.0);
    assert!(trigger.update(1, 1.0));
    assert!(trigger.update(0, 1.0 + OFF_S - 0.1));
    assert!(!trigger.update(1, 1.0 + OFF_S));
    // and it takes a fresh two to start again
    assert!(!trigger.update(1, 20.0));
    assert!(trigger.update(2, 21.0));
}

#[test]
fn a_second_person_flickering_in_and_out_keeps_it_on() {
    let mut trigger = Trigger::default();
    trigger.update(2, 0.0);
    for i in 0..100 {
        // back every 3 s, before OFF_S runs out
        assert!(trigger.update(if i % 30 == 0 { 2 } else { 1 }, i as f64 * 0.1));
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

#[test]
fn two_faces_on_what_the_model_takes_for_one_body_are_two_people() {
    let mut rig = Rig::new();
    rig.ui("control", vec![json!("on"), json!(1)]);
    rig.see(1, 2.0);
    assert!(!rig.plugin.active);
    rig.host.faces.insert("phone".into(), 2);
    rig.see(1, EVERY);
    assert!(rig.plugin.active);
    // One face, or none that can be seen, never makes two bodies fewer
    rig.host.faces.insert("phone".into(), 1);
    rig.see(2, OFF_S * 2.0);
    assert!(rig.plugin.active);
    rig.see(1, OFF_S * 2.0);
    assert!(!rig.plugin.active);
    assert!(rig.host.calls.iter().any(|c| c == "want_faces Privacy blur true"));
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

fn running(id: &str) -> BackgroundStream {
    BackgroundStream { source_id: id.into(), name: id.into(), session: 0 }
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
        self.ui("control", vec![json!("on"), json!(1)]);
    }

    fn blur_now(&mut self) {
        let on = !self.plugin.controls.on("now");
        self.ui("control", vec![json!("now"), json!(i32::from(on))]);
    }

    fn set_mode(&mut self, mode: &str) {
        let i = MODES.iter().position(|(k, _)| *k == mode).unwrap();
        self.ui("control", vec![json!("mode"), json!(i)]);
    }

    /// This many people found in each update for this many seconds, at the quick rate.
    fn see(&mut self, people: usize, seconds: f64) {
        let id = self.host.focused.clone().unwrap();
        self.see_on(&id, people, seconds);
    }

    /// These run next to the phone, and people were looked for on them already.
    fn run_behind(&mut self, ids: &[&str]) {
        self.host.background = ids.iter().map(|id| running(id)).collect();
        self.host.live = ids.iter().map(|id| id.to_string()).chain(["phone".into()]).collect();
        self.event(Event::StreamsChanged { count: ids.len() as u32 + 1 });
        for id in ids {
            self.see_on(id, 1, FIRST_LOOKS as f64 * EVERY);
        }
    }

    /// The same as see, on any stream.
    fn see_on(&mut self, id: &str, people: usize, seconds: f64) {
        let xs: Vec<f64> = (0..people).map(|i| 0.2 + 0.3 * i as f64).collect();
        for _ in 0..(seconds / EVERY).round_ties_even() as u32 {
            *self.clock.lock().unwrap() += EVERY;
            self.event(Event::PeopleSeen { source_id: id.into(), people: people_at(&xs) });
        }
    }

    /// The panels move to this stream.
    fn show(&mut self, id: &str) {
        self.plugin.on_focus_lost(&mut self.host);
        self.host.focused = Some(id.into());
        self.plugin.on_focus_gained(&mut self.host, &StreamInfo { source_id: id.into(), url: "url".into(), session: 0 });
    }

    /// Which of these a step handed out earlier hides now. What the host was told has to say the same.
    fn hidden<'a>(&self, step: &dyn CpuStep, ids: &[&'a str]) -> Vec<&'a str> {
        let said = |id: Option<&str>| self.host.hiding.iter().rev().find(|(owner, s, _)| owner == NAME && s.as_deref() == id).map(|(_, _, on)| *on);
        ids.iter().copied().filter(|id| {
            let on = !step.idle(Some(id), false);
            assert_eq!(said(Some(id)).or(said(None)), Some(on), "what the host was told of {id}");
            on
        }).collect()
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
fn blur_now_can_be_clicked_while_the_switch_is_off() {
    let card = Rig::new().plugin.controls.markup(0);
    let button = card.lines().find(|l| l.contains("Button {")).unwrap();
    assert!(button.contains("enabled: active;"), "{button}");
}

#[test]
fn blur_now_works_without_anyone_found() {
    let mut rig = Rig::new();
    assert_eq!(rig.plugin.get_config()["on"], json!(false));
    assert!(!rig.wanted());
    rig.blur_now();
    assert!(rig.wanted());
    assert_eq!(rig.process(), blurred(&stripes()));
    rig.blur_now();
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
    // Under the wait screen too, for whatever takes the picture before that goes over it
    assert_eq!(rig.process(), blurred(&stripes()));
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
fn a_camera_left_with_two_people_stays_blurred_by_itself_until_one_is_gone() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(1, 0.5);
    rig.run_behind(&["laptop", "tablet"]);
    rig.see(2, 0.5);
    let step = rig.step();
    let all = ["phone", "laptop", "tablet"];
    assert_eq!(rig.hidden(&*step, &all), all, "the shown one hides them all");
    rig.show("laptop");
    assert_eq!(rig.hidden(&*step, &all), ["phone"]);
    rig.show("tablet");
    assert_eq!(rig.hidden(&*step, &all), ["phone"], "shown or not, another camera changes nothing on it");
    rig.see_on("phone", 1, OFF_S - 0.5);
    assert_eq!(rig.hidden(&*step, &all), ["phone"]);
    rig.see_on("phone", 1, 1.0);
    assert!(rig.hidden(&*step, &all).is_empty(), "blurred with one person there");
}

#[test]
fn one_person_on_each_of_two_cameras_blurs_neither() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(1, 0.5);
    rig.run_behind(&["laptop"]);
    let step = rig.step();
    for _ in 0..30 {
        rig.see(1, EVERY);
        rig.see_on("laptop", 1, EVERY);
        assert!(rig.hidden(&*step, &["phone", "laptop"]).is_empty());
    }
    rig.show("laptop");
    assert!(rig.hidden(&*step, &["phone", "laptop"]).is_empty());
}

#[test]
fn a_crowded_camera_that_stops_leaves_nothing_blurred() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(1, 0.5);
    rig.run_behind(&["laptop"]);
    let step = rig.step();
    rig.see_on("laptop", 2, 0.5);
    assert_eq!(rig.hidden(&*step, &["phone", "laptop"]), ["laptop"]);
    rig.host.background.clear();
    rig.host.live = vec!["phone".into()];
    rig.event(Event::StreamsChanged { count: 1 });
    assert_eq!(rig.host.hiding.iter().rfind(|(owner, _, _)| owner == NAME), Some(&(NAME.to_string(), Some("laptop".to_string()), false)));
    // a count that was still on its way
    rig.see_on("laptop", 2, EVERY);
    assert!(rig.hidden(&*step, &["phone"]).is_empty());
    // on again: the count from before is gone, and people are looked for first like at any start
    rig.host.background = vec![running("laptop")];
    rig.host.live.push("laptop".into());
    rig.event(Event::StreamsChanged { count: 2 });
    assert!(!step.idle(Some("laptop"), false));
    rig.see_on("laptop", 1, FIRST_LOOKS as f64 * EVERY);
    assert!(rig.hidden(&*step, &["phone", "laptop"]).is_empty());
}

#[test]
fn the_switch_off_clears_every_camera_and_on_again_counts_from_new() {
    let all = ["phone", "laptop", "tablet"];
    let on_the_card = |rig: &mut Rig, on: bool, _: &Value| rig.ui("control", vec![json!("on"), json!(i32::from(on))]);
    let in_active_cards = |rig: &mut Rig, on: bool, was: &Value| rig.plugin.set_switched_on(&mut rig.host, on, was);
    for switch in [on_the_card as fn(&mut Rig, bool, &Value), in_active_cards] {
        let mut rig = Rig::new();
        rig.switch_on();
        rig.see(1, 0.5);
        rig.run_behind(&["laptop", "tablet"]);
        let step = rig.step();
        rig.see(2, 0.5);
        rig.show("tablet");
        rig.see_on("laptop", 2, 0.5);
        assert_eq!(rig.hidden(&*step, &all), ["phone", "laptop"]);
        let was = rig.plugin.switched_on().unwrap().setting;
        switch(&mut rig, false, &was);
        assert!(rig.hidden(&*step, &all).is_empty());
        rig.see_on("laptop", 2, 0.5);
        assert!(rig.hidden(&*step, &all).is_empty(), "people counted with the switch off");
        switch(&mut rig, true, &was);
        assert!(rig.hidden(&*step, &all).is_empty(), "a count from before the switch went off");
        rig.see_on("laptop", 2, EVERY);
        assert_eq!(rig.hidden(&*step, &all), ["laptop"]);
    }
}

#[test]
fn blur_now_ends_on_all_but_a_crowded_camera() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(1, 0.5);
    rig.run_behind(&["laptop", "tablet"]);
    let step = rig.step();
    let all = ["phone", "laptop", "tablet"];
    rig.see_on("laptop", 2, 0.5);
    rig.blur_now();
    assert_eq!(rig.hidden(&*step, &all), all);
    rig.blur_now();
    assert_eq!(rig.hidden(&*step, &all), ["laptop"]);
    // it also ends while Blur now is down
    rig.blur_now();
    rig.see_on("laptop", 1, OFF_S + 1.0);
    assert_eq!(rig.hidden(&*step, &all), all);
    rig.blur_now();
    assert!(rig.hidden(&*step, &all).is_empty());
}

#[test]
fn a_camera_left_under_the_wait_screen_is_blurred_below_it() {
    let mut rig = Rig::new();
    rig.set_mode("wait");
    rig.switch_on();
    rig.see(2, 0.5);
    rig.event(Event::StreamCovered { covered: true });
    let mut step = rig.step();
    assert_eq!(rig.through(&mut step, &stripes()), blurred(&stripes()));
    rig.host.live.push("phone".into());
    rig.show("laptop");
    rig.event(Event::StreamCovered { covered: false });
    // the wait screen can go from its steps now, as when Wait screen is switched off
    assert_eq!(rig.through(&mut step, &stripes()), blurred(&stripes()));
}

#[test]
fn a_stream_behind_the_panels_blurs_whenever_the_shown_one_does() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(1, 0.5);
    // left while it was just you
    let mut behind = rig.step();
    let frame = stripes();
    assert_eq!(rig.through(&mut behind, &frame), frame);
    // someone walks in on the shown camera
    rig.see(2, 0.5);
    assert_eq!(rig.through(&mut behind, &frame), blurred(&frame));
    rig.see(1, OFF_S + 1.0);
    assert_eq!(rig.through(&mut behind, &frame), frame);
}

#[test]
fn blur_now_ends_on_a_stream_the_panels_left_meanwhile() {
    let mut rig = Rig::new();
    rig.blur_now();
    let mut behind = rig.step();
    rig.plugin.on_focus_lost(&mut rig.host);
    rig.host.focused = Some("laptop".into());
    rig.plugin.on_focus_gained(&mut rig.host, &StreamInfo { source_id: "x".into(), url: "url".into(), session: 0 });
    assert_eq!(rig.through(&mut behind, &stripes()), blurred(&stripes()));
    rig.blur_now();
    assert_eq!(rig.through(&mut behind, &stripes()), stripes());
    let last_for = |id: Option<&str>| rig.host.hiding.iter().rev().find(|(_, s, _)| s.as_deref() == id).map(|(_, _, on)| *on);
    assert_eq!((last_for(Some("phone")), last_for(Some("laptop")), last_for(None)), (Some(false), Some(false), Some(false)));
}

#[test]
fn a_stream_that_starts_behind_a_blurred_one_doesnt_stay_blurred() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(2, 0.5);
    let other = rig.step(); // handed to a camera that starts now
    rig.host.live.push("laptop".into());
    for _ in 0..FIRST_LOOKS {
        rig.event(Event::PeopleSeen { source_id: "laptop".into(), people: people_at(&[0.2]) });
    }
    assert!(!other.idle(Some("laptop"), false), "blurred with the shown one");
    rig.see(1, OFF_S + 1.0);
    assert!(other.idle(Some("laptop"), false), "nobody was seen there");
    assert!(other.idle(Some("phone"), false));
}

#[test]
fn coming_back_to_a_blurred_stream_keeps_it_blurred() {
    let mut rig = Rig::new();
    let stream = StreamInfo { source_id: "x".into(), url: "url".into(), session: 0 };
    rig.switch_on();
    rig.see(2, 0.5);
    rig.plugin.on_focus_lost(&mut rig.host);
    rig.host.focused = Some("laptop".into());
    rig.plugin.on_focus_gained(&mut rig.host, &stream);
    // nobody else on this one
    assert!(!rig.plugin.active);
    rig.plugin.on_focus_lost(&mut rig.host);
    rig.host.focused = Some("phone".into());
    // back, long after the pose model was closed: no update yet
    rig.plugin.on_focus_gained(&mut rig.host, &stream);
    assert_eq!(rig.process(), blurred(&stripes()));
}

#[test]
fn a_stream_seen_for_the_first_time_starts_from_what_tracking_knows() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.host.tracked.insert("laptop".into(), (Vec::new(), 2));
    rig.plugin.on_focus_lost(&mut rig.host);
    rig.host.focused = Some("laptop".into());
    rig.plugin.on_focus_gained(&mut rig.host, &StreamInfo { source_id: "laptop".into(), url: "url".into(), session: 0 });
    assert_eq!(rig.process(), blurred(&stripes()));
}

#[test]
fn a_stream_that_restarts_with_someone_there_comes_back_blurred() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(2, 0.5);
    rig.host.restarting = true;
    rig.plugin.on_stream_stop(&mut rig.host);
    rig.host.restarting = false;
    // the first frames, before anyone is looked for again
    assert_eq!(rig.process(), blurred(&stripes()));
    rig.see(1, OFF_S + 1.0);
    assert_eq!(rig.process(), stripes());
    // a real stop starts over: blurred until someone was looked for, clear with one person
    rig.see(2, 0.5);
    rig.plugin.on_stream_stop(&mut rig.host);
    assert_eq!(rig.process(), blurred(&stripes()));
    rig.see(1, FIRST_LOOKS as f64 * EVERY);
    assert_eq!(rig.process(), stripes());
}

#[test]
fn a_stream_that_starts_with_the_switch_on_is_blurred_until_people_were_looked_for() {
    let mut rig = Rig::new();
    rig.host.streaming = false;
    rig.plugin.set_config(&json!({"on": true})).unwrap();
    rig.plugin.on_plugins_ready(&mut rig.host);
    rig.host.streaming = true;
    rig.event(Event::StreamsChanged { count: 1 });
    let mut step = rig.step();
    assert_eq!(step.touch(&rig.ctx), Touch::Changes);
    assert_eq!(rig.through(&mut step, &stripes()), blurred(&stripes()));
    assert_eq!(rig.host.hiding.last(), Some(&(FIRST_LOOK.to_string(), Some("phone".to_string()), true)), "photos nobody presses for go on");
    // two people: never clear in between
    rig.see(2, EVERY);
    assert_eq!(rig.through(&mut step, &stripes()), blurred(&stripes()));
    assert_eq!(rig.host.hiding.last(), Some(&(FIRST_LOOK.to_string(), Some("phone".to_string()), false)));
    rig.see(1, OFF_S + 1.0);
    assert_eq!(rig.process(), stripes());
}

#[test]
fn a_second_person_the_first_look_misses_is_never_shown() {
    let mut rig = Rig::new();
    rig.host.streaming = false;
    rig.plugin.set_config(&json!({"on": true})).unwrap();
    rig.plugin.on_plugins_ready(&mut rig.host);
    rig.host.streaming = true;
    rig.event(Event::StreamsChanged { count: 1 });
    let mut step = rig.step();
    rig.see(0, 2.0 * EVERY);
    rig.see(1, (NOBODY_LOOKS + 1) as f64 * EVERY);
    assert_eq!(rig.through(&mut step, &stripes()), blurred(&stripes()), "clear after looks that missed someone");
    rig.see(2, EVERY);
    assert_eq!(rig.process(), blurred(&stripes()));
}

#[test]
fn a_start_with_nobody_there_is_shown_sooner_and_a_slow_computer_doesnt_keep_it_blurred() {
    let start = || {
        let mut rig = Rig::new();
        rig.host.streaming = false;
        rig.plugin.set_config(&json!({"on": true})).unwrap();
        rig.plugin.on_plugins_ready(&mut rig.host);
        rig.host.streaming = true;
        rig.event(Event::StreamsChanged { count: 1 });
        rig
    };
    let mut rig = start();
    rig.see(0, (NOBODY_LOOKS - 1) as f64 * EVERY);
    assert_eq!(rig.process(), blurred(&stripes()));
    rig.see(0, EVERY);
    assert_eq!(rig.process(), stripes());
    // three looks a second apart: the time is up before the looks are
    let mut rig = start();
    for _ in 0..2 {
        assert_eq!(rig.process(), blurred(&stripes()));
        *rig.clock.lock().unwrap() += FIRST_LOOKS_S;
        rig.see(1, EVERY);
    }
    assert_eq!(rig.process(), stripes());
}

#[test]
fn the_picture_is_left_alone_only_while_there_is_nobody_to_hide() {
    let mut rig = Rig::new();
    let idle = |step: &dyn CpuStep| (step.idle(Some("phone"), false), step.idle(None, false));
    assert_eq!(idle(&*rig.step()), (true, false), "the switch is off, and a stream nobody named may need it");
    rig.switch_on();
    rig.see(1, 1.0);
    let step = rig.step();
    assert_eq!(idle(&*step), (true, false));
    assert!(!step.idle(Some("another phone"), false), "nobody has looked for people there yet");
    // The step a stream already has wakes up with the count, before a new one is handed out
    rig.see(2, EVERY);
    assert!(!idle(&*step).0 && !idle(&*rig.step()).0);
    rig.see(1, OFF_S + 1.0);
    assert!(idle(&*rig.step()).0);
    rig.blur_now();
    assert!(!idle(&*step).0 && !idle(&*rig.step()).0);
}

#[test]
fn a_stream_isnt_kept_blurred_when_people_cant_be_looked_for() {
    for state in [vision::MISSING, vision::FAILED] {
        let mut rig = Rig::new();
        rig.host.streaming = false;
        rig.host.vision = Some(state.into());
        rig.plugin.set_config(&json!({"on": true})).unwrap();
        rig.plugin.on_plugins_ready(&mut rig.host);
        rig.host.streaming = true;
        assert_eq!(rig.process(), stripes(), "{state}");
        // The download finished or it loads after all: what is on show stays clear
        rig.host.vision = Some(vision::LOADING.into());
        rig.event(Event::VisionStateChanged { state: vision::LOADING.into() });
        assert_eq!(rig.process(), stripes(), "{state}");
    }
}

#[test]
fn a_camera_that_was_off_starts_blurred_too() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(1, 0.5);
    assert_eq!(rig.process(), stripes());
    rig.plugin.on_camera_off(&mut rig.host);
    assert_eq!(rig.process(), blurred(&stripes()));
    rig.see(1, FIRST_LOOKS as f64 * EVERY);
    assert_eq!(rig.process(), stripes());
}

#[test]
fn a_restart_for_another_size_doesnt_blur_someone_alone() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(1, 0.5);
    rig.host.restarting = true;
    rig.plugin.on_stream_stop(&mut rig.host);
    rig.host.streaming = false;
    rig.event(Event::StreamsChanged { count: 0 });
    rig.host.streaming = true;
    rig.event(Event::StreamsChanged { count: 1 });
    rig.host.restarting = false;
    assert_eq!(rig.process(), stripes());
}

#[test]
fn blur_now_is_still_on_after_telescope_restarts() {
    let mut rig = Rig::new();
    rig.blur_now();
    let kept = rig.plugin.get_config();
    assert!(rig.host.calls.iter().any(|c| c == "schedule_save"), "nothing saves it");
    let mut later = Rig::new();
    later.plugin.set_config(&kept).unwrap();
    later.plugin.on_plugins_ready(&mut later.host);
    assert_eq!(later.process(), blurred(&stripes()));
    // and off again it isn't written down
    later.blur_now();
    assert_eq!(later.process(), stripes());
    assert_eq!(later.plugin.get_config().get("now"), None);
}

#[test]
fn a_crowded_camera_that_isnt_shown_blurs_by_itself() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(1, 1.0);
    rig.run_behind(&["laptop"]);
    let step = rig.step();
    let both = ["phone", "laptop"];
    assert!(rig.hidden(&*step, &both).is_empty());
    rig.see_on("laptop", 2, EVERY);
    assert_eq!(rig.hidden(&*step, &both), ["laptop"]);
    // shown now: it goes on without a gap, takes the other one with it, and ends after the hold like any other
    rig.show("laptop");
    assert_eq!(rig.hidden(&*step, &both), both);
    rig.see(1, OFF_S - 0.5);
    assert_eq!(rig.hidden(&*step, &both), both);
    rig.see(1, 1.0);
    assert!(rig.hidden(&*step, &both).is_empty());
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
    assert!(rig.plugin.controls.on("now"));
    rig.plugin.release_action(&mut rig.host, "privacy_blur.now", &json!({"mode": "hold"}));
    assert!(!rig.plugin.controls.on("now"));
    rig.event(Event::PhonesChanged { count: 0 });
    // Without a camera it's remembered for the one that comes, and only showing waits for one
    assert_eq!(rig.plugin.run_action(&mut rig.host, "privacy_blur.now", &json!({})).unwrap(), "Blur now: on");
    assert!(rig.plugin.run_action(&mut rig.host, "privacy_blur.now", &json!({"mode": "off"})).is_none() && rig.plugin.active);
    // A held key that never came up leaves the picture hidden
    rig.event(Event::PhonesChanged { count: 1 });
    rig.plugin.run_action(&mut rig.host, "privacy_blur.now", &json!({"mode": "off"}));
    rig.plugin.run_action(&mut rig.host, "privacy_blur.now", &json!({"mode": "hold"}));
    rig.plugin.release_action(&mut rig.host, "privacy_blur.now", &json!({"mode": "hold", "lost": true}));
    assert!(rig.plugin.active);
}

#[test]
fn a_key_bound_to_a_mode_that_is_gone_picks_the_whole_picture() {
    for old in ["Blur the others", "Blur all but me"] {
        let mut rig = Rig::new();
        rig.plugin.run_action(&mut rig.host, "privacy_blur.mode", &json!({"op": "set", "option": "Show the wait screen"}));
        assert_eq!(rig.plugin.get_config()["mode"], json!("wait"));
        assert!(rig.plugin.run_action(&mut rig.host, "privacy_blur.mode", &json!({"op": "set", "option": old})).is_some(), "{old}");
        assert_eq!(rig.plugin.get_config()["mode"], json!("blur"), "{old}");
    }
}

#[test]
fn settings_round_trip_and_shutdown_lets_go() {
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
    rig.blur_now();
    rig.plugin.shutdown(&mut rig.host);
    assert!(!rig.wanted());
    assert_eq!(rig.host.events.last(), Some(&Event::CoverRequested { owner: "Privacy blur".into(), on: false, note: None }));
}

#[test]
fn a_saved_mode_that_no_longer_exists_becomes_the_whole_picture() {
    for old in ["others", "background", "", "Blur the others"] {
        let mut rig = Rig::new();
        rig.plugin.set_config(&json!({"on": true, "mode": old})).unwrap();
        assert_eq!(rig.plugin.get_config(), json!({"on": true, "mode": "blur"}), "{old}");
        rig.event(Event::StreamStopped);
        rig.see(2, 0.5);
        assert_eq!(rig.process(), blurred(&stripes()), "{old}");
        assert!(rig.asks().is_empty(), "{old}");
    }
    // a settings file with no mode at all too
    let mut rig = Rig::new();
    rig.plugin.set_config(&json!({"on": true})).unwrap();
    assert_eq!(rig.plugin.get_config()["mode"], json!("blur"));
    // and the ones still there stay
    rig.plugin.set_config(&json!({"mode": "wait"})).unwrap();
    assert_eq!(rig.plugin.get_config()["mode"], json!("wait"));
}

#[test]
fn it_copes_with_vision_being_absent() {
    let mut rig = Rig::new();
    rig.host.vision = None;
    rig.switch_on();
    rig.event(Event::VisionStateChanged { state: "missing".into() });
    // no people ever come, and nothing blurs by itself
    assert_eq!(rig.process(), stripes());
    // by hand still works, and so does the wait screen choice
    rig.blur_now();
    assert_eq!(rig.process(), blurred(&stripes()));
    rig.set_mode("wait");
    assert_eq!(rig.asks(), [true]);
    rig.plugin.shutdown(&mut rig.host);
    assert!(!rig.wanted());
}

#[test]
fn an_i420_frame_goes_through_too() {
    let mut rig = Rig::new();
    rig.blur_now();
    let mut frame = Frame::new(64, 36, PixelFormat::I420, vec![128; PixelFormat::I420.size(64, 36)]);
    frame.data_mut()[..64 * 36].iter_mut().enumerate().for_each(|(i, v)| *v = if i % 2 == 0 { 40 } else { 200 });
    let mut step = rig.step();
    step.process(&mut frame, &rig.ctx);
    let luma = &frame.data[..64 * 36];
    assert!(luma.iter().all(|v| (*v as i32 - 120).abs() < 12), "{:?}", &luma[..8]);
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
        // the planes are averaged before the colours are worked out, so saturated colours come out a level or two apart; a flat colour doesn't (below)
        // sizes that don't divide into the working size are a little further off
        let (least, share) = if w % 16 == 0 && h % 4 == 0 { (39.0, 0.17) } else { (37.5, 0.31) };
        assert!(psnr > least && off < share, "{w}x{h}: {psnr:.1} dB, {:.3}% off by more than 3", off * 100.0);
    }
}

#[test]
fn a_frame_that_isnt_yuv_is_left_to_the_rgb_blur() {
    let mut frame = Frame::new(4, 4, PixelFormat::Rgba, vec![9; 64]);
    assert!(!blur_planes(&mut frame));
    assert_eq!(*frame.data, vec![9; 64]);
}

#[test]
#[ignore = "timing bench, run with --release -- --ignored --nocapture --test-threads 1"]
fn bench_privacy_blur() {
    for (w, h) in [(1920usize, 1080usize), (3840, 2160)] {
        let source = i420_scene(w, h);
        let old = crate::background::tests::measure(&mut || {
            let mut frame = source.clone();
            blurred(&Rgb::from_frame(&frame).unwrap()).write_to(&mut frame);
        });
        let new = crate::background::tests::measure(&mut || {
            let mut frame = source.clone();
            blur_planes(&mut frame);
        });
        println!("privacy blur {w}x{h} (wall ms, cpu ms): old {old:.2?} new {new:.2?}");
    }
}

#[test]
fn a_flat_colour_stays_the_colour_on_yuv_planes() {
    for colour in [[200u8, 60, 40], [30, 200, 90], [120, 120, 120], [250, 250, 5], [5, 5, 5]] {
        let mut frame = Frame::new(640, 360, PixelFormat::I420, vec![0; PixelFormat::I420.size(640, 360)]);
        Rgb::filled(640, 360, colour).write_to(&mut frame);
        let before = Rgb::from_frame(&frame).unwrap();
        assert!(blur_planes(&mut frame));
        let after = Rgb::from_frame(&frame).unwrap();
        assert!(before.data.iter().zip(&after.data).all(|(a, b)| a.abs_diff(*b) <= 2), "{colour:?}: {:?} became {:?}", before.at(5, 5), after.at(5, 5));
    }
}

#[test]
#[ignore = "writes pictures to look at: LOOK_DIR=out LOOK_FRAME=frame.ppm cargo test -- --ignored look_at_privacy"]
fn look_at_privacy_blur_old_and_new() {
    use crate::background::tests::{dump_look, read_ppm, test_card};
    let mut pictures = vec![("card", test_card(1920, 1080))];
    if let Ok(path) = std::env::var("LOOK_FRAME") {
        pictures.push(("clip", read_ppm(&path)));
    }
    for (name, scene) in pictures {
        let (w, h) = (scene.w, scene.h);
        let mut frame = Frame::new(w as u32, h as u32, PixelFormat::I420, vec![0; PixelFormat::I420.size(w as u32, h as u32)]);
        scene.write_to(&mut frame);
        let mut want = frame.clone();
        blurred(&Rgb::from_frame(&frame).unwrap()).write_to(&mut want);
        let mut got = frame.clone();
        assert!(blur_planes(&mut got));
        let (old, new) = (Rgb::from_frame(&want).unwrap(), Rgb::from_frame(&got).unwrap());
        let sum: f64 = old.data.iter().zip(&new.data).map(|(x, y)| (x.abs_diff(*y) as f64).powi(2)).sum();
        let worst = old.data.iter().zip(&new.data).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
        println!("privacy blur {name}: {:.1} dB, worst {worst}", 10.0 * (255.0f64 * 255.0 / (sum / old.data.len() as f64).max(1e-9)).log10());
        dump_look(&format!("privacy_{name}"), &old, &new);
    }
}

#[test]
fn the_automatic_blur_keeps_frames_running_so_nobody_walks_in_unseen() {
    let mut rig = Rig::new();
    assert!(rig.host.frames_wanted.is_empty());
    rig.switch_on();
    assert!(rig.host.frames_wanted.contains("Privacy blur"), "a paused stream would send clear frames on waking");
    rig.ui("control", vec![json!("on"), json!(0)]);
    assert!(rig.host.frames_wanted.is_empty());
    rig.blur_now();
    assert!(rig.host.frames_wanted.is_empty(), "Blur now needs no people count");
    rig.blur_now();
    rig.switch_on();
    rig.plugin.shutdown(&mut rig.host);
    assert!(rig.host.frames_wanted.is_empty(), "switching the plugin off lets go too");
}

#[test]
fn reset_puts_the_mode_back_and_keeps_the_switch() {
    let mut rig = Rig::new();
    let reset_shown = |rig: &Rig| rig.plugin.controls.card().unwrap().ui.props["reset-shown"] == json!(true);
    rig.switch_on();
    rig.set_mode("wait");
    assert!(reset_shown(&rig));
    rig.ui("reset-clicked", vec![]);
    let mut want = PrivacyBlurPlugin::new().get_config();
    want["on"] = json!(true);
    assert_eq!(rig.plugin.get_config(), want);
    assert!(!reset_shown(&rig));
    assert!(rig.host.calls.iter().any(|c| c.starts_with("set_ui_props card") && c.contains("\"reset-shown\":false")));
    assert!(rig.host.calls.iter().any(|c| c == "schedule_save"));
}

#[test]
fn privacy_blur_is_tagged_limited_and_not_lab() {
    let info = PrivacyBlurPlugin::new().info();
    assert!(info.limited && !info.lab);
}

#[test]
fn the_declared_settings_round_trip() {
    telescope_core::testing::settings_round_trip(&mut PrivacyBlurPlugin::new(), &mut telescope_core::testing::FakeHost::new());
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
    rig.blur_now();
    assert_eq!(told(&rig).last(), Some(&(NAME.to_string(), Some("phone".to_string()), true)));
    rig.blur_now();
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
    assert!(told.contains(&(NAME.to_string(), Some("laptop".to_string()), false)));
    assert_eq!(told.iter().rev().find(|(_, id, _)| id.is_none()).map(|(_, _, on)| *on), Some(false), "a stream never in front is clear again");
    // the phone's last word is still that it hides
    let last_for = |id: &str| told.iter().rev().find(|(_, s, _)| s.as_deref() == Some(id)).map(|(_, _, on)| *on);
    assert_eq!(last_for("phone"), Some(true));
}

#[test]
fn blur_now_is_told_for_every_stream_again_while_one_behind_the_panels_is_blurred_already() {
    let mut rig = Rig::new();
    rig.switch_on();
    rig.see(2, 0.5);
    rig.plugin.on_focus_lost(&mut rig.host);
    rig.host.focused = Some("laptop".into());
    rig.plugin.on_focus_gained(&mut rig.host, &StreamInfo { source_id: "x".into(), url: "url".into(), session: 0 });
    rig.host.hiding.clear();
    rig.blur_now();
    let every: Vec<bool> = rig.host.hiding.iter().filter(|(_, id, _)| id.is_none()).map(|(_, _, on)| *on).collect();
    assert_eq!(every, [true], "a third stream starts blurring now, and nobody was told");
}

#[test]
fn tools_outside_the_window_can_list_these_settings() {
    let listed = PrivacyBlurPlugin::new().settings();
    assert_eq!(listed.iter().map(|s| s.key.as_str()).collect::<Vec<_>>(), ["mode"], "its switch isn't for tools outside the window");
}
