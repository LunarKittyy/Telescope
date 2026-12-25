//! The Privacy blur plugin: when more than one person is in the picture, blurs all of it or puts the wait screen up instead. Kept as small as it can be, so anything it gets wrong is the people detection's doing.

use crate::vision_row;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use telescope_core::controls::{button, choice, switch, Controls};
use telescope_core::event::Event;
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, Touch};
use telescope_core::host::Host;
use telescope_core::i18n::{n_, tr};
use telescope_core::image::with_spares;
use telescope_core::people;
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, StreamInfo, Switched};
use telescope_core::pose::Person;
use telescope_core::time::monotonic_ns;
use telescope_core::ui::{ActionSpec, UiEvent};
use telescope_core::vision::{self, FIRST_LOOKS};

pub const NAME: &str = "privacy_blur";
/// What it tells the host of streams it hides until people have been looked for under.
const FIRST_LOOK: &str = "privacy_blur.first_look";
/// What it asks the host and the Wait screen for things under.
const TITLE: &str = n_("Privacy blur");
/// The two controls that blur.
const BLURS: &[&str] = &["on", "now"];
/// Under the name on the wait screen while it covers the picture, so it doesn't read as a broken camera.
const COVER_NOTE: &str = n_("Paused for privacy");
/// What happens while more than one person is in the picture: all of it gets blurred, or the wait screen goes up in place of it.
pub const MODES: [(&str, &str); 2] = [("blur", n_("Blur the whole picture")), ("wait", n_("Show the wait screen"))];
/// The modes a key binding may still name from before they went: they mean the whole picture, as a saved mode does.
const GONE: [&str; 2] = ["Blur the others", "Blur all but me"];
/// Blurring stops once there's been one person (or nobody) in every update for this long, in seconds. People are counted raw, so a second person the model loses for a moment shouldn't end it, and four seconds still feels quick once they've gone.
pub const OFF_S: f64 = 4.0;
/// A stream that starts is shown after this many looks that found nobody. With one person it takes all of FIRST_LOOKS, since the model often finds the second one later.
const NOBODY_LOOKS: u32 = 6;
/// And after this long with fewer looks, on a slow computer.
const FIRST_LOOKS_S: f64 = 1.0;

/// When to blur, from how many people the latest update found: on at the first update that says two or more, off once it has said one or none for OFF_S.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trigger {
    pub on: bool,
    calm_since: Option<f64>,
}

impl Trigger {
    pub fn update(&mut self, count: u32, now: f64) -> bool {
        if count >= 2 {
            self.on = true;
            self.calm_since = None;
        } else if self.on {
            let since = *self.calm_since.get_or_insert(now);
            if now - since >= OFF_S {
                self.on = false;
                self.calm_since = None;
            }
        }
        self.on
    }
}

/// How many of these people have a usable box: what the model found, not what tracking has made steady.
pub fn found_in(people: &[Value]) -> u32 {
    people.iter().filter_map(Person::from_value).filter(|p| people::box_of(p).is_some()).count() as u32
}

/// The streams people have been looked for on. With the automatic switch on, any other is blurred until they have: a stream that starts doesn't show who is there first.
#[derive(Default)]
struct Looked {
    /// The switch is on and people can be looked for.
    waits: AtomicBool,
    streams: Mutex<HashSet<String>>,
    /// The streams with more than one person in them, each by its own count.
    crowded: Mutex<HashSet<String>>,
    /// The shown stream while the wait screen is over it.
    covered: Mutex<Option<String>>,
}

impl Looked {
    fn streams(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.streams.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn crowded(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.crowded.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether this stream is hidden by itself, whatever the shown one does.
    fn hides(&self, source_id: &str) -> bool {
        self.waits_for(source_id) || self.crowded().contains(source_id)
    }

    fn waits_for(&self, source_id: &str) -> bool {
        self.waits.load(Ordering::Relaxed) && !self.streams().contains(source_id)
    }
}

/// The step every stream gets. What hides a stream is read live, since one behind the panels keeps the step it was handed.
struct Step {
    /// The wait screen is in the steps this one was handed out with.
    covered: bool,
    shown_blurs: Arc<AtomicBool>,
    looked: Arc<Looked>,
    spares: Vec<Vec<u8>>,
}

impl Step {
    /// Whether this stream's picture is hidden now.
    fn wanted(&self, source_id: &str) -> bool {
        self.shown_blurs.load(Ordering::Relaxed) || self.looked.hides(source_id)
    }
}

impl CpuStep for Step {
    fn hides(&self) -> bool {
        true
    }

    /// With nobody to hide the picture can stay on the graphics card. The pipeline asks again right before the step's turn.
    fn idle(&self, source_id: Option<&str>, _cut_out: bool) -> bool {
        source_id.is_some_and(|id| !self.wanted(id))
    }

    fn touch(&self, ctx: &dyn FrameContext) -> Touch {
        if self.wanted(ctx.source_id()) { Touch::Changes } else { Touch::Nothing }
    }

    fn process(&mut self, frame: &mut Frame, ctx: &dyn FrameContext) {
        // The wait screen goes over the picture further on, but not for certain on a stream the panels have left
        let covered = self.covered && self.looked.covered.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(ctx.source_id());
        if covered || !self.wanted(ctx.source_id()) {
            return;
        }
        let mut spares = std::mem::take(&mut self.spares);
        with_spares(&mut spares, || crate::whole_blur::blur_whole(frame));
        self.spares = spares;
    }
}

pub struct PrivacyBlurPlugin {
    controls: Controls,
    /// When each running stream is hidden, by its own people count only.
    triggers: HashMap<String, Trigger>,
    /// The shown stream is hidden, and all the others with it.
    active: bool,
    /// Asked for people (the switch is on, or Blur now is down).
    wanting: bool,
    /// Asked for frames to keep running (the automatic switch is on).
    keeping_frames: bool,
    /// The shown stream at the last hook with a host.
    shown: String,
    covered: bool,
    asked_cover: bool,
    /// The streams the wait screen was last asked for, each because of its own count.
    asked_streams: Vec<String>,
    /// What the host was last told with set_hiding for each stream, and under an empty id for those without an answer of their own.
    told_hiding: HashMap<String, bool>,
    shown_blurs: Arc<AtomicBool>,
    looked: Arc<Looked>,
    /// The looks each stream still waiting for that has had: how many, the most people one found and when the first was.
    looks: HashMap<String, (u32, u32, f64)>,
    /// The streams the host was last told are hidden until people have been looked for.
    told_waiting: HashSet<String>,
    /// set_config has no host: the rest of it happens with the next hook that has one.
    pending: bool,
    clock: Box<dyn Fn() -> f64 + Send>,
}

impl Default for PrivacyBlurPlugin {
    fn default() -> Self {
        PrivacyBlurPlugin::new()
    }
}

impl PrivacyBlurPlugin {
    pub fn new() -> PrivacyBlurPlugin {
        PrivacyBlurPlugin::with_clock(Box::new(|| monotonic_ns() as f64 / 1e9))
    }

    /// With the clock that says how long people have been gone, in seconds.
    pub fn with_clock(clock: Box<dyn Fn() -> f64 + Send>) -> PrivacyBlurPlugin {
        PrivacyBlurPlugin {
            controls: Controls::new(NAME, TITLE, n_("Blur the whole picture or show the wait screen when more than one person is in it."), "eye-off", vec![
                switch("on", TITLE, false).in_header().unlisted().tip(n_("Blur automatically when more than one person is in the picture."))
                    .shortcut("privacy_blur.auto", n_("Privacy blur when someone walks in")),
                choice("mode", n_("What happens"), &MODES).icon("eye-off").tip(n_("What happens while more than one person is in the picture."))
                    .about("What is shown while hidden").options_about(&["The whole picture blurred", "The wait screen"])
                    .shortcut("privacy_blur.mode", n_("Privacy blur: what happens")),
                button("now", n_("Blur now")).icon("blur").tip(n_("Blur the picture until you click again.")).shortcut("privacy_blur.now", n_("Blur now")).with_vision(),
            ]).resets(n_("Set what happens with more than one person back to default.")),
            triggers: HashMap::new(),
            active: false,
            wanting: false,
            keeping_frames: false,
            shown: String::new(),
            covered: false,
            asked_cover: false,
            asked_streams: Vec::new(),
            told_hiding: HashMap::new(),
            shown_blurs: Arc::new(AtomicBool::new(false)),
            looked: Arc::default(),
            looks: HashMap::new(),
            told_waiting: HashSet::new(),
            pending: true,
            clock,
        }
    }

    /// Whether the wait screen is wanted now.
    fn wants_cover(&self) -> bool {
        self.active && self.controls.picked("mode") == "wait"
    }

    /// The part of update that needs no host: whether frames get blurred now, from the switches and the people count.
    fn work_out(&mut self) {
        if !self.controls.on("on") {
            self.triggers.clear();
        }
        *self.looked.crowded() = self.triggers.iter().filter(|(_, t)| t.on).map(|(id, _)| id.clone()).collect();
        self.active = self.controls.on("now") || self.triggers.get(&self.shown).is_some_and(|t| t.on);
    }

    /// Frames, what's asked of others, and the card.
    fn update(&mut self, host: &mut dyn Host) {
        let auto = self.controls.on("on");
        let want = auto || self.controls.on("now");
        if want != self.wanting {
            self.wanting = want;
            host.want_people(TITLE, want);
        }
        // A paused stream sees nobody enter, and would send clear frames on waking until people are found again
        if auto != self.keeping_frames {
            self.keeping_frames = auto;
            host.want_frames(TITLE, auto);
        }
        self.shown = host.focused_source_id().unwrap_or_default();
        let before = (self.active, self.covered && self.wants_cover());
        self.work_out();
        // Without the model nobody will ever be found, and the card says so
        let waits = auto && !matches!(host.vision_state().as_str(), vision::MISSING | vision::FAILED);
        if waits && !self.looked.waits.load(Ordering::Relaxed) {
            // What runs already has been on show
            self.looked.streams().extend(Self::running(host));
        }
        self.looked.waits.store(waits, Ordering::Relaxed);
        self.shown_blurs.store(self.active, Ordering::Relaxed);
        *self.looked.covered.lock().unwrap_or_else(|e| e.into_inner()) = (self.covered && self.wants_cover()).then(|| self.shown.clone());
        self.tell_hiding(host);
        if before != (self.active, self.covered && self.wants_cover()) {
            host.refresh_frame_step();
        }
        // Before letting go of the shown one: a crowded camera the panels leave stays covered in between
        let mut streams: Vec<String> = if self.controls.picked("mode") == "wait" { self.looked.crowded().iter().cloned().collect() } else { Vec::new() };
        streams.sort();
        if streams != self.asked_streams {
            self.asked_streams = streams.clone();
            let note = (!streams.is_empty()).then(|| tr(COVER_NOTE));
            host.emit(Event::StreamsCoverRequested { owner: TITLE.into(), streams, note });
        }
        let want_cover = self.wants_cover();
        if want_cover != self.asked_cover {
            self.asked_cover = want_cover;
            // Wait screen answers through stream_covered
            host.emit(Event::CoverRequested { owner: TITLE.into(), on: want_cover, note: want_cover.then(|| tr(COVER_NOTE)) });
        }
        self.tell_waiting(host);
        self.show(host);
    }

    /// Only blurring or covering hides anything: the step it always hands out does nothing the rest of the time. A stream that had an answer of its own is read by that one, and "" is for the others.
    fn tell_hiding(&mut self, host: &mut dyn Host) {
        let crowded = self.looked.crowded().clone();
        let mut ids: Vec<String> = self.told_hiding.keys().chain(&crowded).filter(|id| **id != self.shown).cloned().collect();
        ids.extend([self.shown.clone(), String::new()]);
        for id in ids {
            let on = self.active || crowded.contains(&id);
            if self.told_hiding.insert(id.clone(), on) != Some(on) {
                host.set_hiding(NAME, (!id.is_empty()).then_some(id.as_str()), on);
            }
        }
    }

    /// The streams that run now.
    fn running(host: &dyn Host) -> HashSet<String> {
        let shown = host.focused_source_id().filter(|id| host.is_streaming_from(Some(id)));
        host.background_streams().into_iter().map(|s| s.source_id).chain(shown).collect()
    }

    /// Streams still waiting for the first look are hidden too, each by itself: photos nobody presses for wait with them.
    fn tell_waiting(&mut self, host: &mut dyn Host) {
        let waiting: HashSet<String> = Self::running(host).into_iter().filter(|id| self.looked.waits_for(id)).collect();
        for id in self.told_waiting.symmetric_difference(&waiting) {
            host.set_hiding(FIRST_LOOK, Some(id), waiting.contains(id));
        }
        self.told_waiting = waiting;
    }

    fn show(&mut self, host: &mut dyn Host) {
        let problem = if self.wants_cover() && !self.covered { tr("With Wait screen switched off in Plugins the whole picture gets blurred instead.") } else { String::new() };
        self.controls.say(vision_row::props(&*host, self.controls.on("on") || !problem.is_empty(), &problem));
        self.controls.show(host);
    }

    fn catch_up(&mut self, host: &mut dyn Host) {
        if self.pending {
            self.pending = false;
            self.update(host);
        }
    }
}

impl Plugin for PrivacyBlurPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: TITLE.into(),
            about: n_("Blur the whole picture or show the wait screen when more than one person is in it. Privacy isn't guaranteed because the vision models can miss someone.").into(),
            when_off: n_("Without the Privacy blur plugin there's no Privacy blur card and nothing gets hidden when someone walks in.").into(),
            category: "vision".into(),
            icon: "eye_off".into(),
            optional: true,
            needs_vision: true,
            limited: true,
            all_cameras: n_("Each camera is checked for people separately. While the camera you're viewing is hidden, all the others are too.").into(),
            frame_stage: FrameStage::Privacy,
            ..Default::default()
        }
    }

    fn card_controls_mut(&mut self) -> Option<&mut Controls> {
        Some(&mut self.controls)
    }

    fn card_controls(&self) -> Option<&Controls> {
        Some(&self.controls)
    }

    fn switched_on(&self) -> Option<Switched> {
        let detail = if self.controls.on("now") { tr("Blur now") } else { String::new() };
        Some(Switched { detail, ..self.controls.any_on(BLURS) })
    }

    fn set_switched_on(&mut self, host: &mut dyn Host, on: bool, was: &Value) {
        self.controls.set_any_on(host, BLURS, on, was);
        self.on_control(host, "on");
    }

    fn on_control(&mut self, host: &mut dyn Host, key: &str) {
        if key == "on" {
            self.triggers.clear();
        }
        if key == "now" {
            host.schedule_save(); // it's kept over a restart
        }
        self.update(host);
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.update(host);
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        for sid in std::mem::take(&mut self.told_waiting) {
            host.set_hiding(FIRST_LOOK, Some(&sid), false);
        }
        for (sid, on) in std::mem::take(&mut self.told_hiding) {
            if on {
                host.set_hiding(NAME, (!sid.is_empty()).then_some(sid.as_str()), false);
            }
        }
        if !std::mem::take(&mut self.asked_streams).is_empty() {
            host.emit(Event::StreamsCoverRequested { owner: TITLE.into(), streams: Vec::new(), note: None });
        }
        if self.asked_cover {
            host.emit(Event::CoverRequested { owner: TITLE.into(), on: false, note: None });
        }
        if self.wanting {
            host.want_people(TITLE, false);
        }
        if self.keeping_frames {
            self.keeping_frames = false;
            host.want_frames(TITLE, false);
        }
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.catch_up(host);
        self.controls.hear(host, event);
        if vision_row::changes_it(event) {
            self.update(host);
        }
        match event {
            // the model's own count of this update, not the steadied one in PeopleTracked
            Event::PeopleSeen { source_id, people } if self.controls.on("on") && host.is_streaming_from(Some(source_id)) => {
                let now = (self.clock)();
                self.triggers.entry(source_id.clone()).or_default().update(found_in(people), now);
                self.update(host);
            }
            Event::StreamCovered { covered } => {
                self.covered = *covered;
                self.update(host);
            }
            Event::StreamsChanged { .. } => {
                // A restart is back in a moment with what was found before it
                if !host.is_restarting() {
                    let running = Self::running(host);
                    self.looked.streams().retain(|id| running.contains(id));
                    self.looks.retain(|id, _| running.contains(id));
                    self.triggers.retain(|id, _| running.contains(id));
                }
                self.update(host);
            }
            _ => {}
        }
        // Only once the count is in, or a stream with two people would be clear in between. One from before a stop says nothing about the next start
        if let Event::PeopleSeen { source_id, people } = event {
            if host.is_streaming_from(Some(source_id)) && !self.looked.streams().contains(source_id) {
                let now = (self.clock)();
                let (looks, most, since) = self.looks.entry(source_id.clone()).or_insert((0, 0, now));
                *looks += 1;
                *most = found_in(people).max(*most);
                let enough = if *most == 0 { NOBODY_LOOKS } else { FIRST_LOOKS };
                if *most >= 2 || *looks >= enough || now - *since >= FIRST_LOOKS_S {
                    self.looks.remove(source_id);
                    self.looked.streams().insert(source_id.clone());
                    self.tell_waiting(host);
                }
            }
        }
    }

    fn on_focus_lost(&mut self, host: &mut dyn Host) {
        // It isn't a stop: the stream goes on by its own count
        self.catch_up(host);
    }

    fn on_focus_gained(&mut self, host: &mut dyn Host, _stream: &StreamInfo) {
        self.catch_up(host);
        let sid = host.focused_source_id().unwrap_or_default();
        if self.controls.on("on") && !self.triggers.contains_key(&sid) {
            let mut trigger = Trigger::default();
            trigger.update(host.tracked_people(Some(&sid)).1, (self.clock)());
            self.triggers.insert(sid, trigger);
        }
        self.update(host);
    }

    fn on_camera_off(&mut self, host: &mut dyn Host) {
        // Someone can walk in before it's on again
        let sid = host.focused_source_id().unwrap_or_default();
        self.looks.remove(&sid);
        self.looked.streams().remove(&sid);
        self.tell_waiting(host);
    }

    fn on_stream_stop(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
        let sid = host.focused_source_id().unwrap_or_default();
        if host.is_restarting() {
            return; // back in a moment, and still hidden from its first frame if someone was there
        }
        self.looks.remove(&sid);
        self.looked.streams().remove(&sid);
        self.triggers.remove(&sid);
        self.update(host);
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let mut actions = self.controls.actions();
        // Blur now first
        actions.rotate_right(1);
        actions
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        self.catch_up(host);
        if let Some(key) = self.controls.on_ui(host, event) {
            self.on_control(host, &key);
        }
        self.show(host);
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        self.catch_up(host);
        let mut params = params.clone();
        if id == "privacy_blur.mode" && params.get("option").and_then(Value::as_str).is_some_and(|o| GONE.contains(&o)) {
            params["option"] = json!(MODES[0].1);
        }
        let (said, changed) = self.controls.run_action(host, id, &params)?;
        if let Some(key) = changed {
            self.on_control(host, &key);
        }
        Some(said)
    }

    fn frame_step(&mut self) -> Option<FrameStep> {
        Some(FrameStep::Cpu(Box::new(Step { spares: Vec::new(), covered: self.covered && self.wants_cover(), shown_blurs: self.shown_blurs.clone(), looked: self.looked.clone() })))
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        let auto = self.controls.on("on");
        // A saved mode that's gone (Blur the others, Blur all but me) isn't an option, so it means the whole picture
        self.controls.set_config(cfg);
        if cfg.get("now") == Some(&Value::Bool(true)) {
            self.controls.set("now", json!(true));
        }
        if auto != self.controls.on("on") {
            self.triggers.clear();
        }
        self.work_out();
        self.shown_blurs.store(self.active, Ordering::Relaxed);
        // what it asks of the others and the card: the next hook with a host
        self.pending = true;
        Ok(())
    }

    /// Blur now stays on until it's clicked again, also when Telescope restarts in between.
    fn get_config(&self) -> Value {
        let mut cfg = self.controls.config();
        if self.controls.on("now") {
            cfg["now"] = json!(true);
        }
        cfg
    }

    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.set_config(cfg)?;
        self.catch_up(host);
        host.refresh_frame_step();
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let state = if self.active { "blurring" } else if self.controls.on("on") { "on" } else { "off" };
        vec![("Privacy blur".into(), format!("{state}, {}", self.controls.picked("mode")))]
    }
}

#[cfg(test)]
#[path = "privacy_blur_tests.rs"]
mod tests;
