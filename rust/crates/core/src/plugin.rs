//! The plugin trait: built-in plugins implement it in Rust, the plugin host implements it for Lua and WASM ones.

use crate::controls::{Controls, ALL};
use crate::event::Event;
use crate::frame::{FrameStage, FrameStep};
use crate::host::Host;
use crate::i18n::n_;
use crate::ui::{ActionSpec, CardSpec, KeyInput, SettingsSection, TrayAction, UiEvent, UiSpec};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The tabs of the settings window, in order: (id, name).
pub const SETTINGS_TABS: &[(&str, &str)] = &[
    ("general", n_("General")),
    ("sources", n_("Sources")),
    ("streaming", n_("Streaming")),
    ("video", n_("Video")),
    ("audio", n_("Audio")),
    ("devices", n_("Virtual camera & phone")),
    ("shortcuts", n_("Keyboard shortcuts")),
    ("plugins", n_("Plugins")),
    ("about", n_("Updates & About")),
];

/// The plugin groups, in order: (id, name). An id that isn't here goes under Extras.
pub const PLUGIN_CATEGORIES: &[(&str, &str)] = &[
    ("sources", n_("Sources")),
    ("camera", n_("Camera")),
    ("look", n_("Look")),
    ("vision", n_("People")),
    ("preview", n_("Preview tools")),
    ("on_screen", n_("On screen")),
    ("sound", n_("Sound")),
    ("streaming", n_("Streaming")),
    ("extras", n_("Extras")),
];

/// What a plugin is, as plain data: the class attributes of TelescopePlugin. A Lua or WASM plugin gives it in its plugin.json.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginInfo {
    /// Its id: where its settings are saved, and what the Plugins tab knows it by.
    pub name: String,
    /// What the Plugins tab calls it, in English (the window translates it).
    pub title: String,
    /// One plain sentence for the Plugins tab: what it does.
    pub about: String,
    /// What people lose or keep while it's off and couldn't guess, or empty.
    pub when_off: String,
    /// More words the plugin list and the settings search find it by, marked with `n_ctx("search", ...)`.
    pub keywords: String,
    /// Telescope can't work without it (only Connection).
    pub required: bool,
    /// A built-in one that's off until switched on in Plugins.
    pub optional: bool,
    /// It uses person masks or people: switching it on downloads the vision pack first.
    pub needs_vision: bool,
    /// A proof of concept or public preview, not a finished feature: the Plugins tab tags it "Lab".
    pub lab: bool,
    /// It has technical limits that won't go away: the Plugins tab tags it "Limited".
    pub limited: bool,
    /// An id from PLUGIN_CATEGORIES.
    pub category: String,
    /// The group its cards are coloured and ordered by, when that isn't category.
    pub cards_like: String,
    pub icon: String,
    /// Its card stays at the top of its column, above the groups.
    pub pinned: bool,
    /// Presets save its get_config() and bring it back through apply_preset().
    pub in_presets: bool,
    /// What presets save of it is about every camera, not only the one the preset belongs to.
    pub presets_for_all: bool,
    /// Each phone (or other source) gets its own copy of its settings.
    pub device_local: bool,
    /// Its card isn't about the picked camera alone, and what it does to all of them (in English): the tooltip of the "All cameras" tag the card
    /// has while several stream. The list of what's on keeps it apart. Empty for a card about one camera.
    pub all_cameras: String,
    #[serde(deserialize_with = "stage_or_effects")]
    pub frame_stage: FrameStage,
    /// With several streams, hear about the one the panels show (false: the main one, like the mic).
    pub follows_focus: bool,
    /// Where the header widget goes: "left" (with the phone picker) or "right".
    pub header_side: String,
    /// Built-in plugins it can't work without, by name: an added plugin's plugin.json "needs". It doesn't start while one of them is off. A
    /// built-in plugin never has any, since built-ins don't depend on each other (ARCHITECTURE.md).
    pub needs: Vec<String>,
    /// It came from a plugin folder, not from Telescope itself: only the plugin host sets it, from the manifest's origin.
    pub added: bool,
}

/// A frame_stage that names no stage counts as "effects", like frame_stage_index() in Python.
fn stage_or_effects<'de, D: serde::Deserializer<'de>>(d: D) -> Result<FrameStage, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(d)?).unwrap_or_default())
}

impl PluginInfo {
    /// What its cards take their colour and place from.
    pub fn card_group(&self) -> &str {
        if self.cards_like.is_empty() { &self.category } else { &self.cards_like }
    }
}

impl Default for PluginInfo {
    fn default() -> Self {
        PluginInfo {
            name: String::new(),
            title: String::new(),
            about: String::new(),
            when_off: String::new(),
            keywords: String::new(),
            required: false,
            optional: false,
            lab: false,
            limited: false,
            needs_vision: false,
            category: "extras".into(),
            cards_like: String::new(),
            icon: "plug".into(),
            pinned: false,
            in_presets: false,
            presets_for_all: false,
            device_local: false,
            all_cameras: String::new(),
            frame_stage: FrameStage::Effects,
            follows_focus: true,
            header_side: "left".into(),
            needs: Vec::new(),
            added: false,
        }
    }
}

/// A stream a plugin hears about, in place of on_stream_start's (stream_url, ctrl); control goes through Host::phone_control.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub source_id: String,
    pub url: String,
    /// The same for as long as this stream runs, through a hand-over that changes its url, and new when it starts again
    /// (what Python's ctrl object tells apart).
    #[serde(default)]
    pub session: u64,
}

/// Whether what a plugin does is on for the shown camera, as the bar's list of what's on shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switched {
    pub on: bool,
    /// Which of its looks it is ("Blur"), already translated, or empty.
    pub detail: String,
    /// What it's set to while it's on, for `set_switched_on` to go back to. Null when on is all there is to it.
    pub setting: Value,
}

impl Switched {
    pub fn new(on: bool, detail: &str) -> Switched {
        Switched { on, detail: detail.into(), setting: Value::Null }
    }

    pub fn set_to(self, setting: Value) -> Switched {
        Switched { setting, ..self }
    }
}

impl From<bool> for Switched {
    fn from(on: bool) -> Switched {
        Switched::new(on, "")
    }
}

/// A set_config that couldn't take what it was given; the host then loads what fields it can (load_config_tolerantly).
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigRejected(pub String);

/// One plugin. Every method gets the host it may call; nothing is shared between plugins except through it and the bus.
pub trait Plugin: Send {
    fn info(&self) -> PluginInfo;

    /// A second one of it, to run one shortcut for this camera, which the panels don't show, and be thrown away: it gets that camera's settings, and shares nothing
    /// that the shown camera's picture reads. None for a plugin that only works on the camera shown.
    fn copy(&self, _camera: &str) -> Option<Box<dyn Plugin>> {
        None
    }

    /// A copy is asked for the picture of its camera again, since a file it couldn't wait for is there now (Host::redo_elsewhere).
    fn redo(&mut self, host: &mut dyn Host) {
        host.refresh_frame_step();
    }

    /// For one that keeps the settings of all its cameras itself: a preset is for this camera, which the panels don't show, until None says it's about theirs again.
    /// False for any other plugin.
    fn turn_to(&mut self, _camera: Option<&str>) -> bool {
        false
    }


    /// Its card and Settings sections as a table of controls. With one, the hooks below that a card needs already do their work: a plugin that writes its own on_event,
    /// on_ui, run_action or release_action passes the call to the same method of its Controls first.
    fn card_controls_mut(&mut self) -> Option<&mut Controls> {
        None
    }
    /// The same table for the hooks that only read it.
    fn card_controls(&self) -> Option<&Controls> {
        None
    }
    /// A control in the table changed, whoever changed it (controls::ALL for several at once).
    fn on_control(&mut self, host: &mut dyn Host, _key: &str) {
        host.refresh_frame_step();
    }

    /// Plugins are set up one at a time; state others follow is announced again from on_plugins_ready.
    fn setup(&mut self, host: &mut dyn Host) {
        if let Some(c) = self.card_controls_mut() {
            c.show(host);
        }
    }
    /// A device's settings just went in through set_config, which has no host: the moment to tell the host what they change
    /// (the view), before the stream they belong to hears it's on the panels.
    fn on_profile_applied(&mut self, _host: &mut dyn Host) {}
    /// Every plugin is set up and the saved settings are in: emit again any state other plugins follow.
    fn on_plugins_ready(&mut self, _host: &mut dyn Host) {}
    /// App is quitting: stop background services the plugin started.
    fn shutdown(&mut self, _host: &mut dyn Host) {}

    /// Every event on the bus, its own included. A Lua or WASM adapter filters before crossing over.
    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        if let Some(c) = self.card_controls_mut() {
            c.hear(host, event);
        }
    }

    fn card(&mut self) -> Option<CardSpec> {
        self.card_controls().and_then(Controls::card)
    }
    fn header_widget(&mut self) -> Option<UiSpec> {
        None
    }
    /// The picture it makes of several cameras, which the Cameras window offers for the first virtual camera. Asked for once, after card().
    fn joined_picture(&mut self) -> Option<crate::joined::PictureSpec> {
        None
    }
    /// For the list of what's on in the status bar: on when it changes the picture or the sound now, or acts by itself. Read after the plugin was
    /// called, so it only looks at fields. None keeps it out of the list, and app/tests/whats_on.rs wants the reason for a built-in one with a card.
    fn switched_on(&self) -> Option<Switched> {
        self.card_controls().and_then(Controls::header_switch).map(Switched::from)
    }
    /// Its switch in that list. `was` is the `Switched::setting` it had when it was last on, whoever switched it off: on again, everything is as it was.
    fn set_switched_on(&mut self, host: &mut dyn Host, on: bool, _was: &Value) {
        if let Some(key) = self.card_controls_mut().and_then(|c| c.set_header_switch(host, on)) {
            self.on_control(host, &key);
        }
    }
    /// How the Cameras window names this plugin where a camera with no virtual camera can go. Asked for once, after card(). A person's click there
    /// is the UiEvent joined::SEND of the ui joined::SENDER, with the source's id, its name and whether to send it (Host::sends_streams answers).
    fn stream_sender(&mut self) -> Option<crate::joined::StreamSender> {
        None
    }
    /// Asked for once when the settings window first opens.
    fn settings_sections(&mut self) -> Vec<SettingsSection> {
        self.card_controls().map(Controls::settings_sections).unwrap_or_default()
    }
    /// Asked for once at startup; kept up to date with HostUi::update_tray_action.
    fn tray_actions(&mut self) -> Vec<TrayAction> {
        Vec::new()
    }
    fn on_tray_action(&mut self, _host: &mut dyn Host, _id: &str) {}
    /// Asked for once, after card().
    fn actions(&mut self) -> Vec<ActionSpec> {
        self.card_controls().map(Controls::actions).unwrap_or_default()
    }
    /// Does an action; what to say about it ("Microphone: muted"), or None when it can't right now.
    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        let (said, changed) = self.card_controls_mut()?.run_action(host, id, params)?;
        if let Some(key) = changed {
            self.on_control(host, &key);
        }
        Some(said)
    }
    /// Why run_action gave None, in the words the card's own tooltip has for it. None when the card gives no reason.
    fn why_not(&mut self, _host: &mut dyn Host, _id: &str, _params: &Value) -> Option<String> {
        self.card_controls().and_then(Controls::why)
    }
    /// A key held for an ActionSpec with on_release came back up.
    fn release_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) {
        if let Some(key) = self.card_controls_mut().and_then(|c| c.release_action(host, id, params)) {
            self.on_control(host, &key);
        }
    }
    /// A key pressed or let go in one of Telescope's windows, before the control with focus sees it; true keeps it from
    /// that control (Shortcuts' key filter).
    fn on_key(&mut self, _host: &mut dyn Host, _key: &KeyInput) -> bool {
        false
    }
    /// Keys held in Telescope's windows won't come back up there: it lost focus.
    fn on_keys_lost(&mut self, _host: &mut dyn Host) {}
    /// Telescope quits and saves once more after this: every held key counts as up, though nobody let go of it.
    fn on_keys_over(&mut self, _host: &mut dyn Host) {}
    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if let Some(key) = self.card_controls_mut().and_then(|c| c.on_ui(host, event)) {
            self.on_control(host, &key);
        }
    }
    /// A banner button with IssueDoes::Plugin, or "dismiss" for an Issue with tell_dismiss.
    fn on_issue_action(&mut self, _host: &mut dyn Host, _key: &str, _id: &str) {}

    /// At Start, before source_id gets ready (None: the picked one): whether the virtual camera can take a stream. False
    /// ends this Start, and this plugin has said why or is asking the person, who can start again from there.
    fn ensure_virtual_camera(&mut self, _host: &mut dyn Host, _interactive: bool, _source_id: Option<&str>) -> bool {
        true
    }
    /// (width, height, fps) a stream's worker asks for, from the plugin that shapes the stream (Stream output).
    fn stream_params(&self) -> Option<(Option<u32>, Option<u32>, u32)> {
        None
    }
    /// What the phone should open at when a stream starts, from the plugin that shapes the stream.
    fn opening(&self) -> Option<crate::link::StreamRequest> {
        None
    }
    /// 1 of 3: a start has begun, the phone's wake included, heard at once on the host's thread before anything wakes (Event::StreamStartBegan
    /// is the same moment but reaches plugins a turn later). Only for what has to hold from this instant, like a download that must not stop adb.
    fn on_stream_start_began(&mut self, _host: &mut dyn Host) {}
    /// 2 of 3: a stream is about to open the virtual camera; anything holding it while idle lets go now.
    fn on_stream_starting(&mut self, _host: &mut dyn Host) {}
    /// 3 of 3: the stream this plugin hears about started, or came back after a drop.
    fn on_stream_start(&mut self, _host: &mut dyn Host, _stream: &StreamInfo) {}
    /// The stream this plugin hears about ended (or stops to start again: host.is_restarting()).
    fn on_stream_stop(&mut self, _host: &mut dyn Host) {}
    /// Moved onto a stream that was already running. By default treated like on_stream_start.
    fn on_focus_gained(&mut self, host: &mut dyn Host, stream: &StreamInfo) {
        self.on_stream_start(host, stream);
    }
    /// Moved off a stream that carries on without it. By default treated like on_stream_stop.
    fn on_focus_lost(&mut self, host: &mut dyn Host) {
        self.on_stream_stop(host);
    }
    /// The stream carries on with the camera off: no frames until on_camera_on.
    fn on_camera_off(&mut self, _host: &mut dyn Host) {}
    fn on_camera_on(&mut self, _host: &mut dyn Host) {}
    fn on_phone_state(&mut self, _host: &mut dyn Host, _state: &Value) {}

    /// process_frame frozen at the current settings; asked for again after HostUi::refresh_frame_step. None: frames pass untouched.
    fn frame_step(&mut self) -> Option<FrameStep> {
        None
    }

    /// More frame steps than frame_step's one, each at a stage of its own and in the order they run within it (after frame_step's). For a plugin
    /// whose work has to come at two places in the picture's path, like Filters cleaning up before the grade and finishing after it.
    fn staged_frame_steps(&mut self) -> Vec<(FrameStage, FrameStep)> {
        Vec::new()
    }

    fn get_config(&self) -> Value {
        self.card_controls().map_or_else(|| Value::Object(Map::new()), Controls::config)
    }
    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        if let Some(c) = self.card_controls_mut() {
            c.set_config(cfg);
        }
        Ok(())
    }
    /// What a preset saves of this plugin: its get_config() unless some of that is not for presets (a folder, content people made like saved layouts).
    fn preset_config(&self) -> Value {
        self.get_config()
    }
    /// What Update puts in a preset that has `saved` of this plugin: preset_config() unless the preset leaves part of it out.
    fn preset_update(&self, _saved: &Value) -> Value {
        self.preset_config()
    }
    /// What a preset's part for this plugin says in a few words ("1920 × 1080, 30 fps"). "" when it holds nothing for the camera shown.
    fn preset_words(&self, saved: &Value) -> String {
        crate::settings::on_words(saved)
    }
    /// Before the preset in use is compared with the settings now: takes out of both what moves by itself or makes no difference.
    fn preset_compare(&self, _saved: &mut Value, _now: &mut Value) {}
    /// Load settings from a preset or a tool outside the window; plugins that drive the phone also send them while streaming. A plugin that shows or
    /// does something else with its settings has to do so here: no other hook is sure to follow. Its frame step is asked for again anyway.
    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.set_config(cfg)?;
        if let Some(c) = self.card_controls_mut() {
            c.show(host);
            self.on_control(host, ALL);
        }
        Ok(())
    }
    /// Take back everything get_config() gave before, for an undo. Only a plugin whose apply_preset() leaves some of it alone needs its own.
    fn put_back(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.apply_preset(host, cfg)
    }
    /// The settings a tool outside the window (the MCP server) may list and change, with their ranges. They are keys of get_config(),
    /// and a change goes in through apply_preset() so the plugin's own checks apply. Nothing by default.
    fn settings(&self) -> Vec<crate::settings::SettingSpec> {
        self.card_controls().map(Controls::settings).unwrap_or_default()
    }
    /// A few ("Label", "value") lines for Copy diagnostics. No tokens, addresses or names.
    fn diagnostics(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// What a plugin following the panels keeps about a stream they moved away from while it streams on, so coming back to it
/// picks up where it was instead of starting over. A stream is told apart by its
/// StreamInfo::session, as the phone's ctrl object was.
#[derive(Clone, Debug)]
pub struct StreamsBehind<T> {
    kept: std::collections::HashMap<Option<String>, (u64, T)>,
}

impl<T> Default for StreamsBehind<T> {
    fn default() -> Self {
        StreamsBehind { kept: std::collections::HashMap::new() }
    }
}

impl<T> StreamsBehind<T> {
    /// From on_focus_lost: `value` is kept for the stream the panels are leaving (`stream` its session, None when it has none).
    pub fn keep(&mut self, host: &dyn crate::host::HostStreams, stream: Option<u64>, value: T) {
        let sid = host.focused_source_id();
        match stream {
            Some(session) => {
                self.kept.insert(sid, (session, value));
            }
            None => {
                self.kept.remove(&sid);
            }
        }
    }

    /// From on_focus_gained: what keep() held for this stream, or None if it has started again since.
    pub fn take(&mut self, host: &dyn crate::host::HostStreams, stream: u64) -> Option<T> {
        let kept = self.kept.remove(&host.focused_source_id())?;
        (stream == kept.0).then_some(kept.1)
    }

    /// From on_stream_stop: the shown stream ended, so nothing about it is kept (and nothing at all once idle).
    pub fn drop_shown(&mut self, host: &dyn crate::host::HostStreams) {
        self.kept.remove(&host.focused_source_id());
        if !host.is_streaming() {
            self.kept.clear();
        }
    }
}

/// _set_plugin_config: load cfg; if the plugin rejects it, keep the fields that load on their own and the defaults for the rest.
pub fn load_config_tolerantly(plugin: &mut dyn Plugin, defaults: &Value, cfg: &Value) {
    let Err(why) = plugin.set_config(cfg) else { return };
    log::warn!("Saved settings for {} couldn't be loaded ({}); keeping what does load", plugin.info().name, why.0);
    let mut good = defaults.as_object().cloned().unwrap_or_default();
    for (key, value) in cfg.as_object().into_iter().flatten() {
        let mut trial = good.clone();
        trial.insert(key.clone(), value.clone());
        if plugin.set_config(&Value::Object(trial)).is_ok() {
            good.insert(key.clone(), value.clone());
        } else {
            log::warn!("Saved {} setting {key:?} couldn't be loaded; using its default", plugin.info().name);
        }
    }
    let _ = plugin.set_config(&Value::Object(good));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Default)]
    struct Plain(Vec<String>);

    impl Plugin for Plain {
        fn info(&self) -> PluginInfo {
            PluginInfo { name: "plain".into(), ..Default::default() }
        }
        fn on_stream_start(&mut self, _host: &mut dyn Host, stream: &StreamInfo) {
            self.0.push(format!("start {}", stream.url));
        }
        fn on_stream_stop(&mut self, _host: &mut dyn Host) {
            self.0.push("stop".into());
        }
    }

    #[test]
    fn the_focus_hooks_default_to_the_stream_hooks() {
        let (mut plain, mut host) = (Plain::default(), crate::testing::FakeHost::new());
        plain.on_focus_gained(&mut host, &StreamInfo { source_id: "p".into(), url: "url".into(), session: 1 });
        plain.on_focus_lost(&mut host);
        assert_eq!(plain.0, ["start url", "stop"]);
    }

    #[derive(Default)]
    struct Picky {
        cfg: Value,
    }

    impl Plugin for Picky {
        fn info(&self) -> PluginInfo {
            PluginInfo { name: "picky".into(), ..Default::default() }
        }
        fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
            if cfg.get("size").is_some_and(|s| !s.is_u64()) {
                return Err(ConfigRejected("size".into()));
            }
            self.cfg = cfg.clone();
            Ok(())
        }
    }

    #[test]
    fn one_bad_field_keeps_the_rest() {
        let mut p = Picky::default();
        load_config_tolerantly(&mut p, &json!({"size": 3, "on": false}), &json!({"size": "big", "on": true, "extra": 1}));
        assert_eq!(p.cfg, json!({"size": 3, "on": true, "extra": 1}));
    }

    #[test]
    fn info_reads_from_plugin_json_with_defaults() {
        let info: PluginInfo = serde_json::from_value(json!({"name": "lower_thirds", "frame_stage": "overlay"})).unwrap();
        assert_eq!(info.frame_stage, FrameStage::Overlay);
        assert_eq!(info.category, "extras");
        assert!(info.follows_focus);
    }

    #[test]
    fn a_stream_left_behind_is_picked_up_where_it_was() {
        let mut host = crate::testing::FakeHost::new();
        host.streaming = true;
        host.focused = Some("a".into());
        let mut behind: StreamsBehind<i32> = StreamsBehind::default();
        behind.keep(&host, Some(1), 7);
        assert_eq!(behind.take(&host, 1), Some(7));
        assert_eq!(behind.take(&host, 1), None, "taken once");
        // It started again in between: a new url, so what was kept doesn't apply
        behind.keep(&host, Some(1), 8);
        assert_eq!(behind.take(&host, 2), None);
        // Nothing to keep without a stream, and nothing kept once idle
        behind.keep(&host, Some(1), 9);
        behind.keep(&host, None, 10);
        assert_eq!(behind.take(&host, 1), None);
        behind.keep(&host, Some(1), 11);
        host.focused = Some("b".into());
        host.streaming = false;
        behind.drop_shown(&host);
        host.focused = Some("a".into());
        assert_eq!(behind.take(&host, 1), None);
    }

    #[test]
    fn an_unknown_frame_stage_counts_as_effects() {
        let info: PluginInfo = serde_json::from_value(json!({"name": "x", "frame_stage": "sparkles"})).unwrap();
        assert_eq!(info.frame_stage, FrameStage::Effects);
    }
}
