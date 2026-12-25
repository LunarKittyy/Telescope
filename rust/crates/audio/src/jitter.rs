//! The jitter buffer: holds the phone's audio for the output, in its place by position, so what's lost on the way is a hole of a known
//! length. On a steady link every sample goes through as it came. What has to be made up for (the phone's clock, a stall) is taken out of or added
//! to the pauses between words, and words themselves are only touched when nobody pauses. It covers what's missing with the voice's own last
//! period and learns how unevenly audio arrives.

use std::collections::VecDeque;

pub const RATE: usize = 48_000;
/// Samples the output takes at a time (10 ms).
pub const CHUNK: usize = 10 * RATE / 1000;
/// How long a sample waits here at the least: the output takes 10 ms at once. It grows when audio arrives unevenly.
pub const TARGET_MS: usize = 13;
/// The most it grows to: past it, a late burst is covered rather than waited for.
pub const MAX_TARGET_MS: usize = 200;
/// What may pile up while nothing takes audio, or behind a stall, before the oldest goes.
pub const MAX_BACKLOG_MS: usize = 1000;
/// How quickly a late burst stops counting.
pub const LATE_FORGET_S: f64 = 10.0;
/// The first of it counts for longer: that's a lost piece sent again, and the next one gets lost any time.
pub const LATE_KEPT_MS: f64 = 20.0;
pub const LATE_KEPT_S: f64 = 60.0;
/// Long stalls that come again within this are waited for as far as MAX_TARGET_MS goes.
pub const STALL_AGAIN_S: f64 = 6.0;
pub const LEAD_WINDOW_S: i64 = 10;
/// Quiet for this long is a pause between words, and this much of it stays before they go on.
pub const PAUSE_MS: usize = 60;
pub const PAUSE_KEPT_MS: usize = 40;
/// This far off target, a pause gets shorter or longer.
pub const OFF_MS: f64 = 8.0;
/// Too little is made up for sooner: a few ms more and the output, which takes 10 ms at once, runs dry (a phone whose clock is slow).
pub const SHORT_MS: f64 = 2.0;
/// Without a pause that helps for this long (music, a hum), what's further off than ALOUD_MS is made up for in the sound itself...
pub const NO_PAUSE_S: f64 = 5.0;
pub const ALOUD_MS: f64 = 8.0;
/// ...by playing up to 0.2% faster or slower, full at 10 ms off, which can't be heard...
pub const MAX_SKEW: f64 = 0.002;
pub const SKEW_PER_SAMPLE: f64 = MAX_SKEW / (10.0 * RATE as f64 / 1000.0);
/// ...and from this on also by cutting or repeating whole periods, as often as makes 5% of a change in speed.
pub const JUMP_MS: f64 = 30.0;
pub const JUMP_SPEED: f64 = 0.05;
/// Two stretches this alike join without a trace.
const ALIKE: f32 = 0.6;
/// Always quiet enough to skip...
pub const QUIET_DBFS: f64 = -50.0;
/// ...never when louder (speech), and in between only near the room's own noise.
pub const QUIET_MAX_DBFS: f64 = -35.0;
pub const AVERAGE_S: f64 = 0.5;
/// Samples (5 ms) one sound fades into another over.
pub const FADE: usize = 240;
/// A voice's period: 2.5 to 15 ms, compared over 10 ms.
const LAGS: (usize, usize) = (120, 720);
const COMPARED: usize = 480;
/// Samples kept behind the read position, to repeat a period from.
const BEHIND: usize = LAGS.1 + COMPARED;
/// What covers a gap is at full level this long and gone by GONE.
const HOLD: usize = 10 * RATE / 1000;
const GONE: usize = 70 * RATE / 1000;
/// Reading between samples needs this many on both sides.
const EDGE: usize = 8;
/// A bigger step in the feed's count is another recording and not lost audio.
const MAX_HOLE: i64 = RATE as i64;
pub const FULL_SCALE: f32 = 32767.0;

/// The noise floor estimate creeps up 1 dB/s, so it follows a noisier room.
fn floor_rise() -> f64 {
    10f64.powf(1.0 / 20.0 / 100.0)
}

pub fn dbfs(db: f64) -> f64 {
    FULL_SCALE as f64 * 10f64.powf(db / 20.0)
}

/// numpy's linspace(a, b, k) as float32.
pub fn linspace(a: f64, b: f64, k: usize) -> Vec<f32> {
    match k {
        0 => Vec::new(),
        1 => vec![a as f32],
        _ => (0..k).map(|i| (a + (b - a) * i as f64 / (k - 1) as f64) as f32).collect(),
    }
}

pub fn rms(x: &[f32]) -> f64 {
    if x.is_empty() {
        return 0.0;
    }
    (x.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / x.len() as f64).sqrt()
}

/// Little-endian 16-bit samples, keeping a trailing odd byte for the next call.
pub fn take_samples(odd: &mut Vec<u8>, data: &[u8]) -> Vec<f32> {
    let mut all = std::mem::take(odd);
    all.extend_from_slice(data);
    let whole = all.len() - all.len() % 2;
    let samples = all[..whole].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes([b[0], b[1]]) as f32).collect();
    *odd = all[whole..].to_vec();
    samples
}

/// How alike x[a..] and x[b..] are over `COMPARED` samples, looking at every `step`th: 1 for the same shape.
fn likeness(x: &[f32], a: usize, b: usize, step: usize) -> f32 {
    let (mut ab, mut aa, mut bb) = (0f32, 1f32, 1f32);
    for (p, q) in x[a..a + COMPARED].iter().zip(&x[b..b + COMPARED]).step_by(step) {
        ab += p * q;
        aa += p * p;
        bb += q * q;
    }
    ab / (aa * bb).sqrt()
}

/// The shift (a voice's period) at which the sound at `at` most resembles what comes before it (back) or after it, and how much.
fn best_lag(x: &[f32], at: usize, back: bool) -> (usize, f32) {
    let other = |lag: usize| if back { at - lag } else { at + lag };
    let best = |lags: &mut dyn Iterator<Item = usize>, step| lags.map(|l| (l, likeness(x, at, other(l), step))).fold((LAGS.0, -1.0), |m, v| if v.1 > m.1 { v } else { m });
    let near = best(&mut (LAGS.0..=LAGS.1).step_by(4), 4).0;
    best(&mut (near.saturating_sub(3).max(LAGS.0)..=(near + 3).min(LAGS.1)), 1)
}

/// Weights of the EDGE samples on both sides of a point between two, for 64 points (a windowed sinc: straight lines would dull "s" and "t").
static BETWEEN: std::sync::LazyLock<Vec<[f32; 2 * EDGE]>> = std::sync::LazyLock::new(|| {
    use std::f64::consts::PI;
    (0..=64).map(|point| {
        let weights: [f64; 2 * EDGE] = std::array::from_fn(|i| {
            let d = i as f64 - (EDGE as f64 - 1.0) - point as f64 / 64.0;
            let sinc = if d.abs() < 1e-9 { 1.0 } else { (PI * d).sin() / (PI * d) };
            sinc * (PI * d / (2.0 * EDGE as f64 + 0.001)).cos().powi(2)
        });
        let sum: f64 = weights.iter().sum();
        weights.map(|w| (w / sum) as f32)
    }).collect()
});

pub type Clock = Box<dyn Fn() -> f64 + Send>;

pub fn monotonic() -> f64 {
    telescope_core::time::monotonic_ns() as f64 / 1e9
}

/// What's heard while there's nothing to play: the last period over and over, fading out.
#[derive(Default)]
struct Cover {
    period: Vec<f32>,
    said: usize,
    /// How far the fade back into real audio is.
    faded: usize,
}

impl Cover {
    fn of(heard: &[f32]) -> Cover {
        if heard.len() < BEHIND {
            // Too little to find a period in: where it broke off, which can't be heard and fades like one, so it ends without a click
            return Cover { period: heard.last().copied().into_iter().collect(), said: 0, faded: 0 };
        }
        let (lag, _) = best_lag(heard, heard.len() - COMPARED, true);
        let mut period = heard[heard.len() - lag..].to_vec();
        // Its end fades into what came before its start, so going round makes no step
        let k = lag / 4;
        let before = &heard[heard.len() - lag - k..heard.len() - lag];
        for (i, w) in linspace(0.0, 1.0, k).into_iter().enumerate() {
            let at = lag - k + i;
            period[at] = period[at] * (1.0 - w) + before[i] * w;
        }
        Cover { period, said: 0, faded: 0 }
    }

    fn next(&mut self) -> f32 {
        let i = self.said;
        self.said += 1;
        if self.period.is_empty() || i >= GONE {
            return 0.0;
        }
        let level = 1.0 - i.saturating_sub(HOLD) as f32 / (GONE - HOLD) as f32;
        self.period[i % self.period.len()] * level
    }
}

pub struct JitterBuffer {
    /// The target with a steady connection, in samples.
    base: i64,
    target: i64,
    adaptive: bool,
    clock: Clock,
    /// From BEHIND samples before the read position on; what's missing is zeros and in holes.
    buf: Vec<f32>,
    /// The position of buf's first sample.
    first: i64,
    /// Read position in buf.
    pos: f64,
    /// Positions of what hasn't come, [from, to), oldest first.
    holes: VecDeque<(i64, i64)>,
    /// Our positions less the feed's own count.
    shift: Option<i64>,
    /// The next audio is from another connection.
    fresh: bool,
    odd: Vec<u8>,
    /// Set while there's nothing to play: at the start, in a hole, after running dry.
    cover: Option<Cover>,
    /// Nothing plays until there's enough again.
    waiting: bool,
    /// Samples heard since it ran dry.
    dry: i64,
    /// The end of what was heard.
    heard: Vec<f32>,
    /// How long samples wait here on average, in samples.
    avg: f64,
    /// The earliest arrival lately, relative to the audio's own clock.
    earliest: f64,
    /// Samples until a period may be cut or repeated again.
    rest: i64,
    /// (second, earliest arrival relative to the audio's own clock).
    leads: VecDeque<(i64, f64)>,
    /// How late audio has been arriving recently, in samples.
    late: f64,
    late_kept: f64,
    /// A long stall's audio is coming in, whether another came shortly before it, and when it was last that late.
    stall: (bool, bool, f64),
    last_arrival: f64,
    last_pop: f64,
    /// How many times it ran out.
    pub ran_dry: u32,
    /// Samples covered so far.
    pub covered: u64,
    /// The quietest it's been lately (RMS per chunk).
    floor: f64,
    /// The loudest lately (RMS per chunk).
    loud: f64,
    /// Samples it has been quiet for, and has been without a pause for.
    hushed: usize,
    talked: usize,
    /// The last pop was a whole chunk of recorded audio.
    pub has_audio: bool,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        JitterBuffer::new(TARGET_MS, Box::new(monotonic), true)
    }
}

impl JitterBuffer {
    pub fn new(target_ms: usize, clock: Clock, adaptive: bool) -> JitterBuffer {
        let base = (target_ms * RATE / 1000) as i64;
        JitterBuffer {
            base,
            target: base,
            adaptive,
            clock,
            buf: vec![0.0; BEHIND],
            first: 0,
            pos: BEHIND as f64,
            holes: VecDeque::new(),
            shift: None,
            fresh: true,
            odd: Vec::new(),
            cover: Some(Cover::default()),
            waiting: true,
            dry: 0,
            heard: Vec::new(),
            avg: 0.0,
            earliest: 0.0,
            rest: 0,
            leads: VecDeque::new(),
            late: 0.0,
            late_kept: 0.0,
            stall: (false, false, f64::NEG_INFINITY),
            last_arrival: 0.0,
            last_pop: 0.0,
            ran_dry: 0,
            covered: 0,
            floor: FULL_SCALE as f64,
            loud: 0.0,
            hushed: 0,
            talked: 0,
            has_audio: false,
        }
    }

    /// The next audio comes over another connection: it goes on where this one left off when the phone's count says how the two line up,
    /// and the old arrivals say nothing about the new link.
    pub fn new_feed(&mut self) {
        self.fresh = true;
        self.odd.clear();
        self.leads.clear();
        self.late = 0.0;
        self.late_kept = 0.0;
        self.last_arrival = 0.0;
    }

    fn end(&self) -> i64 {
        self.first + self.buf.len() as i64
    }

    /// Takes in audio whose first sample is number `at` of the feed's count; without one it follows what came before.
    pub fn push(&mut self, data: &[u8], at: Option<i64>) {
        let now = (self.clock)();
        let mut samples = take_samples(&mut self.odd, data);
        if samples.is_empty() {
            return;
        }
        let end = self.end();
        let known = at.zip(self.shift).map(|(a, s)| a + s).filter(|a| (a - end).abs() < MAX_HOLE);
        let at = match known {
            Some(a) => a,
            None if at.is_none() && !self.fresh => end,
            None => {
                // The two don't line up to the sample: fade out what's here and fade in what comes
                self.leads.clear();
                self.shift = at.map(|a| end - a);
                let k = FADE.min(self.buf.len() - self.pos as usize).min(samples.len());
                let from = self.buf.len() - k;
                self.buf[from..].iter_mut().zip(linspace(1.0, 0.0, k)).for_each(|(s, w)| *s *= w);
                samples.iter_mut().zip(linspace(0.0, 1.0, k)).for_each(|(s, w)| *s *= w);
                end
            }
        };
        self.fresh = false;
        self.track_jitter(now, at);
        if at < end {
            self.fill_holes(at, &samples);
        }
        if at > end {
            self.holes.push_back((end, at));
            self.buf.resize(self.buf.len() + (at - end) as usize, 0.0);
        }
        let known = (self.end() - at).clamp(0, samples.len() as i64) as usize;
        self.buf.extend_from_slice(&samples[known..]);
        let most = self.pos as i64 + self.target + (MAX_BACKLOG_MS * RATE / 1000) as i64;
        if self.buf.len() as i64 > most {
            self.pos += (self.buf.len() as i64 - most) as f64;
            self.forget();
        }
    }

    /// A piece that came late goes into the hole it left, if that hasn't been played over yet.
    fn fill_holes(&mut self, at: i64, samples: &[f32]) {
        let to = at + samples.len() as i64;
        let mut left = VecDeque::new();
        for (a, b) in std::mem::take(&mut self.holes) {
            let (x, y) = (a.max(at).max(self.first), b.min(to));
            if x >= y {
                left.push_back((a, b));
                continue;
            }
            self.buf[(x - self.first) as usize..(y - self.first) as usize].copy_from_slice(&samples[(x - at) as usize..(y - at) as usize]);
            left.extend([(a, x), (y, b)].into_iter().filter(|h| h.0 < h.1));
        }
        self.holes = left;
    }

    /// Lets go of what's further back than a repeat needs.
    fn forget(&mut self) {
        let gone = (self.pos as usize).saturating_sub(BEHIND).min(self.buf.len());
        self.buf.drain(..gone);
        self.first += gone as i64;
        self.pos -= gone as f64;
        let read = self.first + self.pos as i64;
        while self.holes.front().is_some_and(|h| h.1 + EDGE as i64 <= read) {
            self.holes.pop_front();
        }
    }

    fn track_jitter(&mut self, now: f64, at: i64) {
        let lead = now * RATE as f64 - at as f64; // the later audio arrives, the bigger this gets
        // The earliest arrival over the last LEAD_WINDOW_S, kept per second: the phone's clock and the route move it
        let second = now as i64;
        match self.leads.back_mut() {
            Some(last) if last.0 == second => last.1 = last.1.min(lead),
            _ => self.leads.push_back((second, lead)),
        }
        while self.leads.front().is_some_and(|l| l.0 <= second - LEAD_WINDOW_S) {
            self.leads.pop_front();
        }
        self.earliest = self.leads.iter().map(|l| l.1).fold(f64::INFINITY, f64::min);
        let dt = if self.last_arrival != 0.0 { (now - self.last_arrival).max(0.0) } else { 0.0 };
        self.last_arrival = now;
        if !self.adaptive {
            return;
        }
        let ms = RATE as f64 / 1000.0;
        // One stall too long to wait out says nothing about how long to wait, and neither does what comes in right behind it
        let (late, most) = (lead - self.earliest, (MAX_TARGET_MS as i64 * RATE as i64 / 1000 - self.base) as f64);
        if late > most {
            self.stall.1 = if self.stall.0 || now - self.stall.2 < 0.5 { self.stall.1 } else { now - self.stall.2 < STALL_AGAIN_S };
            self.stall = (true, self.stall.1, now);
        } else if late < 2.0 * self.base as f64 {
            self.stall.0 = false;
        }
        self.late = (if self.stall.0 && !self.stall.1 { 0.0 } else { late.min(most) }).max(self.late * (-dt / LATE_FORGET_S).exp());
        self.late_kept = self.late.min(LATE_KEPT_MS * ms).max(self.late_kept * (-dt / LATE_KEPT_S).exp());
        self.target = (self.base as f64 + self.late.max(self.late_kept)).min(MAX_TARGET_MS as f64 * ms) as i64;
    }

    fn fill(&self) -> f64 {
        self.buf.len() as f64 - self.pos
    }

    /// How long the sample to be read next has been waiting, against one that came as early as they do. Never more than what's here: a source that
    /// doesn't count its samples only looks late after a gap.
    fn waited(&self, now: f64) -> f64 {
        (now * RATE as f64 - self.earliest - self.first as f64 - self.pos).min(self.fill())
    }

    /// m samples of audio, with whatever is missing covered.
    pub fn pop(&mut self, m: usize) -> Vec<i16> {
        let now = (self.clock)();
        let idle = now - std::mem::replace(&mut self.last_pop, now);
        let target = self.target as f64;
        self.has_audio = false;
        if idle > 0.2 && self.waited(now) > target {
            // Nobody listened for a while: go on live
            self.pos += (self.waited(now) - target).min(self.fill());
            self.avg = target;
            self.cover.get_or_insert_with(Cover::default);
        }
        if self.waiting && self.waited(now) >= target && self.fill() >= (m + EDGE) as f64 {
            self.waiting = false;
            // What's missing was already covered while it was dry
            if let Some(h) = self.hole_at(self.pos) {
                self.pos += ((h.1 - self.first) as f64 + EDGE as f64 - self.pos).min(self.dry as f64).max(0.0);
            }
            self.dry = 0;
            self.avg = self.waited(now);
        }
        let ratio = self.steer(m, now);
        let mut out: Vec<f32> = Vec::with_capacity(m);
        let mut covered = 0;
        while out.len() < m {
            let need = m - out.len();
            if self.waiting {
                out.extend(self.covering().take(need));
                self.dry += need as i64;
                covered += need;
            } else if let Some(h) = self.hole_at(self.pos) {
                let k = need.min(((h.1 - self.first) as f64 + EDGE as f64 - self.pos).ceil() as usize);
                let piece: Vec<f32> = self.covering().take(k).collect();
                self.hear(&piece);
                out.extend(piece);
                self.pos += k as f64;
                covered += k;
            } else {
                let end = self.holes.iter().map(|h| h.0 - self.first).find(|&f| f as f64 > self.pos).unwrap_or(self.buf.len() as i64) as f64 - EDGE as f64;
                let k = (((end - self.pos) / ratio).ceil().max(0.0) as usize).min(need);
                if k == 0 {
                    if self.holes.iter().any(|h| (h.0 - self.first) as f64 > self.pos) {
                        self.pos = end + 0.001; // the last samples before a hole can't be read between
                        continue;
                    }
                    self.ran_dry += 1;
                    self.waiting = true;
                    continue;
                }
                let mut piece = self.read(self.pos, ratio, k);
                self.uncover(&mut piece);
                self.hear(&piece);
                out.extend(piece);
                self.pos += ratio * k as f64;
            }
        }
        self.has_audio = covered == 0;
        self.covered += covered as u64;
        if covered == 0 {
            let level = rms(&out);
            if level >= 1.0 {
                self.floor = level.min(self.floor * floor_rise()); // exact silence is a muted phone and not the room, and nothing would lift the floor off zero
            }
            self.loud = level.max(self.loud / floor_rise());
            self.hushed = if level < self.hush_limit() { self.hushed + m } else { 0 };
        } else {
            self.hushed = 0;
        }
        self.forget();
        out.iter().map(|&v| v.round_ties_even().clamp(-32768.0, FULL_SCALE) as i16).collect()
    }

    /// The hole the sample at p can't be read for.
    fn hole_at(&self, p: f64) -> Option<(i64, i64)> {
        let edge = EDGE as f64;
        self.holes.iter().copied().find(|h| p >= (h.0 - self.first) as f64 - edge && p < (h.1 - self.first) as f64 + edge)
    }

    fn covering(&mut self) -> impl Iterator<Item = f32> + '_ {
        if self.cover.as_ref().is_none_or(|c| c.faded > 0) {
            self.cover = Some(Cover::of(&self.heard));
        }
        let cover = self.cover.as_mut().expect("just set");
        std::iter::from_fn(move || Some(cover.next()))
    }

    /// Fades from the cover back into real audio.
    fn uncover(&mut self, piece: &mut [f32]) {
        let Some(cover) = self.cover.as_mut() else { return };
        for v in piece {
            let w = cover.faded as f32 / FADE as f32;
            *v = cover.next() * (1.0 - w) + *v * w;
            cover.faded += 1;
            if cover.faded >= FADE {
                self.cover = None;
                return;
            }
        }
    }

    fn hear(&mut self, piece: &[f32]) {
        self.heard.extend_from_slice(piece);
        let extra = self.heard.len().saturating_sub(BEHIND);
        self.heard.drain(..extra);
    }

    /// The speed to play the next m samples at; further off target it also moves the read position by a whole period.
    fn steer(&mut self, m: usize, now: f64) -> f64 {
        if self.waiting {
            return 1.0;
        }
        self.avg += (self.waited(now) - self.avg) * (m as f64 / (AVERAGE_S * RATE as f64)).min(1.0);
        self.rest -= m as i64;
        let over = self.avg - self.target as f64;
        let off = over.abs() * 1000.0 / RATE as f64;
        let calm = self.cover.is_none();
        if self.hushed >= PAUSE_MS * RATE / 1000 {
            let wrong = calm && off > if over > 0.0 { OFF_MS } else { SHORT_MS };
            if wrong && !self.change_pause(over) {
                self.talked += m; // too short to help, as between the beats of music
                return 1.0;
            }
            self.talked = 0;
            if calm && !wrong && self.pos.fract() != 0.0 {
                self.pos = self.pos.round(); // back on the samples themselves
            }
            return 1.0;
        }
        self.talked += m;
        if (self.talked as f64) < NO_PAUSE_S * RATE as f64 || off < ALOUD_MS {
            return 1.0;
        }
        if off > JUMP_MS && self.rest <= 0 && calm {
            self.jump(over);
        }
        1.0 + (over * SKEW_PER_SAMPLE).clamp(-MAX_SKEW, MAX_SKEW)
    }

    /// Takes `over` samples out of the pause being heard, or puts them in, as far as the pause goes. False when that's nowhere.
    fn change_pause(&mut self, over: f64) -> bool {
        let at = self.pos.round() as usize;
        let step = if over > 0.0 {
            let limit = self.hush_limit();
            let hole = self.holes.iter().map(|h| (h.0 - self.first - EDGE as i64).max(0) as usize).find(|&h| h > at).unwrap_or(usize::MAX);
            let end = self.buf.len().min(hole);
            let quiet = self.buf[at.min(end)..end].as_chunks::<FADE>().0.iter().take_while(|c| rms(*c) < limit).count() * FADE;
            // Words that go on are only kept away from when they can be seen: a shallow buffer doesn't reach that far
            let kept = if end - at.min(end) - quiet >= FADE { PAUSE_KEPT_MS * RATE / 1000 } else { FADE + 2 * EDGE };
            (over as i64).min(quiet as i64 - kept as i64)
        } else {
            -(-over as i64).min(self.hushed.min(at.saturating_sub(EDGE)).min(BEHIND - 2 * EDGE) as i64 - FADE as i64)
        };
        if step.abs() < (RATE / 1000) as i64 || (step > 0) != (over > 0.0) || at + FADE + 2 * EDGE > self.buf.len() {
            return false;
        }
        self.go(at as f64 + step as f64);
        true
    }

    /// Goes on reading from `to`: the old place fades out for as long as the new one fades in.
    fn go(&mut self, to: f64) {
        let old = self.read(self.pos, 1.0, FADE);
        self.cover = Some(Cover { period: old, said: 0, faded: 0 });
        self.avg -= to - self.pos;
        self.pos = to;
    }

    /// Cuts (over > 0) or repeats a period, or as much of a pause as there is, and fades across.
    fn jump(&mut self, over: f64) {
        let at = self.pos as usize;
        if at < BEHIND {
            return; // a period was repeated a moment ago
        }
        let ahead = self.buf.len().saturating_sub(at + COMPARED + FADE + 2 * EDGE);
        if ahead < LAGS.1 || self.holes.iter().any(|h| h.0 - self.first < (at + BEHIND + FADE) as i64) {
            return;
        }
        let (lag, alike) = best_lag(&self.buf, at, over < 0.0);
        if alike < ALIKE {
            return;
        }
        self.go(self.pos + if over > 0.0 { lag as f64 } else { -(lag as f64) });
        self.rest = (lag as f64 / JUMP_SPEED) as i64;
    }

    /// The RMS a quiet moment stays under: near the room's own noise, and never as loud as speech.
    /// Under this it's a pause and not a soft "s" or "f": near the room's own noise, or 30 dB under the voice.
    fn hush_limit(&self) -> f64 {
        self.quiet_limit().min(self.loud / 30.0).max(self.floor * 1.6)
    }

    pub fn quiet_limit(&self) -> f64 {
        dbfs(QUIET_MAX_DBFS).min(dbfs(QUIET_DBFS).max(self.floor * 2.0))
    }

    /// k samples from p on, ratio apart.
    fn read(&self, p: f64, ratio: f64, k: usize) -> Vec<f32> {
        (0..k).map(|i| {
            let a = p + ratio * i as f64;
            let (whole, part) = (a as usize, a.fract() * 64.0);
            let (w0, w1, t) = (&BETWEEN[part as usize], &BETWEEN[part as usize + 1], part.fract() as f32);
            let from = (whole + 1).saturating_sub(EDGE);
            self.buf[from..].iter().zip(w0.iter().zip(w1)).map(|(x, (a, b))| x * (a + (b - a) * t)).sum()
        }).collect()
    }

    pub fn buffered_ms(&self) -> i64 {
        self.fill() as i64 * 1000 / RATE as i64
    }

    pub fn target_ms(&self) -> i64 {
        self.target * 1000 / RATE as i64
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub fn biggest_step(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    /// A phone sending 10 ms pieces of a sound and an output taking 10 ms at a time, on a clock of the test's own.
    struct Rig {
        jb: JitterBuffer,
        now: Arc<Mutex<f64>>,
        sound: fn(i64) -> f64,
        sent: i64,
        out: Vec<f32>,
        fills: Vec<i64>,
    }

    fn voice(i: i64) -> f64 {
        // A hum of 140 Hz with overtones, about as loud as speech
        let t = i as f64 / RATE as f64 * std::f64::consts::TAU;
        5000.0 * (140.0 * t).sin() + 2500.0 * (280.0 * t).sin() + 1200.0 * (700.0 * t).sin()
    }

    /// Words of 700 ms with 200 ms between them, in a room that isn't quite silent.
    fn talk(i: i64) -> f64 {
        let at = i.rem_euclid(43_200);
        let edge = (at.min(33_600 - at) as f64 / 480.0).clamp(0.0, 1.0);
        voice(i) * edge + ((i * 7919) % 41 - 20) as f64
    }

    fn rig(sound: fn(i64) -> f64) -> Rig {
        let now = Arc::new(Mutex::new(100.0));
        let clock = now.clone();
        Rig { jb: JitterBuffer::new(TARGET_MS, Box::new(move || *clock.lock().unwrap()), true), now, sound, sent: 0, out: Vec::new(), fills: Vec::new() }
    }

    impl Rig {
        fn piece(&mut self, n: i64) {
            let data: Vec<u8> = (n * CHUNK as i64..(n + 1) * CHUNK as i64).flat_map(|i| ((self.sound)(i) as i16).to_le_bytes()).collect();
            self.jb.push(&data, Some(n * CHUNK as i64));
        }

        fn pop(&mut self) {
            let got = self.jb.pop(CHUNK);
            self.out.extend(got.iter().map(|&v| v as f32));
            self.fills.push(self.jb.buffered_ms());
        }

        /// Ticks of 10 ms; `comes` says which piece numbers arrive in this one, given the number recorded just now.
        fn run(&mut self, ticks: i64, comes: impl Fn(i64) -> Vec<i64>) {
            for _ in 0..ticks {
                *self.now.lock().unwrap() += 0.01;
                for n in comes(self.sent) {
                    self.piece(n);
                }
                self.sent += 1;
                self.pop();
            }
        }

        fn last(&self, ms: usize) -> &[f32] {
            &self.out[self.out.len() - ms * RATE / 1000..]
        }
    }

    #[test]
    fn a_steady_link_plays_every_sample_soon_and_as_it_was() {
        let mut r = rig(voice);
        r.run(500, |n| vec![n]);
        assert!(r.fills.iter().all(|&f| f <= 20), "{:?}", r.fills.last());
        let silent = r.out.chunks(CHUNK).take_while(|c| c.iter().all(|&v| v == 0.0)).count();
        assert_eq!((r.jb.ran_dry, r.jb.covered as usize / CHUNK, silent), (0, silent, 2)); // only the start was covered
        assert!(biggest_step(&r.out) < 400.0); // no clicks, at the start either
        let behind = (0..4800).find(|b| (0..480).all(|i| r.out[96_000 + i] == voice((96_000 + i) as i64 - b).trunc() as f32)).expect("the sound itself");
        assert!((48_000..r.out.len() as i64).all(|i| r.out[i as usize] == voice(i - behind).trunc() as f32), "something touched it");
    }

    /// How much of every word that began in `from` and later came out exactly as it was said.
    fn whole_words(r: &Rig, from: i64) -> Vec<bool> {
        let words = from / 43_200 + 1..r.sent * CHUNK as i64 / 43_200 - 1;
        words.map(|w| {
            let said: Vec<f32> = (w * 43_200 + 600..w * 43_200 + 33_000).map(|i| talk(i).trunc() as f32).collect();
            (-3_000..60_000).any(|late| r.out.get((w * 43_200 + 600 + late) as usize..).is_some_and(|o| o.len() >= said.len() && o[..100] == said[..100] && o[..said.len()] == said))
        }).collect()
    }

    #[test]
    fn a_stall_is_caught_up_with_in_the_pauses_and_leaves_every_word_as_it_was() {
        let mut r = rig(talk);
        r.run(300, |n| vec![n]);
        r.run(50, |_| vec![]);
        r.run(1, |n| (n - 50..=n).collect());
        assert!(r.fills.last().unwrap() > &450, "what came late is thrown away");
        let after = r.sent * CHUNK as i64;
        r.run(700, |n| vec![n]);
        assert!(r.fills.last().unwrap() < &40, "still {} ms behind", r.fills.last().unwrap());
        let whole = whole_words(&r, after - 24_000);
        assert!(whole.len() > 5 && whole.iter().all(|&w| w), "{whole:?}");
        assert!(biggest_step(r.last(7000)) < 700.0);
    }

    #[test]
    fn a_noisy_room_still_has_pauses_after_the_phone_was_muted() {
        let mut r = rig(|i| if i < 96_000 { 0.0 } else { talk(i) + ((i * 7919) % 1201 - 600) as f64 });
        r.run(600, |n| vec![n]);
        r.run(50, |_| vec![]);
        r.run(1, |n| (n - 50..=n).collect());
        assert!(r.fills.last().unwrap() > &450);
        r.run(700, |n| vec![n]);
        assert!(r.fills.last().unwrap() < &40, "still {} ms behind", r.fills.last().unwrap());
    }

    /// How far off the phones' clocks are here, in millionths: five times a real one's, so what takes a real one five minutes takes one.
    const OFF: f64 = 500.0;

    #[test]
    fn a_phone_whose_clock_is_off_is_followed_in_the_pauses() {
        let mut r = rig(talk);
        for tick in 0..6_000i64 {
            *r.now.lock().unwrap() += 0.01;
            while r.sent as f64 <= tick as f64 * (1.0 + OFF / 1e6) {
                r.piece(r.sent);
                r.sent += 1;
            }
            r.pop();
        }
        assert_eq!(r.jb.ran_dry, 0);
        assert!(r.fills[500..].iter().all(|&f| f < 35));
        let whole = whole_words(&r, 48_000);
        let hurt: Vec<usize> = (0..whole.len()).filter(|&w| !whole[w]).collect();
        assert!(hurt.is_empty(), "{hurt:?} of {}", whole.len());
    }

    #[test]
    fn a_phone_whose_clock_is_slow_never_runs_the_buffer_dry() {
        // It took 40 s each time, so 90 s have two of them
        let mut r = rig(talk);
        let mut start = 0;
        // Each piece comes 10 ms and 5 µs after the last one, whenever the output asks
        let next = |sent: i64| 100.003 + sent as f64 * 0.01 * (1.0 + OFF / 1e6);
        for tick in 0..9_000 {
            let now = 100.0 + tick as f64 * 0.01;
            while next(r.sent) <= now {
                *r.now.lock().unwrap() = next(r.sent);
                r.piece(r.sent);
                r.sent += 1;
            }
            *r.now.lock().unwrap() = now;
            r.pop();
            if tick == 100 {
                start = r.jb.covered;
            }
        }
        assert_eq!((r.jb.ran_dry, r.jb.covered), (0, start)); // only the start was covered
        assert!(r.fills[500..].iter().all(|&f| f < 35));
    }

    #[test]
    fn a_lost_piece_is_covered_by_the_voice_going_on() {
        let mut r = rig(voice);
        r.run(300, |n| vec![n]);
        let before = r.jb.covered;
        r.run(100, |n| if n == 320 { vec![] } else { vec![n] });
        assert_eq!((r.jb.ran_dry, (r.jb.covered - before) / CHUNK as u64), (0, 1));
        assert!(biggest_step(r.last(1000)) < 600.0);
        assert!(r.last(1000).chunks(CHUNK).all(|c| rms(c) > 3000.0), "a dip where the piece was lost");
    }

    #[test]
    fn a_piece_that_comes_again_in_time_fills_its_place() {
        let mut r = rig(voice);
        // Pieces come unevenly first, so the buffer is deep enough to wait for one
        r.run(300, |n| if n % 40 < 3 { vec![] } else if n % 40 == 3 { (n - 3..=n).collect() } else { vec![n] });
        let before = r.jb.covered;
        r.run(30, |n| match n { 310 => vec![], 312 => vec![312, 310], _ => vec![n] });
        assert_eq!(r.jb.covered, before);
    }

    #[test]
    fn a_long_gap_fades_out_and_music_behind_it_is_caught_up_with_slowly() {
        let mut r = rig(voice);
        r.run(300, |n| vec![n]);
        r.run(50, |_| vec![]);
        assert!(r.last(300).iter().all(|&v| v == 0.0) && biggest_step(r.last(500)) < 600.0);
        assert_eq!(r.jb.ran_dry, 1);
        r.run(1, |n| (n - 50..=n).collect()); // the stall is over: it all comes at once
        assert!(r.fills.last().unwrap() > &450, "what came late is thrown away");
        r.run(2000, |n| vec![n]); // a sound that never pauses: only a little faster
        assert!(r.fills.last().unwrap() < &50, "still {} ms behind", r.fills.last().unwrap());
        assert!(biggest_step(r.last(20_000)) < 700.0, "{}", biggest_step(r.last(20_000)));
        assert!(r.jb.target_ms() < 40, "one long stall made the delay {} ms", r.jb.target_ms());
    }

    /// A beat of 67 ms with 67 ms of a quiet room after it, over and over.
    fn beat(i: i64) -> f64 {
        let at = i.rem_euclid(6_400);
        let edge = (at.min(3_200 - at) as f64 / 48.0).clamp(0.0, 1.0);
        voice(i) * edge + ((i * 7919) % 41 - 20) as f64
    }

    #[test]
    fn a_beat_whose_pauses_are_too_short_to_cut_is_caught_up_with_too() {
        let mut r = rig(beat);
        r.run(300, |n| vec![n]);
        r.run(35, |_| vec![]);
        r.run(1, |n| (n - 35..=n).collect());
        assert!(r.fills.last().unwrap() > &300, "what came late is thrown away");
        r.run(2000, |n| vec![n]);
        assert!(r.fills.last().unwrap() < &50, "still {} ms behind", r.fills.last().unwrap());
        assert!(biggest_step(r.last(20_000)) < 700.0, "{}", biggest_step(r.last(20_000)));
    }

    #[test]
    fn a_link_that_keeps_holding_audio_up_gets_a_deeper_buffer_and_loses_it_again() {
        let mut r = rig(voice);
        r.run(1000, |n| if n % 100 < 8 { vec![] } else if n % 100 == 8 { (n - 8..=n).collect() } else { vec![n] });
        let dry = r.jb.ran_dry;
        assert!((85..=110).contains(&r.jb.target_ms()), "{}", r.jb.target_ms());
        r.run(1000, |n| if n % 100 < 8 { vec![] } else if n % 100 == 8 { (n - 8..=n).collect() } else { vec![n] });
        assert_eq!(r.jb.ran_dry, dry);
        r.run(4000, |n| vec![n]);
        assert!(r.jb.target_ms() < 30 && r.fills.last().unwrap() < &40);
        r.run(8000, |n| vec![n]);
        assert!(r.jb.target_ms() < 20 && r.fills.last().unwrap() < &30);
    }

    #[test]
    fn a_lost_piece_that_is_sent_again_is_only_missed_the_first_time() {
        let mut r = rig(talk);
        let one_lost = |n: i64| if n % 2000 == 1000 { vec![] } else if n % 2000 == 1002 { vec![n - 2, n - 1, n] } else { vec![n] };
        r.run(1500, one_lost);
        let covered = r.jb.covered;
        r.run(10_000, one_lost);
        assert_eq!(r.jb.covered, covered);
        assert!(r.jb.target_ms() < 35, "{}", r.jb.target_ms());
    }

    #[test]
    fn a_tone_from_a_phone_whose_clock_runs_fast_or_slow_is_followed_without_a_jump() {
        // Unfollowed, half a minute of it is a buffer run dry and a minute one that is 40 ms behind
        for ppm in [OFF, -OFF] {
            let mut r = rig(|i| 8000.0 * (i as f64 * 997.0 / RATE as f64 * std::f64::consts::TAU).sin());
            for tick in 0..6_500i64 {
                *r.now.lock().unwrap() += 0.01;
                while r.sent as f64 <= tick as f64 * (1.0 + ppm / 1e6) {
                    r.piece(r.sent);
                    r.sent += 1;
                }
                r.pop();
            }
            assert_eq!(r.jb.ran_dry, 0);
            assert!(r.fills[500..].iter().all(|&f| f < 40));
            assert!(biggest_step(r.last(60_000)) < 1100.0); // the tone's own steepest is 1040
        }
    }

    #[test]
    fn sound_that_breaks_off_right_after_it_began_fades_out() {
        for begun in 1..5 {
            let mut r = rig(|_| 8000.0);
            while r.out.iter().filter(|&&v| v == 8000.0).count() < begun * CHUNK / 2 {
                r.run(1, |n| vec![n]);
            }
            r.run(30, |_| vec![]);
            assert!(biggest_step(&r.out) < 100.0 && r.last(100).iter().all(|&v| v == 0.0), "{begun}: {}", biggest_step(&r.out));
        }
    }

    #[test]
    fn someone_who_starts_to_listen_late_hears_it_live() {
        let mut r = rig(voice);
        r.run(100, |n| vec![n]);
        for _ in 0..3000 {
            *r.now.lock().unwrap() += 0.01;
            r.piece(r.sent);
            r.sent += 1;
        }
        assert!(r.jb.buffered_ms() <= (MAX_BACKLOG_MS + MAX_TARGET_MS) as i64);
        r.run(5, |n| vec![n]);
        assert!(r.fills.last().unwrap() < &30);
        assert!(biggest_step(r.last(50)) < 600.0);
    }

    #[test]
    fn another_connection_to_the_same_phone_goes_on_at_the_same_sample() {
        let mut r = rig(voice);
        r.run(300, |n| vec![n]);
        let before = r.jb.covered;
        r.jb.new_feed();
        r.run(100, |n| if n == 300 { vec![299, 300] } else { vec![n] }); // the new one starts with a piece the old one gave already
        assert_eq!((r.jb.ran_dry, r.jb.covered), (0, before));
        assert!(biggest_step(r.last(1500)) < 400.0);
    }

    #[test]
    fn a_source_that_counts_anew_or_not_at_all_fades_across() {
        let mut r = rig(voice);
        r.run(300, |n| vec![n]);
        r.jb.new_feed();
        r.sent += 100_000;
        r.run(100, |n| vec![n]);
        assert!(biggest_step(r.last(1500)) < 700.0 && r.last(500).chunks(CHUNK).all(|c| rms(c) > 3000.0));
        let mut jb = JitterBuffer::default();
        jb.push(&[1, 0, 2, 0, 3], None); // a read that ends in the middle of a sample
        jb.push(&[0, 4, 0], None);
        assert_eq!(jb.buf[jb.buf.len() - 4..].len(), 4);
        assert_eq!(jb.buffered_ms(), 0);
        assert!(jb.odd.is_empty());
    }
}
