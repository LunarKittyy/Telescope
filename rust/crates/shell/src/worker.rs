//! One stream's video: it reads the source's feed, decodes it, runs the plugins' frame
//! steps and feeds the virtual camera, reconnecting when the stream drops and moving to another route without a gap.
//!
//! The reader (and its phone connection) outlives virtual camera restarts: an fps change only reopens the camera.
//! Decoding, the frame steps and frame numbering are media's (frame_reader, FramePipeline, FrameSlot); the worker owns
//! the threads, the order frames come out in, settling and what it reports.

use crate::texts::fill;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use telescope_core::effort::Effort;
use telescope_core::frame::{Frame, FrameContext, FrameStep, PixelFormat};
use telescope_core::i18n::tr;
use telescope_core::image::{fit_frame, resize_linear_into};
use telescope_core::media::{Codec, DecodeOptions, Decoder, FeedEnd, FeedStopper, FramePipeline, FrameReader, FrameSlot, H265Card,
                            Media, Newest, PacketTap, PipelineFrame, StagedStep, StandIn, VideoFeed};
use telescope_core::output::{Outputs, VideoOutput};
use telescope_core::stats::{Counts, DropReason, Hub, SourceStats};

/// Frames of a burst the camera loop keeps waiting for their turn; more than this and the oldest is skipped, which keeps a burst from adding a long delay.
const BURST_KEPT: usize = 3;
pub const RECONNECT_DELAY: Duration = Duration::from_secs(3);
/// Between tries after a stream drops mid-way, since a phone back on Wi-Fi answers within seconds.
pub const DROP_RETRY_DELAY: Duration = Duration::from_secs(1);
/// Stored in `sent_through` when the camera was parked: the reopened one starts counting from what is published by then.
const CAUGHT_UP: u64 = u64::MAX;

/// Tries a stream that dropped makes at DROP_RETRY_DELAY (about half a minute) before it calms down, and how many more at the next pace.
const QUICK_TRIES: u32 = 30;
const SLOW_TRIES: u32 = 90;

/// How long a stream that dropped waits after its `failures`th failed try: a phone back on Wi-Fi answers within seconds, but one
/// that stays gone is not worth dialling every second for hours.
pub fn drop_retry_delay(failures: u32) -> Duration {
    match failures {
        f if f < QUICK_TRIES => DROP_RETRY_DELAY,
        f if f < QUICK_TRIES + SLOW_TRIES => Duration::from_secs(3),
        _ => Duration::from_secs(5),
    }
}
/// How many frames of a new connection may be turned away before it's opened again.
const FIRST_FRAMES: u32 = 90;
/// hand_over(): the new route has to keep frames coming this long, with no gap past HANDOVER_GAP, before the stream moves
pub const HANDOVER_HEALTHY: Duration = Duration::from_secs(2);
pub const HANDOVER_GAP: Duration = Duration::from_millis(500);
/// ...or it gives up on it
pub const HANDOVER_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a ready one waits for the reader to take it (a read on the old route can block).
pub const HANDOVER_TAKE: Duration = Duration::from_secs(5);
/// How often the card's rate and speed are worked out.
const RATE_WINDOW: Duration = Duration::from_secs(2);
/// After a Start, a lens switch or a new size or fps, the link is judged only once frames have flowed this long...
pub const SETTLE_AFTER_FRAMES: Duration = Duration::from_millis(2500);
/// ...a gap this long starts that over...
pub const SETTLE_GAP: Duration = Duration::from_secs(1);
/// ...or once this much has passed, frames or not, so a phone that never recovers still says so.
pub const SETTLE_MAX: Duration = Duration::from_secs(10);

/// Trying H.265 on the card can hold up all else on it, the window too, so a start animation is over by then. The phone starts in H.264 either way.
const H265_LOOK: Duration = Duration::from_secs(2);

/// How long a stream waits for what. The app uses the default; a test hands start_with() shorter ones, so it doesn't sit through them.
#[derive(Clone, Copy)]
struct Waits {
    /// Before a stream that didn't open, or a camera that failed, is tried again.
    again: Duration,
    /// After the nth failed try of a stream that dropped.
    dropped: fn(u32) -> Duration,
    healthy: Duration,
    gap: Duration,
    hand_over: Duration,
    take: Duration,
    /// Between two looks at how fast the stream is.
    window: Duration,
    /// Between two pictures for a camera nobody reads, and how long after its last reader left it counts as one.
    unread: Duration,
    unread_after: Duration,
    /// Before a new decoder's stream is offered in H.265.
    h265_look: Duration,
}

impl Default for Waits {
    fn default() -> Self {
        Waits { again: RECONNECT_DELAY, dropped: drop_retry_delay, healthy: HANDOVER_HEALTHY, gap: HANDOVER_GAP, hand_over: HANDOVER_TIMEOUT, take: HANDOVER_TAKE,
                window: RATE_WINDOW, unread: UNREAD_EVERY, unread_after: UNREAD_AFTER, h265_look: H265_LOOK }
    }
}

/// JPEG decoders running side by side: at 4K one decode takes longer than a frame lasts.
fn mjpeg_decoders() -> usize {
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    cpus.saturating_sub(1).clamp(1, 2)
}

/// A running stream as its status says it; the status bar and the log word it from here.
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub size: (u32, u32),
    pub fps: u32,
    pub camera: String,
}

impl Running {
    pub fn size_text(&self) -> String {
        format!("{} × {}", self.size.0, self.size.1)
    }

    /// What the log says, without the camera (its label has it), in English.
    pub fn log_line(&self) -> String {
        format!("Streaming {} at {} fps", self.size_text(), self.fps)
    }

    /// The whole status, in the person's language.
    pub fn sentence(&self) -> String {
        fill(&tr("Streaming {size} at {fps} fps to {camera}"), &[("size", &self.size_text()), ("fps", &self.fps.to_string()), ("camera", &self.camera)])
    }
}

/// What a worker reports, from its own threads.
#[derive(Clone, Debug, PartialEq)]
pub enum WorkerEvent {
    /// (kind, text): info, ok, warn, err, waiting, reconnecting, net, net_warn, idle, error.
    Status(String, String),
    /// The camera opened and pictures go to it: an "ok" status.
    Running(Running),
    /// Frames a second that came from the phone over the last window, and the size of its pictures.
    Rate { fps: f64, size: (u32, u32) },
    /// A reconnect mid-stream worked (not the first connect).
    Reconnected,
    /// hand_over() moved the stream to this URL without a gap.
    Moved(String),
    /// hand_over() gave up on this URL; the stream carries on where it was.
    MoveFailed(String),
    /// The virtual camera opened at this width and height.
    VcamOpened(u32, u32),
    /// The size the virtual camera's frames are fitted to changed (the size it opened at, then the one an app reading it picked).
    CameraFit(u32, u32),
    /// The picture stopped waiting for this lens's first frame.
    LensWaitOver(String),
    /// The frames coming in changed size (also the first frame's size), at this width and height.
    FrameSizeChanged(u32, u32),
    /// The decoder changed mid-stream and has nothing to start from until a keyframe.
    NeedsKeyframe,
    /// The `draw` control for the stream's phone: which steps it draws into the picture for this computer from now on.
    PhoneDraws(serde_json::Value),
    /// A phone's Light stream is open: whether the graphics card that decodes it takes H.265 too.
    TakesH265(H265Card),
    /// The phone's H.265 doesn't go well here.
    H265Trouble(telescope_core::media::H265Trouble),
    /// The virtual camera couldn't be opened or written to, with why. The phone is fine.
    CameraFailed(String),
}

pub type Events = Arc<dyn Fn(WorkerEvent) + Send + Sync>;

/// Opens a fresh feed of the stream's video (a phone session's open_video, or a StreamSource's open_feed). A stop of the
/// worker ends the open through the OpenStop it gets.
pub type Opener = Arc<dyn Fn(&telescope_core::media::OpenStop) -> Result<Opened, String> + Send + Sync>;

/// A feed an opener opened: its codec, and a decoder of the source's own for packets media can't decode (a webcam's
/// raw YUYV or NV12 frames, StreamSource::decoder).
pub struct Opened {
    pub codec: Codec,
    pub feed: Box<dyn VideoFeed>,
    pub own_decoder: Option<Box<dyn Decoder>>,
    /// Where the phone's clock offset is kept, for turning the capture times in its video into this computer's clock.
    pub clock: Option<Arc<telescope_core::clock::PhoneClock>>,
}

impl From<(Codec, Box<dyn VideoFeed>)> for Opened {
    fn from((codec, feed): (Codec, Box<dyn VideoFeed>)) -> Opened {
        Opened { codec, feed, own_decoder: None, clock: None }
    }
}

impl Opened {
    /// What a phone session's video gave, with the session's clock.
    pub fn of_session(session: &dyn telescope_core::link::PhoneSession, opened: (Codec, Box<dyn VideoFeed>)) -> Opened {
        Opened { clock: session.phone_clock(), ..Opened::from(opened) }
    }
}

/// What a worker starts with.
pub struct WorkerSetup {
    /// What the stream is called in the log: "phone -> Telescope".
    pub label: String,
    pub url: String,
    pub opener: Opener,
    /// The size frames are scaled to before the plugins, None to pass them through.
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: u32,
    pub canvas: (Option<u32>, Option<u32>),
    /// Which virtual camera it feeds.
    pub slot: u32,
    pub source_id: String,
    pub hardware_decode: bool,
    /// Nobody chose in Setup: the card is used when the computer has a VA-API one (looked for on the stream's own thread).
    pub hardware_default: bool,
    /// A plugin's StreamSource: it has no other route to hand over to.
    pub plugin_source: bool,
    /// Why a plugin source isn't streaming yet, shown while the stream waits to try again (WebcamReader.waiting_text).
    pub waiting_text: Option<WaitingText>,
    /// The vision service and how frames are turned upright for it (person masks and people), None without vision.
    pub vision: Option<VisionFeed>,
    /// The frame steps, in before the thread starts: no frame goes out without them (a privacy blur, say).
    pub steps: Vec<StagedStep>,
    /// Which crop each frame gets while the phone's share changes.
    pub gate: Option<Arc<crate::handover::ViewGate>>,
    /// Says when nobody reads the camera and nothing else needs the frames, so the main camera's steps can pause; None never pauses.
    pub idle: Option<Arc<crate::idle::IdleGate>>,
}

/// What a worker hands the vision service: its frames before the view, turned the way that stream's picture is.
#[derive(Clone)]
pub struct VisionFeed {
    pub service: Arc<dyn telescope_core::vision::VisionService>,
    pub upright: Arc<Mutex<telescope_core::vision::Uprights>>,
    /// Where each stream says how big its frames are before the view.
    pub frame_sizes: Arc<Mutex<std::collections::HashMap<String, (u32, u32)>>>,
    /// Motion in zones of the picture, looked for in the same frames while a plugin watches.
    pub motion: Option<Arc<telescope_core::motion::Motion>>,
    /// Who owns each stream's state, and which worker this one is (what it gives back when it ends).
    pub owners: Arc<StateOwners>,
    pub owner: u64,
}

impl VisionFeed {
    /// Whether anything looks for people or motion now.
    fn watched(&self) -> bool {
        self.service.wants_people() || self.motion.as_ref().is_some_and(|m| m.watching())
    }
}

/// Which worker each stream's vision and motion state belongs to: the newest one started for that source id. A worker that is
/// slow to finish then only forgets the state it made, not a replacement's that started for the same source in the meantime.
#[derive(Default)]
pub struct StateOwners(Mutex<std::collections::HashMap<String, u64>>);

impl StateOwners {
    /// `owner` is the worker now streaming `source_id`.
    pub fn claim(&self, source_id: &str, owner: u64) {
        if source_id.is_empty() {
            return;
        }
        self.0.lock().unwrap().insert(source_id.to_string(), owner);
    }

    /// Runs `forget` unless a newer worker has claimed `source_id` since. A claim waits until it's done.
    pub fn release(&self, source_id: &str, owner: u64, forget: impl FnOnce()) {
        let mut owners = self.0.lock().unwrap();
        if owners.get(source_id).is_some_and(|&o| o != owner) {
            return;
        }
        owners.remove(source_id);
        forget();
    }
}

/// StreamSource::waiting_text, asked each time opening the stream fails.
pub type WaitingText = Arc<dyn Fn() -> String + Send + Sync>;

/// A one-shot flag threads can wait on (threading.Event).
#[derive(Default)]
pub struct Flag {
    set: Mutex<bool>,
    cond: Condvar,
}

impl Flag {
    pub fn set(&self) {
        *self.set.lock().unwrap() = true;
        self.cond.notify_all();
    }
    pub fn clear(&self) {
        *self.set.lock().unwrap() = false;
    }
    pub fn is_set(&self) -> bool {
        *self.set.lock().unwrap()
    }
    /// Waits until set or timeout; whether it's set.
    pub fn wait(&self, timeout: Duration) -> bool {
        let guard = self.set.lock().unwrap();
        let (guard, _) = self.cond.wait_timeout_while(guard, timeout, |set| !*set).unwrap();
        *guard
    }
}

/// Whether the link can be judged yet: after a start or a camera restart the phone takes a while to make frames at
/// full rate again.
#[derive(Clone, Debug)]
pub struct Settle {
    /// Since when it's settling; None once over.
    pub since: Option<Instant>,
    /// Since when frames have flowed.
    pub flowing: Option<Instant>,
    pub last_frame: Option<Instant>,
}

impl Settle {
    pub fn new(now: Instant) -> Settle {
        Settle { since: Some(now), flowing: None, last_frame: None }
    }

    /// The phone is restarting its camera (a lens switch, a new size): hold off judging the link until it's back.
    pub fn restart(&mut self, now: Instant) {
        self.since = Some(now);
        self.flowing = None;
    }

    pub fn arrived(&mut self, now: Instant) {
        if self.since.is_none() {
            return;
        }
        // Once frames have kept coming long enough the phone is back, and a gap after that is the link's.
        let gap_while_starting = match (self.flowing, self.last_frame) {
            (Some(flowing), Some(last)) => last - flowing < SETTLE_AFTER_FRAMES && now - last > SETTLE_GAP,
            _ => false,
        };
        if self.flowing.is_none() || gap_while_starting {
            self.flowing = Some(now);
        }
        self.last_frame = Some(now);
    }

    /// When settling ends, None once it has.
    fn ends(&self) -> Option<Instant> {
        let since = self.since?;
        let mut end = since + SETTLE_MAX;
        if let Some(flowing) = self.flowing {
            end = end.min(flowing + SETTLE_AFTER_FRAMES);
        }
        Some(end)
    }

    /// Whether settling is over at now, for what is judged frame by frame; it doesn't end it the way judges does.
    pub fn over(&self, now: Instant) -> bool {
        self.ends().is_none_or(|end| now >= end)
    }

    /// Whether a window from start on says anything about the link: it has to start after settling ended.
    pub fn judges(&mut self, start: Instant) -> bool {
        if self.ends().is_some_and(|end| start < end) {
            return false;
        }
        self.since = None;
        true
    }
}

/// Set once this computer couldn't keep up with effects the phone can draw. It stays for the run of the app, so later streams have the phone draw from their start.
static PHONE_HELPS: AtomicBool = AtomicBool::new(false);

/// Whether the phone is to draw what it can: this computer couldn't keep up, or TELESCOPE_PHONE_DRAWS is set (for trying it on a fast one).
fn phone_helps() -> bool {
    static ASKED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| std::env::var_os("TELESCOPE_PHONE_DRAWS").is_some());
    *ASKED || PHONE_HELPS.load(Ordering::Relaxed)
}
/// The share of a picture's time the steps may take, and of the pictures that may be dropped, before the phone is asked to draw effects.
const STEPS_FULL: f32 = 0.4;
const DROPPED_TOO_MANY: f32 = 0.1;
/// How many windows of 2 s in a row have to be like that.
const SLOW_WINDOWS: u32 = 2;

/// Whether effects a phone could draw are more than this computer has room for: `share` is phone_could_save, `dropped` the share of a window's pictures.
fn steps_too_slow(share: f32, dropped: f32) -> bool {
    share > STEPS_FULL || (share > 0.0 && dropped > DROPPED_TOO_MANY)
}

/// What a frame's transparency goes over before the virtual camera gets it: black, until a layout can say another colour.
const CAMERA_BACKGROUND: [u8; 3] = [0, 0, 0];

/// An I420 frame as NV12, for a camera that only takes that (the Windows camera's shared memory).
fn to_nv12(frame: &Frame) -> Frame {
    let frame = &frame.materialise();
    let Some((y, u, v)) = frame.i420_planes() else { return frame.clone() };
    let mut out = vec![0u8; y.len() + u.len() + v.len()];
    out[..y.len()].copy_from_slice(y);
    telescope_core::image::interleave_uv(u, v, &mut out[y.len()..]);
    let mut nv = Frame::new(frame.width, frame.height, PixelFormat::Nv12, out);
    nv.number = frame.number;
    nv.capture_ns = frame.capture_ns;
    nv.phone_share = frame.phone_share;
    nv
}

/// What the frame steps may ask about the frame they work on.
struct Ctx<'a> {
    /// The worker's stop flag, so a step waiting on the graphics card gives up at a stop.
    stop: &'a AtomicBool,
    source_id: String,
    vision: Option<Arc<dyn telescope_core::vision::VisionService>>,
    /// How many times the stream's view had turned when the steps these frames go through were handed over: their pictures are of that view.
    view_epoch: u64,
    /// The pipeline epoch when the steps began on this frame (FrameContext::entry_epoch).
    entry_epoch: u64,
    /// The stream's slot, and FrameSlot::hidings when the steps began on a frame that can show other streams (FrameContext::leave).
    slot: &'a Arc<dyn FrameSlot>,
    layout: Option<u64>,
    /// Whether this is the window's thread, which can't wait for the graphics card (FrameContext::hurried).
    hurried: bool,
    /// For a replay of the hiding: the hand-over count it was started under, which a newer hand-over moves on.
    superseded: Option<(&'a AtomicU64, u64)>,
}

impl Ctx<'_> {
    /// None once the stream is stopping: its vision state is let go of then, and a mask asked for after would make it again.
    fn unless_stopped(&self) -> Option<()> {
        (!self.stop.load(Ordering::SeqCst)).then_some(())
    }
}

impl FrameContext for Ctx<'_> {
    fn source_id(&self) -> &str {
        &self.source_id
    }
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || self.superseded.is_some_and(|(handed, at)| handed.load(Ordering::SeqCst) != at)
    }
    fn hurried(&self) -> bool {
        self.hurried
    }
    fn effort(&self) -> u8 {
        Effort::global().level()
    }
    fn entry_epoch(&self) -> Option<u64> {
        Some(self.entry_epoch)
    }
    fn leave(&self) -> Option<telescope_core::media::Leave> {
        Some(telescope_core::media::Leave { slot: self.slot.clone(), entered: self.entry_epoch, layout: self.layout })
    }
    fn person_mask(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        self.unless_stopped()?;
        self.vision.as_ref()?.person_mask_in(&self.source_id, frame, frame.width as usize, frame.height as usize, self.view_epoch)
    }
    fn person_mask_at(&self, frame: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
        self.unless_stopped()?;
        self.vision.as_ref()?.person_mask_in(&self.source_id, frame, w, h, self.view_epoch)
    }
    fn person_mask_hq(&self, frame: &Frame) -> Option<Arc<Vec<u8>>> {
        self.unless_stopped()?;
        self.vision.as_ref()?.person_mask_hq(&self.source_id, frame, frame.width as usize, frame.height as usize, self.view_epoch)
    }
    fn person_mask_hq_at(&self, frame: &Frame, w: usize, h: usize) -> Option<Arc<Vec<u8>>> {
        self.unless_stopped()?;
        self.vision.as_ref()?.person_mask_hq(&self.source_id, frame, w, h, self.view_epoch)
    }
    fn background_mask_at(&self, frame: &Frame, w: usize, h: usize, high_quality: bool) -> Option<Arc<Vec<u8>>> {
        self.unless_stopped()?;
        self.vision.as_ref()?.background_mask(&self.source_id, frame, (w, h), self.view_epoch, high_quality)
    }
    fn colour_preview(&self, frame: &Frame) -> Frame {
        frame.clone()
    }
}

/// What comes with a connection and is the stream's once it reads from it: the phone's clock, the rate its feed runs at and the ways in to its decoder.
struct Extras {
    clock: Option<Arc<telescope_core::clock::PhoneClock>>,
    feed_rate: Option<telescope_core::frame_rate::SharedRate>,
    fps_cell: Option<Arc<AtomicU32>>,
    timing_probe: Option<telescope_core::media::TimingProbe>,
}

/// Where frames come from while connected: H.264 through media's frame reader, or JPEGs each decoded on their own.
enum Cap {
    Frames(Box<dyn FrameReader>),
    /// own: the decoder is the source's, the only one there is, so it's used alone instead of media's JPEG decoders.
    Jpegs { feed: Box<dyn VideoFeed>, decoder: Box<dyn Decoder>, own: bool },
}

impl Cap {
    fn stopper(&self) -> Box<dyn FeedStopper> {
        match self {
            Cap::Frames(r) => r.stopper(),
            Cap::Jpegs { feed, .. } => feed.stopper(),
        }
    }

    /// The next frame, decoded right here (a first frame, or one checking a route works): (frame, bytes, count).
    fn read_frame(&mut self) -> Result<(Frame, u64, u32), FeedEnd> {
        match self {
            Cap::Frames(r) => r.read().map(|f| (f.frame, f.bytes, f.count)),
            Cap::Jpegs { feed, decoder, .. } => loop {
                let packet = feed.read()?;
                let bytes = packet.data.len() as u64;
                if let Some(frame) = decoder.decode(&packet).newest {
                    telescope_core::stats::note_decoded(1);
                    return Ok((frame, bytes, 1));
                }
                telescope_core::stats::note_drop(DropReason::DecoderFailed, 1);
            },
        }
    }
}

struct Shared {
    label: Mutex<String>,
    url: Mutex<String>,
    opener: Mutex<Opener>,
    waiting_text: Option<WaitingText>,
    media: Arc<dyn Media>,
    outputs: Arc<dyn Outputs>,
    events: Events,
    /// Which virtual camera it goes to, and the size of the picture there.
    slot_number: AtomicU32,
    /// It goes to another virtual camera and hasn't sent it anything yet.
    moved: AtomicBool,
    /// It's on its virtual camera only to carry the picture of several cameras (Worker::only_carries).
    only_carries: AtomicBool,
    /// The newest picture is the stream's own alone. Changed under the lock of `published`.
    itself: AtomicBool,
    canvas: Mutex<(Option<u32>, Option<u32>)>,
    source_id: String,
    vision: Option<VisionFeed>,
    gate: Option<Arc<crate::handover::ViewGate>>,
    /// See WorkerSetup::idle, and when this worker started: a stream is never paused in its first moments.
    idle: Option<Arc<crate::idle::IdleGate>>,
    /// Whether the frame steps were paused when the last frame came: on the worker, so a reconnect or a route move during a pause still resumes cleanly.
    was_paused: AtomicBool,
    born: Instant,
    hardware: bool,
    hardware_default: bool,
    /// Set by the pipeline while its first step runs on the card, which is the only time the decoder may leave a picture there.
    surface_wish: Option<Arc<AtomicBool>>,
    /// Where the pipeline reads the size the camera takes while it is open (FramePipeline::camera_fit), so a plain stream's pictures can be scaled to it on the card.
    camera_fit: Option<Arc<AtomicU64>>,
    /// Whether no step needs the pictures (FramePipeline::plain_steps), so the ones the card scales may wait in a short queue.
    plain_steps: Option<Arc<AtomicBool>>,
    /// How long the last picture's scaling on the card took, which isn't the steps' cost and stays out of the effort figure.
    scaled_ns: AtomicU64,
    plugin_source: bool,
    size: Mutex<(Option<u32>, Option<u32>)>,
    fps: AtomicU32,
    stop: AtomicBool,
    restart_vcam: Flag,
    /// The rate the virtual camera is open at, 0 while it isn't.
    camera_fps: AtomicU32,
    retry_now: AtomicBool,
    /// Wakes the wait between tries of a dropped stream: a stop, a new route, a route ready to take over.
    nudge: Flag,
    /// Ends the wait of the newest decoder's look at H.265 (offer_h265).
    h265_off: Mutex<Arc<Flag>>,
    waits: Waits,
    failed_tries: AtomicU32,
    parked: AtomicBool,
    vcam_free: Flag,
    settle: Mutex<Settle>,
    photo_until: Mutex<Option<Instant>>,
    /// Who waits for the next picture as it is decoded (the picture of a press on Take photo).
    wanted: Mutex<Vec<std::sync::mpsc::Sender<Frame>>>,
    /// The frame steps, and the newest packet number that made it out (one frame at a time, never an older one).
    publish: Mutex<(Box<dyn FramePipeline>, u64)>,
    /// Hand-overs from the window waiting for `publish`: they go before the next frame.
    window_waits: AtomicU64,
    next_steps: Mutex<Option<(Vec<StagedStep>, u64, u64)>>,
    /// The hiding (FrameSlot::hiding_epoch) the steps in the pipeline were handed over after: a frame that goes through them owes any later one.
    hides_up_to: AtomicU64,
    /// Steps of single plugins to swap from the next frame on, the others left as they are: (owner, stage, steps).
    next_owner_steps: Mutex<Vec<OwnerSteps>>,
    /// How many times the stream's view had turned when the steps in the pipeline were handed over (Ctx::view_epoch).
    view_epoch: AtomicU64,
    /// How many times the steps that hide things were run on the frame already out (hide_cached), so frames made before that can be told from the ones after.
    hidings: AtomicU64,
    /// Steps went into the pipeline ahead of a frame (hide_cached), so the next frame still has to be told they were replaced.
    steps_replaced: AtomicBool,
    /// The frame that was out when steps that hide things came in on the window's thread and a dark one went out in its place, until the real run of those steps on it is done or a newer frame comes.
    replay: Mutex<Option<telescope_core::media::PipelineFrame>>,
    /// Hiding was asked for on a frame with nothing of it in memory to hide from, so the picture out is still the clear one until the real run on it is published or a newer frame comes: the camera sends nothing meanwhile and keeps the frame it has.
    hiding_owed: AtomicBool,
    /// What hid something in the picture that is out (FramePipeline::hiding), None before the first one.
    hid_by: Mutex<Option<Hiding>>,
    /// A frame took steps that came in (the frame path of installing them) and no picture made under them is out yet: the hiding count goes up with the next publish, as hide_cached's does with its own, and hide_cached still has the picture out to hide.
    installed: AtomicBool,
    /// How many times steps were handed over to hide_cached: a replay of an earlier hand-over gives up its wait on the card and publishes nothing.
    handed: AtomicU64,
    /// The threads that replay the hiding, so Stop can wait for them before the stream's vision state goes.
    replays: Mutex<Vec<std::thread::JoinHandle<()>>>,
    next_colour: Mutex<Option<Vec<FrameStep>>>,
    seq: AtomicU64,
    slot: Arc<dyn FrameSlot>,
    tap: Option<Arc<dyn PacketTap>>,
    // When the newest published frame's packet came in, for the delivery log; publish overwrites the frame's own time
    newest_arrival: AtomicU64,
    /// Frames that arrived and were dropped before the steps because they couldn't keep up, so the rate that counts is what is left.
    frames_shed: AtomicU64,
    /// The pipeline's phone_could_save after the last picture, as f32 bits, for a thread that must not wait for the steps.
    phone_could_save: AtomicU32,
    /// Why the virtual camera last didn't open, as already said.
    camera_refused: Mutex<Option<String>>,
    /// Frames that made it through the steps and into the slot, which the camera loop counts the ones it skipped from. Locked around the slot's
    /// publish and the camera loop's read of the slot, so a count and the frame it was read with always agree.
    published: Mutex<u64>,
    // Where the camera loop stood in `published` when its camera closed, so the reopened one counts what went by meanwhile
    sent_through: Mutex<Option<u64>>,
    /// The number of the last frame that went to the camera, which a camera restart doesn't forget (u64::MAX before any).
    last_sent_number: AtomicU64,
    /// What this stream counts into for the stats.
    stats: Arc<SourceStats>,
    last_arrival_fps: Mutex<f32>,
    /// Where the open feed keeps the rate its sender really runs at, when it works that out.
    feed_rate: Mutex<Option<telescope_core::frame_rate::SharedRate>>,
    /// How the current decoder reports its timing, for the log when frames stop keeping up.
    timing_probe: Mutex<Option<telescope_core::media::TimingProbe>>,
    /// Where the current decoder reads the frame rate it should keep up with.
    fps_cell: Mutex<Option<Arc<AtomicU32>>>,
    camera_size: Mutex<Option<(u32, u32)>>,
    stopper: Mutex<Option<Box<dyn FeedStopper>>>,
    /// The same for the new route a hand-over is trying.
    trying: Mutex<Option<Box<dyn FeedStopper>>>,
    /// The feeds being opened right now, which a stop has to reach before they have a stopper.
    opening: Mutex<Vec<telescope_core::media::OpenStop>>,
    handover_busy: AtomicBool,
    /// A hand_over()'s reader, healthy and waiting to take over: (cap, url, taken).
    handover_ready: Mutex<Option<(Cap, String, Arc<Flag>, Extras)>>,
    handover_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// One plugin's steps for a stream behind the panels, each at its stage, and whose steps go before them within a stage.
#[derive(Default)]
pub struct OwnerSteps {
    pub owner: String,
    pub steps: Vec<(telescope_core::frame::FrameStage, FrameStep)>,
    pub after: Vec<String>,
}

/// A running stream's worker as the window uses it: StreamWorker, or a test's stand-in.
pub trait VideoWorker: Send + Sync {
    fn source_id(&self) -> Option<&str>;
    fn tap(&self) -> Option<Arc<dyn PacketTap>>;
    fn slot(&self) -> Arc<dyn FrameSlot>;
    fn set_steps(&self, steps: Vec<StagedStep>);
    fn set_colour(&self, steps: Vec<FrameStep>);
    /// Steps it already has began hiding something (Blur now on the shown stream): they run on the last frame it made, which goes out in its place.
    fn hide_behind(&self) {}
    /// One plugin's steps swapped from the next frame on, the others kept (on a stream behind the panels).
    fn replace_owner_steps(&self, _steps: OwnerSteps) {}
    fn update_output(&self, width: Option<Option<u32>>, height: Option<Option<u32>>, fps: Option<u32>);
    /// The phone sends at another rate from now on, with the virtual camera left open at the one it has.
    fn judge_by(&self, _fps: u32) {}
    fn settle(&self);
    fn hold_for_photo(&self, seconds: f32);
    /// The next picture that arrives, before any step touched it.
    fn next_picture(&self) -> std::sync::mpsc::Receiver<Frame> {
        std::sync::mpsc::channel().1
    }
    fn stop(&self);
    fn parked(&self) -> bool;
    fn set_parked(&self, parked: bool);
    /// Another virtual camera, and the size of the picture there, once it's unparked again.
    fn move_to(&self, _slot: u32, _canvas: (Option<u32>, Option<u32>), _label: &str) {}
    /// Whether it's on the first virtual camera, if at all, only to carry the picture of several cameras: its own alone never goes there.
    fn only_carries(&self, _on: bool) {}
    fn retarget(&self, url: &str, opener: Opener);
    fn can_hand_over(&self) -> bool;
    fn set_opener(&self, opener: Opener);
    fn failed_tries(&self) -> u32;
    fn last_arrival_fps(&self) -> f32;
    fn camera_size(&self) -> Option<(u32, u32)>;
    /// The size the camera's reader takes while the camera is open (what pictures are scaled to), None while it isn't.
    fn camera_fit(&self) -> Option<(u32, u32)> {
        None
    }
    fn hand_over(&self, url: &str, opener: Opener) -> bool;
}

/// Starts a stream's worker in place of StreamWorker::start.
pub type WorkerMaker = Rc<dyn Fn(WorkerSetup, Arc<dyn FrameSlot>, Events) -> Arc<dyn VideoWorker>>;

impl VideoWorker for StreamWorker {
    fn source_id(&self) -> Option<&str> {
        StreamWorker::source_id(self)
    }
    fn tap(&self) -> Option<Arc<dyn PacketTap>> {
        StreamWorker::tap(self)
    }
    fn slot(&self) -> Arc<dyn FrameSlot> {
        StreamWorker::slot(self)
    }
    fn set_steps(&self, steps: Vec<StagedStep>) {
        StreamWorker::set_steps(self, steps);
    }
    fn set_colour(&self, steps: Vec<FrameStep>) {
        StreamWorker::set_colour(self, steps);
    }
    fn hide_behind(&self) {
        StreamWorker::hide_behind(self);
    }
    fn replace_owner_steps(&self, steps: OwnerSteps) {
        StreamWorker::replace_owner_steps(self, steps);
    }
    fn update_output(&self, width: Option<Option<u32>>, height: Option<Option<u32>>, fps: Option<u32>) {
        StreamWorker::update_output(self, width, height, fps);
    }
    fn judge_by(&self, fps: u32) {
        self.shared.set_rate(fps, false);
    }
    fn settle(&self) {
        StreamWorker::settle(self);
    }
    fn hold_for_photo(&self, seconds: f32) {
        StreamWorker::hold_for_photo(self, seconds);
    }
    fn next_picture(&self) -> std::sync::mpsc::Receiver<Frame> {
        StreamWorker::next_picture(self)
    }
    fn stop(&self) {
        StreamWorker::stop(self);
    }
    fn parked(&self) -> bool {
        StreamWorker::parked(self)
    }
    fn set_parked(&self, parked: bool) {
        StreamWorker::set_parked(self, parked);
    }
    fn move_to(&self, slot: u32, canvas: (Option<u32>, Option<u32>), label: &str) {
        StreamWorker::move_to(self, slot, canvas, label);
    }
    fn only_carries(&self, on: bool) {
        self.shared.only_carries.store(on, Ordering::SeqCst);
    }
    fn retarget(&self, url: &str, opener: Opener) {
        StreamWorker::retarget(self, url, opener);
    }
    fn can_hand_over(&self) -> bool {
        StreamWorker::can_hand_over(self)
    }
    fn set_opener(&self, opener: Opener) {
        StreamWorker::set_opener(self, opener);
    }
    fn failed_tries(&self) -> u32 {
        StreamWorker::failed_tries(self)
    }
    fn last_arrival_fps(&self) -> f32 {
        StreamWorker::last_arrival_fps(self)
    }
    fn camera_size(&self) -> Option<(u32, u32)> {
        StreamWorker::camera_size(self)
    }
    fn camera_fit(&self) -> Option<(u32, u32)> {
        StreamWorker::camera_fit(self)
    }
    fn hand_over(&self, url: &str, opener: Opener) -> bool {
        StreamWorker::hand_over(self, url, opener)
    }
}

/// One stream's video worker; dropping it doesn't stop it, stop() does.
pub struct StreamWorker {
    shared: Arc<Shared>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl StreamWorker {
    /// Starts reading at once. slot is the stream's frame slot (media's stream_frames), which the plugins read.
    pub fn start(setup: WorkerSetup, media: Arc<dyn Media>, outputs: Arc<dyn Outputs>, slot: Arc<dyn FrameSlot>,
                 events: Events) -> Result<StreamWorker, String> {
        Self::start_with(Waits::default(), setup, media, outputs, slot, events)
    }

    fn start_with(waits: Waits, setup: WorkerSetup, media: Arc<dyn Media>, outputs: Arc<dyn Outputs>, slot: Arc<dyn FrameSlot>,
                  events: Events) -> Result<StreamWorker, String> {
        let mut pipeline = media.pipeline().unwrap_or_else(|e| {
            log::warn!("No frame steps for this stream: {e}");
            Box::new(NoSteps)
        });
        let stats = Hub::shared().register(&setup.source_id, setup.slot);
        stats.set_link(&setup.url, setup.plugin_source);
        stats.set_target_fps(setup.fps.max(1));
        pipeline.set_stats(stats.clone());
        pipeline.set_source(&setup.source_id);
        pipeline.set_steps(setup.steps);
        let surface_wish = pipeline.surface_wish();
        let camera_fit = pipeline.camera_fit();
        let plain_steps = pipeline.plain_steps();
        let tap = media.packet_tap();
        let view_epoch = setup.vision.as_ref().map_or(0, |f| f.service.view_epoch(&setup.source_id));
        let hides_up_to = slot.hiding_epoch();
        let shared = Arc::new(Shared {
            label: Mutex::new(setup.label), url: Mutex::new(setup.url), opener: Mutex::new(setup.opener), waiting_text: setup.waiting_text, media, outputs, events,
            slot_number: AtomicU32::new(setup.slot), moved: AtomicBool::new(false), only_carries: AtomicBool::new(false), itself: AtomicBool::new(false), canvas: Mutex::new(setup.canvas), source_id: setup.source_id, vision: setup.vision, hardware: setup.hardware_decode, hardware_default: setup.hardware_default,
            plugin_source: setup.plugin_source, size: Mutex::new((setup.width, setup.height)),
            fps: AtomicU32::new(setup.fps.max(1)), stop: AtomicBool::new(false),
            restart_vcam: Flag::default(), camera_fps: AtomicU32::new(0), retry_now: AtomicBool::new(false), nudge: Flag::default(), h265_off: Mutex::default(), waits, failed_tries: AtomicU32::new(0),
            parked: AtomicBool::new(false), vcam_free: Flag::default(), settle: Mutex::new(Settle::new(Instant::now())),
            photo_until: Mutex::new(None), wanted: Mutex::default(), surface_wish, camera_fit, plain_steps, scaled_ns: AtomicU64::new(0), publish: Mutex::new((pipeline, 0)), window_waits: AtomicU64::new(0), next_steps: Mutex::new(None), hides_up_to: AtomicU64::new(hides_up_to), next_owner_steps: Mutex::new(Vec::new()), view_epoch: AtomicU64::new(view_epoch), hidings: AtomicU64::new(0), steps_replaced: AtomicBool::new(false), replay: Mutex::new(None), hiding_owed: AtomicBool::new(false), hid_by: Mutex::new(None), installed: AtomicBool::new(false), handed: AtomicU64::new(0), replays: Mutex::new(Vec::new()), next_colour: Mutex::new(None), gate: setup.gate, idle: setup.idle, was_paused: AtomicBool::new(false), born: Instant::now(),
            seq: AtomicU64::new(1), slot, tap, newest_arrival: AtomicU64::new(0), frames_shed: AtomicU64::new(0), phone_could_save: AtomicU32::new(0), camera_refused: Mutex::new(None), published: Mutex::new(0), sent_through: Mutex::new(None), last_sent_number: AtomicU64::new(u64::MAX), stats: stats.clone(),
            last_arrival_fps: Mutex::new(0.0), feed_rate: Mutex::new(None), timing_probe: Mutex::new(None), fps_cell: Mutex::new(None), camera_size: Mutex::new(None), stopper: Mutex::new(None), trying: Mutex::new(None), opening: Mutex::new(Vec::new()),
            handover_busy: AtomicBool::new(false), handover_ready: Mutex::new(None),
            handover_thread: Mutex::new(None),
        });
        shared.vcam_free.set();
        // Its frame steps may be on the graphics card, also in a worker that is left to finish by itself
        let (card, s) = (telescope_core::busy::CARD.hold(), shared.clone());
        let thread = std::thread::Builder::new().name("stream".into()).spawn(move || {
            let (_card, s) = (card, s);
            let _counting = telescope_core::stats::bind(&s.stats);
            let _priority = telescope_core::system::prioritise_thread("virtual camera output");
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.run()));
            if let Err(e) = caught {
                // A bug here must end the stream visibly, not leave a thread the app thinks is still streaming
                let what = e.downcast_ref::<String>().cloned().or(e.downcast_ref::<&str>().map(|s| s.to_string()));
                log::error!("Stream worker crashed: {}", what.clone().unwrap_or_default());
                s.status("error", &fill(&tr("Stream error: {error}"), &[("error", &what.unwrap_or_default())]));
            }
            s.join_handover();
            s.join_replays();
            Hub::shared().unregister(&s.stats);
            let label = s.label.lock().unwrap().clone();
            log::info!("{label}: Stream ended");
            if let Some(line) = telescope_core::perf::stage_line() {
                log::info!("{label}: {line}");
            }
            s.forget_in_vision();
            (crate::window::app_hooks().release_memory)();
            s.status("idle", &tr("Not streaming"));
        }).map_err(|e| {
            Hub::shared().unregister(&shared.stats);
            e.to_string()
        })?;
        Ok(StreamWorker { shared, thread: Mutex::new(Some(thread)) })
    }

    pub fn url(&self) -> String {
        self.shared.url.lock().unwrap().clone()
    }

    /// The stream's source id, or None for the one with no id.
    pub fn source_id(&self) -> Option<&str> {
        Some(self.shared.source_id.as_str()).filter(|id| !id.is_empty())
    }

    /// The packet steps this stream's H.264 goes through (HostPackets); None for a media without them.
    pub fn tap(&self) -> Option<Arc<dyn PacketTap>> {
        self.shared.tap.clone()
    }

    pub fn slot(&self) -> Arc<dyn FrameSlot> {
        self.shared.slot.clone()
    }

    /// Swap the plugin steps from the next frame on (the panels moved to another stream, or a plugin changed its step).
    pub fn set_steps(&self, steps: Vec<StagedStep>) {
        // Read here, where the steps were made: a turn of the view after this is one these steps don't have
        let epoch = self.shared.vision.as_ref().map_or(0, |f| f.service.view_epoch(&self.shared.source_id));
        *self.shared.next_steps.lock().unwrap() = Some((steps, epoch, self.shared.slot.hiding_epoch()));
        self.shared.hide_cached();
    }

    /// The steps this stream has began hiding something: the last frame it made goes out hidden in its place.
    pub fn hide_behind(&self) {
        self.shared.hide_behind();
    }

    /// Swap one plugin's steps from the next frame on, the others left as they are (on a stream behind the panels).
    pub fn replace_owner_steps(&self, steps: OwnerSteps) {
        self.shared.next_owner_steps.lock().unwrap().push(steps);
    }

    /// Swap the colour step from the next frame on, the other steps left as they are (a LUT baked for a stream behind the panels).
    pub fn set_colour(&self, steps: Vec<FrameStep>) {
        *self.shared.next_colour.lock().unwrap() = Some(steps);
    }

    /// Update stream parameters live (None keeps one; Some(None) passes the frame size through). A new fps restarts
    /// the virtual camera; the same one again doesn't, so it doesn't flicker.
    pub fn update_output(&self, width: Option<Option<u32>>, height: Option<Option<u32>>, fps: Option<u32>) {
        let mut size = self.shared.size.lock().unwrap();
        if let Some(w) = width {
            size.0 = w;
        }
        if let Some(h) = height {
            size.1 = h;
        }
        if let Some(fps) = fps {
            self.shared.set_rate(fps, true);
        }
    }

    /// The phone is restarting its camera (a lens switch, a new size): hold off judging the link until it's back.
    pub fn settle(&self) {
        self.shared.settle.lock().unwrap().restart(Instant::now());
    }

    /// The phone is taking a photo, which can pause its video: for a while a stream that stops is reconnected quietly.
    pub fn hold_for_photo(&self, seconds: f32) {
        *self.shared.photo_until.lock().unwrap() = Some(Instant::now() + Duration::from_secs_f32(seconds));
        self.settle();
    }

    /// The next picture that arrives, before any step touched it, also while the steps are paused.
    pub fn next_picture(&self) -> std::sync::mpsc::Receiver<Frame> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.shared.wanted.lock().unwrap().push(tx);
        rx
    }

    pub fn request_stop(&self) {
        let s = &self.shared;
        s.stop.store(true, Ordering::SeqCst);
        s.restart_vcam.set();
        s.nudge.set();
        s.h265_off.lock().unwrap().set();
        for stopper in [&s.stopper, &s.trying] {
            if let Some(stopper) = stopper.lock().unwrap().as_ref() {
                stopper.stop();
            }
        }
        for open in s.opening.lock().unwrap().iter() {
            open.stop();
        }
    }

    /// Stops and waits for its threads, up to a few seconds.
    pub fn stop(&self) {
        self.request_stop();
        if let Some(t) = self.thread.lock().unwrap().take() {
            let deadline = Instant::now() + Duration::from_secs(4);
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if t.is_finished() {
                let _ = t.join();
            } else {
                log::warn!("A stream worker didn't stop in time; leaving it to finish by itself");
            }
        }
    }

    pub fn parked(&self) -> bool {
        self.shared.parked.load(Ordering::SeqCst)
    }

    /// Let go of the virtual camera while the stream is gone (so the wait screen can show), or take it back.
    pub fn set_parked(&self, parked: bool) {
        self.shared.parked.store(parked, Ordering::SeqCst);
        self.shared.restart_vcam.set();
        if parked {
            self.shared.vcam_free.wait(Duration::from_secs(1)); // the wait screen opens it next; it retries if this ran late
            // The camera's pictures go with it, so the heap they leave goes back to the system too
            (crate::window::app_hooks().release_memory_soon)();
        }
    }

    /// Goes to another virtual camera from the next time it opens one: park it first, so it lets go of the one it has.
    pub fn move_to(&self, slot: u32, canvas: (Option<u32>, Option<u32>), label: &str) {
        *self.shared.canvas.lock().unwrap() = canvas;
        *self.shared.label.lock().unwrap() = label.into();
        self.shared.slot_number.store(slot, Ordering::SeqCst);
        self.shared.moved.store(true, Ordering::SeqCst);
        self.shared.stats.set_slot(slot);
    }

    /// Reconnect through opener (at url) from the next attempt on (the phone moved to another route), and try now.
    pub fn retarget(&self, url: &str, opener: Opener) {
        *self.shared.opener.lock().unwrap() = opener;
        *self.shared.url.lock().unwrap() = url.into();
        self.shared.stats.set_link(url, self.shared.plugin_source);
        self.shared.retry_now.store(true, Ordering::SeqCst);
        self.shared.nudge.set();
    }

    /// Whether hand_over() would try now: a phone's stream that isn't stopping or trying another route already.
    pub fn can_hand_over(&self) -> bool {
        let s = &self.shared;
        !s.plugin_source && !s.stop.load(Ordering::SeqCst) && !s.handover_busy.load(Ordering::SeqCst)
    }

    /// What later reconnects open with, after a hand-over moved the stream (its URL moved with it).
    pub fn set_opener(&self, opener: Opener) {
        *self.shared.opener.lock().unwrap() = opener;
    }

    pub fn failed_tries(&self) -> u32 {
        self.shared.failed_tries.load(Ordering::SeqCst)
    }

    pub fn last_arrival_fps(&self) -> f32 {
        *self.shared.last_arrival_fps.lock().unwrap()
    }

    /// (width, height) the virtual camera last opened at.
    pub fn camera_fit(&self) -> Option<(u32, u32)> {
        self.shared.camera_fit.as_ref().and_then(|cell| telescope_core::media::unpack_camera_fit(cell.load(Ordering::Relaxed)))
    }

    pub fn camera_size(&self) -> Option<(u32, u32)> {
        *self.shared.camera_size.lock().unwrap()
    }

    /// Open url through opener next to the running stream and move over once it has kept frames coming for
    /// HANDOVER_HEALTHY; only then does the old connection close. Moved or MoveFailed says how it went.
    pub fn hand_over(&self, url: &str, opener: Opener) -> bool {
        let s = &self.shared;
        if !self.can_hand_over() {
            return false;
        }
        if s.handover_busy.swap(true, Ordering::SeqCst) {
            return false;
        }
        let (shared, url) = (self.shared.clone(), url.to_string());
        let t = std::thread::Builder::new().name("stream-handover".into())
            .spawn(move || shared.try_handover(url, opener));
        match t {
            Ok(t) => {
                *s.handover_thread.lock().unwrap() = Some(t);
                true
            }
            Err(_) => {
                s.handover_busy.store(false, Ordering::SeqCst);
                false
            }
        }
    }
}

impl Shared {
    /// A new rate to judge the stream by; the same one again does nothing. Only a rate that was picked (`reopen`) restarts the virtual camera, when it isn't
    /// open at that one: a measured one never does, nor one the phone was asked for because this computer can't keep up.
    fn set_rate(&self, fps: u32, reopen: bool) {
        if fps == 0 {
            return;
        }
        let same = self.fps.swap(fps, Ordering::SeqCst) == fps;
        if !same {
            self.stats.set_target_fps(fps);
            if let Some(cell) = self.fps_cell.lock().unwrap().as_ref() {
                cell.store(fps, Ordering::Relaxed);
            }
            self.settle.lock().unwrap().restart(Instant::now());
        }
        let open_at = self.camera_fps.load(Ordering::SeqCst);
        if reopen && open_at != fps && (open_at != 0 || !same) {
            self.restart_vcam.set();
        }
    }

    /// The rate the sender really runs at, when its feed has worked it out and it differs from what the stream is set to: taken up (true).
    fn follow_sender_rate(&self) -> bool {
        let known = self.feed_rate.lock().unwrap().as_ref().map_or(0, |cell| cell.load(Ordering::Relaxed));
        let changes = known > 0 && known != self.fps.load(Ordering::SeqCst);
        if changes {
            log::info!("The sender runs at {known} fps, not {}", self.fps.load(Ordering::SeqCst));
            self.set_rate(known, false); // measured on a running stream: the camera keeps its rate
        }
        changes
    }

    /// The virtual camera didn't open, which is tried again every few seconds: said once, until the reason changes or the stream is up again.
    fn camera_wont_open(&self, why: String) {
        if self.camera_refused.lock().unwrap().replace(why.clone()).as_ref() == Some(&why) {
            return;
        }
        self.status("warn", &fill(&tr("Virtual camera error: {error}"), &[("error", &why)]));
        (self.events)(WorkerEvent::CameraFailed(why));
    }

    fn status(&self, kind: &str, msg: &str) {
        // It takes the status bar, so a camera that still won't open is said there again
        if kind == "ok" {
            *self.camera_refused.lock().unwrap() = None;
        }
        (self.events)(WorkerEvent::Status(kind.into(), msg.into()));
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Whether the card decodes because nobody chose otherwise. The first look for the card opens a decoder, so it's made here and not on the window's thread.
    fn default_card(&self) -> bool {
        // VA-API is Linux-only, so nothing looks for a card elsewhere
        cfg!(target_os = "linux") && self.hardware_default && telescope_core::media::hardware_decode_default(cfg!(target_os = "linux"), self.media.decoding_status().hardware_device.as_deref())
    }

    fn join_handover(&self) {
        let t = self.handover_thread.lock().unwrap().take();
        if let Some(t) = t {
            let deadline = Instant::now() + self.waits.take + Duration::from_secs(1);
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }

    /// The reader the opener makes and the clock its capture times are read against (the slot takes it once the reader is the stream's).
    fn open_cap_with(&self, opener: &Opener) -> Result<(Cap, Extras), String> {
        // Listed before the stop flag is looked at, so a stop either sees this open in the list or is seen here
        let says = |kind: &'static str| {
            let events = self.events.clone();
            move |text: &str| events(WorkerEvent::Status(kind.into(), text.into()))
        };
        let open = telescope_core::media::OpenStop::with_waiting(says("info")).with_needed(says("warn"));
        self.opening.lock().unwrap().push(open.clone());
        if self.stopped() {
            // Not even begun: a hand-over's opener opens the phone's session on its route first, and nothing would release that one
            self.opening.lock().unwrap().retain(|o| !o.is(&open));
            return Err("stopped".into());
        }
        let opened = opener(&open);
        self.opening.lock().unwrap().retain(|o| !o.is(&open));
        let Opened { codec, feed, own_decoder, clock } = opened?;
        let extras = Extras { clock, feed_rate: feed.frame_rate(), fps_cell: None, timing_probe: None };
        let options = DecodeOptions { hardware: self.hardware };
        // Packets only the source understands go through its decoder, one at a time like JPEGs, newest first
        if let Some(decoder) = own_decoder {
            return Ok((Cap::Jpegs { feed, decoder, own: true }, extras));
        }
        match codec {
            Codec::Mjpeg => Ok((Cap::Jpegs { feed, decoder: self.media.decoder(codec, &options)?, own: false }, extras)),
            _ => {
                let options = DecodeOptions { hardware: self.hardware || self.default_card() };
                let mut decoder = match &self.tap {
                    Some(tap) => self.media.decoder_with_tap(codec, &options, tap.clone())?,
                    None => self.media.decoder(codec, &options)?,
                };
                if let Some(clock) = extras.clock.clone() {
                    decoder.set_phone_clock(clock);
                }
                let events = self.events.clone();
                decoder.on_keyframe_needed(Box::new(move || events(WorkerEvent::NeedsKeyframe)));
                if codec == Codec::H264 && !self.plugin_source {
                    self.offer_h265(decoder.as_mut());
                }
                if let Some(wish) = &self.surface_wish {
                    decoder.set_surface_wish(wish.clone());
                }
                let cell = decoder.target_fps_cell();
                if let Some(cell) = &cell {
                    cell.store(self.fps.load(Ordering::SeqCst), Ordering::Relaxed);
                }
                let extras = Extras { fps_cell: cell, timing_probe: decoder.timing_probe(), ..extras };
                Ok((Cap::Frames(self.media.frame_reader(feed, decoder)?), extras))
            }
        }
    }

    /// Says whether our phone may send this stream in H.265, and passes on that it goes badly. Looking at the card takes a moment, so not on this thread.
    fn offer_h265(&self, decoder: &mut dyn Decoder) {
        let events = self.events.clone();
        decoder.on_h265_trouble(Box::new(move |trouble| events(WorkerEvent::H265Trouble(trouble))));
        let (events, media, on_card) = (self.events.clone(), self.media.clone(), decoder.hardware());
        let (after, off) = (self.waits.h265_look, Arc::<Flag>::default());
        std::mem::replace(&mut *self.h265_off.lock().unwrap(), off.clone()).set();
        // A stop either finds this flag or is seen here
        if self.stopped() {
            return;
        }
        let look = move || {
            if off.wait(after) {
                return;
            }
            events(WorkerEvent::TakesH265(if on_card { media.h265_on_card() } else { H265Card::No }));
        };
        if let Err(e) = std::thread::Builder::new().name("h265-look".into()).spawn(look) {
            log::warn!("Couldn't look whether the card takes H.265: {e}");
        }
    }

    /// The stream reads from the connection these came with from now on.
    fn take_in(&self, extras: Extras) {
        self.slot.set_phone_clock(extras.clock);
        *self.feed_rate.lock().unwrap() = extras.feed_rate;
        *self.timing_probe.lock().unwrap() = extras.timing_probe;
        let mut current = self.fps_cell.lock().unwrap();
        // The rate may have changed since it opened
        if let Some(cell) = &extras.fps_cell {
            cell.store(self.fps.load(Ordering::SeqCst), Ordering::Relaxed);
        }
        *current = extras.fps_cell;
    }

    fn open_cap(&self) -> Result<Cap, String> {
        let opener = self.opener.lock().unwrap().clone();
        let (cap, extras) = self.open_cap_with(&opener)?;
        // A new connection: the crop the last one's frames had says nothing of this one's, whenever the window hears of it
        if let Some(gate) = &self.gate {
            gate.connection_reset(&self.source_id);
        }
        self.take_in(extras);
        *self.stopper.lock().unwrap() = Some(cap.stopper());
        if self.stopped() {
            cap.stopper().stop();
        }
        Ok(cap)
    }

    fn count_arrived(&self, frames: u32, bytes: u64) {
        self.stats.received(frames as u64, bytes);
        self.settle.lock().unwrap().arrived(Instant::now());
    }

    /// A frame that arrived is dropped because the next stage hadn't taken the one before.
    fn shed(&self, frames: u64) {
        self.frames_shed.fetch_add(frames, Ordering::Relaxed);
        self.stats.dropped(DropReason::Paced, frames);
        if self.steps_judged() {
            Effort::global().note_shed(frames);
        }
    }

    /// Whether what the frame steps cost says anything about the effects: they are running (not paused for want of a reader) and the stream has settled.
    fn steps_judged(&self) -> bool {
        let paused = self.slot.latest_picture().is_some() && self.paused();
        !paused && self.settle.lock().unwrap().over(Instant::now())
    }

    /// Resize and run the plugin steps on frame, then make it the frame the camera sends. One frame at a time, and
    /// never one older than what's already out. Whether it went out: a frame that breaks on the way is dropped.
    fn publish(&self, seq: u64, frame: Frame) -> bool {
        // Steps too slow for the stream would take the lock again and again while the window stands still for it
        while self.window_waits.load(Ordering::SeqCst) > 0 && !self.stopped() {
            std::thread::sleep(Duration::from_micros(100));
        }
        let mut publish = self.publish.lock().unwrap();
        if seq <= publish.1 {
            self.stats.dropped(DropReason::Late, 1);
            return false;
        }
        // Forgotten under the lock the frame is processed under, so nothing that refreshes the steps in between (hide_cached) sees a history that is gone
        let resumed = self.was_paused.swap(false, Ordering::SeqCst);
        if resumed {
            log::info!("An app is reading the camera again (or something needs frames): the frame steps and vision carry on");
        }
        let pipeline = publish.0.as_mut();
        if !self.plugin_source {
            // What looks for people or motion gets the picture as it came, which an effect could hide them in
            pipeline.let_phone_draw(phone_helps() && !self.vision.as_ref().is_some_and(VisionFeed::watched));
        }
        let arrived = frame.time_ns;
        let Ok(prepared) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // what the steps that keep pictures of their own hold is from before the gap
            if resumed {
                pipeline.forget_history();
            }
            self.prepare(pipeline, seq, frame)
        })) else {
            log::error!("Frame processing failed; dropping this frame");
            self.stats.dropped(DropReason::StepFailed, 1);
            return false;
        };
        // A frame whose crop isn't known while the phone's is changing: the picture before it stays up a moment longer
        let Some((mut out, entered, others, itself, hiding)) = prepared else {
            self.stats.dropped(DropReason::Paced, 1);
            return false;
        };
        self.newest_arrival.store(arrived, Ordering::Relaxed);
        if pipeline.take_freed() {
            (crate::window::app_hooks().release_memory_soon)();
        }
        // The one place a card picture is read back for the readers of the slot: here, on this thread, before the lock they take
        if self.slot.ram_wanted() {
            out.land_until(&|| self.stopped());
        } else if let Some((w, h)) = self.camera_fit.as_ref().and_then(|cell| telescope_core::media::unpack_camera_fit(cell.load(Ordering::Relaxed))).filter(|&(w, h)| out.keeps_fitted() && out.fits_on_card(w, h)) {
            // A picture the camera takes scaled is scaled here, off the camera's pacing thread, and kept for it and the preview
            let scaling = Instant::now();
            out.land_fitted_until(w, h, &|| self.stopped());
            self.scaled_ns.store(scaling.elapsed().as_nanos() as u64, Ordering::Relaxed);
        }
        // A frame made while Stop waited isn't published after it
        if self.stopped() {
            return false;
        }
        // A newer frame makes the one waiting for its hiding to be run stale
        *self.replay.lock().unwrap() = None;
        let installed;
        {
            let mut published = self.published.lock().unwrap();
            // Frames the camera loop queued were made under the steps before these: it forgets them and takes this one
            installed = self.installed.swap(false, Ordering::SeqCst);
            if installed {
                self.hidings.fetch_add(1, Ordering::SeqCst);
            }
            out.set_layout_at(others);
            self.itself.store(itself, Ordering::SeqCst);
            // stamped with the epoch it was made under, not the one it comes out in
            self.publish_hiding(out, entered, entered, hiding, others.is_some());
            *published += 1;
            // Made under the steps, so what the camera takes next is hidden
            self.hiding_owed.store(false, Ordering::SeqCst);
        }
        if installed {
            self.slot.wait_for_sending();
        }
        publish.1 = seq;
        self.phone_could_save.store(publish.0.phone_could_save().to_bits(), Ordering::Relaxed);
        if let Some(drawing) = publish.0.take_phone_drawing() {
            (self.events)(WorkerEvent::PhoneDraws(drawing));
        }
        true
    }

    /// The epoch a frame that goes through the steps now is made under: an older one while something began hiding that these steps don't know of yet, since they let the frame through clear.
    fn entered(&self) -> u64 {
        let epoch = self.slot.epoch();
        let (asked, known) = (self.slot.hiding_epoch(), self.hides_up_to.load(Ordering::SeqCst));
        if known < asked { known } else { epoch }
    }

    /// Whether something hides now that didn't in the picture that is out.
    fn begins_hiding(&self, hiding: &Hiding) -> bool {
        self.hid_by.lock().unwrap().as_ref().is_some_and(|before| hiding.iter().any(|h| !before.contains(h)))
    }

    /// Publishes a picture made with `hiding`: when something in it began, no layout made with the one before goes out any more. One that is a layout itself is in no other.
    /// Layouts since a hiding was asked for don't show the one before clear (FrameSlot::hide_from), and telling them again would only hold the camera up.
    /// `made` is the epoch its steps ran under, which outputs with a thread of their own were given with it.
    fn publish_hiding(&self, out: PipelineFrame, entered: u64, made: u64, hiding: Hiding, is_layout: bool) {
        let begins = self.begins_hiding(&hiding);
        let tells = begins && !is_layout && !self.slot.owes_hiding(None);
        *self.hid_by.lock().unwrap() = Some(hiding);
        self.slot.publish_picture_at(out, entered);
        if begins {
            self.slot.leave_only_from(made);
        }
        if tells {
            self.slot.began_hiding();
        }
    }

    /// New steps are only put in the pipeline when the next frame arrives, and until then the camera keeps sending the last frame it made (a feed that
    /// stalled, a long exposure). So the moment steps are handed over they go in now, and the steps that hide things (Blur now, the wait screen) run on
    /// that last frame, which goes out in its place: nothing clear is sent while it waits for a frame to hide.
    fn hide_cached(self: &Arc<Self>) {
        self.hide_latest(true);
    }

    /// The steps this stream already has start hiding something without being handed over (Blur now on the shown stream, which a stream behind the panels follows): they run on the last frame it made, which goes out in its place, as in `hide_cached`.
    pub(crate) fn hide_behind(self: &Arc<Self>) {
        self.hide_latest(false);
    }

    /// `hide_cached` for steps just handed over (`install`), or for the ones the pipeline has.
    fn hide_latest(self: &Arc<Self>, install: bool) {
        // Read here, on the thread hidings are asked for on: the steps know of every one up to now
        let asked = self.slot.hiding_epoch();
        // A replay of the last hand-over that still holds the pipeline is told at once (its wait on the card ends and what it makes is dropped), so this isn't kept waiting for it; the dark frame it stands in for is out meanwhile
        if install && self.next_steps.lock().unwrap().is_some() {
            self.handed.fetch_add(1, Ordering::SeqCst);
        }
        self.window_waits.fetch_add(1, Ordering::SeqCst);
        let publish = self.publish.lock();
        self.window_waits.fetch_sub(1, Ordering::SeqCst);
        let mut publish = publish.unwrap();
        if !install {
            self.hides_up_to.fetch_max(asked, Ordering::SeqCst);
        }
        // Read under the lock frames are published under, so a newer frame can't be taken for the one that was there
        let Some((latest, _)) = self.slot.latest_picture() else { return };
        let handed_over = if install { self.next_steps.lock().unwrap().take() } else { None };
        if install && handed_over.is_none() {
            // A frame took them first. If it went out it is hidden already; if it never did (a step failed, the view held it back), the picture out is still from before them
            if !self.installed.swap(false, Ordering::SeqCst) {
                return;
            }
            self.handed.fetch_add(1, Ordering::SeqCst);
        }
        let epoch = if let Some((steps, epoch, hides_up_to)) = handed_over {
            self.hides_up_to.fetch_max(hides_up_to, Ordering::SeqCst);
            self.steps_replaced.store(true, Ordering::SeqCst);
            self.view_epoch.store(epoch, Ordering::SeqCst);
            // what the history holds went out under the old steps: a plugin pairing frames must not get one that was clear before a Blur came on
            self.slot.forget_history();
            publish.0.as_mut().set_steps(steps);
            epoch
        } else {
            self.view_epoch.load(Ordering::SeqCst)
        };
        let pipeline = publish.0.as_mut();
        let made = self.entered();
        let mut entered = made;
        // The frame that was out before a dark one took its place, while its hiding is still to be run for real
        let pending = self.replay.lock().unwrap().take();
        let cached = pending.clone().unwrap_or(latest);
        let ctx = Ctx { stop: &self.stop, source_id: self.source_id.clone(), vision: self.vision.as_ref().map(|f| f.service.clone()), view_epoch: epoch, entry_epoch: entered, slot: &self.slot, layout: None, hurried: true, superseded: None };
        let hiding = pipeline.hiding(&ctx);
        let is_layout = cached.metadata().layout_at().is_some();
        // This is the window's thread, which can't wait for the graphics card, and a dark stand-in would flash on the camera. The whole picture in memory is hidden as it is; with only the copy scaled to the camera's size in memory (a stream the card scales), that copy is what the camera is showing, so it is hidden instead and the real run on the whole picture follows
        let camera_fit = self.camera_fit.as_ref().and_then(|cell| telescope_core::media::unpack_camera_fit(cell.load(Ordering::Relaxed)));
        let (in_hand, from_copy) = match cached.landed() {
            Some(whole) => (whole, false),
            None => match camera_fit.and_then(|(w, h)| cached.landed_fitted(w, h)) {
                Some(copy) => (copy, true),
                // A picture still on the card is left as it is out, and the worker's thread lands it and does the real run
                None => {
                    let marked = self.slot.owes_hiding(None);
                    *self.replay.lock().unwrap() = Some(cached);
                    self.handed.fetch_add(1, Ordering::SeqCst);
                    self.slot.forget_history();
                    {
                        // Under the lock the camera sends under: what it queued is from before and goes nowhere, and the clear picture it has isn't sent again until the hidden one is out
                        let _published = self.published.lock().unwrap();
                        self.hidings.fetch_add(1, Ordering::SeqCst);
                        self.hiding_owed.store(true, Ordering::SeqCst);
                    }
                    self.slot.wait_for_sending();
                    if self.begins_hiding(&hiding) {
                        self.slot.withhold(true);
                        self.slot.leave_only_from(self.entered());
                        if !is_layout && !marked {
                            self.slot.began_hiding();
                        }
                    }
                    self.start_replay();
                    return;
                }
            },
        };
        let hidden = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pipeline.hide_again(in_hand.clone(), &ctx))).unwrap_or_else(|_| {
            log::error!("Hiding the frame on the camera failed");
            None
        });
        let (mut out, changed) = match (hidden, pending) {
            (Some(out), _) => {
                let changed = !Arc::ptr_eq(&out.data, &in_hand.data);
                // Nothing was hidden on the scaled copy: the whole picture goes back out as it was, not the smaller one
                if from_copy && !changed {
                    (cached.clone(), false)
                } else {
                    (telescope_core::media::PipelineFrame::from(out), changed)
                }
            }
            // Nothing is left to hide, and the dark frame that went out for it isn't needed
            (None, Some(before)) => (before, false),
            (None, None) => {
                let _published = self.published.lock().unwrap();
                self.slot.hiding_done(entered);
                return;
            }
        };
        if !install {
            // Only now that there is something to hide: a stream with nothing to hide keeps the history a plugin pairing frames reads, and a replay still running isn't cut short for nothing
            self.handed.fetch_add(1, Ordering::SeqCst);
            self.slot.forget_history();
            entered = self.entered();
        }
        {
            let mut published = self.published.lock().unwrap();
            // Counted under the lock the camera reads frames with, so a frame it already has queued is known to be from before
            self.hidings.fetch_add(1, Ordering::SeqCst);
            // Hidden as a whole, the other streams in it are too
            if changed {
                out.set_layout_at(None);
            }
            self.publish_hiding(out, entered, made, hiding, is_layout);
            *published += 1;
            self.hiding_owed.store(false, Ordering::SeqCst);
        }
        self.slot.wait_for_sending();
        if changed {
            *self.replay.lock().unwrap() = Some(cached);
            self.start_replay();
        }
    }

    /// Runs the real hiding on the frame in `replay` on its own thread.
    fn start_replay(self: &Arc<Self>) {
        let (shared, handed) = (self.clone(), self.handed.load(Ordering::SeqCst));
        // Listed under the lock Stop takes them by, so one started after Stop is either seen by it or not started
        let mut replays = self.replays.lock().unwrap();
        replays.retain(|t| !t.is_finished());
        if self.stopped() {
            return;
        }
        match std::thread::Builder::new().name("hide-replay".into()).spawn(move || shared.replay_hidden(handed)) {
            Ok(thread) => replays.push(thread),
            Err(e) => log::error!("Couldn't start the thread that hides the frame on the camera ({e}); it stays as it is until the next frame"),
        }
    }

    /// Waits for the replays to end (a stop ends their wait on the card) before the stream's vision state goes, up to a few seconds.
    fn join_replays(&self) {
        let threads = std::mem::take(&mut *self.replays.lock().unwrap());
        let deadline = Instant::now() + Duration::from_secs(3);
        for t in threads {
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }

    /// The real run of the steps that hide things on the frame that was out, once a dark one has gone out in its place: this waits for the graphics card, so it isn't on the window's thread.
    fn replay_hidden(&self, handed: u64) {
        // Nothing is asked of the card or the vision service for a stream that was stopped
        if self.stopped() {
            return;
        }
        // Landed before the pipeline is taken, holding no lock, so the wait on the card doesn't hold up the frames or the window's hand-overs
        let Some(original) = self.replay.lock().unwrap().clone() else { return };
        let landed = original.land_until(&|| self.stopped());
        let mut publish = self.publish.lock().unwrap();
        // Gone when a newer frame was published since, or another run took it; and a newer hand-over leaves the frame to its own run
        if self.handed.load(Ordering::SeqCst) != handed || self.stopped() {
            return;
        }
        if self.replay.lock().unwrap().take().is_none() {
            return;
        }
        let epoch = self.view_epoch.load(Ordering::SeqCst);
        let entered = self.entered();
        let ctx = Ctx { stop: &self.stop, source_id: self.source_id.clone(), vision: self.vision.as_ref().map(|f| f.service.clone()), view_epoch: epoch, entry_epoch: entered, slot: &self.slot, layout: None, hurried: false, superseded: Some((&self.handed, handed)) };
        let hiding = publish.0.hiding(&ctx);
        let hidden = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| publish.0.hide_again(landed, &ctx))).unwrap_or_else(|_| {
            log::error!("Hiding the frame on the camera failed");
            None
        });
        let mut published = self.published.lock().unwrap();
        // Made for steps that a newer hand-over replaced, so it is neither published nor lost: that hand-over hides the frame again
        if self.handed.load(Ordering::SeqCst) != handed {
            // The pipeline noted these steps as done, and no picture out has them: the next hand-over must hide the frame again, not take it for done
            publish.0.forget_history();
            let mut pending = self.replay.lock().unwrap();
            pending.get_or_insert(original);
            return;
        }
        // The dark frame stays out unless there is something better, and nothing is published after Stop
        let out = hidden.filter(|_| !self.stopped());
        // Hidden, or nothing to hide after all: either way the frame out is the one to send
        self.hiding_owed.store(false, Ordering::SeqCst);
        let Some(mut out) = out else {
            self.slot.withhold(false);
            self.slot.hiding_done(entered);
            return;
        };
        self.hidings.fetch_add(1, Ordering::SeqCst);
        out.set_layout_at(None);
        self.publish_hiding(out.into(), entered, entered, hiding, original.metadata().layout_at().is_some());
        *published += 1;
    }

    /// _prepare: the steps as they are now, the frame at its size, and the frame through the steps.
    /// Hands back the epoch the pipeline was in when the steps began on the frame too, FrameSlot::hidings then for a frame that can show other streams, and what hides in it; None for a frame to hold back (ViewGate::for_frame_checked).
    fn prepare(&self, pipeline: &mut dyn FramePipeline, seq: u64, frame: Frame) -> Option<(telescope_core::media::PipelineFrame, u64, Option<u64>, bool, Hiding)> {
        let next_steps = self.next_steps.lock().unwrap().take();
        let replaced = next_steps.is_some() | self.steps_replaced.swap(false, Ordering::SeqCst);
        if let Some((steps, epoch, hides_up_to)) = next_steps {
            pipeline.set_steps(steps);
            self.hides_up_to.fetch_max(hides_up_to, Ordering::SeqCst);
            self.installed.store(true, Ordering::SeqCst);
            self.view_epoch.store(epoch, Ordering::SeqCst);
            // what was published before went out under the old steps (hide_cached did this too when there was a frame to hide)
            self.slot.forget_history();
        }
        let mut changed = replaced;
        if let Some(steps) = self.next_colour.lock().unwrap().take() {
            pipeline.replace_steps("colour", telescope_core::frame::FrameStage::Colour, steps);
            changed = true;
        }
        for OwnerSteps { owner, steps, after } in std::mem::take(&mut *self.next_owner_steps.lock().unwrap()) {
            pipeline.replace_staged(&owner, steps, &after);
            changed = true;
        }
        // The decoder's speed trial compares delivery rates, which these steps change
        if changed {
            self.stats.steps_changed();
        }
        let (rw, rh) = *self.size.lock().unwrap();
        let mask_space = telescope_core::frame::MaskSpace {
            source_size: (frame.width, frame.height),
            source_epoch: self.gate.as_ref().map_or(0, |gate| gate.source_epoch(&self.source_id)),
            warp: None,
            crop_unsure: false,
        };
        let mut frame = match (rw, rh) {
            (None, None) => frame,
            _ => stretch(&frame, rw.unwrap_or(frame.width), rh.unwrap_or(frame.height)),
        };
        frame.mask_space = mask_space;
        // Its number before the steps see it: what a person mask is worked out once by (slot.publish numbers what goes out)
        frame.number = seq;
        // The phone's window this frame shows, when its tags say (vision maps what it finds through it)
        let mut phone_crop = None;
        if let Some(gate) = &self.gate {
            let checked = gate.for_frame_checked(&self.source_id, &frame, crate::shell::now_s(), replaced);
            if let Some(lens) = gate.take_expired(&self.source_id) {
                (self.events)(WorkerEvent::LensWaitOver(lens));
            }
            let checked = checked?;
            if let Some((view, source_crop)) = checked.changed {
                pipeline.replace_steps("view", telescope_core::frame::FrameStage::View, telescope_core::view_step::steps_in(&view, source_crop));
            }
            frame.mask_space.crop_unsure = checked.unsure;
            phone_crop = checked.crop;
        }
        if let Some(feed) = &self.vision {
            let size = (frame.width, frame.height);
            let changed = {
                let mut sizes = feed.frame_sizes.lock().unwrap();
                let changed = sizes.get(&self.source_id) != Some(&size);
                if changed {
                    sizes.insert(self.source_id.clone(), size);
                }
                changed
            };
            if changed {
                (self.events)(WorkerEvent::FrameSizeChanged(size.0, size.1));
            }
        }
        // vision looks for people in the frame before the view (view_controller.process_frame)
        // A frame still on the card is only brought into memory when one of them is going to look at it
        let people_due = self.vision.as_ref().is_some_and(|f| f.service.people_due(&self.source_id));
        let now_s = telescope_core::time::monotonic_ns() as f64 / 1e9;
        let motion_due = self.vision.as_ref().and_then(|f| f.motion.as_ref()).is_some_and(|m| m.due(&self.source_id, now_s));
        // A copy for them: the frame keeps the decoder's picture, so a stream converting it on the card does so for every frame and the colours never switch ways
        // One the phone still drew something into isn't looked at: it stops as soon as they watch
        let (people_due, motion_due) = (people_due && frame.phone_drew == 0, motion_due && frame.phone_drew == 0);
        let seen = (people_due || motion_due).then(|| frame.materialise());
        if let (true, Some(seen)) = (people_due, &seen) {
            let feed = self.vision.as_ref().expect("a feed");
            let upright = feed.upright.lock().unwrap().of(&self.source_id).for_frame(seen.width, seen.height);
            let upright = telescope_core::vision::Upright { sent: phone_crop.unwrap_or(upright.sent), ..upright };
            feed.service.feed_raw(&self.source_id, seen, upright);
        }
        if let (true, Some(seen)) = (motion_due, &seen) {
            let feed = self.vision.as_ref().expect("a feed");
            let upright = feed.upright.lock().unwrap().of(&self.source_id).for_frame(seen.width, seen.height);
            let upright = telescope_core::vision::Upright { sent: phone_crop.unwrap_or(upright.sent), ..upright };
            feed.motion.as_ref().expect("a watch").feed(seen, &self.source_id, Some(&upright), now_s);
        }
        // read before the steps run: a change of steps while they do leaves this frame marked as from before it
        let entered = self.entered();
        let mut ctx = Ctx { stop: &self.stop, source_id: self.source_id.clone(), vision: self.vision.as_ref().map(|f| f.service.clone()), view_epoch: self.view_epoch.load(Ordering::SeqCst), entry_epoch: entered, slot: &self.slot, layout: None, hurried: false, superseded: None };
        // Both read first: whatever begins to hide while the steps run is taken for not in this frame. The cover is decided before what hides is read, so that has it
        let others = pipeline.shows_others(&self.source_id).then(|| self.slot.hidings());
        let itself = pipeline.shows_itself(&self.source_id);
        let hiding = pipeline.hiding(&ctx);
        ctx.layout = others;
        Some((pipeline.process_picture(frame, &ctx), entered, others, itself, hiding))
    }

    /// Whether the frame steps and vision are paused: only the main camera's stream, once an app has not read the camera and nothing has
    /// needed frames for a while (idle.rs), and never in a stream's first moments. H.264 decoding goes on (its pictures depend on each other), JPEGs
    /// aren't decoded at all, and the camera keeps sending the last picture, which an app that opens it sees until the next frame is made, a frame time or so after it appears.
    fn paused(&self) -> bool {
        let Some(gate) = self.idle.as_ref().filter(|_| self.slot_number.load(Ordering::SeqCst) == 0 && !self.moved.load(Ordering::SeqCst)) else { return false };
        gate.idle() && self.born.elapsed().as_nanos() as u64 >= gate.quiet_needed_ns() && !self.stopped()
    }

    /// Whether the camera has its first frame and is paused, noting it in the log the first time.
    fn demand_paused(&self) -> bool {
        // The slot's lock only once the gate says paused: the reader asks before every picture
        if self.paused() && self.wanted.lock().unwrap().is_empty() && self.slot.latest_picture().is_some() {
            if !self.was_paused.swap(true, Ordering::SeqCst) {
                log::info!("No app is reading the camera: the frame steps and vision pause, the stream stays up");
                (crate::window::app_hooks().release_memory_soon)();
            }
            return true;
        }
        false
    }

    /// A decoded frame from the steps thread or a reconnect, dropped while paused unless the camera still waits for its first frame to be sized: whether it went out.
    fn accept(&self, seq: u64, frame: Frame) -> bool {
        for wanted in self.wanted.lock().unwrap().drain(..) {
            let _ = wanted.send(frame.clone());
        }
        if self.demand_paused() {
            return false;
        }
        let began = Instant::now();
        self.scaled_ns.store(0, Ordering::Relaxed);
        let published = self.publish(seq, frame);
        self.stats.steps_busy(began.elapsed().as_nanos() as u64);
        // What the steps cost tells the effects whether to work less; a frame that never went out says nothing
        if published && self.settle.lock().unwrap().over(began) {
            let interval_ns = 1_000_000_000 / self.fps.load(Ordering::SeqCst).max(1) as u64;
            // The card's scaling is the camera's work, not the effects': it would lower every stream's effect level
            let steps_ns = (began.elapsed().as_nanos() as u64).saturating_sub(self.scaled_ns.load(Ordering::Relaxed));
            Effort::global().note_frame(steps_ns, interval_ns);
        }
        published
    }

    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::SeqCst)
    }

    /// The stream's vision and motion state goes once no frame can ask for it any more: dropped earlier, an in-flight frame's mask request
    /// makes it again, with a thread that stays. This is the thread that does the asking, so it holds even when stop() gave up waiting for it.
    fn forget_in_vision(&self) {
        let Some(feed) = self.vision.as_ref().filter(|_| !self.source_id.is_empty()) else { return };
        feed.owners.release(&self.source_id, feed.owner, || {
            feed.service.drop_stream(&self.source_id);
            if let Some(motion) = &feed.motion {
                motion.drop_stream(&self.source_id);
            }
        });
    }

    fn run(self: &Arc<Self>) {
        let url = self.url.lock().unwrap().clone();
        self.status("info", &if self.plugin_source { tr("Connecting...") } else { fill(&tr("Connecting to {url}..."), &[("url", &url)]) });
        let mut failed = false; // the phone may be reachable another way by now, so the host looks for it (see "waiting")
        let mut last_failure = None;
        while !self.stopped() {
            let url = self.url.lock().unwrap().clone();
            let mut cap = match self.open_cap() {
                Ok(cap) => cap,
                Err(e) => {
                    if is_new_failure(&mut last_failure, &e) {
                        log::info!("Opening the stream failed: {e}");
                    }
                    failed = true;
                    // Counted as a reconnect's are, so recovery can tell a USB forward that never worked from one that is new
                    if url == *self.url.lock().unwrap() {
                        self.failed_tries.fetch_add(1, Ordering::SeqCst);
                    }
                    let secs = self.waits.again.as_secs().to_string();
                    let own = self.waiting_text.as_ref().map(|f| f()).filter(|t| !t.is_empty());
                    self.status("waiting", &own.unwrap_or_else(|| fill(&tr("Can't reach the phone's stream. Trying again in {seconds} s…"), &[("seconds", &secs)])));
                    self.restart_vcam.wait(self.waits.again);
                    self.restart_vcam.clear();
                    continue;
                }
            };
            last_failure = None;
            // The first frame runs through the steps so the camera's size accounts for them (a 90° turn swaps sides). One that is turned away
            // (its lens or crop isn't known yet) isn't the connection's fault: a later one goes out, and opening again would start that over
            let mut turned_away = 0;
            let ended = loop {
                match cap.read_frame() {
                    Ok(first) => {
                        self.count_arrived(first.2, first.1);
                        let seq = self.next_seq();
                        if self.publish(seq, first.0) && self.slot.latest_picture().is_some() {
                            break None;
                        }
                        turned_away += 1;
                        if turned_away == FIRST_FRAMES || self.stopped() {
                            break Some(FeedEnd::Closed);
                        }
                    }
                    Err(e) => break Some(e),
                }
            };
            if let Some(end) = ended {
                if matches!(end, FeedEnd::Stopped) {
                    break;
                }
                drop(cap);
                failed = true; // the host has the wait screen up by now, or soon, until it hears the stream is back
                if turned_away == 0 && url == *self.url.lock().unwrap() {
                    self.failed_tries.fetch_add(1, Ordering::SeqCst);
                }
                self.status("waiting", &tr("Waiting for the first frame…"));
                self.restart_vcam.wait(self.waits.again);
                self.restart_vcam.clear();
                continue;
            }
            if failed {
                failed = false;
                (self.events)(WorkerEvent::Reconnected);
            }
            let reader_done = Arc::new(Flag::default());
            let reader = {
                let (s, done) = (self.clone(), reader_done.clone());
                std::thread::Builder::new().name("stream-reader".into()).spawn(move || {
                    let _counting = telescope_core::stats::bind(&s.stats);
                    let _priority = telescope_core::system::prioritise_thread("frame receive and decode");
                    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.read_frames(cap)));
                    if caught.is_err() {
                        log::error!("Stream reader crashed; reconnecting");
                    }
                    // Wake the camera loop so a reader that died doesn't leave the last frame frozen on the camera
                    done.set();
                    s.restart_vcam.set();
                }).expect("a thread for the stream reader")
            };
            while !self.stopped() && !reader_done.is_set() {
                self.restart_vcam.clear();
                // Asked for between the look above and the clear: the wake-up that came with it is gone
                if self.stopped() || reader_done.is_set() {
                    break;
                }
                if self.parked.load(Ordering::SeqCst) {
                    self.restart_vcam.wait(self.waits.again);
                    continue;
                }
                let failed_camera = !self.run_vcam(&reader_done);
                if self.stopped() {
                    break;
                }
                if failed_camera && !self.restart_vcam.is_set() {
                    // The camera failed rather than being asked to restart; back off before reopening it.
                    self.restart_vcam.wait(self.waits.again);
                }
            }
            if let Some(stopper) = self.stopper.lock().unwrap().as_ref() {
                stopper.stop();
            }
            let _ = reader.join();
            if self.stopped() {
                break;
            }
        }
    }

    /// Pull frames off the wire as fast as they come, reconnecting when the stream drops; returns at a stop.
    fn read_frames(self: &Arc<Self>, first: Cap) {
        let mut cap = Some(first);
        loop {
            if self.stopped() {
                return;
            }
            if let Some(moved) = self.take_handover() {
                cap = Some(moved);
                continue;
            }
            let ended = match cap.as_mut() {
                Some(Cap::Frames(reader)) => self.read_h264(reader.as_mut()),
                Some(Cap::Jpegs { feed, own: false, .. }) => self.read_jpegs(feed.as_mut(), &mut jpeg_decoders(self)),
                Some(Cap::Jpegs { feed, decoder, own: true }) => {
                    // Its decoder goes to the decoding thread; a reconnect opens the feed again and asks for a new one
                    self.read_jpegs(feed.as_mut(), &mut vec![std::mem::replace(decoder, Box::new(NoDecoder))])
                }
                None => return,
            };
            match ended {
                Ended::Stopped => return,
                Ended::Moved(new) => {
                    cap = Some(new);
                    continue;
                }
                Ended::Dropped => {}
            }
            // The dropped stream's decoder and pictures go now, not after the wait for the phone, and the heap they leave goes back to the system
            drop(cap.take());
            (crate::window::app_hooks().release_memory_soon)();
            let Some(new) = self.reconnect() else { return };
            cap = Some(new);
            self.settle.lock().unwrap().restart(Instant::now());
            self.status("ok", &tr("Stream reconnected"));
            (self.events)(WorkerEvent::Reconnected);
        }
    }

    /// The thread that runs the frame steps on what decoding hands it, the newest picture first (a few wait only while the card scales for the camera), so decoding goes straight on to the next picture.
    fn spawn_steps(self: &Arc<Self>, frames: Arc<Newest<(u64, Frame)>>) -> std::thread::JoinHandle<()> {
        let s = self.clone();
        std::thread::Builder::new().name("stream-steps".into()).spawn(move || {
            let _counting = telescope_core::stats::bind(&s.stats);
            let _priority = telescope_core::system::prioritise_thread("frame steps");
            loop {
                let (next, stale) = frames.take_counting();
                if stale > 0 {
                    s.shed(stale as u64);
                }
                let Some((seq, frame)) = next else { break };
                s.accept(seq, frame);
            }
        }).expect("a thread for the frame steps")
    }

    /// How many pictures may wait for the steps, and how long: a few when the card will scale this one for the open camera and no step needs it (the scale now and then takes a little over a frame time, which they ride out), else only the newest.
    /// The decoder holds six surfaces for everything, so three is what is left for waiting. A picture older than two frame periods is dropped, never shown late.
    fn hand_off_for(&self, frame: &Frame) -> (usize, Option<Duration>) {
        // Tests stand in for Windows, the only place the card scales
        let scaled = cfg!(any(windows, test))
            && self.plain_steps.as_ref().is_some_and(|p| p.load(Ordering::Relaxed))
            && self.camera_fit.as_ref().and_then(|cell| telescope_core::media::unpack_camera_fit(cell.load(Ordering::Relaxed))).is_some_and(|(w, h)| frame.surface().is_some_and(|s| s.can_fit(w, h)));
        if !scaled {
            return (1, None);
        }
        let mut fps = self.fps.load(Ordering::SeqCst).max(1) as f32;
        let arriving = *self.last_arrival_fps.lock().unwrap();
        if arriving > 1.0 {
            fps = fps.min(arriving);
        }
        (3, Some(Duration::from_secs_f32(2.0 / fps)))
    }

    /// H.264: this thread decodes, and a second one runs the steps, so the next picture decodes while the last goes through them. One that
    /// the steps haven't taken by the time the next is decoded is dropped, so slow steps skip frames instead of lagging, except for the few that wait while the card scales (hand_off_for).
    fn read_h264(self: &Arc<Self>, reader: &mut dyn FrameReader) -> Ended {
        let newest: Arc<Newest<(u64, Frame)>> = Arc::default();
        let steps = self.spawn_steps(newest.clone());
        // Dropped on the way out, a panic in the reader included, so the steps thread has ended before the reader is reported finished
        let _steps = FeedThreads { newest: newest.clone(), threads: vec![steps] };
        loop {
            if self.stopped() {
                break Ended::Stopped;
            }
            if let Some(moved) = self.take_handover() {
                break Ended::Moved(moved);
            }
            // While the steps are paused the pictures would only be dropped, so they're decoded (the next one then needs no keyframe) but never handed over
            let read = if self.demand_paused() {
                reader.read_unseen().map(|a| self.count_arrived(a.count, a.bytes))
            } else {
                reader.read().map(|f| {
                    self.count_arrived(f.count, f.bytes);
                    let (kept, max_age) = self.hand_off_for(&f.frame);
                    let dropped = newest.put_keeping((self.next_seq(), f.frame), kept, max_age);
                    if dropped > 0 {
                        self.shed(dropped as u64);
                    }
                })
            };
            match read {
                Ok(()) => {}
                Err(FeedEnd::Stopped) if self.stopped() => break Ended::Stopped,
                Err(e) => {
                    log::info!("The stream ended: {e:?}");
                    break Ended::Dropped;
                }
            }
        }
    }

    /// JPEGs: the newest packet goes to the decoders; one nobody took in time is dropped, so a slow decoder skips frames instead of letting them queue up as lag. The decoders hand their pictures to one steps thread the way H.264's reader does, so a decoder never waits for the steps.
    fn read_jpegs(self: &Arc<Self>, feed: &mut dyn VideoFeed, decoders: &mut Vec<Box<dyn Decoder>>) -> Ended {
        let newest: Arc<Newest<(u64, telescope_core::media::Packet)>> = Arc::default();
        let frames: Arc<Newest<(u64, Frame)>> = Arc::default();
        let broken = Arc::new(AtomicBool::new(false));
        // The newest picture number passed to the steps, so a decoder that finishes behind another one doesn't put an older picture in front of it
        let handed = Arc::new(Mutex::new(0u64));
        // Made first so it is dropped last: the decoders have ended before the steps are told no more comes
        let _steps = FeedThreads { newest: frames.clone(), threads: vec![self.spawn_steps(frames.clone())] };
        let threads: Vec<_> = decoders.drain(..).map(|mut decoder| {
            let (s, newest, frames, broken, handed) = (self.clone(), newest.clone(), frames.clone(), broken.clone(), handed.clone());
            std::thread::spawn(move || {
                let _counting = telescope_core::stats::bind(&s.stats);
                decode_jpegs(decoder.as_mut(), &newest, &broken, &s.stats, || s.demand_paused(), |seq, frame| {
                    let mut handed = handed.lock().unwrap();
                    if seq < *handed {
                        s.shed(1);
                    } else {
                        *handed = seq;
                        if frames.put((seq, frame)) {
                            s.shed(1);
                        }
                    }
                })
            })
        }).collect();
        // Dropped on the way out, a panic in the feed included, so the decoders have ended before the reader is reported finished
        let _decoders = FeedThreads { newest: newest.clone(), threads };
        loop {
            if self.stopped() {
                break Ended::Stopped;
            }
            if let Some(moved) = self.take_handover() {
                break Ended::Moved(moved);
            }
            // A decoder that keeps crashing leaves nothing publishing; reconnect for fresh ones instead of freezing the camera
            if broken.load(Ordering::SeqCst) {
                log::error!("A JPEG decoder crashed; reconnecting");
                break Ended::Dropped;
            }
            match feed.read() {
                Ok(packet) => {
                    self.count_arrived(1, packet.data.len() as u64);
                    // A packet no decoder had taken yet is replaced by this one, so a slow decoder skips frames instead of lagging
                    if newest.put((self.next_seq(), packet)) {
                        self.shed(1);
                    }
                }
                Err(FeedEnd::Stopped) if self.stopped() => break Ended::Stopped,
                Err(_) => break Ended::Dropped,
            }
        }
    }

    fn reconnect(self: &Arc<Self>) -> Option<Cap> {
        self.stats.dropped_off();
        let on_hold = || self.photo_until.lock().unwrap().is_some_and(|until| Instant::now() < until);
        let mut quiet = on_hold();
        if quiet {
            self.status("info", &tr("The video is paused while the phone takes a photo"));
        } else {
            self.status("reconnecting", &tr("Stream dropped - reconnecting"));
        }
        let mut failures = 0u32;
        // Whether the card shows a source's own reason for not coming back
        let mut explained = false;
        while !self.stopped() {
            // A photo that lost the camera never brings the video back: this has to be reported as a drop after all
            if quiet && !on_hold() {
                quiet = false;
                self.status("reconnecting", &tr("Stream dropped - reconnecting"));
            }
            let delay = (self.waits.dropped)(failures);
            let (until, slept_at) = (Instant::now() + delay, std::time::SystemTime::now());
            while Instant::now() < until {
                if self.stopped() {
                    return None;
                }
                if self.retry_now.load(Ordering::SeqCst) || self.handover_ready.lock().unwrap().is_some() {
                    break;
                }
                // The computer slept (its clock moved on, the one for waits didn't): the network may be back, so try straight away
                if slept_at.elapsed().is_ok_and(|gone| gone > delay + Duration::from_secs(5)) {
                    failures = 0;
                    break;
                }
                // Woken by a stop, a new route or a hand-over; the rest of the time a slice, to notice a superseded worker
                self.nudge.wait(until.saturating_duration_since(Instant::now()).min(Duration::from_millis(500)));
                self.nudge.clear();
            }
            self.retry_now.store(false, Ordering::SeqCst);
            if let Some(moved) = self.take_handover() {
                return Some(moved);
            }
            let url = self.url.lock().unwrap().clone();
            match self.open_cap() {
                Ok(mut cap) => {
                    if let Ok((frame, bytes, count)) = cap.read_frame() {
                        self.count_arrived(count, bytes);
                        let seq = self.next_seq();
                        // Like any frame: not run through the steps while they are paused, since the camera is already sending the cached picture
                        self.accept(seq, frame);
                        return Some(cap);
                    }
                }
                // A source that knows why says so, as when it first connects
                Err(e) => {
                    log::debug!("Reopening the stream failed: {e}");
                    let own = self.waiting_text.as_ref().map(|f| f()).filter(|t| !t.is_empty());
                    if own.is_some() || explained {
                        explained = own.is_some();
                        self.status("reconnecting", &own.unwrap_or_else(|| tr("Stream dropped - reconnecting")));
                    }
                }
            }
            if url == *self.url.lock().unwrap() {
                self.failed_tries.fetch_add(1, Ordering::SeqCst); // a retarget() meanwhile makes it a try on the old url
            }
            failures = failures.saturating_add(1);
        }
        None
    }

    fn try_handover(self: &Arc<Self>, url: String, opener: Opener) {
        let taken = Arc::new(Flag::default());
        let mut handed = false;
        // Only the opening counts for the stream (the feed it makes keeps counting its link's drops), not the frames read to see the route works
        let opened = {
            let _counting = telescope_core::stats::bind(&self.stats);
            self.open_cap_with(&opener)
        };
        match opened {
            Ok((mut cap, extras)) => {
                *self.trying.lock().unwrap() = Some(cap.stopper());
                let healthy = self.healthy(&mut cap);
                *self.trying.lock().unwrap() = None;
                if healthy {
                    *self.handover_ready.lock().unwrap() = Some((cap, url.clone(), taken.clone(), extras));
                    self.nudge.set();
                    let give_up = Instant::now() + self.waits.take;
                    while !taken.wait(Duration::from_millis(100)) {
                        if self.stopped() || Instant::now() >= give_up {
                            break; // a stop waits for this thread, so it doesn't wait out the rest
                        }
                    }
                    let mut ready = self.handover_ready.lock().unwrap();
                    // Gone from there: the reader has it, even if it hasn't got round to saying so
                    handed = !ready.as_ref().is_some_and(|r| Arc::ptr_eq(&r.2, &taken));
                    if !handed {
                        *ready = None;
                    }
                }
            }
            Err(e) => log::info!("Trying the new route failed: {e}"),
        }
        self.handover_busy.store(false, Ordering::SeqCst);
        if !handed && !self.stopped() {
            (self.events)(WorkerEvent::MoveFailed(url));
        }
    }

    /// Read (and decode, so it's ready to carry on) until frames have come without a gap for a while.
    fn healthy(&self, cap: &mut Cap) -> bool {
        let start = Instant::now();
        let (mut since, mut last) = (start, start);
        while !self.stopped() && last - start < self.waits.hand_over {
            if cap.read_frame().is_err() {
                return false;
            }
            let now = Instant::now();
            if now - last > self.waits.gap {
                since = now; // a gap: the time without one starts over
            }
            last = now;
            if now - since >= self.waits.healthy {
                return true;
            }
        }
        false
    }

    /// The new route's reader, if one is ready to take over; the stream moves to it.
    fn take_handover(&self) -> Option<Cap> {
        let (cap, url, taken, extras) = self.handover_ready.lock().unwrap().take()?;
        taken.set();
        self.take_in(extras);
        *self.url.lock().unwrap() = url.clone();
        self.stats.set_link(&url, self.plugin_source);
        *self.stopper.lock().unwrap() = Some(cap.stopper());
        self.settle.lock().unwrap().restart(Instant::now());
        log::info!("Stream moved to {url}");
        (self.events)(WorkerEvent::Moved(url));
        Some(cap)
    }

    /// What the camera takes from a picture of the stream: fitted to its size `want` on the card when the card can, else the whole picture in memory (landed here
    /// if nobody did). None when the card failed to land a picture that has no honest stand-in (uncropped, ungraded), which the camera must not send: it goes on with
    /// the last good one. The bool is whether the card fitted it.
    fn take_for_camera(&self, picture: &PipelineFrame, want: (u32, u32)) -> Option<(Frame, bool)> {
        take_for_camera(picture, want, &|| self.stopped())
    }

    /// src fitted to the camera's size `want`. A frame that came off the card already fitted is fitted again from its whole picture (one of `cards`, by number) when
    /// the size changed since, so it isn't scaled twice. None when that picture can't be had (take_for_camera).
    fn fit_for_camera(&self, src: &Frame, cards: &[(u64, PipelineFrame)], want: (u32, u32)) -> Option<Frame> {
        fit_for_camera(src, cards, want, &|| self.stopped())
    }

    /// Tells the pipeline what size the camera takes (None once it is closed), which decides whether the card scales a plain stream's pictures before they come down.
    fn set_camera_fit(&self, size: Option<(u32, u32)>) {
        if let Some(cell) = &self.camera_fit {
            cell.store(size.map_or(0, telescope_core::media::pack_camera_fit), Ordering::Relaxed);
        }
    }

    /// How many hidings the camera loop has to know of: the ones run on the frame already out, and the ones asked for since (FrameSlot::hiding_epoch).
    fn hidings_so_far(&self) -> u64 {
        self.hidings.load(Ordering::SeqCst) + self.slot.hiding_epoch()
    }

    /// Whether the newest picture is from before a hiding that was asked for, so the camera mustn't send it.
    fn owes_hiding(&self) -> bool {
        self.hiding_owed.load(Ordering::SeqCst) || self.slot.owes_hiding(None)
    }

    /// Watches for apps reading this stream's camera, where that can be told.
    fn watch_reader(&self, slot_number: u32) -> Reader {
        let gone_at = Arc::new(AtomicU64::new(0));
        let told = gone_at.clone();
        let read = AtomicBool::new(false);
        let watch = self.outputs.watch_slot(slot_number, Box::new(move |watched| {
            // One no app has read yet has nobody who could come right back
            let had = read.fetch_or(watched, Ordering::SeqCst);
            told.store(if watched { 0 } else if had { telescope_core::time::monotonic_ns().max(1) } else { 1 }, Ordering::SeqCst);
        }));
        if let Some(watch) = &watch {
            watch.start();
        }
        Reader { watch, gone_at, after: self.waits.unread_after }
    }

    /// Up to which picture none goes to the virtual camera just opened: a stream that several cameras are put into there, and wasn't on the
    /// camera before, made those without them, and one of them may be hidden in that picture. The other way round, one that carried several
    /// cameras until it was moved here still has their joined picture, which isn't this camera's.
    fn not_for_here(&self) -> u64 {
        if !self.moved.load(Ordering::SeqCst) {
            return 0;
        }
        // No frame is on its way through the steps under this lock, and what comes after it knows of the move
        let mut publish = self.publish.lock().unwrap();
        let several = publish.0.shows_others(&self.source_id);
        if let Some((_, count)) = self.slot.latest_picture().filter(|(picture, _)| several || picture.metadata().layout_at().is_some()) {
            return count;
        }
        self.moved.store(false, Ordering::SeqCst);
        0
    }

    /// Open the virtual camera at the current size and fps and feed it until a stop or a restart. False if it failed.
    fn run_vcam(&self, reader_done: &Flag) -> bool {
        let Some((picture, _)) = self.slot.latest_picture() else { return false };
        let src0 = picture.metadata();
        let slot_number = self.slot_number.load(Ordering::SeqCst); // the same one until it's closed, whatever move_to says meanwhile
        let canvas = *self.canvas.lock().unwrap();
        let cam_w = canvas.0.unwrap_or(src0.width);
        let cam_h = canvas.1.unwrap_or(src0.height);
        // An app already reading the camera (the wait screen's) keeps it at that size; frames are fitted to it.
        let (cam_w, cam_h) = Some(slot_number).filter(|n| !telescope_core::output::goes_nowhere(*n)).and_then(|n| self.outputs.locked_size(n)).unwrap_or((cam_w, cam_h));
        let mut fps = self.fps.load(Ordering::SeqCst);
        self.camera_fps.store(fps, Ordering::SeqCst);
        self.vcam_free.clear();
        let nowhere = telescope_core::output::goes_nowhere(slot_number);
        let result = if nowhere { Ok(Box::new(Nowhere((cam_w, cam_h))) as Box<dyn VideoOutput>) } else { self.outputs.open(slot_number, cam_w, cam_h, fps) };
        let mut cam: Box<dyn VideoOutput> = match result {
            Ok(cam) => cam,
            Err(e) => {
                self.camera_fps.store(0, Ordering::SeqCst);
                self.vcam_free.set();
                self.camera_wont_open(e);
                return false;
            }
        };
        *self.camera_refused.lock().unwrap() = None;
        let mut opening = self.outputs.opening(slot_number);
        let nv12 = !self.outputs.formats().contains(&PixelFormat::I420) && self.outputs.formats().contains(&PixelFormat::Nv12);
        // Name the camera the way other apps list it.
        let shown_as = self.outputs.slots().into_iter().find(|s| s.slot == slot_number).map(|s| s.name)
            .unwrap_or_else(|| cam.device());
        *self.camera_size.lock().unwrap() = Some((cam_w, cam_h));
        self.set_camera_fit(Some(cam.fit_size().unwrap_or((cam_w, cam_h))));
        (self.events)(WorkerEvent::VcamOpened(cam_w, cam_h));
        (self.events)(WorkerEvent::Running(Running { size: (cam_w, cam_h), fps, camera: shown_as }));
        let period = Duration::from_secs_f64(1.0 / fps as f64);
        let arrived = self.stats.totals();
        let (mut t0, mut bytes0, mut recv0) = (Instant::now(), arrived.bytes, arrived.received);
        let mut shed0 = self.frames_shed.load(Ordering::Relaxed);
        let mut weak_streak = 0;
        let mut slow_windows = 0;
        let mut pacer = Pacer::new(period);
        let (mut seen, mut fitted): (u64, Option<Frame>) = (self.not_for_here(), None);
        let mut fitted_to = (cam_w, cam_h);
        let mut told_fit = (0, 0);
        // Frames that came in while the last one was being paced, each with how many had been published by then, and the newest one sent
        let mut queued: std::collections::VecDeque<(Frame, u64)> = std::collections::VecDeque::new();
        // How many times the steps that hide things had been run on the frame already out when the queue was last looked at
        let mut hidings = self.hidings_so_far();
        let mut urgent = false;
        let mut shown: Option<Frame> = None;
        // The pictures that came off the card already fitted to the camera's size (the ones queued, and the one shown), by number, to fit them again at another size
        let mut fitted_on_card: Vec<(u64, PipelineFrame)> = Vec::new();
        // Whether the last picture had to come off the card whole, which the stream then lands for the camera before it goes out
        let mut lands_whole = false;
        // How many frames had been published when the last one was sent, to count the ones skipped since: none yet for a first camera, whose first frame
        // passes over the ones that came in while it opened
        let mut published_then = match self.sent_through.lock().unwrap().take() {
            Some(CAUGHT_UP) => *self.published.lock().unwrap(), // after a park: what was published while the camera was let go isn't skipped
            other => other.unwrap_or(0),
        };
        let reader = if nowhere { Reader { watch: Some(Box::new(NeverRead)), gone_at: Arc::new(AtomicU64::new(1)), after: self.waits.unread_after } } else { self.watch_reader(slot_number) };
        let mut sent_at = Instant::now();
        // Since when nothing could go out for something that began hiding, and whether the camera was sent a dark picture meanwhile
        let mut held: Option<(Instant, bool)> = None;
        let mut ok = true;
        let mut delivery_log = telescope_core::time::DeliveryLog::from_env();
        let mut watch = telescope_core::perf::StallWatch::new();
        let context = || (telescope_core::perf::DecoderKind::of(&self.media.decoding_status().backends), telescope_core::perf::foreground());
        while !self.stopped() && !self.restart_vcam.is_set() && !self.parked.load(Ordering::SeqCst) && !reader_done.is_set() {
            // A new frame goes out as soon as it's ready. The last one is resent only after two periods without one,
            // so a frame that's a little late isn't held back behind a resend.
            // Frames are picked up while the pacing runs, so a burst isn't thinned down to its last frame
            // Another rate without a reopen: the camera is fed and the stream judged by that one from here
            let rate = self.fps.load(Ordering::SeqCst);
            if rate != fps {
                fps = rate;
                pacer.period = Duration::from_secs_f64(1.0 / fps as f64);
            }
            // The gap while the steps are paused isn't a stall of the stream
            let paused = self.paused();
            self.stats.set_camera_read(reader.certain().then(|| !reader.nobody()));
            self.slot.set_resting(paused);
            if paused {
                watch.rest();
            }
            // Read first, so a hiding from here on ends the wait below at once
            let begun = self.slot.hidings();
            // What it was sent last shows something that is hidden since, in this stream or in another one laid out in it
            let clear = self.owes_hiding() || shown.as_ref().is_some_and(|f| f.outdated_layout(self.slot.hidings()));
            if !clear {
                held = None;
            } else if shown.is_some() {
                let (mut since, darkened) = *held.get_or_insert_with(|| (Instant::now(), false));
                // The wait for the new layout counts from when this stream has hidden its own picture, however long that takes on a slow computer
                if self.owes_hiding() {
                    since = Instant::now();
                    held = Some((since, darkened));
                }
                // Nobody sees it go dark while no app reads the camera, and one that opens it now mustn't be shown the last picture. Whoever watches gets that one blurred
                // past recognition, also for as long as the layout doesn't come again
                if !darkened && (reader.nobody() || !self.owes_hiding() && since.elapsed() >= LAYOUT_WAIT) {
                    held = Some((since, true));
                    let want = cam.fit_size().unwrap_or((cam_w, cam_h));
                    let blurred = shown.as_ref().filter(|_| !reader.nobody()).and_then(|f| telescope_core::image::soft_patches(&f.flattened(CAMERA_BACKGROUND), want.0, want.1));
                    let stand_in = blurred.unwrap_or_else(|| Frame::dark(want.0, want.1, shown.as_ref().map_or(PixelFormat::I420, |f| f.format)));
                    let ready = if nv12 { to_nv12(&stand_in) } else { stand_in.clone() };
                    if cam.send_now(&ready).is_ok() {
                        (fitted, fitted_to, shown) = (Some(ready), want, Some(stand_in));
                        sent_at = Instant::now();
                    }
                }
            }
            // Nobody reads the camera: its pictures stay where they are but for one now and then, which keeps it looking alive. Hiding something always goes out
            if shown.is_some() && !urgent && sent_at.elapsed() < self.waits.unread && reader.nobody() && self.hidings_so_far() == hidings && !clear {
                watch.rest();
                queued.clear();
                // Nothing is made for it either. On Windows the size also decides how the pictures are decoded
                if cfg!(target_os = "linux") {
                    self.set_camera_fit(None);
                }
                {
                    let published = self.published.lock().unwrap();
                    published_then = *published;
                    seen = self.slot.latest_picture().map_or(seen, |(_, count)| count);
                }
                self.slot.wait_newer_or_hiding(seen, begun, UNREAD_LOOK);
                continue;
            }
            if let Some(timeout) = pacer.listen(Instant::now(), !queued.is_empty()) {
                self.slot.wait_newer(seen, timeout);
            }
            // The count is read with the frame, under the lock publishing takes, or a frame published in between would be counted as skipped now and again when it goes out
            let (latest, published_at, hid, owed, not_joined) = {
                let published = self.published.lock().unwrap();
                let not_joined = slot_number == 0 && self.itself.load(Ordering::SeqCst) && self.only_carries.load(Ordering::SeqCst);
                (self.slot.latest_picture(), *published, self.hidings_so_far(), self.owes_hiding(), not_joined)
            };
            // The camera reads pixels. A card picture of another size than the camera's is fitted on the card and only the camera's size comes back; any other
            // is landed whole, by the stream before it goes out once this has asked (one that came before that is landed here, with no lock held)
            if lands_whole && !reader.nobody() {
                self.slot.want_ram();
            }
            let want_now = cam.fit_size().unwrap_or((cam_w, cam_h));
            if !reader.nobody() {
                self.set_camera_fit(Some(want_now));
            }
            let mut ready: Option<(Frame, u64)> = None;
            // A picture from before a hiding isn't taken while it owes that, or it would still go out ahead of the hidden one
            let newest = latest.as_ref().map_or(seen, |(_, count)| *count);
            if not_joined {
                seen = newest;
            }
            if let Some((picture, count)) = latest.filter(|(_, count)| !owed && *count != seen) {
                lands_whole = !picture.fits_on_card(want_now.0, want_now.1) && picture.picture().is_some_and(|p| p.in_place().is_none());
                // A frame a plugin replaced in the slot has its number and other pixels, so it is never fitted from the picture it replaced
                let number = picture.metadata().number;
                fitted_on_card.retain(|(n, _)| *n != number);
                match self.take_for_camera(&picture, want_now) {
                    Some((mut frame, on_card)) => {
                        frame.set_layout_at(picture.metadata().layout_at());
                        if on_card {
                            fitted_on_card.push((number, picture));
                        }
                        ready = Some((frame, count));
                    }
                    // The card failed to land it and what it left is no honest picture: passed over, so the camera repeats the last good frame
                    None => seen = count,
                }
            }
            // The next frame sent is the hidden one: a camera that thins frames to its reader's rate must not drop it
            urgent |= forget_before_hiding(&mut queued, &mut hidings, hid);
            if let Some((src, count)) = ready {
                seen = count;
                self.moved.store(false, Ordering::SeqCst);
                keep_for_sending(&mut queued, src, published_at);
            }
            // Only what is queued or shown can be fitted again
            fitted_on_card.retain(|(n, _)| queued.iter().any(|(f, _)| f.number == *n) || shown.as_ref().is_some_and(|f| f.number == *n));
            // Layouts from before something began hiding in one of their streams go nowhere, and the next one isn't thinned out
            let begun = self.slot.hidings();
            queued.retain(|(f, _)| !f.outdated_layout(begun));
            let outdated = shown.as_ref().is_some_and(|f| f.outdated_layout(begun));
            urgent |= outdated;
            // Hiding was asked for and the hidden picture isn't made yet: nothing goes out until it is, the camera keeps the frame it has
            if owed || self.owes_hiding() || outdated && queued.is_empty() {
                self.slot.wait_newer(newest, Duration::from_millis(5));
                continue;
            }
            let next = match pacer.pick(Instant::now(), &mut queued, fitted.is_some()) {
                Pick::Wait => continue,
                Pick::New(frame, at) => Some((*frame, at)),
                Pick::Resend => None,
            };
            // A hiding that came after the frame was taken: it's not sent, the next pass takes the hidden one
            if self.hidings_so_far() != hidings {
                continue;
            }
            {
                let new_frame = next.is_some();
                let started = Instant::now();
                // An app that took another size than the camera was opened at gets frames fitted to that one, or they'd be fitted twice
                let want = cam.fit_size().unwrap_or((cam_w, cam_h));
                if want != told_fit {
                    told_fit = want;
                    (self.events)(WorkerEvent::CameraFit(want.0, want.1));
                }
                let (src, fresh_at) = match next {
                    Some((src, at)) => {
                        // A frame a plugin replaced in the slot goes out again but isn't another one
                        let fresh = src.number != self.last_sent_number.load(Ordering::Relaxed);
                        watch.frame(telescope_core::time::monotonic_ns(), &context);
                        // One that can't be fitted honestly isn't sent: the next pass sends what comes next, or the last good frame again
                        let Some(fit) = self.fit_for_camera(&src, &fitted_on_card, want) else { continue };
                        fitted = Some(if nv12 { to_nv12(&fit) } else { fit });
                        fitted_to = want;
                        shown = Some(src.clone());
                        (src, fresh.then_some(at))
                    }
                    None => {
                        let src = shown.clone().unwrap();
                        if want != fitted_to {
                            let Some(fit) = self.fit_for_camera(&src, &fitted_on_card, want) else { continue };
                            fitted = Some(if nv12 { to_nv12(&fit) } else { fit });
                            fitted_to = want;
                        }
                        (src, None)
                    }
                };
                // What was hidden is out of sight at once, and an animation would only let it through again bit by bit
                let covered = opening.as_mut().filter(|_| !urgent).and_then(|o| o.over(fitted.as_ref().unwrap()));
                if covered.is_none() {
                    opening = None;
                }
                let going = covered.as_ref().or(fitted.as_ref()).unwrap();
                let began = telescope_core::time::monotonic_ns();
                // Fitting and converting took time: a hiding published meanwhile is looked for again under the lock it is published under, and a hiding published after that waits for the send (FrameSlot::wait_for_sending), so a clear frame never goes out after a hiding was published
                let published = self.published.lock().unwrap();
                // Whatever begins hiding after the check, here or in another stream of this layout, waits for the send
                let sending = self.slot.sending();
                // Read before the check, so a hiding that comes right after it is newer than this
                let asked = self.slot.hiding_epoch().max(self.slot.leaves_from());
                if self.hidings_so_far() != hidings || self.owes_hiding() || src.outdated_layout(self.slot.hidings()) {
                    continue;
                }
                cam.goes_with(telescope_core::media::Leave { slot: self.slot.clone(), entered: asked, layout: src.layout_at() });
                // Not held while the camera takes the frame: the window needs this lock to hide, and a camera can hang
                drop(published);
                let sent = if urgent { cam.send_now(going) } else { cam.send(going) };
                drop(sending);
                if let Err(e) = sent {
                    self.status("warn", &fill(&tr("Virtual camera error: {error}"), &[("error", &e)]));
                    (self.events)(WorkerEvent::CameraFailed(e.to_string()));
                    // A new frame that didn't go is counted here, and the ones the burst passed over before it; a resend isn't another frame
                    if let Some(at) = fresh_at {
                        self.stats.dropped(DropReason::Unknown, 1);
                        self.stats.dropped(DropReason::Paced, at.saturating_sub(published_then).saturating_sub(1));
                        published_then = at;
                        // Sent again after the reopen it's a repeat, not a second count
                        self.last_sent_number.store(src.number, Ordering::Relaxed);
                    }
                    ok = false;
                    break;
                }
                urgent = false;
                sent_at = Instant::now();
                telescope_core::time::span("camera", began);
                if let Some(published_at) = fresh_at {
                    // Frames made since the last one sent that this one passed over: a burst thinned to what the queue can keep
                    self.stats.dropped(DropReason::Paced, published_at.saturating_sub(published_then).saturating_sub(1));
                    published_then = published_at;
                    self.last_sent_number.store(src.number, Ordering::Relaxed);
                    self.stats.delivered();
                } else {
                    // The same picture again: nothing new came in time, or the camera was reopened on the last one
                    self.stats.repeated();
                }
                if let (true, Some(log)) = (new_frame, delivery_log.as_mut()) {
                    log.delivered(src.number, self.newest_arrival.load(Ordering::Relaxed), src.time_ns);
                }
                pacer.sent(started, Instant::now());
            }
            let elapsed = t0.elapsed();
            if elapsed >= self.waits.window {
                if cam.outdated() {
                    self.restart_vcam.set(); // the camera was installed or updated while streaming
                }
                let secs = elapsed.as_secs_f64();
                let (src_w, src_h) = self.slot.latest_picture().map_or((cam_w, cam_h), |(f, _)| (f.metadata().width, f.metadata().height));
                // Frames that came from the phone, not what the camera was sent: resends of the last frame padded that out.
                let Counts { received: recv_now, bytes: bytes_now, .. } = self.stats.totals();
                let arrival_fps = (recv_now - recv0) as f64 / secs;
                *self.last_arrival_fps.lock().unwrap() = arrival_fps as f32;
                // What the steps took of them: frames dropped on the way in (a decoder or steps that can't keep up) don't count as keeping up
                let shed_now = self.frames_shed.load(Ordering::Relaxed);
                let delivered_fps = (recv_now - recv0).saturating_sub(shed_now - shed0) as f64 / secs;
                (self.events)(WorkerEvent::Rate { fps: delivered_fps, size: (src_w, src_h) });
                let arrived_now = (recv_now - recv0).max(1) as f32;
                let could_save = f32::from_bits(self.phone_could_save.load(Ordering::Relaxed));
                let slow = self.steps_judged() && steps_too_slow(could_save, (shed_now - shed0) as f32 / arrived_now);
                slow_windows = if slow { slow_windows + 1 } else { 0 };
                if slow_windows == SLOW_WINDOWS && !PHONE_HELPS.swap(true, Ordering::Relaxed) {
                    log::info!("This computer can't keep up with the effects: the phone is asked to draw them");
                }
                let mbps = (bytes_now - bytes0) as f64 * 8.0 / secs / 1_000_000.0;
                // Warn only if frames sustainedly arrive well under the target rate. A window that started while the
                // phone was still settling says nothing about the link, and nothing at all is a dropped link.
                // The sender's own rate comes before the judgement: a camera that runs at 25 isn't behind a rate of 30
                if self.follow_sender_rate() {
                    weak_streak = 0;
                    (t0, bytes0, recv0, shed0) = (Instant::now(), bytes_now, recv_now, shed_now);
                    continue;
                }
                let judged = self.settle.lock().unwrap().judges(t0);
                let struggling = judged && delivered_fps > 0.0 && delivered_fps < fps as f64 * 0.85;
                weak_streak = if struggling { weak_streak + 1 } else { 0 };
                let net_kind = if weak_streak >= 2 { "net_warn" } else { "net" };
                watch.window(secs, delivered_fps as f32, mbps as f32, judged, &context);
                telescope_core::perf::note_window(slot_number, telescope_core::time::monotonic_ns(), delivered_fps as f32, mbps as f32);
                // Once as the warning appears, so a copy of the diagnostics says which stage was the slow part
                if weak_streak == 2 {
                    let probe = self.timing_probe.lock().unwrap().clone();
                    let mut parts = vec![format!("Frames aren't keeping up ({delivered_fps:.1} of {fps} fps).")];
                    parts.extend(probe.and_then(|p| p()).map(|line| format!("{line}.")));
                    parts.extend(telescope_core::perf::stage_line());
                    parts.push(format!("In front: {}.", telescope_core::perf::foreground().label()));
                    log::info!("{}", parts.join(" "));
                }
                // Frames but no bytes means the reader can't tell
                let counted = bytes_now > bytes0 || recv_now == recv0;
                self.status(net_kind, &if counted { format!("{mbps:.1} Mbps") } else { "-".into() });
                (t0, bytes0, recv0, shed0) = (Instant::now(), bytes_now, recv_now, shed_now);
            }
        }
        // A requested reopen takes frame periods too, so the count carries over unless the camera was let go on purpose
        let parked = self.parked.load(Ordering::SeqCst);
        *self.sent_through.lock().unwrap() = Some(if parked { CAUGHT_UP } else { published_then });
        self.set_camera_fit(None);
        self.slot.set_resting(false);
        drop(reader);
        drop(cam);
        self.camera_fps.store(0, Ordering::SeqCst);
        self.vcam_free.set();
        ok
    }
}

/// What the camera takes from `picture` (Shared::take_for_camera).
fn take_for_camera(picture: &PipelineFrame, want: (u32, u32), cancel: &dyn Fn() -> bool) -> Option<(Frame, bool)> {
    // One of the camera's size that can be read where the card put it needs no copy at all
    if let Some(there) = picture.in_place().filter(|f| (f.width, f.height) == want) {
        return Some((there, true));
    }
    // One in memory already (another reader landed it, or the stream did for the camera) is fitted from there, not read back a second time
    let taken = match picture.landed() {
        Some(whole) => (whole, false),
        None => match picture.land_fitted_until(want.0, want.1, cancel) {
            Some(fitted) => (fitted, true),
            None => (picture.land_until(cancel), false),
        },
    };
    (picture.stood_in() != Some(StandIn::Unprocessed)).then_some(taken)
}

/// src fitted to `want` (Shared::fit_for_camera).
fn fit_for_camera(src: &Frame, cards: &[(u64, PipelineFrame)], want: (u32, u32), cancel: &dyn Fn() -> bool) -> Option<Frame> {
    if (src.width, src.height) != want {
        if let Some((_, picture)) = cards.iter().find(|(number, _)| *number == src.number) {
            if let Some(fitted) = picture.land_fitted_until(want.0, want.1, cancel) {
                return Some(fitted);
            }
            let whole = picture.land_until(cancel);
            return (picture.stood_in() != Some(StandIn::Unprocessed)).then(|| fit_frame(&whole.flattened(CAMERA_BACKGROUND), want.0, want.1));
        }
    } else if src.surface().is_some() {
        return Some(src.clone());
    }
    Some(fit_frame(&src.flattened(CAMERA_BACKGROUND), want.0, want.1))
}

/// The steps that hide things were run on the frame already out since the queue was last looked at (`hid` times against `seen`): what's queued was made before, with the room in it, and never goes out.
fn forget_before_hiding(queued: &mut std::collections::VecDeque<(Frame, u64)>, seen: &mut u64, hid: u64) -> bool {
    let hid_since = hid != *seen;
    if hid_since {
        *seen = hid;
        queued.clear();
    }
    hid_since
}

/// Queues a new picture to be sent, the oldest going once more wait than a burst may; a plugin's replacement of the last one takes its place.
fn keep_for_sending(queued: &mut std::collections::VecDeque<(Frame, u64)>, src: Frame, published_at: u64) {
    match queued.back_mut() {
        Some(back) if back.0.number == src.number => back.0 = src,
        _ => {
            queued.push_back((src, published_at));
            // The next frame sent adds what went to its skipped count
            while queued.len() > BURST_KEPT {
                queued.pop_front();
            }
        }
    }
}

/// What the camera loop does next.
enum Pick {
    /// Nothing is due yet.
    Wait,
    /// A picture waiting in the queue goes out, with how many had been published when it was.
    New(Box<Frame>, u64),
    /// Nothing new came in time, so the last picture goes again.
    Resend,
}

/// The steps that hide something in a picture, by plugin and stage.
type Hiding = Vec<(String, telescope_core::frame::FrameStage)>;

/// How long a camera waits for a new layout once something began hiding in the last one, before it shows that one blurred: longer than a stalled stream's layout takes to be drawn again on a busy computer.
const LAYOUT_WAIT: Duration = Duration::from_millis(500);
/// How often a camera nobody reads gets a picture.
const UNREAD_EVERY: Duration = Duration::from_secs(1);
/// How long after the last reader left a camera counts as unread, for apps that open it again right away.
const UNREAD_AFTER: Duration = Duration::from_secs(2);
/// How soon a reader who comes is noticed when no new picture comes.
const UNREAD_LOOK: Duration = Duration::from_millis(50);

/// Whether an app reads a stream's camera, as far as that can be told.
struct Reader {
    watch: Option<Box<dyn telescope_core::output::Held>>,
    /// When the last one left (ns), 0 while one reads it or nothing was heard yet.
    gone_at: Arc<AtomicU64>,
    /// Waits::unread_after
    after: Duration,
}

impl Reader {
    /// Whether it's certain that nobody has read it for a while.
    fn nobody(&self) -> bool {
        let gone = self.gone_at.load(Ordering::SeqCst);
        gone != 0 && telescope_core::time::monotonic_ns().saturating_sub(gone) >= self.after.as_nanos() as u64 && self.certain()
    }

    fn certain(&self) -> bool {
        self.watch.as_ref().is_some_and(|w| w.certain())
    }
}

/// The virtual camera of a stream that has none (goes_nowhere): nobody reads it, so nothing is made for it.
struct Nowhere((u32, u32));

impl VideoOutput for Nowhere {
    fn send(&mut self, _frame: &Frame) -> Result<(), String> {
        Ok(())
    }
    fn size(&self) -> (u32, u32) {
        self.0
    }
    fn device(&self) -> String {
        tr("One picture")
    }
}

struct NeverRead;

impl telescope_core::output::Held for NeverRead {
    fn start(&self) {}
    fn stop(&self) {}
    fn running(&self) -> bool {
        true
    }
    fn certain(&self) -> bool {
        true
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(watch) = &self.watch {
            watch.stop();
        }
    }
}

/// When the camera loop sends, as decisions on a clock it is handed so tests can run it on a made-up one. The gap between sends is counted from where the last one began, so what it costs to fit, convert and send a picture comes out of the gap instead of adding to it; the wait before a resend is counted from where it ended, so a resend never lands on the moment a new picture is due.
struct Pacer {
    period: Duration,
    began: Option<Instant>,
    ended: Option<Instant>,
}

impl Pacer {
    fn new(period: Duration) -> Pacer {
        Pacer { period, began: None, ended: None }
    }

    /// The last send began and ended at these moments.
    fn sent(&mut self, began: Instant, ended: Instant) {
        self.began = Some(began);
        self.ended = Some(ended);
    }

    /// How long until the loop has something to do: a queued picture waits out the gap, the last one is resent only after two periods without a new one, so a frame that's a little late isn't held back behind a resend.
    fn wait(&self, now: Instant, queued: bool) -> Duration {
        let (from, after) = if queued { (self.began, self.period / 2) } else { (self.ended, 2 * self.period) };
        from.map_or(Duration::ZERO, |t| (t + after).saturating_duration_since(now))
    }

    /// How long the loop sleeps for a new picture before it looks at what to send, or not at all when a queued one is due.
    fn listen(&self, now: Instant, queued: bool) -> Option<Duration> {
        let wait = self.wait(now, queued);
        (!queued || !wait.is_zero()).then(|| wait.min(Duration::from_millis(100)).max(Duration::from_millis(1)))
    }

    /// What goes out at now: a burst from the phone is paced to at most twice the camera's rate, oldest first.
    fn pick(&self, now: Instant, queue: &mut std::collections::VecDeque<(Frame, u64)>, have_last: bool) -> Pick {
        let paced = self.began.is_some_and(|t| now.saturating_duration_since(t) < self.period / 2);
        let due = self.ended.is_none_or(|t| now.saturating_duration_since(t) >= 2 * self.period);
        if !paced {
            if let Some((frame, at)) = queue.pop_front() {
                return Pick::New(Box::new(frame), at);
            }
        }
        if paced || !due || !have_last { Pick::Wait } else { Pick::Resend }
    }
}

/// Decodes the newest packets until the feed is finished. A packet that makes the decoder panic is dropped; a few in a row set broken and end the thread.
fn decode_jpegs(decoder: &mut dyn Decoder, newest: &Newest<(u64, telescope_core::media::Packet)>, broken: &AtomicBool, stats: &SourceStats, mut paused: impl FnMut() -> bool, mut publish: impl FnMut(u64, Frame)) {
    const MAX_CRASHES_IN_A_ROW: u32 = 3;
    let mut crashes = 0;
    while let Some((seq, packet)) = newest.take() {
        if paused() {
            continue;
        }
        // The decoders time themselves (perf's "decode"), so this doesn't
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decoder.decode(&packet))) {
            Ok(decoded) => {
                crashes = 0;
                if let Some(frame) = decoded.newest {
                    stats.decoded(1);
                    publish(seq, frame);
                } else {
                    stats.dropped(DropReason::DecoderFailed, 1);
                }
            }
            Err(_) => {
                stats.dropped(DropReason::DecoderFailed, 1);
                crashes += 1;
                log::error!("A JPEG decoder crashed on a packet; it was dropped");
                if crashes >= MAX_CRASHES_IN_A_ROW {
                    broken.store(true, Ordering::SeqCst);
                    return;
                }
            }
        }
    }
}

/// The threads that work through what a reader hands over, told no more comes and waited for when this goes (a panic in the reader too).
struct FeedThreads<T> {
    newest: Arc<Newest<T>>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl<T> Drop for FeedThreads<T> {
    fn drop(&mut self) {
        self.newest.finish();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Stands in for a source's decoder once it's gone to the decoding thread.
struct NoDecoder;

impl Decoder for NoDecoder {
    fn decode(&mut self, _packet: &telescope_core::media::Packet) -> telescope_core::media::Decoded {
        telescope_core::media::Decoded { newest: None, count: 0 }
    }
    fn hardware(&self) -> bool {
        false
    }
}

/// Frames through unchanged, for a media without frame steps.
struct NoSteps;

impl FramePipeline for NoSteps {
    fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
    fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
        frame
    }
    fn is_empty(&self) -> bool {
        true
    }
}

enum Ended {
    Stopped,
    Dropped,
    Moved(Cap),
}

/// The decoders for a JPEG feed: one, or two side by side on a computer with cores to spare.
fn jpeg_decoders(s: &Shared) -> Vec<Box<dyn Decoder>> {
    let options = DecodeOptions { hardware: s.hardware };
    (0..mjpeg_decoders()).filter_map(|_| s.media.decoder(Codec::Mjpeg, &options).ok()).collect()
}

/// frame scaled to exactly width x height (cv2.resize), for a stream asked to pass on a set size.
fn stretch(frame: &Frame, width: u32, height: u32) -> Frame {
    if (frame.width, frame.height) == (width, height) || frame.format != PixelFormat::I420 {
        return frame.clone();
    }
    // A picture the decoder left on the card has no pixels in memory until asked
    let frame = &frame.materialise();
    let mut out = vec![0u8; PixelFormat::I420.size(width, height)];
    let (sy, su, sv) = frame.i420_planes().unwrap();
    let (cw, ch) = (width.div_ceil(2) as usize, height.div_ceil(2) as usize);
    let (oy, rest) = out.split_at_mut((width * height) as usize);
    let (ou, ov) = rest.split_at_mut(cw * ch);
    let (fw, fh) = (frame.width as usize, frame.height as usize);
    resize_linear_into(sy, fw, fh, 1, oy, width as usize, (0, 0, width as usize, height as usize));
    resize_linear_into(su, fw.div_ceil(2), fh.div_ceil(2), 1, ou, cw, (0, 0, cw, ch));
    resize_linear_into(sv, fw.div_ceil(2), fh.div_ceil(2), 1, ov, cw, (0, 0, cw, ch));
    let mut f = Frame::new(width, height, PixelFormat::I420, out);
    f.number = frame.number;
    f.time_ns = frame.time_ns;
    f.capture_ns = frame.capture_ns;
    f.phone_share = frame.phone_share;
    f.phone_lens = frame.phone_lens.clone();
    f.phone_drew = frame.phone_drew;
    f
}

/// Whether this open failure differs from the last one, which is the only time it's worth a line in the log. Remembers it.
fn is_new_failure(last: &mut Option<String>, now: &str) -> bool {
    if last.as_deref() == Some(now) {
        return false;
    }
    *last = Some(now.to_string());
    true
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_phone_is_asked_for_effects_that_cost_too_much_and_never_for_a_slow_decoder() {
        for (share, dropped, asks) in [(0.0, 0.0, false), (0.0, 0.9, false), (0.2, 0.0, false), (0.2, 0.3, true), (0.5, 0.0, true), (1.0, 0.0, true)] {
            assert_eq!(steps_too_slow(share, dropped), asks, "{share} of the time, {dropped} dropped");
        }
    }

    #[test]
    fn an_open_failure_is_logged_once_until_it_changes() {
        let mut last = None;
        assert!(super::is_new_failure(&mut last, "scrcpy: no phone"));
        assert!(!super::is_new_failure(&mut last, "scrcpy: no phone"));
        assert!(super::is_new_failure(&mut last, "scrcpy: USB debugging not allowed"));
        last = None; // a phone appeared and opened
        assert!(super::is_new_failure(&mut last, "scrcpy: USB debugging not allowed"));
    }

    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;
    use telescope_core::media::{Decoded, Packet, ReadFrame, Scaler};
    use telescope_core::output::Slot as OutSlot;

    type Log = Arc<Mutex<Vec<WorkerEvent>>>;

    fn grey(w: u32, h: u32, y: u8) -> Frame {
        let mut data = vec![y; (w * h) as usize];
        data.extend(vec![128; 2 * (w.div_ceil(2) * h.div_ceil(2)) as usize]);
        Frame::new(w, h, PixelFormat::I420, data)
    }

    #[test]
    fn fit_frame_returns_matching_frame_without_copy() {
        let frame = grey(6, 4, 1);
        let fitted = fit_frame(&frame, 6, 4);
        assert!(Arc::ptr_eq(&fitted.data, &frame.data));
    }

    /// A plain colour: distinct planes, so a check can't pass on luma alone.
    fn tinted(w: u32, h: u32, y: u8, u: u8, v: u8) -> Frame {
        let chroma = (w.div_ceil(2) * h.div_ceil(2)) as usize;
        let mut data = vec![y; (w * h) as usize];
        data.extend(vec![u; chroma]);
        data.extend(vec![v; chroma]);
        Frame::new(w, h, PixelFormat::I420, data)
    }

    #[test]
    fn paused_jpegs_skip_decoding_and_resume_on_the_next_packet() {
        struct Counted(usize);
        impl Decoder for Counted {
            fn decode(&mut self, packet: &Packet) -> Decoded {
                self.0 += 1;
                Jpeg.decode(packet)
            }
            fn hardware(&self) -> bool {
                false
            }
        }
        let gate = crate::idle::IdleGate::after(0);
        gate.reliable(true);
        let slot = telescope_media_free_slot(Duration::ZERO);
        let (mut decoder, mut published) = (Counted(0), Vec::new());
        let broken = AtomicBool::new(false);
        // Even while idle, an empty slot needs its first picture.
        for (seq, watched, want_decoded) in [(1, false, 1), (2, false, 1), (3, true, 2), (4, false, 2), (5, true, 3)] {
            gate.watched(watched);
            let newest = Newest::default();
            newest.put((seq, Packet { data: vec![5], time_ns: seq }));
            newest.finish();
            decode_jpegs(&mut decoder, &newest, &broken, &SourceStats::detached(), || slot.latest_picture().is_some() && gate.idle(), |seq, frame| {
                slot.publish(frame);
                published.push(seq);
            });
            assert_eq!(decoder.0, want_decoded);
        }
        assert_eq!(published, [1, 3, 5]);
        assert!(!broken.load(Ordering::SeqCst));
    }

    #[test]
    fn a_decoder_that_panics_on_a_packet_is_contained() {
        use telescope_core::media::{Decoded, Packet};
        struct Flaky(u32);
        impl Decoder for Flaky {
            fn decode(&mut self, _packet: &Packet) -> Decoded {
                self.0 += 1;
                assert!(self.0 != 1, "bad packet");
                Decoded { newest: Some(tinted(2, 2, 1, 2, 3)), count: 1 }
            }
            fn hardware(&self) -> bool {
                false
            }
        }
        let (broken, published) = (AtomicBool::new(false), Mutex::new(Vec::new()));
        // One crash drops its packet and carries on
        let newest = Newest::default();
        let mut flaky = Flaky(0);
        newest.put((1, Packet { data: vec![0], time_ns: 0 }));
        newest.finish();
        decode_jpegs(&mut flaky, &newest, &broken, &SourceStats::detached(), || false, |seq, _| published.lock().unwrap().push(seq));
        assert!(!broken.load(Ordering::SeqCst) && published.lock().unwrap().is_empty());
        // A decoder that crashes every time ends its thread and says so
        struct Dead;
        impl Decoder for Dead {
            fn decode(&mut self, _packet: &Packet) -> Decoded {
                panic!("always");
            }
            fn hardware(&self) -> bool {
                false
            }
        }
        let newest = Arc::new(Newest::default());
        let feeder = {
            let newest = newest.clone();
            std::thread::spawn(move || {
                for seq in 0..50 {
                    newest.put((seq, Packet { data: vec![0], time_ns: 0 }));
                    std::thread::sleep(Duration::from_millis(5));
                }
                newest.finish();
            })
        };
        decode_jpegs(&mut Dead, &newest, &broken, &SourceStats::detached(), || false, |_, _| {});
        assert!(broken.load(Ordering::SeqCst));
        feeder.join().unwrap();
    }

    #[test]
    fn fit_frame_resizes_same_aspect_ratio() {
        let fitted = fit_frame(&tinted(4, 2, 17, 40, 200), 8, 4);
        assert_eq!((fitted.width, fitted.height, fitted.format), (8, 4, PixelFormat::I420));
        let (y, u, v) = fitted.i420_planes().unwrap();
        assert!(y.iter().all(|&p| p == 17) && u.iter().all(|&p| p == 40) && v.iter().all(|&p| p == 200));
    }

    // What cv2.resize(.., INTER_LINEAR) makes of each plane of a 6 x 4 picture
    #[test]
    fn a_stretched_frame_is_each_plane_through_cv2s_linear_resize() {
        let y = [139, 74, 229, 241, 169, 65, 6, 160, 149, 106, 38, 175, 188, 205, 175, 229, 98, 249, 10, 148, 95, 86, 147, 198];
        let u = [10, 60, 200, 90, 30, 250];
        let frame = Frame::new(6, 4, PixelFormat::I420, [&y[..], &u, &u].concat());
        let out = stretch(&frame, 4, 3);
        let (oy, ou, ov) = out.i420_planes().unwrap();
        assert_eq!(oy, [110, 184, 201, 99, 118, 167, 143, 176, 69, 120, 117, 189]);
        assert_eq!((ou, ov), (&[23, 165, 75, 195][..], &[23, 165, 75, 195][..]));
        let wide = fit_frame(&frame, 9, 6);
        assert_eq!(wide.data, stretch(&frame, 9, 6).data, "a fitted one is the same resize");
    }

    #[test]
    fn fit_frame_letterboxes() {
        let fitted = fit_frame(&tinted(8, 4, 255, 40, 200), 8, 8);
        assert_eq!((fitted.width, fitted.height, fitted.format), (8, 8, PixelFormat::I420));
        let (y, u, v) = fitted.i420_planes().unwrap();
        assert!(y[..16].iter().all(|&p| p == 16));
        assert!(y[16..48].iter().all(|&p| p == 255));
        assert!(y[48..].iter().all(|&p| p == 16));
        // Black bars, so no colour in them, and the picture's colour between
        for plane in [(u, 40), (v, 200)] {
            assert_eq!(plane.0.chunks(4).map(|r| r[0]).collect::<Vec<_>>(), [128, plane.1, plane.1, 128]);
            assert!(plane.0.chunks(4).all(|r| r.iter().all(|&p| p == r[0])));
        }
    }

    #[test]
    fn fit_frame_pillarboxes_narrow_input() {
        let fitted = fit_frame(&tinted(4, 8, 9, 40, 200), 8, 8);
        assert_eq!((fitted.width, fitted.height, fitted.format), (8, 8, PixelFormat::I420));
        let (y, u, v) = fitted.i420_planes().unwrap();
        for row in y.chunks(8) {
            assert_eq!(row, [16, 16, 9, 9, 9, 9, 16, 16]);
        }
        for (plane, value) in [(u, 40), (v, 200)] {
            for row in plane.chunks(4) {
                assert_eq!(row, [128, value, value, 128]);
            }
        }
    }

    #[test]
    fn nv12_interleaves_the_chroma() {
        let mut f = grey(2, 2, 5);
        let d = f.data_mut();
        d[4] = 1;
        d[5] = 2;
        assert_eq!(*to_nv12(&f).data, vec![5, 5, 5, 5, 1, 2]);
    }

    struct Clock(Instant);

    impl Clock {
        fn flow(&mut self, settle: &mut Settle, seconds: f32) {
            for _ in 0..(seconds * 10.0).round() as u32 {
                self.0 += Duration::from_millis(100);
                settle.arrived(self.0);
            }
        }
    }

    #[test]
    fn the_link_is_judged_only_once_frames_have_flowed_for_a_moment_after_start() {
        let mut clock = Clock(Instant::now());
        let mut settle = Settle::new(clock.0);
        clock.0 += Duration::from_secs(4); // a slow phone: nothing for a while
        settle.arrived(clock.0);
        assert!(!settle.judges(clock.0)); // frames only just started
        clock.flow(&mut settle, SETTLE_AFTER_FRAMES.as_secs_f32() - 0.1);
        assert!(!settle.judges(clock.0));
        clock.flow(&mut settle, 0.1);
        assert!(!settle.judges(clock.0 - Duration::from_secs(1))); // a window that started while settling doesn't count
        assert!(settle.judges(clock.0));
        assert!(settle.since.is_none());
    }

    #[test]
    fn settling_is_over_for_a_frame_the_same_moment_it_is_for_a_window_and_asking_ends_nothing() {
        let mut clock = Clock(Instant::now());
        let mut settle = Settle::new(clock.0);
        assert!(!settle.over(clock.0));
        clock.0 += Duration::from_secs(4);
        settle.arrived(clock.0);
        clock.flow(&mut settle, SETTLE_AFTER_FRAMES.as_secs_f32() - 0.1);
        assert!(!settle.over(clock.0));
        clock.flow(&mut settle, 0.1);
        assert!(settle.over(clock.0));
        assert!(settle.since.is_some(), "only the window that judges ends it");
        assert!(settle.judges(clock.0));
        assert!(settle.over(clock.0));
        settle.restart(clock.0);
        assert!(!settle.over(clock.0), "a lens switch starts it again");
    }

    #[test]
    fn old_lens_frames_before_the_gap_do_not_count_as_back() {
        let mut clock = Clock(Instant::now());
        let mut settle = Settle::new(clock.0);
        settle.since = None; // streaming along
        settle.restart(clock.0); // lens switch
        settle.arrived(clock.0); // the old lens's last frame
        clock.0 += Duration::from_secs(3);
        settle.arrived(clock.0);
        clock.flow(&mut settle, SETTLE_AFTER_FRAMES.as_secs_f32() - 0.5);
        assert!(!settle.judges(clock.0));
        clock.flow(&mut settle, 0.5);
        assert!(settle.judges(clock.0));
    }

    #[test]
    fn a_phone_that_never_gets_going_is_judged_after_the_cap() {
        let start = Instant::now();
        let mut settle = Settle::new(start);
        assert!(!settle.judges(start + SETTLE_MAX - Duration::from_millis(100)));
        assert!(settle.judges(start + SETTLE_MAX));
    }

    #[test]
    fn a_gap_once_settled_is_not_excused() {
        let mut clock = Clock(Instant::now());
        let mut settle = Settle::new(clock.0);
        settle.arrived(clock.0);
        clock.flow(&mut settle, SETTLE_AFTER_FRAMES.as_secs_f32());
        clock.0 += Duration::from_secs(3); // the link stalls after the phone got going
        settle.arrived(clock.0);
        assert!(settle.judges(clock.0 - Duration::from_secs(2)));
    }

    // A media and outputs that need no FFmpeg or v4l2loopback: JPEG "packets" whose first byte is the picture's grey.

    struct Feed {
        packets: Arc<Mutex<VecDeque<Option<u8>>>>,
        stop: Arc<AtomicBool>,
        /// Once the packets run out, this grey every 10 ms.
        endless: Option<u8>,
    }

    struct Stop(Arc<AtomicBool>);

    impl FeedStopper for Stop {
        fn stop(&self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl VideoFeed for Feed {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            loop {
                if self.stop.load(Ordering::SeqCst) {
                    return Err(FeedEnd::Stopped);
                }
                match self.packets.lock().unwrap().pop_front() {
                    Some(Some(y)) => return Ok(Packet { data: vec![y], time_ns: 0 }),
                    Some(None) => return Err(FeedEnd::Closed),
                    None => {}
                }
                std::thread::sleep(Duration::from_millis(if self.endless.is_some() { 10 } else { 5 }));
                if let Some(y) = self.endless {
                    return Ok(Packet { data: vec![y], time_ns: 0 });
                }
            }
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(Stop(self.stop.clone()))
        }
    }

    struct Jpeg;

    impl Decoder for Jpeg {
        fn decode(&mut self, packet: &Packet) -> Decoded {
            let mut frame = grey(4, 2, packet.data[0]);
            frame.phone_drew = (packet.data[0] == DRAWN_ON) as u32;
            Decoded { newest: Some(frame), count: 1 }
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    /// The luma of a picture the phone drew an effect into.
    const DRAWN_ON: u8 = 211;

    struct Pass;

    impl FramePipeline for Pass {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn is_empty(&self) -> bool {
            true
        }
    }

    struct Rgb;

    impl Scaler for Rgb {
        fn rgb(&mut self, _frame: &Frame, width: u32, height: u32) -> Vec<u8> {
            vec![0; (width * height * 3) as usize]
        }
    }

    struct FakeMedia;

    impl Media for FakeMedia {
        fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            Ok(Box::new(Jpeg))
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            Box::new(Rgb)
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(Box::new(Pass))
        }
    }

    #[derive(Default)]
    struct Cams {
        opened: Mutex<Vec<(u32, u32, u32, u32)>>,
        /// Why every open fails, when set.
        open_error: Mutex<Option<String>>,
        sent: Mutex<Vec<u8>>,
        sent_at: Mutex<Vec<(u8, Instant)>>,
        /// The frames themselves, whole.
        frames: Mutex<Vec<Frame>>,
        /// "open" and "close" as they happened.
        life: Mutex<Vec<&'static str>>,
        formats: Mutex<Vec<PixelFormat>>,
        /// It takes NV12, like the Windows camera's shared memory.
        nv12: AtomicBool,
        /// What locked_size answers.
        locked: Mutex<Option<(u32, u32)>>,
        /// The size an app reads the open camera at, when it isn't the one it was opened at.
        reader: Mutex<Option<(u32, u32)>>,
        /// The open camera reports itself outdated once.
        outdated: AtomicBool,
        /// The next send fails once.
        fail_next_send: AtomicBool,
        /// Opening the camera takes this long, in ms.
        open_delay_ms: AtomicU64,
        /// What each send takes, in ms.
        send_cost_ms: AtomicU64,
        /// While set, a send doesn't return, and `hanging` says one is in there.
        hang: AtomicBool,
        hanging: AtomicBool,
        /// Every send: when it began, the number of the frame and how old it was then, in ms.
        timeline: Mutex<Vec<(Instant, u64, f64)>>,
        /// Run once the next time the camera loop asks what size to fit to, which is after it took a frame and before it sends it.
        fit_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// The first byte of every frame sent with send_now.
        urgent: Mutex<Vec<u8>>,
        /// The start animation the next stream opens with.
        opening: Mutex<Option<Box<dyn telescope_core::output::Opening>>>,
        /// What the watch of the camera's readers tells, None where nothing can.
        reads: Mutex<Option<Told>>,
        /// Its answer can't be trusted.
        unsure: AtomicBool,
        watchable: AtomicBool,
    }

    type Told = Arc<dyn Fn(bool) + Send + Sync>;

    struct ReaderWatch(Arc<Cams>);

    impl telescope_core::output::Held for ReaderWatch {
        fn start(&self) {}
        fn stop(&self) {
            *self.0.reads.lock().unwrap() = None;
        }
        fn running(&self) -> bool {
            true
        }
        fn certain(&self) -> bool {
            !self.0.unsure.load(Ordering::SeqCst)
        }
    }

    struct Cam(Arc<Cams>, (u32, u32));

    impl VideoOutput for Cam {
        fn send_now(&mut self, frame: &Frame) -> Result<(), String> {
            self.0.urgent.lock().unwrap().push(frame.data[0]);
            self.send(frame)
        }
        fn send(&mut self, frame: &Frame) -> Result<(), String> {
            if self.0.fail_next_send.swap(false, Ordering::SeqCst) {
                return Err("gone".into());
            }
            let age = telescope_core::time::monotonic_ns().saturating_sub(frame.time_ns) as f64 / 1e6;
            self.0.timeline.lock().unwrap().push((Instant::now(), frame.number, age));
            let cost = self.0.send_cost_ms.load(Ordering::Relaxed);
            if cost > 0 {
                std::thread::sleep(Duration::from_millis(cost));
            }
            while self.0.hang.load(Ordering::SeqCst) {
                self.0.hanging.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(1));
            }
            // One left on the card is read from there
            let first = frame.materialise().data[0];
            self.0.sent.lock().unwrap().push(first);
            self.0.sent_at.lock().unwrap().push((first, Instant::now()));
            self.0.formats.lock().unwrap().push(frame.format);
            self.0.frames.lock().unwrap().push(frame.clone());
            Ok(())
        }
        fn size(&self) -> (u32, u32) {
            self.1
        }
        fn fit_size(&mut self) -> Option<(u32, u32)> {
            let hook = self.0.fit_hook.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
            *self.0.reader.lock().unwrap()
        }
        fn device(&self) -> String {
            "/dev/video9".into()
        }
        fn outdated(&self) -> bool {
            self.0.outdated.swap(false, Ordering::SeqCst)
        }
    }

    impl Drop for Cam {
        fn drop(&mut self) {
            self.0.life.lock().unwrap().push("close");
        }
    }

    struct FakeOutputs(Arc<Cams>);

    impl Outputs for FakeOutputs {
        fn slots(&self) -> Vec<OutSlot> {
            vec![OutSlot { slot: 0, name: "Telescope".into(), device: "/dev/video9".into() }]
        }
        fn formats(&self) -> Vec<PixelFormat> {
            vec![if self.0.nv12.load(Ordering::SeqCst) { PixelFormat::Nv12 } else { PixelFormat::I420 }]
        }
        fn open(&self, slot: u32, width: u32, height: u32, fps: u32) -> Result<Box<dyn VideoOutput>, String> {
            self.0.opened.lock().unwrap().push((slot, width, height, fps));
            self.0.life.lock().unwrap().push("open");
            if let Some(why) = self.0.open_error.lock().unwrap().clone() {
                return Err(why);
            }
            let delay = self.0.open_delay_ms.load(Ordering::Relaxed);
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            Ok(Box::new(Cam(self.0.clone(), (width, height))))
        }
        fn locked_size(&self, _slot: u32) -> Option<(u32, u32)> {
            *self.0.locked.lock().unwrap()
        }
        fn opening(&self, _slot: u32) -> Option<Box<dyn telescope_core::output::Opening>> {
            self.0.opening.lock().unwrap().take()
        }
        fn watch_slot(&self, _slot: u32, on_change: Box<dyn Fn(bool) + Send + Sync>) -> Option<Box<dyn telescope_core::output::Held>> {
            if !self.0.watchable.load(Ordering::SeqCst) {
                return None;
            }
            *self.0.reads.lock().unwrap() = Some(Arc::from(on_change));
            Some(Box::new(ReaderWatch(self.0.clone())))
        }
    }

    fn worker(packets: Arc<Mutex<VecDeque<Option<u8>>>>, cams: Arc<Cams>, log: Arc<Mutex<Vec<WorkerEvent>>>) -> StreamWorker {
        worker_from(packets, cams, log, false, None)
    }

    fn worker_from(packets: Arc<Mutex<VecDeque<Option<u8>>>>, cams: Arc<Cams>, log: Arc<Mutex<Vec<WorkerEvent>>>,
                   plugin_source: bool, endless: Option<u8>) -> StreamWorker {
        let opener: Opener = Arc::new(move |_| {
            Ok((Codec::Mjpeg, Box::new(Feed { packets: packets.clone(), stop: Arc::default(), endless }) as Box<dyn VideoFeed>).into())
        });
        worker_with(opener, None, cams, log, plugin_source)
    }

    fn worker_with(opener: Opener, waiting_text: Option<WaitingText>, cams: Arc<Cams>, log: Arc<Mutex<Vec<WorkerEvent>>>,
                   plugin_source: bool) -> StreamWorker {
        start(WorkerSetup { waiting_text, plugin_source, ..setup(opener) }, Arc::new(FakeMedia), &cams, &log)
    }

    fn setup(opener: Opener) -> WorkerSetup {
        WorkerSetup { label: String::new(), url: "http://phone/v1/video".into(), opener, width: None, height: None, fps: 30,
                      canvas: (None, None), slot: 0, source_id: "p".into(), hardware_decode: false, hardware_default: false, waiting_text: None, vision: None,
                      plugin_source: false, steps: Vec::new(), gate: None, idle: None }
    }

    /// Waits a test can sit through. The ones that say what the app does about them compare against the same numbers.
    fn short() -> Waits {
        let ms = Duration::from_millis;
        Waits { again: ms(50), dropped: |_| Duration::from_millis(1), healthy: ms(300), window: ms(400), ..Waits::default() }
    }

    fn start(setup: WorkerSetup, media: Arc<dyn Media>, cams: &Arc<Cams>, log: &Log) -> StreamWorker {
        start_with(Waits::default(), setup, media, cams, log)
    }

    fn start_with(waits: Waits, setup: WorkerSetup, media: Arc<dyn Media>, cams: &Arc<Cams>, log: &Log) -> StreamWorker {
        let log = log.clone();
        let events: Events = Arc::new(move |e| {
            log.lock().unwrap().push(e)
        });
        let slot: Arc<dyn FrameSlot> = telescope_media_free_slot(Duration::ZERO);
        StreamWorker::start_with(waits, setup, media, Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap()
    }

    /// A FrameSlot without media's: the newest frame and a count. Every other publish lingers for linger once the frame is visible, as a busy machine would.
    fn telescope_media_free_slot(linger: Duration) -> Arc<dyn FrameSlot> {
        #[derive(Default)]
        struct S(Mutex<(Option<Frame>, u64)>, Condvar, Duration, telescope_core::media::OnTheWay);
        impl FrameSlot for S {
            fn sending(&self) -> Option<telescope_core::media::Sending<'_>> {
                Some(self.3.enter())
            }
            fn wait_for_sending(&self) {
                self.3.wait(Duration::from_millis(100));
            }
            fn publish(&self, frame: Frame) -> u64 {
                let mut st = self.0.lock().unwrap();
                st.1 += 1;
                st.0 = Some(frame);
                self.1.notify_all();
                let number = st.1;
                drop(st);
                if number.is_multiple_of(2) {
                    std::thread::sleep(self.2);
                }
                number
            }
            fn published(&self) -> Option<Frame> {
                self.0.lock().unwrap().0.clone()
            }
            fn replace(&self, _frame: Frame, _number: u64) -> bool {
                false
            }
            fn latest(&self) -> Option<(Frame, u64)> {
                let st = self.0.lock().unwrap();
                st.0.clone().map(|f| (f, st.1))
            }
            fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
                let st = self.0.lock().unwrap();
                self.1.wait_timeout_while(st, timeout, |st| st.1 <= seen).unwrap().0.1 > seen
            }
        }
        Arc::new(S(Mutex::default(), Condvar::new(), linger, Default::default()))
    }

    /// Waits for as long as it takes. One that never comes is ended and named by nextest's limit for a hung test.
    fn wait_for(what: impl Fn() -> bool) {
        while !what() {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_camera_opens_at_the_size_an_app_already_holds_it_at() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        *cams.locked.lock().unwrap() = Some((6, 6));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10)])]);
        let w = started(WorkerSetup { canvas: (Some(4), Some(4)), ..setup(opener) }, &cams, &log);
        wait_for(|| !cams.frames.lock().unwrap().is_empty());
        w.stop();
        assert_eq!(cams.opened.lock().unwrap()[0], (0, 6, 6, 30));
        let sent = cams.frames.lock().unwrap()[0].clone();
        assert_eq!((sent.width, sent.height, sent.data.len()), (6, 6, 54), "the 4x2 frames are fitted into it");
        assert_eq!(log.lock().unwrap().iter().filter(|e| matches!(e, WorkerEvent::VcamOpened(..))).collect::<Vec<_>>(), [&WorkerEvent::VcamOpened(6, 6)]);
    }

    #[test]
    fn frames_are_fitted_to_the_size_an_app_reads_the_camera_at_now() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10)])]);
        let w = started(WorkerSetup { canvas: (Some(6), Some(6)), ..setup(opener) }, &cams, &log);
        wait_for(|| !cams.frames.lock().unwrap().is_empty());
        assert_eq!(cams.frames.lock().unwrap()[0].width, 6, "fitted to the canvas while no app reads");
        *cams.reader.lock().unwrap() = Some((4, 2));
        wait_for(|| cams.frames.lock().unwrap().last().is_some_and(|f| f.width == 4));
        w.stop();
        let last = cams.frames.lock().unwrap().last().unwrap().clone();
        assert_eq!((last.width, last.height, last.data.len()), (4, 2, 12), "the 4x2 frame fills what the app reads, with no bars");
    }

    #[test]
    fn the_end_of_the_process_waits_for_a_stream_until_its_thread_is_done() {
        use telescope_core::busy::CARD;
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10)])]);
        let w = started(setup(opener), &cams, &log);
        wait_for(|| !cams.frames.lock().unwrap().is_empty());
        assert!(!CARD.wait(Duration::from_millis(20)));
        w.stop();
        assert!(CARD.wait(Duration::from_secs(5)));
    }

    #[test]
    fn a_camera_replaced_while_streaming_is_opened_again() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let opener: Opener = Arc::new(|_| Ok((Codec::Mjpeg, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(1) }) as Box<dyn VideoFeed>).into()));
        let w = start_with(short(), setup(opener), Arc::new(FakeMedia), &cams, &log);
        wait_for(|| cams.opened.lock().unwrap().len() == 1);
        cams.outdated.store(true, Ordering::SeqCst);
        wait_for(|| cams.opened.lock().unwrap().len() >= 2);
        w.stop();
        assert_eq!(cams.opened.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_sources_own_decoder_decodes_what_media_cant() {
        struct Raw;
        impl Decoder for Raw {
            fn decode(&mut self, packet: &Packet) -> Decoded {
                Decoded { newest: Some(grey(6, 2, packet.data[0])), count: 1 }
            }
            fn hardware(&self) -> bool {
                false
            }
        }
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let opener: Opener = Arc::new(|_| Ok(Opened {
            codec: Codec::Mjpeg,
            feed: Box::new(Feed { packets: Arc::new(Mutex::new(VecDeque::from([Some(40)]))), stop: Arc::default(), endless: None }),
            own_decoder: Some(Box::new(Raw)),
            clock: None,
        }));
        let w = worker_with(opener, None, cams.clone(), log, true);
        wait_for(|| cams.sent.lock().unwrap().contains(&40));
        w.stop();
        assert_eq!(cams.opened.lock().unwrap()[0], (0, 6, 2, 30), "the source's decoder made the frame, not media's 4x2 one");
    }

    #[test]
    fn a_camera_kept_in_mjpg_is_a_camera_problem_not_a_phone_one() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        *cams.open_error.lock().unwrap() = Some("/dev/video9 is set to the MJPG pixel format, which Telescope can't write to it".into());
        let packets = Arc::new(Mutex::new(VecDeque::from([Some(1), Some(2)])));
        let w = worker_from(packets, cams, log.clone(), false, Some(3));
        wait_for(|| log.lock().unwrap().iter().any(|e| matches!(e, WorkerEvent::CameraFailed(_))));
        w.stop();
        let log = log.lock().unwrap();
        assert!(log.iter().any(|e| matches!(e, WorkerEvent::CameraFailed(why) if why.contains("MJPG"))));
        let phone = |e: &&WorkerEvent| matches!(e, WorkerEvent::Status(k, _) if k == "waiting" || k == "reconnecting") || **e == WorkerEvent::Reconnected;
        assert_eq!(log.iter().filter(phone).count(), 0, "{log:?}");
    }

    #[test]
    fn a_camera_that_still_wont_open_is_said_once_until_the_reason_changes() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        *cams.open_error.lock().unwrap() = Some("not set up".into());
        let w = worker_from(Arc::new(Mutex::new(VecDeque::from([Some(1)]))), cams.clone(), log.clone(), false, Some(3));
        let more_tries = || {
            let n = cams.opened.lock().unwrap().len() + 3;
            wait_for(|| {
                w.shared.restart_vcam.set(); // in place of the 3 s wait between tries
                cams.opened.lock().unwrap().len() >= n
            });
        };
        let said = || log.lock().unwrap().iter().filter_map(|e| if let WorkerEvent::CameraFailed(why) = e { Some(why.clone()) } else { None }).collect::<Vec<_>>();
        more_tries();
        assert_eq!(said(), ["not set up"]);
        *cams.open_error.lock().unwrap() = Some("in use".into());
        more_tries();
        assert_eq!(said(), ["not set up", "in use"]);
        // The stream came back, which takes the status bar and clears the banner
        w.shared.status("ok", "Stream reconnected");
        more_tries();
        assert_eq!(said(), ["not set up", "in use", "in use"]);
        let warned = log.lock().unwrap().iter().filter(|e| matches!(e, WorkerEvent::Status(kind, _) if kind == "warn")).count();
        w.stop();
        assert_eq!(warned, 3, "the log line goes with it");
    }

    #[test]
    fn a_stream_that_never_opened_counts_its_tries_for_recovery() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let opener: Opener = Arc::new(|_| Err("refused".into()));
        let w = worker_with(opener, None, cams, log, false);
        wait_for(|| w.failed_tries() >= 1);
        w.stop();
    }

    #[test]
    fn a_source_says_why_it_isnt_streaming_while_it_waits() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let opener: Opener = Arc::new(|_| Err("busy".into()));
        let waiting: WaitingText = Arc::new(|| "Another app is using this camera.".into());
        let w = worker_with(opener, Some(waiting), cams, log.clone(), true);
        wait_for(|| log.lock().unwrap().iter().any(|e| matches!(e, WorkerEvent::Status(k, _) if k == "waiting")));
        w.stop();
        assert!(log.lock().unwrap().contains(&WorkerEvent::Status("waiting".into(), "Another app is using this camera.".into())));
    }

    #[test]
    fn a_dropped_stream_is_away_until_pictures_come_again() {
        let (opener, _) = scripted(vec![Some(vec![Step::Frame(10), Step::End])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(short(), setup(opener), Arc::new(FakeMedia), &cams, &log);
        wait_for(|| w.shared.stats.is_away());
        w.stop();
    }

    #[test]
    fn a_source_says_why_it_cant_come_back_after_a_drop() {
        let (opener, _) = scripted(vec![Some(vec![Step::Frame(10), Step::End]), None, Some(vec![Step::Frame(40)])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let waiting: WaitingText = Arc::new(|| "Set the codec to H.264.".into());
        let w = start_with(short(), WorkerSetup { waiting_text: Some(waiting), plugin_source: true, ..setup(opener) }, Arc::new(FakeMedia), &cams, &log);
        wait_for(|| log.lock().unwrap().contains(&WorkerEvent::Reconnected));
        w.stop();
        assert!(log.lock().unwrap().contains(&WorkerEvent::Status("reconnecting".into(), "Set the codec to H.264.".into())));
    }

    #[test]
    fn run_streams_frames_to_the_camera_and_stops_cleanly() {
        let (opener, opens) = scripted(vec![Some(vec![Step::Frame(10), Step::Frame(20), Step::Frame(30)])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(WorkerSetup { fps: 24, canvas: (Some(4), Some(4)), ..setup(opener) }, &cams, &log);
        let row = |f: &Frame| f.i420_planes().unwrap().0[4]; // the picture starts under the bar
        wait_for(|| cams.frames.lock().unwrap().iter().any(|f| row(f) == 30));
        w.stop();
        assert_eq!(cams.opened.lock().unwrap()[0], (0, 4, 4, 24));
        let sent = cams.frames.lock().unwrap()[0].clone();
        assert_eq!((sent.width, sent.height, sent.format, sent.data.len()), (4, 4, PixelFormat::I420, 24), "the 4x2 frame fitted to the square canvas");
        assert_eq!(sent.i420_planes().unwrap().0[..4], [16; 4], "with its bar");
        assert_eq!(opens.gone(), 1);
        assert_eq!(*cams.life.lock().unwrap().last().unwrap(), "close");
        let log = log.lock().unwrap();
        assert_eq!(log[0], WorkerEvent::Status("info".into(), "Connecting to http://phone/v1/video...".into()));
        assert!(log.contains(&WorkerEvent::VcamOpened(4, 4)));
        assert!(log.contains(&WorkerEvent::Running(Running { size: (4, 4), fps: 24, camera: "Telescope".into() })));
        assert_eq!(log.last().unwrap(), &WorkerEvent::Status("idle".into(), "Not streaming".into()));
    }

    #[test]
    fn a_dropped_stream_reconnects_and_says_so() {
        let (opener, opens) = scripted(vec![Some(vec![Step::Frame(10), Step::End]), Some(vec![Step::Frame(40)])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(setup(opener), &cams, &log);
        wait_for(|| log.lock().unwrap().contains(&WorkerEvent::Reconnected));
        wait_for(|| cams.sent.lock().unwrap().contains(&40));
        assert_eq!(opens.gone(), 1, "the first reader was let go of");
        w.stop();
        assert_eq!(opens.gone(), 2, "and so was the second, at the stop");
        let log = log.lock().unwrap();
        assert_eq!(log.iter().filter(|e| **e == WorkerEvent::Reconnected).count(), 1);
        assert!(log.contains(&WorkerEvent::Status("reconnecting".into(), "Stream dropped - reconnecting".into())));
        assert!(log.contains(&WorkerEvent::Status("ok".into(), "Stream reconnected".into())));
        assert_eq!(w.failed_tries(), 0);
    }

    #[test]
    fn the_same_fps_again_does_not_reopen_the_virtual_camera() {
        let packets = Arc::new(Mutex::new(VecDeque::from([Some(1)])));
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let w = worker(packets.clone(), cams.clone(), log);
        wait_for(|| cams.opened.lock().unwrap().len() == 1);
        w.update_output(None, None, Some(30));
        assert!(!w.shared.restart_vcam.is_set());
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(cams.opened.lock().unwrap().len(), 1);
        w.stop();
    }

    #[test]
    fn fps_change_rebuilds_the_vcam_without_reopening_the_phone_stream() {
        let (opener, opens) = scripted(vec![Some(flowing(1, 500))]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(short(), WorkerSetup { fps: 24, canvas: (Some(4), Some(4)), ..setup(opener) }, Arc::new(FakeMedia), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().len() >= 2);
        w.update_output(None, None, Some(15));
        wait_for(|| cams.opened.lock().unwrap().len() == 2);
        let sent = cams.sent.lock().unwrap().len();
        wait_for(|| cams.sent.lock().unwrap().len() > sent);
        std::thread::sleep((short().dropped)(0) + Duration::from_millis(300)); // long enough for a reconnect to have shown
        assert_eq!(cams.opened.lock().unwrap().iter().map(|o| o.3).collect::<Vec<_>>(), [24, 15]);
        assert_eq!((opens.calls(), opens.gone()), (1, 0), "the same phone connection throughout");
        w.stop();
    }

    #[test]
    fn a_rate_the_computer_settles_on_leaves_the_camera_open_and_so_does_going_back() {
        let (opener, opens) = scripted(vec![Some(flowing(1, 900))]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(WorkerSetup { fps: 60, canvas: (Some(4), Some(4)), ..setup(opener) }, &cams, &log);
        let opened = || cams.opened.lock().unwrap().iter().map(|o| o.3).collect::<Vec<_>>();
        let goes_on = || {
            let sent = cams.sent.lock().unwrap().len();
            wait_for(|| cams.sent.lock().unwrap().len() > sent + 5);
        };
        goes_on();
        VideoWorker::judge_by(&w, 30);
        goes_on();
        w.update_output(None, None, Some(60));
        goes_on();
        assert_eq!(opened(), [60], "whoever reads the camera never sees it close");
        // The rate the phone already sends, but picked: the camera takes it too
        VideoWorker::judge_by(&w, 30);
        w.update_output(None, None, Some(30));
        wait_for(|| cams.opened.lock().unwrap().len() == 2);
        assert_eq!((opened(), opens.calls()), (vec![60, 30], 1));
        w.stop();
    }

    #[test]
    fn a_new_fps_settles_the_stream() {
        let (opener, opens) = scripted(vec![Some(vec![])]);
        let (w, _cams, _log) = sitting(opener, &opens);
        w.shared.settle.lock().unwrap().since = None; // streaming along
        w.update_output(None, None, Some(30));
        assert!(w.shared.settle.lock().unwrap().since.is_none(), "the same fps is no change");
        let before = Instant::now();
        w.update_output(None, None, Some(60));
        assert!(w.shared.settle.lock().unwrap().since.is_some_and(|since| since >= before));
        w.stop();
    }

    #[test]
    fn a_frame_that_finishes_after_a_newer_one_is_dropped() {
        let packets = Arc::new(Mutex::new(VecDeque::from([Some(1)])));
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let w = worker(packets, cams.clone(), log);
        wait_for(|| cams.opened.lock().unwrap().len() == 1);
        let received = w.shared.slot.latest().unwrap().1;
        assert!(w.shared.publish(1000, grey(4, 2, 7)));
        assert!(!w.shared.publish(999, grey(4, 2, 8)));
        let (frame, count) = w.shared.slot.latest().unwrap();
        assert_eq!((frame.data[0], count), (7, received + 1), "the older one isn't received at all");
        w.stop();
    }

    #[test]
    fn a_frame_that_finishes_after_stop_is_not_published() {
        let packets = Arc::new(Mutex::new(VecDeque::from([Some(1)])));
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let w = worker(packets, cams.clone(), log);
        wait_for(|| cams.opened.lock().unwrap().len() == 1);
        let received = w.shared.slot.latest().unwrap().1;
        w.request_stop();
        assert!(!w.shared.publish(1000, grey(4, 2, 7)));
        assert_eq!(w.shared.slot.latest().unwrap().1, received, "nothing went out after the stop");
        w.stop();
    }

    #[test]
    fn a_parked_worker_lets_go_of_the_camera_and_takes_it_back_when_unparked() {
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = worker_from(Arc::default(), cams.clone(), log.clone(), false, Some(1));
        let life = || cams.life.lock().unwrap().clone();
        wait_for(|| life() == ["open"]);
        w.set_parked(true);
        assert_eq!(life(), ["open", "close"], "let go before set_parked returns, so the wait screen can open it");
        assert!(w.parked());
        let arrived = w.shared.stats.totals().received;
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(life(), ["open", "close"], "and stays let go");
        assert!(w.shared.stats.totals().received > arrived, "while the reader carries on");
        w.set_parked(false);
        wait_for(|| life() == ["open", "close", "open"]);
        w.stop();
        assert_eq!(log.lock().unwrap().last(), Some(&WorkerEvent::Status("idle".into(), "Not streaming".into())), "the runner ended");
    }

    /// Passes frames through, and says whether several cameras are in them.
    struct SeveralCameras(Arc<AtomicBool>);

    #[test]
    fn a_stream_that_only_carries_several_cameras_never_sends_its_own_picture() {
        for only_carries in [true, false] {
            let (cams, log, go) = (Arc::new(Cams::default()), Log::default(), Arc::new(AtomicBool::new(false)));
            let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10), flag(&go), Step::Frame(12), Step::Pause(Duration::from_secs(5))])]);
            let several = Arc::new(AtomicBool::new(true));
            let joins = several.clone();
            let w = start(setup(opener), Arc::new(WithPipeline(Box::new(move || Box::new(SeveralCameras(joins.clone()))))), &cams, &log);
            VideoWorker::only_carries(&w, only_carries);
            wait_for(|| cams.sent.lock().unwrap().contains(&10));
            several.store(false, Ordering::SeqCst);
            go.store(true, Ordering::SeqCst);
            wait_for(|| w.shared.itself.load(Ordering::SeqCst));
            std::thread::sleep(Duration::from_millis(150));
            assert_eq!(cams.sent.lock().unwrap().contains(&12), !only_carries);
            w.stop();
        }
    }

    impl FramePipeline for SeveralCameras {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn shows_others(&mut self, _source_id: &str) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        fn shows_itself(&mut self, _source_id: &str) -> bool {
            !self.0.load(Ordering::SeqCst)
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// What a worker sends the camera it was moved to: before its next frame, and once that is there. Told whether several cameras are in its frames before and after.
    fn sent_after_a_move(before: bool, after: bool) -> (Vec<u8>, u8) {
        let (cams, log, go) = (Arc::new(Cams::default()), Log::default(), Arc::new(AtomicBool::new(false)));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10), flag(&go), Step::Frame(12), Step::Pause(Duration::from_secs(5))])]);
        let several = Arc::new(AtomicBool::new(before));
        let joins = several.clone();
        let w = start(WorkerSetup { slot: 4, ..setup(opener) }, Arc::new(WithPipeline(Box::new(move || Box::new(SeveralCameras(joins.clone()))))), &cams, &log);
        wait_for(|| w.shared.slot.latest().is_some());
        w.set_parked(true);
        cams.sent.lock().unwrap().clear();
        several.store(after, Ordering::SeqCst);
        w.move_to(0, (None, None), "Telescope");
        w.set_parked(false);
        wait_for(|| cams.life.lock().unwrap().last() == Some(&"open"));
        std::thread::sleep(Duration::from_millis(200));
        let before: Vec<u8> = cams.sent.lock().unwrap().drain(..).collect();
        go.store(true, Ordering::SeqCst);
        wait_for(|| cams.sent.lock().unwrap().contains(&12));
        let first = cams.sent.lock().unwrap()[0];
        w.stop();
        (before, first)
    }

    #[test]
    fn a_stream_moved_to_carry_several_cameras_sends_nothing_from_before() {
        assert_eq!(sent_after_a_move(false, true), (vec![], 12), "its last picture was made without the others, and may show a hidden camera");
        assert_eq!(sent_after_a_move(false, false).0.first(), Some(&10), "any other shows what it has at once");
    }

    #[test]
    fn a_stream_that_carried_several_cameras_sends_only_its_own_once_it_is_moved() {
        assert_eq!(sent_after_a_move(true, false), (vec![], 12), "its last picture has the others in it, which don't go to this camera");
    }

    #[test]
    fn sources_from_plugins_dont_hand_over() {
        let packets = Arc::new(Mutex::new(VecDeque::new()));
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let w = worker_from(packets, cams, log, true, None);
        assert!(!w.hand_over("x", Arc::new(|_| Err("no".into()))));
        w.stop();
    }

    fn moves(log: &Log) -> Vec<WorkerEvent> {
        log.lock().unwrap().iter().filter(|e| matches!(e, WorkerEvent::Moved(_) | WorkerEvent::MoveFailed(_))).cloned().collect()
    }

    #[test]
    fn a_route_isnt_opened_for_a_stream_that_has_stopped() {
        // A hand-over's opener opens the phone's session on the new route first, which only its own release lets go of
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let w = worker(Arc::default(), cams, log);
        w.stop();
        let (opener, opens) = scripted(vec![Some(vec![Step::Frame(1)])]);
        assert!(w.shared.open_cap_with(&opener).is_err());
        assert_eq!(opens.calls(), 0);
    }

    #[test]
    fn hand_over_fails_on_a_route_that_wont_open() {
        let packets = Arc::new(Mutex::new(VecDeque::from([Some(1)])));
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let w = worker(packets, cams, log.clone());
        assert!(w.hand_over("https://usb/v1/video", Arc::new(|_| Err("refused".into()))));
        wait_for(|| log.lock().unwrap().contains(&WorkerEvent::MoveFailed("https://usb/v1/video".into())));
        assert_eq!(moves(&log), [WorkerEvent::MoveFailed("https://usb/v1/video".into())], "and it didn't move");
        assert_eq!(w.url(), "http://phone/v1/video");
        w.stop();
    }

    #[test]
    fn hand_over_moves_to_the_new_route_once_it_keeps_frames_coming() {
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let (old, old_opens) = scripted(vec![Some(flowing(1, 1000))]); // the old route keeps going
        let w = start_with(short(), setup(old), Arc::new(FakeMedia), &cams, &log);
        wait_for(|| cams.opened.lock().unwrap().len() == 1);
        let (new, new_opens) = scripted(vec![Some(flowing(77, 1000))]);
        let url = "https://usb/v1/video";
        assert!(w.hand_over(url, new.clone()));
        assert!(!w.hand_over(url, new)); // one at a time
        wait_for(|| !moves(&log).is_empty());
        assert_eq!(moves(&log), [WorkerEvent::Moved(url.into())]);
        assert_eq!(w.url(), url);
        wait_for(|| cams.sent.lock().unwrap().contains(&77)); // its frames reach the camera
        wait_for(|| old_opens.gone() == 1);
        assert_eq!((new_opens.calls(), new_opens.gone()), (1, 0), "the new reader carries on");
        w.stop();
    }

    // Reader and reconnect checks: a feed told what to do, which says when the worker lets go of it.

    #[derive(Clone)]
    enum Step {
        Frame(u8),
        Sized(u8, usize),
        Pause(Duration),
        /// Nothing more comes until this is so.
        Until(Arc<dyn Fn() -> bool + Send + Sync>),
        End,
        Crash,
    }

    /// A picture, and nothing more until the camera got it.
    fn taken(cams: &Arc<Cams>, y: u8) -> [Step; 2] {
        let cams = cams.clone();
        [Step::Frame(y), Step::Until(Arc::new(move || cams.sent.lock().unwrap().contains(&y)))]
    }

    fn flag(set: &Arc<AtomicBool>) -> Step {
        let set = set.clone();
        Step::Until(Arc::new(move || set.load(Ordering::SeqCst)))
    }

    /// These pictures, each only once `done` says how many before it are dealt with: the worker skips to the newest when one waits, which on a busy computer is any time.
    fn one_by_one(pictures: &[u8], done: impl Fn() -> usize + Send + Sync + 'static) -> Vec<Step> {
        let done = Arc::new(done);
        pictures.iter().enumerate().flat_map(|(before, y)| {
            let done = done.clone();
            [Step::Until(Arc::new(move || done() >= before)), Step::Frame(*y)]
        }).collect()
    }

    /// What the stream counted, once every frame that came in is counted as sent or dropped. A Hub snapshot would take the stage times of
    /// every other stream with it.
    fn counted(w: &StreamWorker) -> (telescope_core::stats::Counts, telescope_core::stats::Drops) {
        let counts = || (w.shared.stats.totals(), w.shared.stats.drops());
        wait_for(|| {
            let (totals, drops) = counts();
            totals.delivered + drops.paced + drops.unknown >= totals.received
        });
        counts()
    }

    struct Script {
        steps: VecDeque<Step>,
        stop: Arc<AtomicBool>,
        gone: Arc<AtomicU32>,
    }

    impl VideoFeed for Script {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            loop {
                if self.stop.load(Ordering::SeqCst) {
                    return Err(FeedEnd::Stopped);
                }
                match self.steps.pop_front() {
                    Some(Step::Frame(y)) => return Ok(Packet { data: vec![y], time_ns: 0 }),
                    Some(Step::Sized(y, size)) => return Ok(Packet { data: vec![y; size], time_ns: 0 }),
                    // Cut short by a stop, as a real feed's read is
                    Some(Step::Pause(time)) => {
                        let until = Instant::now() + time;
                        while !self.stop.load(Ordering::SeqCst) && Instant::now() < until {
                            std::thread::sleep(Duration::from_millis(5).min(until.saturating_duration_since(Instant::now())));
                        }
                    }
                    Some(Step::Until(so)) => while !so() && !self.stop.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(1));
                    },
                    Some(Step::End) => return Err(FeedEnd::Closed),
                    Some(Step::Crash) => panic!("bad packet"),
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(Stop(self.stop.clone()))
        }
    }

    impl Drop for Script {
        fn drop(&mut self) {
            self.gone.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// How often a scripted opener was asked, and how many of its feeds were let go of.
    #[derive(Clone, Default)]
    struct Opens {
        calls: Arc<AtomicU32>,
        gone: Arc<AtomicU32>,
        stops: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
    }

    impl Opens {
        /// Stops w, and with it the feeds it no longer knows of: a test that calls reconnect() itself leaves the worker's own thread reading the first one.
        fn stop(&self, w: &StreamWorker) {
            self.stops.lock().unwrap().iter().for_each(|stop| stop.store(true, Ordering::SeqCst));
            w.stop();
        }
        fn calls(&self) -> u32 {
            self.calls.load(Ordering::SeqCst)
        }
        fn gone(&self) -> u32 {
            self.gone.load(Ordering::SeqCst)
        }
    }

    /// Each try takes the next line: its steps, then it waits to be stopped, or None for a route that won't open. Past the
    /// end they don't open.
    fn scripted(tries: Vec<Option<Vec<Step>>>) -> (Opener, Opens) {
        let (opens, tries) = (Opens::default(), Mutex::new(VecDeque::from(tries)));
        let seen = opens.clone();
        let opener: Opener = Arc::new(move |_| {
            seen.calls.fetch_add(1, Ordering::SeqCst);
            let steps = tries.lock().unwrap().pop_front().flatten().ok_or("refused")?;
            let feed = Script { steps: steps.into(), stop: Arc::default(), gone: seen.gone.clone() };
            seen.stops.lock().unwrap().push(feed.stop.clone());
            Ok((Codec::Mjpeg, Box::new(feed) as Box<dyn VideoFeed>).into())
        });
        (opener, opens)
    }

    fn flowing(y: u8, frames: usize) -> Vec<Step> {
        (0..frames).flat_map(|_| [Step::Frame(y), Step::Pause(Duration::from_millis(10))]).collect()
    }

    fn started(setup: WorkerSetup, cams: &Arc<Cams>, log: &Log) -> StreamWorker {
        start(setup, Arc::new(FakeMedia), cams, log)
    }

    /// A worker sitting in its first read, for a test to call its reconnect() directly.
    fn sitting(opener: Opener, opens: &Opens) -> (StreamWorker, Arc<Cams>, Log) {
        sitting_with(Waits::default(), opener, opens)
    }

    fn sitting_with(waits: Waits, opener: Opener, opens: &Opens) -> (StreamWorker, Arc<Cams>, Log) {
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(waits, setup(opener), Arc::new(FakeMedia), &cams, &log);
        wait_for(|| opens.calls() == 1);
        (w, cams, log)
    }

    fn kinds(log: &Log) -> Vec<String> {
        log.lock().unwrap().iter().filter_map(|e| if let WorkerEvent::Status(kind, _) = e { Some(kind.clone()) } else { None }).collect()
    }

    #[test]
    fn update_output_distinguishes_omitted_from_pass_through() {
        let (opener, opens) = scripted(vec![Some(vec![])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(WorkerSetup { width: Some(1280), height: Some(720), ..setup(opener) }, &cams, &log);
        wait_for(|| opens.calls() == 1);
        w.update_output(Some(None), None, None);
        assert_eq!(*w.shared.size.lock().unwrap(), (None, Some(720)));
        assert_eq!(w.shared.fps.load(Ordering::SeqCst), 30);
        assert!(!w.shared.restart_vcam.is_set());
        w.update_output(None, None, Some(60));
        assert_eq!(w.shared.fps.load(Ordering::SeqCst), 60);
        assert!(w.shared.restart_vcam.is_set());
        w.stop();
    }

    #[test]
    fn a_measured_rate_changes_the_judgement_but_not_the_camera() {
        let (opener, opens) = scripted(vec![Some(vec![])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(WorkerSetup { ..setup(opener) }, &cams, &log);
        wait_for(|| opens.calls() == 1);
        w.shared.restart_vcam.clear();
        *w.shared.feed_rate.lock().unwrap() = Some(Arc::new(AtomicU32::new(25)));
        assert!(w.shared.follow_sender_rate());
        assert_eq!(w.shared.fps.load(Ordering::SeqCst), 25);
        assert!(!w.shared.restart_vcam.is_set());
        assert!(!w.shared.follow_sender_rate());
        w.stop();
    }

    #[test]
    fn request_stop_sets_both_stop_signals() {
        let (opener, opens) = scripted(vec![Some(vec![])]);
        let (w, _cams, _log) = sitting(opener, &opens);
        w.request_stop();
        assert!(w.shared.stopped() && w.shared.restart_vcam.is_set());
        wait_for(|| opens.gone() == 1); // the read it was blocked in stops too
        w.stop();
    }

    #[test]
    fn a_stream_that_stays_gone_is_dialled_less_and_less_often() {
        assert_eq!(drop_retry_delay(0), Duration::from_secs(1));
        assert_eq!(drop_retry_delay(QUICK_TRIES - 1), Duration::from_secs(1), "the first half minute is every second");
        assert_eq!(drop_retry_delay(QUICK_TRIES), Duration::from_secs(3));
        assert_eq!(drop_retry_delay(QUICK_TRIES + SLOW_TRIES - 1), Duration::from_secs(3));
        assert_eq!(drop_retry_delay(QUICK_TRIES + SLOW_TRIES), Duration::from_secs(5));
        assert_eq!(drop_retry_delay(u32::MAX), Duration::from_secs(5));
        let app = Waits::default();
        assert_eq!([app.again, app.window, app.healthy, app.hand_over, app.take].map(|d| d.as_secs()), [3, 2, 2, 10, 5], "the tests' waits are shorter, the app's aren't");
    }

    /// A worker whose reconnect() runs on a thread against a route that never opens, with the pace of `pace`; the times of its tries.
    fn dialling(pace: fn(u32) -> Duration) -> (StreamWorker, Arc<Mutex<Vec<Instant>>>, std::thread::JoinHandle<bool>, Opens) {
        let (first, opens) = scripted(vec![Some(vec![])]);
        let times: Arc<Mutex<Vec<Instant>>> = Arc::default();
        let seen = times.clone();
        let opener: Opener = Arc::new(move |a| {
            seen.lock().unwrap().push(Instant::now());
            first(a)
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(Waits { dropped: pace, ..Waits::default() }, setup(opener), Arc::new(FakeMedia), &cams, &log);
        wait_for(|| times.lock().unwrap().len() == 1);
        let shared = w.shared.clone();
        let thread = std::thread::spawn(move || shared.reconnect().is_none());
        (w, times, thread, opens)
    }

    #[test]
    fn a_dropped_stream_dials_at_the_pace_it_has_settled_into() {
        let (w, times, thread, opens) = dialling(|failures| Duration::from_millis(if failures < 3 { 20 } else { 400 }));
        wait_for(|| times.lock().unwrap().len() >= 7);
        w.request_stop();
        assert!(thread.join().unwrap());
        let times = times.lock().unwrap();
        let gaps: Vec<Duration> = times.windows(2).map(|t| t[1] - t[0]).collect();
        // gaps[0] is the first read to the first retry; the retries after three failures are the slow ones
        assert!(gaps[1..3].iter().all(|g| *g < Duration::from_millis(300)), "{gaps:?}");
        assert!(gaps[4..].iter().all(|g| *g >= Duration::from_millis(350)), "{gaps:?}");
        drop(times);
        opens.stop(&w);
    }

    #[test]
    fn a_stop_ends_a_slow_wait_between_tries_at_once() {
        let (w, times, thread, opens) = dialling(|_| Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(times.lock().unwrap().len(), 1, "it is waiting out the pace");
        let started = Instant::now();
        w.request_stop();
        assert!(thread.join().unwrap());
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        opens.stop(&w);
    }

    #[test]
    fn a_new_url_ends_a_slow_wait_between_tries_at_once() {
        let (w, times, thread, opens) = dialling(|_| Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(200));
        let (new, new_opens) = scripted(vec![Some(vec![Step::Frame(5)])]);
        let started = Instant::now();
        w.retarget("http://10.0.0.5:8080/v1/video", new);
        assert!(!thread.join().unwrap(), "the retry opened the new url");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        assert_eq!((times.lock().unwrap().len(), new_opens.calls()), (1, 1));
        opens.stop(&w);
    }

    #[test]
    fn reconnect_returns_first_capture_with_a_readable_frame() {
        let (opener, opens) = scripted(vec![Some(vec![]), None, Some(vec![Step::End]), Some(vec![Step::Frame(9)])]);
        let (w, _cams, _log) = sitting_with(short(), opener, &opens);
        let good = w.shared.reconnect();
        assert!(good.is_some());
        assert_eq!(opens.calls(), 4);
        assert_eq!(opens.gone(), 1, "the one without a frame was let go of, the good one wasn't");
        assert_eq!(w.failed_tries(), 2);
        assert_eq!(w.shared.slot.latest().unwrap().0.data[0], 9, "its frame goes out");
        drop(good);
        assert_eq!(opens.gone(), 2);
        opens.stop(&w);
    }

    #[test]
    fn retarget_reconnects_to_the_new_url_without_waiting_out_the_delay() {
        let (old, old_opens) = scripted(vec![Some(vec![])]);
        let (new, new_opens) = scripted(vec![Some(vec![Step::Frame(5)])]);
        let (w, _cams, _log) = sitting(old, &old_opens);
        w.retarget("http://10.0.0.5:8080/v1/video", new);
        let started = Instant::now();
        assert!(w.shared.reconnect().is_some());
        assert!(started.elapsed() < DROP_RETRY_DELAY / 2, "{:?}", started.elapsed());
        assert_eq!(w.url(), "http://10.0.0.5:8080/v1/video");
        assert_eq!((old_opens.calls(), new_opens.calls()), (1, 1));
        old_opens.stop(&w);
    }

    #[test]
    fn failed_tries_count_only_the_url_it_was_pointed_at() {
        // A recovery reads it to tell a dead USB forward from one it's still trying
        let worker: Arc<std::sync::OnceLock<(Arc<StreamWorker>, Opener)>> = Arc::default();
        let (tries, inner) = (Arc::new(AtomicU32::new(0)), worker.clone());
        let counted = tries.clone();
        let opens = Opens::default();
        let stops = opens.stops.clone();
        let opener: Opener = Arc::new(move |_| {
            let n = counted.fetch_add(1, Ordering::SeqCst);
            if n == 2 {
                // Moved while the second try was out
                let (w, me) = inner.get().unwrap();
                w.retarget("http://127.0.0.1:41001/v1/video", me.clone());
            }
            match n {
                0 | 4 => {
                    let feed = Script { steps: VecDeque::from([Step::Frame(1)]), stop: Arc::default(), gone: Arc::default() };
                    stops.lock().unwrap().push(feed.stop.clone());
                    Ok((Codec::Mjpeg, Box::new(feed) as Box<dyn VideoFeed>).into())
                }
                _ => Err("refused".into()),
            }
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = Arc::new(start_with(short(), setup(opener.clone()), Arc::new(FakeMedia), &cams, &log));
        assert!(worker.set((w.clone(), opener)).is_ok());
        wait_for(|| tries.load(Ordering::SeqCst) == 1);
        assert!(w.shared.reconnect().is_some());
        assert_eq!(tries.load(Ordering::SeqCst), 5);
        assert_eq!(w.failed_tries(), 2, "the try out while it moved counts for neither");
        opens.stop(&w);
    }

    #[test]
    fn reconnect_stops_without_opening_when_cancelled() {
        let (opener, opens) = scripted(vec![Some(vec![])]);
        let (w, _cams, _log) = sitting(opener, &opens);
        w.request_stop();
        assert!(w.shared.reconnect().is_none());
        assert_eq!(opens.calls(), 1);
        w.stop();
    }

    #[test]
    fn frames_stopping_for_a_photo_reconnect_quietly() {
        let (opener, opens) = scripted(vec![Some(vec![]), Some(vec![Step::Frame(1)]), Some(vec![Step::Frame(2)])]);
        let (w, _cams, log) = sitting_with(short(), opener, &opens);
        log.lock().unwrap().clear();
        w.hold_for_photo(5.0);
        assert!(w.shared.reconnect().is_some());
        *w.shared.photo_until.lock().unwrap() = None; // the hold ran out: a stop is a dropped stream again
        assert!(w.shared.reconnect().is_some());
        assert_eq!(kinds(&log), ["info", "reconnecting"]);
        opens.stop(&w);
    }

    #[test]
    fn a_photo_that_never_brings_the_video_back_is_a_dropped_stream() {
        let (opener, opens) = scripted(vec![Some(vec![]), None, Some(vec![Step::Frame(1)])]);
        let (w, _cams, log) = sitting_with(Waits { dropped: |_| Duration::from_millis(300), ..short() }, opener, &opens);
        log.lock().unwrap().clear();
        w.hold_for_photo(0.2);
        assert!(w.shared.reconnect().is_some());
        assert_eq!(kinds(&log), ["info", "reconnecting"]);
        opens.stop(&w);
    }

    /// Adds one to the picture, and notes the size it was given.
    struct PlusOne(Arc<Mutex<Option<(u32, u32)>>>);

    impl FramePipeline for PlusOne {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, mut frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            *self.0.lock().unwrap() = Some((frame.width, frame.height));
            frame.data_mut().iter_mut().for_each(|b| *b += 1);
            frame
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// Frames in a colour, with a pipeline of its own: packets say the luma, and chroma sits above it.
    struct Colours(Arc<Mutex<Option<(u32, u32)>>>);

    impl Decoder for Colours {
        fn decode(&mut self, packet: &Packet) -> Decoded {
            let y = packet.data[0];
            Decoded { newest: Some(tinted(4, 2, y, y + 10, y + 20)), count: 1 }
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    impl Media for Colours {
        fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            Ok(Box::new(Colours(self.0.clone())))
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(Box::new(PlusOne(self.0.clone())))
        }
    }

    /// FakeMedia with a pipeline of its own.
    struct WithPipeline(Box<dyn Fn() -> Box<dyn FramePipeline> + Send + Sync>);

    impl Media for WithPipeline {
        fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            FakeMedia.decoder(codec, options)
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok((self.0)())
        }
    }

    /// Passes frames through, and hides on request: once steps were handed over, hide_again and every frame after give a dark frame of the size they were given.
    struct HidesWhenAsked(Arc<AtomicBool>);

    impl FramePipeline for HidesWhenAsked {
        fn set_steps(&mut self, steps: Vec<StagedStep>) {
            // The empty set a worker starts with hides nothing
            if !steps.is_empty() {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            // Like the real pipeline, new frames are hidden too once the steps are in
            if self.0.load(Ordering::SeqCst) { grey(frame.width, frame.height, 7) } else { frame }
        }
        fn hide_again(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Option<Frame> {
            Some(grey(frame.width, frame.height, 7))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// Hides on request, but only hurried does it at once: otherwise it waits on its gate, as a step waiting for the graphics card does.
    struct HidesSlowly(Arc<AtomicBool>);

    impl FramePipeline for HidesSlowly {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn hide_again(&mut self, frame: Frame, ctx: &dyn FrameContext) -> Option<Frame> {
            if ctx.hurried() {
                return Some(grey(frame.width, frame.height, 7));
            }
            while !self.0.load(Ordering::SeqCst) && !ctx.stopped() {
                std::thread::sleep(Duration::from_millis(5));
            }
            Some(grey(frame.width, frame.height, 9))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// Opens the gate when dropped, so a failed test doesn't leave a thread waiting on it.
    struct OpensOnDrop(Arc<AtomicBool>);

    impl Drop for OpensOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    #[test]
    fn handing_over_steps_on_a_stalled_feed_goes_dark_at_once_and_waits_for_the_card_off_the_window_thread() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let gate = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let gate = gate.clone();
            move || Box::new(HidesSlowly(gate.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        let handed = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let _open = OpensOnDrop(gate.clone());
            scope.spawn(|| {
                w.set_steps(vec![StagedStep { owner: "privacy".into(), stage: telescope_core::frame::FrameStage::Privacy, step: FrameStep::Cpu(Box::new(Nothing)) }]);
                handed.store(true, Ordering::SeqCst);
            });
            wait_for(|| handed.load(Ordering::SeqCst));
            wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
            assert!(!cams.sent.lock().unwrap().contains(&9), "the real answer waits for the card");
            gate.store(true, Ordering::SeqCst);
            wait_for(|| cams.sent.lock().unwrap().last() == Some(&9));
        });
        w.stop();
    }

    struct Nothing;

    impl telescope_core::frame::CpuStep for Nothing {
        fn process(&mut self, _frame: &mut Frame, _ctx: &dyn FrameContext) {}
    }

    #[test]
    fn steps_that_hide_things_run_on_the_frame_a_stalled_feed_keeps_sending() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        // One frame, then nothing for the rest of the test
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let asked = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let asked = asked.clone();
            move || Box::new(HidesWhenAsked(asked.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        w.set_steps(vec![StagedStep { owner: "privacy".into(), stage: telescope_core::frame::FrameStage::Privacy, step: FrameStep::Cpu(Box::new(Nothing)) }]);
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        assert!(asked.load(Ordering::SeqCst));
        w.stop();
    }

    /// Passes frames through, and hides (a dark frame) only while its cue is on, as steps that follow another stream's Blur now do.
    struct HidesOnCue(Arc<AtomicBool>);

    impl FramePipeline for HidesOnCue {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            if self.0.load(Ordering::SeqCst) { grey(frame.width, frame.height, 7) } else { frame }
        }
        fn hide_again(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Option<Frame> {
            self.0.load(Ordering::SeqCst).then(|| grey(frame.width, frame.height, 7))
        }
        fn hiding(&self, _ctx: &dyn FrameContext) -> Hiding {
            if self.0.load(Ordering::SeqCst) { vec![("privacy".into(), telescope_core::frame::FrameStage::Privacy)] } else { Vec::new() }
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_stalled_stream_behind_the_panels_hides_its_last_frame_when_its_steps_start_hiding() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let cue = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let cue = cue.clone();
            move || Box::new(HidesOnCue(cue.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        // Blur now on the shown stream: this one's steps are the same and no new steps are handed over
        cue.store(true, Ordering::SeqCst);
        w.hide_behind();
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        w.stop();
    }

    #[test]
    fn the_first_frame_after_a_hiding_goes_out_with_send_now_and_the_ones_after_it_do_not() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let asked = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let asked = asked.clone();
            move || Box::new(HidesWhenAsked(asked.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        assert!(cams.urgent.lock().unwrap().is_empty(), "a frame nothing hid is sent as usual");
        w.set_steps(privacy_step());
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        assert_eq!(*cams.urgent.lock().unwrap(), [7], "the hidden frame is not thinned out, and only that one");
        w.stop();
    }

    /// An opening that paints every frame 99 for as long as it is asked.
    struct Paints;

    impl telescope_core::output::Opening for Paints {
        fn over(&mut self, frame: &Frame) -> Option<Frame> {
            Some(Frame::new(frame.width, frame.height, frame.format, vec![99; frame.data.len()]))
        }
    }

    /// What the camera was sent when something begins to hide after the opening's first frame, or while it paints one.
    fn sent_with_a_hiding_in_an_opening(while_painting: bool) -> Vec<u8> {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200)])]);
        let asked = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let asked = asked.clone();
            move || Box::new(HidesWhenAsked(asked.clone()))
        }));
        *cams.opening.lock().unwrap() = Some(Box::new(Paints));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&99));
        if while_painting {
            let shared = w.shared.clone();
            *cams.fit_hook.lock().unwrap() = Some(Box::new(move || {
                *shared.next_steps.lock().unwrap() = Some((privacy_step(), 0, 0));
                shared.hide_cached();
            }));
        } else {
            w.set_steps(privacy_step());
        }
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        std::thread::sleep(Duration::from_millis(150));
        w.stop();
        let sent = cams.sent.lock().unwrap().clone();
        sent
    }

    #[test]
    fn hiding_something_ends_the_start_animation_at_once() {
        for while_painting in [false, true] {
            let sent = sent_with_a_hiding_in_an_opening(while_painting);
            let at = sent.iter().position(|v| *v == 7).unwrap();
            assert!(sent[..at].iter().all(|v| *v == 99), "a frame went out without the opening: {sent:?}");
            assert!(sent[at..].iter().all(|v| *v == 7), "the opening went on over what is hidden: {sent:?}");
        }
    }

    #[test]
    fn a_stream_behind_the_panels_with_nothing_to_hide_is_left_alone() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let media = WithPipeline(Box::new(|| Box::new(HidesOnCue(Arc::new(AtomicBool::new(false))))));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        let (hidings, epoch) = (w.shared.hidings.load(Ordering::SeqCst), w.shared.slot.epoch());
        w.hide_behind();
        assert_eq!(w.shared.hidings.load(Ordering::SeqCst), hidings, "nothing was published in its place");
        assert_eq!(w.shared.slot.epoch(), epoch, "the history a plugin pairing frames reads is kept");
        w.stop();
    }

    /// A slot that keeps which epoch its picture was made under and from which one on it has to be hidden (FrameSlot::hide_from), as media's does.
    struct Marked {
        inner: Arc<dyn FrameSlot>,
        epoch: AtomicU64,
        entered: AtomicU64,
        from: AtomicU64,
        /// How often every layout made before was called outdated.
        told: AtomicU64,
        leaves_from: AtomicU64,
    }

    impl FrameSlot for Marked {
        fn publish(&self, frame: Frame) -> u64 {
            self.publish_at(frame, self.epoch())
        }
        fn publish_at(&self, frame: Frame, epoch: u64) -> u64 {
            self.entered.store(epoch, Ordering::SeqCst);
            self.inner.publish(frame)
        }
        fn published(&self) -> Option<Frame> {
            self.inner.published()
        }
        fn replace(&self, frame: Frame, number: u64) -> bool {
            self.inner.replace(frame, number)
        }
        fn latest(&self) -> Option<(Frame, u64)> {
            self.inner.latest()
        }
        fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
            self.inner.wait_newer(seen, timeout)
        }
        fn epoch(&self) -> u64 {
            self.epoch.load(Ordering::SeqCst)
        }
        fn forget_history(&self) {
            self.epoch.fetch_add(1, Ordering::SeqCst);
        }
        fn leave_only_from(&self, epoch: u64) {
            self.leaves_from.fetch_max(epoch, Ordering::SeqCst);
        }
        fn leaves_from(&self) -> u64 {
            self.leaves_from.load(Ordering::SeqCst)
        }
        fn hide_from(&self, epoch: u64) {
            self.epoch.store(epoch, Ordering::SeqCst);
            self.from.store(epoch, Ordering::SeqCst);
        }
        fn began_hiding(&self) {
            self.told.fetch_add(1, Ordering::SeqCst);
        }
        fn sending(&self) -> Option<telescope_core::media::Sending<'_>> {
            self.inner.sending()
        }
        fn wait_for_sending(&self) {
            self.inner.wait_for_sending();
        }
        fn hidings(&self) -> u64 {
            self.told.load(Ordering::SeqCst)
        }
        fn hiding_epoch(&self) -> u64 {
            self.from.load(Ordering::SeqCst)
        }
        fn owes_hiding(&self, entered: Option<u64>) -> bool {
            entered.unwrap_or_else(|| self.entered.load(Ordering::SeqCst)) < self.hiding_epoch()
        }
        fn hiding_done(&self, entered: u64) {
            self.entered.fetch_max(entered, Ordering::SeqCst);
        }
    }

    /// A stream whose one frame (200) is on its camera, that hides (7) while `cue` is on.
    fn on_camera_with_a_cue(cue: &Arc<AtomicBool>, cams: &Arc<Cams>) -> StreamWorker {
        on_camera_with_a_cue_at(cue, cams, (4, 2))
    }

    fn on_camera_with_a_cue_at(cue: &Arc<AtomicBool>, cams: &Arc<Cams>, size: (u32, u32)) -> StreamWorker {
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let cue = cue.clone();
        let media = WithPipeline(Box::new(move || Box::new(HidesOnCue(cue.clone()))));
        let slot = Marked { inner: telescope_media_free_slot(Duration::ZERO), epoch: AtomicU64::new(1), entered: AtomicU64::new(1), from: AtomicU64::new(0), told: AtomicU64::new(0), leaves_from: AtomicU64::new(0) };
        let w = StreamWorker::start(WorkerSetup { width: Some(size.0), height: Some(size.1), ..setup(opener) }, Arc::new(media), Arc::new(FakeOutputs(cams.clone())), Arc::new(slot), Arc::new(|_| {})).unwrap();
        wait_for(|| cams.sent.lock().unwrap().len() > 2);
        w
    }

    #[test]
    fn the_camera_sends_nothing_from_before_a_hiding_from_the_moment_it_is_asked_for() {
        let (cams, cue) = (Arc::new(Cams::default()), Arc::new(AtomicBool::new(false)));
        let w = on_camera_with_a_cue(&cue, &cams);
        w.shared.slot.hide_from(2);
        // One send may have been past its last look
        std::thread::sleep(Duration::from_millis(50));
        let asked = cams.sent.lock().unwrap().len();
        // The window hides the streams one after another, and this one's turn comes late
        w.shared.slot.publish_at(grey(4, 2, 201), 1);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(cams.sent.lock().unwrap().len(), asked, "a clear picture went out while the hiding was on its way");
        cue.store(true, Ordering::SeqCst);
        w.hide_behind();
        wait_for(|| cams.sent.lock().unwrap().len() > asked);
        w.stop();
        assert!(cams.sent.lock().unwrap()[asked..].iter().all(|v| *v == 7));
    }

    #[test]
    fn a_layout_that_comes_late_after_a_hiding_leaves_the_camera_blurred_not_dark() {
        let (cams, cue) = (Arc::new(Cams::default()), Arc::new(AtomicBool::new(false)));
        let w = on_camera_with_a_cue_at(&cue, &cams, (320, 180));
        // Bright on the left and dim on the right, laid out before something hides in another stream
        let mut layout = grey(320, 180, 220);
        layout.data_mut()[..320 * 180].iter_mut().enumerate().filter(|(i, _)| i % 320 >= 160).for_each(|(_, y)| *y = 60);
        layout.set_layout_at(Some(0));
        w.shared.slot.publish(layout);
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&220));
        w.shared.slot.began_hiding();
        std::thread::sleep(Duration::from_millis(50));
        let asked = cams.sent.lock().unwrap().len();
        wait_for(|| cams.sent.lock().unwrap().len() > asked);
        w.stop();
        let sent = cams.frames.lock().unwrap()[asked].materialise();
        let row = &sent.data[..sent.width as usize];
        assert!(row.iter().all(|y| *y > 50), "it went dark");
        assert!(row.windows(2).all(|y| y[0].abs_diff(y[1]) < 12), "the edge in it can still be seen: {row:?}");
    }

    /// HidesWhenAsked, that also keeps the word each frame got on whether it may still leave later (FrameContext::leave).
    struct KeepsLeave(HidesWhenAsked, Arc<Mutex<Vec<telescope_core::media::Leave>>>);

    impl FramePipeline for KeepsLeave {
        fn set_steps(&mut self, steps: Vec<StagedStep>) {
            self.0.set_steps(steps);
        }
        fn process(&mut self, frame: Frame, ctx: &dyn FrameContext) -> Frame {
            self.1.lock().unwrap().extend(ctx.leave());
            self.0.process(frame, ctx)
        }
        fn hide_again(&mut self, frame: Frame, ctx: &dyn FrameContext) -> Option<Frame> {
            self.1.lock().unwrap().extend(ctx.leave());
            self.0.hide_again(frame, ctx)
        }
        fn hiding(&self, _ctx: &dyn FrameContext) -> Hiding {
            if self.0.0.load(Ordering::SeqCst) { vec![("privacy".into(), telescope_core::frame::FrameStage::Privacy)] } else { Vec::new() }
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    #[test]
    fn new_steps_that_hide_keep_the_pictures_from_before_them_in_but_not_their_own() {
        let (cams, leaves) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let media = WithPipeline(Box::new({
            let leaves = leaves.clone();
            move || Box::new(KeepsLeave(HidesWhenAsked(Arc::default()), leaves.clone()))
        }));
        let slot = Marked { inner: telescope_media_free_slot(Duration::ZERO), epoch: AtomicU64::new(1), entered: AtomicU64::new(1), from: AtomicU64::new(0), told: AtomicU64::new(0), leaves_from: AtomicU64::new(0) };
        let w = StreamWorker::start(setup(opener), Arc::new(media), Arc::new(FakeOutputs(cams.clone())), Arc::new(slot), Arc::new(|_| {})).unwrap();
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        assert!(leaves.lock().unwrap()[0].ok(), "nothing hides yet");
        // Nobody asked for a hiding beforehand, as when Background comes on
        w.set_steps(privacy_step());
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        w.stop();
        let leaves = leaves.lock().unwrap();
        assert!(!leaves[0].ok(), "the clear one may still leave");
        assert!(leaves.len() > 1 && leaves.last().unwrap().ok(), "the hidden one may not");
    }

    #[test]
    fn a_camera_that_hangs_in_a_write_never_holds_up_the_window_and_gets_the_hidden_picture_next() {
        for frames_come in [false, true] {
            let cams = Arc::new(Cams::default());
            let frames = (0..if frames_come { 500 } else { 1 }).flat_map(|_| [Step::Frame(200), Step::Pause(Duration::from_millis(20))]);
            let (opener, _opens) = scripted(vec![Some(frames.chain([Step::Pause(Duration::from_secs(30))]).collect())]);
            let media = WithPipeline(Box::new(|| Box::new(HidesWhenAsked(Arc::default()))));
            let w = StreamWorker::start(setup(opener), Arc::new(media), Arc::new(FakeOutputs(cams.clone())), telescope_media_free_slot(Duration::ZERO), Arc::new(|_| {})).unwrap();
            wait_for(|| cams.sent.lock().unwrap().contains(&200));
            cams.hang.store(true, Ordering::SeqCst);
            wait_for(|| cams.hanging.load(Ordering::SeqCst));
            std::thread::sleep(Duration::from_millis(60));
            let sent = cams.sent.lock().unwrap().len();
            let (told, tells) = std::sync::mpsc::channel();
            let held_up = std::thread::scope(|s| {
                s.spawn(|| {
                    let began = Instant::now();
                    w.set_steps(privacy_step());
                    told.send(began.elapsed()).unwrap();
                });
                let held_up = tells.recv_timeout(Duration::from_secs(2));
                cams.hang.store(false, Ordering::SeqCst);
                held_up
            });
            wait_for(|| cams.sent.lock().unwrap().len() > sent + 3);
            w.stop();
            let held_up = held_up.unwrap_or_else(|_| panic!("frames come: {frames_come}: the window stood still for as long as the camera"));
            assert!(held_up < Duration::from_millis(500), "frames come: {frames_come}: {held_up:?}");
            // The one that hung was in the camera already
            assert!(cams.sent.lock().unwrap()[sent + 1..].iter().all(|v| *v == 7), "frames come: {frames_come}: {:?}", &cams.sent.lock().unwrap()[sent..]);
        }
    }

    #[test]
    fn once_the_window_has_hidden_the_picture_no_clear_one_is_on_its_way_into_the_camera() {
        let (cams, cue) = (Arc::new(Cams::default()), Arc::new(AtomicBool::new(false)));
        let w = on_camera_with_a_cue(&cue, &cams);
        cams.send_cost_ms.store(40, Ordering::SeqCst);
        // It goes in again all the time: a send that began now is under way for a while
        let begun = cams.timeline.lock().unwrap().len();
        wait_for(|| cams.timeline.lock().unwrap().len() > begun + 1);
        cue.store(true, Ordering::SeqCst);
        w.hide_behind();
        let sent = cams.sent.lock().unwrap().len();
        wait_for(|| cams.sent.lock().unwrap().len() > sent + 1);
        w.stop();
        assert!(cams.sent.lock().unwrap()[sent..].iter().all(|v| *v == 7), "{:?}", &cams.sent.lock().unwrap()[sent..]);
    }

    #[test]
    fn frames_that_come_in_after_a_hiding_was_asked_for_wait_for_the_steps_that_hide_them() {
        let (cams, leaves) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let asked = Arc::new(AtomicBool::new(false));
        let mut steps = one_by_one(&[200, 201, 202, 203, 204, 205], {
            let leaves: Arc<Mutex<Vec<_>>> = leaves.clone();
            move || leaves.lock().unwrap().len()
        });
        steps.insert(2, flag(&asked));
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let media = WithPipeline(Box::new({
            let leaves = leaves.clone();
            move || Box::new(KeepsLeave(HidesWhenAsked(Arc::default()), leaves.clone()))
        }));
        let slot = Marked { inner: telescope_media_free_slot(Duration::ZERO), epoch: AtomicU64::new(1), entered: AtomicU64::new(1), from: AtomicU64::new(0), told: AtomicU64::new(0), leaves_from: AtomicU64::new(0) };
        let w = StreamWorker::start(setup(opener), Arc::new(media), Arc::new(FakeOutputs(cams.clone())), Arc::new(slot), Arc::new(|_| {})).unwrap();
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        assert!(leaves.lock().unwrap()[0].ok(), "nothing hides yet");
        w.shared.slot.hide_from(2);
        assert!(!leaves.lock().unwrap()[0].ok(), "it was made before");
        asked.store(true, Ordering::SeqCst);
        // The window is busy: the frames after it still go through the steps from before
        wait_for(|| leaves.lock().unwrap().len() == 6);
        std::thread::sleep(Duration::from_millis(100));
        assert!(leaves.lock().unwrap().iter().all(|l| !l.ok()));
        w.set_steps(privacy_step());
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        w.stop();
        assert!(cams.sent.lock().unwrap().iter().all(|v| [200, 7].contains(v)), "{:?}", cams.sent.lock().unwrap());
    }

    #[test]
    fn layouts_are_called_outdated_once_for_a_hiding_that_was_asked_for() {
        for asked in [true, false] {
            let (cams, cue) = (Arc::new(Cams::default()), Arc::new(AtomicBool::new(false)));
            let w = on_camera_with_a_cue(&cue, &cams);
            if asked {
                w.shared.slot.hide_from(2);
            }
            cue.store(true, Ordering::SeqCst);
            w.hide_behind();
            wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
            w.stop();
            // Asking marked them already (StreamFrames::hiding_began); a step that hides unasked is told of here
            assert_eq!(w.shared.slot.hidings(), !asked as u64, "asked for: {asked}");
        }
    }

    #[test]
    fn a_camera_told_of_a_hiding_goes_on_when_its_stream_has_nothing_to_hide() {
        let (cams, cue) = (Arc::new(Cams::default()), Arc::new(AtomicBool::new(false)));
        let w = on_camera_with_a_cue(&cue, &cams);
        w.shared.slot.hide_from(2);
        std::thread::sleep(Duration::from_millis(50));
        let asked = cams.sent.lock().unwrap().len();
        w.hide_behind();
        wait_for(|| cams.sent.lock().unwrap().len() > asked + 2);
        w.stop();
        assert!(cams.sent.lock().unwrap().len() > asked + 2, "the camera stood still");
    }

    fn privacy_step() -> Vec<StagedStep> {
        vec![StagedStep { owner: "privacy".into(), stage: telescope_core::frame::FrameStage::Privacy, step: FrameStep::Cpu(Box::new(Nothing)) }]
    }

    /// Where a pipeline leaves its pictures.
    #[derive(Clone, Copy, Debug)]
    enum Leaves {
        InMemory,
        OnTheCard,
        /// On the card, readable where they are, which the camera takes uncopied.
        InPlace,
    }

    /// A picture whose bytes can be read where the card put them.
    struct ReadInPlace(Frame);

    impl telescope_core::media::CardPicture for ReadInPlace {
        fn land(&self) -> Frame {
            self.0.clone()
        }
        fn landed(&self) -> Option<Frame> {
            Some(self.land())
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn in_place(&self) -> Option<Arc<dyn telescope_core::frame::DecodedSurface>> {
            Some(Arc::new(InPlace(self.0.clone())))
        }
    }

    /// Hides with a dark frame once steps were handed over. While its flag is set a frame fails, as one does with a step that panics.
    struct HidesOrFails(bool, Leaves, Arc<AtomicBool>);

    impl FramePipeline for HidesOrFails {
        fn set_steps(&mut self, steps: Vec<StagedStep>) {
            self.0 |= !steps.is_empty();
        }
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            assert!(!self.2.load(Ordering::SeqCst), "a step failed");
            if self.0 { grey(frame.width, frame.height, 7) } else { frame }
        }
        fn process_picture(&mut self, frame: Frame, ctx: &dyn FrameContext) -> PipelineFrame {
            let frame = self.process(frame, ctx);
            let picture: Option<Arc<dyn telescope_core::media::CardPicture>> = match self.1 {
                Leaves::InMemory => None,
                Leaves::OnTheCard => Some(Arc::new(AwayAs(frame.clone(), std::sync::OnceLock::new(), Arc::new(AtomicBool::new(true))))),
                Leaves::InPlace => Some(Arc::new(ReadInPlace(frame.clone()))),
            };
            PipelineFrame::new(frame, picture)
        }
        fn hide_again(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Option<Frame> {
            self.0.then(|| grey(frame.width, frame.height, 7))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// Steps that hide things are handed over just as a frame arrives, which takes them and then never goes out. The feed stalls right after, so the picture on the camera has to be hidden without another frame.
    fn hides_after_a_frame_that_never_came_out(leaves: Leaves, gate: Option<Arc<crate::handover::ViewGate>>, lose_the_next: impl FnOnce(&AtomicBool)) {
        let cams = Arc::new(Cams::default());
        let next = Arc::new(AtomicBool::new(false));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), flag(&next), Step::Frame(201), Step::Pause(Duration::from_secs(30))])]);
        let fails = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let fails = fails.clone();
            move || Box::new(HidesOrFails(false, leaves, fails.clone()))
        }));
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(Arc::default(), Arc::default()));
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(WorkerSetup { gate, ..setup(opener) }, Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        lose_the_next(&fails);
        // set_steps in two halves: the frame gets in between putting the steps down and hiding the picture that is out
        *w.shared.next_steps.lock().unwrap() = Some((privacy_step(), 0, 0));
        next.store(true, Ordering::SeqCst);
        wait_for(|| w.shared.next_steps.lock().unwrap().is_none());
        w.shared.hide_cached();
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        let sent = cams.sent.lock().unwrap().clone();
        w.stop();
        assert!(!sent.contains(&201), "{leaves:?}: the frame came out after all: {sent:?}");
    }

    #[test]
    fn a_picture_is_hidden_when_the_frame_that_took_the_steps_failed() {
        for leaves in [Leaves::InMemory, Leaves::OnTheCard, Leaves::InPlace] {
            hides_after_a_frame_that_never_came_out(leaves, None, |fails| fails.store(true, Ordering::SeqCst));
        }
    }

    #[test]
    fn a_picture_is_hidden_when_the_view_held_back_the_frame_that_took_the_steps() {
        use telescope_core::host::View;
        for leaves in [Leaves::InMemory, Leaves::OnTheCard, Leaves::InPlace] {
            let gate = Arc::new(crate::handover::ViewGate::default());
            gate.follow(Some("p"));
            let zoom = telescope_core::view::PhoneZoom { ratio: 1.0, crop: 2.0, x: 0.5, y: 0.5 };
            gate.aim(Some(zoom), View { zoom: 2.0, ..View::default() }, &View::default());
            hides_after_a_frame_that_never_came_out(leaves, Some(gate.clone()), |_| {
                // The phone tags its frames, and the first ones of a new connection wait for a tag
                let mut tagged = grey(4, 2, 0);
                tagged.phone_share = Some(zoom);
                gate.for_frame_checked("p", &tagged, crate::shell::now_s(), false);
                gate.connection_reset("p");
            });
        }
    }

    #[test]
    fn a_hiding_published_while_a_frame_is_being_fitted_is_not_followed_by_that_frame() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let asked = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let asked = asked.clone();
            move || Box::new(HidesWhenAsked(asked.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        let (shared, before) = (w.shared.clone(), Arc::new(AtomicUsize::new(usize::MAX)));
        let (seen, counted) = (cams.clone(), before.clone());
        // The camera loop has the frame it is about to send again when the hiding comes in, as it does during a long conversion
        *cams.fit_hook.lock().unwrap() = Some(Box::new(move || {
            counted.store(seen.sent.lock().unwrap().len(), Ordering::SeqCst);
            *shared.next_steps.lock().unwrap() = Some((privacy_step(), 0, 0));
            shared.hide_cached();
        }));
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        let sent = cams.sent.lock().unwrap().clone();
        let at = before.load(Ordering::SeqCst);
        assert!(at <= sent.len(), "the hook ran");
        assert!(sent[at..].iter().all(|v| *v == 7), "a clear frame went out after the hiding was published: {sent:?}");
        w.stop();
    }

    #[test]
    fn steps_a_frame_took_before_the_window_hid_the_cached_one_still_move_the_hiding_count() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let next = Arc::new(AtomicBool::new(false));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), flag(&next), Step::Frame(201), Step::Pause(Duration::from_secs(30))])]);
        let asked = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let asked = asked.clone();
            move || Box::new(HidesWhenAsked(asked.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        let before = w.shared.hidings.load(Ordering::SeqCst);
        // Handed over but not hidden on the cached frame: the next frame takes them
        *w.shared.next_steps.lock().unwrap() = Some((privacy_step(), 0, 0));
        next.store(true, Ordering::SeqCst);
        wait_for(|| cams.sent.lock().unwrap().contains(&7));
        assert!(w.shared.hidings.load(Ordering::SeqCst) > before, "the queue of frames made under the old steps would still go out first");
        w.stop();
    }

    #[test]
    fn a_new_rate_reaches_the_running_decoder_after_a_hand_over_that_failed() {
        /// Every decoder made, by the cell its rate goes in.
        struct Rated(Arc<Mutex<Vec<Arc<AtomicU32>>>>);
        struct Rate(Arc<AtomicU32>);
        impl Decoder for Rate {
            fn decode(&mut self, packet: &Packet) -> Decoded {
                Jpeg.decode(packet)
            }
            fn hardware(&self) -> bool {
                false
            }
            fn target_fps_cell(&self) -> Option<Arc<AtomicU32>> {
                Some(self.0.clone())
            }
        }
        struct Reads(Box<dyn VideoFeed>, Box<dyn Decoder>);
        impl FrameReader for Reads {
            fn read(&mut self) -> Result<ReadFrame, FeedEnd> {
                let packet = self.0.read()?;
                Ok(ReadFrame { frame: self.1.decode(&packet).newest.unwrap(), bytes: 1, count: 1 })
            }
            fn stopper(&self) -> Box<dyn FeedStopper> {
                self.0.stopper()
            }
            fn hardware(&self) -> bool {
                false
            }
        }
        impl Media for Rated {
            fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
                let cell = Arc::new(AtomicU32::new(0));
                self.0.lock().unwrap().push(cell.clone());
                Ok(Box::new(Rate(cell)))
            }
            fn frame_reader(&self, feed: Box<dyn VideoFeed>, decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
                Ok(Box::new(Reads(feed, decoder)))
            }
            fn scaler(&self) -> Box<dyn Scaler> {
                FakeMedia.scaler()
            }
            fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
                FakeMedia.pipeline()
            }
        }
        let h264 = |steps: Vec<Step>| -> Opener {
            Arc::new(move |_| {
                let feed = Script { steps: steps.clone().into(), stop: Arc::default(), gone: Arc::default() };
                Ok((Codec::H264, Box::new(feed) as Box<dyn VideoFeed>).into())
            })
        };
        let (cams, log, cells) = (Arc::new(Cams::default()), Log::default(), Arc::new(Mutex::new(Vec::new())));
        let w = start(setup(h264(flowing(1, 1000))), Arc::new(Rated(cells.clone())), &cams, &log);
        wait_for(|| !cams.sent.lock().unwrap().is_empty());
        // The new route opens, then gives nothing
        assert!(w.hand_over("https://usb/v1/video", h264(vec![Step::End])));
        wait_for(|| !moves(&log).is_empty());
        assert!(matches!(moves(&log)[..], [WorkerEvent::MoveFailed(_)]));
        w.shared.set_rate(15, false);
        let running = cells.lock().unwrap()[0].load(Ordering::SeqCst);
        w.stop();
        assert_eq!(running, 15, "the new rate went to the decoder that was thrown away");
    }

    #[test]
    fn a_hand_over_taken_as_its_wait_runs_out_isnt_called_failed_too() {
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        // The reader waits for its next picture, so the test plays its take_handover with the pause between the lock and the flag
        let (old, _) = scripted(vec![Some(vec![Step::Frame(1), Step::Pause(Duration::from_secs(60))])]);
        let waits = Waits { take: Duration::from_millis(400), ..short() };
        let w = start_with(waits, setup(old), Arc::new(FakeMedia), &cams, &log);
        wait_for(|| !cams.sent.lock().unwrap().is_empty());
        let (new, _) = scripted(vec![Some(flowing(77, 3000))]);
        assert!(w.hand_over("https://usb/v1/video", new));
        wait_for(|| w.shared.handover_ready.lock().unwrap().is_some());
        let (cap, _, taken, _) = w.shared.handover_ready.lock().unwrap().take().expect("still on offer");
        std::thread::sleep(waits.take + Duration::from_millis(300));
        taken.set();
        std::thread::sleep(Duration::from_millis(200));
        let said = moves(&log);
        drop(cap);
        w.stop();
        assert!(said.is_empty(), "the stream took the new route and is told the move failed: {said:?}");
    }

    /// Hides at once when hurried; otherwise waits until it is stopped or its hand-over is replaced, then takes a while to answer, counting its runs and saying when it is done.
    struct SlowToHide(Arc<AtomicUsize>, Arc<AtomicBool>);

    impl FramePipeline for SlowToHide {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn hide_again(&mut self, frame: Frame, ctx: &dyn FrameContext) -> Option<Frame> {
            if ctx.hurried() {
                return Some(grey(frame.width, frame.height, 7));
            }
            self.0.fetch_add(1, Ordering::SeqCst);
            while !ctx.stopped() {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(300));
            self.1.store(true, Ordering::SeqCst);
            Some(grey(frame.width, frame.height, 9))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_new_hand_over_does_not_wait_for_a_replay_stuck_on_the_card_and_its_result_is_never_published() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let (runs, done) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let media = WithPipeline(Box::new({
            let (runs, done) = (runs.clone(), done.clone());
            move || Box::new(SlowToHide(runs.clone(), done.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        w.set_steps(privacy_step());
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7) && runs.load(Ordering::SeqCst) == 1);
        // The first replay is waiting on the card and holds the pipeline: another cover is handed over
        let handed = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                w.set_steps(privacy_step());
                handed.store(true, Ordering::SeqCst);
            });
            wait_for(|| handed.load(Ordering::SeqCst));
        });
        wait_for(|| done.load(Ordering::SeqCst));
        assert!(!cams.sent.lock().unwrap().contains(&9), "what the first replay made under the old steps was published: {:?}", cams.sent.lock().unwrap());
        w.stop();
        assert!(!cams.sent.lock().unwrap().contains(&9));
    }

    /// Notes which steps a replay did, as the real pipeline does: the same steps again have nothing to hide, until the pipeline is told it can't vouch for them.
    struct RemembersDone(Arc<AtomicUsize>, bool);

    impl FramePipeline for RemembersDone {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn hide_again(&mut self, frame: Frame, ctx: &dyn FrameContext) -> Option<Frame> {
            if ctx.hurried() {
                return if self.1 { None } else { Some(grey(frame.width, frame.height, 7)) };
            }
            self.0.fetch_add(1, Ordering::SeqCst);
            while !ctx.stopped() {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.1 = true;
            Some(grey(frame.width, frame.height, 9))
        }
        fn forget_history(&mut self) {
            self.1 = false;
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_replay_discarded_by_a_second_hand_over_of_the_same_steps_never_lets_the_clear_frame_out() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let runs = Arc::new(AtomicUsize::new(0));
        let media = WithPipeline(Box::new({
            let runs = runs.clone();
            move || Box::new(RemembersDone(runs.clone(), false))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        w.set_steps(privacy_step());
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7) && runs.load(Ordering::SeqCst) == 1);
        // The replay is waiting on the card when the same steps are handed over again: it is told to give up, and what it made is dropped
        w.set_steps(privacy_step());
        let out = w.slot().latest().expect("a frame").0;
        assert_eq!(out.data[0], 7, "the clear frame was published for steps that no picture out had been through");
        wait_for(|| runs.load(Ordering::SeqCst) == 2);
        w.stop();
        let sent = cams.sent.lock().unwrap().clone();
        let first_dark = sent.iter().position(|v| *v == 7).expect("dark went out");
        assert!(sent[first_dark..].iter().all(|v| *v == 7), "something other than the dark frame went out after it: {sent:?}");
    }

    #[test]
    fn stop_waits_for_the_replay_and_nothing_is_replayed_after_it() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let (runs, done) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
        let media = WithPipeline(Box::new({
            let (runs, done) = (runs.clone(), done.clone());
            move || Box::new(SlowToHide(runs.clone(), done.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        w.set_steps(privacy_step());
        wait_for(|| runs.load(Ordering::SeqCst) == 1);
        w.stop();
        assert!(done.load(Ordering::SeqCst), "the replay was still running after Stop returned, where the vision state is let go");
        // One that was waiting for its turn when Stop came does nothing
        *w.shared.replay.lock().unwrap() = Some(grey(4, 2, 200).into());
        w.shared.replay_hidden(w.shared.handed.load(Ordering::SeqCst));
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert!(!cams.sent.lock().unwrap().contains(&9));
    }

    /// A slot that counts how often its history was let go of (FrameSlot::forget_history), the rest being the plain one's.
    struct Forgets(Arc<dyn FrameSlot>, Arc<AtomicUsize>);

    impl FrameSlot for Forgets {
        fn publish(&self, frame: Frame) -> u64 {
            self.0.publish(frame)
        }
        fn published(&self) -> Option<Frame> {
            self.0.published()
        }
        fn publish_at(&self, frame: Frame, epoch: u64) -> u64 {
            self.0.publish_at(frame, epoch)
        }
        fn epoch(&self) -> u64 {
            self.0.epoch()
        }
        fn replace(&self, frame: Frame, number: u64) -> bool {
            self.0.replace(frame, number)
        }
        fn replace_if(&self, frame: Frame, number: u64, expected: &Arc<Vec<u8>>) -> bool {
            self.0.replace_if(frame, number, expected)
        }
        fn latest(&self) -> Option<(Frame, u64)> {
            self.0.latest()
        }
        fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
            self.0.wait_newer(seen, timeout)
        }
        fn forget_history(&self) {
            self.1.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn handing_out_steps_while_a_frame_is_out_lets_go_of_the_slots_history() {
        let cams = Arc::new(Cams::default());
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let media = WithPipeline(Box::new({
            let asked = Arc::new(AtomicBool::new(false));
            move || Box::new(HidesWhenAsked(asked.clone()))
        }));
        let forgot = Arc::new(AtomicUsize::new(0));
        let slot: Arc<dyn FrameSlot> = Arc::new(Forgets(telescope_media_free_slot(Duration::ZERO), forgot.clone()));
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(setup(opener), Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        assert_eq!(forgot.load(Ordering::SeqCst), 0, "nothing was handed out yet");
        w.set_steps(vec![StagedStep { owner: "privacy".into(), stage: telescope_core::frame::FrameStage::Privacy, step: FrameStep::Cpu(Box::new(Nothing)) }]);
        // hide_cached runs inside set_steps, on the frame that was out
        assert!(forgot.load(Ordering::SeqCst) >= 1, "frames that went out under the old steps are still in the history");
        w.stop();
    }

    /// A picture that is still on the card until something lands it.
    struct Away(std::sync::OnceLock<Frame>);

    impl telescope_core::media::CardPicture for Away {
        fn land(&self) -> Frame {
            self.0.get_or_init(|| grey(4, 2, 77)).clone()
        }
        fn landed(&self) -> Option<Frame> {
            self.0.get().cloned()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    /// A picture on the card that lands as these pixels, and not at all on the camera loop's thread until the gate opens (a reader that was slow to ask).
    struct AwayAs(Frame, std::sync::OnceLock<Frame>, Arc<AtomicBool>);

    impl telescope_core::media::CardPicture for AwayAs {
        fn land(&self) -> Frame {
            if std::thread::current().name() == Some("stream") {
                while !self.2.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            self.1.get_or_init(|| self.0.clone()).clone()
        }
        fn landed(&self) -> Option<Frame> {
            self.1.get().cloned()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    /// Makes pictures on the card, and hides by halving the luma of the pixels it is given, so a dark stand-in can be told from the real picture.
    struct HalvesOnTheCard(Arc<AtomicBool>);

    impl FramePipeline for HalvesOnTheCard {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn process_picture(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> telescope_core::media::PipelineFrame {
            let pixels = frame.clone();
            telescope_core::media::PipelineFrame::new(frame, Some(Arc::new(AwayAs(pixels, std::sync::OnceLock::new(), self.0.clone()))))
        }
        fn hide_again(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Option<Frame> {
            Some(grey(frame.width, frame.height, frame.data[0] / 2))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// Keeps the pictures as they are, wants none in memory, and notes the luma of everything published.
    struct Keeps(Arc<Mutex<Option<(telescope_core::media::PipelineFrame, u64)>>>, Arc<Mutex<Vec<u8>>>);

    impl FrameSlot for Keeps {
        fn publish_picture_at(&self, frame: telescope_core::media::PipelineFrame, _epoch: u64) -> u64 {
            let mut st = self.0.lock().unwrap();
            let count = st.as_ref().map_or(0, |s| s.1) + 1;
            self.1.lock().unwrap().push(frame.landed().map_or(255, |f| f.data[0]));
            *st = Some((frame, count));
            count
        }
        fn latest_picture(&self) -> Option<(telescope_core::media::PipelineFrame, u64)> {
            self.0.lock().unwrap().clone()
        }
        fn ram_wanted(&self) -> bool {
            false
        }
        fn publish(&self, frame: Frame) -> u64 {
            self.publish_picture_at(frame.into(), 0)
        }
        fn published(&self) -> Option<Frame> {
            self.latest().map(|l| l.0)
        }
        fn replace(&self, _frame: Frame, _number: u64) -> bool {
            false
        }
        fn latest(&self) -> Option<(Frame, u64)> {
            self.latest_picture().map(|(p, c)| (p.land(), c))
        }
        fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
            self.0.lock().unwrap().as_ref().is_some_and(|s| s.1 > seen)
        }
    }

    #[test]
    fn blur_now_on_a_picture_still_on_the_card_never_puts_a_dark_frame_out() {
        let (cams, _log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::<WorkerEvent>::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let gate = Arc::new(AtomicBool::new(false));
        let _opens_gate = OpensOnDrop(gate.clone());
        let media = WithPipeline(Box::new({
            let gate = gate.clone();
            move || Box::new(HalvesOnTheCard(gate.clone()))
        }));
        let (state, seen) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new())));
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(state.clone(), seen.clone()));
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(setup(opener), Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| !seen.lock().unwrap().is_empty());
        w.set_steps(privacy_step());
        wait_for(|| seen.lock().unwrap().contains(&100));
        gate.store(true, Ordering::SeqCst); // the camera loop waits for it, and a stop for the camera loop
        w.stop();
        let seen = seen.lock().unwrap().clone();
        assert!(seen.iter().all(|luma| *luma == 255 || *luma >= 100), "a dark frame went out in place of the blurred picture: {seen:?}");
    }

    /// A picture on the card that doesn't land on any thread until the gate opens (a backed-up card).
    struct StuckOnTheCard(Frame, std::sync::OnceLock<Frame>, Arc<AtomicBool>);

    impl telescope_core::media::CardPicture for StuckOnTheCard {
        fn land(&self) -> Frame {
            while !self.2.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            self.1.get_or_init(|| self.0.clone()).clone()
        }
        fn landed(&self) -> Option<Frame> {
            self.1.get().cloned()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    /// `HalvesOnTheCard` with pictures that stay on the card until the gate opens.
    struct HalvesOnAStuckCard(Arc<AtomicBool>);

    impl FramePipeline for HalvesOnAStuckCard {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn process_picture(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> telescope_core::media::PipelineFrame {
            let pixels = frame.clone();
            telescope_core::media::PipelineFrame::new(frame, Some(Arc::new(StuckOnTheCard(pixels, std::sync::OnceLock::new(), self.0.clone()))))
        }
        fn hide_again(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Option<Frame> {
            Some(grey(frame.width, frame.height, frame.data[0] / 2))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    #[test]
    fn blur_now_doesnt_hold_the_window_thread_while_the_card_is_backed_up() {
        let (cams, _log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::<WorkerEvent>::new())));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(200), Step::Pause(Duration::from_secs(30))])]);
        let gate = Arc::new(AtomicBool::new(false));
        let _opens_gate = OpensOnDrop(gate.clone());
        let media = WithPipeline(Box::new({
            let gate = gate.clone();
            move || Box::new(HalvesOnAStuckCard(gate.clone()))
        }));
        let (state, seen) = (Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new())));
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(state.clone(), seen.clone()));
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(setup(opener), Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| !seen.lock().unwrap().is_empty());
        let began = Instant::now();
        w.set_steps(privacy_step());
        w.hide_behind();
        assert!(began.elapsed() < Duration::from_secs(2), "the window's thread waited for the card");
        assert!(seen.lock().unwrap().iter().all(|luma| *luma == 255), "something was put out before the picture landed");
        gate.store(true, Ordering::SeqCst);
        wait_for(|| seen.lock().unwrap().contains(&100));
        w.stop();
    }

    /// Makes every picture on the card.
    struct OnTheCard;

    impl FramePipeline for OnTheCard {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn process_picture(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> telescope_core::media::PipelineFrame {
            telescope_core::media::PipelineFrame::new(frame, Some(Arc::new(Away(std::sync::OnceLock::new()))))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// A slot that notes whether each picture had landed when it reached the slot, and wants pixels or not as the test says.
    struct Notes(Arc<dyn FrameSlot>, Arc<AtomicBool>, Arc<Mutex<Vec<bool>>>);

    impl FrameSlot for Notes {
        fn publish_picture_at(&self, frame: telescope_core::media::PipelineFrame, epoch: u64) -> u64 {
            self.2.lock().unwrap().push(frame.landed().is_some());
            self.0.publish_at(frame.land(), epoch)
        }
        fn ram_wanted(&self) -> bool {
            self.1.load(Ordering::SeqCst)
        }
        fn publish(&self, frame: Frame) -> u64 {
            self.0.publish(frame)
        }
        fn published(&self) -> Option<Frame> {
            self.0.published()
        }
        fn publish_at(&self, frame: Frame, epoch: u64) -> u64 {
            self.0.publish_at(frame, epoch)
        }
        fn replace(&self, frame: Frame, number: u64) -> bool {
            self.0.replace(frame, number)
        }
        fn latest(&self) -> Option<(Frame, u64)> {
            self.0.latest()
        }
        fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
            self.0.wait_newer(seen, timeout)
        }
    }

    fn published_landed(wanted: bool) -> Vec<bool> {
        let cams = Arc::new(Cams::default());
        let (seen, notes) = (Arc::new(AtomicBool::new(wanted)), Arc::new(Mutex::new(Vec::new())));
        let (opener, _opens) = scripted(vec![Some(one_by_one(&[10, 11, 12], {
            let notes = notes.clone();
            move || notes.lock().unwrap().len()
        }))]);
        let slot: Arc<dyn FrameSlot> = Arc::new(Notes(telescope_media_free_slot(Duration::ZERO), seen, notes.clone()));
        let media = WithPipeline(Box::new(|| Box::new(OnTheCard)));
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(setup(opener), Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| notes.lock().unwrap().len() >= 3);
        w.stop();
        let landed = notes.lock().unwrap().clone();
        landed
    }

    #[test]
    fn the_worker_lands_what_readers_want_in_memory_before_publishing_and_leaves_the_rest_on_the_card() {
        let wanted = published_landed(true);
        assert!(wanted.iter().all(|landed| *landed), "a slot that wants pixels was handed pictures that had not landed: {wanted:?}");
        let unwanted = published_landed(false);
        assert!(unwanted.iter().all(|landed| !*landed), "a picture nobody reads from memory was read back: {unwanted:?}");
    }

    /// A picture on the card that fits itself to the camera there as grey 33, and counts how often it is landed whole.
    struct FitsOnTheCard(Arc<AtomicUsize>);

    impl telescope_core::media::CardPicture for FitsOnTheCard {
        fn land(&self) -> Frame {
            self.0.fetch_add(1, Ordering::SeqCst);
            grey(4, 2, 77)
        }
        fn landed(&self) -> Option<Frame> {
            None
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn land_fitted(&self, width: u32, height: u32, _cancel: &dyn Fn() -> bool) -> Option<Frame> {
            Some(grey(width, height, 33))
        }
        fn fits_on_card(&self, _width: u32, _height: u32) -> bool {
            true
        }
    }

    /// Makes every picture on the card, as one the card can fit to the camera.
    struct FittingCard(Arc<AtomicUsize>);

    impl FramePipeline for FittingCard {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn process_picture(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> telescope_core::media::PipelineFrame {
            telescope_core::media::PipelineFrame::new(frame, Some(Arc::new(FitsOnTheCard(self.0.clone()))))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_card_picture_of_another_size_reaches_the_camera_fitted_on_the_card_and_never_comes_down_whole() {
        let cams = Arc::new(Cams::default());
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10), Step::Pause(Duration::from_millis(40)), Step::Frame(11), Step::Pause(Duration::from_millis(40)), Step::Frame(12), Step::Pause(Duration::from_secs(30))])]);
        let whole = Arc::new(AtomicUsize::new(0));
        let media = WithPipeline(Box::new({
            let whole = whole.clone();
            move || Box::new(FittingCard(whole.clone()))
        }));
        let events: Events = Arc::new(|_| {});
        let setup = WorkerSetup { canvas: (Some(4), Some(4)), ..setup(opener) };
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new()))));
        let w = StreamWorker::start(setup, Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| cams.frames.lock().unwrap().len() >= 3);
        w.stop();
        let sent: Vec<_> = cams.frames.lock().unwrap().iter().map(|f| (f.width, f.height, f.data[0])).collect();
        assert!(sent.iter().all(|f| *f == (4, 4, 33)), "a frame reached the camera without the card's fit: {sent:?}");
        assert_eq!(whole.load(Ordering::SeqCst), 0, "a picture the card fitted was read back whole as well");
    }

    /// A decoder surface the card can scale to anything even and smaller.
    #[derive(Debug)]
    struct ScalableSurface(Frame);

    impl telescope_core::frame::DecodedSurface for ScalableSurface {
        fn ram(&self) -> &Frame {
            &self.0
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn can_fit(&self, width: u32, height: u32) -> bool {
            width < self.0.width && height < self.0.height
        }
    }

    /// A pipeline that says whether its steps are plain and what the camera takes, through cells the test sets.
    struct Plainness(Arc<AtomicBool>, Arc<AtomicU64>);

    impl FramePipeline for Plainness {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn is_empty(&self) -> bool {
            false
        }
        fn plain_steps(&self) -> Option<Arc<AtomicBool>> {
            Some(self.0.clone())
        }
        fn camera_fit(&self) -> Option<Arc<AtomicU64>> {
            Some(self.1.clone())
        }
    }

    #[test]
    fn only_a_picture_the_card_will_scale_for_an_open_camera_may_wait_behind_others() {
        let (plain, cell) = (Arc::new(AtomicBool::new(true)), Arc::new(AtomicU64::new(0)));
        let media = WithPipeline(Box::new({
            let (plain, cell) = (plain.clone(), cell.clone());
            move || Box::new(Plainness(plain.clone(), cell.clone()))
        }));
        let (opener, _opens) = scripted(vec![Some(vec![Step::Pause(Duration::from_secs(30))])]);
        let events: Events = Arc::new(|_| {});
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new()))));
        let w = StreamWorker::start(setup(opener), Arc::new(media), Arc::new(FakeOutputs(Arc::new(Cams::default()))), slot, events).unwrap();
        let card = Frame::from_surface(8, 4, PixelFormat::I420, Arc::new(ScalableSurface(grey(8, 4, 1))));
        let shared = &w.shared;
        assert_eq!(shared.hand_off_for(&card), (1, None), "no camera is open");
        cell.store(telescope_core::media::pack_camera_fit((4, 2)), Ordering::Relaxed);
        let (kept, age) = shared.hand_off_for(&card);
        assert_eq!(kept, 3, "plain steps, an open camera and a picture the card scales");
        assert!(age.is_some_and(|a| a <= Duration::from_millis(70)), "a picture older than about two frame periods is dropped: {age:?}");
        assert_eq!(shared.hand_off_for(&grey(8, 4, 1)), (1, None), "a picture in memory has nothing for the card to scale");
        plain.store(false, Ordering::Relaxed);
        assert_eq!(shared.hand_off_for(&card), (1, None), "a card effect keeps skipping to the newest picture");
        w.stop();
    }

    /// The name of the thread that scaled each picture.
    type ScaledOn = Arc<Mutex<Vec<String>>>;

    /// A picture that fits itself to the camera on the card and keeps it, like a decoder's surface, and notes where it did.
    struct KeepsFitted(ScaledOn, Mutex<Option<Frame>>);

    impl telescope_core::media::CardPicture for KeepsFitted {
        fn land(&self) -> Frame {
            grey(4, 2, 77)
        }
        fn landed(&self) -> Option<Frame> {
            None
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn fits_on_card(&self, _width: u32, _height: u32) -> bool {
            true
        }
        fn keeps_fitted(&self) -> bool {
            true
        }
        fn landed_fitted(&self, _width: u32, _height: u32) -> Option<Frame> {
            self.1.lock().unwrap().clone()
        }
        fn land_fitted(&self, width: u32, height: u32, _cancel: &dyn Fn() -> bool) -> Option<Frame> {
            let mut kept = self.1.lock().unwrap();
            if kept.is_none() {
                self.0.lock().unwrap().push(std::thread::current().name().unwrap_or_default().into());
                *kept = Some(grey(width, height, 33));
            }
            kept.clone()
        }
    }

    struct KeepingCard(ScaledOn, Arc<AtomicU64>);

    impl FramePipeline for KeepingCard {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn process_picture(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> telescope_core::media::PipelineFrame {
            telescope_core::media::PipelineFrame::new(frame, Some(Arc::new(KeepsFitted(self.0.clone(), Mutex::new(None)))))
        }
        fn is_empty(&self) -> bool {
            false
        }
        fn camera_fit(&self) -> Option<Arc<AtomicU64>> {
            Some(self.1.clone())
        }
    }

    #[test]
    fn a_picture_the_camera_takes_scaled_is_scaled_before_it_is_published_and_only_once() {
        let cams = Arc::new(Cams::default());
        let (fits, cell) = (ScaledOn::default(), Arc::new(AtomicU64::new(0)));
        let (opener, _opens) = scripted(vec![Some(one_by_one(&[10, 11, 12], {
            let fits = fits.clone();
            move || fits.lock().unwrap().len()
        }))]);
        let media = WithPipeline(Box::new({
            let (fits, cell) = (fits.clone(), cell.clone());
            move || Box::new(KeepingCard(fits.clone(), cell.clone()))
        }));
        let events: Events = Arc::new(|_| {});
        let setup = WorkerSetup { canvas: (Some(4), Some(4)), ..setup(opener) };
        let kept = Arc::new(Mutex::new(None));
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(kept.clone(), Arc::new(Mutex::new(Vec::new()))));
        let w = StreamWorker::start(setup, Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| kept.lock().unwrap().as_ref().is_some_and(|(_, count)| *count == 3) && cams.frames.lock().unwrap().len() >= 3);
        w.stop();
        let sent: Vec<_> = cams.frames.lock().unwrap().iter().map(|f| (f.width, f.height, f.data[0])).collect();
        assert!(sent.iter().all(|f| *f == (4, 4, 33)), "a frame reached the camera unscaled: {sent:?}");
        let newest = kept.lock().unwrap().clone().unwrap().0;
        assert!(newest.landed_fitted(4, 4).is_some(), "the published picture wasn't scaled yet when the camera could take it");
        let fits = fits.lock().unwrap();
        assert_eq!(fits.len(), 3, "every frame is scaled once");
        // The first may come before the camera is open. The camera's own thread is "stream"
        assert!(fits[1..].iter().all(|thread| thread == "stream-steps"), "a frame was scaled on its way out: {fits:?}");
    }

    /// A picture on the card with only its copy scaled to the camera in memory (when the bool is set; else nothing of it is); reading the whole one back waits for the gate (a backed-up card).
    struct OnlyScaled(Arc<AtomicBool>, bool);

    impl telescope_core::media::CardPicture for OnlyScaled {
        fn land(&self) -> Frame {
            while !self.0.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(2));
            }
            grey(8, 8, 200)
        }
        fn landed(&self) -> Option<Frame> {
            None
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn fits_on_card(&self, _width: u32, _height: u32) -> bool {
            true
        }
        fn keeps_fitted(&self) -> bool {
            true
        }
        fn landed_fitted(&self, width: u32, height: u32) -> Option<Frame> {
            self.1.then(|| grey(width, height, 200))
        }
        fn land_fitted(&self, width: u32, height: u32, _cancel: &dyn Fn() -> bool) -> Option<Frame> {
            Some(grey(width, height, 200))
        }
    }

    /// Makes `OnlyScaled` pictures, and hides by halving the luma of the pixels it is given.
    struct HalvesOnlyScaled(Arc<AtomicBool>, Arc<AtomicU64>, bool);

    impl FramePipeline for HalvesOnlyScaled {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn process_picture(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> telescope_core::media::PipelineFrame {
            telescope_core::media::PipelineFrame::new(frame, Some(Arc::new(OnlyScaled(self.0.clone(), self.2))))
        }
        fn hide_again(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Option<Frame> {
            Some(grey(frame.width, frame.height, frame.data[0] / 2))
        }
        fn is_empty(&self) -> bool {
            false
        }
        fn camera_fit(&self) -> Option<Arc<AtomicU64>> {
            Some(self.1.clone())
        }
    }

    #[test]
    fn hiding_a_stalled_picture_with_only_its_scaled_copy_in_memory_hides_that_copy_at_once() {
        let cams = Arc::new(Cams::default());
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10), Step::Pause(Duration::from_secs(30))])]);
        let (gate, cell) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let _opens_gate = OpensOnDrop(gate.clone());
        let media = WithPipeline(Box::new({
            let (gate, cell) = (gate.clone(), cell.clone());
            move || Box::new(HalvesOnlyScaled(gate.clone(), cell.clone(), true))
        }));
        let setup = WorkerSetup { canvas: (Some(4), Some(4)), ..setup(opener) };
        // A slot that wants no pixels in memory, so the stream doesn't read the whole picture back
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new()))));
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(setup, Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        w.set_steps(privacy_step());
        // The card is still backed up, so nothing but the scaled copy can be hidden: the camera must not stay on the clear one
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&100));
        gate.store(true, Ordering::SeqCst);
        w.stop();
    }

    #[test]
    fn a_stalled_picture_with_nothing_of_it_in_memory_is_not_sent_clear_again_while_its_hiding_waits_for_the_card() {
        let cams = Arc::new(Cams::default());
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10), Step::Pause(Duration::from_secs(30))])]);
        let (gate, cell) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let _opens_gate = OpensOnDrop(gate.clone());
        let media = WithPipeline(Box::new({
            let (gate, cell) = (gate.clone(), cell.clone());
            move || Box::new(HalvesOnlyScaled(gate.clone(), cell.clone(), false))
        }));
        let setup = WorkerSetup { canvas: (Some(4), Some(4)), ..setup(opener) };
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new()))));
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(setup, Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        w.set_steps(privacy_step());
        // Neither the whole picture nor the scaled copy is in memory and the card is backed up: nothing is sent, not even the picture it has again, for many resend periods
        std::thread::sleep(Duration::from_millis(100));
        let before = cams.sent.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(cams.sent.lock().unwrap().len(), before, "the clear picture went to the camera again before its hiding was ready");
        gate.store(true, Ordering::SeqCst);
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&100));
        w.stop();
    }

    /// Every other picture on the card (one the card fits to the camera) and the rest in memory at another size, as when the balance moves steps.
    struct Alternating(Arc<AtomicUsize>, u64);

    impl FramePipeline for Alternating {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn process_picture(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> telescope_core::media::PipelineFrame {
            self.1 += 1;
            if self.1.is_multiple_of(2) {
                return grey(8, 2, 100).into();
            }
            telescope_core::media::PipelineFrame::new(frame, Some(Arc::new(FitsOnTheCard(self.0.clone()))))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    #[test]
    fn moving_between_the_card_and_memory_and_changing_size_sends_no_dark_frame() {
        let cams = Arc::new(Cams::default());
        let steps: Vec<Step> = (0..12u8).flat_map(|i| [Step::Frame(10 + i), Step::Pause(Duration::from_millis(40))]).chain([Step::Pause(Duration::from_secs(30))]).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let whole = Arc::new(AtomicUsize::new(0));
        let media = WithPipeline(Box::new({
            let whole = whole.clone();
            move || Box::new(Alternating(whole.clone(), 0))
        }));
        let events: Events = Arc::new(|_| {});
        let setup = WorkerSetup { canvas: (Some(4), Some(4)), ..setup(opener) };
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new()))));
        let w = StreamWorker::start(setup, Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| cams.frames.lock().unwrap().len() >= 8);
        w.stop();
        let frames = cams.frames.lock().unwrap().clone();
        for f in &frames {
            assert_eq!((f.width, f.height), (4, 4));
            let luma = &f.i420_planes().unwrap().0;
            assert!(luma.iter().any(|&v| v == 33 || v == 100), "a frame went out without the picture: {luma:?}");
        }
        assert!(frames.iter().any(|f| f.data[0] == 33) && frames.iter().any(|f| f.i420_planes().unwrap().0.contains(&100)), "both kinds of picture went out");
        assert_eq!(whole.load(Ordering::SeqCst), 0);
    }

    /// A card picture the camera can only land whole, which gave `stand_in` when it did (the card failed), or the real picture when none.
    struct Whole(Option<StandIn>);

    impl telescope_core::media::CardPicture for Whole {
        fn land(&self) -> Frame {
            grey(4, 2, if self.0 == Some(StandIn::Unprocessed) { 255 } else { 20 })
        }
        fn landed(&self) -> Option<Frame> {
            None
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn stood_in(&self) -> Option<StandIn> {
            self.0
        }
    }

    /// A card picture that fits itself to the camera as grey `.0`, counting how often it was asked to; `.2` is its picture when something landed it already.
    struct Marks(u8, Arc<AtomicUsize>, Option<Frame>);

    impl telescope_core::media::CardPicture for Marks {
        fn land(&self) -> Frame {
            self.2.clone().unwrap_or_else(|| grey(8, 4, 90))
        }
        fn landed(&self) -> Option<Frame> {
            self.2.clone()
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn land_fitted(&self, width: u32, height: u32, _cancel: &dyn Fn() -> bool) -> Option<Frame> {
            self.1.fetch_add(1, Ordering::SeqCst);
            Some(grey(width, height, self.0))
        }
        fn fits_on_card(&self, _width: u32, _height: u32) -> bool {
            true
        }
    }

    fn picture(card: impl telescope_core::media::CardPicture + 'static, number: u64) -> PipelineFrame {
        let mut picture = PipelineFrame::new(grey(8, 4, 0), Some(Arc::new(card)));
        picture.stamp(number, 0);
        picture
    }

    #[test]
    fn the_camera_passes_over_a_picture_the_card_failed_to_land_unless_it_stands_in_to_hide_something() {
        let never = || false;
        assert!(take_for_camera(&picture(Whole(Some(StandIn::Unprocessed)), 1), (4, 4), &never).is_none(), "an uncropped frame would have gone out");
        let (dark, on_card) = take_for_camera(&picture(Whole(Some(StandIn::Dark)), 1), (4, 4), &never).unwrap();
        assert!(!on_card && dark.data[0] == 20, "a picture that hides things still goes out as the dark frame it landed as");
        let (real, _) = take_for_camera(&picture(Whole(None), 1), (4, 4), &never).unwrap();
        assert_eq!(real.data[0], 20);
        // The same when the picture is fitted again after the camera changed size
        let cards = [(1, picture(Whole(Some(StandIn::Unprocessed)), 1))];
        let mut queued = grey(4, 4, 33);
        queued.number = 1;
        assert!(fit_for_camera(&queued, &cards, (8, 6), &never).is_none());
        assert!(fit_for_camera(&queued, &cards, (4, 4), &never).is_some(), "at the size it already has there is nothing to fit");
    }

    #[test]
    fn a_picture_already_in_memory_is_fitted_from_there_and_not_asked_of_the_card_again() {
        let asked = Arc::new(AtomicUsize::new(0));
        let (frame, on_card) = take_for_camera(&picture(Marks(33, asked.clone(), Some(grey(8, 4, 70))), 1), (4, 4), &|| false).unwrap();
        assert!(!on_card && frame.data[0] == 70 && (frame.width, frame.height) == (8, 4));
        assert_eq!(asked.load(Ordering::SeqCst), 0, "the card read the picture back a second time");
        // One that is not in memory is fitted on the card
        let (frame, on_card) = take_for_camera(&picture(Marks(33, asked.clone(), None), 2), (4, 4), &|| false).unwrap();
        assert!(on_card && frame.data[0] == 33 && asked.load(Ordering::SeqCst) == 1);
    }

    /// A card picture whose bytes can be read where they are; landing it is a test's failure.
    #[derive(Debug)]
    struct InPlace(Frame);

    impl telescope_core::frame::DecodedSurface for InPlace {
        fn ram(&self) -> &Frame {
            &self.0
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn read(&self, with: &mut dyn FnMut(&[u8])) -> bool {
            with(&self.0.data);
            true
        }
    }

    struct Packed;

    impl telescope_core::media::CardPicture for Packed {
        fn land(&self) -> Frame {
            grey(8, 4, 90)
        }
        fn landed(&self) -> Option<Frame> {
            Some(self.land())
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn in_place(&self) -> Option<Arc<dyn telescope_core::frame::DecodedSurface>> {
            Some(Arc::new(InPlace(grey(8, 4, 90))))
        }
    }

    #[test]
    fn a_picture_of_the_cameras_size_goes_to_it_uncopied_and_is_fitted_when_the_size_changes() {
        let cards = [(7, picture(Packed, 7))];
        let (there, _) = take_for_camera(&cards[0].1, (8, 4), &|| false).unwrap();
        assert!(there.surface().is_some() && there.data.is_empty() && there.number == 7);
        let same = fit_for_camera(&there, &cards, (8, 4), &|| false).unwrap();
        assert!(same.surface().is_some(), "nothing to fit, nothing copied");
        assert_eq!(to_nv12(&same).data.len(), 48);
        let fitted = fit_for_camera(&there, &cards, (4, 4), &|| false).unwrap();
        assert_eq!((fitted.width, fitted.height, fitted.data.len()), (4, 4, 24));
        let (whole, on_card) = take_for_camera(&cards[0].1, (4, 4), &|| false).unwrap();
        assert!(!on_card && whole.data[0] == 90);
    }

    #[test]
    fn every_queued_frame_is_fitted_again_from_its_own_picture_when_the_camera_changes_size() {
        let asked = Arc::new(AtomicUsize::new(0));
        let cards = [(1, picture(Marks(41, asked.clone(), None), 1)), (2, picture(Marks(42, asked.clone(), None), 2))];
        let mut older = grey(4, 4, 41);
        older.number = 1;
        let mut newer = grey(4, 4, 42);
        newer.number = 2;
        for (queued, mark) in [(&older, 41), (&newer, 42)] {
            let fitted = fit_for_camera(queued, &cards, (8, 6), &|| false).unwrap();
            assert_eq!((fitted.width, fitted.height, fitted.data[0]), (8, 6, mark), "a letterboxed copy was scaled into the new size");
        }
        // A frame the card didn't fit is scaled from itself
        let mut other = grey(8, 4, 99);
        other.number = 3;
        let fitted = fit_for_camera(&other, &cards, (8, 6), &|| false).unwrap();
        assert_eq!((fitted.width, fitted.height), (8, 6));
        assert_eq!(asked.load(Ordering::SeqCst), 2);
    }

    /// Every other picture's landing fails and leaves the unprocessed one (grey 255) in its place, the rest are fitted on the card (grey 33).
    struct EveryOtherFails(Arc<AtomicUsize>, u64);

    impl FramePipeline for EveryOtherFails {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            frame
        }
        fn process_picture(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> telescope_core::media::PipelineFrame {
            self.1 += 1;
            let card: Arc<dyn telescope_core::media::CardPicture> = if self.1.is_multiple_of(2) { Arc::new(Whole(Some(StandIn::Unprocessed))) } else { Arc::new(FitsOnTheCard(self.0.clone())) };
            telescope_core::media::PipelineFrame::new(frame, Some(card))
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_picture_the_card_fails_to_land_never_reaches_the_camera_and_the_last_good_frame_goes_again() {
        let cams = Arc::new(Cams::default());
        let steps: Vec<Step> = (0..8u8).flat_map(|i| [Step::Frame(10 + i), Step::Pause(Duration::from_millis(40))]).chain([Step::Pause(Duration::from_secs(30))]).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let whole = Arc::new(AtomicUsize::new(0));
        let media = WithPipeline(Box::new({
            let whole = whole.clone();
            move || Box::new(EveryOtherFails(whole.clone(), 0))
        }));
        let events: Events = Arc::new(|_| {});
        let setup = WorkerSetup { canvas: (Some(4), Some(4)), ..setup(opener) };
        let slot: Arc<dyn FrameSlot> = Arc::new(Keeps(Arc::new(Mutex::new(None)), Arc::new(Mutex::new(Vec::new()))));
        let w = StreamWorker::start(setup, Arc::new(media), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| cams.frames.lock().unwrap().len() >= 8);
        w.stop();
        let frames = cams.frames.lock().unwrap().clone();
        for f in &frames {
            assert!(!f.i420_planes().unwrap().0.contains(&255), "the unprocessed picture went out: {:?}", f.i420_planes().unwrap().0);
            assert_eq!(f.data[0], 33, "a frame went out that wasn't the card's fit");
        }
        assert_eq!(whole.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn what_is_queued_before_the_steps_that_hide_things_ran_on_the_frame_out_never_goes_out() {
        let mut queued: VecDeque<(Frame, u64)> = VecDeque::from([(grey(4, 2, 200), 1), (grey(4, 2, 201), 2)]);
        let mut seen = 0;
        forget_before_hiding(&mut queued, &mut seen, 0);
        assert_eq!(queued.len(), 2, "nothing hid: they wait their turn");
        forget_before_hiding(&mut queued, &mut seen, 1);
        assert!(queued.is_empty(), "hiding began: the clear ones are gone");
        queued.push_back((grey(4, 2, 7), 3));
        forget_before_hiding(&mut queued, &mut seen, 1);
        assert_eq!(queued.len(), 1, "the one made for it stays, and so does anything after");
    }

    #[test]
    fn no_clear_frame_reaches_the_camera_once_blur_now_has_taken_effect() {
        let (cams, log) = (Arc::new(Cams::default()), Arc::new(Mutex::new(Vec::new())));
        // A burst, as the camera loop queues frames from, then nothing
        let steps: Vec<Step> = (0..40u8).flat_map(|i| [Step::Frame(100 + i), Step::Pause(Duration::from_millis(3))]).chain([Step::Pause(Duration::from_secs(30))]).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let asked = Arc::new(AtomicBool::new(false));
        let media = WithPipeline(Box::new({
            let asked = asked.clone();
            move || Box::new(HidesWhenAsked(asked.clone()))
        }));
        let w = start(setup(opener), Arc::new(media), &cams, &log);
        wait_for(|| !cams.sent.lock().unwrap().is_empty());
        w.set_steps(vec![StagedStep { owner: "privacy".into(), stage: telescope_core::frame::FrameStage::Privacy, step: FrameStep::Cpu(Box::new(Nothing)) }]);
        // Sends that had begun by now, one of them maybe still going: every one after began on a hidden frame
        let begun = cams.timeline.lock().unwrap().len();
        wait_for(|| cams.sent.lock().unwrap().contains(&7));
        let sent = cams.sent.lock().unwrap().clone();
        let before_hidden = sent.iter().position(|v| *v == 7).unwrap();
        assert!(before_hidden <= begun, "{} clear frames went out after the hiding began, from the queue: {sent:?}", before_hidden - begun.min(before_hidden));
        assert!(sent[before_hidden..].iter().all(|v| *v == 7), "and nothing clear after it either: {sent:?}");
        w.stop();
    }

    /// A vision service that counts how often the view has turned and notes the count each mask was asked under.
    #[derive(Default)]
    struct Epochs {
        turns: AtomicU64,
        asked: Mutex<Vec<u64>>,
        masks: Masks,
    }

    impl telescope_core::vision::VisionService for Epochs {
        fn attach(&self, bus: telescope_core::BusSender) {
            self.masks.attach(bus)
        }
        fn state(&self) -> String {
            self.masks.state()
        }
        fn load(&self) {}
        fn person_mask(&self, source_id: &str, frame: &Frame) -> Option<Arc<Vec<u8>>> {
            self.masks.person_mask(source_id, frame)
        }
        fn view_epoch(&self, _source_id: &str) -> u64 {
            self.turns.load(Ordering::SeqCst)
        }
        fn person_mask_in(&self, source_id: &str, frame: &Frame, _w: usize, _h: usize, epoch: u64) -> Option<Arc<Vec<u8>>> {
            self.asked.lock().unwrap().push(epoch);
            self.masks.person_mask(source_id, frame)
        }
        fn want_people(&self, _owner: &str, _on: bool) {}
        fn wants_people(&self) -> bool {
            false
        }
        fn feed_raw(&self, _source_id: &str, _frame: &Frame, _upright: telescope_core::vision::Upright) {}
        fn tracked_people(&self, _source_id: &str) -> (Vec<serde_json::Value>, u32) {
            (Vec::new(), 0)
        }
        fn view_turned(&self, _source_id: &str, _old: telescope_core::vision::Turn, _new: telescope_core::vision::Turn) {}
        fn drop_stream(&self, _source_id: &str) {}
        fn set_power_saving(&self, _on: bool) {}
        fn diagnostics(&self) -> Vec<(String, String)> {
            Vec::new()
        }
        fn shutdown(&self) {}
        fn pack(&self) -> telescope_core::vision::VisionPack {
            unimplemented!()
        }
        fn download(&self, _switch_on: &str) {}
        fn cancel_download(&self) {}
        fn remove_pack(&self) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn a_frame_asks_for_its_mask_under_the_turn_of_the_view_its_steps_were_made_in() {
        let service = Arc::new(Epochs::default());
        let vision = VisionFeed { service: service.clone(), upright: Arc::default(), frame_sizes: Arc::default(), motion: None, owners: Arc::default(), owner: 1 };
        let seen = Arc::new(Seen::default());
        let w = running(&seen, Vec::new(), Some(vision), None);
        wait_for(|| service.asked.lock().unwrap().len() >= 2);
        // The view turns; the steps in the pipeline are still the old view's, so the frames going through them are too
        service.turns.store(1, Ordering::SeqCst);
        let at = service.asked.lock().unwrap().len();
        wait_for(|| service.asked.lock().unwrap().len() >= at + 3);
        assert!(service.asked.lock().unwrap()[at..].iter().all(|e| *e == 0), "old-view frames asked under the new turn: {:?}", service.asked.lock().unwrap());
        // New steps made after the turn take the new count to their frames
        w.set_steps(Vec::new());
        wait_for(|| service.asked.lock().unwrap().last() == Some(&1));
        let at = service.asked.lock().unwrap().len();
        wait_for(|| service.asked.lock().unwrap().len() >= at + 3);
        assert!(service.asked.lock().unwrap()[at..].iter().all(|e| *e == 1));
        w.stop();
    }

    #[test]
    fn no_mask_is_asked_for_once_the_stream_is_stopped() {
        let service = Arc::new(Epochs::default());
        let stop = AtomicBool::new(false);
        let slot: Arc<dyn FrameSlot> = telescope_media_free_slot(Duration::ZERO);
        let ctx = Ctx { stop: &stop, source_id: "cam".into(), vision: Some(service.clone()), view_epoch: 0, entry_epoch: 0, slot: &slot, layout: None, hurried: false, superseded: None };
        let frame = grey(4, 2, 100);
        let ask = || [ctx.person_mask(&frame), ctx.person_mask_at(&frame, 2, 1), ctx.person_mask_hq(&frame), ctx.person_mask_hq_at(&frame, 2, 1)];
        assert!(ask().iter().all(Option::is_some), "a running stream is answered");
        let asked = service.asked.lock().unwrap().len();
        assert!(asked > 0);
        stop.store(true, Ordering::SeqCst);
        assert!(ask().iter().all(Option::is_none), "a stopped stream gets no mask, which would bring its vision state back");
        assert_eq!(service.asked.lock().unwrap().len(), asked);
    }

    #[test]
    fn stream_reader_resizes_and_runs_pipeline_keeping_bgr() {
        let (opener, opens) = scripted(vec![Some(vec![Step::Frame(10)])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let seen: Arc<Mutex<Option<(u32, u32)>>> = Arc::default();
        let w = start(WorkerSetup { width: Some(4), height: Some(3), ..setup(opener) }, Arc::new(Colours(seen.clone())), &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&11));
        assert_eq!(*seen.lock().unwrap(), Some((4, 3)), "resized before the steps");
        let (frame, _) = w.shared.slot.latest().unwrap();
        assert_eq!((frame.width, frame.height), (4, 3));
        let (y, u, v) = frame.i420_planes().unwrap();
        assert!(y.iter().all(|&p| p == 11) && u.iter().all(|&p| p == 21) && v.iter().all(|&p| p == 31), "every plane through the steps, none swapped: {y:?} {u:?} {v:?}");
        w.stop();
        assert_eq!(opens.gone(), 1);
    }

    #[test]
    fn stream_reader_accumulates_bytes_from_successful_reads() {
        let (opener, opens) = scripted(vec![Some(vec![Step::Sized(1, 12_345), Step::Sized(2, 12_345)])]);
        let (w, _cams, _log) = sitting(opener, &opens);
        wait_for(|| w.shared.stats.totals().bytes == 2 * 12_345);
        w.stop();
    }

    /// Fails on one picture, past what the real pipeline's guard on each step catches, and notes that it got there.
    struct BreaksOn(u8, Arc<AtomicBool>);

    impl FramePipeline for BreaksOn {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            if frame.data[0] == self.0 {
                self.1.store(true, Ordering::SeqCst);
                panic!("bad transform")
            }
            frame
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    fn breaking_on(picture: u8) -> (Arc<WithPipeline>, Arc<AtomicBool>) {
        let tried: Arc<AtomicBool> = Arc::default();
        let seen = tried.clone();
        (Arc::new(WithPipeline(Box::new(move || Box::new(BreaksOn(picture, seen.clone()))))), tried)
    }

    #[test]
    fn stream_reader_drops_pipeline_errors_and_releases_capture() {
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let (media, tried) = breaking_on(2);
        let (opener, opens) = scripted(vec![Some(taken(&cams, 1).into_iter().chain([Step::Frame(2), flag(&tried), Step::Frame(3)]).collect())]);
        let w = start(setup(opener), media, &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&3));
        assert!(tried.load(Ordering::SeqCst), "the frame did reach the pipeline");
        assert_eq!(*cams.sent.lock().unwrap().iter().collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>(), [&1, &3], "dropped, and the next one went out");
        assert_eq!(w.shared.slot.latest().unwrap().0.data[0], 3);
        assert_eq!((opens.calls(), opens.gone()), (1, 0), "the same connection carries on");
        assert!(!kinds(&log).iter().any(|k| k == "error" || k == "idle"), "{:?}", kinds(&log));
        w.stop();
        assert_eq!(opens.gone(), 1);
    }

    #[test]
    fn a_first_frame_that_breaks_lets_go_of_the_capture_and_the_stream_tries_again() {
        let looked = Arc::new(AtomicBool::new(false));
        let (opener, opens) = scripted(vec![Some(vec![Step::Frame(2), Step::End]), Some(vec![flag(&looked), Step::Frame(3)])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let (media, tried) = breaking_on(2);
        let w = start_with(short(), setup(opener), media, &cams, &log);
        wait_for(|| tried.load(Ordering::SeqCst));
        wait_for(|| opens.gone() == 1);
        assert!(w.shared.slot.latest().is_none(), "nothing went out");
        assert!(cams.sent.lock().unwrap().is_empty());
        looked.store(true, Ordering::SeqCst);
        wait_for(|| cams.sent.lock().unwrap().contains(&3));
        assert!(!kinds(&log).iter().any(|k| k == "error" || k == "idle"), "{:?}", kinds(&log));
        w.stop();
    }

    #[test]
    fn a_first_frame_that_breaks_says_the_stream_is_waiting_while_it_tries_again() {
        let (opener, opens) = scripted(vec![Some(vec![Step::Frame(2), Step::End]), Some(vec![Step::Frame(3)])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let (media, _tried) = breaking_on(2);
        let w = start_with(short(), setup(opener), media, &cams, &log);
        wait_for(|| opens.gone() == 1);
        wait_for(|| cams.sent.lock().unwrap().contains(&3));
        let kinds = kinds(&log);
        let waiting = kinds.iter().position(|k| k == "waiting");
        assert!(waiting.is_some(), "no status while the first frame was tried again: {kinds:?}");
        // Without it the host leaves the wait screen up for good
        assert!(log.lock().unwrap().contains(&WorkerEvent::Reconnected));
        w.stop();
    }

    #[test]
    fn a_first_frame_that_is_turned_away_is_followed_by_the_next_on_the_same_connection() {
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let (media, tried) = breaking_on(2);
        let (opener, opens) = scripted(vec![Some(vec![Step::Frame(2), flag(&tried), Step::Frame(3)])]);
        let w = start_with(short(), setup(opener), media, &cams, &log);
        wait_for(|| cams.sent.lock().unwrap().contains(&3));
        assert_eq!((opens.calls(), opens.gone()), (1, 0));
        assert!(!kinds(&log).iter().any(|k| k == "waiting"), "{:?}", kinds(&log));
        w.stop();
    }

    #[test]
    fn a_crashing_reader_wakes_the_vcam_instead_of_freezing_it() {
        let (opener, opens) = scripted(vec![Some(vec![Step::Frame(1), Step::Crash]), Some(vec![])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(setup(opener), &cams, &log);
        wait_for(|| !cams.opened.lock().unwrap().is_empty());
        wait_for(|| opens.calls() == 2 && opens.gone() == 1);
        wait_for(|| w.shared.vcam_free.is_set());
        w.stop();
    }

    #[test]
    fn a_crash_in_the_worker_ends_with_an_error_and_idle() {
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let opener: Opener = Arc::new(|_| panic!("boom"));
        let w = started(setup(opener), &cams, &log);
        wait_for(|| log.lock().unwrap().last() == Some(&WorkerEvent::Status("idle".into(), "Not streaming".into())));
        assert!(log.lock().unwrap().contains(&WorkerEvent::Status("error".into(), "Stream error: boom".into())));
        w.stop();
    }

    #[test]
    fn a_stop_reaches_a_feed_that_is_still_being_opened() {
        let (began_tx, began) = std::sync::mpsc::channel();
        let began_tx = Mutex::new(began_tx);
        let opener: Opener = Arc::new(move |open| {
            let (tx, released) = std::sync::mpsc::channel();
            open.watch(move || {
                let _ = tx.send(());
            });
            let _ = began_tx.lock().unwrap().send(());
            // Stalled like a phone that took the connection and never answers, until the stop gets here
            released.recv_timeout(Duration::from_secs(10)).map_err(|_| "never stopped".to_string())?;
            Err("stopped".into())
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(setup(opener), &cams, &log);
        began.recv().unwrap();
        let at = Instant::now();
        w.stop();
        assert!(at.elapsed() < Duration::from_secs(3), "the stop waited for the open to give up");
        assert!(w.shared.opening.lock().unwrap().is_empty());
    }

    #[test]
    fn a_new_frame_goes_to_the_camera_without_waiting_for_the_next_tick() {
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(1)])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(WorkerSetup { fps: 2, ..setup(opener) }, &cams, &log); // a tick every 0.5 s would be far too late
        wait_for(|| !cams.sent.lock().unwrap().is_empty());
        std::thread::sleep(Duration::from_millis(300)); // past the burst pacing (half a period) after the first send
        let published_at = Instant::now();
        assert!(w.shared.publish(1000, grey(4, 2, 7)));
        wait_for(|| cams.sent_at.lock().unwrap().iter().any(|(y, _)| *y == 7));
        let sent = cams.sent_at.lock().unwrap().iter().find(|(y, _)| *y == 7).unwrap().1;
        w.stop();
        assert!(sent - published_at < Duration::from_millis(100), "{:?}", sent - published_at);
    }

    #[test]
    fn the_fps_readout_counts_frames_from_the_phone_not_resends() {
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(1)])]); // one frame, then the phone sends nothing new
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(Waits { window: Duration::from_millis(700), ..Waits::default() }, WorkerSetup { fps: 60, ..setup(opener) }, Arc::new(FakeMedia), &cams, &log);
        let rate = || log.lock().unwrap().iter().find_map(|e| match e { WorkerEvent::Rate { fps, .. } => Some(*fps), _ => None });
        wait_for(|| rate().is_some());
        w.stop();
        assert_eq!(rate(), Some(0.0));
        assert!(cams.sent.lock().unwrap().len() > 10, "the last frame was resent meanwhile");
    }

    struct Slow;

    impl Decoder for Slow {
        fn decode(&mut self, packet: &Packet) -> Decoded {
            std::thread::sleep(Duration::from_millis(100));
            Jpeg.decode(packet)
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_slow_decoder_skips_to_the_newest_packet() {
        let steps = VecDeque::from([1, 2, 3, 4, 5].map(Step::Frame));
        let steps = Mutex::new(Some(steps));
        let opener: Opener = Arc::new(move |_| {
            let steps = steps.lock().unwrap().take().unwrap_or_default();
            Ok(Opened { codec: Codec::Mjpeg, feed: Box::new(Script { steps, stop: Arc::default(), gone: Arc::default() }), own_decoder: Some(Box::new(Slow)), clock: None })
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(setup(opener), &cams, &log);
        wait_for(|| w.shared.slot.latest().is_some_and(|(f, _)| f.data[0] == 5));
        assert!(w.shared.slot.latest().unwrap().1 < 5, "the ones in between were skipped");
        w.stop();
    }

    /// A reader whose every read took in three frames and kept the newest.
    struct Burst(u8, Arc<AtomicBool>);

    impl FrameReader for Burst {
        fn read(&mut self) -> Result<ReadFrame, FeedEnd> {
            if self.0 == 0 {
                while !self.1.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                return Err(FeedEnd::Stopped);
            }
            self.0 -= 1;
            Ok(ReadFrame { frame: grey(4, 2, self.0), bytes: 1, count: 3 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(Stop(self.1.clone()))
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    struct BurstMedia;

    impl Media for BurstMedia {
        fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            FakeMedia.decoder(codec, options)
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn frame_reader(&self, _feed: Box<dyn VideoFeed>, _decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
            Ok(Box::new(Burst(3, Arc::default())))
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(Box::new(Pass))
        }
    }

    /// A reader whose every picture takes this many ms to decode, until stopped.
    struct Paced(Arc<AtomicBool>, u64);

    impl FrameReader for Paced {
        fn read(&mut self) -> Result<ReadFrame, FeedEnd> {
            if self.0.load(Ordering::SeqCst) {
                return Err(FeedEnd::Stopped);
            }
            std::thread::sleep(Duration::from_millis(self.1));
            Ok(ReadFrame { frame: grey(4, 2, 1), bytes: 1, count: 1 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(Stop(self.0.clone()))
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    /// Steps that take this many ms a picture.
    struct SlowStep(u64);

    impl FramePipeline for SlowStep {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            std::thread::sleep(Duration::from_millis(self.0));
            frame
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// Decoding takes the first number of ms a picture, the steps the second.
    struct PacedMedia(u64, u64);

    impl Media for PacedMedia {
        fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            FakeMedia.decoder(codec, options)
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn frame_reader(&self, _feed: Box<dyn VideoFeed>, _decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
            Ok(Box::new(Paced(Arc::default(), self.0)))
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(Box::new(SlowStep(self.1)))
        }
    }

    /// A computer with (or without) a VA-API card that notes what each decoder was asked for and which thread looked for the card.
    struct CardMedia(Option<&'static str>, Arc<Mutex<(Vec<bool>, Vec<std::thread::ThreadId>)>>);

    impl Media for CardMedia {
        fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            self.1.lock().unwrap().0.push(options.hardware);
            FakeMedia.decoder(codec, options)
        }
        fn decoding_status(&self) -> telescope_core::media::DecodingStatus {
            self.1.lock().unwrap().1.push(std::thread::current().id());
            telescope_core::media::DecodingStatus { hardware_device: self.0.map(str::to_string), ..Default::default() }
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn frame_reader(&self, _feed: Box<dyn VideoFeed>, _decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
            Ok(Box::new(Paced(Arc::default(), 5)))
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            FakeMedia.pipeline()
        }
    }

    /// What the first H.264 decoder of a stream was asked for, and whether the thread that started it was the one that looked for the card.
    fn card_asked(device: Option<&'static str>, hardware_decode: bool, hardware_default: bool) -> (bool, usize, bool) {
        let opener: Opener = Arc::new(|_: &telescope_core::media::OpenStop| {
            let feed = Script { steps: VecDeque::new(), stop: Arc::default(), gone: Arc::default() };
            Ok((Codec::H264, Box::new(feed) as Box<dyn VideoFeed>).into())
        });
        let seen = Arc::default();
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start(WorkerSetup { hardware_decode, hardware_default, ..setup(opener) }, Arc::new(CardMedia(device, Arc::clone(&seen))), &cams, &log);
        wait_for(|| w.shared.slot.latest().is_some());
        w.stop();
        let seen = seen.lock().unwrap();
        (seen.0[0], seen.1.len(), seen.1.contains(&std::thread::current().id()))
    }

    #[test]
    fn a_stream_nobody_chose_decoding_for_uses_a_vaapi_card_found_off_the_windows_thread() {
        let (on, looks, here) = card_asked(Some("vaapi"), false, true);
        assert_eq!((on, looks > 0, here), (cfg!(target_os = "linux"), cfg!(target_os = "linux"), false));
        // Another kind of card, or none, stays in software until it's turned on
        assert!(!card_asked(Some("cuda"), false, true).0);
        assert!(!card_asked(None, false, true).0);
        // A choice made in Setup is not second-guessed, and costs no look for the card
        assert_eq!(card_asked(Some("vaapi"), false, false), (false, 0, false));
        assert_eq!(card_asked(None, true, false), (true, 0, false));
    }

    /// A stream that has long settled in, so its first window already says something about it.
    fn settled(w: &StreamWorker) {
        wait_for(|| w.shared.slot.latest().is_some());
        w.shared.settle.lock().unwrap().since = None;
    }

    /// Whether the stream warned that frames aren't keeping up, within 20 s.
    fn warns(log: &Log) -> bool {
        let until = Instant::now() + Duration::from_secs(20);
        let warned = || log.lock().unwrap().iter().any(|e| matches!(e, WorkerEvent::Status(kind, _) if kind == "net_warn"));
        while !warned() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        warned()
    }

    #[test]
    fn frames_the_steps_cannot_keep_up_with_are_warned_about_though_they_arrive_on_time() {
        // 200 pictures a second decoded, 20 a second through the steps
        let opener: Opener = Arc::new(|_: &telescope_core::media::OpenStop| {
            let feed = Script { steps: VecDeque::new(), stop: Arc::default(), gone: Arc::default() };
            Ok((Codec::H264, Box::new(feed) as Box<dyn VideoFeed>).into())
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(short(), setup(opener), Arc::new(PacedMedia(5, 50)), &cams, &log);
        settled(&w);
        let (began, before) = (Instant::now(), w.shared.stats.totals().received);
        let warned = warns(&log);
        let arrived = (w.shared.stats.totals().received - before) as f32 / began.elapsed().as_secs_f32();
        w.stop();
        assert!(arrived > 36.0, "frames did arrive fast: {arrived} a second");
        assert!(warned, "slow steps are a stream that can't keep up");
    }

    #[test]
    fn jpegs_the_steps_cannot_keep_up_with_are_warned_about_too() {
        let opener: Opener = Arc::new(|_| {
            Ok((Codec::Mjpeg, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }) as Box<dyn VideoFeed>).into())
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(short(), setup(opener), Arc::new(PacedMedia(0, 50)), &cams, &log);
        settled(&w);
        let warned = warns(&log);
        w.stop();
        assert!(warned, "slow steps are a stream that can't keep up");
    }

    #[test]
    fn a_fast_stream_through_fast_steps_is_not_warned_about() {
        let opener: Opener = Arc::new(|_: &telescope_core::media::OpenStop| {
            let feed = Script { steps: VecDeque::new(), stop: Arc::default(), gone: Arc::default() };
            Ok((Codec::H264, Box::new(feed) as Box<dyn VideoFeed>).into())
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(short(), setup(opener), Arc::new(PacedMedia(10, 5)), &cams, &log);
        settled(&w);
        // Two windows in a row that are slow make the warning
        let windows = || log.lock().unwrap().iter().filter(|e| matches!(e, WorkerEvent::Rate { .. })).count();
        wait_for(|| windows() >= 4);
        w.stop();
        assert!(!log.lock().unwrap().iter().any(|e| matches!(e, WorkerEvent::Status(kind, _) if kind == "net_warn")));
    }

    /// A reader that gives a few pictures and then panics.
    struct Panics(u8);

    impl FrameReader for Panics {
        fn read(&mut self) -> Result<ReadFrame, FeedEnd> {
            assert!(self.0 > 0, "the reader broke");
            self.0 -= 1;
            std::thread::sleep(Duration::from_millis(5));
            Ok(ReadFrame { frame: grey(4, 2, 1), bytes: 1, count: 1 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(Stop(Arc::default()))
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_feed_that_panics_leaves_no_decoder_threads_behind() {
        let opener: Opener = Arc::new(|_| {
            Ok((Codec::Mjpeg, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }) as Box<dyn VideoFeed>).into())
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start(setup(opener), Arc::new(PacedMedia(1, 1)), &cams, &log);
        wait_for(|| w.shared.slot.latest().is_some());
        w.stop();
        let holders = Arc::strong_count(&w.shared);
        w.shared.stop.store(false, Ordering::SeqCst);
        let mut feed = Script { steps: VecDeque::from([Step::Frame(1), Step::Frame(2), Step::Frame(3), Step::Crash]), stop: Arc::default(), gone: Arc::default() };
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.shared.read_jpegs(&mut feed, &mut jpeg_decoders(&w.shared))));
        assert!(caught.is_err(), "the panic goes on up");
        assert_eq!(Arc::strong_count(&w.shared), holders, "the decoder threads have ended and let go");
        let published = *w.shared.published.lock().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*w.shared.published.lock().unwrap(), published, "and nothing is published after");
    }

    #[test]
    fn a_reader_that_panics_leaves_no_steps_thread_behind() {
        let opener: Opener = Arc::new(|_: &telescope_core::media::OpenStop| {
            let feed = Script { steps: VecDeque::new(), stop: Arc::default(), gone: Arc::default() };
            Ok((Codec::H264, Box::new(feed) as Box<dyn VideoFeed>).into())
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start(setup(opener), Arc::new(PacedMedia(1, 1)), &cams, &log);
        wait_for(|| w.shared.slot.latest().is_some());
        w.stop();
        let holders = Arc::strong_count(&w.shared);
        // The worker is stopped, so read_h264 is called by hand on its state
        w.shared.stop.store(false, Ordering::SeqCst);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.shared.read_h264(&mut Panics(5))));
        assert!(caught.is_err(), "the panic goes on up");
        assert_eq!(Arc::strong_count(&w.shared), holders, "the steps thread has ended and let go");
        let published = *w.shared.published.lock().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(*w.shared.published.lock().unwrap(), published, "and nothing is published after");
    }

    #[test]
    fn frames_that_arrived_together_all_count_as_arrived() {
        let (opener, _opens) = (Arc::new(|_: &telescope_core::media::OpenStop| {
            let feed = Script { steps: VecDeque::new(), stop: Arc::default(), gone: Arc::default() };
            Ok((Codec::H264, Box::new(feed) as Box<dyn VideoFeed>).into())
        }) as Opener, ());
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start(setup(opener), Arc::new(BurstMedia), &cams, &log);
        wait_for(|| w.shared.stats.totals().received == 9);
        assert!(w.shared.slot.latest().unwrap().1 <= 3);
        w.stop();
    }

    #[test]
    fn another_slot_opens_its_own_camera() {
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(1)])]);
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = started(WorkerSetup { slot: 2, ..setup(opener) }, &cams, &log);
        wait_for(|| !cams.opened.lock().unwrap().is_empty());
        w.stop();
        assert_eq!(cams.opened.lock().unwrap()[0].0, 2);
    }

    #[test]
    fn the_virtual_camera_opens_in_its_own_format() {
        for (nv12, format) in [(false, PixelFormat::I420), (true, PixelFormat::Nv12)] {
            let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(1)])]);
            let (cams, log) = (Arc::new(Cams::default()), Log::default());
            cams.nv12.store(nv12, Ordering::SeqCst);
            let w = started(setup(opener), &cams, &log);
            wait_for(|| !cams.formats.lock().unwrap().is_empty());
            w.stop();
            assert_eq!(cams.formats.lock().unwrap()[0], format);
        }
    }

    #[test]
    fn hand_over_gives_up_on_a_route_with_gaps_and_keeps_the_old_one() {
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let (old, old_opens) = scripted(vec![Some(flowing(1, 3000))]); // the old route keeps going
        let waits = Waits { healthy: Duration::from_millis(500), gap: Duration::from_millis(100), hand_over: Duration::from_secs(1), ..short() };
        let w = start_with(waits, setup(old), Arc::new(FakeMedia), &cams, &log);
        wait_for(|| cams.opened.lock().unwrap().len() == 1);
        // Never healthy without a gap: four frames are too few for it, however slow a computer without a gap between them is, and there are enough of them to run past the end
        let steps: Vec<Step> = (0..20).flat_map(|_| flowing(2, 4).into_iter().chain([Step::Pause(waits.gap + Duration::from_millis(50))])).collect();
        let (new, opens) = scripted(vec![Some(steps)]);
        let url = "https://127.0.0.1:41000/v1/video";
        assert!(w.hand_over(url, new));
        wait_for(|| !moves(&log).is_empty());
        assert_eq!(moves(&log), [WorkerEvent::MoveFailed(url.into())]);
        assert_eq!((opens.gone(), old_opens.gone()), (1, 0), "the new one let go of, the old one still open");
        assert_eq!(w.url(), "http://phone/v1/video");
        assert_eq!(w.shared.slot.latest().unwrap().0.data[0], 1);
        let received = w.shared.slot.latest().unwrap().1;
        wait_for(|| w.shared.slot.latest().unwrap().1 > received);
        assert!(w.hand_over(url, Arc::new(|_| Err("no".into()))), "it can try again later");
        w.stop();
    }

    #[test]
    fn a_stream_that_drops_mid_hand_over_carries_on_on_the_new_route() {
        let (opener, opens) = scripted(vec![Some(vec![])]);
        let (w, _cams, log) = sitting_with(short(), opener, &opens);
        let (new, new_opens) = scripted(vec![Some(flowing(2, 400))]);
        let url = "https://127.0.0.1:41000/v1/video";
        assert!(w.hand_over(url, new));
        wait_for(|| w.shared.handover_ready.lock().unwrap().is_some());
        let mut cap = w.shared.reconnect().expect("the prepared route");
        assert_eq!(cap.read_frame().unwrap().0.data[0], 2, "the reader the hand-over prepared, still on its stream");
        assert_eq!(new_opens.calls(), 1, "not a new one");
        assert_eq!(moves(&log), [WorkerEvent::Moved(url.into())]);
        assert_eq!(w.url(), url);
        assert_eq!(opens.calls(), 1, "the old route isn't tried again");
        opens.stop(&w);
    }

    #[test]
    fn a_stop_doesnt_wait_for_a_ready_hand_over_to_be_taken() {
        let (opener, opens) = scripted(vec![Some(vec![])]);
        let (w, _cams, log) = sitting_with(short(), opener, &opens);
        let (new, new_opens) = scripted(vec![Some(flowing(2, 400))]);
        assert!(w.hand_over("https://127.0.0.1:41000/v1/video", new));
        wait_for(|| w.shared.handover_ready.lock().unwrap().is_some());
        w.request_stop();
        let started = Instant::now();
        w.shared.join_handover();
        assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
        // The reader's own thread lets go of the feed on its next read, a moment after the hand-over has
        wait_for(|| new_opens.gone() == 1);
        assert!(!log.lock().unwrap().iter().any(|e| matches!(e, WorkerEvent::Moved(_) | WorkerEvent::MoveFailed(_))));
        w.stop();
    }

    // What a stream hands media: the tap for H.264 only, and which stream each frame is from.

    #[derive(Default)]
    struct Seen {
        replaced: Mutex<Vec<String>>,
        tapped: Mutex<Vec<Codec>>,
        plain: Mutex<Vec<Codec>>,
        sources: Mutex<Vec<String>>,
        /// The number each frame had while the steps ran.
        numbers: Mutex<Vec<u64>>,
        /// How many steps the pipeline had at each frame.
        steps_at_first: Mutex<Vec<usize>>,
        /// Whether the phone could draw effects, at each frame.
        may_draw: Mutex<Vec<bool>>,
        /// The first byte of each frame's person mask.
        masks: Mutex<Vec<u8>>,
        /// Each tap this media handed out, and whether a decoder got the first, which is the one the worker keeps.
        tap: Mutex<Vec<Arc<dyn PacketTap>>>,
        tap_was_its_own: Mutex<Vec<bool>>,
        /// How many times the pipeline was told to forget what it kept (after a pause).
        forgotten: AtomicU32,
    }

    struct Tap;

    impl PacketTap for Tap {
        fn set(&self, _makers: Vec<(String, Arc<dyn telescope_core::host::PacketStepFactory>)>) -> bool {
            false
        }
        fn on(&self) -> bool {
            false
        }
    }

    struct Reader(Feed);

    impl FrameReader for Reader {
        fn read(&mut self) -> Result<telescope_core::media::ReadFrame, FeedEnd> {
            let p = self.0.read()?;
            Ok(telescope_core::media::ReadFrame { frame: grey(4, 2, p.data[0]), bytes: 1, count: 1 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            self.0.stopper()
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    struct Says(Arc<Seen>, usize);

    impl FramePipeline for Says {
        fn set_steps(&mut self, steps: Vec<StagedStep>) {
            self.1 = steps.len();
        }
        fn replace_steps(&mut self, owner: &str, _stage: telescope_core::frame::FrameStage, _steps: Vec<telescope_core::frame::FrameStep>) {
            self.0.replaced.lock().unwrap().push(owner.to_string());
        }
        fn process(&mut self, frame: Frame, ctx: &dyn FrameContext) -> Frame {
            self.0.steps_at_first.lock().unwrap().push(self.1);
            self.0.masks.lock().unwrap().extend(ctx.person_mask(&frame).map(|m| m[0]));
            self.0.sources.lock().unwrap().push(ctx.source_id().to_string());
            self.0.numbers.lock().unwrap().push(frame.number);
            frame
        }
        fn let_phone_draw(&mut self, on: bool) {
            self.0.may_draw.lock().unwrap().push(on);
        }
        fn forget_history(&mut self) {
            self.0.forgotten.fetch_add(1, Ordering::SeqCst);
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    struct Watching(Arc<Seen>);

    impl Media for Watching {
        fn decoder(&self, codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            self.0.plain.lock().unwrap().push(codec);
            Ok(Box::new(Jpeg))
        }
        fn decoder_with_tap(&self, codec: Codec, _options: &DecodeOptions, tap: Arc<dyn PacketTap>) -> Result<Box<dyn Decoder>, String> {
            self.0.tapped.lock().unwrap().push(codec);
            self.0.tap_was_its_own.lock().unwrap().push(Arc::ptr_eq(&tap, &self.0.tap.lock().unwrap()[0]));
            Ok(Box::new(Jpeg))
        }
        fn frame_reader(&self, feed: Box<dyn VideoFeed>, _decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
            let _ = feed; // the fake reads its own packets
            Ok(Box::new(Reader(Feed { packets: Arc::new(Mutex::new(VecDeque::from([Some(5)]))), stop: Arc::default(), endless: None })))
        }
        fn packet_tap(&self) -> Option<Arc<dyn PacketTap>> {
            let tap: Arc<dyn PacketTap> = Arc::new(Tap);
            self.0.tap.lock().unwrap().push(tap.clone());
            Some(tap)
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            Box::new(Rgb)
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(Box::new(Says(self.0.clone(), 0)))
        }
    }

    fn watched(url: &str, codec: Codec) -> Arc<Seen> {
        watched_as("phone-1", url, codec)
    }

    fn watched_as(source: &str, url: &str, codec: Codec) -> Arc<Seen> {
        let seen = Arc::new(Seen::default());
        let opener: Opener = Arc::new(move |_| {
            Ok((codec, Box::new(Feed { packets: Arc::new(Mutex::new(VecDeque::from([Some(5)]))), stop: Arc::default(), endless: None }) as Box<dyn VideoFeed>).into())
        });
        let setup = WorkerSetup { label: String::new(), url: url.into(), opener, width: None, height: None, fps: 30, canvas: (None, None), slot: 0, waiting_text: None,
                                  source_id: source.into(), hardware_decode: false, hardware_default: false, plugin_source: false, vision: None, steps: Vec::new(), gate: None, idle: None };
        let cams = Arc::new(Cams::default());
        let w = StreamWorker::start(setup, Arc::new(Watching(seen.clone())), Arc::new(FakeOutputs(cams.clone())),
                                    telescope_media_free_slot(Duration::ZERO), Arc::new(|_| {})).unwrap();
        wait_for(|| !cams.sent.lock().unwrap().is_empty());
        w.stop();
        seen
    }

    /// A person mask that says which frame it was worked out for, once per number as the service does; with a list, it
    /// wants people and notes what it's fed. Its second part makes the first mask request wait, and the third lists the streams dropped.
    #[derive(Default)]
    struct Masks(Option<Fed>, Mutex<Option<(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>)>>, Mutex<Vec<String>>);

    /// What a vision service was fed.
    type Fed = Arc<Mutex<Vec<(Frame, telescope_core::vision::Upright)>>>;

    impl telescope_core::vision::VisionService for Masks {
        fn attach(&self, _bus: telescope_core::BusSender) {}
        fn state(&self) -> String {
            "ready".into()
        }
        fn load(&self) {}
        fn person_mask(&self, _source_id: &str, frame: &Frame) -> Option<Arc<Vec<u8>>> {
            let hold = self.1.lock().unwrap().take();
            if let Some((entered, hold)) = hold {
                let _ = entered.send(());
                let _ = hold.recv_timeout(Duration::from_secs(10));
            }
            Some(Arc::new(vec![frame.number as u8]))
        }
        fn want_people(&self, _owner: &str, _on: bool) {}
        fn wants_people(&self) -> bool {
            self.0.is_some()
        }
        fn feed_raw(&self, _source_id: &str, frame: &Frame, upright: telescope_core::vision::Upright) {
            if let Some(fed) = &self.0 {
                fed.lock().unwrap().push((frame.clone(), upright));
            }
        }
        fn tracked_people(&self, _source_id: &str) -> (Vec<serde_json::Value>, u32) {
            (Vec::new(), 0)
        }
        fn view_turned(&self, _source_id: &str, _old: telescope_core::vision::Turn, _new: telescope_core::vision::Turn) {}
        fn drop_stream(&self, source_id: &str) {
            self.2.lock().unwrap().push(source_id.to_string());
        }
        fn set_power_saving(&self, _on: bool) {}
        fn diagnostics(&self) -> Vec<(String, String)> {
            Vec::new()
        }
        fn shutdown(&self) {}
        fn pack(&self) -> telescope_core::vision::VisionPack {
            unimplemented!()
        }
        fn download(&self, _switch_on: &str) {}
        fn cancel_download(&self) {}
        fn remove_pack(&self) -> Result<(), String> {
            Ok(())
        }
    }

    struct NoStep;

    impl telescope_core::frame::CpuStep for NoStep {
        fn process(&mut self, _frame: &mut Frame, _ctx: &dyn FrameContext) {}
    }

    fn with_steps(steps: Vec<StagedStep>, vision: Option<VisionFeed>, frames: usize) -> Arc<Seen> {
        with_gate(steps, vision, frames, None)
    }

    fn with_gate(steps: Vec<StagedStep>, vision: Option<VisionFeed>, frames: usize, gate: Option<Arc<crate::handover::ViewGate>>) -> Arc<Seen> {
        let seen = Arc::new(Seen::default());
        let w = running(&seen, steps, vision, gate);
        wait_for(|| seen.sources.lock().unwrap().len() >= frames);
        w.stop();
        seen
    }

    fn running(seen: &Arc<Seen>, steps: Vec<StagedStep>, vision: Option<VisionFeed>, gate: Option<Arc<crate::handover::ViewGate>>) -> StreamWorker {
        running_on(5, seen, steps, vision, gate)
    }

    /// The same on pictures of this luma.
    fn running_on(luma: u8, seen: &Arc<Seen>, steps: Vec<StagedStep>, vision: Option<VisionFeed>, gate: Option<Arc<crate::handover::ViewGate>>) -> StreamWorker {
        let opener: Opener = Arc::new(move |_| {
            Ok((Codec::Mjpeg, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(luma) }) as Box<dyn VideoFeed>).into())
        });
        let setup = WorkerSetup { label: String::new(), url: "https://phone/v1/video".into(), opener, width: None, height: None, fps: 30, canvas: (None, None), slot: 0,
                                  waiting_text: None, source_id: "phone-1".into(), hardware_decode: false, hardware_default: false, plugin_source: false, vision, steps, gate, idle: None };
        StreamWorker::start(setup, Arc::new(Watching(seen.clone())), Arc::new(FakeOutputs(Arc::new(Cams::default()))),
                            telescope_media_free_slot(Duration::ZERO), Arc::new(|_| {})).unwrap()
    }

    /// A worker on an endless feed whose steps pause once `gate` says nobody reads the camera (it waits no time to start).
    fn running_with_idle(seen: &Arc<Seen>, gate: Arc<crate::idle::IdleGate>, slot: u32) -> StreamWorker {
        gate.reliable(true);
        let opener: Opener = Arc::new(|_| {
            Ok((Codec::Mjpeg, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }) as Box<dyn VideoFeed>).into())
        });
        let setup = WorkerSetup { label: String::new(), url: "https://phone/v1/video".into(), opener, width: None, height: None, fps: 60, canvas: (None, None), slot,
                                  waiting_text: None, source_id: "phone-1".into(), hardware_decode: false, hardware_default: false, plugin_source: false,
                                  vision: None, steps: Vec::new(), gate: None, idle: Some(gate) };
        StreamWorker::start(setup, Arc::new(Watching(seen.clone())), Arc::new(FakeOutputs(Arc::new(Cams::default()))),
                            telescope_media_free_slot(Duration::ZERO), Arc::new(|_| {})).unwrap()
    }

    fn made(seen: &Arc<Seen>) -> usize {
        seen.numbers.lock().unwrap().len()
    }

    #[test]
    fn no_frame_goes_through_the_steps_while_nobody_reads_the_camera_and_they_carry_on_when_someone_does() {
        let (seen, gate) = (Arc::new(Seen::default()), Arc::new(crate::idle::IdleGate::after(0)));
        let w = running_with_idle(&seen, gate.clone(), 0);
        wait_for(|| made(&seen) >= 3);
        gate.watched(false);
        std::thread::sleep(Duration::from_millis(100));
        let held = made(&seen);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(made(&seen), held, "paused: the steps ran on nothing");
        assert_eq!(seen.forgotten.load(Ordering::SeqCst), 0);
        // The camera still has its last picture to send, and the stream went on arriving
        assert!(w.slot().latest().is_some());
        gate.watched(true);
        wait_for(|| made(&seen) > held);
        assert_eq!(seen.forgotten.load(Ordering::SeqCst), 1, "what the steps kept from before the pause is dropped, once");
        w.stop();
    }

    /// Watching's media with an endless H.264 reader that counts the reads made while nobody looks at the pictures.
    struct WatchingH264(Watching, Arc<AtomicU32>);

    impl Media for WatchingH264 {
        fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            self.0.decoder(codec, options)
        }
        fn decoder_with_tap(&self, codec: Codec, options: &DecodeOptions, tap: Arc<dyn PacketTap>) -> Result<Box<dyn Decoder>, String> {
            self.0.decoder_with_tap(codec, options, tap)
        }
        fn frame_reader(&self, _feed: Box<dyn VideoFeed>, _decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
            Ok(Box::new(CountsUnseen(Reader(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }), self.1.clone())))
        }
        fn packet_tap(&self) -> Option<Arc<dyn PacketTap>> {
            self.0.packet_tap()
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            self.0.scaler()
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            self.0.pipeline()
        }
    }

    struct CountsUnseen(Reader, Arc<AtomicU32>);

    impl FrameReader for CountsUnseen {
        fn read(&mut self) -> Result<telescope_core::media::ReadFrame, FeedEnd> {
            self.0.read()
        }
        fn read_unseen(&mut self) -> Result<telescope_core::media::Arrived, FeedEnd> {
            self.1.fetch_add(1, Ordering::SeqCst);
            self.0.0.read().map(|_| telescope_core::media::Arrived { bytes: 1, count: 1 })
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            self.0.stopper()
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    #[test]
    fn paused_h264_is_decoded_but_hands_no_picture_over_and_carries_on_when_someone_reads() {
        let (seen, gate, unseen) = (Arc::new(Seen::default()), Arc::new(crate::idle::IdleGate::after(0)), Arc::new(AtomicU32::new(0)));
        gate.reliable(true);
        let opener: Opener = Arc::new(|_| {
            Ok((Codec::H264, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }) as Box<dyn VideoFeed>).into())
        });
        let setup = WorkerSetup { label: String::new(), url: "https://phone/v1/video.h264".into(), opener, width: None, height: None, fps: 60, canvas: (None, None), slot: 0,
                                  waiting_text: None, source_id: "phone-1".into(), hardware_decode: false, hardware_default: false, plugin_source: false,
                                  vision: None, steps: Vec::new(), gate: None, idle: Some(gate.clone()) };
        let w = StreamWorker::start(setup, Arc::new(WatchingH264(Watching(seen.clone()), unseen.clone())), Arc::new(FakeOutputs(Arc::new(Cams::default()))),
                                    telescope_media_free_slot(Duration::ZERO), Arc::new(|_| {})).unwrap();
        wait_for(|| made(&seen) >= 3);
        assert_eq!(unseen.load(Ordering::SeqCst), 0, "pictures someone looks at are handed over");
        gate.watched(false);
        // The stream is still read, so the picture after the pause needs no keyframe, but nothing is handed over to be dropped
        wait_for(|| unseen.load(Ordering::SeqCst) >= 5);
        let held = made(&seen);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(made(&seen), held, "paused: the steps ran on nothing");
        gate.watched(true);
        wait_for(|| made(&seen) > held);
        let after = unseen.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        assert!(unseen.load(Ordering::SeqCst) <= after + 1, "reading as unseen stops once someone reads the camera");
        w.stop();
    }

    #[test]
    fn the_card_is_asked_about_h265_only_after_a_start_has_opened() {
        for (h265_look, asks) in [(Duration::from_secs(3600), false), (Duration::ZERO, true)] {
            let (seen, log) = (Arc::new(Seen::default()), Log::default());
            let opener: Opener = Arc::new(|_| {
                Ok((Codec::H264, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }) as Box<dyn VideoFeed>).into())
            });
            let setup = WorkerSetup { label: String::new(), url: "https://phone/v1/video.h264".into(), opener, width: None, height: None, fps: 60, canvas: (None, None), slot: 0,
                                      waiting_text: None, source_id: "phone-1".into(), hardware_decode: false, hardware_default: false, plugin_source: false,
                                      vision: None, steps: Vec::new(), gate: None, idle: None };
            let waits = Waits { h265_look, ..Waits::default() };
            let w = start_with(waits, setup, Arc::new(WatchingH264(Watching(seen.clone()), Arc::default())), &Arc::default(), &log);
            let asked = || log.lock().unwrap().iter().any(|e| matches!(e, WorkerEvent::TakesH265(_)));
            wait_for(|| made(&seen) >= 20 && asked() >= asks);
            assert_eq!(asked(), asks);
            w.stop();
        }
    }

    /// Decodes on a card and counts how often that is asked about H.265.
    struct OnCard(AtomicU32);

    impl Media for OnCard {
        fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            Ok(Box::new(CardDecoder))
        }
        fn frame_reader(&self, _feed: Box<dyn VideoFeed>, _decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
            Ok(Box::new(Reader(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) })))
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            FakeMedia.pipeline()
        }
        fn h265_on_card(&self) -> H265Card {
            self.0.fetch_add(1, Ordering::SeqCst);
            H265Card::Yes
        }
    }

    struct CardDecoder;

    impl Decoder for CardDecoder {
        fn decode(&mut self, packet: &Packet) -> telescope_core::media::Decoded {
            Jpeg.decode(packet)
        }
        fn hardware(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_stop_or_a_newer_decoder_ends_the_wait_to_ask_the_card_about_h265() {
        let opener: Opener = Arc::new(|_| {
            Ok((Codec::H264, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }) as Box<dyn VideoFeed>).into())
        });
        let media = Arc::new(OnCard(AtomicU32::new(0)));
        let waits = Waits { h265_look: Duration::from_secs(3600), ..Waits::default() };
        let w = start_with(waits, setup(opener), media.clone(), &Arc::default(), &Log::default());
        // Held here, by the worker and by each thread that waits to ask
        wait_for(|| Arc::strong_count(&media) == 3);
        w.shared.offer_h265(&mut CardDecoder);
        wait_for(|| Arc::strong_count(&media) == 3);
        w.stop();
        wait_for(|| Arc::strong_count(&media) <= 2);
        w.shared.offer_h265(&mut CardDecoder);
        assert!(Arc::strong_count(&media) <= 2, "a stopped worker asks no more");
        assert_eq!(media.0.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_pause_never_ends_with_a_frame_that_was_made_before_it() {
        let (seen, gate) = (Arc::new(Seen::default()), Arc::new(crate::idle::IdleGate::after(0)));
        let w = running_with_idle(&seen, gate.clone(), 0);
        wait_for(|| made(&seen) >= 3);
        gate.watched(false);
        std::thread::sleep(Duration::from_millis(100));
        let before = seen.numbers.lock().unwrap().last().copied().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        gate.watched(true);
        wait_for(|| seen.numbers.lock().unwrap().last().copied().unwrap() > before);
        // Frames were arriving all through the pause, so the first made after it is a new one, not one kept from before
        let after = seen.numbers.lock().unwrap().iter().copied().find(|n| *n > before).unwrap();
        assert!(after > before + 5, "frame {after} came after {before}: the pause skipped what arrived meanwhile");
        w.stop();
    }

    #[test]
    fn something_that_wants_frames_keeps_the_steps_running() {
        let (seen, gate) = (Arc::new(Seen::default()), Arc::new(crate::idle::IdleGate::after(0)));
        gate.watched(false);
        gate.wanted(true);
        let w = running_with_idle(&seen, gate.clone(), 0);
        wait_for(|| made(&seen) >= 5);
        gate.wanted(false);
        std::thread::sleep(Duration::from_millis(100));
        let held = made(&seen);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(made(&seen), held);
        w.stop();
    }

    #[test]
    fn a_camera_nobody_can_say_is_read_is_never_paused() {
        let (seen, gate) = (Arc::new(Seen::default()), Arc::new(crate::idle::IdleGate::after(0)));
        let w = running_with_idle(&seen, gate, 0);
        wait_for(|| made(&seen) >= 3);
        let held = made(&seen);
        wait_for(|| made(&seen) >= held + 5);
        w.stop();
    }

    #[test]
    fn only_the_main_camera_is_paused() {
        let (seen, gate) = (Arc::new(Seen::default()), Arc::new(crate::idle::IdleGate::after(0)));
        gate.watched(false);
        let w = running_with_idle(&seen, gate, 1);
        wait_for(|| made(&seen) >= 5);
        w.stop();
    }

    #[test]
    fn a_stream_is_not_paused_in_its_first_moments() {
        let (seen, gate) = (Arc::new(Seen::default()), Arc::new(crate::idle::IdleGate::after(60_000_000_000)));
        gate.watched_at(false, 1);
        let w = running_with_idle(&seen, gate, 0);
        wait_for(|| made(&seen) >= 5);
        w.stop();
    }

    #[test]
    fn a_stream_that_starts_while_paused_still_gets_its_first_frame_out() {
        let (seen, gate) = (Arc::new(Seen::default()), Arc::new(crate::idle::IdleGate::after(0)));
        gate.watched(false);
        let w = running_with_idle(&seen, gate, 0);
        wait_for(|| w.slot().latest().is_some());
        wait_for(|| made(&seen) >= 1);
        w.stop();
    }

    /// Hides like HidesWhenAsked, and counts the frames it made and how often it was told to forget.
    struct HidesAndCounts(Arc<AtomicBool>, Arc<AtomicU32>, Arc<AtomicU32>);

    impl FramePipeline for HidesAndCounts {
        fn set_steps(&mut self, steps: Vec<StagedStep>) {
            if !steps.is_empty() {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            self.1.fetch_add(1, Ordering::SeqCst);
            if self.0.load(Ordering::SeqCst) { grey(frame.width, frame.height, 7) } else { frame }
        }
        fn hide_again(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Option<Frame> {
            Some(grey(frame.width, frame.height, 7))
        }
        fn forget_history(&mut self) {
            self.2.fetch_add(1, Ordering::SeqCst);
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// Clear grey 200 frames every 10 ms, steps that hide (or not yet) and a gate that pauses at once: (worker, cams, made, forgotten).
    fn idle_hiding(opener: Opener, steps: Vec<StagedStep>, gate: Arc<crate::idle::IdleGate>) -> (StreamWorker, Arc<Cams>, Arc<AtomicU32>, Arc<AtomicU32>) {
        gate.reliable(true);
        let (asked, made, forgotten) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let media = WithPipeline(Box::new({
            let (asked, made, forgotten) = (asked.clone(), made.clone(), forgotten.clone());
            move || Box::new(HidesAndCounts(asked.clone(), made.clone(), forgotten.clone()))
        }));
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start_with(Waits { dropped: short().dropped, ..Waits::default() }, WorkerSetup { steps, idle: Some(gate), ..setup(opener) }, Arc::new(media), &cams, &log);
        (w, cams, made, forgotten)
    }

    /// Between two pictures for a camera nobody reads, in the tests about that.
    const SELDOM: Duration = Duration::from_millis(200);

    /// A worker on an endless feed with a camera whose readers can be told, and a way to say one came or left.
    fn with_readers(unsure: bool) -> (StreamWorker, Arc<Cams>, Told) {
        let waits = Waits { unread: SELDOM, unread_after: SELDOM * 2, ..Waits::default() };
        let cams = Arc::new(Cams::default());
        cams.watchable.store(true, Ordering::SeqCst);
        cams.unsure.store(unsure, Ordering::SeqCst);
        let w = start_with(waits, setup(endless_clear()), Arc::new(FakeMedia), &cams, &Arc::default());
        wait_for(|| cams.sent.lock().unwrap().len() > 3);
        let told = cams.reads.lock().unwrap().clone().expect("the camera's readers are watched");
        (w, cams, told)
    }

    /// Whether the camera is sent only a picture now and then during `time`, however long a busy computer makes of it.
    fn few_in(cams: &Cams, time: Duration) -> bool {
        let sent = || cams.sent.lock().unwrap().len();
        let (began, before) = (Instant::now(), sent());
        std::thread::sleep(time);
        let few = sent() - before;
        println!("{few} pictures in {:?}", began.elapsed());
        (1..=began.elapsed().div_duration_f32(SELDOM) as usize + 1).contains(&few)
    }

    /// Whether the camera is sent pictures as they come, which is several in the time between two that it gets now and then.
    fn all_of_them(cams: &Cams) -> bool {
        let (began, before) = (Instant::now(), cams.sent.lock().unwrap().len());
        wait_for(|| cams.sent.lock().unwrap().len() > before + 5);
        println!("6 pictures in {:?}", began.elapsed());
        began.elapsed() < SELDOM * 3
    }

    #[test]
    fn a_camera_nobody_reads_gets_a_picture_now_and_then_and_every_one_once_somebody_does() {
        let (w, cams, told) = with_readers(false);
        told(false);
        std::thread::sleep(SELDOM / 5);
        assert!(few_in(&cams, SELDOM * 3 / 2), "no reader yet");
        told(true);
        std::thread::sleep(SELDOM / 5);
        told(false);
        assert!(all_of_them(&cams), "an app that comes right back misses nothing");
        std::thread::sleep(SELDOM * 2);
        assert!(few_in(&cams, SELDOM * 5 / 2), "nobody reads");
        told(true);
        assert!(all_of_them(&cams), "a reader gets them all at once");
        w.stop();
        assert!(cams.reads.lock().unwrap().is_none(), "the watch ends with the camera");
    }

    #[test]
    fn a_camera_whose_readers_cant_be_told_for_sure_gets_every_picture() {
        let (w, cams, told) = with_readers(true);
        told(false);
        std::thread::sleep(SELDOM * 5 / 2);
        assert!(all_of_them(&cams));
        w.stop();
    }

    #[test]
    fn hiding_goes_out_at_once_to_a_camera_nobody_reads() {
        let cams = Arc::new(Cams::default());
        cams.watchable.store(true, Ordering::SeqCst);
        let w = start_with(Waits { unread_after: Duration::from_millis(300), ..Waits::default() }, setup(endless_clear()), Arc::new(WithPipeline(Box::new(|| Box::new(HidesWhenAsked(Arc::default()))))), &cams, &Arc::default());
        wait_for(|| cams.sent.lock().unwrap().len() > 3);
        cams.reads.lock().unwrap().clone().unwrap()(false);
        std::thread::sleep(Duration::from_millis(600));
        // Right after a picture, so the next one isn't due for UNREAD_EVERY
        let sent = cams.sent_at.lock().unwrap().len();
        wait_for(|| cams.sent_at.lock().unwrap().len() > sent);
        w.set_steps(privacy_step());
        let hidden = || cams.sent_at.lock().unwrap().iter().position(|(y, _)| *y == 7);
        wait_for(|| hidden().is_some());
        let at = hidden().unwrap();
        let sent = cams.sent_at.lock().unwrap();
        let gap = sent[at].1 - sent[at - 1].1;
        assert!(gap < UNREAD_EVERY, "the hidden picture only came when the next one was due, after {gap:?}");
        drop(sent);
        w.stop();
    }

    fn endless_clear() -> Opener {
        Arc::new(|_| Ok((Codec::Mjpeg, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(200) }) as Box<dyn VideoFeed>).into()))
    }

    #[test]
    fn a_camera_opened_while_paused_with_hiding_on_never_gets_a_clear_frame() {
        let gate = Arc::new(crate::idle::IdleGate::after(0));
        let (w, cams, made, _) = idle_hiding(endless_clear(), privacy_step(), gate.clone());
        wait_for(|| made.load(Ordering::SeqCst) >= 3);
        gate.watched(false);
        std::thread::sleep(Duration::from_millis(100));
        let held = made.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(made.load(Ordering::SeqCst), held, "paused");
        let from = cams.sent.lock().unwrap().len();
        assert!(from > 0, "the camera kept sending the cached picture");
        gate.watched(true);
        wait_for(|| made.load(Ordering::SeqCst) > held);
        std::thread::sleep(Duration::from_millis(100));
        wait_for(|| cams.sent.lock().unwrap().len() > from);
        let sent = cams.sent.lock().unwrap().clone();
        assert!(sent.iter().all(|v| *v == 7), "a clear frame went out: {sent:?}");
        w.stop();
    }

    #[test]
    fn hiding_handed_over_while_paused_covers_the_cached_frame_before_and_after_the_camera_opens() {
        let gate = Arc::new(crate::idle::IdleGate::after(0));
        let (w, cams, made, _) = idle_hiding(endless_clear(), Vec::new(), gate.clone());
        wait_for(|| cams.sent.lock().unwrap().contains(&200));
        gate.watched(false);
        std::thread::sleep(Duration::from_millis(100));
        let held = made.load(Ordering::SeqCst);
        *w.shared.next_steps.lock().unwrap() = Some((privacy_step(), 0, 0));
        w.shared.hide_cached();
        wait_for(|| cams.sent.lock().unwrap().last() == Some(&7));
        let from = cams.sent.lock().unwrap().len();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(made.load(Ordering::SeqCst), held, "still paused");
        gate.watched(true);
        wait_for(|| made.load(Ordering::SeqCst) > held);
        std::thread::sleep(Duration::from_millis(100));
        wait_for(|| cams.sent.lock().unwrap().len() > from);
        let sent = cams.sent.lock().unwrap().clone();
        assert!(sent[from.saturating_sub(1)..].iter().all(|v| *v == 7), "a clear frame went out after the hand-over: {sent:?}");
        w.stop();
    }

    type Queue = Arc<Mutex<VecDeque<Option<u8>>>>;

    /// Two routes whose packets the test hands out itself (None ends the route): (opener, first route's, second route's, how often it was opened).
    fn handfed_routes() -> (Opener, Queue, Queue, Arc<AtomicU32>) {
        let (first, second, opened) = (Queue::default(), Queue::default(), Arc::new(AtomicU32::new(0)));
        let opener: Opener = Arc::new({
            let (first, second, opened) = (first.clone(), second.clone(), opened.clone());
            move |_| {
                let packets = match opened.fetch_add(1, Ordering::SeqCst) {
                    0 => first.clone(),
                    1 => second.clone(),
                    _ => return Err("refused".into()),
                };
                Ok((Codec::Mjpeg, Box::new(Feed { packets, stop: Arc::default(), endless: None }) as Box<dyn VideoFeed>).into())
            }
        });
        (opener, first, second, opened)
    }

    fn hand_out(route: &Queue, packet: Option<u8>) {
        route.lock().unwrap().push_back(packet);
    }

    /// A stream with hiding on whose first route drops while nobody reads the camera, so the second one opens and brings frames meanwhile (two, the first
    /// of which reconnect() takes): everything is paused and waiting for the second route's next frame. (worker, camera, frames made, forgotten, second route, gate, made so far)
    fn reconnected_while_paused() -> (StreamWorker, Arc<Cams>, Arc<AtomicU32>, Arc<AtomicU32>, Queue, Arc<crate::idle::IdleGate>, u32) {
        let gate = Arc::new(crate::idle::IdleGate::after(0));
        let (opener, first, second, opened) = handfed_routes();
        hand_out(&first, Some(200));
        let (w, cams, made, forgotten) = idle_hiding(opener, privacy_step(), gate.clone());
        wait_for(|| made.load(Ordering::SeqCst) >= 1);
        hand_out(&first, Some(200));
        wait_for(|| made.load(Ordering::SeqCst) >= 2);
        gate.watched(false);
        // Frames go on arriving all through the pause
        hand_out(&first, Some(200));
        hand_out(&first, Some(200));
        std::thread::sleep(Duration::from_millis(100));
        let held = made.load(Ordering::SeqCst);
        hand_out(&second, Some(200));
        hand_out(&second, Some(200));
        hand_out(&first, None);
        wait_for(|| opened.load(Ordering::SeqCst) == 2 && second.lock().unwrap().is_empty());
        std::thread::sleep(Duration::from_millis(100));
        (w, cams, made, forgotten, second, gate, held)
    }

    #[test]
    fn a_frame_that_comes_with_a_reconnect_during_a_pause_does_not_go_through_the_steps() {
        let (w, cams, made, forgotten, _second, _gate, held) = reconnected_while_paused();
        assert_eq!(made.load(Ordering::SeqCst), held, "the reconnect's first frame ran the steps while they were paused");
        assert_eq!(forgotten.load(Ordering::SeqCst), 0);
        assert!(cams.sent.lock().unwrap().iter().all(|v| *v == 7), "the cached picture stays out, hidden");
        w.stop();
    }

    #[test]
    fn the_first_frame_made_after_a_reconnect_during_a_pause_has_the_history_forgotten_already() {
        let (w, _cams, made, forgotten, second, gate, held) = reconnected_while_paused();
        gate.watched(true);
        // One frame at a time: the first one the steps see must already find the history gone
        hand_out(&second, Some(200));
        wait_for(|| made.load(Ordering::SeqCst) > held);
        assert_eq!(forgotten.load(Ordering::SeqCst), 1, "the steps made a frame from before the gap's history");
        hand_out(&second, Some(200));
        wait_for(|| made.load(Ordering::SeqCst) > held + 1);
        assert_eq!(forgotten.load(Ordering::SeqCst), 1, "what the steps kept from before the gap is dropped, once");
        w.stop();
    }

    #[test]
    fn a_hidden_window_with_privacy_blur_on_auto_never_pauses_the_steps() {
        use telescope_core::host::HostFrames;
        let gate = Arc::new(crate::idle::IdleGate::after(0));
        let path = telescope_core::testing::scratch_dir("auto-blur-idle").join("telescope_config.json");
        let mut state = crate::shell::State::new(telescope_core::config::ConfigFile::at(path));
        state.idle = gate.clone();
        state.shown = Some(false);
        // The switch is turned through the host, as the plugin does (privacy_blur's update): what it asks for is what decides the gate
        let mut toggle = |on: bool| crate::host::Ctx { state: &mut state, me: "privacy_blur".into() }.want_frames("privacy_blur", on);
        toggle(true);
        gate.watched(false);
        let (w, cams, made, forgotten) = idle_hiding(endless_clear(), privacy_step(), gate.clone());
        wait_for(|| made.load(Ordering::SeqCst) >= 3);
        let held = made.load(Ordering::SeqCst);
        wait_for(|| made.load(Ordering::SeqCst) >= held + 10);
        assert_eq!(forgotten.load(Ordering::SeqCst), 0);
        assert!(cams.sent.lock().unwrap().iter().all(|v| *v == 7));
        // Off again, and with nothing else asking the steps pause
        toggle(false);
        std::thread::sleep(Duration::from_millis(100));
        let held = made.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(made.load(Ordering::SeqCst), held, "paused");
        toggle(true);
        wait_for(|| made.load(Ordering::SeqCst) > held);
        assert_eq!(forgotten.load(Ordering::SeqCst), 1);
        w.stop();
    }

    #[test]
    fn a_size_change_is_reported_once() {
        let opener: Opener = Arc::new(|_| {
            Ok((Codec::Mjpeg, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }) as Box<dyn VideoFeed>).into())
        });
        let vision = VisionFeed { service: Arc::<Masks>::default(), upright: Arc::default(), frame_sizes: Arc::default(), motion: None, owners: Arc::default(), owner: 1 };
        let setup = WorkerSetup { label: String::new(), url: "https://phone/v1/video".into(), opener, width: None, height: None, fps: 30, canvas: (None, None), slot: 0,
                                  waiting_text: None, source_id: "phone-1".into(), hardware_decode: false, hardware_default: false, plugin_source: false, vision: Some(vision), steps: Vec::new(), gate: None, idle: None };
        let (seen, log) = (Arc::new(Seen::default()), Arc::new(Mutex::new(Vec::new())));
        let sink = log.clone();
        let events: Events = Arc::new(move |e| {
            if matches!(e, WorkerEvent::FrameSizeChanged(..)) {
                sink.lock().unwrap().push(e)
            }
        });
        let w = StreamWorker::start(setup, Arc::new(Watching(seen.clone())), Arc::new(FakeOutputs(Arc::new(Cams::default()))),
                                    telescope_media_free_slot(Duration::ZERO), events).unwrap();
        wait_for(|| seen.sources.lock().unwrap().len() >= 5);
        w.stop();
        assert_eq!(log.lock().unwrap().len(), 1, "one event for many frames of one size: {:?}", log.lock().unwrap());
    }

    #[test]
    fn a_new_colour_step_takes_the_place_of_the_old_on_the_next_frame() {
        let seen = Arc::new(Seen::default());
        let w = running(&seen, Vec::new(), None, None);
        w.set_colour(Vec::new());
        wait_for(|| seen.replaced.lock().unwrap().iter().any(|o| o == "colour"));
        w.stop();
    }

    #[test]
    fn the_view_changes_crop_from_the_worker_while_a_phone_share_is_on_its_way() {
        use telescope_core::host::View;
        use telescope_core::view::PhoneZoom;
        let gate = Arc::new(crate::handover::ViewGate::default());
        gate.follow(Some("phone-1"));
        let (old, new) = (PhoneZoom { ratio: 1.0, crop: 2.0, x: 0.5, y: 0.5 }, PhoneZoom { ratio: 1.0, crop: 2.0, x: 0.6, y: 0.5 });
        gate.begin(old, new, (View { zoom: 2.0, ..View::default() }, View { zoom: 3.0, ..View::default() }), &View::default(), crate::shell::now_s());
        let seen = with_gate(Vec::new(), None, 1, Some(gate));
        assert_eq!(seen.replaced.lock().unwrap().first().map(String::as_str), Some("view"));
    }

    #[test]
    fn the_steps_are_in_before_the_first_frame_goes_out() {
        let steps = vec![StagedStep { owner: "blur".into(), stage: telescope_core::frame::FrameStage::Effects,
                                      step: telescope_core::frame::FrameStep::Cpu(Box::new(NoStep)) }];
        let seen = with_steps(steps, None, 1);
        assert_eq!(seen.steps_at_first.lock().unwrap()[0], 1, "a first frame on an empty pipeline would miss the blur");
    }

    #[test]
    fn each_frame_of_a_stream_gets_a_person_mask_of_its_own() {
        let vision = VisionFeed { service: Arc::<Masks>::default(), upright: Arc::default(), frame_sizes: Arc::default(), motion: None, owners: Arc::default(), owner: 1 };
        let seen = with_steps(Vec::new(), Some(vision), 2);
        let masks = seen.masks.lock().unwrap();
        assert!(masks.len() >= 2 && masks[0] != masks[1], "the mask of the first frame stuck: {masks:?}");
    }

    #[test]
    fn a_stream_forgets_its_vision_state_only_after_its_last_frame() {
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (hold, held) = std::sync::mpsc::channel();
        let masks = Arc::new(Masks(None, Mutex::new(Some((entered_tx, held))), Mutex::default()));
        let vision = VisionFeed { service: masks.clone(), upright: Arc::default(), frame_sizes: Arc::default(), motion: None, owners: Arc::default(), owner: 1 };
        let seen = Arc::new(Seen::default());
        let w = running(&seen, Vec::new(), Some(vision), None);
        entered.recv_timeout(Duration::from_secs(10)).expect("a frame asks for its mask");
        let stopping = std::thread::spawn(move || w.stop());
        std::thread::sleep(Duration::from_millis(150));
        assert!(masks.2.lock().unwrap().is_empty(), "dropped while a frame's mask request was still running, which would make it again");
        hold.send(()).unwrap();
        stopping.join().unwrap();
        assert_eq!(*masks.2.lock().unwrap(), ["phone-1"]);
    }

    #[test]
    fn a_worker_that_ends_late_leaves_its_replacements_vision_state_alone() {
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (hold, held) = std::sync::mpsc::channel();
        let masks = Arc::new(Masks(None, Mutex::new(Some((entered_tx, held))), Mutex::default()));
        let owners = Arc::new(StateOwners::default());
        let vision = VisionFeed { service: masks.clone(), upright: Arc::default(), frame_sizes: Arc::default(), motion: None, owners: owners.clone(), owner: 1 };
        owners.claim("phone-1", 1);
        let w = running(&Arc::new(Seen::default()), Vec::new(), Some(vision), None);
        entered.recv_timeout(Duration::from_secs(10)).expect("a frame asks for its mask");
        let stopping = std::thread::spawn(move || w.stop());
        // The same source starts again while the old worker is still finishing
        owners.claim("phone-1", 2);
        hold.send(()).unwrap();
        stopping.join().unwrap();
        assert!(masks.2.lock().unwrap().is_empty(), "the old worker dropped the new one's state: {:?}", masks.2.lock().unwrap());
        let mut forgot = false;
        owners.release("phone-1", 2, || forgot = true);
        assert!(forgot, "the new worker forgets its own state when it ends");
    }

    #[test]
    fn people_are_found_in_the_picture_as_shown_through_the_phone_share() {
        use telescope_core::host::ViewChange;
        let path = telescope_core::testing::scratch_dir("people-share").join("telescope_config.json");
        let mut s = crate::shell::State::new(telescope_core::config::ConfigFile::at(path));
        let fed = Fed::default();
        s.vision = Some(Arc::new(Masks(Some(fed.clone()), Mutex::new(None), Mutex::default())));
        s.streams.source_id = Some("phone-1".into());
        let zooms = serde_json::json!({"cameras": [{"id": "0", "current": true, "zoomRatioMax": 10.0, "cropZoomMax": 4.0, "freeformCrop": true}]});
        let said = s.vc.stream_start(&s.view, "phone-1", 1, 0.0);
        s.apply_said(said);
        let said = s.vc.phone_state(&s.view, &zooms, 0.0);
        s.apply_said(said);
        let said = s.vc.take("Auto framing").1;
        s.apply_said(said);
        let st = &mut s;
        let said = st.vc.steer(&mut st.view, "Auto framing", 2.0, 0.0, 0.0, 0.0); // the phone sends the middle 1/1.4286
        st.apply_said(said);
        let said = st.vc.set_view(&mut st.view, &ViewChange { rotation: Some(Some(90)), ..Default::default() }, 0.0);
        st.apply_said(said);
        with_steps(Vec::new(), s.vision_feed(), 1);
        let looked = std::mem::take(&mut *fed.lock().unwrap());
        let (frame, upright) = &looked[0];
        assert_eq!(upright.turn.rotation, Some(90), "the model gets the picture as shown (view_pixels checks the turned size)");
        assert_eq!(s.view_aspect(), frame.height as f32 / frame.width as f32);
        let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
        let (x, y) = upright.to_shown(0.5, 0.5);
        assert!(near(x, 0.5) && near(y, 0.5));
        let (x, y) = upright.to_shown(1.0, 0.0); // the top right of the upright frame, inside the share
        assert!(near(x, 0.85) && near(y, 0.15), "{x} {y}");
        // Behind the panels it's still turned that way, whatever they show
        s.upright.lock().unwrap().leave("phone-1");
        s.upright.lock().unwrap().show(telescope_core::vision::Upright::default());
        with_steps(Vec::new(), s.vision_feed(), 1);
        assert_eq!(fed.lock().unwrap()[0].1, *upright);
    }

    #[test]
    fn what_looks_for_people_or_motion_gets_the_picture_as_it_came() {
        PHONE_HELPS.store(true, Ordering::Relaxed);
        let feed = |people: bool, motion: bool| {
            let (fed, watch) = (Fed::default(), Arc::new(telescope_core::motion::Motion::new(Box::new(|_, _, _| {}))));
            if motion {
                watch.watch("phototrap", &[[0.0, 0.0, 1.0, 1.0]], 50);
            }
            let service = Arc::new(Masks(people.then(|| fed.clone()), Mutex::new(None), Mutex::default()));
            (VisionFeed { service, upright: Arc::default(), frame_sizes: Arc::default(), motion: Some(watch.clone()), owners: Arc::default(), owner: 1 }, fed, watch)
        };
        for (people, motion) in [(false, false), (true, false), (false, true)] {
            for luma in [5, DRAWN_ON] {
                let (vision, fed, watch) = feed(people, motion);
                let seen = Arc::new(Seen::default());
                let w = running_on(luma, &seen, Vec::new(), Some(vision), None);
                wait_for(|| seen.sources.lock().unwrap().len() >= 5);
                let looked = motion && !watch.due("phone-1", f64::NEG_INFINITY);
                w.stop();
                assert!(seen.may_draw.lock().unwrap().iter().all(|on| *on != (people || motion)), "people {people}, motion {motion}");
                let clean = luma != DRAWN_ON;
                assert_eq!(!fed.lock().unwrap().is_empty(), people && clean, "a picture drawn on isn't looked at for people");
                assert_eq!(looked, motion && clean, "nor for motion");
            }
        }
    }

    // Which kind of feed a URL gets is link's (feeds::a_feed_goes_by_what_the_url_asks_for); here the worker gets what link hands it
    #[test]
    fn the_stream_worker_gives_its_tap_to_light_readers_only() {
        for url in ["https://phone/v1/video.h264", "https://phone/v1/video.udp"] {
            let light = watched(url, Codec::H264);
            assert_eq!(*light.tapped.lock().unwrap(), [Codec::H264]);
            assert_eq!(*light.tap_was_its_own.lock().unwrap(), [true]);
            assert!(light.plain.lock().unwrap().is_empty());
        }
        let heavy = watched("https://phone/v1/video", Codec::Mjpeg);
        assert!(heavy.tapped.lock().unwrap().is_empty());
        assert!(heavy.plain.lock().unwrap().iter().all(|c| *c == Codec::Mjpeg));
    }

    #[test]
    fn both_readers_hand_their_tap_to_the_decoder() {
        // TCP and UDP H.264 both come from link as H.264 feeds
        for url in ["https://phone/v1/video.h264", "https://phone/v1/video.udp"] {
            let seen = watched(url, Codec::H264);
            assert_eq!(*seen.tapped.lock().unwrap(), [Codec::H264]);
            assert_eq!(*seen.tap_was_its_own.lock().unwrap(), [true]);
        }
    }

    #[test]
    fn a_frame_step_can_tell_which_stream_its_frame_is_from() {
        for source in ["a", "b"] {
            let seen = watched_as(source, "https://phone/v1/video.h264", Codec::H264);
            let sources = seen.sources.lock().unwrap();
            assert!(!sources.is_empty() && sources.iter().all(|s| s == source), "{sources:?}");
        }
        // and which frame it is: what a person mask is worked out once by
        let seen = watched("https://phone/v1/video.h264", Codec::H264);
        let w = running(&seen, Vec::new(), None, None);
        assert!(w.shared.publish(1_000, Frame::new(6, 4, PixelFormat::Rgba, vec![0; 6 * 4 * 4])));
        assert_eq!(seen.numbers.lock().unwrap().last(), Some(&1_000));
        assert_eq!(seen.sources.lock().unwrap().last().map(String::as_str), Some("phone-1"));
        w.stop();
    }

    // A stream that goes wrong in known ways: the stats count each one and time the slow step.

    /// A decoder that gives nothing for picture 0 and panics on picture 1.
    struct FaultyDecoder;

    impl Decoder for FaultyDecoder {
        fn decode(&mut self, packet: &Packet) -> Decoded {
            match packet.data[0] {
                0 => Decoded { newest: None, count: 0 },
                1 => panic!("bad picture"),
                y => Decoded { newest: Some(grey(4, 2, y)), count: 1 },
            }
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    /// Steps that take 15 ms on picture 7 and break on picture 9, timed as the real pipeline times itself.
    struct SlowSteps;

    impl FramePipeline for SlowSteps {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            let began = telescope_core::time::monotonic_ns();
            match frame.data[0] {
                7 => std::thread::sleep(Duration::from_millis(15)),
                9 => panic!("bad step"),
                _ => {}
            }
            telescope_core::time::span("pipeline", began);
            frame
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    struct TroubledMedia;

    impl Media for TroubledMedia {
        fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            Ok(Box::new(FaultyDecoder))
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(Box::new(SlowSteps))
        }
    }

    /// Steps too slow for the pictures that come in, as on a computer with no graphics card.
    struct OverloadedSteps;

    impl FramePipeline for OverloadedSteps {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            std::thread::sleep(Duration::from_millis(40));
            frame
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    struct OverloadedMedia;

    impl Media for OverloadedMedia {
        fn decoder(&self, codec: Codec, options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            FakeMedia.decoder(codec, options)
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(Box::new(OverloadedSteps))
        }
    }

    #[test]
    fn a_setting_changed_while_the_steps_cant_keep_up_waits_for_a_frame_not_the_stream() {
        let steps: Vec<Step> = (0..400u32).flat_map(|i| [Step::Frame(10 + (i % 200) as u8), Step::Pause(Duration::from_millis(5))]).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(WorkerSetup { label: String::new(), source_id: "overloaded-test".into(), url: "https://127.0.0.1:40007/v1/video".into(), ..setup(opener) }, Arc::new(OverloadedMedia), Arc::new(FakeOutputs(Arc::default())), telescope_media_free_slot(Duration::ZERO), events).unwrap();
        wait_for(|| w.shared.stats.totals().received >= 20);
        let waits: Vec<u128> = (0..12).map(|_| {
            let asked = Instant::now();
            w.set_steps(Vec::new());
            let waited = asked.elapsed().as_millis();
            std::thread::sleep(Duration::from_millis(3));
            waited
        }).collect();
        w.stop();
        // A frame takes 40 ms and the pictures come in for 2 s
        assert!(waits.iter().all(|w| *w < 1000), "the window stood still for {waits:?} ms");
    }

    #[test]
    fn a_steady_stream_counts_no_pacing_drops_when_every_frame_goes_out() {
        // 60 packets, each once the camera got the one before it, so every frame is sent and none is skipped
        let cams = Arc::new(Cams::default());
        let steps: Vec<Step> = (0..60u8).flat_map(|y| taken(&cams, 10 + y)).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        // Every other frame is visible to the camera loop a moment before it is counted as published, as it can be on a busy machine
        let slot = telescope_media_free_slot(Duration::from_millis(3));
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(WorkerSetup { label: String::new(), source_id: "steady-test".into(), url: "https://127.0.0.1:40002/v1/video".into(), ..setup(opener) }, Arc::new(FakeMedia), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        wait_for(|| w.shared.stats.totals().received == 60);
        let (totals, drops) = counted(&w);
        w.stop();
        let published = *w.shared.published.lock().unwrap();
        assert_eq!(published, 60);
        assert_eq!((totals.delivered, drops.paced), (60, 0), "{totals:?} {drops:?}");
    }

    #[test]
    fn frames_published_while_the_camera_is_parked_are_not_counted_as_dropped_after() {
        // The camera gets each of the first 20 and the last 50. The 80 between them come while it's parked
        let (cams, parked, back) = (Arc::new(Cams::default()), Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let slot = telescope_media_free_slot(Duration::ZERO);
        // Each is published before the next comes: a slow computer sheds frames that pile up, and those do count as dropped
        let between = (30..110u8).flat_map(|y| {
            let slot = slot.clone();
            [Step::Frame(y), Step::Until(Arc::new(move || slot.latest_picture().is_some_and(|(_, count)| count == u64::from(y) - 9)))]
        });
        let steps: Vec<Step> = (10..30).flat_map(|y| taken(&cams, y)).chain([flag(&parked)]).chain(between).chain([flag(&back)]).chain((110..160).flat_map(|y| taken(&cams, y))).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(WorkerSetup { label: String::new(), source_id: "park-test".into(), url: "https://127.0.0.1:40005/v1/video".into(), ..setup(opener) }, Arc::new(FakeMedia), Arc::new(FakeOutputs(cams.clone())), slot, events).unwrap();
        // Arrived isn't enough: parked before the last one went out, the stream would wait for it forever
        wait_for(|| cams.sent.lock().unwrap().contains(&29));
        w.set_parked(true);
        // set_parked gives up waiting after a second, sooner than a slow computer may take
        wait_for(|| w.shared.vcam_free.is_set());
        parked.store(true, Ordering::SeqCst);
        wait_for(|| *w.shared.published.lock().unwrap() == 100);
        w.set_parked(false);
        back.store(true, Ordering::SeqCst);
        wait_for(|| cams.sent.lock().unwrap().contains(&159));
        // A gap counted by mistake is counted with the first send after the park, long before this
        let drops = w.shared.stats.drops();
        w.stop();
        assert_eq!(drops.paced, 0, "frames that came in while parked are not skipped ones: {drops:?}");
    }

    #[test]
    fn frames_that_go_by_while_the_camera_reopens_are_counted_as_dropped() {
        // A send fails, the camera is retried half a second later, and frames keep coming meanwhile
        let steps: Vec<Step> = (0..50u32).flat_map(|i| [Step::Frame(10 + i as u8), Step::Pause(Duration::from_millis(20))]).chain([Step::Pause(Duration::from_millis(400))]).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let cams = Arc::new(Cams::default());
        cams.fail_next_send.store(true, Ordering::SeqCst);
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start_with(Waits { again: Duration::from_millis(500), ..Waits::default() }, WorkerSetup { label: String::new(), source_id: "reopen-test".into(), url: "https://127.0.0.1:40004/v1/video".into(), ..setup(opener) }, Arc::new(FakeMedia), Arc::new(FakeOutputs(cams.clone())), telescope_media_free_slot(Duration::ZERO), events).unwrap();
        wait_for(|| w.shared.stats.totals().received == 50);
        let (totals, drops) = counted(&w);
        w.stop();
        assert_eq!(totals.delivered + drops.paced + drops.unknown, totals.received, "every frame is sent or counted as dropped: {totals:?} {drops:?}");
    }

    #[test]
    fn frames_that_go_by_while_the_camera_reopens_on_request_are_counted_as_dropped() {
        // The output fps changes mid-stream and opening the camera again takes about 15 frame periods
        let steps: Vec<Step> = (0..50u32).flat_map(|i| [Step::Frame(10 + i as u8), Step::Pause(Duration::from_millis(20))]).chain([Step::Pause(Duration::from_millis(400))]).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let cams = Arc::new(Cams::default());
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(WorkerSetup { label: String::new(), source_id: "requested-reopen-test".into(), url: "https://127.0.0.1:40006/v1/video".into(), ..setup(opener) }, Arc::new(FakeMedia), Arc::new(FakeOutputs(cams.clone())), telescope_media_free_slot(Duration::ZERO), events).unwrap();
        wait_for(|| w.shared.stats.totals().received >= 15);
        cams.open_delay_ms.store(300, Ordering::SeqCst);
        w.update_output(None, None, Some(15));
        wait_for(|| w.shared.stats.totals().received == 50);
        let (totals, drops) = counted(&w);
        w.stop();
        assert_eq!(cams.opened.lock().unwrap().len(), 2, "the camera was reopened");
        assert_eq!(totals.delivered + drops.paced + drops.unknown, totals.received, "every frame is sent or counted as dropped: {totals:?} {drops:?}");
    }

    #[test]
    fn a_frame_that_fails_to_send_is_not_counted_again_when_it_is_sent_after_the_reopen() {
        // One frame, the camera fails on it and is reopened half a second later with nothing newer to send
        let (opener, _opens) = scripted(vec![Some(vec![Step::Frame(10), Step::Pause(Duration::from_millis(1100))])]);
        let cams = Arc::new(Cams::default());
        cams.fail_next_send.store(true, Ordering::SeqCst);
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start_with(Waits { again: Duration::from_millis(500), ..Waits::default() }, WorkerSetup { label: String::new(), source_id: "retry-count-test".into(), url: "https://127.0.0.1:40005/v1/video".into(), ..setup(opener) }, Arc::new(FakeMedia), Arc::new(FakeOutputs(cams.clone())), telescope_media_free_slot(Duration::ZERO), events).unwrap();
        wait_for(|| !cams.sent.lock().unwrap().is_empty());
        std::thread::sleep(Duration::from_millis(300));
        let snap = Hub::shared().snapshot();
        w.stop();
        let s = snap.sources.iter().find(|s| s.source_id == "retry-count-test").expect("the stream is in the snapshot");
        assert_eq!(s.totals.delivered + s.drops.paced + s.drops.unknown, s.totals.received, "the frame counts once: {s:?}");
    }

    /// Runs frames arriving after each of the gaps (ms) through a 30 fps camera and returns (arrived, delivered, paced drops).
    fn run_with_gaps(id: &str, gaps: &[u64]) -> (u64, u64, u64) {
        run_with_gaps_and_open(id, gaps, 0)
    }

    /// run_with_gaps, with the virtual camera taking open_ms to open: the stream's first frames come in before it is there.
    fn run_with_gaps_and_open(id: &str, gaps: &[u64], open_ms: u64) -> (u64, u64, u64) {
        let steps: Vec<Step> = gaps.iter().enumerate().flat_map(|(i, g)| [Step::Frame(10 + (i % 200) as u8), Step::Pause(Duration::from_millis(*g))]).chain([Step::Pause(Duration::from_millis(400))]).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let cams = Arc::new(Cams::default());
        cams.open_delay_ms.store(open_ms, Ordering::SeqCst);
        let events: Events = Arc::new(|_| {});
        let w = StreamWorker::start(WorkerSetup { label: String::new(), source_id: id.into(), url: "https://127.0.0.1:40003/v1/video".into(), ..setup(opener) }, Arc::new(FakeMedia), Arc::new(FakeOutputs(cams.clone())), telescope_media_free_slot(Duration::ZERO), events).unwrap();
        let n = gaps.len() as u64;
        wait_for(|| w.shared.stats.totals().received == n);
        let (totals, drops) = counted(&w);
        w.stop();
        (totals.received, totals.delivered, drops.paced)
    }

    #[test]
    fn a_burst_longer_than_the_queue_skips_the_oldest_and_counts_them() {
        // Twelve frames 1 ms apart, then a long quiet: more than the camera can take in time
        let gaps: Vec<u64> = (0..12).map(|i| if i == 11 { 600 } else { 1 }).collect();
        let (received, delivered, paced) = run_with_gaps("long-burst-test", &gaps);
        assert_eq!(received, 12);
        assert_eq!(delivered + paced, 12, "every frame went out or was counted as skipped");
    }

    #[test]
    fn frames_that_came_in_before_the_camera_opened_are_counted_as_skipped() {
        // Twelve frames 1 ms apart come in while the camera takes 150 ms to open: the camera starts on the newest, and the ones before it were never sent
        let gaps: Vec<u64> = (0..12).map(|i| if i == 11 { 600 } else { 1 }).collect();
        let (received, delivered, paced) = run_with_gaps_and_open("early-frames-test", &gaps, 150);
        assert_eq!(received, 12);
        assert_eq!(delivered + paced, 12, "every frame went out or was counted as skipped: delivered {delivered}, skipped {paced}");
    }

    #[test]
    fn the_stats_match_a_stream_with_known_drops_and_a_slow_step() {
        // A snapshot for another test would take this one's stage times
        if telescope_core::testing::on_its_own(module_path!(), "the_stats_match_a_stream_with_known_drops_and_a_slow_step") {
            return;
        }
        // 20 packets: two the decoder fails on (one panics), one a step breaks on, one slow step, the rest fine and each waited for
        let pictures = [10, 11, 0, 12, 13, 1, 14, 7, 15, 9, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25];
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let stats: Arc<std::sync::OnceLock<Arc<SourceStats>>> = Arc::default();
        // One that breaks never reaches the camera: the next comes once it is counted
        let broken = |y: u8, count: u64| {
            let stats = stats.clone();
            [Step::Frame(y), Step::Until(Arc::new(move || stats.get().is_some_and(|s| s.drops().decoder_failed + s.drops().step_failed == count)))]
        };
        let steps: Vec<Step> = pictures.iter().flat_map(|y| match y {
            0 => broken(0, 1),
            1 => broken(1, 2),
            9 => broken(9, 3),
            y => taken(&cams, *y),
        }).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let w = start(WorkerSetup { label: String::new(), source_id: "stats-test".into(), url: "https://127.0.0.1:40001/v1/video".into(), ..setup(opener) }, Arc::new(TroubledMedia), &cams, &log);
        assert!(stats.set(w.shared.stats.clone()).is_ok());
        wait_for(|| w.shared.stats.totals().received == 20);
        // Past the end of the packets, once the camera repeated the last frame
        wait_for(|| cams.sent.lock().unwrap().iter().filter(|y| **y == 25).count() > 1);
        wait_for(|| w.shared.stats.totals().repeated >= 1);
        let snap = Hub::shared().snapshot();
        w.stop();
        std::panic::set_hook(hook);
        let s = snap.sources.iter().find(|s| s.source_id == "stats-test").expect("the stream is in the snapshot");
        assert_eq!(s.totals.received, 20);
        assert_eq!(s.drops.decoder_failed, 2);
        assert_eq!(s.drops.step_failed, 1);
        assert_eq!(s.totals.decoded, 18);
        // What was decoded either went out, or is accounted for
        let published = *w.shared.published.lock().unwrap();
        // Pictures the steps couldn't take in time are shed after decoding, which the shed count has with the packets that were never decoded
        let shed_after_decoding = w.shared.frames_shed.load(Ordering::SeqCst) - (s.totals.received - s.totals.decoded - s.drops.decoder_failed);
        assert_eq!(s.totals.decoded, published + s.drops.late + s.drops.step_failed + shed_after_decoding);
        assert!(s.totals.delivered <= published && s.totals.delivered + s.drops.paced >= published, "{s:?}");
        assert!(s.totals.repeated >= 1, "the camera resent the last frame while nothing came: {s:?}");
        assert_eq!((s.drops.lost_on_link, s.drops.waiting_for_keyframe, s.drops.unknown), (0, 0, 0));
        let step = s.stages.iter().find(|t| t.name == "pipeline").expect("the step was timed").timing;
        assert!(step.max_ms >= 15.0 && step.count >= 16, "{step:?}");
        assert!(step.mean_ms < step.max_ms);
        assert_eq!((s.target_fps, s.link.route, s.link.transport), (30, telescope_core::stats::Route::Usb, telescope_core::stats::Transport::Tcp));
        assert!(Hub::shared().snapshot().sources.iter().all(|s| s.source_id != "stats-test"), "gone with the worker");
    }

    // Heavy: the decoders hand pictures to the steps thread and go straight on decoding.

    /// A gate the steps wait at until it opens, after letting the first picture through (the one a stream is checked with as it opens).
    #[derive(Default)]
    struct Gate(Mutex<bool>, Condvar, AtomicU64);

    impl Gate {
        fn open(&self) {
            *self.0.lock().unwrap() = true;
            self.1.notify_all();
        }
    }

    /// Opens the gate when dropped, so a failing test doesn't leave the worker waiting on it.
    struct GateOpener(Arc<Gate>);

    impl Drop for GateOpener {
        fn drop(&mut self) {
            self.0.open();
        }
    }

    /// Steps that hold every picture but the first until the gate opens.
    struct Held(Arc<Gate>);

    impl FramePipeline for Held {
        fn set_steps(&mut self, _steps: Vec<StagedStep>) {}
        fn process(&mut self, frame: Frame, _ctx: &dyn FrameContext) -> Frame {
            if self.0.2.fetch_add(1, Ordering::SeqCst) == 0 {
                return frame;
            }
            let _open = self.0.1.wait_while(self.0.0.lock().unwrap(), |open| !*open).unwrap();
            frame
        }
        fn is_empty(&self) -> bool {
            false
        }
    }

    /// A decoder that takes as many ms as its packet's first byte says.
    struct Uneven;

    impl Decoder for Uneven {
        fn decode(&mut self, packet: &Packet) -> Decoded {
            std::thread::sleep(Duration::from_millis(packet.data[0] as u64));
            Decoded { newest: Some(grey(4, 2, 1)), count: 1 }
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    /// Decoders from the first, steps from the second.
    struct GatedMedia(Arc<Busy>, Option<Arc<Gate>>);

    impl Media for GatedMedia {
        fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            Ok(if self.1.is_some() { Box::new(Timed(0, self.0.clone())) as Box<dyn Decoder> } else { Box::new(Uneven) })
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(match &self.1 {
                Some(gate) => Box::new(Held(gate.clone())),
                None => Box::new(Pass),
            })
        }
        fn frame_reader(&self, _feed: Box<dyn VideoFeed>, _decoder: Box<dyn Decoder>) -> Result<Box<dyn FrameReader>, String> {
            Ok(Box::new(Paced(Arc::default(), 1)))
        }
    }

    /// Runs a stream whose steps hold a picture and don't let go of it until twenty more were decoded (`decoded` says how many so far).
    fn decodes_past_a_held_picture(codec: Codec, decoded: impl Fn(&StreamWorker) -> u64) {
        let opener: Opener = Arc::new(move |_| {
            Ok((codec, Box::new(Feed { packets: Arc::default(), stop: Arc::default(), endless: Some(5) }) as Box<dyn VideoFeed>).into())
        });
        let (cams, log, gate) = (Arc::new(Cams::default()), Log::default(), Arc::new(Gate::default()));
        let _opens = GateOpener(gate.clone());
        let w = start(setup(opener), Arc::new(GatedMedia(Arc::default(), Some(gate.clone()))), &cams, &log);
        wait_for(|| gate.2.load(Ordering::SeqCst) == 2);
        let before = decoded(&w);
        wait_for(|| decoded(&w) >= before + 20);
        assert_eq!(gate.2.load(Ordering::SeqCst), 2, "the steps are still on the same picture");
        gate.open();
        w.stop();
    }

    #[test]
    fn decoding_the_next_picture_does_not_wait_for_the_steps_on_the_last() {
        decodes_past_a_held_picture(Codec::H264, |w| w.shared.stats.totals().received);
    }

    #[test]
    fn jpeg_decoders_do_not_wait_for_the_steps_on_the_last_picture() {
        decodes_past_a_held_picture(Codec::Mjpeg, |w| w.shared.stats.totals().decoded);
    }

    #[test]
    fn jpegs_dropped_before_the_steps_count_as_shed_and_the_rest_come_out() {
        let steps: Vec<Step> = (0..20u8).map(Step::Frame).collect();
        let (opener, _opens) = scripted(vec![Some(steps)]);
        let opener2 = opener.clone();
        let (busy, gate) = (Arc::new(Busy::default()), Arc::new(Gate::default()));
        let _opens = GateOpener(gate.clone());
        // One decoder of the source's own, so no picture can pass another
        let own: Opener = Arc::new(move |stop| {
            let opened = opener2(stop)?;
            Ok(Opened { own_decoder: Some(Box::new(Timed(2, busy.clone()))), ..opened })
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start(setup(own), Arc::new(GatedMedia(Arc::default(), Some(gate.clone()))), &cams, &log);
        wait_for(|| w.shared.stats.totals().received == 20);
        wait_for(|| w.shared.frames_shed.load(Ordering::SeqCst) >= 1);
        gate.open();
        // Every packet is now either shed on the way or comes out of the steps
        wait_for(|| *w.shared.published.lock().unwrap() + w.shared.frames_shed.load(Ordering::SeqCst) == 20);
        w.stop();
    }

    #[test]
    fn two_decoders_finishing_out_of_order_never_put_an_older_picture_in_front() {
        let opener: Opener = Arc::new(|_| Err("not opened".into()));
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        let w = start(setup(opener), Arc::new(GatedMedia(Arc::default(), None)), &cams, &log);
        w.stop();
        // The worker is stopped, so read_jpegs is called by hand on its state, with two decoders whatever the machine has
        w.shared.stop.store(false, Ordering::SeqCst);
        // Slow and fast pictures alternating, so the second decoder keeps finishing ahead of the first
        let steps: VecDeque<Step> = (0..60).flat_map(|i| [Step::Frame(if i % 2 == 0 { 30 } else { 1 }), Step::Pause(Duration::from_millis(4))]).chain([Step::End]).collect();
        let mut feed = Script { steps, stop: Arc::default(), gone: Arc::default() };
        let (arrived, published, shed) = (w.shared.stats.totals().received, *w.shared.published.lock().unwrap(), w.shared.frames_shed.load(Ordering::SeqCst));
        w.shared.read_jpegs(&mut feed, &mut vec![Box::new(Uneven), Box::new(Uneven)]);
        let (arrived, published, shed) = (w.shared.stats.totals().received - arrived, *w.shared.published.lock().unwrap() - published, w.shared.frames_shed.load(Ordering::SeqCst) - shed);
        // A picture that came out behind a newer one would be dropped as late and counted as neither
        assert_eq!((arrived, published + shed), (60, 60), "published {published}, shed {shed}");
    }

    // The camera loop's pacing, on a made-up clock.

    /// The loop's decisions with pictures coming in at the times given (ms) and the camera taking cost ms a send, until the time given: each send as (began, number of the picture, or None for a resend, how old it was when sent), all in ms.
    fn run_pacer(fps: u32, cost: u64, arrivals: &[u64], until: u64) -> Vec<(u64, Option<u64>, u64)> {
        let base = Instant::now();
        let at = |ms: u64| base + Duration::from_millis(ms);
        let mut pacer = Pacer::new(Duration::from_secs_f64(1.0 / fps as f64));
        let mut queue: VecDeque<(Frame, u64)> = VecDeque::new();
        let (mut now, mut seen, mut have_last) = (0u64, 0usize, false);
        let mut sent = Vec::new();
        let version = |t: u64| arrivals.iter().filter(|a| **a <= t).count();
        while now < until {
            if let Some(timeout) = pacer.listen(at(now), !queue.is_empty()).filter(|_| version(now) <= seen) {
                // The slot wakes the loop for a new picture, or the wait runs out
                let timeout = (timeout.as_millis() as u64).max(1);
                now = match arrivals.get(version(now)) {
                    Some(arrival) if *arrival < now + timeout => *arrival,
                    _ => now + timeout,
                };
            }
            // Only the newest of what came in meanwhile is seen, as the slot keeps one picture
            if version(now) > seen {
                seen = version(now);
                let mut frame = grey(4, 2, 1);
                (frame.number, frame.time_ns) = (seen as u64, arrivals[seen - 1] * 1_000_000);
                keep_for_sending(&mut queue, frame, seen as u64);
            }
            match pacer.pick(at(now), &mut queue, have_last) {
                Pick::Wait => continue,
                Pick::New(frame, _) => {
                    have_last = true;
                    sent.push((now, Some(frame.number), now - frame.time_ns / 1_000_000));
                }
                Pick::Resend => sent.push((now, None, 0)),
            }
            pacer.sent(at(now), at(now + cost));
            now += cost;
        }
        sent.retain(|s| s.0 < until);
        sent
    }

    fn new_sends(sent: &[(u64, Option<u64>, u64)]) -> Vec<(u64, Option<u64>, u64)> {
        sent.iter().filter(|s| s.1.is_some()).cloned().collect()
    }

    #[test]
    fn a_steady_30_fps_source_goes_out_whole_whatever_the_camera_takes_a_send() {
        // 90 pictures 33 ms apart (30 fps), through cameras taking up to nearly a whole frame a send
        let arrivals: Vec<u64> = (0..90).map(|i| i * 100 / 3).collect();
        for cost in [1, 10, 20, 30] {
            let sent = new_sends(&run_pacer(30, cost, &arrivals, 3200));
            assert_eq!(sent.len(), 90, "send {cost} ms: {} of 90 went out", sent.len());
            assert!(sent.iter().all(|s| s.2 <= 1), "send {cost} ms: a picture waited {} ms", sent.iter().map(|s| s.2).max().unwrap());
        }
    }

    #[test]
    fn the_gap_between_sends_is_counted_from_where_the_last_began() {
        // Pictures 8 ms apart: sends are 16.7 ms apart when the camera is quicker than that, and as quick as the camera allows when it isn't
        let arrivals: Vec<u64> = (0..3).map(|i| i * 8).collect();
        let began: Vec<u64> = new_sends(&run_pacer(30, 1, &arrivals, 200)).iter().map(|s| s.0).collect();
        assert_eq!(began, [0, 17, 34]);
        let began: Vec<u64> = new_sends(&run_pacer(30, 12, &arrivals, 200)).iter().map(|s| s.0).collect();
        assert_eq!(began, [0, 17, 34], "12 ms of sending comes out of the 17 ms gap");
        // Five of them, the camera taking 25 ms: it picks up the newest each time it is free
        let arrivals: Vec<u64> = (0..5).map(|i| i * 8).collect();
        let began: Vec<u64> = new_sends(&run_pacer(30, 25, &arrivals, 200)).iter().map(|s| s.0).collect();
        assert_eq!(began, [0, 25, 50], "a send longer than the gap is followed at once");
    }

    #[test]
    fn clumps_of_five_pictures_all_go_out_through_cameras_that_keep_up_with_them() {
        // Five pictures 8 ms apart then a quiet 126 ms, 30 fps in all. A camera that takes longer than the pictures are apart sees only the newest of those that come while it sends
        let arrivals: Vec<u64> = (0..30).map(|i| (i / 5) * 166 + (i % 5) * 8).collect();
        for cost in [1, 10] {
            let sent = new_sends(&run_pacer(30, cost, &arrivals, 1200));
            assert_eq!(sent.len(), 30, "send {cost} ms: {} of 30 went out", sent.len());
            // Never more than the clump's own pacing behind: three sends' gaps at most
            let most = 3 * cost.max(17);
            assert!(sent.iter().all(|s| s.2 <= most), "send {cost} ms: a picture waited {} ms", sent.iter().map(|s| s.2).max().unwrap());
        }
    }

    /// The numbers of the pictures that went out of a 30 fps camera that takes no time to send, for pictures arriving after each of the gaps (ms).
    fn sent_after_gaps(gaps: &[u64]) -> Vec<u64> {
        let arrivals: Vec<u64> = gaps.iter().scan(0, |t, gap| { let at = *t; *t += gap; Some(at) }).collect();
        run_pacer(30, 0, &arrivals, gaps.iter().sum::<u64>() + 200).iter().filter_map(|s| s.1).collect()
    }

    fn all(n: u64) -> Vec<u64> {
        (1..=n).collect()
    }

    #[test]
    fn a_30_fps_source_with_jitter_loses_no_frames() {
        // About 33 ms apart, each gap off by up to 10 ms either way, so the mean rate is the camera's
        let mut x: u32 = 12345;
        let gaps: Vec<u64> = (0..90).map(|_| { x = x.wrapping_mul(1664525).wrapping_add(1013904223); 23 + ((x >> 16) % 21) as u64 }).collect();
        assert_eq!(sent_after_gaps(&gaps), all(90));
    }

    #[test]
    fn a_30_fps_source_that_delivers_in_pairs_loses_no_frames() {
        // Two frames 4 ms apart, then 62 ms: still 30 fps in all, as a source that hands frames over in bursts does
        let gaps: Vec<u64> = (0..90).map(|i| if i % 2 == 0 { 4 } else { 62 }).collect();
        assert_eq!(sent_after_gaps(&gaps), all(90), "a pair lost a frame");
    }

    #[test]
    fn a_30_fps_source_that_hands_frames_over_in_bursts_loses_none_it_has_time_for() {
        // Five frames 8 ms apart, then 120 ms: 30 fps in all, and every frame fits before the next clump
        let five: Vec<u64> = (0..90).map(|i| if i % 5 == 4 { 120 } else { 8 }).collect();
        assert_eq!(sent_after_gaps(&five), all(90), "a clump of five lost frames");
        // Three 4 ms apart, then 92 ms
        let three: Vec<u64> = (0..90).map(|i| if i % 3 == 2 { 92 } else { 4 }).collect();
        assert_eq!(sent_after_gaps(&three), all(90), "a clump of three lost frames");
    }

    #[test]
    fn a_burst_the_queue_cannot_hold_keeps_the_first_and_the_newest() {
        // Twelve frames 1 ms apart: the first goes at once, then only as many as the queue keeps
        assert_eq!(sent_after_gaps(&[1; 12]), [1, 10, 11, 12]);
    }

    #[test]
    fn the_last_picture_is_resent_two_periods_after_the_last_send_ended() {
        // However long a send takes, including longer than two periods, resends are two periods apart where one ends and the next begins
        for cost in [1, 20, 30, 70] {
            let began: Vec<u64> = run_pacer(30, cost, &[0], 600).iter().map(|s| s.0).collect();
            assert!(began.len() >= 4, "send {cost} ms: {began:?}");
            assert!(began.windows(2).all(|w| (cost + 66..=cost + 68).contains(&(w[1] - w[0]))), "send {cost} ms: {began:?}");
        }
    }

    #[test]
    fn a_slow_send_does_not_bring_a_resend_ahead_of_a_phone_frame_that_is_nearly_due() {
        // A 15 fps phone on a 30 fps camera through 20 ms sends: the resend is due 87 ms after a send began, a new picture 67 ms after the last
        let arrivals: Vec<u64> = (0..30).map(|i| i * 200 / 3).collect();
        let sent = run_pacer(30, 20, &arrivals, 1940);
        assert_eq!(sent.iter().filter(|s| s.1.is_none()).count(), 0, "a picture was resent: {sent:?}");
        assert_eq!(sent.len(), 30);
        // A picture a few ms late goes straight out too
        let late: Vec<u64> = (0..30).map(|i| i * 200 / 3 + if i % 3 == 1 { 15 } else { 0 }).collect();
        let sent = run_pacer(30, 20, &late, 1940);
        assert_eq!(sent.iter().filter(|s| s.1.is_none()).count(), 0, "a late picture waited behind a resend: {sent:?}");
    }

    // Timing benches: ignored, run by hand with `cargo test -p telescope-shell --lib timing_bench -- --ignored --nocapture --test-threads 1`.

    /// A feed that waits each gap (ms) in turn and hands over a packet stamped with the moment it came in, then waits to be stopped.
    struct Stamped {
        gaps: VecDeque<u64>,
        stop: Arc<AtomicBool>,
    }

    impl VideoFeed for Stamped {
        fn read(&mut self) -> Result<Packet, FeedEnd> {
            loop {
                if self.stop.load(Ordering::SeqCst) {
                    return Err(FeedEnd::Stopped);
                }
                match self.gaps.pop_front() {
                    Some(gap) => {
                        std::thread::sleep(Duration::from_millis(gap));
                        return Ok(Packet { data: vec![1], time_ns: telescope_core::time::monotonic_ns() });
                    }
                    None => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        fn stopper(&self) -> Box<dyn FeedStopper> {
            Box::new(Stop(self.stop.clone()))
        }
    }

    /// What the decoders of a bench did: pictures and the time spent decoding them.
    #[derive(Default)]
    struct Busy {
        decodes: AtomicU64,
        busy_ns: AtomicU64,
    }

    /// A decoder that takes this many ms a picture; its pictures carry their packet's arrival time.
    struct Timed(u64, Arc<Busy>);

    impl Decoder for Timed {
        fn decode(&mut self, packet: &Packet) -> Decoded {
            let began = Instant::now();
            std::thread::sleep(Duration::from_millis(self.0));
            self.1.decodes.fetch_add(1, Ordering::Relaxed);
            self.1.busy_ns.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
            let mut frame = grey(4, 2, 1);
            frame.time_ns = packet.time_ns;
            Decoded { newest: Some(frame), count: 1 }
        }
        fn hardware(&self) -> bool {
            false
        }
    }

    /// Decoding takes the first number of ms a picture, the frame steps the second.
    struct TimedMedia(u64, u64, Arc<Busy>);

    impl Media for TimedMedia {
        fn decoder(&self, _codec: Codec, _options: &DecodeOptions) -> Result<Box<dyn Decoder>, String> {
            Ok(Box::new(Timed(self.0, self.2.clone())))
        }
        fn scaler(&self) -> Box<dyn Scaler> {
            FakeMedia.scaler()
        }
        fn pipeline(&self) -> Result<Box<dyn FramePipeline>, String> {
            Ok(Box::new(SlowStep(self.1)))
        }
    }

    fn percentile(sorted: &[f64], p: f64) -> f64 {
        if sorted.is_empty() { return 0.0; }
        sorted[((sorted.len() - 1) as f64 * p).round() as usize]
    }

    /// What a run of the camera loop put out, after a second of settling: new pictures a second, how long they were old when sent (median, 95th percentile), and the gaps
    /// between new pictures (median, 95th percentile) in ms.
    struct Out { fps: f64, age: (f64, f64), gap: (f64, f64) }

    fn measure(cams: &Cams, from: Instant, to: Instant) -> Out {
        let timeline = cams.timeline.lock().unwrap();
        let mut last = u64::MAX;
        let mut fresh: Vec<(Instant, f64)> = Vec::new();
        for (at, number, age) in timeline.iter() {
            if *number != last && *at >= from && *at < to {
                fresh.push((*at, *age));
            }
            last = *number;
        }
        let mut ages: Vec<f64> = fresh.iter().map(|f| f.1).collect();
        let mut gaps: Vec<f64> = fresh.windows(2).map(|w| w[1].0.duration_since(w[0].0).as_secs_f64() * 1000.0).collect();
        ages.sort_by(|a, b| a.total_cmp(b));
        gaps.sort_by(|a, b| a.total_cmp(b));
        Out { fps: fresh.len() as f64 / to.duration_since(from).as_secs_f64(), age: (percentile(&ages, 0.5), percentile(&ages, 0.95)), gap: (percentile(&gaps, 0.5), percentile(&gaps, 0.95)) }
    }

    /// Runs a stream of these gaps (ms) through a decoder and steps costing the given ms and a camera costing send_ms a send, for secs seconds, and reports.
    fn run_bench(label: &str, own_decoder: bool, decode_ms: u64, steps_ms: u64, send_ms: u64, gaps: Vec<u64>, secs: u64) {
        let busy = Arc::new(Busy::default());
        let gaps = Mutex::new(Some(gaps));
        let b = busy.clone();
        let opener: Opener = Arc::new(move |_| {
            let feed = Stamped { gaps: gaps.lock().unwrap().take().unwrap_or_default().into(), stop: Arc::default() };
            Ok(Opened { codec: Codec::Mjpeg, feed: Box::new(feed), own_decoder: own_decoder.then(|| Box::new(Timed(decode_ms, b.clone())) as Box<dyn Decoder>), clock: None })
        });
        let (cams, log) = (Arc::new(Cams::default()), Log::default());
        cams.send_cost_ms.store(send_ms, Ordering::Relaxed);
        let w = start(setup(opener), Arc::new(TimedMedia(decode_ms, steps_ms, busy.clone())), &cams, &log);
        std::thread::sleep(Duration::from_millis(1500));
        let (from, d0, p0, a0, s0) = (Instant::now(), busy.decodes.load(Ordering::Relaxed), *w.shared.published.lock().unwrap(), w.shared.stats.totals().received, w.shared.frames_shed.load(Ordering::Relaxed));
        let busy0 = busy.busy_ns.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_secs(secs));
        let to = Instant::now();
        let wall = to.duration_since(from).as_secs_f64();
        let decoders = if own_decoder { 1 } else { mjpeg_decoders() };
        let (decodes, published, arrived, shed) = (busy.decodes.load(Ordering::Relaxed) - d0, *w.shared.published.lock().unwrap() - p0, w.shared.stats.totals().received - a0, w.shared.frames_shed.load(Ordering::Relaxed) - s0);
        let occupancy = (busy.busy_ns.load(Ordering::Relaxed) - busy0) as f64 / 1e9 / wall / decoders as f64 * 100.0;
        let out = measure(&cams, from, to);
        w.stop();
        println!("{label}: arrived {:.1}/s, decoded {:.1}/s, published {:.1}/s, shed {:.1}/s, decoder busy {occupancy:.0}% of {decoders}, sent new {:.1}/s, age median {:.1} ms p95 {:.1} ms, gap median {:.1} ms p95 {:.1} ms",
                 arrived as f64 / wall, decodes as f64 / wall, published as f64 / wall, shed as f64 / wall, out.fps, out.age.0, out.age.1, out.gap.0, out.gap.1);
    }

    #[test]
    #[ignore]
    fn timing_bench_heavy_decoders_and_frame_steps() {
        // Stage costs typical of 1080p and 4K MJPEG on a desktop (decode, frame steps), a saturating 200 fps source and a 30 fps one
        for (size, decode, steps) in [("1080p", 8, 6), ("4K", 35, 20), ("4K slow steps", 35, 40)] {
            for (own, how) in [(true, "one decoder"), (false, "two decoders")] {
                for (rate, gap) in [("200 fps", 5), ("30 fps", 33)] {
                    run_bench(&format!("{size}, {how}, {rate}"), own, decode, steps, 0, vec![gap; 10_000 / gap as usize], 4);
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn timing_bench_virtual_camera_pacing() {
        // 30 fps steadily, and 5 pictures 8 ms apart then 126 ms (30 fps in all), through cameras that take 1, 10, 20 and 30 ms a send
        for send in [1, 10, 20, 30] {
            run_bench(&format!("steady 30 fps, send {send} ms"), false, 0, 0, send, vec![33; 300], 6);
            let clumps: Vec<u64> = (0..300).map(|i| if i % 5 == 4 { 126 } else { 8 }).collect();
            run_bench(&format!("clumps of five, send {send} ms"), false, 0, 0, send, clumps, 6);
        }
    }
}
