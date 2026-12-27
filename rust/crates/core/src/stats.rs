//! How streams are doing, as numbers: what arrived, was decoded and went out, what was dropped and why, how long each stage took, and what the
//! app costs. Each stream's worker counts into its own `SourceStats` (atomics only, nothing locked or allocated per frame), and once a second the
//! hub reads them into a `Snapshot` with the last minute of every series, which goes on the bus as `Event::StatsUpdated`. Measuring that costs
//! something per frame (every plugin's frame step) only runs while something asks for it with `Hub::want`, like `want_people` does for vision.

use crate::balance::{Balance, Place, Why};
use crate::effort::{Effort, EffortSnapshot};
use crate::event::Event;
use crate::load::{AppWork, Load, Meter, PhoneSide, Work};
use crate::monitor::{Monitor, SystemReading};
use crate::perf::STAGES;
use crate::time::monotonic_ns;
use crate::BusSender;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

/// How many seconds of every series a snapshot holds.
pub const KEPT: usize = 60;
/// How often the hub makes a snapshot.
pub const EVERY_MS: u64 = 1000;
/// The computer's power saving is asked about every this many ticks of that.
const POWER_EVERY: u32 = 5;

const SECOND: u64 = 1_000_000_000;

// ── Why frames go missing ────────────────────────────────────────────────────

/// Why a frame never reached the virtual camera. Each is recorded where it happens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DropReason {
    /// The link lost it: UDP gave up on a frame that never came whole.
    LostOnLink,
    /// A newer frame had already gone out when it finished.
    Late,
    /// The decoder failed on it.
    DecoderFailed,
    /// Skipped on the way to the next keyframe after a loss.
    WaitingForKeyframe,
    /// Thinned out on purpose: a burst or a busy decoder, so the picture stays live instead of lagging.
    Paced,
    /// A plugin's frame step broke on it.
    StepFailed,
    /// Known to be gone, with nothing above to explain it.
    Unknown,
}

impl DropReason {
    pub const ALL: [DropReason; 7] = [
        DropReason::LostOnLink, DropReason::Late, DropReason::DecoderFailed, DropReason::WaitingForKeyframe,
        DropReason::Paced, DropReason::StepFailed, DropReason::Unknown,
    ];

    fn index(self) -> usize {
        self as usize
    }
}

/// How many frames were dropped for each reason.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Drops {
    pub lost_on_link: u64,
    pub late: u64,
    pub decoder_failed: u64,
    pub waiting_for_keyframe: u64,
    pub paced: u64,
    pub step_failed: u64,
    pub unknown: u64,
}

impl Drops {
    /// What was dropped since `earlier` (an older reading of the same totals).
    pub fn since(&self, earlier: &Drops) -> Drops {
        Drops {
            lost_on_link: self.lost_on_link.saturating_sub(earlier.lost_on_link),
            late: self.late.saturating_sub(earlier.late),
            decoder_failed: self.decoder_failed.saturating_sub(earlier.decoder_failed),
            waiting_for_keyframe: self.waiting_for_keyframe.saturating_sub(earlier.waiting_for_keyframe),
            paced: self.paced.saturating_sub(earlier.paced),
            step_failed: self.step_failed.saturating_sub(earlier.step_failed),
            unknown: self.unknown.saturating_sub(earlier.unknown),
        }
    }

    pub fn total(&self) -> u64 {
        self.lost_on_link + self.late + self.decoder_failed + self.waiting_for_keyframe + self.paced + self.step_failed + self.unknown
    }

    pub fn of(&self, reason: DropReason) -> u64 {
        match reason {
            DropReason::LostOnLink => self.lost_on_link,
            DropReason::Late => self.late,
            DropReason::DecoderFailed => self.decoder_failed,
            DropReason::WaitingForKeyframe => self.waiting_for_keyframe,
            DropReason::Paced => self.paced,
            DropReason::StepFailed => self.step_failed,
            DropReason::Unknown => self.unknown,
        }
    }

    fn from_counts(counts: [u64; 7]) -> Drops {
        Drops { lost_on_link: counts[0], late: counts[1], decoder_failed: counts[2], waiting_for_keyframe: counts[3], paced: counts[4], step_failed: counts[5], unknown: counts[6] }
    }
}

// ── Where the link goes ──────────────────────────────────────────────────────

/// Which way a stream reaches the computer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Route {
    #[default]
    Unknown,
    /// Over the cable, through an adb forward.
    Usb,
    /// Over the network: Wi-Fi, a cable to the router or Tailscale.
    Network,
    /// From this computer itself (a webcam, the Browser camera).
    Local,
}

/// How the video travels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    #[default]
    Unknown,
    Udp,
    Tcp,
    Local,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkInfo {
    pub route: Route,
    pub transport: Transport,
}

impl LinkInfo {
    /// From the video URL a phone session opens ("https://127.0.0.1:40001/v1/video.h264", loopback being an adb forward). A plugin's
    /// source reaches nothing outside this computer, whatever its URL says.
    pub fn of_url(url: &str, plugin_source: bool) -> LinkInfo {
        if plugin_source {
            return LinkInfo { route: Route::Local, transport: Transport::Local };
        }
        let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
        let authority = rest.split(['/', '?']).next().unwrap_or("");
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host = if let Some(v6) = host.strip_prefix('[') { v6.split(']').next().unwrap_or("") } else { host.split(':').next().unwrap_or("") };
        let route = match host {
            "" => Route::Unknown,
            "127.0.0.1" | "localhost" | "::1" => Route::Usb,
            _ => Route::Network,
        };
        let path = rest.split('?').next().unwrap_or("");
        let transport = if path.ends_with(".udp") {
            Transport::Udp
        } else if route == Route::Unknown {
            Transport::Unknown
        } else {
            Transport::Tcp
        };
        LinkInfo { route, transport }
    }
}

// ── Timing ───────────────────────────────────────────────────────────────────

/// How long something took over the last second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Timing {
    pub mean_ms: f32,
    pub max_ms: f32,
    pub count: u32,
}

/// One thing's times since it was last taken: three atomics, so any thread can add.
#[derive(Default)]
pub struct Timer {
    sum_us: AtomicU64,
    count: AtomicU32,
    max_us: AtomicU32,
}

impl Timer {
    pub const fn new() -> Timer {
        Timer { sum_us: AtomicU64::new(0), count: AtomicU32::new(0), max_us: AtomicU32::new(0) }
    }

    #[inline]
    pub fn add(&self, ns: u64) {
        let us = (ns / 1000).min(u32::MAX as u64) as u32;
        // Count last, and a take reads it first: a sample that is counted has its time in, though a sample landing mid-take can split between two takes
        self.max_us.fetch_max(us, Ordering::Release);
        self.sum_us.fetch_add(us as u64, Ordering::Release);
        self.count.fetch_add(1, Ordering::Release);
    }

    /// What was added since the last take, which starts it over.
    pub fn take(&self) -> Timing {
        let count = self.count.swap(0, Ordering::AcqRel);
        let sum = self.sum_us.swap(0, Ordering::AcqRel);
        let max = self.max_us.swap(0, Ordering::AcqRel);
        if count == 0 {
            return Timing::default();
        }
        // A sample added during the take can be in the sum and not yet in the count, which mustn't put the mean past the slowest
        let max_ms = max as f32 / 1000.0;
        Timing { mean_ms: ((sum as f64 / count as f64 / 1000.0) as f32).min(max_ms), max_ms, count }
    }
}

/// The vision models whose runs are timed, in the order `models` holds their timers.
const MODEL_NAMES: [&str; 3] = ["mask", "cutout", "people"];

#[cfg(not(test))]
fn models() -> &'static [Timer; 3] {
    static MODELS: [Timer; 3] = [Timer::new(), Timer::new(), Timer::new()];
    &MODELS
}

/// Every hub's snapshot empties them, so each test has its own.
#[cfg(test)]
fn models() -> &'static [Timer; 3] {
    thread_local! {
        static MODELS: &'static [Timer; 3] = Box::leak(Box::default());
    }
    MODELS.with(|models| *models)
}

/// A vision model ("mask", "cutout" or "people") took ns for one run; any other name is ignored. Always counted, three atomics a run.
pub fn note_model(name: &str, ns: u64) {
    if let Some(i) = MODEL_NAMES.iter().position(|n| *n == name) {
        models()[i].add(ns);
    }
}

/// Timers by name (a plugin's), made when the name first comes up and kept: whoever times looks its timer up once and keeps it.
pub struct Timers {
    on: Arc<AtomicBool>,
    list: Mutex<Vec<(String, Arc<Timer>)>>,
}

impl Timers {
    fn new(on: Arc<AtomicBool>) -> Timers {
        Timers { on, list: Mutex::new(Vec::new()) }
    }

    /// Whether anything asks for the expensive measuring right now (Hub::want). Checked once a frame, never held.
    #[inline]
    pub fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    pub fn timer(&self, name: &str) -> Arc<Timer> {
        let mut list = self.list.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((_, t)) = list.iter().find(|(n, _)| n == name) {
            return t.clone();
        }
        let timer = Arc::new(Timer::default());
        list.push((name.to_string(), timer.clone()));
        timer
    }

    /// Every timer that was added to, with what it saw since the last take.
    fn take_all(&self) -> Vec<NamedTiming> {
        let list = self.list.lock().unwrap_or_else(|p| p.into_inner());
        list.iter().map(|(name, t)| NamedTiming { name: name.clone(), timing: t.take() }).filter(|t| t.timing.count > 0).collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NamedTiming {
    pub name: String,
    pub timing: Timing,
}

// ── What a stream's threads count ────────────────────────────────────────────

#[derive(Default)]
struct StageAcc(Timer);

struct Meta {
    source_id: String,
    slot: u32,
    url: String,
    plugin_source: bool,
    target_fps: u32,
    /// The transport the feed says it uses when that isn't what its URL says (UDP that fell back to TCP).
    transport: Option<Transport>,
    /// What the phone last said about its connection and camera.
    phone: Option<PhoneSide>,
    /// It said so since the last reading.
    phone_fresh: bool,
}

const STEPS_UNKNOWN: u8 = 0;
const STEPS_ON_CARD: u8 = 1;
const STEPS_ON_CPU: u8 = 2;

const READ_UNKNOWN: u8 = 0;
const READ: u8 = 1;
const UNREAD: u8 = 2;

/// One stream's live numbers, written by its threads and read by the hub. Everything is a relaxed atomic.
pub struct SourceStats {
    started_ns: u64,
    received: AtomicU64,
    bytes: AtomicU64,
    decoded: AtomicU64,
    delivered: AtomicU64,
    repeated: AtomicU64,
    drops: [AtomicU64; 7],
    /// Time spent inside the decoder, with no wait for the feed in it.
    decoder_busy_ns: AtomicU64,
    /// Time the steps thread spent on pictures from taking one to handing it over, and how many.
    steps_busy: Timer,
    /// When the newest picture came in from the feed (0: none yet), how far apart they should be, and the time lost to longer gaps so far.
    arrived_at_ns: AtomicU64,
    pace_ns: AtomicU64,
    paused_ns: AtomicU64,
    /// The biggest picture's bytes since the last reading.
    biggest: AtomicU64,
    /// No picture has come since the start or since the connection dropped.
    away: AtomicBool,
    /// Whether the decoder is the graphics card's.
    decoder_on_card: AtomicBool,
    /// Whether it's the processor's and reads H.265.
    h265_on_processor: AtomicBool,
    stages: [StageAcc; STAGES.len()],
    /// Meta's target_fps, for the frame path to read without the lock.
    fps: AtomicU32,
    /// Where this stream's frame steps that can run either way ran last: STEPS_UNKNOWN, STEPS_ON_CARD or STEPS_ON_CPU.
    steps_on: AtomicU8,
    /// Whether an app reads this stream's camera: READ_UNKNOWN, READ or UNREAD.
    read: AtomicU8,
    steps: Timers,
    /// Goes up whenever this stream's frame steps change.
    steps_epoch: AtomicU64,
    meta: Mutex<Meta>,
}

impl SourceStats {
    fn new(source_id: &str, slot: u32, detailed: Arc<AtomicBool>) -> SourceStats {
        SourceStats {
            started_ns: monotonic_ns(),
            received: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            decoded: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            repeated: AtomicU64::new(0),
            drops: [const { AtomicU64::new(0) }; 7],
            decoder_busy_ns: AtomicU64::new(0),
            steps_busy: Timer::new(),
            arrived_at_ns: AtomicU64::new(0),
            pace_ns: AtomicU64::new(0),
            paused_ns: AtomicU64::new(0),
            biggest: AtomicU64::new(0),
            away: AtomicBool::new(true),
            decoder_on_card: AtomicBool::new(false),
            h265_on_processor: AtomicBool::new(false),
            stages: std::array::from_fn(|_| StageAcc::default()),
            fps: AtomicU32::new(0),
            steps_on: AtomicU8::new(STEPS_UNKNOWN),
            read: AtomicU8::new(READ_UNKNOWN),
            steps: Timers::new(detailed),
            steps_epoch: AtomicU64::new(0),
            meta: Mutex::new(Meta { source_id: source_id.into(), slot, url: String::new(), plugin_source: false, target_fps: 0, transport: None, phone: None, phone_fresh: false }),
        }
    }

    /// Numbers that belong to no hub, for a test of what counts into them.
    pub fn detached() -> SourceStats {
        SourceStats::new("", 0, Arc::new(AtomicBool::new(false)))
    }

    /// Frames came in from the feed, with the bytes behind them (a frame the decoder skipped to keep up counts too).
    #[inline]
    pub fn received(&self, frames: u64, bytes: u64) {
        self.away.store(false, Ordering::Relaxed);
        self.received.fetch_add(frames, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    /// The connection dropped: the stream has no load until pictures come again, and the gap isn't counted as a pause.
    pub fn dropped_off(&self) {
        self.away.store(true, Ordering::Relaxed);
        self.arrived_at_ns.store(0, Ordering::Relaxed);
    }

    /// Whether no picture has come since the start or since the connection dropped.
    pub fn is_away(&self) -> bool {
        self.away.load(Ordering::Relaxed)
    }

    /// The steps thread had a picture for this long, everything it does with one included.
    #[inline]
    pub fn steps_busy(&self, ns: u64) {
        self.steps_busy.add(ns);
    }

    /// A picture began to come in from the feed at now_ns, before anything on this computer had it. The one before it had this many bytes.
    fn arrived(&self, now_ns: u64, bytes: u64) {
        self.biggest.fetch_max(bytes, Ordering::Relaxed);
        let last = self.arrived_at_ns.swap(now_ns, Ordering::Relaxed);
        if last > 0 {
            self.paused_ns.fetch_add(self.pause(now_ns.saturating_sub(last)), Ordering::Relaxed);
        }
    }

    /// How much of a gap between two pictures is longer than the stream's pace: 0 up to twice the pace, since a picture is often a little early or late.
    fn pause(&self, gap_ns: u64) -> u64 {
        let pace = self.pace_ns.load(Ordering::Relaxed);
        if pace == 0 || gap_ns <= 2 * pace { 0 } else { gap_ns - pace }
    }

    /// How long ago the newest picture came in, 0 before the first.
    fn waiting(&self, now_ns: u64) -> u64 {
        let last = self.arrived_at_ns.load(Ordering::Relaxed);
        if last > 0 { now_ns.saturating_sub(last) } else { 0 }
    }

    /// The time lost to pauses up to now_ns, the one going on included.
    fn paused_until(&self, now_ns: u64) -> u64 {
        self.paused_ns.load(Ordering::Relaxed) + self.pause(self.waiting(now_ns))
    }

    /// The decoder finished this many frames.
    #[inline]
    pub fn decoded(&self, frames: u64) {
        self.decoded.fetch_add(frames, Ordering::Relaxed);
    }

    /// This stream's frame steps changed, which changes how many frames get through.
    pub fn steps_changed(&self) {
        self.steps_epoch.fetch_add(1, Ordering::Relaxed);
    }

    /// A new frame went to the virtual camera.
    #[inline]
    pub fn delivered(&self) {
        self.delivered.fetch_add(1, Ordering::Relaxed);
    }

    /// The last frame went to the virtual camera again, because no new one came in time.
    #[inline]
    pub fn repeated(&self) {
        self.repeated.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn dropped(&self, reason: DropReason, frames: u64) {
        self.drops[reason.index()].fetch_add(frames, Ordering::Relaxed);
    }

    /// A stage (a name from perf::STAGES, by its index) took this long on one of this stream's threads.
    #[inline]
    fn stage(&self, index: usize, ns: u64) {
        self.stages[index].0.add(ns);
    }

    /// The timers of each plugin's frame step, which the pipeline fills while Timers::on.
    pub fn steps(&self) -> &Timers {
        &self.steps
    }

    /// Where the stream is reading from and the rate it's meant to keep (both change mid-stream).
    pub fn set_link(&self, url: &str, plugin_source: bool) {
        let mut meta = self.meta.lock().unwrap_or_else(|p| p.into_inner());
        meta.url = url.into();
        meta.plugin_source = plugin_source;
        meta.transport = None;
    }

    /// It goes to another virtual camera from now on.
    pub fn set_slot(&self, slot: u32) {
        self.meta.lock().unwrap_or_else(|p| p.into_inner()).slot = slot;
    }

    pub fn set_target_fps(&self, fps: u32) {
        self.meta.lock().unwrap_or_else(|p| p.into_inner()).target_fps = fps;
        self.fps.store(fps, Ordering::Relaxed);
    }

    /// Where this stream's frame steps that can run either way ran on its last frame.
    pub fn set_steps_on_card(&self, on_card: bool) {
        self.steps_on.store(if on_card { STEPS_ON_CARD } else { STEPS_ON_CPU }, Ordering::Relaxed);
    }

    /// Whether an app reads this stream's camera, None where that can't be told.
    pub fn set_camera_read(&self, read: Option<bool>) {
        self.read.store(read.map_or(READ_UNKNOWN, |read| if read { READ } else { UNREAD }), Ordering::Relaxed);
    }

    /// The rate the stream is meant to keep, 0 before it is set.
    pub fn target_fps(&self) -> u32 {
        self.fps.load(Ordering::Relaxed)
    }

    /// What has been counted since the stream started.
    pub fn totals(&self) -> Counts {
        Counts {
            received: self.received.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            decoded: self.decoded.load(Ordering::Relaxed),
            delivered: self.delivered.load(Ordering::Relaxed),
            repeated: self.repeated.load(Ordering::Relaxed),
        }
    }

    /// What went missing since the stream started, by why.
    pub fn drops(&self) -> Drops {
        Drops::from_counts(self.drop_counts())
    }

    fn drop_counts(&self) -> [u64; 7] {
        std::array::from_fn(|i| self.drops[i].load(Ordering::Relaxed))
    }
}

thread_local! {
    static BOUND: RefCell<Option<Arc<SourceStats>>> = const { RefCell::new(None) };
}

/// Puts a stream's numbers on the thread that makes them while it lives, so stage times (perf::record) and drops further down (the link's) are
/// counted for that stream without every call between carrying it.
pub struct Bound {
    before: Option<Arc<SourceStats>>,
}

pub fn bind(stats: &Arc<SourceStats>) -> Bound {
    Bound { before: BOUND.with(|b| b.borrow_mut().replace(stats.clone())) }
}

impl Drop for Bound {
    fn drop(&mut self) {
        let before = self.before.take();
        let _ = BOUND.try_with(|b| *b.borrow_mut() = before);
    }
}

/// The stream this thread is counting for, for a thread it starts that should count for the same one.
pub fn current() -> Option<Arc<SourceStats>> {
    BOUND.try_with(|b| b.borrow().clone()).ok().flatten()
}

fn with_current(f: impl FnOnce(&SourceStats)) {
    let _ = BOUND.try_with(|b| {
        if let Ok(b) = b.try_borrow() {
            if let Some(stats) = b.as_deref() {
                f(stats);
            }
        }
    });
}

/// A stage took ns on this thread (perf::record calls this).
#[inline]
pub(crate) fn note_stage(index: usize, ns: u64) {
    with_current(|s| s.stage(index, ns));
}

/// The decoder finished this many frames on this thread's stream.
pub fn note_decoded(frames: u64) {
    with_current(|s| s.decoded(frames));
}

/// Whether this thread's stream is decoded on the graphics card now and whether it's in H.265.
pub fn note_decoder_place(on_card: bool, h265: bool) {
    with_current(|s| {
        s.decoder_on_card.store(on_card, Ordering::Relaxed);
        s.h265_on_processor.store(h265 && !on_card, Ordering::Relaxed);
    });
}

/// The decoder worked this long on this thread's stream, the wait for more to decode left out.
pub fn note_decoder_busy(ns: u64) {
    with_current(|s| {
        s.decoder_busy_ns.fetch_add(ns, Ordering::Relaxed);
    });
}

/// A picture began to come in from this thread's stream's feed, after one of this many bytes.
pub fn note_arrival(bytes: u64) {
    with_current(|s| s.arrived(monotonic_ns(), bytes));
}

/// How many new frames this thread's stream has sent to the virtual camera so far, or None on a thread no stream is bound to.
pub fn delivered_total() -> Option<u64> {
    BOUND.try_with(|b| b.try_borrow().ok().and_then(|b| b.as_deref().map(|s| s.delivered.load(Ordering::Relaxed)))).ok().flatten()
}

/// How many times this thread's stream's frame steps have changed, or None on a thread no stream is bound to.
pub fn steps_epoch() -> Option<u64> {
    BOUND.try_with(|b| b.try_borrow().ok().and_then(|b| b.as_deref().map(|s| s.steps_epoch.load(Ordering::Relaxed)))).ok().flatten()
}

/// The feed on this thread's stream carries its video this way now, whatever its URL said.
pub fn note_transport(transport: Transport) {
    with_current(|s| s.meta.lock().unwrap_or_else(|p| p.into_inner()).transport = Some(transport));
}

/// Frames dropped for reason on this thread's stream. Nothing happens on a thread no stream is bound to.
pub fn note_drop(reason: DropReason, frames: u64) {
    with_current(|s| s.dropped(reason, frames));
}

// ── Snapshots ────────────────────────────────────────────────────────────────

/// Frames and bytes since the stream started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counts {
    pub received: u64,
    pub bytes: u64,
    pub decoded: u64,
    pub delivered: u64,
    pub repeated: u64,
}

/// Over the last second.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    pub received_fps: f32,
    pub decoded_fps: f32,
    pub delivered_fps: f32,
    pub repeated_fps: f32,
    pub dropped_fps: f32,
    pub mbps: f32,
}

/// The last KEPT seconds of each number, oldest first, one value a second. A time is its slowest in that second, so a spike still shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceSeries {
    pub received_fps: Vec<f32>,
    pub decoded_fps: Vec<f32>,
    pub delivered_fps: Vec<f32>,
    pub repeated_fps: Vec<f32>,
    pub dropped_fps: Vec<f32>,
    pub mbps: Vec<f32>,
    pub decode_ms: Vec<f32>,
    /// The share of each second the decoder was at work, 0 to 1 (0 for a feed whose pictures are decoded side by side).
    #[serde(default)]
    pub decoder_busy: Vec<f32>,
    pub step_ms: Vec<f32>,
    pub camera_ms: Vec<f32>,
    /// The drop totals at the end of each of those seconds and of the one before, so what was dropped lately can be told from the whole run.
    #[serde(default)]
    pub drop_totals: Vec<Drops>,
}

/// A stream sheds more than this share of its frames when the computer is the slow part.
pub const SHED_BEHIND: f32 = 0.10;
/// A decoder at work for more than this share of the time has no room left.
const DECODER_FULL: f32 = 0.9;
/// A stream under this share of its rate is behind, as the worker's warning has it.
const RATE_BEHIND: f32 = 0.85;
/// How many seconds the decoder is judged over, so one late picture says nothing.
const DECODER_SECONDS: usize = 3;
/// A slow decoder has clear room again under this share of the time at work, or at this share of the rate.
const DECODER_ROOM: f32 = 0.8;
const RATE_KEPT: f32 = 0.95;

impl SourceSnapshot {
    /// The share of the last `seconds` seconds' frames that were thinned out because the next stage hadn't taken the one before (the frame steps or the
    /// decoder are the slow part), 0 to 1. None until that many seconds have been counted or while hardly any frames came.
    pub fn shed_share(&self, seconds: usize) -> Option<f32> {
        let totals = &self.series.drop_totals;
        let received = &self.series.received_fps;
        if seconds == 0 || totals.len() <= seconds || received.len() < seconds {
            return None;
        }
        let paced = totals[totals.len() - 1].paced.saturating_sub(totals[totals.len() - 1 - seconds].paced) as f32;
        let frames: f32 = received[received.len() - seconds..].iter().sum();
        (frames >= 5.0 * seconds as f32).then(|| (paced / frames.max(paced)).min(1.0))
    }

    /// Whether the computer is the slow part: it has been shedding more than `SHED_BEHIND` of the frames for a few seconds, or its decoder can't keep up.
    pub fn computer_is_slow(&self) -> bool {
        self.shed_share(4).is_some_and(|share| share > SHED_BEHIND) || self.decoder_is_slow()
    }

    /// Whether the stream is too much for this computer and lighter effects can't help: they are as light as they go, or the decoder is the slow part.
    pub fn out_of_room(&self, effort: &EffortSnapshot) -> bool {
        self.decoder_is_slow() || (effort.at_the_limit() && self.computer_is_slow())
    }

    /// How much of the last second this stream worked, 0 to 1: its share of the processor's cores together, and its busiest thread.
    pub fn busy_shares(&self, cores: usize) -> (f32, f32) {
        let stage = |name: &str| self.stages.iter().find(|s| s.name == name).map_or(0.0, |s| s.timing.mean_ms * s.timing.count as f32 / 1000.0);
        let decoder = match self.series.decoder_busy.last() {
            Some(&busy) if busy > 0.0 => busy,
            // Pictures decoded side by side
            _ => stage("decode") / cores.max(1) as f32,
        };
        let (steps, camera) = (stage("pipeline"), stage("camera"));
        ((decoder + steps + camera) / cores.max(1) as f32, decoder.max(steps).max(camera).min(1.0))
    }

    /// Whether the decoder has hardly any room left, whether or not it falls behind already: the preview makes room for it before pictures are lost.
    pub fn decoder_is_full(&self) -> bool {
        let busy = &self.series.decoder_busy;
        busy.len() >= DECODER_SECONDS && busy[busy.len() - DECODER_SECONDS..].iter().all(|b| *b > DECODER_ROOM)
    }

    /// Whether the decoder is the slow part: at work all the time and still under the stream's rate. Over TCP the phone then waits, so nothing is shed.
    pub fn decoder_is_slow(&self) -> bool {
        let (busy, fps) = (&self.series.decoder_busy, &self.series.decoded_fps);
        let rate = self.target_fps as f32;
        // Newest first: slow since some seconds were behind on average, until as many each had clear room, so it can't flap
        for end in (DECODER_SECONDS..=busy.len().min(fps.len())).rev() {
            let last = end - DECODER_SECONDS..end;
            if last.clone().all(|i| busy[i] < DECODER_ROOM || fps[i] >= rate * RATE_KEPT) {
                return false;
            }
            let mean = |series: &[f32]| series[last.clone()].iter().sum::<f32>() / DECODER_SECONDS as f32;
            if mean(busy) > DECODER_FULL && mean(fps) < rate * RATE_BEHIND {
                return true;
            }
        }
        false
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceSnapshot {
    pub source_id: String,
    /// Which virtual camera it feeds.
    pub slot: u32,
    pub link: LinkInfo,
    /// The rate it's meant to keep.
    pub target_fps: u32,
    /// How long it's been running.
    pub seconds: u64,
    pub totals: Counts,
    pub drops: Drops,
    pub now: Rates,
    /// Each stage that ran in the last second (perf::STAGES), in the order a frame passes them.
    pub stages: Vec<NamedTiming>,
    /// Each plugin's frame step, while something asked for it.
    pub plugins: Vec<NamedTiming>,
    pub series: SourceSeries,
    /// Whether this stream's frame steps that can run either way run on the card, None before it said.
    #[serde(default)]
    pub steps_on_card: Option<bool>,
    /// Whether an app reads its camera, None where that can't be told.
    #[serde(default)]
    pub camera_read: Option<bool>,
    /// Whether the processor decodes it and it's in H.265.
    #[serde(default)]
    pub h265_on_processor: bool,
}

/// A move of the balancer: frame steps that can run either way went to the card or the CPU.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BalanceMove {
    pub seconds_ago: f32,
    pub to_card: bool,
    pub why: Why,
    /// What the frame waited for the card, which is what it moved on.
    pub wait_ms: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BalanceSnapshot {
    pub on_card: bool,
    /// TELESCOPE_FRAME_STEPS holds it in place.
    pub pinned: bool,
    pub moves: u32,
    pub last_wait_ms: f32,
    /// The latest few, oldest first.
    pub recent: Vec<BalanceMove>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppSeries {
    pub cpu_percent: Vec<f32>,
    pub memory_mb: Vec<f32>,
    /// The load's percentage while there is one.
    #[serde(default)]
    pub load: Vec<f32>,
}

/// The app's own cost.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AppSnapshot {
    /// Of one core, so a busy app on a many-core computer goes past 100. None where the system can't say.
    pub cpu_percent: Option<f32>,
    pub memory_mb: Option<f32>,
    pub balance: BalanceSnapshot,
    /// How hard the heavy effects work (they step down while frames run late).
    #[serde(default)]
    pub effort: EffortSnapshot,
    /// How long each plugin's hooks (events, card updates, clicks) took over the last second, while something asked.
    pub hooks: Vec<NamedTiming>,
    /// How long each vision model's runs took over the last second (the ones that ran), whether or not anything asked.
    #[serde(default)]
    pub models: Vec<NamedTiming>,
    /// The whole computer's load, only while something asked (`Hub::want_system`). Live only: never logged, saved or sent, and left out of a snapshot's JSON, so a script plugin never hears it.
    #[serde(default, skip_serializing)]
    pub system: Option<SystemReading>,
    /// How close all of it is to not keeping up, None before a stream has run for a few seconds.
    #[serde(default)]
    pub load: Option<Load>,
    pub series: AppSeries,
}

/// Everything the hub knows, once a second. Plain numbers.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// The monotonic clock when it was taken, in ms.
    pub at_ms: u64,
    /// Something asked for the expensive measuring (the `plugins` and `hooks` lists are filled).
    pub detailed: bool,
    pub sources: Vec<SourceSnapshot>,
    pub app: AppSnapshot,
}

// ── The hub ──────────────────────────────────────────────────────────────────

/// What a source's numbers were at the last second, to get this second's rates.
#[derive(Default)]
struct Prev {
    ns: u64,
    totals: Counts,
    drops: Drops,
    decoder_busy_ns: u64,
    paused_ns: u64,
}

struct Entry {
    stats: Arc<SourceStats>,
    prev: Prev,
    series: SourceSeries,
}

#[derive(Default)]
struct AppTrack {
    prev: Option<(u64, u64)>,
    meter: Meter,
    series: AppSeries,
}

fn keep(series: &mut Vec<f32>, value: f32) {
    if series.len() >= KEPT {
        series.remove(0);
    }
    series.push(value);
}

/// The one place every stream's numbers meet. The app has one (`Hub::shared`); a test makes its own.
pub struct Hub {
    detailed: Arc<AtomicBool>,
    wanted: Mutex<BTreeSet<String>>,
    /// Who wants the computer's load read, and the reader, which starts over whenever nobody does.
    system: Mutex<(BTreeSet<String>, Monitor)>,
    sources: Mutex<Vec<Entry>>,
    app: Mutex<AppTrack>,
    hooks: Timers,
    balance: Arc<Balance>,
    effort: Arc<Effort>,
    /// The effects' level the bus was last told.
    told_effort: AtomicU8,
    had_sources: AtomicBool,
    bus: Mutex<Option<BusSender>>,
    ticking: AtomicBool,
    /// Whether the effects follow the computer's power saving (an Adjustments switch), and the ticks since it was last asked.
    power_aware: AtomicBool,
    power_ticks: AtomicU32,
}

static SHARED: LazyLock<Arc<Hub>> = LazyLock::new(|| Arc::new(Hub::with_parts(Balance::shared(), Effort::shared())));

impl Hub {
    pub fn shared() -> Arc<Hub> {
        SHARED.clone()
    }

    /// The same without taking a reference count, for what runs often.
    pub fn global() -> &'static Hub {
        &SHARED
    }

    pub fn new() -> Hub {
        Hub::with_balance(Arc::new(Balance::free()))
    }

    pub fn with_balance(balance: Arc<Balance>) -> Hub {
        Hub::with_parts(balance, Arc::new(Effort::free()))
    }

    pub fn with_parts(balance: Arc<Balance>, effort: Arc<Effort>) -> Hub {
        let detailed = Arc::new(AtomicBool::new(false));
        Hub {
            hooks: Timers::new(detailed.clone()),
            detailed,
            wanted: Mutex::new(BTreeSet::new()),
            system: Mutex::new((BTreeSet::new(), Monitor::new())),
            sources: Mutex::new(Vec::new()),
            app: Mutex::new(AppTrack::default()),
            balance,
            effort,
            told_effort: AtomicU8::new(crate::effort::FULL),
            had_sources: AtomicBool::new(false),
            bus: Mutex::new(None),
            ticking: AtomicBool::new(false),
            power_aware: AtomicBool::new(false),
            power_ticks: AtomicU32::new(0),
        }
    }

    /// A stream starts counting. Hand it back to `unregister` when the stream ends.
    pub fn register(&self, source_id: &str, slot: u32) -> Arc<SourceStats> {
        let stats = Arc::new(SourceStats::new(source_id, slot, self.detailed.clone()));
        let prev = Prev { ns: stats.started_ns, ..Prev::default() };
        self.sources.lock().unwrap_or_else(|p| p.into_inner()).push(Entry { stats: stats.clone(), prev, series: SourceSeries::default() });
        stats
    }

    /// The phone behind a stream answered with its state.
    pub fn note_phone(&self, source_id: &str, state: &serde_json::Value) {
        for e in self.sources.lock().unwrap_or_else(|p| p.into_inner()).iter() {
            let mut meta = e.stats.meta.lock().unwrap_or_else(|p| p.into_inner());
            if meta.source_id == source_id {
                meta.phone = Some(PhoneSide::from_state(state));
                meta.phone_fresh = true;
            }
        }
    }

    pub fn unregister(&self, stats: &Arc<SourceStats>) {
        self.sources.lock().unwrap_or_else(|p| p.into_inner()).retain(|e| !Arc::ptr_eq(&e.stats, stats));
    }

    /// owner wants the expensive numbers (each plugin's frame step and hook times) measured, or lets go. They're only taken while someone does.
    pub fn want(&self, owner: &str, on: bool) {
        let mut wanted = self.wanted.lock().unwrap_or_else(|p| p.into_inner());
        if on {
            wanted.insert(owner.to_string());
        } else {
            wanted.remove(owner);
        }
        self.detailed.store(!wanted.is_empty(), Ordering::Relaxed);
    }

    /// owner wants the whole computer's load read into each snapshot (`AppSnapshot::system`), or lets go. Nothing is read while nobody does.
    pub fn want_system(&self, owner: &str, on: bool) {
        let mut system = self.system.lock().unwrap_or_else(|p| p.into_inner());
        if on {
            system.0.insert(owner.to_string());
        } else if system.0.remove(owner) && system.0.is_empty() {
            // The next reading after a pause would average over the whole pause, so it starts over
            system.1 = Monitor::new();
        }
    }

    /// The effects run at Power-saving level while the computer says it is saving power, or stop doing that. Off until a plugin says so.
    pub fn set_power_aware(&self, on: bool) {
        self.power_aware.store(on, Ordering::Relaxed);
        if !on {
            self.effort.set_machine_saving(false);
        }
    }

    /// What the computer says about saving power, as far as it can tell: only a clear yes moves the effects.
    pub fn note_power(&self, saving: Option<bool>) {
        if self.power_aware.load(Ordering::Relaxed) {
            self.effort.set_machine_saving(saving == Some(true));
        }
    }

    /// One tick of the stats thread: while a stream runs and the effects follow power saving, asks the computer every POWER_EVERY ticks (at once when a stream begins).
    fn follow_power(&self, streaming: bool, ask: impl FnOnce() -> Option<bool>) {
        if !streaming || !self.power_aware.load(Ordering::Relaxed) {
            self.power_ticks.store(0, Ordering::Relaxed);
            return;
        }
        if self.power_ticks.fetch_add(1, Ordering::Relaxed).is_multiple_of(POWER_EVERY) {
            self.note_power(ask());
        }
    }

    pub fn detailed(&self) -> bool {
        self.detailed.load(Ordering::Relaxed)
    }

    /// The timers of what a plugin's hooks cost, which the host fills while `hooks().on()`.
    pub fn hooks(&self) -> &Timers {
        &self.hooks
    }

    /// A snapshot now, from what the process says about itself.
    pub fn snapshot(&self) -> Snapshot {
        let (cpu, rss) = process_reading();
        self.snapshot_at(monotonic_ns(), cpu, rss)
    }

    /// A snapshot as of now_ns on the monotonic clock, with the process's CPU time so far in ns and its memory in bytes (None: not known).
    pub fn snapshot_at(&self, now_ns: u64, cpu_ns: Option<u64>, rss_bytes: Option<u64>) -> Snapshot {
        let detailed = self.detailed();
        let (sources, works) = {
            let mut entries = self.sources.lock().unwrap_or_else(|p| p.into_inner());
            entries.iter_mut().map(|e| sample(e, now_ns)).unzip::<_, _, Vec<_>, Vec<_>>()
        };
        if sources.iter().any(SourceSnapshot::decoder_is_full) {
            self.effort.note_full_decoder();
        }
        let mut app = self.app.lock().unwrap_or_else(|p| p.into_inner());
        let cpu_percent = cpu_ns.and_then(|cpu| {
            let (before_ns, before_cpu) = app.prev.replace((now_ns, cpu))?;
            (now_ns > before_ns && cpu >= before_cpu).then(|| ((cpu - before_cpu) as f64 / (now_ns - before_ns) as f64 * 100.0) as f32)
        });
        let memory_mb = rss_bytes.map(|b| (b as f64 / (1024.0 * 1024.0)) as f32);
        if let Some(c) = cpu_percent {
            keep(&mut app.series.cpu_percent, c);
        }
        if let Some(m) = memory_mb {
            keep(&mut app.series.memory_mb, m);
        }
        let processor = cpu_percent.map(|c| c / 100.0 / cores() as f32);
        let memory_available_mb = memory_mb.filter(|_| !works.is_empty()).and_then(|_| crate::monitor::memory_available_mb()).map(|mb| mb as f32);
        let load = app.meter.next(&works, AppWork { processor, memory_mb, memory_available_mb });
        match &load {
            Some(load) => keep(&mut app.series.load, load.percent as f32),
            None => app.series.load.clear(),
        }
        let series = app.series.clone();
        drop(app);
        let system = {
            let mut system = self.system.lock().unwrap_or_else(|p| p.into_inner());
            let wanted = !system.0.is_empty();
            wanted.then(|| system.1.read())
        };
        Snapshot {
            at_ms: now_ns / 1_000_000,
            detailed,
            sources,
            app: AppSnapshot { cpu_percent, memory_mb, balance: self.balance_snapshot(now_ns), effort: self.effort.snapshot(), hooks: self.hooks.take_all(), models: take_models(), system, load, series },
        }
    }

    fn balance_snapshot(&self, now_ns: u64) -> BalanceSnapshot {
        let recent = self.balance.moves().into_iter().map(|m| BalanceMove {
            seconds_ago: now_ns.saturating_sub(m.at_ns) as f32 / SECOND as f32,
            to_card: m.to == Place::Card,
            why: m.why,
            wait_ms: m.wait_ns as f32 / 1e6,
        }).collect();
        BalanceSnapshot {
            on_card: self.balance.all_on_card(),
            pinned: self.balance.is_pinned(),
            moves: self.balance.swaps(),
            last_wait_ms: self.balance.last_wait() as f32 / 1e6,
            recent,
        }
    }

    /// Whether anything is worth a snapshot: a stream is running, or one just ended and the panel has to hear it.
    fn worth_sending(&self) -> bool {
        let any = !self.sources.lock().unwrap_or_else(|p| p.into_inner()).is_empty();
        self.had_sources.swap(any, Ordering::Relaxed) || any
    }

    /// Sends a snapshot to bus every EVERY_MS from now on while a stream runs, in place of whatever bus it sent to before (one thread serves the process).
    pub fn start(self: &Arc<Self>, bus: BusSender) {
        self.start_every(bus, std::time::Duration::from_millis(EVERY_MS));
    }

    fn start_every(self: &Arc<Self>, bus: BusSender, every: std::time::Duration) {
        *self.bus.lock().unwrap_or_else(|p| p.into_inner()) = Some(bus);
        if self.ticking.swap(true, Ordering::SeqCst) {
            return;
        }
        let hub = Arc::downgrade(self);
        let spawned = std::thread::Builder::new().name("stats".into()).spawn(move || loop {
            std::thread::sleep(every);
            let Some(hub) = hub.upgrade() else { return };
            let bus = hub.bus.lock().unwrap_or_else(|p| p.into_inner()).clone();
            // The level changes with settings too, so it's told whether or not a stream runs
            let level = hub.effort.level();
            if let Some(bus) = bus.as_ref().filter(|_| hub.told_effort.swap(level, Ordering::Relaxed) != level) {
                bus.emit(Event::EffortChanged { level });
            }
            let streaming = !hub.sources.lock().unwrap_or_else(|p| p.into_inner()).is_empty();
            hub.follow_power(streaming, crate::monitor::power_saver);
            if let Some(bus) = bus.filter(|_| hub.worth_sending()) {
                bus.emit(Event::StatsUpdated { snapshot: hub.snapshot() });
            }
        });
        if let Err(e) = spawned {
            self.ticking.store(false, Ordering::SeqCst);
            log::warn!("Couldn't start the thread that gathers stats: {e}");
        }
    }
}

impl Default for Hub {
    fn default() -> Self {
        Hub::new()
    }
}

/// What each model's runs took since the last snapshot; those that didn't run are left out.
fn take_models() -> Vec<NamedTiming> {
    MODEL_NAMES.iter().zip(models()).map(|(name, t)| NamedTiming { name: (*name).into(), timing: t.take() }).filter(|t| t.timing.count > 0).collect()
}

/// How many cores this process may use, a limit on it included.
fn cores() -> usize {
    static CORES: LazyLock<usize> = LazyLock::new(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    *CORES
}

fn sample(e: &mut Entry, now_ns: u64) -> (SourceSnapshot, Work) {
    let totals = e.stats.totals();
    let drops = e.stats.drops();
    let dt = (now_ns.saturating_sub(e.prev.ns)).max(1) as f64 / SECOND as f64;
    let per_second = |now: u64, before: u64| (now.saturating_sub(before) as f64 / dt) as f32;
    let rates = Rates {
        received_fps: per_second(totals.received, e.prev.totals.received),
        decoded_fps: per_second(totals.decoded, e.prev.totals.decoded),
        delivered_fps: per_second(totals.delivered, e.prev.totals.delivered),
        repeated_fps: per_second(totals.repeated, e.prev.totals.repeated),
        dropped_fps: per_second(drops.total(), e.prev.drops.total()),
        mbps: (totals.bytes.saturating_sub(e.prev.totals.bytes) as f64 * 8.0 / dt / 1e6) as f32,
    };
    let decoder_busy_ns = e.stats.decoder_busy_ns.load(Ordering::Relaxed);
    // Noted as each picture is done, so a slow one can put more than a second into one reading
    let decoder_busy = (per_second(decoder_busy_ns, e.prev.decoder_busy_ns) / SECOND as f32).min(1.0);
    let paused_ns = e.stats.paused_until(now_ns);
    let paused = paused_ns.saturating_sub(e.prev.paused_ns) as f32 / 1e9 / dt as f32;
    let missing = drops.since(&e.prev.drops);
    e.prev = Prev { ns: now_ns, totals, drops, decoder_busy_ns, paused_ns };
    let stages: Vec<NamedTiming> = STAGES.iter().zip(&e.stats.stages).map(|(name, acc)| NamedTiming { name: (*name).into(), timing: acc.0.take() }).collect();
    let spent = |name: &str| stages.iter().find(|s| s.name == name).map_or(0.0, |s| s.timing.mean_ms * s.timing.count as f32);
    let steps = e.stats.steps_busy.take();
    let steps_ms = steps.mean_ms * steps.count as f32;
    let card_ms: f32 = ["upload", "submit", "gpu_wait", "readback"].iter().map(|name| spent(name)).sum();
    let slowest = |name: &str| stages.iter().find(|s| s.name == name).map_or(0.0, |s| s.timing.max_ms);
    let (decode, step, camera) = (slowest("decode"), slowest("pipeline"), slowest("camera"));
    let s = &mut e.series;
    keep(&mut s.received_fps, rates.received_fps);
    keep(&mut s.decoded_fps, rates.decoded_fps);
    keep(&mut s.delivered_fps, rates.delivered_fps);
    keep(&mut s.repeated_fps, rates.repeated_fps);
    keep(&mut s.dropped_fps, rates.dropped_fps);
    keep(&mut s.mbps, rates.mbps);
    keep(&mut s.decode_ms, decode);
    keep(&mut s.decoder_busy, decoder_busy);
    keep(&mut s.step_ms, step);
    keep(&mut s.camera_ms, camera);
    // One more than the other series: a window of KEPT seconds is counted from the total just before it
    if s.drop_totals.len() > KEPT {
        s.drop_totals.remove(0);
    }
    s.drop_totals.push(drops);
    let mut meta = e.stats.meta.lock().unwrap_or_else(|p| p.into_inner());
    let link = LinkInfo::of_url(&meta.url, meta.plugin_source);
    let link = LinkInfo { transport: meta.transport.unwrap_or(link.transport), ..link };
    let target_fps = meta.target_fps as f32;
    // What each thread would need to make every picture: its time for one, that often
    let wanted = target_fps.max(rates.received_fps);
    let need = |ms: f32, pictures: f32| if pictures > 0.0 { ms / 1000.0 / pictures * wanted } else { 0.0 };
    let work = Work {
        source_id: meta.source_id.clone(),
        away: e.stats.is_away(),
        seconds: now_ns.saturating_sub(e.stats.started_ns) / SECOND,
        target_fps,
        arrived_fps: rates.received_fps,
        mbps: rates.mbps,
        biggest_mbit: e.stats.biggest.swap(0, Ordering::Relaxed) as f32 * 8.0 / 1e6,
        decoder: need(decoder_busy * 1000.0, rates.decoded_fps),
        decoder_on_card: e.stats.decoder_on_card.load(Ordering::Relaxed),
        steps: need(steps_ms, steps.count as f32),
        camera: spent("camera") / 1000.0 / dt as f32,
        on_card: (card_ms / (steps_ms + spent("camera")).max(0.001)).min(1.0),
        shed_fps: (missing.paced + missing.step_failed) as f32 / dt as f32,
        lost_fps: (missing.lost_on_link + missing.waiting_for_keyframe) as f32 / dt as f32,
        paused,
        waiting: e.stats.waiting(now_ns) as f32 / 1e9,
        network: link.route == Route::Network,
        phone: meta.phone.clone(),
        phone_fresh: std::mem::take(&mut meta.phone_fresh),
    };
    let snapshot = SourceSnapshot {
        source_id: meta.source_id.clone(),
        slot: meta.slot,
        link,
        target_fps: meta.target_fps,
        seconds: now_ns.saturating_sub(e.stats.started_ns) / SECOND,
        totals,
        drops,
        now: rates,
        stages: stages.into_iter().filter(|s| s.timing.count > 0).collect(),
        plugins: e.stats.steps.take_all(),
        series: e.series.clone(),
        h265_on_processor: e.stats.h265_on_processor.load(Ordering::Relaxed),
        steps_on_card: match e.stats.steps_on.load(Ordering::Relaxed) {
            STEPS_ON_CARD => Some(true),
            STEPS_ON_CPU => Some(false),
            _ => None,
        },
        camera_read: match e.stats.read.load(Ordering::Relaxed) {
            READ => Some(true),
            UNREAD => Some(false),
            _ => None,
        },
    };
    // Overdue is counted against how fast the pictures really come, so a camera that slowed down in the dark isn't late
    if rates.received_fps > 0.0 {
        let made = target_fps.min(rates.received_fps.max(1.0));
        e.stats.pace_ns.store(if made > 0.0 { (1e9 / made) as u64 } else { 0 }, Ordering::Relaxed);
    }
    (snapshot, work)
}

// ── The app's own cost ───────────────────────────────────────────────────────

/// (CPU time this process has used so far in ns, its memory in bytes) from the system; None for what it can't tell.
pub fn process_reading() -> (Option<u64>, Option<u64>) {
    #[cfg(target_os = "linux")]
    {
        // utime and stime are the 14th and 15th fields, counted after the program's name, which may hold spaces and brackets
        let cpu = std::fs::read_to_string("/proc/self/stat").ok().and_then(|text| {
            let after = text.rsplit_once(')')?.1;
            let mut fields = after.split_whitespace().skip(11);
            let (user, system): (u64, u64) = (fields.next()?.parse().ok()?, fields.next()?.parse().ok()?);
            // SAFETY: sysconf only reads a system constant
            let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
            Some((user + system) * (SECOND / ticks))
        });
        let memory = std::fs::read_to_string("/proc/self/statm").ok().and_then(|text| {
            let pages: u64 = text.split_whitespace().nth(1)?.parse().ok()?;
            // SAFETY: sysconf only reads a system constant
            let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
            Some(pages * page)
        });
        (cpu, memory)
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[repr(C)]
        #[derive(Default)]
        struct FileTime {
            low: u32,
            high: u32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct MemoryCounters {
            size: u32,
            page_faults: u32,
            peak_working_set: usize,
            working_set: usize,
            rest: [usize; 6],
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut c_void;
            fn GetProcessTimes(process: *mut c_void, created: *mut FileTime, exited: *mut FileTime, kernel: *mut FileTime, user: *mut FileTime) -> i32;
            fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut MemoryCounters, size: u32) -> i32;
        }
        let ticks = |t: &FileTime| ((t.high as u64) << 32 | t.low as u64) * 100;
        let (mut created, mut exited, mut kernel, mut user) = (FileTime::default(), FileTime::default(), FileTime::default(), FileTime::default());
        let mut counters = MemoryCounters { size: std::mem::size_of::<MemoryCounters>() as u32, ..Default::default() };
        // SAFETY: the pseudo handle of this process is always valid, and every pointer goes to a local of the type the call documents
        let (cpu, memory) = unsafe {
            let me = GetCurrentProcess();
            (GetProcessTimes(me, &mut created, &mut exited, &mut kernel, &mut user) != 0, K32GetProcessMemoryInfo(me, &mut counters, counters.size) != 0)
        };
        (cpu.then(|| ticks(&kernel) + ticks(&user)), memory.then_some(counters.working_set as u64))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    (None, None)
}

#[cfg(test)]
#[path = "stats_tests.rs"]
mod tests;
