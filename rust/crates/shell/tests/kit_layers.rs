// What floats over the window: the shadow of a menu and a dialog, the dimming behind a dialog, and the red of a menu row that deletes.
use crate::motion_film;

use motion_film::*;
use slint::platform::software_renderer::PremultipliedRgbaColor;
use slint::platform::{PointerEventButton, WindowEvent};
use slint::ComponentHandle;
use slint_interpreter::{ComponentInstance, Value};
use telescope_shell::offscreen::{self, Picture};

const MENU: &str = r#"
import { Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 300px;
    height: 240px;
    background: Theme.card;
    out property <color> red: Theme.err-menu;
    out property <color> red-lit: Theme.err-menu-lit;
    ContextMenuArea {
        Menu {
            MenuItem { title: "Rename"; }
            MenuItem { title: "Remove"; }
        }
    }
}
"#;

const DIALOG: &str = r#"
import { Theme, DialogFrame } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 400px;
    height: 300px;
    background: Theme.card;
    public function go() { pop.show(); }
    pop := PopupWindow {
        x: 0px;
        y: 0px;
        width: 400px;
        height: 300px;
        close-policy: no-auto-close;
        DialogFrame { x: 100px; y: 100px; width: 200px; height: 80px; title: "Rename"; dismissable: true; left => { pop.close(); } }
    }
}
"#;

fn right_click(ui: &ComponentInstance, x: f32, y: f32) {
    ui.window().dispatch_event(WindowEvent::PointerMoved { position: at(x, y) });
    ui.window().dispatch_event(WindowEvent::PointerPressed { position: at(x, y), button: PointerEventButton::Right });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position: at(x, y), button: PointerEventButton::Right });
}

fn look(ui: &ComponentInstance, look: usize) {
    ui.set_global_property("Theme", "look", Value::Number(look as f64)).unwrap();
}

fn pixel(p: &Picture, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * p.width + x) * 4) as usize;
    [p.rgba[i], p.rgba[i + 1], p.rgba[i + 2]]
}

fn light(c: [u8; 3]) -> i32 {
    c.iter().map(|v| i32::from(*v)).sum()
}

#[test]
fn a_menu_that_closes_at_once_leaves_nothing_of_its_shadow() {
    let _still = offscreen::freeze_clock();
    let ui = make(MENU, 300.0, 240.0);
    let mut kept: Vec<PremultipliedRgbaColor> = Vec::new();
    let before = offscreen::repaint_over(ui.window(), &mut kept).unwrap();
    right_click(&ui, 100.0, 100.0);
    for _ in 0..20 {
        step(FRAME);
        offscreen::repaint_over(ui.window(), &mut kept);
    }
    let open = offscreen::repaint_over(ui.window(), &mut kept).unwrap();
    assert!(light(pixel(&open, 95, 120)) < light(pixel(&before, 95, 120)), "the shadow is drawn beside the menu");
    // A press beside it is Slint's own close, with no fade
    press(&ui, 20.0, 20.0);
    release(&ui, 20.0, 20.0);
    step(FRAME);
    let after = offscreen::repaint_over(ui.window(), &mut kept).unwrap();
    let left = (0..before.rgba.len() / 4).filter(|i| before.rgba[i * 4..i * 4 + 3] != after.rgba[i * 4..i * 4 + 3]).count();
    assert_eq!(left, 0, "pixels of the menu are still there");
}

// Menus of one row and of two, either side of the size where the shadow is made of four quarters
const FLOATS: &str = r#"
import { Theme, MenuSurface } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 300px;
    height: 240px;
    background: #808080;
    in-out property <length> menu-w: 140px;
    in-out property <length> menu-h: 114px;
    in-out property <int> hits;
    TouchArea { clicked => { hits += 1; } }
    MenuSurface { x: 80px; y: 60px; width: menu-w; height: menu-h; }
}
"#;

#[test]
fn a_menus_shadow_is_soft_at_every_size_and_scale_and_lets_a_click_through() {
    for index in [0, 1, 3] {
        let _still = offscreen::freeze_clock();
        let ui = make(FLOATS, 300.0, 240.0);
        look(&ui, index);
        step(500);
        for (w, h) in [(140.0, 114.0), (140.0, 62.0), (140.0, 36.0), (50.0, 36.0)] {
            set(&ui, "menu-w", Value::Number(w));
            set(&ui, "menu-h", Value::Number(h));
            for scale in [1.0, 1.25, 1.5, 2.0, 3.0] {
                let p = offscreen::draw(ui.window(), 300.0, 240.0, scale).unwrap();
                let at = |x: f64, y: f64| light(pixel(&p, (x * f64::from(scale)) as u32, (y * f64::from(scale)) as u32)) / 3;
                let (x, y) = (80.0 + w / 2.0, 60.0 + h / 2.0);
                let under = at(x, 62.0 + h);
                assert!(under < 115 && under < at(x, 57.0) && at(x, 57.0) < 128, "darker under it than above it: {under} and {} at {w}x{h}, scale {scale}, look {index}", at(x, 57.0));
                assert!((at(20.0, y) - 128).abs() < 2 && (at(x, 60.0 + h + 60.0) - 128).abs() < 2, "gone further out");
                // No step from one pixel to the next that an eye would see as an edge, on lines down beside it and across under it
                let down = (1..p.height).map(|py| (light(pixel(&p, (70.0 * scale) as u32, py)) - light(pixel(&p, (70.0 * scale) as u32, py - 1))).abs() / 3).max().unwrap();
                let low = ((h as f32 + 70.0) * scale) as u32;
                let across = (1..p.width).map(|px| (light(pixel(&p, px, low)) - light(pixel(&p, px - 1, low))).abs() / 3).max().unwrap();
                assert!(down <= 7 && across <= 7, "steps of {down} down and {across} across at {w}x{h}, scale {scale}, look {index}");
            }
        }
        offscreen::draw(ui.window(), 300.0, 240.0, 1.0);
        press(&ui, 90.0, 102.0);
        release(&ui, 90.0, 102.0);
        assert_eq!(num(&ui, "hits"), 1.0, "a click on the shadow is a click on what is under it");
    }
}

#[test]
fn a_row_that_removes_is_red_at_rest_and_under_the_pointer_in_every_look() {
    for index in 0..4 {
        let _still = offscreen::freeze_clock();
        let ui = make(MENU, 300.0, 240.0);
        look(&ui, index);
        let colour = |name: &str| match ui.get_property(name).unwrap() {
            Value::Brush(b) => b.color(),
            v => panic!("{v:?}"),
        };
        let (red, lit) = (colour("red"), colour("red-lit"));
        right_click(&ui, 40.0, 40.0);
        step(500);
        // How many pixels of the letters have the red in full, in the rows' half of the window
        let reds = |red: slint::Color| {
            let p = offscreen::draw(ui.window(), 300.0, 240.0, 3.0).unwrap();
            let mut rows: Vec<u32> = Vec::new();
            for y in 0..p.height {
                for x in 0..p.width {
                    if pixel(&p, x, y) == [red.red(), red.green(), red.blue()] {
                        rows.push(y);
                    }
                }
            }
            rows
        };
        let rest = reds(red);
        assert!(rest.len() > 100, "Remove is red in look {index}: {} pixels", rest.len());
        // Remove is the second row, 26px high under the first
        assert!(rest.iter().all(|y| *y > (40 + 5 + 26) * 3), "and Rename isn't, in look {index}");
        pointer_to(&ui, 60.0, 84.0);
        step(500);
        assert!(reds(lit).len() > 100, "still red under the pointer in look {index}");
    }
}

#[test]
fn a_dialog_dims_the_window_behind_it_until_it_is_gone() {
    // OLED's window is black already
    for index in [0, 1, 3] {
        let _still = offscreen::freeze_clock();
        let ui = make(DIALOG, 400.0, 300.0);
        look(&ui, index);
        let shot = |ui: &ComponentInstance| offscreen::draw(ui.window(), 400.0, 300.0, 1.0).unwrap();
        let before = shot(&ui);
        ui.invoke("go", &[]).unwrap();
        step(500);
        let open = shot(&ui);
        let (plain, dimmed, under, face) = (light(pixel(&before, 5, 5)), light(pixel(&open, 5, 5)), light(pixel(&open, 200, 184)), light(pixel(&open, 200, 170)));
        assert!(dimmed * 10 < plain * 7, "the window dims in look {index}: {dimmed} of {plain}");
        assert!(under < dimmed, "and is darker right under the dialog in look {index}: {under} against {dimmed}");
        assert_eq!(face, plain, "the dialog has the card's own tone in look {index}");
        press(&ui, 5.0, 5.0);
        release(&ui, 5.0, 5.0);
        step(500);
        assert!(shot(&ui).rgba == before.rgba, "the window is as it was in look {index}");
    }
}

#[test]
fn a_dialogs_pop_up_has_the_dialogs_name_for_a_screen_reader() {
    let _still = offscreen::freeze_clock();
    let ui = make(DIALOG, 400.0, 300.0);
    ui.invoke("go", &[]).unwrap();
    step(FRAME);
    let troubles = telescope_shell::walk::walk(&ui).troubles;
    assert!(troubles.iter().all(|t| !t.contains("has no name")), "{troubles:?}");
}
