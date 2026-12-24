//! The Cinema tools plugin: focus peaking, zebras, false colour, scopes, framing guides and a level on the
//! preview, for judging focus, exposure, framing and a straight horizon. They are drawn on the preview only, so apps never see
//! them. The pixel work is in `cinema_tools`, the scopes' maths in `scopes` and what is drawn over the picture in `cinema_paint`.

use crate::cinema_paint::{self, CinemaLayer};
use crate::cinema_tools::*;
use serde_json::{json, Value};
use std::sync::Arc;
use telescope_core::controls::{choice, slider, switch, Controls};
use telescope_core::event::Event;
use telescope_core::host::Host;
use telescope_core::i18n::{n_, tr, tr_ctx};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, Switched};

pub const NAME: &str = "cinema";
const TITLE: &str = n_("Cinema tools");
/// What can be drawn on the preview.
const TOOLS: &[&str] = &["peaking", "zebras", "false_colour", "level", "guides", "scope"];

/// The timer that checks the preview still draws the level guide.
const T_SEEN: &str = "seen";
const SEEN_EVERY_MS: u64 = 1000;

/// The tools on the card, and their options in Settings.
fn controls() -> Controls {
    let tool = |key, label, about, tip, icon, id| switch(key, label, false).about(about).tip(tip).icon(icon).shortcut(id, label).tile("sliders", n_("Tools"));
    let colours = PEAKING_COLOURS.map(|(key, name, _)| (key, name));
    let sizes = SIZES.map(|(key, name, _)| (key, name));
    Controls::new(NAME, TITLE, n_("Show focus peaking, zebras, false colour, scopes, guides and a level on the preview."), "focus", vec![
        tool("peaking", n_("Focus peaking"), "Outlines what is in focus on the preview", n_("Outline the parts of the picture that are in focus."), "focus", "cinema.peaking"),
        tool("zebras", n_("Zebras"), "Stripes over what is too bright on the preview", n_("Show stripes on areas that are about to clip to white."), "stripes", "cinema.zebras"),
        tool("false_colour", n_("False colour"), "Paints the preview by how bright each part is", n_("Colour each area of the picture by its brightness."), "colour", "cinema.false_colour"),
        tool("level", n_("Level"), "Shows a level line on the preview", n_("Show a horizon line from the phone's motion sensors."), "level", "cinema.level").with_problem(n_("Level unavailable")),
        choice("guides", n_("Guides"), &GUIDES).icon("grid").tip(n_("Lines to help frame the shot.")).shortcut("cinema.guides", n_("Guides"))
            .about("Which framing lines show on the preview")
            .options_about(&["No lines", "A grid of thirds", "A cross through the centre", "A grid of four by four boxes", "Lines at the golden ratio"]),
        choice("scope", n_("Scope"), &SCOPES).icon("waveform").tip(n_("Which scope is drawn on the preview.")).shortcut("cinema.scope", n_("Scope"))
            .about("Which brightness or colour graph shows on the preview")
            .options_about(&["No graph", "How many pixels sit at each brightness", "Brightness across the width of the picture", "The waveform of red, green and blue side by side", "Colours placed by hue and strength"]),
    ]).resets(n_("Turn the tools off and set the guides and scope back to default."))
    .page(NAME, TITLE, "", "focus", vec![
        choice("peaking_colour", n_("Peaking colour"), &colours).icon("colour").tip(n_("The colour that marks the sharp parts of the picture")).segmented(0)
            .about("The colour of the focus outlines").options_about(&["Red outlines", "Green outlines", "Blue outlines", "White outlines"]),
        slider("peaking_level", n_("Peaking sensitivity"), 1..=10, 5).icon("focus").tip(n_("Higher values also outline softer edges."))
            .about("How soft an edge has to be to still be outlined"),
        slider("zebra_level", n_("Zebras from"), 70..=100, 95).icon("stripes").tip(n_("How bright something has to be to get stripes.")).unit("%")
            .about("How bright something has to be to get stripes"),
        choice("scope_size", n_("Scope size"), &sizes).starts_at("medium").icon("aspect").tip(n_("How big the scope is on the preview")).segmented(100)
            .about("How big the graph is").options_about(&["About a quarter of the preview's width", "About a third of the preview's width", "Half the preview's width"]),
    ]).resets(n_("Set the peaking colour, sensitivity, zebra level and scope size back to default."))
    .in_settings("video", 40, "preview", tr_ctx("search", "focus peaking zebras false colour color scopes waveform parade vectorscope histogram exposure monitor grid guides rule of thirds golden ratio composition framing"))
}

pub struct CinemaPlugin {
    layer: Arc<CinemaLayer>,
    look: Look,
    /// The layer is on the preview.
    shown: bool,
    filter: LevelFilter,
    wants_sensors: bool,
    controls: Controls,
    /// set_config has no host: the card and the preview hear the settings with the next hook that has one.
    pending: bool,
    /// The check that the guide is drawn is waiting on the host's timer.
    timer: bool,
    clock: Arc<dyn Fn() -> f64 + Send + Sync>,
}

impl Default for CinemaPlugin {
    fn default() -> Self {
        CinemaPlugin::new()
    }
}

impl CinemaPlugin {
    pub fn new() -> CinemaPlugin {
        CinemaPlugin::with_clock(Arc::new(cinema_paint::now))
    }

    pub fn with_clock(clock: Arc<dyn Fn() -> f64 + Send + Sync>) -> CinemaPlugin {
        CinemaPlugin {
            layer: Arc::new(CinemaLayer::with_clock(clock.clone())),
            look: Look::default(),
            shown: false,
            filter: LevelFilter::default(),
            wants_sensors: false,
            controls: controls(),
            pending: false,
            timer: false,
            clock,
        }
    }

    /// The layer the preview draws, for tests that look at it.
    pub fn layer(&self) -> Arc<CinemaLayer> {
        self.layer.clone()
    }

    pub fn look(&self) -> &Look {
        &self.look
    }

    fn catch_up(&mut self, host: &mut dyn Host) {
        if self.pending {
            self.pending = false;
            self.changed(host);
        }
    }

    /// What the controls say is what the layer draws.
    fn changed(&mut self, host: &mut dyn Host) {
        let c = &self.controls;
        let look = Look {
            peaking: c.on("peaking"), zebras: c.on("zebras"), false_colour: c.on("false_colour"), level: c.on("level"),
            guides: GUIDES[c.place("guides")].0, scope: SCOPES[c.place("scope")].0,
            peaking_colour: PEAKING_COLOURS[c.place("peaking_colour")].0, peaking_level: c.number("peaking_level"), zebra_level: c.number("zebra_level"), scope_size: SIZES[c.place("scope_size")].0,
        };
        self.set_look(host, look);
        self.controls.show(host);
    }

    /// _set_look: the layer draws this, and is on the preview while anything is on.
    fn set_look(&mut self, host: &mut dyn Host, look: Look) {
        self.layer.set_look(look.clone());
        let any = look.any();
        if any && !self.shown {
            host.add_preview_pass(NAME, self.layer.clone());
        } else if !any && self.shown {
            host.remove_preview_layer(NAME);
        }
        self.shown = any;
        if look.level && !self.timer {
            // just added: the preview gets its chance to draw it
            self.layer.set_painted_at((self.clock)());
            self.timer = true;
            host.schedule(SEEN_EVERY_MS, T_SEEN);
        } else if !look.level && self.timer {
            self.timer = false;
            host.cancel_schedule(T_SEEN);
        }
        self.look = look.clone();
        self.want_sensors(host, look.level && self.seen());
        host.refresh_preview();
    }

    // ── Level guide ───────────────────────────────────────────────────────

    fn want_sensors(&mut self, host: &mut dyn Host, on: bool) {
        if on == self.wants_sensors {
            return;
        }
        self.wants_sensors = on;
        host.want_sensors(NAME, &if on { vec!["orientation".to_string()] } else { Vec::new() });
        if !on {
            self.filter.reset();
            self.layer.set_level(None);
        }
        self.show_level_status(host);
    }

    /// Whether the preview drew the guide lately.
    fn seen(&self) -> bool {
        (self.clock)() - self.layer.painted_at() < LEVEL_UNSEEN_S
    }

    fn check_seen(&mut self, host: &mut dyn Host) {
        if self.timer {
            host.schedule(SEEN_EVERY_MS, T_SEEN);
        }
        let on = self.look.level && self.seen();
        self.want_sensors(host, on);
    }

    fn on_sensors(&mut self, host: &mut dyn Host, source_id: &str) {
        if !self.wants_sensors || host.focused_source_id().as_deref() != Some(source_id) {
            return;
        }
        self.show_level_status(host);
        let reading = host.sensors().reading(Some(source_id));
        let number = |name: &str| reading.as_ref().and_then(|r| r.get(name)).and_then(Value::as_f64);
        let (Some(_), Some(pitch)) = (reading.as_ref(), number("pitch")) else {
            if self.layer.level().is_some() {
                self.filter.reset();
                self.layer.set_level(None);
                host.refresh_preview();
            }
            return;
        };
        let at = number("orientation_at").unwrap_or(0.0);
        let old = self.layer.level();
        if old.is_some_and(|(_, old_at)| at <= old_at) {
            // a heartbeat or another kind: nothing new about the horizon, so it can still go stale
            return;
        }
        let roll = number("roll").map(|r| shown_roll(r, &host.view()));
        let level = self.filter.update(roll, Some(pitch), at);
        self.layer.set_level(level.map(|l| (l, at)));
        // Painted again only when what's drawn changes, at the tenth of a degree it shows
        if old.is_none() || level.is_none() || drawn(&old.unwrap().0) != drawn(&level.unwrap()) {
            host.refresh_preview();
        }
    }

    /// Why the level can't show, if it can't, on the card.
    fn show_level_status(&mut self, host: &mut dyn Host) {
        let status = if self.wants_sensors { Some(host.sensor_status(None)) } else { None };
        let problem = status.as_ref().filter(|s| s.get("state").and_then(Value::as_str) == Some("unavailable")).and_then(|s| {
            let reason = s.get("reason").and_then(Value::as_str).unwrap_or("");
            LEVEL_PROBLEMS.iter().find(|(r, _)| *r == reason).map(|(_, text)| tr(text))
        });
        self.controls.say(json!({"problem-level": problem.unwrap_or_default()}));
        self.controls.show(host);
    }

}

impl Plugin for CinemaPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: TITLE.into(),
            about: n_("Judge focus, exposure, framing and a straight horizon with focus peaking, zebras, false colour, scopes, framing guides and a level on the preview.").into(),
            when_off: n_("Without the Cinema tools plugin there's no Cinema tools card and the preview shows only the picture.").into(),
            category: "preview".into(),
            icon: "focus".into(),
            optional: true,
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
        Some(self.controls.any_on(TOOLS))
    }

    fn set_switched_on(&mut self, host: &mut dyn Host, on: bool, was: &Value) {
        self.controls.set_any_on(host, TOOLS, on, was);
        self.changed(host);
    }

    fn on_control(&mut self, host: &mut dyn Host, _key: &str) {
        self.pending = false;
        self.changed(host);
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.controls.set_config(cfg);
        self.pending = true;
        Ok(())
    }

    fn on_plugins_ready(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        if self.timer {
            self.timer = false;
            host.cancel_schedule(T_SEEN);
        }
        self.want_sensors(host, false);
        if self.shown {
            host.remove_preview_layer(NAME);
            self.shown = false;
        }
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.catch_up(host);
        self.controls.hear(host, event);
        match event {
            Event::SensorsChanged { source_id } => self.on_sensors(host, source_id),
            // the old tilt as shown means nothing now
            Event::ViewChanged { .. } | Event::DeviceChanged { .. } => self.filter.reset(),
            Event::TimerFired { owner, token } if owner == NAME && token == T_SEEN => self.check_seen(host),
            _ => {}
        }
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let look = &self.look;
        let guides = format!("{} guides", look.guides);
        let on: Vec<&str> = [
            ("peaking", look.peaking),
            ("zebras", look.zebras),
            ("false colour", look.false_colour),
            (look.scope, look.scope != "off"),
            ("level", look.level),
            (guides.as_str(), look.guides != "off"),
        ]
        .into_iter()
        .filter(|(_, used)| *used)
        .map(|(name, _)| name)
        .collect();
        vec![("Cinema tools".into(), if on.is_empty() { "nothing on".into() } else { on.join(", ") })]
    }
}

#[cfg(test)]
#[path = "cinema_tests.rs"]
mod tests;
