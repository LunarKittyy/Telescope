//! Simple: one line of text and a bar that fills with every step.

use super::*;
use crate::i18n::n_;

pub const LOOK: Look = Look { id: "simple", name: n_("Simple"), opens: 0.55, draw, carry: None };

/// Its line of text, translated where it is drawn.
pub const WORDS: &str = n_("Setting camera up");

fn draw(m: &Moment) -> Scene {
    let shown = m.follow([0.0, 1.0, 1.0, 1.0, 1.0], 9.0);
    // The three steps and the picture itself are a quarter each
    let done = m.follow([0.0, 0.25, 0.5, 0.75, 1.0], 16.0);
    let cover = 1.0 - ease(part(m.open(LOOK.opens), 0.35, 1.0));
    let words = shown * (1.0 - part(m.open(LOOK.opens), 0.25, 0.55));
    let (u, (x, y)) = (m.unit(), m.middle());
    let (long, thick) = ((u * 0.46).min(m.size.0 * 0.7), (u * 0.0085).max(3.0));
    let bar = |to: f32| {
        let mut path = Path::default();
        if to > 0.004 {
            path.from(x - long / 2.0, y + u * 0.035).to(x - long / 2.0 + long * to, y + u * 0.035);
        }
        path
    };
    let shapes = vec![
        Shape::filled(Path::around(m.size, (x, y), 0.0), m.colours.ground.alpha(cover)),
        Shape::drawn(bar(1.0), m.colours.ink.alpha(0.13 * words), thick),
        Shape::drawn(bar(done), m.colours.accent.alpha(words * (0.88 + 0.12 * m.swing())), thick),
    ];
    Scene { shapes, text: Some(((x, y - u * 0.035), (u * 0.048).max(11.0), m.colours.ink.alpha(words))) }
}
