//! Starting, stopping and moving the panels between streams.
//!
//! StreamFlow drives Sessions: it starts a source (waking a phone first), stops one, moves the panels' focus between
//! streams that keep running and keeps the plugins that stay put (the mic) on one stream. It reaches the window only
//! through FlowHost, so the tests drive it with a stand-in and no window.

use crate::camera_cover::{CameraCover, OWNER};
use crate::grid::Grid;
use crate::session::{same, stream_label, Sessions, Source, SourceRef, StreamSession, Worker};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::rc::Rc;
use telescope_core::event::Event;
use telescope_core::i18n::{tr, Fields};
use telescope_core::output::{goes_nowhere, MAX_STREAMS};
use telescope_core::plugin::StreamInfo;

/// Virtual cameras streams can go to at once: the usual one and up to three more. More cameras than that stream without one.
pub const MAX_SLOTS: u32 = telescope_core::output::MAX_SLOTS;
/// Before any stream has said how big the camera is (most phones stream 1080p).
pub const DEFAULT_SIZE: (u32, u32) = (1920, 1080);
/// Why a stream stopped, where nobody asked for that.
pub const ENDED_BY_ITSELF: &str = "an error (the worker ended by itself)";
pub const QUITTING: &str = "quitting";
pub const SOURCE_GONE: &str = "its plugin source going away";
pub const PHONE_GONE: &str = "the phone stopping or disconnecting";

/// A stream hook to call on plugins.
#[derive(Clone, Debug, PartialEq)]
pub enum Hook {
    StreamStartBegan,
    StreamStarting,
    StreamStart(StreamInfo),
    StreamStop,
    FocusGained(StreamInfo),
    FocusLost,
    CameraOff,
    CameraOn,
}

/// What the flow asks the window to run once the current call is through (host.later).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Later {
    AfterStart,
}

/// What StreamFlow asks of the window.
pub trait FlowHost {
    /// Every plugin as (name, follows_focus), in registration order.
    fn plugins(&self) -> Vec<(String, bool)>;
    fn call(&mut self, plugins: &[String], hook: &Hook);
    /// A plugin hears a banner's action.
    fn tell_issue(&mut self, _key: &str, _action: &str) {}
    /// Brings what plugins read up to date with the flow, before a hook.
    fn sync(&mut self, _flow: &StreamFlow) {}
    fn emit(&mut self, event: Event);
    /// Connection is there to start from (phones need it, and so does the virtual camera check).
    fn can_start(&self) -> bool;
    /// Connection's virtual camera check, before any source gets ready.
    fn camera_ready(&mut self, _interactive: bool, _source_id: Option<&str>) -> bool {
        true
    }
    /// The phone picker's choice, and moving it.
    fn selected_device(&self) -> Option<String>;
    /// The source shown only because the one picked last isn't there, while it's none of the grid's.
    fn stands_in(&self) -> Option<String> {
        None
    }
    fn select_device(&mut self, source_id: Option<&str>);
    /// Connection's card shows source_id as the panels' stream.
    fn show_selected(&mut self, _source_id: Option<&str>) {}
    fn source_by_id(&mut self, source_id: Option<&str>) -> SourceRef;
    /// A plugin's StreamSource by id, if one has that id.
    fn plugin_source(&mut self, source_id: &str) -> Option<SourceRef>;
    fn later(&mut self, what: Later);
    /// A banner about a start of source_id that came to nothing, whose text its place in the Cameras window shows too.
    fn start_problem(&mut self, source_id: Option<&str>, title: &str, text: &str);
    /// A start of source_id came to nothing, whoever says why.
    fn start_came_to_nothing(&mut self, _source_id: &str) {}
    /// source_id starts again, so what stopped it last time is over.
    fn forget_problem(&mut self, _source_id: &str) {}
    /// Whether there's anything to stream from with that id (a webcam can be unplugged).
    fn source_there(&self, _source_id: &str) -> bool {
        true
    }
    fn clear_issue(&mut self, key: &str);
    /// Takes down the banners that were about this camera's stream.
    fn camera_stopped(&mut self, source: &SourceRef);
    fn set_start_button(&mut self, streaming: bool);
    /// How far a start has come that people in a call on slot's virtual camera see (telescope_core::output::Outputs::start_step).
    fn start_step(&mut self, _slot: u32, _step: usize) {}
    fn enable_start(&mut self, enabled: bool);
    fn source_status(&mut self, source: &SourceRef, msg: &str, kind: &str);
    fn show_stream(&mut self, source: &SourceRef);
    fn show_stopped(&mut self);
    fn show_camera_off(&mut self);
    /// Every picture that goes out is covered from now on, or none is.
    fn cover_cameras(&mut self, on: bool);
    fn refresh_tiles(&mut self);
    fn clear_pending_resolution(&mut self, source: &SourceRef);
    fn set_behind(&mut self, behind: bool, source: &SourceRef);
    fn save_profile(&mut self, source_id: Option<&str>, plugins: &[String]);
    /// The panels leave a camera for `next`: switches a key is held for go back on both first.
    fn let_go(&mut self, _next: Option<&str>) {}
    fn apply_device_profile(&mut self, source_id: Option<&str>, plugins: &[String]);
    fn schedule_save(&mut self);
    /// The virtual camera's size from Setup, None for Auto.
    fn canvas_size(&self) -> Option<(u32, u32)>;
    /// Whether slot's virtual camera is set up to stream to.
    fn slot_ready(&self, slot: u32) -> bool;
    /// slot's virtual camera as call apps list it.
    fn slot_name(&self, slot: u32) -> String {
        crate::session::output_label(slot)
    }
    /// Sets up the extra virtual cameras (asking first), then add_stream(source_id) goes again.
    fn set_up_slots(&mut self, source_id: &str);
    /// source_id was to start, but every virtual camera is taken and nothing else would show it.
    fn nowhere_to_go(&mut self, _source_id: &str) {}
    /// These are about to start one after another: how each can be reached is looked up now, all at once. None are any more: empty.
    fn look_for(&mut self, _source_ids: &[String]) {}
    /// The extra cameras are being asked for or set up right now.
    fn setting_up_slots(&self) -> bool;
    /// source_id doesn't start once the extra cameras are there any more. Whether it was to.
    fn stop_waiting(&mut self, source_id: &str) -> bool;
    /// Nothing starts once the extra cameras are there, or gone, any more.
    fn end_waiting(&mut self);
    /// The camera this source couldn't start for is set up, so nothing says it isn't any more.
    fn slot_came(&mut self, source_id: &str);
    /// The Microphone plugin is switched on.
    fn mic_enabled(&self) -> bool;
    /// The microphone is saved as on for this source.
    fn mic_saved_on(&self, _source_id: &str) -> bool {
        false
    }
    fn apply_state(&mut self, session_id: u64, state: &Value, source: &SourceRef);
    fn new_worker(&mut self, source: &SourceRef, url: &str, params: (Option<u32>, Option<u32>, u32), live: bool,
                  canvas: (Option<u32>, Option<u32>)) -> Rc<dyn Worker>;
    fn end_worker(&mut self, worker: Rc<dyn Worker>);
    /// The owners of the packet steps plugins asked for on the shown stream.
    fn packet_steps(&self) -> Vec<String>;
    fn ask_keyframe(&mut self, source: &SourceRef);
    /// The panels leave source's stream, which carries on behind: its frame steps keep the settings the plugins have now
    /// (pipeline(live=False)), before the next stream's settings reach them.
    fn freeze_steps(&mut self, source: &SourceRef);
}

/// Every stream's start, stop and focus; the state itself is in Sessions.
#[derive(Default)]
pub struct StreamFlow {
    pub sessions: Sessions,
    next_session_id: u64,
    /// What the last start was for, so its banner's Try again starts it again.
    pub start_id: Option<String>,
    /// Source id: the extra virtual camera it went to last, so it goes there again.
    pub slot_memory: Rc<RefCell<BTreeMap<String, u32>>>,
    /// The cameras Start starts and where each goes; shared with the window, which saves them.
    pub grid: Rc<RefCell<Grid>>,
    /// The rest of the cameras a Start is still going through.
    all: Option<StartAll>,
    /// The last Start was for every camera and stopped at the virtual camera, so trying it again is for every camera too.
    pub again_all: bool,
    /// Source ids last started mic only by hand, which stay that way; shared with the window, which saves them.
    pub mic_only: Rc<RefCell<BTreeSet<String>>>,
    /// The camera is off for every picture that goes out; shared with the window, which saves it.
    pub cover: Rc<CameraCover>,
    /// The streams the wait screen was last asked for over.
    covered: RefCell<Vec<String>>,
    /// Source id: the banner action to tell once the panels show it, as it starts next to the others.
    befores: BTreeMap<String, (String, String)>,
    /// Cameras started while the extra virtual cameras were being set up, which go once those are there.
    after_setup: Vec<String>,
    /// Cameras that didn't start for want of a virtual camera.
    without_slot: Vec<String>,
    /// The ones that say so where they are and in a banner, also after Stop.
    says_no_slot: BTreeSet<String>,
    /// The stream whose worker is just being made: it's on its virtual camera already, for the plugins told of it first.
    pub opening: RefCell<Option<SourceRef>>,
    /// A camera picked while another one starts: the panels go to it once that start is through.
    show_later: Option<String>,
    /// Sources that stream small unless someone picked a size: they started with no virtual camera next to four others. Decided at the start and
    /// kept, as a phone opens its camera again for another size.
    pub small: BTreeSet<String>,
    /// What asked for the next stop, for the log. A stop nobody labelled is a restart.
    pub stop_reason: &'static str,
}

/// A Start of several cameras, one after another.
struct StartAll {
    left: Vec<String>,
    /// The one the panels showed, which they go back to.
    shown: Option<String>,
    /// What to start if none of them does: it's what the person sees.
    stand_in: Option<String>,
    interactive: bool,
}

fn info(source: &Source, session: &StreamSession) -> StreamInfo {
    StreamInfo { source_id: source.id_str().into(), url: session.url.clone(), session: session.id }
}

/// Its picture stopped so long ago that its virtual camera got the wait screen (StreamFlow::park).
fn gone_a_while(source: &SourceRef) -> bool {
    source.recovering() && source.session().and_then(|s| s.worker).is_some_and(|w| w.parked())
}

impl StreamFlow {
    pub fn new() -> StreamFlow {
        StreamFlow { next_session_id: 1, ..StreamFlow::default() }
    }

    /// The panels' stream's source, the one a start is waking, or while idle the one Start would stream from.
    pub fn active_source(&self, host: &mut dyn FlowHost) -> SourceRef {
        self.sessions.active(|| {
            let id = host.selected_device();
            host.source_by_id(id.as_deref())
        })
    }

    /// A hook, with what plugins read from the host already saying what just happened (Python's hosts read the live state).
    fn hear(&self, host: &mut dyn FlowHost, plugins: &[String], hook: &Hook) {
        host.sync(self);
        host.call(plugins, hook);
    }

    /// Call a stream hook on the plugins that hear about source (Sessions.hearing).
    pub fn tell(&self, host: &mut dyn FlowHost, source: &SourceRef, hook: Hook) {
        let hearing = self.sessions.hearing(&host.plugins(), source);
        self.hear(host, &hearing, &hook);
    }

    fn followers(host: &dyn FlowHost) -> Vec<String> {
        Sessions::followers(&host.plugins())
    }

    fn stays(host: &dyn FlowHost) -> Vec<String> {
        Sessions::stays(&host.plugins())
    }

    fn each_plugin(&self, host: &mut dyn FlowHost, hook: Hook) {
        let all: Vec<String> = host.plugins().into_iter().map(|(n, _)| n).collect();
        self.hear(host, &all, &hook);
    }

    fn each_follower(&self, host: &mut dyn FlowHost, hook: Hook) {
        let f = Self::followers(host);
        self.hear(host, &f, &hook);
    }

    // ── Starting ──

    /// Start every camera in the grid, the picked one first. One that can't start doesn't keep the others from it.
    pub fn start_all(&mut self, host: &mut dyn FlowHost, interactive: bool) {
        self.again_all = false;
        // The picker can still show a camera that was only in the picture, from when that was on
        let only = host.selected_device().filter(|id| self.grid.borrow().only_in_picture(id)).and_then(|_| self.grid.borrow().sources().first().cloned());
        if self.grid.borrow().len() < 2 && only.is_none() {
            return self.start(host, interactive, None);
        }
        if !host.can_start() {
            return;
        }
        let mut left = self.grid.borrow().sources();
        let picked = host.selected_device();
        left.sort_by_key(|id| Some(id) != picked.as_ref());
        let shown = left.iter().find(|id| host.source_there(id)).cloned();
        host.clear_issue("start");
        host.look_for(&left);
        let stand_in = host.stands_in().filter(|id| interactive && host.source_there(id)); // a start by itself can come before the webcams are found
        self.all = Some(StartAll { left, shown, stand_in, interactive });
        self.next_of_all(host);
    }

    /// The next camera of a Start for all of them that has anything to start, or the panels back where they were.
    fn next_of_all(&mut self, host: &mut dyn FlowHost) {
        while let Some(all) = self.all.as_mut() {
            if all.left.is_empty() {
                if let Some(id) = all.stand_in.take().filter(|_| self.sessions.streams.is_empty()) {
                    all.shown = Some(id.clone());
                    let interactive = all.interactive;
                    return self.start_first(host, &id, interactive);
                }
                host.look_for(&[]);
                let shown = self.all.take().and_then(|all| all.shown);
                return self.show_after_all(host, shown.as_deref());
            }
            let (id, interactive) = (all.left.remove(0), all.interactive);
            if self.sessions.is_streaming_from(Some(&id)) {
                continue;
            }
            if !host.source_there(&id) {
                host.start_problem(Some(&id), &tr("Couldn't start streaming"), &tr("It isn't connected."));
                continue;
            }
            if self.sessions.streams.is_empty() {
                return self.start_first(host, &id, interactive);
            }
            let source = host.source_by_id(Some(&id));
            self.show_next(host, &source);
            return self.start(host, interactive, Some(source));
        }
    }

    /// source_id starts with nothing else streaming, so the picker moves to it.
    fn start_first(&mut self, host: &mut dyn FlowHost, source_id: &str, interactive: bool) {
        let source = host.source_by_id(Some(source_id));
        if host.selected_device().as_deref() != Some(source_id) {
            host.select_device(Some(source_id));
        }
        self.start(host, interactive, Some(source));
    }

    /// Every camera has had its turn: the panels show the one they showed before, if it streams.
    fn show_after_all(&mut self, host: &mut dyn FlowHost, shown: Option<&str>) {
        if self.sessions.streams.is_empty() {
            // It may have been removed since
            if shown.is_some_and(|id| host.source_there(id)) && host.selected_device().as_deref() != shown {
                host.select_device(shown);
            }
        } else if let Some(source) = self.sessions.find(shown).or_else(|| self.sessions.streams.first().cloned()) {
            self.move_focus(host, &source);
        }
    }

    /// The panels move to a source about to stream next to the others.
    fn show_next(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        if self.sessions.focus.as_ref().is_some_and(|f| f.camera_off() && f.state.borrow().camera_off_auto) {
            self.set_camera_on(host, true, true); // the rule is for one camera. One somebody turned off stays off, whoever joins
        }
        self.move_focus(host, source); // its own settings first, so it starts with them
    }

    /// Ensure the phone's camera runs before reading frames; the wake happens off the UI thread.
    pub fn start(&mut self, host: &mut dyn FlowHost, interactive: bool, source: Option<SourceRef>) {
        if !host.can_start() {
            return;
        }
        if self.all.is_none() {
            host.clear_issue("start");
        }
        let mut source = source.unwrap_or_else(|| {
            let id = host.selected_device();
            host.source_by_id(id.as_deref())
        });
        let target = if self.sessions.streams.is_empty() { source.kind.redirect() } else { None };
        if let Some(target) = target {
            if let Some(redirected) = host.plugin_source(&target) {
                // e.g. Browser camera picked with a browser already there
                let place = self.grid.borrow().output_of(source.id_str());
                if host.selected_device().as_deref() != Some(target.as_str()) {
                    host.select_device(Some(&target));
                }
                if place.is_some() {
                    redirected.state.borrow_mut().keep_slot = place;
                }
                source = redirected;
            }
        }
        self.start_id = source.id.clone();
        host.forget_problem(source.id_str());
        let next_to_others = self.sessions.streams.iter().any(|s| !Rc::ptr_eq(s, &source));
        let (auto, comes_back) = { let st = source.state.borrow(); (st.camera_off_auto, st.keep_slot.is_some()) };
        // Only a new start of a camera alone needs a picture for want of a mic. One that comes back, or runs next to others, stays off, and so does one a hand turned off when it starts by itself
        let needs_picture = if next_to_others { auto } else { (auto || interactive) && !comes_back && !host.mic_enabled() };
        if source.camera_off() && (needs_picture || !source.kind.mic_alone()) {
            let mut st = source.state.borrow_mut();
            (st.camera_off, st.camera_off_auto) = (false, false);
            drop(st);
            host.emit(Event::CameraOnChanged { on: !self.cover.on() });
        }
        host.clear_issue(&format!("stopped:{}", source.id_str()));
        self.decide_size(&source);
        host.emit(Event::StreamStartBegan); // before the phone wakes, so nothing takes the camera or the phone's connection from under it
        self.each_plugin(host, Hook::StreamStartBegan); // the event only gets there after the wake has begun, this is at once
        self.sessions.preparing = true;
        let ok = catch_unwind(AssertUnwindSafe(|| {
            if !host.camera_ready(interactive, source.id.as_deref()) {
                self.again_all = self.all.take().is_some(); // the others need the driver just as much
                return false;
            }
            let among_others = self.all.is_some() || !self.sessions.streams.is_empty();
            let later = among_others && !host.slot_ready(self.slot_for(&source)) && host.setting_up_slots();
            if later && !self.after_setup.iter().any(|id| id == source.id_str()) {
                self.after_setup.extend(source.id.clone());
            }
            let ready = !later && self.slot_is_there(host, &source) && source.kind.prepare(interactive);
            if !ready && !later && !source.kind.waiting() {
                host.start_came_to_nothing(source.id_str());
            }
            ready
        }));
        let ok = ok.unwrap_or_else(|_| {
            log::error!("Getting {} ready to stream failed", source.kind.name());
            host.start_problem(source.id.as_deref(), &tr("Couldn't start streaming"), &tr("Something went wrong. Copy diagnostics has the details."));
            false
        });
        self.sessions.preparing = false;
        host.later(Later::AfterStart);
        if !ok {
            self.start_failed(host, &source);
            return;
        }
        // A stream that comes back to the virtual camera it had, in the middle of a call, just comes back
        if source.state.borrow().keep_slot.is_none() && !source.camera_off() {
            let slot = self.slot_for(&source);
            source.state.borrow_mut().starts_on = Some(slot);
            host.start_step(slot, 1);
        }
        if !source.kind.wakes() {
            self.begin_stream(host, &source);
            return;
        }
        self.sessions.waking = true;
        self.sessions.wake_source = Some(source.clone());
        host.set_start_button(true);
        host.enable_start(false);
        let msg = if source.camera_off() { tr("Starting the phone's mic…") } else { tr("Starting the phone's camera…") };
        host.source_status(&source, &msg, "dim");
        if !self.sessions.streams.is_empty() {
            host.refresh_tiles(); // its tile says it's starting
        }
        source.kind.wake(&source);
    }

    fn decide_size(&mut self, source: &SourceRef) {
        let running = self.sessions.streams.iter().filter(|s| !Rc::ptr_eq(s, source)).count();
        // Those that wait for their virtual camera stream next to it soon
        let others = running + self.after_setup.iter().filter(|id| *id != source.id_str()).count();
        let comes_back = source.state.borrow().keep_slot.is_some() && self.small.contains(source.id_str());
        if goes_nowhere(self.slot_for(source)) && (others >= MAX_SLOTS as usize || comes_back) {
            self.small.insert(source.id_str().into());
        } else {
            self.small.remove(source.id_str());
        }
    }

    /// Whether the virtual camera source goes to is set up; a start says so and never asks for it, as that takes a password.
    fn slot_is_there(&mut self, host: &mut dyn FlowHost, source: &SourceRef) -> bool {
        let slot = self.slot_for(source);
        if host.slot_ready(slot) {
            if let Some(id) = &source.id {
                self.says_no_slot.remove(id);
            }
            return true;
        }
        let text = tr("The virtual camera {name} isn't set up yet.").field("name", host.slot_name(slot));
        host.start_problem(source.id.as_deref(), &tr("Couldn't start streaming"), &text);
        self.without_slot.extend(source.id.clone());
        self.says_no_slot.extend(source.id.clone());
        false
    }

    /// The phone's camera opens now, for the start that waits for it.
    pub fn camera_opens(&self, host: &mut dyn FlowHost, source: &SourceRef) {
        let on = source.state.borrow().starts_on;
        if let Some(slot) = on {
            host.start_step(slot, 2);
        }
        host.emit(Event::StreamCameraOpening);
    }

    /// Takes the start animation in source's virtual camera down again, if one is on.
    fn end_start(host: &mut dyn FlowHost, source: &SourceRef) {
        let on = source.state.borrow_mut().starts_on.take();
        on.iter().for_each(|slot| host.start_step(*slot, 0));
    }

    pub fn start_failed(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        {
            let mut st = source.state.borrow_mut();
            (st.keep_slot, st.restarts) = (None, false);
        }
        Self::end_start(host, source);
        if !source.has_session() && !source.camera_off() && self.remembers_mic_only(source) && host.mic_enabled() {
            source.state.borrow_mut().camera_off = true; // a start that had the camera on for an app left nothing behind
            host.emit(Event::CameraOnChanged { on: false });
        }
        let streams = !self.sessions.streams.is_empty();
        if streams && !source.has_session() && source.kind.waiting() {
            self.sessions.pending = Some(source.clone()); // a tile of its own, with the panels on it, until what it waits for comes
            host.emit(Event::StreamStartFailed);
            host.refresh_tiles();
            return;
        }
        if streams && same(&self.sessions.focus, source) && !source.has_session() {
            let first = self.sessions.streams[0].clone();
            self.move_focus(host, &first); // an added camera that didn't start: back to one that streams
        }
        if same(&self.sessions.main, source) && !source.has_session() {
            self.sync_main(host); // the mic's stream didn't come back from a restart: it moves to one that streams
        }
        host.emit(Event::StreamStartFailed);
    }

    pub fn wake_done(&mut self, host: &mut dyn FlowHost, source: &SourceRef, ok: bool, reason: &str) {
        self.sessions.waking = false;
        self.sessions.wake_source = None;
        host.enable_start(true);
        host.later(Later::AfterStart);
        if !ok {
            host.set_start_button(!self.sessions.streams.is_empty());
            host.source_status(source, &tr("Not streaming"), "dim");
            host.start_problem(source.id.as_deref(), &tr("Couldn't start the phone's camera"), reason);
            self.start_failed(host, source);
            return;
        }
        self.begin_stream(host, source);
    }

    /// No route to start on (the Connection plugin says why): the start ends like a prepare that said no.
    pub fn wake_refused(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        self.sessions.waking = false;
        self.sessions.wake_source = None;
        host.enable_start(true);
        host.later(Later::AfterStart);
        host.set_start_button(!self.sessions.streams.is_empty());
        host.source_status(source, &tr("Not streaming"), "dim");
        host.start_came_to_nothing(source.id_str());
        self.start_failed(host, source);
    }

    pub fn begin_stream(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        let url = source.kind.url();
        let ctrl = source.kind.control_client(source);
        let session_id = self.next_session_id.max(1);
        self.next_session_id = session_id + 1;
        let restart = source.state.borrow().keep_slot.is_some();
        let restarts = std::mem::take(&mut source.state.borrow_mut().restarts);
        let by_hand = { let st = source.state.borrow(); st.camera_off && !st.camera_off_auto };
        if by_hand && !restart {
            self.remember_mic_only(host, source, true);
        }
        let first = self.sessions.streams.is_empty();
        if first {
            self.sessions.focus = Some(source.clone());
            self.sessions.main = Some(source.clone());
        }
        let slot = self.slot_for(source);
        self.remember_slot(host, source, slot);
        {
            let mut st = source.state.borrow_mut();
            st.slot = slot;
            st.keep_slot = None;
        }
        let on = source.state.borrow().starts_on;
        if on == Some(slot) {
            host.start_step(slot, 3);
        } else {
            Self::end_start(host, source);
        }
        let worker = if source.camera_off() { None } else { Some(self.start_worker(host, &url, source)) };
        let session = StreamSession { id: session_id, url: url.clone(), client: ctrl, worker };
        self.sessions.add(source, session.clone());
        if same(&self.sessions.pending, source) {
            self.sessions.pending = None; // the tile that waited is this stream's own now
        }

        if first {
            host.emit(Event::StreamStarted { url: url.clone() });
            self.each_plugin(host, Hook::StreamStart(info(source, &session)));
        } else {
            self.tell(host, source, Hook::StreamStart(info(source, &session))); // the panels if they show it, the mic if it's back
        }
        if source.camera_off() {
            self.tell(host, source, Hook::CameraOff);
        }
        source.kind.started(source, session_id);
        // Start begins with the picked camera, and the mic may be on for another one. A restart never switches a mic on
        if !restarts && !same(&self.sessions.main, source) && !host.mic_enabled() && host.mic_saved_on(source.id_str()) {
            self.set_main(host, Some(source.clone()));
        }
        host.set_start_button(true);
        if source.camera_off() {
            self.show_camera_off(host, source);
        } else {
            host.source_status(source, &tr("Connecting..."), "dim");
        }
        self.streams_changed(host);
    }

    /// The virtual camera source streams to: where a restart had it, else its place in the grid. One that isn't in the grid takes
    /// the usual one alone, and next to others the one it had before or the first free one, sparing those the grid needs.
    pub fn slot_for(&self, source: &SourceRef) -> u32 {
        let used: Vec<u32> = self.sessions.streams.iter().filter(|s| !Rc::ptr_eq(s, source)).map(|s| s.slot()).collect();
        let grid = self.grid.borrow();
        // Left over from a start that was called off, it can differ from the place the camera has among several now
        let moved = |keep: u32| grid.len() > 1 && grid.output_of(source.id_str()).is_some_and(|place| place != keep);
        if let Some(keep) = source.state.borrow().keep_slot.filter(|keep| !used.contains(keep) && !moved(*keep)) {
            return keep;
        }
        let past_cameras = grid.past_cameras(source.id_str());
        if past_cameras || grid.only_in_picture(source.id_str()) {
            // The picture is drawn in the stream on the first virtual camera, which is one of these when no other camera is
            let carries = grid.joined() && !used.contains(&0) && !grid.at(0).is_some_and(|c| self.is_coming(&c.source));
            if carries && !grid.is_sent(source.id_str()) {
                return 0;
            }
            if !past_cameras {
                return self.nowhere(&used);
            }
        }
        let place = grid.output_of(source.id_str()).or_else(|| grid.only_output().filter(|_| used.is_empty()));
        if let Some(place) = place.filter(|n| !used.contains(n)) {
            return place;
        }
        if used.is_empty() {
            return 0;
        }
        if place == Some(0) && grid.joined() {
            return self.nowhere(&used); // another camera carries the picture there
        }
        let remembered = self.slot_memory.borrow().get(source.id_str()).copied().filter(|n| (1..MAX_SLOTS).contains(n));
        let free = || (0..MAX_SLOTS).filter(|n| !used.contains(n));
        let more = || (MAX_SLOTS..MAX_STREAMS).find(|n| !used.contains(n) && !grid.takes(*n));
        remembered.filter(|n| !used.contains(n) && !grid.takes(*n)).or_else(|| free().find(|n| !grid.takes(*n))).or_else(|| free().next()).or_else(more)
            .unwrap_or_else(|| self.nowhere(&used))
    }

    /// A slot that no place has and that no stream is on, for one that is only in the picture.
    fn nowhere(&self, used: &[u32]) -> u32 {
        (MAX_STREAMS..).find(|n| !used.contains(n)).unwrap_or(MAX_STREAMS)
    }

    /// Whether this source is starting, or is about to.
    pub(crate) fn is_coming(&self, source_id: &str) -> bool {
        self.sessions.is_waking(Some(source_id)) || self.sessions.restart_later.contains(source_id) || self.next_up().any(|id| id == source_id)
    }

    /// The sources that start by themselves once the start under way is through.
    pub fn next_up(&self) -> impl Iterator<Item = &String> {
        self.sessions.start_later.iter().chain(self.all.iter().flat_map(|all| &all.left))
    }

    /// An extra virtual camera a source goes to is where it goes again when it comes back by itself.
    fn remember_slot(&self, host: &mut dyn FlowHost, source: &SourceRef, slot: u32) {
        let Some(id) = source.id.as_ref().filter(|id| slot != 0 && !goes_nowhere(slot) && !id.is_empty()) else { return };
        if self.slot_memory.borrow_mut().insert(id.clone(), slot) != Some(slot) {
            host.schedule_save();
        }
    }

    /// The size of the picture source sends to slot's virtual camera, None for whatever its frames are.
    fn canvas_for(host: &dyn FlowHost, source: &SourceRef, slot: u32) -> (Option<u32>, Option<u32>) {
        if goes_nowhere(slot) {
            return (None, None);
        }
        let size = host.canvas_size().or_else(|| source.kind.auto_canvas()).or((slot != 0).then_some(DEFAULT_SIZE)); // an extra camera keeps one size, whatever streams to it
        size.unzip()
    }

    /// A video worker on url, after whatever holds the virtual camera while idle has let go of it.
    fn start_worker(&mut self, host: &mut dyn FlowHost, url: &str, source: &SourceRef) -> Rc<dyn Worker> {
        let params = source.kind.stream_params();
        let slot = source.slot();
        let canvas = Self::canvas_for(host, source, slot);
        // Told before the worker is there: the picture several cameras are put in hides some of them from the first frame on
        *self.opening.borrow_mut() = Some(source.clone());
        self.free_vcam_for(host, &[slot]);
        *self.opening.borrow_mut() = None;
        let live = same(&self.sessions.focus, source) || self.sessions.streams.is_empty();
        let worker = host.new_worker(source, url, params, live, canvas);
        if live {
            worker.set_packets(&host.packet_steps());
        }
        worker
    }

    /// Whatever holds slot's virtual camera while idle (the wait screen) lets go, for a stream about to open it.
    pub fn free_vcam_for(&self, host: &mut dyn FlowHost, slots: &[u32]) {
        if slots.contains(&0) {
            self.each_plugin(host, Hook::StreamStarting);
        }
        self.announce_idle_outputs(host, slots);
    }

    /// What waited for the start under way to be through: phone states that need the panels, restarts, then starts
    /// that waited for the extra cameras.
    pub fn after_start(&mut self, host: &mut dyn FlowHost) {
        loop {
            let s = &mut self.sessions;
            if s.is_starting() {
                return;
            }
            if s.held_states.is_empty() && s.restart_later.is_empty() && s.start_later.is_empty() {
                if self.all.is_none() {
                    if let Some(source) = self.show_later.take().and_then(|id| self.sessions.find(Some(&id))) {
                        self.move_focus(host, &source);
                    }
                    return;
                }
                self.next_of_all(host);
                continue;
            }
            if let Some(key) = s.held_states.keys().next().cloned() {
                let (source, session_id, state) = s.held_states.remove(&key).unwrap();
                host.apply_state(session_id, &state, &source);
            } else if let Some(id) = s.restart_later.pop_last() {
                self.reconnect_stream(host, Some(&id));
            } else {
                let id = s.start_later.remove(0);
                if s.streams.is_empty() && self.grid.borrow().holds(&id) {
                    self.start_first(host, &id, true); // what it was to start next to didn't
                } else {
                    self.add_stream(host, &id);
                }
            }
        }
    }

    /// Restart the panels' stream, or source_id's, to pick up changed connection settings.
    pub fn reconnect_stream(&mut self, host: &mut dyn FlowHost, source_id: Option<&str>) {
        let waking = self.sessions.is_waking(source_id);
        let source = if let Some(id) = source_id.filter(|_| !waking) {
            let Some(source) = self.sessions.find(source_id) else { return };
            if self.sessions.is_starting() {
                self.sessions.restart_later.insert(id.into()); // one start at a time: this one goes after it
                return;
            }
            self.move_focus(host, &source); // it starts with the panels' settings, so they have to be its own
            source
        } else {
            if self.sessions.shown().is_none() && !self.sessions.waking {
                return; // a start still waking would use the old settings
            }
            self.active_source(host)
        };
        self.stop_for_restart(host, Some(source.clone()));
        self.start(host, true, Some(source));
    }

    /// Stop a stream that starts again right after.
    pub fn stop_for_restart(&mut self, host: &mut dyn FlowHost, source: Option<SourceRef>) {
        let source = source.unwrap_or_else(|| self.active_source(host));
        if source.has_session() {
            let slot = source.slot();
            let mut st = source.state.borrow_mut();
            (st.keep_slot, st.restarts) = (Some(slot), true); // back on the virtual camera it had, which the call app watches
        }
        self.sessions.restarting = true;
        self.stop(host, false, Some(source), true);
        self.sessions.restarting = false;
    }

    // ── Several streams: which one the panels show ──

    /// Point the panels at source_id's stream (a tile was clicked).
    pub fn focus_stream(&mut self, host: &mut dyn FlowHost, source_id: &str) {
        let mut source = self.sessions.find(Some(source_id));
        if source.is_none() {
            source = self.sessions.pending.clone().filter(|p| p.id.as_deref() == Some(source_id));
        }
        if let Some(source) = source {
            self.show(host, &source);
        }
    }

    /// The panels move to a camera that's there already, or do so after the start under way, which needs them for its settings.
    fn show(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        self.show_later = source.id.clone().filter(|_| self.sessions.waking);
        if self.show_later.is_none() {
            self.move_focus(host, source);
        }
    }

    /// The picker moved to source_id. True if that's handled here: its stream gets the panels, a camera of the grid that isn't
    /// running starts in its place there, and any other takes the place of the one they show (with one camera, Connection does that).
    pub fn pick_source(&mut self, host: &mut dyn FlowHost, source_id: Option<&str>) -> bool {
        if let Some(source) = self.sessions.find(source_id) {
            self.show(host, &source);
            return true;
        }
        self.show_later = None;
        if let Some(id) = source_id.filter(|id| self.next_up().any(|next| next == id)) {
            match &mut self.all {
                Some(all) => all.shown = Some(id.into()),
                None => self.show_later = Some(id.into()),
            }
            return true;
        }
        let s = &self.sessions;
        let Some(old) = (if s.waking { &s.wake_source } else { &s.focus }).clone() else { return false };
        let several = self.grid.borrow().len() > 1;
        if !several && s.streams.iter().all(|other| Rc::ptr_eq(other, &old)) {
            return false;
        }
        if let Some(id) = source_id.filter(|id| several && self.grid.borrow().holds(id)) {
            self.start_next_to(host, id);
            return true;
        }
        if s.preparing || s.is_waking(source_id) {
            return true;
        }
        // The virtual camera it streams to, or was about to come back on
        let slot = if old.has_session() { Some(old.slot()) } else { old.state.borrow().keep_slot };
        let slot = slot.unwrap_or_else(|| self.slot_for(&old));
        let Some(id) = source_id else { return true };
        let slot = self.take_place(&old, id, slot);
        host.schedule_save();
        self.replace(host, &old, id, slot);
        true
    }

    /// Another source streams in old's place, to slot's virtual camera.
    pub fn replace(&mut self, host: &mut dyn FlowHost, old: &SourceRef, id: &str, slot: u32) {
        let new = host.source_by_id(Some(id));
        let waited = same(&self.sessions.pending, old);
        let another_starts = self.sessions.is_starting() && !self.sessions.is_waking(old.id.as_deref());
        if !waited {
            self.stop_reason = "picking another camera in its place";
            self.stop(host, true, Some(old.clone()), !another_starts);
        }
        new.state.borrow_mut().keep_slot = Some(slot);
        if another_starts {
            return self.start_soon(id);
        }
        if self.sessions.streams.is_empty() {
            host.select_device(Some(id)); // the only one that ran: it's a start from nothing
        } else {
            self.move_focus(host, &new);
        }
        if waited {
            self.sessions.pending = None;
            old.kind.cancel_wait();
        }
        self.start(host, true, Some(new));
    }

    /// start_next_to with what a banner runs once the panels show it, kept while the extra cameras are set up.
    pub fn start_next_to_after(&mut self, host: &mut dyn FlowHost, source_id: &str, before: Option<(String, String)>) {
        if let Some(before) = before {
            self.befores.insert(source_id.to_string(), before);
        }
        self.start_next_to(host, source_id);
    }

    /// source_id streams next to the others, after the start under way if there is one.
    pub fn start_next_to(&mut self, host: &mut dyn FlowHost, source_id: &str) {
        if self.sessions.is_starting() {
            self.start_soon(source_id);
        } else {
            self.add_stream(host, source_id);
        }
    }

    /// Whether source streams, is starting or waits next to the others.
    pub fn runs(&self, source: &SourceRef) -> bool {
        source.has_session() || same(&self.sessions.pending, source) || (self.sessions.waking && same(&self.sessions.wake_source, source))
    }

    /// What streams to a virtual camera, or is about to.
    pub fn at(&self, slot: u32) -> Option<SourceRef> {
        let s = &self.sessions;
        // Past the virtual cameras a place is its camera's, which can be on the first one for the picture
        if goes_nowhere(slot) {
            let picked = self.grid.borrow().at(slot).map(|c| c.source.clone());
            if let Some(id) = picked {
                return s.streams.iter().chain(s.wake_source.iter().filter(|_| s.waking)).chain(&s.pending).find(|x| x.id_str() == id).cloned();
            }
        }
        let waking = s.wake_source.as_ref().filter(|_| s.waking);
        s.streams.iter().find(|x| x.slot() == slot).or_else(|| waking.into_iter().chain(&s.pending).find(|x| self.slot_for(x) == slot)).cloned()
    }

    /// new goes into the grid where old streams, or next to the others if that's another camera's place there. The virtual camera it gets.
    fn take_place(&self, old: &SourceRef, new: &str, slot: u32) -> u32 {
        let mut grid = self.grid.borrow_mut();
        // One nothing showed takes the place, and the one that had it goes where that was
        if let Some(from) = grid.output_of(new).filter(|_| grid.past_cameras(new)) {
            if let Some(to) = grid.output_of(old.id_str()) {
                grid.swap(from, to);
                return to;
            }
        }
        let known = grid.keeps(old.id_str());
        if grid.past_cameras(old.id_str()) || (goes_nowhere(slot) && (known || slot >= MAX_STREAMS)) {
            grid.trade(old.id_str(), new);
            return slot;
        }
        if grid.at(slot).is_some_and(|there| there.source != old.id_str()) {
            return grid.add(new).unwrap_or(slot);
        }
        grid.put(new, slot);
        slot
    }

    /// source_id starts next to the others once the start under way is through.
    fn start_soon(&mut self, source_id: &str) {
        let queued = self.sessions.start_later.iter().any(|id| id == source_id) || self.all.as_ref().is_some_and(|all| all.left.iter().any(|id| id == source_id));
        if !queued {
            self.sessions.start_later.push(source_id.into());
        }
    }

    /// source_id is gone for good: nothing queued for it starts later.
    pub fn forget_queued(&mut self, host: &mut dyn FlowHost, source_id: &str) {
        host.stop_waiting(source_id);
        self.sessions.restart_later.remove(source_id);
        self.sessions.start_later.retain(|id| id != source_id);
        self.after_setup.retain(|id| id != source_id);
        self.without_slot.retain(|id| id != source_id);
        self.says_no_slot.remove(source_id);
        if let Some(all) = &mut self.all {
            all.left.retain(|id| id != source_id);
        }
        self.befores.remove(source_id);
    }

    /// The extra cameras aren't coming after all.
    pub fn slots_refused(&mut self) {
        self.after_setup.clear();
    }

    /// The start a banner asked for isn't coming, so neither is its action.
    pub fn forget_before(&mut self, source_id: &str) {
        self.befores.remove(source_id);
    }

    /// _on_slots_ready: the extra cameras are there, so what waited for them starts, one at a time.
    pub fn slots_ready(&mut self, host: &mut dyn FlowHost, waiting: Vec<String>) {
        self.announce_idle_outputs(host, &[]);
        let mut without = std::mem::take(&mut self.without_slot);
        std::mem::take(&mut self.says_no_slot).iter().for_each(|id| host.slot_came(id));
        self.sessions.start_later.extend(std::mem::take(&mut self.after_setup));
        // Try again names one camera, but every one of that Start failed for want of these
        without.retain(|id| !waiting.is_empty() && !waiting.contains(id) && self.grid.borrow().holds(id));
        self.sessions.start_later.extend(waiting);
        without.iter().for_each(|id| self.start_soon(id));
        self.after_start(host);
    }

    /// Start streaming source_id next to what streams already, to a virtual camera of its own.
    pub fn add_stream(&mut self, host: &mut dyn FlowHost, source_id: &str) {
        let s = &self.sessions;
        let runs = s.is_streaming_from(Some(source_id));
        if s.is_starting() || s.streams.is_empty() || s.streams.len() as u32 >= MAX_STREAMS || runs {
            if !runs && s.streams.len() as u32 >= MAX_STREAMS {
                let text = tr("{n} cameras are streaming, which is the most at once. Stop one of them first.").field("n", MAX_STREAMS);
                host.start_problem(Some(source_id), &tr("Couldn't start streaming"), &text);
            }
            self.befores.remove(source_id);
            return;
        }
        let source = host.source_by_id(Some(source_id));
        let slot = self.slot_for(&source);
        if goes_nowhere(slot) && !self.grid.borrow().has_use(source_id) {
            self.befores.remove(source_id);
            return host.nowhere_to_go(source_id);
        }
        if !host.slot_ready(slot) {
            host.set_up_slots(source_id);
            return;
        }
        self.show_next(host, &source);
        if let Some((key, action)) = self.befores.remove(source_id) {
            host.sync(self);
            host.tell_issue(&key, &action);
        }
        self.start(host, true, Some(source));
    }

    pub fn move_focus(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        let old = self.sessions.focus.clone();
        if same(&old, source) {
            return;
        }
        if let Some(old) = old {
            host.let_go(source.id.as_deref());
            if old.has_session() || same(&self.sessions.pending, &old) || host.source_there(old.id_str()) {
                host.save_profile(old.id.as_deref(), &Self::followers(host)); // as it was, before the stop hooks, or set up while it started or waited
            }
            if let Some(session) = old.session() {
                if let Some(worker) = &session.worker {
                    host.freeze_steps(&old);
                    worker.set_pipeline(false);
                    if worker.set_packets(&[]) {
                        host.ask_keyframe(&old); // packet steps stay with the panels
                    }
                }
                self.each_follower(host, Hook::FocusLost); // it streams on, behind
            }
            if old.state.borrow().behind {
                old.state.borrow_mut().behind = false;
                host.emit(Event::StreamBehind { source_id: old.id_str().into(), behind: false });
            }
        }
        self.sessions.focus = Some(source.clone());
        host.show_selected(source.id.as_deref());
        host.apply_device_profile(source.id.as_deref(), &Self::followers(host));
        host.emit(Event::DeviceChanged { source_id: source.id_str().into() });
        self.show_focus(host);
    }

    /// Bring the panels and footer up to date with the stream they show now.
    pub fn show_focus(&mut self, host: &mut dyn FlowHost) {
        let Some(source) = self.sessions.focus.clone() else { return };
        host.show_stream(&source);
        if let Some(session) = source.session() {
            if let Some(worker) = &session.worker {
                worker.set_pipeline(true);
                if worker.set_packets(&host.packet_steps()) {
                    host.ask_keyframe(&source);
                }
            }
            self.each_follower(host, Hook::FocusGained(info(&source, &session)));
            source.kind.refresh_state(&source, session.id);
            let (recovering, connected) = { let st = source.state.borrow(); (st.recovering, st.connected) };
            if recovering {
                host.emit(Event::StreamLost { source_id: source.id_str().into() });
            } else if connected {
                host.emit(Event::StreamConnected { source_id: source.id_str().into() });
            }
        }
        host.refresh_tiles();
    }

    // ── Camera off: the mic alone ──

    /// Whether the camera can go off now, and why not: it takes the microphone to have anything to stream.
    pub fn can_turn_camera_off(&self, host: &mut dyn FlowHost) -> (bool, String) {
        let source = self.active_source(host);
        let streams = self.sessions.streams.len();
        let why = if !source.kind.mic_alone() {
            tr("Only a phone can turn its camera off and keep streaming its mic.")
        } else if streams > 1 || (streams > 0 && !source.has_session()) {
            tr("Only while one camera streams.")
        } else if !host.mic_enabled() {
            tr("Turn on the phone mic first. With the camera off, the mic is all that streams.")
        } else {
            return (true, String::new());
        };
        (false, why)
    }

    fn remembers_mic_only(&self, source: &SourceRef) -> bool {
        source.id.as_ref().is_some_and(|id| self.mic_only.borrow().contains(id))
    }

    fn remember_mic_only(&self, host: &mut dyn FlowHost, source: &SourceRef, on: bool) {
        let Some(id) = source.id.as_ref().filter(|id| !id.is_empty()) else { return };
        let changed = if on { self.mic_only.borrow_mut().insert(id.clone()) } else { self.mic_only.borrow_mut().remove(id) };
        if changed {
            host.schedule_save();
        }
    }

    /// Whether the camera going off by hand takes covering every picture: the phone's own can't go off, or isn't the only one there is to see.
    fn has_to_cover(&self, host: &mut dyn FlowHost, source: &SourceRef) -> bool {
        let streams = &self.sessions.streams;
        let others = if streams.is_empty() { self.grid.borrow().sources().iter().any(|id| id != source.id_str()) } else { streams.iter().any(|s| !Rc::ptr_eq(s, source) && !s.camera_off()) };
        others || (!source.camera_off() && !self.can_turn_camera_off(host).0)
    }

    fn cover_all(&mut self, host: &mut dyn FlowHost, on: bool) {
        if self.cover.on() == on {
            if on && self.cover.held() {
                self.cover.set(true); // a hand wants it off as well, which the next start keeps
                host.schedule_save();
            }
            return;
        }
        log::info!("Camera {} for every picture", if on { "off" } else { "on" });
        host.cover_cameras(on);
        self.cover.set(on);
        host.schedule_save();
        self.ask_for_cover(host);
        host.emit(Event::CameraOnChanged { on: !on });
        match self.sessions.focus.clone().filter(|f| f.has_session()) {
            Some(focus) => host.show_stream(&focus),
            None => host.set_start_button(self.sessions.waking || !self.sessions.streams.is_empty()),
        }
    }

    /// The wait screen over every stream there is, while the camera is off for all of them.
    fn ask_for_cover(&self, host: &mut dyn FlowHost) {
        let streams: Vec<String> = self.sessions.streams.iter().filter(|_| self.cover.on()).map(|s| s.id_str().to_string()).collect();
        if *self.covered.borrow() != streams {
            self.covered.replace(streams.clone());
            host.emit(Event::StreamsCoverRequested { owner: OWNER.into(), streams, note: None });
        }
    }

    /// Turns the camera off or back on. The only camera, a phone's, goes off and its stream carries on with the mic; otherwise every picture gets
    /// covered. Before a start it's what that starts with. auto: Automatic streaming did it, not the person.
    pub fn set_camera_on(&mut self, host: &mut dyn FlowHost, on: bool, auto: bool) {
        let source = self.active_source(host);
        // What a hand covered only a hand shows again, not an app that opens the camera or another one joining
        if on && !auto {
            self.cover_all(host, false);
        } else if !on && !auto && self.has_to_cover(host, &source) {
            return self.cover_all(host, true);
        }
        if on && !auto {
            self.remember_mic_only(host, &source, false);
        }
        if on != source.camera_off() {
            if on || !auto {
                source.state.borrow_mut().camera_off_auto = false; // a choice by hand isn't the rule's to undo
            }
            return;
        }
        if !on && !self.can_turn_camera_off(host).0 {
            return;
        }
        {
            let mut st = source.state.borrow_mut();
            st.camera_off = !on;
            st.camera_off_auto = auto && !on;
        }
        log::info!("Camera {}{}", if on { "on" } else { "off" }, if auto { " (automatic)" } else { "" });
        match self.sessions.shown() {
            Some(session) => {
                session.client.send(&serde_json::json!({"action": "camera_on", "value": if on { 1 } else { 0 }}));
                if on {
                    self.camera_on_now(host, &source);
                } else {
                    self.camera_off_now(host, &source);
                }
            }
            None => host.set_start_button(self.sessions.waking),
        }
        host.emit(Event::CameraOnChanged { on: on && !self.cover.on() });
    }

    pub fn camera_off_now(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        source.kind.end_recovery(source);
        if let Some(mut session) = source.session() {
            if let Some(worker) = session.worker.take() {
                source.kind.cancel_hand_over();
                host.end_worker(worker);
                host.clear_issue(&format!("vcam:{}", source.id_str()));
                self.sessions.add(source, session);
                self.announce_idle_outputs(host, &[]); // its virtual camera gets the wait screen
            }
        }
        host.clear_pending_resolution(source);
        host.set_behind(false, source);
        self.tell(host, source, Hook::CameraOff);
        self.show_camera_off(host, source);
    }

    fn camera_on_now(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        source.kind.stop_watching_alive();
        source.kind.end_recovery(source);
        let Some(mut session) = source.session() else { return };
        source.kind.cancel_hand_over();
        session.worker = Some(self.start_worker(host, &session.url, source));
        let id = session.id;
        self.sessions.add(source, session);
        self.tell(host, source, Hook::CameraOn);
        host.source_status(source, &tr("Turning the phone's camera on…"), "dim");
        source.kind.camera_turned_on(id);
    }

    /// The camera didn't come back on: the stream stays the mic alone.
    pub fn camera_stayed_off(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        self.camera_off_now(host, source);
        host.emit(Event::CameraOnChanged { on: false });
    }

    /// With the camera off, the phone is back or the mic moved to another route.
    pub fn mic_reconnected(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        self.stream_reconnected(host, source);
        self.show_camera_off(host, source);
    }

    /// Says what a stream with its camera off still sends.
    pub fn show_camera_off(&self, host: &mut dyn FlowHost, source: &SourceRef) {
        let says = if host.mic_enabled() { tr("Streaming the mic, camera off") } else { tr("Camera and mic off") };
        if same(&self.sessions.focus, source) {
            host.show_camera_off();
            host.source_status(source, &says, "ok");
        } else {
            // The status bar is the shown camera's
            let mut st = source.state.borrow_mut();
            (st.status, st.running) = ((says, "ok".into()), None);
        }
        source.kind.watch_alive();
    }

    // ── The main stream: where the plugins that stay put (the mic) are ──

    /// The first stream left is the one plugins that don't follow the panels (the mic) hear about.
    pub fn sync_main(&mut self, host: &mut dyn FlowHost) {
        let main = self.sessions.streams.first().cloned();
        let unchanged = match (&main, &self.sessions.main) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if unchanged || self.sessions.stopping_all {
            return;
        }
        self.set_main(host, main);
    }

    /// Move the plugins that don't follow the panels (the mic) to source_id's stream. False if it doesn't stream.
    pub fn make_main(&mut self, host: &mut dyn FlowHost, source_id: &str) -> bool {
        let main = self.sessions.streams.iter().find(|s| s.id.as_deref() == Some(source_id) && s.has_session()).cloned();
        let Some(main) = main else { return false };
        if self.sessions.stopping_all || self.sessions.restarting {
            return false;
        }
        if !same(&self.sessions.main, &main) {
            self.set_main(host, Some(main));
        }
        true
    }

    /// (id, name) of the stream the mic is on, while one streams.
    pub fn main_stream(&self) -> Option<(String, String)> {
        self.sessions.main.as_ref().filter(|m| m.has_session()).map(|m| (m.id_str().into(), m.kind.name()))
    }

    fn set_main(&mut self, host: &mut dyn FlowHost, main: Option<SourceRef>) {
        let stays = Self::stays(host);
        let old = self.sessions.main.take();
        if let Some(old) = old {
            self.hear(host, &stays, &if old.has_session() { Hook::FocusLost } else { Hook::StreamStop });
            host.save_profile(old.id.as_deref(), &stays);
        }
        self.sessions.main = main.clone();
        if let Some(main) = main {
            host.apply_device_profile(main.id.as_deref(), &stays);
            // Only those staying with it: the panels' plugins already hear about it if they show it
            if let Some(session) = main.session() {
                self.hear(host, &stays, &Hook::FocusGained(info(&main, &session)));
            }
        }
    }

    pub fn streams_changed(&self, host: &mut dyn FlowHost) {
        self.ask_for_cover(host);
        self.announce_idle_outputs(host, &[]);
        host.emit(Event::StreamsChanged { count: self.sessions.streams.len() as u32 });
        host.refresh_tiles();
    }

    /// Tell the wait screen which cameras nothing streams to; opening are ones streams are about to take. The main one
    /// counts only while others stream: alone, its wait screen follows the stream.
    pub fn announce_idle_outputs(&self, host: &mut dyn FlowHost, opening: &[u32]) {
        // Camera off, or a stream gone a while (parked): free
        let mut used: Vec<u32> = self.sessions.streams.iter().filter(|s| {
            s.session().and_then(|x| x.worker).is_some_and(|w| !w.parked())
        }).map(|s| s.slot()).collect();
        used.extend(opening);
        let first = if self.sessions.streams.is_empty() { 1 } else { 0 };
        let slots = (first..MAX_SLOTS).filter(|n| !used.contains(n) && (*n == 0 || host.slot_ready(*n))).collect();
        host.emit(Event::IdleOutputs { slots });
    }

    // ── Stopping ──

    /// Stop the panels' stream, or source_id's; a no-op when idle. Waking counts as active, and so does a source
    /// waiting next to the streams.
    pub fn stop_stream(&mut self, host: &mut dyn FlowHost, source_id: Option<&str>) {
        if source_id.is_some() && self.sessions.pending.as_ref().is_some_and(|p| p.id.as_deref() == source_id) {
            self.drop_pending(host);
            return;
        }
        if source_id.is_some() {
            let mut source = self.sessions.find(source_id);
            if source.is_none() && self.sessions.is_waking(source_id) {
                source = self.sessions.wake_source.clone(); // its Starting tile's stop
            }
            if let Some(source) = source {
                self.stop(host, true, Some(source), false);
            }
        } else if !self.sessions.streams.is_empty() || self.sessions.waking {
            self.stop(host, true, None, false);
        }
        self.after_stop(host);
    }

    /// One camera on its own follows the picker, which may be on its way to another one that this stop makes room for.
    fn after_stop(&self, host: &mut dyn FlowHost) {
        if self.grid.borrow().len() > 1 {
            self.pick_from_grid(host);
        }
    }

    /// With everything stopped, the picker shows a camera of the grid: Start is for those, and another one shown would say it isn't.
    pub fn pick_from_grid(&self, host: &mut dyn FlowHost) {
        let grid = self.grid.borrow();
        if grid.is_empty() || !self.sessions.streams.is_empty() || self.sessions.waking || host.selected_device().is_some_and(|id| grid.holds(&id)) {
            return;
        }
        let first = grid.sources().into_iter().find(|id| host.source_there(id));
        drop(grid);
        if first.is_some() {
            host.select_device(first.as_deref());
        }
    }

    /// The two virtual cameras' cameras change places. What streams moves over without starting again.
    pub fn swap_slots(&mut self, host: &mut dyn FlowHost, a: u32, b: u32) {
        self.grid.borrow_mut().swap(a, b);
        host.schedule_save();
        let other = |n: u32| if n == a { b } else if n == b { a } else { n };
        // One on its way to its virtual camera, or waiting its turn, comes to the new one
        let queued: Vec<SourceRef> = self.sessions.start_later.iter().map(|id| host.source_by_id(Some(id))).collect();
        for source in [&self.sessions.wake_source, &self.sessions.pending].into_iter().flatten().chain(&queued) {
            let mut st = source.state.borrow_mut();
            st.keep_slot = st.keep_slot.map(other);
        }
        let moving: Vec<(SourceRef, u32)> = self.sessions.streams.iter().filter_map(|s| {
            let to = other(s.slot());
            (to != s.slot()).then(|| (s.clone(), to))
        }).collect();
        if !moving.is_empty() {
            self.move_streams(host, &moving);
            self.streams_changed(host);
        }
        self.past_the_setup(host);
    }

    /// Cameras that waited for a virtual camera, or couldn't start without one, and have gone where they need none or one is there: they start if anything shows them.
    fn past_the_setup(&mut self, host: &mut dyn FlowHost) {
        // Each with whether something shows it
        let past: Vec<(String, bool)> = {
            let grid = self.grid.borrow();
            grid.kept().into_iter().filter_map(|id| {
                if grid.past_cameras(&id) || grid.only_in_picture(&id) {
                    let used = grid.has_use(&id);
                    return Some((id, used));
                }
                let there = self.without_slot.contains(&id) && grid.output_of(&id).is_some_and(|n| host.slot_ready(n));
                there.then_some((id, true))
            }).collect()
        };
        let mut start = false;
        for (id, used) in &past {
            // Stop empties without_slot, so whoever is in it belongs with those that stream now
            let failed = self.without_slot.contains(id) && !self.sessions.streams.is_empty();
            self.without_slot.retain(|other| other != id);
            if self.says_no_slot.remove(id) {
                host.slot_came(id);
            }
            let waited = host.stop_waiting(id) | self.after_setup.contains(id) | failed;
            self.after_setup.retain(|other| other != id);
            if waited && *used {
                self.start_soon(id);
                start = true;
            }
        }
        if start {
            self.after_start(host);
        }
    }

    /// Streams go over to other virtual cameras without starting again.
    fn move_streams(&self, host: &mut dyn FlowHost, moving: &[(SourceRef, u32)]) {
        let worker = |s: &SourceRef| s.session().and_then(|x| x.worker);
        // All let go of their virtual camera before any opens another's. One that was parked already stays that way
        let running: Vec<bool> = moving.iter().map(|(s, _)| worker(s).is_some_and(|w| !w.parked())).collect();
        moving.iter().filter_map(|(s, _)| worker(s)).for_each(|w| w.set_parked(true));
        for (source, to) in moving {
            source.state.borrow_mut().slot = *to;
            self.remember_slot(host, source, *to);
            if let Some(worker) = worker(source) {
                let canvas = Self::canvas_for(host, source, *to);
                worker.move_to(*to, canvas, &stream_label(source));
            }
        }
        let (back, slots): (Vec<_>, Vec<u32>) = moving.iter().zip(running).filter(|(_, running)| *running).filter_map(|((s, to), _)| Some((worker(s)?, *to))).unzip();
        if !back.is_empty() {
            self.free_vcam_for(host, &slots); // all at once, or the wait screen takes the one whose stream comes back second
            back.iter().for_each(|w| w.set_parked(false));
        }
    }

    /// The grid was changed around the joined picture: the streams go where it has them now, those in `gone` stop and those in `start`
    /// start next to the others.
    pub fn settle(&mut self, host: &mut dyn FlowHost, gone: &[String], start: &[String]) {
        for id in gone {
            self.forget_queued(host, id);
        }
        let leaves = |s: &SourceRef| gone.iter().any(|id| id == s.id_str());
        // A start needs others that stream: when all of them stop, the last one gives its place to the first one that starts
        let all_leave = !self.sessions.is_starting() && self.sessions.streams.iter().all(leaves);
        let last = self.sessions.streams.last().filter(|_| all_leave).cloned();
        let heir = last.and_then(|last| {
            let grid = self.grid.borrow();
            start.iter().filter(|id| grid.holds(id) && !leaves(&host.source_by_id(Some(id))) && host.source_there(id)).find_map(|id| Some((last.clone(), id.clone(), grid.output_of(id)?)))
        });
        let makes_way = |s: &SourceRef| heir.as_ref().is_some_and(|(last, ..)| Rc::ptr_eq(last, s));
        // The joined picture isn't drawn on a camera that is gone while it has another
        let cant_carry = |s: &SourceRef| { let grid = self.grid.borrow(); grid.joined() && grid.output_of(s.id_str()).is_none_or(|n| n == 0) && gone_a_while(s) };
        // Nor on one that is sent on by itself, unless it's on there already and has nobody to hand it to
        let sent = |s: &SourceRef| self.grid.borrow().is_sent(s.id_str());
        let may_carry = |s: &SourceRef| s.slot() == 0 || !sent(s);
        let places: Vec<(SourceRef, Option<u32>)> = {
            let grid = self.grid.borrow();
            self.sessions.streams.iter().filter(|s| !makes_way(s)).map(|s| {
                let place = if leaves(s) || grid.only_in_picture(s.id_str()) || cant_carry(s) { None } else { Some(grid.output_of(s.id_str()).unwrap_or_else(|| s.slot())) };
                (s.clone(), place)
            }).collect()
        };
        let mut taken: Vec<u32> = Vec::new();
        let mut moves: Vec<(SourceRef, u32)> = Vec::new();
        // Those with a virtual camera of their own first; one that finds it taken is only in the picture
        let mut own: Vec<(SourceRef, u32)> = places.iter().filter_map(|(s, place)| Some((s.clone(), (*place)?))).collect();
        own.sort_by_key(|(s, _)| self.grid.borrow().output_of(s.id_str()).is_none()); // before any that joined by itself
        // With no other camera to carry the picture, one past the virtual cameras does, unless its own stream is sent on
        let needs_carrier = self.grid.borrow().joined() && !own.iter().any(|(_, n)| *n == 0) && !places.iter().any(|(s, place)| place.is_none() && !leaves(s) && !cant_carry(s) && may_carry(s));
        if needs_carrier {
            let carrier = own.iter_mut().filter(|(s, n)| goes_nowhere(*n) && !self.grid.borrow().is_sent(s.id_str()) && !gone_a_while(s)).min_by_key(|(s, _)| s.slot());
            if let Some((_, n)) = carrier {
                *n = 0;
            }
        }
        for (source, n) in own {
            if !taken.contains(&n) {
                taken.push(n);
                moves.push((source, n));
            }
        }
        let carries = self.grid.borrow().joined() && !taken.contains(&0);
        let rest: Vec<SourceRef> = places.iter().map(|(s, _)| s).filter(|s| !moves.iter().any(|(m, _)| Rc::ptr_eq(m, s))).cloned().collect();
        // The one that carries the picture already goes on doing that
        let carrier = rest.iter().filter(|s| carries && !leaves(s) && may_carry(s)).min_by_key(|s| (cant_carry(s), sent(s), s.slot())).cloned();
        for source in rest {
            let to = if carrier.as_ref().is_some_and(|c| Rc::ptr_eq(c, &source)) {
                0
            } else if goes_nowhere(source.slot()) && !taken.contains(&source.slot()) {
                source.slot()
            } else {
                let used: Vec<u32> = taken.iter().copied().chain(self.sessions.streams.iter().map(|s| s.slot())).collect();
                self.nowhere(&used)
            };
            taken.push(to);
            moves.push((source, to));
        }
        moves.retain(|(s, to)| s.slot() != *to);
        if !moves.is_empty() {
            self.move_streams(host, &moves);
        }
        for source in places.into_iter().map(|(s, _)| s).filter(leaves) {
            self.stop_reason = "nothing using the camera any more";
            self.stop(host, true, Some(source), false);
        }
        if let Some((last, id, slot)) = &heir {
            self.replace(host, last, id, *slot);
        }
        self.after_stop(host);
        self.past_the_setup(host);
        if !self.sessions.streams.is_empty() || self.sessions.is_starting() {
            let shown = self.sessions.focus.clone();
            for id in start {
                if !self.sessions.is_streaming_from(Some(id)) && !self.is_coming(id) && host.source_there(id) {
                    self.start_next_to(host, id);
                }
            }
            // Nobody picked those that start for the picture: the panels go back to the camera they show
            let for_picture = start.iter().any(|id| { let grid = self.grid.borrow(); grid.only_in_picture(id) || (grid.past_cameras(id) && !grid.is_sent(id)) });
            if for_picture && self.show_later.is_none() && (self.sessions.is_starting() || !shown.as_ref().is_some_and(|s| same(&self.sessions.focus, s))) {
                self.show_later = shown.and_then(|s| s.id.clone());
            }
        }
        if !moves.is_empty() {
            self.streams_changed(host);
        }
    }

    /// What takes the streams past the virtual cameras has changed: those nothing takes any more stop, and those something takes now start.
    pub fn follow_uses(&mut self, host: &mut dyn FlowHost) {
        let running: Vec<(String, u32)> = self.sessions.streams.iter().map(|s| (s.id_str().to_string(), s.slot())).collect();
        let (gone, start) = {
            let grid = self.grid.borrow();
            let past = |id: &str, slot: u32| grid.past_cameras(id) || grid.only_in_picture(id) || (grid.output_of(id).is_none() && goes_nowhere(slot));
            let mut gone: Vec<String> = running.into_iter().filter(|(id, slot)| past(id, *slot) && !grid.has_use(id)).map(|(id, _)| id).collect();
            let kept = grid.kept();
            gone.extend(kept.iter().filter(|id| past(id, 0) && !grid.has_use(id)).cloned()); // one that waits for its start
            (gone, grid.sources().into_iter().filter(|id| grid.past_cameras(id) || grid.only_in_picture(id)).collect::<Vec<_>>())
        };
        self.settle(host, &gone, &start);
    }

    /// The stream that carried the joined picture is gone: another one that is only in it does that now.
    fn carry_picture(&mut self, host: &mut dyn FlowHost) {
        let joined = self.grid.borrow().joined();
        let free = joined && !self.sessions.restarting && !self.sessions.stopping_all && !self.sessions.streams.iter().any(|s| s.slot() == 0);
        let next = self.sessions.streams.iter().filter(|s| free && goes_nowhere(s.slot()) && !self.grid.borrow().is_sent(s.id_str()));
        if let Some(next) = next.max_by_key(|s| (!gone_a_while(s), s.slot())).cloned() {
            self.move_streams(host, &[(next, 0)]);
        }
    }

    pub fn drop_pending(&mut self, host: &mut dyn FlowHost) {
        let Some(source) = self.sessions.pending.take() else { return };
        if same(&self.sessions.focus, &source) && !self.sessions.streams.is_empty() {
            let first = self.sessions.streams[0].clone();
            self.move_focus(host, &first);
        }
        host.refresh_tiles();
        source.kind.cancel_wait();
    }

    /// Nothing that was to start later does: not after the start under way, nor once virtual cameras are set up, removed or resized.
    pub fn end_waiting(&mut self, host: &mut dyn FlowHost) {
        self.sessions.drop_queued();
        self.sessions.canvas_restart = false;
        host.look_for(&[]);
        host.end_waiting();
        self.after_setup.clear();
        self.befores.clear();
        (self.all, self.again_all) = (None, false);
    }

    /// Stop every stream, and a start still waking a phone (the Stop button).
    pub fn stop_all(&mut self, host: &mut dyn FlowHost, remote_stop: bool) {
        let picked = self.show_later.take().or_else(|| self.all.as_ref().and_then(|all| all.shown.clone()));
        let waits = picked.clone().filter(|id| self.next_up().any(|next| next == id));
        if self.sessions.pending.is_some() {
            self.drop_pending(host);
        }
        self.end_waiting(host);
        self.without_slot.clear();
        // In the middle of a Start the panels are on the camera whose turn it is, not on the picked one
        if let Some(picked) = picked.and_then(|id| self.sessions.find(Some(&id))) {
            self.move_focus(host, &picked);
        }
        let shown = self.active_source(host);
        let main = self.sessions.main.clone();
        let mut others: Vec<SourceRef> = self.sessions.streams.iter().filter(|s| !Rc::ptr_eq(s, &shown)).cloned().collect();
        if self.sessions.waking {
            if let Some(w) = self.sessions.wake_source.clone().filter(|w| !Rc::ptr_eq(w, &shown)) {
                others.push(w); // one restarting next to the shown stream
            }
        }
        let why = std::mem::take(&mut self.stop_reason);
        self.sessions.stopping_all = true;
        for source in others {
            self.stop_reason = why;
            self.stop(host, remote_stop, Some(source), false);
        }
        self.sessions.stopping_all = false;
        self.stop_reason = why;
        self.stop(host, remote_stop, None, false);
        if let Some(main) = main.filter(|m| !Rc::ptr_eq(m, &shown)) {
            // The mic has the first stream's settings; idle, they'd be saved as the shown one's
            let stays = Self::stays(host);
            host.save_profile(main.id.as_deref(), &stays);
            host.apply_device_profile(shown.id.as_deref(), &stays);
        }
        if waits.is_some() {
            self.show_after_all(host, waits.as_deref()); // picked before its turn came
        }
        self.after_stop(host);
    }

    /// Tear down a stream, the panels' one unless source says; remote_stop=false for reconnects. keep_focus: it starts
    /// again right after, so the panels stay on it.
    pub fn stop(&mut self, host: &mut dyn FlowHost, remote_stop: bool, source: Option<SourceRef>, keep_focus: bool) {
        let source = source.unwrap_or_else(|| self.active_source(host));
        source.kind.end_recovery(&source);
        let was_waking = self.sessions.waking
            && self.sessions.wake_source.as_ref().is_none_or(|w| Rc::ptr_eq(w, &source));
        if was_waking {
            self.sessions.waking = false;
            self.sessions.wake_source = None;
            host.enable_start(true);
            host.later(Later::AfterStart);
        }
        let shown = same(&self.sessions.focus, &source) || self.sessions.focus.is_none();

        // Forget the session before the teardown, so a state fetch on its way sees no session at once.
        let session = source.session();
        let why = std::mem::take(&mut self.stop_reason);
        if session.is_some() || was_waking {
            log::info!("{}: Stopped by {}", stream_label(&source), if why.is_empty() { "a restart" } else { why });
        }
        self.sessions.forget(&source);
        Self::end_start(host, &source);
        if !self.sessions.restarting {
            self.small.remove(source.id_str());
        }
        source.kind.stopped(&source, remote_stop, session.is_some() || was_waking);
        if remote_stop && (session.is_some() || was_waking) && ![ENDED_BY_ITSELF, QUITTING, SOURCE_GONE].contains(&why) {
            source.kind.stopped_by_hand();
        }
        if let Some(session) = session {
            if let Some(worker) = session.worker {
                host.end_worker(worker);
            }
            session.client.close();
        }
        let camera_was_off = source.camera_off();
        if !self.sessions.restarting {
            // One turned off by hand is still off when an automatic start brings back a stream nobody stopped
            let by_hand = { let st = source.state.borrow(); st.camera_off && !st.camera_off_auto };
            let mic_only = (self.remembers_mic_only(&source) && host.mic_enabled()) || (by_hand && [ENDED_BY_ITSELF, SOURCE_GONE, PHONE_GONE].contains(&why));
            self.sessions.canvas_restart = false; // stopped for real: a canvas resize under way doesn't start it again
            let mut st = source.state.borrow_mut();
            st.camera_off = mic_only; // a stream started mic only stays that way, any other starts with the camera on
            st.camera_off_auto = false;
            (st.keep_slot, st.restarts) = (None, false);
            drop(st);
            if let Some(id) = &source.id {
                self.sessions.restart_later.remove(id);
                self.sessions.held_states.remove(id);
            }
        }
        host.clear_pending_resolution(&source);
        host.camera_stopped(&source);
        {
            let mut st = source.state.borrow_mut();
            st.settling_reports = 0;
            st.arrival_slow = false;
            st.forget_stream_status();
        }
        host.set_behind(false, &source);

        if !self.sessions.streams.is_empty() {
            // others carry on
            if shown {
                host.let_go(self.sessions.streams[0].id.as_deref());
                host.save_profile(source.id.as_deref(), &Self::followers(host));
                self.each_follower(host, Hook::StreamStop);
                host.show_stopped();
                if !keep_focus {
                    let first = self.sessions.streams[0].clone();
                    self.sessions.focus = None; // saved above: the stop hooks may have changed what the panels hold
                    self.move_focus(host, &first);
                }
            }
            if same(&self.sessions.main, &source) {
                if self.sessions.restarting {
                    let stays = Self::stays(host);
                    self.hear(host, &stays, &Hook::StreamStop); // back in a moment: the mic waits for it
                } else {
                    self.sync_main(host);
                }
            }
            self.carry_picture(host);
            self.streams_changed(host);
            return;
        }

        let next = self.sessions.focus.take().filter(|f| !Rc::ptr_eq(f, &source));
        let main = self.sessions.main.take();
        // One that restarts kept the mic, so its own settings are up already
        if let Some(next) = next.filter(|n| !self.sessions.restarting && !self.sessions.stopping_all && !same(&main, n)) {
            // The panels are on a camera still starting: the mic has the stopped one's settings, and they'd be saved as its own
            let stays = Self::stays(host);
            host.save_profile(source.id.as_deref(), &stays);
            host.apply_device_profile(next.id.as_deref(), &stays);
        }
        // The last stream next to it stopped: it's picked
        if !self.sessions.restarting {
            if let Some(pending) = self.sessions.pending.take() {
                host.select_device(pending.id.as_deref());
            }
        }
        host.set_start_button(self.sessions.waking);
        host.show_stopped();
        host.emit(Event::StreamStopped);
        self.each_plugin(host, Hook::StreamStop);
        if camera_was_off != source.camera_off() {
            host.emit(Event::CameraOnChanged { on: camera_was_off && !self.cover.on() });
        }
        self.streams_changed(host);
    }

    // ── A stream that dropped ──

    /// The stream dropped: the source looks for its way back (a phone may be reachable another way now).
    pub fn begin_recovery(&mut self, host: &mut dyn FlowHost, source: Option<SourceRef>) {
        let Some(source) = source.or_else(|| self.sessions.focus.clone().filter(|f| f.has_session())) else { return };
        if !source.has_session() || source.recovering() {
            return;
        }
        source.state.borrow_mut().recovering = true;
        source.kind.start_lost_clock(&source);
        host.refresh_tiles();
        host.set_behind(false, &source);
        host.emit(Event::StreamLost { source_id: source.id_str().into() });
        source.kind.lost(&source);
    }

    /// source's stream carries on with the mic alone (_camera_off_now): its video goes, and its virtual camera gets the wait
    /// screen.
    pub fn stream_reconnected(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        source.kind.end_recovery(source);
        host.refresh_tiles();
        source.state.borrow_mut().settling_reports = 1; // the next throughput report still counts the gap
        let Some(session) = source.session() else { return };
        if let Some(phone) = source.kind.as_phone() {
            phone.refresh_version(session.id);
        }
        if self.grid.borrow().joined() && session.worker.as_ref().is_some_and(|w| w.parked()) {
            self.settle(host, &[], &[]); // another camera may have carried the joined picture meanwhile
        }
        if let Some(worker) = session.worker.as_ref().filter(|w| w.parked()) {
            self.free_vcam_for(host, &[source.slot()]); // the wait screen lets go before the stream takes the camera back
            worker.set_parked(false);
        }
        if !same(&self.sessions.focus, source) {
            session.client.resend_settings(); // the panels' plugins send them for the stream they show
        }
        self.tell(host, source, Hook::StreamStart(info(source, &session)));
    }

    /// A stream gone a while: its virtual camera gets the wait screen instead of the last frame, until it's back.
    pub fn park(&mut self, host: &mut dyn FlowHost, source: &SourceRef) {
        let Some(worker) = source.session().and_then(|s| s.worker) else { return };
        if !source.recovering() || worker.parked() {
            return;
        }
        log::info!("{} has been gone a while; the virtual camera shows the wait screen", source.kind.name());
        worker.set_parked(true);
        if self.grid.borrow().joined() {
            self.settle(host, &[], &[]);
        }
        self.announce_idle_outputs(host, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Client, SourceKind};
    use std::cell::{Cell, RefCell};

    type Log = Rc<RefCell<Vec<String>>>;

    struct FakeWorker {
        live: Cell<bool>,
        parked: Cell<bool>,
        stopped: Cell<bool>,
        packets: RefCell<Vec<String>>,
        moved: Cell<Option<u32>>,
    }

    impl Worker for FakeWorker {
        fn move_to(&self, slot: u32, _canvas: (Option<u32>, Option<u32>), _label: &str) {
            assert!(self.parked.get(), "it still has the other virtual camera");
            self.moved.set(Some(slot));
        }
        fn set_pipeline(&self, live: bool) {
            self.live.set(live);
        }
        fn set_packets(&self, owners: &[String]) -> bool {
            let changed = *self.packets.borrow() != owners;
            *self.packets.borrow_mut() = owners.to_vec();
            changed
        }
        fn parked(&self) -> bool {
            self.parked.get()
        }
        fn set_parked(&self, parked: bool) {
            self.parked.set(parked);
        }
    }

    struct NoClient;

    impl Client for NoClient {
        fn close(&self) {}
    }

    struct Stand {
        id: String,
        wakes: bool,
        woken: Cell<bool>,
        cancelled: Cell<bool>,
        refuse: Cell<bool>,
    }

    impl SourceKind for Rc<Stand> {
        fn mic_alone(&self) -> bool {
            true
        }
        fn name(&self) -> String {
            self.id.clone()
        }
        fn url(&self) -> String {
            format!("http://{}/", self.id)
        }
        fn wakes(&self) -> bool {
            self.wakes
        }
        fn prepare(&self, _interactive: bool) -> bool {
            !self.refuse.get()
        }
        fn waiting(&self) -> bool {
            self.refuse.get()
        }
        fn cancel_wait(&self) {
            self.cancelled.set(true);
        }
        fn wake(&self, _source: &Source) {
            self.woken.set(true);
        }
        fn control_client(&self, _source: &Source) -> Rc<dyn Client> {
            Rc::new(NoClient)
        }
        fn stream_params(&self) -> (Option<u32>, Option<u32>, u32) {
            (Some(1280), Some(720), 30)
        }
    }

    struct Host {
        log: Log,
        plugins: Vec<(String, bool)>,
        sources: BTreeMap<String, SourceRef>,
        stands: BTreeMap<String, Rc<Stand>>,
        selected: String,
        problems: Vec<String>,
        saved: Vec<(String, Vec<String>)>,
        applied: Vec<(String, Vec<String>)>,
        packet_makers: Vec<String>,
        /// (source, how many device profiles had been applied) for each stream whose frame steps were frozen.
        frozen: Vec<(String, usize)>,
        keyframes: Vec<String>,
        later: Vec<Later>,
        workers: Vec<Rc<FakeWorker>>,
        /// How many virtual cameras are set up, and who asked for more.
        cameras: u32,
        slots_asked: Vec<String>,
        setting_up: bool,
        /// Whether the virtual camera is ready, and what asked.
        no_camera: bool,
        camera_asked: Vec<(bool, Option<String>)>,
        /// What the virtual cameras were told of starts: (slot, step).
        steps: Vec<(u32, usize)>,
        /// What the starts that came to nothing were of.
        failed: Vec<String>,
        /// Sources that aren't there now.
        unplugged: Vec<String>,
        /// The stream about to open, as last synced, and that with the number of workers for every StreamStarting.
        opening: Option<(String, u32)>,
        told: Vec<(Option<(String, u32)>, usize)>,
        stand_in: Option<String>,
    }

    impl Host {
        fn fake(&self, w: &Rc<dyn Worker>) -> Rc<FakeWorker> {
            self.workers.iter().find(|f| Rc::as_ptr(f) as *const () == Rc::as_ptr(w) as *const ()).unwrap().clone()
        }

        fn worker(&self, id: &str) -> Rc<FakeWorker> {
            self.fake(&self.sources[id].session().unwrap().worker.unwrap())
        }
    }

    impl FlowHost for Host {
        fn sync(&mut self, flow: &StreamFlow) {
            self.opening = flow.opening.borrow().as_ref().map(|s| (s.id_str().to_string(), s.slot()));
        }
        fn plugins(&self) -> Vec<(String, bool)> {
            self.plugins.clone()
        }
        fn call(&mut self, plugins: &[String], hook: &Hook) {
            let name = match hook {
                Hook::StreamStartBegan => "on_stream_start_began",
                Hook::StreamStarting => {
                    self.told.push((self.opening.clone(), self.workers.len()));
                    "on_stream_starting"
                }
                Hook::StreamStart(_) => "on_stream_start",
                Hook::StreamStop => "on_stream_stop",
                Hook::FocusGained(_) => "on_focus_gained",
                Hook::FocusLost => "on_focus_lost",
                Hook::CameraOff => "on_camera_off",
                Hook::CameraOn => "on_camera_on",
            };
            for p in plugins {
                self.log.borrow_mut().push(format!("{p} {name}"));
            }
        }
        fn camera_ready(&mut self, interactive: bool, source_id: Option<&str>) -> bool {
            self.camera_asked.push((interactive, source_id.map(String::from)));
            !self.no_camera
        }
        fn start_step(&mut self, slot: u32, step: usize) {
            self.steps.push((slot, step));
        }
        fn emit(&mut self, event: Event) {
            let text = match &event {
                Event::StreamStarted { url } => format!("stream_started {url}"),
                Event::IdleOutputs { slots } => format!("idle_outputs {slots:?}"),
                other => other.name().to_string(),
            };
            self.log.borrow_mut().push(text);
        }
        fn can_start(&self) -> bool {
            true
        }
        fn selected_device(&self) -> Option<String> {
            Some(self.selected.clone())
        }
        fn stands_in(&self) -> Option<String> {
            self.stand_in.clone()
        }
        fn select_device(&mut self, source_id: Option<&str>) {
            self.selected = source_id.unwrap_or_default().into();
        }
        fn source_by_id(&mut self, source_id: Option<&str>) -> SourceRef {
            self.sources[source_id.unwrap()].clone()
        }
        fn plugin_source(&mut self, _source_id: &str) -> Option<SourceRef> {
            None
        }
        fn later(&mut self, what: Later) {
            self.later.push(what);
        }
        fn start_problem(&mut self, source_id: Option<&str>, title: &str, _text: &str) {
            self.problems.push(title.into());
            self.failed.extend(source_id.map(String::from));
        }
        fn source_there(&self, source_id: &str) -> bool {
            !self.unplugged.iter().any(|id| id == source_id)
        }
        fn clear_issue(&mut self, _key: &str) {}
        fn camera_stopped(&mut self, _source: &SourceRef) {}
        fn set_start_button(&mut self, _streaming: bool) {}
        fn enable_start(&mut self, _enabled: bool) {}
        fn source_status(&mut self, _source: &SourceRef, _msg: &str, _kind: &str) {}
        fn show_stream(&mut self, _source: &SourceRef) {}
        fn show_stopped(&mut self) {}
        fn show_camera_off(&mut self) {}
        fn cover_cameras(&mut self, on: bool) {
            self.log.borrow_mut().push(format!("cover_cameras {on}"));
        }
        fn refresh_tiles(&mut self) {}
        fn clear_pending_resolution(&mut self, _source: &SourceRef) {}
        fn set_behind(&mut self, behind: bool, source: &SourceRef) {
            source.state.borrow_mut().behind = behind;
        }
        fn save_profile(&mut self, source_id: Option<&str>, plugins: &[String]) {
            self.saved.push((source_id.unwrap_or_default().into(), plugins.to_vec()));
        }
        fn apply_device_profile(&mut self, source_id: Option<&str>, plugins: &[String]) {
            self.applied.push((source_id.unwrap_or_default().into(), plugins.to_vec()));
        }
        fn freeze_steps(&mut self, source: &SourceRef) {
            self.frozen.push((source.id_str().into(), self.applied.len()));
        }
        fn schedule_save(&mut self) {}
        fn canvas_size(&self) -> Option<(u32, u32)> {
            Some((1920, 1080))
        }
        fn slot_ready(&self, slot: u32) -> bool {
            slot < self.cameras || goes_nowhere(slot)
        }
        fn set_up_slots(&mut self, source_id: &str) {
            self.slots_asked.push(source_id.into());
        }
        fn setting_up_slots(&self) -> bool {
            self.setting_up
        }
        fn stop_waiting(&mut self, source_id: &str) -> bool {
            let before = self.slots_asked.len();
            self.slots_asked.retain(|id| id != source_id);
            self.slots_asked.len() != before
        }
        fn end_waiting(&mut self) {
            self.slots_asked.clear();
        }
        fn slot_came(&mut self, source_id: &str) {
            self.failed.retain(|id| id != source_id);
        }
        fn mic_enabled(&self) -> bool {
            true
        }
        fn apply_state(&mut self, _session_id: u64, _state: &Value, _source: &SourceRef) {}
        fn new_worker(&mut self, _source: &SourceRef, _url: &str, _params: (Option<u32>, Option<u32>, u32), live: bool,
                      _canvas: (Option<u32>, Option<u32>)) -> Rc<dyn Worker> {
            let w = Rc::new(FakeWorker { live: Cell::new(live), parked: Cell::new(false), stopped: Cell::new(false),
                                         packets: RefCell::new(Vec::new()), moved: Cell::new(None) });
            self.workers.push(w.clone());
            w
        }
        fn end_worker(&mut self, worker: Rc<dyn Worker>) {
            self.fake(&worker).stopped.set(true);
        }
        fn packet_steps(&self) -> Vec<String> {
            self.packet_makers.clone()
        }
        fn ask_keyframe(&mut self, source: &SourceRef) {
            self.keyframes.push(source.id_str().into());
        }
    }

    fn setup() -> (StreamFlow, Host) {
        let log: Log = Rc::default();
        let mut sources = BTreeMap::new();
        let mut stands = BTreeMap::new();
        for (id, wakes) in [("a", false), ("b", false), ("phone", true)] {
            let stand = Rc::new(Stand { id: id.into(), wakes, woken: Cell::new(false), cancelled: Cell::new(false),
                                        refuse: Cell::new(false) });
            sources.insert(id.to_string(), Source::new(Some(id.into()), Box::new(stand.clone())));
            stands.insert(id.to_string(), stand);
        }
        let host = Host { log, plugins: vec![("camera".into(), true), ("mic".into(), false)], sources, stands,
                          selected: "a".into(), problems: vec![], saved: vec![], applied: vec![], packet_makers: vec![], frozen: vec![],
                          keyframes: vec![], later: vec![], workers: vec![], cameras: 4, slots_asked: vec![], setting_up: false, no_camera: false, camera_asked: vec![], steps: vec![], failed: vec![], unplugged: vec![], stand_in: None, opening: None, told: vec![] };
        (StreamFlow::new(), host)
    }

    use std::sync::atomic::{AtomicU32, Ordering};

    /// What Browser camera offers, around the real PluginKind.
    struct Offered {
        ready: bool,
        prepared: AtomicU32,
        crashes: std::sync::atomic::AtomicBool,
    }

    impl telescope_core::source::StreamSource for Offered {
        fn id(&self) -> String {
            "browser:".into()
        }
        fn name(&self) -> String {
            "Browser camera".into()
        }
        fn url(&self) -> String {
            "browser:".into()
        }
        fn prepare(&self, _interactive: bool) -> bool {
            self.prepared.fetch_add(1, Ordering::SeqCst);
            assert!(!self.crashes.load(Ordering::SeqCst), "broken");
            self.ready
        }
        fn open_feed(&self) -> Result<(telescope_core::media::Codec, Box<dyn telescope_core::media::VideoFeed>), String> {
            Err("no feed in tests".into())
        }
        fn control_client(&self) -> Option<Box<dyn telescope_core::source::ControlClient>> {
            None
        }
        fn fps(&self) -> u32 {
            24
        }
    }

    fn offer(host: &mut Host, ready: bool) -> std::sync::Arc<Offered> {
        let offered = std::sync::Arc::new(Offered { ready, prepared: AtomicU32::new(0), crashes: Default::default() });
        let source: std::sync::Arc<dyn telescope_core::source::StreamSource> = offered.clone();
        let kind = crate::sources::PluginKind::new(std::sync::Arc::new(std::sync::Mutex::new(source)), None);
        host.sources.insert("browser:".into(), Source::new(Some("browser:".into()), Box::new(kind)));
        host.select_device(Some("browser:"));
        offered
    }

    /// Another source that needs no waking, a browser that joined say.
    fn stand(host: &mut Host, id: &str) {
        let stand = Rc::new(Stand { id: id.into(), wakes: false, woken: Cell::new(false), cancelled: Cell::new(false), refuse: Cell::new(false) });
        host.sources.insert(id.to_string(), Source::new(Some(id.into()), Box::new(stand.clone())));
        host.stands.insert(id.to_string(), stand);
    }

    fn hooks(host: &Host) -> Vec<String> {
        let out = host.log.borrow().iter()
            .filter(|e| !(e.starts_with("stream") || e.starts_with("device") || e.starts_with("idle") || e.starts_with("camera_on")))
            .cloned().collect();
        host.log.borrow_mut().clear();
        out
    }

    fn logged(host: &Host, what: &str) -> bool {
        host.log.borrow().iter().any(|e| e == what)
    }

    fn ids(v: &[SourceRef]) -> Vec<&str> {
        v.iter().map(|s| s.id_str()).collect()
    }

    fn is(a: &Option<SourceRef>, id: &str) -> bool {
        a.as_ref().is_some_and(|s| s.id_str() == id)
    }

    #[test]
    fn a_plugins_source_streams_without_waking_a_phone() {
        let (mut flow, mut host) = setup();
        let offered = offer(&mut host, true);
        flow.start(&mut host, true, None);
        assert_eq!(ids(&flow.sessions.streams), ["browser:"]);
        assert_eq!(offered.prepared.load(Ordering::SeqCst), 1);
        assert!(!flow.sessions.waking && host.worker("browser:").live.get());
        assert_eq!(host.sources["browser:"].kind.stream_params(), (None, None, 24));
        assert!(logged(&host, "stream_started browser:"));
        assert!(hooks(&host).contains(&"camera on_stream_start".to_string()));
        let worker = host.worker("browser:");
        flow.stop_stream(&mut host, None);
        assert!(flow.sessions.streams.is_empty() && worker.stopped.get());
    }

    #[test]
    fn a_source_that_isnt_ready_builds_nothing() {
        let (mut flow, mut host) = setup();
        let offered = offer(&mut host, true);
        offered.crashes.store(true, Ordering::SeqCst);
        flow.start(&mut host, true, None);
        assert_eq!(host.problems, ["Couldn't start streaming"]);
        assert!(!flow.sessions.preparing && flow.sessions.streams.is_empty(), "the start ended like one that said no");
        host.problems.clear();
        let offered = offer(&mut host, false);
        flow.start(&mut host, true, None);
        assert_eq!(offered.prepared.load(Ordering::SeqCst), 1);
        assert!(flow.sessions.streams.is_empty() && host.workers.is_empty());
        assert!(logged(&host, "stream_start_failed"));
    }

    #[test]
    fn a_browser_takes_the_waiting_tile_over_next_to_a_phone() {
        let (mut flow, mut host) = setup();
        stand(&mut host, "browser:pixel");
        flow.start(&mut host, true, None);
        host.stands["b"].refuse.set(true); // Browser camera, waiting for one to join
        flow.add_stream(&mut host, "b");
        assert!(is(&flow.sessions.pending, "b") && is(&flow.sessions.focus, "b"));
        // As the plugin does it: the browser starts, then the wait ends
        flow.add_stream(&mut host, "browser:pixel");
        flow.stop_stream(&mut host, Some("b"));
        assert_eq!(ids(&flow.sessions.streams), ["a", "browser:pixel"]);
        assert!(flow.sessions.pending.is_none() && is(&flow.sessions.focus, "browser:pixel"));
    }

    #[test]
    fn a_waiting_camera_that_starts_streaming_keeps_its_tile_as_the_stream() {
        let (mut flow, mut host) = setup();
        flow.start(&mut host, true, None);
        host.stands["b"].refuse.set(true); // nothing is connected to it yet
        flow.add_stream(&mut host, "b");
        assert!(is(&flow.sessions.pending, "b"));
        host.stands["b"].refuse.set(false);
        flow.add_stream(&mut host, "b");
        assert_eq!(ids(&flow.sessions.streams), ["a", "b"]);
        assert!(flow.sessions.pending.is_none());
        flow.stop_stream(&mut host, Some("b"));
        assert_eq!(ids(&flow.sessions.streams), ["a"], "stopping it stops the stream");
    }

    #[test]
    fn every_browser_that_joined_during_a_phone_start_streams_after_it() {
        let (mut flow, mut host) = setup();
        stand(&mut host, "browser:one");
        stand(&mut host, "browser:two");
        flow.start(&mut host, true, None);
        flow.add_stream(&mut host, "phone");
        let phone = host.sources["phone"].clone();
        flow.add_stream(&mut host, "browser:one");
        assert_eq!(ids(&flow.sessions.streams), ["a"], "they wait for the phone");
        flow.wake_done(&mut host, &phone, true, "");
        // The plugin hears streams_changed and lets the next one in
        flow.add_stream(&mut host, "browser:one");
        flow.add_stream(&mut host, "browser:two");
        assert_eq!(ids(&flow.sessions.streams), ["a", "phone", "browser:one", "browser:two"]);
    }

    #[test]
    fn a_browser_that_joins_while_the_extra_cameras_are_set_up_streams_after() {
        let (mut flow, mut host) = setup();
        host.cameras = 1;
        flow.start(&mut host, true, None);
        flow.add_stream(&mut host, "b");
        stand(&mut host, "browser:late");
        flow.add_stream(&mut host, "browser:late");
        assert_eq!(host.slots_asked, ["b", "browser:late"]);
        assert_eq!(ids(&flow.sessions.streams), ["a"]);
        host.cameras = 4;
        let waiting = std::mem::take(&mut host.slots_asked);
        flow.slots_ready(&mut host, waiting);
        assert_eq!(ids(&flow.sessions.streams), ["a", "b", "browser:late"]);
    }

    #[test]
    fn a_source_that_needs_no_waking_starts_right_away() {
        let (mut flow, mut host) = setup();
        flow.start(&mut host, true, None);
        assert_eq!(ids(&flow.sessions.streams), ["a"]);
        assert!(is(&flow.sessions.focus, "a") && is(&flow.sessions.main, "a"));
        assert!(host.worker("a").live.get() && host.sources["a"].slot() == 0);
        assert!(logged(&host, "stream_started http://a/"));
        assert_eq!(hooks(&host), ["camera on_stream_start_began", "mic on_stream_start_began", "camera on_stream_starting",
                                  "mic on_stream_starting", "camera on_stream_start", "mic on_stream_start"]);
    }

    #[test]
    fn a_phone_wakes_first_and_a_failed_wake_says_so() {
        let (mut flow, mut host) = setup();
        host.select_device(Some("phone"));
        flow.start(&mut host, true, None);
        assert!(logged(&host, "stream_start_began") && flow.sessions.waking, "the start is announced while the phone is still waking");
        // Plugins are called, not just told on the bus, before the wake begins: the log has the call ahead of the wake
        assert!(hooks(&host).contains(&"camera on_stream_start_began".to_string()));
        let phone = host.sources["phone"].clone();
        assert!(host.stands["phone"].woken.get() && flow.sessions.waking && is(&flow.sessions.wake_source, "phone"));
        assert!(flow.sessions.streams.is_empty());
        flow.wake_done(&mut host, &phone, false, "The phone didn't answer");
        assert!(!flow.sessions.waking && host.problems == ["Couldn't start the phone's camera"]);
        assert!(logged(&host, "stream_start_failed") && flow.sessions.streams.is_empty());
        flow.start(&mut host, true, None);
        flow.wake_done(&mut host, &phone, true, "");
        assert_eq!(ids(&flow.sessions.streams), ["phone"]);
    }

    #[test]
    fn a_call_sees_the_start_someone_asked_for_step_by_step_and_never_one_a_stream_makes_by_itself() {
        let (mut flow, mut host) = setup();
        host.select_device(Some("phone"));
        flow.start(&mut host, true, None);
        let phone = host.sources["phone"].clone();
        flow.camera_opens(&mut host, &phone);
        flow.wake_done(&mut host, &phone, true, "");
        assert_eq!(std::mem::take(&mut host.steps), [(0, 1), (0, 2), (0, 3)]);
        flow.reconnect_stream(&mut host, Some("phone"));
        flow.wake_done(&mut host, &phone, true, "");
        assert!(host.steps.iter().all(|s| s.1 == 0), "a reconnect played it again: {:?}", host.steps);
    }

    #[test]
    fn a_start_that_comes_to_nothing_or_is_stopped_is_taken_down_in_the_call() {
        let (mut flow, mut host) = setup();
        host.select_device(Some("phone"));
        let phone = host.sources["phone"].clone();
        flow.start(&mut host, true, None);
        flow.wake_done(&mut host, &phone, false, "The phone didn't answer");
        assert_eq!(std::mem::take(&mut host.steps), [(0, 1), (0, 0)]);
        flow.start(&mut host, true, None);
        flow.stop(&mut host, false, None, true);
        assert_eq!(host.steps, [(0, 1), (0, 0)]);
    }

    #[test]
    fn stop_takes_down_the_start_of_a_phone_that_never_answers_and_none_that_waited_begins() {
        let (mut flow, mut host) = setup();
        host.select_device(Some("phone"));
        flow.start(&mut host, true, None);
        flow.add_stream(&mut host, "b");
        assert_eq!(host.steps, [(0, 1)], "the second one waits for the first");
        flow.stop_all(&mut host, true);
        assert_eq!(host.steps, [(0, 1), (0, 0)]);
        flow.after_start(&mut host);
        assert_eq!(host.steps, [(0, 1), (0, 0)], "one that waited began after Stop");
    }

    fn two_streams(flow: &mut StreamFlow, host: &mut Host) {
        flow.start(host, true, None);
        flow.add_stream(host, "b");
        host.log.borrow_mut().clear();
        host.saved.clear();
        host.applied.clear();
    }

    #[test]
    fn a_second_stream_gets_its_own_camera_and_the_panels() {
        let (mut flow, mut host) = setup();
        flow.start(&mut host, true, None);
        host.log.borrow_mut().clear();
        flow.add_stream(&mut host, "b");
        assert_eq!(ids(&flow.sessions.streams), ["a", "b"]);
        assert!(is(&flow.sessions.focus, "b") && is(&flow.sessions.main, "a"));
        assert_eq!(host.sources["b"].slot(), 1);
        assert_eq!(*flow.slot_memory.borrow(), BTreeMap::from([("b".to_string(), 1)]));
        assert!(!host.worker("a").live.get() && host.worker("b").live.get());
        assert!(logged(&host, "camera on_focus_lost") && !logged(&host, "mic on_focus_lost"));
        assert!(logged(&host, "camera on_stream_start") && !logged(&host, "mic on_stream_start")); // the mic stays on a
    }

    #[test]
    fn clicking_a_tile_moves_the_panels_and_not_the_mic() {
        let (mut flow, mut host) = setup();
        two_streams(&mut flow, &mut host);
        flow.focus_stream(&mut host, "a");
        assert!(is(&flow.sessions.focus, "a") && is(&flow.sessions.main, "a"));
        assert_eq!(hooks(&host), ["camera on_focus_lost", "camera on_focus_gained"]);
        assert_eq!(host.saved, [("b".to_string(), vec!["camera".to_string()])]);
        assert_eq!(host.applied, [("a".to_string(), vec!["camera".to_string()])]);
        assert!(host.worker("a").live.get() && !host.worker("b").live.get());
        assert_eq!(ids(&flow.sessions.streams), ["a", "b"]); // nothing stopped
    }

    #[test]
    fn stopping_the_shown_stream_moves_the_panels_to_one_left() {
        let (mut flow, mut host) = setup();
        two_streams(&mut flow, &mut host);
        let worker = host.worker("b");
        flow.stop_stream(&mut host, None);
        assert!(worker.stopped.get() && ids(&flow.sessions.streams) == ["a"] && is(&flow.sessions.focus, "a"));
        assert!(!logged(&host, "stream_stopped")); // a still streams
        assert_eq!(hooks(&host), ["camera on_stream_stop", "camera on_focus_gained"]);
    }

    #[test]
    fn a_camera_picked_in_place_of_the_shown_one_takes_its_virtual_camera() {
        let (mut flow, mut host) = setup();
        two_streams(&mut flow, &mut host);
        flow.focus_stream(&mut host, "a");
        flow.slot_memory.borrow_mut().insert("phone".into(), 3); // where it went last time
        let phone = host.sources["phone"].clone();
        assert!(flow.pick_source(&mut host, Some("phone")));
        flow.wake_done(&mut host, &phone, true, "");
        assert_eq!(ids(&flow.sessions.streams), ["b", "phone"]);
        assert_eq!(phone.slot(), 0, "the one the call watches, where a was");
        assert!(is(&flow.sessions.focus, "phone"));
    }

    #[test]
    fn picking_another_camera_while_a_second_one_starts_leaves_the_first_streaming() {
        let (mut flow, mut host) = setup();
        flow.start(&mut host, true, None);
        let worker = host.worker("a");
        flow.add_stream(&mut host, "phone");
        assert!(flow.sessions.is_waking(Some("phone")));
        assert!(flow.pick_source(&mut host, Some("phone")), "the one starting already");
        assert!(flow.sessions.is_waking(Some("phone")));
        assert!(flow.pick_source(&mut host, Some("b")));
        assert!(!worker.stopped.get() && !flow.sessions.waking);
        assert_eq!(ids(&flow.sessions.streams), ["a", "b"]);
        assert!(is(&flow.sessions.focus, "b"));
    }

    #[test]
    fn a_live_camera_picked_while_another_one_starts_is_shown_once_that_start_is_through() {
        for (pick, came) in [(true, true), (true, false), (false, true)] {
            let (mut flow, mut host) = setup();
            two_streams(&mut flow, &mut host);
            flow.add_stream(&mut host, "phone");
            assert!(flow.sessions.is_waking(Some("phone")));
            if pick {
                assert!(flow.pick_source(&mut host, Some("b")));
            } else {
                flow.focus_stream(&mut host, "b"); // its tile
            }
            assert!(is(&flow.sessions.focus, "phone"), "it starts with the panels' settings");
            let phone = host.sources["phone"].clone();
            flow.wake_done(&mut host, &phone, came, "");
            go_on(&mut flow, &mut host);
            assert!(is(&flow.sessions.focus, "b"));
            assert_eq!(flow.sessions.streams.len(), 2 + usize::from(came));
            flow.focus_stream(&mut host, "a");
            go_on(&mut flow, &mut host);
            assert!(is(&flow.sessions.focus, "a"), "only that once");
        }
    }

    #[test]
    fn a_camera_picked_after_that_replaces_the_one_starting_and_stays_shown() {
        let (mut flow, mut host) = setup();
        flow.start(&mut host, true, None);
        flow.add_stream(&mut host, "phone");
        flow.focus_stream(&mut host, "a");
        assert!(flow.pick_source(&mut host, Some("b")));
        go_on(&mut flow, &mut host);
        assert!(is(&flow.sessions.focus, "b"));
    }

    #[test]
    fn picking_another_camera_while_a_second_one_waits_to_join_leaves_the_first_streaming() {
        let (mut flow, mut host) = setup();
        flow.start(&mut host, true, None);
        let worker = host.worker("a");
        host.stands["b"].refuse.set(true);
        flow.add_stream(&mut host, "b");
        assert!(is(&flow.sessions.pending, "b"));
        host.saved.clear();
        let phone = host.sources["phone"].clone();
        assert!(flow.pick_source(&mut host, Some("phone")));
        flow.wake_done(&mut host, &phone, true, "");
        assert!(!worker.stopped.get() && flow.sessions.pending.is_none() && host.stands["b"].cancelled.get());
        assert_eq!(ids(&flow.sessions.streams), ["a", "phone"]);
        assert_eq!(host.saved, [("b".to_string(), vec!["camera".to_string()])], "what was set up while it waited");
    }

    #[test]
    fn the_only_stream_is_left_to_connection_when_another_is_picked() {
        let (mut flow, mut host) = setup();
        assert!(!flow.pick_source(&mut host, Some("b")));
        flow.start(&mut host, true, None);
        assert!(!flow.pick_source(&mut host, Some("b")));
        assert_eq!(ids(&flow.sessions.streams), ["a"]);
    }

    #[test]
    fn the_mic_gets_the_settings_of_a_camera_still_starting_when_the_last_other_one_stops() {
        let (mut flow, mut host) = setup();
        flow.start(&mut host, true, None);
        flow.add_stream(&mut host, "phone");
        host.saved.clear();
        host.applied.clear();
        flow.stop_stream(&mut host, Some("a"));
        assert_eq!(host.saved, [("a".to_string(), vec!["mic".to_string()])]);
        assert_eq!(host.applied, [("phone".to_string(), vec!["mic".to_string()])]);
        let phone = host.sources["phone"].clone();
        flow.wake_done(&mut host, &phone, true, "");
        assert!(is(&flow.sessions.main, "phone") && ids(&flow.sessions.streams) == ["phone"]);
    }

    #[test]
    fn stopping_the_mics_stream_moves_the_mic_to_the_next() {
        let (mut flow, mut host) = setup();
        two_streams(&mut flow, &mut host);
        flow.stop_stream(&mut host, Some("a"));
        assert!(ids(&flow.sessions.streams) == ["b"] && is(&flow.sessions.main, "b") && is(&flow.sessions.focus, "b"));
        assert_eq!(hooks(&host), ["mic on_stream_stop", "mic on_focus_gained"]);
        assert_eq!(host.applied, [("b".to_string(), vec!["mic".to_string()])]);
    }

    #[test]
    fn a_restart_of_the_mics_stream_keeps_the_mic_waiting_for_it() {
        let (mut flow, mut host) = setup();
        two_streams(&mut flow, &mut host);
        let a = host.sources["a"].clone();
        flow.stop_for_restart(&mut host, Some(a.clone()));
        assert!(is(&flow.sessions.main, "a") && ids(&flow.sessions.streams) == ["b"]); // the mic waits for a
        assert_eq!(hooks(&host), ["mic on_stream_stop"]);
        flow.start(&mut host, true, Some(a.clone()));
        assert!(is(&flow.sessions.main, "a") && a.slot() == 0); // back on its own camera
        assert!(hooks(&host).contains(&"mic on_stream_start".to_string()));
    }

    #[test]
    fn making_another_stream_main_moves_only_the_mic() {
        let (mut flow, mut host) = setup();
        two_streams(&mut flow, &mut host);
        assert!(flow.make_main(&mut host, "b") && is(&flow.sessions.main, "b"));
        assert_eq!(hooks(&host), ["mic on_focus_lost", "mic on_focus_gained"]);
        assert_eq!(host.saved, [("a".to_string(), vec!["mic".to_string()])]);
        assert_eq!(host.applied, [("b".to_string(), vec!["mic".to_string()])]);
        assert!(!flow.make_main(&mut host, "nope"));
    }

    #[test]
    fn stop_all_stops_everything_and_puts_the_mic_settings_back() {
        let (mut flow, mut host) = setup();
        two_streams(&mut flow, &mut host);
        flow.stop_all(&mut host, true);
        assert!(flow.sessions.streams.is_empty() && flow.sessions.focus.is_none() && flow.sessions.main.is_none());
        assert!(logged(&host, "stream_stopped"));
        assert_eq!(host.saved.last().unwrap(), &("a".to_string(), vec!["mic".to_string()]));
        assert_eq!(host.applied.last().unwrap(), &("b".to_string(), vec!["mic".to_string()])); // idle, the panels show b
    }

    #[test]
    fn a_camera_that_isnt_ready_ends_the_start_before_the_source_is_asked() {
        let (mut flow, mut host) = setup();
        host.no_camera = true;
        flow.start(&mut host, false, None);
        assert_eq!(host.camera_asked, [(false, Some("a".to_string()))]);
        assert!(flow.sessions.streams.is_empty() && !flow.sessions.preparing);
        assert!(logged(&host, "stream_start_failed"));
    }

    #[test]
    fn a_pending_source_can_be_cancelled_from_its_tile() {
        let (mut flow, mut host) = setup();
        flow.start(&mut host, true, None);
        host.stands["b"].refuse.set(true);
        flow.add_stream(&mut host, "b");
        assert!(is(&flow.sessions.pending, "b") && is(&flow.sessions.focus, "b"));
        flow.stop_stream(&mut host, Some("b"));
        assert!(flow.sessions.pending.is_none() && host.stands["b"].cancelled.get() && is(&flow.sessions.focus, "a"));
    }

    #[test]
    fn packet_steps_follow_the_panels_and_the_stream_left_gets_a_keyframe() {
        let (mut flow, mut host) = setup();
        host.packet_makers = vec!["fun".into()];
        two_streams(&mut flow, &mut host);
        assert!(!host.worker("b").packets.borrow().is_empty() && host.worker("a").packets.borrow().is_empty());
        assert_eq!(host.keyframes, ["a"]); // the panels moved to the new stream, which started with one anyway
        host.keyframes.clear();
        let a = host.sources["a"].clone();
        flow.move_focus(&mut host, &a);
        assert!(!host.worker("a").packets.borrow().is_empty() && host.worker("b").packets.borrow().is_empty());
        assert_eq!(host.keyframes, ["b", "a"]);
    }

    #[test]
    fn turning_the_camera_off_by_hand_takes_it_out_of_the_rules_hands() {
        let (mut flow, mut host) = setup();
        let source = flow.active_source(&mut host);
        (source.state.borrow_mut().camera_off, source.state.borrow_mut().camera_off_auto) = (true, true);
        flow.set_camera_on(&mut host, false, true);
        assert!(source.state.borrow().camera_off_auto, "the rule again: still the rule's");
        flow.set_camera_on(&mut host, false, false);
        assert!(!source.state.borrow().camera_off_auto);
    }

    #[test]
    fn a_stream_started_mic_only_by_hand_is_remembered_until_the_camera_is_turned_on() {
        let (mut flow, mut host) = setup();
        let source = flow.active_source(&mut host);
        source.state.borrow_mut().camera_off = true;
        flow.start(&mut host, true, None);
        flow.stop(&mut host, true, None, false);
        assert!(source.camera_off() && flow.mic_only.borrow().contains("a"));
        flow.set_camera_on(&mut host, true, true);
        flow.start(&mut host, true, None);
        assert!(!source.camera_off(), "on for whatever asked");
        flow.stop(&mut host, true, None, false);
        assert!(source.camera_off());
        flow.set_camera_on(&mut host, true, false);
        assert!(flow.mic_only.borrow().is_empty());
    }

    #[test]
    fn a_stream_left_behind_keeps_its_own_settings_not_the_next_phones() {
        let (mut flow, mut host) = setup();
        two_streams(&mut flow, &mut host);
        host.frozen.clear();
        let applied = host.applied.len();
        let a = host.sources["a"].clone();
        flow.move_focus(&mut host, &a);
        // pipeline(live=False) before a's profile reaches the plugins, or b would stream on with a's name tag and sheet
        assert_eq!(host.frozen, [("b".to_string(), applied)]);
        assert_eq!(host.applied.last().map(|(id, _)| id.as_str()), Some("a"));
    }

    /// The grid with these sources on these virtual cameras.
    fn fill(flow: &StreamFlow, cameras: &[(&str, u32)]) {
        for (id, output) in cameras {
            flow.grid.borrow_mut().put(id, *output);
        }
    }

    /// What the window does once a start under way is through.
    fn go_on(flow: &mut StreamFlow, host: &mut Host) {
        while !std::mem::take(&mut host.later).is_empty() {
            flow.after_start(host);
        }
    }

    fn slots(flow: &StreamFlow) -> Vec<(&str, u32)> {
        flow.sessions.streams.iter().map(|s| (s.id_str(), s.slot())).collect()
    }

    #[test]
    fn start_starts_every_camera_in_the_grid_on_its_own_virtual_camera() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 2), ("b", 0), ("phone", 1)]);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 2), ("b", 0)], "the picked one first, and the phone still wakes");
        let phone = host.sources["phone"].clone();
        flow.wake_done(&mut host, &phone, true, "");
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 2), ("b", 0), ("phone", 1)]);
        assert!(is(&flow.sessions.focus, "a") && is(&flow.sessions.main, "a"), "the panels are back where they were, and the mic never left");
        flow.stop_all(&mut host, true);
        assert_eq!((flow.sessions.streams.len(), flow.grid.borrow().len()), (0, 3), "stopping takes nothing out of the grid");
    }

    #[test]
    fn cameras_started_while_their_virtual_cameras_are_set_up_go_once_those_are_there() {
        let (mut flow, mut host) = setup();
        stand(&mut host, "c");
        fill(&flow, &[("a", 0), ("b", 1), ("c", 2)]);
        (host.selected, host.cameras, host.setting_up) = ("b".into(), 1, true);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0)]);
        assert!(host.failed.is_empty(), "nothing went wrong: {:?}", host.failed);
        (host.cameras, host.setting_up) = (4, false);
        flow.slots_ready(&mut host, Vec::new());
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0), ("b", 1), ("c", 2)]);
    }

    #[test]
    fn stopping_while_virtual_cameras_are_set_up_starts_nothing_later() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("b", 1)]);
        (host.cameras, host.setting_up) = (1, true);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        flow.stop_all(&mut host, true);
        (host.cameras, host.setting_up) = (4, false);
        flow.slots_ready(&mut host, Vec::new());
        go_on(&mut flow, &mut host);
        assert!(flow.sessions.streams.is_empty(), "it was stopped");
    }

    #[test]
    fn a_virtual_camera_set_up_later_ends_what_said_it_isnt() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("b", 1)]);
        host.cameras = 1;
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(host.failed, ["b"]);
        host.cameras = 4;
        flow.slots_ready(&mut host, Vec::new());
        go_on(&mut flow, &mut host);
        assert!(host.failed.is_empty());
        assert_eq!(slots(&flow), [("a", 0)], "but it doesn't start by itself long after");
    }

    #[test]
    fn a_virtual_camera_set_up_after_a_stop_ends_what_said_it_isnt_too() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("b", 1)]);
        host.cameras = 1;
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        flow.stop_all(&mut host, true);
        assert_eq!(host.failed, ["b"]);
        host.cameras = 4;
        flow.slots_ready(&mut host, vec!["b".into()]);
        go_on(&mut flow, &mut host);
        assert!(host.failed.is_empty());
    }

    #[test]
    fn a_camera_that_cant_start_doesnt_keep_the_others_from_it() {
        let (mut flow, mut host) = setup();
        stand(&mut host, "c");
        fill(&flow, &[("phone", 0), ("a", 1), ("b", 2), ("c", 3)]);
        host.selected = "phone".into();
        host.unplugged.push("a".into());
        host.cameras = 3;
        flow.start_all(&mut host, true);
        let phone = host.sources["phone"].clone();
        flow.wake_done(&mut host, &phone, false, "away");
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("b", 2)]);
        assert_eq!(host.failed, ["phone", "a", "c"], "away, unplugged and with no virtual camera yet");
        assert!(host.slots_asked.is_empty(), "a start never asks for a password");
        assert!(is(&flow.sessions.focus, "b"));
    }

    #[test]
    fn the_source_shown_in_place_of_the_picked_one_starts_only_when_none_of_the_grid_does() {
        for away in [true, false] {
            let (mut flow, mut host) = setup();
            fill(&flow, &[("a", 1), ("phone", 0)]);
            host.unplugged.push("a".into());
            (host.selected, host.stand_in) = ("b".into(), Some("b".into()));
            flow.start_all(&mut host, true);
            assert!(flow.sessions.streams.is_empty(), "the phone has its turn first");
            let phone = host.sources["phone"].clone();
            flow.wake_done(&mut host, &phone, !away, "away");
            go_on(&mut flow, &mut host);
            assert_eq!(slots(&flow), [(if away { "b" } else { "phone" }, 0)]);
            assert!(!flow.grid.borrow().holds("b"));
        }
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("c", 1)]);
        host.unplugged.extend(["a".into(), "c".into()]);
        (host.selected, host.stand_in) = ("b".into(), Some("b".into()));
        flow.start_all(&mut host, false);
        go_on(&mut flow, &mut host);
        assert!(flow.sessions.streams.is_empty(), "not when nobody pressed Start");
    }

    #[test]
    fn with_none_started_the_picker_is_back_on_what_it_showed() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("phone", 1)]);
        host.stands["a"].refuse.set(true);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(host.selected, "phone");
        let phone = host.sources["phone"].clone();
        flow.wake_done(&mut host, &phone, false, "away");
        go_on(&mut flow, &mut host);
        assert_eq!((host.selected.as_str(), flow.sessions.streams.len()), ("a", 0));
    }

    #[test]
    fn stop_ends_a_start_of_several_with_the_rest_never_started() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("phone", 0), ("a", 1), ("b", 2)]);
        host.selected = "phone".into();
        flow.start_all(&mut host, true);
        flow.stop_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert!(flow.sessions.streams.is_empty() && !flow.sessions.waking);
    }

    #[test]
    fn a_virtual_camera_that_isnt_ready_ends_the_start_of_all_and_trying_again_is_for_all() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("b", 1)]);
        host.no_camera = true;
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(host.camera_asked.len(), 1, "one question, not one for each camera");
        assert!(flow.again_all);
    }

    #[test]
    fn with_one_camera_start_is_the_picked_one_on_the_grids_virtual_camera() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 2)]);
        flow.start_all(&mut host, true);
        assert_eq!(slots(&flow), [("a", 2)]);
        flow.add_stream(&mut host, "b");
        assert_eq!(slots(&flow), [("a", 2), ("b", 0)], "one that joins takes the first free one");
    }

    #[test]
    fn one_that_joins_spares_the_places_of_cameras_that_dont_run() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("phone", 1)]);
        flow.start(&mut host, true, None);
        flow.slot_memory.borrow_mut().insert("b".into(), 1);
        flow.add_stream(&mut host, "b");
        assert_eq!(slots(&flow), [("a", 0), ("b", 2)]);
    }

    #[test]
    fn picking_a_camera_of_the_grid_that_isnt_running_starts_it_next_to_the_others() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("b", 3)]);
        flow.start(&mut host, true, None);
        assert!(flow.pick_source(&mut host, Some("b")));
        assert_eq!(slots(&flow), [("a", 0), ("b", 3)]);
    }

    #[test]
    fn picking_another_source_takes_the_shown_ones_place_in_the_grid_too() {
        let (mut flow, mut host) = setup();
        stand(&mut host, "c");
        fill(&flow, &[("a", 0), ("b", 1)]);
        flow.start(&mut host, true, None);
        assert!(flow.pick_source(&mut host, Some("c")), "one runs, but the grid has more");
        assert_eq!(slots(&flow), [("c", 0)]);
        assert_eq!((flow.grid.borrow().sources(), host.selected.as_str()), (vec!["c".to_string(), "b".into()], "c"));
    }

    #[test]
    fn one_whose_turn_never_came_goes_where_it_is_moved_after_that() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("phone", 1)]);
        flow.start(&mut host, true, None);
        go_on(&mut flow, &mut host);
        flow.start_next_to(&mut host, "phone");
        let a = host.sources["a"].clone();
        flow.grid.borrow_mut().put("b", 0);
        flow.replace(&mut host, &a, "b", 0);
        flow.stop_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert!(flow.sessions.streams.is_empty());
        flow.swap_slots(&mut host, 0, 2);
        let b = host.sources["b"].clone();
        flow.start(&mut host, true, Some(b));
        assert_eq!(slots(&flow), [("b", 2)]);
    }

    #[test]
    fn swapping_moves_the_running_ones_without_a_new_start() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("b", 1)]);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        let workers = host.workers.len();
        host.log.borrow_mut().clear();
        flow.swap_slots(&mut host, 0, 1);
        assert!(host.log.borrow().iter().filter(|l| l.starts_with("idle_outputs")).all(|l| l == "idle_outputs [2, 3]"), "the wait screen gets neither: {:?}", host.log.borrow());
        assert_eq!(slots(&flow), [("a", 1), ("b", 0)]);
        assert_eq!((host.worker("a").moved.get(), host.worker("b").moved.get()), (Some(1), Some(0)));
        assert!(!host.worker("a").parked.get() && !host.worker("b").parked.get());
        flow.swap_slots(&mut host, 0, 3);
        assert_eq!(slots(&flow), [("a", 1), ("b", 3)], "an empty one is fine too");
        assert_eq!(host.workers.len(), workers, "nothing connected again");
        assert_eq!(flow.grid.borrow().sources(), ["a", "b"]);
    }

    #[test]
    fn one_whose_picture_is_gone_stays_parked_when_it_moves() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0)]);
        flow.start(&mut host, true, None);
        let a = host.sources["a"].clone();
        a.state.borrow_mut().recovering = true;
        flow.park(&mut host, &a);
        flow.swap_slots(&mut host, 0, 2);
        assert!(host.worker("a").parked.get());
        assert_eq!(a.slot(), 2);
    }

    /// a on Telescope and b only in the picture, which is on.
    fn joined() -> (StreamFlow, Host) {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0)]);
        flow.grid.borrow_mut().keep_in_picture("b");
        flow.grid.borrow_mut().set_joined(true, true);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        (flow, host)
    }

    #[test]
    fn a_camera_only_in_the_picture_runs_without_a_virtual_camera_and_asks_for_none() {
        let (flow, host) = joined();
        assert_eq!(slots(&flow), [("a", 0), ("b", MAX_STREAMS)]);
        assert!(host.slots_asked.is_empty() && flow.slot_memory.borrow().is_empty());
    }

    #[test]
    fn plugins_know_the_stream_that_takes_telescope_before_it_has_a_picture() {
        let (flow, host) = joined();
        assert_eq!(host.told.first(), Some(&(Some(("a".to_string(), 0)), 0)), "told with no worker yet");
        assert!(flow.opening.borrow().is_none());
    }

    #[test]
    fn start_with_the_picture_off_starts_the_camera_on_telescope_whichever_was_shown_last() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0)]);
        flow.grid.borrow_mut().keep_in_picture("b");
        host.selected = "b".into();
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!((slots(&flow), host.selected.as_str()), (vec![("a", 0)], "a"));
    }

    #[test]
    fn it_carries_the_picture_once_the_camera_on_telescope_is_gone_and_gives_it_back() {
        let (mut flow, mut host) = joined();
        flow.stop_stream(&mut host, Some("a"));
        assert_eq!(slots(&flow), [("b", 0)]);
        assert_eq!(host.worker("b").moved.get(), Some(0));
        flow.start_next_to(&mut host, "a");
        assert_eq!(slots(&flow), [("b", 0), ("a", MAX_STREAMS)], "the picture stays where it is");
        flow.grid.borrow_mut().set_joined(false, false);
        let worker = host.worker("b");
        flow.settle(&mut host, &["b".into()], &[]);
        assert_eq!(slots(&flow), [("a", 0)], "Telescope shows its own camera again");
        assert!(worker.stopped.get());
    }

    #[test]
    fn a_camera_leaves_its_virtual_camera_and_stays_in_the_picture() {
        let (mut flow, mut host) = joined();
        flow.grid.borrow_mut().put("b", 2);
        flow.settle(&mut host, &[], &[]);
        assert_eq!(slots(&flow), [("a", 0), ("b", 2)]);
        flow.grid.borrow_mut().keep_in_picture("b");
        flow.settle(&mut host, &[], &[]);
        assert_eq!(slots(&flow), [("a", 0), ("b", MAX_STREAMS)]);
        assert_eq!(host.workers.len(), 2, "nothing started again");
    }

    #[test]
    fn a_restart_of_the_camera_on_telescope_keeps_it_there() {
        let (mut flow, mut host) = joined();
        flow.reconnect_stream(&mut host, Some("a"));
        assert_eq!(slots(&flow), [("b", MAX_STREAMS), ("a", 0)]);
    }

    #[test]
    fn the_panels_stay_where_they_are_when_cameras_start_for_the_picture() {
        for picked in [None, Some("b")] {
            let (mut flow, mut host) = setup();
            fill(&flow, &[("a", 0)]);
            flow.start(&mut host, true, None);
            go_on(&mut flow, &mut host);
            for id in ["b", "phone"] {
                flow.grid.borrow_mut().keep_in_picture(id);
            }
            flow.grid.borrow_mut().set_joined(true, true);
            flow.settle(&mut host, &[], &["b".into(), "phone".into()]);
            go_on(&mut flow, &mut host);
            assert!(flow.sessions.is_waking(Some("phone")));
            if let Some(id) = picked {
                flow.focus_stream(&mut host, id);
            }
            let phone = host.sources["phone"].clone();
            flow.wake_done(&mut host, &phone, true, "");
            go_on(&mut flow, &mut host);
            assert_eq!(flow.sessions.streams.len(), 3);
            assert!(is(&flow.sessions.focus, picked.unwrap_or("a")), "{picked:?}");
        }
    }

    #[test]
    fn nothing_goes_out_for_a_picture_that_is_only_being_edited() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 1)]);
        flow.grid.borrow_mut().keep_in_picture("b");
        flow.grid.borrow_mut().set_joined(false, true);
        flow.start(&mut host, true, None);
        flow.settle(&mut host, &[], &["b".into()]);
        assert_eq!(slots(&flow), [("a", 1), ("b", MAX_STREAMS)]);
    }

    /// Four cameras stream to the four virtual cameras and a fifth, `e`, has a place past them.
    fn five() -> (StreamFlow, Host) {
        let (mut flow, mut host) = setup();
        ["c", "d", "e", "f"].iter().for_each(|id| stand(&mut host, id));
        fill(&flow, &[("a", 0), ("b", 1), ("c", 2), ("d", 3), ("e", 4)]);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        (flow, host)
    }

    fn sends(flow: &mut StreamFlow, host: &mut Host, ids: &[&str]) {
        flow.grid.borrow_mut().set_sent(ids.iter().map(|id| id.to_string()).collect());
        flow.follow_uses(host);
        go_on(flow, host);
    }

    #[test]
    fn a_camera_past_the_virtual_ones_runs_only_while_something_shows_it() {
        let (mut flow, mut host) = five();
        assert_eq!(slots(&flow).len(), 4, "Start leaves it out");
        assert!(host.slots_asked.is_empty());
        flow.start_next_to(&mut host, "e");
        assert!(flow.sessions.find(Some("e")).is_none(), "nor does anything else start it");
        sends(&mut flow, &mut host, &["e"]);
        assert_eq!(slots(&flow).last(), Some(&("e", 4)));
        sends(&mut flow, &mut host, &[]);
        assert_eq!(slots(&flow).len(), 4);
        flow.grid.borrow_mut().set_joined(false, true); // the picture's editor opens
        flow.follow_uses(&mut host);
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow).last(), Some(&("e", 4)));
        assert!(host.slots_asked.is_empty(), "and none of it asks for a password");
    }

    #[test]
    fn one_that_joins_by_itself_as_the_fifth_goes_to_the_picture_or_stays_off() {
        let (mut flow, mut host) = five();
        flow.start_next_to(&mut host, "f");
        assert_eq!(slots(&flow).len(), 4);
        flow.grid.borrow_mut().set_joined(true, true);
        flow.start_next_to(&mut host, "f");
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow).last(), Some(&("f", 5)), "the place after the one that's taken");
        assert!(host.slots_asked.is_empty());
        flow.grid.borrow_mut().set_joined(false, false);
        flow.follow_uses(&mut host);
        assert_eq!(slots(&flow).len(), 4, "with the picture off nothing shows it");
    }

    #[test]
    fn only_a_camera_from_the_fifth_on_streams_small_and_it_stays_that_way() {
        assert!(joined().0.small.is_empty(), "the second camera doesn't, though it has no virtual camera");
        let (mut flow, mut host) = five();
        sends(&mut flow, &mut host, &["e"]);
        assert_eq!(flow.small.iter().collect::<Vec<_>>(), ["e"]);
        flow.stop_stream(&mut host, Some("b"));
        flow.reconnect_stream(&mut host, Some("e"));
        assert_eq!(flow.small.len(), 1, "one that comes back keeps its size");
        flow.reconnect_stream(&mut host, Some("a"));
        assert_eq!(flow.small.iter().collect::<Vec<_>>(), ["e"]);
        flow.stop_stream(&mut host, Some("e"));
        assert!(flow.small.is_empty());
    }

    /// Six cameras started while virtual cameras two to four are being set up, with these sent on.
    fn six_during_the_setup(sent: &[&str]) -> (StreamFlow, Host) {
        let (mut flow, mut host) = setup();
        ["c", "d", "e", "f"].iter().for_each(|id| stand(&mut host, id));
        fill(&flow, &[("a", 0), ("b", 1), ("c", 2), ("d", 3), ("e", 4), ("f", 5)]);
        flow.grid.borrow_mut().set_sent(sent.iter().map(|id| id.to_string()).collect());
        (host.cameras, host.setting_up) = (1, true);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        (flow, host)
    }

    fn set_up(flow: &mut StreamFlow, host: &mut Host) {
        (host.cameras, host.setting_up) = (4, false);
        let waiting = std::mem::take(&mut host.slots_asked);
        flow.slots_ready(host, waiting);
        go_on(flow, host);
    }

    #[test]
    fn cameras_past_the_virtual_ones_dont_wait_for_those_to_be_set_up() {
        let (mut flow, mut host) = six_during_the_setup(&["e", "f"]);
        assert_eq!(slots(&flow), [("a", 0), ("e", 4), ("f", 5)]);
        assert_eq!(flow.after_setup, ["b", "c", "d"]);
        assert!(host.failed.is_empty() && host.slots_asked.is_empty() && flow.without_slot.is_empty());
        assert_eq!(flow.small, ["e", "f"].map(String::from).into(), "the ones that wait count too");
        set_up(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0), ("e", 4), ("f", 5), ("b", 1), ("c", 2), ("d", 3)]);

        let (mut flow, mut host) = six_during_the_setup(&["e", "f"]);
        host.setting_up = false;
        flow.slots_refused();
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0), ("e", 4), ("f", 5)], "a no leaves them running");
        assert!(host.failed.is_empty());
    }

    #[test]
    fn a_camera_that_waits_for_the_setup_starts_at_once_where_it_needs_none() {
        let (mut flow, mut host) = six_during_the_setup(&["b", "e"]);
        assert_eq!(slots(&flow), [("a", 0), ("e", 4)]);
        // f is off, and takes the place b waits at
        flow.swap_slots(&mut host, 1, 5);
        flow.settle(&mut host, &[], &["f".into()]);
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0), ("e", 4), ("b", 5)]);
        assert_eq!((flow.after_setup.clone(), host.slots_asked.clone()), (vec!["c".to_string(), "d".into()], vec!["f".to_string()]));
        set_up(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0), ("e", 4), ("b", 5), ("c", 2), ("d", 3), ("f", 1)]);
        assert!(host.failed.is_empty());
    }

    #[test]
    fn a_camera_that_waits_for_the_setup_stays_off_where_nothing_shows_it() {
        let (mut flow, mut host) = six_during_the_setup(&["e"]);
        flow.swap_slots(&mut host, 1, 5);
        flow.settle(&mut host, &["b".into()], &["f".into()]);
        go_on(&mut flow, &mut host);
        // One that asked for the setup itself is no different
        flow.swap_slots(&mut host, 1, 6);
        assert!(host.slots_asked.is_empty(), "f went to a place with nothing to show it");
        set_up(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0), ("e", 4), ("c", 2), ("d", 3)]);
    }

    #[test]
    fn trying_one_camera_again_after_a_start_without_enough_virtual_cameras_starts_them_all() {
        let (mut flow, mut host) = setup();
        ["c", "d"].iter().for_each(|id| stand(&mut host, id));
        fill(&flow, &[("a", 0), ("b", 1), ("c", 2), ("d", 3)]);
        host.cameras = 1;
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!((slots(&flow), host.failed.clone()), (vec![("a", 0)], vec!["b".to_string(), "c".into(), "d".into()]));
        flow.forget_queued(&mut host, "c");
        flow.start_next_to(&mut host, "d");
        assert_eq!(host.slots_asked, ["d"]);
        set_up(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0), ("d", 3), ("b", 1)], "c is gone for good");

        // After a stop nothing is owed
        host.cameras = 1;
        flow.stop_all(&mut host, true);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        flow.stop_all(&mut host, true);
        assert!(flow.without_slot.is_empty());
    }

    #[test]
    fn a_camera_that_had_no_virtual_camera_doesnt_say_so_where_it_needs_none() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 0), ("b", 1)]);
        host.cameras = 1;
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(host.failed, ["b"]);
        flow.swap_slots(&mut host, 1, 4);
        assert!(host.failed.is_empty() && flow.without_slot.is_empty());
    }

    #[test]
    fn with_no_other_camera_for_it_one_past_the_virtual_ones_carries_the_picture_unless_it_is_sent_on() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 4), ("b", 5)]);
        flow.grid.borrow_mut().set_joined(true, true);
        flow.grid.borrow_mut().set_sent(["a".to_string()].into());
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 4), ("b", 0)]);
        assert_eq!(flow.at(5).map(|s| s.id_str().to_string()), Some("b".into()), "its place shows it all the same");
        flow.grid.borrow_mut().set_joined(false, true);
        flow.follow_uses(&mut host);
        assert_eq!(slots(&flow), [("a", 4), ("b", 5)]);
    }

    #[test]
    fn a_camera_that_is_sent_on_already_doesnt_carry_a_picture_that_comes_on() {
        let (mut flow, mut host) = setup();
        stand(&mut host, "c");
        fill(&flow, &[("c", 2)]);
        flow.grid.borrow_mut().keep_in_picture("a");
        flow.grid.borrow_mut().keep_in_picture("b");
        flow.grid.borrow_mut().set_sent(["a".to_string()].into());
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        let carrier = |flow: &StreamFlow| slots(flow).into_iter().find(|(_, slot)| *slot == 0).map(|(id, _)| id.to_string());
        assert_eq!((slots(&flow).len(), carrier(&flow)), (2, None));
        flow.grid.borrow_mut().set_joined(true, true);
        flow.follow_uses(&mut host);
        go_on(&mut flow, &mut host);
        assert_eq!((slots(&flow).len(), carrier(&flow).as_deref()), (3, Some("b")));
        // One that is sent on only once it carries the picture hands that to another
        flow.grid.borrow_mut().set_sent(["b".to_string()].into());
        flow.follow_uses(&mut host);
        assert_eq!(carrier(&flow).as_deref(), Some("a"));
    }

    #[test]
    fn one_past_the_virtual_ones_that_carries_the_picture_still_does_after_a_restart() {
        let (mut flow, mut host) = setup();
        fill(&flow, &[("a", 4), ("b", 5)]);
        flow.grid.borrow_mut().set_joined(true, true);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("a", 0), ("b", 5)]);
        flow.reconnect_stream(&mut host, Some("a"));
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow), [("b", 5), ("a", 0)]);
    }

    #[test]
    fn nine_cameras_run_and_a_tenth_does_not() {
        let (mut flow, mut host) = setup();
        let ids: Vec<String> = (1..=10).map(|n| format!("cam{n}")).collect();
        ids.iter().for_each(|id| stand(&mut host, id));
        ids[..9].iter().enumerate().for_each(|(n, id)| assert!(flow.grid.borrow_mut().put(id, n as u32)));
        flow.grid.borrow_mut().set_joined(true, true);
        flow.start_all(&mut host, true);
        go_on(&mut flow, &mut host);
        assert_eq!(slots(&flow).iter().map(|s| s.1).collect::<Vec<_>>(), (0..9).collect::<Vec<_>>());
        flow.start_next_to(&mut host, "cam10");
        assert_eq!(slots(&flow).len(), 9);
        assert_eq!(flow.small.len(), 5);
        assert_eq!((host.problems.len(), host.failed.as_slice()), (1, ["cam10".to_string()].as_slice()), "it says why");
        flow.start_next_to(&mut host, "cam9");
        assert_eq!(host.problems.len(), 1, "one that streams has nothing to say");
    }
}
