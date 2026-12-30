//! The window's side of the stream flow: sources by
//! id, workers, the status bar and tiles, and what phones' threads report back.

use telescope_core::i18n::Fields;
use crate::cameras::look_fields;
use crate::session::{Source, SourceRef, Worker};
use crate::sources::{limited_by_camera, on_alive, on_camera_check, on_phone_state, recovery_probed, show_heat, start_action, Answer, PhoneKind, PlanNow, PluginKind, Report, Run, SourceHost, StreamPlan};
use crate::stream_flow::{FlowHost, Hook, Later, StreamFlow, ENDED_BY_ITSELF, PHONE_GONE, QUITTING, SOURCE_GONE};
use crate::texts::fill;
use crate::window::{with_window, Window};
use crate::worker::{Running, StreamWorker, VideoWorker, WorkerEvent, WorkerMaker, WorkerSetup};
use serde_json::Value;
use slint::{ComponentHandle, ModelRc, VecModel};
use slint_interpreter::{Struct, Value as SValue};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telescope_core::colour::Baked;
use telescope_core::event::Event;
use telescope_core::i18n::tr;
use telescope_core::joined::SourceLook;
use telescope_core::media::FrameSlot;
use telescope_core::py::truthy;
use telescope_core::source::{Mends, RouteSpec, StreamSource, Trouble};
use telescope_core::ui::{Issue, IssueAction, IssueDoes, Until};

/// How long a stream going behind the panels waits for its LUT, which no later refresh brings it.
const COLOUR_SETTLE: Duration = Duration::from_secs(1);

/// How long a phone gets to reopen its camera at a new size: a camera reopen and a possible brief reconnect.
const RESOLUTION_WAIT: Duration = Duration::from_secs(8);
/// How long the status bar stays red after a size that didn't land.
const RESOLUTION_FAILED_SHOWN: Duration = Duration::from_secs(4);

/// A running worker as the flow sees it.
pub struct ShellWorker {
    pub id: u64,
    pub inner: Arc<dyn VideoWorker>,
    live: Cell<bool>,
    /// True while this stream is the one the preview draws, so only its frames wake the UI thread.
    wake_active: Arc<std::sync::atomic::AtomicBool>,
    /// The panels moved: its frame steps are taken again once the flow's call is through.
    steps_due: Cell<bool>,
    /// The plugins' packet step makers, shared with Streams: set_packets hands the tap those of the owners it's given.
    makers: Rc<RefCell<BTreeMap<String, crate::shell::PacketMakers>>>,
    /// The LUT it was given last.
    lut: RefCell<Option<Arc<Baked>>>,
}

impl Worker for ShellWorker {
    fn set_pipeline(&self, live: bool) {
        self.live.set(live);
        // A stream left behind already has its steps (freeze_steps); the one the panels show takes theirs as they are
        self.steps_due.set(live);
    }
    fn set_packets(&self, owners: &[String]) -> bool {
        let Some(tap) = self.inner.tap() else { return false };
        let makers = self.makers.borrow();
        let mine = self.inner.source_id().and_then(|id| makers.get(id)).map_or(&[][..], |makers| &makers.0);
        tap.set(owners.iter().filter_map(|o| mine.iter().find(|(m, _)| m == o).cloned()).collect())
    }
    fn parked(&self) -> bool {
        self.inner.parked()
    }
    fn set_parked(&self, parked: bool) {
        self.inner.set_parked(parked);
    }
    fn move_to(&self, slot: u32, canvas: (Option<u32>, Option<u32>), label: &str) {
        self.inner.move_to(slot, canvas, label);
    }
    fn failed_tries(&self) -> u32 {
        self.inner.failed_tries()
    }
}

/// The picture on a stream's tile, in logical pixels.
const THUMB: (f32, f32) = (128.0, 72.0);

/// Tells the plugin that asked for a photo that its files came after all.
fn late_photos(posts: Arc<crate::shell::Posts>) -> Box<dyn Fn(&str, Value) + Send> {
    Box::new(move |owner, mut data| {
        data["state"] = "late".into();
        posts.push_event(owner, Event::RequestProgress { request: telescope_core::host::RequestId(0), data });
    })
}

/// Everything the window keeps about streams.
#[derive(Default)]
pub struct Streams {
    pub flow: RefCell<StreamFlow>,
    sources: RefCell<BTreeMap<String, SourceRef>>,
    /// Sources plugins offer (HostSources), by id.
    pub plugin_sources: RefCell<BTreeMap<String, crate::sources::SharedSource>>,
    /// The ids waiting for the extra cameras while they're set up, and the question about them.
    pub(crate) slots: crate::extra_cameras::SlotSetup,
    workers: RefCell<Vec<Rc<ShellWorker>>>,
    next_worker: Cell<u64>,
    later: RefCell<Vec<Later>>,
    /// Whether the idle Start button was last shown for a camera that's off.
    idle_camera_off: Cell<bool>,
    reconnecting: RefCell<Option<(slint::Timer, String, Cell<u32>)>>,
    /// How every stream was doing when the plugins were last told.
    states: RefCell<Vec<telescope_core::event::StreamState>>,
    /// By source: the session whose phone was asked for photos it still has, and whether that stream is still up.
    left_photos: RefCell<std::collections::HashMap<String, (u64, Arc<std::sync::atomic::AtomicBool>)>>,
    /// The last streams summary the log got, so it says it again only when it changes.
    streams_logged: RefCell<String>,
    /// Takes the red off the frame rate again after a size that didn't land.
    fps_tone_timer: slint::Timer,
    /// By source: how long a resolution change may take before the status bar says it didn't land.
    resolution_timers: RefCell<std::collections::HashMap<String, slint::Timer>>,
    /// The packet steps plugins asked for, by source.
    pub(crate) packet_makers: Rc<RefCell<BTreeMap<String, crate::shell::PacketMakers>>>,
    /// What each phone's stream was told about H.265.
    pub(crate) h265: RefCell<crate::h265::Streams>,
    /// Starts workers in place of StreamWorker (tests).
    pub maker: RefCell<Option<WorkerMaker>>,
    /// Each tile's picture by source, with the number of the frame it's from.
    thumbs: RefCell<std::collections::HashMap<String, (slint::Image, u64)>>,
    /// The tiles' pictures, row by row as in `tiles`.
    pub(crate) tile_thumbs: Rc<VecModel<SValue>>,
    /// The id of each row of `tile_thumbs`.
    tile_ids: RefCell<Vec<String>>,
    /// By source: the number of the newest frame handed to the thumbnail thread, so one isn't handed over twice.
    thumb_asked: RefCell<std::collections::HashMap<String, u64>>,
    /// By source: which run of that id its thumbnails belong to, so a late picture from a stopped stream never lands on a new one.
    thumb_runs: RefCell<std::collections::HashMap<String, u64>>,
    /// Counts the runs handed out.
    thumb_run_count: Cell<u64>,
    /// Set when the thumbnail thread couldn't be started, so it isn't tried and warned about every tick.
    thumb_failed: Cell<bool>,
    /// Scales the frames for the tiles (started with the first tile that shows).
    thumb_worker: RefCell<Option<ThumbWorker>>,
    /// Whether a wake for a new frame is waiting on the event loop (WakingSlot): a frame that comes meanwhile adds none.
    pub(crate) frame_wake: Arc<std::sync::atomic::AtomicBool>,
    /// Set while nothing shows a preview (window hidden or minimised, no pop-out): frames then ask the window for no wake.
    pub(crate) frame_unwanted: Arc<std::sync::atomic::AtomicBool>,
    /// How many ended workers have stopped and let go of their stream's state, for a test to wait for before it checks what they left.
    pub cleaned: Arc<std::sync::atomic::AtomicU32>,
}

impl Streams {
    /// The owners of the packet steps on this source's stream.
    pub(crate) fn packet_steps(&self, source_id: &str) -> Vec<String> {
        self.packet_makers.borrow().get(source_id).map(crate::shell::PacketMakers::owners).unwrap_or_default()
    }

    pub fn new() -> Streams {
        Streams { flow: RefCell::new(StreamFlow::new()), ..Streams::default() }
    }

    /// The last small picture of a source's stream.
    pub(crate) fn thumb(&self, id: &str) -> Option<slint::Image> {
        self.thumbs.borrow().get(id).map(|(image, _)| image.clone())
    }
}

/// Makes the tiles' pictures on a thread of its own, so a tile never waits on the scaler or the graphics card behind it. The UI
/// thread hands it each stream's newest frame (`ask`) and takes the pictures that come back (`take`); the thread owns the scaler
/// and nothing else of the window's.
struct ThumbWorker {
    shared: Arc<ThumbShared>,
}

#[derive(Default)]
struct ThumbShared {
    /// Filled by the UI thread, emptied by the worker: the frame waiting for each stream, a newer one replacing it.
    waiting: Mutex<ThumbWaiting>,
    asked: std::sync::Condvar,
    /// Filled by the worker, emptied by the UI thread: each stream's newest finished picture and the number of the frame it's from.
    finished: Mutex<std::collections::HashMap<String, (slint::SharedPixelBuffer<slint::Rgba8Pixel>, u64, u64)>>,
}

#[derive(Default)]
struct ThumbWaiting {
    frames: std::collections::HashMap<String, ThumbJob>,
    /// Set once no more pictures are wanted: the thread keeps the end of the process waiting with it until its scaler is gone too.
    closed: Option<telescope_core::busy::Held>,
}

struct ThumbJob {
    /// The picture as the slot keeps it: this thread lands it if it is still on the card, so the window's never does.
    picture: telescope_core::media::PipelineFrame,
    number: u64,
    /// The run of the stream's id the frame is from.
    run: u64,
    size: (u32, u32),
}

impl ThumbWorker {
    /// Starts the thread; `done` is called from it whenever pictures are ready to take.
    fn start(mut scaler: Box<dyn telescope_core::media::Scaler>, done: impl Fn() + Send + 'static) -> Option<ThumbWorker> {
        let shared = Arc::new(ThumbShared::default());
        let work = shared.clone();
        let spawned = std::thread::Builder::new().name("thumbnails".into()).spawn(move || loop {
            let (batch, _card) = {
                let mut waiting = work.waiting.lock().unwrap_or_else(|e| e.into_inner());
                while waiting.frames.is_empty() && waiting.closed.is_none() {
                    waiting = work.asked.wait(waiting).unwrap_or_else(|e| e.into_inner());
                }
                if let Some(card) = waiting.closed.take() {
                    let left = std::mem::take(&mut waiting.frames);
                    drop(waiting);
                    drop((left, scaler));
                    drop(card);
                    return;
                }
                // Held before the lock goes, so the end of the process can't come in between
                (std::mem::take(&mut waiting.frames), telescope_core::busy::CARD.hold())
            };
            let mut made = false;
            for (id, job) in batch {
                if work.waiting.lock().unwrap_or_else(|e| e.into_inner()).closed.is_some() {
                    break;
                }
                let (w, h) = job.size;
                let mut buffer = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w, h);
                // A scaler that panics costs that one picture, not every tile's updates from then on
                let scaled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| scaler.rgba_picture_into(&job.picture, w, h, buffer.make_mut_bytes())));
                match scaled {
                    Ok(true) => {
                        work.finished.lock().unwrap_or_else(|e| e.into_inner()).insert(id, (buffer, job.number, job.run));
                        made = true;
                    }
                    Ok(false) => {}
                    Err(_) => log::warn!("The stream tiles' scaler panicked; skipping that picture"),
                }
            }
            if made {
                done();
            }
        });
        match spawned {
            Ok(_) => Some(ThumbWorker { shared }),
            Err(e) => {
                log::warn!("The stream tiles have no thread for their pictures: {e}");
                None
            }
        }
    }

    fn ask(&self, id: String, job: ThumbJob) {
        self.shared.waiting.lock().unwrap_or_else(|e| e.into_inner()).frames.insert(id, job);
        self.shared.asked.notify_one();
    }

    fn take(&self) -> Vec<(String, (slint::SharedPixelBuffer<slint::Rgba8Pixel>, u64, u64))> {
        std::mem::take(&mut *self.shared.finished.lock().unwrap_or_else(|e| e.into_inner())).into_iter().collect()
    }
}

impl Drop for ThumbWorker {
    fn drop(&mut self) {
        self.shared.waiting.lock().unwrap_or_else(|e| e.into_inner()).closed = Some(telescope_core::busy::CARD.hold());
        self.shared.asked.notify_one();
    }
}

/// The window as StreamFlow sees it, for one call.
struct Host<'a> {
    w: &'a Rc<Window>,
}

/// What the status says when the camera size didn't change and the old camera carries on.
fn blocked_text(message: &str) -> String {
    tr("Couldn't change the camera size: {message}").field("message", message)
}

fn key(id: Option<&str>) -> String {
    id.unwrap_or("").to_string()
}

/// The "Status:" line for the log, with the stream it is about when there is one.
fn status_line(source: Option<&SourceRef>, msg: &str) -> String {
    match source {
        Some(source) => format!("{}: Status: {msg}", crate::session::stream_label(source)),
        None => format!("Status: {msg}"),
    }
}

impl Window {
    /// Runs f on the flow, then what it asked to run later, then brings the window up to date.
    pub fn with_flow(self: &Rc<Self>, f: impl FnOnce(&mut StreamFlow, &mut dyn FlowHost)) {
        {
            let mut host = Host { w: self };
            let mut flow = self.streams.flow.borrow_mut();
            f(&mut flow, &mut host);
            loop {
                let later: Vec<Later> = std::mem::take(&mut *self.streams.later.borrow_mut());
                if later.is_empty() {
                    break;
                }
                for l in later {
                    match l {
                        Later::AfterStart => flow.after_start(&mut host),
                    }
                }
            }
        }
        self.follow_sensors(None);
        self.sync_streams();
        self.process();
    }

    pub fn source(self: &Rc<Self>, id: Option<&str>) -> SourceRef {
        let k = key(id);
        if let Some(s) = self.streams.sources.borrow().get(&k) {
            return s.clone();
        }
        let kind: Box<dyn crate::session::SourceKind> = match self.streams.plugin_sources.borrow().get(&k) {
            Some(src) => Box::new(PluginKind::new(src.clone(), Some(self.timer_hook())).reporting(self.report_post()).named_by(self.services.as_ref().map(|s| s.link.clone()))),
            None => self.phone_kind(id),
        };
        let source = Source::new(id.map(String::from), kind);
        if id.is_some_and(|id| self.state.borrow().mic_only.borrow().contains(id)) {
            source.state.borrow_mut().camera_off = true;
        }
        self.streams.sources.borrow_mut().insert(k, source.clone());
        source
    }

    fn timer_hook(self: &Rc<Self>) -> crate::sources::TimerHook {
        let me = Rc::downgrade(self);
        Rc::new(move |what, sid| {
            if let Some(w) = me.upgrade() {
                w.source_timer(what, sid);
            }
        })
    }

    fn report_post(&self) -> crate::sources::Post {
        let weak = self.ui.as_weak();
        Arc::new(move |report| {
            let _ = weak.upgrade_in_event_loop(move |_| with_window(|w| w.phone_report(report)));
        })
    }

    fn phone_kind(self: &Rc<Self>, id: Option<&str>) -> Box<dyn crate::session::SourceKind> {
        let (Some(services), Some(opts)) = (self.services.clone(), self.opts.clone()) else {
            return Box::new(PluginKind::new(Arc::new(Mutex::new(Arc::new(NoSource))), None));
        };
        let post = self.report_post();
        let on_timer = self.timer_hook();
        let me = Rc::downgrade(self);
        let plan: PlanNow = Rc::new(move || {
            let Some(w) = me.upgrade() else { return StreamPlan::default() };
            let st = w.state.borrow();
            // Light (H.264) without a Stream output card to say otherwise
            let cfg = st.plugin_config("stream_output").unwrap_or_else(|| serde_json::json!({"format": "h264"}));
            let fixed = cfg.get("bitrate_mbps").and_then(Value::as_f64).is_some_and(|b| b > 0.0);
            let format = telescope_core::link::StreamFormat { h264: cfg.get("format").and_then(Value::as_str) == Some("h264"), fixed };
            let output = st.index("stream_output").filter(|&i| st.slots[i].stopped.is_none()).and_then(|i| st.slots[i].plugin.as_ref());
            StreamPlan { format, params: output.and_then(|p| p.stream_params()), opening: output.and_then(|p| p.opening()) }
        });
        Box::new(PhoneKind::new(id.map(String::from), services.link.clone(), plan, opts.request, post, on_timer))
    }

    /// The panels' stream's source, the one a start is waking, or while idle the one Start would stream from.
    pub fn active_source(self: &Rc<Self>) -> SourceRef {
        let flow = self.streams.flow.borrow();
        let mut host = Host { w: self };
        flow.active_source(&mut host)
    }

    /// Whether the status bar speaks for source now.
    fn is_shown(self: &Rc<Self>, source: &SourceRef) -> bool {
        match self.streams.flow.try_borrow() {
            Ok(_) => Rc::ptr_eq(&self.active_source(), source),
            Err(_) => self.state.borrow().streams.source_id.as_deref().is_none_or(|id| id == source.id_str()), // from inside the flow
        }
    }

    /// What the camera can do now, as plugins read it, and the Start button that goes with it.
    /// True when whether the camera can go off changed: the Preview drew its button from the old answer, so it draws again.
    pub(crate) fn sync_camera(self: &Rc<Self>) -> bool {
        let Ok(flow) = self.streams.flow.try_borrow() else { return false };
        let before = self.state.borrow().streams.can_turn_off.clone();
        let off = self.camera_snapshot(&flow);
        let idle = flow.sessions.streams.is_empty() && !flow.sessions.waking;
        drop(flow);
        if self.streams.idle_camera_off.replace(off) != off && idle {
            self.show_idle_button();
        }
        let changed = self.state.borrow().streams.can_turn_off != before;
        if changed {
            self.state.borrow_mut().deliver_to("preview", &Event::CameraOnChanged { on: !off });
        }
        changed
    }

    /// What plugins read about the camera, as the flow has it now; whether it's off.
    fn camera_snapshot(self: &Rc<Self>, flow: &StreamFlow) -> bool {
        let mut host = Host { w: self };
        let source = flow.active_source(&mut host);
        let can_turn_off = flow.can_turn_camera_off(&mut host);
        let (off, auto) = { let st = source.state.borrow(); (st.camera_off, st.camera_off_auto) };
        let plugin_source = source.kind.as_phone().is_none();
        // Idle without a mic, a remembered mic only starts with the camera, so it reads as on until the mic is back
        let off = off && (source.has_session() || flow.sessions.waking || host.mic_enabled());
        let covered = flow.cover.on();
        let streams = &mut self.state.borrow_mut().streams;
        (streams.camera_off, streams.camera_off_auto, streams.can_turn_off, streams.plugin_source) = (off || covered, auto, can_turn_off, plugin_source);
        streams.covered = covered && !off;
        off || covered
    }

    /// (id, name) of everything a camera can stream from, the hidden ones left out.
    pub fn source_choices(&self) -> Vec<(String, String)> {
        let link = self.services.as_ref().map(|s| s.link.clone());
        let phones = link.as_ref().map(|l| l.phones()).unwrap_or_default().into_iter().map(|p| (p.id, p.name));
        let sources: Vec<(String, String)> = self.streams.plugin_sources.borrow().iter()
            .map(|(id, s)| (id.clone(), link.as_ref().and_then(|l| l.source_name(id)).unwrap_or_else(|| s.lock().unwrap().name()))).collect();
        phones.chain(sources).filter(|(id, _)| !link.as_ref().is_some_and(|l| l.source_hidden(id))).collect()
    }

    /// Sizes whose timeout is still running.
    pub fn resolution_timers_running(&self) -> usize {
        self.streams.resolution_timers.borrow().values().filter(|t| t.running()).count()
    }

    /// Workers the window still holds.
    pub fn workers_running(&self) -> usize {
        self.streams.workers.borrow().len()
    }

    /// Host::set_camera_on, and the bridge's Camera switch.
    pub fn set_camera_on(self: &Rc<Self>, on: bool, auto: bool) {
        self.with_flow(move |flow, host| flow.set_camera_on(host, on, auto));
    }

    /// The mic went on or off, which a stream with its camera off says. The camera stays off: turning the mic off never shows anybody.
    pub(crate) fn mic_changed(self: &Rc<Self>) {
        self.sync_camera();
        let source = self.active_source();
        if source.camera_off() && source.has_session() && !source.recovering() {
            self.with_flow(|flow, host| flow.show_camera_off(host, &source));
        } else if self.state.borrow().streams.covered && source.has_session() {
            self.show_status(&source);
        }
    }

    /// _on_source_selected: each source keeps its own camera choice, so picking another can change what Start does.
    pub(crate) fn source_selected(self: &Rc<Self>) {
        self.sync_camera();
        let (on, shown) = { let st = self.state.borrow(); (!st.streams.camera_off, st.camera_on_shown) };
        if self.streams.flow.borrow().sessions.streams.is_empty() && on != shown {
            self.emit(Event::CameraOnChanged { on });
        }
    }

    /// _on_resolution_pending: the phone has to reopen its camera, so the frame rate says it's waiting.
    pub(crate) fn resolution_pending(self: &Rc<Self>, width: u32, height: u32, source_id: Option<&str>) {
        let source = source_id.map_or_else(|| self.active_source(), |id| self.source(Some(id)));
        source.state.borrow_mut().pending_resolution = Some((width, height));
        if source_id.is_none() || self.is_shown(&source) {
            self.streams.fps_tone_timer.stop();
            self.set("fps-tone", "warn");
        }
        let (me, id) = (Rc::downgrade(self), source.id.clone());
        self.streams.resolution_timers.borrow_mut().entry(source.id_str().into()).or_default().start(slint::TimerMode::SingleShot, RESOLUTION_WAIT, move || {
            if let Some(w) = me.upgrade() {
                w.resolution_timed_out(id.as_deref());
            }
        });
    }

    fn resolution_timed_out(self: &Rc<Self>, id: Option<&str>) {
        let source = self.source(id);
        source.state.borrow_mut().pending_resolution = None;
        if self.is_shown(&source) {
            self.set("fps-tone", "err");
            let me = Rc::downgrade(self);
            self.streams.fps_tone_timer.start(slint::TimerMode::SingleShot, RESOLUTION_FAILED_SHOWN, move || {
                if let Some(w) = me.upgrade() {
                    w.set("fps-tone", "");
                }
            });
        }
    }

    fn clear_pending_resolution(self: &Rc<Self>, source: &SourceRef) {
        if let Some(timer) = self.streams.resolution_timers.borrow().get(source.id_str()) {
            timer.stop();
        }
        source.state.borrow_mut().pending_resolution = None;
        if self.is_shown(source) {
            self.set("fps-tone", "");
        }
    }

    /// _settle_stream: the phone is restarting its camera, so this stream (the shown one without an id) isn't judged until it's back.
    pub(crate) fn settle_stream(self: &Rc<Self>, source_id: Option<&str>) {
        let sessions = &self.streams.flow.borrow().sessions;
        let source = source_id.map_or_else(|| sessions.focus.clone(), |id| sessions.find(Some(id)));
        if let Some(worker) = source.and_then(|f| self.worker_of(&f)) {
            worker.inner.settle();
        }
    }

    fn find_worker(&self, id: u64) -> Option<(SourceRef, Rc<ShellWorker>)> {
        let worker = self.streams.workers.borrow().iter().find(|w| w.id == id).cloned()?;
        let as_dyn: Rc<dyn Worker> = worker.clone();
        let source = self.streams.flow.borrow().sessions.by_worker(&as_dyn)?;
        Some((source, worker))
    }

    /// The state plugins read, the frames they see, and the steps workers run, as the flow left them.
    /// What plugins read about the streams, as the flow has it now.
    fn stream_snapshot(&self, flow: &StreamFlow) {
        let s = &flow.sessions;
        let mut st = self.state.borrow_mut();
        let gone: Vec<String> = st.streams.live.iter().filter(|id| !s.streams.iter().any(|src| src.has_session() && src.id_str() == id.as_str())).cloned().collect();
        for id in gone {
            st.let_go_of_photos(Some(&id));
            st.upright.lock().unwrap().back(&id); // one that starts again is turned as the panels say
        }
        st.streams.streaming = !s.streams.is_empty();
        (crate::window::app_hooks().frames_are_coming)(st.streams.streaming);
        st.streams.starting = s.is_starting();
        st.streams.restarting = s.restarting;
        st.streams.show(s.focus.as_ref().map(|f| f.id_str().to_string()));
        st.streams.main = flow.main_stream();
        if let Some((id, _)) = st.streams.main.clone() {
            st.had_mic.insert(id);
        }
        st.streams.live = s.streams.iter().filter(|x| x.has_session()).map(|x| x.id_str().to_string()).collect();
        let live = st.streams.live.clone();
        st.streams.streamed.extend(live);
        // A stream with a camera of its own takes photos through it, and tells when what it can take changes
        let bus = st.bus.sender();
        let installed: Vec<(String, Arc<dyn telescope_core::source::SourceStills>)> = s.streams.iter().filter(|x| x.has_session()).filter_map(|src| {
            let stills = src.kind.stills()?;
            let (sender, id) = (bus.clone(), src.id_str().to_string());
            stills.set_on_change(Box::new(move || sender.emit(Event::StillCapsChanged { source_id: id.clone() })));
            Some((src.id_str().to_string(), stills))
        }).collect();
        // A service that is new, or says something else than the one it replaces, is announced: the camera may have published what
        // it takes before anyone was listening (it streamed first, or came back on another port), and nothing else would tell the cards
        for (id, stills) in &installed {
            let before = st.source_stills.iter().find(|(old, _)| old == id).map(|(_, old)| old);
            let news = before.is_none_or(|old| !std::ptr::addr_eq(Arc::as_ptr(old), Arc::as_ptr(stills)) && old.caps() != stills.caps());
            if news {
                bus.emit(Event::StillCapsChanged { source_id: id.clone() });
            }
        }
        st.source_stills = installed;
        st.streams.stopping_all = s.stopping_all;
        st.streams.ids =s.streams.iter().map(|x| x.id_str().to_string()).collect();
        st.streams.waking_id = s.wake_source.as_ref().filter(|_| s.waking).map(|w| w.id_str().to_string());
        st.sync_preview_source();
        st.streams.url = s.focus.as_ref().and_then(|f| f.session()).map(|x| x.url);
        st.streams.urls = s.streams.iter().filter_map(|x| Some((x.id_str().to_string(), x.session()?.url))).collect();
        st.streams.background = s.streams.iter().filter(|x| !crate::session::same(&s.focus, x))
            .map(|x| telescope_core::host::BackgroundStream { source_id: x.id_str().to_string(), name: x.kind.name(), session: x.session().map_or(0, |s| s.id) }).collect();
        st.streams.running = s.streams.iter().map(|x| {
            let id = x.id_str();
            let SourceLook { icon, system, colour } = self.source_look(id);
            telescope_core::host::RunningCamera { source_id: id.into(), name: x.kind.name(), icon, system, colour }
        }).collect();
        st.streams.running.sort_by_key(|c| s.focus.as_ref().is_none_or(|f| f.id_str() != c.source_id));
        (st.streams.waking, st.streams.preparing) = (s.waking, s.preparing);
        st.streams.next_up = flow.next_up().cloned().collect();
        if st.streams.small != flow.small {
            st.streams.small = flow.small.clone();
        }
        let labels = self.services.as_ref().map(|sv| sv.outputs.slots()).unwrap_or_default();
        st.streams.can_hand_over = s.streams.iter().filter(|src| {
            let Some(session) = src.session() else { return false };
            let worker_can = session.worker.is_none() || self.worker_of(src).is_some_and(|w| w.inner.can_hand_over());
            !src.recovering() && worker_can && src.kind.as_phone().is_some_and(|p| !p.handing_over())
        }).map(|x| x.id_str().to_string()).collect();
        st.streams.cameras = s.streams.iter().filter(|x| x.has_session()).chain(flow.opening.borrow().as_ref().filter(|x| !x.has_session())).map(|src| {
            let slot = src.slot();
            crate::shell::CameraUse {
                source_id: src.id_str().to_string(),
                slot,
                label: labels.iter().find(|l| l.slot == slot).map(|l| l.name.clone()).unwrap_or_default(),
                size: self.worker_of(src).and_then(|w| w.inner.camera_size()),
            }
        }).collect();
        if s.streams.is_empty() {
            st.streams.phone_state = None;
        }
        let view = &mut st.streams;
        view.behind_states.retain(|id, _| view.live.contains(id));
        drop(st);
        self.tell_states(flow);
    }

    /// One line for the log whenever the streams, their outputs or One picture change.
    fn log_streams(&self, flow: &StreamFlow) {
        let names: Vec<String> = flow.sessions.streams.iter().map(|s| crate::session::stream_label(s)).collect();
        let mut line = match names.len() {
            0 => "No streams".to_string(),
            1 => format!("1 stream: {}", names[0]),
            n => format!("{n} streams: {}", names.join(", ")),
        };
        let one_picture = self.state.try_borrow().ok().and_then(|st| st.plugin_config("composite")).is_some_and(|c| c["on"].as_bool() == Some(true));
        if one_picture && !names.is_empty() {
            let phones: Vec<String> = flow.sessions.streams.iter().map(|s| s.kind.name()).collect();
            line.push_str(&format!("; One picture on ({})", phones.join(", ")));
        }
        let mut last = self.streams.streams_logged.borrow_mut();
        // Nothing to say about a start that has not streamed yet
        if *last != line && !(last.is_empty() && names.is_empty()) {
            log::info!("{line}");
        }
        *last = line;
    }

    /// A source may have a new name: the tiles and the plugins that name streams show it.
    pub(crate) fn sources_renamed(self: &Rc<Self>) {
        if !self.streams.flow.borrow().sessions.streams.is_empty() {
            self.sync_streams();
        }
    }

    fn sync_streams(self: &Rc<Self>) {
        let flow = self.streams.flow.borrow();
        self.stream_snapshot(&flow);
        let s = &flow.sessions;
        self.log_streams(&flow);
        if !s.streams.is_empty() && matches!(self.ui.get_property("streaming"), Ok(SValue::Bool(true))) {
            self.show_streaming(s.streams.len());
        }
        let due: Vec<Rc<ShellWorker>> = self.streams.workers.borrow().iter().filter(|w| w.steps_due.replace(false)).cloned().collect();
        self.state.borrow_mut().colour.set_streams(s.streams.iter().map(|x| x.id_str()));
        for w in due {
            let mut state = self.state.borrow_mut();
            w.inner.source_id().iter().for_each(|id| state.colour.leave(id, false));
            let steps = state.pipeline_steps(w.inner.source_id());
            drop(state);
            w.inner.set_steps(steps);
        }
        if let Some(frames) = self.services.as_ref().and_then(|sv| sv.media.stream_frames()) {
            let list: Vec<(String, String, Arc<dyn FrameSlot>)> = s.streams.iter().filter_map(|src| {
                let session = src.session()?;
                let worker = session.worker?;
                let w = self.streams.workers.borrow().iter().find(|x| Rc::as_ptr(x) as *const () == Rc::as_ptr(&worker) as *const ()).cloned()?;
                Some((src.id_str().to_string(), src.kind.name(), w.inner.slot()))
            }).collect();
            frames.set_streams(list);
        }
        drop(flow);
        self.sync_preview_wake();
        self.refresh_tiles();
    }

    /// Tells each stream whether nobody picked it for a virtual camera, so Telescope gets the joined picture from it and nothing else.
    pub(crate) fn sync_carriers(&self) {
        let grid = self.state.borrow().grid.clone();
        let grid = grid.borrow();
        for w in self.streams.workers.borrow().iter() {
            w.inner.only_carries(w.inner.source_id().is_some_and(|id| grid.only_in_picture(id) || grid.past_cameras(id)));
        }
    }

    /// Only the stream the preview draws wakes the window. Run after every pass over the events, and by the housekeeping timer for whatever changes it outside one.
    pub(crate) fn sync_preview_wake(&self) {
        let shown = self.preview_worker().map(|w| w.id);
        for w in self.streams.workers.borrow().iter() {
            w.wake_active.store(Some(w.id) == shown, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// The worker whose picture the preview draws: the one the panels show, or the stream a plugin asked it to follow (Host::preview_follows)
    /// while that stream runs.
    pub(crate) fn preview_worker(&self) -> Option<Rc<ShellWorker>> {
        let workers = self.streams.workers.borrow();
        let shown = workers.iter().find(|w| w.live.get())?;
        let target = shown.inner.source_id().and_then(|id| self.state.borrow().preview_target(id).map(str::to_string));
        let followed = target.and_then(|t| workers.iter().find(|w| w.inner.source_id() == Some(t.as_str())));
        Some(followed.unwrap_or(shown).clone())
    }

    /// The id of the stream the panels show.
    pub(crate) fn preview_focus_id(&self) -> Option<String> {
        self.streams.workers.borrow().iter().find(|w| w.live.get()).and_then(|w| w.inner.source_id().map(str::to_string))
    }

    /// The newest picture of the stream the preview draws (the one the panels show, or the one it follows), and its number; the card isn't read back.
    pub fn preview_picture(&self) -> Option<(telescope_core::media::PipelineFrame, u64)> {
        self.preview_worker().and_then(|w| w.inner.slot().latest_picture())
    }

    /// The id of the stream the preview draws, so what's made from its frames isn't taken for another's.
    pub fn preview_source(&self) -> Option<String> {
        self.preview_worker().and_then(|w| w.inner.source_id().map(str::to_string))
    }

    /// The worker a source's session streams through, while it has one.
    fn worker_of(&self, src: &crate::session::Source) -> Option<Rc<ShellWorker>> {
        let worker = src.session()?.worker?;
        self.streams.workers.borrow().iter().find(|x| Rc::as_ptr(x) as *const () == Rc::as_ptr(&worker) as *const ()).cloned()
    }

    /// Host::update_stream_output: the new size or rate goes to that stream's worker (the focused one without an id).
    pub fn update_output(self: &Rc<Self>, change: &telescope_core::host::OutputChange, source_id: Option<&str>) {
        let flow = self.streams.flow.borrow();
        let source = match source_id {
            Some(id) => flow.sessions.find(Some(id)),
            None => flow.sessions.focus.clone(),
        };
        if let Some(w) = source.and_then(|s| self.worker_of(&s)) {
            let fps = change.fps.flatten();
            w.inner.update_output(change.width, change.height, fps.filter(|_| !change.keep_camera));
            if let Some(fps) = fps.filter(|_| change.keep_camera) {
                w.inner.judge_by(fps);
            }
        }
    }

    /// A stopped plugin's steps leave the streams behind the panels, the rest kept.
    pub(crate) fn drop_steps_behind(self: &Rc<Self>, owner: &str) {
        for w in self.streams.workers.borrow().iter().filter(|w| !w.live.get()) {
            w.inner.replace_owner_steps(crate::worker::OwnerSteps { owner: owner.into(), ..Default::default() });
        }
    }

    /// What copies of plugins made for streams behind the panels goes to them.
    pub(crate) fn take_steps_behind(&self) {
        for behind in std::mem::take(&mut self.state.borrow_mut().steps_behind) {
            if let Some(w) = self.streams.workers.borrow().iter().find(|w| !w.live.get() && w.inner.source_id() == Some(&behind.source)) {
                w.inner.replace_owner_steps(behind.steps);
            }
        }
    }

    /// A plugin changed its frame step: the stream the panels show takes it from the next frame.
    pub fn refresh_frame_steps(self: &Rc<Self>) {
        let live: Vec<Rc<ShellWorker>> = self.streams.workers.borrow().iter().filter(|w| w.live.get()).cloned().collect();
        for w in live {
            let (lut, steps) = {
                let mut state = self.state.borrow_mut();
                (state.colour.lut(w.inner.source_id()), state.pipeline_steps(w.inner.source_id()))
            };
            w.inner.set_steps(steps);
            *w.lut.borrow_mut() = lut;
        }
    }

    /// A plugin began hiding something: a stream behind the panels hides its last frame with the steps it has, the way the shown one does when its steps are handed over.
    pub fn hide_behind(self: &Rc<Self>) {
        let behind: Vec<Rc<ShellWorker>> = self.streams.workers.borrow().iter().filter(|w| !w.live.get()).cloned().collect();
        // One picture goes out on the Telescope camera's stream, so that one hides after every stream it's made of
        let combined = self.streams.flow.borrow().sessions.streams.iter().find(|s| s.slot() == 0).and_then(|s| self.worker_of(s));
        let (last, first): (Vec<_>, Vec<_>) = behind.into_iter().partition(|w| combined.as_ref().is_some_and(|c| c.id == w.id));
        for w in first {
            w.inner.hide_behind();
        }
        // The shown one takes its steps now even if the plugin doesn't ask: its camera sends nothing until it has
        self.refresh_frame_steps();
        for w in last {
            w.inner.hide_behind();
        }
    }

    /// A colour bake finished: the streams whose LUT it was take it. One behind the panels keeps the rest of the steps it had, as
    /// Python's frames look their LUT up each time.
    pub fn colour_baked(self: &Rc<Self>) {
        if self.streams.workers.borrow().iter().any(|w| w.live.get() && self.has_another_lut(w).is_some()) {
            self.refresh_frame_steps();
        }
        self.colours_behind();
    }

    /// The LUT of the stream's colour stages when it isn't the one the stream has.
    fn has_another_lut(&self, w: &ShellWorker) -> Option<Option<Arc<Baked>>> {
        let lut = self.state.borrow_mut().colour.lut(w.inner.source_id());
        let same = match (&*w.lut.borrow(), &lut) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new),
            (None, None) => true,
            _ => false,
        };
        (!same).then_some(lut)
    }

    /// The streams behind the panels whose LUT is another one now take it, the shown one is left alone.
    pub(crate) fn colours_behind(self: &Rc<Self>) {
        let behind: Vec<Rc<ShellWorker>> = self.streams.workers.borrow().iter().filter(|w| !w.live.get()).cloned().collect();
        for w in behind {
            if let Some(lut) = self.has_another_lut(&w) {
                w.inner.set_colour(lut.iter().map(|l| l.frame_step()).collect());
                *w.lut.borrow_mut() = lut;
            }
        }
    }

    pub fn is_streaming(&self) -> bool {
        let flow = self.streams.flow.borrow();
        !flow.sessions.streams.is_empty() || flow.sessions.waking
    }

    /// The Start button: stop everything, or start every camera in the grid.
    pub fn toggle_stream(self: &Rc<Self>) {
        if self.is_streaming() {
            self.with_flow(|flow, host| {
                flow.stop_reason = "the Stop button (all streams)";
                flow.stop_all(host, true);
            });
        } else if !self.streams.flow.borrow().sessions.preparing {
            self.with_flow(|flow, host| flow.start_all(host, true));
        }
    }

    /// _start_source: a banner's Start, by itself or next to the others.
    /// before: (banner, action) a plugin hears once the panels show it, so a setting it changes is that source's.
    pub fn start_source(self: &Rc<Self>, id: Option<String>, before: Option<(String, String)>) {
        let id = id.or_else(|| self.streams.flow.borrow().start_id.clone());
        let mut streaming = !self.streams.flow.borrow().sessions.streams.is_empty();
        if !streaming && self.streams.flow.borrow().again_all {
            return self.with_flow(|flow, host| flow.start_all(host, true)); // the virtual camera is there now, which all of them waited for
        }
        // With several cameras a person's Start adds one to them; one alone is whatever is picked
        let grid = self.state.borrow().grid.clone();
        if let Some(id) = id.as_deref().filter(|_| streaming || grid.borrow().len() > 1) {
            if !grid.borrow().holds(id) && grid.borrow_mut().add(id).is_some() {
                self.schedule_save();
            }
            streaming |= self.streams.flow.borrow().sessions.is_starting(); // next to the one that's starting
        }
        if !streaming {
            self.select_first(id.as_deref());
            if let Some((key, action)) = &before {
                self.tell_issue(key, action);
            }
        }
        self.with_flow(move |flow, host| {
            if streaming && !flow.sessions.is_streaming_from(id.as_deref()) {
                if let Some(id) = id.as_deref() {
                    flow.start_next_to_after(host, id, before);
                }
            } else if !streaming {
                let source = host.source_by_id(id.as_deref());
                flow.start(host, true, Some(source));
            }
        });
    }

    /// restart_vcam_canvas: stop the stream, reload the driver on Linux, and start it again at the new canvas.
    pub fn restart_canvas(self: &Rc<Self>, plugin: &str, request: telescope_core::host::RequestId, shows_command: bool) {
        let posts = self.state.borrow().posts.clone();
        let several = {
            let flow = self.streams.flow.borrow();
            let s = &flow.sessions;
            // One starting or waiting next to a stream has the panels, so the restart below would be its and not the stream's
            !s.streams.is_empty() && s.streams.len() + usize::from(s.waking) + usize::from(s.pending.is_some()) > 1
        };
        if several {
            // The reload needs every virtual camera free, and would drop the extra ones
            let event = Event::RequestDone { request, ok: false, message: tr("Stop all but one camera first, then apply again"), data: serde_json::json!({}) };
            return posts.push_event(plugin, event);
        }
        let was_streaming = {
            let mut flow = self.streams.flow.borrow_mut();
            let was = flow.sessions.shown().is_some() || flow.sessions.waking; // a start still waking restarts after it too
            flow.sessions.canvas_restart = flow.sessions.canvas_restart || was;
            was
        };
        let old: Vec<_> = self.streams.workers.borrow().iter().map(|w| w.inner.clone()).collect();
        if was_streaming {
            self.with_flow(|flow, host| flow.stop_for_restart(host, None));
        }
        let linux = cfg!(target_os = "linux");
        self.set_status(&if linux { tr("Reloading v4l2loopback…") } else { tr("Restarting stream…") }, "dim");
        let outputs = self.services.as_ref().map(|s| s.outputs.clone());
        let plugin = plugin.to_string();
        std::thread::spawn(move || {
            // A second stop waits for the one the flow started, so the camera is free after this
            old.iter().for_each(|worker| worker.stop());
            let mut device_kept = true;
            let result = match outputs.filter(|_| linux) {
                // Still reports back, so the stream it stopped isn't left waiting
                Some(outputs) => {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| outputs.set_up(telescope_core::output::SetupAction::Reload, &|_| {})))
                        .unwrap_or_else(|_| telescope_core::output::SetupResult { ok: false, message: "the reload stopped unexpectedly".into(), command: None });
                    // Busy, cancelled or stopped halfway: only a camera that is still there can take the stream again
                    if !result.ok {
                        device_kept = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| outputs.setup_status().ready)).unwrap_or(false);
                    }
                    result
                }
                None => telescope_core::output::SetupResult { ok: true, message: String::new(), command: None },
            };
            let _ = slint::invoke_from_event_loop(move || crate::window::with_window(|w| w.canvas_reloaded(&plugin, request, shows_command, result, was_streaming, device_kept)));
        });
    }

    /// _on_canvas_reload_done.
    fn canvas_reloaded(self: &Rc<Self>, plugin: &str, request: telescope_core::host::RequestId, shows_command: bool, result: telescope_core::output::SetupResult, restart_stream: bool, device_kept: bool) {
        let restart = {
            let mut flow = self.streams.flow.borrow_mut();
            // Not after a Stop since, or over a stream started while the reload ran
            let restart = restart_stream && flow.sessions.canvas_restart && flow.sessions.streams.is_empty() && !flow.sessions.waking;
            if restart_stream {
                flow.sessions.canvas_restart = false;
            }
            restart
        };
        let command = result.command.clone().unwrap_or_default();
        // The status is soon taken over by the stream starting again, so a banner keeps the reason
        let blocked_now = !result.ok && device_kept && restart;
        if result.ok {
            let linux = cfg!(target_os = "linux");
            self.set_status(&if linux { tr("Loopback reloaded: {message}").field("message", &result.message) } else { tr("Canvas updated") }, "ok");
            if restart {
                self.with_flow(|flow, host| flow.start(host, true, None));
            }
        } else if device_kept {
            self.set_status(&blocked_text(&result.message), "err");
        } else if restart_stream {
            self.set_status(&tr("Couldn't change the camera size and the virtual camera is gone. Stream stopped: {message}").field("message", &result.message), "err");
        } else if command.is_empty() {
            self.set_status(&tr("Reload failed: {message}").field("message", &result.message), "err");
        } else {
            self.set_status(&tr("Not streaming"), "dim");
        }
        if !shows_command && !result.ok {
            let actions = if command.is_empty() { vec![] } else { vec![IssueAction { label: tr("Copy command"), does: IssueDoes::OpenUrl { url: format!("copy:{command}") } }] };
            let issue = Issue { title: tr("Resize the virtual camera"), text: result.message.clone(), actions, kind: "warn".into(), details: command.clone(), tell_dismiss: false };
            self.state.borrow_mut().banners.show("vcam", issue, Until::Connected);
            self.show_banners();
        }
        let data = serde_json::json!({"command": command});
        let blocked = blocked_now;
        let message = result.message.clone();
        self.state.borrow_mut().deliver_to(plugin, &Event::RequestDone { request, ok: result.ok, message: result.message, data });
        // After the answer, so a plugin that asked has put the old size back before the stream reads it
        if blocked {
            self.with_flow(|flow, host| flow.start(host, true, None));
            // The start wrote its own status over the reason
            self.set_status(&blocked_text(&message), "err");
        }
        self.process();
    }

    /// remove_extra_cameras: the extra virtual cameras go, once nothing streams to them.
    pub fn remove_extras(self: &Rc<Self>, plugin: &str, request: telescope_core::host::RequestId) {
        let posts = self.state.borrow().posts.clone();
        let Some(outputs) = self.services.as_ref().map(|s| s.outputs.clone()) else { return };
        let extras = (1..outputs.max_slots()).any(|n| outputs.slot_ready(n));
        // One still starting counts as well
        if !extras || (1..outputs.max_slots()).any(|n| self.streams.flow.borrow().at(n).is_some()) {
            let message = if extras { tr("Stop the streams going to them first") } else { tr("There are none to remove") };
            return posts.push_event(plugin, Event::RequestDone { request, ok: false, message, data: serde_json::json!({}) });
        }
        let plugin = plugin.to_string();
        self.removing_extras();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| outputs.set_up(telescope_core::output::SetupAction::RemoveSlots, &|_| {})))
                .unwrap_or_else(|_| telescope_core::output::SetupResult { ok: false, message: "the removal stopped unexpectedly".into(), command: None });
            let _ = slint::invoke_from_event_loop(move || crate::window::with_window(|w| {
                w.extras_removed();
                w.state.borrow_mut().deliver_to(&plugin, &Event::RequestDone { request, ok: result.ok, message: result.message, data: serde_json::json!({}) });
                w.process();
            }));
        });
    }

    /// A control body to source_id's stream, the shown one by default.
    pub fn phone_control(&self, source_id: Option<&str>, body: &Value) {
        let flow = self.streams.flow.borrow();
        let source = match source_id {
            Some(id) => flow.sessions.find(Some(id)),
            None => flow.sessions.focus.clone(),
        };
        let shown = source.as_ref().is_some_and(|s| crate::session::same(&flow.sessions.focus, s));
        if let Some(session) = source.and_then(|s| s.session()) {
            session.client.send(body);
            // The picture's wait for a preset's lens is for this control's frames
            let lens = body.get("id").and_then(Value::as_str).filter(|_| shown && body["action"] == "camera");
            if let (Some(lens), Some(number)) = (lens, session.client.switch_number()) {
                self.state.borrow_mut().vc.lens_asked(lens, number);
            }
        }
    }

    /// host.change_packets: a source's makers as they are now, on its stream's tap.
    pub fn change_packets(&self, source_id: &str, makers: crate::shell::PacketMakers) {
        let owners = makers.owners();
        self.streams.packet_makers.borrow_mut().insert(source_id.into(), makers);
        let source = self.streams.flow.borrow().sessions.find(Some(source_id));
        let Some(source) = source else { return };
        self.sync_h265(&source);
        let Some(worker) = source.session().and_then(|s| s.worker).and_then(|w| self.shell_worker(&w)) else { return };
        if worker.set_packets(&owners) {
            ask_keyframe(&source);
        }
    }

    /// host.request_phone_state: the phone fetches its state on a thread, and apply_state drops it if the stream stopped.
    pub fn request_phone_state(&self, source_id: Option<&str>) {
        let flow = self.streams.flow.borrow();
        let source = match source_id {
            Some(id) => flow.sessions.find(Some(id)),
            None => flow.sessions.focus.clone(),
        };
        if let Some((source, session)) = source.and_then(|s| s.session().map(|session| (s, session))) {
            source.kind.fetch_state(&source, session.id);
        }
    }

    /// Host::take_still: the photo starts on its stream's phone; its progress and end come back to `plugin` as events, from the
    /// photo's own thread through the posts.
    pub fn take_still(self: &Rc<Self>, plugin: &str, request: telescope_core::host::RequestId, source: &str, options: &Value, folder: &str) {
        let posts = self.state.borrow().posts.clone();
        let end = |code: &str, why: &str| {
            let data = serde_json::json!({"ok": false, "files": [], "code": code, "error": why});
            posts.push_event(plugin, Event::RequestDone { request, ok: false, message: why.into(), data });
        };
        let fail = |why: &str| end("failed", why);
        let alive = self.state.borrow().still_alive.iter().find(|(id, ..)| *id == request).map(|(_, _, alive)| alive.clone());
        let Some(alive) = alive.filter(|alive| alive.load(std::sync::atomic::Ordering::SeqCst)) else {
            return end("interrupted", &tr("The photo was interrupted."));
        };
        // The photo comes straight off the phone, so a picture that is hidden now stays untaken when the request said to check
        if self.state.borrow().still_skipped(options, source) {
            return end("hidden", &tr("No photo was taken while part of the picture is hidden."));
        }
        // And the thread that sends the request looks once more, as a cover can land between this check and the send
        let hidden = (options.get("skip_if_hidden").and_then(Value::as_bool) == Some(true)).then(|| self.state.borrow_mut().hidden_flag(source));
        let found = self.streams.flow.borrow().sessions.find(Some(source));
        // A stream with a camera of its own (a DSLR) takes the photo there, any other on its phone
        let camera = found.as_ref().and_then(|src| src.kind.stills());
        let worker = found.as_ref().and_then(|src| self.worker_of(src)).map(|w| w.inner.clone());
        let is_camera = camera.is_some();
        let phone = if is_camera {
            None
        } else {
            let Some(stills) = self.state.borrow().link.as_ref().and_then(|l| l.stills()) else { return fail(&tr("The phone couldn't take the photo.")) };
            let Some((base, phone)) = found.as_ref().and_then(|src| src.kind.as_phone()?.still_target()) else { return fail(&tr("The phone couldn't take the photo.")) };
            Some((stills, base, phone))
        };
        // The neutral `shot` becomes the options of whatever takes the photo, fitted to what it reports
        let mut options = options.clone();
        let mut applied = Value::Null;
        let mut camera_exposure_ns = None;
        // Saved while the photo is on its way; one with a timer isn't of this moment
        let at_once = options.as_object_mut().and_then(|m| m.remove("at_once")) == Some(Value::Bool(true));
        let now = at_once && options.get("timer_s").and_then(Value::as_i64).unwrap_or(0) == 0;
        let picture = worker.as_ref().filter(|_| now).map(|w| w.next_picture());
        if let Some(map) = options.as_object_mut().filter(|m| m.contains_key("shot")) {
            let result = match &phone {
                Some((stills, ..)) => {
                    let ranges = stills.caps(Some(source)).map(|caps| telescope_core::shot::phone_ranges(&caps)).unwrap_or(Value::Null);
                    telescope_core::shot::apply_to_phone(map, &ranges)
                }
                None => {
                    let ranges = camera.as_ref().and_then(|camera| camera.caps()).map(|caps| telescope_core::shot::dslr_ranges(&caps)).unwrap_or(Value::Null);
                    telescope_core::shot::apply_to_dslr(map, &ranges)
                }
            };
            match result {
                Ok(done) => {
                    if is_camera {
                        camera_exposure_ns = done.get("shutter_s").and_then(Value::as_f64).map(|seconds| (seconds * 1e9).round() as i64);
                    } else {
                        applied = done;
                    }
                }
                Err(refused) => return end(refused.code, &refused.why),
            }
        }
        if let Some(map) = options.as_object_mut() {
            map.insert("_request".into(), request.0.into());
            if !is_camera { map.insert("_owner".into(), plugin.into()); }
        }
        let options = &options;
        let at_once = picture.map(|picture| {
            let (posts, owner) = (posts.clone(), plugin.to_string());
            let transform = options.get("_photo_transform").and_then(|t| serde_json::from_value(t.clone()).ok());
            let stills = phone.as_ref().map(|(stills, ..)| stills.clone());
            crate::at_once::AtOnce::start(picture, folder.into(), transform, hidden.clone(), move |path| {
                if let Some(stills) = stills {
                    stills.stand_in(request.0, path);
                }
                posts.push_event(&owner, Event::RequestProgress { request, data: serde_json::json!({"state": "at_once", "file": path}) });
            })
        });
        let mut message_options = options.clone();
        if let Some(ns) = camera_exposure_ns {
            message_options["exposure_ns"] = serde_json::json!(ns);
        }
        self.state.borrow_mut().begin_photo_message(request, source, &message_options, is_camera);
        let (progress_posts, done_posts, owner, done_owner) = (posts.clone(), posts.clone(), plugin.to_string(), plugin.to_string());
        let on_progress: Box<dyn Fn(Value) + Send> = Box::new(move |data| {
            // The phone may pause the video for it, or a long exposure holds it up: that's no dropped stream
            if data.get("state").and_then(Value::as_str) == Some("capturing") {
                if let Some(worker) = &worker {
                    worker.hold_for_photo(3.0);
                }
            }
            progress_posts.push_event(&owner, Event::RequestProgress { request, data });
        });
        let unwanted = self.state.borrow().unwanted_stills.clone();
        let again = phone.as_ref().map(|(stills, base, phone)| (stills.clone(), base.clone(), phone.clone(), source.to_string()));
        let stream_on = self.streams.left_photos.borrow().get(source).map(|(_, on)| on.clone());
        let late_posts = posts.clone();
        let done = move |mut data: Value| {
            let wanted = {
                let mut unwanted = unwanted.lock().unwrap();
                let before = unwanted.len();
                unwanted.retain(|r| *r != request);
                unwanted.len() == before
            };
            if let Some(at_once) = at_once {
                at_once.settle(wanted, &mut data);
            }
            if let (Some((stills, base, phone, source)), Some(id)) = (again, data.get("kept").and_then(Value::as_str)) {
                if wanted {
                    // Tried again while the stream is up; after that when the phone streams the next time
                    if let Some(on) = stream_on {
                        stills.collect(Some(&source), &base, &phone, Box::new(move || on.load(std::sync::atomic::Ordering::SeqCst)), late_photos(late_posts));
                    }
                } else {
                    stills.let_go(&base, &phone, id);
                }
            }
            if let (Some(map), false) = (data.as_object_mut(), applied.is_null()) {
                map.entry("applied").or_insert(applied);
            }
            let ok = data.get("ok").and_then(Value::as_bool) == Some(true);
            let message = data.get("error").and_then(Value::as_str).unwrap_or("").to_string();
            done_posts.push_event(&done_owner, Event::RequestDone { request, ok, message, data });
        };
        // Whoever ends it, once: the photo's own thread, or this one when it can't start
        let done = Arc::new(std::sync::Mutex::new(Some(done)));
        let end_here = done.clone();
        let on_done: Box<dyn FnOnce(Value) + Send> = Box::new(move |data| {
            if let Some(done) = done.lock().unwrap().take() {
                done(data);
            }
        });
        let still_alive: Box<dyn Fn() -> bool + Send> = Box::new(move || alive.load(std::sync::atomic::Ordering::SeqCst));
        let started = match (camera, phone) {
            (Some(camera), _) => match hidden {
                Some(hidden) => camera.take_unless_hidden(options, folder, on_progress, on_done, still_alive, hidden),
                None => camera.take(options, folder, on_progress, on_done, still_alive),
            },
            (None, Some((stills, base, phone))) => match hidden {
                Some(hidden) => stills.take_unless_hidden(Some(source), &base, &phone, options, folder, on_progress, on_done, still_alive, hidden),
                None => stills.take(Some(source), &base, &phone, options, folder, on_progress, on_done, still_alive),
            },
            (None, None) => false,
        };
        if started {
            self.state.borrow().bus.emit(Event::StillBusyChanged { source_id: source.to_string(), busy: true });
        } else if let Some(done) = end_here.lock().unwrap().take() {
            let why = if is_camera { tr("The camera is already taking a photo.") } else { tr("The phone is already taking a photo.") };
            done(serde_json::json!({"ok": false, "files": [], "code": "busy", "error": why}));
        }
    }

    /// Fetches what the phone of a stream that just came up still has from before.
    fn fetch_left_photos(&self, source: &SourceRef, session_id: u64) {
        let mut st = self.state.borrow_mut();
        let Some(stills) = st.link.as_ref().and_then(|l| l.stills()) else { return };
        let Some((base, phone)) = source.kind.as_phone().and_then(|p| p.still_target()) else { return };
        if self.streams.left_photos.borrow().get(source.id_str()).is_some_and(|(id, on)| *id == session_id && on.load(std::sync::atomic::Ordering::SeqCst)) {
            return;
        }
        // Goes off with the stream, like the photos taken on it
        let on = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let request = st.request_id();
        st.still_alive.push((request, source.id_str().to_string(), on.clone()));
        self.streams.left_photos.borrow_mut().insert(source.id_str().to_string(), (session_id, on.clone()));
        stills.collect(Some(source.id_str()), &base, &phone, Box::new(move || on.load(std::sync::atomic::Ordering::SeqCst)), late_photos(st.posts.clone()));
    }

    pub fn stop_all_streams(self: &Rc<Self>) {
        if self.is_streaming() {
            self.stop_all_because("a shortcut, the remote or a plugin");
        } else {
            self.with_flow(|flow, host| flow.end_waiting(host));
        }
    }

    pub fn stop_all_because(self: &Rc<Self>, why: &'static str) {
        if self.is_streaming() {
            self.with_flow(move |flow, host| {
                flow.stop_reason = why;
                flow.stop_all(host, true);
            });
        }
    }

    // ── What workers report ──

    fn worker_event(self: &Rc<Self>, id: u64, event: WorkerEvent) {
        let Some((source, worker)) = self.find_worker(id) else { return }; // a worker that's been let go
        match event {
            WorkerEvent::Status(kind, msg) => self.worker_status(&source, &kind, &msg, None),
            WorkerEvent::Running(mut running) => {
                if let Some(phone) = source.kind.as_phone() {
                    phone.picture_came();
                }
                // The worker only knows that it has no virtual camera
                if telescope_core::output::goes_nowhere(source.slot()) && self.state.borrow().grid.borrow().is_sent(source.id_str()) {
                    running.camera = self.sender_words().map(|s| s.name).unwrap_or(running.camera);
                }
                self.worker_status(&source, "ok", &running.sentence(), Some(running));
            }
            WorkerEvent::Rate { fps, size } => self.worker_rate(&source, fps, size),
            WorkerEvent::Reconnected => self.with_flow(|flow, host| flow.stream_reconnected(host, &source)),
            WorkerEvent::NeedsKeyframe => ask_keyframe(&source),
            WorkerEvent::PhoneDraws(drawing) => {
                if let Some(session) = source.session().filter(|_| source.kind.as_phone().is_some()) {
                    session.client.send(&drawing);
                }
            }
            WorkerEvent::TakesH265(takes) => self.h265_takes(&source, takes),
            WorkerEvent::H265Trouble(trouble) => self.h265_trouble(&source, trouble),
            WorkerEvent::Moved(url) => self.moved_over(&source, Some(&worker), &url),
            WorkerEvent::MoveFailed(url) => {
                if let Some(phone) = source.kind.as_phone() {
                    phone.hand_over_failed(&url, true);
                    self.sync_streams();
                }
            }
            WorkerEvent::VcamOpened(w, h) => {
                let slot = source.slot();
                {
                    let st = &mut *self.state.borrow_mut();
                    st.banners.clear(Some(&format!("vcam:{}", source.id_str())), None);
                    if let Some(c) = st.streams.cameras.iter_mut().find(|c| c.source_id == source.id_str()) {
                        c.size = Some((w, h));
                    }
                    if slot == 0 {
                        st.bus.emit(Event::VcamOpened { width: w, height: h });
                    }
                    st.bus.emit(Event::CameraOpened { source_id: source.id_str().into(), slot, width: w, height: h });
                }
                self.process();
            }
            WorkerEvent::CameraFit(w, h) => {
                self.state.borrow_mut().bus.emit(Event::CameraFit { source_id: source.id_str().into(), width: w, height: h });
            }
            WorkerEvent::FrameSizeChanged(w, h) => {
                self.state.borrow_mut().bus.emit(Event::FrameSizeChanged { source_id: source.id_str().into(), width: w, height: h });
            }
            WorkerEvent::LensWaitOver(lens) => {
                {
                    let st = &mut *self.state.borrow_mut();
                    let said = st.vc.lens_wait_over(&st.view, source.id_str(), &lens, crate::shell::now_s());
                    st.apply_said(said);
                }
                self.process();
            }
            WorkerEvent::CameraFailed(why) => {
                let issue = Issue {
                    title: tr("Virtual camera problem"), text: why, actions: Vec::new(), kind: "warn".into(), details: String::new(), tell_dismiss: false,
                };
                self.state.borrow_mut().banners.show(&format!("vcam:{}", source.id_str()), issue, Until::CameraStops(source.id_str().into()));
                self.show_banners();
            }
        }
        drop(worker);
    }

    fn worker_rate(self: &Rc<Self>, source: &SourceRef, fps: f64, size: (u32, u32)) {
        let text = format!("{fps:.1}");
        source.state.borrow_mut().fps_text = text.clone();
        if !crate::session::same(&self.streams.flow.borrow().sessions.focus, source) {
            return;
        }
        self.set("fps", text); // the status already gives the size
        if source.state.borrow().pending_resolution == Some(size) {
            self.clear_pending_resolution(source);
        }
    }

    /// _on_worker_status: the status bar for the shown stream, the tile and recovery for the others. `running` is what an "ok" sentence says.
    pub fn worker_status(self: &Rc<Self>, source: &SourceRef, kind: &str, msg: &str, running: Option<Running>) {
        match &running {
            Some(running) => source.state.borrow_mut().note_running(running),
            None => source.state.borrow_mut().note_status(kind, msg),
        }
        if matches!(kind, "info" | "ok" | "waiting" | "reconnecting" | "error" | "warn") {
            // The camera is in the label already
            let logged = running.as_ref().map_or_else(|| msg.to_string(), Running::log_line);
            log::info!("{}: {logged}", crate::session::stream_label(source));
        }
        let (active, several) = {
            let flow = self.streams.flow.borrow();
            (crate::session::same(&flow.sessions.focus, source), flow.sessions.streams.len() > 1)
        };
        if several && matches!(kind, "ok" | "waiting" | "reconnecting" | "warn") {
            self.refresh_tiles(); // its tile says how it's doing
        }
        if !active {
            match kind {
                "waiting" | "reconnecting" => self.with_flow(|flow, host| flow.begin_recovery(host, Some(source.clone()))),
                "ok" => self.camera_connected(source, false),
                "idle" if source.has_session() => self.ended_by_itself(source, true),
                _ => {}
            }
            if matches!(kind, "info" | "warn" | "waiting" | "reconnecting") {
                self.tell_trouble(source);
            }
            return;
        }
        match kind {
            "net" => {
                source.state.borrow_mut().arrival_slow = false;
                self.set("net", msg.to_string());
                self.show_slow(source, false, false);
            }
            "net_warn" => {
                source.state.borrow_mut().arrival_slow = true;
                self.set("net", msg.to_string());
                self.on_slow_arrival(source);
            }
            "ok" => {
                self.set_status_for(Some(source), msg, "ok");
                self.set_status_parts(running.as_ref());
                self.set_behind(source, false);
                self.camera_connected(source, true);
            }
            "warn" => self.set_status_for(Some(source), msg, "warn"),
            "waiting" => {
                // No first frame yet: maybe the route died between waking the phone and now
                self.set_status_for(Some(source), msg, "warn");
                self.with_flow(|flow, host| flow.begin_recovery(host, None));
            }
            "reconnecting" => {
                self.start_reconnecting_animation(Some(source), msg);
                self.with_flow(|flow, host| flow.begin_recovery(host, None));
            }
            "idle" => {
                self.clear_pending_resolution(source);
                self.set("fps", "-");
                self.set("net-tone", "");
                self.set("net", "-");
                self.set_status_for(Some(source), msg, "dim");
                if source.has_session() {
                    // Stop takes the worker out first, so this is a worker that ended by itself: tidy up like a Stop.
                    self.ended_by_itself(source, false);
                }
            }
            _ => self.set_status_for(Some(source), msg, "dim"),
        }
        if matches!(kind, "info" | "warn" | "waiting" | "reconnecting") {
            self.tell_trouble(source);
        }
    }

    /// Takes in why a source without a picture gives none and shows its banner: at once for a reason that takes a person, else once it has
    /// been gone a while.
    fn tell_trouble(self: &Rc<Self>, source: &SourceRef) {
        if !source.has_session() || source.state.borrow().connected {
            return;
        }
        let trouble = source.kind.trouble();
        let (gone_long, told) = {
            let mut st = source.state.borrow_mut();
            st.trouble = trouble.clone();
            (st.gone_long, st.told.clone())
        };
        self.refresh_tiles();
        self.tell_states(&self.streams.flow.borrow());
        let key = format!("stopped:{}", source.id_str());
        let (title, text, actions) = match trouble {
            Some(trouble) if gone_long || trouble.mends != Mends::Waiting => no_video_issue(source.id_str(), &source.kind.name(), trouble),
            _ if gone_long => (fill(&tr("Can't reach {name}"), &[("name", &source.kind.name())]), source.kind.lost_hint(), vec![]),
            _ => {
                if told.is_some() && self.state.borrow().banners.issue(&key).is_some() {
                    source.state.borrow_mut().told = None;
                    self.clear_issue(&key);
                }
                return;
            }
        };
        let says = (title, text);
        if told.as_ref() == Some(&says) {
            return;
        }
        source.kind.note_unreachable(true);
        source.state.borrow_mut().told = Some(says.clone());
        Window::show_issue(self, &key, &says.0, &says.1, actions, Until::CameraConnectsOrStops(source.id_str().into()));
    }

    /// Tells the plugins how every stream is doing, when that changed.
    fn tell_states(&self, flow: &StreamFlow) {
        let states: Vec<telescope_core::event::StreamState> = flow.sessions.streams.iter().map(|source| {
            let (word, kind) = crate::cameras::word(source, flow.cover.on());
            let text = source.state.borrow().trouble.as_ref().map(|t| t.text.clone()).unwrap_or_default();
            telescope_core::event::StreamState { source_id: source.id_str().into(), kind: kind.trim_start_matches("status_").into(), word, text }
        }).collect();
        if *self.streams.states.borrow() != states {
            self.streams.states.replace(states.clone());
            self.state.borrow().bus.emit(Event::StreamStates { states });
        }
    }

    fn camera_connected(self: &Rc<Self>, source: &SourceRef, shown: bool) {
        source.state.borrow_mut().forget_trouble();
        self.tell_states(&self.streams.flow.borrow());
        {
            let mut st = self.state.borrow_mut();
            st.banners.camera_connected(source.id_str(), shown);
            st.bus.emit(Event::StreamConnected { source_id: source.id_str().into() });
        }
        self.process();
    }

    fn ended_by_itself(self: &Rc<Self>, source: &SourceRef, background: bool) {
        log::warn!("{}: The stream worker ended by itself", crate::session::stream_label(source));
        let s = source.clone();
        self.with_flow(move |flow, host| {
            flow.stop_reason = ENDED_BY_ITSELF;
            flow.stop(host, true, Some(s), false);
        });
        let title = if background {
            fill(&tr("The stream from {name} stopped unexpectedly"), &[("name", &source.kind.name())])
        } else {
            tr("The stream stopped unexpectedly")
        };
        self.show_issue(&format!("stopped:{}", source.id_str()), &title, &tr("Copy diagnostics has the details."),
                        vec![start_action(source.id.clone())], Until::CameraConnects(source.id_str().into()));
    }

    /// _on_slow_arrival: frames arrive under the rate asked for. If the phone's camera makes about that many, it's not the link.
    fn on_slow_arrival(self: &Rc<Self>, source: &SourceRef) {
        let arrival = self.worker_of(source).map(|w| w.inner.last_arrival_fps()).filter(|a| *a > 0.0);
        let quiet = { let st = source.state.borrow(); !st.recovering && st.settling_reports == 0 };
        match (arrival.filter(|_| quiet), source.kind.as_phone(), source.session()) {
            (Some(arrival), Some(phone), Some(session)) => match phone.camera_limits(arrival) {
                Some(limited) => self.show_slow(source, true, limited),
                None => phone.ask_camera_rate(session.id, arrival),
            },
            (Some(arrival), None, _) => self.show_slow(source, true, source.kind.camera_limited(arrival)),
            _ => self.show_slow(source, true, false), // nothing to ask, or nothing to say yet
        }
    }

    fn show_slow(self: &Rc<Self>, source: &SourceRef, slow: bool, camera_limited: bool) {
        let behind = slow && !camera_limited;
        self.set("net-tone", if behind { "warn" } else { "" });
        let rates = source.kind.as_phone().map(|p| p.rates()).unwrap_or_default();
        let tip = if !slow || !camera_limited {
            String::new()
        } else if rates.heat > 0 && (rates.dynamic == 0 || rates.heat <= rates.dynamic) {
            fill(&tr("The phone got hot and lowered the frame rate to {fps} fps."), &[("fps", &rates.heat.to_string())])
        } else if rates.dynamic > 0 {
            fill(&tr("Dynamic lowered the frame rate to {fps} fps to keep up with a slow connection."), &[("fps", &rates.dynamic.to_string())])
        } else if source.kind.as_phone().is_none() {
            tr("The camera is producing fewer frames than requested. Dim light lowers the frame rate.")
        } else {
            tr("The phone's camera is producing fewer frames than requested. Dim light lowers the frame rate.")
        };
        self.set("fps-tip", tip);
        self.note_throughput(source, behind);
    }

    /// A dropped stream isn't slow, and the first report after it's back still counts the gap, so neither says.
    fn note_throughput(self: &Rc<Self>, source: &SourceRef, behind: bool) {
        if source.recovering() {
            return;
        }
        let settling = source.state.borrow().settling_reports;
        if settling > 0 {
            source.state.borrow_mut().settling_reports -= 1;
            return;
        }
        self.set_behind(source, behind);
    }

    fn set_behind(self: &Rc<Self>, source: &SourceRef, behind: bool) {
        if source.state.borrow().behind != behind {
            source.state.borrow_mut().behind = behind;
            self.state.borrow_mut().bus.emit(Event::StreamBehind { source_id: source.id_str().into(), behind });
        }
    }

    /// Puts what `source` keeps as its status back in the status bar.
    pub(crate) fn show_status(&self, source: &SourceRef) {
        let state = source.state.borrow();
        let ((msg, kind), running) = (state.status.clone(), state.running.clone());
        drop(state);
        self.set_status(&msg, &kind);
        self.set_status_parts(running.as_ref());
    }

    /// _set_status: only trouble gets a colour.
    pub fn set_status(&self, msg: &str, kind: &str) {
        self.set_status_for(None, msg, kind);
    }

    /// set_status for a stream: the log line says which.
    pub fn set_status_for(&self, source: Option<&SourceRef>, msg: &str, kind: &str) {
        telescope_core::diagnostics::events().note(&status_line(source, msg));
        if let Some((timer, _, _)) = self.streams.reconnecting.borrow().as_ref() {
            timer.stop();
        }
        // The Connection card says how far connecting has got
        self.set("spoken-status", if kind == "dim" { String::new() } else { msg.to_string() });
        let off = { let st = self.state.borrow(); (kind == "ok" && st.camera_cover.on()).then_some(st.mic.0) };
        let kind = match kind { "warn" => "status_warn", "err" => "status_err", _ => "status_dim" };
        self.set("status", match off {
            Some(true) => tr("Camera off"),
            Some(false) => tr("Camera and mic off"),
            None => msg.to_string(),
        });
        self.set("status-kind", kind);
    }

    /// Reconnecting status with its dots counting up once a second.
    fn start_reconnecting_animation(self: &Rc<Self>, source: Option<&SourceRef>, base: &str) {
        telescope_core::diagnostics::events().note(&status_line(source, base));
        // A text that ends a sentence already would get one dot too many
        let base = base.trim_end_matches(['.', '\u{2026}']);
        let render = |w: &Window, base: &str, dots: u32| {
            w.set("status-kind", "status_warn");
            w.set("status", format!("{base}{}", ".".repeat(dots as usize)));
        };
        render(self, base, 1);
        self.set("spoken-status", base.to_string());
        let timer = slint::Timer::default();
        let weak = Rc::downgrade(self);
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
            if let Some(w) = weak.upgrade() {
                if let Some((_, base, dots)) = w.streams.reconnecting.borrow().as_ref() {
                    dots.set(dots.get() % 3 + 1);
                    render(&w, base, dots.get());
                }
            }
        });
        *self.streams.reconnecting.borrow_mut() = Some((timer, base.to_string(), Cell::new(1)));
    }

    /// A phone's or source's icon as the kit's SourceIcon takes it: its name, what it comes from and the colour a person gave it.
    pub(crate) fn source_look(&self, id: &str) -> SourceLook {
        let about = self.streams.plugin_sources.borrow().get(id).map(|s| s.lock().unwrap().about());
        let (icon, system) = match about {
            Some(about) => (if about.icon.is_empty() { "camera".into() } else { about.icon }, about.system),
            None if telescope_core::source::is_phone_id(id) || self.source_there(id) => ("phone".into(), "android".into()),
            None => ("camera".into(), String::new()), // unplugged
        };
        let colour = self.services.as_ref().and_then(|s| s.link.source_colour(id)).unwrap_or_default();
        SourceLook { icon, system, colour }
    }

    /// source_look() as a row's fields.
    pub(crate) fn source_icon(&self, id: &str) -> [(String, SValue); 3] {
        look_fields(self.source_look(id))
    }

    /// The tile row: one per stream while there's more than one.
    pub fn refresh_tiles(&self) {
        let flow = self.streams.flow.borrow();
        let s = &flow.sessions;
        let covered = flow.cover.on();
        let mut entries: Vec<(SourceRef, u32, String, &str)> = s.streams.iter().map(|src| {
            let st = src.state.borrow();
            let slot = st.slot;
            drop(st);
            let (state, kind) = crate::cameras::word(src, covered);
            (src.clone(), slot, state, kind)
        }).collect();
        if !s.streams.is_empty() {
            if let Some(src) = s.wake_source.clone().filter(|_| s.waking) {
                entries.push((src.clone(), flow.slot_for(&src), tr("Starting"), "status_dim"));
            }
            if let Some(src) = s.pending.clone() {
                entries.push((src.clone(), flow.slot_for(&src), tr("Waiting"), "status_dim"));
            }
        }
        let joined = self.state.try_borrow().map(|st| st.picture.clone()).ok().filter(|p| p.on);
        // Translators: under a stream's tile, the virtual camera it goes to
        let goes_to = |slot| fill(&tr("to {output}"), &[("output", &self.output_name(slot))]);
        let grid = self.state.try_borrow().map(|st| st.grid.borrow().clone()).unwrap_or_default();
        let sender = || self.sender_words().map(|s| s.name).unwrap_or_default();
        let where_to = |id: &str, slot: u32| {
            let inside = joined.as_ref().map(|p| p.cameras.iter().any(|(camera, _)| camera == id));
            if telescope_core::output::goes_nowhere(slot) && grid.is_sent(id) {
                // Translators: under a stream's tile, what it goes out through: "to PipeWire output"
                let out = fill(&tr("to {output}"), &[("output", &sender())]);
                return if inside == Some(true) { tr("{place}, in One picture").field("place", out) } else { out };
            }
            match inside {
                Some(inside) if slot == 0 || telescope_core::output::goes_nowhere(slot) => if inside { tr("in One picture") } else { tr("not in this layout") },
                Some(true) => tr("{place}, in One picture").field("place", goes_to(slot)),
                _ if telescope_core::output::goes_nowhere(slot) => tr("for One picture"),
                _ => goes_to(slot),
            }
        };
        // No stream on the Telescope camera draws the joined picture any more
        let nowhere = joined.is_some() && !entries.iter().any(|(_, slot, ..)| *slot == 0);
        let (rows, row_ids): (Vec<SValue>, Vec<String>) = if entries.len() > 1 {
            let mut row_ids = Vec::with_capacity(entries.len() + 1);
            let picture = joined.as_ref().zip(self.picture_plugin()).map(|(now, (_, spec))| {
                row_ids.push(crate::cameras::PICTURE_ID.to_string());
                let layouts: Vec<SValue> = now.layouts.iter().map(|name| SValue::String(name.as_str().into())).collect();
                let current = now.layouts.iter().position(|name| *name == now.layout).map_or(-1.0, |at| at as f64);
                SValue::Struct(Struct::from_iter(look_fields(SourceLook { icon: spec.icon.clone(), ..Default::default() }).into_iter().chain([
                    ("id".to_string(), SValue::String(crate::cameras::PICTURE_ID.into())),
                    ("name".to_string(), SValue::String(spec.short.as_str().into())),
                    // Translators: under the joined picture's tile, when no virtual camera shows it
                    ("output".to_string(), SValue::String(if nowhere { tr("not going out") } else { goes_to(0) }.into())),
                    ("stop-label".to_string(), SValue::String(Default::default())),
                    ("state".to_string(), SValue::String(if nowhere { tr(crate::cameras::NO_CARRIER) } else if covered { tr("Camera off") } else { String::new() }.into())),
                    ("kind".to_string(), SValue::String(if nowhere { "status_warn" } else if covered { "status_dim" } else { "status_ok" }.into())),
                    ("focused".to_string(), SValue::Bool(false)),
                    ("joined".to_string(), SValue::Bool(true)),
                    ("layouts".to_string(), SValue::Model(ModelRc::new(VecModel::from(layouts)))),
                    ("layout".to_string(), SValue::Number(current)),
                ])))
            });
            let rows = picture.into_iter().chain(entries.iter().map(|(src, slot, state, kind)| {
                let name = src.kind.name();
                row_ids.push(src.id_str().to_string());
                let look = self.source_icon(src.id_str());
                SValue::Struct(Struct::from_iter(look.into_iter().chain([
                    ("id".to_string(), SValue::String(src.id_str().into())),
                    ("name".to_string(), SValue::String(name.as_str().into())),
                    ("output".to_string(), SValue::String(where_to(src.id_str(), *slot).into())),
                    ("stop-label".to_string(), SValue::String(fill(&tr("Stop streaming {name}"), &[("name", &name)]).into())),
                    ("state".to_string(), SValue::String(state.as_str().into())),
                    ("kind".to_string(), SValue::String((*kind).into())),
                    ("focused".to_string(), SValue::Bool(crate::session::same(&s.focus, src))),
                    ("joined".to_string(), SValue::Bool(false)),
                    ("layouts".to_string(), SValue::Model(ModelRc::new(VecModel::<SValue>::default()))),
                    ("layout".to_string(), SValue::Number(-1.0)),
                ])))
            })).collect();
            (rows, row_ids)
        } else {
            (Vec::new(), Vec::new())
        };
        let ids: Vec<String> = entries.iter().map(|(src, ..)| src.id_str().to_string()).chain(joined.filter(|_| !nowhere).map(|_| crate::cameras::PICTURE_ID.to_string())).collect();
        let before = self.streams.thumbs.borrow().len();
        self.streams.thumbs.borrow_mut().retain(|id, _| ids.contains(id));
        let lost = self.streams.thumbs.borrow().len() != before;
        self.streams.thumb_asked.borrow_mut().retain(|id, _| ids.contains(id));
        self.streams.thumb_runs.borrow_mut().retain(|id, _| ids.contains(id));
        // Each picture that comes goes to its row as well, so only other rows or a picture that went need the list made again
        if lost || *self.streams.tile_ids.borrow() != row_ids {
            let thumbs = self.streams.thumbs.borrow();
            self.streams.tile_thumbs.set_vec(row_ids.iter().map(|id| SValue::Image(thumbs.get(id).map(|(image, _)| image.clone()).unwrap_or_default())).collect::<Vec<_>>());
            *self.streams.tile_ids.borrow_mut() = row_ids;
        }
        let rows = SValue::Model(ModelRc::new(VecModel::from(rows)));
        if !crate::same::keyed_rows(&self.ui, "tiles", &rows) {
            let _ = crate::same::set(&self.ui, "tiles", rows);
        }
    }

    /// _update_thumbnails: each tile gets its stream's newest frame, small, while there are tiles and someone can see them.
    pub fn update_thumbnails(&self) {
        let window = self.ui.window();
        let cameras = self.cameras.open.get();
        if (self.streams.tile_ids.borrow().is_empty() && !cameras) || !window.is_visible() || window.is_minimized() {
            return;
        }
        let Some(services) = &self.services else { return };
        // Pictures the thread finished since the last look first, then the frames that came after them
        self.show_finished_thumbnails();
        let mut worker = self.streams.thumb_worker.borrow_mut();
        if worker.is_none() && !self.streams.thumb_failed.get() {
            let weak = self.ui.as_weak();
            *worker = ThumbWorker::start(services.media.scaler(), move || {
                let _ = weak.upgrade_in_event_loop(|_| with_window(|w| w.show_finished_thumbnails()));
            });
            self.streams.thumb_failed.set(worker.is_none());
        }
        let Some(worker) = worker.as_ref() else { return };
        let flow = self.streams.flow.borrow();
        // The stream the joined picture goes out on: its tile shows that camera alone
        let own = self.picture_plugin().map(|(_, spec)| spec.own).filter(|_| self.state.borrow().picture.on);
        let big = cameras.then(|| self.camera_picture_size()).flatten();
        for src in &flow.sessions.streams {
            let Some(stream) = self.worker_of(src) else { continue };
            let slot = stream.inner.slot();
            if flow.cover.on() && slot.owes_hiding(None) {
                continue; // its last picture is from before the camera went off, for as long as nothing newer comes
            }
            let latest = slot.latest_picture();
            let on_place = big.filter(|_| self.place_shown(src).is_some()).unwrap_or(THUMB);
            match own.as_ref().filter(|_| src.slot() == 0) {
                Some(own) => {
                    self.ask_thumbnail(worker, crate::cameras::PICTURE_ID, latest, on_place);
                    self.ask_thumbnail(worker, src.id_str(), own().map(|p| { let number = p.metadata().number; (p, number) }), THUMB);
                }
                None => self.ask_thumbnail(worker, src.id_str(), latest, on_place),
            }
        }
    }

    /// The pictures on the tiles and places go, also those being made: they're from before the camera went off or on.
    fn forget_thumbnails(&self) {
        self.streams.thumbs.borrow_mut().clear();
        self.streams.thumb_asked.borrow_mut().clear();
        self.streams.thumb_runs.borrow_mut().clear();
        self.streams.tile_ids.borrow_mut().clear(); // so the row is made again
    }

    /// Has a picture made small for a tile or a place, once for each frame.
    fn ask_thumbnail(&self, worker: &ThumbWorker, id: &str, picture: Option<(telescope_core::media::PipelineFrame, u64)>, (width, height): (f32, f32)) {
        let Some((picture, number)) = picture else { return };
        let shown = self.streams.thumbs.borrow().get(id).is_some_and(|(_, shown)| *shown == number);
        if shown || self.streams.thumb_asked.borrow().get(id) == Some(&number) {
            return;
        }
        let scale = self.ui.window().scale_factor();
        let room = ((width * scale).round() as u32, (height * scale).round() as u32);
        let size = crate::preview::fit_within((picture.metadata().width, picture.metadata().height), room);
        let run = *self.streams.thumb_runs.borrow_mut().entry(id.to_string()).or_insert_with(|| {
            self.streams.thumb_run_count.set(self.streams.thumb_run_count.get() + 1);
            self.streams.thumb_run_count.get()
        });
        worker.ask(id.to_string(), ThumbJob { picture, number, run, size });
        self.streams.thumb_asked.borrow_mut().insert(id.to_string(), number);
    }

    /// Puts the pictures the thumbnail thread has finished on their tiles.
    fn show_finished_thumbnails(&self) {
        use slint::Model;
        let finished = self.streams.thumb_worker.borrow().as_ref().map(|w| w.take()).unwrap_or_default();
        if finished.is_empty() {
            return;
        }
        let flow = self.streams.flow.borrow();
        let tile_ids = self.streams.tile_ids.borrow();
        for (id, (buffer, number, run)) in finished {
            // A stream that ended meanwhile has no tile to show it on, and one that took its id since isn't the picture's
            let joined = id == crate::cameras::PICTURE_ID;
            let source = if joined { flow.at(0) } else { flow.sessions.find(Some(&id)) };
            let Some(source) = source.filter(|_| self.streams.thumb_runs.borrow().get(&id) == Some(&run)) else { continue };
            let image = slint::Image::from_rgba8_premultiplied(buffer);
            self.streams.thumbs.borrow_mut().insert(id.clone(), (image.clone(), number));
            if let Some(place) = if joined { Some(0) } else { self.place_shown(&source) } {
                self.show_camera_picture(place, &image);
            }
            if let Some(row) = tile_ids.iter().position(|tile_id| tile_id == &id) {
                self.streams.tile_thumbs.set_row_data(row, SValue::Image(image));
            }
        }
    }

    fn show_issue(self: &Rc<Self>, key: &str, title: &str, text: &str, actions: Vec<IssueAction>, until: Until) {
        self.state.borrow_mut().banners.show(key, Issue {
            title: title.into(), text: text.into(), actions, kind: "warn".into(), details: String::new(), tell_dismiss: false,
        }, until);
        self.show_banners();
    }

    fn clear_issue(&self, key: &str) {
        self.state.borrow_mut().banners.clear(Some(key), None);
        self.show_banners();
    }

    // ── What phones' threads report ──

    /// The one way in for what phones' threads found out: an answer whose wake or stream is over goes no further.
    pub fn phone_report(self: &Rc<Self>, Report { source_id, run, answer }: Report) {
        let source = self.source(Some(source_id.as_str()).filter(|s| !s.is_empty()));
        let phone = source.kind.as_phone();
        let session_id = match run {
            Run::Wake(id) if phone.is_some_and(|p| p.wake_id() == id) && self.streams.flow.borrow().sessions.is_waking(source.id.as_deref()) => id,
            Run::Stream(id) if source.session().is_some_and(|s| s.id == id) => id,
            Run::Wake(_) | Run::Stream(_) => {
                log::debug!("{}: an answer came after its run ended", crate::session::stream_label(&source));
                if let (Answer::WakeDone(Ok(session)), Some(phone)) = (answer, phone) {
                    // Stopped while it woke: the stop may have reached the phone first, leaving its camera on
                    let waking_again = crate::session::same(&self.streams.flow.borrow().sessions.wake_source, &source);
                    if !waking_again && !source.has_session() {
                        phone.stop_late(session);
                    }
                }
                return;
            }
        };
        match answer {
            Answer::WakeProgress(text, opens) => self.with_flow(|flow, host| {
                host.source_status(&source, &text, "dim");
                if opens {
                    flow.camera_opens(host, &source);
                }
            }),
            Answer::WakeDone(Ok(session)) => {
                let Some(phone) = phone else { return };
                phone.woke(session);
                self.with_flow(|flow, host| flow.wake_done(host, &source, true, ""));
            }
            Answer::WakeDone(Err(Some(reason))) => self.with_flow(|flow, host| flow.wake_done(host, &source, false, &reason)),
            Answer::WakeDone(Err(None)) => self.with_flow(|flow, host| flow.wake_refused(host, &source)),
            Answer::State(state) => self.apply_state(&source, session_id, state),
            Answer::Polled(state) => self.state_polled(&source, session_id, state),
            Answer::LensSwitched(number) => {
                if crate::session::same(&self.streams.flow.borrow().sessions.focus, &source) {
                    self.state.borrow_mut().vc.lens_switched(number, crate::shell::now_s());
                }
            }
            Answer::ControlRefused { action, error } => {
                let shown = crate::session::same(&self.streams.flow.borrow().sessions.focus, &source);
                self.state.borrow().bus.emit(Event::PhoneControlRefused { source_id, session: session_id, shown, action, error });
                self.process();
            }
            Answer::RecoveryProbed { generation, resolution } => recovery_probed(self, &source, generation, &resolution),
            Answer::VersionChecked { phone, version } => crate::sources::version_checked(&source, &phone, &version),
            Answer::MoveFailed => {
                if let Some(phone) = phone {
                    phone.move_failed();
                }
            }
            Answer::Alive(ok) => on_alive(self, &source, ok),
            Answer::CameraCheck(state) => on_camera_check(self, &source, state.as_ref()),
            Answer::HandedOver { url, opened } => {
                if phone.is_some_and(|p| p.handed_over(&url, &opened)) {
                    self.moved_over(&source, None, &url);
                }
            }
            Answer::Moved { generation, route, session } => {
                let (Some(phone), Some(current)) = (phone, source.session()) else { return };
                if !source.recovering() || generation != phone.recovery_generation() {
                    phone.move_too_late(session); // the stream came back meanwhile, and the route this opened may be gone
                    return;
                }
                let url = session.video_url();
                let opener: crate::worker::Opener = { let s = Arc::clone(&session); Arc::new(move |stop| s.open_video_stoppable(stop).map(|o| crate::worker::Opened::of_session(&*s, o))) };
                let tries = current.worker.as_ref().map_or(0, |w| w.failed_tries());
                phone.moved(route, session, tries);
                let worker = current.worker.as_ref().and_then(|w| self.shell_worker(w));
                if let Some(worker) = &worker {
                    worker.inner.retarget(&url, opener.clone());
                }
                let mut moved = current.clone();
                moved.url = url;
                self.streams.flow.borrow_mut().sessions.add(&source, moved);
                if worker.is_none() {
                    self.with_flow(|flow, host| flow.mic_reconnected(host, &source)); // the mic follows the new route, and nothing else waits for it
                }
            }
            Answer::Heat(state) => {
                if let Some(state) = state {
                    show_heat(self, &source, session_id, &state);
                }
            }
            Answer::CameraRate { arrival, rates } => {
                let Some(phone) = phone else { return };
                let shown = self.is_shown(&source);
                phone.rates_came(shown.then_some(rates));
                if shown && source.state.borrow().arrival_slow {
                    self.show_slow(&source, true, limited_by_camera(rates, arrival));
                }
            }
        }
    }

    /// Host::hand_over_stream (PhoneSource.hand_over): the worker tries link's prepared url next to the running stream.
    pub fn hand_over(self: &Rc<Self>, source_id: &str, route: RouteSpec, url: String) {
        let source = self.source(Some(source_id));
        let worker = source.session().and_then(|s| s.worker).and_then(|w| self.shell_worker(&w));
        let phone = source.kind.as_phone();
        let opener = phone.zip(source.session()).and_then(|(p, s)| p.begin_hand_over(s.id, route, url.clone(), worker.is_none()));
        if !phone.is_some_and(PhoneKind::handing_over) {
            if let Some(link) = self.services.as_ref().map(|s| s.link.clone()) {
                link.drop_route(source_id, false);
            }
        } else if let (Some(opener), Some(worker)) = (opener, worker) {
            if !worker.inner.hand_over(&url, opener) {
                phone.unwrap().hand_over_failed(&url, false);
            }
        }
        self.sync_streams();
    }

    /// PhoneSource.on_moved: the stream runs on url now, with the same control client, and the plugins hear about it as
    /// a reconnect.
    fn moved_over(self: &Rc<Self>, source: &SourceRef, worker: Option<&Rc<ShellWorker>>, url: &str) {
        let Some(phone) = source.kind.as_phone() else { return };
        let Some(current) = source.session() else { return };
        let Some(session) = phone.moved_over(current.id, url) else {
            self.sync_streams();
            return;
        };
        log::info!("{} moved to {url}", source.kind.name());
        if let Some(worker) = worker {
            let s = session.clone();
            worker.inner.set_opener(Arc::new(move |stop| s.open_video_stoppable(stop).map(|o| crate::worker::Opened::of_session(&*s, o))));
        }
        let mut moved = current.clone();
        moved.url = session.video_url();
        let camera_off = moved.worker.is_none();
        self.streams.flow.borrow_mut().sessions.add(source, moved);
        self.with_flow(|flow, host| if camera_off { flow.mic_reconnected(host, source) } else { flow.stream_reconnected(host, source) });
    }

    /// Picks id as Connection does before a start, so its settings are in: the event is
    /// delivered here, as the start runs right after.
    pub(crate) fn selected_now(&self) -> Option<String> {
        self.services.as_ref().and_then(|s| s.link.picked_source()).or_else(|| self.state.borrow().selected.clone())
    }

    /// Whether there's a phone or a source with this id now.
    pub(crate) fn source_there(&self, id: &str) -> bool {
        self.streams.plugin_sources.borrow().contains_key(id) || self.services.as_ref().is_some_and(|s| s.link.phones().iter().any(|p| p.id == id))
    }

    /// What a camera of the grid is called, by its saved name while it isn't there.
    pub(crate) fn camera_name(&self, id: &str) -> String {
        let known = self.source_choices().into_iter().find(|(s, _)| s == id).map(|(_, name)| name);
        let saved = || self.state.borrow().grid.borrow().name_of(id).filter(|n| !n.is_empty());
        // Translators: stands for a camera with no known name, inside another sentence
        known.or_else(saved).unwrap_or_else(|| tr("the camera"))
    }

    fn select_first(self: &Rc<Self>, id: Option<&str>) {
        let Some(id) = id else { return };
        if self.selected_now().as_deref() != Some(id) {
            self.state.borrow_mut().bus.emit(Event::SelectSource { source_id: id.to_string() });
            self.process();
        }
    }

    /// HostSources::add_stream_source. The same source offered again (a new name) carries on streaming.
    pub fn add_plugin_source(self: &Rc<Self>, source: Arc<dyn StreamSource>) {
        let id = source.id();
        let known = self.streams.plugin_sources.borrow().get(&id).cloned();
        match known {
            Some(cell) => *cell.lock().unwrap() = source,
            None => {
                self.streams.plugin_sources.borrow_mut().insert(id.clone(), Arc::new(Mutex::new(source)));
                // Asked for before it was offered, it was taken for a phone
                self.streams.sources.borrow_mut().remove(&id);
                self.state.borrow_mut().banners.source_is_back(&id);
            }
        }
        self.note_changes_only();
        self.announce_sources();
        if self.streams.flow.borrow().sessions.streams.len() > 1 {
            self.refresh_tiles(); // a new name for one that streams
        }
    }

    /// HostSources::remove_stream_source.
    pub fn remove_plugin_source(self: &Rc<Self>, id: &str) {
        if !self.streams.plugin_sources.borrow().contains_key(id) {
            return;
        }
        // A tile waiting next to the streams for it goes too: what it waits for can't come any more
        let waiting = self.streams.flow.borrow().sessions.pending.as_ref().is_some_and(|p| p.id.as_deref() == Some(id));
        if waiting || self.streams.flow.borrow().sessions.is_streaming_from(Some(id)) {
            self.with_flow(|flow, host| {
                flow.stop_reason = SOURCE_GONE;
                flow.stop_stream(host, Some(id));
            });
        }
        let idle = self.streams.flow.borrow().sessions.streams.is_empty();
        // Another of the cameras that are picked, before any other source
        let others = self.state.borrow().grid.borrow().sources();
        let next = others.into_iter().find(|s| s != id && self.source_there(s))
            .or_else(|| self.streams.plugin_sources.borrow().keys().find(|s| s.as_str() != id).cloned());
        if idle && self.selected_now().as_deref() == Some(id) {
            // select_device tells Connection first, while it still knows the source it's leaving
            self.with_flow(|_, host| host.select_device(next.as_deref()));
        }
        // Waiting for the extra cameras or a start under way, it would be taken for a phone when its turn came
        self.with_flow(|flow, host| flow.forget_queued(host, id));
        self.streams.plugin_sources.borrow_mut().remove(id);
        self.streams.sources.borrow_mut().remove(id);
        self.note_changes_only();
        self.announce_sources();
    }

    /// Sources whose settings are only saved where they differ from the defaults (_save_config's remember_changes_only).
    fn note_changes_only(&self) {
        self.state.borrow_mut().changes_only = self.streams.plugin_sources.borrow().iter()
            .filter(|(_, s)| s.lock().unwrap().remember_changes_only()).map(|(id, _)| id.clone()).collect();
    }

    fn announce_sources(&self) {
        let sources = self.streams.plugin_sources.borrow().iter()
            .map(|(id, s)| {
                let source = s.lock().unwrap();
                telescope_core::event::SourceName { id: id.clone(), name: source.name(), about: source.about() }
            }).collect();
        self.state.borrow_mut().bus.emit(Event::StreamSourcesChanged { sources });
    }

    /// HostSources::stream_source: picked and streamed when nothing streams yet, else next to the others.
    pub fn stream_plugin_source(self: &Rc<Self>, id: &str) {
        let flow = self.streams.flow.borrow();
        let busy = flow.sessions.is_starting() || flow.sessions.is_streaming_from(Some(id));
        let streaming = !flow.sessions.streams.is_empty();
        drop(flow);
        if busy || !self.streams.plugin_sources.borrow().contains_key(id) {
            return;
        }
        if !streaming {
            self.state.borrow_mut().picks_itself = true;
            self.select_first(Some(id));
            self.state.borrow_mut().picks_itself = false;
        }
        // One that comes for a source waiting for it (the Browser camera) takes that one's place
        let grid = self.state.borrow().grid.clone();
        let wanted = grid.borrow().sources().into_iter().find(|s| self.source_there(s) && self.source(Some(s)).kind.redirect().as_deref() == Some(id));
        let place = wanted.and_then(|s| grid.borrow().output_of(&s));
        if place.is_some() && !grid.borrow().holds(id) {
            self.source(Some(id)).state.borrow_mut().keep_slot = place;
        }
        self.with_flow(|flow, host| {
            if streaming {
                return flow.add_stream(host, id);
            }
            if host.selected_device().as_deref() != Some(id) {
                host.select_device(Some(id));
            }
            let source = host.source_by_id(Some(id));
            flow.start(host, false, Some(source));
        });
    }

    fn shell_worker(&self, w: &Rc<dyn Worker>) -> Option<Rc<ShellWorker>> {
        self.streams.workers.borrow().iter().find(|x| Rc::as_ptr(x) as *const () == Rc::as_ptr(w) as *const ()).cloned()
    }

    /// _sync_sensors: the phone sensors follow the stream the panels show (SensorHub.follow), none once it stops, and tell
    /// the plugins when its readings change.
    fn follow_sensors(&self, state: Option<&Value>) {
        let focus = self.streams.flow.borrow().sessions.focus.clone().filter(|s| s.session().is_some());
        let st = self.state.borrow();
        let Some(sensors) = st.link.as_ref().and_then(|l| l.sensors()) else { return };
        let bus = st.bus.sender();
        sensors.set_on_change(Box::new(move |id| bus.emit(Event::SensorsChanged { source_id: id.to_string() })));
        let Some(source) = focus else { return sensors.follow(None, None, None, None) };
        match source.kind.as_phone().and_then(|p| p.still_target()) {
            Some((base, phone)) => sensors.follow(Some(source.id_str()), Some(&base), Some(&phone), state),
            None => sensors.follow(Some(source.id_str()), None, None, state),
        }
    }

    /// A poll's answer goes to the poller as it is: a reading from a stream that has since stopped or restarted is dropped,
    /// and the rest of the app doesn't hear it, or the Camera card would reload from the phone every poll.
    fn state_polled(self: &Rc<Self>, source: &SourceRef, session_id: u64, mut state: Value) {
        if state.get("battery").is_none() && state.get(telescope_core::source::MISSING_CONTROLS).is_none() {
            return;
        }
        let Some(session) = source.session_for_state(session_id, &state) else { return };
        let shown = crate::session::same(&self.streams.flow.borrow().sessions.focus, source);
        // From here on a control carries the revisions this state shows
        session.client.note_state(&mut state);
        telescope_core::stats::Hub::global().note_phone(source.id_str(), &state);
        if shown {
            self.take_in_phone_controls(&state);
        } else {
            let mut st = self.state.borrow_mut();
            let mut kept = st.streams.behind_states.remove(source.id_str());
            telescope_core::control_groups::refresh_live(&mut kept, &state);
            st.streams.behind_states.extend(kept.map(|kept| (source.id_str().to_string(), kept)));
        }
        self.h265_polled(source, &state);
        self.state.borrow().bus.emit(Event::PhonePolled { source_id: source.id_str().into(), session: session_id, shown, state });
        self.process();
    }

    /// Adopt the shown phone's controls, leaving a camera switch on the phone alone even when its zoom changes too.
    fn take_in_phone_controls(self: &Rc<Self>, state: &Value) {
        use telescope_core::control_groups::{phone_moved, phone_zoom_of, revs_of};
        let before = self.state.borrow().streams.phone_state.as_ref().map(revs_of).unwrap_or_default();
        let moved = phone_moved(&before, state);
        if moved.is_empty() {
            telescope_core::control_groups::refresh_live(&mut self.state.borrow_mut().streams.phone_state, state);
            return;
        }
        // A whole state: the plugins that read it see the groups and lens as the phone has them
        self.state.borrow_mut().streams.phone_state = Some(state.clone());
        let camera = state.get("cameras").and_then(Value::as_array).and_then(|c| c.iter().find(|c| c.get("current") == Some(&Value::Bool(true)))).cloned();
        {
            let mut st = self.state.borrow_mut();
            let st = &mut *st;
            if moved.contains(&"zoom") {
                if moved.contains(&"lens") {
                    let said = st.vc.phone_lens_zoomed(&mut st.view, state, crate::shell::now_s());
                    st.apply_said(said);
                } else if let Some((zoom, preview)) = phone_zoom_of(state) {
                    let auto = camera.as_ref().and_then(|c| c.get("lensKind")).is_none_or(|kind| kind == "auto");
                    let said = st.vc.phone_zoomed(&mut st.view, zoom, preview, auto, crate::shell::now_s());
                    st.apply_said(said);
                }
            }
        }
        if moved.contains(&"lens") {
            if let Some(camera) = camera {
                if let Some(id) = camera.get("id").and_then(Value::as_str) {
                    self.state.borrow_mut().vc.note_phone_lens(id);
                }
                let st = self.state.borrow();
                st.bus.emit(Event::PhoneStateUpdated { state: state.clone() });
                st.bus.emit(Event::CameraSwitched { camera });
            }
        }
    }

    /// _apply_state: the phone's state, to the plugins that hear about its stream.
    fn apply_state(self: &Rc<Self>, source: &SourceRef, session_id: u64, mut state: Value) {
        // A camera with nothing to control, or that waits for its key, has no lens to tell about
        if state.get(telescope_core::source::MISSING_CONTROLS).is_some() && state.get("cameras").is_none() {
            return self.state_polled(source, session_id, state);
        }
        let Some(session) = source.session_for_state(session_id, &state) else { return };
        if let Err(e) = telescope_core::models::PhoneState::from_value(&state) {
            log::error!("Phone sent a malformed /v1/state response - not applying it: {e}");
            self.set_status(&tr("The phone sent data this version can't read. Update both apps to the same version."), "err");
            return;
        }
        let shown = crate::session::same(&self.streams.flow.borrow().sessions.focus, source);
        if !shown && self.codec_trouble(source, &state) {
            if self.streams.flow.borrow().sessions.is_starting() {
                // The panels belong to that start for now
                let held = (source.clone(), session_id, state.clone());
                self.streams.flow.borrow_mut().sessions.held_states.insert(source.id_str().into(), held);
            } else {
                let s = source.clone();
                self.with_flow(move |flow, host| flow.move_focus(host, &s)); // Stream output falls back, or stops and says why, for the panels' stream
            }
        }
        let focused = crate::session::same(&self.streams.flow.borrow().sessions.focus, source);
        session.client.note_state(&mut state);
        self.h265_polled(source, &state);
        telescope_core::stats::Hub::global().note_phone(source.id_str(), &state);
        self.state.borrow().bus.emit(Event::StreamState { source_id: source.id_str().into(), state: state.clone() });
        // What each lens can take, from every stream's state and not only the shown one's
        if let Some(stills) = self.state.borrow().link.as_ref().and_then(|l| l.stills()) {
            stills.note_state(Some(source.id_str()), &state);
        }
        self.fetch_left_photos(source, session_id);
        // Someone zoomed on the camera while the panels showed another one
        let mut zoomed_there = None;
        if !focused {
            self.state.borrow_mut().streams.behind_states.insert(source.id_str().into(), state.clone());
        } else {
            self.follow_sensors(Some(&state));
            let mut st = self.state.borrow_mut();
            let before = st.streams.phone_state.replace(state.clone());
            zoomed_there = before.filter(|before| {
                let moved = telescope_core::control_groups::phone_moved(&telescope_core::control_groups::revs_of(before), &state);
                moved.contains(&"zoom") && !moved.contains(&"lens")
            }).and_then(|_| telescope_core::control_groups::phone_zoom_of(&state));
            st.bus.emit(Event::PhoneStateUpdated { state: state.clone() });
            drop(st);
            self.process();
            if source.session().is_none_or(|s| s.id != session_id) {
                return; // something listening (Monitoring, too hot) stopped the stream just now
            }
        }
        let hearing = self.streams.flow.borrow().sessions.hearing(&self.plugin_list(), source);
        {
            let mut st = self.state.borrow_mut();
            for i in 0..st.slots.len() {
                if hearing.contains(&st.slots[i].info.name) {
                    st.call(i, |p, host| p.on_phone_state(host, &state));
                }
            }
            if hearing.iter().any(|n| n == "view") {
                let st = &mut *st;
                let mut said = st.vc.phone_state(&st.view, &state, crate::shell::now_s());
                if let Some((zoom, preview)) = zoomed_there {
                    said.retain(|said| !matches!(said, crate::view_control::Said::Zoom(..)));
                    said.extend(st.vc.phone_zoomed(&mut st.view, zoom, preview, false, crate::shell::now_s()));
                }
                st.apply_said(said);
            }
        }
        self.process();
        if state.as_object().is_some_and(|o| !o.is_empty()) && source.has_session() {
            on_phone_state(self, source, &state);
            self.process();
        }
    }

    /// _codec_trouble: a stream the panels don't show asks its phone for H.264 (Light, the default) and the phone says it
    /// can't: no encoder at all, or one that failed.
    fn codec_trouble(&self, source: &SourceRef, state: &Value) -> bool {
        // A phone leaves codecs out when it's only MJPEG
        let no_h264 = state.get("cameras").is_some()
            && !state.get("codecs").and_then(Value::as_array).is_some_and(|c| c.iter().any(|x| x == "h264"));
        if !no_h264 && !truthy(state.get("codec_error_code")) {
            return false;
        }
        let cfg = self.state.borrow().file.load();
        crate::profiles::device_config(&cfg, source.id.as_deref(), "stream_output").get("format").and_then(Value::as_str) != Some("mjpeg")
    }

    /// A source's timers: park, the unreachable banner, the next recovery probe, the heat check, the phone's checks while its
    /// camera is off.
    fn source_timer(self: &Rc<Self>, what: &str, sid: &str) {
        let source = self.source(Some(sid).filter(|s| !s.is_empty()));
        match what {
            "park" => {
                self.with_flow(|flow, host| flow.park(host, &source));
                self.process();
            }
            "unreachable" => {
                if !source.recovering() || !source.has_session() {
                    return;
                }
                source.state.borrow_mut().gone_long = true;
                self.tell_trouble(&source);
            }
            "clear_unreachable" => {
                let mut st = source.state.borrow_mut();
                (st.gone_long, st.told) = (false, None);
                drop(st);
                self.clear_issue(&format!("stopped:{}", source.id_str()));
            }
            "clear_camera_gone" => self.clear_issue(&format!("camera_gone:{}", source.id_str())),
            "probe" => {
                if let (Some(p), Some(session)) = (source.kind.as_phone(), source.session()) {
                    if source.recovering() {
                        p.probe(session.id);
                    }
                }
            }
            "heat" => {
                if let (Some(p), Some(session)) = (source.kind.as_phone(), source.session()) {
                    p.check_heat(session.id);
                }
            }
            "alive" => {
                if let (Some(p), Some(session)) = (source.kind.as_phone(), source.session().filter(|s| s.worker.is_none())) {
                    p.check_alive(session.id);
                }
            }
            "camera_on_check" => {
                if let (Some(p), Some(session)) = (source.kind.as_phone(), source.session().filter(|_| !source.camera_off())) {
                    p.check_camera_on(session.id);
                }
            }
            _ => {}
        }
    }

    fn plugin_list(&self) -> Vec<(String, bool)> {
        // The window's view controller hears the shown stream like a plugin that follows the panels
        let mut list: Vec<(String, bool)> = self.state.borrow().slots.iter().map(|s| (s.info.name.clone(), s.info.follows_focus)).collect();
        list.push(("view".into(), true));
        list
    }

    /// At quit: every stream stopped and the phones told, waiting a moment for those stops.
    pub fn stop_streams_for_quit(self: &Rc<Self>) {
        self.stop_streams_for_quit_by(std::time::Instant::now() + Duration::from_secs(2));
    }

    pub fn stop_streams_for_quit_by(self: &Rc<Self>, deadline: std::time::Instant) {
        self.stop_all_because(QUITTING);
        // Its thread may be on the graphics card, and nobody sees another picture
        drop(self.streams.thumb_worker.take());
        for source in self.streams.sources.borrow().values() {
            if let Some(p) = source.kind.as_phone() {
                p.drain_stops(deadline);
            }
        }
    }
}

impl SourceHost for Rc<Window> {
    fn show_issue(&self, key: &str, title: &str, text: &str, actions: Vec<IssueAction>, until: Until) {
        Window::show_issue(self, key, title, text, actions, until);
    }
    fn clear_issue(&self, key: &str) {
        Window::clear_issue(self, key);
    }
    fn is_streaming(&self) -> bool {
        Window::is_streaming(self)
    }
    fn stop_source(&self, source: &SourceRef) {
        let s = source.clone();
        let taking_photo = self.state.borrow().stills.iter().any(|(_, _, id)| id == source.id_str());
        self.with_flow(move |flow, host| {
            flow.stop_reason = if taking_photo { "taking a photo" } else { PHONE_GONE };
            flow.stop(host, false, Some(s), false);
        });
    }
    fn set_camera_on(&self, on: bool) {
        self.state.borrow_mut().effects.push(crate::shell::Effect::CameraOn { on, auto: false });
    }
    fn camera_stayed_off(&self, source: &SourceRef) {
        self.with_flow(|flow, host| flow.camera_stayed_off(host, source));
    }
    fn mic_reconnected(&self, source: &SourceRef) {
        self.with_flow(|flow, host| flow.mic_reconnected(host, source));
    }
    fn lost_contact(&self, source: &SourceRef) {
        let says = tr("Lost the phone - reconnecting");
        source.state.borrow_mut().status = (says.clone(), "warn".into());
        // The status bar is the shown camera's
        if crate::session::same(&self.streams.flow.borrow().sessions.focus, source) {
            self.start_reconnecting_animation(Some(source), &says);
        }
        let s = source.clone();
        self.with_flow(move |flow, host| flow.begin_recovery(host, Some(s)));
    }
}

/// The banner about a source that says why it gives no picture: title, text and buttons.
pub fn no_video_issue(source_id: &str, name: &str, trouble: Trouble) -> (String, String, Vec<IssueAction>) {
    let change = IssueAction { label: tr("Change address"), does: IssueDoes::ChangeAddress { source_id: source_id.into() } };
    let actions = if trouble.mends == Mends::Address { vec![change] } else { vec![] };
    (tr("No video from {name}").field("name", name), trouble.text, actions)
}

pub(crate) struct NoSource;

impl StreamSource for NoSource {
    fn id(&self) -> String {
        String::new()
    }
    fn name(&self) -> String {
        tr("the device")
    }
    fn url(&self) -> String {
        String::new()
    }
    fn prepare(&self, _interactive: bool) -> bool {
        false
    }
    fn open_feed(&self) -> Result<(telescope_core::media::Codec, Box<dyn telescope_core::media::VideoFeed>), String> {
        Err("no services".into())
    }
    fn control_client(&self) -> Option<Box<dyn telescope_core::source::ControlClient>> {
        None
    }
    fn fps(&self) -> u32 {
        30
    }
}

impl FlowHost for Host<'_> {
    fn plugins(&self) -> Vec<(String, bool)> {
        self.w.plugin_list()
    }
    fn stands_in(&self) -> Option<String> {
        self.w.state.borrow().stands_in()
    }
    fn show_selected(&mut self, source_id: Option<&str>) {
        let mut st = self.w.state.borrow_mut();
        st.selected = source_id.map(str::to_string);
        st.sync_preview_source();
        st.bus.emit(Event::SourceShown { source_id: source_id.unwrap_or("").to_string() });
    }
    fn call(&mut self, plugins: &[String], hook: &Hook) {
        self.w.state.borrow_mut().call_hook(plugins, hook);
    }
    fn tell_issue(&mut self, key: &str, action: &str) {
        self.w.tell_issue(key, action);
    }
    fn sync(&mut self, flow: &StreamFlow) {
        self.w.stream_snapshot(flow);
        self.w.camera_snapshot(flow);
    }
    fn emit(&mut self, event: Event) {
        self.w.state.borrow_mut().bus.emit(event);
    }
    fn can_start(&self) -> bool {
        self.w.services.is_some()
    }
    fn camera_ready(&mut self, interactive: bool, source_id: Option<&str>) -> bool {
        let mut state = self.w.state.borrow_mut();
        let Some(i) = state.index("connection") else { return true };
        state.call(i, |plugin, ctx| plugin.ensure_virtual_camera(ctx, interactive, source_id)).unwrap_or(true)
    }
    fn selected_device(&self) -> Option<String> {
        self.w.selected_now()
    }
    fn select_device(&mut self, source_id: Option<&str>) {
        // Connection moves the pick first, as a stream starting next depends on it. Nothing streams when this is asked,
        // and the snapshot only catches up after the flow
        if self.w.selected_now().as_deref() != source_id {
            let mut st = self.w.state.borrow_mut();
            // A start that just came to nothing still reads as waking there, and Connection would leave the pick and its settings to the flow
            (st.streams.streaming, st.streams.starting, st.streams.waking, st.streams.waking_id) = (false, false, false, None);
            st.streams.ids.clear();
            st.streams.next_up.clear();
            st.picks_itself = true;
            st.bus.emit(Event::SelectSource { source_id: source_id.unwrap_or("").to_string() });
            st.deliver_events();
            st.picks_itself = false;
        }
        let prev = self.w.state.borrow().selected.clone();
        if prev.as_deref() != source_id {
            self.w.state.borrow_mut().selected = source_id.map(String::from);
            self.w.state.borrow_mut().effects.push(crate::shell::Effect::SaveSoon);
        }
    }
    fn source_by_id(&mut self, source_id: Option<&str>) -> SourceRef {
        self.w.source(source_id)
    }
    fn plugin_source(&mut self, source_id: &str) -> Option<SourceRef> {
        let known = self.w.streams.plugin_sources.borrow().contains_key(source_id);
        known.then(|| self.w.source(Some(source_id)))
    }
    fn later(&mut self, what: Later) {
        self.w.streams.later.borrow_mut().push(what);
    }
    fn start_problem(&mut self, source_id: Option<&str>, title: &str, text: &str) {
        let several = self.w.state.borrow().grid.borrow().len() > 1;
        let title = match source_id.filter(|_| several) {
            Some(id) => tr("Couldn't start {name}").field("name", self.w.camera_name(id)), // which one it was
            None => title.into(),
        };
        let until = source_id.map_or(Until::Connected, |id| Until::CameraConnects(id.into()));
        self.w.state.borrow_mut().banners.show("start", Issue {
            title, text: text.into(), actions: vec![IssueAction { label: tr("Try again"), does: IssueDoes::StartAgain { source_id: source_id.map(String::from), before: None } }],
            kind: "warn".into(), details: String::new(), tell_dismiss: false,
        }, until);
    }
    fn start_came_to_nothing(&mut self, source_id: &str) {
        self.w.state.borrow_mut().banners.note_start_failed(source_id);
    }
    fn forget_problem(&mut self, source_id: &str) {
        self.w.state.borrow_mut().banners.forget_start_problem(source_id);
    }
    fn source_there(&self, source_id: &str) -> bool {
        self.w.source_there(source_id)
    }
    fn slot_name(&self, slot: u32) -> String {
        self.w.services.as_ref().map_or_else(String::new, |s| s.outputs.slot_label(slot))
    }
    fn clear_issue(&mut self, key: &str) {
        self.w.state.borrow_mut().banners.clear(Some(key), None);
    }
    fn camera_stopped(&mut self, source: &SourceRef) {
        self.w.state.borrow_mut().banners.camera_stopped(source.id_str());
    }
    fn set_start_button(&mut self, streaming: bool) {
        if streaming {
            self.w.show_streaming(1);
        } else {
            self.w.show_idle_button();
        }
    }
    fn start_step(&mut self, slot: u32, step: usize) {
        let outputs = self.w.state.borrow().outputs.clone();
        if let Some(outputs) = outputs {
            outputs.start_step(slot, telescope_core::start::look(crate::appearance::current().start), step);
        }
    }
    fn enable_start(&mut self, enabled: bool) {
        let _ = self.w.ui.set_property("start-enabled", SValue::Bool(enabled));
    }
    fn source_status(&mut self, source: &SourceRef, msg: &str, kind: &str) {
        // The flow only reports on the source it's starting, which is the one the status bar shows
        let mut state = source.state.borrow_mut();
        (state.status, state.running) = ((msg.into(), kind.into()), None);
        drop(state);
        if msg != tr("Not streaming") {
            log::info!("{}: {msg}", crate::session::stream_label(source));
        }
        self.w.set_status_for(Some(source), msg, kind);
    }
    fn show_stream(&mut self, source: &SourceRef) {
        self.w.clear_pending_resolution(source);
        self.w.set("fps-tone", "");
        self.w.set("fps-tip", "");
        self.w.set("net-tone", "");
        let st = source.state.borrow();
        self.w.set("fps", st.fps_text.clone());
        self.w.set("net", st.net_text.clone());
        drop(st);
        self.w.show_status(source);
    }
    fn show_stopped(&mut self) {
        self.w.set("fps", "-");
        self.w.set("fps-tip", "");
        self.w.set("net-tone", "");
        self.w.set("net", "-");
        self.w.set_status(&tr("Not streaming"), "dim");
    }
    fn cover_cameras(&mut self, on: bool) {
        let mut state = self.w.state.borrow_mut();
        state.cover_cameras(on);
        state.save_now(); // a crash right after must not show anybody
        drop(state);
        self.w.forget_thumbnails();
    }
    fn show_camera_off(&mut self) {
        self.w.set("fps", "-");
        self.w.set("fps-tip", "");
        self.w.set("net-tone", "");
        self.w.set("net", "-");
    }
    fn refresh_tiles(&mut self) {}
    fn clear_pending_resolution(&mut self, source: &SourceRef) {
        self.w.clear_pending_resolution(source);
    }
    fn set_behind(&mut self, behind: bool, source: &SourceRef) {
        if source.state.borrow().behind != behind {
            source.state.borrow_mut().behind = behind;
            self.w.state.borrow_mut().bus.emit(Event::StreamBehind { source_id: source.id_str().into(), behind });
        }
    }
    fn save_profile(&mut self, source_id: Option<&str>, plugins: &[String]) {
        self.w.state.borrow_mut().save_profile(source_id, plugins);
    }
    fn let_go(&mut self, next: Option<&str>) {
        self.w.state.borrow_mut().let_go(next);
    }
    fn apply_device_profile(&mut self, source_id: Option<&str>, plugins: &[String]) {
        self.w.state.borrow_mut().apply_profile(source_id, plugins);
        // set_config has no host to refresh its frame step, so the shown stream takes every step again
        self.w.streams.workers.borrow().iter().filter(|w| w.live.get()).for_each(|w| w.steps_due.set(true));
    }
    fn schedule_save(&mut self) {
        self.w.state.borrow_mut().effects.push(crate::shell::Effect::SaveSoon);
    }
    fn canvas_size(&self) -> Option<(u32, u32)> {
        let setup = self.w.state.borrow().plugin_config("setup")?;
        let (width, height) = telescope_core::canvas::canvas_dims(&setup);
        width.zip(height)
    }
    fn slot_ready(&self, slot: u32) -> bool {
        self.w.slot_is_ready(slot)
    }
    fn set_up_slots(&mut self, source_id: &str) {
        self.w.set_up_slots(Some(source_id));
    }
    fn nowhere_to_go(&mut self, source_id: &str) {
        let (w, id) = (self.w.clone(), source_id.to_string());
        slint::Timer::single_shot(Duration::ZERO, move || w.nowhere_to_go(&id));
    }
    fn look_for(&mut self, source_ids: &[String]) {
        let Some(link) = self.w.services.as_ref().map(|s| s.link.clone()) else { return };
        if source_ids.is_empty() {
            return link.forget_looks();
        }
        let phones = source_ids.iter().filter(|id| telescope_core::source::is_phone_id(id));
        for id in phones {
            let (link, id) = (link.clone(), id.clone());
            let _ = std::thread::Builder::new().name("look-for-phone".into()).spawn(move || link.look_for(&id));
        }
    }
    fn setting_up_slots(&self) -> bool {
        self.w.streams.slots.setting_up()
    }
    fn stop_waiting(&mut self, source_id: &str) -> bool {
        self.w.streams.slots.forget(source_id)
    }
    fn end_waiting(&mut self) {
        self.w.streams.slots.forget_all();
    }
    fn slot_came(&mut self, source_id: &str) {
        self.w.state.borrow_mut().banners.source_is_back(source_id);
    }
    fn mic_enabled(&self) -> bool {
        let st = self.w.state.borrow();
        // A Microphone plugin that is off leaves its saved "on" behind, which is no mic
        st.index("microphone").is_some_and(|i| st.slots[i].stopped.is_none())
            && st.plugin_config("microphone").is_some_and(|c| c.get("enabled") == Some(&Value::Bool(true)))
    }
    fn mic_saved_on(&self, source_id: &str) -> bool {
        let st = self.w.state.borrow();
        // Once somebody switched the mic off, an "on" from before doesn't count
        !st.mic_put_off
            && st.index("microphone").is_some_and(|i| st.slots[i].stopped.is_none())
            && crate::profiles::device_plugin_configs(&st.settings_now(), Some(source_id)).get("microphone").is_some_and(|c| c["enabled"] == true)
    }
    fn apply_state(&mut self, session_id: u64, state: &Value, source: &SourceRef) {
        let (w, source, state) = (self.w.clone(), source.clone(), state.clone());
        slint::Timer::single_shot(Duration::ZERO, move || w.apply_state(&source, session_id, state));
    }
    fn new_worker(&mut self, source: &SourceRef, url: &str, params: (Option<u32>, Option<u32>, u32), live: bool,
                  canvas: (Option<u32>, Option<u32>)) -> Rc<dyn Worker> {
        let services = self.w.services.clone().expect("streams need services");
        // Setup's switch counts from the next stream on, as h264_reader.set_hardware does; --vaapi turns it on for a run
        let setup = self.w.state.borrow().plugin_config("setup");
        // A choice made in Setup decides; with none, the stream's own thread looks for the card (finding it opens a decoder, which takes a while)
        let choice = telescope_core::media::hardware_decode_choice(setup.as_ref());
        let card = source.kind.card_decoding();
        let hardware = card && (choice == Some(true) || self.w.opts.as_ref().is_some_and(|o| o.hardware_decode));
        let hardware_default = card && choice.is_none();
        let id = self.w.streams.next_worker.get() + 1;
        self.w.streams.next_worker.set(id);
        let opener = source.kind.opener().unwrap_or_else(|| Arc::new(|_| Err(tr("Couldn't reach the device."))));
        self.w.state.borrow_mut().colour.starts(source.id_str());
        // Before the thread starts, so no frame goes out without them
        let steps = self.w.state.borrow_mut().pipeline_steps(source.id.as_deref().filter(|id| !id.is_empty()));
        // This worker now owns the stream's vision and motion state: an older one for the same source that's slow to end leaves it alone
        self.w.state.borrow().state_owners.claim(source.id_str(), id);
        let vision = self.w.state.borrow().vision_feed().map(|feed| crate::worker::VisionFeed { owner: id, ..feed });
        let setup = WorkerSetup { label: crate::session::stream_label(source), url: url.into(), opener, width: params.0, height: params.1, fps: params.2, canvas,
                                  slot: source.slot(), source_id: source.id_str().into(), hardware_decode: hardware, hardware_default,
                                  plugin_source: source.kind.as_phone().is_none(), waiting_text: source.kind.waiting_text(),
                                  vision, steps, gate: Some(self.w.state.borrow().vc.gate()), idle: Some(self.w.state.borrow().idle.clone()) };
        let slot: Arc<dyn FrameSlot> = services.media.stream_frames().map(|f| f.new_slot()).unwrap_or_else(local_slot);
        let wake_active = Arc::new(std::sync::atomic::AtomicBool::new(live));
        let slot: Arc<dyn FrameSlot> = Arc::new(WakingSlot { inner: slot, pending: self.w.streams.frame_wake.clone(), unwanted: self.w.streams.frame_unwanted.clone(), active: wake_active.clone() });
        let weak = self.w.ui.as_weak();
        let events: crate::worker::Events = Arc::new(move |e| {
            let _ = weak.upgrade_in_event_loop(move |_| with_window(|w| w.worker_event(id, e)));
        });
        let maker = self.w.streams.maker.borrow().clone();
        let inner: Arc<dyn VideoWorker> = match maker {
            Some(make) => make(setup, slot, events),
            None => Arc::new(StreamWorker::start(setup, services.media.clone(), services.outputs.clone(), slot, events)
                .expect("a thread for the stream worker")),
        };
        let worker = Rc::new(ShellWorker { id, inner, live: Cell::new(live), wake_active, steps_due: Cell::new(false), makers: self.w.streams.packet_makers.clone(), lut: RefCell::default() });
        self.w.streams.workers.borrow_mut().push(worker.clone());
        worker
    }
    fn end_worker(&mut self, worker: Rc<dyn Worker>) {
        let Some(w) = self.w.shell_worker(&worker) else { return };
        self.w.streams.workers.borrow_mut().retain(|x| x.id != w.id);
        let inner = w.inner.clone();
        // Vision and motion state and the compare's picture go after the worker has stopped, not before: a frame still in flight would make it again
        let forget = inner.source_id().map(|id| {
            let st = self.w.state.borrow();
            (id.to_string(), st.vision.clone(), st.motion.clone(), st.colour_before.clone(), st.state_owners.clone())
        });
        let owner = w.id;
        let cleaned = self.w.streams.cleaned.clone();
        // Off the UI thread, so a stalled read can't freeze the window, but a stop that goes normally ends before the next worker opens the camera
        let (stopped, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            inner.stop();
            if let Some((id, vision, motion, before, owners)) = forget {
                owners.release(&id, owner, || {
                    if let Some(vision) = vision {
                        vision.drop_stream(&id);
                    }
                    motion.drop_stream(&id);
                    before.lock().unwrap().remove(&id);
                });
            }
            cleaned.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = stopped.send(());
        });
        let _ = wait.recv_timeout(Duration::from_millis(250));
    }
    fn packet_steps(&self, source_id: &str) -> Vec<String> {
        self.w.streams.packet_steps(source_id)
    }
    fn freeze_steps(&mut self, source: &SourceRef) {
        if let Some(w) = self.w.worker_of(source) {
            self.w.state.borrow().colour.settle(COLOUR_SETTLE); // no later refresh reaches a stream behind the panels
            let mut state = self.w.state.borrow_mut();
            state.colour.leave(source.id_str(), true);
            let steps = state.pipeline_steps(w.inner.source_id());
            drop(state);
            w.inner.set_steps(steps);
        }
    }
}

/// Steps came on or off source's H.264, or its decoder changed: a keyframe gives the new one a start and brings back a picture they broke.
/// A phone only has them on H.264; a plugin's source decides for itself in its client.
fn ask_keyframe(source: &SourceRef) {
    if let Some(session) = source.session().filter(|s| source.kind.as_phone().is_none() || s.url.ends_with(".h264") || s.url.ends_with(".udp")) {
        session.client.send(&serde_json::json!({"action": "keyframe"}));
    }
}

/// A stream's slot that wakes the window when a frame lands in it, so the preview paints on arrival instead of looking on a timer.
/// One wake waits at a time: a frame that lands before the window gets to it is simply the one painted (frames drop, never queue).
struct WakingSlot {
    inner: Arc<dyn FrameSlot>,
    pending: Arc<std::sync::atomic::AtomicBool>,
    /// Nothing shows a preview: no wake is asked for, and the window's 10 Hz timer paints once it's shown again.
    unwanted: Arc<std::sync::atomic::AtomicBool>,
    /// True while this stream is the one the preview draws: other streams' frames never wake the UI thread.
    active: Arc<std::sync::atomic::AtomicBool>,
}

impl WakingSlot {
    fn wake(&self) {
        self.wake_with(|| slint::invoke_from_event_loop(|| with_window(|w| w.frame_ready())).is_ok());
    }

    /// `send` asks the event loop to run frame_ready, and says whether it took the job.
    fn wake_with(&self, send: impl FnOnce() -> bool) {
        use std::sync::atomic::Ordering::SeqCst;
        if !self.active.load(SeqCst) || self.unwanted.load(SeqCst) || self.pending.swap(true, SeqCst) {
            return;
        }
        if !send() {
            self.pending.store(false, SeqCst);
        }
    }
}

impl FrameSlot for WakingSlot {
    fn publish_picture_at(&self, frame: telescope_core::media::PipelineFrame, epoch: u64) -> u64 {
        let number = self.inner.publish_picture_at(frame, epoch);
        self.wake();
        number
    }
    fn latest_picture(&self) -> Option<(telescope_core::media::PipelineFrame, u64)> {
        self.inner.latest_picture()
    }
    fn ram_wanted(&self) -> bool {
        self.inner.ram_wanted()
    }
    fn want_ram(&self) {
        self.inner.want_ram();
    }

    fn publish(&self, frame: telescope_core::frame::Frame) -> u64 {
        let number = self.inner.publish(frame);
        self.wake();
        number
    }
    fn publish_at(&self, frame: telescope_core::frame::Frame, epoch: u64) -> u64 {
        let number = self.inner.publish_at(frame, epoch);
        self.wake();
        number
    }
    fn epoch(&self) -> u64 {
        self.inner.epoch()
    }
    fn published_picture(&self) -> Option<telescope_core::media::PipelineFrame> {
        self.inner.published_picture()
    }
    fn set_resting(&self, resting: bool) {
        self.inner.set_resting(resting);
    }
    fn resting(&self) -> bool {
        self.inner.resting()
    }
    fn withhold(&self, on: bool) {
        self.inner.withhold(on);
    }
    fn began_hiding(&self) {
        self.inner.began_hiding();
    }
    fn sending(&self) -> Option<telescope_core::media::Sending<'_>> {
        self.inner.sending()
    }
    fn wait_for_sending(&self) {
        self.inner.wait_for_sending();
    }
    fn leave_only_from(&self, epoch: u64) {
        self.inner.leave_only_from(epoch);
    }
    fn leaves_from(&self) -> u64 {
        self.inner.leaves_from()
    }
    fn hidings(&self) -> u64 {
        self.inner.hidings()
    }
    fn wait_newer_or_hiding(&self, seen: u64, hidings: u64, timeout: Duration) -> bool {
        self.inner.wait_newer_or_hiding(seen, hidings, timeout)
    }
    fn hide_from(&self, epoch: u64) {
        self.inner.hide_from(epoch);
    }
    fn owes_hiding(&self, entered: Option<u64>) -> bool {
        self.inner.owes_hiding(entered)
    }
    fn hidden_soon(&self) -> bool {
        self.inner.hidden_soon()
    }
    fn hiding_epoch(&self) -> u64 {
        self.inner.hiding_epoch()
    }
    fn hiding_done(&self, entered: u64) {
        self.inner.hiding_done(entered);
    }
    fn published(&self) -> Option<telescope_core::frame::Frame> {
        self.inner.published()
    }
    fn replace(&self, frame: telescope_core::frame::Frame, number: u64) -> bool {
        let done = self.inner.replace(frame, number);
        if done {
            self.wake();
        }
        done
    }
    fn replace_if(&self, frame: telescope_core::frame::Frame, number: u64, expected: &Arc<Vec<u8>>) -> bool {
        let done = self.inner.replace_if(frame, number, expected);
        if done {
            self.wake();
        }
        done
    }
    fn latest(&self) -> Option<(telescope_core::frame::Frame, u64)> {
        self.inner.latest()
    }
    fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
        self.inner.wait_newer(seen, timeout)
    }
    fn set_phone_clock(&self, clock: Option<Arc<telescope_core::clock::PhoneClock>>) {
        self.inner.set_phone_clock(clock);
    }
    fn phone_clock(&self) -> Option<Arc<telescope_core::clock::PhoneClock>> {
        self.inner.phone_clock()
    }
    fn near(&self, capture_ns: u64) -> Option<telescope_core::frame::Frame> {
        self.inner.near(capture_ns)
    }
    fn forget_history(&self) {
        self.inner.forget_history();
    }
}

/// A frame slot for a media that keeps none (tests, builds without media): the newest frame only.
fn local_slot() -> Arc<dyn FrameSlot> {
    #[derive(Default)]
    struct S(std::sync::Mutex<(Option<telescope_core::frame::Frame>, u64)>, std::sync::Condvar);
    impl FrameSlot for S {
        fn publish(&self, frame: telescope_core::frame::Frame) -> u64 {
            let mut st = self.0.lock().unwrap();
            st.1 += 1;
            st.0 = Some(frame);
            self.1.notify_all();
            st.1
        }
        fn published(&self) -> Option<telescope_core::frame::Frame> {
            self.0.lock().unwrap().0.clone()
        }
        fn replace(&self, _frame: telescope_core::frame::Frame, _number: u64) -> bool {
            false
        }
        fn latest(&self) -> Option<(telescope_core::frame::Frame, u64)> {
            let st = self.0.lock().unwrap();
            st.0.clone().map(|f| (f, st.1))
        }
        fn wait_newer(&self, seen: u64, timeout: Duration) -> bool {
            let st = self.0.lock().unwrap();
            self.1.wait_timeout_while(st, timeout, |st| st.1 <= seen).unwrap().0 .1 > seen
        }
    }
    Arc::new(S::default())
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::session::{Client, StreamSession};
    use serde_json::json;
    use telescope_core::control_groups::{refresh_live, STATE_READ_TICKET};

    #[test]
    fn a_poll_moves_the_lens_focus_and_leaves_the_rest() {
        let mut kept = Some(json!({"lens_focus": 2.0, "af_state": "focused", "focus_mode": "continuous"}));
        refresh_live(&mut kept, &json!({"lens_focus": 0.5, "focus_mode": "manual", "battery": 80}));
        assert_eq!(kept, Some(json!({"lens_focus": 0.5, "focus_mode": "continuous"})));
    }

    #[test]
    fn late_dispatch_cannot_roll_back_the_shown_state_or_the_clients_revisions() {
        #[derive(Default)]
        struct Revision(Cell<u64>);

        impl Client for Revision {
            fn close(&self) {}
            fn note_state(&self, state: &mut Value) {
                self.0.set(state["revs"]["exposure"].as_u64().unwrap());
            }
        }

        i_slint_backend_testing::init_no_event_loop();
        let dir = telescope_core::testing::scratch_dir("state-dispatch");
        let file = telescope_core::config::ConfigFile::at(dir.join("config.json"));
        let w = crate::window::build(file, |_| Vec::new(), None, None).unwrap();
        let source = w.source(Some("phone"));
        let client = Rc::new(Revision::default());
        let session = |id| StreamSession { id, url: "http://phone/v1/video".into(), client: client.clone(), worker: None };
        let state = |ticket, rev, iso| json!({
            STATE_READ_TICKET: ticket, "revs": {"exposure": rev}, "origin": {"exposure": "phone"},
            "cameras": [], "auto": false, "iso": iso, "frame_iso": iso, "shutter_ns": 10_000_000,
            "wb_manual": false, "ois": true, "focus_mode": "continuous", "focus_distance": 0.0,
            "ae_comp": 0, "nr_mode": 1, "edge_mode": 1, "black_level_lock": false, "torch": false,
            "battery": 80, "charging": false, "battery_temp_c": 25.0,
        });
        {
            let mut flow = w.streams.flow.borrow_mut();
            flow.sessions.add(&source, session(1));
            flow.sessions.focus = Some(source.clone());
        }
        let answer = |id, answer| Report { source_id: "phone".into(), run: Run::Stream(id), answer };
        w.phone_report(answer(1, Answer::State(state(1, 1, 100))));
        let newest = state(4, 4, 800);
        w.phone_report(answer(1, Answer::Polled(newest.clone())));
        w.phone_report(answer(1, Answer::State(state(2, 2, 200))));
        w.phone_report(answer(1, Answer::Polled(state(3, 3, 400))));
        let heat = |ticket| answer(1, Answer::Heat(Some(json!({STATE_READ_TICKET: ticket, "heat_paused": true}))));
        w.phone_report(heat(3));
        assert!(w.state.borrow().banners.issue("heat:phone").is_none());
        w.phone_report(heat(6));
        let hot = w.state.borrow().banners.issue("heat:phone").unwrap().text.clone();
        assert_eq!(w.state.borrow().streams.phone_state, Some(newest));
        assert_eq!(client.0.get(), 4);
        let mut cooler = state(5, 5, 800);
        cooler["heat_width"] = json!(1280);
        cooler["heat_height"] = json!(720);
        w.phone_report(answer(1, Answer::State(cooler)));
        assert_eq!(client.0.get(), 5);
        assert_eq!(w.state.borrow().banners.issue("heat:phone").unwrap().text, hot);

        w.streams.flow.borrow_mut().sessions.add(&source, session(2));
        let restarted = state(1, 1, 200);
        w.phone_report(answer(2, Answer::State(restarted.clone())));
        w.phone_report(answer(1, Answer::Polled(state(5, 5, 1600))));
        assert_eq!(w.state.borrow().streams.phone_state, Some(restarted));
        assert_eq!(client.0.get(), 1);
        crate::window::forget();
    }
}

#[cfg(test)]
mod wake_tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

    #[test]
    fn every_call_on_a_slot_reaches_the_one_inside_the_waking_one() {
        let calls = |source: &str, from: &str| -> std::collections::BTreeSet<String> {
            let body = source.split_once(from).expect(from).1.split_once("\n}\n").unwrap().0;
            body.lines().filter_map(|l| l.strip_prefix("    fn ")?.split_once('(')).map(|(name, _)| name.to_string()).collect()
        };
        let trait_source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../core/src/media.rs")).unwrap();
        let there = calls(&trait_source, "pub trait FrameSlot: Send + Sync {");
        assert!(there.contains("withhold") && there.contains("publish"), "{there:?}");
        let passed_on = calls(include_str!("streams.rs"), "\nimpl FrameSlot for WakingSlot {");
        assert_eq!(there.difference(&passed_on).collect::<Vec<_>>(), Vec::<&String>::new(), "these have a default that does nothing, and the app's streams would get it");
    }

    fn waking() -> WakingSlot {
        WakingSlot { inner: local_slot(), pending: Arc::new(AtomicBool::new(false)), unwanted: Arc::new(AtomicBool::new(false)), active: Arc::new(AtomicBool::new(true)) }
    }

    /// A slot that answers the timing questions, to see them get through the wrapper.
    #[derive(Default)]
    struct Timed(std::sync::Mutex<Option<Arc<telescope_core::clock::PhoneClock>>>);

    impl FrameSlot for Timed {
        fn publish(&self, _frame: telescope_core::frame::Frame) -> u64 {
            0
        }
        fn published(&self) -> Option<telescope_core::frame::Frame> {
            None
        }
        fn replace(&self, _frame: telescope_core::frame::Frame, _number: u64) -> bool {
            false
        }
        fn latest(&self) -> Option<(telescope_core::frame::Frame, u64)> {
            None
        }
        fn wait_newer(&self, _seen: u64, _timeout: Duration) -> bool {
            false
        }
        fn set_phone_clock(&self, clock: Option<Arc<telescope_core::clock::PhoneClock>>) {
            *self.0.lock().unwrap() = clock;
        }
        fn phone_clock(&self) -> Option<Arc<telescope_core::clock::PhoneClock>> {
            self.0.lock().unwrap().clone()
        }
        fn forget_history(&self) {
            *self.0.lock().unwrap() = None;
        }
        fn near(&self, capture_ns: u64) -> Option<telescope_core::frame::Frame> {
            let mut frame = telescope_core::frame::Frame::new(1, 1, telescope_core::frame::PixelFormat::Rgba, vec![0; 4]);
            frame.capture_ns = Some(capture_ns);
            Some(frame)
        }
    }

    #[test]
    fn the_wake_wrapper_passes_history_and_the_phone_clock_through() {
        let slot = WakingSlot { inner: Arc::new(Timed::default()), pending: Arc::new(AtomicBool::new(false)), unwanted: Arc::new(AtomicBool::new(false)), active: Arc::new(AtomicBool::new(true)) };
        assert_eq!(slot.near(42).and_then(|f| f.capture_ns), Some(42), "history questions reach the real slot");
        assert!(slot.phone_clock().is_none());
        slot.set_phone_clock(Some(Arc::new(telescope_core::clock::PhoneClock::default())));
        assert!(slot.phone_clock().is_some(), "the phone clock is kept in the real slot");
        slot.forget_history();
        assert!(slot.phone_clock().is_none(), "forgetting history reaches the real slot too");
    }

    #[test]
    fn frames_that_come_while_a_wake_waits_add_none() {
        let slot = waking();
        let sent = AtomicUsize::new(0);
        for _ in 0..5 {
            slot.wake_with(|| { sent.fetch_add(1, SeqCst); true });
        }
        assert_eq!(sent.load(SeqCst), 1);
        // The window ran it: the next frame wakes it again
        slot.pending.store(false, SeqCst);
        slot.wake_with(|| { sent.fetch_add(1, SeqCst); true });
        assert_eq!(sent.load(SeqCst), 2);
    }

    #[test]
    fn no_wake_is_asked_for_while_nothing_shows_a_preview() {
        let slot = waking();
        slot.unwanted.store(true, SeqCst);
        let sent = AtomicUsize::new(0);
        for _ in 0..30 {
            slot.wake_with(|| { sent.fetch_add(1, SeqCst); true });
        }
        assert_eq!(sent.load(SeqCst), 0);
        slot.unwanted.store(false, SeqCst);
        slot.wake_with(|| { sent.fetch_add(1, SeqCst); true });
        assert_eq!(sent.load(SeqCst), 1);
    }

    #[test]
    fn no_wake_is_asked_for_when_stream_is_not_previewed() {
        let slot = waking();
        slot.active.store(false, SeqCst);
        let sent = AtomicUsize::new(0);
        for _ in 0..30 {
            slot.wake_with(|| { sent.fetch_add(1, SeqCst); true });
        }
        assert_eq!(sent.load(SeqCst), 0);
        slot.active.store(true, SeqCst);
        slot.wake_with(|| { sent.fetch_add(1, SeqCst); true });
        assert_eq!(sent.load(SeqCst), 1);
    }

    #[test]
    fn a_wake_the_event_loop_refused_doesn_t_block_the_next() {
        let slot = waking();
        slot.wake_with(|| false);
        let sent = AtomicUsize::new(0);
        slot.wake_with(|| { sent.fetch_add(1, SeqCst); true });
        assert_eq!(sent.load(SeqCst), 1);
    }
}

#[cfg(test)]
mod thumb_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::mpsc;
    use std::time::Instant;
    use telescope_core::media::Scaler;
    use telescope_core::PixelFormat;

    /// Paints every picture the grey of the first byte of the frame it's given, and holds the first one until it's let go.
    struct Grey {
        seen: mpsc::Sender<u8>,
        hold_first: Option<mpsc::Receiver<()>>,
    }

    impl Scaler for Grey {
        fn rgb(&mut self, frame: &telescope_core::Frame, width: u32, height: u32) -> Vec<u8> {
            let grey = frame.data[0];
            self.seen.send(grey).unwrap();
            if let Some(hold) = self.hold_first.take() {
                let _ = hold.recv_timeout(Duration::from_secs(5));
            }
            vec![grey; width as usize * height as usize * 3]
        }
    }

    fn job(grey: u8, number: u64) -> ThumbJob {
        ThumbJob { picture: telescope_core::Frame::new(2, 2, PixelFormat::Rgba, vec![grey; 16]).into(), number, run: 1, size: (2, 1) }
    }

    fn wait_for(what: &str, cond: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cond() {
            assert!(Instant::now() < deadline, "never happened: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn a_stream_that_has_a_frame_waiting_gets_the_newer_one_instead_and_the_window_is_told() {
        let (seen, scaled) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        let told = Arc::new(AtomicUsize::new(0));
        let ring = told.clone();
        let worker = ThumbWorker::start(Box::new(Grey { seen, hold_first: Some(hold) }), move || {
            ring.fetch_add(1, SeqCst);
        })
        .expect("a thread");
        worker.ask("a".into(), job(1, 10));
        // The first is being scaled: these two come while it is, and only the second is kept
        assert_eq!(scaled.recv_timeout(Duration::from_secs(5)), Ok(1));
        worker.ask("a".into(), job(2, 11));
        worker.ask("a".into(), job(3, 12));
        worker.ask("b".into(), job(4, 13));
        assert!(worker.take().is_empty(), "nothing finished while it's held");
        release.send(()).unwrap();
        wait_for("both streams' pictures", || told.load(SeqCst) >= 2);
        let mut got: Vec<(String, u64, u8)> = worker.take().into_iter().map(|(id, (b, n, _))| (id, n, b.as_bytes()[0])).collect();
        got.sort();
        // b's frame came with a's second and third, so which of them it was scaled with doesn't matter: the newest of each is what's left
        assert_eq!(got, [("a".to_string(), 12, 3), ("b".to_string(), 13, 4)]);
        let scaled_with: Vec<u8> = scaled.try_iter().collect();
        assert!(!scaled_with.contains(&2), "the frame that was replaced is never scaled: {scaled_with:?}");
        assert!(worker.take().is_empty(), "a picture is taken once");
    }

    #[test]
    fn the_end_of_the_process_waits_for_a_picture_being_scaled() {
        use telescope_core::busy::CARD;
        let (seen, scaled) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        let worker = ThumbWorker::start(Box::new(Grey { seen, hold_first: Some(hold) }), || {}).expect("a thread");
        assert!(!CARD.is_busy(), "a thread with nothing to do holds nobody up");
        worker.ask("a".into(), job(1, 10));
        assert_eq!(scaled.recv_timeout(Duration::from_secs(5)), Ok(1));
        assert!(!CARD.wait(Duration::from_millis(20)));
        release.send(()).unwrap();
        assert!(CARD.wait(Duration::from_secs(5)));
    }

    #[test]
    fn a_closed_thumbnail_thread_leaves_the_rest_and_lets_go_of_the_card_last() {
        use telescope_core::busy::CARD;
        /// Says whether the end of the process still waited when it went.
        struct Last(mpsc::Sender<bool>, Grey);
        impl Scaler for Last {
            fn rgb(&mut self, frame: &telescope_core::Frame, width: u32, height: u32) -> Vec<u8> {
                self.1.rgb(frame, width, height)
            }
        }
        impl Drop for Last {
            fn drop(&mut self) {
                let _ = self.0.send(CARD.is_busy());
            }
        }
        let (seen, scaled) = mpsc::channel();
        let (release, hold) = mpsc::channel();
        let (went, gone) = mpsc::channel();
        let worker = ThumbWorker::start(Box::new(Last(went, Grey { seen, hold_first: Some(hold) })), || {}).expect("a thread");
        worker.ask("a".into(), job(1, 10));
        assert_eq!(scaled.recv_timeout(Duration::from_secs(5)), Ok(1));
        worker.ask("b".into(), job(2, 11));
        drop(worker);
        release.send(()).unwrap();
        assert!(CARD.wait(Duration::from_secs(5)));
        assert_eq!(gone.try_recv(), Ok(true), "the scaler is gone once nothing is waited for, and went while it was");
        assert!(scaled.try_recv().is_err(), "the picture that waited is not made any more");
    }

    #[test]
    fn a_scaler_that_gives_the_wrong_size_leaves_no_picture() {
        struct Wrong;
        impl Scaler for Wrong {
            fn rgb(&mut self, _: &telescope_core::Frame, _: u32, _: u32) -> Vec<u8> {
                vec![0; 5]
            }
        }
        let worker = ThumbWorker::start(Box::new(Wrong), || {}).expect("a thread");
        worker.ask("a".into(), job(1, 1));
        std::thread::sleep(Duration::from_millis(100));
        assert!(worker.take().is_empty());
    }

    #[test]
    fn a_scaler_that_panics_once_only_loses_that_picture() {
        struct Once(bool);
        impl Scaler for Once {
            fn rgb(&mut self, frame: &telescope_core::Frame, width: u32, height: u32) -> Vec<u8> {
                if !std::mem::replace(&mut self.0, true) {
                    panic!("scaler failed on purpose");
                }
                vec![frame.data[0]; width as usize * height as usize * 3]
            }
        }
        let told = Arc::new(AtomicUsize::new(0));
        let ring = told.clone();
        let worker = ThumbWorker::start(Box::new(Once(false)), move || {
            ring.fetch_add(1, SeqCst);
        })
        .expect("a thread");
        worker.ask("a".into(), job(1, 1));
        std::thread::sleep(Duration::from_millis(100));
        assert!(worker.take().is_empty());
        worker.ask("a".into(), job(7, 2));
        wait_for("a picture after the panic", || told.load(SeqCst) >= 1);
        let got = worker.take();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].1).1, 2);
    }

    #[test]
    fn pictures_carry_the_run_they_were_asked_for() {
        let (seen, _scaled) = mpsc::channel();
        let told = Arc::new(AtomicUsize::new(0));
        let ring = told.clone();
        let worker = ThumbWorker::start(Box::new(Grey { seen, hold_first: None }), move || {
            ring.fetch_add(1, SeqCst);
        })
        .expect("a thread");
        let mut old = job(1, 5);
        old.run = 3;
        worker.ask("a".into(), old);
        wait_for("the picture", || told.load(SeqCst) >= 1);
        let got = worker.take();
        assert_eq!((got[0].1).2, 3, "the picture says which run of the id it's for, so the window can drop it for a newer one");
    }

    #[test]
    fn dropping_the_worker_ends_its_thread() {
        let (seen, _scaled) = mpsc::channel();
        let worker = ThumbWorker::start(Box::new(Grey { seen, hold_first: None }), || {}).expect("a thread");
        let shared = Arc::downgrade(&worker.shared);
        drop(worker);
        wait_for("the thread to let go", || shared.upgrade().is_none());
    }
}

