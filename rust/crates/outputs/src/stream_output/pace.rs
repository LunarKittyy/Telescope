//! Settling on a size and rate this computer can hold when even the lightest effects don't help. The levels run from what was picked down. A
//! step down goes straight to the first one that should fit by how many pictures got through. The way up is one level at a time, or straight
//! to one that ran well for minutes before, only while the work now done says there is room. One that turns out too much goes back to the level that ran well before it, and is tried again after longer
//! and longer, so it can't swing.

/// A size and a rate to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Level {
    pub size: (u32, u32),
    pub fps: u32,
}

/// What a picture costs whatever its size, in pixels of the work a bigger one takes.
const PER_PICTURE: f64 = 150_000.0;
/// The share of what got through that the level below may ask for.
const FITS: f64 = 0.85;
/// How busy the busiest part may be on the level above, going by how busy it is now.
const ROOM: f64 = 0.7;
/// Readings this soon after a change still show the one before: the phone reopens its camera and the last seconds hold both.
const SETTLE_NS: u64 = 8_000_000_000;
/// A stream's first seconds say little: the app and the phone are still starting things.
const STARTS_NS: u64 = 15_000_000_000;
/// How many readings in a row have to be slow, so another program opening changes nothing.
const SLOW_READINGS: u32 = 8;
/// The least that is taken to have got through, so a pause can't send it all the way down at once.
const LEAST_KEPT: f64 = 0.2;
/// How long everything has to run smoothly before a step up, and before one to a level that was too much before.
const WAIT_NS: u64 = 15_000_000_000;
const LONGEST_WAIT_NS: u64 = 30 * 60_000_000_000;
/// A level is known to be fine once it has run for this long.
const PROVEN_NS: u64 = 120_000_000_000;
/// The rate 120 fps goes down to first.
const FAST_FPS: u32 = 60;
/// The rate that comes before a smaller size, and the one for when the smallest size is still too much.
const SMOOTH_FPS: u32 = 30;
const LOWEST_FPS: u32 = 15;
/// Sizes with a shorter side than this are no use as a camera's picture.
const SMALLEST_SIDE: u32 = 360;

impl Level {
    fn cost(&self) -> f64 {
        (self.size.0 as f64 * self.size.1 as f64 + PER_PICTURE) * self.fps as f64
    }
}

/// The levels from `top` down: its size at 60 and 30 fps, the smaller of `listed` at that rate, then the smallest one slower.
pub fn levels(listed: &[(u32, u32)], top: Level) -> Vec<Level> {
    let area = |s: (u32, u32)| s.0 as u64 * s.1 as u64;
    let mut sizes: Vec<(u32, u32)> = listed.iter().copied().filter(|s| area(*s) < area(top.size) && s.0.min(s.1) >= SMALLEST_SIDE).collect();
    sizes.sort_by_key(|s| std::cmp::Reverse(area(*s)));
    let fps = top.fps.min(SMOOTH_FPS);
    let mut out = vec![top, Level { size: top.size, fps: top.fps.min(FAST_FPS) }, Level { size: top.size, fps }];
    out.extend(sizes.into_iter().map(|size| Level { size, fps }));
    out.push(Level { size: out[out.len() - 1].size, fps: fps.min(LOWEST_FPS) });
    out.dedup();
    out
}

/// How the stream does at the level it is sent at now.
#[derive(Clone, Copy, Debug)]
pub struct Reading {
    /// The computer can't keep up, with nothing lighter left to do about it.
    pub slow: bool,
    /// The share of the pictures asked for that got through, 0 to 1.
    pub kept: f64,
    /// The share of the time the busiest part of the work is at it, 0 to 1.
    pub busy: f64,
}

#[derive(Debug, Default)]
pub struct Pace {
    /// The level sent in place of the top one.
    at: Option<Level>,
    /// When the first reading came, and when the level last changed.
    began: Option<u64>,
    changed: Option<u64>,
    /// The slow readings in a row, and what got through over them added up.
    slow: u32,
    kept: f64,
    /// Since when it has been running smoothly, and how busy that keeps the computer.
    smooth: Option<u64>,
    busy: f64,
    /// The level that ran well before the last step up.
    from: Option<Level>,
    /// The last level that is known to be fine.
    proven: Option<Level>,
    /// The cheapest level that was too much lately, and how long to wait before the next try of one like it.
    failed: Option<Level>,
    wait: u64,
}

impl Pace {
    /// The level sent in place of the top one, None while that is sent.
    pub fn level(&self) -> Option<Level> {
        self.at
    }

    /// Another reading, about once a second: the level to go to, if it's time for another one. `levels` starts with the top one.
    pub fn read(&mut self, levels: &[Level], reading: Reading, now: u64) -> Option<Level> {
        let began = *self.began.get_or_insert(now);
        let early = now.saturating_sub(began) < STARTS_NS || self.changed.is_some_and(|at| now.saturating_sub(at) < SETTLE_NS);
        if levels.is_empty() || early {
            return None;
        }
        let here = self.at.and_then(|at| levels.iter().position(|l| *l == at)).unwrap_or(0);
        if reading.slow { self.too_much(levels, here, reading.kept, now) } else { self.keeps_up(levels, here, reading.busy, now) }
    }

    fn too_much(&mut self, levels: &[Level], here: usize, kept: f64, now: u64) -> Option<Level> {
        self.smooth = None;
        self.slow += 1;
        self.kept += kept;
        if self.slow < SLOW_READINGS {
            return None;
        }
        let kept = (self.kept / self.slow as f64).clamp(LEAST_KEPT, 1.0);
        let again = self.failed.is_some_and(|failed| levels[here].cost() >= failed.cost());
        // Soon after a step up it goes back down that step: the level there did hold
        let unproven = self.changed.is_some_and(|at| now.saturating_sub(at) < PROVEN_NS);
        let back = self.from.take().filter(|_| unproven).and_then(|from| levels.iter().position(|l| *l == from)).filter(|&i| i > here);
        self.wait = match (again, back) {
            (true, _) => (self.wait * 4).min(LONGEST_WAIT_NS),
            (false, Some(_)) => WAIT_NS * 4,
            (false, None) => WAIT_NS,
        };
        self.failed = Some(levels[here]);
        let budget = levels[here].cost() * kept * FITS;
        let fits = (here + 1..levels.len()).find(|&i| levels[i].cost() <= budget).unwrap_or(levels.len() - 1);
        let to = back.map_or(fits, |back| back.min(fits));
        self.go(levels, to, here, now)
    }

    fn keeps_up(&mut self, levels: &[Level], here: usize, busy: f64, now: u64) -> Option<Level> {
        (self.slow, self.kept) = (0, 0.0);
        self.busy = if self.smooth.is_some() { self.busy * 0.8 + busy * 0.2 } else { busy };
        let smooth = now.saturating_sub(*self.smooth.get_or_insert(now));
        if smooth >= PROVEN_NS {
            self.proven = Some(levels[here]);
            self.failed = self.failed.filter(|failed| levels[here].cost() < failed.cost());
        }
        let busy = self.busy;
        let room = |i: usize| busy * levels[i].cost() / levels[here].cost() <= ROOM;
        let proven = self.proven.and_then(|proven| levels.iter().position(|l| *l == proven)).filter(|&i| i < here && room(i));
        let to = proven.or(here.checked_sub(1))?;
        let up = levels[to];
        let wait = if self.failed.is_some_and(|failed| up.cost() >= failed.cost()) { self.wait } else { WAIT_NS };
        if smooth < wait || !room(to) {
            return None;
        }
        // Once: if it's too much now the way up is one level at a time
        self.proven = None;
        self.from = Some(levels[here]);
        self.go(levels, to, here, now)
    }

    /// Tests: as if the first reading came long ago.
    #[cfg(test)]
    pub fn skip_the_start(&mut self) {
        self.began = Some(0);
    }

    fn go(&mut self, levels: &[Level], to: usize, here: usize, now: u64) -> Option<Level> {
        if to == here {
            return None;
        }
        self.at = (to > 0).then_some(levels[to]);
        self.changed = Some(now);
        self.smooth = None;
        (self.slow, self.kept) = (0, 0.0);
        Some(levels[to])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTED: [(u32, u32); 6] = [(3840, 2160), (1920, 1080), (1280, 720), (960, 540), (640, 360), (320, 180)];
    const S: u64 = 1_000_000_000;

    fn level(size: (u32, u32), fps: u32) -> Level {
        Level { size, fps }
    }

    /// A computer that can do `room` of cost a second, and which levels it was sent for `secs` seconds, with when.
    fn run(top: Level, secs: u64, room: impl Fn(u64) -> f64) -> Vec<(u64, Level)> {
        let levels = levels(&LISTED, top);
        let (mut pace, mut out, mut behind) = (Pace::default(), vec![(0, top)], 0);
        for t in 1..secs {
            let load = pace.level().unwrap_or(top).cost() / room(t);
            // The app calls it slow after four seconds of it
            behind = if load > 1.0 { behind + 1 } else { 0 };
            let reading = Reading { slow: behind >= 4, kept: (1.0 / load).min(1.0), busy: load.min(1.0) };
            if let Some(to) = pace.read(&levels, reading, t * S) {
                out.push((t, to));
                behind = 0;
            }
        }
        out
    }

    #[test]
    fn the_rate_goes_first_then_the_size_then_a_slow_smallest_one() {
        let names = |top: Level| levels(&LISTED, top).iter().map(|l| format!("{}@{}", l.size.1, l.fps)).collect::<Vec<_>>();
        assert_eq!(names(level((1920, 1080), 60)), ["1080@60", "1080@30", "720@30", "540@30", "360@30", "360@15"]);
        assert_eq!(names(level((1280, 720), 120)), ["720@120", "720@60", "720@30", "540@30", "360@30", "360@15"]);
        assert_eq!(names(level((1280, 720), 24)), ["720@24", "540@24", "360@24", "360@15"]);
        assert_eq!(names(level((320, 180), 15)), ["180@15"]);
    }

    #[test]
    fn a_slow_computer_goes_straight_to_what_fits_and_stays_there() {
        // Room for 720p30 with a little to spare
        let room = level((1280, 720), 30).cost() * 1.2;
        let sent = run(level((1920, 1080), 60), 3 * 3600, |_| room);
        assert_eq!(sent.iter().map(|s| s.1).collect::<Vec<_>>(), [level((1920, 1080), 60), level((1280, 720), 30)]);
        assert!(sent[1].0 < 30, "{sent:?}");
    }

    #[test]
    fn a_slow_start_and_a_hiccup_change_nothing() {
        let top = level((1920, 1080), 30);
        assert_eq!(run(top, 600, |t| if t < 15 || (100..110).contains(&t) { top.cost() / 4.0 } else { top.cost() * 2.0 }).len(), 1);
    }

    #[test]
    fn it_goes_back_up_level_by_level_when_there_is_room_again() {
        let top = level((1920, 1080), 30);
        let sent = run(top, 1200, |t| if t < 300 { top.cost() / 4.0 } else { top.cost() * 2.0 });
        assert_eq!(sent.last().map(|s| s.1), Some(top), "{sent:?}");
        assert!(sent.len() <= 5 && sent[sent.len() - 1].0 < 400, "{sent:?}");
    }

    #[test]
    fn a_level_that_is_too_much_is_tried_less_and_less_but_the_ones_below_are_not_held_back() {
        // A computer that looks idle at any level but can't do more than 540p30, until it can do everything
        let top = level((1920, 1080), 30);
        let (levels, mut pace) = (levels(&LISTED, top), Pace::default());
        let (mut ups, mut slow_for, mut free_at) = (Vec::new(), 0, 0);
        for t in 1..5 * 3600 {
            let now = pace.level().unwrap_or(top);
            let over = t < 4 * 3600 && now.cost() > level((960, 540), 30).cost();
            slow_for = if over { slow_for + 1 } else { 0 };
            if let Some(to) = pace.read(&levels, Reading { slow: slow_for >= 4, kept: 0.6, busy: 0.1 }, t * S) {
                if t < 4 * 3600 && to == level((1280, 720), 30) {
                    ups.push(t);
                }
                if to == top {
                    free_at = t;
                }
                slow_for = 0;
            }
        }
        // After 15 seconds, one minute, four, sixteen and then every half hour
        assert!((9..=14).contains(&ups.len()), "{ups:?}");
        assert!(ups.windows(2).skip(5).all(|w| w[1] - w[0] >= 1800), "{ups:?}");
        assert!((4 * 3600..4 * 3600 + 1900).contains(&free_at), "{free_at}");
        assert_eq!(pace.level(), None);
    }

    #[test]
    fn a_step_up_that_is_too_much_goes_back_to_the_level_that_held() {
        // 720p30 gets two pictures in three through, which would point at 360p, but 540p30 had just held
        let top = level((1920, 1080), 30);
        let (levels, mut pace, mut sent, mut slow_for) = (levels(&LISTED, top), Pace::default(), Vec::new(), 0);
        for t in 1..200 {
            let over = pace.level().unwrap_or(top).cost() > level((960, 540), 30).cost();
            slow_for = if over { slow_for + 1 } else { 0 };
            if let Some(to) = pace.read(&levels, Reading { slow: slow_for >= 4, kept: 0.65, busy: 0.1 }, t * S) {
                sent.push((t, to.size.1));
                slow_for = 0;
            }
        }
        assert_eq!(sent.iter().map(|s| s.1).collect::<Vec<_>>(), [720, 360, 540, 720, 540, 720, 540], "{sent:?}");
        assert!(sent[5].0 - sent[4].0 >= 60, "{sent:?}");
    }

    #[test]
    fn a_level_that_ran_well_for_minutes_comes_straight_back_after_a_rough_patch() {
        let top = level((1920, 1080), 30);
        let sent = run(top, 600, |t| if (300..320).contains(&t) { top.cost() / 4.0 } else { top.cost() * 20.0 });
        assert_eq!(sent.len(), 3, "{sent:?}");
        assert!(sent[2].1 == top && sent[2].0 < 345, "{sent:?}");
    }

    #[test]
    fn the_smallest_level_has_nowhere_to_go() {
        let sent = run(level((640, 360), 30), 600, |_| 1.0);
        assert_eq!(sent.len(), 2, "{sent:?}");
    }
}
