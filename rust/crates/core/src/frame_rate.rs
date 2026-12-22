//! The rate a stream really runs at, for sources that can't ask the sender: what the stream says, else what its frames' times show.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

/// What a source guesses until it knows better.
pub const STARTING_GUESS: u32 = 30;
/// Frames in one measuring window.
const WINDOW: usize = 60;
/// Windows kept, whose middle one is the measure (a stall or a burst in one doesn't count).
const KEPT: usize = 5;
/// Windows it takes to trust a measure when the stream said nothing.
const NEEDED: usize = 2;
/// A rate this close (as a share) to a usual one is that one.
const SNAP: f64 = 0.05;
/// A measure this far (as a share) from what the stream said, three times running, wins over it.
const DISAGREE: f64 = 0.12;
const USUAL: [u32; 14] = [10, 12, 15, 20, 24, 25, 30, 48, 50, 60, 72, 90, 100, 120];
const LOWEST: f64 = 5.0;
const HIGHEST: f64 = 120.0;

/// Where a feed keeps its rate for the stream to read: whole frames a second, 0 until it is known.
pub type SharedRate = Arc<AtomicU32>;

/// A rate worked out from a stream, one frame at a time.
pub struct FrameRate {
    shared: SharedRate,
    stated: Option<u32>,
    times: Vec<u64>,
    windows: Vec<f64>,
    disagreed: usize,
}

impl Default for FrameRate {
    fn default() -> Self {
        Self::new(SharedRate::default())
    }
}

impl FrameRate {
    pub fn new(shared: SharedRate) -> Self {
        Self { shared, stated: None, times: Vec::with_capacity(WINDOW), windows: Vec::new(), disagreed: 0 }
    }

    /// Where the rate is kept as it changes.
    pub fn shared(&self) -> SharedRate {
        self.shared.clone()
    }

    /// The rate so far, None while nothing says.
    pub fn get(&self) -> Option<u32> {
        Some(self.shared.load(Ordering::Relaxed)).filter(|f| *f > 0)
    }

    /// What the stream itself says (SDP, the sequence parameters' timing, the sender's metadata). One that isn't believable is left out.
    pub fn stated(&mut self, fps: f64) {
        if let Some(fps) = usual(fps) {
            self.stated = Some(fps);
            self.disagreed = 0;
            self.shared.store(fps, Ordering::Relaxed);
        }
    }

    /// A frame arrived at this time, in nanoseconds on any steady clock.
    pub fn frame(&mut self, time_ns: u64) {
        if self.times.last().is_some_and(|last| time_ns <= *last) {
            return;
        }
        self.times.push(time_ns);
        if self.times.len() < WINDOW {
            return;
        }
        let span = (self.times[WINDOW - 1] - self.times[0]) as f64 / 1e9;
        // The last frame also starts the next window, so no gap goes unmeasured
        let last = self.times[WINDOW - 1];
        self.times.clear();
        self.times.push(last);
        if span > 0.0 {
            self.windows.push((WINDOW - 1) as f64 / span);
            if self.windows.len() > KEPT {
                self.windows.remove(0);
            }
        }
        self.judge();
    }

    fn judge(&mut self) {
        let mut sorted = self.windows.clone();
        sorted.sort_by(f64::total_cmp);
        let Some(measured) = usual(sorted[sorted.len() / 2]) else { return };
        match self.stated {
            None if self.windows.len() >= NEEDED => self.shared.store(measured, Ordering::Relaxed),
            Some(said) if (f64::from(measured) - f64::from(said)).abs() > f64::from(said) * DISAGREE => {
                self.disagreed += 1;
                if self.disagreed >= 3 {
                    self.stated = None;
                    self.shared.store(measured, Ordering::Relaxed);
                }
            }
            _ => self.disagreed = 0,
        }
    }
}

/// A rate as whole frames a second: a usual one it's close to, else rounded. None for one nobody streams at.
fn usual(fps: f64) -> Option<u32> {
    if !fps.is_finite() || !(LOWEST..=HIGHEST).contains(&fps) {
        return None;
    }
    let near = USUAL.iter().copied().filter(|u| (fps - f64::from(*u)).abs() <= f64::from(*u) * SNAP).min_by(|a, b| (fps - f64::from(*a)).abs().total_cmp(&(fps - f64::from(*b)).abs()));
    Some(near.unwrap_or(fps.round() as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames at a steady rate, each moved by up to `jitter` of a frame time either way (a repeating pattern, so tests don't need random numbers).
    fn feed(rate: &mut FrameRate, fps: f64, frames: usize, jitter: f64) {
        let step = 1e9 / fps;
        for n in 0..frames {
            let wobble = [0.0, 0.9, -0.7, 0.4, -1.0, 0.2][n % 6] * jitter * step;
            rate.frame((1_000_000_000.0 + n as f64 * step + wobble) as u64);
        }
    }

    fn measured(fps: f64, frames: usize, jitter: f64) -> Option<u32> {
        let mut rate = FrameRate::default();
        feed(&mut rate, fps, frames, jitter);
        rate.get()
    }

    #[test]
    fn nothing_is_known_before_enough_frames() {
        assert_eq!(measured(25.0, 60, 0.0), None);
    }

    #[test]
    fn a_25_fps_feed_reads_as_25() {
        assert_eq!(measured(25.0, 150, 0.0), Some(25));
    }

    #[test]
    fn a_60_fps_feed_reads_as_60() {
        assert_eq!(measured(60.0, 300, 0.0), Some(60));
    }

    #[test]
    fn a_jittery_feed_still_reads_as_its_rate() {
        assert_eq!(measured(25.0, 200, 0.3), Some(25));
        assert_eq!(measured(60.0, 400, 0.4), Some(60));
        assert_eq!(measured(30.0, 200, 0.45), Some(30));
    }

    #[test]
    fn broadcast_rates_snap_to_the_whole_ones() {
        assert_eq!(measured(29.97, 200, 0.0), Some(30));
        assert_eq!(measured(23.976, 200, 0.0), Some(24));
    }

    #[test]
    fn frames_that_come_in_bunches_do_not_double_the_rate() {
        let mut rate = FrameRate::default();
        // Two frames at a time, every 80 ms: still 25 a second
        for n in 0..200u64 {
            rate.frame(1_000_000_000 + (n / 2) * 80_000_000 + (n % 2) * 1_000_000);
        }
        assert_eq!(rate.get(), Some(25));
    }

    #[test]
    fn one_stall_does_not_move_the_rate() {
        let mut rate = FrameRate::default();
        feed(&mut rate, 25.0, 120, 0.0);
        // Two seconds of nothing, then the same feed again
        for n in 0..120u64 {
            rate.frame(1_000_000_000 + 120 * 40_000_000 + 2_000_000_000 + n * 40_000_000);
        }
        assert_eq!(rate.get(), Some(25));
    }

    #[test]
    fn a_change_of_rate_is_followed() {
        let mut rate = FrameRate::default();
        feed(&mut rate, 30.0, 150, 0.0);
        assert_eq!(rate.get(), Some(30));
        let from = 1_000_000_000 + 150 * 33_333_333;
        for n in 0..400u64 {
            rate.frame(from + n * 16_666_667);
        }
        assert_eq!(rate.get(), Some(60));
    }

    #[test]
    fn what_the_stream_says_counts_at_once() {
        let mut rate = FrameRate::default();
        rate.stated(25.0);
        assert_eq!(rate.get(), Some(25));
        feed(&mut rate, 25.0, 150, 0.2);
        assert_eq!(rate.get(), Some(25));
    }

    #[test]
    fn a_stated_rate_that_is_wrong_gives_way_to_what_the_frames_show() {
        let mut rate = FrameRate::default();
        rate.stated(30.0);
        feed(&mut rate, 15.0, 400, 0.0);
        assert_eq!(rate.get(), Some(15));
    }

    #[test]
    fn a_rate_nobody_streams_at_is_not_believed() {
        let mut rate = FrameRate::default();
        for fps in [0.0, f64::NAN, 1.0, 90_000.0, f64::INFINITY] {
            rate.stated(fps);
        }
        assert_eq!(rate.get(), None);
    }
}
