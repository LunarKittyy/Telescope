//! The Transforms plugin: zoom, pan, flip, rotate and stretch the picture, and lens correction. The card keeps the manual
//! view and hands it to the window (host.set_view); the window's view step does the pixels (core::view_step) and shares the zoom
//! with the phone. What the card knows about the phone's lenses comes from the view_status events and the phone's state.

use telescope_core::i18n::Fields;
use crate::shared::{number_in, with_props, Paired};
use serde_json::{json, Map, Value};
use telescope_core::actions::{self, Choice, SliderSpec};
use telescope_core::event::Event;
use telescope_core::host::{Host, ViewChange};
use telescope_core::i18n::{n_, number, percent, tr, tr_ctx};
use telescope_core::lens::{lens_name, lens_label};
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, StreamInfo, StreamsBehind};
use telescope_core::py;
use telescope_core::settings::SettingSpec;
use telescope_core::time::monotonic_ns;
use telescope_core::ui::{ActionSpec, CardSpec, SlintSource, UiEvent, UiSpec};
use telescope_core::view::{self, lens_step, pan_for, shown_to_view, window, window_centre, zoom_detent, Geometry, PhoneZoomCaps, ViewStatus, ROTATIONS};

pub const NAME: &str = "transforms";
const UI: &str = concat!(include_str!("../ui/parts.slint"), "\n", include_str!("../ui/transforms.slint"));

/// Rotation's segments, by the names saved settings and the shortcut use.
const ROTATION_SEGMENTS: [(&str, &str); 4] = [("None", "0\u{b0}"), ("90 CW", "90\u{b0}"), ("180", "180\u{b0}"), ("90 CCW", "270\u{b0}")];
/// Auto-rotate's choices by the names saved settings use, in the card's order. "Flip upside down" is the default and isn't saved.
const AUTO_ROTATES: [&str; 3] = ["Off", "Flip upside down", "Any way"];
const AUTO_ROTATE_DEFAULT: usize = 1;
/// A preview drag sticks at the centre within this much of the frame, on each axis.
const PAN_SNAP: f64 = 0.02;
/// Width and Height, in percent of the picture's own shape.
const STRETCH_RANGE: (i32, i32) = (50, 200);
/// Lens correction, in percent: below 0 straightens a long lens, above 0 a wide one.
const LENS_RANGE: (i32, i32) = (-100, 100);
/// How long the phone gets to take a new ratio before the dot says it didn't.
const LENS_SETTLE_S: f64 = 2.0;
/// The pan sliders' steps either way.
const PAN_STEPS: f64 = 200.0;
const DEFAULT_MAX_ZOOM: i32 = 10;
const T_SETTLE: &str = "settle";

const RESET_TIP: &str = n_("Set flip, rotation, zoom, pan, stretch and lens correction back to default.");
const PAN_TIP: &str = n_("Drag to move. Double-click to centre.");
const STRETCH_TIPS: [&str; 2] = [n_("Stretch or squeeze the picture horizontally."), n_("Stretch or squeeze the picture vertically.")];
const LENS_TIP: &str = n_("Straighten the curved lines of a wide lens (right) or a long lens (left). The edges get cropped or pulled in to fill the empty corners.");

/// A hand-edited or damaged config value becomes the default instead of breaking every frame.
fn number_of(value: Option<&Value>, default: f64, lo: f64, hi: f64) -> f64 {
    match value.and_then(py::float) {
        Some(v) if v.is_finite() => v.clamp(lo, hi),
        _ => default,
    }
}

fn now_s() -> f64 {
    monotonic_ns() as f64 / 1e9
}

/// What the lens dot shows: (level, hover text). Level "" is nothing worth saying, so no dot; "on" the phone is on a longer
/// lens; "off" it isn't on the lens this zoom would get.
///
/// live, default and tele are lens names: the one streaming now, the one used unzoomed, and the last longer lens seen live.
/// "Switched" goes by what the phone reports, not by what it was asked for. `settled` is whether the ratio sent last has had
/// time to take, so a normal switch doesn't count as the phone refusing.
pub fn lens_note(zoom: f64, sent_ratio: f64, caps: Option<&PhoneZoomCaps>, live: &str, default: &str, tele: &str, settled: bool) -> (&'static str, String) {
    let mut lines: Vec<String> = Vec::new();
    let mut level = "";
    if !live.is_empty() && !default.is_empty() && live != default {
        lines.push(tr("Switched to {lens}").field("lens", lens_name(live)));
        level = "on";
    }
    if let Some(caps) = caps.filter(|c| !c.lens_zooms.is_empty()) {
        let centred = caps.lens_zooms.iter().copied().filter(|l| zoom >= *l).fold(1.0, f64::max);
        let tele_name = || if tele.is_empty() { tr("the telephoto") } else { lens_name(tele) };
        if centred > sent_ratio + 1e-3 {
            let live_name = if live.is_empty() { tr("the main camera") } else { lens_name(live) };
            lines.push(tr("Panned past what {tele} can see ({live} is used). Pan back to switch again.").field("tele", tele_name()).field("live", &live_name));
            level = "off";
        } else if sent_ratio > 1.0 + 1e-3 && settled && !live.is_empty() && live == default {
            lines.push(tr("The phone is still using {live}, probably because the scene is too dark or too close for {tele}.")
                .field("live", lens_name(live)).field("tele", tele_name()));
            level = "off";
        }
    }
    if !lines.is_empty() {
        lines.push(tr("The picture can wobble for a moment during the switch."));
    }
    (level, lines.join("\n"))
}

/// How the phone is held and which camera is looking: the turn to the picture's up comes from these alone.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Held {
    /// Degrees clockwise the phone is turned from upright.
    degrees: i32,
    /// The camera looks at the person: it sees the scene the other way round from a back one, so a turn of the phone turns its picture the opposite way.
    front: bool,
    /// Degrees clockwise the camera's picture is turned from upright with the phone held upright.
    sensor: i32,
}

impl Held {
    /// Current camera and hold from a phone state, or None for an external camera whose mounting isn't tied to the phone.
    fn read(degrees: i32, state: &Value) -> Option<Held> {
        let current = state.get("cameras").and_then(Value::as_array).and_then(|all| all.iter().find(|c| c.get("current") == Some(&Value::Bool(true))));
        let facing = current.and_then(|c| c.get("facing")).and_then(Value::as_str);
        if facing == Some("external") {
            return None;
        }
        let front = facing == Some("front");
        let sensor = current.and_then(|c| c.get("sensorOrientation")).and_then(Value::as_i64).map_or(0, |s| (s as i32).rem_euclid(360));
        Some(Held { degrees, front, sensor })
    }
}

/// The turn in degrees clockwise that makes the phone's picture upright as it is held now (up is where gravity points). Off asks for none,
/// "Flip upside down" only for a half turn and "Any way" for whatever it takes.
fn auto_turn(mode: usize, held: Held) -> i32 {
    let turn = (held.sensor + if held.front { -held.degrees } else { held.degrees }).rem_euclid(360);
    match mode {
        1 if turn != 180 => 0,
        0 => 0,
        _ => turn,
    }
}

/// A rotation with the auto-rotate turn on top, as the window turns the picture.
fn turned(rotation: Option<i32>, turn: i32) -> Option<i32> {
    match (rotation.unwrap_or(0) + turn).rem_euclid(360) {
        0 => None,
        r => Some(r),
    }
}

#[derive(Clone)]
pub struct TransformsPlugin {
    flip_h: bool,
    flip_v: bool,
    rotation: Option<i32>,
    /// Which AUTO_ROTATES choice follows the phone being turned.
    auto_rotate: usize,
    /// A paired phone is picked: only Telescope's app says how the phone is held.
    phone_picked: bool,
    /// How the phone is held now and the turn the picture has for it (not the person's own rotation, never saved).
    phone_held: Option<Held>,
    auto_turn: i32,
    zoom: f64,
    pan_x: f64,
    pan_y: f64,
    stretch_x: f64,
    stretch_y: f64,
    /// The sliders' own values, which the settings are read back from: zoom in hundredths, pan in 200ths, stretch in percent.
    zoom_steps: i32,
    max_zoom_steps: i32,
    pan_steps: [i32; 2],
    stretch_steps: [i32; 2],
    /// Lens correction in percent (the slider's own value).
    lens_steps: i32,
    status: ViewStatus,
    /// What moves zoom and pan instead of this card ("" = nobody).
    taken_by: String,
    /// The user's zoom and whether it is on the family scale, kept while showing the phone's zoom.
    person_zoom: Option<(f64, bool)>,
    /// The saved zoom as it was before the last switch in or out of Auto, for the phone framing adopted right after it.
    zoom_before_scale: Option<(f64, bool)>,
    /// The user's pan (x, y, steps), kept while showing the phone's pan.
    person_pan: Option<(f64, f64, [i32; 2])>,
    /// Saved Auto zoom waiting for the phone's lens range.
    deferred_family_zoom: Option<f64>,
    /// A preset's zoom, for whichever lens a switch from this computer lands on, until the zoom is changed another way.
    landing: Option<f64>,
    /// The tooltip's first line: where the zoom happens (from the last split).
    zoom_where: String,
    /// The lens a multi-lens camera streams from right now, as the lens picker names it.
    live_lens: String,
    /// The lens it streams from unzoomed (seen live while the ratio was 1).
    default_lens: String,
    /// The last longer lens seen live, to name it once it's out of view.
    tele_lens: String,
    snaps: Vec<i32>,
    /// A stream's url while one is open (what ctrl was).
    stream: Option<String>,
    /// StreamInfo::session of that stream.
    session: Option<u64>,
    behind: StreamsBehind<(String, String, String)>,
    /// How each stream the panels moved away from was held when it started and when last heard, for coming back to it.
    held_behind: StreamsBehind<Option<Held>>,
    /// A preview drag's pan before the centre snap (see view_dragged).
    raw_pan: Option<(f64, f64)>,
    /// The scroll wheel's zoom, finer than the slider's 0.01 steps (trackpads).
    wheel_zoom: f64,
    paired: Paired,
    /// set_config has no host: the window hears the settings with the next hook that has one.
    pending_view: bool,
    held: [Option<bool>; 2],
    /// The map shape the card was last given, to tell when the frame's shape has moved.
    map_aspect_sent: std::cell::Cell<f64>,
}

impl Default for TransformsPlugin {
    fn default() -> Self {
        TransformsPlugin::new()
    }
}

impl TransformsPlugin {
    pub fn new() -> TransformsPlugin {
        TransformsPlugin {
            flip_h: false,
            flip_v: false,
            rotation: None,
            auto_rotate: AUTO_ROTATE_DEFAULT,
            phone_picked: true,
            phone_held: None,
            auto_turn: 0,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            stretch_x: 1.0,
            stretch_y: 1.0,
            zoom_steps: 100,
            max_zoom_steps: DEFAULT_MAX_ZOOM * 100,
            pan_steps: [0, 0],
            stretch_steps: [100, 100],
            lens_steps: 0,
            status: ViewStatus::default(),
            taken_by: String::new(),
            person_zoom: None,
            zoom_before_scale: None,
            deferred_family_zoom: None,
            landing: None,
            person_pan: None,
            zoom_where: String::new(),
            live_lens: String::new(),
            default_lens: String::new(),
            tele_lens: String::new(),
            snaps: Vec::new(),
            stream: None,
            session: None,
            behind: StreamsBehind::default(),
            held_behind: StreamsBehind::default(),
            raw_pan: None,
            wheel_zoom: 1.0,
            paired: Paired::default(),
            pending_view: false,
            held: [None; 2],
            map_aspect_sent: std::cell::Cell::new(0.0),
        }
    }

    pub fn zoom(&self) -> f64 {
        self.zoom
    }

    pub fn pan(&self) -> (f64, f64) {
        (self.pan_x, self.pan_y)
    }

    pub fn stretch(&self) -> (f64, f64) {
        (self.stretch_x, self.stretch_y)
    }

    /// Lens correction, -1 to 1.
    pub fn distortion(&self) -> f64 {
        self.lens_steps as f64 / 100.0
    }

    pub fn rotation(&self) -> Option<i32> {
        self.rotation
    }

    pub fn flips(&self) -> (bool, bool) {
        (self.flip_h, self.flip_v)
    }

    fn zoom_base(&self) -> f64 {
        self.status.zoom_base.max(0.1)
    }

    fn zoom_min_steps(&self) -> i32 {
        (self.status.zoom_min.max(0.1) * 100.0).round() as i32
    }

    fn zoom_default_steps(&self) -> i32 {
        if self.status.zoom_auto { 100 } else { (self.zoom_base() * 100.0).round() as i32 }
    }

    fn zoom_max_steps_effective(&self) -> i32 {
        self.max_zoom_steps.max(self.zoom_min_steps()).max((self.zoom_base() * 200.0).ceil() as i32).min(3000)
    }

    /// The zoom as asked, held to what the card allows; only the slider rounds it to hundredths.
    fn set_zoom(&mut self, zoom: f64) {
        let (min, max) = (self.zoom_min_steps(), self.zoom_max_steps_effective());
        self.zoom = zoom.clamp(min as f64 / 100.0, max as f64 / 100.0);
        self.zoom_steps = (self.zoom * 100.0).round_ties_even() as i32;
    }

    fn local_zoom(&self) -> f64 {
        (self.zoom / self.zoom_base()).max(1.0)
    }

    fn config_zoom(&self) -> (f64, bool) {
        if let Some(zoom) = self.deferred_family_zoom {
            (zoom, true)
        } else if self.status.zoom_auto {
            (self.zoom, true)
        } else {
            (self.local_zoom(), false)
        }
    }

    fn display_zoom(&self, zoom: f64, family: bool) -> f64 {
        if family { zoom } else { zoom * self.zoom_base() }
    }

    fn geometry(&self) -> Geometry {
        Geometry { zoom: self.local_zoom(), pan_x: self.pan_x, pan_y: self.pan_y, flip_h: self.flip_h, flip_v: self.flip_v, rotation: self.view_rotation(),
                   stretch_x: self.stretch_x, stretch_y: self.stretch_y, distortion: self.distortion() }
    }

    /// The rotation the picture has: the person's own with the phone's turn on top.
    fn view_rotation(&self) -> Option<i32> {
        turned(self.rotation, self.auto_turn)
    }

    fn free(&self) -> bool {
        self.taken_by.is_empty()
    }

    /// Who moves the zoom and pan, which the card says while it's out of the person's hands.
    fn taken_text(&self) -> Option<String> {
        (!self.free()).then(|| tr("{owner} is moving the zoom and pan").field("owner", tr(&self.taken_by)))
    }

    fn pan_active(&self) -> bool {
        self.free() && self.local_zoom() > 1.001
    }

    // ── What goes to the window ───────────────────────────────────────

    fn manual_view(&self) -> ViewChange {
        ViewChange {
            zoom: Some(self.local_zoom() as f32),
            family_zoom: self.status.zoom_auto.then_some(self.zoom as f32),
            pan_x: Some(self.pan_x as f32),
            pan_y: Some(self.pan_y as f32),
            flip_h: Some(self.flip_h),
            flip_v: Some(self.flip_v),
            rotation: Some(self.view_rotation()),
            stretch_x: Some(self.stretch_x as f32),
            stretch_y: Some(self.stretch_y as f32),
            distortion: Some(self.distortion() as f32),
        }
    }

    fn catch_up(&mut self, host: &mut dyn Host) {
        if self.pending_view {
            self.pending_view = false;
            // Unchanged widgets don't fire, so the window's view hears all of it here, once
            let mut change = self.manual_view();
            if !self.status.streaming {
                change.family_zoom = self.deferred_family_zoom.map(|zoom| zoom as f32);
            } else if self.person_zoom.is_some_and(|(_, family)| !family) {
                // a preset zoom of one lens's picture doesn't pick a lens on the Auto scale
                change.family_zoom = None;
            }
            host.set_view(change);
            self.show_all(host);
        }
    }

    // ── What the card shows ───────────────────────────────────────────

    fn zoom_text(&self) -> String {
        tr("{n}\u{d7}").field("n", number(self.zoom, 1, false))
    }

    fn pan_label(pan: f64) -> String {
        let pct = (pan * 100.0).round_ties_even();
        if pct != 0.0 { percent(pct, 0, true) } else { percent(0.0, 0, false) }
    }

    fn zoom_where_text(&self) -> String {
        let mut text = self.zoom_where.clone();
        if !self.snaps.is_empty() {
            text += &format!("\n{}", tr("Dots mark where the phone switches to another lens"));
        }
        if let Some(taken) = self.taken_text() {
            text = taken;
        }
        text.trim_start_matches('\n').to_string()
    }

    fn lens(&self) -> (&'static str, String) {
        let streaming = self.stream.is_some() && self.status.streaming;
        let settled = now_s() - self.status.sent_ratio_at >= LENS_SETTLE_S;
        lens_note(self.local_zoom(), self.status.sent.map_or(1.0, |s| s.ratio), self.status.caps.as_ref().filter(|_| streaming),
                  if streaming { &self.live_lens } else { "" }, &self.default_lens, &self.tele_lens, settled)
    }

    fn zoom_props(&self) -> Value {
        let (level, note) = self.lens();
        json!({
            "zoom": self.zoom_steps as f64 / 100.0,
            "zoom-min": self.zoom_min_steps() as f64 / 100.0,
            "zoom-default": self.zoom_default_steps() as f64 / 100.0,
            "local-zoom": self.local_zoom(),
            "zoom-max": self.zoom_max_steps_effective() as f64 / 100.0,
            "zoom-marks": self.snaps.iter().map(|s| *s as f64 / 100.0).collect::<Vec<_>>(),
            "zoom-free": self.free(),
            "zoom-text": self.zoom_text(),
            "zoom-tip": self.zoom_where_text(),
            "dot-level": level,
            "dot-tip": note,
        })
    }

    /// The longer lenses' boxes on the pan map: `view::lens_boxes` (as the preview) with nothing zoomed, flipped or turned.
    fn lens_outlines(&self) -> Value {
        let streaming = self.stream.is_some() && self.status.streaming;
        let caps = self.status.caps.as_ref().filter(|_| streaming);
        let boxes = view::lens_boxes(caps, &Geometry::default());
        json!(boxes.into_iter().map(|(_, x0, y0, x1, y1)| json!({"x0": x0, "y0": y0, "x1": x1, "y1": y1})).collect::<Vec<_>>())
    }

    fn show_lens_outlines(&self, host: &mut dyn Host) {
        self.show(host, &json!({"lens-outlines": self.lens_outlines()}));
    }

    fn pan_props(&self) -> Value {
        json!({
            "pan-x": self.pan_x,
            "pan-y": self.pan_y,
            "pan-enabled": self.pan_active(),
        })
    }

    /// The map's shape follows the frame the window shows.
    fn show_map_aspect(&self, host: &mut dyn Host) {
        let aspect = self.map_aspect(host);
        self.map_aspect_sent.set(aspect);
        self.show(host, &json!({"map-aspect": aspect}));
    }

    /// The first frame (or a new size) arrives after the stream starts, so the shape is looked at again when the frames have moved it.
    fn follow_map_aspect(&self, host: &mut dyn Host) {
        if (self.map_aspect(host) - self.map_aspect_sent.get()).abs() > 1e-6 {
            self.show_map_aspect(host);
        }
    }

    /// The map's shape: width over height of the phone's frame, as the window shows it.
    fn map_aspect(&self, host: &dyn Host) -> f64 {
        let shown = host.view_aspect() as f64;
        if shown <= 0.0 {
            return 16.0 / 9.0;
        }
        if matches!(self.view_rotation(), Some(90 | 270)) { 1.0 / shown } else { shown }
    }

    fn stretch_props(&self) -> Value {
        json!({
            "stretch-x": self.stretch_steps[0],
            "stretch-y": self.stretch_steps[1],
            "stretch-x-text": percent(self.stretch_steps[0] as f64, 0, false),
            "stretch-y-text": percent(self.stretch_steps[1] as f64, 0, false),
        })
    }

    fn lens_props(&self) -> Value {
        json!({"distortion": self.lens_steps, "distortion-text": percent(self.lens_steps as f64, 0, self.lens_steps != 0)})
    }

    fn rotation_index(&self) -> usize {
        ROTATIONS.iter().position(|(_, r)| *r == self.rotation).unwrap_or(0)
    }

    fn flip_props(&self) -> Value {
        json!({"flips": [self.flip_h, self.flip_v], "rotation": self.rotation_index(), "auto-rotate": self.auto_rotate, "phone-picked": self.phone_picked})
    }

    fn fixed_props() -> Value {
        let add = |action: &str| tr("Add shortcut for {action}…").field("action", tr(action));
        json!({"reset-help": tr(RESET_TIP), "pan-tip": tr(PAN_TIP), "pan-add-x": add("Pan left/right"), "pan-add-y": add("Pan up/down"),
               "stretch-tips": STRETCH_TIPS.iter().map(|t| tr(t)).collect::<Vec<_>>(), "distortion-tip": tr(LENS_TIP)})
    }

    fn all_props(&self) -> Value {
        let mut all = Map::new();
        for part in [self.flip_props(), self.zoom_props(), self.pan_props(), self.stretch_props(), json!({"lens-outlines": self.lens_outlines()}), self.lens_props()] {
            if let Value::Object(m) = part {
                all.extend(m);
            }
        }
        all.insert("active".into(), json!(self.paired.on()));
        Value::Object(all)
    }

    fn show(&self, host: &mut dyn Host, props: &Value) {
        host.set_ui_props("card", props);
    }

    fn show_all(&self, host: &mut dyn Host) {
        self.show(host, &self.all_props());
        self.show_map_aspect(host);
    }

    fn show_zoom_where(&self, host: &mut dyn Host) {
        self.show(host, &self.zoom_props());
    }

    // ── Handlers ──────────────────────────────────────────────────────

    fn on_flip(&mut self, host: &mut dyn Host, which: usize, on: bool) {
        if which == 0 { self.flip_h = on } else { self.flip_v = on }
        host.set_view(ViewChange { flip_h: Some(self.flip_h), flip_v: Some(self.flip_v), ..Default::default() });
        host.schedule_save();
        self.show(host, &self.flip_props());
    }

    fn on_rotate(&mut self, host: &mut dyn Host, index: usize) {
        self.rotation = ROTATIONS.get(index).and_then(|(_, r)| *r);
        host.set_view(ViewChange { rotation: Some(self.view_rotation()), ..Default::default() });
        host.schedule_save();
        self.show(host, &self.flip_props());
        self.follow_map_aspect(host);
    }

    fn on_auto_rotate(&mut self, host: &mut dyn Host, index: usize) {
        self.auto_rotate = index.min(AUTO_ROTATES.len() - 1);
        host.schedule_save();
        self.show(host, &self.flip_props());
        self.follow_held(host);
    }

    /// The phone's state says how it is held: the picture turns upright with it as far as the choice allows.
    fn take_held(&mut self, host: &mut dyn Host, state: &Value) {
        let Some(held) = state.get("orientation").and_then(Value::as_f64) else { return };
        self.phone_held = Held::read(((held / 90.0).round() as i32 * 90).rem_euclid(360), state);
        self.follow_held(host);
    }

    fn wanted_turn(&self) -> i32 {
        self.phone_held.map_or(0, |held| auto_turn(self.auto_rotate, held))
    }

    fn follow_held(&mut self, host: &mut dyn Host) {
        self.set_auto_turn(host, self.wanted_turn());
    }

    fn set_auto_turn(&mut self, host: &mut dyn Host, turn: i32) {
        if turn == self.auto_turn {
            return;
        }
        self.auto_turn = turn;
        host.set_view(ViewChange { rotation: Some(self.view_rotation()), ..Default::default() });
        self.follow_map_aspect(host);
    }

    /// A different stream is the one shown, or none: how its phone is held is read afresh.
    fn forget_held(&mut self, host: &mut dyn Host) {
        self.phone_held = None;
        self.set_auto_turn(host, 0);
    }

    /// The zoom slider moved to this many hundredths on the family scale.
    fn on_zoom_changed(&mut self, host: &mut dyn Host, steps: i32) {
        self.zoom_to(host, steps, false);
    }

    /// The zoom moved; `with_pan` when the pan was set along with it (a scroll keeps the point under the mouse).
    fn zoom_to(&mut self, host: &mut dyn Host, steps: i32, with_pan: bool) {
        let steps = steps.clamp(self.zoom_min_steps(), self.zoom_max_steps_effective());
        self.zoom_steps = steps;
        self.zoom = steps as f64 / 100.0;
        let flat = self.local_zoom() <= 1.001;
        if flat {
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        }
        self.framing_changed(host, false, true, with_pan || flat);
    }

    fn on_stretch_changed(&mut self, host: &mut dyn Host) {
        self.stretch_x = self.stretch_steps[0] as f64 / 100.0;
        self.stretch_y = self.stretch_steps[1] as f64 / 100.0;
        host.set_view(ViewChange { stretch_x: Some(self.stretch_x as f32), stretch_y: Some(self.stretch_y as f32), ..Default::default() });
        host.schedule_save();
        self.show(host, &self.stretch_props());
    }

    fn on_lens_changed(&mut self, host: &mut dyn Host) {
        host.set_view(ViewChange { distortion: Some(self.distortion() as f32), ..Default::default() });
        host.schedule_save();
        self.show(host, &self.lens_props());
    }

    /// The pan sliders' values, as the card reads them back (the pad hands it values and the sliders quantise).
    fn on_pan_changed(&mut self, host: &mut dyn Host) {
        self.pan_x = self.pan_steps[0] as f64 / PAN_STEPS;
        self.pan_y = self.pan_steps[1] as f64 / PAN_STEPS;
        self.framing_changed(host, false, false, true);
    }

    /// The sliders follow a pan: whole steps towards zero, as int() does.
    fn follow_pan(&mut self) {
        self.pan_steps = [(self.pan_x * PAN_STEPS).trunc() as i32, (self.pan_y * PAN_STEPS).trunc() as i32];
    }

    fn on_pan_pad(&mut self, host: &mut dyn Host, x: f64, y: f64) {
        let (x, y) = (x.clamp(-1.0, 1.0), y.clamp(-1.0, 1.0));
        self.pan_steps = [(x * PAN_STEPS).trunc() as i32, (y * PAN_STEPS).trunc() as i32];
        self.on_pan_changed(host);
    }

    /// The map's crop was moved so its middle is at (cx, cy) of the frame: the pan that puts the window there.
    fn on_map_moved(&mut self, host: &mut dyn Host, cx: f64, cy: f64) {
        let lz = self.local_zoom();
        self.on_pan_pad(host, pan_for(cx, lz), pan_for(cy, lz));
    }

    /// Zoom or pan changed (`zoom` and `pan` say which the person moved): the sliders follow and the window's view moves (the phone hears,
    /// the lens boxes move). What the person didn't move stays what is saved, even where the phone's own framing is shown.
    fn framing_changed(&mut self, host: &mut dyn Host, keep_raw: bool, zoom: bool, pan: bool) {
        if zoom {
            self.person_zoom = None;
            self.zoom_before_scale = None;
            self.deferred_family_zoom = None;
            self.landing = None;
        }
        if pan {
            self.person_pan = None;
        }
        if !keep_raw {
            // moved some other way: a drag starts from where the picture is
            self.raw_pan = None;
        }
        self.follow_pan();
        host.set_view(ViewChange {
            zoom: Some(self.local_zoom() as f32),
            family_zoom: self.status.zoom_auto.then_some(self.zoom as f32),
            pan_x: Some(self.pan_x as f32),
            pan_y: Some(self.pan_y as f32),
            ..Default::default()
        });
        self.show_all_framing(host);
        host.schedule_save();
    }

    fn show_all_framing(&mut self, host: &mut dyn Host) {
        self.show(host, &self.zoom_props());
        self.show(host, &self.pan_props());
    }

    fn reset_all(&mut self, host: &mut dyn Host) {
        self.person_zoom = None;
        self.zoom_before_scale = None;
        self.deferred_family_zoom = None;
        self.landing = None;
        self.person_pan = None;
        self.flip_h = false;
        self.flip_v = false;
        self.rotation = None;
        self.auto_rotate = AUTO_ROTATE_DEFAULT;
        self.auto_turn = self.wanted_turn();
        self.zoom_steps = self.zoom_default_steps();
        self.zoom = self.zoom_steps as f64 / 100.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.pan_steps = [0, 0];
        self.stretch_steps = [100, 100];
        self.stretch_x = 1.0;
        self.stretch_y = 1.0;
        self.lens_steps = 0;
        self.raw_pan = None;
        host.set_view(self.manual_view());
        host.schedule_save();
        self.show_all(host);
    }

    /// The preview was dragged by (du, dv) of the frame as shown: the picture follows the mouse.
    fn view_dragged(&mut self, host: &mut dyn Host, du: f64, dv: f64) {
        let lz = self.local_zoom();
        if lz <= 1.001 || !self.taken_by.is_empty() {
            return;
        }
        // Where the drag alone would put the pan; what's shown sticks at the centre near it (PAN_SNAP), and dragging on
        // past that lets go without a jump, since this keeps counting underneath.
        let (raw_x, raw_y) = self.raw_pan.unwrap_or((self.pan_x, self.pan_y));
        let g = Geometry { pan_x: raw_x, pan_y: raw_y, ..self.geometry() };
        let (x0, y0) = shown_to_view(0.5, 0.5, &g);
        let (x1, y1) = shown_to_view(0.5 + du, 0.5 + dv, &g);
        let raw_x = pan_for(window_centre(lz, raw_x) - (x1 - x0), lz);
        let raw_y = pan_for(window_centre(lz, raw_y) - (y1 - y0), lz);
        // a pan of 1, in frames as shown
        let off_centre = (lz - 1.0) / 2.0;
        self.pan_x = if raw_x.abs() * off_centre <= PAN_SNAP { 0.0 } else { raw_x };
        self.pan_y = if raw_y.abs() * off_centre <= PAN_SNAP { 0.0 } else { raw_y };
        self.framing_changed(host, true, false, true);
        self.raw_pan = Some((raw_x, raw_y));
    }

    /// Zoom by `factor`, keeping the point under the mouse ((u, v) of the frame as shown) where it is.
    fn view_scrolled(&mut self, host: &mut dyn Host, factor: f64, u: f64, v: f64) {
        if !self.taken_by.is_empty() {
            return;
        }
        let old = self.zoom_steps;
        if (self.wheel_zoom * 100.0 - old as f64).abs() >= 1.0 {
            // moved some other way since the last scroll
            self.wheel_zoom = old as f64 / 100.0;
        }
        let min_z = self.zoom_min_steps() as f64 / 100.0;
        let max_z = self.zoom_max_steps_effective() as f64 / 100.0;
        let target = (self.wheel_zoom * factor).clamp(min_z, max_z);
        let rounded = (target * 100.0).round_ties_even() as i32;
        let new = zoom_detent(old, rounded, &self.snaps);
        self.wheel_zoom = if new != rounded { new as f64 / 100.0 } else { target };
        if new == old {
            return;
        }
        // Where the point sits inside the window stays the same, so it stays under the mouse.
        let (px, py) = shown_to_view(u, v, &self.geometry());
        let old_lz = self.local_zoom();
        let ((x0, w), (y0, h)) = (window(old_lz, self.pan_x), window(old_lz, self.pan_y));
        let new_lz = (new as f64 / 100.0 / self.zoom_base()).max(1.0);
        let size = 1.0 / new_lz;
        self.pan_x = pan_for(px - (px - x0) / w * size + size / 2.0, new_lz);
        self.pan_y = pan_for(py - (py - y0) / h * size + size / 2.0, new_lz);
        // the zoom path does the rest, with the pan set above
        self.zoom_to(host, new, true);
    }

    fn view_status(&mut self, host: &mut dyn Host, status: &Value) {
        let status: ViewStatus = serde_json::from_value(status.clone()).unwrap_or_default();
        if !status.streaming && self.status.zoom_auto {
            let (zoom, family) = self.person_zoom.unwrap_or_else(|| self.config_zoom());
            if family {
                self.deferred_family_zoom = Some(zoom);
            }
        }
        if status.streaming && status.zoom_auto != self.status.zoom_auto {
            // The phone's framing may be adopted right after this, and the saved zoom is the one on the scale it had until now
            self.zoom_before_scale = Some(self.config_zoom());
        }
        let old = std::mem::replace(&mut self.status, status.clone());
        let restore = if status.zoom_auto { self.deferred_family_zoom.take() } else { None };
        let scale_changed = (status.zoom_base - old.zoom_base).abs() > 1e-4
            || (status.zoom_min - old.zoom_min).abs() > 1e-4
            || status.zoom_auto != old.zoom_auto;
        if status.caps != old.caps || status.zoom_stops != old.zoom_stops {
            if status.caps != old.caps && status.caps.is_some() {
                // another camera: its lenses are learnt afresh
                self.default_lens.clear();
                self.tele_lens.clear();
            }
            // Dragging sticks to them: a lens's own ratio is the sharpest view it has.
            let stops = if !status.zoom_stops.is_empty() {
                status.zoom_stops.as_slice()
            } else {
                status.caps.as_ref().map_or(&[][..], |c| c.lens_zooms.as_slice())
            };
            self.snaps = stops.iter().map(|z| lens_step(*z)).collect();
        }
        if scale_changed || restore.is_some() {
            let old_base = old.zoom_base.max(0.1);
            let new_base = status.zoom_base.max(0.1);
            let moved = !status.zoom_auto && (new_base - old_base).abs() > 1e-4;
            if moved && status.from_phone {
                self.landing = None;
            }
            let landing = self.landing.filter(|_| moved);
            let rescaled = if let Some(zoom) = restore {
                zoom
            } else if let Some(zoom) = landing {
                zoom * new_base
            } else if moved {
                self.zoom / old_base * new_base
            } else {
                self.zoom
            };
            self.set_zoom(rescaled);
            if landing.is_some() {
                self.person_zoom = Some((self.local_zoom(), false));
            }
            // The view carries the crop of the lens before. A switch from here that lands past Max zoom is cut in the picture too
            if landing.is_some() || (moved && !status.from_phone && rescaled > self.zoom + 1e-6) {
                host.set_view(self.manual_view());
            }
            if restore.is_some() {
                self.person_zoom = None;
                if let Some((x, y, steps)) = self.person_pan.take() {
                    (self.pan_x, self.pan_y, self.pan_steps) = (x, y, steps);
                }
                self.raw_pan = None;
                host.set_view(self.manual_view());
            }
            host.refresh_actions();
            self.show_all_framing(host);
        }
        if status.sent_ratio_at != old.sent_ratio_at {
            // Checks the dot again once a new ratio had time to take, in case no phone state comes in between
            host.schedule(((LENS_SETTLE_S * 1000.0) as u64) + 100, T_SETTLE);
        }
        let was = (old.streaming, old.caps.as_ref().map(|c| c.lens_zooms.clone()));
        if was != (status.streaming, status.caps.as_ref().map(|c| c.lens_zooms.clone())) {
            self.show_lens_outlines(host);
        }
        self.zoom_where = if status.sent.is_none() {
            if status.streaming { tr("Zoomed on this computer since this lens can't zoom") } else { tr("Zoomed on this computer") }
        } else if status.desktop_zoom > 1.0 {
            tr("Zoomed on the phone's sensor as far as this lens allows, the rest on this computer")
        } else {
            tr("Zoomed on the phone's sensor")
        };
        self.show_zoom_where(host);
    }

    /// A lens picked by hand starts unzoomed, so that's what gets saved; the window's view says where the card goes (view_adopted).
    fn lens_picked(&mut self, host: &mut dyn Host) {
        self.set_zoom(self.zoom_base());
        self.person_zoom = Some((1.0, false));
        self.person_pan = Some((0.0, 0.0, [0, 0]));
        self.zoom_before_scale = None;
        self.deferred_family_zoom = None;
        self.landing = None;
        host.schedule_save();
    }

    /// The phone was zoomed on the phone: the card shows where the framing is now, and what gets saved stays what the person set.
    fn view_adopted(&mut self, host: &mut dyn Host, zoom: f64, pan_x: f64, pan_y: f64) {
        self.landing = None;
        let saved_zoom = self.zoom_before_scale.take().unwrap_or_else(|| self.config_zoom());
        self.person_zoom.get_or_insert(saved_zoom);
        self.person_pan.get_or_insert((self.pan_x, self.pan_y, self.pan_steps));
        let display = zoom * self.zoom_base();
        self.zoom_steps = ((display * 100.0).round() as i32).clamp(self.zoom_min_steps(), self.zoom_max_steps_effective());
        self.zoom = self.zoom_steps as f64 / 100.0;
        (self.pan_x, self.pan_y) = if zoom > 1.001 { (pan_x, pan_y) } else { (0.0, 0.0) };
        self.raw_pan = None;
        self.follow_pan();
        self.show_all_framing(host);
    }

    fn view_taken(&mut self, host: &mut dyn Host, owner: &str) {
        self.taken_by = owner.to_string();
        self.show(host, &self.pan_props());
        self.show_zoom_where(host);
    }

    // ── Which lens the phone is on ────────────────────────────────────

    fn leave_stream(&mut self, host: &mut dyn Host) {
        self.stream = None;
        self.session = None;
        self.live_lens.clear();
        self.show_map_aspect(host);
        self.show_lens_outlines(host);
        self.show_zoom_where(host);
    }
}

impl Plugin for TransformsPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Transforms").into(),
            about: n_("Zoom, pan, flip, rotate and stretch the picture.").into(),
            category: "camera".into(),
            icon: "crop".into(),
            pinned: true,
            in_presets: true,
            device_local: true,
            ..Default::default()
        }
    }

    fn copy(&self, _camera: &str) -> Option<Box<dyn Plugin>> {
        Some(Box::new(self.clone()))
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.show(host, &TransformsPlugin::fixed_props());
        self.show_all(host);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.catch_up(host);
        if let Some(on) = self.paired.hear(event) {
            self.show(host, &json!({"active": on}));
        }
        match event {
            Event::MaxZoomChanged { max_zoom } => {
                self.max_zoom_steps = max_zoom * 100;
                // the Zoom action's range moves with it
                host.refresh_actions();
                if self.deferred_family_zoom.is_none() && self.zoom_steps > self.zoom_max_steps_effective() {
                    self.on_zoom_changed(host, self.zoom_max_steps_effective());
                } else {
                    self.show(host, &self.zoom_props());
                }
            }
            Event::ViewDragged { du, dv } => self.view_dragged(host, *du as f64, *dv as f64),
            Event::ViewScrolled { factor, u, v } => self.view_scrolled(host, *factor as f64, *u as f64, *v as f64),
            Event::ViewStatus { status } => {
                self.view_status(host, status);
                self.follow_map_aspect(host);
            }
            // A new decoded size says so for every kind of source, the phone readings are the older stand-in for a phone's
            Event::PhonePolled { shown, state, .. } => {
                if *shown {
                    self.take_held(host, state);
                }
                self.follow_map_aspect(host);
            }
            Event::PhoneStateUpdated { state } => {
                self.take_held(host, state);
                self.follow_map_aspect(host);
            }
            Event::FrameSizeChanged { .. } | Event::CameraOpened { .. } => self.follow_map_aspect(host),
            Event::ViewAdopted { zoom, pan_x, pan_y } => self.view_adopted(host, f64::from(*zoom), f64::from(*pan_x), f64::from(*pan_y)),
            Event::ViewTaken { owner } => self.view_taken(host, owner),
            Event::SourceSelected { source_id } => {
                self.phone_picked = source_id.is_empty();
                self.show(host, &self.flip_props());
            }
            Event::CameraSwitched { camera } if camera.get(telescope_core::lens::PICKED) == Some(&Value::Bool(true)) => self.lens_picked(host),
            Event::TimerFired { owner, token } if owner == NAME && token == T_SETTLE => {
                self.show_zoom_where(host);
            }
            _ => {}
        }
    }

    fn card(&mut self) -> Option<CardSpec> {
        let props = with_props(TransformsPlugin::fixed_props(), self.all_props());
        Some(CardSpec { ui: UiSpec { source: SlintSource::Text(UI.into()), component: "TransformsCard".into(), props }, region: "left".into() })
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if event.ui != "card" {
            return;
        }
        self.catch_up(host);
        let n = |i: usize| event.args.get(i).and_then(Value::as_f64).unwrap_or(0.0);
        let b = |i: usize| event.args.get(i).and_then(Value::as_bool).unwrap_or(false);
        match event.callback.as_str() {
            "reset-clicked" => self.reset_all(host),
            "flip-toggled" => self.on_flip(host, n(0) as usize, b(1)),
            "rotation-picked" => self.on_rotate(host, n(0) as usize),
            "auto-rotate-picked" => self.on_auto_rotate(host, n(0) as usize),
            "zoom-moved" => {
                if self.free() {
                    self.on_zoom_changed(host, (n(0) * 100.0).round() as i32);
                }
            }
            "map-moved" => {
                if self.pan_active() {
                    self.on_map_moved(host, n(0), n(1));
                }
            }
            "stretch-moved" => {
                let which = (n(0) as usize).min(1);
                self.stretch_steps[which] = (n(1).round() as i32).clamp(STRETCH_RANGE.0, STRETCH_RANGE.1);
                self.on_stretch_changed(host);
            }
            "distortion-moved" => {
                self.lens_steps = (n(0).round() as i32).clamp(LENS_RANGE.0, LENS_RANGE.1);
                self.on_lens_changed(host);
            }
            _ => {}
        }
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let group = tr("Transforms");
        let search = |words: &str| tr_ctx("search", words);
        let rotation_options: Vec<(&str, String)> = ROTATION_SEGMENTS.iter().map(|(v, shown)| (*v, shown.to_string())).collect();
        let zoom_label = tr("Zoom");
        let pan_x_label = tr("Pan left/right");
        let pan_y_label = tr("Pan up/down");
        let width_label = tr("Width");
        let height_label = tr("Height");
        let lens_label = tr("Lens correction");
        let min = self.zoom_min_steps() as f64 / 100.0;
        let max = self.zoom_max_steps_effective() as f64 / 100.0;
        let slider = |id: &str, label: &str, keywords: &str, min: f64, max: f64, step: f64, decimals: usize, suffix: &str, current: f64| {
            let spec = SliderSpec { id, label, group: &group, keywords, minimum: min, maximum: max, step, decimals, suffix, has_default: true };
            actions::slider_action(&spec, current)
        };
        let mut out = vec![
            actions::toggle_action("transforms.flip_horizontal", &tr("Flip horizontal"), &group, &search("mirror"), &[]),
            actions::toggle_action("transforms.flip_vertical", &tr("Flip vertical"), &group, &search("mirror upside down"), &[]),
            actions::choice_action("transforms.rotation", &tr("Rotation"), &group, &search("rotate turn"), &rotation_options),
            slider("transforms.zoom", &zoom_label, &search("crop framing"), min, max, 0.25, 2, "\u{d7}", self.zoom_steps as f64 / 100.0),
            slider("transforms.pan_x", &pan_x_label, &search("framing move"), -100.0, 100.0, 10.0, 0, "%", self.pan_steps[0] as f64 * 0.5),
            slider("transforms.pan_y", &pan_y_label, &search("framing move"), -100.0, 100.0, 10.0, 0, "%", self.pan_steps[1] as f64 * 0.5),
            slider("transforms.stretch_x", &width_label, &search("stretch squish aspect wide"), 50.0, 200.0, 10.0, 0, "%", self.stretch_steps[0] as f64),
            slider("transforms.stretch_y", &height_label, &search("stretch squish aspect tall"), 50.0, 200.0, 10.0, 0, "%", self.stretch_steps[1] as f64),
            slider("transforms.distortion", &lens_label, &search("lens distortion barrel pincushion wide fisheye straighten"), LENS_RANGE.0 as f64, LENS_RANGE.1 as f64, 5.0, 0, "%", self.lens_steps as f64),
        ];
        out.push(ActionSpec { id: "transforms.reset".into(), label: tr("Reset transforms"), group, params: Vec::new(), repeats: false, on_release: false, current: None, keywords: String::new() });
        out
    }

    fn why_not(&mut self, _host: &mut dyn Host, id: &str, _params: &Value) -> Option<String> {
        if !self.paired.on() || !matches!(id, "transforms.zoom" | "transforms.pan_x" | "transforms.pan_y") {
            return self.paired.why();
        }
        self.taken_text().or_else(|| (id != "transforms.zoom" && !self.pan_active()).then(|| tr("Zoom in to use this")))
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        self.catch_up(host);
        if !self.paired.on() {
            return None;
        }
        match id {
            "transforms.flip_horizontal" | "transforms.flip_vertical" => {
                let (which, label) = if id.ends_with("horizontal") { (0, tr("Flip horizontal")) } else { (1, tr("Flip vertical")) };
                let is_on = if which == 0 { self.flip_h } else { self.flip_v };
                let want = actions::toggle_wanted(params, is_on, &mut self.held[which]);
                if want != is_on {
                    self.on_flip(host, which, want);
                }
                Some(actions::toggle_text(&label, want))
            }
            "transforms.rotation" => {
                let options: Vec<Choice> = ROTATION_SEGMENTS.iter().map(|(v, shown)| Choice { value: v, shown, enabled: true }).collect();
                let (said, pick) = actions::choice_target(params, &options, Some(self.rotation_index()), true)?;
                if pick {
                    self.on_rotate(host, said);
                }
                Some(actions::slider_text(&tr("Rotation"), ROTATION_SEGMENTS[said].1))
            }
            "transforms.zoom" => {
                if !self.free() {
                    return None;
                }
                let target = actions::slider_target(params, self.zoom_steps as i64, 0.01, self.zoom_min_steps() as i64, self.zoom_max_steps_effective() as i64, Some(self.zoom_default_steps() as i64))?;
                self.on_zoom_changed(host, target as i32);
                Some(actions::slider_text(&tr("Zoom"), &self.zoom_text()))
            }
            "transforms.pan_x" | "transforms.pan_y" => {
                if !self.pan_active() {
                    return None;
                }
                let which = usize::from(id.ends_with("y"));
                let target = actions::slider_target(params, self.pan_steps[which] as i64, 0.5, -200, 200, Some(0))?;
                self.pan_steps[which] = target as i32;
                self.on_pan_changed(host);
                let (label, pan) = if which == 0 { (tr("Pan left/right"), self.pan_x) } else { (tr("Pan up/down"), self.pan_y) };
                Some(actions::slider_text(&label, &Self::pan_label(pan)))
            }
            "transforms.stretch_x" | "transforms.stretch_y" => {
                let which = usize::from(id.ends_with("y"));
                let target = actions::slider_target(params, self.stretch_steps[which] as i64, 1.0, STRETCH_RANGE.0 as i64, STRETCH_RANGE.1 as i64, Some(100))?;
                self.stretch_steps[which] = target as i32;
                self.on_stretch_changed(host);
                let label = if which == 0 { tr("Width") } else { tr("Height") };
                Some(actions::slider_text(&label, &percent(target as f64, 0, false)))
            }
            "transforms.distortion" => {
                let target = actions::slider_target(params, self.lens_steps as i64, 1.0, LENS_RANGE.0 as i64, LENS_RANGE.1 as i64, Some(0))?;
                self.lens_steps = target as i32;
                self.on_lens_changed(host);
                Some(actions::slider_text(&tr("Lens correction"), &percent(target as f64, 0, target != 0)))
            }
            "transforms.reset" => {
                self.reset_all(host);
                Some(tr("Reset transforms"))
            }
            _ => None,
        }
    }

    fn release_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) {
        let which = match id {
            "transforms.flip_horizontal" => 0,
            "transforms.flip_vertical" => 1,
            _ => return,
        };
        if let Some(before) = actions::hold_released(params, &mut self.held[which]) {
            let is_on = if which == 0 { self.flip_h } else { self.flip_v };
            if before != is_on && self.paired.on() {
                self.on_flip(host, which, before);
            }
        }
    }

    fn on_profile_applied(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
    }

    fn on_stream_start(&mut self, host: &mut dyn Host, stream: &StreamInfo) {
        self.stream = Some(stream.url.clone());
        self.session = Some(stream.session);
        self.show_map_aspect(host);
        self.show_lens_outlines(host);
    }

    fn on_focus_gained(&mut self, host: &mut dyn Host, stream: &StreamInfo) {
        // A stream that kept going is still held the way it was: its picture keeps the turn it had, without turning back and forth on the way
        match self.held_behind.take(host, stream.session) {
            Some(held) => {
                self.phone_held = held;
                self.follow_held(host);
            }
            None => self.forget_held(host),
        }
        self.stream = Some(stream.url.clone());
        self.session = Some(stream.session);
        self.show_map_aspect(host);
        self.show_lens_outlines(host);
        if let Some((live, default, tele)) = self.behind.take(host, stream.session) {
            self.live_lens = live;
            self.default_lens = default;
            self.tele_lens = tele;
        }
    }

    fn on_stream_stop(&mut self, host: &mut dyn Host) {
        self.forget_held(host);
        self.behind.drop_shown(host);
        self.held_behind.drop_shown(host);
        self.leave_stream(host);
        // The framing the phone made on its own was that stream's: the person's own is back
        self.zoom_before_scale = None;
        let (zoom, pan) = (self.person_zoom.take(), self.person_pan.take());
        if zoom.is_some() || pan.is_some() {
            if let Some((zoom, family)) = zoom {
                let display = self.display_zoom(zoom, family);
                self.zoom_steps = ((display * 100.0).round() as i32).clamp(self.zoom_min_steps(), self.zoom_max_steps_effective());
                self.zoom = self.zoom_steps as f64 / 100.0;
            }
            if let Some((pan_x, pan_y, pan_steps)) = pan {
                (self.pan_x, self.pan_y, self.pan_steps) = (pan_x, pan_y, pan_steps);
            }
            if self.local_zoom() <= 1.001 {
                (self.pan_x, self.pan_y, self.pan_steps) = (0.0, 0.0, [0, 0]);
            }
            host.set_view(self.manual_view());
            self.show_all_framing(host);
        }
    }

    fn on_focus_lost(&mut self, host: &mut dyn Host) {
        self.held_behind.keep(host, self.session, self.phone_held);
        self.forget_held(host);
        let kept = (self.live_lens.clone(), self.default_lens.clone(), self.tele_lens.clone());
        self.behind.keep(host, self.session, kept);
        self.leave_stream(host);
    }

    fn on_phone_state(&mut self, host: &mut dyn Host, state: &Value) {
        let cameras = state.get("cameras").and_then(Value::as_array).cloned().unwrap_or_default();
        let active = state.get("active_lens");
        let live = cameras.iter().find(|c| c.get("id") == active);
        self.live_lens = live.map(lens_label).unwrap_or_default();
        // Learnt only once the ratio sent last had time to take: right after a sweep back under a lens, or on a reconnect,
        // the phone can still be on the telephoto, and taking that for the unzoomed lens made the dot red.
        let settled = now_s() - self.status.sent_ratio_at >= LENS_SETTLE_S;
        if let (false, Some(sent), true) = (self.live_lens.is_empty(), self.status.sent, settled) {
            if sent.ratio <= 1.0 {
                self.default_lens = self.live_lens.clone();
            } else if !self.default_lens.is_empty() && self.live_lens != self.default_lens {
                self.tele_lens = self.live_lens.clone();
            }
        }
        self.show_zoom_where(host);
    }

    fn settings(&self) -> Vec<SettingSpec> {
        let auto: Vec<(&str, &str)> = AUTO_ROTATES.iter().map(|n| (*n, *n)).collect();
        let turns: Vec<(&str, &str)> = view::ROTATIONS.iter().map(|(name, _)| (*name, *name)).collect();
        vec![
            SettingSpec::switch("flip_h", "Mirrors the picture left to right", false),
            SettingSpec::switch("flip_v", "Turns the picture upside down by mirroring top to bottom", false),
            SettingSpec::choice("rotation", "Turns the picture a quarter or half turn", &turns, "None"),
            SettingSpec::choice("auto_rotate", "Turns the picture when the phone is turned", &auto, AUTO_ROTATES[AUTO_ROTATE_DEFAULT]),
            SettingSpec::number("zoom", "How far in the view is (the phone's own zoom may hold it lower)", 0.1, 30.0, 2, 1.0).unit("times"),
            SettingSpec::number("pan_x", "Moves the zoomed view left (-1) or right (1)", -1.0, 1.0, 3, 0.0),
            SettingSpec::number("pan_y", "Moves the zoomed view up (-1) or down (1)", -1.0, 1.0, 3, 0.0),
            SettingSpec::number("stretch_x", "Makes the picture wider or narrower", 0.5, 2.0, 2, 1.0).unit("1 is unchanged"),
            SettingSpec::number("stretch_y", "Makes the picture taller or shorter", 0.5, 2.0, 2, 1.0).unit("1 is unchanged"),
            SettingSpec::number("distortion", "Straightens the curve of a wide lens (above 0) or a long lens (below 0)", -1.0, 1.0, 2, 0.0).unit("0 is unchanged"),
        ]
    }

    fn preset_words(&self, saved: &Value) -> String {
        let mut words = vec![number(saved["zoom"].as_f64().unwrap_or(1.0), 1, false) + "×"];
        if saved["flip_h"] == true {
            // Translators: one word in a saved preset's summary, after the zoom: "1.5×, mirrored, 90°"
            words.push(tr("mirrored"));
        }
        if saved["flip_v"] == true {
            // Translators: in a saved preset's summary, after the zoom: "1.5×, upside down"
            words.push(tr("upside down"));
        }
        let turned = saved["rotation"].as_str().and_then(|name| ROTATION_SEGMENTS.iter().skip(1).find(|(n, _)| *n == name));
        words.extend(turned.map(|(_, degrees)| degrees.to_string()));
        words.join(", ")
    }

    fn get_config(&self) -> Value {
        let (zoom, family) = self.person_zoom.unwrap_or_else(|| self.config_zoom());
        let (pan_x, pan_y) = self.person_pan.map_or((self.pan_x, self.pan_y), |(x, y, _)| (x, y));
        let stretch = self.stretch_steps;
        let mut cfg = json!({
            "flip_h": self.flip_h,
            "flip_v": self.flip_v,
            "rotation": view::rotation_name(self.rotation),
            // finer than the slider, so a crop comes back as saved
            "zoom": (zoom * 10_000.0).round() / 10_000.0,
            // finer than the sliders: dragging the preview sets it directly
            "pan_x": pan_x,
            "pan_y": pan_y,
            "stretch_x": stretch[0] as f64 / 100.0,
            "stretch_y": stretch[1] as f64 / 100.0,
        });
        if family {
            cfg["zoom_auto"] = json!(true);
        }
        if self.auto_rotate != AUTO_ROTATE_DEFAULT {
            cfg["auto_rotate"] = json!(AUTO_ROTATES[self.auto_rotate]);
        }
        // Saved only once used, so a config that never touched it stays as older versions wrote it
        if self.lens_steps != 0 {
            cfg["distortion"] = json!(self.lens_steps as f64 / 100.0);
        }
        cfg
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.flip_h = py::truthy(cfg.get("flip_h"));
        self.flip_v = py::truthy(cfg.get("flip_v"));
        if let Some(rot) = cfg.get("rotation").and_then(Value::as_str).filter(|r| !r.is_empty()) {
            // a name that isn't one of the choices leaves the rotation as it is
            if let Some(r) = view::rotation_named(rot) {
                self.rotation = r;
            }
        }
        self.auto_rotate = cfg.get("auto_rotate").and_then(Value::as_str).and_then(|n| AUTO_ROTATES.iter().position(|a| *a == n)).unwrap_or(AUTO_ROTATE_DEFAULT);
        self.auto_turn = self.wanted_turn();
        let family = cfg.get("zoom_auto").and_then(Value::as_bool).unwrap_or(false);
        let zoom = number_of(cfg.get("zoom"), 1.0, if family { 0.1 } else { 1.0 }, 30.0);
        self.deferred_family_zoom = (family && !self.status.zoom_auto).then_some(zoom);
        let display = self.display_zoom(zoom, family);
        self.set_zoom(display);
        let pan_active = family || self.local_zoom() > 1.001;
        self.pan_x = if pan_active { number_of(cfg.get("pan_x"), 0.0, -1.0, 1.0) } else { 0.0 };
        self.pan_y = if pan_active { number_of(cfg.get("pan_y"), 0.0, -1.0, 1.0) } else { 0.0 };
        self.raw_pan = None;
        self.follow_pan();
        let (lo, hi) = (STRETCH_RANGE.0 as f64 / 100.0, STRETCH_RANGE.1 as f64 / 100.0);
        for (i, key) in ["stretch_x", "stretch_y"].iter().enumerate() {
            self.stretch_steps[i] = (number_in(cfg.get(key), 1.0, lo, hi) * 100.0).round_ties_even() as i32;
        }
        self.stretch_x = self.stretch_steps[0] as f64 / 100.0;
        self.stretch_y = self.stretch_steps[1] as f64 / 100.0;
        self.lens_steps = (number_in(cfg.get("distortion"), 0.0, LENS_RANGE.0 as f64 / 100.0, LENS_RANGE.1 as f64 / 100.0) * 100.0).round_ties_even() as i32;
        self.pending_view = true;
        self.person_zoom = None;
        self.zoom_before_scale = None;
        self.landing = None;
        self.person_pan = None;
        Ok(())
    }

    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.set_config(cfg)?;
        // The preset may switch lens too: its own zoom stays what's saved while the view moves over
        let family = cfg.get("zoom_auto").and_then(Value::as_bool).unwrap_or(false);
        self.person_zoom = Some(if family { self.config_zoom() } else { (self.local_zoom(), false) });
        self.landing = (!family).then(|| number_of(cfg.get("zoom"), 1.0, 1.0, 30.0));
        self.catch_up(host);
        Ok(())
    }
}

#[cfg(test)]
#[path = "transforms_tests.rs"]
mod tests;
