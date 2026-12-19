use super::*;
use std::sync::{Arc, Mutex, OnceLock};
use telescope_core::frame::{Frame, StreamFrame};
use telescope_core::testing::FakeHost;
use telescope_core::vision::{self, VisionPack};

const ASPECT: f64 = 16.0 / 9.0;

#[derive(Clone)]
struct Who {
    x: f64,
    y: f64,
    width: f64,
    left_wrist: Option<(f64, f64)>,
    left_elbow: Option<(f64, f64)>,
    hips: bool,
    seen: f64,
}

impl Default for Who {
    fn default() -> Who {
        Who { x: 0.5, y: 0.4, width: 0.1, left_wrist: None, left_elbow: None, hips: true, seen: 0.99 }
    }
}

/// Someone facing the camera, shoulders width apart at height y and their left on the right of the picture; seen is how sure the model is of the arm.
fn person(w: Who) -> Person {
    let Who { x, y, width, .. } = w;
    let mut points = vec![
        ("nose", x, y - 0.12, 0.99), ("left_eye", x + 0.01, y - 0.14, 0.99), ("right_eye", x - 0.01, y - 0.14, 0.99),
        ("left_shoulder", x + width / 2.0, y, 0.99), ("right_shoulder", x - width / 2.0, y, 0.99),
        ("right_wrist", x - width / 2.0, y + 0.3, 0.99),
    ];
    if w.hips {
        points.extend([("left_hip", x + width / 3.0, y + 0.35, 0.9), ("right_hip", x - width / 3.0, y + 0.35, 0.9)]);
    }
    if let Some((px, py)) = w.left_wrist {
        points.push(("left_wrist", px, py, w.seen));
    }
    if let Some((px, py)) = w.left_elbow {
        points.push(("left_elbow", px, py, w.seen));
    }
    Person::new(points)
}

fn at(x: f64) -> Person {
    person(Who { x, ..Who::default() })
}

fn close(a: f64, b: f64, by: f64) -> bool {
    (a - b).abs() <= by
}

#[test]
fn target_box_framing_levels_and_groups() {
    crate::shared::tests::run_case("the_box_takes_in_the_head_and_shoulders_and_upper_body_takes_more", || {
        let head = target_box(&[at(0.5)], ASPECT, 1.0, &[]).unwrap();
        let whole = target_box(&[at(0.5)], ASPECT, 2.0, &[]).unwrap();
        assert!(head.1 < 0.26 && head.0 < 0.45 && 0.55 < head.2);
        assert!(whole.3 > head.3 && whole.2 - whole.0 > head.2 - head.0);
        assert_eq!(target_box(&[], ASPECT, FRAMING_DEFAULT, &[]), None);
        // No shoulders to go by
        assert_eq!(target_box(&[Person::new([("nose", 0.5, 0.5, 0.99)])], ASPECT, FRAMING_DEFAULT, &[]), None);
    });
    crate::shared::tests::run_case("framing_goes_smoothly_from_the_face_to_the_whole_body", || {
        let mut feet = at(0.5);
        feet.points.insert("left_ankle".into(), (0.53, 0.95, 0.9));
        feet.points.insert("right_ankle".into(), (0.47, 0.95, 0.9));
        let box_at = |f: f64| target_box(std::slice::from_ref(&feet), ASPECT, f, &[]).unwrap();
        let heights: Vec<f64> = (0..31).map(|f| box_at(f as f64 / 10.0).3).collect();
        assert!(heights.windows(2).all(|h| h[0] <= h[1] + 1e-9));
        assert!(heights[0] < 0.4 && 0.7 <= heights[20] && heights[30] > 0.95);
        // Every step to the right shows more, on every side, and the top stays above the head (eyes at 0.26)
        let boxes: Vec<Box4> = (0..31).map(|f| box_at(f as f64 / 10.0)).collect();
        assert!(boxes.windows(2).all(|b| b[1].0 <= b[0].0 + 1e-9 && b[1].1 <= b[0].1 + 1e-9 && b[1].2 >= b[0].2 - 1e-9));
        assert!(boxes.iter().all(|b| b.1 < 0.26));
        // and the zoom never jumps by more than a step's worth
        let zooms: Vec<f64> = boxes.iter().map(|b| fit(*b, MAX_ZOOM).zoom).collect();
        assert!(zooms.windows(2).all(|z| z[1] <= z[0] + 1e-9 && z[0] / z[1] < 1.2), "{zooms:?}");
    });
    crate::shared::tests::run_case("the_levels_end_where_the_body_does", || {
        // shoulders at 0.4, a shoulder width of 0.1 * ASPECT picture heights, eyes at 0.26, nose at 0.28, hips at 0.75
        let (sy, width, hips) = (0.4, 0.1 * ASPECT, 0.75);
        let box_at = |f: f64| target_box(&[at(0.5)], ASPECT, f, &[]).unwrap();
        let bottom_of = |f: f64| {
            let t = fit(box_at(f), MAX_ZOOM);
            t.y + 0.5 / t.zoom
        };
        // Head: from above the hair to under the chin, and no shoulders, neither in the box nor in the window it makes
        let head = box_at(0.0);
        assert!(head.1 < 0.26 && 0.26 - head.1 < 0.5 * width, "a little above the hair: {head:?}");
        assert!(head.3 > 0.28 && head.3 < sy - 0.1 * width, "under the chin, over the shoulders: {head:?}");
        assert!(head.2 - head.0 < 0.1, "no wider than the shoulders: {head:?}");
        assert!(bottom_of(0.0) < sy - 0.1 * width, "the window holds no shoulders: {}", bottom_of(0.0));
        // Chest: about the armpits, well above the belt
        let chest = box_at(1.0);
        assert!(chest.3 > sy + 0.2 * width && chest.3 < sy + 0.6 * width && chest.3 < hips - width, "{chest:?}");
        // Waist: at belt height, a little over the hip points
        let waist = box_at(2.0);
        assert!(waist.3 <= hips && waist.3 > hips - 0.3 * width, "{waist:?}");
        assert!(bottom_of(2.0) <= hips + 1e-9 && bottom_of(2.0) > hips - 0.3 * width, "{}", bottom_of(2.0));
    });
    crate::shared::tests::run_case("two_people_get_one_box_around_both", || {
        let b = target_box(&[at(0.3), at(0.7)], ASPECT, FRAMING_DEFAULT, &[]).unwrap();
        assert!(b.0 < 0.25 && b.2 > 0.75);
    });
}

#[test]
fn target_window_rotation_and_bounds() {
    crate::shared::tests::run_case("rotating_the_view_keeps_the_same_part_of_the_person_in_frame", || {
        for rotation in [None, Some(90), Some(180), Some(270)] {
            for hand in [false, true] {
                for (flip_h, flip_v) in [(false, false), (true, false), (false, true), (true, true)] {
                    for head in [false, true] {
                        let mut p = person(Who { x: 0.65, left_wrist: Some((0.85, 0.45)), left_elbow: Some((0.75, 0.47)), ..Who::default() });
                        if !head {
                            p.points.retain(|n, _| !["nose", "left_eye", "right_eye"].contains(&n.as_str()));
                        }
                        let hands: &[&str] = if hand { &["left"] } else { &[] };
                        let b = target_box(std::slice::from_ref(&p), ASPECT, FRAMING_DEFAULT, hands).unwrap();
                        let g = Geometry { flip_h, flip_v, rotation, ..Geometry::default() };
                        let rotate = |x: f64, y: f64| view_to_shown(x, y, &g);
                        let corners = [rotate(b.0, b.1), rotate(b.0, b.3), rotate(b.2, b.1), rotate(b.2, b.3)];
                        let least = |f: fn(&(f64, f64)) -> f64| corners.iter().map(f).fold(f64::INFINITY, f64::min);
                        let most = |f: fn(&(f64, f64)) -> f64| corners.iter().map(f).fold(f64::NEG_INFINITY, f64::max);
                        let expected = (least(|p| p.0), least(|p| p.1), most(|p| p.0), most(|p| p.1));
                        let aspect = if matches!(rotation, None | Some(180)) { ASPECT } else { 1.0 / ASPECT };
                        let rotated = p.mapped(&rotate);
                        let got = target_box(std::slice::from_ref(&rotated), aspect, FRAMING_DEFAULT, hands).unwrap();
                        assert!(close(got.0, expected.0, 1e-9) && close(got.1, expected.1, 1e-9) && close(got.2, expected.2, 1e-9) && close(got.3, expected.3, 1e-9),
                                "{rotation:?} {hand} {flip_h} {flip_v} {head}: {got:?} {expected:?}");
                        assert_eq!(hands_out(&[rotated], aspect), ["left"]);
                    }
                }
            }
        }
    });
    crate::shared::tests::run_case("the_window_keeps_the_box_and_stays_in_the_picture", || {
        let target = fit((0.4, 0.2, 0.6, 0.5), 4.0);
        assert!(close(target.zoom, 1.0 / 0.3, 1e-9) && close(target.x, 0.5, 1e-9));
        let corner = fit((0.0, 0.0, 0.1, 0.1), 4.0);
        assert!(corner.zoom == 4.0 && close(corner.x, 0.125, 1e-9) && close(corner.y, 0.125, 1e-9));
        assert_eq!(fit((-0.2, 0.0, 1.2, 1.0), MAX_ZOOM).zoom, 1.0);
    });
}

#[test]
fn hand_out_detection_and_latch() {
    crate::shared::tests::run_case("a_hand_held_out_widens_the_box_on_its_side_once_it_counts", || {
        let out = person(Who { left_wrist: Some((0.66, 0.45)), left_elbow: Some((0.6, 0.47)), ..Who::default() });
        assert_eq!(hands_out(std::slice::from_ref(&out), ASPECT), ["left"]);
        assert!(hands_out(&[at(0.5)], ASPECT).is_empty());
        // Down by the hip: not showing anything
        assert!(hands_out(&[person(Who { left_wrist: Some((0.75, 0.8)), ..Who::default() })], ASPECT).is_empty());
        let (wide, plain) = (target_box(std::slice::from_ref(&out), ASPECT, FRAMING_DEFAULT, &["left"]).unwrap(), target_box(&[out], ASPECT, FRAMING_DEFAULT, &[]).unwrap());
        assert!(wide.2 > 0.66 && 0.66 > plain.2);
    });
    crate::shared::tests::run_case("an_arm_reaching_past_the_edge_of_the_picture_counts", || {
        // The phone only sends a little more than the framing, so the hand is a guess past the edge, the elbow in view
        let reaching = person(Who { left_wrist: Some((0.69, 0.44)), left_elbow: Some((0.62, 0.46)), seen: 0.3, ..Who::default() });
        assert_eq!(hands_out(&[reaching], ASPECT), ["left"]);
        let elbow_only = person(Who { left_wrist: Some((0.66, 0.42)), left_elbow: Some((0.61, 0.47)), seen: 0.3, ..Who::default() });
        assert_eq!(hands_out(&[elbow_only], ASPECT), ["left"]);
    });
    crate::shared::tests::run_case("hands_on_hips_or_hanging_down_dont_count", || {
        let on_hips = person(Who { left_wrist: Some((0.56, 0.74)), left_elbow: Some((0.62, 0.6)), ..Who::default() });
        assert!(hands_out(&[on_hips], ASPECT).is_empty());
        let hanging = person(Who { left_wrist: Some((0.57, 0.7)), left_elbow: Some((0.56, 0.55)), ..Who::default() });
        assert!(hands_out(std::slice::from_ref(&hanging), ASPECT).is_empty());
        // A hand down by the side doesn't stretch the framing to it
        assert!(target_box(&[hanging], ASPECT, FRAMING_DEFAULT, &["left"]).unwrap().3 < 0.6);
    });
    crate::shared::tests::run_case("the_hand_latch_waits_before_switching_both_ways", || {
        let mut latch = Latch::new(0.3, 0.8);
        assert!(!latch.update(true, 0.0) && !latch.update(true, 0.2));
        assert!(latch.update(true, 0.35));
        assert!(latch.update(false, 0.4) && latch.update(false, 1.0));
        assert!(!latch.update(false, 1.25));
    });
}

#[test]
fn dead_zone_smoothing_speed_and_spring() {
    crate::shared::tests::run_case("small_moves_stay_put_and_a_steady_move_is_followed_without_hops", || {
        let mut goal = Target::new(0.5, 0.5, 2.0);
        assert_eq!(follow(goal, Target::new(0.51, 0.5, 2.1), 1.0), goal);
        let (mut xs, mut target) = (Vec::new(), 0.5);
        for _ in 0..60 {
            target += 0.005;
            goal = follow(goal, Target::new(target, 0.5, 2.0), 1.0);
            xs.push(goal.x);
        }
        // It never catches up in one go
        assert!(*xs.last().unwrap() > 0.75 && xs.windows(2).all(|x| x[1] - x[0] <= 0.005 + 1e-9));
        assert!(close(follow(Target::new(0.5, 0.5, 2.0), Target::new(0.5, 0.5, 3.0), 1.0).zoom, 3.0 / 1.12, 1e-9));
    });
    crate::shared::tests::run_case("smoothing_takes_the_wobble_out_of_the_target", || {
        let mut last = None;
        for i in 0..30 {
            last = Some(smoothed(last, Target::new(0.5 + if i % 2 == 1 { 0.02 } else { -0.02 }, 0.5, 2.0), 1.0 / 30.0, 0.3));
        }
        assert!((last.unwrap().x - 0.5).abs() < 0.005);
    });
    crate::shared::tests::run_case("speed_goes_from_calm_and_patient_to_quick_and_close", || {
        let (calm, middle, quick) = (tuning(1), tuning(5), tuning(10));
        assert!(calm.0 < middle.0 && middle.0 < quick.0);
        // A calmer framing lets you move further before it follows
        assert!(calm.2 > middle.2 && middle.2 > quick.2);
        assert!(close(middle.0, 1.6, 1.6 * 0.05));
    });
    crate::shared::tests::run_case("the_spring_settles_without_overshooting", || {
        let mut spring = Spring::new(Target::new(0.5, 0.5, 1.0));
        let goal = Target::new(0.7, 0.4, 3.0);
        let xs: Vec<f64> = (0..150).map(|_| spring.step(goal, 1.0 / 30.0, 4.0).x).collect();
        assert!(xs.windows(2).all(|x| x[0] <= x[1] + 1e-9) && xs.iter().all(|x| *x <= 0.7 + 1e-6));
        assert!(close(spring.at.x, 0.7, 1e-3) && close(spring.at.zoom, 3.0, 1e-2));
    });
}

struct Rig {
    plugin: FramingPlugin,
    host: FakeHost,
    clock: Arc<Mutex<f64>>,
}

impl Rig {
    fn new() -> Rig {
        let clock = Arc::new(Mutex::new(10.0));
        let time = clock.clone();
        let mut rig = Rig { plugin: FramingPlugin::with_clock(move || *time.lock().unwrap()), host: FakeHost::new(), clock };
        rig.host.focused = Some("phone".into());
        rig.host.vision = Some(vision::READY.into());
        rig.host.aspect = 16.0 / 9.0;
        rig.plugin.setup(&mut rig.host);
        rig.configure(&json!({}));
        rig.event(Event::PhonesChanged { count: 1 });
        rig
    }

    /// set_config and the next hook with a host, which is when Python's set_config has done its work.
    fn configure(&mut self, cfg: &Value) {
        self.plugin.set_config(cfg).unwrap();
        self.plugin.on_plugins_ready(&mut self.host);
    }

    fn event(&mut self, event: Event) {
        self.plugin.on_event(&mut self.host, &event);
    }

    fn ui(&mut self, callback: &str, arg: Value) {
        self.plugin.on_ui(&mut self.host, &UiEvent { ui: "card".into(), callback: callback.into(), args: vec![arg] });
    }

    fn switch(&mut self, on: bool) {
        self.ui("switch-toggled-by-hand", json!(on));
    }

    fn tick(&mut self) {
        self.event(Event::TimerFired { owner: NAME.into(), token: T_TICK.into() });
    }

    fn people(&mut self, source: &str, people: &[Person]) {
        self.event(Event::PeopleSeen { source_id: source.into(), people: people.iter().map(Person::to_value).collect() });
    }

    fn run(&mut self, seconds: f64, people: Option<&[Person]>) {
        for _ in 0..(seconds * 30.0).round() as usize {
            *self.clock.lock().unwrap() += 1.0 / 30.0;
            if let Some(people) = people {
                self.people("phone", people);
            }
            self.tick();
        }
    }

    fn last(&self) -> (f32, f32, f32) {
        *self.host.steered.last().expect("it steered")
    }

    /// What the card last heard for this property.
    fn prop(&self, name: &str) -> Value {
        self.host.calls.iter().rev().filter_map(|c| c.strip_prefix("set_ui_props card ")).filter_map(|c| serde_json::from_str::<Value>(c).ok())
            .find_map(|p| p.get(name).cloned()).unwrap_or(Value::Null)
    }

    fn wants_people(&self) -> bool {
        self.host.calls.iter().rev().find_map(|c| c.strip_prefix("want_people Auto framing ")).is_some_and(|on| on == "true")
    }
}

#[test]
fn view_ownership_and_basic_tracking() {
    crate::shared::tests::run_case("switching_on_takes_the_view_and_switching_off_gives_it_back", || {
        let mut r = Rig::new();
        assert!(r.host.view_owner.is_empty() && !r.wants_people());
        r.switch(true);
        assert!(r.host.view_owner == "Auto framing" && r.wants_people() && r.host.is_scheduled(T_TICK));
        r.switch(false);
        assert!(r.host.view_owner.is_empty() && !r.wants_people() && !r.host.is_scheduled(T_TICK));
    });
    crate::shared::tests::run_case("it_frames_the_person_on_the_shown_stream_and_goes_wide_when_they_leave", || {
        let mut r = Rig::new();
        r.switch(true);
        r.people("another phone", &[at(0.2)]);
        r.run(3.0, Some(&[at(0.6)]));
        let (zoom, pan_x, _) = r.last();
        assert!(zoom > 2.0 && pan_x > 0.0);
        r.host.view = View { zoom, pan_x, ..View::default() };
        // Nobody seen since: it holds a moment, then goes wide
        r.run(15.0, None);
        assert!(close(r.last().0 as f64, 1.0, 0.02));
    });
}

#[test]
fn group_framing_with_alternating_reports() {
    crate::shared::tests::run_case("a_group_is_framed_whole_even_when_the_model_reports_one_of_them_at_a_time", || {
        let mut r = Rig::new();
        r.switch(true);
        let crowd = [at(0.2), at(0.5), at(0.8)];
        // Mostly one at a time, a different one each report, and two now and then
        let mut zooms = Vec::new();
        for i in 0..240 {
            *r.clock.lock().unwrap() += 1.0 / 30.0;
            if i % 30 == 0 {
                r.people("phone", &[crowd[0].clone(), crowd[2].clone()]);
            } else if i % 3 == 0 {
                r.people("phone", std::slice::from_ref(&crowd[(i / 3) % 3]));
            }
            r.tick();
            if i >= 120 {
                zooms.push(r.last().0);
            }
        }
        let (low, high) = zooms.iter().fold((f32::MAX, f32::MIN), |(l, h), z| (l.min(*z), h.max(*z)));
        assert!(high < 1.8 && high - low < 0.05, "zoom {low} to {high}");
        // One person alone still gets the close framing
        let mut r = Rig::new();
        r.switch(true);
        r.run(4.0, Some(&[at(0.2)]));
        assert!(r.last().0 > 2.5);
    });
    crate::shared::tests::run_case("a_group_stays_framed_for_as_long_as_the_reports_keep_alternating_between_its_people", || {
        let mut r = Rig::new();
        r.switch(true);
        let crowd = [at(0.2), at(0.8)];
        r.people("phone", &crowd);
        let mut zooms = Vec::new();
        for i in 0..600 {
            *r.clock.lock().unwrap() += 1.0 / 30.0;
            if i % 3 == 0 {
                r.people("phone", std::slice::from_ref(&crowd[(i / 3) % 2]));
            }
            r.tick();
            if i >= 300 {
                zooms.push(r.last().0);
            }
        }
        let (low, high) = zooms.iter().fold((f32::MAX, f32::MIN), |(l, h), z| (l.min(*z), h.max(*z)));
        assert!(high < 1.8 && high - low < 0.05, "zoom {low} to {high}");
    });
}

fn click_on(r: &mut Rig, who: &Person) {
    let ((x, y), _) = body(who, 16.0 / 9.0).unwrap();
    r.ui("pick-clicked", Value::Null);
    let at = vec![[x as f32, y as f32]];
    r.event(Event::PreviewPicked {
        owner: NAME.into(),
        pick: Some(telescope_core::host::Pick { kind: telescope_core::host::PickKind::Point, shown: at.clone(), full: at.clone(), in_picture: at, picture: None }),
    });
}

#[test]
fn picked_person_lock_resists_bystander_swap() {
    crate::shared::tests::run_case("a_picked_person_is_framed_alone_and_followed_when_they_move_but_not_swapped_for_another", || {
        let (left, right) = (at(0.2), at(0.8));
        let mut r = Rig::new();
        r.switch(true);
        r.run(2.0, Some(&[left.clone(), right.clone()]));
        let wide = r.last().0;
        assert!(wide < 1.8);
        click_on(&mut r, &right);
        assert_eq!(r.prop("following"), json!(true));
        r.run(4.0, Some(&[left.clone(), right.clone()]));
        let (zoom, x) = (r.last().0, r.last().1);
        assert!(zoom > 2.5 && x > 0.6, "zoom {zoom} at {x}");
        // They step a little to the side and are still the one followed
        r.run(3.0, Some(&[left.clone(), at(0.7)]));
        assert!(r.last().1 > 0.55 && r.last().0 > 2.5);
        r.run(2.0, Some(&[left.clone(), right.clone()]));
        // Everyone is framed again
        r.ui("follow-all-clicked", Value::Null);
        assert_eq!(r.prop("following"), json!(false));
        r.run(8.0, Some(&[left, right]));
        assert!(r.last().0 < wide + 0.3, "{} against {wide}", r.last().0);
    });
    crate::shared::tests::run_case("a_picked_person_who_leaves_is_not_replaced_by_whoever_is_left", || {
        let (left, right) = (at(0.2), at(0.8));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[left.clone(), right.clone()]));
        click_on(&mut r, &right);
        r.run(2.0, Some(&[left.clone(), right]));
        // Only the other one is in view for a good while
        r.run(8.0, Some(&[left]));
        assert!(r.last().0 < 1.3, "went back to the whole picture, not onto the other person: {}", r.last().0);
    });
    crate::shared::tests::run_case("a_bystander_next_to_the_picked_person_does_not_take_their_place_when_the_model_misses_them", || {
        let (a, b) = (at(0.45), at(0.6));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[a.clone(), b.clone()]));
        click_on(&mut r, &a);
        r.run(2.0, Some(&[a.clone(), b.clone()]));
        // one report without the picked person, the bystander right beside them
        r.people("phone", std::slice::from_ref(&b));
        r.run(0.5, Some(std::slice::from_ref(&b)));
        r.run(3.0, Some(&[a.clone(), b.clone()]));
        assert!(r.last().1 < 0.52, "framing {}", r.last().1);
    });
}

#[test]
fn picked_person_lock_survives_gaps_and_alternation() {
    crate::shared::tests::run_case("an_empty_report_then_only_the_bystander_then_the_picked_person_back_keeps_the_lock", || {
        let (a, b) = (at(0.45), at(0.6));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[a.clone(), b.clone()]));
        click_on(&mut r, &a);
        r.run(2.0, Some(&[a.clone(), b.clone()]));
        r.run(0.3, Some(&[]));
        r.run(0.3, Some(std::slice::from_ref(&b)));
        r.run(4.0, Some(&[a.clone(), b.clone()]));
        assert!(r.last().1 < 0.52 && r.last().0 > 2.5, "framing {} at {}", r.last().1, r.last().0);
    });
    crate::shared::tests::run_case("reports_that_alternate_between_the_picked_person_and_the_bystander_keep_the_lock", || {
        let (a, b) = (at(0.45), at(0.6));
        let mut r = picked_pair(&a, &b);
        for i in 0..60 {
            r.run(0.1, Some(std::slice::from_ref(if i % 2 == 0 { &b } else { &a })));
        }
        r.run(0.1, Some(std::slice::from_ref(&a)));
        r.run(2.0, Some(&[a.clone(), b.clone()]));
        assert!(r.last().0 > 2.5 && r.last().1 < 0.52, "framing {} at {}", r.last().1, r.last().0);
    });
    crate::shared::tests::run_case("a_picked_person_coming_back_from_far_away_is_not_taken_for_a_bystander_and_nobody_else_is_taken_for_them", || {
        let (a, b) = (at(0.45), at(0.6));
        let mut r = picked_pair(&a, &b);
        r.run(2.0, Some(std::slice::from_ref(&b)));
        r.run(5.0, Some(&[at(0.95), b.clone()]));
        assert!(unlocked(&mut r, &[at(0.95), b.clone()]), "zoom {}", r.last().0);
    });
}

fn picked_pair(a: &Person, b: &Person) -> Rig {
    let mut r = Rig::new();
    r.switch(true);
    r.run(1.0, Some(&[a.clone(), b.clone()]));
    click_on(&mut r, a);
    r.run(4.0, Some(&[a.clone(), b.clone()]));
    assert!(r.last().0 > 2.5, "locked on the picked person first: {}", r.last().0);
    r
}

fn unlocked(r: &mut Rig, people: &[Person]) -> bool {
    // wide again once it has had time to settle
    r.run(12.0, Some(people));
    r.last().0 < 1.5
}

#[test]
fn another_camera_taking_focus_forgets_who_was_picked() {
    let (left, right) = (at(0.2), at(0.8));
    let mut r = picked_pair(&left, &right);
    assert_eq!(r.prop("following"), json!(true));
    r.plugin.on_focus_gained(&mut r.host, &StreamInfo { source_id: "phone".into(), url: "url".into(), session: 0 });
    assert_eq!(r.prop("following"), json!(false));
    assert!(unlocked(&mut r, &[left, right]), "both framed again");
}

#[test]
fn picked_person_lock_after_unclear_gap_and_new_pick() {
    crate::shared::tests::run_case("when_it_is_unclear_who_is_who_after_a_gap_the_lock_lets_go_instead_of_guessing", || {
        let (a, b) = (at(0.45), at(0.6));
        let mut r = picked_pair(&a, &b);
        r.run(0.3, Some(&[]));
        // they have both moved, and the one now nearest the old spot is the bystander
        r.run(5.0, Some(&[at(0.38), at(0.48)]));
        assert!(r.plugin.followed.is_none(), "it let go instead of guessing");
    });
    crate::shared::tests::run_case("a_new_pick_does_not_inherit_the_unclear_spell_of_the_old_one", || {
        let (a, b) = (at(0.3), at(0.7));
        let mut r = picked_pair(&a, &b);
        let now = *r.clock.lock().unwrap();
        // the old pick has been unclear for nearly as long as it is allowed to be
        r.plugin.coasting_since = Some((now - 1.9, now - 1.9));
        click_on(&mut r, &b);
        assert_eq!(r.plugin.coasting_since, None, "the clock for the new pick starts at zero");
    });
    crate::shared::tests::run_case("after_a_long_gap_a_guess_of_where_they_went_never_swaps_them_but_it_may_let_go", || {
        let (a, b) = (at(0.39), at(0.61));
        let mut r = picked_pair(&a, &b);
        // they walked toward each other and past, out of sight for 1.6 s: the report puts the picked one on the right
        gap_then(&mut r, [0.39, 0.61], 1.6, [0.55, 0.45]);
        r.run(3.0, Some(&[at(0.55), at(0.45)]));
        let now = *r.clock.lock().unwrap();
        let fresh = r.plugin.followed.clone().filter(|(_, seen)| now - seen < 0.5).map(|(p, _)| body(&p, ASPECT).unwrap().0 .0);
        assert!(fresh.is_none_or(|x| close(x, 0.55, 0.03)), "following the bystander at {fresh:?}");
    });
}

#[test]
fn picked_person_crossings_and_fast_return() {
    crate::shared::tests::run_case("the_picked_person_is_still_followed_after_crossing_over_a_bystander_of_another_build", || {
        let slight = person(Who { x: 0.3, width: 0.1, ..Who::default() });
        let broad = person(Who { x: 0.5, width: 0.16, ..Who::default() });
        let mut r = picked_pair(&slight, &broad);
        let (slight_now, broad_now) = (person(Who { x: 0.5, width: 0.1, ..Who::default() }), person(Who { x: 0.3, width: 0.16, ..Who::default() }));
        r.run(5.0, Some(&[slight_now, broad_now]));
        // the slight one, now in the middle of the picture, is the one framed
        assert!(r.last().0 > 2.5 && r.last().1.abs() < 0.1, "framing {:?}", r.last());
    });
    crate::shared::tests::run_case("the_picked_person_is_still_followed_after_walking_past_someone_of_the_same_build", || {
        let (a, b) = (at(0.3), at(0.7));
        let mut r = picked_pair(&a, &b);
        let (a_now, b_now) = walk_past(&mut r, 0.1);
        r.run(4.0, Some(&[at(a_now), at(b_now)]));
        // and it has been tracking them, not holding an old match
        let (followed, seen) = r.plugin.followed.clone().expect("still following");
        let now = *r.clock.lock().unwrap();
        assert!(close(body(&followed, ASPECT).unwrap().0 .0, a_now, 0.03) && now - seen < 0.5, "followed {:?} seen {}s ago", body(&followed, ASPECT).unwrap().0, now - seen);
        // the picked one is on the right now: still the one framed, not let go or swapped for the other
        let (zoom, x) = (r.last().0, r.last().1);
        assert!(zoom > 2.5 && x > 0.3, "framing {:?} with them at {a_now}", r.last());
    });
    crate::shared::tests::run_case("someone_who_was_moving_fast_and_comes_back_after_a_while_is_found_where_they_are", || {
        let slight = |x: f64| person(Who { x, width: 0.06, ..Who::default() });
        let (a, b) = (slight(0.3), slight(0.7));
        let mut r = picked_pair(&a, &b);
        // moving right at .3 a second when last seen
        for step in 0..10 {
            r.run(0.1, Some(&[slight(0.3 + step as f64 * 0.03), slight(0.7)]));
        }
        r.run(6.0, None);
        r.run(0.5, Some(&[slight(0.56), slight(0.7)]));
        let (followed, seen) = r.plugin.followed.clone().expect("still following");
        let now = *r.clock.lock().unwrap();
        assert!(close(body(&followed, ASPECT).unwrap().0 .0, 0.56, 0.03) && now - seen < 0.3, "followed {:?} seen {}s ago", body(&followed, ASPECT).unwrap().0, now - seen);
    });
}

/// Two people of the same build walk toward each other across the picture and past, reported every 0.2 s while they are close; the picked one comes from the left.
fn walk_past(r: &mut Rig, speed: f64) -> (f64, f64) {
    let (mut a, mut b) = (0.3, 0.7);
    for _ in 0..40 {
        a += speed * 0.2;
        b -= speed * 0.2;
        for tick in 0..6 {
            *r.clock.lock().unwrap() += 0.2 / 6.0;
            if tick == 0 {
                r.people("phone", &[at(a), at(b)]);
            }
            r.tick();
        }
        if a > 0.75 {
            break;
        }
    }
    (a, b)
}

/// Reports of the two, `gap` seconds with nothing, then the two again.
fn gap_then(r: &mut Rig, before: [f64; 2], gap: f64, after: [f64; 2]) {
    r.run(0.2, Some(&[at(before[0]), at(before[1])]));
    r.run(gap, None);
    r.run(0.2, Some(&[at(after[0]), at(after[1])]));
}

#[test]
fn pick_gating_on_off_preview_and_outside_clicks() {
    crate::shared::tests::run_case("a_quick_restart_does_not_open_on_the_old_crop", || {
        let (a, b) = (at(0.2), at(0.8));
        let mut r = picked_pair(&a, &b);
        r.plugin.on_stream_stop(&mut r.host);
        assert_eq!(r.last(), (1.0, 0.0, 0.0));
    });
    crate::shared::tests::run_case("nothing_can_be_picked_while_framing_is_off_and_turning_it_off_drops_a_pending_pick", || {
        let mut r = Rig::new();
        r.ui("pick-clicked", Value::Null);
        assert!(!r.host.calls.iter().any(|c| c.starts_with("pick_on_preview")));
        r.switch(true);
        r.ui("pick-clicked", Value::Null);
        r.event(Event::PreviewPickChanged { owner: NAME.into() });
        r.switch(false);
        assert!(r.host.calls.iter().any(|c| c == "cancel_pick framing"));
    });
    crate::shared::tests::run_case("nothing_is_picked_on_a_preview_that_shows_another_streams_output", || {
        let (a, b) = (at(0.2), at(0.8));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[a.clone(), b.clone()]));
        r.host.follows.insert("stereo".into(), ("phone".into(), "other".into()));
        r.ui("pick-clicked", Value::Null);
        assert!(!r.host.calls.iter().any(|c| c.starts_with("pick_on_preview")));
        // and a pick that was already under way when the preview changed is turned away
        r.host.follows.clear();
        click_on(&mut r, &b);
        assert_eq!(r.prop("following"), json!(true));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[a, b.clone()]));
        r.ui("pick-clicked", Value::Null);
        r.host.follows.insert("stereo".into(), ("phone".into(), "other".into()));
        let ((x, y), _) = body(&b, 16.0 / 9.0).unwrap();
        let at = vec![[x as f32, y as f32]];
        r.event(Event::PreviewPicked { owner: NAME.into(), pick: Some(telescope_core::host::Pick { kind: telescope_core::host::PickKind::Point, shown: at.clone(), full: at.clone(), in_picture: at, picture: None }) });
        assert_ne!(r.prop("following"), json!(true));
    });
    crate::shared::tests::run_case("a_combined_picture_blocks_picks_but_a_redirect_of_another_stream_does_not", || {
        let (a, b) = (at(0.2), at(0.8));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[a.clone(), b.clone()]));
        // 3D or One picture is making the shown stream's picture
        r.host.composited.insert("stereo".into(), "phone".into());
        r.event(Event::PreviewSourceChanged { shows_own: false });
        assert_eq!(r.prop("pick-blocked"), json!(true));
        r.ui("pick-clicked", Value::Null);
        assert!(!r.host.calls.iter().any(|c| c.starts_with("pick_on_preview")));
        r.host.composited.clear();
        r.event(Event::PreviewSourceChanged { shows_own: true });
        assert_eq!(r.prop("pick-blocked"), json!(false));
        // another stream's redirect says nothing about this one's picture
        r.host.follows.insert("stereo".into(), ("elsewhere".into(), "other".into()));
        click_on(&mut r, &b);
        assert_eq!(r.prop("following"), json!(true));
    });
    crate::shared::tests::run_case("a_click_outside_the_picture_picks_nobody", || {
        let (a, b) = (at(0.2), at(0.8));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[a, b]));
        r.ui("pick-clicked", Value::Null);
        let off = vec![[-0.1f32, 0.5]];
        r.event(Event::PreviewPicked { owner: NAME.into(), pick: Some(telescope_core::host::Pick { kind: telescope_core::host::PickKind::Point, shown: off.clone(), full: off.clone(), in_picture: off, picture: None }) });
        assert_ne!(r.prop("following"), json!(true));
    });
}

#[test]
fn pick_coordinate_mapping_nearest_and_clear() {
    crate::shared::tests::run_case("leaving_the_stream_or_the_card_clears_the_pick_and_says_so", || {
        let (a, b) = (at(0.2), at(0.8));
        for how in ["stop", "off"] {
            let mut r = Rig::new();
            r.switch(true);
            r.run(1.0, Some(&[a.clone(), b.clone()]));
            click_on(&mut r, &b);
            assert_eq!(r.prop("following"), json!(true));
            if how == "stop" {
                r.plugin.on_stream_stop(&mut r.host);
            } else {
                r.switch(false);
            }
            assert_eq!(r.prop("following"), json!(false), "{how}");
        }
    });
    crate::shared::tests::run_case("the_pick_is_read_in_the_whole_picture_not_in_the_zoomed_preview", || {
        let (a, b) = (at(0.2), at(0.8));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[a.clone(), b.clone()]));
        let ((x, y), _) = body(&b, 16.0 / 9.0).unwrap();
        r.ui("pick-clicked", Value::Null);
        // the preview shows something else (zoomed in, so its coordinates mean little) and the whole-picture spot is on b
        let shown = vec![[0.1f32, 0.1]];
        let full = vec![[x as f32, y as f32]];
        r.event(Event::PreviewPicked { owner: NAME.into(), pick: Some(telescope_core::host::Pick { kind: telescope_core::host::PickKind::Point, shown, full, in_picture: vec![[0.1, 0.1]], picture: None }) });
        r.run(4.0, Some(&[a, b]));
        assert!(r.last().1 > 0.6);
    });
    crate::shared::tests::run_case("the_pick_goes_to_the_nearest_person", || {
        let people = [at(0.2), at(0.8)];
        let ((x, y), _) = body(&people[1], 16.0 / 9.0).unwrap();
        assert_eq!(nearest_person(&people, (x, y), 16.0 / 9.0), Some(1));
        assert_eq!(nearest_person(&people, (0.0, 0.1), 16.0 / 9.0), Some(0));
        assert_eq!(nearest_person(&[], (0.5, 0.5), 16.0 / 9.0), None);
    });
}

#[test]
fn single_person_jumps_motion_and_leave_hold() {
    crate::shared::tests::run_case("one_person_who_jumps_across_the_picture_is_still_one_person", || {
        let mut r = Rig::new();
        r.switch(true);
        r.run(4.0, Some(&[at(0.2)]));
        // A missed detection, then they are far from where they were
        r.run(0.5, None);
        let mut lowest = f32::MAX;
        for _ in 0..180 {
            r.run(1.0 / 30.0, Some(&[at(0.6)]));
            lowest = lowest.min(r.last().0);
        }
        assert_eq!(r.plugin.tracked.len(), 1);
        assert!(lowest > 2.5, "zoomed out to {lowest}");
    });
    crate::shared::tests::run_case("someone_who_moves_is_followed_not_trailed", || {
        let (a, b) = (at(0.3), at(0.7));
        let tracked = track(Vec::new(), &[a.clone(), b.clone()], 1.0, ASPECT);
        assert_eq!(tracked.len(), 2);
        // a steps a little to the right: still a, now there, and b is left where they were
        let moved = at(0.33);
        let tracked = track(tracked, std::slice::from_ref(&moved), 1.1, ASPECT);
        assert_eq!(tracked.len(), 2);
        assert!(tracked.contains(&(moved, 1.1)) && tracked.contains(&(b, 1.0)));
        // someone far from both is new
        let tracked = track(tracked, &[at(0.98)], 1.2, ASPECT);
        assert_eq!(tracked.len(), 3);
        // so the crop follows where they are now
        let mut r = Rig::new();
        r.switch(true);
        for i in 0..300 {
            r.run(1.0 / 30.0, Some(&[at(0.2 + 0.15 * (i as f64 / 90.0).min(1.0)), at(0.8)]));
        }
        let now = fit(target_box(&[at(0.35), at(0.8)], ASPECT, FRAMING_DEFAULT, &[]).unwrap(), MAX_ZOOM);
        let at_end = r.last();
        assert!(close(at_end.0 as f64, now.zoom, 0.05), "zoom {} against {}", at_end.0, now.zoom);
    });
    crate::shared::tests::run_case("when_everyone_has_left_the_old_crop_is_held_only_for_the_usual_moment", || {
        let mut r = Rig::new();
        r.switch(true);
        r.run(2.0, Some(&[at(0.2), at(0.8)]));
        assert!(r.plugin.target(ASPECT, *r.clock.lock().unwrap()).zoom > 1.1);
        // Reports keep coming, with nobody in them
        r.run(HOLD_S + 0.2, Some(&[]));
        let zoom = r.plugin.target(ASPECT, *r.clock.lock().unwrap()).zoom;
        assert!(close(zoom, 1.0, 1e-9), "{zoom}");
    });
}

#[test]
fn flipped_and_rotated_view_tracking() {
    crate::shared::tests::run_case("a_flipped_view_pans_the_other_way_to_the_same_person", || {
        let mut r = Rig::new();
        r.host.view = View { flip_h: true, ..View::default() };
        r.switch(true);
        r.run(3.0, Some(&[at(0.6)]));
        assert!(r.last().1 < 0.0);
    });
    crate::shared::tests::run_case("rotating_while_tracking_does_not_steer_to_the_old_screen_coordinates", || {
        for rotation in [90, 180, 270] {
            let mut r = Rig::new();
            r.configure(&json!({"on": true, "room": 0, "speed": 10}));
            // Each steer moves the view and says so, as the real host does
            let drive = |r: &mut Rig, seconds: f64, people: Option<&[Person]>| {
                for _ in 0..(seconds * 30.0).round() as usize {
                    let count = r.host.steered.len();
                    r.run(1.0 / 30.0, people);
                    if r.host.steered.len() > count {
                        let (zoom, pan_x, pan_y) = r.last();
                        r.host.view = View { zoom, pan_x, pan_y, ..r.host.view.clone() };
                        r.event(Event::ViewChanged { view: r.host.view.clone() });
                    }
                }
            };
            drive(&mut r, 5.0, Some(&[at(0.65)]));
            let before = r.host.view.clone();
            r.host.view = View { rotation: Some(rotation), ..before.clone() };
            r.host.aspect = if rotation == 180 { 16.0 / 9.0 } else { 9.0 / 16.0 };
            r.event(Event::ViewChanged { view: r.host.view.clone() });
            // Until the next pose arrives, the same sensor region should simply turn with the picture
            drive(&mut r, 0.5, None);
            assert!(close(r.host.view.zoom as f64, before.zoom as f64, 0.01), "{rotation}");
            assert!(close(r.host.view.pan_x as f64, before.pan_x as f64, 0.01), "{rotation}");
            assert!(close(r.host.view.pan_y as f64, before.pan_y as f64, 0.01), "{rotation}");
        }
    });
    crate::shared::tests::run_case("a_people_list_from_before_the_view_turned_moves_with_it", || {
        let mut r = Rig::new();
        r.switch(true);
        r.people("phone", &[at(0.6)]);
        r.event(Event::ViewChanged { view: View { flip_h: true, ..View::default() } });
        let nose = r.plugin.people[0].point("nose", SEEN).unwrap();
        assert!(close(nose.0, 0.4, 1e-12));
    });
}

#[test]
fn conflict_config_reset_and_shutdown() {
    crate::shared::tests::run_case("it_says_so_when_something_else_has_the_view", || {
        let mut r = Rig::new();
        r.host.view_owner = "Something".into();
        r.switch(true);
        assert!(r.host.view_owner == "Something" && !r.wants_people());
        assert!(r.prop("vision-text").as_str().unwrap().contains("Something else"));
        // The switch stays on, and the reason stays through what else the status row hears
        assert_eq!(r.plugin.get_config()["on"], true);
        r.event(Event::VisionStateChanged { state: "ready".into() });
        assert!(r.prop("vision-text").as_str().unwrap().contains("Something else"));
    });
    crate::shared::tests::run_case("settings_round_trip_and_damaged_ones_fall_back", || {
        let mut r = Rig::new();
        r.configure(&json!({"on": true, "framing": 2.5, "speed": 9, "room": 0, "hand": false}));
        assert_eq!(r.plugin.get_config(), json!({"on": true, "framing": 2.5, "speed": 9, "room": 0, "hand": false}));
        assert_eq!(r.prop("room-text"), "Off");
        assert_eq!(r.prop("framing-text"), "Waist");
        assert_eq!(r.host.view_owner, "Auto framing");
        r.configure(&json!({"on": "yes", "framing": "head", "speed": 30, "room": true}));
        assert_eq!(r.plugin.get_config(), json!({"on": false, "framing": 1.0, "speed": 5, "room": 2, "hand": false}));
        assert_eq!((r.prop("room-text"), r.prop("speed-text"), r.prop("framing-text")), (json!("Shift"), json!("Easy"), json!("Chest")));
        assert_eq!(r.host.view_owner, "");
    });
    crate::shared::tests::run_case("shutting_down_gives_the_view_back", || {
        let mut r = Rig::new();
        r.switch(true);
        r.plugin.shutdown(&mut r.host);
        assert_eq!(r.host.view_owner, "");
    });
    crate::shared::tests::run_case("reset_puts_the_settings_back_and_keeps_the_switch", || {
        let mut rig = Rig::new();
        rig.switch(true);
        rig.ui("framing-moved", json!(3));
        rig.ui("speed-moved", json!(9));
        rig.ui("hand-toggled", json!(true));
        assert!(rig.plugin.reset_shown());
        rig.ui("reset-clicked", json!(null));
        let mut want = FramingPlugin::new().get_config();
        want["on"] = json!(true);
        assert_eq!(rig.plugin.get_config(), want);
        assert!(!rig.plugin.reset_shown());
        assert!(rig.host.calls.iter().rev().find_map(|c| c.strip_prefix("set_ui_props card ").filter(|j| j.contains("reset-shown"))).is_some_and(|j| j.contains("\"reset-shown\":false")));
        assert!(rig.host.calls.iter().any(|c| c == "schedule_save"));
    });
    crate::shared::tests::run_case("the_declared_settings_round_trip", || {
        telescope_core::testing::settings_round_trip(&mut FramingPlugin::new(), &mut telescope_core::testing::FakeHost::new());
    });
}

fn right_edge(steered: (f32, f32, f32)) -> f64 {
    let (zoom, pan_x) = (steered.0 as f64, steered.1 as f64);
    window_centre(zoom, pan_x) + 0.5 / zoom
}

#[test]
fn room_to_move_and_quick_hand_response() {
    crate::shared::tests::run_case("holding_a_hand_out_gets_it_in_the_picture_quickly_even_at_the_calmest_speed", || {
        let mut r = Rig::new();
        r.switch(true);
        // Off by default
        r.ui("hand-toggled", json!(true));
        r.ui("speed-moved", json!(1.0));
        r.run(20.0, Some(&[at(0.5)]));
        assert!(right_edge(r.last()) < 0.69);
        r.run(1.2, Some(&[person(Who { left_wrist: Some((0.69, 0.44)), left_elbow: Some((0.62, 0.46)), seen: 0.3, ..Who::default() })]));
        // The hand and a bit of room for what's in it
        assert!(right_edge(r.last()) > 0.72);
    });
    crate::shared::tests::run_case("shifting_in_your_seat_doesnt_move_the_framing_but_moving_away_does", || {
        let mut r = Rig::new();
        r.switch(true);
        r.run(20.0, Some(&[at(0.5)]));
        let settled = r.last();
        // Settling in the chair
        r.run(3.0, Some(&[at(0.52)]));
        assert!(same_place(r.last(), settled));
        // A quick lean to the side
        r.run(0.3, Some(&[at(0.62)]));
        r.run(3.0, Some(&[at(0.5)]));
        assert!(same_place(r.last(), settled));
        // Moving over for good
        r.run(8.0, Some(&[at(0.62)]));
        assert!(close(centre(r.last()), 0.62, 0.01));
        let moved = r.last();
        // And it holds still again where it settled
        r.run(3.0, Some(&[at(0.6)]));
        assert!(same_place(r.last(), moved));
    });
    crate::shared::tests::run_case("with_no_room_to_move_it_follows_every_shift", || {
        let mut r = Rig::new();
        r.switch(true);
        r.ui("room-moved", json!(0.0));
        r.run(20.0, Some(&[at(0.5)]));
        let before = centre(r.last());
        r.run(8.0, Some(&[at(0.52)]));
        assert!(centre(r.last()) > before + 0.01);
    });
}

fn centre(steered: (f32, f32, f32)) -> f64 {
    window_centre(steered.0 as f64, steered.1 as f64)
}

fn same_place(a: (f32, f32, f32), b: (f32, f32, f32)) -> bool {
    (centre(a) - centre(b)).abs() < 1e-3 && (a.0 - b.0).abs() < 1e-2
}

#[test]
fn device_changes_and_max_zoom_ceiling() {
    crate::shared::tests::run_case("a_device_change_goes_through_off_and_starts_from_where_the_view_is", || {
        let mut r = Rig::new();
        r.switch(true);
        r.run(3.0, Some(&[at(0.6)]));
        let taken = r.host.calls.iter().filter(|c| c.starts_with("take_view")).count();
        // Back to the defaults, then the next device's saved settings, with no host in between
        r.plugin.set_config(&json!({"on": false, "framing": 1.0, "speed": 5, "room": 2, "hand": false})).unwrap();
        r.plugin.set_config(&json!({"on": true})).unwrap();
        r.event(Event::DeviceChanged { source_id: "B".into() });
        assert!(r.host.calls.iter().any(|c| c == "release_view Auto framing"));
        assert_eq!(r.host.calls.iter().filter(|c| c.starts_with("take_view")).count(), taken + 1);
        assert_eq!(r.host.view_owner, "Auto framing");
        assert!(r.plugin.spring.is_none(), "it starts again from the view");
    });
    crate::shared::tests::run_case("a_device_without_it_lets_go_at_the_next_hook", || {
        let mut r = Rig::new();
        r.switch(true);
        r.plugin.set_config(&json!({"on": false})).unwrap();
        // A tick that's already due doesn't steer the next device
        let count = r.host.steered.len();
        r.tick();
        assert_eq!(r.host.steered.len(), count);
        assert_eq!(r.host.view_owner, "");
    });
    crate::shared::tests::run_case("the_max_zoom_setting_is_followed_both_ways", || {
        let mut r = Rig::new();
        r.event(Event::MaxZoomChanged { max_zoom: 2 });
        assert_eq!(r.plugin.max_zoom, 2.0);
        r.event(Event::MaxZoomChanged { max_zoom: 24 });
        assert_eq!(r.plugin.max_zoom, 24.0);
    });
    crate::shared::tests::run_case("lowering_the_ceiling_a_little_moves_a_held_framing_down_to_it", || {
        let mut r = Rig::new();
        r.configure(&json!({"framing": 0.0, "speed": 10, "on": true}));
        r.ui("switch-toggled-by-hand", json!(true));
        r.event(Event::MaxZoomChanged { max_zoom: 10 });
        let mut zoom = 0.0;
        for k in 0..600 {
            if k == 300 {
                assert!(zoom > 9.5, "held at the ceiling first: {zoom}");
                r.event(Event::MaxZoomChanged { max_zoom: 9 });
            }
            *r.clock.lock().unwrap() += 1.0 / 30.0;
            r.people("phone", &[walker(0.4, 0.02, &[], k, 0.0)]);
            r.tick();
            zoom = r.last().0 as f64;
            r.host.view = View { zoom: r.last().0, pan_x: r.last().1, pan_y: r.last().2, ..View::default() };
        }
        assert!(zoom < 9.05, "settled at the new ceiling: {zoom}");
    });
    crate::shared::tests::run_case("lowering_the_ceiling_moves_a_roaming_slow_framing_down_to_it", || {
        let mut r = Rig::new();
        r.configure(&json!({"framing": 0.0, "speed": 1, "room": 5, "on": true}));
        r.ui("switch-toggled-by-hand", json!(true));
        r.event(Event::MaxZoomChanged { max_zoom: 10 });
        let mut zoom = 0.0;
        for k in 0..4000 {
            if k == 2000 {
                assert!(zoom > 9.5, "held at the ceiling first: {zoom}");
                r.event(Event::MaxZoomChanged { max_zoom: 9 });
            }
            *r.clock.lock().unwrap() += 1.0 / 30.0;
            r.people("phone", &[walker(0.4, 0.02, &[], k, 0.0)]);
            r.tick();
            let before = zoom;
            zoom = r.last().0 as f64;
            r.host.view = View { zoom: r.last().0, pan_x: r.last().1, pan_y: r.last().2, ..View::default() };
            if k > 2000 {
                assert!((zoom - before).abs() < 0.05, "glides, no jump: {before} to {zoom}");
            }
        }
        assert!(zoom < 9.05, "settled at the new ceiling: {zoom}");
    });
}

#[test]
fn status_row_shortcuts_and_presets() {
    crate::shared::tests::run_case("the_status_row_offers_the_download_and_says_how_far_it_got", || {
        let mut r = Rig::new();
        r.host.vision = Some(vision::MISSING.into());
        r.host.pack = VisionPack { available: true, size_mb: 47, ..VisionPack::default() };
        r.switch(true);
        assert_eq!((r.prop("vision-text"), r.prop("vision-download")), (json!("One-time download required (about 47 MB)."), json!(true)));
        r.ui("download-clicked", Value::Null);
        assert!(r.host.calls.iter().any(|c| c == "download_vision"));
        r.host.pack = VisionPack { downloading: true, done: 10, size: 40, ..r.host.pack.clone() };
        r.event(Event::VisionDownloadProgress { done: 10, size: 40 });
        assert_eq!((r.prop("vision-text"), r.prop("vision-download")), (json!("Downloading… 25%"), json!(false)));
        r.host.vision = Some(vision::LOADING.into());
        r.host.pack = VisionPack::default();
        r.event(Event::VisionStateChanged { state: vision::LOADING.into() });
        assert_eq!(r.prop("vision-text"), "Getting ready…");
        r.switch(false);
        assert_eq!(r.prop("vision-text"), "");
    });
    crate::shared::tests::run_case("the_shortcuts_do_what_the_card_does_and_wait_for_a_phone", || {
        let mut r = Rig::new();
        let ids: Vec<String> = r.plugin.actions().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["framing.on", "framing.framing", "framing.speed"]);
        let run = |r: &mut Rig, id: &str, params: Value| r.plugin.run_action(&mut r.host, id, &params);
        assert_eq!(run(&mut r, "framing.on", json!({})).as_deref(), Some("Auto framing: on"));
        assert_eq!(r.host.view_owner, "Auto framing");
        assert_eq!(run(&mut r, "framing.framing", json!({"op": "up", "amount": 1.0})).as_deref(), Some("Auto framing: how much of you: 11"));
        assert_eq!(r.plugin.get_config()["framing"], 1.1);
        assert_eq!(run(&mut r, "framing.framing", json!({"op": "set", "value": 99})).as_deref(), Some("Auto framing: how much of you: 30"));
        assert_eq!(run(&mut r, "framing.framing", json!({"op": "reset"})).as_deref(), Some("Auto framing: how much of you: 10"));
        assert_eq!(run(&mut r, "framing.speed", json!({"op": "up", "amount": 1.0})).as_deref(), Some("Auto framing speed: Steady"));
        assert_eq!(run(&mut r, "framing.speed", json!({"op": "reset"})).as_deref(), Some("Auto framing speed: Easy"));
        assert_eq!(run(&mut r, "framing.speed", json!({"op": "set"})), None);
        r.plugin.release_action(&mut r.host, "framing.on", &json!({"mode": "toggle"}));
        assert_eq!(run(&mut r, "framing.on", json!({"mode": "hold"})).as_deref(), Some("Auto framing: off"));
        r.plugin.release_action(&mut r.host, "framing.on", &json!({"mode": "hold"}));
        assert_eq!(r.plugin.get_config()["on"], true);
        r.event(Event::PhonesChanged { count: 0 });
        assert_eq!(r.prop("active"), false);
        assert_eq!(run(&mut r, "framing.on", json!({})), None);
        assert_eq!(run(&mut r, "framing.speed", json!({"op": "up", "amount": 1.0})), None);
    });
    crate::shared::tests::run_case("a_preset_takes_effect_at_once", || {
        let mut r = Rig::new();
        r.plugin.apply_preset(&mut r.host, &json!({"on": true, "speed": 2})).unwrap();
        assert_eq!(r.host.view_owner, "Auto framing");
        assert_eq!(r.prop("speed-text"), "Lazy");
    });
}

fn fixture() -> &'static Value {
    static F: OnceLock<Value> = OnceLock::new();
    F.get_or_init(|| {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/framing.json")).expect("framing.json");
        serde_json::from_str(&text).expect("json")
    })
}

fn list(key: &str) -> &'static Vec<Value> {
    fixture()[key].as_array().expect("a list")
}

#[test]
fn it_is_an_optional_vision_plugin_kept_per_device_and_in_presets() {
    let r = Rig::new();
    let info = r.plugin.info();
    assert_eq!((info.name.as_str(), info.title.as_str(), info.category.as_str(), info.icon.as_str()), ("framing", "Auto framing", "vision", "framing"));
    assert!(info.optional && info.needs_vision && info.in_presets && info.device_local);
    assert_eq!(r.plugin.diagnostics(), [("Auto framing".to_string(), "off".to_string())]);
}

#[test]
fn settings_load_as_python_loads_them() {
    let mut r = Rig::new();
    for c in list("configs") {
        r.configure(&c["in"]);
        assert_eq!(r.plugin.get_config(), c["out"], "{c}");
        assert_eq!((r.prop("framing-text"), r.prop("speed-text"), r.prop("room-text")), (c["framing"].clone(), c["speed"].clone(), c["room"].clone()), "{c}");
    }
}

// ── The bubbles ───────────────────────────────────────────────────────

impl Rig {
    fn peek_event(&mut self, token: &str) {
        self.event(Event::TimerFired { owner: NAME.into(), token: token.into() });
    }

    /// A timer of the Speed bubble `ms` after the last one.
    fn chase_after(&mut self, ms: u64) {
        *self.clock.lock().unwrap() += ms as f64 / 1000.0;
        self.peek_event(T_CHASE);
    }

    fn pictures(&self) -> usize {
        self.host.calls.iter().filter(|c| c.starts_with("set_ui_image card framing-picture")).count()
    }

    fn dots(&self) -> Vec<f64> {
        self.prop("speed-dots").as_array().map(|a| a.iter().map(|v| v.as_f64().unwrap()).collect()).unwrap_or_default()
    }

    /// The part of the picture the Framing bubble shows now: x, y, width, height as fractions of it.
    fn clip(&self) -> Vec<f64> {
        self.prop("framing-clip").as_array().map(|a| a.iter().map(|v| v.as_f64().unwrap()).collect()).unwrap_or_default()
    }
}

#[test]
fn framing_bubble_rendering_and_crop() {
    crate::shared::tests::run_case("the_framing_bubble_is_always_a_picture_whatever_the_framing_is_doing", || {
        let mut r = Rig::new();
        assert_eq!(r.prop("framing-peek"), json!("picture"));
        r.switch(true);
        r.run(1.0, Some(&[at(0.6)]));
        assert_eq!(r.prop("framing-peek"), json!("picture"), "following someone: still the bubble, the zoom doesn't follow a drag at once");
        r.run(10.0, None);
        r.switch(false);
        assert_eq!(r.prop("framing-peek"), json!("picture"));
        let mut other = Rig::new();
        other.host.view_owner = "Transforms".into();
        other.switch(true);
        assert_eq!(other.prop("framing-peek"), json!("picture"));
    });
    crate::shared::tests::run_case("the_card_starts_out_with_the_bubble_it_will_have", || {
        let mut plugin = FramingPlugin::new();
        assert_eq!(plugin.card().unwrap().ui.props["framing-peek"], json!("picture"));
    });
    crate::shared::tests::run_case("the_framing_bubble_costs_nothing_while_closed_and_hands_over_the_photo_once_then_only_crops_it", || {
        let mut r = Rig::new();
        assert!(r.pictures() == 0);
        // a drag while closed makes nothing
        r.ui("framing-moved", json!(5));
        assert_eq!(r.pictures(), 0);
        r.ui("framing-peek-open", json!(true));
        assert_eq!(r.pictures(), 1);
        assert!(r.host.scheduled.is_empty(), "no timer: nothing is redrawn by itself");
        assert!(!r.host.calls.iter().any(|c| c.starts_with("want_people")), "the stand-in needs nobody found");
        let picture = &r.host.images[&("card".to_string(), "framing-picture".to_string())];
        assert_eq!((picture.width as usize, picture.height as usize), (peek::SCENE_WIDTH, peek::SCENE_HEIGHT));
        assert_eq!(r.clip().len(), 4);
        // a drag moves the crop and hands over nothing
        let before = r.clip();
        r.ui("framing-moved", json!(25));
        assert_ne!(r.clip(), before);
        assert_eq!(r.pictures(), 1, "the photo is one picture the bubble crops");
        // the same value again asks nothing of the host
        let calls = r.host.calls.len();
        r.ui("framing-moved", json!(25));
        assert_eq!(r.host.calls.len(), calls, "{:?}", &r.host.calls[calls..]);
        r.ui("framing-peek-open", json!(false));
        r.ui("framing-moved", json!(3));
        assert_eq!(r.pictures(), 1, "closed: nothing more is made");
        // opened again, it hands the picture over once more
        r.ui("framing-peek-open", json!(true));
        assert_eq!(r.pictures(), 2);
    });
    crate::shared::tests::run_case("the_bubble_shows_the_stand_in_scene_even_while_the_stream_has_someone_in_it", || {
        let mut r = Rig::new();
        r.host.stream_frames = vec![StreamFrame { source_id: "phone".into(), name: "phone".into(), frame: Frame::new(320, 180, telescope_core::frame::PixelFormat::Rgba, vec![255; 320 * 180 * 4]) }];
        r.switch(true);
        r.run(1.0, Some(&[at(0.8)]));
        r.ui("framing-peek-open", json!(true));
        let key = ("card".to_string(), "framing-picture".to_string());
        assert_eq!((r.host.images[&key].width as usize, r.host.images[&key].height as usize), (peek::SCENE_WIDTH, peek::SCENE_HEIGHT));
        // the crop is the sample person's, wherever the real one stands, and it follows the slider
        let near = r.clip();
        r.run(1.0, Some(&[at(0.2)]));
        r.ui("framing-moved", json!(0));
        let closer = r.clip();
        assert!(closer[2] < near[2], "{closer:?} against {near:?}");
        assert_eq!(r.pictures(), 1);
        assert!(r.host.images[&key].width as usize == peek::SCENE_WIDTH);
    });
    crate::shared::tests::run_case("the_photo_crop_is_closer_the_closer_the_framing", || {
        let mut r = Rig::new();
        r.ui("framing-peek-open", json!(true));
        let mut widths = Vec::new();
        for steps in [0, 10, 20, 30] {
            r.ui("framing-moved", json!(steps));
            let clip = r.clip();
            // inside the picture and the shape of it
            assert!(clip[0] >= 0.0 && clip[1] >= 0.0 && clip[0] + clip[2] <= 1.0 + 1e-9 && clip[1] + clip[3] <= 1.0 + 1e-9, "{clip:?}");
            assert!((clip[2] - clip[3]).abs() < 1e-9);
            widths.push(clip[2]);
        }
        assert!(widths.windows(2).all(|w| w[0] <= w[1]), "{widths:?}");
        assert!(widths[3] > 2.0 * widths[0], "{widths:?}");
        // and by the photo's own points it holds just the head at the closest, the shoulders at Chest, down to the belt at Waist, and the feet at the widest
        let person = peek::sample_person();
        let holds = |clip: &[f64], name: &str| {
            let (x, y) = person.point(name, telescope_core::pose::SEEN).unwrap();
            x >= clip[0] && x <= clip[0] + clip[2] && y >= clip[1] && y <= clip[1] + clip[3]
        };
        r.ui("framing-moved", json!(0));
        let close = r.clip();
        assert!(["nose", "left_eye", "right_eye", "left_ear", "right_ear"].iter().all(|n| holds(&close, n)), "{close:?}");
        assert!(!holds(&close, "left_shoulder") && !holds(&close, "right_shoulder"), "no shoulders: {close:?}");
        assert!(close[1] < 0.07, "room above the head: {close:?}");
        r.ui("framing-moved", json!(10));
        let chest = r.clip();
        assert!(["nose", "left_shoulder", "right_shoulder"].iter().all(|n| holds(&chest, n)), "{chest:?}");
        assert!(!holds(&chest, "left_elbow") && !holds(&chest, "left_hip") && !holds(&chest, "right_hip"), "{chest:?}");
        r.ui("framing-moved", json!(20));
        let waist = r.clip();
        let (_, hips) = person.point("left_hip", telescope_core::pose::SEEN).unwrap();
        assert!((waist[1] + waist[3] - hips).abs() < 0.06 && holds(&waist, "left_elbow"), "belt height: {waist:?} against hips at {hips}");
        r.ui("framing-moved", json!(30));
        let wide = r.clip();
        assert!(["nose", "left_wrist", "right_wrist", "left_knee", "left_ankle", "right_ankle"].iter().all(|n| holds(&wide, n)), "{wide:?}");
    });
}

#[test]
fn speed_bubble_dots_timers_and_lag() {
    crate::shared::tests::run_case("the_speed_bubble_moves_its_dots_only_while_it_is_up", || {
        let mut r = Rig::new();
        assert!(!r.host.is_scheduled(T_CHASE) && r.dots().is_empty());
        r.peek_event(T_CHASE);
        assert!(r.dots().is_empty(), "closed: a stray timer moves nothing");
        r.ui("speed-peek-open", json!(true));
        assert!(r.host.scheduled.contains(&(CHASE_MS, T_CHASE.into())));
        assert_eq!(CHASE_MS, 16, "as often as the window draws");
        let first = r.dots();
        assert_eq!(first.len(), 8, "you, the frame and its two copies");
        // the very first tick already has you hopping
        r.chase_after(CHASE_MS);
        assert_ne!(first[..2], r.dots()[..2], "you moved on the first tick");
        for _ in 0..90 {
            r.chase_after(CHASE_MS);
        }
        let later = r.dots();
        assert_ne!(first, later, "you moved on your own while it was open");
        r.ui("speed-peek-open", json!(false));
        assert!(!r.host.is_scheduled(T_CHASE));
        let before = r.dots();
        r.chase_after(CHASE_MS);
        assert_eq!(r.dots(), before);
    });
    crate::shared::tests::run_case("a_late_timer_moves_the_dots_further_instead_of_slowing_them", || {
        let (mut steady, mut late) = (Rig::new(), Rig::new());
        for r in [&mut steady, &mut late] {
            r.ui("speed-peek-open", json!(true));
        }
        for _ in 0..40 {
            steady.chase_after(16);
        }
        for _ in 0..20 {
            late.chase_after(32);
        }
        let (a, b) = (steady.dots(), late.dots());
        assert!(a.iter().zip(&b).all(|(x, y)| close(*x, *y, 0.03)), "{a:?} against {b:?}");
    });
    crate::shared::tests::run_case("the_dots_lag_by_what_the_speed_gives", || {
        let lags: Vec<(f64, f64)> = (1..=10).map(lag_at).collect();
        assert!(lags.windows(2).all(|w| w[0].0 >= w[1].0 - 1e-9), "slower speeds trail further behind: {lags:?}");
        // Speed 1 is well short of you when the next hop comes (but has moved), Speed 10 has landed
        assert!(lags[0].0 > 0.25 && lags[0].1 > 0.1, "{lags:?}");
        assert!(lags[9].0 < 0.01, "{lags:?}");
    });
    crate::shared::tests::run_case("the_fastest_speed_lands_in_about_a_fifth_of_a_second_and_the_slowest_not_within_a_hop", || {
        assert!(landing_time(10) < Chase::MOVE_S + 0.25, "{}", landing_time(10));
        assert!(landing_time(1) > Chase::MOVE_S + Chase::HOLD_S, "{}", landing_time(1));
    });
}

/// How far the framing is from you at the end of a hop (the next one is about to start), and how far it got from where it was.
fn lag_at(speed: i64) -> (f64, f64) {
    let mut chase = Chase::new();
    let start = chase.step(speed, 0.0);
    let mut last = start;
    for _ in 0..((Chase::MOVE_S + Chase::HOLD_S) / 0.016) as usize {
        last = chase.step(speed, 0.016);
    }
    ((last[0] - last[2]).hypot(last[1] - last[3]), (last[2] - start[2]).hypot(last[3] - start[3]))
}

/// Seconds after a hop starts until the framing is within a tenth of the hop's length of you.
fn landing_time(speed: i64) -> f64 {
    let mut chase = Chase::new();
    let start = chase.step(speed, 0.0);
    let mut t = 0.0;
    let mut hop = 0.0f64;
    while t < 3.0 {
        let now = chase.step(speed, 0.004);
        t += 0.004;
        hop = hop.max((now[0] - start[0]).hypot(now[1] - start[1]));
        if t > Chase::MOVE_S && (now[0] - now[2]).hypot(now[1] - now[3]) < hop * 0.1 {
            return t;
        }
    }
    t
}

#[test]
fn speed_bubble_chase_hops_and_tempo() {
    crate::shared::tests::run_case("the_chase_runs_on_the_same_smoothing_and_spring_as_the_framing_without_the_dead_zone", || {
        for speed in [1, 5, 10] {
            let mut chase = Chase::new();
            let (omega, tau, _) = tuning(speed);
            let mut spring = Spring::new(Chase::you(Chase::HOLD_S));
            let mut smooth = None;
            let mut now = Chase::HOLD_S;
            for i in 1..=120 {
                now += 0.016;
                let s = smoothed(smooth, Chase::you(now), 0.016 * Chase::RATE, tau);
                smooth = Some(s);
                let at = spring.step(s, 0.016 * Chase::RATE, omega);
                let [_, _, fx, fy, ..] = chase.step(speed, 0.016);
                assert!(close(fx, at.x, 1e-9) && close(fy, at.y, 1e-9), "speed {speed} step {i}");
            }
        }
    });
    crate::shared::tests::run_case("the_copies_trail_the_framing_by_a_moment_and_huddle_when_it_is_slow", || {
        let spread = |speed: i64| {
            let mut chase = Chase::new();
            let mut widest = 0.0f64;
            for _ in 0..200 {
                let [_, _, fx, fy, ax, ay, bx, by] = chase.step(speed, 0.016);
                widest = widest.max((fx - bx).hypot(fy - by));
                assert!((0.0..=1.0).contains(&ax) && (0.0..=1.0).contains(&by));
                let _ = ay;
            }
            widest
        };
        assert!(spread(10) > 3.0 * spread(1), "{} {}", spread(10), spread(1));
        assert!(spread(10) > 0.3, "a quick hop is drawn with room between the copies: {}", spread(10));
    });
    crate::shared::tests::run_case("the_stand_in_for_you_hops_between_four_spots_across_the_whole_box_and_holds_at_each", || {
        let leg = Chase::HOLD_S + Chase::MOVE_S;
        let spots: Vec<Target> = (0..4).map(|i| Chase::you(i as f64 * leg + Chase::HOLD_S * 0.5)).collect();
        for (spot, want) in spots.iter().zip(Chase::SPOTS) {
            assert!(close(spot.x, want.0, 1e-9) && close(spot.y, want.1, 1e-9));
        }
        let xs: Vec<f64> = spots.iter().map(|s| s.x).collect();
        let ys: Vec<f64> = spots.iter().map(|s| s.y).collect();
        let span = |v: &[f64]| v.iter().cloned().fold(f64::MIN, f64::max) - v.iter().cloned().fold(f64::MAX, f64::min);
        assert!(span(&xs) >= 0.8 && span(&ys) >= 0.6, "most of the box: {xs:?} {ys:?}");
        // every hop is a good way across, and the four of them go up as well as down
        for i in 0..4 {
            let (a, b) = (spots[i], spots[(i + 1) % 4]);
            assert!((a.x - b.x).hypot(a.y - b.y) > 0.4, "hop {i}");
        }
        assert!(spots[0].y < spots[1].y && spots[2].y > spots[3].y);
        assert!(close(Chase::you(4.0 * leg).x, spots[0].x, 1e-9) || close(Chase::you(4.0 * leg + Chase::HOLD_S * 0.5).x, spots[0].x, 1e-9));
        assert!((0..800).all(|i| (0.0..=1.0).contains(&Chase::you(i as f64 * 0.02).y) && (0.0..=1.0).contains(&Chase::you(i as f64 * 0.02).x)));
    });
    crate::shared::tests::run_case("the_first_hop_comes_on_the_first_tick", || {
        let mut chase = Chase::new();
        let first = chase.step(5, 0.0);
        let after = chase.step(5, 0.016);
        assert!((after[0] - first[0]).abs() + (after[1] - first[1]).abs() > 1e-4, "you are already moving: {first:?} then {after:?}");
    });
    crate::shared::tests::run_case("the_chase_keeps_one_tempo_whatever_the_speed_does", || {
        // One stand-in that is never touched, one whose Speed is changed on every tick as if the slider were being dragged: you are in the same place throughout
        let (mut quiet, mut dragged) = (Chase::new(), Chase::new());
        for i in 0..600 {
            let a = quiet.step(5, 0.016);
            let b = dragged.step(1 + (i % 10) as i64, 0.016);
            assert!(close(a[0], b[0], 1e-9) && close(a[1], b[1], 1e-9), "tick {i}: you moved differently, {a:?} against {b:?}");
        }
    });
}

/// Someone standing back as in the Framing photo: shoulders `w` wide (picture heights) at `sy`, landmarks named in `lost` unsure (as the model is when it loses them), a little jitter by `k`.
fn walker(sy: f64, w: f64, lost: &[&str], k: usize, jitter: f64) -> Person {
    shaped(sy, w, 0.77, lost, k, jitter)
}

/// The same with the eyes `eyes` shoulder widths above the shoulders.
fn shaped(sy: f64, w: f64, eyes: f64, lost: &[&str], k: usize, jitter: f64) -> Person {
    let a = |d: f64| d / ASPECT;
    let x = 0.5;
    let pts = [
        ("nose", x, sy - (eyes - 0.08) * w), ("left_eye", x + a(0.08 * w), sy - eyes * w), ("right_eye", x - a(0.08 * w), sy - eyes * w),
        ("left_shoulder", x + a(w / 2.0), sy), ("right_shoulder", x - a(w / 2.0), sy),
        ("left_hip", x + a(0.3 * w), sy + 1.54 * w), ("right_hip", x - a(0.3 * w), sy + 1.54 * w),
        ("left_ankle", x + a(0.25 * w), sy + 3.88 * w), ("right_ankle", x - a(0.25 * w), sy + 3.88 * w),
    ];
    Person::new(pts.iter().enumerate().map(|(i, &(n, px, py))| {
        let wobble = |axis: usize| jitter * ((k * 7 + i * 13 + axis * 5) as f64 * 12.9898).sin();
        (n, px + wobble(0) / ASPECT, py + wobble(1), if lost.contains(&n) { 0.2 } else { 0.9 })
    }))
}

const LOSSES: [(&str, &[&str]); 7] = [
    ("no eyes", &["left_eye", "right_eye"]), ("one eye", &["left_eye"]), ("no head", &["left_eye", "right_eye", "nose"]),
    ("no hips", &["left_hip", "right_hip"]), ("one hip", &["left_hip"]), ("no ankles", &["left_ankle", "right_ankle"]), ("no legs", &["left_hip", "right_hip", "left_ankle", "right_ankle"]),
];

#[test]
fn dropout_smoothing_and_big_target_glides() {
    crate::shared::tests::run_case("a_landmark_the_model_loses_does_not_move_the_box", || {
        // After a second of the person in full, as it is in real use
        let mut proportions = Proportions::default();
        for k in 0..20 {
            proportions.learn(&[walker(0.4, 0.14, &[], k, 0.002)], ASPECT);
        }
        for level in [0.0, 0.5, 1.0, 1.3, 1.6, 2.0, 2.5, 3.0] {
            let zoom_and_centre = |p: &Person, props: &Proportions| {
                let t = fit(target_box_with(std::slice::from_ref(p), ASPECT, level, &[], props).unwrap(), 10.0);
                (t.zoom, t.x, t.y)
            };
            let full = walker(0.4, 0.14, &[], 0, 0.0);
            let whole = zoom_and_centre(&full, &proportions);
            for (name, lost) in LOSSES {
                let (zoom, x, y) = zoom_and_centre(&walker(0.4, 0.14, lost, 0, 0.0), &proportions);
                assert!((zoom / whole.0).ln().abs() < 0.04, "{name} at {level}: zoom {zoom:.2} against {:.2}", whole.0);
                assert!((x - whole.1).abs() < 0.01 && (y - whole.2).abs() < 0.02, "{name} at {level}: centre ({x:.3}, {y:.3}) against ({:.3}, {:.3})", whole.1, whole.2);
            }
        }
        // Someone built differently is learned from, and the box holds still through the loss all the same
        let mut learnt = Proportions::default();
        for k in 0..60 {
            learnt.learn(&[shaped(0.4, 0.14, 1.1, &[], k, 0.002)], ASPECT);
        }
        assert!(close(learnt.eyes, 1.1, 0.05), "{learnt:?}");
        let at_level = |p: &Person, props: &Proportions| fit(target_box_with(std::slice::from_ref(p), ASPECT, 1.0, &[], props).unwrap(), 10.0).zoom;
        let (whole, head_lost) = (at_level(&shaped(0.4, 0.14, 1.1, &[], 0, 0.0), &learnt), at_level(&shaped(0.4, 0.14, 1.1, &["left_eye", "right_eye", "nose"], 0, 0.0), &learnt));
        assert!((head_lost / whole).ln().abs() < 0.03, "{head_lost} against {whole}");
        // two people can't be told apart from one picture to the next: nothing is learned
        let mut crowd = Proportions::default();
        crowd.learn(&[shaped(0.4, 0.14, 1.1, &[], 0, 0.0), at(0.2)], ASPECT);
        assert_eq!(crowd, Proportions::default());
    });
    crate::shared::tests::run_case("the_zoom_stays_smooth_through_dropouts_and_flicker_at_every_level_and_speed", || {
        // Shoulders 0.14 of the picture high, jitter on every landmark, and every second or so the model loses something for a few pictures
        let steady = |k: usize| vec![walker(0.4, 0.14, &[], k, 0.004)];
        let flaky = |k: usize| {
            let (cycle, into) = (k / 30, k % 30);
            let lost: &[&str] = if into < 2 + cycle % 3 { LOSSES[cycle % LOSSES.len()].1 } else { &[] };
            // A cycle in five the picture holds nobody for a few pictures, and one in seven a shoulder dips below what counts as seen
            if cycle % 5 == 4 && into < 3 {
                return Vec::new();
            }
            if cycle % 7 == 6 && into < 4 {
                return vec![walker(0.4, 0.14, &["left_shoulder"], k, 0.004)];
            }
            vec![walker(0.4, 0.14, lost, k, 0.004)]
        };
        for speed in [4, 10] {
            for level in [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0] {
                let (calm, bumpy) = (zooms(speed, level, 600, &steady), zooms(speed, level, 600, &flaky));
                let (step, off) = worst(&bumpy, &calm, 90);
                let (calm_step, _) = worst(&calm, &calm, 90);
                assert!(step < 0.02 + calm_step, "speed {speed} level {level}: a step of {step:.3} in log zoom");
                assert!(off < 0.05, "speed {speed} level {level}: the zoom wandered {off:.3} from where it holds without dropouts");
            }
        }
    });
    crate::shared::tests::run_case("a_big_change_of_target_glides_instead_of_snapping_at_the_quickest_speed", || {
        // Someone steps from far to close at once: the zoom goes there over a good many ticks
        let stepped = |k: usize| vec![walker(0.4, if k < 120 { 0.1 } else { 0.28 }, &[], k, 0.0)];
        let zoom = zooms(10, 1.0, 300, &stepped);
        let (step, _) = worst(&zoom, &zoom, 100);
        assert!(step < 0.12, "a step of {step:.3} in log zoom");
        assert!(zoom[299] < zoom[119] * 0.6, "it went there: {} to {}", zoom[119], zoom[299]);
        // The ceiling coming down while zoomed in past it is no snap either
        let mut r = Rig::new();
        r.configure(&json!({"framing": 0.0, "speed": 10, "on": true}));
        r.ui("switch-toggled-by-hand", json!(true));
        let mut seen = Vec::new();
        for k in 0..240 {
            if k == 120 {
                r.event(Event::MaxZoomChanged { max_zoom: 3 });
            }
            *r.clock.lock().unwrap() += 1.0 / 30.0;
            r.people("phone", &[walker(0.4, 0.1, &[], k, 0.0)]);
            r.tick();
            seen.push(r.last().0 as f64);
            r.host.view = View { zoom: r.last().0, pan_x: r.last().1, pan_y: r.last().2, ..View::default() };
        }
        let (step, _) = worst(&seen, &seen, 100);
        assert!(step < 0.12 && seen[239] < 3.1 && seen[119] > 5.0, "{step:.3}, {} to {}", seen[119], seen[239]);
    });
}

/// Runs the plugin at `speed` and `level` over `frames` pictures of the people (one per tick), and gives back the zoom steered at each.
fn zooms(speed: i64, level: f64, frames: usize, people: &dyn Fn(usize) -> Vec<Person>) -> Vec<f64> {
    let mut r = Rig::new();
    r.configure(&json!({"framing": level, "speed": speed, "on": true}));
    r.ui("switch-toggled-by-hand", json!(true));
    let mut out = Vec::new();
    for k in 0..frames {
        *r.clock.lock().unwrap() += 1.0 / 30.0;
        r.people("phone", &people(k));
        r.tick();
        out.push(r.host.steered.last().map_or(1.0, |s| s.0 as f64));
        r.host.view = View { zoom: r.last().0, pan_x: r.last().1, pan_y: r.last().2, ..View::default() };
    }
    out
}

/// The jumpiest step between two ticks, in log zoom, and how far the zoom ever was from `reference`, after `from`.
fn worst(zoom: &[f64], reference: &[f64], from: usize) -> (f64, f64) {
    let step = zoom.windows(2).skip(from).map(|w| (w[1] / w[0]).ln().abs()).fold(0.0, f64::max);
    let off = zoom.iter().zip(reference).skip(from).map(|(a, b)| (a / b).ln().abs()).fold(0.0, f64::max);
    (step, off)
}

impl Rig {
    /// What the vision service last heard about whether faces are enough, None before anything.
    fn heads(&self) -> Option<bool> {
        self.host.calls.iter().rev().find_map(|c| c.strip_prefix("want_heads Auto framing ")).map(|on| on == "true")
    }
}

#[test]
fn faces_vs_whole_body_selection() {
    crate::shared::tests::run_case("faces_are_enough_at_head_and_chest_without_show_hands", || {
        let mut r = Rig::new();
        assert_eq!(r.heads(), None, "nothing while it's off");
        r.switch(true);
        assert_eq!(r.heads(), Some(true), "Chest is the default");
        r.ui("framing-moved", json!(0));
        assert_eq!(r.heads(), Some(true));
        r.ui("framing-moved", json!(11));
        assert_eq!(r.heads(), Some(false), "past Chest the hips count");
        r.ui("framing-moved", json!(10));
        assert_eq!(r.heads(), Some(true));
        r.ui("hand-toggled", json!(true));
        assert_eq!(r.heads(), Some(false), "a face doesn't show where the hands are");
        r.ui("hand-toggled", json!(false));
        assert_eq!(r.heads(), Some(true));
        let calls = r.host.calls.iter().filter(|c| c.starts_with("want_heads")).count();
        r.ui("speed-moved", json!(7));
        r.run(0.5, Some(&[at(0.5)]));
        assert_eq!(r.host.calls.iter().filter(|c| c.starts_with("want_heads")).count(), calls, "said only when it changes");
    });
    crate::shared::tests::run_case("one_person_picked_is_followed_by_their_whole_body", || {
        let (left, right) = (at(0.2), at(0.8));
        let mut r = Rig::new();
        r.switch(true);
        r.run(1.0, Some(&[left.clone(), right.clone()]));
        click_on(&mut r, &right);
        assert_eq!(r.heads(), Some(false));
        r.ui("follow-all-clicked", Value::Null);
        assert_eq!(r.heads(), Some(true));
    });
    crate::shared::tests::run_case("faces_are_said_again_each_time_people_are_asked_for", || {
        let mut r = Rig::new();
        r.switch(true);
        r.switch(false);
        let n = r.host.calls.iter().filter(|c| c.starts_with("want_heads")).count();
        r.switch(true);
        assert_eq!(r.host.calls.iter().filter(|c| c.starts_with("want_heads")).count(), n + 1);
        assert_eq!(r.heads(), Some(true));
        // A preset at Waist while it runs
        r.plugin.apply_preset(&mut r.host, &json!({"on": true, "framing": 2.0})).unwrap();
        assert_eq!(r.heads(), Some(false));
    });
    crate::shared::tests::run_case("people_from_faces_frame_a_talking_head_like_people_from_the_pose_model", || {
        // Shoulders where heads::Heads puts them by default, under the pose model's own face points
        let pose = at(0.5);
        let face_w = 0.07;
        let eyes = 0.26;
        let (half, sy) = (1.7 * face_w * ASPECT / 2.0 / ASPECT, eyes + 1.3 * face_w * ASPECT);
        let face = Person::new([("nose", 0.5, 0.28, 0.9), ("left_eye", 0.51, eyes, 0.9), ("right_eye", 0.49, eyes, 0.9), ("left_shoulder", 0.5 + half, sy, 0.9), ("right_shoulder", 0.5 - half, sy, 0.9)]);
        for framing in [0.0, 1.0] {
            let (a, b) = (fit(target_box(std::slice::from_ref(&pose), ASPECT, framing, &[]).unwrap(), MAX_ZOOM), fit(target_box(std::slice::from_ref(&face), ASPECT, framing, &[]).unwrap(), MAX_ZOOM));
            assert!(close(a.x, b.x, 0.02), "framing {framing}: {a:?} {b:?}");
            assert!((a.zoom / b.zoom).ln().abs() < 0.35, "framing {framing}: {a:?} {b:?}");
        }
    });
    crate::shared::tests::run_case("whole_bodies_are_asked_for_while_a_person_is_being_picked_so_the_click_lands_on_a_body", || {
        let mut r = Rig::new();
        r.switch(true);
        assert_eq!(r.heads(), Some(true));
        r.ui("pick-clicked", Value::Null);
        r.event(Event::PreviewPickChanged { owner: NAME.into() });
        assert_eq!(r.heads(), Some(false), "the click is made on bodies, not on faces with guessed shoulders");
        // Esc: nobody picks, faces are enough again
        r.event(Event::PreviewPickChanged { owner: String::new() });
        assert_eq!(r.heads(), Some(true));
    });
}

