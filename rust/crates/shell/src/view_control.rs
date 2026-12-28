//! The window's view of the shown stream: what's asked of it, split between the phone's own zoom
//! and the crop this computer does, the phone told only about changes, and what the Transforms card and the preview
//! follow (ViewStatus, LensBoxes). It hears the stream hooks as a follower named "view", like Python's.

use crate::handover::ViewGate;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use telescope_core::event::{Event, LensBox};
use telescope_core::host::{View, ViewChange};
use telescope_core::view::{lens_boxes, pan_for, phone_window, rest_within, split_zoom, window_centre, Geometry, PhoneZoom, PhoneZoomCaps, ViewStatus, ZoomFamily, ZoomSplit};

/// While steered, the phone is sent a share this much wider than the framing
const HOLD_SLACK: f64 = 1.4;
/// and a new one once the share it would get is this far off its own
const HOLD_DRIFT: f64 = 1.25;
/// for this long (seconds).
const HOLD_S: f64 = 2.0;
/// The longest a preset's lens is waited for (seconds): a phone switches in about one.
const SWITCH_S: f64 = 3.0;

/// What the controller wants done once it has moved.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // short lived and few, and Event grew with the frame's mask space
pub enum Said {
    /// The phone's `zoom` control for the shown stream.
    Zoom(PhoneZoom, Option<(f64, f64, f64)>),
    /// Switch the shown stream's camera when Auto zoom crosses into another physical lens (e.g. ultrawide).
    Camera(String),
    Emit(Event),
    /// The view's frame step changed.
    Restep,
}

#[derive(Default)]
pub struct ViewController {
    /// What set_view asked for; differs from the view in zoom and pan while something has taken it.
    manual: View,
    owner: String,
    /// Something set a view: until then the phone is never sent a zoom.
    engaged: bool,
    /// The zoom and pan left for this computer to crop (split_zoom).
    desktop: (f64, f64, f64),
    /// The shown stream, while there's one to tell.
    source: Option<String>,
    /// StreamInfo::session of that stream.
    session: u64,
    caps: Option<PhoneZoomCaps>,
    /// Our own app: it tags each frame with the crop its camera used (`cropTags` in its state) and shows the framing in its Preview.
    crop_tags: bool,
    sent: Option<PhoneZoom>,
    sent_ratio_at: f64,
    /// While steered: since when the phone's share has been clearly off.
    drift_since: Option<f64>,
    /// A phone share whose arriving frames the worker tracks through a zoom change.
    gate: Arc<ViewGate>,
    /// The camera request already on the phone during adoption.
    adopted: Option<PhoneZoom>,
    /// Keep the phone's share after adoption until the framing changes, even through rotation or a new lens table.
    reported: Option<(PhoneZoom, (f32, f32, f32))>,
    /// The shown phone's camera list and current zoom family (`1.0` = main lens).
    cameras: Vec<Value>,
    family: Option<ZoomFamily>,
    /// True while the desktop slider is in Auto lens-switching mode (whole family range).
    zoom_auto: bool,
    /// The saved view asks for Auto before the first camera family arrives.
    auto_on_initial_lens: bool,
    /// Pending Auto-zoom camera switch awaiting confirmation from `/v1/state` (target id, deadline).
    pending_camera: Option<(String, f64)>,
    /// A preset's lens the phone hasn't been told to switch to yet, and how long that is waited for. The phone is sent no framing
    /// meanwhile, so the preset's zoom never reaches the old lens.
    coming: Option<(String, Option<f64>)>,
    /// The lens a phone poll just found, whose CameraSwitched that poll emits next and which is no desktop pick.
    phone_lens: Option<String>,
    /// The phone side of each stream the panels moved away from (StreamsBehind).
    behind: HashMap<String, Behind>,
}

/// What is kept of a stream the panels moved away from.
struct Behind {
    session: u64,
    caps: Option<PhoneZoomCaps>,
    crop_tags: bool,
    sent: Option<PhoneZoom>,
    sent_ratio_at: f64,
    manual: View,
    /// The view as it was, and what had taken it ("" for nothing).
    view: View,
    owner: String,
    desktop: (f64, f64, f64),
    reported: Option<(PhoneZoom, (f32, f32, f32))>,
    cameras: Vec<Value>,
    family: Option<ZoomFamily>,
    zoom_auto: bool,
}

/// Marks what these say about the zoom as following a lens flipped on the phone.
fn by_phone(mut said: Vec<Said>) -> Vec<Said> {
    for s in &mut said {
        if let Said::Emit(Event::ViewStatus { status }) = s {
            status["from_phone"] = Value::Bool(true);
        }
    }
    said
}

fn with_crop(view: &View, (zoom, pan_x, pan_y): (f64, f64, f64)) -> View {
    View { zoom: zoom as f32, pan_x: pan_x as f32, pan_y: pan_y as f32, ..view.clone() }
}

/// What this computer crops from what `phone` sends, as near the view as that reaches (_rest).
fn rest(view: &View, phone: &PhoneZoom, otherwise: (f64, f64, f64)) -> (f64, f64, f64) {
    rest_within(view.zoom as f64, view.pan_x as f64, view.pan_y as f64, phone, true).unwrap_or(otherwise)
}

fn moves(c: &ViewChange) -> bool {
    c.zoom.is_some() || c.pan_x.is_some() || c.pan_y.is_some()
}

fn apply(view: &View, c: &ViewChange, with_moves: bool) -> View {
    let mut v = view.clone();
    if with_moves {
        if let Some(z) = c.zoom { v.zoom = z; }
        if let Some(x) = c.pan_x { v.pan_x = x; }
        if let Some(y) = c.pan_y { v.pan_y = y; }
    }
    if let Some(f) = c.flip_h { v.flip_h = f; }
    if let Some(f) = c.flip_v { v.flip_v = f; }
    if let Some(r) = c.rotation { v.rotation = r; }
    if let Some(s) = c.stretch_x { v.stretch_x = s; }
    if let Some(s) = c.stretch_y { v.stretch_y = s; }
    if let Some(d) = c.distortion { v.distortion = d; }
    v
}

impl ViewController {
    pub fn new() -> ViewController {
        ViewController { manual: View::default(), desktop: (1.0, 0.0, 0.0), ..Default::default() }
    }

    /// The share of the zoom the phone was last sent, if any (what feed_raw's frames already have cropped).
    pub fn sent(&self) -> Option<telescope_core::view::PhoneZoom> {
        self.sent
    }

    pub fn photo_transform(&self, source: &str, use_zoom: bool) -> telescope_core::photo::PhotoTransform {
        let manual = if self.source.as_deref() == Some(source) {
            &self.manual
        } else if let Some(b) = self.behind.get(source) {
            &b.manual
        } else {
            return Default::default();
        };
        let (zoom, pan_x, pan_y) = if use_zoom {
            (f64::from(manual.zoom), f64::from(manual.pan_x), f64::from(manual.pan_y))
        } else {
            (1.0, 0.0, 0.0)
        };
        telescope_core::photo::PhotoTransform { flip_h: manual.flip_h, flip_v: manual.flip_v, rotation: manual.rotation.unwrap_or(0), zoom, pan_x, pan_y }
    }

    pub fn photo_lens_ratio(&self, source: &str) -> f64 {
        if self.source.as_deref() == Some(source) {
            self.sent
        } else {
            self.behind.get(source).and_then(|b| b.sent)
        }.map_or(1.0, |p| p.ratio)
    }

    fn zoom_base(&self) -> f64 {
        self.family.as_ref().filter(|_| self.source.is_some()).map_or(1.0, |f| f.current_base)
    }

    fn zoom_min(&self) -> f64 {
        let Some(f) = self.family.as_ref().filter(|_| self.source.is_some()) else { return 1.0 };
        if self.zoom_auto { f.family_min() } else { f.current_base }
    }

    fn zoom_stops(&self) -> Vec<f64> {
        if let Some(f) = self.family.as_ref().filter(|_| self.source.is_some()) {
            if self.zoom_auto {
                return f.stops.clone();
            }
            return self.caps.as_ref().map(|c| c.lens_zooms.iter().map(|z| z * f.current_base).collect()).unwrap_or_default();
        }
        self.caps.as_ref().filter(|_| self.source.is_some()).map(|c| c.lens_zooms.clone()).unwrap_or_default()
    }

    pub fn gate(&self) -> Arc<ViewGate> {
        self.gate.clone()
    }

    /// The view as this computer's share of the zoom leaves it, the rest as asked.
    pub fn shown(&self, view: &View) -> View {
        with_crop(view, self.desktop)
    }

    /// The desktop view and phone crop matching the same handover progress.
    pub fn frame_snapshot(&self, view: &View) -> (View, (f64, f64, f64)) {
        self.gate.waiting_snapshot().unwrap_or_else(|| (self.shown(view), telescope_core::view::phone_window(self.sent.as_ref())))
    }

    pub fn frame_view(&self, view: &View) -> View {
        self.frame_snapshot(view).0
    }

    pub fn frame_window(&self) -> (f64, f64, f64) {
        self.gate.waiting_snapshot().map_or_else(|| telescope_core::view::phone_window(self.sent.as_ref()), |s| s.1)
    }

    pub fn set_view(&mut self, view: &mut View, change: &ViewChange, now: f64) -> Vec<Said> {
        let mut out = Vec::new();
        let mut effective = change.clone();
        if self.family.is_none() && change.zoom.is_some() {
            self.auto_on_initial_lens = change.family_zoom.is_some();
        }
        if let Some(fz) = change.family_zoom.filter(|_| self.zoom_auto && self.owner.is_empty() && self.source.is_some()) {
            if let Some(mut fam) = self.family.clone() {
                let (target, local_zoom) = fam.plan(f64::from(fz));
                let target_id = target.id.clone();
                let target_base = target.base;
                if target_id != fam.current_id {
                    fam.current_id = target_id.clone();
                    fam.current_base = target_base;
                    fam.current_auto = target_id == fam.main_id && fam.main_auto;
                    self.family = Some(fam);
                    if let Some(cam) = self.cameras.iter().find(|c| c.get("id").and_then(Value::as_str) == Some(target_id.as_str())).cloned() {
                        self.caps = PhoneZoomCaps::from_camera(Some(&cam));
                        self.crop_tags = cam.get("cropTags") == Some(&Value::Bool(true));
                    }
                    self.sent = None;
                    self.reported = None;
                    self.pending_camera = Some((target_id.clone(), now + 2.0));
                    out.push(Said::Camera(target_id));
                }
                effective.zoom = Some(local_zoom as f32);
                if local_zoom <= 1.001 {
                    effective.pan_x = Some(0.0);
                    effective.pan_y = Some(0.0);
                }
            }
        }
        self.manual = apply(&self.manual, &effective, true);
        let free = self.owner.is_empty();
        let new = apply(view, &effective, free);
        // A new lens needs fresh status even if its local crop is unchanged.
        if !self.engaged || (new == *view && !out.is_empty()) {
            self.engaged = true;
            self.sync(view, now, &mut out);
        }
        self.move_to(view, new, free && moves(&effective), now, &mut out);
        out
    }

    /// take_view: true if owner has it now.
    pub fn take(&mut self, owner: &str) -> (bool, Vec<Said>) {
        if !self.owner.is_empty() && self.owner != owner {
            return (false, Vec::new());
        }
        let mut out = Vec::new();
        if self.owner.is_empty() {
            self.owner = owner.into();
            self.drift_since = Some(f64::NEG_INFINITY); // the phone's share is picked afresh on the first steer
            out.push(Said::Emit(Event::ViewTaken { owner: owner.into() }));
        }
        (true, out)
    }

    pub fn steer(&mut self, view: &mut View, owner: &str, zoom: f32, pan_x: f32, pan_y: f32, now: f64) -> Vec<Said> {
        let mut out = Vec::new();
        if owner.is_empty() || owner != self.owner {
            return out;
        }
        let (engaging, before) = (!self.engaged, view.clone());
        self.engaged = true;
        let new = View { zoom, pan_x, pan_y, ..view.clone() };
        self.move_to(view, new, false, now, &mut out);
        if engaging && *view == before {
            self.sync(view, now, &mut out);
        }
        out
    }

    pub fn release(&mut self, view: &mut View, owner: &str, now: f64) -> Vec<Said> {
        let mut out = Vec::new();
        if owner.is_empty() || owner != self.owner {
            return out;
        }
        self.owner.clear();
        out.push(Said::Emit(Event::ViewTaken { owner: String::new() }));
        let new = View { zoom: self.manual.zoom, pan_x: self.manual.pan_x, pan_y: self.manual.pan_y, ..view.clone() };
        self.move_to(view, new, false, now, &mut out);
        out
    }

    fn move_to(&mut self, view: &mut View, new: View, moved: bool, now: f64, out: &mut Vec<Said>) {
        if new == *view {
            return;
        }
        *view = new;
        self.sync(view, now, out);
        out.push(Said::Emit(Event::ViewChanged { view: view.clone() }));
        out.push(Said::Emit(Event::ViewPannable { pannable: view.zoom > 1.0 }));
        out.push(self.lens_boxes(view, moved));
        out.push(Said::Restep);
    }

    // ── The stream it tells ──

    pub fn stream_start(&mut self, view: &View, source_id: &str, session: u64, now: f64) -> Vec<Said> {
        let again = self.source.as_deref() == Some(source_id) && self.session == session;
        self.source = Some(source_id.into());
        self.session = session;
        self.sent = None; // a new connection (or a reconnect): tell the phone again
        self.reported = None; // and what the last run reported isn't what this one has
        // What the last connection's frames said about its crop says nothing of this one's, but a preset still waiting goes on waiting
        if !(again && self.gate.restart()) {
            self.gate.follow(None);
            if let Some((lens, _)) = &self.coming {
                // The phone opens on the lens it used last, which is shown whole until the preset's takes over
                self.gate.follow(Some(source_id));
                self.gate.hold(lens, with_crop(view, (1.0, 0.0, 0.0)), None);
            }
        }
        let mut out = Vec::new();
        self.sync(view, now, &mut out);
        out
    }

    pub fn focus_gained(&mut self, view: &View, source_id: &str, session: u64, now: f64) -> Vec<Said> {
        // A stream that started again since has told the phone nothing yet
        let kept = self.behind.remove(source_id).filter(|k| k.session == session);
        let Some(k) = kept else { return self.stream_start(view, source_id, session, now) };
        // Back on a stream: the phone already crops what it was sent, so the desktop only does the rest
        self.source = Some(source_id.into());
        self.session = session;
        (self.caps, self.crop_tags, self.sent, self.sent_ratio_at, self.reported) = (k.caps, k.crop_tags, k.sent, k.sent_ratio_at, k.reported);
        (self.cameras, self.family, self.zoom_auto) = (k.cameras, k.family, k.zoom_auto);
        let mut out = Vec::new();
        self.sync(view, now, &mut out);
        out
    }

    /// A controller for a camera behind the panels as they left it, its view, and whether that is known. The one here isn't touched.
    pub(crate) fn for_visit(&self, source_id: &str, session: u64, state: Option<&Value>) -> (ViewController, View, bool) {
        let mut vc = ViewController { source: Some(source_id.into()), session, engaged: self.engaged, ..ViewController::new() };
        let Some(k) = self.behind.get(source_id) else { return (vc, View::default(), false) };
        (vc.manual, vc.owner) = (k.manual.clone(), k.owner.clone());
        if k.session == session {
            (vc.caps, vc.crop_tags, vc.sent, vc.sent_ratio_at, vc.reported) = (k.caps.clone(), k.crop_tags, k.sent, k.sent_ratio_at, k.reported);
            (vc.cameras, vc.family, vc.zoom_auto, vc.desktop) = (k.cameras.clone(), k.family.clone(), k.zoom_auto, k.desktop);
        } else if let Some(state) = state {
            // It started again behind the panels, so its phone was told nothing yet
            vc.phone_state(&k.view, state, 0.0);
            vc.sent = None;
        }
        (vc, k.view.clone(), true)
    }

    /// What a visit left there is what the panels come back to.
    pub(crate) fn end_visit(&mut self, source_id: &str, mut there: ViewController, view: &View) {
        there.focus_lost(view, 0.0);
        self.behind.extend(there.behind.remove(source_id).map(|kept| (source_id.to_string(), kept)));
    }

    /// What a plugin that comes to this stream needs to hear of its view.
    pub(crate) fn now(&self, view: &View) -> Vec<Event> {
        let status = match self.view_status() { Said::Emit(event) => Some(event), _ => None };
        status.into_iter().chain([Event::ViewTaken { owner: self.owner.clone() }, Event::ViewChanged { view: view.clone() }]).collect()
    }

    /// The framing the stream has when nothing steers it, which can be the phone's own and not what is saved.
    pub(crate) fn adopted_now(&self, view: &View) -> Option<Event> {
        self.owner.is_empty().then_some(Event::ViewAdopted { zoom: view.zoom, pan_x: view.pan_x, pan_y: view.pan_y })
    }

    pub fn stream_stop(&mut self, view: &View, now: f64) -> Vec<Said> {
        if let Some(id) = &self.source {
            self.behind.remove(id);
        }
        self.leave(view, now)
    }

    pub fn focus_lost(&mut self, view: &View, now: f64) -> Vec<Said> {
        if let Some(id) = self.source.clone() {
            self.behind.insert(id, Behind {
                session: self.session,
                caps: self.caps.clone(),
                crop_tags: self.crop_tags,
                sent: self.sent,
                sent_ratio_at: self.sent_ratio_at,
                manual: self.manual.clone(),
                view: view.clone(),
                owner: self.owner.clone(),
                desktop: self.desktop,
                reported: self.reported,
                cameras: self.cameras.clone(),
                family: self.family.clone(),
                zoom_auto: self.zoom_auto,
            });
        }
        self.leave(view, now)
    }

    fn leave(&mut self, view: &View, now: f64) -> Vec<Said> {
        self.source = None;
        self.reported = None;
        self.caps = None;
        self.crop_tags = false;
        self.cameras.clear();
        self.family = None;
        self.zoom_auto = false;
        self.pending_camera = None;
        self.phone_lens = None;
        self.coming = None;
        let mut out = Vec::new();
        self.sync(view, now, &mut out);
        out.push(self.lens_boxes(view, false));
        out
    }

    /// Follow the phone's framing unless another plugin steers the view or lens correction needs the full picture.
    pub fn phone_zoomed(&mut self, view: &mut View, zoom: PhoneZoom, preview: f64, auto: bool, now: f64) -> Vec<Said> {
        let mut out = Vec::new();
        if self.source.is_none() || !self.owner.is_empty() || view.distortion.abs() >= 1e-6 {
            return out;
        }
        let framing = phone_window(Some(&PhoneZoom { crop: zoom.crop * preview, ..zoom }));
        let new = with_crop(view, framing);
        if self.engaged && self.sent == Some(zoom) && new == *view {
            return out;
        }
        let share = if auto { self.dial_share(view, framing, zoom) } else { zoom };
        self.engaged = true;
        self.manual = with_crop(&self.manual, framing);
        self.adopted = Some(zoom);
        self.reported = Some((share, (new.zoom, new.pan_x, new.pan_y)));
        if new == *view {
            self.sync(view, now, &mut out);
        } else {
            self.move_to(view, new, false, now, &mut out);
        }
        self.adopted = None;
        out.push(Said::Emit(Event::ViewAdopted { zoom: view.zoom, pan_x: view.pan_x, pan_y: view.pan_y }));
        out
    }

    // Only correct a dial that crossed a stop without already choosing the slider's lens.
    fn dial_share(&self, before: &View, (zoom, x, y): (f64, f64, f64), actual: PhoneZoom) -> PhoneZoom {
        let current = self.sent.map_or(1.0, |p| p.ratio);
        let split = |z, x, y| split_zoom(z, x, y, self.caps.as_ref(), current).phone;
        let Some(want) = split(zoom, x, y) else { return actual };
        if (want.ratio - actual.ratio).abs() <= 1e-3 {
            return actual;
        }
        let old = split(before.zoom as f64, before.pan_x as f64, before.pan_y as f64);
        if old.is_some_and(|p| p.ratio != want.ratio) { want } else { actual }
    }

    pub fn phone_state(&mut self, view: &View, state: &Value, now: f64) -> Vec<Said> {
        let cameras = state.get("cameras").and_then(Value::as_array);
        let cam = cameras.and_then(|c| c.iter().find(|c| c.get("current") == Some(&Value::Bool(true))));
        let cam_id = cam.and_then(|c| c.get("id")).and_then(Value::as_str);
        if let Some((want, until)) = self.pending_camera.clone() {
            if cam_id == Some(want.as_str()) {
                self.pending_camera = None;
            } else if now < until {
                // Stale poll before the phone confirmed our optimistic Auto-zoom camera switch: don't revert it.
                if let Some(cams) = cameras {
                    self.cameras = cams.clone();
                    self.advertise();
                }
                return Vec::new();
            } else {
                self.pending_camera = None;
            }
        }
        // A preset's lens the phone is on already, hasn't got or was never told about is waited for no longer
        let mut released = false;
        if let Some((lens, until)) = self.coming.take() {
            let until = until.unwrap_or(now + SWITCH_S);
            let has = cameras.is_some_and(|c| c.iter().any(|c| c.get("id").and_then(Value::as_str) == Some(lens.as_str())));
            let on_it = cam_id == Some(lens.as_str());
            released = on_it || !has || now >= until;
            // On it, its frames end the hold: the phone can say it is on a lens with the old one's frames still arriving
            if released && !on_it {
                self.gate.release();
            } else if !released {
                self.coming = Some((lens, Some(until)));
            }
        }
        let old_family = self.family.clone();
        let old_auto = self.zoom_auto;
        if let Some(cams) = cameras {
            self.cameras = cams.clone();
            self.advertise();
            self.family = ZoomFamily::from_cameras(cams, cam);
            if let Some(f) = &self.family {
                let restore_auto = std::mem::take(&mut self.auto_on_initial_lens);
                self.zoom_auto = f.current_auto || ((self.zoom_auto || restore_auto)
                    && f.main_auto && f.lenses.iter().any(|l| l.id == f.current_id));
            } else {
                self.zoom_auto = false;
            }
        }
        let mut out = self.camera_caps(view, cam, now);
        if out.is_empty() && (released || self.family != old_family || self.zoom_auto != old_auto) {
            self.sync(view, now, &mut out);
        }
        out
    }

    /// Install the new lens before adopting the phone's zoom on that lens.
    pub fn phone_lens_zoomed(&mut self, view: &mut View, state: &Value, now: f64) -> Vec<Said> {
        self.pending_camera = None;
        let cameras = state.get("cameras").and_then(Value::as_array);
        let cam = cameras.and_then(|c| c.iter().find(|c| c.get("current") == Some(&Value::Bool(true))));
        self.phone_lens = cam.and_then(|c| c.get("id")).and_then(Value::as_str).map(str::to_string);
        if let Some(cams) = cameras {
            self.cameras = cams.clone();
            self.family = ZoomFamily::from_cameras(cams, cam);
            self.zoom_auto = self.family.as_ref().is_some_and(|f| f.main_auto && f.lenses.iter().any(|l| l.id == f.current_id));
        }
        self.caps = PhoneZoomCaps::from_camera(cam);
        self.crop_tags = cam.and_then(|c| c.get("cropTags")) == Some(&Value::Bool(true));
        self.sent = None;
        self.reported = None;
        let mut out = telescope_core::control_groups::phone_zoom_of(state).map_or_else(Vec::new, |(zoom, preview)| {
            self.phone_zoomed(view, zoom, preview, false, now)
        });
        if out.is_empty() {
            out.push(self.view_status());
        }
        by_phone(out)
    }

    pub fn hold_for_lens(&mut self, view: &View, lens: Option<&str>) {
        self.coming = lens.map(|l| (l.to_string(), None));
        match lens {
            None => self.gate.release(),
            Some(lens) if self.source.is_some() => self.gate.hold(lens, view.clone(), self.sent),
            Some(_) => {}
        }
    }

    /// The `camera` control numbered `number`, for `lens`, is queued for the phone.
    pub fn lens_asked(&mut self, lens: &str, number: u32) {
        self.gate.expect(lens, number);
    }

    /// The phone answered that control: it is given so long to send a picture from the lens.
    pub fn lens_switched(&mut self, number: u32, now: f64) {
        self.gate.switched(number, now + SWITCH_S);
    }

    /// The gate is told the lenses the phone lists.
    fn advertise(&self) {
        self.gate.advertise(self.cameras.iter().filter_map(|c| c.get("id").and_then(Value::as_str)).map(String::from).collect());
    }

    /// The picture of `source` stopped waiting for this lens: the phone hears the framing again. One said before another camera was shown ends nothing of that one's.
    pub fn lens_wait_over(&mut self, view: &View, source: &str, lens: &str, now: f64) -> Vec<Said> {
        let mut out = Vec::new();
        if self.source.as_deref() == Some(source) && self.coming.as_ref().is_some_and(|(want, _)| want == lens) {
            self.coming = None;
            self.sync(view, now, &mut out);
        }
        out
    }

    /// A phone poll found the phone on this lens, and CameraSwitched for it comes next.
    pub fn note_phone_lens(&mut self, id: &str) {
        self.phone_lens = Some(id.to_string());
    }

    /// The camera switched: move the slider to the new lens's range.
    pub fn camera_switched(&mut self, view: &mut View, cam: &Value, now: f64) -> Vec<Said> {
        let cam_id = cam.get("id").and_then(Value::as_str);
        // A lens change a phone poll found: the phone's own zoom moved it, so it isn't the person picking this lens.
        let from_phone = self.phone_lens.take().is_some_and(|id| Some(id.as_str()) == cam_id);
        // The switch is on its way to the phone: it hears the framing again, and the old lens's last frames are still held
        if !from_phone {
            self.coming = None;
        }
        // Switch originated from our own Auto-zoom Said::Camera: keep zoom_auto and just refresh caps.
        if self.pending_camera.as_ref().is_some_and(|(want, _)| Some(want.as_str()) == cam_id) {
            return self.camera_caps(view, Some(cam), now);
        }
        self.pending_camera = None;
        let current = self.family.as_ref().is_some_and(|f| Some(f.current_id.as_str()) == cam_id);
        // Already taken in by phone_lens_zoomed.
        if from_phone && current {
            return by_phone(self.camera_caps(view, Some(cam), now));
        }
        // Same lens clicked explicitly on desktop (e.g. picking active ultrawide): drop Auto if it's a physical lens.
        if current {
            // A switch from here starts the phone's lens unzoomed, so it's told the zoom again
            (self.sent, self.reported) = (None, None);
            let want_auto = self.family.as_ref().is_some_and(|f| f.current_auto);
            let mut out = Vec::new();
            if self.zoom_auto != want_auto {
                self.zoom_auto = want_auto;
                self.sync(view, now, &mut out);
            } else {
                out = self.camera_caps(view, Some(cam), now);
                if out.is_empty() {
                    self.sync(view, now, &mut out);
                }
            }
            return out;
        }
        let old_base = self.zoom_base();
        let old_facing = self.family.as_ref().map(|f| f.facing.clone());
        let old_family = self.family.clone();
        let old_auto = self.zoom_auto;
        if !self.cameras.is_empty() {
            self.family = ZoomFamily::from_cameras(&self.cameras, Some(cam));
        }
        // The phone moving onto another lens of the Auto family keeps Auto; a picked lens ends it.
        let keep_auto = from_phone && old_auto;
        self.zoom_auto = self.family.as_ref().is_some_and(|f| f.current_auto
            || (keep_auto && f.main_auto && f.lenses.iter().any(|l| l.id == f.current_id)));
        let new_base = self.zoom_base();
        let same_side = old_facing.is_some() && old_facing.as_deref() == self.family.as_ref().map(|f| f.facing.as_str());
        let mut out = Vec::new();
        let mut adopt = None;
        let picked = cam.get(telescope_core::lens::PICKED) == Some(&Value::Bool(true));
        if picked || (old_family.is_some() && self.family.is_some() && (old_base - new_base).abs() > 1e-4) || (!same_side && old_facing.is_some()) {
            // Only the phone's own lens change keeps the framing: a picked lens starts unzoomed, a preset's keeps the preset's zoom
            let new_local = match (picked, from_phone) {
                (true, _) => 1.0,
                (false, false) => view.zoom as f64,
                (false, true) if same_side => (old_base * view.zoom as f64 / new_base).max(1.0),
                (false, true) => 1.0,
            };
            let new_pan = if new_local <= 1.001 || (from_phone && !same_side) { (0.0, 0.0) } else { (view.pan_x as f64, view.pan_y as f64) };
            let new_view = with_crop(view, (new_local, new_pan.0, new_pan.1));
            self.manual = with_crop(&self.manual, (new_local, new_pan.0, new_pan.1));
            self.sent = None;
            self.reported = None;
            if new_view != *view {
                *view = new_view;
                out.push(Said::Emit(Event::ViewChanged { view: view.clone() }));
                out.push(Said::Emit(Event::ViewPannable { pannable: view.zoom > 1.0 }));
                out.push(Said::Restep);
            }
            adopt = Some(Event::ViewAdopted { zoom: view.zoom, pan_x: view.pan_x, pan_y: view.pan_y });
        }
        if !from_phone {
            (self.sent, self.reported) = (None, None);
        }
        // Emit ViewStatus (new zoom_base) BEFORE ViewAdopted so Transforms converts the adopted local crop with the new base.
        let caps_out = self.camera_caps(view, Some(cam), now);
        if caps_out.is_empty() && (self.family != old_family || self.zoom_auto != old_auto || adopt.is_some()) {
            self.sync(view, now, &mut out);
        } else {
            out.extend(caps_out);
        }
        if let Some(ev) = adopt {
            out.push(Said::Emit(ev));
        }
        if from_phone { by_phone(out) } else { out }
    }

    pub fn camera_caps(&mut self, view: &View, cam: Option<&Value>, now: f64) -> Vec<Said> {
        let caps = PhoneZoomCaps::from_camera(cam);
        let tags = cam.and_then(|c| c.get("cropTags")) == Some(&Value::Bool(true));
        let mut out = Vec::new();
        if caps != self.caps || tags != self.crop_tags {
            (self.caps, self.crop_tags) = (caps, tags);
            self.sync(view, now, &mut out);
            out.push(self.lens_boxes(view, false));
        }
        out
    }

    // ── The phone's share of the zoom ──

    /// _sync_zoom: split the framing between phone and desktop; the phone only hears about changes.
    fn sync(&mut self, view: &View, now: f64, out: &mut Vec<Said>) {
        let current = self.sent.map_or(1.0, |s| s.ratio);
        // With a preset's lens still to be switched to, the phone has no share and all the framing is done here
        let caps = self.caps.clone().filter(|_| self.source.is_some() && self.engaged && self.coming.is_none());
        let (zoom, px, py) = (view.zoom as f64, view.pan_x as f64, view.pan_y as f64);
        let split = split_zoom(zoom, px, py, caps.as_ref(), current);
        let (mut phone, mut desktop) = (split.phone, split.desktop);
        // Framed differently here since: the phone's own zoom is no longer the framing, and the share is worked out again
        let reported = match self.reported {
            Some((p, framing)) if framing == (view.zoom, view.pan_x, view.pan_y) => Some(p),
            _ => {
                self.reported = None;
                None
            }
        };
        if view.distortion.abs() >= 1e-6 {
            // Lens correction takes the centre of the arriving frame for the lens's and the frame's diagonal for its strength, which
            // only holds for the whole picture of the lens, so the phone keeps a neutral share and all the framing is done here
            phone = phone.map(|_| PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 });
            desktop = (zoom, px, py);
        } else if let Some(reported) = reported.filter(|_| phone.is_some() || self.adopted.is_some()) {
            phone = Some(reported);
            desktop = rest_within(zoom, px, py, &reported, true).unwrap_or((1.0, 0.0, 0.0));
        } else if !self.owner.is_empty() && phone.is_some() {
            (phone, desktop) = self.held(view, caps.as_ref(), current, split, now);
        }
        let preview = (self.crop_tags && self.engaged && self.source.is_some() && self.coming.is_none()).then_some(desktop);
        if preview.is_some() && phone.is_none() {
            phone = Some(PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 });
        }
        // The link coalesces zooms, so send both parts even when only the desktop crop moves.
        let send = match self.adopted {
            Some(adopted) => phone != Some(adopted),
            None => phone != self.sent || preview.is_some() && desktop != self.desktop,
        };
        if let Some(p) = phone.filter(|_| send) {
            out.push(Said::Zoom(p, preview));
        }
        if desktop != self.desktop {
            self.desktop = desktop;
            out.push(Said::Restep);
        }
        self.gate.follow(self.source.as_deref());
        self.advertise();
        if let Some(p) = phone.filter(|p| Some(*p) != self.sent) {
            if self.sent.is_none_or(|s| s.ratio != p.ratio) {
                self.sent_ratio_at = now;
            }
            // A lens that switches takes a while on the phone, so its frames are looked for as a crop's are
            match self.sent {
                Some(old) => self.gate.begin(old, p, (with_crop(view, rest(view, &old, desktop)), with_crop(view, desktop)), view, now),
                // A phone that tags its frames says where its picture is, from the first one: before its zoom has been applied that is whatever it had
                None if self.crop_tags => {
                    let neutral = PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 };
                    self.gate.begin(neutral, p, (with_crop(view, rest(view, &neutral, desktop)), with_crop(view, desktop)), view, now)
                }
                None => self.gate.end(),
            }
            out.push(Said::Restep);
            self.sent = Some(p);
        } else if self.gate.underway() {
            match self.gate.still_for(self.sent, now) {
                Some(old) => self.gate.retarget((with_crop(view, rest(view, &old, desktop)), with_crop(view, desktop)), view),
                None => self.gate.end(),
            }
            out.push(Said::Restep);
        }
        // A phone that tags its frames has each one cropped by its tag, against the view as it is now
        self.gate.aim(self.sent.filter(|_| self.crop_tags), with_crop(view, desktop), view);
        self.gate.asked(with_crop(view, desktop), phone_window(self.sent.as_ref()));
        out.push(self.view_status());
    }

    fn view_status(&self) -> Said {
        let streaming = self.source.is_some();
        let status = ViewStatus {
            streaming,
            caps: self.caps.clone().filter(|_| streaming),
            sent: self.sent,
            sent_ratio_at: self.sent_ratio_at,
            desktop_zoom: self.desktop.0,
            zoom_base: self.zoom_base(),
            zoom_min: self.zoom_min(),
            zoom_auto: streaming && self.zoom_auto,
            zoom_stops: self.zoom_stops(),
            from_phone: false,
        };
        Said::Emit(Event::ViewStatus { status: serde_json::to_value(status).unwrap_or(Value::Null) })
    }

    /// _held: while something steers the view the phone keeps what it was sent (a moving crop would make it hop lenses
    /// and lag behind) until the framing leaves it, or wants a clearly different one for HOLD_S.
    fn held(&mut self, view: &View, caps: Option<&PhoneZoomCaps>, current: f64, split: ZoomSplit, now: f64) -> (Option<PhoneZoom>, (f64, f64, f64)) {
        let (zoom, px, py) = (view.zoom as f64, view.pan_x as f64, view.pan_y as f64);
        let held = self.sent;
        if let Some(h) = held.filter(|_| self.gate.waiting()) {
            return (held, rest(view, &h, split.desktop)); // no new share until the last one has shown up
        }
        let rest = held.and_then(|h| rest_within(zoom, px, py, &h, false));
        let wide = (zoom / HOLD_SLACK).max(1.0); // room around the framing, so small moves stay on this computer
        let centre = (window_centre(zoom, px), window_centre(zoom, py));
        let Some(want) = split_zoom(wide, pan_for(centre.0, wide), pan_for(centre.1, wide), caps, current).phone else { return (split.phone, split.desktop) };
        let drifted = match held {
            None => true,
            Some(h) => {
                let off = (want.ratio * want.crop) / (h.ratio * h.crop);
                want.ratio != h.ratio || !(1.0 / HOLD_DRIFT..=HOLD_DRIFT).contains(&off)
            }
        };
        if let Some(rest) = rest {
            if !drifted {
                self.drift_since = None;
                return (held, rest);
            }
            let since = *self.drift_since.get_or_insert(now);
            if now - since < HOLD_S {
                return (held, rest);
            }
        }
        self.drift_since = None;
        match rest_within(zoom, px, py, &want, false) {
            Some(rest) => (Some(want), rest),
            None => (split.phone, split.desktop),
        }
    }

    fn lens_boxes(&self, view: &View, moved: bool) -> Said {
        let caps = self.caps.as_ref().filter(|_| self.source.is_some());
        let boxes = lens_boxes(caps, &Geometry::from(view)).into_iter()
            .map(|(label, x0, y0, x1, y1)| LensBox { label, x0: x0 as f32, y0: y0 as f32, x1: x1 as f32, y1: y1 as f32 }).collect();
        Said::Emit(Event::LensBoxes { boxes, moved })
    }
}

/// The phone's `zoom` control body.
pub fn zoom_body(p: &PhoneZoom, preview: Option<(f64, f64, f64)>) -> Value {
    let mut body = json!({"action": "zoom", "ratio": p.ratio, "crop": p.crop, "x": p.x, "y": p.y});
    if let Some((zoom, px, py)) = preview {
        body["preview_crop"] = json!(zoom);
        body["preview_x"] = json!(window_centre(zoom, px));
        body["preview_y"] = json!(window_centre(zoom, py));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zooms() -> Value {
        json!({"cameras": [{"id": "0", "current": true, "zoomRatioMax": 10.0, "cropZoomMax": 4.0, "freeformCrop": true}]})
    }

    fn sent(said: &[Said]) -> Vec<PhoneZoom> {
        said.iter().filter_map(|s| if let Said::Zoom(p, _) = s { Some(*p) } else { None }).collect()
    }

    fn change(zoom: Option<f32>, pan_x: Option<f32>, flip_h: Option<bool>) -> ViewChange {
        ViewChange { zoom, pan_x, flip_h, ..Default::default() }
    }

    #[test]
    fn a_lens_switched_from_here_has_its_zoom_told_again() {
        let cams = |current: &str| {
            let lens = |id: &str| json!({"id": id, "current": id == current, "facing": "back", "focalMm": 26, "zoomRatioMax": 10.0, "cropZoomMax": 4.0, "freeformCrop": true});
            json!({"cameras": [lens("0"), lens("2")]})
        };
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "phone", 1, 0.0);
        vc.phone_state(&view, &cams("0"), 0.0);
        let change = ViewChange { zoom: Some(2.0), ..Default::default() };
        assert!(!sent(&vc.set_view(&mut view, &change, 0.0)).is_empty());
        // The other lens at the same focal length, then the same one again
        for _ in 0..2 {
            assert_eq!(sent(&vc.camera_switched(&mut view, &cams("2")["cameras"][1], 0.0)).len(), 1);
        }
    }

    #[test]
    fn phone_framing_survives_rotation_until_the_computer_changes_it() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &lens(), 0.0);
        let zoom = PhoneZoom { ratio: 1.0, crop: 2.5, x: 0.5, y: 0.5 };
        let said = vc.phone_zoomed(&mut view, zoom, 1.0, true, 5.0);
        assert!(sent(&said).is_empty(), "the phone already has it: {said:?}");
        assert_eq!(view.zoom, 2.5);
        assert_eq!(vc.sent(), Some(zoom));
        assert_eq!(vc.shown(&view).zoom, 1.0, "the phone crops it all, so this computer doesn't");
        assert!(said.iter().any(|s| matches!(s, Said::Emit(Event::ViewChanged { .. }))));
        // The same zoom again changes nothing
        assert!(vc.phone_zoomed(&mut view, zoom, 1.0, true, 6.0).is_empty());
        // A pan to a corner is a framing too, and nothing is sent for it either
        let corner = PhoneZoom { ratio: 1.0, crop: 2.0, x: 0.3, y: 0.7 };
        let said = vc.phone_zoomed(&mut view, corner, 1.0, true, 7.0);
        assert!(sent(&said).is_empty());
        assert!(view.pan_x < 0.0 && view.pan_y > 0.0, "{view:?}");

        // A pinch on the phone: a longer ratio than this lens table would pick for that framing
        let zoom = PhoneZoom { ratio: 2.0, crop: 1.0, x: 0.5, y: 0.5 };
        let said = vc.phone_zoomed(&mut view, zoom, 1.0, true, 8.0);
        assert!(sent(&said).is_empty() && vc.sent() == Some(zoom));
        assert_eq!((view.zoom, view.pan_x, view.pan_y), (2.0, 0.0, 0.0));
        // The picture is rotated later: the framing is the same, so is the phone's share, and the phone is told nothing
        let said = vc.set_view(&mut view, &ViewChange { rotation: Some(Some(90)), ..Default::default() }, 9.0);
        assert!(sent(&said).is_empty(), "no other ratio goes back to the phone: {said:?}");
        assert_eq!(vc.sent(), Some(zoom));
        let said = vc.phone_state(&view, &lens(), 10.0);
        assert!(sent(&said).is_empty() && vc.sent() == Some(zoom), "nor does the lens table being read again");
        // Framed here is a new framing: the share is worked out from it
        let said = vc.set_view(&mut view, &change(Some(3.0), None, None), 11.0);
        assert_eq!(sent(&said).len(), 1);
        assert_ne!(vc.sent(), Some(zoom));
    }

    #[test]
    fn back_on_a_tile_the_zoom_the_phone_made_is_still_its_share() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &lens(), 0.0);
        let zoom = PhoneZoom { ratio: 2.0, crop: 1.0, x: 0.5, y: 0.5 };
        vc.phone_zoomed(&mut view, zoom, 1.0, true, 5.0);
        vc.focus_lost(&view, 6.0);
        vc.focus_gained(&view, "p1", 1, 7.0);
        vc.phone_state(&view, &lens(), 7.0);
        let said = vc.set_view(&mut view, &ViewChange { rotation: Some(Some(180)), ..Default::default() }, 8.0);
        assert!(sent(&said).is_empty() && vc.sent() == Some(zoom), "{said:?}");
    }

    #[test]
    fn a_steering_owner_keeps_the_view_from_a_zoom_the_phone_made() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &zooms(), 0.0);
        vc.set_view(&mut view, &change(Some(2.0), None, None), 1.0);
        vc.take("Auto framing");
        let said = vc.phone_zoomed(&mut view, PhoneZoom { ratio: 1.0, crop: 4.0, x: 0.5, y: 0.5 }, 1.0, true, 3.0);
        assert!(said.is_empty() && view.zoom == 2.0, "what steers the view keeps it");
    }

    #[test]
    fn photos_use_manual_framing_and_never_auto_frame_stretch_or_lens_correction() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.set_view(&mut view, &ViewChange { zoom: Some(4.0), pan_x: Some(0.25), pan_y: Some(-0.5), flip_h: Some(true),
            rotation: Some(Some(90)), stretch_x: Some(1.5), distortion: Some(0.75), ..Default::default() }, 0.0);
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.take("Auto framing");
        vc.steer(&mut view, "Auto framing", 7.0, -0.8, 0.9, 0.0);
        let photo = vc.photo_transform("p1", true);
        assert_eq!((photo.zoom, photo.pan_x, photo.pan_y), (4.0, 0.25, -0.5));
        assert!(photo.flip_h);
        assert_eq!(photo.rotation, 90);
        let whole = vc.photo_transform("p1", false);
        assert_eq!((whole.zoom, whole.pan_x, whole.pan_y), (1.0, 0.0, 0.0));
        assert!(whole.flip_h);
        assert_eq!(whole.rotation, 90);
    }

    #[test]
    fn a_photo_on_an_unfocused_stream_keeps_its_transforms_and_accounts_for_the_optical_lens() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.set_view(&mut view, &change(Some(4.0), Some(0.0), Some(true)), 0.0);
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.sent = Some(PhoneZoom { ratio: 2.0, crop: 1.5, x: 0.5, y: 0.5 });
        assert_eq!(vc.photo_transform("p1", true).for_lens(vc.photo_lens_ratio("p1")).zoom, 2.0);
        vc.focus_lost(&view, 0.0);
        vc.set_view(&mut view, &change(Some(1.0), None, Some(false)), 0.0);
        vc.stream_start(&view, "p2", 2, 0.0);
        let photo = vc.photo_transform("p1", true);
        assert_eq!(photo.for_lens(vc.photo_lens_ratio("p1")).zoom, 2.0);
        assert!(photo.flip_h);
        assert!(!vc.photo_transform("p2", false).flip_h);
    }

    #[test]
    fn without_anything_setting_a_view_the_phone_is_left_alone_and_frames_go_through() {
        let (mut vc, view) = (ViewController::new(), View::default());
        let mut said = vc.stream_start(&view, "p1", 1, 0.0);
        said.extend(vc.phone_state(&view, &zooms(), 0.0));
        assert!(sent(&said).is_empty());
        assert_eq!(vc.shown(&view), view);
        assert!(telescope_core::view_step::steps(&vc.frame_snapshot(&view).0).is_empty(), "no step, so a frame goes through as it is");
    }

    #[test]
    fn taking_the_view_moves_zoom_and_pan_but_leaves_flip_and_rotation_manual() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        let mut said = vc.set_view(&mut view, &change(Some(2.0), Some(0.5), None), 0.0);
        let (took, s) = vc.take("Auto framing");
        assert!(took);
        said.extend(s);
        assert!(!vc.take("Something else").0);
        said.extend(vc.steer(&mut view, "Auto framing", 3.0, -0.2, 0.1, 0.0));
        said.extend(vc.steer(&mut view, "Something else", 1.0, 0.0, 0.0, 0.0)); // ignored: it hasn't got the view
        said.extend(vc.set_view(&mut view, &change(Some(1.5), None, Some(true)), 0.0)); // the flip goes through, the zoom waits
        assert_eq!(view, View { zoom: 3.0, pan_x: -0.2, pan_y: 0.1, flip_h: true, ..View::default() });
        said.extend(vc.release(&mut view, "Auto framing", 0.0));
        assert_eq!(view, View { zoom: 1.5, pan_x: 0.5, flip_h: true, ..View::default() });
        let taken: Vec<String> = said.iter().filter_map(|s| if let Said::Emit(Event::ViewTaken { owner }) = s { Some(owner.clone()) } else { None }).collect();
        assert_eq!(taken, ["Auto framing", ""]);
        let last = said.iter().rev().find_map(|s| if let Said::Emit(Event::ViewChanged { view }) = s { Some(view.clone()) } else { None });
        assert_eq!(last, Some(view));
    }

    /// A stream whose lens zooms itself, steered to 2x.
    fn steered() -> (ViewController, View, Vec<PhoneZoom>) {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        let mut said = vc.stream_start(&view, "p1", 1, 100.0);
        said.extend(vc.phone_state(&view, &zooms(), 100.0));
        said.extend(vc.take("Auto framing").1);
        said.extend(vc.steer(&mut view, "Auto framing", 2.0, 0.0, 0.0, 100.0));
        (vc, view, sent(&said))
    }

    #[test]
    fn steering_alone_wakes_the_phone_up_to_its_share() {
        let (vc, _, sent) = steered();
        assert_eq!(sent, [PhoneZoom { ratio: 1.0, crop: 1.4286, x: 0.5, y: 0.5 }]); // with room to move
        assert!((vc.desktop.0 - 1.4).abs() < 1e-3);
    }

    #[test]
    fn small_steers_move_on_this_computer_and_leave_the_phone_alone() {
        let (mut vc, mut view, mut all) = steered();
        for pan in [0.05, 0.1, -0.1, 0.0] {
            all.extend(sent(&vc.steer(&mut view, "Auto framing", 2.1, pan, pan, 100.0)));
        }
        assert_eq!(all.len(), 1);
    }

    #[test]
    fn a_steady_new_framing_gets_a_new_phone_share_after_a_while() {
        let (mut vc, mut view, mut all) = steered();
        all.extend(sent(&vc.steer(&mut view, "Auto framing", 3.0, 0.0, 0.0, 100.0))); // still fits, just tighter
        assert_eq!(all.len(), 1);
        all.extend(sent(&vc.steer(&mut view, "Auto framing", 3.0, 0.0, 0.0001, 102.5)));
        assert_eq!(all.len(), 2);
        assert!((all[1].crop - 3.0 / 1.4).abs() < 1e-3);
    }

    #[test]
    fn a_framing_the_phone_share_cant_show_gets_one_at_once() {
        let (mut vc, mut view, _) = steered();
        let now = sent(&vc.steer(&mut view, "Auto framing", 1.0, 0.0, 0.0, 100.0));
        assert_eq!(now.last().map(|p| p.crop), Some(1.0));
        assert_eq!(vc.desktop, (1.0, 0.0, 0.0));
    }

    #[test]
    fn releasing_puts_back_the_manual_zoom() {
        let (mut vc, mut view, _) = steered();
        let said = sent(&vc.release(&mut view, "Auto framing", 100.0));
        assert_eq!(view.zoom, 1.0);
        assert_eq!(said.last().map(|p| p.crop), Some(1.0));
    }

    #[test]
    fn the_phone_gets_its_share_of_a_manual_zoom_and_the_transforms_card_hears_it() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &zooms(), 0.0);
        let said = vc.set_view(&mut view, &change(Some(3.0), None, None), 5.0);
        // The first set_view engages the phone at the old zoom, then moves, as Python's does
        assert_eq!(sent(&said).last(), Some(&PhoneZoom { ratio: 1.0, crop: 3.0, x: 0.5, y: 0.5 }));
        assert_eq!(vc.shown(&view).zoom, 1.0, "the phone crops it all, so this computer doesn't");
        let status = said.iter().rev().find_map(|s| if let Said::Emit(Event::ViewStatus { status }) = s { Some(status.clone()) } else { None }).unwrap();
        assert_eq!(status["streaming"], true);
        assert_eq!(status["sent_ratio_at"], 5.0);
        // The stream ends: everything is cropped here again
        vc.stream_stop(&view, 6.0);
        assert_eq!(vc.shown(&view).zoom, 3.0);
    }

    #[test]
    fn coming_back_to_a_stream_keeps_what_its_phone_was_sent() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &zooms(), 0.0);
        vc.set_view(&mut view, &change(Some(3.0), None, None), 0.0);
        vc.focus_lost(&view, 1.0);
        assert!(sent(&vc.focus_gained(&view, "p1", 1, 2.0)).is_empty(), "the phone still crops what it was sent");
        assert_eq!(vc.shown(&view).zoom, 1.0);
    }

    /// Something that shows a shift: blobs, the same every run.
    fn scene(u: f64, v: f64) -> u8 {
        let cell = |x: i64, y: i64| ((x.wrapping_mul(7_919) ^ y.wrapping_mul(104_729)).wrapping_mul(2_654_435_761) >> 13 & 255) as f64;
        let (x, y) = (u * 32.0, v * 18.0);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let top = cell(x0, y0) * (1.0 - fx) + cell(x0 + 1, y0) * fx;
        let bottom = cell(x0, y0 + 1) * (1.0 - fx) + cell(x0 + 1, y0 + 1) * fx;
        (top * (1.0 - fy) + bottom * fy) as u8
    }

    /// What the phone sends for a share: that part of the full view, at the stream's size.
    fn from_phone(share: &PhoneZoom) -> telescope_core::frame::Frame {
        use telescope_core::frame::{Frame, PixelFormat};
        use telescope_core::view::{phone_window, window};
        let (zoom, px, py) = phone_window(Some(share));
        let ((x0, w), (y0, h)) = (window(zoom, px), window(zoom, py));
        let (fw, fh) = (320u32, 180u32);
        let data = (0..fw * fh).flat_map(|i| {
            let (u, v) = ((i % fw) as f64 / fw as f64, (i / fw) as f64 / fh as f64);
            let g = scene(x0 + u * w, y0 + v * h);
            [g, g, g, 255]
        }).collect();
        Frame::new(fw, fh, PixelFormat::Rgba, data)
    }

    fn on_a_share() -> (ViewController, View, PhoneZoom) {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &zooms(), 0.0);
        vc.take("Auto framing");
        vc.steer(&mut view, "Auto framing", 3.0, 0.0, 0.0, 0.0);
        let old = vc.sent.unwrap();
        (vc, view, old)
    }

    #[test]
    fn manual_zoom_keeps_buffered_frames_in_the_old_phone_crop() {
        let (mut vc, mut view) = engaged();
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &zooms(), 0.0);
        let gate = vc.gate();
        let old = vc.sent.unwrap();
        gate.for_frame_snapshot("p1", &from_phone(&old), 0.0, false);
        vc.set_view(&mut view, &change(Some(3.0), None, None), 0.01);
        let new = vc.sent.unwrap();
        assert!(gate.waiting());
        for i in 0..3 {
            gate.for_frame_snapshot("p1", &from_phone(&old), 0.02 + i as f64 * 0.01, false);
            let (desktop, source_crop) = vc.frame_snapshot(&view);
            assert_eq!(desktop.zoom, 3.0);
            assert_eq!(source_crop, telescope_core::view::phone_window(Some(&old)));
        }
        vc.set_view(&mut view, &change(None, None, Some(true)), 0.05);
        assert!(gate.waiting(), "a manual flip must retain the pending phone crop");
        let (desktop, source_crop) = gate.for_frame_snapshot("p1", &from_phone(&new), 0.06, false).unwrap();
        assert!(!gate.waiting());
        assert_eq!(desktop.zoom, 1.0);
        assert!(desktop.flip_h);
        assert_eq!(source_crop, telescope_core::view::phone_window(Some(&new)));
    }

    #[test]
    fn another_manual_zoom_starts_from_the_crop_that_has_arrived() {
        let (mut vc, mut view) = engaged();
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &zooms(), 0.0);
        let gate = vc.gate();
        let old = vc.sent.unwrap();
        gate.for_frame_snapshot("p1", &from_phone(&old), 0.0, false);
        vc.set_view(&mut view, &change(Some(3.0), None, None), 0.01);
        gate.for_frame_snapshot("p1", &from_phone(&old), 0.02, false);
        vc.set_view(&mut view, &change(Some(4.0), None, None), 0.03);
        let (desktop, source_crop) = vc.frame_snapshot(&view);
        assert_eq!(desktop.zoom, 4.0);
        assert_eq!(source_crop, telescope_core::view::phone_window(Some(&old)));
    }

    #[test]
    fn a_new_phone_share_is_cropped_for_only_once_its_frames_arrive() {
        let (mut vc, mut view, old) = on_a_share();
        let gate = vc.gate();
        gate.for_frame_snapshot("p1", &from_phone(&old), 0.0, false);
        vc.steer(&mut view, "Auto framing", 3.0, 0.22, 0.0, 0.01); // just past the side of what the phone sends: a new share at once
        let new = vc.sent.unwrap();
        assert!(new != old && gate.waiting());
        let late = rest_within(3.0, 0.22, 0.0, &old, true).unwrap();
        let fresh = vc.shown(&view);
        assert!((fresh.pan_x - late.1 as f32).abs() > 0.5, "the new share's crop is far from the old one's: {fresh:?} {late:?}");
        for i in 0..3 {
            gate.for_frame_snapshot("p1", &from_phone(&old), 0.02 + i as f64 * 0.01, false); // the phone hasn't caught up yet
            assert!(gate.waiting());
            assert_eq!(vc.frame_snapshot(&view).0.pan_x, late.1 as f32, "the old crop stays on the old frames");
        }
        let (swapped, source_crop) = gate.for_frame_snapshot("p1", &from_phone(&new), 0.06, false).expect("the crop changes on this very frame");
        assert_eq!(source_crop, telescope_core::view::phone_window(Some(&new)));
        assert!(!gate.waiting());
        assert_eq!((swapped.zoom, swapped.pan_x), (fresh.zoom, fresh.pan_x));
        assert_eq!(vc.frame_snapshot(&view).0.pan_x, fresh.pan_x);
    }

    #[test]
    fn a_handover_gives_up_waiting_after_a_while() {
        let (mut vc, mut view, old) = on_a_share();
        let gate = vc.gate();
        vc.steer(&mut view, "Auto framing", 3.0, 0.6, 0.0, 100.0);
        assert!(gate.waiting());
        gate.for_frame_snapshot("p1", &from_phone(&old), 100.1, false);
        assert!(gate.waiting());
        gate.for_frame_snapshot("p1", &from_phone(&old), 102.1, false);
        assert!(!gate.waiting());
    }

    #[test]
    fn frames_of_another_stream_say_nothing_about_this_ones_share() {
        let (mut vc, mut view, old) = on_a_share();
        let gate = vc.gate();
        vc.steer(&mut view, "Auto framing", 3.0, 0.6, 0.0, 1.0);
        assert_eq!(gate.for_frame_snapshot("p2", &from_phone(&old), 9.0, false), None);
        assert!(gate.waiting());
    }

    #[test]
    fn steps_put_in_while_it_waits_get_the_crop_of_the_moment_back() {
        let (mut vc, mut view, old) = on_a_share();
        let gate = vc.gate();
        vc.steer(&mut view, "Auto framing", 3.0, 0.22, 0.0, 1.0);
        assert!(gate.for_frame_snapshot("p1", &from_phone(&old), 1.0, false).is_some());
        assert_eq!(gate.for_frame_snapshot("p1", &from_phone(&old), 1.01, false), None, "already in place");
        assert_eq!(gate.for_frame_snapshot("p1", &from_phone(&old), 1.02, true), Some(vc.frame_snapshot(&view)));
    }

    #[test]
    fn rest_within_says_what_this_computer_crops_from_a_phone_share() {
        let centre = PhoneZoom { ratio: 1.0, crop: 2.0, x: 0.5, y: 0.5 };
        assert_eq!(rest_within(2.0, 0.0, 0.0, &centre, false), Some((1.0, 0.0, 0.0)));
        let rest = rest_within(4.0, 0.3, 0.0, &centre, false).unwrap();
        assert!((rest.0 - 2.0).abs() < 1e-9 && rest.1 > 0.0 && rest.2.abs() < 1e-9);
        assert_eq!(rest_within(1.5, 0.0, 0.0, &centre, false), None, "wider than what the phone sends");
        assert_eq!(rest_within(4.0, 1.0, 0.0, &centre, false), None, "off its edge");
    }

    #[test]
    fn a_stream_that_started_again_behind_the_panels_is_told_again() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &zooms(), 0.0);
        vc.set_view(&mut view, &change(Some(3.0), None, None), 0.0);
        vc.focus_lost(&view, 1.0);
        vc.focus_gained(&view, "p1", 2, 2.0);
        assert_eq!(vc.shown(&view).zoom, 3.0, "this stream's phone hasn't been sent anything");
    }

    /// A stream whose current lens zooms itself and has a longer one at 3.7x.
    fn lens() -> Value {
        json!({"cameras": [{"id": "0", "current": true, "zoomRatioMax": 10.0, "cropZoomMax": 4.0, "freeformCrop": true, "lensZooms": [3.7]}]})
    }

    /// A controller that something has set a view on, as the Transforms card does when its settings load.
    fn engaged() -> (ViewController, View) {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.set_view(&mut view, &change(Some(1.0), None, None), 0.0);
        (vc, view)
    }

    #[test]
    fn preview_follows_zoom_and_pan_between_lens_switches() {
        let (mut vc, mut view) = engaged();
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.camera_caps(&view, Some(&json!({"cropTags": true, "zoomRatioMax": 8.0, "lensZooms": [3.0]})), 0.0);
        let mut set = |zoom, pan| {
            vc.set_view(&mut view, &change(Some(zoom), Some(pan), None), 0.0).into_iter().find_map(|s| match s {
                Said::Zoom(p, preview) => Some(zoom_body(&p, preview)),
                _ => None,
            }).unwrap()
        };
        let wide = set(2.0, 0.5);
        assert_eq!(wide["ratio"], 1.0);
        assert_eq!(wide["preview_crop"], 2.0);
        assert_eq!(wide["preview_x"], 0.625);
        assert_eq!(set(2.0, -0.5)["preview_x"], 0.375);
        let long = set(6.0, 0.0);
        assert_eq!(long["ratio"], 3.0);
        assert_eq!(long["preview_crop"], 2.0);
        assert_eq!(set(3.0, 0.0)["preview_crop"], 1.0);
    }

    #[test]
    fn a_phone_without_tags_is_told_only_when_its_share_changes() {
        let (mut vc, mut view) = engaged();
        let mut said = vc.stream_start(&view, "p1", 1, 0.0);
        assert!(sent(&said).is_empty(), "no caps yet: nothing to tell it");
        said.extend(vc.phone_state(&view, &zooms(), 0.0));
        said.extend(vc.phone_state(&view, &zooms(), 0.0));
        said.extend(vc.set_view(&mut view, &change(Some(3.0), None, None), 0.0));
        assert_eq!(sent(&said), [PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 }, PhoneZoom { ratio: 1.0, crop: 3.0, x: 0.5, y: 0.5 }]);
        assert_eq!(vc.desktop, (1.0, 0.0, 0.0));
    }

    #[test]
    fn with_lens_correction_on_the_phone_stays_on_its_whole_picture_and_this_computer_crops() {
        let (mut vc, mut view) = engaged();
        let mut said = vc.stream_start(&view, "p1", 1, 0.0);
        said.extend(vc.phone_state(&view, &lens(), 0.0));
        said.extend(vc.set_view(&mut view, &change(Some(3.0), None, None), 0.0));
        assert_eq!(vc.sent().unwrap().crop, 3.0, "without the correction the phone crops");
        // Turning it on takes the phone back to the whole picture, and the crop moves here
        said.clear();
        said.extend(vc.set_view(&mut view, &ViewChange { distortion: Some(0.5), ..Default::default() }, 1.0));
        assert_eq!(sent(&said), [PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 }]);
        assert_eq!(vc.desktop, (3.0, 0.0, 0.0));
        said.clear();
        said.extend(vc.set_view(&mut view, &change(Some(5.0), Some(0.5), None), 2.0));
        assert!(sent(&said).is_empty(), "later zooms and pans stay on this computer");
        assert_eq!(vc.desktop, (5.0, 0.5, 0.0));
        // And off again, the phone takes its share back
        said.extend(vc.set_view(&mut view, &ViewChange { distortion: Some(0.0), ..Default::default() }, 3.0));
        assert!(sent(&said).iter().any(|p| p.crop > 1.0));
    }

    #[test]
    fn this_computer_crops_everything_without_a_phone_that_zooms() {
        let (mut vc, mut view) = engaged();
        let mut said = vc.stream_start(&view, "p1", 1, 0.0);
        said.extend(vc.phone_state(&view, &json!({"cameras": [{"id": "0", "current": true, "zoomRatioMax": 4.0}]}), 0.0));
        said.extend(vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0));
        said.extend(vc.stream_stop(&view, 0.0));
        assert_eq!(vc.desktop, (2.0, 0.0, 0.0));
        said.extend(vc.stream_start(&view, "p1", 1, 0.0));
        said.extend(vc.camera_caps(&view, Some(&json!({"id": "2"})), 0.0)); // a lens that can't zoom itself
        assert_eq!(vc.desktop, (2.0, 0.0, 0.0));
        assert_eq!(sent(&said), [PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 }], "a ratio alone picks no lens");
    }

    #[test]
    fn back_on_a_tile_the_phone_isnt_told_its_zoom_again_but_after_a_real_stop_it_is() {
        let (mut vc, view) = engaged();
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &zooms(), 0.0);
        vc.focus_lost(&view, 1.0);
        let mut said = vc.focus_gained(&view, "p1", 1, 2.0);
        said.extend(vc.phone_state(&view, &zooms(), 2.0));
        assert!(sent(&said).is_empty());
        vc.stream_stop(&view, 3.0);
        let mut said = vc.focus_gained(&view, "p1", 1, 4.0);
        said.extend(vc.phone_state(&view, &zooms(), 4.0));
        assert_eq!(sent(&said), [PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 }]);
    }

    #[test]
    fn the_preview_hears_about_the_lens_boxes_and_the_pan() {
        let boxes_of = |said: &[Said]| said.iter().rev().find_map(|s| if let Said::Emit(Event::LensBoxes { boxes, moved }) = s { Some((boxes.clone(), *moved)) } else { None });
        let pannable = |said: &[Said]| said.iter().rev().find_map(|s| if let Said::Emit(Event::ViewPannable { pannable }) = s { Some(*pannable) } else { None });
        let (mut vc, mut view) = engaged();
        let mut said = vc.stream_start(&view, "p1", 1, 0.0);
        said.extend(vc.phone_state(&view, &lens(), 0.0));
        let (boxes, moved) = boxes_of(&said).unwrap();
        assert_eq!((boxes[0].label.as_str(), moved), ("3.7\u{d7}", false), "new lens data: no flash");
        let said = vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0);
        assert_eq!((boxes_of(&said).unwrap().1, pannable(&said)), (true, Some(true)));
        let said = vc.stream_stop(&view, 0.0);
        assert_eq!(boxes_of(&said), Some((Vec::new(), false)));
    }

    fn tagged_lens() -> Value {
        json!({"cameras": [{"id": "0", "current": true, "zoomRatioMax": 10.0, "cropZoomMax": 4.0, "freeformCrop": true, "lensZooms": [3.7], "cropTags": true}]})
    }

    #[test]
    fn the_crop_tags_flag_follows_the_phone_in_focus() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0);
        vc.stream_start(&view, "new", 1, 0.0);
        vc.phone_state(&view, &tagged_lens(), 0.0);
        assert!(vc.crop_tags);
        vc.focus_lost(&view, 1.0);
        assert!(!vc.crop_tags, "nothing is focused");
        vc.stream_start(&view, "other", 1, 1.0);
        vc.phone_state(&view, &lens(), 1.0);
        assert!(!vc.crop_tags);
        vc.focus_lost(&view, 2.0);
        vc.focus_gained(&view, "new", 1, 2.0);
        assert!(vc.crop_tags, "back on the tagging phone");
        vc.focus_lost(&view, 3.0);
        vc.focus_gained(&view, "other", 1, 3.0);
        assert!(!vc.crop_tags, "the other app sends no tags");
    }

    #[test]
    fn a_reconnected_tagging_phone_is_followed_by_its_tags_from_the_first_frame() {
        let (mut vc, mut view) = engaged();
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &tagged_lens(), 0.0);
        vc.set_view(&mut view, &change(Some(3.0), None, None), 0.1);
        let new = vc.sent.unwrap();
        let gate = vc.gate();
        vc.stream_start(&view, "p1", 2, 5.0);
        assert_eq!(vc.sent, Some(new), "told again");
        assert!(gate.waiting(), "frames before the phone applies it are not cropped for it");
        let neutral = PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 };
        gate.for_frame_snapshot("p1", &from_phone(&neutral), 5.01, false);
        assert!(gate.waiting());
        gate.for_frame_snapshot("p1", &from_phone(&new), 5.05, false);
        assert!(!gate.waiting());
    }

    fn tagged(share: &PhoneZoom) -> telescope_core::frame::Frame {
        let mut frame = from_phone(share);
        frame.phone_share = Some(*share);
        frame
    }

    /// The zoom a frame cropped by the phone to `crop` and here by `view` ends up at.
    fn total((view, crop): (View, (f64, f64, f64))) -> f64 {
        view.zoom.max(1.0) as f64 * crop.0
    }

    /// Two 26 and 51 mm lenses that tag their frames, the one named streaming.
    fn tagging_pair(current: &str) -> Value {
        let lens = |id: &str, mm: u32| json!({"id": id, "current": id == current, "facing": "back", "focalMm": mm, "zoomRatioMax": 8.0, "cropZoomMax": 4.0, "freeformCrop": true, "cropTags": true});
        let front = json!({"id": "1", "current": current == "1", "facing": "front", "focalMm": 30});
        json!({"cameras": [lens("0", 26), lens("2", 51), front]})
    }

    /// A frame `lens` took with `share`, as a phone that names its lenses sends it.
    fn named(lens: &str, share: &PhoneZoom) -> telescope_core::frame::Frame {
        let mut frame = tagged(share);
        frame.phone_lens = Some(lens.into());
        frame
    }

    /// The zoom that frame is shown at, at `ms`.
    fn zoom_at(gate: &ViewGate, view: &View, lens: &str, share: &PhoneZoom, ms: u64) -> f64 {
        // With nothing to say about this frame, it goes through the steps made from the window's view
        gate.for_frame_snapshot("p1", &named(lens, share), ms as f64 / 1000.0, true).map_or(view.zoom as f64, total)
    }

    /// The zoom the next frame from the first lens puts in place, when it changes what is there.
    fn change_at(gate: &ViewGate, ms: u64) -> Option<f64> {
        gate.for_frame_snapshot("p1", &named("0", &NEUTRAL), ms as f64 / 1000.0, false).map(total)
    }

    const NEUTRAL: PhoneZoom = PhoneZoom { ratio: 1.0, crop: 1.0, x: 0.5, y: 0.5 };

    /// A stream on the first of two lenses with a frame shown, then a preset for `lens` at `zoom`.
    fn preset_on_a_stream(lens: &str, zoom: f32) -> (ViewController, View, Arc<ViewGate>) {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &tagging_pair("0"), 0.0);
        let gate = vc.gate();
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 1000), 1.0);
        vc.hold_for_lens(&view, Some(lens));
        let said = vc.set_view(&mut view, &change(Some(zoom), None, None), 1.0);
        assert!(sent(&said).is_empty(), "the phone isn't zoomed before it is told to switch: {said:?}");
        (vc, view, gate)
    }

    /// A preset for the second lens at 2x applied with nothing streaming, then the stream on the first.
    fn preset_before_the_stream() -> (ViewController, View, Arc<ViewGate>) {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0);
        let said = vc.stream_start(&view, "p1", 1, 0.0);
        assert!(sent(&said).is_empty(), "{said:?}");
        let gate = vc.gate();
        (vc, view, gate)
    }

    /// The zoom a frame `lens` took at `ms` is shown at.
    fn zoom_taken(gate: &ViewGate, lens: &str, share: &PhoneZoom, ms: u64) -> f64 {
        let mut frame = named(lens, share);
        frame.capture_ns = Some(ms * 1_000_000);
        total(gate.for_frame_snapshot("p1", &frame, ms as f64 / 1000.0, true).unwrap())
    }

    /// The zoom a frame `lens` marked with the switch `number` is shown at, at `ms`.
    fn zoom_marked(gate: &ViewGate, lens: &str, number: u32, share: &PhoneZoom, ms: u64) -> f64 {
        let mut frame = named(lens, share);
        frame.phone_lens.as_mut().unwrap().switch = number;
        total(gate.for_frame_snapshot("p1", &frame, ms as f64 / 1000.0, true).unwrap())
    }

    #[test]
    fn a_preset_back_to_the_lens_on_screen_waits_for_a_picture_from_after_the_switch() {
        let (mut vc, mut view, gate) = preset_on_a_stream("2", 2.0);
        vc.lens_asked("2", 11);
        vc.hold_for_lens(&view, Some("0"));
        vc.set_view(&mut view, &change(Some(3.0), None, None), 1.01);
        assert_eq!(zoom_marked(&gate, "0", 10, &NEUTRAL, 1020), 1.0, "before the switch back is queued");
        vc.lens_asked("0", 12);
        vc.lens_switched(11, 1.1);
        vc.lens_switched(12, 1.3);
        assert_eq!(zoom_marked(&gate, "0", 10, &NEUTRAL, 1350), 1.0, "buffered, from before either switch");
        assert_eq!(zoom_marked(&gate, "2", 11, &NEUTRAL, 1400), 1.0, "the first preset's lens");
        assert_eq!(zoom_marked(&gate, "0", 12, &NEUTRAL, 1600), 3.0);
    }

    #[test]
    fn an_earlier_pick_of_the_same_lens_doesnt_end_the_wait_for_a_later_one() {
        let (mut vc, mut view, gate) = preset_on_a_stream("2", 2.0);
        vc.lens_asked("2", 11);
        vc.hold_for_lens(&view, Some("0"));
        vc.lens_asked("0", 12);
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(4.0), None, None), 1.02);
        vc.lens_asked("2", 13);
        vc.lens_switched(11, 1.1);
        assert_eq!(zoom_marked(&gate, "2", 11, &NEUTRAL, 1200), 1.0, "the first switch to it");
        assert_eq!(zoom_marked(&gate, "0", 12, &NEUTRAL, 5000), 1.0, "its answer started no short wait");
        assert_eq!(zoom_marked(&gate, "2", 13, &NEUTRAL, 5100), 4.0);
    }

    #[test]
    fn a_held_picture_is_cropped_by_what_each_frame_says_the_phone_did() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &tagging_pair("0"), 0.0);
        let said = vc.set_view(&mut view, &change(Some(2.0), None, None), 0.5);
        let share = *sent(&said).last().unwrap();
        assert_eq!(share.crop, 2.0);
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(4.0), None, None), 1.0);
        let gate = vc.gate();
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 1033), 2.0, "the phone hasn't zoomed yet");
        assert_eq!(zoom_taken(&gate, "0", &share, 1066), 2.0, "it has");
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 1100), 2.0, "and back");
    }

    #[test]
    fn a_reconnect_keeps_waiting_for_the_presets_lens() {
        let (mut vc, mut view, gate) = preset_on_a_stream("2", 2.0);
        let said = vc.camera_switched(&mut view, &tagging_pair("2")["cameras"][1], 1.04);
        let share = *sent(&said).last().unwrap();
        vc.stream_start(&view, "p1", 1, 1.5);
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 1600), 1.0, "the old lens after the reconnect");
        assert_eq!(zoom_taken(&gate, "2", &share, 1800), 2.0, "the new one");
    }

    #[test]
    fn the_short_wait_starts_when_the_phone_answers_the_switch() {
        let (mut vc, mut view, gate) = preset_on_a_stream("2", 2.0);
        vc.camera_switched(&mut view, &tagging_pair("2")["cameras"][1], 1.04);
        vc.lens_asked("2", 11);
        vc.phone_state(&view, &tagging_pair("2"), 1.1);
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 6000), 1.0, "a switch still queued behind another control");
        vc.lens_switched(11, 7.0);
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 9900), 1.0);
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 10100), 2.0, "given up 3 s after the answer");
    }

    #[test]
    fn a_late_answer_still_gets_its_three_seconds() {
        let (mut vc, view, gate) = preset_on_a_stream("2", 2.0);
        vc.lens_asked("2", 11);
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 1000), 1.0, "{view:?}");
        vc.lens_switched(11, 10.5);
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 13400), 1.0, "past 10 s from the first frame");
        assert_eq!(zoom_taken(&gate, "0", &NEUTRAL, 13600), 2.0);
    }

    #[test]
    fn a_lens_the_phone_doesnt_list_neither_ends_nor_drops_the_wait() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &tagging_pair("0"), 0.0);
        let gate = vc.gate();
        for k in 0..20 {
            gate.for_frame_snapshot("p1", &named("junk", &NEUTRAL), 0.5 + f64::from(k) * 0.03, false);
        }
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(2.0), None, None), 1.2);
        assert_eq!(zoom_taken(&gate, "junk", &NEUTRAL, 1230), 1.0, "one odd mark mid-wait");
        assert_eq!(zoom_taken(&gate, "2", &NEUTRAL, 1260), 2.0);
    }

    #[test]
    fn a_frame_without_its_mark_doesnt_drop_the_wait_on_a_marked_stream() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0);
        vc.stream_start(&view, "p1", 1, 0.0);
        let gate = vc.gate();
        for k in 0..12 {
            gate.for_frame_snapshot("p1", &named("2", &NEUTRAL), 0.1 + f64::from(k) * 0.03, true);
        }
        assert_eq!(total(gate.for_frame_snapshot("p1", &tagged(&NEUTRAL), 0.5, true).unwrap()), 1.0);
    }

    #[test]
    fn a_phone_that_restarted_during_a_reconnect_is_taken_by_its_lens() {
        let (mut vc, view, gate) = preset_on_a_stream("2", 2.0);
        vc.lens_asked("2", 11);
        assert_eq!(zoom_marked(&gate, "2", 0, &NEUTRAL, 1100), 1.0, "no restart: the control isn't carried out yet");
        vc.stream_start(&view, "p1", 1, 1.5);
        assert_eq!(zoom_marked(&gate, "0", 0, &NEUTRAL, 1600), 1.0, "the old lens");
        assert_eq!(zoom_marked(&gate, "2", 0, &NEUTRAL, 1700), 2.0, "the lens asked for, counted from nothing");
    }

    #[test]
    fn nothing_is_waited_out_before_the_camera_list_has_come() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0);
        vc.stream_start(&view, "p1", 1, 0.0);
        let gate = vc.gate();
        let early: Vec<f64> = (0..15).map(|k| total(gate.for_frame_snapshot("p1", &named("2", &NEUTRAL), 0.1 + f64::from(k) * 0.03, true).unwrap())).collect();
        assert_eq!(early, [1.0; 15], "no list says yet that \"2\" is a lens");
        vc.phone_state(&view, &tagging_pair("2"), 0.6);
        assert_eq!(zoom_taken(&gate, "2", &NEUTRAL, 700), 2.0);
    }

    #[test]
    fn a_presets_zoom_waits_for_the_new_lenss_picture() {
        let (mut vc, mut view, gate) = preset_on_a_stream("2", 2.0);
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 1033), 1.0, "the old lens, before the switch goes");
        let said = vc.camera_switched(&mut view, &tagging_pair("2")["cameras"][1], 1.04);
        let share = *sent(&said).last().unwrap();
        assert_eq!(share.crop, 2.0);
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 1500), 1.0, "the old lens, late and with frames skipped");
        assert_eq!(zoom_at(&gate, &view, "1", &NEUTRAL, 1600), 1.0, "another lens the phone went to by itself");
        assert_eq!(zoom_at(&gate, &view, "2", &share, 1800), 2.0, "the new lens");
        assert_eq!(zoom_at(&gate, &view, "2", &NEUTRAL, 1833), 2.0, "the new lens before the phone has zoomed it");
    }

    #[test]
    fn a_presets_zoom_from_before_the_stream_waits_for_its_lens() {
        let (mut vc, mut view, gate) = preset_before_the_stream();
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 100), 1.0, "the lens the phone opened with");
        let said = vc.phone_state(&view, &tagging_pair("0"), 0.2);
        assert!(sent(&said).is_empty(), "{said:?}");
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 300), 1.0);
        let said = vc.camera_switched(&mut view, &tagging_pair("2")["cameras"][1], 0.31);
        let share = *sent(&said).last().unwrap();
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 333), 1.0, "still the old lens");
        // A camera closing can leave its last frame without a tag
        gate.for_frame_snapshot("p1", &from_phone(&NEUTRAL), 0.366, false);
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 400), 1.0, "the old lens after a frame with no tag");
        assert_eq!(zoom_at(&gate, &view, "2", &share, 1100), 2.0, "the preset's lens");
    }

    #[test]
    fn a_second_preset_keeps_the_framing_the_old_lens_has() {
        let (mut vc, mut view, gate) = preset_on_a_stream("2", 2.0);
        vc.hold_for_lens(&view, Some("1"));
        vc.set_view(&mut view, &change(Some(3.0), None, None), 1.01);
        vc.lens_asked("1", 12);
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 1033), 1.0, "the old lens");
        assert_eq!(zoom_marked(&gate, "2", 11, &NEUTRAL, 1600), 1.0, "the first preset's lens doesn't get the second's zoom");
        assert_eq!(zoom_marked(&gate, "1", 12, &NEUTRAL, 2200), 3.0, "the second preset's lens");
    }

    #[test]
    fn a_hold_ended_by_an_unanswered_state_request_reaches_the_picture() {
        let (mut vc, view, gate) = preset_before_the_stream();
        assert_eq!(change_at(&gate, 100), Some(1.0));
        vc.phone_state(&view, &json!({}), 3.0);
        assert_eq!(change_at(&gate, 3100), Some(2.0));
    }

    #[test]
    fn a_held_view_is_let_go_on_both_sides_when_no_switch_ever_goes_out() {
        let (mut vc, view, gate) = preset_before_the_stream();
        vc.phone_state(&view, &tagging_pair("0"), 0.2);
        assert_eq!(change_at(&gate, 300), Some(1.0));
        assert_eq!(change_at(&gate, 8_000), None, "a slow phone still has time");
        assert_eq!(gate.take_expired("p1"), None);
        assert_eq!(change_at(&gate, 12_000), Some(2.0));
        assert_eq!(gate.take_expired("p1").as_deref(), Some("2"));
        let said = vc.lens_wait_over(&view, "p1", "2", 12.0);
        assert_eq!(sent(&said).last().map(|s| s.crop), Some(2.0), "the phone is zoomed again: {said:?}");
    }

    #[test]
    fn a_lens_wait_that_ends_on_another_camera_leaves_the_shown_ones_going() {
        let (mut vc, view, gate) = preset_before_the_stream();
        vc.phone_state(&view, &tagging_pair("0"), 0.2);
        assert_eq!(change_at(&gate, 300), Some(1.0));
        // p2's own wait for its lens "2" ended just before p1 was shown, and is heard of now
        assert!(vc.lens_wait_over(&view, "p2", "2", 0.4).is_empty());
        assert!(vc.coming.is_some(), "p1's preset is still waiting for its lens");
        assert_eq!(change_at(&gate, 12_000), Some(2.0));
        assert_eq!(gate.take_expired("p2"), None, "p2's frames don't answer for p1");
        assert_eq!(gate.take_expired("p1").as_deref(), Some("2"));
    }

    #[test]
    fn a_dropped_wait_leaves_the_framing_alone() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0);
        vc.hold_for_lens(&view, None);
        let said = vc.stream_start(&view, "p1", 1, 0.0);
        assert!(sent(&said).is_empty(), "{said:?}");
        let said = vc.phone_state(&view, &tagging_pair("0"), 0.2);
        assert_eq!(sent(&said).last().map(|s| s.crop), Some(2.0), "{said:?}");
    }

    #[test]
    fn a_phone_that_names_no_lenses_is_not_held_mid_stream() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &tagging_pair("0"), 0.0);
        let gate = vc.gate();
        for k in 0..20 {
            gate.for_frame_snapshot("p1", &tagged(&NEUTRAL), 0.5 + f64::from(k) * 0.03, false);
        }
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(2.0), None, None), 1.2);
        assert_eq!(gate.for_frame_snapshot("p1", &tagged(&NEUTRAL), 1.23, true).map(total), Some(2.0));
    }

    #[test]
    fn a_phone_that_names_no_lenses_is_held_for_a_streams_first_frames_only() {
        let (_vc, _view, gate) = preset_before_the_stream();
        let shown: Vec<f64> = (0..11).map(|k| total(gate.for_frame_snapshot("p1", &tagged(&NEUTRAL), 0.1 + f64::from(k) * 0.03, true).unwrap())).collect();
        assert_eq!((&shown[..10], shown[10]), (&[1.0; 10][..], 2.0));
    }

    #[test]
    fn a_new_lens_that_tags_no_crop_ends_the_hold() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        let mut cams = tagging_pair("0");
        cams["cameras"][1]["cropTags"] = json!(false);
        vc.hold_for_lens(&view, Some("2"));
        vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0);
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &cams, 0.2);
        let gate = vc.gate();
        assert_eq!(zoom_at(&gate, &view, "0", &NEUTRAL, 300), 1.0);
        vc.camera_switched(&mut view, &cams["cameras"][1], 0.31);
        let mut bare = from_phone(&NEUTRAL);
        bare.phone_lens = Some("2".into());
        // The steps still have the held view in them. The gate has to put the window's back
        assert_eq!(gate.for_frame_snapshot("p1", &bare, 1.1, false).map(total), Some(2.0));
    }

    #[test]
    fn a_phone_already_on_the_presets_lens_is_zoomed_at_once() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.hold_for_lens(&view, Some("0"));
        vc.set_view(&mut view, &change(Some(2.0), None, None), 0.0);
        vc.stream_start(&view, "p1", 1, 0.0);
        let said = vc.phone_state(&view, &tagging_pair("0"), 0.2);
        let share = *sent(&said).last().unwrap();
        assert_eq!(zoom_at(&vc.gate(), &view, "0", &share, 300), 2.0);
    }

    #[test]
    fn a_flip_reaches_frames_tagged_with_a_crop_other_than_the_one_sent() {
        let (mut vc, mut view) = engaged();
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &tagged_lens(), 0.0);
        vc.set_view(&mut view, &change(Some(3.0), None, None), 0.1);
        let sent = vc.sent.unwrap();
        let got = PhoneZoom { crop: sent.crop * 0.9, ..sent };
        let gate = vc.gate();
        let shown = gate.for_frame_snapshot("p1", &tagged(&got), 0.2, false).unwrap();
        assert!((total(shown) - 3.0).abs() < 1e-3);
        // Long after, the picture flipped without a new zoom: the camera's crop still holds and so does the flip
        vc.set_view(&mut view, &change(None, None, Some(true)), 5.0);
        let (flipped, crop) = gate.for_frame_snapshot("p1", &tagged(&got), 5.1, true).unwrap();
        assert!(flipped.flip_h, "the flip isn't undone");
        assert!((total((flipped, crop)) - 3.0).abs() < 1e-3);
        assert_eq!(gate.waiting_snapshot().map(|s| s.0.flip_h), Some(true));
    }

    #[test]
    fn a_tag_that_comes_late_still_says_how_the_frame_is_cropped() {
        let (mut vc, mut view) = engaged();
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &tagged_lens(), 0.0);
        vc.set_view(&mut view, &change(Some(3.0), None, None), 0.1);
        let sent = vc.sent.unwrap();
        let gate = vc.gate();
        // Untagged frames for over two seconds, then a flip ends the wait
        for k in 0..30 {
            gate.for_frame_snapshot("p1", &from_phone(&sent), 0.2 + k as f64 * 0.1, false);
        }
        vc.set_view(&mut view, &change(None, None, Some(true)), 3.5);
        assert!(!gate.waiting());
        let got = PhoneZoom { crop: sent.crop * 0.9, ..sent };
        let shown = gate.for_frame_snapshot("p1", &tagged(&got), 3.6, false).unwrap();
        assert!((total(shown.clone()) - 3.0).abs() < 1e-3, "{shown:?}");
        assert_eq!(shown.1, telescope_core::view::phone_window(Some(&got)));
    }

    #[test]
    fn a_dial_that_switches_lens_on_the_phone_sends_nothing_back_either_way_round() {
        let cam = |id: &str, zoom_max: f64| json!({"cameras": [{"id": id, "current": true, "zoomRatioMax": zoom_max, "cropZoomMax": 4.0, "freeformCrop": true}]});
        let (main, tele, wide) = (cam("0", 10.0), cam("2", 8.0), cam("3", 4.0));
        let share = |ratio: f64| PhoneZoom { ratio, crop: 1.0, x: 0.5, y: 0.5 };
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &main, 0.0);
        let mut said = vc.phone_zoomed(&mut view, share(1.96), 1.0, true, 1.0);
        // The phone hops to its telephoto lens: its zoom is the lens's own, and the picture it sends is that lens's
        said.extend(vc.phone_zoomed(&mut view, share(1.02), 1.0, false, 2.0));
        said.extend(vc.phone_state(&view, &tele, 2.0));
        said.extend(vc.set_view(&mut view, &ViewChange { rotation: Some(Some(90)), ..Default::default() }, 3.0));
        assert!(sent(&said).is_empty(), "{said:?}");
        assert_eq!((vc.sent(), view.zoom), (Some(share(1.02)), 1.02), "the frame of that lens is what the zoom is of");
        assert_eq!(vc.shown(&view).zoom, 1.0, "and this computer crops nothing more of it");
        // A lens table that arrives first (the lens group moved before the zoom) changes nothing either
        let mut said = vc.phone_state(&view, &wide, 4.0);
        said.extend(vc.phone_zoomed(&mut view, share(1.0), 1.0, true, 5.0));
        said.extend(vc.phone_state(&view, &main, 6.0));
        assert!(sent(&said).is_empty(), "{said:?}");
        assert_eq!((vc.sent(), view.zoom, vc.shown(&view).zoom), (Some(share(1.0)), 1.0, 1.0));
    }

    fn auto_and_wide(current: &str) -> Value {
        json!({"cameras": [
            {"id": "0", "facing": "back", "focalMm": 24, "lensKind": "auto", "current": current == "0", "zoomRatioMax": 10.0},
            {"id": "4", "facing": "back", "focalMm": 16, "logicalId": "0", "lensKind": "physical", "current": current == "4", "zoomRatioMax": 4.0},
        ]})
    }

    #[test]
    fn saved_auto_zoom_can_resume_on_the_physical_wide_lens() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.set_view(&mut view, &ViewChange { zoom: Some(1.0), family_zoom: Some(0.7), ..Default::default() }, 0.0);
        vc.stream_start(&view, "p1", 1, 0.5);
        let said = vc.phone_state(&view, &auto_and_wide("4"), 1.0);
        assert!(said.iter().any(|s| matches!(s, Said::Emit(Event::ViewStatus { status })
            if status["zoom_auto"] == json!(true))), "{said:?}");
        vc.set_view(&mut view, &ViewChange { zoom: Some(1.0), family_zoom: Some(0.7), ..Default::default() }, 1.0);
        assert!((f64::from(view.zoom) * vc.zoom_base() - 0.7).abs() < 1e-4);
    }

    #[test]
    fn auto_zoom_stays_on_when_a_poll_sees_the_lens_before_the_zoom() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &auto_and_wide("0"), 0.0);
        let state = auto_and_wide("4");
        // The phone switched lens and hadn't sent its zoom yet when the poll read it
        vc.note_phone_lens("4");
        vc.camera_switched(&mut view, &state["cameras"][1], 1.0);
        assert!(vc.zoom_auto);
        assert!((vc.zoom_base() - 16.0 / 24.0).abs() < 1e-3);
    }

    #[test]
    fn phone_lens_crossing_reports_the_new_scale_before_the_adopted_crop() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &auto_and_wide("4"), 0.0);
        let mut state = auto_and_wide("0");
        state["zoom_ratio"] = json!(1.2);
        let said = vc.phone_lens_zoomed(&mut view, &state, 1.0);
        let status = said.iter().position(|s| matches!(s, Said::Emit(Event::ViewStatus { status }) if status["zoom_base"] == json!(1.0)));
        let adoption = said.iter().position(|s| matches!(s, Said::Emit(Event::ViewAdopted { zoom, .. }) if *zoom == 1.2));
        assert!(matches!((status, adoption), (Some(status), Some(adoption)) if status < adoption), "{said:?}");
    }

    #[test]
    fn phone_lens_crossing_reports_the_new_scale_when_the_view_keeps_its_crop() {
        for owned in [false, true] {
            let (mut vc, mut view) = (ViewController::new(), View { zoom: 2.0, ..Default::default() });
            vc.stream_start(&view, "p1", 1, 0.0);
            vc.phone_state(&view, &auto_and_wide("4"), 0.0);
            if owned {
                assert!(vc.take("auto_framing").0);
            } else {
                view.distortion = 0.1;
            }
            let state = auto_and_wide("0");
            let before = view.clone();
            let mut said = vc.phone_lens_zoomed(&mut view, &state, 1.0);
            said.extend(vc.camera_switched(&mut view, &state["cameras"][0], 1.0));

            assert_eq!(view, before);
            assert!(said.iter().any(|s| matches!(s, Said::Emit(Event::ViewStatus { status })
                if status["zoom_base"] == json!(1.0))), "{said:?}");
            assert!(!said.iter().any(|s| matches!(s, Said::Zoom(..) | Said::Emit(Event::ViewAdopted { .. }))));
        }
    }

    #[test]
    fn a_phone_switch_to_a_physical_lens_keeps_auto_zoom_on() {
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &auto_and_wide("0"), 0.0);
        assert!(vc.zoom_auto);
        let mut state = auto_and_wide("4");
        state["zoom_ratio"] = json!(1.0);
        vc.phone_lens_zoomed(&mut view, &state, 1.0);
        vc.camera_switched(&mut view, &state["cameras"][1], 1.0);
        assert!(vc.zoom_auto, "the phone's own switch isn't a desktop lens pick");
        // A later pick of the same lens on the desktop still counts
        vc.camera_switched(&mut view, &state["cameras"][1], 2.0);
        assert!(!vc.zoom_auto);
    }

    #[test]
    fn unified_zoom_scale_switches_lenses_on_auto_and_clamps_without_stacking_on_picked_lens() {
        let cams = json!([
            {"id": "0", "facing": "back", "focalMm": 24, "lensKind": "auto", "current": true, "zoomRatioMax": 10.0, "cropZoomMax": 4.0, "freeformCrop": true, "lensZooms": [3.8]},
            {"id": "4", "facing": "back", "focalMm": 16, "logicalId": "0", "lensKind": "physical", "current": false, "zoomRatioMax": 4.0, "cropZoomMax": 4.0, "freeformCrop": true},
            {"id": "3", "facing": "back", "focalMm": 91, "logicalId": "0", "lensKind": "physical", "current": false, "zoomRatioMax": 4.0, "cropZoomMax": 4.0, "freeformCrop": true},
        ]);
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &json!({"cameras": cams}), 0.0);
        assert!(vc.zoom_auto);
        assert!((vc.zoom_min() - 16.0 / 24.0).abs() < 1e-3);
        vc.set_view(&mut view, &change(Some(1.0), None, None), 0.5);
        let wide_base = vc.zoom_min();
        let said = vc.set_view(&mut view, &ViewChange { zoom: Some(1.0), family_zoom: Some(wide_base as f32), ..Default::default() }, 1.0);
        assert!(said.iter().any(|s| matches!(s, Said::Camera(id) if id == "4")), "{said:?}");
        assert_eq!(view.zoom, 1.0);
        assert!(said.iter().any(|s| matches!(s, Said::Emit(Event::ViewStatus { status })
            if status["zoom_base"] == json!(wide_base) && status["zoom_auto"] == json!(true))), "{said:?}");
        assert!(vc.zoom_auto, "stays in Auto zoom mode across ultrawide");
        // Dragging back to 2.0x switches back to Auto camera
        let said = vc.set_view(&mut view, &ViewChange { zoom: Some(2.0), family_zoom: Some(2.0), ..Default::default() }, 2.0);
        assert!(said.iter().any(|s| matches!(s, Said::Camera(id) if id == "0")), "{said:?}");
        assert!((view.zoom - 2.0).abs() < 1e-3);
        // Picking physical tele (91mm = 3.79x) starts at local 1.0x instead of stacking 2.0 * 3.79
        let mut tele = cams[2].clone();
        tele["picked"] = json!(true);
        let said = vc.camera_switched(&mut view, &tele, 3.0);
        assert!(!vc.zoom_auto);
        assert!((vc.zoom_min() - 91.0 / 24.0).abs() < 1e-3);
        assert!((view.zoom - 1.0).abs() < 1e-3, "zoom must not stack onto picked tele: {}", view.zoom);
        assert!(said.iter().any(|s| matches!(s, Said::Emit(Event::ViewAdopted { .. }))));
    }

    #[test]
    fn a_presets_lens_keeps_the_presets_zoom() {
        let cams = json!([
            {"id": "0", "facing": "back", "focalMm": 26, "current": false, "zoomRatioMax": 8.0, "cropZoomMax": 4.0, "freeformCrop": true},
            {"id": "4", "facing": "back", "focalMm": 51, "current": true, "zoomRatioMax": 8.0, "cropZoomMax": 4.0, "freeformCrop": true},
        ]);
        let (mut vc, mut view) = (ViewController::new(), View::default());
        vc.stream_start(&view, "p1", 1, 0.0);
        vc.phone_state(&view, &json!({"cameras": cams}), 0.0);
        vc.set_view(&mut view, &change(Some(2.0), None, None), 0.5);
        let said = vc.camera_switched(&mut view, &cams[0], 1.0);
        assert_eq!((view.zoom, vc.shown(&view).zoom), (2.0, 1.0), "{said:?}");
        assert_eq!(sent(&said).last(), Some(&PhoneZoom { ratio: 1.0, crop: 2.0, x: 0.5, y: 0.5 }));
    }
}
