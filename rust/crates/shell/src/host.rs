//! The host a plugin's hook gets: the shell's state, seen from that one plugin. What the window has to carry out goes
//! into State::effects. Services that live in crates still being ported (vision, sensors, stills, colour, motion,
//! packets, the preview's layers) answer as "not available" until those land.

use crate::shell::{Effect, Picture, State};
use crate::{banners::COPY_SCHEME, profiles};
use serde_json::Value;
use std::sync::Arc;
use telescope_core::event::Event;
use telescope_core::frame::Frame;
use telescope_core::host::*;
use telescope_core::source::{RouteSpec, StreamSource};
use telescope_core::ui::{ActionSpec, Issue, TrayAction, Until};

pub struct Ctx<'a> {
    pub state: &'a mut State,
    /// The plugin whose hook this is.
    pub me: String,
}

impl Ctx<'_> {
    /// After something changed what the preview draws: when it moved between the shown stream's own picture and another or a combined one, a pick
    /// under way is over (its spots are of the other picture) and the plugins hear it.
    fn preview_source_changed(&mut self, _was_own: bool) {
        self.state.sync_preview_source();
    }

    /// Gives back what the plugin took or switched on in setup(), for one that is taken out again before it ever runs (its UI didn't build).
    pub fn release_everything(&mut self) {
        let me = self.me.clone();
        self.release_view(&me);
        self.want_people(&me, false);
        self.watch_motion(&me, &[], 0);
        self.remove_preview_layer(&me);
        self.state.drop_owner_messages(&me);
        self.cancel_pick(&me);
        self.set_preview_warp(&me, None);
        self.preview_follows(&me, None, None);
        self.preview_composited(&me, None);
        self.want_sensors(&me, &[]);
        self.want_stats(&me, false);
        self.want_system(&me, false);
        self.want_frames(&me, false);
        self.sends_streams(&[]);
        self.want_frame_history(&me, 0);
        self.state.colour.remove_owner(&me);
        // Whatever it said about hiding goes with it, for every stream and not only the one its shutdown reported on
        if self.state.hiding.remove(&me).is_some() {
            self.state.sync_hidden_flags();
        }
        let with_steps: Vec<String> = self.state.packet_makers.iter().filter(|(_, makers)| makers.has(&me)).map(|(source, _)| source.clone()).collect();
        with_steps.iter().for_each(|source| self.state.change_packets(source, &me, None));
    }

    /// The plugin whose hook this is asked to save: its settings are looked at for what moved when the hook ends.
    fn saving(&mut self) {
        if let Some(i) = self.state.index(&self.me) {
            if !self.state.saved_in_call.contains(&i) {
                self.state.saved_in_call.push(i);
            }
        }
    }
}

/// The phone sensors' newest reading, readable from any thread.
struct HubReader(Arc<dyn telescope_core::link::PhoneSensors>);

impl SensorReader for HubReader {
    fn reading(&self, source_id: Option<&str>) -> Option<Value> {
        self.0.reading(source_id)
    }
}

struct NoSensors;

impl SensorReader for NoSensors {
    fn reading(&self, _source_id: Option<&str>) -> Option<Value> {
        None
    }
}

impl Ctx<'_> {
    /// A preset's part for a plugin, or everything it had for an undo (`whole`).
    fn hand_config(&mut self, name: &str, cfg: &Value, whole: bool) {
        if let Some(i) = self.state.index(name) {
            let cfg = cfg.clone();
            if self.state.is_visiting() && !self.state.come_along(i, None) {
                return self.state.hand_config_elsewhere(i, &cfg, |state| Ctx { state, me: self.me.clone() }.hand_config(name, &cfg, whole));
            }
            self.state.note_config_baseline(i);
            let rejected = self.state.call(i, |p, host| if whole { p.put_back(host, &cfg) } else { p.apply_preset(host, &cfg) });
            // A preset moves settings whether or not the plugin saves for it
            self.state.note_config(i);
            // The picture follows whether or not the plugin asks for it
            let step = Effect::FrameStep(name.to_string());
            if !self.state.effects.contains(&step) {
                self.state.effects.push(step);
            }
            if let Some(Err(why)) = rejected {
                log::warn!("{name} couldn't take its part of a preset: {}", why.0);
            }
        }
    }
}

impl HostSettings for Ctx<'_> {
    fn schedule_save(&mut self) {
        self.saving();
        self.state.effects.push(Effect::SaveSoon);
    }
    fn save_now(&mut self) {
        self.saving();
        // This plugin is out of its slot while its hook runs, so the save waits until it's back
        self.state.save_after_call = true;
    }
    fn plugin_config(&self, name: &str) -> Option<Value> {
        self.state.plugin_config(name)
    }
    fn reduced_motion(&self) -> (bool, bool) {
        let motion = crate::appearance::motion_of(&crate::appearance::current());
        (motion == crate::motion::Motion::Reduced, motion == crate::motion::Motion::Off)
    }
    fn plugin_preset_config(&self, name: &str) -> Option<Value> {
        self.state.plugin_preset_config(name)
    }
    fn preset_update(&self, name: &str, saved: &Value) -> Option<Value> {
        self.state.preset_update(name, saved)
    }
    fn preset_words(&self, name: &str, saved: &Value) -> String {
        self.state.preset_words(name, saved)
    }
    fn preset_changed(&self, name: &str, saved: &Value) -> bool {
        self.state.preset_changed(name, saved)
    }
    fn apply_preset(&mut self, name: &str, cfg: &Value) {
        self.hand_config(name, cfg, false);
    }
    fn put_back(&mut self, name: &str, cfg: &Value) {
        self.hand_config(name, cfg, true);
    }
    fn setting_revision(&self, plugin: &str, key: &str) -> u64 {
        let scope = self.state.index(plugin).and_then(|i| self.state.setting_scope(i));
        self.setting_revision_at(scope.as_deref(), plugin, key)
    }
    fn setting_revision_at(&self, camera: Option<&str>, plugin: &str, key: &str) -> u64 {
        let Some(i) = self.state.index(plugin) else { return 0 };
        let scope = camera.filter(|_| self.state.slots[i].info.device_local).map(String::from);
        self.state.slots[i].moved.iter().filter(|(s, path, _)| *s == scope && telescope_core::settings::paths_overlap(path, key)).map(|(_, _, at)| *at).max().unwrap_or(0)
    }
    fn config_at(&self, camera: &str, plugin: &str) -> Option<Value> {
        let slot = &self.state.slots[self.state.index(plugin)?];
        if !slot.info.device_local {
            return None;
        }
        if !self.state.is_behind(camera) {
            return self.state.plugin_config(plugin);
        }
        let mut config = slot.defaults.clone();
        if let (Value::Object(config), Value::Object(saved)) = (&mut config, self.device_config(Some(camera), plugin)) {
            config.extend(saved);
        }
        Some(config)
    }
    fn preset_plugins(&self) -> Vec<String> {
        self.state.slots.iter().filter(|s| s.info.in_presets && !s.info.name.is_empty()).map(|s| s.info.name.clone()).collect()
    }
    fn device_config(&self, source_id: Option<&str>, plugin_name: &str) -> Value {
        profiles::device_config(&self.state.settings_now(), source_id, plugin_name)
    }
    fn has_device_settings(&self, name: &str) -> bool {
        profiles::has_device_settings(&self.state.file.load(), name)
    }
    fn saved_source_ids(&self, prefix: &str) -> Vec<String> {
        profiles::source_ids(&self.state.file.load(), prefix)
    }
    fn switch_device(&mut self, prev_name: Option<&str>, new_name: Option<&str>) {
        self.state.switch_device(prev_name, new_name);
    }
    fn stand_in(&mut self, name: Option<&str>) {
        self.state.stand_in(name);
    }
    fn pick_shown(&mut self) {
        self.state.pick_shown();
    }
    fn takes_back(&self) -> bool {
        self.state.stands_in().is_none() || !(self.state.streams.streaming || self.state.streams.starting)
    }
    fn forget_device_settings(&mut self, name: &str) {
        self.state.forget_device_settings(name);
    }
    fn move_device_settings(&mut self, old: &str, new: &str) {
        self.state.move_device_settings(old, new);
    }
    fn plugin_settings(&self) -> Vec<PluginSettings> {
        self.state.slots.iter().enumerate().filter(|(_, s)| s.stopped.is_none()).filter_map(|(i, s)| {
            let plugin = s.plugin.as_ref()?;
            // One that panics here is stopped, not the plugin asking
            let settings = match telescope_core::diagnostics::catch_plugin(|| plugin.settings()) {
                Ok(settings) => settings,
                Err(panic) => {
                    self.state.stop_later(i, format!("settings: {}", crate::shell::panic_text(panic.as_ref())));
                    return None;
                }
            };
            (!settings.is_empty()).then(|| PluginSettings { name: s.info.name.clone(), title: s.info.title.clone(), settings })
        }).collect()
    }
    fn running_plugins(&self) -> Vec<(String, String)> {
        self.state.slots.iter().filter(|s| !s.info.name.is_empty() && s.stopped.is_none()).map(|s| (s.info.name.clone(), s.info.title.clone())).collect()
    }
    fn plugin_looks(&self) -> Vec<telescope_core::host::PluginLook> {
        self.state.slots.iter().filter(|s| !s.info.name.is_empty()).map(|s| telescope_core::host::PluginLook { name: s.info.name.clone(), title: s.info.title.clone(), icon: s.info.icon.clone(),
            group: s.info.card_group().into(), presets_for_all: s.info.presets_for_all }).collect()
    }
}

impl HostStreams for Ctx<'_> {
    // A start or stop happens after the call that asked for it; a plugin reading it back has the answer now
    fn is_streaming(&self) -> bool {
        self.state.streams.streaming && self.state.asked_to_stream() != Some(false)
    }
    fn is_starting(&self) -> bool {
        self.state.asked_to_stream().unwrap_or(self.state.streams.starting)
    }
    fn is_restarting(&self) -> bool {
        self.state.streams.restarting
    }
    fn is_streaming_from(&self, source_id: Option<&str>) -> bool {
        // Shown or not, up or still waking, as Python's Sessions.is_streaming_from
        let (st, id) = (&self.state.streams, source_id.unwrap_or_default());
        st.waking_id.as_deref() == Some(id) || st.ids.iter().any(|s| s == id)
    }
    fn stream_count(&self) -> u32 {
        self.state.streams.live.len().max(self.state.streams.streaming as usize) as u32
    }
    fn wants_extra_cameras(&self) -> bool {
        let grid = self.state.grid.borrow();
        grid.sources().iter().any(|id| grid.output_of(id).is_some_and(|n| n > 0 && !telescope_core::output::goes_nowhere(n)))
    }
    fn start_stream(&mut self, interactive: bool) {
        self.state.effects.push(Effect::Start { interactive });
    }
    fn start_again(&mut self, source_id: Option<&str>) {
        self.state.effects.push(Effect::StartAgain(source_id.map(String::from)));
    }
    fn stop_stream(&mut self, source_id: Option<&str>) {
        self.state.effects.push(Effect::Stop(source_id.map(String::from)));
    }
    fn stop_all_streams(&mut self) {
        self.state.effects.push(Effect::StopAll);
    }
    fn reconnect_stream(&mut self) {
        self.state.effects.push(Effect::Reconnect(None));
    }
    fn reconnect_source(&mut self, source_id: &str) {
        self.state.effects.push(Effect::Reconnect(Some(source_id.into())));
    }
    /// PhoneSource.hand_over: false unless that stream is up, isn't recovering or moving already, and link has the
    /// route ready next to the running one; the worker then tries it and the Connection card hears how it went.
    fn hand_over_stream(&mut self, route: &RouteSpec, source_id: Option<&str>) -> bool {
        let st = &self.state.streams;
        let Some(id) = source_id.map(String::from).or_else(|| st.source_id.clone()) else { return false };
        if !st.can_hand_over.contains(&id) {
            return false;
        }
        let Some(url) = self.state.link.as_ref().and_then(|l| l.prepare_route(&id, route)) else { return false };
        self.state.streams.can_hand_over.retain(|s| *s != id);
        self.state.effects.push(Effect::HandOver { source_id: id, route: route.clone(), url });
        true
    }
    fn focused_source_id(&self) -> Option<String> {
        self.state.streams.source_id.clone().or_else(|| self.state.selected.clone())
    }
    fn picked_source_id(&self) -> Option<String> {
        self.state.selected.clone().or_else(|| self.focused_source_id())
    }
    fn streams_small(&self, source_id: &str) -> bool {
        self.state.streams.small.contains(source_id)
    }
    fn background_streams(&self) -> Vec<BackgroundStream> {
        self.state.streams.background.clone()
    }
    fn has_streamed(&self, source_id: &str) -> bool {
        self.state.streams.streamed.contains(source_id)
    }
    fn camera_name(&self, source_id: &str) -> Option<String> {
        self.state.source_names.get(source_id).cloned()
    }
    fn carries_picture(&self, source_id: &str) -> bool {
        self.state.picture.on && self.state.streams.cameras.iter().any(|c| c.slot == 0 && c.source_id == source_id)
    }
    fn running_cameras(&self) -> Vec<telescope_core::host::RunningCamera> {
        self.state.streams.running.clone()
    }
    /// StreamFlow::pick_source's answer, known now from the streams as they are: the host takes over (moving the panels
    /// to a stream that's up, or swapping the focused stream while several run or are in the grid); false leaves the pick to the caller.
    fn pick_source(&mut self, source_id: Option<&str>) -> bool {
        let st = &self.state.streams;
        let id = source_id.unwrap_or("");
        // The one a pick takes the place of: with nothing next to it, Connection stops it and starts the other
        let shown = if st.waking { &st.waking_id } else { &st.source_id };
        let several = self.state.grid.borrow().len() > 1 && (!st.ids.is_empty() || st.waking);
        // The window's own pick of the camera that was added is Connection's to do
        let adding = self.state.adding_camera && !self.state.picks_itself;
        let takes = adding || several || st.next_up.iter().any(|s| s == id) || st.ids.iter().any(|s| s == id || Some(s) != shown.as_ref());
        if takes {
            self.state.effects.push(Effect::PickSource(source_id.map(String::from)));
        }
        takes
    }
    fn adding_to_place(&self) -> bool {
        self.state.adding_camera
    }
    fn main_stream(&self) -> Option<(String, String)> {
        self.state.streams.main.clone()
    }
    fn make_main(&mut self, source_id: &str) -> bool {
        let st = &self.state.streams;
        if st.stopping_all || st.restarting || !st.live.iter().any(|id| id == source_id) {
            return false;
        }
        self.state.effects.push(Effect::MakeMain(source_id.into()));
        true
    }
    fn update_stream_output(&mut self, change: OutputChange, source_id: Option<&str>) {
        self.state.effects.push(Effect::UpdateOutput { change, source_id: source_id.map(String::from) });
    }
    fn canvas_size(&self) -> (Option<u32>, Option<u32>) {
        self.state.plugin_config("setup").map_or((None, None), |setup| telescope_core::canvas::canvas_dims(&setup))
    }
    fn restart_vcam_canvas(&mut self, _width: u32, _height: u32, shows_command: bool) -> RequestId {
        // The sizes aren't needed: the restart reads the canvas from Setup's settings, as the window's does
        let request = self.state.request_id();
        self.state.effects.push(Effect::RestartCanvas { plugin: self.me.clone(), request, shows_command });
        request
    }
    fn stream_output(&self, source_id: &str) -> String {
        self.state.streams.cameras.iter().find(|c| c.source_id == source_id).map(|c| c.label.clone()).unwrap_or_default()
    }
    fn stream_on_camera(&self, slot: u32) -> Option<(String, Option<u32>, Option<u32>)> {
        let c = self.state.streams.cameras.iter().find(|c| c.slot == slot)?;
        Some((c.source_id.clone(), c.size.map(|s| s.0), c.size.map(|s| s.1)))
    }
    fn remove_extra_cameras(&mut self) -> RequestId {
        let request = self.state.request_id();
        self.state.effects.push(Effect::RemoveExtras { plugin: self.me.clone(), request });
        request
    }
    fn phone_control(&mut self, source_id: Option<&str>, body: &Value) {
        self.state.effects.push(Effect::PhoneControl { source_id: source_id.map(String::from), body: body.clone() });
    }
    fn phone_state(&self, source_id: Option<&str>) -> Option<Value> {
        let st = &self.state.streams;
        match source_id.filter(|id| Some(*id) != st.source_id.as_deref()) {
            Some(id) => st.behind_states.get(id).cloned(),
            None => st.phone_state.clone(),
        }
    }
    fn request_phone_state(&mut self, source_id: Option<&str>) {
        self.state.effects.push(Effect::RequestPhoneState { source_id: source_id.map(String::from) });
    }
}

impl HostCamera for Ctx<'_> {
    fn is_camera_on(&self) -> bool {
        !self.state.streams.camera_off
    }
    fn is_camera_covered(&self) -> bool {
        self.state.streams.covered
    }
    fn is_every_camera_off(&self) -> bool {
        self.state.camera_cover.on()
    }
    fn is_camera_off_auto(&self) -> bool {
        self.state.streams.camera_off_auto
    }
    fn can_turn_camera_off(&self) -> (bool, String) {
        self.state.streams.can_turn_off.clone()
    }
    fn set_camera_on(&mut self, on: bool, auto: bool) {
        // Asked from inside a plugin, so it happens after this call; a plugin reading it back has the answer now
        let covered = on && auto && self.state.camera_cover.on();
        (self.state.streams.camera_off, self.state.streams.covered) = (!on || covered, covered);
        self.state.streams.camera_off_auto = !on && auto;
        self.state.effects.push(Effect::CameraOn { on, auto });
    }
}

impl HostSources for Ctx<'_> {
    fn add_stream_source(&mut self, source: Arc<dyn StreamSource>) {
        let id = source.id().to_string();
        self.state.source_owners.retain(|(s, _)| *s != id);
        self.state.source_owners.push((id, self.me.clone()));
        self.state.effects.push(Effect::AddSource(crate::shell::OfferedSource(source)));
    }
    fn remove_stream_source(&mut self, source_id: &str) {
        self.state.source_owners.retain(|(s, _)| s != source_id);
        self.state.effects.push(Effect::RemoveSource(source_id.into()));
    }
    fn stream_source(&mut self, source_id: &str) {
        self.state.effects.push(Effect::StreamSource(source_id.into()));
    }
    fn cameras(&self) -> Vec<telescope_core::joined::CameraInfo> {
        self.state.cameras.clone()
    }
    fn use_in_picture(&mut self, source_id: Option<&str>, on: bool) {
        self.state.effects.push(Effect::UseInPicture { source_id: source_id.map(str::to_string), on });
    }
}

impl HostShell for Ctx<'_> {
    fn show_issue(&mut self, key: &str, issue: Issue, until: Until) {
        if self.state.is_quiet() {
            return;
        }
        // An added plugin's banner always carries its name in the key, whatever key it asked for, so the window can say who it is from
        let key = match self.state.index(&self.me).filter(|&i| self.state.slots[i].info.added) {
            Some(_) if telescope_core::ui::issue_owner(key).is_none_or(|(owner, _)| owner != self.me) => telescope_core::ui::added_issue_key(&self.me, key),
            _ => key.to_string(),
        };
        self.state.banners.show_from(&self.me, &key, issue, until);
    }
    fn clear_issue(&mut self, key: Option<&str>, issue: Option<&Issue>) {
        if self.state.is_quiet() {
            return;
        }
        self.state.banners.clear(key, issue);
    }
    fn send_notification(&mut self, title: &str, body: &str, urgent: bool) {
        // An added plugin's notice leads with the plugin's name, which it can't leave out, so it can't pass as one of Telescope's
        let title = match self.state.index(&self.me).map(|i| &self.state.slots[i].info).filter(|info| info.added) {
            Some(info) => telescope_core::ui::plugin_notice_title(&telescope_core::ui::plugin_label(&info.title, &info.name), title),
            None => title.to_string(),
        };
        self.state.effects.push(Effect::Notify { title, body: body.into(), urgent });
    }
    fn set_keep_in_tray(&mut self, keep: bool) {
        self.state.keep_in_tray = keep;
        self.state.effects.push(Effect::KeepInTray(keep));
    }
    fn toggle_window(&mut self) -> bool {
        self.state.effects.push(Effect::ToggleWindow);
        // As Window::toggle_window decides: a window on screen and in front goes away, anything else comes up
        !(self.state.shown == Some(true) && self.state.window_active)
    }
    fn quit_app(&mut self, reason: &str) {
        self.state.effects.push(Effect::Quit(reason.into()));
    }
    fn restart_app(&mut self) -> bool {
        self.state.effects.push(Effect::Restart);
        true
    }
    fn diagnostics_report(&self, own: &[(String, String)]) -> String {
        use telescope_core::diagnostics::{events, report_for};
        let hooks = crate::window::app_hooks();
        report_for(events(), &(hooks.build)(), (hooks.commit)(), &self.state.diagnostics_with(own), crate::window::windowing())
    }
    fn open_url(&mut self, url: &str) {
        self.state.effects.push(Effect::OpenUrl(url.into()));
    }
    fn open_settings(&mut self, tab: &str) {
        self.state.effects.push(Effect::OpenSettings(tab.into()));
    }
    fn switch_on_plugin(&mut self, name: &str) {
        self.state.effects.push(Effect::SwitchOnPlugin(name.into()));
    }
    fn shortcut_actions(&self) -> Vec<(String, ActionSpec)> {
        self.state.slots.iter().flat_map(|s| s.actions.iter().map(|a| (s.info.name.clone(), a.clone()))).collect()
    }
    fn actions_at(&mut self, plugin: &str, camera: &str) -> Vec<ActionSpec> {
        let Some(i) = self.state.index(plugin).filter(|_| plugin != self.me) else { return Vec::new() };
        if !self.state.is_behind(camera) {
            return self.state.slots[i].actions.clone();
        }
        self.state.at_camera(i, camera, None, |p, _| p.actions()).0.unwrap_or_default()
    }
    fn run_action(&mut self, plugin: &str, id: &str, params: &Value) -> Option<String> {
        if plugin == self.me {
            return None;
        }
        let i = self.state.index(plugin)?;
        let held = self.state.held_switches.iter().position(|h| h.plugin == plugin && h.id == id && h.params == *params).map(|at| self.state.held_switches.remove(at));
        let (said, copy) = match self.state.behind_for(params) {
            Some(camera) => {
                let (said, copy) = self.state.at_camera(i, &camera, held.and_then(|h| h.copy), |p, host| p.run_action(host, id, params));
                (said.flatten(), copy)
            }
            None => (self.state.call(i, |p, host| p.run_action(host, id, params)).flatten(), None),
        };
        let info = &self.state.slots[i].info;
        if said.is_some() && params["mode"] == "hold" && info.device_local && info.follows_focus {
            self.state.held_switches.push(crate::shell::Held { plugin: plugin.into(), id: id.into(), params: params.clone(), copy });
        }
        said
    }
    fn why_not(&mut self, plugin: &str, id: &str, params: &Value) -> Option<String> {
        if plugin == self.me {
            return None;
        }
        let i = self.state.index(plugin)?;
        match self.state.behind_for(params) {
            Some(camera) => self.state.at_camera(i, &camera, None, |p, host| p.why_not(host, id, params)).0.flatten(),
            None => self.state.call(i, |p, host| p.why_not(host, id, params)).flatten(),
        }
    }
    fn plugin_off(&self, name: &str) -> Option<String> {
        self.state.builtins.iter().find(|b| b.name == name && !self.has_plugin(name)).map(|b| telescope_core::i18n::tr(&b.title))
    }
    fn tell(&mut self, text: &str) {
        self.state.effects.push(Effect::Tell(text.into()));
    }
    fn release_action(&mut self, plugin: &str, id: &str, params: &Value) {
        if plugin == self.me {
            return;
        }
        let held = self.state.held_switches.iter().position(|h| h.plugin == plugin && h.id == id && h.params["camera"] == params["camera"]).map(|at| self.state.held_switches.remove(at));
        if held.is_some() || self.state.behind_for(params).is_none() {
            let mut held = held.unwrap_or(crate::shell::Held { plugin: plugin.into(), id: id.into(), params: params.clone(), copy: None });
            // Whether the key came up by itself is only known now
            if params["lost"] == true {
                held.params["lost"] = Value::Bool(true);
            }
            self.state.release(held);
        }
    }
    fn is_elsewhere(&self) -> bool {
        self.state.is_visiting()
    }
    fn redo_elsewhere(&mut self, camera: &str) {
        self.state.effects.push(Effect::RedoElsewhere { plugin: self.me.clone(), camera: camera.into() });
    }
    fn window_active(&self) -> bool {
        self.state.window_active
    }
    fn copy_text(&mut self, text: &str) {
        self.state.effects.push(Effect::CopyText(text.into()));
    }
    fn clipboard_text(&mut self) -> Option<String> {
        // The copy is an effect the window carries out after this hook, so it's done by the time a later hook reads it back
        self.state.clipboard.as_ref().and_then(|read| read())
    }
    fn set_plugin_hues(&mut self, on: bool) {
        self.state.effects.push(Effect::PluginHues(on));
    }
    fn set_look(&mut self, look: telescope_core::host::Look) {
        self.state.effects.push(Effect::Look(look));
    }
    fn set_appearance(&mut self, appearance: telescope_core::host::Appearance) {
        self.state.effects.push(Effect::Appearance(appearance));
    }
    fn set_shortcut_menu(&mut self, bindings: Option<Vec<telescope_core::ui::ShortcutEntry>>) {
        self.state.shortcut_menu = bindings.map(|b| (self.me.clone(), b));
        self.state.effects.push(Effect::ShortcutMenu);
    }
    fn pick_file(&mut self, dialog: &FileDialog) -> Option<RequestId> {
        let request = self.state.request_id();
        let shown = self.state.selected.clone();
        self.state.asked_for_files.push((request, shown));
        self.state.effects.push(Effect::PickFile { plugin: self.me.clone(), request, dialog: dialog.clone() });
        Some(request)
    }
}

impl HostUi for Ctx<'_> {
    fn set_ui_props(&mut self, ui: &str, props: &Value) {
        self.state.effects.push(Effect::Props { plugin: self.me.clone(), ui: ui.into(), props: props.clone() });
    }
    fn offer_bar_stats(&mut self, stats: &[telescope_core::bar::BarStat]) {
        let me = self.me.clone();
        self.state.bar.offer(&me, stats);
    }
    fn bar_pins(&self) -> Vec<String> {
        self.state.bar.pinned()
    }
    fn pin_to_bar(&mut self, id: &str, pinned: bool) {
        if self.state.pin_to_bar(id, pinned) {
            if let Some(ids) = self.state.bar.pins_changed() {
                self.state.bus.emit(Event::BarPinsChanged { pinned: ids });
            }
            self.state.effects.push(Effect::SaveSoon);
        }
    }
    fn bar_stat(&self, id: &str) -> Option<telescope_core::bar::BarStat> {
        self.state.bar.stat(id).cloned()
    }
    fn update_tray_action(&mut self, action: &TrayAction) {
        if let Some(i) = self.state.index(&self.me) {
            match self.state.slots[i].tray.iter_mut().find(|a| a.id == action.id) {
                Some(a) => *a = action.clone(),
                None => self.state.slots[i].tray.push(action.clone()),
            }
        }
        self.state.effects.push(Effect::Tray(action.clone()));
    }
    fn refresh_frame_step(&mut self) {
        self.state.effects.push(Effect::FrameStep(self.me.clone()));
    }
    fn set_ui_image(&mut self, ui: &str, prop: &str, frame: &Frame) {
        self.state.effects.push(Effect::Image { plugin: self.me.clone(), ui: ui.into(), prop: prop.into(), picture: Picture(frame.clone()) });
    }
    fn refresh_actions(&mut self) {
        self.state.effects.push(Effect::RefreshActions(self.me.clone()));
    }
    fn open_window(&mut self, id: &str, window: &telescope_core::ui::WindowSpec) {
        self.state.effects.push(Effect::OpenWindow { plugin: self.me.clone(), id: id.into(), window: window.clone() });
    }
    fn close_window(&mut self, id: &str) {
        self.state.effects.push(Effect::CloseWindow { plugin: self.me.clone(), id: id.into() });
    }
    fn show_picture(&mut self, now: &telescope_core::joined::PictureNow) {
        if self.state.picture != *now {
            let shows_own = self.preview_shows_own_picture();
            if self.state.picture.on != now.on {
                self.state.preview_dirty.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            self.state.picture = now.clone();
            self.preview_source_changed(shows_own);
            self.state.effects.push(Effect::PictureChanged);
        }
    }
    fn sends_streams(&mut self, sources: &[String]) {
        if self.state.sends.get(&self.me).map_or(&[][..], Vec::as_slice) != sources {
            self.state.sends.insert(self.me.clone(), sources.to_vec());
            self.state.effects.push(Effect::SendsChanged);
        }
    }
    fn open_picture(&mut self) {
        self.state.effects.push(Effect::OpenPicture);
    }
}

impl HostView for Ctx<'_> {
    fn hold_for_lens(&mut self, lens: Option<&str>) {
        if self.state.is_visiting() {
            return;
        }
        let st = &mut *self.state;
        st.vc.hold_for_lens(&st.view, lens);
    }
    fn view(&self) -> View {
        self.state.view.clone()
    }
    fn view_aspect(&self) -> f32 {
        self.state.view_aspect()
    }
    fn set_view(&mut self, change: ViewChange) {
        if self.state.keeps_view() {
            return;
        }
        let st = &mut *self.state;
        let said = st.vc.set_view(&mut st.view, &change, crate::shell::now_s());
        st.apply_said(said);
    }
    fn take_view(&mut self, owner: &str) -> bool {
        if self.state.is_visiting() {
            return false;
        }
        let (took, said) = self.state.vc.take(owner);
        self.state.apply_said(said);
        took
    }
    fn steer_view(&mut self, owner: &str, zoom: f32, pan_x: f32, pan_y: f32) {
        if self.state.is_visiting() {
            return;
        }
        let st = &mut *self.state;
        let said = st.vc.steer(&mut st.view, owner, zoom, pan_x, pan_y, crate::shell::now_s());
        st.apply_said(said);
    }
    fn release_view(&mut self, owner: &str) {
        if self.state.is_visiting() {
            return;
        }
        let st = &mut *self.state;
        let said = st.vc.release(&mut st.view, owner, crate::shell::now_s());
        st.apply_said(said);
    }
}

impl HostVision for Ctx<'_> {
    fn set_power_saving(&mut self, on: bool) {
        if let Some(vision) = &self.state.vision {
            vision.set_power_saving(on);
        }
    }
    fn vision_state(&self) -> String {
        self.state.vision.as_ref().map_or_else(|| telescope_core::vision::OFF.into(), |v| v.state())
    }
    fn want_people(&mut self, owner: &str, on: bool) {
        if self.state.is_visiting() {
            return;
        }
        if let Some(vision) = &self.state.vision {
            vision.want_people(owner, on);
        }
        // Finding people reads frames: a call starting after an idle stop must not open with Auto framing blind
        let key = format!("people:{owner}");
        if on {
            self.state.frame_wants.insert(key);
        } else {
            self.state.frame_wants.remove(&key);
        }
        self.state.sync_idle();
    }
    fn want_heads(&mut self, owner: &str, on: bool) {
        if self.state.is_visiting() {
            return;
        }
        if let Some(vision) = &self.state.vision {
            vision.want_heads(owner, on);
        }
    }
    fn want_faces(&mut self, owner: &str, on: bool) {
        if self.state.is_visiting() {
            return;
        }
        if let Some(vision) = &self.state.vision {
            vision.want_faces(owner, on);
        }
    }
    fn faces_seen(&self, source_id: &str) -> u32 {
        self.state.vision.as_ref().map_or(0, |v| v.faces_seen(source_id))
    }
    fn tracked_people(&self, source_id: Option<&str>) -> (Vec<Value>, u32) {
        let Some(vision) = &self.state.vision else { return (Vec::new(), 0) };
        let id = source_id.map(str::to_string).or_else(|| self.focused_source_id()).unwrap_or_default();
        vision.tracked_people(&id)
    }
    fn vision_pack(&self) -> telescope_core::vision::VisionPack {
        self.state.vision.as_ref().map(|v| v.pack()).unwrap_or_default()
    }
    fn download_vision(&mut self) {
        if let Some(vision) = &self.state.vision {
            vision.download("");
        }
    }
    fn matting_state(&self) -> String {
        self.state.vision.as_ref().map_or_else(|| telescope_core::vision::OFF.into(), |v| v.matting_state())
    }
    fn matting_pack(&self) -> telescope_core::vision::VisionPack {
        self.state.vision.as_ref().map(|v| v.matting_pack()).unwrap_or_default()
    }
    fn download_matting(&mut self) {
        if let Some(vision) = &self.state.vision {
            vision.download_matting();
        }
    }
}

impl HostFrames for Ctx<'_> {
    fn frames(&self) -> Arc<dyn FrameStore> {
        self.state.frames.clone().unwrap_or_else(|| Arc::new(NoFrames))
    }
    fn want_frames(&mut self, owner: &str, on: bool) {
        if self.state.is_visiting() {
            return;
        }
        if on {
            self.state.frame_wants.insert(owner.to_string());
        } else {
            self.state.frame_wants.remove(owner);
        }
        self.state.sync_idle();
    }
    fn want_frame_history(&mut self, owner: &str, frames: usize) {
        if self.state.is_visiting() {
            return;
        }
        if frames > 0 {
            self.state.frame_history.insert(owner.to_string(), frames);
        } else {
            self.state.frame_history.remove(owner);
        }
        self.state.sync_history();
    }
}

impl HostMotion for Ctx<'_> {
    fn watch_motion(&mut self, owner: &str, zones: &[[f32; 4]], sensitivity: u32) {
        if self.state.is_visiting() {
            return;
        }
        self.state.motion.watch(owner, &telescope_core::motion::widen(zones), i64::from(sensitivity));
        self.state.sync_idle();
    }
    fn motion(&self, owner: &str) -> Vec<u32> {
        self.focused_source_id().map(|id| self.state.motion.moving(&id, owner)).unwrap_or_default()
    }
}

impl HostPreview for Ctx<'_> {
    fn set_preview_message(&mut self, owner: &str, source_id: Option<&str>, message: Option<PreviewMessage>) {
        if self.state.is_visiting() {
            return;
        }
        self.state.set_preview_message(owner, source_id, message);
    }
    fn add_preview_layer(&mut self, owner: &str, layer: PreviewLayer) {
        if self.state.is_visiting() {
            return;
        }
        self.state.layers.insert(owner.to_string(), layer);
    }
    fn remove_preview_layer(&mut self, owner: &str) {
        if self.state.is_visiting() {
            return;
        }
        self.state.passes.retain(|(o, _)| o != owner);
        self.state.layers.remove(owner);
        self.state.preview_dirty.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn refresh_preview(&mut self) {
        self.state.preview_dirty.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    fn add_preview_pass(&mut self, owner: &str, pass: Arc<dyn telescope_core::preview::PreviewPass>) {
        if self.state.is_visiting() {
            return;
        }
        self.state.passes.retain(|(o, _)| o != owner);
        self.state.passes.push((owner.to_string(), pass));
        self.state.preview_dirty.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    /// Only on a stream the preview card shows.
    fn pick_on_preview(&mut self, owner: &str, kind: PickKind, start: Option<[[f32; 2]; 4]>, hint: &str) -> bool {
        if self.state.is_visiting() {
            return false;
        }
        if !self.is_streaming() || !self.has_plugin("preview") {
            return false;
        }
        let st = &mut *self.state;
        st.overlays.start_pick(&st.view, owner, kind, start, hint, &st.bus);
        true
    }
    fn finish_pick(&mut self, owner: &str) -> bool {
        if self.state.is_visiting() {
            return false;
        }
        let st = &mut *self.state;
        st.overlays.finish_pick(&st.view, Some(owner), &st.bus)
    }
    fn cancel_pick(&mut self, owner: &str) {
        if self.state.is_visiting() {
            return;
        }
        let st = &mut *self.state;
        st.overlays.cancel_pick(Some(owner), &st.bus);
    }
    fn set_preview_warp(&mut self, owner: &str, matrix: Option<[f32; 9]>) {
        if self.state.is_visiting() {
            return;
        }
        self.state.overlays.set_warp(owner, matrix);
    }
    fn unwarp(&self, u: f64, v: f64) -> (f64, f64) {
        self.state.overlays.unwarp(u, v)
    }
    fn preview_shows_own_picture(&self) -> bool {
        self.focused_source_id().is_none_or(|shown| self.state.preview_shows_own(&shown))
    }
    fn preview_composited(&mut self, owner: &str, source_id: Option<&str>) {
        if self.state.is_visiting() {
            return;
        }
        let shows_own = self.preview_shows_own_picture();
        match source_id {
            Some(s) => self.state.preview_composited.insert(owner.to_string(), s.to_string()),
            None => self.state.preview_composited.remove(owner),
        };
        self.preview_source_changed(shows_own);
    }
    fn preview_follows(&mut self, owner: &str, source_id: Option<&str>, target: Option<&str>) {
        if self.state.is_visiting() {
            return;
        }
        let shows_own = self.preview_shows_own_picture();
        let now = source_id.zip(target).map(|(s, t)| (s.to_string(), t.to_string()));
        let before = match &now {
            Some(pair) => self.state.preview_follows.insert(owner.to_string(), pair.clone()),
            None => self.state.preview_follows.remove(owner),
        };
        if before != now {
            // the picture the preview draws is another stream's from now on, or its own again
            self.state.preview_dirty.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        self.preview_source_changed(shows_own);
    }
}

impl Ctx<'_> {
    /// The stream a photo is for: the one asked about, or the panels', if it's running.
    fn still_source(&self, source_id: Option<&str>) -> Option<String> {
        let id = match source_id {
            Some(id) => id.to_string(),
            None => self.focused_source_id().unwrap_or_default(),
        };
        self.state.streams.live.contains(&id).then_some(id)
    }

    fn stills(&self) -> Option<Arc<dyn telescope_core::link::PhoneStills>> {
        self.state.link.as_ref().and_then(|l| l.stills())
    }

    /// The photo service of a stream's own camera (a DSLR), for a stream that has one.
    fn camera_stills(&self, id: &str) -> Option<Arc<dyn telescope_core::source::SourceStills>> {
        self.state.source_stills.iter().find(|(s, _)| s == id).map(|(_, stills)| stills.clone())
    }
}

impl HostStills for Ctx<'_> {
    fn still_caps(&self, source_id: Option<&str>) -> Option<Value> {
        let id = self.still_source(source_id)?;
        if let Some(camera) = self.camera_stills(&id) {
            let mut caps = camera.caps()?;
            let ranges = telescope_core::shot::dslr_ranges(&caps);
            if let Some(map) = caps.as_object_mut() {
                map.insert("shot".into(), ranges);
            }
            return Some(caps);
        }
        let mut caps = self.stills()?.caps(Some(&id))?;
        let ranges = telescope_core::shot::phone_ranges(&caps);
        if let Some(map) = caps.as_object_mut() {
            map.insert("shot".into(), ranges);
        }
        Some(caps)
    }
    fn take_still(&mut self, options: &Value, folder: &str, source_id: Option<&str>) -> Option<RequestId> {
        let id = self.still_source(source_id)?;
        // One asked for while another is being taken waits its turn there
        let ready = match self.camera_stills(&id) {
            Some(camera) => camera.caps().is_some(),
            None => self.stills()?.caps(Some(&id)).is_some(),
        };
        if !ready {
            return None;
        }
        let request = self.state.request_id();
        self.state.stills.push((request, self.me.clone(), id.clone()));
        self.state.still_alive.push((request, id.clone(), Arc::new(std::sync::atomic::AtomicBool::new(true))));
        let mut options = options.clone();
        // HEIC and Ultra HDR are only turned, never cropped
        let croppable = !matches!(options.get("format").and_then(Value::as_str), Some("heic" | "ultrahdr"));
        let transform = self.state.vc.photo_transform(&id, croppable && options.get("use_zoom").and_then(Value::as_bool).unwrap_or(false));
        options["_photo_transform"] = serde_json::to_value(transform).unwrap();
        options["_photo_lens_ratio"] = Value::from(self.state.vc.photo_lens_ratio(&id));
        options["desktop_transforms"] = Value::Bool(true);
        options["rotation"] = Value::from(0);
        self.state.effects.push(Effect::TakeStill { plugin: self.me.clone(), request, source: id, options, folder: folder.into() });
        Some(request)
    }
    fn cancel_still(&mut self, request: RequestId) {
        if !self.state.stills.iter().any(|(id, owner, _)| *id == request && *owner == self.me) {
            return;
        }
        if let Some((_, source, alive)) = self.state.still_alive.iter().find(|(id, ..)| *id == request) {
            self.state.unwanted_stills.lock().unwrap().push(request);
            if let Some(camera) = self.camera_stills(source) {
                camera.let_go(request.0);
            }
            alive.store(false, std::sync::atomic::Ordering::SeqCst);
        }
    }
    fn still_busy(&self, source_id: Option<&str>) -> bool {
        let Some(id) = self.still_source(source_id) else { return false };
        if let Some(camera) = self.camera_stills(&id) {
            return camera.busy();
        }
        self.stills().is_some_and(|s| s.busy(Some(&id)))
    }
    fn picture_hidden(&self, source_id: Option<&str>) -> bool {
        let id = match source_id {
            Some(id) => id.to_string(),
            None => self.focused_source_id().unwrap_or_default(),
        };
        self.state.picture_hidden_for(&id)
    }
    fn set_hiding(&mut self, owner: &str, source_id: Option<&str>, on: bool) {
        if self.state.is_quiet() {
            return;
        }
        self.state.set_hiding(owner, source_id, on);
        // The streams behind the panels hide first, so what another stream combines from them is never clear
        if on && !self.state.effects.contains(&Effect::HideBehind) {
            self.state.effects.push(Effect::HideBehind);
        }
    }
    fn hidden_flag(&mut self, source_id: &str) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        Some(self.state.hidden_flag(source_id))
    }
}

impl HostColour for Ctx<'_> {
    fn set_colour_stage(&mut self, owner: &str, stage: Option<ColourStage>, order: i32, source_id: Option<&str>) {
        if self.state.is_quiet() {
            return;
        }
        self.state.colour.set_stage(owner, stage, order, source_id);
        // The pipeline bakes the stages into a new LUT for the stream's step
        self.state.effects.push(Effect::FrameStep("colour".into()));
    }
    fn set_left_colour_stage(&mut self, owner: &str, stage: Option<ColourStage>, order: i32, source_id: &str) {
        if self.state.is_quiet() {
            return;
        }
        self.state.colour.set_left_stage(owner, stage, order, source_id);
        self.state.effects.push(Effect::ColourBehind);
    }
    fn colour_split(&mut self, owner: &str, position: Option<f32>) {
        if self.state.is_visiting() {
            return;
        }
        self.state.colour.set_split(owner, position);
        // A compare needs the picture from before the colour step kept for the preview
        self.state.effects.push(Effect::FrameStep("colour".into()));
    }
}

impl HostSensors for Ctx<'_> {
    fn want_sensors(&mut self, owner: &str, kinds: &[String]) {
        if self.state.is_visiting() {
            return;
        }
        if let Some(sensors) = self.state.link.as_ref().and_then(|l| l.sensors()) {
            sensors.want(owner, kinds);
        }
    }
    fn sensor_status(&self, source_id: Option<&str>) -> Value {
        self.state.link.as_ref().and_then(|l| l.sensors()).map_or(Value::Null, |s| s.status(source_id))
    }
    fn sensors(&self) -> Arc<dyn SensorReader> {
        match self.state.link.as_ref().and_then(|l| l.sensors()) {
            Some(hub) => Arc::new(HubReader(hub)),
            None => Arc::new(NoSensors),
        }
    }
}

impl HostPackets for Ctx<'_> {
    fn packets_problem(&self) -> String {
        let st = &self.state.streams;
        // While the panels move, and for a camera behind them, what the shown stream says is another one's
        let picked = self.state.selected.as_deref().filter(|id| self.state.is_visiting() || st.source_id.as_deref().is_some_and(|shown| shown != *id));
        let plugin_source = picked.map_or(st.plugin_source, |id| !telescope_core::source::is_phone_id(id));
        if plugin_source {
            return telescope_core::i18n::tr("Phone stream required.");
        }
        let heavy = match picked.map_or(st.url.as_ref(), |id| st.urls.get(id)) {
            Some(url) => url.ends_with(".mjpeg"),
            None => self.state.plugin_config("stream_output").is_some_and(|c| c["format"] == "mjpeg"),
        };
        if heavy { telescope_core::i18n::tr("Light format required. Heavy sends whole pictures with no keyframes to work with.") } else { String::new() }
    }
    fn change_packets(&mut self, owner: &str, factory: Option<Arc<dyn PacketStepFactory>>) {
        let source = self.picked_source_id().unwrap_or_default();
        self.state.change_packets(&source, owner, factory);
    }
}

impl Host for Ctx<'_> {
    fn emit(&mut self, event: Event) {
        if let Some(event) = self.state.say_there(event) {
            self.state.bus.emit(event);
        }
    }
    fn share(&mut self, owner: &str, name: &str, value: Option<Value>) -> Result<(), String> {
        if owner != self.me {
            return Err(format!("{} can't share as {owner}", self.me));
        }
        if self.state.is_visiting() {
            return Ok(());
        }
        if let Some(key) = self.state.registry.set(owner, name, value)? {
            self.state.bus.emit(Event::SharedChanged { key });
        }
        Ok(())
    }
    fn shared(&self, key: &str) -> Option<Value> {
        self.state.registry.get(key)
    }
    fn shared_keys(&self, prefix: &str) -> Vec<String> {
        self.state.registry.keys(prefix)
    }
    fn has_plugin(&self, name: &str) -> bool {
        self.state.index(name).is_some_and(|i| self.state.slots[i].stopped.is_none()) || name == self.me
    }
    fn schedule(&mut self, after_ms: u64, token: &str) {
        self.state.effects.push(Effect::Schedule { plugin: self.me.clone(), token: token.into(), ms: after_ms });
    }
    fn cancel_schedule(&mut self, token: &str) {
        self.state.effects.push(Effect::CancelSchedule { plugin: self.me.clone(), token: token.into() });
    }
    fn poster(&self) -> Option<Arc<dyn telescope_core::host::Poster>> {
        // Nobody would be there to take a copy's post
        (!self.state.is_visiting()).then(|| Arc::new(crate::shell::PluginPoster { owner: self.me.clone(), posts: self.state.posts.clone() }) as Arc<dyn telescope_core::host::Poster>)
    }
    fn want_stats(&mut self, owner: &str, on: bool) {
        if self.state.is_visiting() {
            return;
        }
        telescope_core::stats::Hub::shared().want(owner, on);
        // Measuring every plugin's time is no use on a stream that has stopped making frames
        let key = format!("stats:{owner}");
        if on {
            self.state.frame_wants.insert(key);
        } else {
            self.state.frame_wants.remove(&key);
        }
        self.state.sync_idle();
    }
    fn want_system(&mut self, owner: &str, on: bool) {
        if self.state.is_visiting() {
            return;
        }
        telescope_core::stats::Hub::shared().want_system(owner, on);
    }
    fn set_effects_step_down(&mut self, on: bool) {
        telescope_core::effort::Effort::shared().set_auto(on);
    }
    fn set_effects_follow_power(&mut self, on: bool) {
        telescope_core::stats::Hub::shared().set_power_aware(on);
    }
    fn hold_effects_full(&mut self, on: bool) {
        telescope_core::effort::Effort::shared().hold_full(on);
    }
    fn allow_heads(&mut self, on: bool) {
        telescope_core::effort::Effort::shared().allow_heads(on);
    }
    fn keep_steps_on_card(&mut self, on: bool) {
        telescope_core::balance::Balance::shared().keep_on_card(on);
    }
}

/// copy_action's Rust form, for a plugin's Issue: a button that copies text and leaves the banner up.
pub fn copy_url(text: &str) -> String {
    format!("{COPY_SCHEME}{text}")
}
