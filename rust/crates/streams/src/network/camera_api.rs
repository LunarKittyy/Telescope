//! Telescope's camera API (docs/development/camera-api.md): what a camera says about itself, checked, and told in the shape of our own phone's
//! /v1/state. Everything here comes from the network, so every length, count and number is held to a limit.

use super::client::join;
use serde_json::{json, Map, Value};
use telescope_core::names::clean_name;
use telescope_core::source::{CONTROLS, MISSING_CONTROLS};
use url::Url;

/// Where the API is on a camera.
pub(super) const PATH: &str = "/telescope/camera";
/// The most read of a camera's answer.
pub(super) const MAX_ANSWER: u64 = 64 * 1024;
const MAX_CONTROLS: usize = 64;
const MAX_OPTIONS: usize = 64;
/// A name or option goes back to the camera as it came, so one longer than this is left out and not cut.
const MAX_TEXT: usize = 64;
const MAX_UNIT: usize = 8;
/// Further from 0 than anything a camera counts, and still exact in the window's numbers.
const MAX_NUMBER: f64 = 1e9;
/// A range narrower than this has no steps to speak of.
const NARROWEST: f64 = 1e-6;
const MAX_STEPS: f64 = 10_000.0;
const NS: f64 = 1e9;
/// The nearest a focus can be, in metres: a distance of 0 has no dioptre.
const NEAREST_M: f64 = 0.01;
/// More than any lens or exposure has.
const MAX_EV: f64 = 20.0;

/// What a control is, which its value and what comes with it decide.
#[derive(Clone, Debug, PartialEq)]
enum Is {
    Switch(bool),
    /// `now` is one of the options, the nearest for a number between them, or null when the camera says something else.
    Choice { now: Value, options: Vec<Value> },
    Range { now: f64, min: f64, max: f64, step: f64 },
}

#[derive(Clone, Debug, PartialEq)]
struct Control {
    name: String,
    label: String,
    unit: String,
    disabled: bool,
    is: Is,
}

/// A camera as its last answer describes it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Camera {
    pub name: String,
    /// As the camera wrote it; `video_at` says whether it can be used.
    video: String,
    controls: Vec<Control>,
}

/// Why an answer isn't a camera's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BadAnswer {
    /// Not the API's document at all.
    NotACamera,
    /// A later version of the API, which this Telescope can't read.
    TooNew,
}

fn number(value: Option<&Value>) -> Option<f64> {
    value?.as_f64().filter(|v| v.is_finite() && v.abs() <= MAX_NUMBER)
}

/// A step that divides the range into 100 to 1000 parts and reads well: 0.01 for 1 to 4.
fn usual_step(range: f64) -> f64 {
    10f64.powi((range / 100.0).log10().floor() as i32)
}

/// Decimals that tell the steps apart.
fn decimals(step: f64) -> usize {
    (0..4).find(|d| { let scaled = step * 10f64.powi(*d); (scaled - scaled.round()).abs() < 1e-6 * scaled.max(1.0) }).unwrap_or(4) as usize
}

/// A number without the crumbs of its sums: 0.0166667 for 1/60.
fn tidy(value: f64) -> f64 {
    format!("{value:.5e}").parse().unwrap_or(value)
}

fn same(a: &Value, b: &Value) -> bool {
    a == b || a.as_f64().is_some_and(|a| b.as_f64() == Some(a))
}

/// The option that is `value`, or the number among them nearest to it.
fn option_near(options: &[Value], value: &Value) -> Option<Value> {
    options.iter().find(|o| same(o, value)).or_else(|| {
        let value = number(Some(value))?;
        let distance = |o: &Value| o.as_f64().map_or(f64::MAX, |o| (o - value).abs());
        options.iter().filter(|o| o.is_number()).min_by(|a, b| distance(a).total_cmp(&distance(b)))
    }).cloned()
}

impl Is {
    fn read(control: &Map<String, Value>) -> Option<Is> {
        let value = control.get("value")?;
        let usable = |v: &&Value| match v {
            Value::String(s) => !s.is_empty() && s.chars().count() <= MAX_TEXT && clean_name(s) == *s,
            v => number(Some(v)).is_some(),
        };
        let options: Vec<Value> = control.get("options").and_then(Value::as_array).into_iter().flatten().filter(usable).take(MAX_OPTIONS).cloned().collect();
        if !options.is_empty() {
            let now = option_near(&options, value).unwrap_or(Value::Null);
            return Some(Is::Choice { now, options });
        }
        if let Some(on) = value.as_bool() {
            return Some(Is::Switch(on));
        }
        let (min, max) = number(control.get("min")).zip(number(control.get("max"))).filter(|(min, max)| max - min >= NARROWEST)?;
        let now = number(Some(value))?.clamp(min, max);
        let step = number(control.get("step")).filter(|s| *s > 0.0 && *s <= max - min && (max - min) / s <= MAX_STEPS).unwrap_or_else(|| usual_step(max - min));
        Some(Is::Range { now, min, max, step })
    }
}

impl Control {
    fn read(name: &str, control: &Value) -> Option<Control> {
        if name.is_empty() || name.chars().count() > MAX_TEXT || name.chars().any(char::is_control) {
            return None;
        }
        let control = control.as_object()?;
        let text = |key: &str| clean_name(control.get(key).and_then(Value::as_str).unwrap_or(""));
        Some(Control {
            name: name.into(),
            label: text("label"),
            unit: text("unit").chars().take(MAX_UNIT).collect(),
            disabled: control.get("disabled") == Some(&Value::Bool(true)),
            is: Is::read(control)?,
        })
    }

    fn now(&self) -> Value {
        match &self.is {
            Is::Switch(on) => json!(on),
            Is::Choice { now, .. } => now.clone(),
            Is::Range { now, .. } => json!(now),
        }
    }

    /// The numbers of a control that has a range or a list of them, from low to high.
    fn bounds(&self) -> Option<(f64, f64)> {
        match &self.is {
            Is::Range { min, max, .. } => Some((*min, *max)),
            Is::Choice { options, .. } => {
                let numbers = || options.iter().filter_map(Value::as_f64);
                Some((numbers().fold(f64::MAX, f64::min), numbers().fold(f64::MIN, f64::max))).filter(|(min, max)| min < max)
            }
            Is::Switch(_) => None,
        }
    }

    /// The value the control can have that is nearest to `wanted`; None when it makes no sense here.
    fn nearest(&self, wanted: &Value) -> Option<Value> {
        match &self.is {
            Is::Switch(_) => wanted.as_bool().map(Value::from),
            Is::Range { min, max, .. } => number(Some(wanted)).map(|v| tidy(v.clamp(*min, *max)).into()),
            Is::Choice { options, .. } => option_near(options, wanted),
        }
    }

    /// The control as the card's own part draws it, with everything already checked.
    fn to_json(&self) -> Value {
        let label = if self.label.is_empty() { title(&self.name) } else { self.label.clone() };
        let mut control = json!({"name": self.name, "label": label, "unit": self.unit, "disabled": self.disabled, "value": self.now()});
        match &self.is {
            Is::Choice { options, .. } => control["options"] = json!(options),
            Is::Range { min, max, step, .. } => {
                for (key, value) in [("min", json!(min)), ("max", json!(max)), ("step", json!(step)), ("decimals", json!(decimals(*step)))] {
                    control[key] = value;
                }
            }
            Is::Switch(_) => {}
        }
        control
    }
}

/// What people see for a control without a label: "Night light" for nightLight.
fn title(name: &str) -> String {
    if name == "iso" {
        return "ISO".into();
    }
    let mut out = String::new();
    for c in clean_name(name).chars() {
        match c {
            c if out.is_empty() => out.extend(c.to_uppercase()),
            c if c.is_ascii_uppercase() && out.ends_with(|last: char| last.is_ascii_lowercase()) => out.extend([' ', c.to_ascii_lowercase()]),
            c => out.push(c),
        }
    }
    out
}

impl Camera {
    pub fn read(answer: &[u8]) -> Result<Camera, BadAnswer> {
        let Ok(Value::Object(answer)) = serde_json::from_slice(answer) else { return Err(BadAnswer::NotACamera) };
        match answer.get("telescope").and_then(Value::as_f64) {
            Some(1.0) => {}
            Some(later) if later > 1.0 => return Err(BadAnswer::TooNew),
            _ => return Err(BadAnswer::NotACamera),
        }
        let controls = answer.get("controls").and_then(Value::as_object).into_iter().flatten();
        Ok(Camera {
            name: clean_name(answer.get("name").and_then(Value::as_str).unwrap_or("")),
            video: answer.get("video").and_then(Value::as_str).unwrap_or("").trim().into(),
            controls: controls.filter_map(|(name, control)| Control::read(name, control)).take(MAX_CONTROLS).collect(),
        })
    }

    /// The video's address for a camera at `origin`, if it names one. The client only goes there when it's on the camera itself.
    pub fn video_at(&self, origin: &Url) -> Option<Url> {
        join(origin, &self.video).ok().filter(|_| !self.video.is_empty())
    }

    fn get(&self, name: &str) -> Option<&Control> {
        self.controls.iter().find(|c| c.name == name)
    }

    fn bounds(&self, name: &str) -> Option<(f64, f64)> {
        self.get(name)?.bounds()
    }

    fn number(&self, name: &str) -> Option<f64> {
        number(Some(&self.get(name)?.now()))
    }

    /// Whether a mode is on manual, when the camera has both ways and `values` to go with it.
    fn manual(&self, mode: &str, values: bool) -> Option<bool> {
        let Is::Choice { now, options } = &self.get(mode)?.is else { return None };
        let has = |name: &str| options.iter().any(|o| o == name);
        (values && has("continuous") && has("manual")).then(|| now == "manual")
    }

    /// The numbers of a control with a dial, which counts in stops: twice as much at the end as at the start, and some of it in `usual`.
    fn dial(&self, name: &str, usual: (f64, f64)) -> Option<(f64, f64)> {
        self.bounds(name).map(|(low, high)| (low.max(usual.0), high.min(usual.1))).filter(|(low, high)| *high >= low * 2.0)
    }

    fn iso(&self) -> Option<(f64, f64)> {
        self.dial("iso", (25.0, 102_400.0))
    }

    /// The shutter in seconds.
    fn shutter(&self) -> Option<(f64, f64)> {
        self.dial("exposureTime", (1e-5, 30.0))
    }

    fn exposure(&self) -> Option<bool> {
        self.manual("exposureMode", self.iso().or(self.shutter()).is_some())
    }

    fn white_balance(&self) -> Option<bool> {
        self.manual("whiteBalanceMode", self.bounds("colorTemperature").is_some())
    }

    fn focus(&self) -> Option<bool> {
        self.manual("focusMode", self.bounds("focusDistance").is_some())
    }

    fn zoom_max(&self) -> Option<f64> {
        self.bounds("zoom").map(|(_, max)| max.min(1000.0)).filter(|max| *max > 1.0)
    }

    /// The lowest and highest exposure compensation and its step, in EV.
    fn ev(&self) -> Option<(f64, f64, f64)> {
        match self.get("exposureCompensation")?.is {
            Is::Range { min, max, step, .. } if min >= -MAX_EV && max <= MAX_EV => Some((min, max, step)),
            _ => None,
        }
    }

    /// The f-numbers the lens can be set to, from the widest opening.
    fn f_stops(&self) -> Vec<f64> {
        let Some(Is::Choice { options, .. }) = self.get("aperture").map(|c| &c.is) else { return Vec::new() };
        let mut stops: Vec<f64> = options.iter().filter_map(Value::as_f64).filter(|f| (0.1..=512.0).contains(f)).collect();
        stops.sort_by(f64::total_cmp);
        stops.dedup();
        if stops.len() > 1 { stops } else { Vec::new() }
    }

    /// Whether the Camera card has a place for this control as this camera has it. The rest are drawn from what the camera says.
    fn on_card(&self, control: &Control) -> bool {
        match control.name.as_str() {
            "zoom" => self.zoom_max().is_some(),
            "torch" => matches!(control.is, Is::Switch(_)),
            "exposureMode" => self.exposure().is_some(),
            "exposureTime" => self.exposure().is_some() && self.shutter().is_some(),
            "iso" => self.exposure().is_some() && self.iso().is_some(),
            "exposureCompensation" => self.ev().is_some(),
            "whiteBalanceMode" | "colorTemperature" => self.white_balance().is_some(),
            "focusMode" | "focusDistance" => self.focus().is_some(),
            "aperture" => !self.f_stops().is_empty(),
            _ => false,
        }
    }

    fn missing(&self) -> Vec<&'static str> {
        let mut missing = vec!["lens_choice", "stabilization", "anti_flicker", "low_light", "black_level_lock", "noise_reduction", "sharpening", "tint"];
        for (name, there) in [
            ("exposure", self.exposure().is_some()), ("iso", self.exposure().is_some() && self.iso().is_some()),
            ("shutter", self.exposure().is_some() && self.shutter().is_some()), ("brightness", self.ev().is_some()),
            ("white_balance", self.white_balance().is_some()), ("focus", self.focus().is_some()),
            ("torch", self.get("torch").is_some_and(|c| self.on_card(c))),
        ] {
            if !there {
                missing.push(name);
            }
        }
        missing
    }

    pub fn to_state(&self) -> Value {
        // Nothing to control, so nothing for the card to show
        if self.controls.is_empty() {
            return json!({MISSING_CONTROLS: CONTROLS});
        }
        let shutter = |v: f64| (v * NS).round().clamp(1e4, 3e10) as i64;
        let (iso_min, iso_max) = self.iso().map_or((50, 6400), |(low, high)| (low.round() as i64, high.round() as i64));
        let (shutter_min, shutter_max) = self.shutter().map_or((100_000, 1_000_000_000), |(low, high)| (shutter(low), shutter(high)));
        let (ev_min, ev_max, ev_step) = self.ev().map_or((0, 0, 1.0), |(low, high, step)| ((low / step).round() as i64, (high / step).round() as i64, step));
        let dioptres = |m: f64| 1.0 / m.max(NEAREST_M);
        let nearest = self.bounds("focusDistance").map_or(10.0, |(near, _)| dioptres(near));
        let (exposure, focus) = (self.exposure() == Some(true), self.focus() == Some(true));
        let (iso, shutter_ns) = (self.number("iso").map(|v| v.round() as i64), self.number("exposureTime").map(shutter));
        let (_, far) = self.bounds("focusDistance").unwrap_or((0.0, 0.0));
        // The furthest it goes is as good as infinity
        let distance = self.number("focusDistance").map_or(0.0, |m| if m >= far { 0.0 } else { dioptres(m) });
        let disabled: Vec<&str> = ["torch", "aperture"].into_iter().filter(|name| self.get(name).is_some_and(|c| c.disabled)).collect();
        let own: Vec<Value> = self.controls.iter().filter(|c| !self.on_card(c)).map(Control::to_json).collect();
        let camera = json!({
            "id": "camera", "logicalId": null, "label": "Camera", "current": true, "hwLevel": "",
            "isoMin": iso_min, "isoMax": iso_max, "shutterMinNs": shutter_min, "shutterMaxNs": shutter_max,
            "aeCompMin": ev_min, "aeCompMax": ev_max, "aeCompStep": ev_step,
            "supportsManualSensor": self.exposure().is_some(), "supportsAeLock": false, "supportsManualWB": self.white_balance().is_some(), "supportsAwbLock": false,
            "supportsManualFocus": self.focus().is_some(), "supportsAfLock": false, "minFocusDistance": nearest,
            "supportsFlash": self.get("torch").is_some(), "hasOis": false, "zoomRatioMax": self.zoom_max().unwrap_or(1.0), "cropZoomMax": 1.0,
        });
        let mut state = json!({
            MISSING_CONTROLS: self.missing(), "cameras": [camera], "codecs": ["h264"], "codec": "h264",
            "auto": !exposure, "iso": iso.filter(|_| exposure), "shutter_ns": shutter_ns.filter(|_| exposure), "frame_iso": iso, "frame_shutter_ns": shutter_ns,
            "wb_manual": self.white_balance() == Some(true), "wb_mode": if self.white_balance() == Some(true) { "kelvin" } else { "auto" },
            "wb_kelvin": self.number("colorTemperature").map(|k| k.round() as i64), "wb_tint": 0,
            "focus_mode": if focus { "manual" } else { "continuous" }, "focus_distance": if focus { distance } else { 0.0 }, "lens_focus": distance,
            "ae_comp": self.number("exposureCompensation").map_or(0, |ev| (ev / ev_step).round() as i64), "ois": false,
            "nr_mode": 1, "edge_mode": 1, "black_level_lock": false,
            "torch": self.get("torch").map(Control::now) == Some(Value::Bool(true)), "zoom_ratio": self.number("zoom").unwrap_or(1.0).clamp(1.0, 1000.0),
        });
        (state["disabled"], state["own_controls"]) = (json!(disabled), json!(own));
        if let (stops @ [_, ..], Some(now)) = (self.f_stops().as_slice(), self.number("aperture")) {
            (state["aperture_stops"], state["aperture"]) = (json!(stops), json!(now));
        }
        state
    }

    pub fn value(&self, name: &str) -> Option<Value> {
        self.get(name).map(Control::now)
    }

    /// The control groups (core's control_groups) in which two answers differ. A value the camera's automatic is moving isn't a change.
    pub fn changed(&self, before: &Camera) -> Vec<&'static str> {
        let values = |c: &Camera, names: &[&str]| names.iter().map(|n| c.get(n).map(|c| (c.now(), c.bounds()))).collect::<Vec<_>>();
        let moded = |c: &Camera, manual: Option<bool>, names: &[&str]| (manual, (manual == Some(true)).then(|| values(c, names)));
        [
            ("exposure", moded(self, self.exposure(), &["exposureTime", "iso"]) != moded(before, before.exposure(), &["exposureTime", "iso"])
                || values(self, &["exposureCompensation"]) != values(before, &["exposureCompensation"])),
            ("wb", moded(self, self.white_balance(), &["colorTemperature"]) != moded(before, before.white_balance(), &["colorTemperature"])),
            ("focus", moded(self, self.focus(), &["focusDistance"]) != moded(before, before.focus(), &["focusDistance"])),
            ("zoom", values(self, &["zoom"]) != values(before, &["zoom"])),
        ].into_iter().filter(|(_, changed)| *changed).map(|(group, _)| group).collect()
    }

    /// The camera as it is once these controls have these values, which came from `changes`.
    pub fn with<'a>(&self, values: impl Iterator<Item = (&'a String, &'a Value)>) -> Camera {
        let mut camera = self.clone();
        for (name, value) in values {
            let Some(control) = camera.controls.iter_mut().find(|c| c.name == *name) else { continue };
            match (&mut control.is, value.as_bool(), value.as_f64()) {
                (Is::Switch(now), Some(on), _) => *now = on,
                (Is::Range { now, .. }, _, Some(value)) => *now = value,
                (Is::Choice { now, .. }, ..) => *now = value.clone(),
                _ => {}
            }
        }
        camera
    }

    /// The names whose value differs from `before`'s.
    pub fn moved(&self, before: &Camera) -> Vec<String> {
        self.controls.iter().filter(|c| before.get(&c.name).is_none_or(|b| b.now() != c.now())).map(|c| c.name.clone()).collect()
    }

    /// Whether the control has this value already, or can't get nearer to it.
    pub fn is_at(&self, name: &str, wanted: &Value) -> bool {
        self.get(name).is_none_or(|c| c.nearest(wanted).is_none_or(|v| same(&v, &c.now())))
    }

    /// What a card's /v1/control body changes on this camera: names and values, held to what the camera offers.
    pub fn changes(&self, body: &Value) -> Vec<(String, Value)> {
        let given = |key: &str| number(body.get(key));
        let mode = |name: &'static str, manual: bool| vec![(name, Some(json!(if manual { "manual" } else { "continuous" })))];
        let with = |mut changes: Vec<(&'static str, Option<Value>)>, name: &'static str, value: Option<f64>| {
            changes.push((name, value.map(Value::from)));
            changes
        };
        let shutter = given("shutter").map(|ns| ns / NS);
        let (exposure, white_balance, focus) = (self.exposure().is_some(), self.white_balance().is_some(), self.focus().is_some());
        let wanted = match body.get("action").and_then(Value::as_str).unwrap_or("") {
            "auto" if exposure => mode("exposureMode", false),
            "exposure" if exposure => with(with(mode("exposureMode", true), "exposureTime", shutter), "iso", given("iso")),
            // The camera keeps what automatic had
            "exposure_hold" if exposure => mode("exposureMode", true),
            "ae_comp" => with(Vec::new(), "exposureCompensation", given("value").zip(self.ev()).map(|(steps, (.., step))| steps * step)),
            "wb_auto" if white_balance => mode("whiteBalanceMode", false),
            "wb_hold" if white_balance => mode("whiteBalanceMode", true),
            "wb_kelvin" if white_balance => with(mode("whiteBalanceMode", true), "colorTemperature", given("kelvin")),
            "focus_hold" if focus => mode("focusMode", true),
            "focus_mode" if focus => mode("focusMode", body["value"] == "manual"),
            "focus_distance" if focus => with(Vec::new(), "focusDistance", given("value").map(|d| if d > 0.0 { 1.0 / d } else { MAX_NUMBER })),
            "zoom" if self.zoom_max().is_some() => with(Vec::new(), "zoom", given("ratio")),
            "torch" => vec![("torch", Some(json!(body["value"] == "1" || body["value"] == 1)))],
            "aperture" => with(Vec::new(), "aperture", given("value")),
            "own_control" => {
                let name = body.get("name").and_then(Value::as_str).unwrap_or("");
                let value = self.get(name).and_then(|c| c.nearest(body.get("value")?));
                return value.map(|v| (name.to_string(), v)).into_iter().collect();
            }
            _ => Vec::new(),
        };
        wanted.into_iter().filter_map(|(name, value)| Some((name.to_string(), self.get(name)?.nearest(&value?)?))).collect()
    }
}

/// The group of core's control_groups a control belongs to.
pub(super) fn group_of(name: &str) -> Option<&'static str> {
    Some(match name {
        "exposureMode" | "exposureTime" | "iso" | "exposureCompensation" => "exposure",
        "whiteBalanceMode" | "colorTemperature" => "wb",
        "focusMode" | "focusDistance" => "focus",
        "zoom" => "zoom",
        _ => return None,
    })
}
