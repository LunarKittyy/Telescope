//! The held bubbles on the Auto framing, Notes and Background cards, with their real plugins behind them in an offscreen window: which
//! slider gets a bubble when, that what a bubble needs runs only while it is up, and that holding a slider changes the same settings
//! it always did.

#[path = "peek_cards/fixture.rs"]
mod fixture;

use fixture::*;
use serde_json::json;
use slint_interpreter::Value;
use telescope_core::event::Event;
use telescope_core::ui::UiEvent;
use telescope_effects::peek;

fn scheduled(w: &Wrap, token: &str) -> bool {
    w.host.is_scheduled(token)
}

#[test]
fn the_framing_slider_gets_a_picture_bubble_while_it_is_held() {
    let mut w = framing(140.0, false);
    let height = w.card_height();
    assert!(!w.up() && !scheduled(&w, "peek"));
    w.hold("Framing");
    assert!(w.up() && w.peek_kind() == "picture");
    assert!(!scheduled(&w, "peek"), "the stand-in picture is made once, nothing runs while it is up");
    assert_eq!(w.peek_picture(), (peek::SCENE_WIDTH as u32, peek::SCENE_HEIGHT as u32), "and the bubble holds one");
    assert_eq!(w.peek_numbers().len(), 4, "with the part of it to show");
    assert_eq!(w.card_height(), height, "the card did not move");
    w.let_go();
    assert!(!w.up());
    assert!(!scheduled(&w, "peek"), "closed: nothing runs");
    assert_eq!(w.card_height(), height);
}

#[test]
fn with_auto_framing_following_someone_the_slider_still_gets_its_bubble_with_the_stand_in_scene() {
    let mut w = framing(140.0, false);
    w.plugin.on_ui(&mut w.host, &UiEvent { ui: "card".into(), callback: "switch-toggled-by-hand".into(), args: vec![json!(true)] });
    w.feed();
    let person = peek::sample_person().to_value();
    for _ in 0..40 {
        w.event(Event::PeopleSeen { source_id: "phone".into(), people: vec![person.clone()] });
        w.fire("tick", 1);
    }
    w.draw();
    w.hold("Framing");
    assert!(w.up() && w.peek_kind() == "picture", "the zoom doesn't follow a drag at once, so the bubble is the feedback");
    assert_eq!(w.peek_picture(), (peek::SCENE_WIDTH as u32, peek::SCENE_HEIGHT as u32), "always the stand-in scene");
    w.let_go();
    assert!(!w.up());
    // and the speed slider, which is about time, still has its bubble
    w.hold("Speed");
    assert!(w.up() && w.peek_kind() == "chase");
    w.let_go();
    // and room to move shows the box you can move in
    w.hold_at("Room to move", 1.0);
    assert!(w.up() && w.peek_kind() == "room");
    w.w.set_property("room", Value::Number(5.0)).unwrap();
    w.draw();
    assert_eq!(w.peek_numbers(), vec![5.0]);
    w.let_go();
    assert!(!w.up());
}

#[test]
fn holding_the_speed_slider_runs_the_dots_and_only_then() {
    let mut w = framing(140.0, false);
    assert!(!scheduled(&w, "chase"));
    w.hold("Speed");
    assert!(w.up() && w.peek_kind() == "chase");
    assert!(scheduled(&w, "chase"));
    let first = w.peek_numbers();
    assert_eq!(first.len(), 8, "you, the frame and its two copies");
    w.fire("chase", 100);
    w.draw();
    let later = w.peek_numbers();
    assert_eq!(later.len(), 8);
    assert_ne!(first, later, "the dots moved on their own");
    assert!(later.iter().all(|v| (0.0..=1.0).contains(v)));
    w.let_go();
    assert!(!w.up() && !scheduled(&w, "chase"));
}

#[test]
fn the_notes_size_slider_has_a_text_bubble_that_needs_nothing_running() {
    let mut w = notes(140.0, false);
    w.plugin.on_ui(&mut w.host, &UiEvent { ui: "card".into(), callback: "text-edited".into(), args: vec![json!("The first lines of what I read out loud")] });
    w.feed();
    w.hold("Text size");
    assert!(w.up() && w.peek_kind() == "text");
    // a press halfway along 16 to 120 is 68, and the bubble draws the size the slider now says
    assert_eq!(w.peek_numbers(), vec![68.0], "the size on the phone, in sp");
    assert_eq!(w.peek_text(), "The first lines of what I read out loud");
    assert!(w.said_names().is_empty(), "no timer: it is a sample drawn by the window");
    w.let_go();
    assert!(!w.up());
}

#[test]
fn a_long_set_gives_the_bubble_only_its_start() {
    let mut w = notes(140.0, false);
    let long = "word ".repeat(5000);
    w.plugin.on_ui(&mut w.host, &UiEvent { ui: "card".into(), callback: "text-edited".into(), args: vec![json!(long)] });
    w.feed();
    w.hold("Text size");
    assert_eq!(w.peek_text().chars().count(), telescope_effects::notes::SAMPLE_CHARS);
    w.let_go();
}

#[test]
fn the_blur_slider_gets_a_bubble_until_the_preview_blurs() {
    let mut w = background(200.0, false);
    // not streaming: the preview has nothing to blur
    w.hold("Blur");
    assert!(w.up() && w.peek_kind() == "picture");
    assert_eq!(w.peek_picture(), (peek::WIDTH as u32, peek::HEIGHT as u32));
    w.let_go();
    assert!(!w.up());
    // streaming with vision ready: the preview blurs, the bubble stays away
    w.host.streaming = true;
    w.event(Event::StreamStarted { url: String::new() });
    w.draw();
    w.hold("Blur");
    assert!(!w.up());
    w.let_go();
}

#[test]
fn holding_a_slider_changes_the_same_settings_as_ever() {
    // a press a quarter of the way along Blur (1 to 10) is 3, and nothing else in the settings moves
    let mut w = background(200.0, false);
    let before = w.plugin.get_config();
    w.hold_at("Blur", 0.25);
    assert!(w.up());
    w.let_go();
    let mut expected = before.clone();
    expected["blur"] = json!(3);
    assert_eq!(w.plugin.get_config(), expected);
    // the same on Framing (0 to 30 is Head to Body, so halfway is 1.5) and on the notes' size (16 to 120)
    let mut f = framing(140.0, false);
    let before = f.plugin.get_config();
    f.hold_at("Framing", 0.5);
    f.let_go();
    let mut expected = before.clone();
    expected["framing"] = json!(1.5);
    assert_eq!(f.plugin.get_config(), expected);
    let mut n = notes(140.0, false);
    let before = n.plugin.get_config();
    n.hold_at("Text size", 0.5);
    n.let_go();
    let mut expected = before.clone();
    expected["size"] = json!(68);
    assert_eq!(n.plugin.get_config(), expected);
}
