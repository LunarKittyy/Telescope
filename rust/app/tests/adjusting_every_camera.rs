// The Adjusting list with several phones streaming in the real window: each phone's own rows, an undo that reaches the phone of its row and rows that
// fold away without a jump when a phone stops while the list is open.
use crate::rig;

use i_slint_backend_testing::ElementHandle;
use rig::{Listener, Rig};
use serde_json::json;
use slint::{ComponentHandle, Model};
use telescope_core::event::Event;
use telescope_core::plugin::Plugin;
use telescope_core::stats::{Hub, Snapshot};
use telescope_setup::adjustments::AdjustmentsPlugin;
use telescope_shell::motion::{self, Motion};
use telescope_shell::offscreen;

/// Pixel is shown, OnePlus and Door stream behind it, all three on Dynamic and Door's connection slow. Only skip() moves the clock from here on.
/// The window has this motion, whatever the computer's own setting says.
fn three_phones(motion: Motion) -> (Rig, offscreen::FrozenClock) {
    let dynamic = json!({"plugin_configs": {"stream_output": {"bitrate_mbps": -1}}});
    let config = json!({"selected_device": "pixel", "plugins": {"on": ["adjustments"]}, "devices": {"pixel": dynamic, "oneplus": dynamic, "door": dynamic}});
    let r = Rig::seeded("adjusting-every-camera", config, |link, heard| {
        link.pair("door", "Door");
        vec![
            Box::new(Listener::new("panel", heard)) as Box<dyn Plugin>,
            Box::new(telescope_outputs::stream_output::StreamOutputPlugin::new(true)),
            Box::new(AdjustmentsPlugin::new(std::sync::Arc::new(telescope_media::FfmpegMedia))),
        ]
    });
    r.w.ui.window().set_size(slint::LogicalSize::new(1380.0, 700.0));
    r.w.ui.show().unwrap();
    motion::set(&r.w.ui, motion);
    r.start();
    r.add("oneplus");
    r.add("door");
    r.w.with_flow(|flow, host| {
        let pixel = host.source_by_id(Some("pixel"));
        flow.move_focus(host, &pixel);
    });
    r.pump();
    assert_eq!((r.shown().as_deref(), r.streaming().len()), (Some("pixel"), 3));
    let still = offscreen::freeze_clock();
    says(&r, "door", json!({"bitrate": 8e6}));
    says(&r, "door", json!({"bitrate": 2e6}));
    says(&r, "oneplus", json!({"bitrate": 8e6, "heat_fps": 20}));
    tick(&r);
    (r, still)
}

fn says(r: &Rig, id: &str, state: serde_json::Value) {
    let session = r.session_id(id);
    r.emit(Event::PhonePolled { source_id: id.into(), session, shown: r.shown().as_deref() == Some(id), state });
}

/// A second's numbers for every stream that runs.
fn tick(r: &Rig) {
    let hub = Hub::new();
    let began = telescope_core::time::monotonic_ns();
    let streams: Vec<_> = r.streaming().iter().map(|id| hub.register(id, 0)).collect();
    let mut last: Snapshot = hub.snapshot_at(began, None, None);
    for second in 1..=4u64 {
        for stats in &streams {
            stats.set_target_fps(30);
            stats.received(30, 250_000);
            stats.decoded(30);
            (0..30).for_each(|_| stats.delivered());
        }
        last = hub.snapshot_at(began + second * 1_000_000_000, None, None);
    }
    last.app.balance.on_card = true;
    r.emit(Event::StatsUpdated { snapshot: last });
    turns(r, 12);
}

fn turns(r: &Rig, n: usize) {
    for _ in 0..n {
        r.skip(40);
        r.w.process();
    }
}

fn chip(r: &Rig) -> ElementHandle {
    ElementHandle::find_by_element_type_name(&r.w.ui, "Button").find(|e| e.accessible_description().is_some_and(|d| d.starts_with("Automatic adjustments"))).expect("the chip")
}

fn find(r: &Rig, label: &str) -> Option<ElementHandle> {
    ElementHandle::find_by_accessible_label(&r.w.ui, label).next()
}

#[test]
fn an_undo_in_the_list_reaches_the_phone_of_its_row_and_not_the_shown_one() {
    let (r, _still) = three_phones(Motion::Full);
    assert_eq!(chip(&r).accessible_label().as_deref(), Some("Adjusting · 2"));
    assert!(chip(&r).accessible_description().unwrap().contains("OnePlus and Door"), "{:?}", chip(&r).accessible_description());
    chip(&r).invoke_accessible_default_action();
    turns(&r, 12);
    // The shown phone gets its settings again a moment after a switch, which has to be over before the click
    let bitrates = |id: &str| r.link.control(id).actions().into_iter().filter(|(action, _)| action == "bitrate").map(|(_, value)| value).collect::<Vec<_>>();
    turns(&r, 60);
    r.until("Pixel follows its connection", |_| bitrates("pixel").last() == Some(&json!(-1)));
    for id in ["door", "pixel"] {
        r.link.control(id).sent.lock().unwrap().clear();
    }
    find(&r, "Use a fixed bitrate, Door").expect("Door's undo").invoke_accessible_default_action();
    r.until("Door gets its fixed bitrate", |_| !bitrates("door").is_empty());
    turns(&r, 3);
    assert_eq!((bitrates("door"), bitrates("pixel")), (vec![json!(-2)], Vec::new()));
    assert_eq!(chip(&r).accessible_label().as_deref(), Some("Adjusting · 1"), "its row goes at once");
}

fn height(r: &Rig) -> f32 {
    ElementHandle::find_by_element_type_name(&r.w.ui, "FitScroll").next().expect("the list").size().height
}

/// How many lines the list has, with those that have no height any more.
fn lines(r: &Rig) -> usize {
    let chip = (0..50).find(|i| r.w.ui.get_property(&format!("h{i}-costs")).is_ok()).expect("the chip");
    match r.w.ui.get_property(&format!("h{chip}-rows")) {
        Ok(slint_interpreter::Value::Model(rows)) => rows.row_count(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_phone_that_stops_while_the_list_is_open_folds_away_step_by_step() {
    let (r, _still) = three_phones(Motion::Full);
    chip(&r).invoke_accessible_default_action();
    turns(&r, 12);
    let full = height(&r);
    r.stop(Some("oneplus"));
    r.until("OnePlus stopped", |r| r.streaming().len() == 2);
    r.w.process();
    let mut heights = vec![full];
    // Shorter than the folded lines stay
    for _ in 0..40 {
        r.skip(16);
        r.w.process();
        heights.push(height(&r));
    }
    let folded = height(&r);
    assert!(folded < full * 0.7, "its lines are gone: {heights:?}");
    assert!(heights.windows(2).all(|h| h[1] <= h[0] + 0.5), "it only gets shorter: {heights:?}");
    assert!(heights.iter().any(|h| *h > folded + 1.0 && *h < full - 1.0), "on the way there it is in between: {heights:?}");
    // Then the folded lines leave the list
    assert_eq!(lines(&r), 4);
    turns(&r, 12);
    assert_eq!(lines(&r), 2);
    assert!((height(&r) - folded).abs() < 0.5, "and nothing moves once they are dropped: {folded} to {}", height(&r));
    assert!(find(&r, "Use a fixed bitrate, Door").is_some(), "Door's row stays");
}

#[test]
fn with_reduced_motion_a_stopped_phones_lines_go_at_once_and_still_leave_the_list() {
    let (r, _still) = three_phones(Motion::Reduced);
    chip(&r).invoke_accessible_default_action();
    turns(&r, 12);
    let full = height(&r);
    r.stop(Some("oneplus"));
    r.until("OnePlus stopped", |r| r.streaming().len() == 2);
    r.w.process();
    r.skip(16);
    let folded = height(&r);
    assert!(folded < full * 0.7, "{full} to {folded}");
    turns(&r, 20);
    assert_eq!((lines(&r), height(&r)), (2, folded));
}

#[test]
fn a_colour_picked_while_a_phone_streams_reaches_the_list_like_the_picker() {
    let (r, _still) = three_phones(Motion::Full);
    let looks = || r.w.state.borrow().streams.running.iter().map(|c| [c.source_id.clone(), c.icon.clone(), c.system.clone(), c.colour.clone()].join(" ")).collect::<Vec<_>>();
    assert_eq!(looks(), ["pixel phone android ", "oneplus phone android ", "door phone android "]);
    r.link.given_colours.lock().unwrap().insert("door".into(), "rose".into());
    r.emit(Event::PhonesChanged { count: 3 });
    r.until("the colour is there", |_| looks()[2] == "door phone android rose");
}
