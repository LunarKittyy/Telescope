//! The Microphone plugin: the phone's microphone as a microphone on this computer.
//!
//! Per phone. While it's on, it follows the stream: it starts with it and stops with it. Mute keeps the virtual mic
//! and the stream running and writes silence, over a restart too. Setting up and removing the virtual mic, and stopping the
//! worker, all wait on other processes or threads, so they run in order on one background thread.

use telescope_core::i18n::Fields;
use crate::backend::{default_backend, MicBackend, INSTALL};
use crate::meter::{LevelMeter, FLOOR_DB};
use crate::vb_cable::{VB_CABLE_DONATIONWARE, VB_CABLE_ORIGIN, VB_CABLE_URL};
use crate::worker::{AudioWorker, OnStatus, OpenSink, Opener};
use serde_json::{json, Value};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use telescope_core::audio::{AudioFeed, AudioPacket, MicDevices, MicOf, SourceAudio};
use telescope_core::media::FeedStopper;
use telescope_core::event::Event;
use telescope_core::host::{Host, Poster};
use telescope_core::hush::{self, Hush};
use telescope_core::i18n::{n_, tr, tr_ctx};
use telescope_core::link::{Link, PhoneSession};
use telescope_core::settings::{off_default, reset_config};
use telescope_core::media::FeedEnd;
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, StreamInfo, Switched};
use telescope_core::py;
use telescope_core::source::RouteSpec;
use telescope_core::ui::{ActionSpec, CardSpec, SlintSource, TrayAction, UiEvent, UiSpec};

pub const NAME: &str = "microphone";
const UI: &str = include_str!("../ui/microphone.slint");
// Statuses the compact label is told apart by, so they are compared as the translated text and never by their shape
const SETTING_UP: &str = n_("Setting up…");
const CONNECTING: &str = n_("Connecting…");
const DOWNLOADING: &str = n_("Downloading VB-Cable from vb-audio.com…");
const NO_MIC_NOTE: &str = n_("Telescope doesn't pass on this camera's microphone. To use it, choose it as the microphone in the app that uses the camera.");
const PHONE_SILENT: &str = n_("A call or another app on the phone is using the microphone, or the phone's microphone access is off.");
const MIC_FIRST: &str = n_("Turn the microphone on to use this");
const NO_MIC_TIP: &str = n_("This camera's microphone doesn't go through Telescope. Pick it as the microphone in the app that uses the camera instead.");
pub const METER_MS: u64 = 33;
pub const GAIN_MIN_DB: i32 = -24;
/// Until Advanced says otherwise (max_gain_changed).
pub const GAIN_MAX_DB: i32 = 12;
/// The highest Max mic gain Advanced offers.
const GAIN_TOP_DB: i32 = 48;
const T_METER: &str = "meter";
const P_PREPARED: &str = "prepared";
const P_INSTALLED: &str = "installed";
/// Looks for VB-Cable again while its setup is open.
const T_CABLE: &str = "cable";
const CABLE_MS: u64 = 2000;
const P_CABLE: &str = "cable";
const P_NR_PROBLEM: &str = "nr_problem";
const P_STATUS: &str = "status";
const TRAY_MUTE: &str = "microphone.mute";
const DONATE: &str = n_("<a href=\"{url}\">Donate or read more</a>");

/// The audio worker as the plugin uses it, so tests can stand one in.
pub trait MicWorker: Send {
    fn start(&mut self);
    /// Blocking: runs on the job thread.
    fn stop(&mut self);
    fn hand_over(&self, url: &str, open: Opener);
    fn set_gain(&self, gain: f32);
    fn set_muted(&self, on: bool);
    /// Silent while this is closed too.
    fn follow(&self, _hush: Arc<Hush>) {}
    fn set_limit(&self, on: bool);
    fn set_auto_level(&self, on: bool);
    fn set_noise_reduction(&self, on: bool);
    fn take_level(&self) -> (f32, f32, bool);
}

impl MicWorker for AudioWorker {
    fn start(&mut self) {
        AudioWorker::start(self)
    }
    fn stop(&mut self) {
        AudioWorker::stop(self)
    }
    fn hand_over(&self, url: &str, open: Opener) {
        AudioWorker::hand_over(self, url, open)
    }
    fn set_gain(&self, gain: f32) {
        self.controls().set_gain(gain)
    }
    fn set_muted(&self, on: bool) {
        self.controls().set_muted(on)
    }
    fn follow(&self, hush: Arc<Hush>) {
        self.controls().follow(hush)
    }
    fn set_limit(&self, on: bool) {
        self.controls().set_limit(on)
    }
    fn set_auto_level(&self, on: bool) {
        self.controls().set_auto_level(on)
    }
    fn set_noise_reduction(&self, on: bool) {
        AudioWorker::set_noise_reduction(self, on)
    }
    fn take_level(&self) -> (f32, f32, bool) {
        AudioWorker::take_level(self)
    }
}

pub type MakeWorker = Box<dyn Fn(&str, Opener, OpenSink, OnStatus) -> Box<dyn MicWorker> + Send>;
pub type Job = Box<dyn FnOnce() + Send>;
pub type RunJob = Box<dyn Fn(Job) + Send>;

/// Where a stream's microphone is: a key that changes when the stream moves to another route (its URL, whose host
/// says USB or Wi-Fi), and how to open it.
pub trait AudioRoutes: Send + Sync {
    fn audio(&self, source_id: &str) -> Option<(String, Opener)>;
}

/// The card shows another camera than the one whose microphone is on.
fn on_for(name: &str) -> String {
    tr("On for {name}").field("name", name)
}

fn on_elsewhere(name: &str) -> String {
    tr("On for {name}. Turning the microphone on here turns it off for {name}.").field("name", name)
}

/// Through the link: a session of its own on the route the stream holds, so the phone's /v1/audio comes over the same
/// pinned connection.
/// The short word the card shows for a status sentence, which is then its tooltip.
fn short_of(text: &str, kind: &str, action_url: Option<&str>) -> String {
    if text.is_empty() {
        String::new()
    } else if text == tr(NO_MIC_NOTE) {
        tr("No mic")
    } else if text == tr(PHONE_SILENT) {
        tr("Silenced by the phone")
    } else if text == tr(SETTING_UP) || text == tr(CONNECTING) {
        text.to_string()
    } else if text == tr(DOWNLOADING) {
        tr("Downloading…")
    } else if action_url == Some(INSTALL) {
        tr("VB-Cable required")
    } else if kind == "err" {
        tr("Problem")
    } else if kind == "warn" {
        tr("Needs attention")
    } else {
        text.to_string()
    }
}

pub struct LinkAudio(pub Arc<dyn Link>);

/// The phone's audio, keeping its session (and the route's forward) until it's done.
struct SessionFeed {
    feed: Box<dyn AudioFeed>,
    session: Box<dyn PhoneSession>,
}

impl AudioFeed for SessionFeed {
    fn read(&mut self) -> Result<AudioPacket, FeedEnd> {
        self.feed.read()
    }

    fn stopper(&self) -> Option<Box<dyn FeedStopper>> {
        self.feed.stopper()
    }

    fn restarted(&mut self) -> bool {
        self.feed.restarted()
    }
}

impl Drop for SessionFeed {
    fn drop(&mut self) {
        self.session.release();
    }
}

impl AudioRoutes for LinkAudio {
    fn audio(&self, source_id: &str) -> Option<(String, Opener)> {
        let (phone, route) = self.0.session_target(Some(source_id))?;
        let key = match &route {
            RouteSpec::Usb { serial } => format!("https://127.0.0.1/usb/{serial}/v1/audio"),
            RouteSpec::Network { address } => format!("https://{address}/v1/audio"),
        };
        let link = self.0.clone();
        let open: Opener = Arc::new(move |_| {
            let session = link.open_route(&phone, &route, "/v1/video.h264", None)?;
            match session.open_audio() {
                Ok(feed) => Ok(Box::new(SessionFeed { feed, session }) as Box<dyn AudioFeed>),
                Err(e) => {
                    session.release();
                    Err(e)
                }
            }
        });
        Some((key, open))
    }
}

/// A source's own mic when it has one, a phone's route otherwise.
struct WithSources {
    sources: Arc<dyn SourceAudio>,
    rest: Option<Arc<dyn AudioRoutes>>,
}

impl AudioRoutes for WithSources {
    fn audio(&self, source_id: &str) -> Option<(String, Opener)> {
        if !self.sources.has(source_id) {
            return self.rest.as_ref()?.audio(source_id);
        }
        let (sources, sid) = (self.sources.clone(), source_id.to_string());
        let open: Opener =
            Arc::new(move |stop| sources.open_stoppable(&sid, stop).unwrap_or_else(|| Err(tr("That source isn't available anymore."))));
        Some((self.sources.key(source_id), open))
    }
}

/// What the plugin asks of the window, so tests can stand in a small one.
pub trait MicHost {
    fn schedule_save(&mut self);
    fn set_card(&mut self, props: &Value);
    fn update_tray(&mut self, action: &TrayAction);
    fn emit(&mut self, event: Event);
    fn main_stream(&self) -> Option<(String, String)>;
    fn focused_source_id(&self) -> Option<String>;
    /// Whether that stream is up, not only starting: only then can the mic move to it.
    fn is_up(&self, source_id: Option<&str>) -> bool;
    fn stream_count(&self) -> u32;
    fn make_main(&mut self, source_id: &str) -> bool;
    fn schedule(&mut self, after_ms: u64, token: &str);
    fn cancel_schedule(&mut self, token: &str);
    fn phone_control(&mut self, source_id: Option<&str>, body: &Value);
    fn refresh_actions(&mut self);
}

/// The real window.
pub struct Hosted<'a>(pub &'a mut dyn Host);

impl MicHost for Hosted<'_> {
    fn schedule_save(&mut self) {
        self.0.schedule_save()
    }
    fn set_card(&mut self, props: &Value) {
        self.0.set_ui_props("card", props)
    }
    fn update_tray(&mut self, action: &TrayAction) {
        self.0.update_tray_action(action)
    }
    fn emit(&mut self, event: Event) {
        self.0.emit(event)
    }
    fn main_stream(&self) -> Option<(String, String)> {
        self.0.main_stream()
    }
    fn focused_source_id(&self) -> Option<String> {
        self.0.focused_source_id()
    }
    fn is_up(&self, source_id: Option<&str>) -> bool {
        self.0.running_cameras().iter().any(|c| Some(c.source_id.as_str()) == source_id)
    }
    fn stream_count(&self) -> u32 {
        self.0.stream_count()
    }
    fn make_main(&mut self, source_id: &str) -> bool {
        self.0.make_main(source_id)
    }
    fn schedule(&mut self, after_ms: u64, token: &str) {
        self.0.schedule(after_ms, token)
    }
    fn cancel_schedule(&mut self, token: &str) {
        self.0.cancel_schedule(token)
    }
    fn phone_control(&mut self, source_id: Option<&str>, body: &Value) {
        self.0.phone_control(source_id, body)
    }
    fn refresh_actions(&mut self) {
        self.0.refresh_actions()
    }
}

/// Runs jobs in order on one thread of their own; shutdown waits for what's queued.
pub struct JobThread {
    tx: Mutex<Option<mpsc::Sender<Job>>>,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl JobThread {
    pub fn new() -> Arc<JobThread> {
        let (tx, rx) = mpsc::channel::<Job>();
        let thread = std::thread::Builder::new().name("mic-setup".into()).spawn(move || {
            for job in rx {
                job();
            }
        }).ok();
        Arc::new(JobThread { tx: Mutex::new(Some(tx)), thread: Mutex::new(thread) })
    }

    pub fn run(&self, job: Job) {
        match self.tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(tx) => {
                let _ = tx.send(job);
            }
            None => job(),
        }
    }

    pub fn shutdown(&self) {
        drop(self.tx.lock().unwrap_or_else(|e| e.into_inner()).take());
        if let Some(t) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = t.join();
        }
    }
}

/// Opens a link in the browser: a stand-in until the window offers this to plugins.
pub fn open_url(url: &str) {
    telescope_core::launch::open_url(url);
}

fn signed_db(db: i32) -> String {
    if db != 0 { format!("{db:+}") } else { "0".into() }
}

pub struct MicrophonePlugin {
    backend: Arc<dyn MicBackend>,
    routes: Option<Arc<dyn AudioRoutes>>,
    /// Sources with a mic of their own.
    own_mics: Vec<Arc<dyn SourceAudio>>,
    make_worker: MakeWorker,
    run_job: RunJob,
    jobs: Option<Arc<JobThread>>,
    open_link: Box<dyn Fn(&str) + Send>,
    /// "" when RNNoise can be loaded, else why not.
    nr_problem: String,
    denoise_problem: Box<dyn Fn() -> String + Send>,
    poster: Option<Arc<dyn Poster>>,
    meter: LevelMeter,
    max_gain_db: i32,
    /// Setup has said the Max mic gain, which at a start comes after this card's settings.
    max_gain_told: bool,
    limit: bool,
    picked: String,
    phones: u32,
    enabled: bool,
    /// set_config came without a host: the enabled state it asked for, applied on the next hook.
    pending: Option<bool>,
    /// Its stream stopped with the mic on while others carry on: the next one gets it on.
    handing_on: bool,
    /// take_mic asked the window to move the mic here: it comes on once the stream it left has saved it off.
    taking: bool,
    /// (id, name) of the stream the mic is on, while the panels show another.
    elsewhere: Option<(String, String)>,
    /// The stream it hears about.
    stream: Option<String>,
    worker: Option<Box<dyn MicWorker>>,
    /// Where the running worker listens; the stream can move under it.
    audio_key: String,
    /// Bumped by every start and stop, so a late setup result or status can't revive a stopped mic.
    gen: u64,
    preparing: bool,
    installing: bool,
    /// How many times the install was asked about: the card opens its question when this moves.
    confirm_asked: u32,
    muted: bool,
    /// Closes the mic as soon as a key arrives.
    hush: Arc<Hush>,
    /// Plugins are ready: only the settings of the start say whether it was left muted.
    begun: bool,
    /// Somebody turned the microphone off: no camera's saved settings turn it on until somebody does.
    put_off: bool,
    gain_db: i32,
    auto_level: bool,
    /// What's saved; it only reaches the worker while RNNoise can be loaded.
    noise_reduction: bool,
    /// Shown again when the panels come back to this mic's stream: (text, kind, action).
    said: (String, String, Option<(String, String)>),
    /// The phone says Android gives it silence in place of the microphone.
    phone_silent: bool,
    action_url: String,
    readout: String,
    /// The microphones the stream's phone says it has, as (id, name), and the one in use.
    inputs: Vec<(String, String)>,
    input: String,
    /// The one picked for this device, "" for none: the phone keeps its own until someone picks.
    picked_input: String,
    /// Where a held key started, for the "hold" mode (button_action's held dict).
    held_from: Option<bool>,
    held_on_from: Option<bool>,
}

impl Default for MicrophonePlugin {
    fn default() -> Self {
        MicrophonePlugin::new(default_backend(None), None)
    }
}

impl MicrophonePlugin {
    /// routes: where streams' audio comes from (LinkAudio in the app).
    pub fn new(backend: Arc<dyn MicBackend>, routes: Option<Arc<dyn AudioRoutes>>) -> MicrophonePlugin {
        let jobs = JobThread::new();
        let j = jobs.clone();
        MicrophonePlugin {
            backend,
            routes,
            own_mics: Vec::new(),
            make_worker: Box::new(|url, open, sink, status| Box::new(AudioWorker::new(url, open, sink, status))),
            run_job: Box::new(move |job| j.run(job)),
            jobs: Some(jobs),
            open_link: Box::new(open_url),
            nr_problem: String::new(),
            denoise_problem: Box::new(crate::denoise::problem),
            poster: None,
            meter: LevelMeter::default(),
            max_gain_db: GAIN_MAX_DB,
            max_gain_told: false,
            limit: true,
            picked: String::new(),
            phones: 0,
            enabled: false,
            pending: None,
            handing_on: false,
            taking: false,
            elsewhere: None,
            stream: None,
            worker: None,
            audio_key: String::new(),
            gen: 0,
            preparing: false,
            installing: false,
            confirm_asked: 0,
            muted: false,
            hush: Arc::default(),
            begun: false,
            put_off: false,
            gain_db: 0,
            auto_level: false,
            noise_reduction: false,
            said: (String::new(), "dim".into(), None),
            phone_silent: false,
            action_url: String::new(),
            readout: String::new(),
            inputs: Vec::new(),
            input: String::new(),
            picked_input: String::new(),
            held_from: None,
            held_on_from: None,
        }
    }

    /// The app's: the default backend, audio through the link.
    pub fn with_link(link: Arc<dyn Link>, devices: Option<Arc<dyn MicDevices>>) -> MicrophonePlugin {
        MicrophonePlugin::new(default_backend(devices), Some(Arc::new(LinkAudio(link))))
    }

    /// Sources that aren't paired phones bring their own mic (a browser's, a LensLink phone's). Call once for each.
    pub fn with_source_audio(mut self, sources: Arc<dyn SourceAudio>) -> Self {
        self.own_mics.push(sources.clone());
        self.routes = Some(Arc::new(WithSources { sources, rest: self.routes.take() }));
        self
    }

    /// Stand-ins for tests and scenes.
    pub fn with_parts(mut self, make_worker: MakeWorker, run_job: RunJob, denoise_problem: Box<dyn Fn() -> String + Send>) -> Self {
        self.make_worker = make_worker;
        self.run_job = run_job;
        self.jobs = None;
        self.denoise_problem = denoise_problem;
        self
    }

    /// Why noise reduction isn't available ("" when it is), in place of looking for RNNoise.
    pub fn with_denoise_problem(mut self, problem: Box<dyn Fn() -> String + Send>) -> Self {
        self.denoise_problem = problem;
        self
    }

    pub fn with_meter_clock(mut self, clock: Box<dyn Fn() -> f64 + Send>) -> Self {
        self.meter = LevelMeter::new(clock);
        self
    }

    pub fn with_link_opener(mut self, open: Box<dyn Fn(&str) + Send>) -> Self {
        self.open_link = open;
        self
    }

    /// Whose mic the picked source brings; None for a webcam, whose mic isn't brought over.
    fn mic_of(&self) -> Option<MicOf> {
        if self.picked.is_empty() {
            return Some(MicOf::Phone);
        }
        self.own_mics.iter().find_map(|mics| mics.mic_of(&self.picked))
    }

    // ── State ─────────────────────────────────────────────────────────────

    fn show(&mut self, h: &mut dyn MicHost, text: &str, kind: &str, action: Option<(String, String)>) {
        self.said = (text.to_string(), kind.to_string(), action.clone());
        let (mut text, mut kind, mut action) = (text.to_string(), kind.to_string(), action);
        let mut short = None;
        if let Some((_, name)) = &self.elsewhere {
            // this card is about another stream's mic: it says where this one is
            text = match (self.enabled, self.mic_of()) {
                (true, Some(_)) => on_elsewhere(name),
                (true, None) => on_for(name), // its switch can't be used
                _ => String::new(),
            };
            short = self.enabled.then(|| on_for(name));
            kind = "dim".into();
            action = None;
        } else if self.phone_silent && self.worker.is_some() && text.is_empty() {
            // Connected, so the meter alone would say it's working
            (text, kind) = (tr(PHONE_SILENT), "warn".into());
        }
        self.action_url = action.as_ref().map(|a| a.1.clone()).unwrap_or_default();
        h.set_card(&json!({
            "status-short": short.unwrap_or_else(|| short_of(&text, &kind, action.as_ref().map(|a| a.1.as_str()))),
            "status-text": text,
            "status-kind": format!("status_{kind}"),
            "fix-text": action.as_ref().map(|a| a.0.clone()).unwrap_or_default(),
            "fix-shown": action.is_some(),
        }));
    }

    fn reshow(&mut self, h: &mut dyn MicHost) {
        let said = self.said.clone();
        if self.mic_of().is_none() {
            // About the camera on screen: what was said about the mic's own stream comes back with it
            self.show(h, &tr(NO_MIC_NOTE), "dim", None);
            self.said = said;
        } else {
            self.show(h, &said.0, &said.1, said.2);
        }
    }

    fn here(&self) -> bool {
        self.enabled && self.elsewhere.is_none()
    }

    fn show_gain(&mut self, h: &mut dyn MicHost) {
        h.set_card(&json!({"gain": self.gain_db, "gain-max": self.max_gain_db, "gain-min": GAIN_MIN_DB,
                           "gain-text": format!("{} dB", signed_db(self.gain_db)),
                           "reset-shown": self.reset_shown()}));
    }

    /// The switch and the mute state are not part of the card's Reset.
    const RESET_KEPT: &'static [&'static str] = &["enabled", "muted"];

    fn defaults() -> Value {
        json!({"enabled": false, "gain_db": 0, "auto_level": false, "noise_reduction": false})
    }

    fn reset_shown(&self) -> bool {
        off_default(&self.get_config(), &Self::defaults(), Self::RESET_KEPT)
    }

    fn reset(&mut self, h: &mut dyn MicHost) {
        let cfg = reset_config(&self.get_config(), &Self::defaults(), Self::RESET_KEPT);
        let on = |k: &str| cfg.get(k).and_then(Value::as_bool).unwrap_or(false);
        self.auto_level = on("auto_level");
        self.noise_reduction = on("noise_reduction");
        if let Some(w) = &self.worker {
            w.set_auto_level(self.auto_level);
            w.set_noise_reduction(self.noise_reduction && self.nr_problem.is_empty());
        }
        h.set_card(&json!({"auto-level": self.auto_level, "nr": self.noise_reduction && self.nr_problem.is_empty()}));
        self.gain_db = cfg.get("gain_db").and_then(Value::as_i64).unwrap_or(0) as i32;
        if let Some(w) = &self.worker {
            w.set_gain(10f32.powf(self.gain_db as f32 / 20.0));
        }
        self.show_gain(h);
        h.schedule_save();
    }

    fn tray(&self) -> TrayAction {
        TrayAction { id: TRAY_MUTE.into(), title: tr("Mute microphone"), checkable: true, checked: self.muted, visible: self.enabled }
    }

    fn show_mute(&mut self, h: &mut dyn MicHost) {
        h.set_card(&json!({
            "here": self.here(),
            "muted": self.muted,
            "mute-text": if self.muted { tr("Unmute") } else { tr("Mute") },
            "mute-tip": if self.muted { String::new() } else { tr("Send silence to apps without disconnecting the microphone.") },
        }));
        h.update_tray(&self.tray());
        self.meter.muted = self.muted;
        self.show_readout(h);
        h.emit(Event::MicChanged { enabled: self.enabled, muted: self.muted });
    }

    fn show_readout(&mut self, h: &mut dyn MicHost) {
        let red = self.muted || self.meter.clipping();
        let text = if self.muted {
            tr("Muted")
        } else if self.worker.is_none() || self.meter.held_db() <= FLOOR_DB {
            String::new()
        } else {
            format!("{} dB", self.meter.held_db().round_ties_even() as i64)
        };
        self.readout = text.clone();
        let mut meter = self.meter.props();
        meter["readout"] = json!(text);
        meter["red"] = json!(red);
        h.set_card(&json!({"meter": meter}));
    }

    fn on_max_gain(&mut self, h: &mut dyn MicHost, db: i32) {
        self.max_gain_db = db;
        self.max_gain_told = true;
        if self.gain_db > db {
            self.set_gain(h, db); // a gain past the new end comes down to it
        }
        self.show_gain(h);
    }

    fn set_gain(&mut self, h: &mut dyn MicHost, db: i32) {
        let db = db.clamp(GAIN_MIN_DB, self.max_gain_db);
        if db == self.gain_db {
            self.show_gain(h);
            return;
        }
        self.gain_db = db;
        if let Some(w) = &self.worker {
            w.set_gain(10f32.powf(db as f32 / 20.0));
        }
        self.show_gain(h);
        h.schedule_save();
    }

    fn set_auto_level(&mut self, h: &mut dyn MicHost, on: bool) {
        if on == self.auto_level {
            return;
        }
        self.auto_level = on;
        if let Some(w) = &self.worker {
            w.set_auto_level(on);
        }
        h.set_card(&json!({"auto-level": on, "reset-shown": self.reset_shown()}));
        h.schedule_save();
    }

    fn set_noise_reduction(&mut self, h: &mut dyn MicHost, on: bool) {
        if on == self.noise_reduction || !self.nr_problem.is_empty() {
            return;
        }
        self.noise_reduction = on;
        if let Some(w) = &self.worker {
            w.set_noise_reduction(on);
        }
        h.set_card(&json!({"nr": on, "reset-shown": self.reset_shown()}));
        h.schedule_save();
    }

    fn set_muted(&mut self, h: &mut dyn MicHost, on: bool) {
        self.muted = on;
        self.hush.set(on);
        if let Some(w) = &self.worker {
            w.set_muted(on);
        }
        h.schedule_save(); // it's kept over a restart
        self.show_mute(h);
    }

    /// Muted or not by the card or the tray: a held key coming up later doesn't undo it.
    fn mute_by_hand(&mut self, h: &mut dyn MicHost, on: bool) {
        self.held_from = None;
        self.set_muted(h, on);
    }

    /// Without a mic to hear, Mute is remembered for when it comes on. Only showing more waits for that.
    fn unmutes_nothing(&self, mode: &str) -> bool {
        !self.enabled && !self.taking && (mode == "off" || (mode == "hold" && self.muted))
    }

    fn tick_meter(&mut self, h: &mut dyn MicHost) {
        let Some(w) = &self.worker else { return };
        let (peak, rms, limited) = w.take_level();
        self.meter.set_level(peak as f64, rms as f64, limited);
        self.show_readout(h);
        h.schedule(METER_MS, T_METER);
    }

    fn refresh(&mut self, h: &mut dyn MicHost) {
        self.show_mute(h);
        if self.mic_of().is_none() {
            self.reshow(h);
            return;
        }
        if !self.enabled {
            self.show(h, "", "dim", None);
            return;
        }
        if self.installing {
            return; // says how the download is going until it's done
        }
        if let Some((text, action)) = self.backend.problem() {
            self.show(h, &text, "warn", action);
        } else if self.worker.is_none() && !self.preparing {
            self.show(h, "", "dim", None);
        } else {
            self.reshow(h);
        }
    }

    fn on_toggled(&mut self, h: &mut dyn MicHost, on: bool) {
        if self.elsewhere.is_none() {
            self.switch(h, on);
        } else if on {
            self.take_mic(h);
        }
        self.show_toggle(h);
    }

    /// Somebody switches it. Off is off: no other camera that had it brings it back.
    fn switch(&mut self, h: &mut dyn MicHost, on: bool) {
        self.put_off = !on;
        if !on {
            (self.handing_on, self.taking) = (false, false);
            h.emit(Event::MicSwitched { on });
        }
        self.set_enabled(h, on);
    }

    fn set_enabled(&mut self, h: &mut dyn MicHost, on: bool) {
        if on == self.enabled {
            return;
        }
        self.enabled = on;
        h.schedule_save();
        if on {
            h.emit(Event::MicSwitched { on });
            self.refresh(h);
            self.start_worker(h);
        } else {
            self.stop_worker(h);
            let backend = self.backend.clone();
            (self.run_job)(Box::new(move || backend.teardown()));
            self.refresh(h);
        }
    }

    fn show_toggle(&mut self, h: &mut dyn MicHost) {
        let shown = h.focused_source_id();
        let enabled = (self.elsewhere.is_none() || h.is_up(shown.as_deref())) && self.mic_of().is_some();
        h.set_card(&json!({"on": self.here(), "toggle-enabled": enabled}));
    }

    /// dim_until_paired: a picked source counts as a paired phone, since it brings a mic of its own.
    fn card_on(&self) -> bool {
        self.phones > 0 || !self.picked.is_empty()
    }

    fn on_source_selected(&mut self, h: &mut dyn MicHost, sid: &str) {
        self.picked = sid.to_string();
        h.set_card(&json!({"active": self.card_on()}));
        self.show_source_words(h);
        self.show_toggle(h);
        self.refresh(h);
    }

    fn source_words(&self) -> Value {
        if self.mic_of().is_none() {
            return json!({"mic-label": tr("Camera mic"), "toggle-name": tr("Camera microphone"), "toggle-tip": tr(NO_MIC_TIP),
                          "gain-tip": ""});
        }
        let (label, name, tip, gain_tip) = match self.mic_of() {
            Some(MicOf::Browser) => (
                tr("Browser mic"),
                tr("Browser microphone"),
                tr("Use the browser's microphone on this computer while streaming. Apps list it as “{name}”."),
                tr("Make the browser mic louder or quieter for other apps. The range is in Advanced."),
            ),
            Some(MicOf::Stream) => (
                tr("Stream sound"),
                tr("Stream sound"),
                tr("Use the stream's sound as a microphone on this computer. Apps list it as “{name}”."),
                tr("Make the stream's sound louder or quieter for other apps. The range is in Advanced."),
            ),
            _ => (
                tr("Phone mic"),
                tr("Phone microphone"),
                tr("Use the phone's microphone on this computer while streaming. Apps list it as “{name}”."),
                tr("Make the phone mic louder or quieter for other apps. The range is in Advanced."),
            ),
        };
        json!({"mic-label": label, "toggle-name": name, "toggle-tip": tip.field("name", self.backend.pick_name()), "gain-tip": gain_tip})
    }

    fn show_source_words(&mut self, h: &mut dyn MicHost) {
        let words = self.source_words();
        h.set_card(&words);
    }

    /// Whether the panels show the stream the mic is on: with several, the card is about the shown one's.
    fn sync_place(&mut self, h: &mut dyn MicHost) {
        let main = h.main_stream();
        let focused = h.focused_source_id();
        let elsewhere = main.filter(|m| Some(&m.0) != focused.as_ref());
        if elsewhere != self.elsewhere {
            self.elsewhere = elsewhere;
            self.reshow(h);
            self.show_mute(h);
        }
        self.show_toggle(h);
    }

    /// On for the stream the panels show: the mic moves over from the one it was on, which keeps it off.
    fn take_mic(&mut self, h: &mut dyn MicHost) {
        let was = self.enabled;
        self.enabled = false; // saved like this with the stream it leaves; its stop hook stops the worker
        let focused = h.focused_source_id().unwrap_or_default();
        if !h.make_main(&focused) {
            self.enabled = was;
            self.show_toggle(h);
            return;
        }
        // The window moves the stream hooks over (focus lost there, gained here); until then nothing listens
        (self.taking, self.put_off) = (true, false);
        self.stream = None;
        self.stop_worker(h);
        self.sync_place(h);
        self.show_toggle(h);
    }

    fn start_worker(&mut self, h: &mut dyn MicHost) {
        if self.worker.is_some() || self.preparing || self.stream.is_none() || !self.enabled {
            return;
        }
        if self.backend.problem().is_some() {
            return;
        }
        if self.audio_route().is_none() {
            // a webcam: its mic is picked in the call app
            self.show(h, &tr(NO_MIC_NOTE), "dim", None);
            return;
        }
        self.gen += 1;
        self.preparing = true;
        self.show(h, &tr(SETTING_UP), "dim", None);
        let (gen, backend, poster) = (self.gen, self.backend.clone(), self.poster.clone());
        (self.run_job)(Box::new(move || {
            let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.prepare())).unwrap_or_else(|e| {
                log::error!("Microphone setup failed: {}", panic_text(&e));
                tr("Couldn't create the virtual microphone: {error}").field("error", panic_text(&e))
            });
            if let Some(p) = poster {
                p.post(P_PREPARED, json!({"gen": gen, "error": err}));
            }
        }));
    }

    fn audio_route(&self) -> Option<(String, Opener)> {
        let sid = self.stream.as_ref()?;
        self.routes.as_ref()?.audio(sid)
    }

    fn on_prepared(&mut self, h: &mut dyn MicHost, gen: u64, err: &str) {
        if gen != self.gen {
            return; // stopped or restarted meanwhile
        }
        self.preparing = false;
        if !err.is_empty() {
            self.show(h, err, "err", None);
            return;
        }
        if self.stream.is_none() || !self.enabled {
            self.refresh(h);
            return;
        }
        let Some((key, open)) = self.audio_route() else {
            self.show(h, &tr(NO_MIC_NOTE), "dim", None);
            return;
        };
        self.show(h, &tr(CONNECTING), "dim", None);
        self.audio_key = key.clone();
        let poster = self.poster.clone();
        let status: OnStatus = Arc::new(move |kind, text| {
            if let Some(p) = &poster {
                p.post(P_STATUS, json!({"gen": gen, "kind": kind, "text": text}));
            }
        });
        let mut worker = (self.make_worker)(&key, open, self.backend.open_sink(), status);
        worker.set_gain(10f32.powf(self.gain_db as f32 / 20.0));
        worker.set_muted(self.muted);
        worker.follow(self.hush.clone());
        worker.set_limit(self.limit);
        worker.set_auto_level(self.auto_level);
        worker.set_noise_reduction(self.noise_reduction && self.nr_problem.is_empty());
        worker.start();
        self.worker = Some(worker);
        h.schedule(METER_MS, T_METER);
    }

    fn stop_worker(&mut self, h: &mut dyn MicHost) {
        self.gen += 1;
        self.preparing = false;
        let worker = self.worker.take();
        h.cancel_schedule(T_METER);
        self.meter.clear();
        self.show_readout(h);
        if let Some(mut w) = worker {
            (self.run_job)(Box::new(move || w.stop()));
        }
    }

    fn on_worker_status(&mut self, h: &mut dyn MicHost, gen: u64, kind: &str, text: &str) {
        if self.worker.is_none() || gen != self.gen {
            return; // a late report from a worker that was stopped
        }
        if kind == "ok" {
            self.show(h, "", "dim", None); // the meter shows it's working
        } else {
            let text = if text.ends_with('.') { text.to_string() } else { format!("{text}.") };
            self.show(h, &text, "err", None);
        }
    }

    fn open_action(&mut self, h: &mut dyn MicHost) {
        if self.action_url == INSTALL {
            if !self.installing {
                self.confirm_asked += 1;
                h.set_card(&json!({"confirm-asked": self.confirm_asked}));
            }
        } else if !self.action_url.is_empty() {
            (self.open_link)(&self.action_url);
        }
    }

    fn install(&mut self, h: &mut dyn MicHost) {
        if self.installing {
            return;
        }
        self.installing = true;
        self.show(h, &tr(DOWNLOADING), "dim", None);
        let (backend, poster) = (self.backend.clone(), self.poster.clone());
        (self.run_job)(Box::new(move || {
            let err = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| backend.install())).unwrap_or_else(|e| {
                log::error!("VB-Cable install failed: {}", panic_text(&e));
                tr("Couldn't install VB-Cable: {error}").field("error", panic_text(&e))
            });
            if let Some(p) = poster {
                p.post(P_INSTALLED, json!({"error": err}));
            }
        }));
    }

    fn on_installed(&mut self, h: &mut dyn MicHost, err: &str) {
        self.installing = false;
        if err.is_empty() {
            h.schedule(CABLE_MS, T_CABLE);
        }
        if !err.is_empty() && self.enabled {
            self.show(h, err, "err", Some((tr("Get VB-Cable"), VB_CABLE_URL.into())));
        } else {
            self.refresh(h);
        }
    }

    /// The setup says nothing when it's done, so the outputs are listed again (on a thread, that can take a moment).
    fn look_for_cable(&mut self) {
        let (backend, poster) = (self.backend.clone(), self.poster.clone());
        (self.run_job)(Box::new(move || {
            if let Some(p) = poster {
                p.post(P_CABLE, json!({"found": backend.problem().is_none()}));
            }
        }));
    }

    fn on_cable_looked_for(&mut self, h: &mut dyn MicHost, found: bool) {
        if self.installing || !self.enabled {
            return; // switched on again, it looks by itself
        }
        if found {
            self.refresh(h);
            self.start_worker(h);
        } else {
            h.schedule(CABLE_MS, T_CABLE);
        }
    }

    /// The stream it hears about started, came back, or moved to another route.
    fn stream_started(&mut self, h: &mut dyn MicHost, source_id: &str) {
        self.forget_inputs(h);
        self.stream = Some(source_id.to_string());
        self.follow_route();
        self.handing_on = false;
        if std::mem::take(&mut self.taking) {
            self.set_enabled(h, true);
        }
        self.start_worker(h);
        self.sync_place(h);
    }

    /// The stream moved to another route and its audio lives there too: follow it without a gap.
    fn follow_route(&mut self) {
        if self.worker.is_none() {
            return;
        }
        let Some((key, open)) = self.audio_route() else { return };
        if key != self.audio_key {
            self.audio_key = key.clone();
            if let Some(w) = &self.worker {
                w.hand_over(&key, open);
            }
        }
    }

    /// A camera that brings no sound doesn't get the mic from the stream that stopped, or that one would come back silent.
    fn comes_to(&mut self, source_id: &str) {
        self.handing_on &= self.routes.as_ref().is_some_and(|r| r.audio(source_id).is_some());
    }

    fn stream_stopped(&mut self, h: &mut dyn MicHost) {
        self.handing_on = self.enabled && h.stream_count() > 0;
        self.stream = None;
        self.forget_inputs(h);
        self.stop_worker(h);
        self.refresh(h);
        self.sync_place(h);
    }

    // ── Which of the phone's microphones ──────────────────────────────────

    /// The state of the mic's stream. A phone that lists none leaves the row away.
    fn phone_state(&mut self, h: &mut dyn MicHost, state: &Value) {
        // {} is a state that couldn't be fetched
        if state.get("cameras").is_none() {
            return;
        }
        self.set_phone_silent(h, state["mic_silenced"] == true);
        let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
        let inputs: Vec<(String, String)> = state.get("mics").and_then(Value::as_array).into_iter().flatten()
            .map(|mic| (text(mic, "id"), text(mic, "name"))).filter(|(id, _)| !id.is_empty()).collect();
        let first = self.inputs.is_empty() && !inputs.is_empty();
        let changed = inputs != self.inputs;
        self.inputs = inputs;
        self.input = text(state, "mic");
        // What was picked goes to the phone once, when it first lists its mics
        if first && self.picked_input != self.input && self.inputs.iter().any(|(id, _)| *id == self.picked_input) {
            self.input = self.picked_input.clone();
            self.send_input(h);
        }
        if changed {
            h.refresh_actions();
        }
        self.show_inputs(h);
    }

    fn set_phone_silent(&mut self, h: &mut dyn MicHost, silent: bool) {
        if std::mem::replace(&mut self.phone_silent, silent) != silent {
            self.reshow(h);
        }
    }

    fn forget_inputs(&mut self, h: &mut dyn MicHost) {
        self.set_phone_silent(h, false);
        if !self.inputs.is_empty() {
            self.inputs.clear();
            self.input.clear();
            h.refresh_actions();
            self.show_inputs(h);
        }
    }

    fn show_inputs(&self, h: &mut dyn MicHost) {
        h.set_card(&json!({
            "inputs": self.inputs.iter().map(|(_, name)| name).collect::<Vec<_>>(),
            "input": self.inputs.iter().position(|(id, _)| *id == self.input).map_or(-1, |i| i as i64),
        }));
    }

    fn send_input(&self, h: &mut dyn MicHost) {
        h.phone_control(self.stream.as_deref(), &json!({"action": "mic", "value": self.input}));
    }

    fn pick_input(&mut self, h: &mut dyn MicHost, i: usize) {
        let Some((id, _)) = self.inputs.get(i) else { return };
        self.input = id.clone();
        self.picked_input = id.clone();
        self.send_input(h);
        self.show_inputs(h);
        h.schedule_save();
    }

    /// Everything the card shows, for a fresh card or after set_config.
    fn render(&mut self, h: &mut dyn MicHost) {
        let mut props = self.source_words();
        let nr_tip = if self.nr_problem.is_empty() { tr("Remove typing, fan noise and room hiss.") } else { self.nr_problem.clone() };
        props["active"] = json!(self.card_on());
        props["auto-level"] = json!(self.auto_level);
        props["nr"] = json!(self.noise_reduction && self.nr_problem.is_empty());
        props["nr-enabled"] = json!(self.nr_problem.is_empty());
        props["nr-note"] = json!(self.nr_problem);
        props["nr-tip"] = json!(nr_tip);
        h.set_card(&props);
        self.show_gain(h);
        self.reshow(h);
        self.show_mute(h);
        self.show_toggle(h);
        self.show_inputs(h);
    }

    /// What set_config asked for, now that there's a host.
    pub fn catch_up(&mut self, h: &mut dyn MicHost) {
        if let Some(on) = self.pending.take() {
            self.render(h);
            self.set_enabled(h, (on && !self.put_off) || self.handing_on);
            self.show_toggle(h);
            self.refresh(h);
        }
    }

    fn handle_event(&mut self, h: &mut dyn MicHost, event: &Event) {
        self.catch_up(h);
        match event {
            Event::Posted { owner, token, data } if owner == NAME => {
                let s = |k: &str| data.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
                let gen = data.get("gen").and_then(Value::as_u64).unwrap_or(0);
                match token.as_str() {
                    P_PREPARED => self.on_prepared(h, gen, &s("error")),
                    P_INSTALLED => self.on_installed(h, &s("error")),
                    P_CABLE => self.on_cable_looked_for(h, data["found"] == true),
                    P_NR_PROBLEM => {
                        self.nr_problem = s("text");
                        self.render(h);
                    }
                    P_STATUS => self.on_worker_status(h, gen, &s("kind"), &s("text")),
                    _ => {}
                }
            }
            Event::TimerFired { owner, token } if owner == NAME && token == T_METER => self.tick_meter(h),
            Event::TimerFired { owner, token } if owner == NAME && token == T_CABLE => self.look_for_cable(),
            Event::MaxGainChanged { max_gain } => self.on_max_gain(h, *max_gain),
            Event::LimiterChanged { on } => {
                self.limit = *on;
                if let Some(w) = &self.worker {
                    w.set_limit(*on);
                }
            }
            Event::DeviceChanged { .. } | Event::StreamsChanged { .. } => self.sync_place(h),
            Event::SourceSelected { source_id } => self.on_source_selected(h, source_id),
            Event::PhonesChanged { count } => {
                self.phones = *count;
                h.set_card(&json!({"active": self.card_on()}));
            }
            Event::SourceSoundFound { source_id } => {
                if *source_id == self.picked {
                    self.show_source_words(h);
                    self.show_toggle(h);
                    self.refresh(h);
                }
                if Some(source_id) == self.stream.as_ref() {
                    self.start_worker(h);
                }
            }
            Event::StreamConnected { source_id } if Some(source_id) == self.stream.as_ref() => self.follow_route(),
            // Its mics can turn up, or change, after the first state
            Event::PhonePolled { source_id, state, .. } if Some(source_id) == self.stream.as_ref() => self.phone_state(h, state),
            _ => {}
        }
    }

    fn handle_ui(&mut self, h: &mut dyn MicHost, event: &UiEvent) {
        self.catch_up(h);
        let b = |i: usize| event.args.get(i).and_then(Value::as_bool).unwrap_or(false);
        let n = |i: usize| event.args.get(i).and_then(Value::as_f64).unwrap_or(0.0);
        match event.callback.as_str() {
            "toggled" => self.on_toggled(h, b(0)),
            "input-picked" => self.pick_input(h, n(0).max(0.0) as usize),
            "mute-toggled" => self.mute_by_hand(h, b(0)),
            "gain-moved" => self.set_gain(h, n(0).round() as i32),
            "gain-typed" => {
                // takes +6, 6, "6 dB" or "+6 dB"; set_gain holds it to the limits
                let text = event.args.first().and_then(Value::as_str).unwrap_or_default();
                match telescope_core::names::whole_number(&text.replace("dB", "")) {
                    Some(db) => self.set_gain(h, db.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
                    None => self.show_gain(h),
                }
            }
            "auto-toggled" => self.set_auto_level(h, b(0)),
            "nr-toggled" => self.set_noise_reduction(h, b(0)),
            "reset-clicked" => self.reset(h),
            "fix-clicked" => self.open_action(h),
            "meter-clicked" => {
                self.meter.click();
                self.show_readout(h);
            }
            "confirm-answered" => {
                if b(0) {
                    self.install(h);
                }
            }
            "donate" => (self.open_link)(VB_CABLE_URL),
            _ => {}
        }
    }


    fn run(&mut self, h: &mut dyn MicHost, id: &str, params: &Value) -> Option<String> {
        let group_label = |label: String, value: String| tr("{label}: {value}").field("label", &label).field("value", &value);
        match id {
            "microphone.input" => {
                if !self.here() || self.inputs.is_empty() {
                    return None;
                }
                let current = self.inputs.iter().position(|(id, _)| *id == self.input);
                let op = params.get("op").and_then(Value::as_str).unwrap_or("next");
                let n = self.inputs.len();
                let i = match op {
                    "set" => {
                        let want = params.get("option").and_then(Value::as_str).unwrap_or("");
                        self.inputs.iter().position(|(id, name)| id == want || name == want)?
                    }
                    "previous" => current.map_or(0, |i| (i + n - 1) % n),
                    _ => current.map_or(0, |i| (i + 1) % n),
                };
                self.pick_input(h, i);
                Some(group_label(tr("Phone mic input"), self.inputs[i].1.clone()))
            }
            "microphone.mute" => {
                // The live mic, whichever camera the panels show, or the one that comes on next
                let mode = params.get("mode").and_then(Value::as_str).unwrap_or("toggle");
                if self.unmutes_nothing(mode) {
                    return None;
                }
                if mode != "hold" {
                    self.held_from = None;
                }
                let want = match mode {
                    "on" => true,
                    "off" => false,
                    "hold" => !*self.held_from.get_or_insert(self.muted),
                    _ => !self.muted || !(self.enabled || self.taking),
                };
                if want != self.muted {
                    self.set_muted(h, want);
                }
                Some(group_label(tr("Mute"), if self.muted { tr("muted") } else { tr("unmuted") }))
            }
            "microphone.on" => {
                if params["mode"] == "off" {
                    // Whichever camera has it, and also with it off: a camera still to start may be saved with it on
                    self.held_on_from = None;
                    self.switch(h, false);
                    self.show_toggle(h);
                    return Some(group_label(tr("Phone mic"), tr("off")));
                }
                if self.mic_of().is_none() || (self.elsewhere.is_some() && !h.is_up(h.focused_source_id().as_deref())) {
                    return None;
                }
                let mode = params.get("mode").and_then(Value::as_str).unwrap_or("toggle");
                // A key that switches turns off a mic that's on for a camera behind the panels, it never moves it here
                let checked = if mode == "on" { self.here() } else { self.enabled || self.taking };
                let want = match mode {
                    "on" => true,
                    "hold" => !*self.held_on_from.get_or_insert(checked),
                    _ => !checked,
                };
                if !want {
                    self.switch(h, false);
                    self.show_toggle(h);
                } else if want != checked {
                    self.on_toggled(h, want);
                }
                // It's about to be on here while it moves over, and couldn't if it's still live for another camera
                let on = self.here() || self.taking;
                (on || !self.enabled).then(|| group_label(tr("Phone mic"), if on { tr("on") } else { tr("off") }))
            }
            "microphone.gain" => {
                if !self.here() {
                    return None;
                }
                let op = params.get("op").and_then(Value::as_str).unwrap_or("up");
                let cur = self.gain_db;
                let new = match op {
                    "set" => params.get("value").and_then(Value::as_f64)?.round() as i32,
                    "reset" => 0,
                    _ => {
                        let amount = params.get("amount").and_then(Value::as_f64).unwrap_or(0.0);
                        let steps = if amount != 0.0 { (amount.round() as i32).max(1) } else { 0 };
                        if op == "up" { cur + steps } else { cur - steps }
                    }
                };
                self.set_gain(h, new);
                Some(group_label(tr("Gain"), format!("{} dB", signed_db(self.gain_db))))
            }
            _ => None,
        }
    }
}

impl MicrophonePlugin {
    fn release(&mut self, h: &mut dyn MicHost, id: &str, params: &Value) {
        if params.get("mode").and_then(Value::as_str) != Some("hold") {
            return;
        }
        // One that came up by itself (the window lost the keyboard) never makes a mic live
        let lost = params["lost"] == true;
        match id {
            "microphone.mute" => {
                if let Some(before) = self.held_from.take() {
                    if self.muted != before && (before || !lost) {
                        self.set_muted(h, before);
                    }
                }
            }
            "microphone.on" => {
                if let Some(before) = self.held_on_from.take() {
                    // The mic the key was held for, even if the panels show another camera by now
                    if (self.enabled || self.taking) != before && !(before && lost) {
                        self.switch(h, before);
                        self.show_toggle(h);
                    }
                }
            }
            _ => {}
        }
    }
}

fn toggle_params(verbs: Option<[(&str, String); 4]>) -> Vec<Value> {
    let generic = [("toggle", tr("Switch on or off")), ("on", tr("Turn on")), ("off", tr("Turn off")),
                   ("hold", tr("Switch while held, back on release"))];
    let modes: Vec<Value> = match verbs {
        Some(v) => v.iter().map(|(m, t)| json!([m, t])).collect(),
        None => generic.iter().map(|(m, t)| json!([m, t])).collect(),
    };
    vec![json!({"name": "mode", "label": tr("Does"), "kind": "choice", "default": "toggle", "choices": modes})]
}

impl Plugin for MicrophonePlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Microphone").into(),
            about: n_("Use the phone's microphone on this computer.").into(),
            when_off: n_("The phone's microphone stops working in call apps too.").into(),
            category: "sound".into(),
            icon: "mic".into(),
            device_local: true,
            in_presets: true,
            // stays on one stream (the first, until another one's card takes it) whichever the panels show
            follows_focus: false,
            ..Default::default()
        }
    }

    fn setup(&mut self, host: &mut dyn Host) {
        hush::offer(&self.hush, &[("microphone.mute", "off"), ("microphone.on", "on"), ("streaming.start_stop", "start")]);
        self.poster = host.poster();
        // Loading RNNoise can take seconds on a first start (a virus scan of the DLL), so it happens off the window's thread
        match self.poster.clone() {
            Some(p) => {
                let problem = std::mem::replace(&mut self.denoise_problem, Box::new(String::new));
                (self.run_job)(Box::new(move || p.post(P_NR_PROBLEM, json!({"text": problem()}))));
            }
            None => self.nr_problem = (self.denoise_problem)(),
        }
        let mut h = Hosted(host);
        self.render(&mut h);
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        let mut h = Hosted(host);
        self.begun = true;
        self.catch_up(&mut h);
        h.emit(Event::MicChanged { enabled: self.enabled, muted: self.muted });
    }

    fn shutdown(&mut self, _host: &mut dyn Host) {
        // Quitting may wait: the virtual mic has to be gone before the app is.
        self.gen += 1;
        let worker = self.worker.take();
        self.backend.closing();
        if let Some(jobs) = &self.jobs {
            jobs.shutdown();
        }
        if let Some(mut w) = worker {
            w.stop();
        }
        self.backend.teardown();
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.handle_event(&mut Hosted(host), event);
    }

    fn card(&mut self) -> Option<CardSpec> {
        let mut props = self.source_words();
        props["origin"] = json!(VB_CABLE_ORIGIN);
        props["donationware"] = json!(VB_CABLE_DONATIONWARE);
        props["donate-text"] = json!(strip_tags(&tr(DONATE)));
        props["gain-max"] = json!(self.max_gain_db);
        props["gain-min"] = json!(GAIN_MIN_DB);
        props["gain-text"] = json!("0 dB");
        props["mute-text"] = json!(tr("Mute"));
        Some(CardSpec { ui: UiSpec { source: SlintSource::Text(UI.into()), component: "MicrophoneCard".into(), props }, region: "left".into() })
    }

    fn tray_actions(&mut self) -> Vec<TrayAction> {
        vec![self.tray()]
    }

    fn on_tray_action(&mut self, host: &mut dyn Host, id: &str) {
        if id == TRAY_MUTE {
            let on = !self.muted;
            self.mute_by_hand(&mut Hosted(host), on);
        }
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let group = tr("Microphone");
        let verbs = [("toggle", tr("Mute or unmute")), ("on", tr("Mute")), ("off", tr("Unmute")),
                     ("hold", tr("Push to talk or push to mute"))];
        let mut mute = toggle_params(Some(verbs));
        // In the list of shortcuts, where "mute or unmute" alone doesn't say what
        mute[0]["describe"] = json!(tr("Mic: {name}"));
        mute[0]["lower"] = json!(true);
        let span = (self.max_gain_db - GAIN_MIN_DB) as f64;
        let mut actions = vec![
            ActionSpec { id: "microphone.mute".into(), label: tr("Mute"), group: group.clone(), params: mute,
                         repeats: false, on_release: true, current: None, keywords: tr_ctx("search", "push to talk silence") },
            ActionSpec { id: "microphone.on".into(), label: tr("Phone mic"), group: group.clone(), params: toggle_params(None),
                         repeats: false, on_release: true, current: None, keywords: String::new() },
            ActionSpec {
                id: "microphone.gain".into(), label: tr("Gain"), group,
                params: vec![
                    json!({"name": "op", "label": tr("Does"), "kind": "choice", "default": "up",
                           "choices": [["up", tr("Increase by")], ["down", tr("Decrease by")], ["set", tr("Set to")], ["reset", tr("Reset to default")]]}),
                    json!({"name": "amount", "label": tr("By"), "kind": "number", "default": 3, "minimum": 0, "maximum": span,
                           "decimals": 0, "suffix": " dB", "shown_if": ["op", ["up", "down"]]}),
                    json!({"name": "value", "label": tr("Value"), "kind": "number", "default": null, "minimum": GAIN_MIN_DB,
                           "maximum": self.max_gain_db, "decimals": 0, "suffix": " dB", "shown_if": ["op", ["set"]]}),
                ],
                repeats: true, on_release: false, current: Some(self.gain_db as f64), keywords: tr_ctx("search", "volume loudness"),
            },
        ];
        if !self.inputs.is_empty() {
            actions.push(ActionSpec {
                id: "microphone.input".into(), label: tr("Phone mic input"), group: tr("Microphone"),
                params: vec![
                    json!({"name": "op", "label": tr("Does"), "kind": "choice", "default": "next",
                           "choices": [["next", tr("Next")], ["previous", tr("Previous")], ["set", tr("Pick")]]}),
                    json!({"name": "option", "label": tr("Option"), "kind": "choice", "default": "",
                           "choices": self.inputs.iter().map(|(id, name)| json!([id, name])).collect::<Vec<_>>(), "shown_if": ["op", ["set"]]}),
                ],
                repeats: false, on_release: false, current: None, keywords: String::new(),
            });
        }
        actions
    }

    fn why_not(&mut self, _host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        match (id, &self.elsewhere) {
            ("microphone.mute", _) => self.unmutes_nothing(params["mode"].as_str().unwrap_or("toggle")).then(|| tr(MIC_FIRST)),
            ("microphone.on", _) if params["mode"] == "off" => None,
            _ if self.mic_of().is_none() => Some(tr(NO_MIC_TIP)),
            ("microphone.on", other) => other.is_some().then(|| tr("Not streaming")),
            (_, Some((_, name))) if self.enabled => Some(on_elsewhere(name)),
            _ => (!self.here()).then(|| tr(MIC_FIRST)),
        }
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        let mut h = Hosted(host);
        self.catch_up(&mut h);
        self.run(&mut h, id, params)
    }

    fn release_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) {
        self.release(&mut Hosted(host), id, params);
    }

    fn switched_on(&self) -> Option<Switched> {
        // The mic of a camera behind the panels is as live as this one's
        Some(Switched::new(self.enabled, &self.elsewhere.as_ref().map(|(_, name)| on_for(name)).unwrap_or_default()))
    }

    fn set_switched_on(&mut self, host: &mut dyn Host, on: bool, _was: &Value) {
        let h = &mut Hosted(host);
        self.catch_up(h);
        self.switch(h, on);
        self.show_toggle(h);
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if event.ui == "card" {
            self.handle_ui(&mut Hosted(host), event);
        }
    }

    fn on_phone_state(&mut self, host: &mut dyn Host, state: &Value) {
        let mut h = Hosted(host);
        self.catch_up(&mut h);
        self.phone_state(&mut h, state);
    }

    fn on_stream_start(&mut self, host: &mut dyn Host, stream: &StreamInfo) {
        let mut h = Hosted(host);
        self.comes_to(&stream.source_id);
        self.catch_up(&mut h);
        self.stream_started(&mut h, &stream.source_id);
    }

    fn on_stream_stop(&mut self, host: &mut dyn Host) {
        let mut h = Hosted(host);
        self.catch_up(&mut h);
        self.stream_stopped(&mut h);
    }

    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        use telescope_core::settings::SettingSpec;
        vec![
            SettingSpec::number("gain_db", "How much louder or quieter the microphone is made (the phone may hold the top lower)", GAIN_MIN_DB as f64, GAIN_MAX_DB as f64, 0, 0.0).unit("dB"),
            SettingSpec::switch("auto_level", "Whether the volume is evened out by itself", false),
            SettingSpec::switch("noise_reduction", "Whether background noise is taken out of the microphone", false),
        ]
    }

    fn preset_words(&self, saved: &Value) -> String {
        let state = telescope_core::settings::on_words(saved);
        match saved["gain_db"].as_i64().unwrap_or(0) as i32 {
            0 => state,
            gain => format!("{state}, {} dB", signed_db(gain)),
        }
    }

    fn get_config(&self) -> Value {
        let mut cfg = json!({"enabled": self.pending.unwrap_or(self.enabled), "gain_db": self.gain_db, "auto_level": self.auto_level,
                             "noise_reduction": self.noise_reduction});
        if !self.picked_input.is_empty() {
            cfg["phone_mic"] = json!(self.picked_input);
        }
        if self.muted {
            cfg["muted"] = json!(true);
        }
        cfg
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        let gain = match cfg.get("gain_db") {
            Some(Value::Number(n)) => n.as_f64().map_or(0, |f| f as i32),
            Some(Value::String(s)) => s.trim().parse::<i32>().unwrap_or(0),
            Some(Value::Bool(b)) => *b as i32,
            _ => 0,
        };
        // the slider holds it inside the range, once that is known
        self.gain_db = gain.clamp(GAIN_MIN_DB, if self.max_gain_told { self.max_gain_db } else { GAIN_TOP_DB });
        self.auto_level = py::truthy(cfg.get("auto_level"));
        // kept for when RNNoise can be loaded again
        self.noise_reduction = py::truthy(cfg.get("noise_reduction"));
        self.picked_input = cfg.get("phone_mic").and_then(Value::as_str).unwrap_or_default().to_string();
        if let Some(w) = &self.worker {
            w.set_gain(10f32.powf(self.gain_db as f32 / 20.0));
            w.set_auto_level(self.auto_level);
            w.set_noise_reduction(self.noise_reduction && self.nr_problem.is_empty());
        }
        self.pending = Some(py::truthy(cfg.get("enabled")));
        self.muted |= !self.begun && cfg.get("muted") == Some(&Value::Bool(true));
        self.hush.set(self.muted);
        Ok(())
    }

    /// A preset brings back the sound settings (gain, auto level, noise reduction) and leaves the microphone on or off as it is. A preset
    /// that lacks one of them leaves it as it is too.
    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        // The microphone follows its own stream. A preset of another source's isn't about it, and would change another phone's sound
        if let (Some(on), Some(focused)) = (&self.stream, host.focused_source_id()) {
            if *on != focused {
                return Ok(());
            }
        }
        let mut merged = self.get_config();
        for key in ["gain_db", "auto_level", "noise_reduction"] {
            if let Some(v) = cfg.get(key) {
                merged[key] = v.clone();
            }
        }
        self.set_config(&merged)?;
        self.render(&mut Hosted(host));
        Ok(())
    }

    /// A mute isn't part of a preset.
    fn preset_config(&self) -> Value {
        let mut cfg = self.get_config();
        cfg.as_object_mut().map(|cfg| cfg.remove("muted"));
        cfg
    }

    /// An undo switches the microphone back as well, unless it's on another camera's stream by now.
    fn put_back(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.apply_preset(host, cfg)?;
        if cfg.get("muted").is_some_and(|m| *m != json!(true)) {
            self.mute_by_hand(&mut Hosted(host), false); // it was an AI app that muted
        }
        let theirs = matches!((&self.stream, host.focused_source_id()), (Some(on), Some(focused)) if *on != focused);
        if let Some(on) = cfg.get("enabled").and_then(Value::as_bool).filter(|_| !theirs) {
            let mut h = Hosted(host);
            self.pending = None;
            self.switch(&mut h, on);
            self.show_toggle(&mut h);
        }
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let enabled = self.pending.unwrap_or(self.enabled);
        if !enabled {
            return vec![("Microphone".into(), "off".into())];
        }
        let mut text = format!("on, {}", if self.worker.is_some() { "running" } else { "not running" });
        if self.gain_db != 0 {
            text += &format!(", gain {:+} dB", self.gain_db);
        }
        if self.auto_level {
            text += ", auto level";
        }
        if self.noise_reduction {
            text += if self.nr_problem.is_empty() { ", noise reduction" } else { ", noise reduction unavailable" };
        }
        if self.muted {
            text += ", muted";
        }
        vec![("Microphone".into(), text)]
    }
}

/// What a panic said, as Python's str(exception).
fn panic_text(e: &Box<dyn std::any::Any + Send>) -> String {
    e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default()
}

/// A link's words without its markup: the card shows it as a button that opens VB-Audio's page.
fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in html.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
#[path = "plugin_tests.rs"]
mod tests;
