//! The time a look goes by where it shares a thread with other work: it stands while nothing moves, and a frame that comes late doesn't make it jump.

/// Seconds it has gone, only counted while something moved.
#[derive(Clone, Debug, Default)]
pub struct Clock {
    now: f64,
    /// The real time of the last frame, None while it stands.
    last: Option<f64>,
    /// How far that frame moved it.
    step: f64,
}

/// The furthest one late frame moves it, two frames at 60 a second. Where every frame is late each may move it twice as far as the one before.
const STEP: f64 = 0.034;

/// Longer than this between two frames and nobody was looking (a hidden window).
const AWAY: f64 = 1.0;

impl Clock {
    pub fn now(&self) -> f64 {
        self.now
    }

    /// A frame at this real time, in seconds. The first one after a rest is the moment it stopped at.
    pub fn frame(&mut self, real: f64) {
        let gap = self.last.replace(real).map_or(0.0, |last| (real - last).max(0.0));
        let away = gap > AWAY && self.step > 0.0;
        self.step = if away { gap } else { gap.min((2.0 * self.step).max(STEP)) };
        self.now += self.step;
    }

    /// Nothing moves until the next frame.
    pub fn rest(&mut self) {
        (self.last, self.step) = (None, 0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(frames: &[f64]) -> f64 {
        let mut clock = Clock::default();
        clock.frame(100.0);
        frames.iter().fold(100.0, |real, gap| {
            clock.frame(real + gap);
            real + gap
        });
        clock.now()
    }

    #[test]
    fn it_stands_while_nothing_moves() {
        let mut clock = Clock::default();
        clock.frame(500.0);
        assert_eq!(clock.now(), 0.0);
        clock.frame(500.016);
        clock.rest();
        // The first one can still have the time of long ago
        for real in [500.016, 9000.0, 9000.016] {
            clock.frame(real);
        }
        assert!((0.032..0.067).contains(&clock.now()), "{}", clock.now());
    }

    #[test]
    fn a_late_frame_doesnt_jump_and_slow_ones_still_keep_the_time() {
        assert!(after(&[0.016, 0.4, 0.016]) < 0.07);
        assert!((after(&[0.1; 20]) - 2.0).abs() < 0.11);
        assert!(after(&[0.016, 60.0]) > 60.0, "a hidden window plays nothing late");
    }
}
