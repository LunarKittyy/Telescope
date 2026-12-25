//! Simple: one line of text and a bar that fills with every step and creeps on between them.

use super::*;

pub const LOOK: Look = Look { id: "simple", name: n_("Simple"), opens: 0.3, bare: true, draw, carry: None };

/// Its line of text, translated where it is drawn.
pub const WORDS: &str = n_("Setting camera up");

/// How long a start waits before it says anything, and until all of it is there: one that is quicker only fades to its picture.
const SAYS: (f32, f32) = (0.35, 0.75);

fn draw(m: &Moment) -> Scene {
    let (waited, until) = m.wait().unwrap_or((0.0, m.now));
    let says = if m.still { 1.0 } else { ease(part(waited as f32, SAYS.0, SAYS.1)) };
    let failed = m.now > until && m.marks.iter().rev().find(|k| k.0 <= m.now).is_some_and(|k| k.1 == 0);
    // The three steps and the picture itself are a quarter each. A start that comes to nothing fades away with its bar as it was
    let then = Moment { now: if failed { until } else { m.now }, ..m.clone() };
    let done = then.speed([0.0, 0.25, 0.5, 0.75, 1.0], 0.75, 7.0);
    let open = m.open(LOOK.opens);
    let words = m.follow([0.0, 1.0, 1.0, 1.0, 1.0], 9.0) * says * (1.0 - part(open, 0.0, 0.6));
    let (u, (x, y)) = (m.unit(), m.middle());
    let (long, thick) = ((u * 0.42).min(m.size.0 * 0.7), (u * 0.008).max(3.0));
    let bar = |to: f32| Path::default().from(x - long / 2.0, y + u * 0.032).to(x - long / 2.0 + long * to, y + u * 0.032).clone();
    let shapes = vec![
        Shape::filled(Path::around(m.size, (x, y), 0.0), m.colours.ground.alpha(1.0 - ease(open))),
        Shape::drawn(bar(1.0), m.colours.ink.alpha(0.13 * words), thick),
        Shape::drawn(bar(done), m.colours.accent.alpha(words * (0.88 + 0.12 * m.swing())), thick),
    ];
    Scene { shapes, text: Some(((x, y - u * 0.032), (u * 0.042).max(11.0), m.colours.ink.alpha(words))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much of the bar is filled and how much of it and its words shows.
    fn bar(marks: &[(f64, usize)], now: f64) -> (f32, f32) {
        let m = Moment { size: (1920.0, 1080.0), now, marks, still: false, colours: Colours::default(), through: true };
        let scene = draw(&m);
        let wide = |s: &Shape| s.path.skia().map_or(0.0, |p| p.bounds().width());
        (wide(&scene.shapes[2]) / wide(&scene.shapes[1]), scene.text.unwrap().2.1)
    }

    #[test]
    fn a_quick_start_says_nothing_and_neither_does_a_stream_that_ends() {
        let marks = [(1.0, 1), (1.1, 2), (1.2, 3), (1.3, LIVE), (9.0, 0)];
        assert!((0..400).all(|i| bar(&marks, i as f64 / 30.0).1 == 0.0));
    }

    #[test]
    fn the_bar_of_a_slow_start_never_stands_still_runs_full_or_goes_back() {
        let marks = [(0.0, 1), (6.0, 2), (12.0, 3), (40.0, LIVE)];
        let filled: Vec<f32> = (1..=80).map(|i| bar(&marks, i as f64 / 2.0 - 0.01).0).collect();
        assert!(filled.windows(2).all(|w| w[1] > w[0]) && filled[79] < 0.95, "{filled:?}");
        // One that fails takes the bar away as it was
        let failed = [(0.0, 1), (6.0, 2), (12.0, 0)];
        assert_eq!(bar(&failed, 12.0).0, bar(&failed, 12.3).0);
        assert!(bar(&failed, 12.0).1 > 0.9 && bar(&failed, 13.0).1 < 0.01);
    }
}
