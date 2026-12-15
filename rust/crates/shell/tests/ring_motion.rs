mod motion_film;

use motion_film::*;
use slint::{ComponentHandle, Model};
use slint_interpreter::{ComponentInstance, Value};
use telescope_shell::offscreen;

#[path = "ring_motion/fixture.rs"]
mod fixture;
use fixture::*;

fn list(ui: &ComponentInstance, name: &str) -> Vec<f32> {
    match ui.get_property(name).unwrap() {
        Value::Model(m) => (0..m.row_count()).map(|i| match m.row_data(i).unwrap() { Value::Number(n) => n as f32, v => panic!("{v:?}") }).collect(),
        v => panic!("{v:?}"),
    }
}

/// How far the outline is from the picked tile's own edges, per frame, while the lenses arrive.
fn off_the_tile(ui: &ComponentInstance, pick: usize, frames: usize, mut each: impl FnMut()) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    for _ in 0..frames {
        offscreen::draw(ui.window(), 400.0, 80.0, 1.0).unwrap();
        let (x, w) = (list(ui, "xs")[pick], list(ui, "ws")[pick]);
        out.push((num(ui, "left") - x, num(ui, "right") - (x + w)));
        each();
        step(FRAME);
    }
    out
}

#[test]
fn the_outline_goes_with_its_tile_when_placeholders_become_lenses() {
    let _still = offscreen::freeze_clock();
    let ui = make(LENSES, 400.0, 80.0);
    step(1000);
    offscreen::draw(ui.window(), 400.0, 80.0, 1.0).unwrap();
    // The phone says its lenses and which is picked in the same breath
    set(&ui, "lenses", tiles(4));
    set(&ui, "picked", Value::Number(1.0));
    let off = off_the_tile(&ui, 1, 40, || {});
    // The outline is only drawn once its tile is more than half there; from then on it is the tile's
    let worst = off.iter().skip(1).map(|(l, r)| l.abs().max(r.abs())).fold(0.0, f32::max);
    assert!(worst < 1.5, "the outline never leaves its tile by more than a pixel or so: {off:?}");
}

#[test]
fn the_outline_goes_with_its_tile_when_a_lens_comes_or_goes_and_with_a_pick() {
    let _still = offscreen::freeze_clock();
    let ui = make(LENSES, 400.0, 80.0);
    set(&ui, "lenses", tiles(3));
    set(&ui, "picked", Value::Number(1.0));
    step(1500);
    offscreen::draw(ui.window(), 400.0, 80.0, 1.0).unwrap();
    set(&ui, "lenses", tiles(5));
    let off = off_the_tile(&ui, 1, 40, || {});
    let worst = off.iter().map(|(l, r)| l.abs().max(r.abs())).fold(0.0, f32::max);
    assert!(worst < 1.5, "the others make room and the outline goes with its tile: {off:?}");
    // A real pick between two lenses still glides (a spring over the tiles), and lands exactly
    set(&ui, "picked", Value::Number(3.0));
    step(900);
    offscreen::draw(ui.window(), 400.0, 80.0, 1.0).unwrap();
    let (x, w) = (list(&ui, "xs")[3], list(&ui, "ws")[3]);
    assert!((num(&ui, "left") - x).abs() < 0.5 && (num(&ui, "right") - (x + w)).abs() < 0.5);
}
