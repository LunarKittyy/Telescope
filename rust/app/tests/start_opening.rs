// What the stage draws while a stream starts, frame by frame up to the last one, with a screen reader that measures it between the frames.
use crate::rig;

use i_slint_backend_testing::ElementRoot;
use rig::Rig;
use slint::ComponentHandle;
use slint_interpreter::Value as SValue;
use telescope_core::host::{Appearance, MotionChoice};
use telescope_core::plugin::Plugin;
use telescope_shell::plugins::preview::Preview;
use telescope_shell::{appearance, offscreen};

/// The rig with the preview card and one look, Off is "".
struct Stage(Rig);

impl Stage {
    fn new(look: &'static str) -> Stage {
        let r = Rig::built_tray(&format!("start-opening-{look}"), |_, _| vec![Box::new(Preview::default()) as Box<dyn Plugin>]);
        appearance::store(Appearance { motion: MotionChoice::Full, start: look, ..Default::default() });
        appearance::apply(&r.w.ui);
        r.w.ui.window().set_size(slint::LogicalSize::new(700.0, 500.0));
        r.w.show_window();
        let stage = Stage(r);
        stage.frames(5);
        stage
    }

    /// Time goes by as on a screen. A screen reader goes by what the last frame had, when the clock is already on but nothing has been drawn.
    fn frames(&self, count: usize) {
        for _ in 0..count {
            let mut there = Vec::new();
            self.0.w.ui.root_element().visit_descendants(|e| {
                there.push(e);
                std::ops::ControlFlow::<()>::Continue(())
            });
            self.0.tick(16);
            for e in &there {
                let _ = (e.absolute_position(), e.size(), e.accessible_label());
            }
            offscreen::redraw(self.0.w.ui.window());
        }
    }

    fn set(&self, name: &str, value: SValue) {
        self.0.w.ui.set_property(&self.0.w.card_property("preview", name).expect("the preview card"), value).unwrap();
    }

    fn step(&self, step: i32) {
        self.set("start-step", SValue::Number(step as f64));
        self.frames(30);
    }

    fn first_picture(&self) {
        self.0.w.show_first_picture(&[200, 30, 120].repeat(160 * 90), 160, 90);
    }

    /// The stream ends, as the preview plugin tells the card.
    fn stop(&self) {
        self.set("start-step", SValue::Number(0.0));
        self.set("has-frame", SValue::Bool(false));
    }

    /// The stage in each of the next frames, one every 16 ms.
    fn film(&self, count: usize) -> Vec<Vec<u8>> {
        let (left, top, w, h) = self.0.w.card_rect("preview").expect("the preview card");
        let across = |row: usize, all: &offscreen::Picture| all.rgba[(row * all.width as usize + left as usize) * 4..][..w as usize * 4].to_vec();
        (0..count).map(|_| {
            self.0.tick(16);
            let all = offscreen::repaint(self.0.w.ui.window(), true).expect("a frame");
            // Without the bar under the picture
            (top as usize..(top + h * 0.7) as usize).flat_map(|row| across(row, &all)).collect()
        }).collect()
    }

    fn end(self) {
        appearance::store(Appearance::default());
        self.0.w.shut_down();
    }
}

fn looks() -> impl Iterator<Item = &'static str> {
    telescope_core::start::LOOKS.iter().map(|l| l.id).chain([""])
}

telescope_core::shares!(an_opening_plays_to_its_end: a, b, c, d);

fn an_opening_plays_to_its_end(share: telescope_core::testing::Share) {
    for look in share.of(looks()) {
        let stage = Stage::new(look);
        (1..=3).for_each(|step| stage.step(step));
        stage.first_picture();
        stage.frames(120);
        // The stream ends, which closes over its last picture
        stage.set("start-step", SValue::Number(0.0));
        stage.set("has-frame", SValue::Bool(false));
        stage.frames(200);
        stage.end();
    }
}

telescope_core::shares!(a_stream_that_stops_while_it_opens_leaves_the_stage: a, b, c, d, e, f, g);

fn a_stream_that_stops_while_it_opens_leaves_the_stage(share: telescope_core::testing::Share) {
    for look in share.of(looks()) {
        let stage = Stage::new(look);
        for shown in [1, 10, 30] {
            stage.step(3);
            stage.first_picture();
            stage.frames(shown);
            stage.set("start-step", SValue::Number(0.0));
            stage.set("has-frame", SValue::Bool(false));
            stage.frames(200);
        }
        stage.end();
    }
}

#[test]
fn a_start_that_fails_leaves_the_stage() {
    for look in looks() {
        let stage = Stage::new(look);
        stage.step(1);
        stage.step(-1);
        stage.frames(200);
        stage.step(1);
        stage.end();
    }
}

#[test]
fn an_opening_goes_on_from_the_tray() {
    for look in looks() {
        for asleep in [false, true] {
            let stage = Stage::new(look);
            stage.step(3);
            stage.first_picture();
            stage.frames(10);
            stage.0.w.ui.hide().unwrap();
            if asleep {
                stage.0.w.ui.sleep(false).unwrap();
            }
            stage.0.tick(700);
            stage.0.w.show_window();
            stage.frames(120);
            stage.end();
        }
    }
}

/// The most any 16 pixels in a row differ by on average, of 255.
fn apart(a: &[u8], b: &[u8]) -> u32 {
    a.chunks(64).zip(b.chunks(64)).map(|(a, b)| a.iter().zip(b).map(|(a, b)| u32::from(a.abs_diff(*b))).sum::<u32>() / 64).max().unwrap_or(0)
}

telescope_core::shares!(a_start_and_its_end_play_in_full_however_long_nothing_moved: a, b, c, d, e, f);

fn a_start_and_its_end_play_in_full_however_long_nothing_moved(share: telescope_core::testing::Share) {
    let _still = offscreen::freeze_clock();
    for look in share.of(telescope_core::start::LOOKS.iter().map(|l| l.id)) {
        let played = |rested: u64| {
            telescope_shell::start_art::forget();
            let stage = Stage::new(look);
            stage.0.tick(rested);
            stage.set("start-step", SValue::Number(1.0));
            let start = stage.film(40);
            (2..=3).for_each(|step| stage.step(step));
            stage.first_picture();
            stage.frames(80);
            let whole = stage.film(1);
            stage.0.tick(rested);
            stage.stop();
            let end = stage.film(40);
            stage.end();
            assert!(apart(&whole[0], &end[0]) <= 1, "{look} doesn't close from the whole picture after {rested} ms: {}", apart(&whole[0], &end[0]));
            (start, end)
        };
        let soon = played(16);
        for rested in [2_000, 10_000, 600_000] {
            let late = played(rested);
            for (what, soon, late) in [("start", &soon.0, &late.0), ("end", &soon.1, &late.1)] {
                let differs: Vec<u32> = soon.iter().zip(late).map(|(a, b)| apart(a, b)).collect();
                assert!(differs.iter().all(|d| *d <= 1), "{look}'s {what} after {rested} ms, frame by frame: {differs:?}");
            }
        }
    }
}

#[test]
fn a_late_frame_holds_an_opening_up_and_doesnt_cut_it_off() {
    let _still = offscreen::freeze_clock();
    let opens = || telescope_shell::start_art::wants_picture(0).is_some();
    for look in telescope_core::start::LOOKS.iter().map(|l| l.id) {
        let stage = Stage::new(look);
        stage.step(3);
        stage.first_picture();
        stage.frames(3);
        // Late by more than the opening takes, then on past the second after which nothing would move any more
        for late in [800, 160] {
            stage.0.tick(late);
            stage.frames(1);
            assert!(opens(), "{look} is over after a frame that came {late} ms late");
        }
        stage.frames(90);
        assert!(!opens(), "{look} never ends");
        stage.end();
    }
}

#[test]
fn a_stream_that_ended_behind_a_hidden_preview_leaves_no_picture_there() {
    let _still = offscreen::freeze_clock();
    let stage = Stage::new("iris");
    let idle = stage.film(1);
    stage.step(3);
    stage.first_picture();
    stage.frames(80);
    stage.set("showing", SValue::Bool(false));
    stage.frames(5);
    stage.stop();
    stage.frames(5);
    stage.set("showing", SValue::Bool(true));
    stage.frames(3);
    assert!(apart(&idle[0], &stage.film(1)[0]) <= 1, "it stands on the last picture");
    stage.end();
}

#[test]
fn a_pop_out_closed_while_a_start_plays_in_it_keeps_nothing() {
    let stage = Stage::new("iris");
    let w = &stage.0.w;
    let plays = || telescope_shell::start_art::wants_picture(1).is_some();
    let popout = |open: bool| {
        stage.set("popout", SValue::Bool(open));
        w.paint_preview();
    };
    popout(true);
    stage.set("start-step", SValue::Number(2.0));
    w.paint_preview();
    let window = w.popout_window().expect("the pop-out");
    for _ in 0..3 {
        stage.0.tick(16);
        offscreen::redraw(window.window());
    }
    assert!(plays());
    popout(false);
    assert!(!plays());
    drop(window);
    stage.end();
}

#[test]
fn simple_says_that_nothing_streams_only_as_the_picture_goes() {
    use i_slint_backend_testing::ElementHandle;
    let _still = offscreen::freeze_clock();
    for (motion, at_once) in [(MotionChoice::Full, false), (MotionChoice::Reduced, true), (MotionChoice::Off, true)] {
        let stage = Stage::new("simple");
        appearance::store(Appearance { motion, start: "simple", ..Default::default() });
        appearance::apply(&stage.0.w.ui);
        let shows = || ElementHandle::find_by_element_id(&stage.0.w.ui, "StartStage::idle").next().map_or(0.0, |e| e.computed_opacity());
        assert!(shows() > 0.99, "at rest");
        stage.step(3);
        stage.first_picture();
        stage.frames(80);
        stage.stop();
        let seen: Vec<f32> = (0..30).map(|_| {
            stage.frames(1);
            shows()
        }).collect();
        if at_once {
            assert!(seen.iter().all(|s| *s > 0.99), "{motion:?}: {seen:?}");
        } else {
            assert!(seen[..10].iter().all(|s| *s < 0.01) && seen[25..].iter().all(|s| *s > 0.99), "{seen:?}");
            assert!(seen.windows(2).all(|s| s[1] >= s[0] && s[1] - s[0] < 0.25), "{seen:?}");
        }
        stage.end();
    }
}
