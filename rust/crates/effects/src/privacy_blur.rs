//! The Privacy blur plugin: when more than one person is in the picture, blurs all of it or puts the wait screen up instead. Kept as small as it can be, so anything it gets wrong is the people detection's doing.

use crate::cpu::Rgb;
use crate::vision_row;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use telescope_core::controls::{button, choice, switch, Controls};
use telescope_core::event::Event;
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, Touch};
use telescope_core::host::Host;
use telescope_core::i18n::{n_, tr};
use telescope_core::image::{planes_up_to_420, rgb_planes, small_rgb, spare_bytes, with_spares};
use telescope_core::frame::PixelFormat;
use telescope_core::people;
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, StreamInfo};
use telescope_core::pose::Person;
use telescope_core::time::monotonic_ns;
use telescope_core::ui::{ActionSpec, UiEvent};

pub const NAME: &str = "privacy_blur";
/// What it asks the host and the Wait screen for things under.
const TITLE: &str = n_("Privacy blur");
/// Under the name on the wait screen while it covers the picture, so it doesn't read as a broken camera.
const COVER_NOTE: &str = n_("Paused for privacy");
/// What happens while more than one person is in the picture: all of it gets blurred, or the wait screen goes up in place of it.
pub const MODES: [(&str, &str); 2] = [("blur", n_("Blur the whole picture")), ("wait", n_("Show the wait screen"))];
/// The modes a key binding may still name from before they went: they mean the whole picture, as a saved mode does.
const GONE: [&str; 2] = ["Blur the others", "Blur all but me"];
/// Blurring stops once there's been one person (or nobody) in every update for this long, in seconds. People are counted raw, so a second person the model loses for a moment shouldn't end it, and four seconds still feels quick once they've gone.
pub const OFF_S: f64 = 4.0;
/// The blur is worked out at a sixteenth of the size.
const SMALL: usize = 16;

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

    pub fn reset(&mut self) {
        *self = Trigger::default();
    }
}

/// How many of these people have a usable box: what the model found, not what tracking has made steady.
pub fn found_in(people: &[Value]) -> u32 {
    people.iter().filter_map(Person::from_value).filter(|p| people::box_of(p).is_some()).count() as u32
}

/// frame blurred past recognising anyone, at a sixteenth of the size and scaled back up.
pub fn blurred(frame: &Rgb) -> Rgb {
    frame.shrink((frame.w / SMALL).max(1), (frame.h / SMALL).max(1)).blur(2.0).linear_exact(frame.w, frame.h)
}

/// `blurred` for a frame in I420, done on its planes: the frame is shrunk and blurred small as a picture and its planes scaled back up into the new frame, so no RGB picture is made at the frame's size. False for a frame in another format, which the caller blurs as RGB.
fn blur_planes(frame: &mut Frame) -> bool {
    let (w, h) = (frame.width as usize, frame.height as usize);
    if frame.format != PixelFormat::I420 || w < 2 || h < 2 || frame.i420_planes().is_none() {
        return false;
    }
    let (sw, sh) = ((w / SMALL).max(1), (h / SMALL).max(1));
    let Some(small) = small_rgb(frame, sw, sh, false) else { return false };
    let small = Rgb { w: sw, h: sh, data: small }.blur(2.0);
    let mut out = spare_bytes(frame.data.len());
    planes_up_to_420(&rgb_planes(&small.data), (sw, sh), &mut out, (w, h));
    frame.replace_data(out);
    true
}

/// The step every stream gets: what it was handed out with stays when the panels move away, and a stream left behind blurs whenever the shown one does.
struct Step {
    active: bool,
    covered: bool,
    shown_blurs: Arc<AtomicBool>,
    spares: Vec<Vec<u8>>,
}

impl CpuStep for Step {
    fn hides(&self) -> bool {
        true
    }

    fn touch(&self, _ctx: &dyn FrameContext) -> Touch {
        if self.active || self.shown_blurs.load(Ordering::Relaxed) { Touch::Changes } else { Touch::Nothing }
    }

    fn process(&mut self, frame: &mut Frame, _ctx: &dyn FrameContext) {
        // the wait screen goes over the picture further on, so there's nothing to blur while it's up
        let blurs = if self.active { !self.covered } else { self.shown_blurs.load(Ordering::Relaxed) };
        if !blurs {
            return;
        }
        let mut spares = std::mem::take(&mut self.spares);
        with_spares(&mut spares, || {
            if blur_planes(frame) {
                return;
            }
            if let Some(rgb) = Rgb::from_frame(frame) {
                blurred(&rgb).write_to(frame);
            }
        });
        self.spares = spares;
    }
}

pub struct PrivacyBlurPlugin {
    controls: Controls,
    trigger: Trigger,
    active: bool,
    /// Asked for people (the switch is on, or Blur now is down).
    wanting: bool,
    /// Asked for frames to keep running (the automatic switch is on).
    keeping_frames: bool,
    behind: HashMap<String, Trigger>,
    covered: bool,
    asked_cover: bool,
    /// What the host was last told with set_hiding for each stream (an empty id is no stream), so a frozen stream keeps its own answer.
    told_hiding: HashMap<String, bool>,
    shown_blurs: Arc<AtomicBool>,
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
            trigger: Trigger::default(),
            active: false,
            wanting: false,
            keeping_frames: false,
            behind: HashMap::new(),
            covered: false,
            asked_cover: false,
            told_hiding: HashMap::new(),
            shown_blurs: Arc::new(AtomicBool::new(false)),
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
        self.active = self.controls.on("now") || (self.controls.on("on") && self.trigger.on);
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
        let before = (self.active, self.covered && self.wants_cover());
        self.work_out();
        self.shown_blurs.store(self.active, Ordering::Relaxed);
        // Only blurring or covering hides anything: the step it always hands out does nothing the rest of the time
        // A stream with its own answer is read by it; the every-stream one ("") is for the others, and says blurring while any stream still is
        let sid = host.focused_source_id().unwrap_or_default();
        if !sid.is_empty() && self.told_hiding.get(&sid) != Some(&self.active) {
            self.told_hiding.insert(sid.clone(), self.active);
            host.set_hiding(NAME, Some(sid.as_str()), self.active);
        }
        let any = self.active || self.told_hiding.iter().any(|(id, on)| !id.is_empty() && *on);
        if self.told_hiding.get("") != Some(&any) {
            self.told_hiding.insert(String::new(), any);
            host.set_hiding(NAME, None, any);
        }
        if before != (self.active, self.covered && self.wants_cover()) {
            host.refresh_frame_step();
        }
        let want_cover = self.wants_cover();
        if want_cover != self.asked_cover {
            self.asked_cover = want_cover;
            // Wait screen answers through stream_covered
            host.emit(Event::CoverRequested { owner: TITLE.into(), on: want_cover, note: want_cover.then(|| tr(COVER_NOTE)) });
        }
        self.show(host);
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

    fn set_trigger(&mut self, host: &mut dyn Host, trigger: Trigger) {
        self.trigger = trigger;
        self.update(host);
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
            in_presets: true,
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

    fn on_control(&mut self, host: &mut dyn Host, key: &str) {
        if key == "on" {
            self.trigger.reset();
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
        for (sid, on) in std::mem::take(&mut self.told_hiding) {
            if on {
                host.set_hiding(NAME, (!sid.is_empty()).then_some(sid.as_str()), false);
            }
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
            self.show(host);
        }
        match event {
            // the model's own count of this update, not the steadied one in PeopleTracked
            Event::PeopleSeen { source_id, people } if *source_id == host.focused_source_id().unwrap_or_default() => {
                if self.controls.on("on") {
                    let now = (self.clock)();
                    self.trigger.update(found_in(people), now);
                }
                self.update(host);
            }
            Event::StreamCovered { covered } => {
                self.covered = *covered;
                self.update(host);
            }
            _ => {}
        }
    }

    fn on_focus_lost(&mut self, host: &mut dyn Host) {
        // The stream carries on blurred (frame_step), and coming back to it picks up where it was
        self.catch_up(host);
        self.behind.insert(host.focused_source_id().unwrap_or_default(), self.trigger.clone());
    }

    fn on_focus_gained(&mut self, host: &mut dyn Host, _stream: &StreamInfo) {
        self.catch_up(host);
        let sid = host.focused_source_id().unwrap_or_default();
        if let Some(kept) = self.behind.remove(&sid) {
            self.set_trigger(host, kept);
            return;
        }
        let (_, count) = host.tracked_people(Some(&sid));
        let mut trigger = Trigger::default();
        if self.controls.on("on") {
            trigger.update(count, (self.clock)());
        }
        self.set_trigger(host, trigger);
    }

    fn on_stream_stop(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
        self.behind.remove(&host.focused_source_id().unwrap_or_default());
        if !host.is_streaming() {
            self.behind.clear();
        }
        self.set_trigger(host, Trigger::default());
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
        Some(FrameStep::Cpu(Box::new(Step { spares: Vec::new(), active: self.active, covered: self.covered && self.wants_cover(), shown_blurs: self.shown_blurs.clone() })))
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        let auto = self.controls.on("on");
        // A saved mode that's gone (Blur the others, Blur all but me) isn't an option, so it means the whole picture
        self.controls.set_config(cfg);
        if auto != self.controls.on("on") {
            self.trigger.reset();
        }
        self.work_out();
        self.shown_blurs.store(self.active, Ordering::Relaxed);
        // what it asks of the others and the card: the next hook with a host
        self.pending = true;
        Ok(())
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
