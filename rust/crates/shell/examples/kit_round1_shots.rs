//! Draw the Round 1 controls with `MOTION_SHOTS=dir cargo run --locked -p telescope-shell --example kit_round1_shots`.

#[path = "../tests/motion_film/mod.rs"]
mod motion_film;
#[path = "../tests/kit_round1/fixture.rs"]
mod fixture;

use fixture::*;
use motion_film::*;
use slint::ComponentHandle;
use slint_interpreter::Value;
use telescope_shell::offscreen;

const BUBBLES: &str = r#"
import { BubbleFrame, Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 360px;
    height: 330px;
    background: Theme.card;
    // Mid-window, a quarter in, hard against the left edge, hard against the right edge; the last opens below
    BubbleFrame { ax: 170px; ay: 130px; aw: 14px; ah: 24px; window-w: 360px; window-h: 330px; content-width: 100px; hue: Theme.accent;
        Rectangle { height: 30px; } }
    BubbleFrame { ax: 14px; ay: 200px; aw: 14px; ah: 24px; window-w: 360px; window-h: 330px; content-width: 100px; hue: Theme.accent;
        Rectangle { height: 30px; } }
    BubbleFrame { ax: 335px; ay: 270px; aw: 14px; ah: 24px; window-w: 360px; window-h: 330px; content-width: 100px; hue: Theme.accent;
        Rectangle { height: 30px; } }
    BubbleFrame { ax: 70px; ay: 10px; aw: 14px; ah: 24px; window-w: 360px; window-h: 330px; content-width: 100px; hue: Theme.accent;
        Rectangle { height: 30px; } }
}
"#;

fn shots_of_the_bubble_outline() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = make(BUBBLES, 360.0, 330.0);
        ui.set_global_property("Theme", "look", Value::Number(f64::from(u8::from(classic)))).unwrap();
        let pic = offscreen::draw(ui.window(), 360.0, 330.0, 3.0).unwrap();
        save(&dir, if classic { "bubble-outline-classic.png" } else { "bubble-outline-new.png" }, &pic);
    }
}

fn themed(doc: &str, w: f32, h: f32, classic: bool) -> slint_interpreter::ComponentInstance {
    let ui = make(doc, w, h);
    ui.set_global_property("Theme", "look", Value::Number(f64::from(u8::from(classic)))).unwrap();
    ui
}

fn name(base: &str, classic: bool) -> String {
    format!("{base}-{}.png", if classic { "classic" } else { "new" })
}

fn shots_of_the_switch_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(SWITCH, 120.0, 36.0, classic);
        let mut frames = vec![offscreen::draw(ui.window(), 120.0, 36.0, 4.0).unwrap()];
        press(&ui, 50.0, 18.0);
        release(&ui, 50.0, 18.0);
        frames.extend(film(&ui, (120.0, 36.0), 4.0, 15, |_| {}));
        save(&dir, &name("switch-flick", classic), &strip(&frames, (30.0, 0.0, 60.0, 36.0), 4.0, 8));
    }
}

fn shots_of_a_toggle_tile_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(TILES, 200.0, 56.0, classic);
        let mut frames = vec![offscreen::draw(ui.window(), 200.0, 56.0, 3.0).unwrap()];
        press(&ui, 100.0, 28.0);
        release(&ui, 100.0, 28.0);
        frames.extend(film(&ui, (200.0, 56.0), 3.0, 11, |_| {}));
        step(500);
        press(&ui, 100.0, 28.0);
        release(&ui, 100.0, 28.0);
        frames.extend(film(&ui, (200.0, 56.0), 3.0, 11, |_| {}));
        save(&dir, &name("toggle-tile-fade", classic), &strip(&frames, (0.0, 0.0, 200.0, 56.0), 3.0, 4));
    }
}

fn shots_of_a_button_press_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(BUTTON, 220.0, 44.0, classic);
        let mut frames = vec![offscreen::draw(ui.window(), 220.0, 44.0, 3.0).unwrap()];
        press(&ui, 70.0, 22.0);
        frames.extend(film(&ui, (220.0, 44.0), 3.0, 3, |_| {}));
        release(&ui, 70.0, 22.0);
        frames.extend(film(&ui, (220.0, 44.0), 3.0, 12, |_| {}));
        save(&dir, &name("button-press", classic), &strip(&frames, (0.0, 0.0, 220.0, 44.0), 3.0, 4));
    }
}

fn shots_of_a_dropdown_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(LIST, 260.0, 200.0, classic);
        let mut frames = vec![offscreen::draw(ui.window(), 260.0, 200.0, 2.0).unwrap()];
        press(&ui, 100.0, 26.0);
        release(&ui, 100.0, 26.0);
        frames.extend(film(&ui, (260.0, 200.0), 2.0, 9, |_| {}));
        let row_y = 10.0 + 32.0 + 4.0 + 4.0 + 26.0 * 2.5;
        press(&ui, 100.0, row_y);
        release(&ui, 100.0, row_y);
        frames.extend(film(&ui, (260.0, 200.0), 2.0, 8, |_| {}));
        save(&dir, &name("dropdown-open-close", classic), &strip(&frames, (0.0, 0.0, 260.0, 200.0), 2.0, 6));
    }
}

fn shots_of_the_picture_tiles_and_the_corner_picker_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(PICTURES, 300.0, 150.0, classic);
        let mut frames = vec![offscreen::draw(ui.window(), 300.0, 150.0, 2.0).unwrap()];
        step(FRAME);
        offscreen::draw(ui.window(), 300.0, 150.0, 1.0).unwrap();
        set(&ui, "cur", Value::Number(3.0));
        set(&ui, "anchor", Value::Number(3.0));
        offscreen::draw(ui.window(), 300.0, 150.0, 1.0).unwrap();
        frames.extend(film(&ui, (300.0, 150.0), 2.0, 19, |_| {}));
        save(&dir, &name("worm-tiles-and-corners", classic), &strip(&frames, (0.0, 0.0, 300.0, 150.0), 2.0, 4));
    }
}

fn shots_of_a_held_bubble_at_both_ends_and_the_middle_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let mut pictures = Vec::new();
        for v in [3.0, 30.0, 60.0, 97.0] {
            let ui = themed(EDGE, 420.0, 200.0, classic);
            set(&ui, "v", Value::Number(v));
            offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
            step(500);
            offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
            let x = 110.0 + 7.0 + v as f32 / 100.0 * 222.0;
            press(&ui, x, 116.0);
            offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
            for _ in 0..12 {
                step(FRAME);
                offscreen::draw(ui.window(), 420.0, 200.0, 1.0).unwrap();
            }
            pictures.push(offscreen::draw(ui.window(), 420.0, 200.0, 2.0).unwrap());
        }
        save(&dir, &name("held-bubble-places", classic), &strip(&pictures, (0.0, 20.0, 420.0, 130.0), 2.0, 2));
    }
}

const WHEEL: &str = r#"
import { ColourWheel, Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 120px;
    height: 120px;
    background: Theme.card;
    ColourWheel { x: 0px; y: 0px; width: 120px; height: 120px; label: "Lift"; hue: Theme.accent; puck-colour: #808080; }
}
"#;

fn shots_of_the_wheels_puck_at_the_middle_at_three_scales_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let mut pictures = Vec::new();
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let ui = themed(WHEEL, 120.0, 120.0, classic);
            let p = offscreen::draw(ui.window(), 120.0, 120.0, scale).unwrap();
            // The middle 44 logical px, scaled up by nearest to 8 px a logical px
            let (c, half) = ((60.0 * scale) as usize, (22.0 * scale) as usize);
            let (w, h) = (2 * half, 2 * half);
            let mut rgba = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    let i = ((c - half + y) * p.width as usize + c - half + x) * 4;
                    rgba.extend_from_slice(&p.rgba[i..i + 4]);
                }
            }
            let crop = offscreen::Picture { width: w as u32, height: h as u32, rgba };
            // nearest-neighbour up to about 300 px
            let k = (300 / w).max(1);
            let mut big = Vec::new();
            for y in 0..h * k {
                for x in 0..w * k {
                    let i = ((y / k) * w + x / k) * 4;
                    big.extend_from_slice(&crop.rgba[i..i + 4]);
                }
            }
            pictures.push(offscreen::Picture { width: (w * k) as u32, height: (h * k) as u32, rgba: big });
        }
        // Pad to a common size then lay out in a row
        let (cw, ch) = (pictures.iter().map(|p| p.width).max().unwrap() as usize, pictures.iter().map(|p| p.height).max().unwrap() as usize);
        let padded: Vec<offscreen::Picture> = pictures
            .iter()
            .map(|p| {
                let mut rgba = vec![96u8; cw * ch * 4];
                for y in 0..p.height as usize {
                    for x in 0..p.width as usize {
                        let (from, to) = ((y * p.width as usize + x) * 4, (y * cw + x) * 4);
                        rgba[to..to + 4].copy_from_slice(&p.rgba[from..from + 4]);
                    }
                }
                offscreen::Picture { width: cw as u32, height: ch as u32, rgba }
            })
            .collect();
        save(&dir, &name("wheel-puck-centre", classic), &strip(&padded, (0.0, 0.0, cw as f32, ch as f32), 1.0, 4));
    }
}

const TIPS: &str = r#"
import { TipBody, Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 300px;
    height: 150px;
    background: Theme.card;
    TipBody { x: 20px; y: 10px; says: "Speed"; detail: "How quickly the framing follows you."; hint: "Double-click to reset"; keys: ["Ctrl", "E"]; }
    TipBody { x: 20px; y: 100px; says: "Noise reduction"; detail: "Smooths out grain in the picture."; }
}
"#;

fn shots_of_the_tooltips_third_part_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(TIPS, 300.0, 150.0, classic);
        let p = offscreen::draw(ui.window(), 300.0, 150.0, 3.0).unwrap();
        save(&dir, &name("tooltip-hint", classic), &p);
    }
}

fn shots_of_a_shut_card() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(SHUT, 420.0, 120.0, classic);
        ui.set_global_callback("Folds", "is-folded", |_| Value::Bool(true)).unwrap();
        ui.set_global_property("Folds", "version", Value::Number(1.0)).unwrap();
        offscreen::draw(ui.window(), 420.0, 120.0, 3.0).unwrap();
        step(500);
        let p = offscreen::draw(ui.window(), 420.0, 120.0, 3.0).unwrap();
        save(&dir, &name(&std::env::var("SHUT_NAME").unwrap_or_else(|_| "card-shut-after".into()).replace(".png", ""), classic), &strip(&[p], (0.0, 0.0, 420.0, 90.0), 3.0, 1));
    }
}

const FOLDING: &str = r#"
import { Card, Slider, Folds, Icons, Theme, Motion } from "@ui-kit/ui-kit.slint";
export { Folds, Theme, Motion }
export component T inherits Window {
    width: 420px;
    height: 220px;
    background: Theme.ground;
    VerticalLayout {
        alignment: start;
        x: 10px;
        y: 10px;
        width: 400px;
        card := Card {
            title: "Things";
            icon: Icons.sun;
            fold-key: "p/Things";
            Slider { label: "One"; minimum: 0; maximum: 100; value: 30; hue: Theme.accent; }
            Slider { label: "Two"; minimum: 0; maximum: 100; value: 70; hue: Theme.accent; }
            Slider { label: "Three"; minimum: 0; maximum: 100; value: 50; hue: Theme.accent; }
        }
    }
}
"#;

fn shots_of_sliders_folding_away_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(FOLDING, 420.0, 220.0, classic);
        let folded = std::rc::Rc::new(std::cell::Cell::new(false));
        let version = std::rc::Rc::new(std::cell::Cell::new(1.0));
        let f = folded.clone();
        ui.set_global_callback("Folds", "is-folded", move |_| Value::Bool(f.get())).unwrap();
        ui.set_global_property("Folds", "version", Value::Number(1.0)).unwrap();
        let mut frames = vec![offscreen::draw(ui.window(), 420.0, 220.0, 3.0).unwrap()];
        // Fold it as a click would: the same toggle the title makes
        ui.set_global_property("Motion", "by-pointer", Value::Bool(true)).unwrap();
        folded.set(true);
        version.set(2.0);
        ui.set_global_property("Folds", "version", Value::Number(2.0)).unwrap();
        frames.extend(film(&ui, (420.0, 220.0), 3.0, 11, |_| {}));
        save(&dir, &name("sliders-folding", classic), &strip(&frames, (0.0, 0.0, 210.0, 160.0), 3.0, 4));
    }
}

fn shots_of_a_stepped_slider_dragged_across_its_steps_in_both_looks() {
    let Some(dir) = shots() else { return };
    let _still = offscreen::freeze_clock();
    for classic in [false, true] {
        let ui = themed(STEPPED, 340.0, 44.0, classic);
        let mut frames = vec![offscreen::draw(ui.window(), 340.0, 44.0, 2.0).unwrap()];
        press(&ui, step_x(1.0), 22.0);
        // The pointer crosses one step every 5 frames, then goes back to the start in one move
        for target in [2.0, 3.0, 4.0, 5.0] {
            pointer_to(&ui, step_x(target), 22.0);
            frames.extend(film(&ui, (340.0, 44.0), 2.0, 5, |_| {}));
        }
        pointer_to(&ui, step_x(1.0), 22.0);
        frames.extend(film(&ui, (340.0, 44.0), 2.0, 12, |_| {}));
        release(&ui, step_x(1.0), 22.0);
        save(&dir, &name("stepped-slider-drag", classic), &strip(&frames, (0.0, 0.0, 340.0, 44.0), 2.0, 3));
    }
}

fn main() {
    shots_of_the_bubble_outline();
    shots_of_the_switch_in_both_looks();
    shots_of_a_toggle_tile_in_both_looks();
    shots_of_a_button_press_in_both_looks();
    shots_of_a_dropdown_in_both_looks();
    shots_of_the_picture_tiles_and_the_corner_picker_in_both_looks();
    shots_of_a_held_bubble_at_both_ends_and_the_middle_in_both_looks();
    shots_of_the_wheels_puck_at_the_middle_at_three_scales_in_both_looks();
    shots_of_the_tooltips_third_part_in_both_looks();
    shots_of_a_shut_card();
    shots_of_sliders_folding_away_in_both_looks();
    shots_of_a_stepped_slider_dragged_across_its_steps_in_both_looks();
}
