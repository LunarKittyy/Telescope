//! A card written as a table of its controls. The table makes the card's .slint text and does its saving, presets, Reset, shortcuts and dimming through the defaults in `Plugin`.

use crate::actions::{self, Choice, SliderSpec};
use crate::config::clamped_int;
use crate::event::Event;
use crate::host::Host;
use crate::i18n::tr;
use crate::settings::{off_default, reset_config, SettingSpec};
use crate::ui::{ActionSpec, CardSpec, SlintSource, UiEvent, UiSpec};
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
}

fn control(key: &str, label: &str, kind: Kind, default: Value) -> Control {
    Control {
        key: key.into(), label: label.into(), kind, default, tip: String::new(), about: String::new(), icon: String::new(), heading: String::new(),
        shortcut: None, needs: Vec::new(), under: None, header: false, vision: false,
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

    /// The switch in the card's header.
    pub fn in_header(mut self) -> Control {
        self.header = true;
        self
    }

    /// Why vision can't work yet goes under it, with the Download button. The plugin says it through the facts vision-text and vision-download.
    pub fn with_vision(mut self) -> Control {
        self.vision = true;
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
            Kind::Slider { lo, hi, .. } => SettingSpec::number(&self.key, about, *lo as f64, *hi as f64, 0, self.default.as_f64().unwrap_or(0.0)),
            Kind::Choice(options) => {
                let options: Vec<(&str, &str)> = options.iter().map(|(v, t)| (v.as_str(), t.as_str())).collect();
                SettingSpec::choice(&self.key, about, &options, self.default.as_str().unwrap_or(""))
            }
            _ => SettingSpec::switch(&self.key, about, self.default == json!(true)),
        }
    }
}

/// A card's controls with where each one is now.
#[derive(Clone, Debug)]
pub struct Controls {
    plugin: String,
    title: String,
    tip: String,
    icon: String,
    region: String,
    reset_tip: String,
    note: Option<(String, String)>,
    controls: Vec<Control>,
    values: Map<String, Value>,
    /// Properties that aren't settings, which the plugin keeps up to date with `say`.
    facts: Map<String, Value>,
    held: HashMap<String, Option<bool>>,
    paired: Paired,
    /// What the card was told last. None: the next hook with a host tells it everything.
    told: Option<Value>,
}

impl Controls {
    /// The card of `plugin` (its id) with this title, tooltip and icon.
    pub fn new(plugin: &str, title: &str, tip: &str, icon: &str, controls: Vec<Control>) -> Controls {
        let values = controls.iter().map(|c| (c.key.clone(), c.default.clone())).collect();
        let mut facts = Map::new();
        if controls.iter().any(|c| c.vision) {
            facts.extend([("vision-text".to_string(), json!("")), ("vision-download".to_string(), json!(false))]);
        }
        Controls {
            plugin: plugin.into(), title: title.into(), tip: tip.into(), icon: icon.into(), region: "right".into(), reset_tip: String::new(), note: None,
            controls, values, facts, held: HashMap::new(), paired: Paired::default(), told: None,
        }
    }

    pub fn region(mut self, region: &str) -> Controls {
        self.region = region.into();
        self
    }

    /// Reset in the card's menu, with what it does. The switch in the header stays where it is.
    pub fn resets(mut self, tip: &str) -> Controls {
        self.reset_tip = tip.into();
        self
    }

    /// A quiet line at the top of the card, with a longer sentence as its tooltip.
    pub fn note(mut self, text: &str, detail: &str) -> Controls {
        self.note = Some((text.into(), detail.into()));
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

    /// The saved value of what's picked.
    pub fn picked(&self, key: &str) -> &str {
        self.get(key).as_str().unwrap_or_else(|| panic!("{key} of {} isn't a choice", self.plugin))
    }

    /// Whether the card can be used: a phone is paired or another source picked.
    pub fn active(&self) -> bool {
        self.paired.on()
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
        self.told = None;
    }

    pub fn settings(&self) -> Vec<SettingSpec> {
        self.controls.iter().filter(|c| c.saved()).map(Control::spec).collect()
    }

    fn defaults(&self) -> Value {
        Value::Object(self.controls.iter().filter(|c| c.saved()).map(|c| (c.key.clone(), c.default.clone())).collect())
    }

    /// The header's switch isn't part of Reset.
    fn kept(&self) -> Vec<&str> {
        self.controls.iter().filter(|c| c.header).map(|c| c.key.as_str()).collect()
    }

    /// Every property of the card as it is now.
    pub fn props(&self) -> Value {
        let mut out = Map::new();
        out.insert("active".into(), json!(self.active()));
        for c in &self.controls {
            let value = &self.values[&c.key];
            let name = slint_name(&c.key);
            match &c.kind {
                Kind::Choice(options) => out.insert(name, json!(options.iter().position(|(v, _)| value == v))),
                Kind::Slider { .. } => {
                    out.insert(format!("{name}-text"), json!(c.readout(value)));
                    out.insert(name, value.clone())
                }
                _ => out.insert(name, value.clone()),
            };
        }
        if !self.reset_tip.is_empty() {
            out.insert("reset-shown".into(), json!(off_default(&self.config(), &self.defaults(), &self.kept())));
        }
        out.extend(self.facts.clone());
        Value::Object(out)
    }

    /// Tells the card what's different from what it was told last.
    pub fn show(&mut self, host: &mut dyn Host) {
        let now = self.props();
        if self.told.as_ref() != Some(&now) {
            host.set_ui_props("card", &now);
            self.told = Some(now);
        }
    }

    /// For `Plugin::on_event`: the card dims and lights up with the phones there are.
    pub fn hear(&mut self, host: &mut dyn Host, event: &Event) {
        if self.paired.hear(event).is_some() || self.told.is_none() {
            self.show(host);
        }
    }

    /// For `Plugin::on_ui`: the control the person changed (`ALL` for Reset), which is shown and will be saved.
    pub fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) -> Option<String> {
        if event.ui != "card" {
            return None;
        }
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
                let back = reset_config(&self.config(), &self.defaults(), &self.kept());
                self.set_config(&back);
                ALL.into()
            }
            "download-clicked" => {
                host.download_vision();
                return None;
            }
            _ => return None,
        };
        self.changed(host, &key);
        Some(key)
    }

    fn changed(&mut self, host: &mut dyn Host, key: &str) {
        if self.of(key).is_none_or(Control::saved) {
            host.schedule_save();
        }
        self.show(host);
    }

    pub fn actions(&self) -> Vec<ActionSpec> {
        let group = tr(&self.title);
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
        let c = self.controls.iter().find(|c| c.shortcut.as_ref().is_some_and(|(i, _)| i == id)).filter(|_| self.active())?.clone();
        let label = tr(&c.shortcut.as_ref()?.1);
        let (said, value) = match &c.kind {
            Kind::Switch | Kind::Button => {
                let want = actions::toggle_wanted(params, self.on(&c.key), self.held.entry(id.into()).or_default());
                (actions::toggle_text(&label, want), json!(want))
            }
            Kind::Choice(options) => {
                let shown: Vec<String> = options.iter().map(|(_, t)| tr(t)).collect();
                let choices: Vec<Choice> = options.iter().zip(&shown).map(|((_, t), shown)| Choice { value: t, shown, enabled: true }).collect();
                let now = options.iter().position(|(v, _)| v == self.picked(&c.key));
                let (at, _) = actions::choice_target(params, &choices, now, true)?;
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
        let key = self.controls.iter().find(|c| c.shortcut.as_ref().is_some_and(|(i, _)| i == id))?.key.clone();
        let before = actions::hold_released(params, self.held.get_mut(id)?)?;
        if self.active() { self.moved(host, &key, json!(before)) } else { None }
    }

    fn moved(&mut self, host: &mut dyn Host, key: &str, value: Value) -> Option<String> {
        if self.values[key] == value {
            return None;
        }
        self.set(key, value);
        self.changed(host, key);
        Some(key.into())
    }

    pub fn card(&self) -> CardSpec {
        let ui = UiSpec { source: SlintSource::Text(self.markup()), component: "ControlsCard".into(), props: self.props() };
        CardSpec { ui, region: self.region.clone() }
    }

    /// What enables a control: a phone, and everything it needs.
    fn enabled(&self, c: &Control) -> String {
        c.needs.iter().fold("active".into(), |all, key| format!("{all} && {}", slint_name(key)))
    }

    /// The card's .slint text.
    pub fn markup(&self) -> String {
        let mut out = String::from("import { Icons, Card, SectionHeading, UnfoldGroup, Unfolding, RailRow, RailSlider, SwitchRow, ChoiceField, Button, Status, VisionStatus } from \"@ui-kit/ui-kit.slint\";\n\n");
        out += "export component ControlsCard inherits Card {\n    in property <bool> active: true;\n    callback control(string, float);\n    callback reset-clicked;\n    callback download-clicked;\n";
        for (name, value) in self.props().as_object().into_iter().flatten().filter(|(name, _)| *name != "active") {
            let ty = match value {
                Value::Bool(_) => "bool",
                Value::String(_) => "string",
                _ => "float",
            };
            out += &format!("    in property <{ty}> {name};\n");
        }
        out += &format!("    title: {};\n    tip: {};\n    icon: Icons.{};\n", text(&self.title), text(&self.tip), self.icon);
        out += "    idle: !active;\n    enabled: active;\n    blocked: !active;\n";
        if !self.reset_tip.is_empty() {
            out += &format!("    has-reset: true;\n    reset-lit: reset-shown;\n    reset-label: @tr(\"Reset\");\n    reset-detail: {};\n    reset => {{ root.reset-clicked(); }}\n", text(&self.reset_tip));
        }
        if let Some((note, detail)) = &self.note {
            out += &format!("    Status {{ text: {}; detail: {}; }}\n", text(note), text(detail));
        }
        for c in self.controls.iter().filter(|c| c.under.is_none()) {
            let children: Vec<&Control> = self.controls.iter().filter(|o| o.under.as_ref() == Some(&c.key)).collect();
            let mut row = self.row(c);
            if c.vision || !children.is_empty() {
                if c.vision {
                    row += "VisionStatus { text: vision-text; download: vision-download; download-clicked => { root.download-clicked(); } }\n";
                }
                for child in children {
                    row += &format!("Unfolding {{ open: {} != 0; {} }}\n", slint_name(&c.key), self.row(child));
                }
                row = format!("UnfoldGroup {{ {row} }}\n");
            }
            if !c.heading.is_empty() {
                row = format!("VerticalLayout {{ SectionHeading {{ text: {}; }} {row} }}\n", text(&c.heading));
            }
            out += &row;
        }
        out + "}\n"
    }

    fn row(&self, c: &Control) -> String {
        let (name, label, tip, enabled) = (slint_name(&c.key), text(&c.label), text(&c.tip), self.enabled(c));
        let shortcut = c.shortcut.as_ref().map_or("", |(id, _)| id);
        let setting = if c.saved() { format!("{}.{}", self.plugin, c.key) } else { String::new() };
        let heard = |value: &str| format!("root.control(\"{}\", {value});", c.key);
        if c.header {
            return format!("has-switch: true; switch-shortcut: \"{shortcut}\"; switch-setting: \"{setting}\"; switch-enabled: active; switch-checked: {name}; switch-label: {label}; switch-tip: {label}; switch-tip-detail: {tip}; switch-toggled(v) => {{ {} }}\n", heard("v ? 1 : 0"));
        }
        let rail = format!("icon: Icons.{}; label: {label}; hue: root.hue; enabled: {enabled};", c.icon);
        match &c.kind {
            Kind::Slider { lo, hi, .. } => format!(
                "RailSlider {{ {rail} tip: {label}; tip-detail: {tip}; shortcut: \"{shortcut}\"; setting: \"{setting}\"; minimum: {lo}; maximum: {hi}; value: {name}; readout: {name}-text; has-default: true; default-value: {}; moved(v) => {{ {} }} }}\n",
                c.default, heard("v")),
            Kind::Switch => format!("SwitchRow {{ {rail} tip: {tip}; shortcut: \"{shortcut}\"; setting: \"{setting}\"; checked: {name}; toggled(v) => {{ {} }} }}\n", heard("v ? 1 : 0")),
            Kind::Choice(options) => {
                let caption = c.shortcut.as_ref().map_or(label.clone(), |(_, l)| text(l));
                let items: Vec<String> = options.iter().map(|(_, t)| text(t)).collect();
                format!("RailRow {{ {rail} ChoiceField {{ enabled: {enabled}; compact: true; caption: {caption}; items: [{}]; current: {name}; shortcut: \"{shortcut}\"; tip: {caption}; tip-detail: {tip}; picked(i) => {{ {} }} }} }}\n",
                    items.join(", "), heard("i"))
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

    /// A source that isn't a phone is picked (a card for phones only goes away then).
    pub fn source(&self) -> bool {
        !self.source.is_empty()
    }
}

/// A setting's key as a .slint property is called.
fn slint_name(key: &str) -> String {
    key.replace('_', "-")
}

/// Text as a .slint string. A brace stays as it is: only one after a backslash starts an expression, and every backslash is escaped.
fn literal(text: &str) -> String {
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
fn text(english: &str) -> String {
    if english.is_empty() || english.contains(['{', '}']) { literal(english) } else { format!("@tr({})", literal(english)) }
}

/// What a script plugin may call a control or an icon: these go into the card's text as they are.
fn plain_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

impl Control {
    /// A control as a script plugin writes it: `{ key = "strength", slider = tr("Strength"), min = 0, max = 100, default = 100 }`.
    fn from_json(v: &Value) -> Result<Control, String> {
        let word = |name: &str| v.get(name).and_then(Value::as_str).unwrap_or("");
        let number = |name: &str, or: i64| v.get(name).and_then(Value::as_f64).map_or(or, |n| n.round() as i64);
        let key = word("key");
        if !plain_name(key) {
            return Err(format!("{key:?} can't be a control's key: use small letters, digits and _"));
        }
        const KNOWN: [&str; 17] = ["key", "switch", "slider", "choice", "button", "default", "min", "max", "unit", "options", "tip", "icon", "section", "shortcut", "needs", "under", "header"];
        if let Some(odd) = v.as_object().into_iter().flatten().map(|(name, _)| name).find(|name| !KNOWN.contains(&name.as_str())) {
            return Err(format!("{key} has {odd:?}, which no control takes"));
        }
        let on = v.get("default") == Some(&Value::Bool(true));
        let mut c = match ["switch", "slider", "choice", "button"].into_iter().find(|kind| v.get(kind).is_some()) {
            Some("switch") => switch(key, word("switch"), on),
            Some("slider") => {
                let (lo, hi) = (number("min", 0), number("max", 100));
                if lo >= hi {
                    return Err(format!("{key} goes from {lo} to {hi}"));
                }
                slider(key, word("slider"), lo..=hi, number("default", lo).clamp(lo, hi)).unit(word("unit"))
            }
            Some("choice") => {
                let options: Option<Vec<(&str, &str)>> = v.get("options").and_then(Value::as_array).into_iter().flatten().map(|o| Some((o.get(0)?.as_str()?, o.get(1)?.as_str()?))).collect();
                let options = options.filter(|o| !o.is_empty()).ok_or_else(|| format!("{key} needs options, each a value and its text"))?;
                let mut c = choice(key, word("choice"), &options);
                c.default = c.fit(v.get("default"));
                c
            }
            Some(_) => button(key, word("button")),
            None => return Err(format!("{key} needs a switch, slider, choice or button with its text")),
        };
        c.icon = if word("icon").is_empty() { "sliders".into() } else { word("icon").into() };
        if !plain_name(&c.icon.replace('-', "_")) {
            return Err(format!("{:?} isn't an icon's name", c.icon));
        }
        (c.tip, c.heading, c.header) = (word("tip").into(), word("section").into(), v.get("header") == Some(&Value::Bool(true)));
        c.needs.extend((!word("needs").is_empty()).then(|| word("needs").to_string()));
        c.under = (!word("under").is_empty()).then(|| word("under").to_string());
        Ok(c)
    }
}

impl Controls {
    /// The card of a script plugin: `{ title, tip, icon, region, reset, controls = { ... } }`, its texts already translated.
    pub fn from_json(plugin: &str, v: &Value) -> Result<Controls, String> {
        let word = |name: &str| v.get(name).and_then(Value::as_str).unwrap_or("");
        let list = v.get("controls").and_then(Value::as_array).filter(|l| !l.is_empty() && l.len() <= 64).ok_or("controls has to be a list of up to 64")?;
        let mut controls: Vec<Control> = Vec::new();
        for item in list {
            let mut c = Control::from_json(item)?;
            if controls.iter().any(|o| o.key == c.key) {
                return Err(format!("two controls are called {}", c.key));
            }
            if let Some(label) = item.get("shortcut").and_then(Value::as_str) {
                c.shortcut = Some((format!("{plugin}.{}", c.key), label.into()));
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
        if !plain_name(&icon.replace('-', "_")) {
            return Err(format!("{icon:?} isn't an icon's name"));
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
        let props = c.props();
        assert_eq!((&props["soft-edge"], &props["soft-edge-text"], &props["mode"], &props["reset-shown"]), (&json!(30), &json!("+3.0 px"), &json!(1), &json!(true)));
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
        let c = Controls::from_json("probe", &json!({"title": "a\"; x: 1", "controls": [{"key": "on", "switch": "b \\{root.x}"}]})).unwrap();
        let card = c.markup();
        assert!(card.contains(r#"("a\"; x: 1");"#), "{card}");
        assert!(card.contains(r#"label: "b \\{root.x}";"#), "{card}");
        for bad in [json!({"key": "On", "switch": "x"}), json!({"key": "a; b", "switch": "x"}), json!({"key": "on", "switch": "x", "icon": "a; b"}), json!({"key": "on"}),
                    json!({"key": "on", "switch": "x", "tipp": "y"}), json!({"key": "on", "switch": "x", "needs": "off"}), json!({"key": "n", "slider": "x", "min": 4, "max": 4})] {
            assert!(Controls::from_json("probe", &json!({"controls": [bad]})).is_err(), "{bad}");
        }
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
