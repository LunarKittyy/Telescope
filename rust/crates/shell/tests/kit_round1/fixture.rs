pub(super) const SWITCH: &str = r#"
import { Switch, Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 120px;
    height: 36px;
    background: Theme.card;
    in-out property <bool> on;
    out property <float> place: sw.handle-place;
    sw := Switch { x: 40px; y: 6px; checked <=> root.on; label: "Flip"; hue: Theme.accent; }
}
"#;

pub(super) const TILES: &str = r#"
import { ToggleTile, Theme, Icons } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 200px;
    height: 56px;
    background: Theme.card;
    out property <float> lit: tile.lit;
    tile := ToggleTile { x: 10px; y: 8px; width: 180px; text: "Tone"; icon: Icons.sun; hue: Theme.accent; }
}
"#;

pub(super) const BUTTON: &str = r#"
import { Button, IconButton, Theme, Icons } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 220px;
    height: 44px;
    background: Theme.card;
    in-out property <int> clicks;
    out property <float> tone: b.pressed-tone;
    b := Button { x: 10px; y: 6px; width: 120px; text: "Reset"; clicked => { root.clicks += 1; } }
    IconButton { x: 150px; y: 6px; icon: Icons.sun; label: "Sun"; }
}
"#;

pub(super) const LIST: &str = r#"
import { ChoiceField, Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 260px;
    height: 200px;
    background: Theme.card;
    in-out property <int> picked;
    out property <bool> open: f.open;
    out property <float> shown: f.list-shown;
    f := ChoiceField { x: 10px; y: 10px; width: 220px; compact: true; items: ["Off", "Low", "Medium", "High"]; current: root.picked; picked(i) => { root.picked = i; } }
}
"#;

pub(super) const PICTURES: &str = r#"
import { PictureSegmented, AnchorFrame, Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 300px;
    height: 150px;
    background: Theme.card;
    in-out property <int> cur: 0;
    in-out property <int> anchor: 0;
    out property <length> l: pics.worm-left;
    out property <length> r: pics.worm-right;
    out property <length> al: frame.worm-left;
    out property <length> ar: frame.worm-right;
    out property <length> at: frame.worm-top;
    out property <length> ab: frame.worm-bottom;
    pics := PictureSegmented {
        x: 10px; y: 8px; width: 280px; label: "Shape"; items: ["A", "B", "C", "D"]; disabled: [false, false, false, false]; current: root.cur; hue: Theme.accent;
        Rectangle { }
    }
    frame := AnchorFrame {
        x: 10px; y: 64px; width: 280px; height: 80px; label: "Corner";
        items: ["Top left", "Top right", "Bottom left", "Bottom right"];
        across: [0.0, 1.0, 0.0, 1.0];
        down: [0.0, 0.0, 1.0, 1.0];
        moves: [-1, 1, -1, 2, 0, -1, -1, 3, -1, 3, 0, -1, 2, -1, 1, -1];
        current: root.anchor;
        hue: Theme.accent;
    }
}
"#;

pub(super) const EDGE: &str = r#"
import { Slider, PeekLayer, Peeks, Theme } from "@ui-kit/ui-kit.slint";
export { Peeks, Theme }
export component T inherits Window {
    width: 420px;
    height: 200px;
    background: Theme.ground;
    in-out property <float> v: 50;
    sl := Slider { x: 110px; y: 100px; width: 300px; label: "Level"; minimum: 0; maximum: 100; value: root.v; peek: "text"; peek-text: "Aa"; peek-values: [14]; moved(x) => { root.v = x; } }
    PeekLayer { }
}
"#;

pub(super) const SHUT: &str = r#"
import { Card, Folds, Icons, Theme } from "@ui-kit/ui-kit.slint";
export { Folds, Theme }
export component T inherits Window {
    width: 420px;
    height: 120px;
    background: Theme.ground;
    out property <length> card-h: card.height;
    VerticalLayout {
        alignment: start;
        x: 10px;
        y: 10px;
        width: 400px;
        card := Card {
            title: "Photos";
            icon: Icons.sun;
            fold-key: "p/Photos";
            Rectangle { height: 40px; }
        }
    }
}
"#;

pub(super) const STEPPED: &str = r#"
import { Slider, Theme } from "@ui-kit/ui-kit.slint";
export { Theme }
export component T inherits Window {
    width: 340px;
    height: 44px;
    background: Theme.card;
    in-out property <float> v: 1;
    out property <float> place: sl.handle-place;
    out property <float> shown: sl.shown;
    sl := Slider { x: 10px; y: 6px; width: 320px; label: "Steps"; minimum: 1; maximum: 5; step: 1; value: root.v; hue: Theme.accent; readout: "\{root.v}"; moved(x) => { root.v = x; } }
}
"#;

/// The window x of the handle's middle at step `n` (1 to 5): the track is 320 - 56 (readout) - 8 wide, the handle 14 across.
pub(super) fn step_x(n: f32) -> f32 {
    10.0 + 7.0 + (n - 1.0) / 4.0 * (320.0 - 56.0 - 8.0 - 14.0)
}
