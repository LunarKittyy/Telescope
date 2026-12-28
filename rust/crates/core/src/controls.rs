//! A card, and what it has in Settings, written as a table of its controls. The table makes the .slint text and does the saving, presets, Reset, shortcuts and dimming through the defaults in `Plugin`.

use crate::actions::{self, Choice, SliderSpec};
use crate::config::clamped_int;
use crate::event::Event;
use crate::host::Host;
use crate::i18n::tr;
use crate::plugin::Switched;
use crate::settings::{off_default, reset_config, SettingSpec};
use crate::ui::{ActionSpec, CardSpec, SettingsSection, SlintSource, UiEvent, UiSpec};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// What `Plugin::on_control` hears when more than one control changed at once: a preset, Reset or loaded settings.
pub const ALL: &str = "*";

#[derive(Clone, Debug)]
enum Kind {
    Switch,
    /// Whole steps from lo to hi; a step shows as `scale` of the unit.
    Slider { lo: i64, hi: i64, scale: f64, unit: String, signed: bool },
    /// (saved value, English text) pairs.
    Choice(Vec<(String, String)>),
    /// A button that stays lit while it's on. Not a setting: it's off at every start.
    Button,
}

/// One control of a card. Texts are English, marked with `n_` where they're written.
#[derive(Clone, Debug)]
pub struct Control {
    key: String,
    label: String,
    kind: Kind,
    default: Value,
    tip: String,
    about: String,
    icon: String,
    heading: String,
    /// The shortcut's id and what it's called.
    shortcut: Option<(String, String)>,
    needs: Vec<String>,
    under: Option<String>,
    header: bool,
    vision: bool,
    /// It hides something: a shortcut turns it on whatever state the card is in, and only a hand turns it off.
    hides: bool,
    keywords: String,
    /// What each option of a choice does, for the tools that list settings (not translated). The options' names when they aren't given.
    options_about: Vec<String>,
    /// Kept out of what those tools list.
    unlisted: bool,
    /// The icon and name of the row this switch shares with the tiles next to it.
    tile: Option<(String, String)>,
    /// A choice as buttons side by side: how wide in Theme.u, or 0 for the whole row.
    segments: Option<u32>,
    /// What the line under it says while the fact `problem-<key>` has a reason.
    problem: String,
    /// The card or Settings section it's on, by its place in `Controls::pages`.
    page: usize,
}

fn control(key: &str, label: &str, kind: Kind, default: Value) -> Control {
    Control {
        key: key.into(), label: label.into(), kind, default, tip: String::new(), about: String::new(), icon: String::new(), heading: String::new(),
        shortcut: None, needs: Vec::new(), under: None, header: false, vision: false, hides: false, keywords: String::new(), options_about: Vec::new(), unlisted: false, tile: None, segments: None, problem: String::new(), page: 0,
    }
}

pub fn switch(key: &str, label: &str, on: bool) -> Control {
    control(key, label, Kind::Switch, json!(on))
}

pub fn slider(key: &str, label: &str, range: std::ops::RangeInclusive<i64>, default: i64) -> Control {
    control(key, label, Kind::Slider { lo: *range.start(), hi: *range.end(), scale: 1.0, unit: String::new(), signed: false }, json!(default))
}

/// `options` are (saved value, English text) pairs, the first one the default.
pub fn choice(key: &str, label: &str, options: &[(&str, &str)]) -> Control {
    let options: Vec<(String, String)> = options.iter().map(|(v, t)| (v.to_string(), t.to_string())).collect();
    let first = json!(options[0].0);
    control(key, label, Kind::Choice(options), first)
}

pub fn button(key: &str, label: &str) -> Control {
    control(key, label, Kind::Button, json!(false))
}

impl Control {
    pub fn tip(mut self, tip: &str) -> Control {
        self.tip = tip.into();
        self
    }

    /// What it does, for the tools that list settings (not translated). The label when it isn't given.
    pub fn about(mut self, about: &str) -> Control {
        self.about = about.into();
        self
    }

    /// The same for each option of a choice.
    pub fn options_about(mut self, about: &[&str]) -> Control {
        self.options_about = about.iter().map(|a| a.to_string()).collect();
        self
    }

    /// Left out of the settings that tools outside the window can list and change.
    pub fn unlisted(mut self) -> Control {
        self.unlisted = true;
        self
    }

    /// One of the kit's icons.
    pub fn icon(mut self, icon: &str) -> Control {
        self.icon = icon.into();
        self
    }

    /// Starts a section with this heading.
    pub fn section(mut self, heading: &str) -> Control {
        self.heading = heading.into();
        self
    }

    /// A key can do it: the action's id and what Keyboard shortcuts calls it.
    pub fn shortcut(mut self, id: &str, label: &str) -> Control {
        self.shortcut = Some((id.into(), label.into()));
        self
    }

    /// Greyed out while this switch or fact is off.
    pub fn needs(mut self, key: &str) -> Control {
        self.needs.push(key.into());
        self
    }

    /// Belongs to the slider `key` and only shows while that isn't 0.
    pub fn under(mut self, key: &str) -> Control {
        self.under = Some(key.into());
        self
    }

    /// More words the settings search finds a switch by, marked with `n_ctx("search", ...)`.
    pub fn keywords(mut self, words: &str) -> Control {
        self.keywords = words.into();
        self
    }

    /// A switch as a tile, two to a line, in one row with the tiles next to it. The row has this icon and name.
    pub fn tile(mut self, icon: &str, row: &str) -> Control {
        self.tile = Some((icon.into(), row.into()));
        self
    }

    /// A choice with every option in sight, `width` in Theme.u or 0 for the whole row.
    pub fn segmented(mut self, width: u32) -> Control {
        self.segments = Some(width);
        self
    }

    /// A line that unfolds under it with this text while the plugin gives the fact `problem-<key>` a reason, which is its tooltip.
    pub fn with_problem(mut self, text: &str) -> Control {
        self.problem = text.into();
        self
    }

    /// Where a choice starts, when that isn't its first option.
    pub fn starts_at(mut self, value: &str) -> Control {
        self.default = json!(value);
        self
    }

    /// The switch in the card's header.
    pub fn in_header(mut self) -> Control {
        self.header = true;
        self
    }

    /// Why vision can't work yet goes under it, with the Download button. The plugin says it through the facts vision-text, vision-download and vision-failed.
    pub fn with_vision(mut self) -> Control {
        self.vision = true;
        self
    }

    /// For a switch that hides something: its shortcut turns it on on a dimmed card too, and a held key that is lost leaves it on.
    pub fn hides(mut self) -> Control {
        self.hides = true;
        self
    }

    /// A slider's unit after its number.
    pub fn unit(mut self, text: &str) -> Control {
        if let Kind::Slider { unit, .. } = &mut self.kind {
            *unit = text.into();
        }
        self
    }

    /// A slider whose steps are tenths of what it shows.
    pub fn tenths(mut self) -> Control {
        if let Kind::Slider { scale, .. } = &mut self.kind {
            *scale = 0.1;
        }
        self
    }

    /// A slider that shows a plus above 0.
    pub fn signed(mut self) -> Control {
        if let Kind::Slider { signed, .. } = &mut self.kind {
            *signed = true;
        }
        self
    }

    fn saved(&self) -> bool {
        !matches!(self.kind, Kind::Button)
    }

    /// `value` as this control can hold it, its default when it can't.
    fn fit(&self, value: Option<&Value>) -> Value {
        match (&self.kind, value) {
            (Kind::Switch | Kind::Button, Some(Value::Bool(on))) => json!(on),
            (Kind::Slider { lo, hi, .. }, Some(value)) => json!(clamped_int(value, self.default.as_i64().unwrap_or(*lo), *lo, *hi)),
            (Kind::Choice(options), Some(Value::String(s))) if options.iter().any(|(v, _)| v == s) => json!(s),
            _ => self.default.clone(),
        }
    }

    fn readout(&self, value: &Value) -> String {
        let Kind::Slider { scale, unit, signed, .. } = &self.kind else { return String::new() };
        let value = value.as_f64().unwrap_or(0.0);
        actions::shown(value * scale, usize::from(*scale < 1.0), unit, *signed && value != 0.0)
    }

    fn spec(&self) -> SettingSpec {
        let about = if self.about.is_empty() { &self.label } else { &self.about };
        match &self.kind {
            Kind::Slider { lo, hi, scale, unit, .. } => {
                let spec = SettingSpec::number(&self.key, about, *lo as f64, *hi as f64, 0, self.default.as_f64().unwrap_or(0.0));
                // The saved number of a slider in tenths isn't in its unit
                if *scale == 1.0 { spec.unit(unit.trim()) } else { spec }
            }
            Kind::Choice(options) => {
                let options: Vec<(&str, &str)> = options.iter().enumerate().map(|(i, (v, t))| (v.as_str(), self.options_about.get(i).unwrap_or(t).as_str())).collect();
                SettingSpec::choice(&self.key, about, &options, self.default.as_str().unwrap_or(""))
            }
            _ => SettingSpec::switch(&self.key, about, self.default == json!(true)),
        }
    }
}

/// A card or a section in Settings.
#[derive(Clone, Debug, Default)]
struct Page {
    /// "card", or the section's id.
    ui: String,
    title: String,
    tip: String,
    icon: String,
    reset_tip: String,
    note: Option<(String, String)>,
    /// A section's tab, place on it, colour and search words.
    settings: Option<(String, i32, String, String)>,
}

/// A plugin's controls with where each one is now.
#[derive(Clone, Debug)]
pub struct Controls {
    plugin: String,
    region: String,
    pages: Vec<Page>,
    controls: Vec<Control>,
    values: Map<String, Value>,
    /// The card's properties that aren't settings, which the plugin keeps up to date with `say`.
    facts: Map<String, Value>,
    held: HashMap<String, Option<bool>>,
    paired: Paired,
    /// What each page was told last. Null: the next hook with a host tells it everything.
    told: Vec<Value>,
}

impl Controls {
    /// The card of `plugin` (its id) with this title, tooltip and icon.
    pub fn new(plugin: &str, title: &str, tip: &str, icon: &str, controls: Vec<Control>) -> Controls {
        Controls { plugin: plugin.into(), region: "right".into(), pages: Vec::new(), controls: Vec::new(), values: Map::new(), facts: Map::new(), held: HashMap::new(), paired: Paired::default(), told: Vec::new() }
            .page("card", title, tip, icon, controls)
    }

    /// One more page, which `resets` and `in_settings` then are about.
    pub fn page(mut self, ui: &str, title: &str, tip: &str, icon: &str, controls: Vec<Control>) -> Controls {
        for mut c in controls {
            if c.vision {
                self.facts.extend([("vision-text".to_string(), json!("")), ("vision-download".to_string(), json!(false)), ("vision-failed".to_string(), json!(false))]);
            }
            if !c.problem.is_empty() {
                self.facts.insert(property("problem", &c.key), json!(""));
            }
            c.page = self.pages.len();
            self.values.insert(c.key.clone(), c.default.clone());
            self.controls.push(c);
        }
        self.pages.push(Page { ui: ui.into(), title: title.into(), tip: tip.into(), icon: icon.into(), ..Default::default() });
        self.told.push(Value::Null);
        self
    }

    fn last(&mut self) -> &mut Page {
        self.pages.last_mut().expect("new makes the first one")
    }

    /// The page is a section on this tab of Settings: its place there, the category whose colour it has and its search words, already translated.
    pub fn in_settings(mut self, tab: &str, order: i32, hue: &str, keywords: String) -> Controls {
        let ui = self.plugin.clone();
        let page = self.last();
        (page.ui, page.settings) = (ui, Some((tab.into(), order, hue.into(), keywords)));
        self
    }

    pub fn region(mut self, region: &str) -> Controls {
        self.region = region.into();
        self
    }

    /// Reset in the page's menu, with what it does. The switch in the header stays where it is.
    pub fn resets(mut self, tip: &str) -> Controls {
        self.last().reset_tip = tip.into();
        self
    }

    /// A quiet line at the top of the page, with a longer sentence as its tooltip.
    pub fn note(mut self, text: &str, detail: &str) -> Controls {
        self.last().note = Some((text.into(), detail.into()));
        self
    }

    /// A property of the card that isn't a setting. Its first value decides its type.
    pub fn fact(mut self, name: &str, value: Value) -> Controls {
        self.facts.insert(name.into(), value);
        self
    }

    fn get(&self, key: &str) -> &Value {
        self.values.get(key).unwrap_or_else(|| panic!("{} has no control called {key}", self.plugin))
    }

    fn of(&self, key: &str) -> Option<&Control> {
        self.controls.iter().find(|c| c.key == key)
    }

    /// Whether a switch or button is on.
    pub fn on(&self, key: &str) -> bool {
        self.get(key).as_bool().unwrap_or_else(|| panic!("{key} of {} isn't a switch", self.plugin))
    }

    /// Where a slider is, in its own steps.
    pub fn number(&self, key: &str) -> i64 {
        self.get(key).as_i64().unwrap_or_else(|| panic!("{key} of {} isn't a slider", self.plugin))
    }

    /// Whether the switch in the card's header is on. None without one.
    pub fn header_switch(&self) -> Option<bool> {
        self.controls.iter().find(|c| c.header && c.page == 0).map(|c| self.on(&c.key))
    }

    /// Flips the header's switch as a click on it would: the control that changed.
    pub fn set_header_switch(&mut self, host: &mut dyn Host, on: bool) -> Option<String> {
        let key = self.controls.iter().find(|c| c.header && c.page == 0)?.key.clone();
        self.moved(host, &key, json!(on))
    }

    /// Whether any of these is on, and what they're all set to: a switch or a button that is lit, a choice that isn't on its first option. For a card
    /// that has several switches and one place in the list of what's on.
    pub fn any_on(&self, keys: &[&str]) -> Switched {
        let on = keys.iter().any(|key| self.values[*key] != self.off(key));
        Switched::from(on).set_to(Value::Object(keys.iter().map(|key| (key.to_string(), self.values[*key].clone())).collect()))
    }

    /// Turns these off together, or puts them back to what `any_on` said they `was`.
    pub fn set_any_on(&mut self, host: &mut dyn Host, keys: &[&str], on: bool, was: &Value) {
        for key in keys {
            if let Some(value) = if on { was.get(key).cloned() } else { Some(self.off(key)) } {
                self.set(key, value);
            }
        }
        self.changed(host, ALL);
    }

    fn off(&self, key: &str) -> Value {
        match self.of(key).map(|c| &c.kind) {
            Some(Kind::Choice(options)) => json!(options[0].0),
            _ => json!(false),
        }
    }

    /// The saved value of what's picked.
    pub fn picked(&self, key: &str) -> &str {
        self.get(key).as_str().unwrap_or_else(|| panic!("{key} of {} isn't a choice", self.plugin))
    }

    /// The place of what's picked among a choice's options.
    pub fn place(&self, key: &str) -> usize {
        match self.of(key).map(|c| &c.kind) {
            Some(Kind::Choice(options)) => options.iter().position(|(v, _)| self.values[key] == *v).unwrap_or(0),
            _ => panic!("{key} of {} isn't a choice", self.plugin),
        }
    }

    /// Whether the card can be used: a phone is paired or another source picked.
    pub fn active(&self) -> bool {
        self.paired.on()
    }

    /// For `Plugin::why_not`: why a dimmed card's shortcuts do nothing.
    pub fn why(&self) -> Option<String> {
        self.paired.why()
    }

    /// Sets a control from code, held to what it can be. The card hears it with the next `show`.
    pub fn set(&mut self, key: &str, value: Value) {
        let fitted = self.of(key).unwrap_or_else(|| panic!("{} has no control called {key}", self.plugin)).fit(Some(&value));
        self.values.insert(key.into(), fitted);
    }

    /// What the card shows besides its settings. Every name has to be one of its facts.
    pub fn say(&mut self, facts: Value) {
        for (name, value) in facts.as_object().into_iter().flatten() {
            match self.facts.get_mut(name) {
                Some(fact) => *fact = value.clone(),
                None => panic!("{} has no fact called {name}", self.plugin),
            }
        }
    }

    pub fn config(&self) -> Value {
        Value::Object(self.controls.iter().filter(|c| c.saved()).map(|c| (c.key.clone(), self.values[&c.key].clone())).collect())
    }

    pub fn set_config(&mut self, cfg: &Value) {
        for c in self.controls.iter().filter(|c| c.saved()) {
            self.values.insert(c.key.clone(), c.fit(cfg.get(&c.key)));
        }
        self.told.fill(Value::Null);
    }

    pub fn settings(&self) -> Vec<SettingSpec> {
        self.controls.iter().filter(|c| c.saved() && !c.unlisted).map(Control::spec).collect()
    }

    fn defaults(&self) -> Value {
        Value::Object(self.controls.iter().filter(|c| c.saved()).map(|c| (c.key.clone(), c.default.clone())).collect())
    }

    /// What a page's Reset leaves alone: its header's switch and the other pages.
    fn kept(&self, page: usize) -> Vec<&str> {
        self.controls.iter().filter(|c| c.header || c.page != page).map(|c| c.key.as_str()).collect()
    }

    /// Every property of a page as it is now.
    fn props(&self, page: usize) -> Value {
        let mut out = if page == 0 { self.facts.clone() } else { Map::new() };
        // A section in Settings works without a phone
        out.insert("active".into(), json!(self.pages[page].settings.is_some() || self.active()));
        for c in self.controls.iter().filter(|c| c.page == page) {
            let value = &self.values[&c.key];
            if let Kind::Slider { .. } = c.kind {
                out.insert(property("text", &c.key), json!(c.readout(value)));
            }
            out.insert(property("value", &c.key), if let Kind::Choice(_) = c.kind { json!(self.place(&c.key)) } else { value.clone() });
        }
        if !self.pages[page].reset_tip.is_empty() {
            out.insert("reset-shown".into(), json!(off_default(&self.config(), &self.defaults(), &self.kept(page))));
        }
        Value::Object(out)
    }

    /// Tells the pages what's different from what they were told last.
    pub fn show(&mut self, host: &mut dyn Host) {
        for page in 0..self.pages.len() {
            let now = self.props(page);
            if self.told[page] != now {
                host.set_ui_props(&self.pages[page].ui, &now);
                self.told[page] = now;
            }
        }
    }

    /// For `Plugin::on_event`: the card dims and lights up with the phones there are.
    pub fn hear(&mut self, host: &mut dyn Host, event: &Event) {
        if self.paired.hear(event).is_some() || self.told.contains(&Value::Null) {
            self.show(host);
        }
    }

    /// For `Plugin::on_ui`: the control the person changed (`ALL` for Reset), which is shown and will be saved.
    pub fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) -> Option<String> {
        let page = self.pages.iter().position(|p| p.ui == event.ui)?;
        let key = match event.callback.as_str() {
            "control" => {
                let key = event.args.first().and_then(Value::as_str)?.to_string();
                let to = event.args.get(1).and_then(Value::as_f64)?;
                let value = match &self.of(&key)?.kind {
                    Kind::Slider { .. } => json!(to.round()),
                    Kind::Choice(options) => json!(options.get(to as usize)?.0),
                    _ => json!(to != 0.0),
                };
                self.set(&key, value);
                key
            }
            "reset-clicked" => {
                let back = reset_config(&self.config(), &self.defaults(), &self.kept(page));
                self.set_config(&back);
                ALL.into()
            }
            "download-clicked" => {
                host.download_vision();
                return None;
            }
            _ => return None,
        };
        self.forget_hold(&key);
        self.changed(host, &key);
        Some(key)
    }

    /// What somebody sets by hand stays when a key held for it comes up.
    fn forget_hold(&mut self, key: &str) {
        if let Some((id, _)) = self.of(key).and_then(|c| c.shortcut.clone()) {
            self.held.remove(&id);
        }
    }

    fn changed(&mut self, host: &mut dyn Host, key: &str) {
        if self.of(key).is_none_or(Control::saved) {
            host.schedule_save();
        }
        self.show(host);
    }

    pub fn actions(&self) -> Vec<ActionSpec> {
        let group = tr(&self.pages[0].title);
        self.controls.iter().filter_map(|c| {
            let (id, label) = c.shortcut.as_ref()?;
            Some(match &c.kind {
                Kind::Switch | Kind::Button => actions::toggle_action(id, &tr(label), &group, "", &[]),
                Kind::Choice(options) => {
                    // Saved by their English text, so a binding made in one language works in another
                    let options: Vec<(&str, String)> = options.iter().map(|(_, t)| (t.as_str(), tr(t))).collect();
                    actions::choice_action(id, &tr(label), &group, "", &options)
                }
                Kind::Slider { lo, hi, scale, unit, .. } => {
                    let (label, decimals) = (tr(label), usize::from(*scale < 1.0));
                    let spec = SliderSpec { id, label: &label, group: &group, keywords: "", minimum: *lo as f64 * scale, maximum: *hi as f64 * scale, step: 5.0 * scale, decimals, suffix: unit, has_default: true };
                    actions::slider_action(&spec, self.number(&c.key) as f64 * scale)
                }
            })
        }).collect()
    }

    /// For `Plugin::run_action`: what to say and the control that changed, if one did. A dimmed card's shortcuts do nothing.
    pub fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<(String, Option<String>)> {
        let c = self.controls.iter().find(|c| c.shortcut.as_ref().is_some_and(|(i, _)| i == id))?.clone();
        // "on" and a switch that is off now end up on
        let turns_on = params["mode"] == "on" || (params["mode"] != "off" && c.default.is_boolean() && !self.on(&c.key));
        if !self.active() && !(c.hides && turns_on) {
            return None;
        }
        if params["mode"] != "hold" {
            self.held.remove(id);
        }
        let label = tr(&c.shortcut.as_ref()?.1);
        let (said, value) = match &c.kind {
            Kind::Switch | Kind::Button => {
                let want = actions::toggle_wanted(params, self.on(&c.key), self.held.entry(id.into()).or_default());
                (actions::toggle_text(&label, want), json!(want))
            }
            Kind::Choice(options) => {
                let shown: Vec<String> = options.iter().map(|(_, t)| tr(t)).collect();
                let choices: Vec<Choice> = options.iter().zip(&shown).map(|((_, t), shown)| Choice { value: t, shown, enabled: true }).collect();
                let (at, _) = actions::choice_target(params, &choices, Some(self.place(&c.key)), true)?;
                (actions::slider_text(&label, &shown[at]), json!(options[at].0))
            }
            Kind::Slider { lo, hi, scale, .. } => {
                let to = json!(actions::slider_target(params, self.number(&c.key), *scale, *lo, *hi, c.default.as_i64())?);
                (actions::slider_text(&label, &c.readout(&to)), to)
            }
        };
        Some((said, self.moved(host, &c.key, value)))
    }

    /// For `Plugin::release_action`: the switch that went back when its held key came up.
    pub fn release_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        let c = self.controls.iter().find(|c| c.shortcut.as_ref().is_some_and(|(i, _)| i == id))?;
        let (key, hides) = (c.key.clone(), c.hides);
        let before = actions::hold_released(params, self.held.get_mut(id)?)?;
        let allowed = if hides { before || (self.active() && params["lost"] != true) } else { self.active() };
        if allowed { self.moved(host, &key, json!(before)) } else { None }
    }

    fn moved(&mut self, host: &mut dyn Host, key: &str, value: Value) -> Option<String> {
        if self.values[key] == value {
            return None;
        }
        self.set(key, value);
        self.changed(host, key);
        Some(key.into())
    }

    fn ui(&self, page: usize) -> UiSpec {
        UiSpec { source: SlintSource::Text(self.markup(page)), component: "ControlsCard".into(), props: self.props(page) }
    }

    pub fn card(&self) -> Option<CardSpec> {
        self.pages[0].settings.is_none().then(|| CardSpec { ui: self.ui(0), region: self.region.clone() })
    }

    pub fn settings_sections(&self) -> Vec<SettingsSection> {
        self.pages.iter().enumerate().filter_map(|(i, page)| {
            let (tab, order, _, keywords) = page.settings.clone()?;
            Some(SettingsSection { id: page.ui.clone(), tab, ui: self.ui(i), order, tab_title: String::new(), keywords, footer: None })
        }).collect()
    }

    /// What enables a control: a phone, and everything it needs.
    fn enabled(&self, c: &Control) -> String {
        c.needs.iter().fold("active".into(), |all, key| if self.of(key).is_some() { format!("{all} && {}", property("value", key)) } else { format!("{all} && {key}") })
    }

    /// A page's .slint text.
    pub fn markup(&self, page: usize) -> String {
        let Page { title, tip, icon, reset_tip, note, settings, .. } = &self.pages[page];
        let mut out = String::from("import { Theme, Icons, Card, SectionHeading, UnfoldGroup, Unfolding, RailRow, RailSlider, SwitchRow, ToggleTile, ChoiceField, Segmented, Button, Status, StatusUnfold, VisionStatus } from \"@ui-kit/ui-kit.slint\";\n\n");
        out += "export component ControlsCard inherits Card {\n    callback control(string, float);\n    callback reset-clicked;\n    callback download-clicked;\n";
        for (name, value) in self.props(page).as_object().into_iter().flatten() {
            let ty = match value {
                Value::Bool(_) => "bool",
                Value::String(_) => "string",
                _ => "float",
            };
            out += &format!("    in property <{ty}> {name}{};\n", if name == "active" { ": true" } else { "" });
        }
        out += &format!("    title: {}; tip: {}; icon: Icons.{icon};\n    idle: !active; enabled: active; blocked: !active;\n", text(title), text(tip));
        if let Some((_, _, hue, _)) = settings {
            out += &format!("    hue: Theme.plugin-hue({});\n", quote(hue));
        }
        if !reset_tip.is_empty() {
            out += &format!("    has-reset: true; reset-lit: reset-shown; reset-label: @tr(\"Reset\"); reset-detail: {}; reset => {{ root.reset-clicked(); }}\n", text(reset_tip));
        }
        if let Some((note, detail)) = note {
            out += &format!("    Status {{ text: {}; detail: {}; }}\n", text(note), text(detail));
        }
        let mine: Vec<&Control> = self.controls.iter().filter(|c| c.page == page).collect();
        for tiles in mine.iter().filter(|c| c.under.is_none()).copied().collect::<Vec<_>>().chunk_by(|a, b| a.tile.is_some() && a.tile == b.tile) {
            let c = tiles[0];
            let mut row = if c.tile.is_some() { self.tiles(tiles) } else { self.row(c) };
            let mut hangs = String::new();
            for c in tiles {
                if c.vision {
                    hangs += "VisionStatus { text: vision-text; download: vision-download; failed: vision-failed; download-clicked => { root.download-clicked(); } }\n";
                }
                if !c.problem.is_empty() {
                    let why = property("problem", &c.key);
                    hangs += &format!("StatusUnfold {{ text: {why} != \"\" ? {} : \"\"; kind: \"status_warn\"; detail: {why}; }}\n", text(&c.problem));
                }
                for child in mine.iter().filter(|o| o.under.as_ref() == Some(&c.key)) {
                    hangs += &format!("Unfolding {{ open: {} != 0; {} }}\n", property("value", &c.key), self.row(child));
                }
            }
            if !hangs.is_empty() {
                row = format!("UnfoldGroup {{ {row}{hangs} }}\n");
            }
            if !c.heading.is_empty() {
                row = format!("VerticalLayout {{ SectionHeading {{ text: {}; }} {row} }}\n", text(&c.heading));
            }
            out += &row;
        }
        out + "}\n"
    }

    /// Switches as tiles in one row, two to a line.
    fn tiles(&self, tiles: &[&Control]) -> String {
        let (icon, label) = tiles[0].tile.as_ref().expect("a tile");
        let on: Vec<String> = tiles.iter().map(|c| property("value", &c.key)).collect();
        let lines: String = tiles.chunks(2).map(|line| {
            let line: String = line.iter().map(|c| {
                let (name, label, shortcut) = (property("value", &c.key), text(&c.label), c.shortcut.as_ref().map_or("", |(id, _)| id));
                format!("ToggleTile {{ icon: Icons.{}; text: {label}; tip: {label}; tip-detail: {}; shortcut: \"{shortcut}\"; setting: \"{}.{}\"; hue: root.hue; enabled: {}; checked: {name}; toggled(v) => {{ root.control(\"{}\", v ? 1 : 0); }} }}\n",
                    c.icon, text(&c.tip), self.plugin, c.key, self.enabled(c), c.key)
            }).collect();
            format!("HorizontalLayout {{ spacing: Theme.gap; {line} }}\n")
        }).collect();
        format!("RailRow {{ icon: Icons.{icon}; label: {}; hue: root.hue; enabled: active; changed: {}; VerticalLayout {{ spacing: Theme.gap; {lines} }} }}\n", text(label), on.join(" || "))
    }

    fn row(&self, c: &Control) -> String {
        let (name, label, tip, enabled) = (property("value", &c.key), text(&c.label), text(&c.tip), self.enabled(c));
        let shortcut = c.shortcut.as_ref().map_or("", |(id, _)| id);
        let setting = if c.saved() { format!("{}.{}", self.plugin, c.key) } else { String::new() };
        let heard = |value: &str| format!("root.control(\"{}\", {value});", c.key);
        if c.header {
            return format!("has-switch: true; switch-shortcut: \"{shortcut}\"; switch-setting: \"{setting}\"; switch-enabled: active; switch-checked: {name}; switch-label: {label}; switch-tip: {label}; switch-tip-detail: {tip}; switch-toggled(v) => {{ {} }}\n", heard("v ? 1 : 0"));
        }
        let rail = format!("icon: Icons.{}; label: {label}; hue: root.hue; enabled: {enabled};", c.icon);
        let keywords = if c.keywords.is_empty() { String::new() } else { format!("keywords: @tr(\"search\" => {});", quote(&c.keywords)) };
        match &c.kind {
            Kind::Slider { lo, hi, .. } => format!(
                "RailSlider {{ {rail} tip: {label}; tip-detail: {tip}; shortcut: \"{shortcut}\"; setting: \"{setting}\"; minimum: {lo}; maximum: {hi}; value: {name}; readout: {}; has-default: true; default-value: {}; moved(v) => {{ {} }} }}\n",
                property("text", &c.key), c.default, heard("v")),
            Kind::Switch => format!("SwitchRow {{ {rail} {keywords} tip: {}; tip-detail: {}; shortcut: \"{shortcut}\"; setting: \"{setting}\"; checked: {name}; toggled(v) => {{ {} }} }}\n",
                // In Settings the tooltip starts with the name, on a card it's the sentence alone
                if self.pages[c.page].settings.is_some() { &label } else { &tip }, if self.pages[c.page].settings.is_some() { &tip } else { "\"\"" }, heard("v ? 1 : 0")),
            Kind::Choice(options) => {
                let caption = c.shortcut.as_ref().map_or(label.clone(), |(_, l)| text(l));
                let items = options.iter().map(|(_, t)| text(t)).collect::<Vec<_>>().join(", ");
                if let Some(width) = c.segments {
                    let room = if width == 0 { "preferred-width: self.room; min-width: Theme.control-min; max-width: self.room;".into() } else { format!("width: Theme.u({width});") };
                    let each = |what: &str| vec![what; options.len()].join(", ");
                    return format!("RailRow {{ {rail} tip: {tip}; named: true; Segmented {{ {room} hue: root.hue; label: {label}; items: [{items}]; tips: [{items}]; disabled: [{}]; has-icons: [{0}]; icons: [{}]; current: {name}; picked(i) => {{ {} }} }} }}\n",
                        each("false"), each("Icons.eyedropper"), heard("i"));
                }
                format!("RailRow {{ {rail} ChoiceField {{ enabled: {enabled}; compact: true; caption: {caption}; items: [{items}]; current: {name}; shortcut: \"{shortcut}\"; tip: {caption}; tip-detail: {tip}; picked(i) => {{ {} }} }} }}\n",
                    heard("i"))
            }
            Kind::Button => format!(
                "RailRow {{ {rail} Button {{ horizontal-stretch: 1; enabled: {enabled}; text: {label}; tip: {label}; tip-detail: {tip}; role: {name} ? \"primary\" : \"\"; hue: root.hue; shortcut: \"{shortcut}\"; clicked => {{ {} }} }} }}\n",
                heard(&format!("{name} ? 0 : 1"))),
        }
    }
}

/// dim_until_paired: a card is out of use until a phone is paired (or a source that isn't a phone picked).
#[derive(Clone, Debug, Default)]
pub struct Paired {
    phones: u32,
    source: String,
}

impl Paired {
    /// The new state when this event changes it.
    pub fn hear(&mut self, event: &Event) -> Option<bool> {
        match event {
            Event::PhonesChanged { count } => self.phones = *count,
            Event::SourceSelected { source_id } => self.source = source_id.clone(),
            _ => return None,
        }
        Some(self.on())
    }

    pub fn on(&self) -> bool {
        self.phones > 0 || !self.source.is_empty()
    }

    /// Why a card that needs a camera is dimmed, in Connection's words for it. None when it isn't.
    pub fn why(&self) -> Option<String> {
        (!self.on()).then(|| tr("Add a phone to stream from."))
    }

    /// A source that isn't a phone is picked (a card for phones only goes away then).
    pub fn source(&self) -> bool {
        !self.source.is_empty()
    }
}

/// A control's property on the card: its `value`, its `text` (a slider's readout) or its `problem`. The prefix keeps a key like width or title apart from what Card has.
fn property(what: &str, key: &str) -> String {
    format!("{what}-{}", key.replace('_', "-"))
}

/// Text as a .slint string. A brace stays as it is: only one after a backslash starts an expression, and every backslash is escaped.
pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out += "\\\"",
            '\\' => out += "\\\\",
            '\n' => out += "\\n",
            c => out.push(c),
        }
    }
    out + "\""
}

/// English text as a translated .slint string. @tr has a meaning of its own for braces, so a text with one is shown as it is.
pub fn text(english: &str) -> String {
    if english.is_empty() || english.contains(['{', '}']) { quote(english) } else { format!("@tr({})", quote(english)) }
}

/// What a script plugin may call a control or an icon: these go into the card's text as they are.
fn plain_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Control {
    fn from_written(plugin: &str, w: Written) -> Result<Control, String> {
        let key = &w.key;
        if !plain_name(key) || !plain_name(&w.icon.replace('-', "_")) {
            return Err(format!("{key:?} with the icon {:?}: both have to be small letters, digits and _", w.icon));
        }
        let mut c = match (&w.switch, &w.slider, &w.choice, &w.button) {
            (Some(label), None, None, None) => switch(key, label, w.default == json!(true)),
            (None, Some(label), None, None) if w.min < w.max => slider(key, label, w.min as i64..=w.max as i64, w.min as i64).unit(&w.unit),
            (None, None, Some(label), None) if !w.options.is_empty() => choice(key, label, &w.options.iter().map(|(v, t)| (v.as_str(), t.as_str())).collect::<Vec<_>>()),
            (None, None, None, Some(label)) => button(key, label),
            _ => return Err(format!("{key} has to be one of switch, slider (min under max), choice (with options) or button")),
        };
        c.default = c.fit(Some(&w.default).filter(|d| !d.is_null()));
        c.shortcut = w.shortcut.map(|label| (format!("{plugin}.{key}"), label));
        (c.tip, c.icon, c.heading, c.header, c.under) = (w.tip, w.icon, w.section, w.header, w.under);
        c.needs.extend(w.needs);
        Ok(c)
    }
}

/// A control as a script plugin writes it: `{ key = "strength", slider = tr("Strength"), default = 100 }`.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Written {
    key: String,
    switch: Option<String>,
    slider: Option<String>,
    choice: Option<String>,
    button: Option<String>,
    default: Value,
    min: f64,
    max: f64,
    unit: String,
    options: Vec<(String, String)>,
    tip: String,
    icon: String,
    section: String,
    shortcut: Option<String>,
    needs: Option<String>,
    under: Option<String>,
    header: bool,
}

impl Default for Written {
    fn default() -> Written {
        Written { key: String::new(), switch: None, slider: None, choice: None, button: None, default: Value::Null, min: 0.0, max: 100.0, unit: String::new(), options: Vec::new(),
            tip: String::new(), icon: "sliders".into(), section: String::new(), shortcut: None, needs: None, under: None, header: false }
    }
}

impl Controls {
    /// The card of a script plugin: `{ title, tip, icon, region, reset, controls = { ... } }`, its texts already translated. `has_icon` says which icons the kit has.
    pub fn from_json(plugin: &str, v: &Value, has_icon: impl Fn(&str) -> bool) -> Result<Controls, String> {
        let word = |name: &str| v.get(name).and_then(Value::as_str).unwrap_or("");
        let list = v.get("controls").and_then(Value::as_array).filter(|l| !l.is_empty() && l.len() <= 64).ok_or("controls has to be a list of up to 64")?;
        let mut controls: Vec<Control> = Vec::new();
        for item in list {
            let c = Control::from_written(plugin, Written::deserialize(item).map_err(|e| e.to_string())?)?;
            if controls.iter().any(|o| o.key == c.key) {
                return Err(format!("two controls are called {}", c.key));
            }
            if !has_icon(&c.icon) {
                return Err(format!("{}: there's no icon called {:?}", c.key, c.icon));
            }
            controls.push(c);
        }
        for c in &controls {
            let slider = |key: &String| controls.iter().any(|o| o.key == *key && o.under.is_none() && matches!(o.kind, Kind::Slider { .. }));
            if let Some(key) = c.needs.iter().find(|key| !controls.iter().any(|o| o.key == **key && matches!(o.kind, Kind::Switch | Kind::Button))) {
                return Err(format!("{} needs {key}, which isn't one of the switches", c.key));
            }
            if c.under.as_ref().is_some_and(|key| !slider(key)) {
                return Err(format!("{} is under something that isn't one of the sliders", c.key));
            }
        }
        let icon = if word("icon").is_empty() { "sliders" } else { word("icon") };
        if !plain_name(&icon.replace('-', "_")) || !has_icon(icon) {
            return Err(format!("there's no icon called {icon:?}"));
        }
        let region = if word("region").is_empty() { "right" } else { word("region") };
        Ok(Controls::new(plugin, word("title"), word("tip"), icon, controls).region(region).resets(word("reset")))
    }

    /// Every saved setting and button by its key, for a script.
    pub fn values(&self) -> Value {
        Value::Object(self.values.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHost;

    fn table() -> Controls {
        Controls::new("probe", "Probe", "", "blur", vec![
            switch("on", "Probe", false).in_header().shortcut("probe.on", "Probe"),
            slider("soft_edge", "Soft \"edge\"", -10..=30, 5).tenths().unit(" px").signed().shortcut("probe.edge", "Edge"),
            slider("width", "Width", 0..=9, 2).under("soft_edge"),
            choice("mode", "Mode", &[("a", "First"), ("b", "Second")]).shortcut("probe.mode", "Mode"),
            button("now", "Now {1}"),
        ]).resets("Back").fact("busy", json!(false))
    }

    fn press(c: &mut Controls, host: &mut FakeHost, key: &str, value: f64) -> Option<String> {
        c.on_ui(host, &UiEvent { ui: "card".into(), callback: "control".into(), args: vec![json!(key), json!(value)] })
    }

    #[test]
    fn a_control_is_shown_saved_and_put_back_by_reset() {
        let (mut c, mut host) = (table(), FakeHost::new());
        assert_eq!(c.config(), json!({"on": false, "soft_edge": 5, "width": 2, "mode": "a"}), "a button isn't a setting");
        assert_eq!(press(&mut c, &mut host, "soft_edge", 99.0).as_deref(), Some("soft_edge"));
        press(&mut c, &mut host, "mode", 1.0);
        press(&mut c, &mut host, "on", 1.0);
        assert!(host.calls.iter().any(|call| call == "schedule_save"));
        let props = c.props(0);
        assert_eq!((&props["value-soft-edge"], &props["text-soft-edge"], &props["value-mode"], &props["reset-shown"]), (&json!(30), &json!("+3.0 px"), &json!(1), &json!(true)));
        c.on_ui(&mut host, &UiEvent { ui: "card".into(), callback: "reset-clicked".into(), args: vec![] });
        assert_eq!(c.config(), json!({"on": true, "soft_edge": 5, "width": 2, "mode": "a"}), "the header's switch stays");
        for (key, value) in [("mode", 7.0), ("gone", 1.0)] {
            assert_eq!(press(&mut c, &mut host, key, value), None, "{key}");
        }
    }

    #[test]
    fn the_card_is_only_told_what_it_does_not_know() {
        let (mut c, mut host) = (table(), FakeHost::new());
        c.show(&mut host);
        c.show(&mut host);
        assert_eq!(host.calls.len(), 1);
        c.set_config(&json!({"mode": "b", "width": "7", "soft_edge": null}));
        assert_eq!((c.picked("mode"), c.number("width"), c.number("soft_edge")), ("b", 7, 5));
        c.hear(&mut host, &Event::StreamStopped);
        assert_eq!(host.calls.len(), 2, "loaded settings reach the card with the next event");
    }

    #[test]
    fn shortcuts_work_once_there_is_a_phone() {
        let (mut c, mut host) = (table(), FakeHost::new());
        assert_eq!(c.actions().iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["probe.on", "probe.edge", "probe.mode"]);
        assert!(c.run_action(&mut host, "probe.on", &json!({})).is_none());
        c.hear(&mut host, &Event::PhonesChanged { count: 1 });
        assert_eq!(c.run_action(&mut host, "probe.on", &json!({"mode": "hold"})), Some(("Probe: on".into(), Some("on".into()))));
        assert_eq!(c.release_action(&mut host, "probe.on", &json!({"mode": "hold"})).as_deref(), Some("on"));
        assert!(!c.on("on"));
        assert_eq!(c.run_action(&mut host, "probe.edge", &json!({"op": "set", "value": 1.2})), Some(("Edge: +1.2 px".into(), Some("soft_edge".into()))));
        assert_eq!(c.run_action(&mut host, "probe.mode", &json!({"op": "next"})), Some(("Mode: Second".into(), Some("mode".into()))));
        assert_eq!(c.run_action(&mut host, "probe.mode", &json!({"op": "set", "option": "Second"})), Some(("Mode: Second".into(), None)));
    }

    #[test]
    #[should_panic(expected = "probe has no control called of")]
    fn a_misspelt_key_is_never_quiet() {
        table().on("of");
    }

    #[test]
    fn texts_cant_put_code_in_the_card() {
        let c = Controls::from_json("probe", &json!({"title": "a\"; x: 1", "controls": [{"key": "on", "switch": "b \\{root.x}"}]}), |_| true).unwrap();
        let card = c.markup(0);
        assert!(card.contains(r#"("a\"; x: 1");"#), "{card}");
        assert!(card.contains(r#"label: "b \\{root.x}";"#), "{card}");
        for bad in [json!({"key": "On", "switch": "x"}), json!({"key": "a; b", "switch": "x"}), json!({"key": "on", "switch": "x", "icon": "a; b"}), json!({"key": "on"}),
                    json!({"key": "on", "switch": "x", "tipp": "y"}), json!({"key": "on", "switch": "x", "needs": "off"}), json!({"key": "n", "slider": "x", "min": 4, "max": 4})] {
            assert!(Controls::from_json("probe", &json!({"controls": [bad]}), |_| true).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_icon_the_kit_does_not_have_is_named() {
        let of = |v: Value| Controls::from_json("probe", &v, |icon| icon == "blur").map(|_| ()).unwrap_err();
        assert_eq!(of(json!({"icon": "blur", "controls": [{"key": "on", "switch": "x", "icon": "blurr"}]})), "on: there's no icon called \"blurr\"");
        assert_eq!(of(json!({"icon": "fog", "controls": [{"key": "on", "switch": "x", "icon": "blur"}]})), "there's no icon called \"fog\"");
    }

    #[test]
    fn tools_outside_the_window_get_a_settings_unit_and_what_its_options_do() {
        let c = Controls::new("probe", "Probe", "", "blur", vec![
            switch("on", "Probe", false).unlisted(), slider("size", "Size", 0..=9, 2).unit(" %"), slider("edge", "Edge", 0..=9, 2).tenths().unit(" px"),
            choice("mode", "Mode", &[("a", "First"), ("b", "Second")]).options_about(&["The first one"]),
        ]);
        let mode = SettingSpec::choice("mode", "Mode", &[("a", "The first one"), ("b", "Second")], "a");
        assert_eq!(c.settings(), [SettingSpec::number("size", "Size", 0.0, 9.0, 0, 2.0).unit("%"), SettingSpec::number("edge", "Edge", 0.0, 9.0, 0, 2.0), mode]);
    }

    #[test]
    fn a_card_wakes_for_a_phone_or_another_source() {
        let mut p = Paired::default();
        assert!(!p.on());
        assert_eq!(p.hear(&Event::PhonesChanged { count: 1 }), Some(true));
        assert_eq!(p.hear(&Event::PhonesChanged { count: 0 }), Some(false));
        assert_eq!(p.hear(&Event::SourceSelected { source_id: "browser".into() }), Some(true));
        assert_eq!(p.hear(&Event::StreamStopped), None);
    }
}
