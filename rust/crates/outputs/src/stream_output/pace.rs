//! Settling on sizes and rates this computer and network can carry, for all phones together, when even the lightest effects don't help. The plans run
//! from what was picked down, the phones that matter least first and the main one last. A step down goes straight to the first plan that should fit by
//! how many pictures got through. The way up is one plan at a time, or straight to one that ran well for minutes before, only while the work now done
//! says there is room. One that turns out too much goes back to the plan that ran well before it, and is tried again after longer and longer, so it can't
//! swing.

use std::collections::BTreeMap;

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
/// The same for the cameras next to the main one: a try that is too much costs the main one a few seconds, for pictures that matter less.
const OTHERS_WAIT_NS: u64 = 30_000_000_000;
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
    pub fn cost(&self) -> f64 {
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

/// The few levels of a phone that isn't the main one, whose picture is drawn `share` as tall or wide as an output of `tall` lines: what was picked, the smallest
/// size that still fills that, the one for half of it and the lowest. Without a share only the first and the last. Each step is a hitch, so there are no
/// more, and the second value says whether the first one shows nowhere.
pub fn levels_for(listed: &[(u32, u32)], top: Level, share: f64, tall: u32) -> (Vec<Level>, bool) {
    let all = levels(listed, top);
    let lowest = all[all.len() - 1];
    if share <= 0.0 {
        let mut out = vec![top, lowest];
        out.dedup();
        return (out, true);
    }
    let fps = top.fps.min(SMOOTH_FPS);
    let fills = |share: f64| all.iter().rfind(|l| l.fps == fps && l.size.0.min(l.size.1) as f64 >= share * tall as f64).copied().unwrap_or(top);
    let (enough, half) = (fills(share), fills(share / 2.0));
    let mut out = vec![top, enough, half, lowest];
    out.dedup();
    (out, enough.size != top.size)
}

/// One phone's part of a plan.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: String,
    pub level: Level,
    /// Less than what was picked for it.
    pub lighter: bool,
}

/// What every phone is sent at.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan(pub Vec<Part>);

impl Plan {
    fn cost(&self) -> f64 {
        self.0.iter().map(|p| p.level.cost()).sum()
    }

    pub fn part(&self, id: &str) -> Option<&Part> {
        self.0.iter().find(|p| p.id == id)
    }
}

/// A phone and the levels it can be sent at, the one picked first.
#[derive(Clone, Debug)]
pub struct Phone {
    pub id: String,
    pub levels: Vec<Level>,
    /// Its first step down shows nowhere.
    pub unseen: bool,
}

/// The plans for `phones`, which come least important first, and how many of them leave the main one alone. What nobody can see goes first, then
/// one phone after the other all the way down. `main` says whether the last phone is the main camera.
pub fn plans(phones: &[Phone], main: bool) -> (Vec<Plan>, usize) {
    let mut at = vec![0; phones.len()];
    let plan = |at: &[usize]| {
        let mut parts: Vec<Part> = phones.iter().zip(at).map(|(p, &i)| Part { id: p.id.clone(), level: p.levels[i], lighter: i > 0 }).collect();
        parts.sort_by(|a, b| a.id.cmp(&b.id));
        Plan(parts)
    };
    let mut out = vec![plan(&at)];
    let others = phones.len() - usize::from(main && !phones.is_empty());
    for i in (0..others).filter(|&i| phones[i].unseen && phones[i].levels.len() > 1) {
        at[i] = 1;
        out.push(plan(&at));
    }
    let mut before_main = out.len();
    for i in 0..phones.len() {
        while at[i] + 1 < phones[i].levels.len() {
            at[i] += 1;
            out.push(plan(&at));
        }
        if i < others {
            before_main = out.len();
        }
    }
    (out, before_main)
}

/// How busy the work keeps this computer, 0 to 1: all of it as a share of the processor's cores, and each phone's busiest thread.
#[derive(Clone, Debug, Default)]
pub struct Busy {
    pub whole: f64,
    pub each: BTreeMap<String, f64>,
}

/// How the phones do as they are sent now.
#[derive(Clone, Debug)]
pub struct Reading {
    /// The computer or the network can't keep up, with nothing lighter left to do about it.
    pub slow: bool,
    /// The share of the pictures asked for that got through, 0 to 1.
    pub kept: f64,
    pub busy: Busy,
    /// Not slow, but the main camera loses a picture now and then: no time to try more.
    pub strained: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Pace {
    /// The plan in place of the first one.
    at: Option<Plan>,
    /// When the first reading came, and when a phone was last sent something else.
    began: Option<u64>,
    changed: Option<u64>,
    /// The slow readings in a row, and what got through over them added up.
    slow: u32,
    kept: f64,
    /// Since when it has been running smoothly, and how busy that keeps the computer.
    smooth: Option<u64>,
    busy: Busy,
    /// The plan that ran well before the last step up.
    from: Option<Plan>,
    /// The last plan that is known to be fine.
    proven: Option<Plan>,
    /// The cheapest plan that was too much lately, and how long to wait before the next try of one like it.
    failed: Option<Plan>,
    wait: u64,
}

impl Pace {
    /// What this phone is to be sent in place of what was picked, None while that is it.
    pub fn level(&self, id: &str) -> Option<Level> {
        self.at.as_ref()?.part(id).filter(|p| p.lighter).map(|p| p.level)
    }

    /// Where the phones are among `plans`: the first that costs no more when what they are sent isn't one of them.
    fn here(&self, plans: &[Plan]) -> usize {
        let Some(at) = &self.at else { return 0 };
        plans.iter().position(|p| p == at).or_else(|| plans.iter().position(|p| p.cost() <= at.cost())).unwrap_or(plans.len() - 1)
    }

    /// Another reading, about once a second: true if it's time for another plan. `plans` starts with what was picked, and the main camera is only made
    /// lighter from `before_main` on: when `main_slow` says it is what can't keep up, and the others going down wasn't enough.
    pub fn read(&mut self, plans: &[Plan], before_main: usize, main_slow: bool, reading: &Reading, now: u64) -> bool {
        let began = *self.began.get_or_insert(now);
        let early = now.saturating_sub(began) < STARTS_NS || self.changed.is_some_and(|at| now.saturating_sub(at) < SETTLE_NS);
        if plans.is_empty() || early {
            return false;
        }
        let here = self.here(plans);
        let wait = if here < before_main && before_main > 1 { OTHERS_WAIT_NS } else { WAIT_NS };
        if !reading.slow {
            if reading.strained {
                (self.smooth, self.slow, self.kept) = (None, 0, 0.0);
                return false;
            }
            return self.keeps_up(plans, here, &reading.busy, wait, now);
        }
        self.smooth = None;
        let others_left = here + 1 < before_main;
        if !others_left && !main_slow {
            // Only the main camera is left, and it isn't what is too much: it stays as it is, and so do the others
            (self.slow, self.kept) = (0, 0.0);
            return false;
        }
        self.too_much(if others_left { &plans[..before_main] } else { plans }, here, reading.kept, wait, now)
    }

    fn too_much(&mut self, plans: &[Plan], here: usize, kept: f64, wait: u64, now: u64) -> bool {
        self.slow += 1;
        self.kept += kept;
        if self.slow < SLOW_READINGS {
            return false;
        }
        let kept = (self.kept / self.slow as f64).clamp(LEAST_KEPT, 1.0);
        let again = self.failed.as_ref().is_some_and(|failed| plans[here].cost() >= failed.cost());
        // Soon after a step up it goes back down that step: the plan there did hold
        let unproven = self.changed.is_some_and(|at| now.saturating_sub(at) < PROVEN_NS);
        let back = self.from.take().filter(|_| unproven).and_then(|from| plans.iter().position(|p| *p == from)).filter(|&i| i > here);
        self.wait = match (again, back) {
            (true, _) => (self.wait * 4).min(LONGEST_WAIT_NS),
            (false, Some(_)) => wait * 4,
            (false, None) => wait,
        };
        self.failed = Some(plans[here].clone());
        let budget = plans[here].cost() * kept * FITS;
        let fits = (here + 1..plans.len()).find(|&i| plans[i].cost() <= budget).unwrap_or(plans.len() - 1);
        let to = back.map_or(fits, |back| back.min(fits));
        self.go(plans, to, here, now)
    }

    fn keeps_up(&mut self, plans: &[Plan], here: usize, busy: &Busy, wait: u64, now: u64) -> bool {
        (self.slow, self.kept) = (0, 0.0);
        let before = std::mem::take(&mut self.busy);
        let smoothed = |old: Option<f64>, new: f64| old.map_or(new, |old| old * 0.8 + new * 0.2);
        self.busy = if self.smooth.is_some() {
            Busy { whole: smoothed(Some(before.whole), busy.whole), each: busy.each.iter().map(|(id, &b)| (id.clone(), smoothed(before.each.get(id).copied(), b))).collect() }
        } else {
            busy.clone()
        };
        let smooth = now.saturating_sub(*self.smooth.get_or_insert(now));
        if smooth >= PROVEN_NS {
            self.proven = Some(plans[here].clone());
            self.failed = self.failed.take().filter(|failed| plans[here].cost() < failed.cost());
        }
        let busy = &self.busy;
        let room = |i: usize| {
            let threads = plans[here].0.iter().all(|now| {
                let then = plans[i].part(&now.id).map_or(now.level, |p| p.level);
                then == now.level || busy.each.get(&now.id).is_none_or(|b| b * then.cost() / now.level.cost() <= ROOM)
            });
            threads && busy.whole * plans[i].cost() / plans[here].cost() <= ROOM
        };
        let proven = self.proven.as_ref().and_then(|proven| plans.iter().position(|p| p == proven)).filter(|&i| i < here && room(i));
        let Some(to) = proven.or(here.checked_sub(1)) else { return false };
        let wait = if self.failed.as_ref().is_some_and(|failed| plans[to].cost() >= failed.cost()) { self.wait } else { wait };
        if smooth < wait || !room(to) {
            return false;
        }
        // Once: if it's too much now the way up is one plan at a time
        self.proven = None;
        self.from = Some(plans[here].clone());
        self.go(plans, to, here, now)
    }

    /// Other phones run now, or others of them matter: goes to the first plan that costs no more than what is carried now. A phone that is new counts at its lowest.
    pub fn follow(&mut self, plans: &[Plan], now: u64) -> bool {
        let (Some(at), Some(lowest)) = (&self.at, plans.last()) else { return false };
        let new: f64 = lowest.0.iter().filter(|p| at.part(&p.id).is_none()).map(|p| p.level.cost()).sum();
        let carried = (at.cost() + new) * 1.001;
        let to = plans.iter().position(|p| p.cost() <= carried).unwrap_or(plans.len() - 1);
        if plans[to] == *at {
            return false;
        }
        self.from = None;
        self.go(plans, to, usize::MAX, now)
    }

    /// Someone picked something for this phone: it is sent that, and the wait for another try starts over.
    pub fn picked(&mut self, id: &str, top: Level) {
        let at = self.at.take().map(|at| Plan(at.0.into_iter().map(|p| if p.id == id { Part { level: top, lighter: false, ..p } } else { p }).collect()));
        *self = Pace { at: at.filter(|at| at.0.iter().any(|p| p.lighter)), ..Pace::default() };
    }

    /// This phone's stream is over.
    pub fn forget(&mut self, id: &str) {
        let at = self.at.take().map(|at| Plan(at.0.into_iter().filter(|p| p.id != id).collect()));
        self.at = at.filter(|at| at.0.iter().any(|p| p.lighter));
    }

    /// A phone was sent something else just now, so the next readings still show what was before.
    pub fn touch(&mut self, now: u64) {
        self.changed = Some(now);
        self.smooth = None;
        (self.slow, self.kept) = (0, 0.0);
    }

    /// Tests: as if the first reading came long ago.
    #[cfg(test)]
    pub fn skip_the_start(&mut self) {
        self.began = Some(0);
    }

    fn go(&mut self, plans: &[Plan], to: usize, here: usize, now: u64) -> bool {
        if to == here {
            return false;
        }
        self.at = (to > 0).then(|| plans[to].clone());
        self.touch(now);
        true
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

    fn phone(id: &str, levels: Vec<Level>, unseen: bool) -> Phone {
        Phone { id: id.into(), levels, unseen }
    }

    /// A reading of one phone alone at `levels`: the level to go to, if any.
    fn read(pace: &mut Pace, levels: &[Level], slow: bool, kept: f64, busy: f64, now: u64) -> Option<Level> {
        let (plans, before_main) = plans(&[phone("a", levels.to_vec(), false)], true);
        let reading = Reading { slow, kept, busy: Busy { whole: busy, each: [("a".to_string(), busy)].into() }, strained: false };
        pace.read(&plans, before_main, true, &reading, now).then(|| pace.level("a").unwrap_or(levels[0]))
    }

    /// A computer that can do `room` of cost a second, and which levels it was sent for `secs` seconds, with when.
    fn run(top: Level, secs: u64, room: impl Fn(u64) -> f64) -> Vec<(u64, Level)> {
        let levels = levels(&LISTED, top);
        let (mut pace, mut out, mut behind) = (Pace::default(), vec![(0, top)], 0);
        for t in 1..secs {
            let load = pace.level("a").unwrap_or(top).cost() / room(t);
            // The app calls it slow after four seconds of it
            behind = if load > 1.0 { behind + 1 } else { 0 };
            if let Some(to) = read(&mut pace, &levels, behind >= 4, (1.0 / load).min(1.0), load.min(1.0), t * S) {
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
    fn a_camera_next_to_the_main_one_has_few_steps_and_the_first_is_what_its_tile_needs() {
        let names = |share: f64| {
            let (levels, unseen) = levels_for(&LISTED, level((1920, 1080), 60), share, 1080);
            (levels.iter().map(|l| format!("{}@{}", l.size.1, l.fps)).collect::<Vec<_>>().join(" "), unseen)
        };
        assert_eq!(names(0.0), ("1080@60 360@15".into(), true));
        assert_eq!(names(0.3), ("1080@60 360@30 360@15".into(), true));
        assert_eq!(names(0.5), ("1080@60 540@30 360@30 360@15".into(), true));
        assert_eq!(names(1.0), ("1080@60 1080@30 540@30 360@15".into(), false));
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
            let now = pace.level("a").unwrap_or(top);
            let over = t < 4 * 3600 && now.cost() > level((960, 540), 30).cost();
            slow_for = if over { slow_for + 1 } else { 0 };
            if let Some(to) = read(&mut pace, &levels, slow_for >= 4, 0.6, 0.1, t * S) {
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
        assert_eq!(pace.level("a"), None);
    }

    #[test]
    fn a_step_up_that_is_too_much_goes_back_to_the_level_that_held() {
        // 720p30 gets two pictures in three through, which would point at 360p, but 540p30 had just held
        let top = level((1920, 1080), 30);
        let (levels, mut pace, mut sent, mut slow_for) = (levels(&LISTED, top), Pace::default(), Vec::new(), 0);
        for t in 1..200 {
            let over = pace.level("a").unwrap_or(top).cost() > level((960, 540), 30).cost();
            slow_for = if over { slow_for + 1 } else { 0 };
            if let Some(to) = read(&mut pace, &levels, slow_for >= 4, 0.65, 0.1, t * S) {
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
