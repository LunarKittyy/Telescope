//! The webcam's picture settings as shortcut actions, which keys, `telescope --action` and the MCP server run.

use super::*;
use crate::webcam_controls::AUTOFOCUS;
use telescope_core::actions::{self as act, LogSliderSpec, SliderSpec};

const EXPOSURE_FIRST: &str = n_("Set Exposure to Manual to use this");
const WB_FIRST: &str = n_("Set White balance to Manual to use this");
const FOCUS_FIRST: &str = n_("Set Focus to Manual to use this");
const FLICKER_VALUES: [&str; 4] = ["off", "50", "60", "auto"];
const FOCUS_MOVES: [(&str, &str, i64); 3] = [("focus", n_("Focus once"), AUTOFOCUS), ("near", n_("Near"), NEAR), ("far", n_("Far"), FAR)];

/// What an action is called. Next to its slider an Auto switch is the mode.
pub(super) fn label_of(name: &str) -> String {
    match name {
        "exposure_auto" => tr("Exposure mode"),
        "white_balance_auto" => tr("White balance mode"),
        "focus_auto" => tr("Focus mode"),
        _ => SECTIONS.iter().flat_map(|(_, _, entries)| *entries).find(|(n, _)| *n == name).map_or_else(String::new, |(_, label)| tr(label)),
    }
}

/// How a slider's numbers are shown: what one of the camera's is worth, the decimals and the unit.
fn scale_of(c: &Control) -> (f64, usize, &'static str) {
    match c.unit.as_str() {
        "kelvin" => (1.0, 0, " K"),
        "arcsec" => (1.0 / 3600.0, usize::from(c.step % 3600 != 0), "°"),
        "zoom" if c.minimum > 0 => (1.0 / c.minimum as f64, 2, "×"),
        _ => (1.0, 0, ""),
    }
}

/// An exposure time in ms, or None for a control that isn't one.
fn to_ms(c: &Control, value: i64) -> Option<f64> {
    match c.unit.as_str() {
        "100us" => Some(value as f64 / 10.0),
        "log2s" => Some(2f64.powi(value as i32) * 1000.0),
        _ => None,
    }
}

fn from_ms(c: &Control, ms: f64) -> i64 {
    (if c.unit == "log2s" { (ms / 1000.0).log2() } else { ms * 10.0 }).round() as i64
}

/// A menu's entry by a name that stays the same in every language.
fn stable(c: &Control, entry: i64) -> String {
    let fixed = if c.name == "anti_flicker" { FLICKER_VALUES.get(entry as usize).map(|v| v.to_string()) } else { None };
    c.labels.get(entry as usize).cloned().or(fixed).unwrap_or_else(|| entry.to_string())
}

fn spec_of(c: &Control) -> ActionSpec {
    let (id, label, group) = (format!("webcam.{}", c.name), label_of(&c.name), tr("Webcam"));
    if AUTOS.contains(&c.name.as_str()) {
        return act::choice_action(&id, &label, &group, "", &[("Auto", tr("Auto")), ("Manual", tr("Manual"))]);
    }
    if c.kind == "buttons" {
        let moves: Vec<Value> = FOCUS_MOVES.iter().map(|(value, shown, _)| json!([value, tr(shown)])).collect();
        return ActionSpec {
            id, label, group, repeats: true, on_release: false, keywords: String::new(), current: None,
            params: vec![json!({"name": "op", "label": tr("Does"), "kind": "choice", "default": "focus", "choices": moves})],
        };
    }
    if is_switch(c) {
        return act::toggle_action(&id, &label, &group, "", &[]);
    }
    if c.kind == "menu" {
        let options: Vec<(String, String)> = c.menu.iter().map(|v| (stable(c, *v), menu_text(c, *v))).collect();
        let options: Vec<(&str, String)> = options.iter().map(|(value, shown)| (value.as_str(), shown.clone())).collect();
        return act::choice_action(&id, &label, &group, "", &options);
    }
    if let (Some(now), Some(minimum), Some(maximum)) = (to_ms(c, c.value), to_ms(c, c.minimum), to_ms(c, c.maximum)) {
        return act::log_slider_action(&LogSliderSpec { id: &id, label: &label, group: &group, keywords: "", minimum, maximum, decimals: 2, suffix: " ms" }, now);
    }
    let (scale, decimals, suffix) = scale_of(c);
    let step = c.step.max(1);
    let by = if c.unit == "kelvin" { 100 } else { ((c.maximum - c.minimum) / 20 / step).max(1) * step };
    let spec = SliderSpec { id: &id, label: &label, group: &group, keywords: "", minimum: c.minimum as f64 * scale, maximum: c.maximum as f64 * scale,
                            step: act::round_to(by as f64 * scale, decimals), decimals, suffix, has_default: true };
    act::slider_action(&spec, c.value as f64 * scale)
}

/// Where a slider goes for these params. Up and down always move it by at least one of the camera's steps.
pub(super) fn slide(c: &Control, params: &Value) -> Option<i64> {
    let target = match (to_ms(c, c.value), to_ms(c, c.minimum), to_ms(c, c.maximum)) {
        (Some(now), Some(low), Some(high)) => from_ms(c, act::log_slider_target(params, now, low, high, 1.0)?),
        _ => act::slider_target(params, c.value, scale_of(c).0, c.minimum, c.maximum, Some(default_of(c)))?,
    };
    let idle = ["amount", "stops"].iter().any(|k| params.get(*k).and_then(Value::as_f64) == Some(0.0));
    let snapped = c.clamp(target);
    Some(match params["op"].as_str().unwrap_or("up") {
        "up" if snapped <= c.value && !idle => c.clamp(c.value + c.step.max(1)),
        "down" if snapped >= c.value && !idle => c.clamp(c.value - c.step.max(1)),
        _ => snapped,
    })
}

impl WebcamPlugin {
    /// The actions for what the picked webcam offers now, in the card's order.
    pub(super) fn action_list(&self) -> Vec<ActionSpec> {
        let have = self.controls(&self.selected_key);
        SECTIONS.iter().flat_map(|(_, _, entries)| *entries).filter_map(|(name, _)| have.get(*name)).map(spec_of).collect()
    }

    /// Has the actions listed again when the webcam or what it offers changed.
    pub(super) fn follow_actions(&mut self, host: &mut dyn Host) {
        let have = self.controls(&self.selected_key);
        let mut offered: Vec<_> = have.values().map(|c| (&c.name, &c.kind, c.minimum, c.maximum, c.step, &c.menu, &c.labels)).collect();
        offered.sort();
        let made_from = format!("{offered:?}");
        if made_from != self.actions_made_from {
            self.actions_made_from = made_from;
            host.refresh_actions();
        }
    }

    /// Why a control can't be used now, None when it can.
    pub(super) fn why(&self, name: &str) -> Option<String> {
        if self.selected_key.is_empty() {
            return Some(tr("Pick a webcam to use this"));
        }
        if self.shared.device(&self.selected_key).is_none() {
            return Some(tr("Not plugged in"));
        }
        let have = self.controls.get(&self.selected_key);
        let Some(c) = have.and_then(|m| m.get(name)) else { return Some(tr("This camera doesn't have this control")) };
        let auto = auto_of(name).and_then(|auto| have?.get(auto));
        match auto.filter(|a| a.value != 0).map(|a| a.name.as_str()) {
            Some("exposure_auto") => Some(tr(EXPOSURE_FIRST)),
            Some("white_balance_auto") => Some(tr(WB_FIRST)),
            Some(_) => Some(tr(FOCUS_FIRST)),
            None => (self.refused || auto.is_none() && c.inactive).then(|| tr("The camera can't use this right now.")),
        }
    }

    /// Runs one action and says what it did, None when it can't run.
    pub(super) fn act(&mut self, host: &mut dyn Host, name: &str, params: &Value) -> Option<String> {
        self.refused = false;
        let key = self.selected_key.clone();
        // A DSLR's own dials move too, so its values are read first
        if self.controls.get(&key).and_then(|m| m.get(name)).is_some_and(|c| c.transient) && !self.busy(&key) {
            self.read_controls(&key);
        }
        if self.why(name).is_some() {
            return None;
        }
        let c = self.controls.get(&key)?.get(name)?.clone();
        let label = label_of(name);
        let (value, said) = if AUTOS.contains(&name) {
            let texts = [tr("Auto"), tr("Manual")];
            let options = [("Auto", 0), ("Manual", 1)].map(|(value, i)| act::Choice { value, shown: &texts[i], enabled: true });
            let (i, _) = act::choice_target(params, &options, Some(usize::from(c.value == 0)), true)?;
            (i64::from(i == 0), act::slider_text(&label, &texts[i]))
        } else if c.kind == "buttons" {
            let (_, shown, value) = FOCUS_MOVES.iter().find(|(v, _, _)| params["op"] == *v)?;
            (*value, act::slider_text(&label, &tr(shown)))
        } else if is_switch(&c) {
            let on = act::toggle_wanted(params, c.value != 0, self.switched.entry(name.into()).or_default());
            (i64::from(on), act::toggle_text(&label, on))
        } else if c.kind == "menu" {
            let texts: Vec<(String, String)> = c.menu.iter().map(|v| (stable(&c, *v), menu_text(&c, *v))).collect();
            let options: Vec<act::Choice> = texts.iter().map(|(value, shown)| act::Choice { value, shown, enabled: true }).collect();
            let (i, _) = act::choice_target(params, &options, c.menu.iter().position(|v| *v == c.value), !c.ordered)?;
            (c.menu[i], act::slider_text(&label, &texts[i].1))
        } else {
            let value = slide(&c, params)?;
            (value, act::slider_text(&label, &shown_value(&c, value)))
        };
        if c.kind == "buttons" || value != c.value {
            let saved = self.saved_controls(&key);
            if !self.set_control(host, name, value) {
                // Not saved either, or it would be tried again each time the camera opens
                if let Some(cfg) = self.shared.settings.lock().unwrap().get_mut(&key).filter(|_| !c.transient) {
                    cfg.controls = Some(saved).filter(|s| !s.is_empty());
                }
                self.switched.remove(name);
                self.read_controls(&key);
                self.render(host);
                self.refused = true;
                return None;
            }
            self.render(host);
        }
        Some(said)
    }

    /// Another webcam is about to be picked: what a held key switched goes back on this one.
    pub(super) fn release_switches(&mut self, host: &mut dyn Host) {
        for (name, was) in std::mem::take(&mut self.switched) {
            if let Some(was) = was {
                self.set_control(host, &name, i64::from(was));
            }
        }
    }
}
