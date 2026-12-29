//! A shortcut for a camera behind the panels: a copy of the one plugin it belongs to goes there, gets that camera's settings by the hooks a real move of
//! the panels uses, and runs the action. The settings it has then are kept for that camera, what it told the camera or its stream goes there, and the
//! plugin itself never hears of it: what the copy told the window, the preview or the services is dropped.

use crate::host::Ctx;
use crate::shell::{Effect, State};
use crate::view_control::ViewController;
use crate::worker::OwnerSteps;
use serde_json::Value;
use telescope_core::config::PluginSection;
use telescope_core::event::Event;
use telescope_core::frame::{FrameStage, FrameStep};
use telescope_core::host::View;
use telescope_core::plugin::{load_config_tolerantly, Plugin, StreamInfo};

/// The visit under way.
pub(crate) struct Visiting {
    source: String,
    /// The stream the panels show and the source that is picked.
    home: (Option<String>, Option<String>),
    /// The other side of what set_away swaps.
    vc: ViewController,
    view: View,
    there: Vec<Guest>,
    /// The plugins that keep every camera's settings themselves and are turned to this one.
    turned: Vec<usize>,
    /// What they said on the bus there.
    events: Vec<Event>,
    /// The state is the visited camera's now, not the panels'.
    away: bool,
    /// A copy is getting its camera's settings, which changes nothing there.
    arriving: bool,
    /// How the panels left the view there is known.
    known: bool,
    /// The view there was changed.
    view_moved: bool,
    /// What at_home asked of the window.
    at_home: Vec<Effect>,
}

/// A copy at the visited camera, in its plugin's place.
struct Guest {
    i: usize,
    /// The plugin itself.
    home: Option<Box<dyn Plugin>>,
    /// The copy's settings as it came, which needn't be kept if they are the same by the end.
    came_with: Value,
}

/// A plugin's steps for the stream of a camera behind the panels.
pub struct StepsBehind {
    pub source: String,
    pub steps: OwnerSteps,
}

impl State {
    /// Whether this camera isn't the one the panels show.
    pub(crate) fn is_behind(&self, source: &str) -> bool {
        self.streams.source_id.as_deref().or(self.selected.as_deref()) != Some(source)
    }

    /// The camera an action is for, when it's one the panels don't show.
    pub(crate) fn behind_for(&self, params: &Value) -> Option<String> {
        params["camera"].as_str().filter(|id| !id.is_empty() && self.is_behind(id)).map(String::from)
    }

    /// A preset's part for a plugin that has no copy at the visited camera: its settings of that camera, or for one that belongs to no single
    /// camera (or has the visited one's settings now) itself.
    pub(crate) fn hand_config_elsewhere(&mut self, i: usize, cfg: &Value, at_home: impl FnOnce(&mut State)) {
        let Some(source) = self.visiting.as_ref().map(|v| v.source.clone()) else { return };
        let info = &self.slots[i].info;
        let its = self.streams.main.as_ref().is_some_and(|(main, _)| !info.follows_focus && *main == source);
        if !info.device_local || its {
            return self.at_home(at_home);
        }
        let mut config = crate::profiles::device_config(&self.settings_now(), Some(&source), &info.name);
        let mut cfg = cfg.clone();
        // As the plugin itself has it: a preset leaves the microphone on or off
        if let Some(cfg) = cfg.as_object_mut().filter(|_| info.name == "microphone") {
            cfg.shift_remove("enabled");
        }
        match (&mut config, &cfg) {
            (Value::Object(config), Value::Object(cfg)) => config.extend(cfg.clone()),
            (config, _) => *config = cfg.clone(),
        }
        self.keep_for_camera(i, &source, config);
    }

    pub(crate) fn is_visiting(&self) -> bool {
        self.visiting.is_some()
    }

    /// Whether a plugin that asks for something about the picture now does so only because its copy comes or goes.
    pub(crate) fn is_quiet(&self) -> bool {
        self.visiting.as_ref().is_some_and(|v| !v.away || v.arriving)
    }

    /// Whether a view set now is dropped: the camera has the one the panels left it with.
    pub(crate) fn keeps_view(&self) -> bool {
        self.visiting.as_ref().is_some_and(|v| !v.away || v.arriving && v.known)
    }

    /// The gate every stream's frames go through, which a visit leaves alone.
    pub(crate) fn panels_gate(&self) -> std::sync::Arc<crate::handover::ViewGate> {
        self.visiting.as_ref().filter(|v| v.away).map_or_else(|| self.vc.gate(), |v| v.vc.gate())
    }

    /// Something said on the bus during a visit stays there. The event again when there is none.
    pub(crate) fn say_there(&mut self, event: Event) -> Option<Event> {
        let quiet = self.is_quiet();
        let Some(v) = &mut self.visiting else { return Some(event) };
        if !quiet {
            v.events.push(event);
        }
        None
    }

    pub(crate) fn view_moved_there(&mut self) -> bool {
        self.visiting.as_mut().map(|v| v.view_moved = true).is_some()
    }

    /// Runs f with a copy of plugin i at this camera behind the panels, and hands the copy back. `again` is one a held key left waiting.
    pub(crate) fn at_camera<R>(&mut self, i: usize, source: &str, again: Option<Box<dyn Plugin>>, f: impl FnOnce(&mut dyn Plugin, &mut Ctx) -> R) -> (Option<R>, Option<Box<dyn Plugin>>) {
        let outer = std::mem::take(&mut self.effects);
        let colours = self.colour.shown_stages();
        let live = self.streams.live.iter().any(|id| id == source);
        let (vc, view, known) = self.vc.for_visit(source, self.session_behind(source), self.streams.behind_states.get(source));
        let home = (self.streams.source_id.clone(), self.selected.clone());
        self.visiting = Some(Box::new(Visiting { source: source.into(), home, vc, view, there: Vec::new(), turned: Vec::new(), events: Vec::new(), away: false, arriving: false, known, view_moved: false, at_home: Vec::new() }));
        self.calls += 1; // a save asked for waits until everybody is home
        self.set_away(true);
        let mut out = None;
        if self.come_along(i, again) {
            out = self.call(i, f);
            self.hear_there();
        }
        let effects = std::mem::take(&mut self.effects);
        let kept = self.for_the_camera(source, effects);
        self.stop_late();
        let copy = self.go_home(i);
        self.colour.set_shown_stages(colours);
        self.calls -= 1;
        self.effects.extend(outer);
        self.effects.extend(kept);
        if let Some(v) = self.visiting.take() {
            self.effects.extend(v.at_home);
            if live {
                self.vc.end_visit(source, v.vc, &v.view);
            }
        }
        if self.calls == 0 && std::mem::take(&mut self.save_after_call) {
            self.effects.push(Effect::SaveSoon);
        }
        (out, copy)
    }

    /// Nothing to do once the panels are there: the plugin itself has read the file.
    pub(crate) fn redo_elsewhere(&mut self, plugin: &str, camera: &str) {
        if let Some(i) = self.index(plugin).filter(|_| self.is_behind(camera)) {
            self.at_camera(i, camera, None, |p, host| p.redo(host));
        }
    }

    fn session_behind(&self, source: &str) -> u64 {
        self.streams.background.iter().find(|b| b.source_id == source).map_or(0, |b| b.session)
    }

    /// Runs f as if there were no visit: for what isn't about the visited camera.
    pub(crate) fn at_home<R>(&mut self, f: impl FnOnce(&mut State) -> R) -> R {
        let was_away = self.visiting.as_ref().is_some_and(|v| v.away);
        self.set_away(false);
        let mut visiting = self.visiting.take();
        let there = std::mem::take(&mut self.effects);
        let out = f(self);
        let said = std::mem::replace(&mut self.effects, there);
        match &mut visiting {
            Some(v) => v.at_home.extend(said),
            None => self.effects.extend(said),
        }
        self.visiting = visiting;
        self.set_away(was_away);
        out
    }

    /// The state plugins read is the visited camera's (on) or the panels'.
    fn set_away(&mut self, on: bool) {
        let Some(v) = self.visiting.as_mut().filter(|v| v.away != on) else { return };
        v.away = on;
        std::mem::swap(&mut self.vc, &mut v.vc);
        std::mem::swap(&mut self.view, &mut v.view);
        let source = v.source.clone();
        let (shown, picked) = if on { (Some(source.clone()), Some(source.clone())) } else { v.home.clone() };
        self.colour.trade_left(&source);
        self.streams.show(shown);
        self.selected = picked;
    }

    /// Plugin i is at the visited camera too. False for one that only works on the camera shown.
    pub(crate) fn come_along(&mut self, i: usize, again: Option<Box<dyn Plugin>>) -> bool {
        let Some(v) = &self.visiting else { return false };
        if v.turned.contains(&i) || v.there.iter().any(|g| g.i == i) {
            return true;
        }
        let source = v.source.clone();
        let mut turned = false;
        self.with_plugin(i, |p| turned = p.turn_to(Some(&source)));
        if turned {
            self.visiting.iter_mut().for_each(|v| v.turned.push(i));
            return true;
        }
        let info = &self.slots[i].info;
        if !info.device_local || !info.follows_focus || self.slots[i].stopped.is_some() {
            return false;
        }
        let Some(copy) = again.or_else(|| self.read(i, "copy", |p| p.copy(&source)).flatten()) else { return false };
        let name = info.name.clone();
        let before = self.effects.len();
        let home = self.slots[i].plugin.replace(copy);
        if let Some(v) = &mut self.visiting {
            v.there.push(Guest { i, home, came_with: Value::Null });
        }
        self.set_away(false);
        if self.streams.source_id.as_ref().is_some_and(|id| self.streams.live.contains(id)) {
            self.call(i, |p, host| p.on_focus_lost(host));
        }
        self.set_away(true);
        let saved = crate::profiles::device_config(&self.settings_now(), Some(&source), &name);
        self.arrive(i, &source, &saved);
        self.effects.truncate(before);
        let came_with = self.config_of(i, None).unwrap_or_default();
        if let Some(g) = self.visiting.as_mut().and_then(|v| v.there.iter_mut().find(|g| g.i == i)) {
            g.came_with = came_with;
        }
        true
    }

    /// The copy of plugin i gets the settings of the visited camera and hears of its stream, as when the panels come to one.
    fn arrive(&mut self, i: usize, id: &str, cfg: &Value) {
        if let Some(v) = &mut self.visiting {
            v.arriving = true;
        }
        let live = self.streams.live.iter().any(|l| l == id);
        // The zoom's scale is that lens's before the saved zoom is read
        let mut said: Vec<Event> = self.vc.now(&self.view).into_iter().filter(|_| live).collect();
        let adopted = (live && self.keeps_view()).then(|| self.vc.adopted_now(&self.view)).flatten();
        for event in &said {
            self.call(i, |p, host| p.on_event(host, event));
        }
        let defaults = self.slots[i].defaults.clone();
        self.with_plugin(i, |p| {
            let _ = p.set_config(&defaults);
            load_config_tolerantly(p, &defaults, cfg);
        });
        self.rebaseline(i, Some(id.into()));
        self.call(i, |p, host| p.on_profile_applied(host));
        let state = self.streams.phone_state.clone().filter(|_| live);
        said = vec![Event::DeviceChanged { source_id: id.into() }, Event::SourceSelected { source_id: if telescope_core::source::is_phone_id(id) { String::new() } else { id.into() } }];
        for event in &said {
            self.call(i, |p, host| p.on_event(host, event));
        }
        if live {
            let info = StreamInfo { source_id: id.into(), url: self.streams.urls.get(id).cloned().unwrap_or_default(), session: self.session_behind(id) };
            self.call(i, |p, host| p.on_focus_gained(host, &info));
            said = vec![Event::StreamConnected { source_id: id.into() }];
            said.extend(adopted);
            said.extend(state.clone().map(|state| Event::PhoneStateUpdated { state }));
            for event in &said {
                self.call(i, |p, host| p.on_event(host, event));
            }
            if let Some(state) = &state {
                self.call(i, |p, host| p.on_phone_state(host, state));
            }
        }
        if let Some(v) = &mut self.visiting {
            v.arriving = false;
        }
    }

    /// What was said there without naming a camera is for the copies there. The rest goes to everybody.
    fn hear_there(&mut self) {
        for _ in 0..8 {
            let Some(v) = &mut self.visiting else { return };
            let (events, there, source) = (std::mem::take(&mut v.events), v.there.iter().map(|g| g.i).collect::<Vec<_>>(), v.source.clone());
            if events.is_empty() {
                return;
            }
            for event in events {
                if event.names_a_camera() {
                    self.bus.emit(event);
                    continue;
                }
                match &event {
                    // Point focus begins in the middle of that camera's picture
                    Event::FocusPointPicked { x, y } => {
                        let (x, y) = self.in_phone_frame(*x, *y);
                        self.say_there(Event::FocusPoint { x, y });
                    }
                    Event::CameraSwitched { camera } => self.lens_switched(camera),
                    Event::ResolutionChangeRequested { width, height } => {
                        self.effects.push(Effect::ResolutionPending { width: *width, height: *height, source_id: Some(source.clone()) });
                        self.effects.push(Effect::SettleStream(None));
                    }
                    _ => {}
                }
                for i in &there {
                    self.call(*i, |p, host| p.on_event(host, &event));
                }
            }
        }
    }

    /// The effects of the visit that are the camera's, each naming it. The window's own (a card's props, timers) go.
    fn for_the_camera(&mut self, source: &str, effects: Vec<Effect>) -> Vec<Effect> {
        let mut out = Vec::new();
        let mut steps: Vec<usize> = Vec::new();
        let me = |id: Option<String>| id.or_else(|| Some(source.to_string()));
        for effect in effects {
            match effect {
                Effect::PhoneControl { source_id, body } => {
                    if source_id.is_none() {
                        telescope_core::control_groups::note_sent(&mut self.streams.phone_state, &body);
                    }
                    out.push(Effect::PhoneControl { source_id: me(source_id), body });
                }
                Effect::RequestPhoneState { source_id } => out.push(Effect::RequestPhoneState { source_id: me(source_id) }),
                Effect::UpdateOutput { change, source_id } => out.push(Effect::UpdateOutput { change, source_id: me(source_id) }),
                Effect::Reconnect(id) => out.push(Effect::Reconnect(me(id))),
                Effect::SettleStream(id) => out.push(Effect::SettleStream(me(id))),
                Effect::FrameStep(owner) if owner == "colour" => out.push(Effect::ColourBehind),
                Effect::FrameStep(owner) => steps.extend(self.index(&owner).filter(|i| !steps.contains(i))),
                Effect::Props { .. } | Effect::Image { .. } | Effect::RefreshActions(_) | Effect::Tray(_) | Effect::DropTyped | Effect::Schedule { .. }
                | Effect::CancelSchedule { .. } | Effect::OpenWindow { .. } | Effect::CloseWindow { .. } | Effect::PickFile { .. } | Effect::Packets(_)
                // The visited camera gets its new steps below, no other stream's picture changed
                | Effect::HideBehind => {}
                other => out.push(other),
            }
        }
        let had = self.steps_behind.len();
        if self.visiting.as_ref().is_some_and(|v| v.view_moved) {
            // Desk mode's sheet lies on the view
            if let Some(i) = self.index("desk").filter(|i| !steps.contains(i)) {
                if self.come_along(i, None) {
                    steps.push(i);
                }
            }
            let view = telescope_core::view_step::steps_in(&self.vc.shown(&self.view), telescope_core::view::phone_window(self.vc.sent().as_ref()));
            let steps = OwnerSteps { owner: "view".into(), steps: view.into_iter().map(|step| (FrameStage::View, step)).collect(), after: Vec::new() };
            self.steps_behind.push(StepsBehind { source: source.into(), steps });
            self.turn_behind(source);
        }
        for i in steps {
            if let Some(steps) = self.owner_steps(i, source) {
                let after = std::iter::once("view".to_string()).chain(std::iter::once("colour".into())).chain(self.slots[..i].iter().map(|s| s.info.name.clone())).collect();
                self.steps_behind.push(StepsBehind { source: source.into(), steps: OwnerSteps { owner: self.slots[i].info.name.clone(), steps, after } });
            }
        }
        if self.steps_behind.len() > had {
            out.push(Effect::StepsBehind);
        }
        out
    }

    /// What the copy of plugin i has for the visited stream's frames, None once it failed.
    fn owner_steps(&mut self, i: usize, source: &str) -> Option<Vec<(FrameStage, FrameStep)>> {
        let stage = self.slots[i].info.frame_stage;
        let plugin = self.slots[i].plugin.as_mut().filter(|_| self.visiting.as_ref().is_some_and(|v| v.there.iter().any(|g| g.i == i)))?;
        let made = telescope_core::diagnostics::catch_plugin(|| {
            let mut steps: Vec<(FrameStage, FrameStep)> = plugin.frame_step().map(|step| (stage, step)).into_iter().collect();
            steps.extend(plugin.staged_frame_steps());
            steps
        });
        match made {
            Ok(steps) => {
                self.note_hiding_steps(i, source, &steps);
                Some(steps)
            }
            Err(panic) => {
                self.stop_after_panic(i, &crate::shell::panic_text(panic.as_ref()));
                None
            }
        }
    }

    /// The copy of plugin i failed: it does nothing more there, and the plugin itself carries on where it was. False for a plugin that isn't there.
    pub(crate) fn copy_failed(&mut self, i: usize, why: &str) -> bool {
        if !self.visiting.as_ref().is_some_and(|v| v.there.iter().any(|g| g.i == i)) {
            return false;
        }
        log::error!("Plugin {} failed on a camera behind the panels: {why}", self.slots[i].info.name);
        self.slots[i].plugin = None;
        true
    }

    /// The settings the copies have now are kept for that camera, and every plugin is back in its place. Hands back the copy of plugin `wanted`.
    fn go_home(&mut self, wanted: usize) -> Option<Box<dyn Plugin>> {
        let v = self.visiting.as_mut()?;
        let (source, there, turned) = (v.source.clone(), std::mem::take(&mut v.there), std::mem::take(&mut v.turned));
        for i in turned {
            self.with_plugin(i, |p| {
                p.turn_to(None);
            });
        }
        let mut copy = None;
        for Guest { i, home, came_with } in there {
            if let Some(config) = self.config_of(i, None).filter(|config| *config != came_with) {
                self.keep_for_camera(i, &source, config);
            }
            let there = std::mem::replace(&mut self.slots[i].plugin, home);
            if i == wanted {
                copy = there;
            }
        }
        self.set_away(false);
        copy
    }

    /// Plugin i's settings for a camera the panels don't show, saved with the next save.
    pub(crate) fn keep_for_camera(&mut self, i: usize, source: &str, config: Value) {
        if self.is_forgotten(source) {
            return;
        }
        self.unsaved_profiles.retain(|s| (s.plugin.as_str(), s.device.as_deref()) != (&self.slots[i].info.name, Some(source)));
        self.unsaved_profiles.push(PluginSection { plugin: self.slots[i].info.name.clone(), device: Some(source.into()), config });
        self.effects.push(Effect::SaveSoon);
    }
}
