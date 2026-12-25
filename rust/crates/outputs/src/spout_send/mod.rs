//! Spout send, called PipeWire output on Linux: shares a stream's picture with other programs on this computer, the way Telescope's virtual camera does for call apps. On Windows that is a Spout sender
//! (a shared graphics texture programs like OBS list), on Linux a PipeWire video node. The picture is taken in the last frame step, so it is exactly what the virtual camera
//! gets: a stream's own picture, or with Several cameras on, the combined one the stream going to the Telescope camera shows.
//!
//! The step only copies a handle to the picture and leaves it for a thread of the stream's own, so a slow program reading the sender never holds the stream up. The sender is
//! made when the first picture comes and goes when they stop. Pictures leave opaque unless a stream is switched to Transparent: then the steps that cut a person out are
//! asked to (Event::CutOutWantedBy) and the alpha they leave on the frame goes out as the picture's alpha.

#[cfg(target_os = "linux")]
pub mod pipewire;
pub mod pack;
#[cfg(windows)]
pub mod windows;
pub mod worker;

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use telescope_core::event::Event;
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, Touch};
use telescope_core::host::Host;
use telescope_core::i18n::{n_, n_ctx, tr, Fields};
use telescope_core::joined::{StreamSender, SEND, SENDER};
use telescope_core::media::PipelineFrame;
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, StreamInfo, Switched};
use telescope_core::ui::{CardSpec, SlintSource, UiEvent, UiSpec};
use crate::spout_shared::here;
use worker::{Called, Problem, State, Worker};

pub const NAME: &str = "spout_send";
const UI: &str = include_str!("../../ui/spout_send.slint");
/// The words the settings search finds the plugin by.
const SEARCH: &str = n_ctx("search", "pipewire spout obs share send output virtual camera program transparent see-through");
/// Re-reads how the senders are doing for the card.
const T_STATUS: &str = "status";
const STATUS_MS: u64 = 1000;
/// What every sender's name starts with.
const PREFIX: &str = "Telescope";
/// Spout keeps a sender's name in 256 bytes with its end.
const NAME_BYTES: usize = 255;

/// A way to share pictures: one sender at a size.
pub trait Backend: Send + Sync {
    /// A sender called `name` for pictures of this size. Err says why not.
    fn open(&self, name: &str, width: u32, height: u32) -> Result<Box<dyn Sender>, String>;
    /// Whether a sender stays up while no pictures come (a program that bound to it would lose it otherwise), instead of going a few seconds after they stop.
    fn keeps_idle_senders(&self) -> bool {
        false
    }
    /// Whether an open sender can be called something else (Sender::rename) without anyone who reads it losing it.
    fn renames_senders(&self) -> bool {
        false
    }
    /// open with what programs remember the sender by, where that isn't its name.
    fn open_as(&self, _key: &str, name: &str, width: u32, height: u32) -> Result<Box<dyn Sender>, String> {
        self.open(name, width, height)
    }
}

/// What Sender::resize did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resized {
    /// The sender takes the new size where it is.
    Yes,
    /// It can't: it has to be made again.
    Remake,
    /// A reader holds it just now: try again soon.
    Busy,
}

/// One open sender, gone when dropped.
pub trait Sender: Send {
    /// Whether to pack and send the next picture.
    fn wants_frame(&self) -> bool {
        true
    }
    /// Calls the sender this from now on (Backend::renames_senders).
    fn rename(&mut self, _name: &str) {}
    /// Changes the size the sender takes where it is, so whoever reads it stays connected. Remake when it can't and has to be made again, Busy when a reader holds it just now and it can be asked again a moment later (the sender stays as it is).
    fn resize(&mut self, _width: u32, _height: u32) -> Result<Resized, String> {
        Ok(Resized::Remake)
    }
    /// The next picture, B, G, R, A per pixel, top row first, at the size the sender was opened with.
    fn send(&mut self, bgra: &[u8]) -> Result<(), String>;
    /// send for a picture the caller won't keep: the sender may take the buffer and leave another (or an empty one) in its place, which the caller fills with the next picture.
    fn send_buffer(&mut self, bgra: &mut Vec<u8>) -> Result<(), String> {
        self.send(bgra)
    }
}

/// What this system shares pictures through: Spout on Windows, PipeWire on Linux.
pub fn system_backend() -> Option<Arc<dyn Backend>> {
    #[cfg(windows)]
    return windows::backend();
    #[cfg(target_os = "linux")]
    return pipewire::backend();
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// The sender name for a stream called `stream`: "Telescope - Pixel 7", cut at a character boundary to what fits, and with " (2)" and up when another stream already has it.
pub fn sender_name(stream: &str, taken: &[&str]) -> String {
    let clean: String = stream.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    let base = if clean.is_empty() { PREFIX.to_string() } else { format!("{PREFIX} - {clean}") };
    let fit = |text: &str, room: usize| -> String {
        let mut end = text.len().min(room);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].to_string()
    };
    let mut n = 1;
    loop {
        let name = if n == 1 { fit(&base, NAME_BYTES) } else { let tail = format!(" ({n})"); format!("{}{tail}", fit(&base, NAME_BYTES - tail.len())) };
        if !taken.contains(&name.as_str()) {
            return name;
        }
        n += 1;
    }
}

struct Entry {
    /// Tells this entry from an earlier one of the same stream, so a thread that outlives its entry can't write into the next one's state.
    generation: u64,
    /// What the stream is called to the person, kept so the name shows while the stream is stopped.
    stream: String,
    /// The sender's name, and what that was made from: the camera's name or the joined picture's.
    name: String,
    named_after: String,
    /// What programs remember it by: its first name (Backend::open_as).
    key: String,
    /// Whether the cut-out goes out as the picture's alpha, so what is behind the person is see-through.
    transparent: bool,
    worker: Option<Worker>,
}

impl Entry {
    /// What the settings keep: the name and key only where they aren't what the camera's name gives, so the same one is "(2)" next time.
    fn saved(&self) -> Value {
        let plain = sender_name(&self.stream, &[]);
        let mut saved = json!({"name": self.stream});
        if self.transparent {
            saved["transparent"] = true.into();
        }
        if self.name != plain && self.named_after == self.stream {
            saved["sender"] = self.name.clone().into();
        }
        if self.key != plain {
            saved["key"] = self.key.clone().into();
        }
        saved
    }
}

/// What the plugin and the frame steps of every stream share.
pub struct Shared {
    backend: Option<Arc<dyn Backend>>,
    entries: Arc<Mutex<BTreeMap<String, Entry>>>,
    generations: std::sync::atomic::AtomicU64,
    states: Arc<Mutex<BTreeMap<String, State>>>,
    idle: Duration,
    retry: Duration,
}

impl Shared {
    fn new(backend: Option<Arc<dyn Backend>>) -> Arc<Shared> {
        Arc::new(Shared { backend, entries: Arc::default(), generations: std::sync::atomic::AtomicU64::new(1), states: Arc::default(), idle: worker::IDLE, retry: worker::RETRY })
    }

    fn any(&self) -> bool {
        !self.entries.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }

    /// Hands a stream's newest picture to its sender thread, starting one if the last ended.
    fn offer(&self, source: &str, picture: &PipelineFrame, may_go: worker::MayGo) {
        let Some(backend) = self.backend.clone() else { return };
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = entries.get_mut(source) else { return };
        if entry.worker.as_ref().is_some_and(|w| !w.alive()) {
            entry.worker = None;
        }
        if entry.worker.is_none() {
            let (states, live, id, generation) = (self.states.clone(), self.entries.clone(), source.to_string(), entry.generation);
            let tell: Arc<dyn Fn(State) + Send + Sync> = Arc::new(move |state| {
                // Only while its entry is the one that is there now
                let entries = live.lock().unwrap_or_else(|e| e.into_inner());
                if entries.get(&id).is_some_and(|e| e.generation == generation) {
                    states.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), state);
                }
            });
            let keep = backend.keeps_idle_senders();
            entry.worker = Worker::spawn(Called { key: entry.key.clone(), name: entry.name.clone() }, backend, tell, self.idle, self.retry, keep);
        }
        if let Some(worker) = &entry.worker {
            worker.put(picture.clone(), entry.transparent, may_go);
        }
    }

    /// Sets whether a shared stream's cut-out goes out as alpha. Whether that changed anything.
    fn set_transparent(&self, source: &str, on: bool) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match entries.get_mut(source) {
            Some(entry) if entry.transparent != on => {
                entry.transparent = on;
                true
            }
            _ => false,
        }
    }

    fn sources(&self) -> Vec<String> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }

    /// The streams whose senders want their cut-out.
    fn transparent(&self) -> std::collections::BTreeSet<String> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|(_, e)| e.transparent).map(|(id, _)| id.clone()).collect()
    }

    fn has(&self, source: &str) -> bool {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).contains_key(source)
    }

    fn state(&self, source: &str) -> State {
        self.states.lock().unwrap_or_else(|e| e.into_inner()).get(source).cloned().unwrap_or(State::Idle)
    }

    /// Starts or stops sharing a stream. Returns whether anything changed.
    fn set(&self, source: &str, stream: &str, on: bool) -> bool {
        self.set_as(source, stream, on, None, None)
    }

    /// set with the name and the key the sender had, if no other has them now.
    fn set_as(&self, source: &str, stream: &str, on: bool, name: Option<&str>, key: Option<&str>) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if !on {
            let gone = entries.remove(source);
            drop(entries);
            self.states.lock().unwrap_or_else(|e| e.into_inner()).remove(source);
            // The thread is stopped and joined outside the lock the frame steps take
            drop(gone);
            return true;
        }
        if entries.contains_key(source) {
            return false;
        }
        let before = |had: Option<&str>, taken: &[&str]| had.filter(|had| !had.is_empty() && !taken.contains(had)).map_or_else(|| sender_name(stream, taken), String::from);
        let name = before(name, &entries.values().map(|e| e.name.as_str()).collect::<Vec<_>>());
        let key = before(key, &entries.values().map(|e| e.key.as_str()).collect::<Vec<_>>());
        let generation = self.generations.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        entries.insert(source.to_string(), Entry { generation, stream: stream.to_string(), name, named_after: stream.to_string(), key, transparent: false, worker: None });
        true
    }

    /// The stream's camera is called this now, and its picture is the joined one or its own. Whether there's a new name to save.
    fn call(&self, source: &str, camera: &str, joined: bool) -> bool {
        let live = self.backend.as_ref().is_some_and(|b| b.renames_senders());
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        // A reader finds a sender that can't be renamed by its name, so that only follows the camera's, between two streams
        let after = if joined && live { tr("One picture") } else { camera.to_string() };
        let others: Vec<String> = entries.iter().filter(|(id, _)| *id != source).map(|(_, e)| e.name.clone()).collect();
        let Some(entry) = entries.get_mut(source) else { return false };
        let news = entry.stream != camera;
        entry.stream = camera.to_string();
        if entry.named_after != after && (live || !entry.worker.as_ref().is_some_and(Worker::alive)) {
            entry.name = sender_name(&after, &others.iter().map(String::as_str).collect::<Vec<_>>());
            entry.named_after = after;
            if let Some(worker) = &entry.worker {
                worker.rename(&entry.name);
            }
        }
        news
    }

    /// A phone paired again under a new id goes on being shared, under the name its sender had. Whether it was shared.
    fn follow_source(&self, old: &str, new: &str) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(mut entry) = entries.remove(old) else { return false };
        // The thread says how it's doing under the old id, so the next picture starts another
        let worker = entry.worker.take();
        entry.generation = self.generations.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        entries.entry(new.to_string()).or_insert(entry);
        drop(entries);
        self.states.lock().unwrap_or_else(|e| e.into_inner()).remove(old);
        drop(worker);
        true
    }

    fn stop_all(&self) {
        let all = std::mem::take(&mut *self.entries.lock().unwrap_or_else(|e| e.into_inner()));
        self.states.lock().unwrap_or_else(|e| e.into_inner()).clear();
        drop(all);
    }
}

/// Takes each stream's finished picture as it goes out; the sender's own thread reads it from wherever it is.
struct Tap(Arc<Shared>);

impl CpuStep for Tap {
    fn process(&mut self, _frame: &mut Frame, _ctx: &dyn FrameContext) {}

    fn touch(&self, _ctx: &dyn FrameContext) -> Touch {
        Touch::Nothing
    }

    fn idle(&self, _source_id: Option<&str>, _cut_out: bool) -> bool {
        true
    }

    fn finished(&mut self, picture: &PipelineFrame, ctx: &dyn FrameContext) {
        let leave = ctx.leave();
        self.0.offer(ctx.source_id(), picture, Box::new(move || leave.as_ref().is_none_or(telescope_core::media::Leave::ok)));
    }
}

pub struct SpoutSendPlugin {
    shared: Arc<Shared>,
    /// The stream the panels show, which the card's switch is for.
    shown: String,
    stopped: bool,
    config_changed: bool,
    /// The streams the producers of the cut-out have been told to cut out for (Event::CutOutWantedBy), so a change is told once.
    told: std::collections::BTreeSet<String>,
    /// How many looks in a row the shown stream went out without the cut-out it should have.
    solid: u32,
    note: Note,
    /// The streams it shares, as last announced (Event::PicturesUsed).
    used_told: BTreeMap<String, f32>,
}

/// Why the shown stream isn't see-through though it's switched on, for the line under the switch; no text hides it.
#[derive(Default)]
struct Note {
    text: String,
    /// The line's short words and its button, when there's something to press.
    short: String,
    action: String,
    does: Fix,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Fix {
    #[default]
    Nothing,
    SwitchOn,
    Download,
}

/// The plugin that finds people for the cut-out.
const CUTTER: &str = "background";
/// Pictures are solid for a moment after the switch, so the first looks don't count.
const SOLID_LOOKS: u32 = 3;

impl SpoutSendPlugin {
    pub fn new(backend: Option<Arc<dyn Backend>>) -> SpoutSendPlugin {
        SpoutSendPlugin { shared: Shared::new(backend), shown: String::new(), stopped: false, config_changed: false, told: Default::default(), solid: 0, note: Note::default(), used_told: BTreeMap::new() }
    }

    pub fn system() -> SpoutSendPlugin {
        SpoutSendPlugin::new(system_backend())
    }

    /// What a stream is called, when the host knows: the main stream's name, a background stream's, else None.
    fn stream_name(host: &dyn Host, source: &str) -> Option<String> {
        if let Some((id, name)) = host.main_stream() {
            if id == source {
                return Some(name);
            }
        }
        host.background_streams().into_iter().find(|s| s.source_id == source).map(|s| s.name)
    }

    /// Every sender goes by its camera's name as it is now, or the joined picture's while that is what it sends.
    fn follow_names(&self, host: &mut dyn Host) {
        let mut news = false;
        for id in self.shared.sources() {
            if let Some(name) = host.camera_name(&id).filter(|n| !n.trim().is_empty()) {
                news |= self.shared.call(&id, &name, host.carries_picture(&id));
            }
        }
        if news {
            host.schedule_save();
        }
    }

    fn share(&mut self, host: &mut dyn Host, on: bool) {
        let stream = host.camera_name(&self.shown).or_else(|| Self::stream_name(host, &self.shown)).unwrap_or_default();
        if self.shared.set(&self.shown, &stream, on) {
            self.sync_sharing(host);
            host.schedule_save();
            self.tell_cut_outs(host, false);
        }
    }

    fn props(&self) -> Value {
        let entries = self.shared.entries.lock().unwrap_or_else(|e| e.into_inner());
        let entry = entries.get(&self.shown);
        let (kind, text) = match (&self.shared.backend, entry) {
            (None, _) => ("status_warn", tr("Sharing pictures isn't available on this system.")),
            (Some(_), None) => ("status_dim", String::new()),
            (Some(_), Some(entry)) => match self.shared.state(&self.shown) {
                State::Sending(w, h) | State::Solid(w, h) => ("status_ok", tr("Sharing {size} as {name}").field("size", format!("{w} × {h}")).field("name", &entry.name)),
                State::Failed(problem) => ("status_warn", tr(match problem {
                    Problem::Open => n_("The sender couldn't be started. It tries again with the next picture."),
                    Problem::Send => n_("The sender stopped. It tries again with the next picture."),
                    Problem::Format => n_("This picture can't be shared."),
                })),
                State::Idle => ("status_dim", tr("Shares as {name} while this stream runs").field("name", &entry.name)),
            },
        };
        json!({
            "visible": !self.shown.is_empty(), "pipewire": cfg!(target_os = "linux"),
            "checked": entry.is_some(),
            "enabled": self.shared.backend.is_some(),
            "transparent": entry.is_some_and(|e| e.transparent),
            "transparent-shown": entry.is_some(),
            "cut-note": self.note.text, "cut-short": self.note.short, "cut-action": self.note.action,
            "status-text": text, "status-kind": kind,
        })
    }

    /// Tells the steps that cut a person out which streams want it, now and again, since a step that starts later hasn't heard.
    fn tell_cut_outs(&mut self, host: &mut dyn Host, again: bool) {
        let now = self.shared.transparent();
        for id in now.difference(&self.told).cloned().collect::<Vec<_>>() {
            host.emit(Event::CutOutWantedBy { owner: NAME.into(), source_id: id.clone(), on: true });
            host.emit(Event::CutOutWanted { source_id: id, on: true });
        }
        for id in self.told.difference(&now).cloned().collect::<Vec<_>>() {
            host.emit(Event::CutOutWantedBy { owner: NAME.into(), source_id: id.clone(), on: false });
            host.emit(Event::CutOutWanted { source_id: id, on: false });
        }
        if again {
            for id in now.intersection(&self.told).cloned().collect::<Vec<_>>() {
                host.emit(Event::CutOutWantedBy { owner: NAME.into(), source_id: id.clone(), on: true });
                host.emit(Event::CutOutWanted { source_id: id, on: true });
            }
        }
        self.told = now;
    }

    /// Says which streams' pictures other programs can take, now and again (Event::PicturesUsed).
    fn tell_used(&mut self, host: &mut dyn Host, again: bool) {
        let shares: BTreeMap<String, f32> = if self.stopped { BTreeMap::new() } else { self.shared.entries.lock().unwrap_or_else(|e| e.into_inner()).keys().map(|id| (id.clone(), 1.0)).collect() };
        if again || shares != self.used_told {
            self.used_told = shares.clone();
            host.emit(Event::PicturesUsed { owner: NAME.into(), into: String::new(), shares });
        }
    }

    fn note_for(&self, host: &dyn Host) -> Note {
        if !self.shared.transparent().contains(&self.shown) {
            return Note::default();
        }
        // Chroma key makes the cut-out by itself
        if host.shared("chroma_key.keying").and_then(|v| v.as_bool()) != Some(true) {
            if !host.has_plugin(CUTTER) {
                return Note {
                    text: tr("The Background plugin cuts you out of the picture. Until it's on, the background stays. Telescope restarts to switch it on."),
                    short: tr("Background is off"), action: tr("Switch on"), does: Fix::SwitchOn,
                };
            }
            let (text, download) = telescope_core::vision::status_text(true, "", false, &host.vision_state(), &host.vision_pack());
            if !text.is_empty() {
                return if download { Note { text, short: tr("Download required"), action: tr("Download"), does: Fix::Download } } else { Note { text, ..Note::default() } };
            }
        }
        if self.solid >= SOLID_LOOKS {
            return Note { text: tr("An effect or layout fills the background in"), ..Note::default() };
        }
        Note::default()
    }

    fn render(&mut self, host: &mut dyn Host) {
        self.note = self.note_for(&*host);
        host.set_ui_props("card", &self.props());
    }

    fn sync_sharing(&mut self, host: &mut dyn Host) {
        let on = !self.stopped && self.shared.any();
        // Nothing is sent where there is no way to
        let sent = if on && self.shared.backend.is_some() { self.shared.sources() } else { Vec::new() };
        host.sends_streams(&sent);
        host.want_frames(NAME, on);
        self.tell_used(host, false);
        if on {
            host.schedule(STATUS_MS, T_STATUS);
        } else {
            host.cancel_schedule(T_STATUS);
        }
        self.config_changed = false;
        host.refresh_frame_step();
    }

    fn follow(&mut self, host: &mut dyn Host, source: &str) {
        if self.shown != source {
            self.shown = source.to_string();
            self.solid = 0;
            self.render(host);
        }
    }
}

impl Plugin for SpoutSendPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: here(n_("PipeWire output"), n_("Spout send")).into(),
            about: n_("Share a stream's picture with other programs on this computer, such as OBS.").into(),
            when_off: here(n_("Without PipeWire output the PipeWire output card is gone and no picture is shared."),
                           n_("Without Spout send the Spout send card is gone and no picture is shared.")).into(),
            keywords: SEARCH.into(),
            optional: true,
            category: "streaming".into(),
            icon: "arrow_out".into(),
            frame_stage: FrameStage::Final,
            ..PluginInfo::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        // Switched on mid-session, the stream in focus was selected before this plugin heard of it
        if let Some(source) = host.focused_source_id() {
            self.shown = source;
        }
        self.sync_sharing(host);
        self.render(host);
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        self.stopped = true;
        host.want_frames(NAME, false);
        host.sends_streams(&[]);
        host.cancel_schedule(T_STATUS);
        self.shared.stop_all();
        self.tell_used(host, false);
        // The steps that cut a person out stop doing it, and Background goes back from the Blur it was given for this
        for id in std::mem::take(&mut self.told) {
            host.emit(Event::CutOutWantedBy { owner: NAME.into(), source_id: id.clone(), on: false });
            host.emit(Event::CutOutWanted { source_id: id, on: false });
        }
    }

    fn card(&mut self) -> Option<CardSpec> {
        Some(CardSpec { ui: UiSpec { source: SlintSource::Text(UI.into()), component: "SpoutSendCard".into(), props: self.props() }, region: "right".into() })
    }

    fn stream_sender(&mut self) -> Option<StreamSender> {
        self.shared.backend.as_ref().map(|_| StreamSender { name: tr(&self.info().title), icon: self.info().icon })
    }

    fn frame_step(&mut self) -> Option<FrameStep> {
        self.shared.any().then(|| FrameStep::Cpu(Box::new(Tap(self.shared.clone()))))
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        if self.config_changed {
            self.on_profile_applied(host);
        }
        match event {
            Event::TimerFired { owner, token } if owner == NAME && token == T_STATUS => {
                if !self.stopped && self.shared.any() {
                    self.follow_names(host);
                    self.tell_cut_outs(host, false);
                    self.solid = if matches!(self.shared.state(&self.shown), State::Solid(..)) { self.solid + 1 } else { 0 };
                    self.render(host);
                    host.schedule(STATUS_MS, T_STATUS);
                }
            }
            // Connection names only a plugin's source here and sends "" for a phone
            Event::SourceSelected { source_id } => {
                let source = if source_id.is_empty() { host.focused_source_id().unwrap_or_default() } else { source_id.clone() };
                self.follow(host, &source);
            }
            // A phone picked while another streams is announced before the old stream has stopped, so the window names the old one until this
            Event::DeviceChanged { source_id } => self.follow(host, source_id),
            Event::SourceShown { .. } => self.tell_cut_outs(host, true),
            Event::Custom { name, data } if name == telescope_core::event::SOURCE_MOVED => {
                let (Some(old), Some(new)) = (data["old"].as_str(), data["new"].as_str()) else { return };
                if self.shared.follow_source(old, new) {
                    self.sync_sharing(host);
                    self.tell_cut_outs(host, false);
                    self.tell_used(host, false);
                    host.schedule_save();
                    self.render(host);
                }
            }
            _ => {}
        }
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.sync_sharing(host);
        self.tell_used(host, true); // the ones after it didn't hear it in setup
        self.tell_cut_outs(host, true);
        self.render(host);
    }

    fn on_profile_applied(&mut self, host: &mut dyn Host) {
        self.sync_sharing(host);
        self.tell_cut_outs(host, false);
        self.render(host);
    }

    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.set_config(cfg)?;
        self.on_profile_applied(host);
        Ok(())
    }

    fn on_focus_gained(&mut self, host: &mut dyn Host, stream: &StreamInfo) {
        if self.config_changed {
            self.on_profile_applied(host);
        }
        self.follow(host, &stream.source_id);
    }

    fn switched_on(&self) -> Option<Switched> {
        let on = self.shared.backend.is_some() && self.shared.has(&self.shown);
        Some(Switched::from(on).set_to(json!({"clear": self.shared.transparent().contains(&self.shown)})))
    }

    fn set_switched_on(&mut self, host: &mut dyn Host, on: bool, was: &Value) {
        if self.shown.is_empty() {
            return;
        }
        self.share(host, on);
        if on && was["clear"] == true && self.shared.set_transparent(&self.shown, true) {
            self.tell_cut_outs(host, false);
        }
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if self.config_changed {
            self.on_profile_applied(host);
        }
        if event.ui == SENDER && event.callback == SEND {
            let text = |i: usize| event.args.get(i).and_then(Value::as_str).unwrap_or_default();
            if !text(0).is_empty() && self.shared.set(text(0), text(1), event.args.get(2).and_then(Value::as_bool).unwrap_or(false)) {
                self.sync_sharing(host);
                host.schedule_save();
                self.tell_cut_outs(host, false);
            }
            return self.render(host);
        }
        if self.shown.is_empty() {
            return;
        }
        let on = event.args.first().and_then(Value::as_bool).unwrap_or(false);
        match event.callback.as_str() {
            "toggled" => self.share(host, on),
            "transparent-toggled" => {
                if self.shared.set_transparent(&self.shown, on) {
                    self.solid = 0;
                    host.schedule_save();
                    self.tell_cut_outs(host, false);
                }
            }
            "note-clicked" => match self.note.does {
                Fix::SwitchOn => host.switch_on_plugin(CUTTER),
                Fix::Download => host.download_vision(),
                Fix::Nothing => {}
            },
            _ => return,
        }
        self.render(host);
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let entries = self.shared.entries.lock().unwrap_or_else(|e| e.into_inner());
        let text = if self.shared.backend.is_none() { "no way to share here".to_string() } else { format!("{} shared", entries.len()) };
        vec![(here("PipeWire output", "Spout send").to_string(), text)]
    }

    fn get_config(&self) -> Value {
        let entries = self.shared.entries.lock().unwrap_or_else(|e| e.into_inner());
        json!({"streams": entries.iter().map(|(id, e)| (id.clone(), e.saved())).collect::<Map<String, Value>>()})
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.config_changed = true;
        self.shared.stop_all();
        if let Some(streams) = cfg.get("streams").and_then(Value::as_object) {
            for (id, entry) in streams {
                let text = |key: &str| entry.get(key).and_then(Value::as_str);
                self.shared.set_as(id, text("name").unwrap_or(""), true, text("sender"), text("key"));
                self.shared.set_transparent(id, entry.get("transparent").and_then(Value::as_bool).unwrap_or(false));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
