//! What keeps animations smooth on a slow computer: a step of one works out little, and one starts with the picture that shows it. Times are too noisy to test, so this counts.
#![cfg(target_os = "linux")]
use crate::rig;

use i_slint_backend_testing::ElementHandle;
use rig::Rig;
use slint::ComponentHandle;
use slint_interpreter::{evaluations, Value};
use std::time::Duration;
use telescope_core::plugin::Plugin;
use telescope_shell::offscreen;

/// The most one step may work out (bindings, places of items, change handlers), a little under twice what each takes today. A step over it moves something that isn't on the
/// screen, or asks every control where it is: look for a `changed` or an `absolute-position` that runs while nobody can see it.
const FOLD_STEP: u64 = 230;
const RESIZE_STEP: u64 = 1600;

fn cards(_: &std::sync::Arc<rig::FakeLink>, _: &rig::Log) -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(telescope_effects::transforms::TransformsPlugin::new()),
        Box::new(telescope_effects::colour_grading::ColourGradingPlugin::new()),
        Box::new(telescope_effects::cinema::CinemaPlugin::new()),
        Box::new(telescope_effects::fun_pack::FunPackPlugin::new()),
        Box::new(telescope_effects::privacy_blur::PrivacyBlurPlugin::new()),
        Box::new(telescope_effects::name_tag::NameTagPlugin::new()),
        Box::new(telescope_effects::notes::NotesPlugin::new()),
        Box::new(telescope_setup::monitoring::MonitoringPlugin::new()),
        Box::new(telescope_setup::stats::StatsPlugin::new()),
    ]
}

/// A step of 16 ms and its picture: what it worked out, or None when nothing moved.
fn step(r: &Rig) -> Option<u64> {
    let before = evaluations();
    offscreen::skip(Duration::from_millis(16));
    offscreen::redraw(r.w.ui.window()).then(|| evaluations() - before)
}

/// The dearest step from here until nothing moves, after the first two, which make what the change shows.
fn dearest_step(r: &Rig) -> u64 {
    let steps: Vec<u64> = std::iter::from_fn(|| step(r)).take(200).collect();
    assert!((5..200).contains(&steps.len()), "it took {} steps: {steps:?}", steps.len());
    *steps[2..].iter().max().unwrap()
}

#[test]
fn a_step_of_a_moving_window_works_out_little() {
    let r = Rig::with("smooth-motion", cards);
    let _still = offscreen::freeze_clock();
    let size = |width: f32| r.w.ui.window().set_size(slint::LogicalSize::new(width, 900.0));
    size(1300.0);
    r.w.ui.show().unwrap();
    r.w.process();
    while step(&r).is_some() {}
    let title = ElementHandle::find_by_accessible_label(&r.w.ui, "Transforms").find(|e| e.accessible_expandable() == Some(true)).expect("a card that folds");
    for way in ["folding", "unfolding"] {
        title.invoke_accessible_default_action();
        let cost = dearest_step(&r);
        println!("{way}: {cost}");
        assert!(cost <= FOLD_STEP, "{way} a card works out {cost} things a step, more than {FOLD_STEP}");
    }
    for width in [1290.0, 1280.0, 1270.0] {
        size(width);
        let cost = step(&r).expect("a picture of the new size");
        println!("resizing: {cost}");
        assert!(cost <= RESIZE_STEP, "resizing the window works out {cost} things a step, more than {RESIZE_STEP}");
    }
}

#[test]
fn an_animation_starts_with_its_first_picture_and_never_takes_longer() {
    offscreen::install();
    let source = "export component T inherits Window { width: 300px; height: 20px; in property <bool> on; out property <length> at: bar.width;
        bar := Rectangle { x: 0; width: root.on ? 200px : 0px; background: red; animate width { duration: 200ms; } } }";
    let ui = telescope_shell::compile::compile("t.slint", source, Vec::new(), "T").unwrap().create().unwrap();
    ui.window().set_size(slint::LogicalSize::new(300.0, 20.0));
    ui.show().unwrap();
    let _still = offscreen::freeze_clock();
    offscreen::pump();
    offscreen::redraw(ui.window());
    let wait_for_pictures = |on| i_slint_core::animations::CURRENT_ANIMATION_DRIVER.with(|driver| driver.start_with_the_picture(on));
    wait_for_pictures(true);
    let at = || match ui.get_property("at").unwrap() {
        Value::Number(n) => n.round() as i32,
        other => panic!("{other:?}"),
    };
    // The bar moves 1 px a ms. The click's own work takes 120 ms, and the third picture comes 90 ms late
    ui.set_property("on", Value::Bool(true)).unwrap();
    let seen: Vec<i32> = [120, 20, 90, 60, 20]
        .into_iter()
        .map(|ms| {
            offscreen::skip(Duration::from_millis(ms));
            offscreen::redraw(ui.window());
            at()
        })
        .collect();
    wait_for_pictures(false);
    assert_eq!(seen, [16, 36, 126, 186, 200]);
}
