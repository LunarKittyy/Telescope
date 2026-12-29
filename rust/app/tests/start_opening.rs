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

telescope_core::shares!(a_start_that_fails_leaves_the_stage: a, b);

fn a_start_that_fails_leaves_the_stage(share: telescope_core::testing::Share) {
    for look in share.of(looks()) {
        let stage = Stage::new(look);
        stage.step(1);
        stage.step(-1);
        stage.frames(200);
        stage.step(1);
        stage.end();
    }
}

telescope_core::shares!(an_opening_goes_on_from_the_tray: a, b);

fn an_opening_goes_on_from_the_tray(share: telescope_core::testing::Share) {
    for look in share.of(looks()) {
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
