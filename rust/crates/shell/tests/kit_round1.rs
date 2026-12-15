mod motion_film;

use motion_film::*;
use slint::ComponentHandle;
use slint_interpreter::Value;
use telescope_shell::offscreen;

#[path = "kit_round1/fixture.rs"]
mod fixture;
use fixture::*;

const HELD: &str = r#"
import { Slider, PeekLayer, Peeks, Theme } from "@ui-kit/ui-kit.slint";
export { Peeks, Theme }
export component T inherits Window {
    width: 420px;
    height: 200px;
    background: Theme.ground;
    in-out property <float> v: 50;
    sl := Slider { x: 10px; y: 100px; width: 300px; label: "Level"; minimum: 0; maximum: 100; value: root.v; peek: "text"; peek-text: "Aa"; peek-values: [14]; moved(x) => { root.v = x; } }
    PeekLayer { }
}
"#;

fn global_length(ui: &slint_interpreter::ComponentInstance, name: &str) -> f32 {
    match ui.get_global_property("Peeks", name).unwrap() {
        Value::Number(n) => n as f32,
        v => panic!("{name}: {v:?}"),
    }
}

#[test]
fn a_held_bubble_points_at_the_handle_and_follows_it() {
    let _still = offscreen::freeze_clock();
    let ui = make(HELD, 420.0, 200.0);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    // The handle is 14 px wide and its left edge is 111 px along the track at the middle; the track starts at x 10
    press(&ui, 10.0 + 7.0 + 111.0, 116.0);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    step(FRAME);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    assert_eq!(ui.get_global_property("Peeks", "shown").unwrap(), Value::Bool(true));
    let (ax, aw) = (global_length(&ui, "ax"), global_length(&ui, "aw"));
    assert!((ax - (10.0 + 111.0)).abs() < 1.5 && (aw - 14.0).abs() < 0.1, "it points at the handle: {ax} {aw}");
    // Dragged to the right, the thing it points at goes with the handle
    pointer_to(&ui, 10.0 + 7.0 + 0.8 * 222.0, 116.0);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    step(FRAME);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    let now = global_length(&ui, "ax");
    assert!((now - (10.0 + 0.8 * 222.0)).abs() < 1.5, "it follows the handle: {now}");
    release(&ui, 10.0 + 7.0 + 0.8 * 222.0, 116.0);
}

#[test]
fn a_switch_eases_in_from_rest_and_barely_passes_its_place() {
    let _still = offscreen::freeze_clock();
    let ui = make(SWITCH, 120.0, 36.0);
    offscreen::draw(ui.window(), 120.0, 36.0, 1.0).unwrap();
    num(&ui, "place");
    press(&ui, 50.0, 18.0);
    release(&ui, 50.0, 18.0);
    offscreen::draw(ui.window(), 120.0, 36.0, 1.0).unwrap();
    let mut t = vec![num(&ui, "place")];
    for _ in 0..24 {
        step(FRAME);
        t.push(num(&ui, "place"));
    }
    // 60 frames a second: the first frames move little, most of the way is gone by the middle
    assert!(t[1] < 0.1, "the first frame hardly moves: {t:?}");
    assert!(t[2] < 0.25 && t[3] < 0.45, "and it picks up speed: {t:?}");
    assert!(t[7] > 0.6 && t[7] < 0.95, "{t:?}");
    let top = t.iter().cloned().fold(0.0, f32::max);
    assert!(top > 1.005 && top < 1.03, "a small overshoot: {top}");
    assert!((t.last().unwrap() - 1.0).abs() < 0.001, "{t:?}");
    // 180 to 220 ms to get there
    let settled = t.iter().position(|v| (v - 1.0).abs() < 0.02).unwrap();
    assert!((8..=14).contains(&settled), "settles in {} ms", settled * 16);
}

#[test]
fn a_toggle_tile_fades_its_outline_and_inside_in_and_out() {
    let _still = offscreen::freeze_clock();
    let ui = make(TILES, 200.0, 56.0);
    offscreen::draw(ui.window(), 200.0, 56.0, 1.0).unwrap();
    num(&ui, "lit");
    press(&ui, 100.0, 28.0);
    release(&ui, 100.0, 28.0);
    offscreen::draw(ui.window(), 200.0, 56.0, 1.0).unwrap();
    let mut on = vec![num(&ui, "lit")];
    for _ in 0..14 {
        step(FRAME);
        on.push(num(&ui, "lit"));
    }
    assert!(on[1] > 0.0 && on[1] < 0.9, "not a jump from 0 to 1: {on:?}");
    assert!(on.windows(2).all(|w| w[1] >= w[0] - 0.0001) && (0.0..=1.0).contains(&on[3]) && on.iter().all(|v| (0.0..=1.0).contains(v)), "{on:?}");
    assert_eq!(*on.last().unwrap(), 1.0);
    step(500);
    press(&ui, 100.0, 28.0);
    release(&ui, 100.0, 28.0);
    offscreen::draw(ui.window(), 200.0, 56.0, 1.0).unwrap();
    let mut off = vec![num(&ui, "lit")];
    for _ in 0..14 {
        step(FRAME);
        off.push(num(&ui, "lit"));
    }
    assert!(off[1] < 1.0 && off[1] > 0.1, "and fades out the same way: {off:?}");
    assert_eq!(*off.last().unwrap(), 0.0);
}

#[test]
fn a_click_on_a_button_leaves_a_press_that_is_seen_for_a_moment() {
    let _still = offscreen::freeze_clock();
    let ui = make(BUTTON, 220.0, 44.0);
    offscreen::draw(ui.window(), 220.0, 44.0, 1.0).unwrap();
    num(&ui, "tone");
    // A quick click: held for two frames
    press(&ui, 70.0, 22.0);
    offscreen::draw(ui.window(), 220.0, 44.0, 1.0).unwrap();
    step(FRAME);
    step(FRAME);
    offscreen::draw(ui.window(), 220.0, 44.0, 1.0).unwrap();
    release(&ui, 70.0, 22.0);
    offscreen::draw(ui.window(), 220.0, 44.0, 1.0).unwrap();
    let mut t = vec![num(&ui, "tone")];
    for _ in 0..16 {
        step(FRAME);
        t.push(num(&ui, "tone"));
    }
    assert_eq!(num(&ui, "clicks"), 1.0);
    assert!(t[0] > 0.8, "the press is there at once: {t:?}");
    assert!(t[6] > 0.2, "and is still visible a tenth of a second later: {t:?}");
    assert!(t.windows(2).all(|w| w[1] <= w[0] + 0.0001) && *t.last().unwrap() < 0.05, "then it goes back: {t:?}");
}

#[test]
fn a_dropdown_fades_in_and_out_and_a_key_puts_it_away_at_once() {
    let _still = offscreen::freeze_clock();
    let ui = make(LIST, 260.0, 200.0);
    offscreen::draw(ui.window(), 260.0, 200.0, 1.0).unwrap();
    num(&ui, "shown");
    press(&ui, 100.0, 26.0);
    release(&ui, 100.0, 26.0);
    let mut open = Vec::new();
    for _ in 0..16 {
        offscreen::draw(ui.window(), 260.0, 200.0, 1.0).unwrap();
        open.push(num(&ui, "shown"));
        step(FRAME);
    }
    assert!(open[0] < 0.2, "starts clear: {open:?}");
    assert!(open.windows(2).all(|w| w[1] >= w[0] - 0.0001) && open.iter().all(|v| (0.0..=1.0).contains(v)), "{open:?}");
    assert_eq!(*open.last().unwrap(), 1.0);
    // Pick the third row with the pointer: it fades out and is gone a little after
    let row_y = 10.0 + 32.0 + 4.0 + 4.0 + 26.0 * 2.5;
    press(&ui, 100.0, row_y);
    release(&ui, 100.0, row_y);
    offscreen::draw(ui.window(), 260.0, 200.0, 1.0).unwrap();
    assert_eq!(ui.get_property("open").unwrap(), Value::Bool(false), "it counts as closed as soon as it is picked");
    let mut out = Vec::new();
    for _ in 0..12 {
        offscreen::draw(ui.window(), 260.0, 200.0, 1.0).unwrap();
        out.push(num(&ui, "shown"));
        step(FRAME);
    }
    assert!(out[0] > 0.3 && out.windows(2).all(|w| w[1] <= w[0] + 0.0001) && *out.last().unwrap() < 0.05, "fades out: {out:?}");
}

#[test]
fn picture_tiles_and_the_corner_picker_wear_the_worm_too_and_a_grid_goes_across_then_down() {
    let _still = offscreen::freeze_clock();
    let ui = make(PICTURES, 300.0, 150.0);
    offscreen::draw(ui.window(), 300.0, 150.0, 1.0).unwrap();
    step(FRAME);
    offscreen::draw(ui.window(), 300.0, 150.0, 1.0).unwrap();
    let start = (num(&ui, "al"), num(&ui, "ar"), num(&ui, "at"), num(&ui, "ab"));
    set(&ui, "cur", Value::Number(3.0));
    set(&ui, "anchor", Value::Number(3.0));
    offscreen::draw(ui.window(), 300.0, 150.0, 1.0).unwrap();
    step(FRAME);
    offscreen::draw(ui.window(), 300.0, 150.0, 1.0).unwrap();
    let (mut across_first, mut tiles_stretch) = (false, false);
    let mut seen = Vec::new();
    for _ in 0..30 {
        let (l, r, t, b) = (num(&ui, "al"), num(&ui, "ar"), num(&ui, "at"), num(&ui, "ab"));
        seen.push((l, r, t, b));
        // Across first: the right edge has done a good deal more of its way than the bottom edge (no delay: one spring a longer period)
        if (r - start.1) / (268.0 - start.1) - (b - start.3) / (68.0 - start.3) > 0.12 {
            across_first = true;
        }
        if num(&ui, "r") - num(&ui, "l") > 100.0 {
            tiles_stretch = true;
        }
        step(FRAME);
    }
    assert!(across_first, "across leads, down follows: {seen:?}");
    assert!(tiles_stretch, "the picture tiles' outline stretches between two tiles");
    let end = seen.last().unwrap();
    assert!((end.1 - 280.0 + 6.0 + 0.0).abs() < 40.0, "the bar ends in the far corner: {end:?}");
    assert!(end.3 > start.3 + 40.0, "and at the bottom: {end:?}");
}

#[test]
fn a_held_bubbles_pointer_slides_along_its_edge_while_the_bubble_is_held_in_by_the_window() {
    let _still = offscreen::freeze_clock();
    let ui = make(EDGE, 420.0, 200.0);
    set(&ui, "v", Value::Number(97.0));
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    step(500);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    press(&ui, 110.0 + 7.0 + 0.97 * 222.0, 116.0);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    step(FRAME);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    let at = |ui: &slint_interpreter::ComponentInstance| global_length(ui, "ax");
    let near = at(&ui);
    // Dragged on to the very end: the handle goes 4 px further, and the thing the bubble points at with it
    pointer_to(&ui, 110.0 + 7.0 + 222.0, 116.0);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    step(FRAME);
    offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
    assert!(at(&ui) > near + 3.0, "the pointer's target follows the handle to the end: {near} then {}", at(&ui));
    release(&ui, 110.0 + 7.0 + 222.0, 116.0);
}

#[test]
fn a_shut_card_has_the_same_room_above_its_title_as_below_it() {
    let _still = offscreen::freeze_clock();
    let ui = make(SHUT, 420.0, 120.0);
    ui.set_global_callback("Folds", "is-folded", |_| Value::Bool(true)).unwrap();
    ui.set_global_property("Folds", "version", Value::Number(1.0)).unwrap();
    offscreen::draw(ui.window(), 420.0, 120.0, 1.0).unwrap();
    step(500);
    offscreen::draw(ui.window(), 420.0, 120.0, 1.0).unwrap();
    // 12 above the header row, the row, 12 below
    assert_eq!(num(&ui, "card-h"), 12.0 + 32.0 + 12.0);
}

const HINTED: &str = r#"
import { Button, TipLayer, Tips, Theme } from "@ui-kit/ui-kit.slint";
export { Tips, Theme }
export component T inherits Window {
    width: 300px;
    height: 120px;
    background: Theme.card;
    Button { x: 20px; y: 20px; width: 100px; text: "Reset"; tip: "Reset"; tip-detail: "Puts the value back."; tip-hint: "Double-click to reset"; }
    TipLayer { }
}
"#;

#[test]
fn a_controls_hint_reaches_the_tooltip_as_its_own_part() {
    let _still = offscreen::freeze_clock();
    let ui = make(HINTED, 300.0, 120.0);
    offscreen::draw(ui.window(), 300.0, 120.0, 1.0).unwrap();
    pointer_to(&ui, 60.0, 36.0);
    for _ in 0..50 {
        step(FRAME);
        offscreen::draw(ui.window(), 300.0, 120.0, 1.0).unwrap();
    }
    assert_eq!(ui.get_global_property("Tips", "says").unwrap(), Value::String("Reset".into()));
    assert_eq!(ui.get_global_property("Tips", "detail").unwrap(), Value::String("Puts the value back.".into()));
    assert_eq!(ui.get_global_property("Tips", "hint").unwrap(), Value::String("Double-click to reset".into()));
}

#[test]
fn a_stepped_slider_is_a_magnet_while_dragged_and_springs_into_its_slot_when_let_go() {
    let _still = offscreen::freeze_clock();
    let ui = make(STEPPED, 340.0, 44.0);
    offscreen::draw(ui.window(), 340.0, 44.0, 1.0).unwrap();
    num(&ui, "place");
    let stride = step_x(2.0) - step_x(1.0);
    // A press on the handle holds it, then the pointer goes a quarter of a step: the handle is held back near its step
    press(&ui, step_x(1.0), 22.0);
    pointer_to(&ui, step_x(1.0) + stride * 0.25, 22.0);
    let quarter = num(&ui, "place") * 4.0;
    assert!(quarter > 0.04 && quarter < 0.2, "held back near its step, not 1 to 1: {quarter}");
    assert_eq!(num(&ui, "shown"), 1.0);
    // Just short of the midpoint: the value hasn't changed and the handle is nearly at the pointer
    pointer_to(&ui, step_x(1.0) + stride * 0.47, 22.0);
    assert_eq!(num(&ui, "shown"), 1.0, "the value waits for the midpoint");
    assert!(num(&ui, "place") * 4.0 > 0.4, "nearly 1 to 1 by the midpoint: {}", num(&ui, "place") * 4.0);
    // Past it: the value changes and the handle has not jumped (it is the pointer's place at the midpoint from either side)
    let before = num(&ui, "place");
    pointer_to(&ui, step_x(1.0) + stride * 0.53, 22.0);
    assert_eq!(num(&ui, "shown"), 2.0, "the value changes at the midpoint");
    assert!((num(&ui, "place") - before).abs() * 4.0 < 0.2, "no jump at the midpoint: {before} to {}", num(&ui, "place"));
    // Let go: it springs into the slot, over frames and never back
    pointer_to(&ui, step_x(1.0) + stride * 0.6, 22.0);
    release(&ui, step_x(1.0) + stride * 0.6, 22.0);
    let mut t = vec![num(&ui, "place")];
    for _ in 0..24 {
        step(FRAME);
        t.push(num(&ui, "place"));
    }
    assert!(t.windows(2).all(|w| w[1] >= w[0] - 0.0001), "one slide: {t:?}");
    assert!((t.last().unwrap() - 0.25).abs() < 0.002, "into the slot of step 2: {t:?}");
    assert!(t.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max) * 320.0 < 6.0, "calm: {t:?}");
}

const SLIDER_SMALL: &str = r#"
import { Slider, Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 340px;
    height: 44px;
    background: Theme.card;
    in-out property <float> v: 20;
    out property <float> place: sl.handle-place;
    sl := Slider { x: 10px; y: 6px; width: 320px; label: "Fine"; minimum: 0; maximum: 100; step: 1; value: root.v; hue: Theme.accent; moved(x) => { root.v = x; } }
}
"#;

#[test]
fn a_slider_with_small_steps_still_sticks_to_the_pointer() {
    let _still = offscreen::freeze_clock();
    let ui = make(SLIDER_SMALL, 340.0, 44.0);
    offscreen::draw(ui.window(), 340.0, 44.0, 1.0).unwrap();
    press(&ui, 10.0 + 7.0 + 0.2 * 242.0, 22.0);
    pointer_to(&ui, 10.0 + 7.0 + 0.9 * 242.0, 22.0);
    assert!((num(&ui, "place") - 0.9).abs() < 0.02, "a fine slider has the handle under the pointer at once: {}", num(&ui, "place"));
    release(&ui, 10.0 + 7.0 + 0.9 * 242.0, 22.0);
}
