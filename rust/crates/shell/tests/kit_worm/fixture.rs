use crate::motion_film::{make, num, step, FRAME};
use slint::ComponentHandle;
use telescope_shell::offscreen;

pub(super) const ROW: &str = r#"
import { Segmented, Theme } from "@ui-kit/ui-kit.slint";
export component T inherits Window {
    width: 300px;
    height: 40px;
    background: Theme.card;
    in-out property <int> cur: 0;
    in property <length> w: 280px;
    out property <length> l: seg.worm-left;
    out property <length> r: seg.worm-right;
    out property <int> shown: seg.shown;
    seg := Segmented {
        x: 10px; y: 10px; width: root.w;
        label: "Pick";
        items: ["One", "Two", "Three", "Four"];
        disabled: [false, false, false, false];
        current: root.cur;
        hue: Theme.accent;
    }
}
"#;

pub(super) fn row() -> slint_interpreter::ComponentInstance {
    let ui = make(ROW, 300.0, 40.0);
    // Settles into place at the start
    step(FRAME);
    step(FRAME);
    offscreen::draw(ui.window(), 300.0, 40.0, 1.0).unwrap();
    ui
}

pub(super) fn edges(ui: &slint_interpreter::ComponentInstance) -> (f32, f32) {
    (num(ui, "l"), num(ui, "r"))
}
