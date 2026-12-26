//! The Several cameras plugin: puts the running streams on one canvas, which goes out on the
//! Telescope camera.
//!
//! The picture is drawn in the frame steps of the stream going to the Telescope camera (slot 0, what call apps watch), from
//! that stream's frame and the newest frame of each other stream (host.frames). While that stream stalls, a clock of its own
//! keeps drawing from its last frame (FrameStore::replace_frame), so the other streams don't freeze with it. The other
//! streams carry on to their own cameras as before. It's a CPU step: a shader step's picture keeps the size it came in at and
//! its textures are fixed when it's handed over, while this one is a new size and reads every stream's newest frame.

use telescope_core::i18n::Fields;
use crate::composite::{clean_layout, clean_layouts, clean_name, layout_dict, same_arrangement, Layout, Tile, MAX_LAYOUTS, STALE_S};
use crate::compositor::{make_background, Compositor, Frames};
use crate::shared::{main_stream, no_pictures, PictureReader};
use crate::transition::{Ease, Kind as TransitionKind, Spec};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;
use telescope_core::actions::{self, Choice};
use telescope_core::event::Event;
use telescope_core::frame::{Composition, CpuStep, Frame, FrameContext, FrameStage, FrameStep, PixelFormat, Touch};
use telescope_core::host::{FrameStore, Host, NoFrames};
use telescope_core::i18n::{n_, tr};
use telescope_core::joined::{CameraInfo, PictureNow, PictureSpec, CAMERAS_CHANGED};
use telescope_core::media::PipelineFrame;
use telescope_core::output::Outputs;
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, StreamInfo};
use telescope_core::time::monotonic_ns;
use telescope_core::ui::{ActionSpec, CardSpec, SlintSource, UiEvent, UiSpec};

pub const NAME: &str = "composite";
const UI: &str = concat!(include_str!("../ui/parts.slint"), "\n", include_str!("../ui/composite.slint"));
/// How often the picture is drawn while the stream it goes out on stalls.
pub const FALLBACK_FPS: u64 = 30;
/// What the Telescope camera opens at before any stream has said how big it is (vcam.DEFAULT_SIZE).
pub const DEFAULT_SIZE: (u32, u32) = (1920, 1080);
const STALE_NS: u64 = (STALE_S * 1e9) as u64;
/// How long the picture's cameras may take to start before the one it was put on over goes away without them.
const KEEP_NS: u64 = 10_000_000_000;
const DIRECTOR_TIP: &str = n_("Swaps between your saved layouts as people move. Hands held in view of another stream bring in the layout that shows that stream biggest.");

/// A layout deleted in the editor and the place it had in the list, or changes that weren't saved (no place).
struct Lost {
    layout: Layout,
    from: Option<usize>,
}

/// What the card calls a kind of transition.
fn kind_name(kind: TransitionKind) -> String {
    match kind {
        TransitionKind::Cut => tr("Cut"),
        TransitionKind::Crossfade => tr("Crossfade"),
        TransitionKind::Slide => tr("Slide"),
        TransitionKind::Push => tr("Push"),
        TransitionKind::Zoom => tr("Zoom"),
        TransitionKind::Wipe => tr("Wipe"),
        TransitionKind::Glide => tr("Glide"),
        TransitionKind::Shuffle => tr("Shuffle"),
        TransitionKind::Bounce => tr("Bounce"),
        TransitionKind::Iris => tr("Iris"),
        TransitionKind::Blinds => tr("Blinds"),
        TransitionKind::Curtain => tr("Curtain"),
        TransitionKind::Pixelate => tr("Pixelate"),
        TransitionKind::Dissolve => tr("Dissolve"),
    }
}

fn ease_name(ease: Ease) -> String {
    match ease {
        Ease::Springy => tr("Springy"),
        Ease::Smooth => tr("Smooth"),
        Ease::Bouncy => tr("Bouncy"),
        Ease::Even => tr("Even"),
    }
}

/// What the frame steps of every stream, the clock and the plugin share.
pub(crate) struct Hub {
    pub(crate) on: bool,
    /// The source id of the stream going to the Telescope camera, where it goes out.
    pub(crate) target: Option<String>,
    /// (picture, when) the target stream had before the layout.
    pub(crate) main_frame: Option<(PipelineFrame, u64)>,
    /// The pipeline epoch that picture's steps began under.
    main_entered: Option<u64>,
    /// The same for the picture the card is drawing a layout around (compose), until composed hands it over.
    composing: Option<u64>,
    /// What the step last handed on in the target stream, laid out or not.
    pub(crate) handed: Option<PipelineFrame>,
    pub(crate) last_picture_at: Option<u64>,
    /// Until when the target stream's own picture stays out though the layout doesn't have it: it was there when the picture was put on.
    keep_until: Option<u64>,
    /// The frames the clock last drew from, so it doesn't draw the same picture again.
    fallback_key: Option<BTreeSet<(String, Option<u64>)>>,
    pub(crate) compositor: Compositor,
    shut: bool,
    /// How often the clock woke to draw, for the tests.
    pub(crate) ticks: u64,
}

fn has_tile(layout: &Layout, source_id: &str) -> bool {
    layout.tiles.iter().any(|tile| tile.source_id == source_id)
}

pub(crate) struct Shared {
    pub(crate) hub: Mutex<Hub>,
    /// A copy of the hub's (on, target), so touch() never waits for a drawing that holds the hub.
    gate: RwLock<(bool, Option<String>)>,
    /// When the target stream's frame last reached the step or left it, so the clock doesn't draw over a frame that is on its way.
    fed_at: AtomicU64,
    wake: Condvar,
    store: Mutex<Arc<dyn FrameStore>>,
}

impl Shared {
    pub(crate) fn hub(&self) -> MutexGuard<'_, Hub> {
        self.hub.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set_gate(&self, on: Option<bool>, target: Option<Option<String>>) {
        let mut gate = self.gate.write().unwrap_or_else(|e| e.into_inner());
        if let Some(on) = on {
            gate.0 = on;
        }
        if let Some(target) = target {
            gate.1 = target;
        }
    }

    /// Whether the picture is on and source_id is the stream it goes out on, without the hub lock.
    pub(crate) fn is_target(&self, source_id: &str) -> bool {
        let gate = self.gate.read().unwrap_or_else(|e| e.into_inner());
        gate.0 && gate.1.as_deref() == Some(source_id)
    }

    fn store(&self) -> Arc<dyn FrameStore> {
        self.store.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Lets the streams that just began hiding hand over their hidden pictures, before the hub is taken: they are dark or blurred here until then.
    fn wait_for_hidden(&self, source_id: &str) {
        if self.is_target(source_id) {
            self.store().wait_for_hidden(source_id);
        }
    }

    /// The newest picture of the stream source_id is, wherever it is.
    fn newest(&self, source_id: Option<&str>) -> Option<PipelineFrame> {
        self.store().stream_pictures().into_iter().find(|(id, _)| Some(id.as_str()) == source_id).map(|(_, p)| p)
    }

    /// `drawable` with every picture from before a Blur now or the like blurred whole: one stream's hidden picture never goes out next to another's clear one.
    fn frames(&self, hub: &Hub, main: Option<&Frame>, now: u64) -> Frames {
        // Asked before the pictures are taken, or a stream that sends its hidden one in between would have its clear one pass
        let store = self.store();
        let mut owing = store.streams_owing_hiding();
        if let (Some(target), Some(entered)) = (&hub.target, hub.main_entered) {
            owing.retain(|id| id != target);
            if store.owes_hiding(Some(target), entered) {
                owing.push(target.clone());
            }
        }
        let mut out = self.drawable(hub, main, now);
        out.retain(|sid, (frame, number)| {
            if !owing.contains(sid) {
                return true;
            }
            // Without its number the compositor can't draw the copy it scaled while the picture was clear
            *number = None;
            crate::whole_blur::blur_whole(frame)
        });
        out
    }

    /// The target stream's picture before the others were drawn in. One from before something began hiding is never shown: what goes out has it hidden by then.
    fn own_picture(&self) -> Option<PipelineFrame> {
        let hub = self.hub();
        let (own, _) = hub.main_frame.as_ref()?;
        let owes = hub.main_entered.is_some_and(|entered| self.store().owes_hiding(hub.target.as_deref(), entered));
        if owes { self.newest(hub.target.as_deref()) } else { Some(own.clone()) }
    }

    /// {source id: (frame, number)} of every stream with a fresh frame; main is the target stream's own.
    fn drawable(&self, hub: &Hub, main: Option<&Frame>, now: u64) -> Frames {
        let kept = hub.main_frame.as_ref().filter(|(_, at)| main.is_none() && now.saturating_sub(*at) < STALE_NS).map(|(f, _)| f.land());
        let main = main.or(kept.as_ref());
        let mut out = Frames::new();
        for sf in self.store().stream_frames() {
            if Some(&sf.source_id) == hub.target.as_ref() {
                if let Some(m) = main {
                    out.insert(sf.source_id, (m.clone(), None));
                } else if !hub.on {
                    // with the picture on, what the main stream sends out is the picture itself
                    let n = sf.frame.number;
                    out.insert(sf.source_id, (sf.frame, Some(n)));
                }
            } else if sf.age(now) < STALE_NS {
                let n = sf.frame.number;
                out.insert(sf.source_id, (sf.frame, Some(n)));
            }
        }
        if let (Some(m), Some(t)) = (main, &hub.target) {
            out.entry(t.clone()).or_insert((m.clone(), None));
        }
        out
    }

    /// Whether the layout goes out in place of the target stream's own picture: with two of its streams there. A target that isn't one of
    /// them only carries the picture and isn't shown for want of the others, unless it already was when the picture was put on.
    fn draws<T>(hub: &Hub, frames: &std::collections::BTreeMap<String, T>, now: u64) -> bool {
        let live = hub.compositor.live_tiles(frames);
        let layout = hub.target.as_ref().and_then(|t| hub.compositor.layout().filter(|l| !has_tile(l, t)));
        // One that never had a tile is no layout yet
        let starts = |l: &Layout| !l.tiles.is_empty() && hub.keep_until.is_none_or(|until| now >= until);
        live >= 2 || layout.is_some_and(|l| live == 1 || hub.last_picture_at.is_some() || starts(l))
    }

    /// frames() for the card to draw from: every other stream's newest picture where it is, with the target stream's own size and stamps.
    fn pictures(&self, hub: &Hub, main: Option<&Frame>, now: u64) -> (Frames, Vec<(String, PipelineFrame)>) {
        let others: Vec<(String, PipelineFrame)> = self.store().stream_pictures().into_iter().filter(|(id, p)| Some(id) != hub.target.as_ref() && p.age(now) < STALE_NS).collect();
        let mut sizes: Frames = others.iter().map(|(id, p)| (id.clone(), (p.metadata().clone(), Some(p.metadata().number)))).collect();
        if let (Some(target), Some(main)) = (&hub.target, main) {
            sizes.insert(target.clone(), (main.without_pixels(), None));
        }
        (sizes, others)
    }

    /// step() for a frame that can stay on the card: what the card is to draw in its place.
    fn compose(&self, frame: &Frame, source_id: &str, entered: Option<u64>) -> Composition {
        self.wait_for_hidden(source_id);
        let mut hub = self.hub();
        let _fed = Fed(&self.fed_at);
        if !hub.on || hub.target.as_deref() != Some(source_id) {
            return Composition::Leave;
        }
        let now = monotonic_ns();
        // Asked before the pictures are taken, as in frames()
        let owing = self.store().streams_owing_hiding();
        let (sizes, others) = self.pictures(&hub, Some(frame), now);
        if !Self::draws(&hub, &sizes, now) {
            return Composition::Leave;
        }
        // One still from before a hiding is blurred by the processor, never drawn from the card as it is
        if sizes.values().any(|(f, _)| f.format != PixelFormat::I420) || others.iter().any(|(id, _)| owing.contains(id)) {
            return Composition::Process;
        }
        let size = hub.compositor.size();
        let (scene, size) = match (hub.compositor.scene_at(&sizes, now), size) {
            (Some(Some(scene)), Some(size)) => (scene, size),
            (Some(_), _) => return Composition::Process,
            (None, _) => return Composition::Leave,
        };
        hub.last_picture_at = Some(now);
        hub.fallback_key = None;
        hub.composing = entered;
        Composition::Draw { scene, size, pictures: others }
    }

    /// What the card made of compose()'s frame.
    fn composed(&self, own: PipelineFrame, out: Option<&PipelineFrame>) {
        let mut hub = self.hub();
        let _fed = Fed(&self.fed_at);
        (hub.main_frame, hub.main_entered) = (Some((own, monotonic_ns())), hub.composing.take());
        hub.handed = out.cloned();
    }

    /// The frame step of whichever stream source_id is: the picture in place of the target stream's frame.
    fn step(&self, frame: &mut Frame, source_id: &str, entered: Option<u64>) {
        self.wait_for_hidden(source_id);
        let mut hub = self.hub();
        // the lock goes back only after this, so the clock waiting for it sees the frame just handed on
        let _fed = Fed(&self.fed_at);
        if !hub.on || hub.target.as_deref() != Some(source_id) {
            return;
        }
        let now = monotonic_ns();
        (hub.main_frame, hub.main_entered) = (Some((frame.clone().into(), now)), entered);
        let frames = self.frames(&hub, Some(frame), now);
        let out = if Self::draws(&hub, &frames, now) { hub.compositor.render(&frames, frame.format) } else { None };
        let Some(mut out) = out else {
            hub.handed = Some(frame.clone().into());
            return;
        };
        (out.number, out.time_ns, out.capture_ns) = (frame.number, frame.time_ns, frame.capture_ns);
        hub.handed = Some(out.clone().into());
        hub.last_picture_at = Some(now);
        hub.fallback_key = None;
        *frame = out;
    }

    /// Draws the picture from the target stream's last frame when that's more than two frames old, if any other stream moved
    /// since; the target's frame steps draw it otherwise. True if a picture went out.
    pub(crate) fn draw_stalled(&self, now: u64) -> bool {
        let target = self.gate.read().unwrap_or_else(|e| e.into_inner()).1.clone();
        if let Some(target) = &target {
            self.wait_for_hidden(target);
        }
        // Read before the pictures are, so a layout that has one from before a hiding is known by it
        let hidings = self.store().hidings();
        let mut hub = self.hub();
        let (Some(target), Some((main, at))) = (hub.target.clone(), hub.main_frame.clone()) else { return false };
        // a frame that reached the step but still waits for the lock or its drawing counts as new
        let at = at.max(self.fed_at.load(Ordering::Relaxed));
        if !hub.on || now.saturating_sub(at) < 2_000_000_000 / FALLBACK_FPS {
            return false;
        }
        let store = self.store();
        // nobody sees the picture now; a stall only counts from when somebody does
        if store.resting(&target) {
            self.fed_at.store(now, Ordering::Relaxed);
            return false;
        }
        // its camera is off, or it hasn't sent a frame yet
        let Some(current) = self.newest(Some(&target)) else { return false };
        // a later step changed what it sent (the wait screen covers it): drawing would undo that
        if !hub.handed.as_ref().is_some_and(|h| h.same_picture(&current)) {
            return false;
        }
        let frames = self.frames(&hub, None, now);
        let key: BTreeSet<(String, Option<u64>)> = frames.iter().map(|(sid, (_, n))| (sid.clone(), *n)).collect();
        let others: Frames = frames.iter().filter(|(sid, _)| **sid != target).map(|(k, v)| (k.clone(), v.clone())).collect();
        // nothing else to keep moving, but a transition does
        if !hub.compositor.has_transition() && (hub.fallback_key.as_ref() == Some(&key) || hub.compositor.live_tiles(&others) == 0) {
            return false;
        }
        let Some(mut out) = hub.compositor.render(&frames, main.metadata().format) else { return false };
        out.set_layout_at(Some(hidings));
        // not if the stream sent a frame in the meantime: that one has the newer picture
        if !store.replace_frame(Some(&target), out, current.metadata().number) {
            return false;
        }
        hub.fallback_key = Some(key);
        hub.last_picture_at = Some(now);
        true
    }

    /// The clock: rests until there's a stream on the camera to keep moving, then draws while that stream stalls.
    /// While frames arrive it sleeps until the newest one would count as stalled, instead of looking every frame time.
    fn run_clock(&self) {
        let period = 1_000_000_000 / FALLBACK_FPS;
        loop {
            {
                let mut hub = self.hub();
                if hub.shut {
                    return;
                }
                if !hub.on || hub.target.is_none() {
                    let _rested = self.wake.wait(hub).unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                hub.ticks += 1;
                let last = hub.main_frame.as_ref().map(|(_, at)| (*at).max(self.fed_at.load(Ordering::Relaxed)));
                let wait = Self::clock_wait(last, monotonic_ns(), period);
                // the wake lets shutdown cut the sleep short
                let (hub, _) = self.wake.wait_timeout(hub, Duration::from_nanos(wait)).unwrap_or_else(|e| e.into_inner());
                if hub.shut {
                    return;
                }
            }
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.draw_stalled(monotonic_ns()))).is_err() {
                log::error!("Drawing the picture while its stream stalls failed");
            }
        }
    }

    /// How long the clock sleeps (ns): a frame time while the stream is stalled or unheard from, else until its newest frame counts as
    /// stalled (two frame times old, as `draw_stalled` sees it). A frame stamped in the future counts as new, so it never exceeds that.
    fn clock_wait(last_frame: Option<u64>, now: u64, period: u64) -> u64 {
        match last_frame {
            Some(at) if now.saturating_sub(at) < 2 * period => 2 * period - now.saturating_sub(at),
            _ => period,
        }
    }
}

/// The step every stream gets; only the target stream's does anything.
#[path = "composite_editor.rs"]
mod editor;
#[path = "composite_director.rs"]
pub mod director;

/// Stamps the time it is dropped at, in the target stream's fed_at.
struct Fed<'a>(&'a AtomicU64);

impl Drop for Fed<'_> {
    fn drop(&mut self) {
        self.0.store(monotonic_ns(), Ordering::Relaxed);
    }
}

struct CompositeStep(Arc<Shared>);

impl CpuStep for CompositeStep {
    fn touch(&self, ctx: &dyn FrameContext) -> Touch {
        if self.0.is_target(ctx.source_id()) {
            self.0.fed_at.store(monotonic_ns(), Ordering::Relaxed);
            Touch::Changes
        } else {
            Touch::Nothing
        }
    }

    fn idle(&self, source_id: Option<&str>, _cut_out: bool) -> bool {
        source_id.is_some_and(|id| !self.0.is_target(id))
    }

    fn composes(&self, source_id: &str) -> bool {
        self.0.is_target(source_id)
    }

    fn compose(&mut self, frame: &Frame, ctx: &dyn FrameContext) -> Composition {
        self.0.compose(frame, ctx.source_id(), ctx.entry_epoch())
    }

    fn composed(&mut self, own: PipelineFrame, out: Option<&PipelineFrame>) {
        self.0.composed(own, out);
    }

    fn process(&mut self, frame: &mut Frame, ctx: &dyn FrameContext) {
        self.0.step(frame, ctx.source_id(), ctx.entry_epoch());
    }
}

pub struct CompositePlugin {
    on: bool,
    layout: Layout,
    layouts: Vec<Layout>,
    target: Option<String>,
    /// What the Telescope camera opened at, for Auto canvas size.
    camera_size: Option<(u32, u32)>,
    /// Setup's canvas as last read, for a prepare without a host.
    canvas: (Option<u32>, Option<u32>),
    pub(crate) shared: Arc<Shared>,
    clock: Option<JoinHandle<()>>,
    camera_label: String,
    /// What the card says under the layout, "" while it's hidden.
    pub(crate) note: String,
    /// The short word the card shows for `note`, which is its tooltip.
    note_short: String,
    /// The cameras a preset, a shortcut or a picked layout brought into the picture, which an undo takes out again.
    brought: Vec<String>,
    /// The kind of `note_short` ("status_ok", "status_warn" or "status_dim").
    note_kind: &'static str,
    /// set_config has no host: the card hears the settings with the next hook that has one.
    pending: bool,
    /// Where the switch was when a held key began.
    held: Option<bool>,
    /// The background pictures' reader, for the editor's own compositor.
    reader: PictureReader,
    /// The editor's state while its window is open.
    editor: Option<editor::Editor>,
    /// Telescope's window is in the tray or minimised, so nobody sees the editor.
    window_hidden: bool,
    /// Setup's Max zoom: a tile zooms in at most this far.
    max_zoom: f64,
    /// The streams whose Cut out was last announced on (Event::CutOutWantedBy), so only a change is announced again.
    cut_outs_told: BTreeSet<String>,
    /// The stream it draws in and how big each one is in the picture, as last announced (Event::PicturesUsed).
    used_told: (String, BTreeMap<String, f32>),
    /// Why a cut-out tile shows nothing, and whether a download would help; None while no such tile is on.
    cut_out_note: Option<String>,
    /// How the picture goes from one layout to the next when one is switched to.
    transition: Spec,
    /// The Auto director's switch, and what it has seen while it's on.
    director_on: bool,
    director: director::Director,
    /// The picture as it was when the director left its home layout, with edits that aren't in the saved one.
    left: Option<Layout>,
    /// The layout the editor has while the picture shows another: nobody sees it until "put-on".
    draft: Option<Layout>,
    /// Whether a layout clicked in the editor goes out right away.
    pick_shows: bool,
    /// The small pictures of the saved layouts in the editor.
    thumbs: std::cell::RefCell<crate::layout_thumbs::Thumbs>,
    /// What clicking around in the editor took away since it was opened, the last one at the end, for Undo.
    lost: Vec<Lost>,
    /// Every source there is, as the window knows them (Host::cameras).
    cameras: Vec<CameraInfo>,
}

impl Default for CompositePlugin {
    fn default() -> Self {
        CompositePlugin::new()
    }
}

impl CompositePlugin {
    pub fn new() -> CompositePlugin {
        CompositePlugin::with(no_pictures(), None)
    }

    /// With a reader for the background picture, and the virtual cameras to name the Telescope camera by.
    pub fn with(reader: PictureReader, outputs: Option<Arc<dyn Outputs>>) -> CompositePlugin {
        let camera_label = outputs.map_or_else(|| "Telescope".to_string(), |o| o.slot_label(0));
        let hub = Hub {
            on: false, target: None, main_frame: None, main_entered: None, composing: None, handed: None, last_picture_at: None, keep_until: None, fallback_key: None,
            compositor: Compositor::new(reader.clone()), shut: false, ticks: 0,
        };
        let shared = Arc::new(Shared { hub: Mutex::new(hub), gate: RwLock::new((false, None)), fed_at: AtomicU64::new(0), wake: Condvar::new(), store: Mutex::new(Arc::new(NoFrames)) });
        let mut plugin = CompositePlugin {
            on: false, layout: Layout::default(), layouts: Vec::new(), target: None, camera_size: None, canvas: (None, None), shared,
            clock: None, camera_label, note: String::new(), note_short: String::new(), brought: Vec::new(), note_kind: "status_dim", pending: false, held: None, reader, editor: None, window_hidden: false,
            max_zoom: crate::composite::DEFAULT_MAX_ZOOM, cut_outs_told: BTreeSet::new(), used_told: Default::default(), cut_out_note: None, transition: Spec::default(), director_on: false,
            director: director::Director::new(), left: None, draft: None, pick_shows: false, thumbs: Default::default(), lost: Vec::new(), cameras: Vec::new(),
        };
        plugin.prepare();
        plugin
    }

    // ── The picture ───────────────────────────────────────────────────

    /// The picture's size: the canvas size Setup asks for, else what the main camera opened at, else 1920x1080.
    pub fn size(&self) -> (u32, u32) {
        match self.canvas {
            (Some(w), Some(h)) if w > 0 && h > 0 => (w, h),
            _ => self.camera_size.unwrap_or(DEFAULT_SIZE),
        }
    }

    /// A tile as it is drawn: no zoom goes past the Max zoom setting. The layout keeps the zoom it was given, so raising Max zoom brings it back.
    fn capped(&self, tile: &Tile) -> Tile {
        Tile { zoom: tile.zoom.min(self.max_zoom), ..tile.clone() }
    }

    /// A layout as it is drawn.
    fn as_drawn(&self, layout: &Layout) -> Layout {
        Layout { tiles: layout.tiles.iter().map(|t| self.capped(t)).collect(), ..layout.clone() }
    }

    /// The layout that goes out as it is drawn.
    pub(crate) fn shown_layout(&self) -> Layout {
        self.as_drawn(&self.layout)
    }

    fn prepare(&mut self) {
        self.prepare_with(None);
    }

    /// prepare(), the picture going to the new layout the way `transition` says when there is one.
    fn prepare_with(&mut self, transition: Option<Spec>) {
        let size = self.size();
        let on = self.on;
        let shown = self.shown_layout();
        // A new background picture is read before the lock, which every frame going out waits for
        let wanted = if on { self.shared.hub().compositor.background_wanted(&shown, size) } else { None };
        let made = wanted.map(|kept| make_background(&self.reader, kept, &shown, size));
        let own_is_out = self.target.is_some() && self.shared.newest(self.target.as_deref()).is_some();
        let mut hub = self.shared.hub();
        if let Some(made) = made {
            hub.compositor.take_background(made);
        }
        // Off, nothing draws: the background (a canvas-sized picture) is only worked out while it's on
        if on {
            match transition {
                Some(spec) => hub.compositor.prepare_with(&shown, size, spec, monotonic_ns()),
                None => hub.compositor.prepare(&shown, size),
            }
            // a held fallback picture was drawn with the old layout, and the clock can't cache one from it before this plan is in
            hub.fallback_key = None;
            if !hub.on && own_is_out && self.target.as_ref().is_some_and(|t| !has_tile(&shown, t)) {
                hub.keep_until = Some(monotonic_ns() + KEEP_NS);
            }
        } else {
            hub.compositor = Compositor::new(self.reader.clone());
            (hub.last_picture_at, hub.keep_until) = (None, None);
        }
        hub.on = on;
        self.shared.set_gate(Some(on), None);
    }

    fn follow_camera(&mut self, host: &mut dyn Host) {
        self.canvas = host.canvas_size();
        let (target, size) = main_stream(host);
        if target != self.target {
            self.target = target.clone();
            let mut hub = self.shared.hub();
            hub.target = target.clone();
            self.shared.set_gate(None, Some(target.clone()));
            // another stream's frame isn't this one's
            (hub.main_frame, hub.handed, hub.fallback_key, hub.keep_until) = (None, None, None, None);
            // and neither is its stamp, which would hold back the new target's first stall redraw
            self.shared.fed_at.store(0, Ordering::Relaxed);
            drop(hub);
            if target.is_some() {
                self.wake_clock();
            }
        }
        if size.is_some() && size != self.camera_size {
            self.camera_size = size;
        }
        self.prepare();
        self.show(host);
    }

    fn wake_clock(&mut self) {
        if !self.on || self.shared.hub().shut {
            return;
        }
        if self.clock.is_none() {
            let shared = self.shared.clone();
            match std::thread::Builder::new().name("composite-clock".into()).spawn(move || shared.run_clock()) {
                Ok(handle) => self.clock = Some(handle),
                Err(e) => log::error!("The clock that draws the picture while its stream stalls didn't start: {e}"),
            }
        }
        self.shared.wake.notify_all();
    }

    // ── Layouts ───────────────────────────────────────────────────────

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// The picture as the editor has it now; the name says which saved layout it started from.
    pub fn set_layout(&mut self, host: &mut dyn Host, layout: Layout) {
        self.layout = layout;
        self.canvas = host.canvas_size();
        self.prepare();
        self.show(host);
        host.schedule_save();
    }

    /// set_layout() for switching to another layout (one picked, a preset, the Auto director): the picture goes there the way the
    /// transition says, where an edit in the editor takes effect at once.
    pub fn switch_layout(&mut self, host: &mut dyn Host, layout: Layout) {
        self.layout = layout;
        if self.draft.is_none() {
            self.let_go_of_tile();
        }
        self.canvas = host.canvas_size();
        let (reduced, off) = host.reduced_motion();
        self.prepare_with(Some(self.transition.for_motion(reduced, off)));
        self.show(host);
        host.schedule_save();
    }

    pub fn layouts(&self) -> &[Layout] {
        &self.layouts
    }

    pub fn names(&self) -> Vec<String> {
        self.layouts.iter().map(|l| l.name.clone()).collect()
    }

    pub fn pick(&mut self, host: &mut dyn Host, name: &str) -> bool {
        let Some(layout) = self.layouts.iter().find(|l| l.name == name).cloned() else { return false };
        self.switch_layout(host, layout);
        self.left = None;
        // a layout picked by hand is home for the director
        self.director.picked(monotonic_ns() as f64 / 1e9, name);
        self.bring_cameras(host);
        true
    }

    // ── Auto director ─────────────────────────────────────────────────

    const DIRECTOR_TIMER: &'static str = "director";
    const DIRECTOR_MS: u64 = 500;

    /// Whether the director is working: switched on, with the picture on and a layout to come home to.
    fn directing(&self) -> bool {
        self.on && self.director_on && self.layouts.len() >= 2
    }

    /// The streams with a recent frame, from the store.
    fn fresh_streams(&self) -> BTreeSet<String> {
        let now = monotonic_ns();
        self.shared.store().stream_pictures().into_iter().filter(|(_, p)| p.age(now) < STALE_NS).map(|(id, _)| id).collect()
    }

    /// Whether a layout can be drawn now: at least two of its streams are sending.
    fn drawable(layout: &Layout, fresh: &BTreeSet<String>) -> bool {
        layout.tiles.iter().filter(|t| fresh.contains(&t.source_id)).count() >= 2
    }

    /// The layout to come home to, as it was left.
    fn home_layout(&self) -> Option<&Layout> {
        let home = self.director.home();
        self.left.iter().chain(&self.layouts).find(|l| l.name == home)
    }

    /// Asks for people on every stream and the half second clock while it's working, gives them back when it isn't.
    fn sync_director(&mut self, host: &mut dyn Host) {
        let working = self.directing();
        host.want_people(NAME, working);
        if working {
            if self.director.home().is_empty() {
                // the layout in use is home, if it's a saved one
                let saved = self.saved_match();
                if !saved.is_empty() {
                    self.director.picked(monotonic_ns() as f64 / 1e9, &saved);
                }
            }
            host.schedule(Self::DIRECTOR_MS, Self::DIRECTOR_TIMER);
        } else {
            host.cancel_schedule(Self::DIRECTOR_TIMER);
            // a cut that is on is put back to the layout picked by hand, and the next time it starts from what is shown then
            let home = self.home_layout().filter(|_| self.director.is_away()).cloned();
            self.director.reset();
            self.left = None;
            if let Some(layout) = home {
                self.switch_layout(host, layout);
            }
        }
    }

    /// One look at what the streams show, at now (seconds): switches to a layout when the director says it's time.
    pub(crate) fn direct(&mut self, host: &mut dyn Host, now: f64) {
        // someone editing the picture that goes out is in charge of it
        if !self.directing() || (self.editor.is_some() && self.draft.is_none()) {
            return;
        }
        let fresh = self.fresh_streams();
        self.director.retain(&fresh);
        let was_away = self.director.is_away();
        let Some(name) = self.director.decide(now, &self.layouts, &|l| Self::drawable(l, &fresh)) else { return };
        let layout = if self.director.is_away() { self.layouts.iter().find(|l| l.name == name) } else { self.home_layout() }.cloned();
        // Held until it's home again, or picks another one
        self.left = if !self.director.is_away() { None } else if was_away { self.left.take() } else { Some(self.layout.clone()) };
        if let Some(layout) = layout {
            self.switch_layout(host, layout);
        }
    }

    fn hear_people(&mut self, host: &mut dyn Host, source_id: &str, people: &[Value]) {
        if !self.directing() {
            return;
        }
        let now = monotonic_ns() as f64 / 1e9;
        let fresh = self.fresh_streams();
        // hands count where the layout that would cut to this stream shows them
        let hands = self.director.layout_for(&self.layouts, source_id, &|l| Self::drawable(l, &fresh))
            .and_then(|l| l.tiles.iter().find(|t| t.source_id == source_id))
            .zip(self.shared.newest(Some(source_id)))
            .is_some_and(|(tile, picture)| {
                let (sw, sh) = (picture.metadata().width as f64, picture.metadata().height as f64);
                let (cw, ch) = self.size();
                let (x0, y0, x1, y1) = crate::composite::shown(tile, sw, sh, tile.w * cw as f64, tile.h * ch as f64);
                people.iter().filter_map(telescope_core::pose::Person::from_value).any(|p| {
                    ["left_wrist", "right_wrist"].iter().filter_map(|w| p.point(w, 0.5)).any(|(x, y)| (x0..=x1).contains(&(x * sw)) && (y0..=y1).contains(&(y * sh)))
                })
            });
        self.director.hear(now, source_id, hands);
        self.direct(host, now);
    }

    fn set_director(&mut self, host: &mut dyn Host, on: bool) {
        self.director_on = on;
        self.sync_director(host);
        self.show(host);
        host.schedule_save();
    }

    /// Save the picture as it is under name, replacing one of the same name; the name it got, "" for none.
    pub fn save_layout(&mut self, host: &mut dyn Host, name: &str) -> String {
        let name = clean_name(name);
        if name.is_empty() {
            return name;
        }
        let layout = Layout { name: name.clone(), ..self.edited().clone() };
        self.lost.retain(|l| l.layout.name != name);
        if let Some(at) = self.layouts.iter().position(|l| l.name == name) {
            self.layouts[at] = layout.clone();
            self.left.take_if(|l| l.name == name);
        } else if self.layouts.len() < MAX_LAYOUTS {
            self.layouts.push(layout.clone());
        } else {
            return String::new();
        }
        self.edit(host, layout);
        host.refresh_actions();
        name
    }

    pub fn rename_layout(&mut self, host: &mut dyn Host, old: &str, new: &str) {
        let new = clean_name(new);
        if new.is_empty() || new == old {
            return;
        }
        self.layouts.retain(|l| l.name != new);
        self.lost.retain(|l| l.layout.name != new);
        for l in self.layouts.iter_mut().chain(self.lost.iter_mut().map(|l| &mut l.layout)).chain(&mut self.left).chain(&mut self.draft).chain([&mut self.layout]).filter(|l| l.name == old) {
            l.name = new.clone();
        }
        self.director.rename_home(old, &new);
        self.show(host);
        host.refresh_actions();
        host.schedule_save();
        // Shortcuts for it hold its name, so they're told where it went
        host.emit(Event::Custom { name: telescope_core::event::LAYOUT_RENAMED.into(), data: json!({"old": old, "new": new}) });
    }

    /// A phone paired again under a new id keeps its tiles, in the picture and in every saved layout.
    fn follow_source(&mut self, host: &mut dyn Host, old: &str, new: &str) {
        for layout in self.layouts.iter_mut().chain(&mut self.left).chain(&mut self.draft).chain(self.lost.iter_mut().map(|l| &mut l.layout)).chain([&mut self.layout]) {
            // One layout can have the new entry in it already, and a stream is in a picture once
            if !layout.tiles.iter().any(|t| t.source_id == new) {
                layout.tiles.iter_mut().filter(|t| t.source_id == old).for_each(|t| t.source_id = new.to_string());
            }
        }
        self.brought.iter_mut().filter(|id| *id == old).for_each(|id| *id = new.to_string());
        self.prepare();
        self.show(host);
        host.schedule_save();
    }

    pub fn delete_layout(&mut self, host: &mut dyn Host, name: &str) {
        let Some(at) = self.layouts.iter().position(|l| l.name == name) else { return };
        let layout = self.layouts.remove(at);
        self.lost.push(Lost { layout, from: Some(at) });
        // the home layout is gone: the next one picked, or the one shown when it's looked at again, is home
        if self.director.home() == name {
            self.director.reset();
            self.left = None;
        }
        self.show(host);
        host.refresh_actions();
        host.schedule_save();
    }

    /// Undo in the list of layouts: the deleted one is back where it was, or the editor has the changes again.
    fn bring_back(&mut self, host: &mut dyn Host) {
        let Some(Lost { layout, from }) = self.lost.pop() else { return };
        if let Some(at) = from {
            if self.layouts.len() < MAX_LAYOUTS {
                self.layouts.insert(at.min(self.layouts.len()), layout);
            }
            return self.layouts_changed(host);
        }
        self.let_go_of_tile();
        let goes_out = !self.drafts() || self.layout.name == layout.name;
        if goes_out || self.draft.is_some() {
            self.lose_changes();
        }
        if goes_out {
            self.draft = None;
            return self.switch_layout(host, layout);
        }
        self.draft = Some(layout);
        self.show(host);
        host.schedule_save();
    }

    /// The editor is about to have something else: what isn't saved in it can be brought back.
    fn lose_changes(&mut self) {
        let layout = self.edited();
        let unsaved = if layout.name.is_empty() { !layout.tiles.is_empty() } else { self.names().contains(&layout.name) && self.saved_as(layout).is_empty() };
        if unsaved {
            let layout = layout.clone();
            self.lost.push(Lost { layout, from: None });
        }
    }

    /// Saves the layout in the editor once more under the next free name, and opens that one.
    fn copy_layout(&mut self, host: &mut dyn Host, name: &str) {
        let Some(at) = self.layouts.iter().position(|l| l.name == name) else { return };
        let names = self.names();
        let stem: String = name.chars().take(crate::composite::MAX_NAME - 3).collect();
        let Some(copy) = (2..100).map(|n| format!("{} {n}", stem.trim_end())).find(|n| !names.contains(n)) else { return };
        if !self.save_layout(host, &copy).is_empty() {
            self.move_layout(host, self.layouts.len() - 1, at + 1);
        }
    }

    /// Another place in the list for a layout, which the next and previous shortcuts go by.
    fn move_layout(&mut self, host: &mut dyn Host, from: usize, to: usize) {
        if from.max(to) < self.layouts.len() && from != to {
            let layout = self.layouts.remove(from);
            self.layouts.insert(to, layout);
            self.layouts_changed(host);
        }
    }

    fn layouts_changed(&mut self, host: &mut dyn Host) {
        self.show(host);
        host.refresh_actions();
        host.schedule_save();
    }

    /// The name of the saved layout the picture is now, or "" when it's been changed since.
    pub fn saved_match(&self) -> String {
        self.saved_as(&self.layout)
    }

    fn saved_as(&self, layout: &Layout) -> String {
        self.layouts.iter().find(|l| l.name == layout.name && same_arrangement(l, layout)).map_or_else(String::new, |l| l.name.clone())
    }

    // ── What the editor has and what goes out ─────────────────────────

    /// The layout in the editor: the one that goes out, unless a draft is.
    pub(crate) fn edited(&self) -> &Layout {
        self.draft.as_ref().unwrap_or(&self.layout)
    }

    /// The layout in the editor is this now. People see it at once, unless it's a draft.
    fn edit(&mut self, host: &mut dyn Host, layout: Layout) {
        if self.draft.is_none() {
            return self.set_layout(host, layout);
        }
        self.draft = Some(layout);
        self.show(host);
        host.schedule_save();
    }

    /// Whether the picture in the editor isn't the one people see.
    fn unseen(&self) -> bool {
        !self.on || self.draft.is_some()
    }

    /// Whether another layout opened in the editor stays there until it's put on.
    fn drafts(&self) -> bool {
        self.on && !self.pick_shows
    }

    /// A saved layout clicked in the editor.
    fn open_layout(&mut self, host: &mut dyn Host, name: &str) {
        self.let_go_of_tile();
        let changed = self.edited().name == name;
        // The one that goes out is only left, with its changes, unless it's the one clicked
        if self.draft.is_some() || !self.drafts() || self.layout.name == name {
            self.lose_changes();
        }
        if self.drafts() {
            // The one that goes out is edited as it is, and clicked again it's the saved one once more
            if self.layout.name != name {
                self.draft = self.layouts.iter().find(|l| l.name == name).cloned();
            } else if self.draft.take().is_none() && changed {
                self.pick(host, name);
            }
            self.show(host);
            host.schedule_save();
        } else {
            self.draft = None;
            self.pick(host, name);
        }
    }

    /// The layout in the editor goes out on the Telescope camera, with its cameras.
    fn put_on(&mut self, host: &mut dyn Host) {
        if self.edited().tiles.len() < 2 {
            return;
        }
        if let Some(layout) = self.draft.take() {
            let name = self.saved_as(&layout);
            if self.on {
                self.switch_layout(host, layout);
            } else {
                self.layout = layout;
            }
            self.left = None;
            if !name.is_empty() {
                self.director.picked(monotonic_ns() as f64 / 1e9, &name);
            }
        }
        if !self.on {
            self.set_on(host, true);
        }
        self.use_cameras(host);
    }

    /// Puts the cameras of the layout that aren't used yet in the picture, and says which. The window starts them next to a stream, as far as there's room.
    fn use_cameras(&self, host: &mut dyn Host) -> Vec<String> {
        let unused = self.layout_cameras(host, |c| !c.used);
        for id in &unused {
            host.use_in_picture(Some(id), true);
        }
        unused
    }

    fn layout_cameras(&self, host: &dyn Host, which: impl Fn(&CameraInfo) -> bool) -> Vec<String> {
        let cameras: Vec<String> = host.cameras().into_iter().filter(which).map(|c| c.id).collect();
        self.layout.tiles.iter().map(|t| t.source_id.clone()).filter(|id| cameras.contains(id)).collect()
    }

    /// The picture came on or got another layout with no window open for it: its cameras come along.
    fn bring_cameras(&mut self, host: &mut dyn Host) {
        if !self.on {
            return;
        }
        // One that didn't start before, like a phone that was off, is asked for again. The window leaves those alone that have a virtual camera
        for id in self.layout_cameras(host, |c| c.used && c.there && !c.running) {
            host.use_in_picture(Some(&id), true);
        }
        for id in self.use_cameras(host) {
            if !self.brought.contains(&id) {
                self.brought.push(id);
            }
        }
    }

    /// Something that brought cameras was undone: those the picture doesn't show any more leave it, but for the ones that were given a place since.
    fn give_back_cameras(&mut self, host: &mut dyn Host) {
        let placed: Vec<String> = host.cameras().into_iter().filter(|c| c.placed).map(|c| c.id).collect();
        self.brought.retain(|id| !placed.contains(id));
        let (keep, leave) = std::mem::take(&mut self.brought).into_iter().partition(|id| self.on && has_tile(&self.layout, id));
        self.brought = keep;
        let leave: Vec<String> = leave;
        for id in leave {
            host.use_in_picture(Some(&id), false);
        }
    }

    /// The picture was picked for the Telescope camera. The first time it starts from the camera that's there.
    fn picked_for_camera(&mut self, host: &mut dyn Host) {
        if self.edited().tiles.is_empty() {
            let first = self.target.clone().or_else(|| self.cameras.iter().find(|c| c.used).map(|c| c.id.clone()));
            if let Some(id) = first {
                let name = self.name_of(&id);
                let layout = Layout { tiles: vec![Tile::boxed(&id, &name, 0.0, 0.0, 1.0, 1.0)], ..self.edited().clone() };
                self.edit(host, layout);
            }
        }
        if self.pick_shows && !self.on {
            self.put_on(host);
        }
    }

    /// A source's name as the window has it, "" for one it doesn't know.
    fn name_of(&self, source_id: &str) -> String {
        self.cameras.iter().find(|c| c.id == source_id).map_or_else(String::new, |c| c.name.clone())
    }

    /// What the Cameras window and the main window hear about the picture.
    fn picture_now(&self) -> PictureNow {
        PictureNow {
            on: self.on, cameras: self.layout.tiles.iter().map(|t| (t.source_id.clone(), t.name.clone())).collect(), layouts: self.names(),
            layout: self.saved_match(), unseen: self.unseen(), can_show: self.edited().tiles.len() >= 2,
        }
    }

    // ── Card ──────────────────────────────────────────────────────────

    fn card_props(&self) -> Value {
        json!({
            "cut-out-text": self.cut_out_note.as_deref().unwrap_or_default(),
            "status": self.note_short,
            "status-kind": self.note_kind,
            "status-detail": self.note,
        })
    }

    /// The editor's Switching layouts card.
    fn switching_props(&self) -> Value {
        json!({
            "director": self.director_on,
            "director-enabled": self.layouts.len() >= 2 || self.director_on,
            "director-detail": tr(DIRECTOR_TIP),
            "pick-shows": self.pick_shows,
            "transition-items": TransitionKind::ALL.iter().map(|k| kind_name(*k)).collect::<Vec<_>>(),
            "transition-current": TransitionKind::ALL.iter().position(|k| *k == self.transition.kind).unwrap_or(0),
            "ease-items": Ease::ALL.iter().map(|e| ease_name(*e)).collect::<Vec<_>>(),
            "ease-current": Ease::ALL.iter().position(|e| *e == self.transition.ease).unwrap_or(0),
            "transition-ms": self.transition.ms,
            "transition-ms-text": format!("{} ms", self.transition.ms),
            "transition-shown": self.transition.kind != TransitionKind::Cut,
        })
    }

    /// The tiles with Cut out on that anybody sees: those that go out, and those in the open editor.
    fn cut_out_tiles(&self) -> Vec<&Tile> {
        let out = self.on.then_some(&self.layout);
        let edited = self.editor.is_some().then(|| self.edited());
        out.into_iter().chain(edited).flat_map(|l| &l.tiles).filter(|t| t.cut_out).collect()
    }

    fn cut_outs(&self) -> BTreeSet<String> {
        self.cut_out_tiles().into_iter().map(|t| t.source_id.clone()).collect()
    }

    const CUT_OUT_TIMER: &'static str = "cut-outs";
    const CUT_OUT_CHECK_MS: u64 = 200;

    /// Tells whoever cuts people out which streams want it: what changed since last time, or every one again for a plugin that missed it.
    /// A tile a transition is still drawing keeps its cut-out until the transition ends, which a timer looks for.
    fn tell_cut_outs(&mut self, host: &mut dyn Host, again: bool) {
        let mut want = self.cut_outs();
        let leaving = if self.on { self.shared.hub().compositor.leaving_cut_outs() } else { BTreeSet::new() };
        if leaving.is_empty() {
            host.cancel_schedule(Self::CUT_OUT_TIMER);
        } else {
            host.schedule(Self::CUT_OUT_CHECK_MS, Self::CUT_OUT_TIMER);
            want.extend(leaving);
        }
        let off: Vec<String> = self.cut_outs_told.difference(&want).cloned().collect();
        let on: Vec<String> = want.iter().filter(|s| again || !self.cut_outs_told.contains(*s)).cloned().collect();
        self.cut_outs_told = want;
        for source_id in off {
            host.emit(Event::CutOutWantedBy { owner: NAME.into(), source_id: source_id.clone(), on: false });
            host.emit(Event::CutOutWanted { source_id, on: false });
        }
        for source_id in on {
            host.emit(Event::CutOutWantedBy { owner: NAME.into(), source_id: source_id.clone(), on: true });
            host.emit(Event::CutOutWanted { source_id, on: true });
        }
    }

    const CUT_OUT_NOTE_TIMER: &'static str = "cut-out-note";
    const CUT_OUT_NOTE_MS: u64 = 1000;

    /// Why this tile has no cut-out, "" when it has.
    fn cut_out_problem(&self, host: &dyn Host, tile: &Tile, frames: &Frames) -> String {
        match frames.get(&tile.source_id) {
            Some((frame, _)) if frame.alpha().is_none() && host.has_plugin("background") => tr("{camera} has an effect on that doesn't work with Cut out.").field("camera", &tile.name),
            Some((frame, _)) if frame.alpha().is_none() => tr("Cut out needs the Background or Chroma key plugin."),
            _ => String::new(),
        }
    }

    /// Looks once a second whether a cut-out tile stays empty, while there is one: nothing else says when a stream's frames start or stop having a cut-out.
    fn watch_cut_outs(&mut self, host: &mut dyn Host) {
        if !self.cut_out_tiles().iter().any(|t| host.is_streaming_from(Some(&t.source_id))) {
            if self.cut_out_note.take().is_some() {
                host.cancel_schedule(Self::CUT_OUT_NOTE_TIMER);
            }
        } else if self.cut_out_note.is_none() {
            // The first look comes after a second, which the cut-out has to arrive
            self.cut_out_note = Some(Default::default());
            host.schedule(Self::CUT_OUT_NOTE_MS, Self::CUT_OUT_NOTE_TIMER);
        }
    }

    fn note_cut_outs(&mut self, host: &mut dyn Host) {
        let Some(before) = self.cut_out_note.clone() else { return };
        host.schedule(Self::CUT_OUT_NOTE_MS, Self::CUT_OUT_NOTE_TIMER);
        let cut_out = self.cut_out_tiles().into_iter().filter(|t| host.is_streaming_from(Some(&t.source_id)));
        let frames = {
            let hub = self.shared.hub();
            let main = hub.main_frame.as_ref().map(|(picture, _)| picture.metadata().clone());
            self.shared.pictures(&hub, main.as_ref(), monotonic_ns()).0
        };
        let note = cut_out.map(|t| self.cut_out_problem(host, t, &frames)).find(|text| !text.is_empty()).unwrap_or_default();
        if note != before {
            self.cut_out_note = Some(note);
            host.set_ui_props("card", &self.card_props());
            self.show_editor(host);
        }
    }

    fn show(&mut self, host: &mut dyn Host) {
        self.tell_cut_outs(host, false);
        self.watch_cut_outs(host);
        let live = self.layout.tiles.iter().filter(|t| host.is_streaming_from(Some(&t.source_id))).map(Tile::counts).sum::<usize>();
        // the stream it draws on sends the picture of several, not one camera's view
        let laid_out = |t: &&str| live >= 2 || (!self.layout.tiles.is_empty() && !has_tile(&self.layout, t));
        let drawn_on = self.target.clone().filter(|_| self.on).filter(|t| laid_out(&t.as_str()));
        host.preview_composited(NAME, drawn_on.as_deref());
        self.tell_used(host, drawn_on);
        let camera = self.camera_label.as_str();
        self.note = if !self.on {
            String::new()
        } else if self.layout.tiles.is_empty() {
            tr("Nothing's in the picture yet.")
        } else if live < 2 {
            tr("Active once two streams are running.")
        } else if self.target.is_none() {
            tr("Set to output on {camera} but no stream is running there.").field("camera", camera)
        } else if self.shared.newest(self.target.as_deref()).is_none() {
            tr("Will output on {camera} once the stream there sends a picture.").field("camera", camera)
        } else {
            tr("Outputting on {camera}.").field("camera", camera)
        };
        (self.note_short, self.note_kind) = if !self.on {
            (String::new(), "status_dim")
        } else if self.layout.tiles.is_empty() {
            (tr("Nothing in it"), "status_dim")
        } else if live < 2 {
            (tr("Two streams required"), "status_warn")
        } else if self.target.is_none() || self.shared.newest(self.target.as_deref()).is_none() {
            (tr("Not going out"), "status_warn")
        } else {
            (tr("Going out"), "status_ok")
        };
        host.set_ui_props("card", &self.card_props());
        host.show_picture(&self.picture_now());
        self.sync_director(host);
        self.show_editor(host);
    }

    /// Says how big each stream is in the picture, whenever that changed (Event::PicturesUsed).
    fn tell_used(&mut self, host: &mut dyn Host, into: Option<String>) {
        let mut shares = BTreeMap::new();
        for tile in self.layout.tiles.iter().filter(|_| into.is_some()) {
            let share = shares.entry(tile.source_id.clone()).or_insert(0.0f32);
            *share = share.max(tile.share());
        }
        let used = (into.unwrap_or_default(), shares);
        if used != self.used_told {
            self.used_told = used.clone();
            host.emit(Event::PicturesUsed { owner: NAME.into(), into: used.0, shares: used.1 });
        }
    }

    /// A reader of how the last picture's time split up (scaling, drawing, canvas setup) and whether a transition was playing, for the speed tests.
    pub fn render_times(&self) -> impl Fn() -> (crate::compositor::RenderTimes, bool) + Send + Sync + 'static {
        let shared = self.shared.clone();
        move || {
            let hub = shared.hub();
            (hub.compositor.last_times(), hub.compositor.has_transition())
        }
    }

    /// draw_stalled at now (monotonic nanoseconds): what the clock does while the target stream stalls.
    pub fn draw_stalled(&self, now: u64) -> bool {
        self.shared.draw_stalled(now)
    }

    fn catch_up(&mut self, host: &mut dyn Host) {
        if self.pending {
            self.pending = false;
            if self.canvas != host.canvas_size() {
                self.canvas = host.canvas_size();
                self.prepare();
            }
            self.wake_clock();
            self.show(host);
            host.refresh_actions();
        }
    }

    fn set_on(&mut self, host: &mut dyn Host, on: bool) {
        self.on = on;
        self.prepare();
        self.wake_clock();
        self.show(host);
        host.schedule_save();
    }

    /// The picture's look and whether it's on, from settings or a preset (the saved layouts aside).
    fn apply(&mut self, cfg: &Value) {
        self.take(cfg, false);
        self.prepare();
        self.wake_clock();
    }

    /// apply_preset() without its cameras.
    fn take_preset(&mut self, host: &mut dyn Host, cfg: &Value) {
        self.catch_up(host);
        self.canvas = host.canvas_size();
        if let Some(shows) = cfg.get("pick_shows").and_then(Value::as_bool) {
            self.pick_shows = shows;
        }
        // Home stays the same too, or the director would never leave a layout it had cut to
        let current = cfg.get("layout").is_none().then(|| (self.layout.clone(), std::mem::take(&mut self.director), self.left.take()));
        self.take(cfg, true);
        if let Some(current) = current {
            (self.layout, self.director, self.left) = current;
            self.prepare();
        } else {
            // a preset that brings another layout goes there the way a switch does
            if self.draft.is_none() {
                self.let_go_of_tile();
            }
            let (reduced, off) = host.reduced_motion();
            self.prepare_with(Some(self.transition.for_motion(reduced, off)));
        }
        self.wake_clock();
        self.show(host);
    }

    /// The settings of cfg, without drawing anything yet. A preset saved before transitions had none and leaves the card's alone.
    fn take(&mut self, cfg: &Value, keep_transition: bool) {
        self.layout = cfg.get("layout").and_then(clean_layout).unwrap_or_default();
        self.on = cfg.get("on") == Some(&Value::Bool(true));
        self.director_on = cfg.get("director") == Some(&Value::Bool(true));
        // another picture is home from here on
        self.director.reset();
        self.left = None;
        if !(keep_transition && cfg.get("transition").is_none()) {
            self.transition = Spec::clean(cfg.get("transition"));
        }
    }
}

impl Plugin for CompositePlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Several cameras in one picture").into(),
            about: n_("Put the streams you run side by side or inside each other on one virtual camera.").into(),
            category: "streaming".into(),
            icon: "layout".into(),
            frame_stage: FrameStage::Combine,
            optional: true,
            // a preset can be a scene: "face big, desk small" for talking, side by side for a demo
            in_presets: true,
            presets_for_all: true,
            // it's about the Telescope camera's stream, whichever one the panels show
            follows_focus: false,
            all_cameras: n_("Made from the cameras in the layout and sent out on Telescope, whichever camera you're viewing.").into(),
            ..Default::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        *self.shared.store.lock().unwrap_or_else(|e| e.into_inner()) = host.frames();
        self.canvas = host.canvas_size();
        self.cameras = host.cameras();
        self.prepare();
        self.show(host);
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        // forgetting what was told makes catch_up's show, or the call after it, say it all again
        self.cut_outs_told.clear();
        self.catch_up(host);
        self.tell_cut_outs(host, false);
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        for source_id in std::mem::take(&mut self.cut_outs_told) {
            host.emit(Event::CutOutWantedBy { owner: NAME.into(), source_id: source_id.clone(), on: false });
            host.emit(Event::CutOutWanted { source_id, on: false });
        }
        self.tell_used(host, None);
        host.cancel_schedule(Self::CUT_OUT_TIMER);
        host.cancel_schedule(Self::CUT_OUT_NOTE_TIMER);
        host.want_people(NAME, false);
        self.shared.hub().shut = true;
        self.shared.wake.notify_all();
        // so no picture goes out after quitting
        if let Some(clock) = self.clock.take() {
            let _ = clock.join();
        }
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.catch_up(host);
        match event {
            Event::MaxZoomChanged { max_zoom } => {
                self.max_zoom = (*max_zoom as f64).max(1.0);
                self.canvas = host.canvas_size();
                self.prepare();
                self.show(host);
            }
            Event::PeopleSeen { source_id, people } => self.hear_people(host, source_id, people),
            Event::TimerFired { owner, token } if owner == NAME && token == Self::DIRECTOR_TIMER => {
                self.direct(host, monotonic_ns() as f64 / 1e9);
                self.sync_director(host);
            }
            Event::TimerFired { owner, token } if owner == NAME && token == Self::CUT_OUT_TIMER => self.tell_cut_outs(host, false),
            Event::TimerFired { owner, token } if owner == NAME && token == Self::CUT_OUT_NOTE_TIMER => self.note_cut_outs(host),
            Event::StreamsChanged { .. } => self.follow_camera(host),
            Event::Custom { name, data } if name == telescope_core::event::SOURCE_MOVED => {
                if let (Some(old), Some(new)) = (data["old"].as_str(), data["new"].as_str()) {
                    self.follow_source(host, old, new);
                }
            }
            Event::Custom { name, .. } if name == CAMERAS_CHANGED => {
                self.cameras = host.cameras();
                self.show_editor(host);
            }
            Event::SourceShown { .. } => self.tell_cut_outs(host, true),
            Event::CameraOpened { slot: 0, .. } => self.follow_camera(host),
            Event::TimerFired { owner, token } if owner == NAME && token == Self::EDITOR_TIMER => self.editor_timer(host),
            Event::WindowShown { shown } => self.editor_seen(host, *shown),
            Event::RequestDone { request, ok, data, .. } => {
                self.editor_picked(host, *request, *ok, data);
            }
            _ => {}
        }
    }

    /// The stream that is about to take the Telescope camera is known before its first picture goes there.
    fn on_stream_starting(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
        self.follow_camera(host);
    }

    fn on_stream_start(&mut self, host: &mut dyn Host, _stream: &StreamInfo) {
        self.catch_up(host);
        self.follow_camera(host);
    }

    fn on_stream_stop(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
        self.follow_camera(host);
    }

    fn card(&mut self) -> Option<CardSpec> {
        Some(CardSpec { ui: UiSpec { source: SlintSource::Text(UI.into()), component: "CompositeCard".into(), props: self.card_props() }, region: "left".into() })
    }

    fn joined_picture(&mut self) -> Option<PictureSpec> {
        let shared = self.shared.clone();
        Some(PictureSpec {
            id: editor::WINDOW.into(), ui: self.editor_spec(), short: tr("One picture"), icon: "layout".into(),
            own: Arc::new(move || shared.own_picture()),
        })
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        self.catch_up(host);
        if event.ui == editor::WINDOW {
            self.editor_ui(host, event);
        } else if event.ui == "card" && event.callback == "edit-clicked" {
            host.open_picture();
        }
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let group = tr("One picture");
        let options: Vec<(String, String)> = self.names().into_iter().map(|n| (n.clone(), n)).collect();
        let options: Vec<(&str, String)> = options.iter().map(|(v, s)| (v.as_str(), s.clone())).collect();
        let mut layout = actions::choice_action("composite.layout", &tr("Picture layout"), &group, "", &options);
        // A shortcut names its layout before the saved ones are loaded, and one that's deleted
        layout.params.iter_mut().filter(|p| p["name"] == "option").for_each(|p| p["dynamic"] = json!(true));
        vec![actions::toggle_action("composite.on", &tr("One picture"), &group, "", &[]), layout]
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        self.catch_up(host);
        match id {
            "composite.on" => {
                let want = actions::toggle_wanted(params, self.on, &mut self.held);
                if want != self.on {
                    self.set_on(host, want);
                    self.bring_cameras(host);
                }
                Some(actions::toggle_text(&tr("One picture"), want))
            }
            "composite.layout" => {
                let names = self.names();
                let options: Vec<Choice> = names.iter().map(|n| Choice { value: n, shown: n, enabled: true }).collect();
                let matched = self.saved_match();
                let current = names.iter().position(|n| *n == matched);
                let (target, pick) = actions::choice_target(params, &options, current, true)?;
                let name = names[target].clone();
                // choosing the layout the director cut to is a pick by hand too
                if pick || self.director.is_away() {
                    self.pick(host, &name);
                }
                Some(tr("{label}: {value}").field("label", tr("Picture layout")).field("value", &name))
            }
            _ => None,
        }
    }

    fn why_not(&mut self, _host: &mut dyn Host, id: &str, _params: &Value) -> Option<String> {
        (id == "composite.layout" && self.names().is_empty()).then(|| tr("There are no saved layouts yet"))
    }

    fn release_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) {
        if id != "composite.on" {
            return;
        }
        if let Some(before) = actions::hold_released(params, &mut self.held) {
            if before != self.on {
                self.set_on(host, before);
                self.give_back_cameras(host);
            }
        }
    }

    fn frame_step(&mut self) -> Option<FrameStep> {
        // the settings are the app's, not the stream's, so it stays live behind the panels too
        Some(FrameStep::Cpu(Box::new(CompositeStep(self.shared.clone()))))
    }

    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        use telescope_core::settings::SettingSpec;
        let kinds: Vec<(&str, &str)> = TransitionKind::ALL.iter().map(|k| (k.id(), k.id())).collect();
        let eases: Vec<(&str, &str)> = Ease::ALL.iter().map(|e| (e.id(), e.id())).collect();
        let d = Spec::default();
        vec![
            SettingSpec::switch("on", "Whether the streams are put into one picture", false),
            SettingSpec::choice("transition.kind", "How the picture goes to another layout: cut, crossfade, slide, push, zoom, wipe, iris, blinds, curtain, pixelate, dissolve, or glide, shuffle and bounce (tiles travel to their new places)", &kinds, d.kind.id()),
            SettingSpec::number("transition.ms", "How long that takes", f64::from(crate::transition::MIN_MS), f64::from(crate::transition::MAX_MS), 0, f64::from(d.ms)).unit("ms"),
            SettingSpec::choice("transition.ease", "How it eases: springy, smooth, bouncy or even", &eases, d.ease.id()),
            SettingSpec::switch("pick_shows", "Whether a layout clicked in the editor goes out right away", false),
        ]
    }

    fn get_config(&self) -> Value {
        // a layout the director cut to isn't what's saved: the one picked by hand is
        let manual = self.home_layout().filter(|_| self.director.is_away()).unwrap_or(&self.layout);
        let mut cfg = json!({"on": self.on, "layout": layout_dict(manual), "layouts": self.layouts.iter().map(layout_dict).collect::<Vec<_>>(), "transition": self.transition.dict(), "pick_shows": self.pick_shows});
        // only written while it's on, so settings that never used it read as they always did
        if self.director_on {
            cfg["director"] = json!(true);
        }
        if let Some(draft) = &self.draft {
            cfg["draft"] = layout_dict(draft);
        }
        cfg
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.layouts = clean_layouts(cfg.get("layouts").unwrap_or(&Value::Null));
        self.pick_shows = cfg.get("pick_shows") == Some(&Value::Bool(true));
        self.draft = cfg.get("draft").and_then(clean_layout);
        self.lost.clear();
        self.apply(cfg);
        self.pending = true;
        Ok(())
    }

    /// A preset saves whether the picture is on and how it looks, not the saved layouts (which it never brings back, and a copy of them would only go out of date)
    /// nor what's about the editor.
    fn preset_config(&self) -> Value {
        let mut cfg = self.get_config();
        if let Value::Object(map) = &mut cfg {
            map.retain(|k, _| !["layouts", "draft", "pick_shows"].contains(&k.as_str()));
        }
        cfg
    }

    /// A preset that leaves the layout alone goes on doing so.
    fn preset_update(&self, saved: &Value) -> Value {
        let mut cfg = self.preset_config();
        if let (None, Some(map)) = (saved.get("layout"), cfg.as_object_mut()) {
            map.shift_remove("layout");
        }
        cfg
    }

    fn preset_words(&self, saved: &Value) -> String {
        let state = telescope_core::settings::on_words(saved);
        match saved["layout"]["name"].as_str().filter(|name| saved["on"] == true && !name.is_empty()) {
            Some(name) => format!("{state}, {name}"),
            None => state,
        }
    }

    /// A preset brings back whether the picture is on and how it looks, with the cameras in it, and leaves the saved layouts alone. One saved without a layout
    /// leaves the current one and brings no camera.
    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        let before = (self.on, self.layout.clone());
        self.take_preset(host, cfg);
        // One setting changed by a tool comes with all the others, the saved layouts too, and brings nothing unless the picture is another one now
        let brings = cfg.get("layouts").is_none() || before != (self.on, self.layout.clone());
        if brings && cfg.get("layout").is_some() {
            self.bring_cameras(host);
        }
        Ok(())
    }

    fn put_back(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.take_preset(host, cfg);
        self.give_back_cameras(host);
        Ok(())
    }
    fn diagnostics(&self) -> Vec<(String, String)> {
        if !self.on {
            return vec![("One picture".into(), "off".into())];
        }
        let drawing = self.shared.hub().last_picture_at.is_some_and(|at| monotonic_ns().saturating_sub(at) < 1_000_000_000);
        vec![("One picture".into(), format!("on, {} streams, {}", self.layout.tiles.len(), if drawing { "drawing" } else { "waiting" }))]
    }
}

#[cfg(test)]
#[path = "composite_plugin_tests.rs"]
mod tests;
