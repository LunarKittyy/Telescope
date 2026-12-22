//! What a LensLink phone says about its camera (STATE), checked and told in the shape of our own phone's /v1/state.

use serde_json::{json, Value};
use telescope_core::names::clean_name;
use telescope_core::source::MISSING_CONTROLS;

/// More lenses than any phone has.
const MAX_LENSES: usize = 16;
/// A label goes back to the phone as it came, so one longer than this is left out and not cut.
const MAX_LABEL: usize = 80;
/// The steps of the Brightness slider, in EV. The protocol gives no range.
pub(super) const EV_STEP: f64 = 0.1;
const EV_STEPS: i64 = 30;
/// What the Focus slider's near end is called. LensLink counts from 0 (near) to 1 (far), ours from 0 (far) up.
pub(super) const NEAR: f64 = 10.0;
const NS: f64 = 1e9;
/// More sizes or rates than any phone offers.
const MAX_CHOICES: usize = 16;

pub(super) const STABILIZATION: [&str; 3] = ["off", "standard", "cinematic"];
pub(super) const ANTI_FLICKER: [&str; 3] = ["auto", "50", "60"];

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Exposure {
    /// Whether each half is set by hand.
    pub iso_manual: bool,
    pub shutter_manual: bool,
    pub iso: Option<i64>,
    pub shutter_ns: Option<i64>,
}

/// A frame size the phone offers, with its own name for it, which is what goes back to it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Size {
    pub label: String,
    pub width: u32,
    pub height: u32,
}

/// What the phone's picture is set to and what it offers instead.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Format {
    pub sizes: Vec<Size>,
    pub rates: Vec<u32>,
    pub size: Option<(u32, u32)>,
    pub fps: Option<u32>,
    pub quality: Option<&'static str>,
}

pub(super) const QUALITY: [&str; 2] = ["balanced", "maximum"];

impl Format {
    fn parse(state: &Value) -> Self {
        let list = |key: &str| state.get(key).and_then(Value::as_array).into_iter().flatten().take(MAX_CHOICES);
        let mut sizes: Vec<Size> = list("resolutions").filter_map(|v| size(&label(v)?)).collect();
        sizes.dedup_by_key(|s| (s.width, s.height));
        let mut rates: Vec<u32> = list("frameRates").filter_map(rate).collect();
        rates.sort_unstable();
        rates.dedup();
        Self {
            sizes,
            rates,
            size: state.get("resolution").and_then(label).and_then(|l| size(&l)).map(|s| (s.width, s.height)),
            fps: state.get("fps").and_then(rate),
            quality: one_of(state, "quality", &QUALITY),
        }
    }

    /// Whether there is anything here to choose.
    pub(super) fn offers_any(&self) -> bool {
        !self.sizes.is_empty() || !self.rates.is_empty() || self.quality.is_some()
    }
}

/// A size named "1080p", "4K" or "1920x1080".
fn size(label: &str) -> Option<Size> {
    let text = label.trim().to_ascii_lowercase();
    let number = |t: &str| t.trim().parse::<u32>().ok().filter(|n| (16..=8192).contains(n));
    let (width, height) = if let Some((w, h)) = text.split_once(['x', '\u{d7}']) {
        (number(w)?, number(h)?)
    } else if text == "4k" {
        (3840, 2160)
    } else {
        let height = number(text.strip_suffix('p')?)?;
        ((height * 16 / 9) & !1, height)
    };
    Some(Size { label: label.into(), width, height })
}

fn rate(value: &Value) -> Option<u32> {
    value.as_f64().filter(|v| (1.0..=240.0).contains(v)).map(|v| v.round() as u32)
}

/// The phone's microphones, which it lists while it sends their sound.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Mics {
    /// (id as it goes back to the phone, name as shown).
    pub list: Vec<(String, String)>,
    pub current: Option<String>,
}

impl Mics {
    fn parse(state: &Value) -> Self {
        if !flag(state, "micEnabled") {
            return Self::default();
        }
        let list = state.get("mics").and_then(Value::as_array).into_iter().flatten().take(MAX_CHOICES)
            .filter_map(|mic| {
                let id = mic.get("id").and_then(label)?;
                let name = clean_name(mic.get("name").and_then(Value::as_str).unwrap_or(""));
                Some((id.clone(), Some(name.chars().take(MAX_LABEL).collect::<String>()).filter(|n| !n.is_empty()).unwrap_or(id)))
            })
            .collect();
        Self { list, current: state.get("mic").and_then(label) }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Snapshot {
    /// None: the phone says nothing about exposure.
    pub exposure: Option<Exposure>,
    /// It takes ISO and shutter apart.
    pub halves: bool,
    manual_exposure: bool,
    iso_range: Option<(i64, i64)>,
    shutter_range: Option<(i64, i64)>,
    /// In EV_STEP.
    pub bias: Option<i64>,
    pub wb_locked: Option<bool>,
    pub kelvin: Option<i64>,
    pub tint: i64,
    manual_wb: bool,
    pub focus_locked: Option<bool>,
    pub lens_position: Option<f64>,
    pub zoom: Option<f64>,
    max_zoom: f64,
    pub lens: Option<String>,
    lenses: Vec<(String, Option<f64>)>,
    /// It knows `lock`.
    pub locks: bool,
    stabilization: Option<&'static str>,
    anti_flicker: Option<&'static str>,
    has_torch: bool,
    torch: bool,
    battery: Option<i64>,
    pub format: Format,
    pub mics: Mics,
}

fn number(state: &Value, key: &str, min: f64, max: f64) -> Option<f64> {
    state.get(key)?.as_f64().filter(|v| v.is_finite()).map(|v| v.clamp(min, max))
}

fn flag(state: &Value, key: &str) -> bool {
    state.get(key) == Some(&Value::Bool(true))
}

fn one_of(state: &Value, key: &str, known: &[&'static str]) -> Option<&'static str> {
    let value = state.get(key)?.as_str()?;
    known.iter().copied().find(|k| *k == value)
}

fn label(value: &Value) -> Option<String> {
    value.as_str().filter(|s| !s.is_empty() && s.chars().count() <= MAX_LABEL).map(String::from)
}

fn range(state: &Value, low: &str, high: &str, scale: f64, limit: (f64, f64)) -> Option<(i64, i64)> {
    let (low, high) = (number(state, low, 0.0, f64::MAX)? * scale, number(state, high, 0.0, f64::MAX)? * scale);
    let (low, high) = (low.clamp(limit.0, limit.1).round() as i64, high.clamp(limit.0, limit.1).round() as i64);
    (low < high).then_some((low, high))
}

impl Snapshot {
    pub(super) fn parse(state: &Value) -> Self {
        let manual = |key: &str| one_of(state, key, &["manual", "auto"]).map(|mode| mode == "manual");
        let halves = manual("isoMode").zip(manual("shutterMode"));
        let both = manual("exposureMode");
        let exposure = halves.or(both.map(|on| (on, on))).map(|(iso_manual, shutter_manual)| Exposure {
            iso_manual,
            shutter_manual,
            iso: number(state, "iso", 1.0, 1e6).map(|v| v.round() as i64),
            shutter_ns: number(state, "shutterSeconds", 1e-6, 60.0).map(|v| (v * NS).round() as i64),
        });
        let factors = state.get("lensFactors").and_then(Value::as_array);
        let lenses = state.get("lenses").and_then(Value::as_array).into_iter().flatten().take(MAX_LENSES).enumerate()
            .filter_map(|(i, name)| {
                let factor = factors.and_then(|f| f.get(i)).and_then(Value::as_f64).filter(|f| (0.05..=100.0).contains(f));
                Some((label(name)?, factor))
            })
            .collect();
        let (iso_range, shutter_range) = (range(state, "minISO", "maxISO", 1.0, (1.0, 1e6)), range(state, "minShutterSeconds", "maxShutterSeconds", NS, (1e3, 6e10)));
        Self {
            exposure,
            halves: halves.is_some(),
            manual_exposure: flag(state, "supportsManualExposure") && iso_range.is_some() && shutter_range.is_some(),
            iso_range,
            shutter_range,
            bias: number(state, "exposureBias", -20.0, 20.0).map(|ev| (ev / EV_STEP).round() as i64),
            wb_locked: one_of(state, "whiteBalanceMode", &["locked", "auto"]).map(|mode| mode == "locked"),
            kelvin: number(state, "whiteBalanceTemperature", 1000.0, 20_000.0).map(|k| k.round() as i64),
            tint: number(state, "whiteBalanceTint", -150.0, 150.0).map_or(0, |t| t.round() as i64),
            manual_wb: flag(state, "supportsWhiteBalanceLock"),
            focus_locked: one_of(state, "focusMode", &["locked", "auto"]).map(|mode| mode == "locked"),
            lens_position: number(state, "lensPosition", 0.0, 1.0),
            zoom: number(state, "zoom", 0.1, 200.0),
            max_zoom: number(state, "maxZoom", 1.0, 200.0).unwrap_or(1.0),
            lens: state.get("lens").and_then(label),
            lenses,
            locks: factors.is_some(),
            stabilization: one_of(state, "stabilization", &STABILIZATION),
            anti_flicker: one_of(state, "antiFlicker", &ANTI_FLICKER),
            has_torch: flag(state, "hasFlashlight"),
            torch: flag(state, "flashlight"),
            battery: number(state, "battery", 0.0, 100.0).map(|b| b.round() as i64),
            format: Format::parse(state),
            mics: Mics::parse(state),
        }
    }

    /// The control groups (core's control_groups) in which two snapshots differ. Values auto is moving aren't a change.
    pub(super) fn changed(&self, before: &Self) -> Vec<&'static str> {
        let exposure = |s: &Self| {
            let set = s.exposure.clone().map(|e| (e.iso_manual, e.shutter_manual, e.iso.filter(|_| e.iso_manual), e.shutter_ns.filter(|_| e.shutter_manual)));
            (set, s.bias)
        };
        let wb = |s: &Self| (s.wb_locked, (s.wb_locked == Some(true)).then_some((s.kelvin, s.tint)));
        let focus = |s: &Self| (s.focus_locked, s.lens_position.filter(|_| s.focus_locked == Some(true)));
        let lens = |s: &Self| (s.lens.clone(), s.lenses.clone(), s.iso_range, s.shutter_range, s.max_zoom, s.manual_exposure, s.manual_wb, s.has_torch);
        [
            ("exposure", exposure(self) != exposure(before)),
            ("wb", wb(self) != wb(before)),
            ("focus", focus(self) != focus(before)),
            ("zoom", self.zoom != before.zoom),
            ("lens", lens(self) != lens(before)),
            ("options", (self.stabilization, self.anti_flicker) != (before.stabilization, before.anti_flicker)),
            ("torch", self.torch != before.torch),
        ].into_iter().filter(|(_, changed)| *changed).map(|(group, _)| group).collect()
    }

    /// The label the phone knows a lens by, if it has it.
    pub(super) fn has_lens(&self, id: &str) -> bool {
        self.lenses.iter().any(|(name, _)| name == id)
    }

    pub(super) fn missing(&self) -> Vec<&'static str> {
        let mut missing = vec!["low_light", "black_level_lock", "noise_reduction", "sharpening"];
        for (name, there) in [
            ("exposure", self.exposure.is_some()), ("brightness", self.bias.is_some()), ("white_balance", self.wb_locked.is_some()),
            ("focus", self.focus_locked.is_some()), ("stabilization", self.stabilization.is_some()),
            ("anti_flicker", self.anti_flicker.is_some()), ("torch", self.has_torch),
        ] {
            if !there {
                missing.push(name);
            }
        }
        missing
    }

    fn camera(&self, name: &str, factor: Option<f64>) -> Value {
        // "0.5x Ultrawide" for "Ultra Wide (0.5×)": the tiles show a number apart from the words
        let words = clean_name(name.split(" (").next().unwrap_or(name)).replace("Ultra Wide", "Ultrawide");
        let shown = factor.map_or_else(|| clean_name(name), |f| format!("{}x {words}", (f * 10.0).round() / 10.0));
        let ((iso_min, iso_max), (shutter_min, shutter_max)) = (self.iso_range.unwrap_or((50, 6400)), self.shutter_range.unwrap_or((100_000, 1_000_000_000)));
        let steps = self.bias.map_or(EV_STEPS, |b| b.abs().max(EV_STEPS));
        let sizes: Vec<Value> = self.format.sizes.iter().map(|s| json!({"width": s.width, "height": s.height})).collect();
        json!({
            "supportedSizes": sizes,
            "id": name, "logicalId": null, "label": shown, "current": self.lens.as_deref() == Some(name), "hwLevel": "",
            "isoMin": iso_min, "isoMax": iso_max, "shutterMinNs": shutter_min, "shutterMaxNs": shutter_max,
            "aeCompMin": -steps, "aeCompMax": steps, "aeCompStep": EV_STEP,
            "supportsManualSensor": self.manual_exposure, "supportsAeLock": false,
            "supportsManualWB": self.manual_wb, "supportsAwbLock": false,
            "supportsManualFocus": self.lens_position.is_some(), "supportsAfLock": false, "minFocusDistance": NEAR,
            "supportsFlash": self.has_torch, "hasOis": self.stabilization.is_some(),
            "zoomRatioMax": self.max_zoom, "cropZoomMax": 1.0,
        })
    }

    pub(super) fn to_state(&self) -> Value {
        let mut cameras: Vec<Value> = self.lenses.iter().map(|(name, factor)| self.camera(name, *factor)).collect();
        // The card reads what the camera can do from the current lens, so a phone that doesn't name its lenses has one
        if !self.lens.as_deref().is_some_and(|lens| self.has_lens(lens)) {
            let mut only = self.camera(self.lens.as_deref().unwrap_or("Camera"), None);
            only["current"] = true.into();
            cameras.insert(0, only);
        }
        let exposure = self.exposure.clone().unwrap_or_default();
        let focus = self.lens_position.map_or(0.0, |p| (1.0 - p) * NEAR);
        let manual_focus = self.focus_locked == Some(true);
        let mut state = json!({
            MISSING_CONTROLS: self.missing(),
            "cameras": cameras, "codecs": ["h264"], "codec": "h264",
            "auto": !(exposure.iso_manual || exposure.shutter_manual),
            "exposure_half": match (exposure.iso_manual, exposure.shutter_manual) { (true, false) => "iso", (false, true) => "shutter", _ => "" },
            "exposure_halves": self.halves,
            "iso": exposure.iso.filter(|_| exposure.iso_manual), "shutter_ns": exposure.shutter_ns.filter(|_| exposure.shutter_manual),
            "frame_iso": exposure.iso, "frame_shutter_ns": exposure.shutter_ns,
            "wb_manual": self.wb_locked == Some(true), "wb_mode": if self.wb_locked == Some(true) { "kelvin" } else { "auto" },
            "focus_mode": if manual_focus { "manual" } else { "continuous" },
            "focus_distance": if manual_focus { focus } else { 0.0 }, "lens_focus": focus,
            "ae_comp": self.bias.unwrap_or(0), "ois": self.stabilization.is_some_and(|mode| mode != "off"),
            "nr_mode": 1, "edge_mode": 1, "black_level_lock": false, "torch": self.torch,
            "zoom_ratio": self.zoom.unwrap_or(1.0),
        });
        // Older apps have no point to click, and they are the ones without `lock`
        if self.manual_wb && self.locks {
            state["wb_point"] = true.into();
        }
        if let Some(k) = self.kelvin.filter(|_| self.wb_locked == Some(true)) {
            (state["wb_kelvin"], state["wb_tint"]) = (k.into(), self.tint.into());
        }
        for (key, value) in [("stabilization", self.stabilization), ("anti_flicker", self.anti_flicker)] {
            if let Some(value) = value {
                state[key] = value.into();
            }
        }
        if let Some(battery) = self.battery {
            state["battery"] = battery.into();
        }
        if !self.mics.list.is_empty() {
            state["mics"] = self.mics.list.iter().map(|(id, name)| json!({"id": id, "name": name})).collect();
            state["mic"] = self.mics.current.clone().into();
        }
        let format = &self.format;
        if format.offers_any() {
            // The phone runs at what it runs at: nothing is sent to it until someone picks
            state["own_format"] = true.into();
            state["frame_rates"] = json!(format.rates);
            if let Some((w, h)) = format.size {
                (state["stream_width"], state["stream_height"]) = (w.into(), h.into());
            }
            if let Some(fps) = format.fps {
                state["stream_fps"] = fps.into();
            }
            if let Some(quality) = format.quality {
                state["phone_quality"] = quality.into();
            }
        }
        state
    }
}
