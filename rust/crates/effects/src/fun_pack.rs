//! The Fun pack plugin: silly effects on the picture. The looks that need nothing from the frames before (Game Boy, CRT, VHS, ASCII) are
//! steps that run either way, as a shader on the card or on the CPU. The others work the picture over in a CPU step (fun_effects): they keep
//! a trail, a few frames back or a mask between frames, which a shader can't, and Python does them with OpenCV on the stream's thread too. Datamosh changes the phone's H.264 packets (mosh.rs).
//!
//! What an effect works with belongs to its camera (Camera): the settings, the empty room, the clones, the trail. The card, a shortcut for a camera
//! behind the panels and each stream's step share it by the camera's id, so an effect carries on unchanged while another camera is selected.

use telescope_core::i18n::Fields;
use crate::cpu::Rgb;
use crate::fun_effects::{self as fx, Clones, Effect, Inputs, Look, PlateMask};
use crate::imgops::Gray;
use crate::mosh::{Mosh, MosherFactory};
use crate::shared::{mask_of, with_props, Paired};
use crate::vision_row;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use telescope_core::actions::{self, Choice, SliderSpec};
use telescope_core::config::clamped_int;
use telescope_core::event::Event;
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStep, PixelFormat, ShaderStep, Touch};
use telescope_core::host::{Host, Poster};
use telescope_core::i18n::{n_, tr};
use telescope_core::image::with_spares;
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, Switched};
use telescope_core::settings::{off_default, reset_config};
use telescope_core::ui::{ActionSpec, CardSpec, SlintSource, UiEvent, UiSpec};
use telescope_core::view::{window, Geometry};

pub const NAME: &str = "fun_pack";
const UI: &str = concat!(include_str!("../ui/parts.slint"), "\n", include_str!("../ui/fun_pack.slint"));
const GAME_BOY: &str = include_str!("game_boy.wgsl");
const CRT: &str = include_str!("crt.wgsl");
const VHS: &str = include_str!("vhs.wgsl");
const ASCII: &str = include_str!("ascii.wgsl");
const T_TICK: &str = "tick";
const T_TAKEN: &str = "taken";
const COUNTDOWN_S: i64 = 3;

pub const EFFECTS: [(&str, &str); 11] = [
    ("off", n_("Off")),
    ("clones", n_("Clone party")),
    ("cloak", n_("Invisibility cloak")),
    ("light", n_("Light painting")),
    ("slit", n_("Slit-scan")),
    ("game_boy", n_("Game Boy")),
    ("webcam", n_("1998 webcam")),
    ("vhs", n_("VHS")),
    ("crt", n_("CRT")),
    ("ascii", n_("ASCII")),
    ("mosh", n_("Datamosh")),
];
const HINTS: [(&str, &str); 5] = [
    ("clones", n_("Add a clone, move somewhere else and add another.")),
    ("cloak", n_("Take the empty room, then step back in.")),
    ("light", n_("Move a torch or a phone screen around in the dark.")),
    ("slit", n_("Each band of the picture runs a little behind the one before.")),
    ("mosh", n_("Move around and the picture smears instead of refreshing.")),
];

/// The sliders: saved name, range, default and the tooltip.
struct SliderDef {
    key: &'static str,
    lo: i64,
    hi: i64,
    default: i64,
    tip: &'static str,
}

const SLIDERS: [SliderDef; 5] = [
    SliderDef { key: "edges", lo: 0, hi: 10, default: 3, tip: n_("How soft the edge around you is.") },
    SliderDef { key: "fade", lo: 1, hi: 10, default: 5, tip: n_("How long the light trails last.") },
    SliderDef { key: "brightness", lo: 1, hi: 10, default: 6, tip: n_("How bright a light has to be to paint.") },
    SliderDef { key: "spread", lo: 5, hi: 45, default: 20, tip: n_("How many frames pass between one end of the picture and the other.") },
    SliderDef { key: "smear", lo: 0, hi: 3, default: 0, tip: n_("How many extra times each frame's motion is played.") },
];

fn effect_text(key: &str) -> &'static str {
    EFFECTS.iter().find(|(k, _)| *k == key).map_or("", |(_, t)| *t)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Grab {
    Plate,
    Clone,
}

fn lock<T>(it: &Mutex<T>) -> MutexGuard<'_, T> {
    it.lock().unwrap_or_else(|e| e.into_inner())
}

/// Every camera's state by its source id.
#[derive(Default)]
struct Cameras {
    list: Mutex<HashMap<String, Arc<Camera>>>,
    poster: Mutex<Option<Arc<dyn Poster>>>,
}

impl Cameras {
    fn of(&self, source: &str) -> Arc<Camera> {
        lock(&self.list).entry(source.into()).or_default().clone()
    }

    /// The card shows what a step took, or that it no longer lines up.
    fn tell(&self) {
        if let Some(p) = &*lock(&self.poster) {
            p.post(T_TAKEN, Value::Null);
        }
    }
}

/// What one camera's effect works with, wherever that camera is shown.
struct Camera {
    state: Mutex<CameraState>,
    /// Keeps the trail or history from step to step. Only the stream's own thread takes it, which holds it while it draws
    runner: Mutex<Runner>,
    mosh: Arc<Mutex<Mosh>>,
    /// The noise's seed for VHS on the card and the number of the frame drawn last
    tape: (u32, AtomicU32),
}

impl Default for Camera {
    fn default() -> Self {
        Camera { state: Mutex::default(), runner: Mutex::default(), mosh: Arc::default(), tape: (fx::Vhs::new().seed, AtomicU32::new(0)) }
    }
}

#[derive(Default)]
struct CameraState {
    /// The settings, with the empty room and the clones taken on this camera
    look: Arc<Look>,
    /// Taken from the camera's next frame
    grab: Option<Grab>,
    /// Where the empty room and the clones were taken
    place: Option<Place>,
    /// How many more frames have to line up with that place before they are used again, 0 while they are
    astray: u8,
    /// The last clone couldn't be cut out
    uncut: bool,
    /// The next frame starts the effect afresh
    forget: bool,
    /// Its packets go through a Mosher
    moshing: bool,
}

/// After the picture moved, so many frames in a row line up before the empty room is used again: a view on its way past doesn't flicker.
const SETTLED: u8 = 10;

impl CameraState {
    fn holds(&self) -> bool {
        self.look.plate.is_some() || self.look.clones.is_some()
    }

    /// Whether what was taken lines up with a frame from this place, and whether that changed.
    fn lines_up(&mut self, place: &Place) -> (bool, bool) {
        let before = self.astray == 0;
        let same = self.place.as_ref().is_some_and(|taken| taken.same(place));
        self.astray = if same { self.astray.saturating_sub(1) } else { SETTLED };
        (self.astray == 0, before != (self.astray == 0))
    }
}

/// Which part of the camera's picture a frame shows, and its size.
#[derive(Clone)]
struct Place {
    view: Geometry,
    size: (usize, usize),
}

/// Edges this share of the picture apart are the same place: the phone's part of a zoom and this computer's add up to a hair's breadth.
const NEAR: f64 = 0.003;

impl Place {
    fn of(frame: &Frame) -> Place {
        Place { view: frame.geometry.as_deref().copied().unwrap_or_default(), size: (frame.width as usize, frame.height as usize) }
    }

    /// The same part of the picture in the same shape. Its size may differ, as a stream's does when it's sent smaller for a while.
    fn same(&self, other: &Place) -> bool {
        let near = |a: f64, b: f64, by: f64| (a - b).abs() <= NEAR * by;
        let axis = |a: (f64, f64), b: (f64, f64)| near(a.0, b.0, a.1) && near(a.0 + a.1, b.0 + b.1, a.1);
        let (a, b) = (&self.view, &other.view);
        fx::fits(self.size.0, self.size.1, other.size.0, other.size.1)
            && (a.flip_h, a.flip_v, a.rotation.unwrap_or(0)) == (b.flip_h, b.flip_v, b.rotation.unwrap_or(0))
            && axis(window(a.zoom, a.pan_x), window(b.zoom, b.pan_x)) && axis(window(a.zoom, a.pan_y), window(b.zoom, b.pan_y))
            && near(a.stretch_x, b.stretch_x, 1.0) && near(a.stretch_y, b.stretch_y, 1.0) && near(a.distortion, b.distortion, 1.0)
    }
}

/// Runs whichever effect look names, keeping its state while it stays the same one.
#[derive(Default)]
pub(crate) struct Runner {
    name: Option<String>,
    effect: Option<Effect>,
    scaled: Option<Scaled>,
}

/// The empty room and the clones for a stream that is sent at another size than they were taken at.
struct Scaled {
    size: (usize, usize),
    from: (Option<Arc<Rgb>>, Option<Arc<Clones>>),
    to: (Option<Arc<Rgb>>, Option<Arc<Clones>>),
}

impl Runner {
    /// Drops what the effect remembers of the pictures before (a trail, slit-scan frames): the next frame starts it afresh. The room and clones are in the look, so they stay.
    pub(crate) fn forget(&mut self) {
        (self.name, self.effect) = (None, None);
    }

    /// Starts the effect afresh when the look names another one.
    fn pick(&mut self, look: &Look) {
        if self.name.as_ref() != Some(&look.effect) {
            self.name = Some(look.effect.clone());
            self.effect = Effect::named(&look.effect);
        }
    }

    /// The look with the room and clones at this size, scaled once for as long as it stays.
    fn at_size(&mut self, look: Arc<Look>, (w, h): (usize, usize)) -> Arc<Look> {
        let odd = |iw: usize, ih: usize| (iw, ih) != (w, h) && fx::fits(iw, ih, w, h);
        let (plate, clones) = (look.plate.as_ref().filter(|p| odd(p.w, p.h)), look.clones.as_ref().filter(|c| odd(c.picture.w, c.picture.h)));
        if plate.is_none() && clones.is_none() {
            self.scaled = None;
            return look;
        }
        fn same<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            a.as_ref().map(Arc::as_ptr) == b.as_ref().map(Arc::as_ptr)
        }
        let kept = self.scaled.take().filter(|s| s.size == (w, h) && same(&s.from.0, &look.plate) && same(&s.from.1, &look.clones));
        let scaled = kept.unwrap_or_else(|| Scaled {
            size: (w, h),
            from: (look.plate.clone(), look.clones.clone()),
            to: (plate.map(|p| Arc::new(p.linear_exact(w, h))).or_else(|| look.plate.clone()), clones.map(|c| Arc::new(c.at_size(w, h))).or_else(|| look.clones.clone())),
        });
        let (plate, clones) = scaled.to.clone();
        self.scaled = Some(scaled);
        Arc::new(Look { plate, clones, ..(*look).clone() })
    }

    /// The effect on a frame's own data, for the ones that need no RGB picture. False when this one does (the frame is left alone).
    pub(crate) fn run_frame(&mut self, frame: &mut Frame, look: &Look) -> bool {
        self.pick(look);
        self.effect.as_mut().is_some_and(|e| e.run_frame(frame, look).is_some())
    }

    pub(crate) fn run(&mut self, frame: &Rgb, look: &Look, mask: Option<Gray>) -> Rgb {
        self.pick(look);
        match &mut self.effect {
            Some(e) => e.run(frame, look, Inputs { mask }),
            None => frame.clone(),
        }
    }
}

/// The effects as a frame step. It reads its camera's settings on every frame, so the next one has whatever was changed.
struct FunStep {
    cameras: Arc<Cameras>,
    /// The camera it was handed out for
    source: String,
    camera: Arc<Camera>,
    effect: &'static str,
    spares: Vec<Vec<u8>>,
    /// ASCII's glyphs on the card, for the cell size the last frame had
    glyphs: Option<((usize, usize), Frame)>,
}

/// vhs.wgsl's uniforms for a frame of w x h: the noise's seed and the frame's number, and the size of each pass.
pub(crate) fn vhs_uniforms(seed: u32, t: u32, w: usize, h: usize) -> Value {
    let (sw, sh) = fx::vhs_small(w, h);
    json!({"seed": seed, "t": t, "small": [sw, sh], "pass_sizes": [[sw, sh], [sw, sh]]})
}

/// ascii.wgsl's uniforms for a frame of w x h: the cells across and down, which its pass is as big as.
pub(crate) fn ascii_uniforms(w: usize, h: usize) -> Value {
    let (cw, ch) = fx::ascii_cell(w, h);
    let cells = [(w / cw).max(1), (h / ch).max(1)];
    json!({"cells": cells, "pass_sizes": [cells]})
}

/// game_boy.wgsl's uniforms for a frame of w x h: the size of its small picture.
pub(crate) fn game_boy_uniforms(w: usize, h: usize) -> Value {
    json!({"pass_sizes": [[fx::game_boy_width(w, h), fx::GAME_BOY_LINES]]})
}

impl CpuStep for FunStep {
    fn process(&mut self, frame: &mut Frame, ctx: &dyn FrameContext) {
        let mut spares = std::mem::take(&mut self.spares);
        with_spares(&mut spares, || self.run(frame, ctx));
        self.spares = spares;
    }

    fn touch(&self, ctx: &dyn FrameContext) -> Touch {
        let camera = self.at(ctx.source_id());
        let s = lock(&camera.state);
        // clones with none taken and a cloak with no empty room hand the picture on as it is
        let idle = match s.look.effect.as_str() {
            "clones" => s.look.clones.is_none(),
            "cloak" => s.look.plate.is_none(),
            effect => !fx::EFFECTS.contains(&effect),
        };
        if idle && s.grab.is_none() { Touch::Nothing } else { Touch::Changes }
    }

    fn keeps_geometry(&self) -> bool {
        keeps_cut_out(self.effect)
    }

    fn card_uniforms(&mut self, width: u32, height: u32) -> Option<Value> {
        let (w, h) = (width as usize, height as usize);
        match self.effect {
            "vhs" => {
                let (seed, t) = &self.camera.tape;
                Some(vhs_uniforms(*seed, t.fetch_add(1, Ordering::Relaxed).wrapping_add(1), w, h))
            }
            "ascii" => Some(ascii_uniforms(w, h)),
            "game_boy" => Some(game_boy_uniforms(w, h)),
            _ => None,
        }
    }

    fn card_size_textures(&mut self, width: u32, height: u32) -> Option<Vec<(String, Frame)>> {
        if self.effect != "ascii" {
            return None;
        }
        let (w, h) = (width as usize, height as usize);
        let cell = fx::ascii_cell(w, h);
        if self.glyphs.as_ref().is_none_or(|(size, _)| *size != cell) {
            self.glyphs = Some(fx::ascii_atlas(w, h));
        }
        self.glyphs.as_ref().map(|(_, picture)| vec![("glyphs".into(), picture.clone())])
    }

    fn forget_history(&mut self, source: &str) {
        lock(&self.at(source).runner).forget();
    }
}

/// Whether an effect leaves every pixel where it was, so a cut-out stays true. Light painting only brightens each place from its own history; every other one resamples, warps, shifts, redraws or composes the picture.
fn keeps_cut_out(effect: &str) -> bool {
    effect == "light"
}

impl FunStep {
    fn at(&self, source: &str) -> Arc<Camera> {
        if source == self.source || self.source.is_empty() { self.camera.clone() } else { self.cameras.of(source) }
    }

    fn run(&mut self, frame: &mut Frame, ctx: &dyn FrameContext) {
        if !matches!(frame.format, PixelFormat::I420 | PixelFormat::Nv12 | PixelFormat::Rgba | PixelFormat::Bgra) {
            return;
        }
        let camera = self.at(ctx.source_id());
        let (place, mut lines_up) = (Place::of(frame), true);
        let (mut look, grab, forget) = {
            let mut s = lock(&camera.state);
            if s.holds() && fx::PLATE.contains(&s.look.effect.as_str()) {
                let changed;
                (lines_up, changed) = s.lines_up(&place);
                if changed {
                    self.cameras.tell();
                }
            }
            (s.look.clone(), s.grab.take(), std::mem::take(&mut s.forget))
        };
        let mut runner = lock(&camera.runner);
        if forget {
            runner.forget();
        }
        // The effects that only need a plane of the picture work on the frame as it is
        if grab.is_none() && (!lines_up || !fx::has_what_it_needs(&look) || runner.run_frame(frame, &look)) {
            return;
        }
        let Some(rgb) = Rgb::from_frame(frame) else { return };
        let mask = if fx::EDGES.contains(&look.effect.as_str()) { mask_of(ctx, frame) } else { None };
        if let Some(grab) = grab {
            lines_up |= Self::take(&camera, grab, &rgb, mask.clone(), place, &mut runner);
            self.cameras.tell();
            look = lock(&camera.state).look.clone();
            if !lines_up || !fx::has_what_it_needs(&look) {
                return;
            }
        }
        let look = runner.at_size(look, (rgb.w, rgb.h));
        let out = runner.run(&rgb, &look, mask);
        if (out.w, out.h) == (rgb.w, rgb.h) {
            out.write_to(frame);
        }
    }

    /// Takes the empty room or a clone from this picture. What was taken from another place goes. False when nobody could be cut out.
    fn take(camera: &Camera, what: Grab, rgb: &Rgb, mask: Option<Gray>, place: Place, runner: &mut Runner) -> bool {
        let (held, here) = {
            let s = lock(&camera.state);
            (s.look.clone(), s.place.as_ref().is_some_and(|taken| taken.same(&place)))
        };
        let held = if here { runner.at_size(held, (rgb.w, rgb.h)) } else { Arc::new(Look { plate: None, clones: None, ..(*held).clone() }) };
        let (mut plate, mut clones) = (held.plate.clone(), held.clones.clone());
        match what {
            Grab::Plate => plate = Some(Arc::new(rgb.clone())),
            Grab::Clone => {
                let Some(mask) = mask.or_else(|| PlateMask::default().run(rgb, held.plate.as_ref()?)) else {
                    lock(&camera.state).uncut = true;
                    return false;
                };
                clones = Some(Arc::new(Clones::add(clones.as_deref(), rgb, &mask.soften(held.edges))));
            }
        }
        let mut s = lock(&camera.state);
        // The settings may have moved meanwhile
        s.look = Arc::new(Look { plate, clones, ..(*s.look).clone() });
        (s.place, s.astray, s.uncut) = (Some(place), 0, false);
        true
    }
}

#[derive(Clone)]
pub struct FunPackPlugin {
    effect: &'static str,
    sliders: [i64; 5],
    across: bool,
    cameras: Arc<Cameras>,
    /// The camera these settings are for
    camera: String,
    countdown: i64,
    counting: Option<Grab>,
    paired: Paired,
    /// set_config has no host: the card hears the settings with the next hook that has one
    pending: bool,
}

impl Default for FunPackPlugin {
    fn default() -> Self {
        FunPackPlugin::new()
    }
}

impl FunPackPlugin {
    pub fn new() -> FunPackPlugin {
        FunPackPlugin {
            effect: "off",
            sliders: [SLIDERS[0].default, SLIDERS[1].default, SLIDERS[2].default, SLIDERS[3].default, SLIDERS[4].default],
            across: false,
            cameras: Arc::default(),
            camera: String::new(),
            countdown: 0,
            counting: None,
            paired: Paired::default(),
            pending: true,
        }
    }

    pub fn effect(&self) -> &str {
        self.effect
    }

    fn effect_index(&self) -> usize {
        EFFECTS.iter().position(|(k, _)| *k == self.effect).unwrap_or(0)
    }

    fn here(&self) -> Arc<Camera> {
        self.cameras.of(&self.camera)
    }

    fn slider(&self, key: &str) -> i64 {
        SLIDERS.iter().position(|d| d.key == key).map_or(0, |i| self.sliders[i])
    }

    // ── What the card shows ───────────────────────────────────────────

    fn fixed_props() -> Value {
        json!({
            "effect-items": EFFECTS.iter().map(|(_, t)| tr(t)).collect::<Vec<_>>(),
            "slider-tips": SLIDERS.iter().map(|d| tr(d.tip)).collect::<Vec<_>>(),
            "slider-min": SLIDERS.iter().map(|d| d.lo).collect::<Vec<_>>(),
            "slider-max": SLIDERS.iter().map(|d| d.hi).collect::<Vec<_>>(),
            "slider-default": SLIDERS.iter().map(|d| d.default).collect::<Vec<_>>(),
            "plate-tip": tr("Step out of the picture. The empty room is taken after a short countdown."),
            "clone-tip": tr("Get in place. The clone is taken after a short countdown."),
            "clean-tip": tr("Let the next keyframe through to restore the picture."),
            "clear-tip": tr("Remove all clones, or all light trails in Light painting."),
            "direction-tip": tr("Which way the bands run."),
        })
    }

    fn all_props(&self, host: Option<&dyn Host>) -> Value {
        let effect = self.effect;
        let packets_problem = host.map(|h| h.packets_problem()).unwrap_or_default();
        let unavailable = effect == "mosh" && !packets_problem.is_empty();
        let hint = if unavailable { "" } else { HINTS.iter().find(|(k, _)| *k == effect).map_or("", |(_, t)| *t) };
        let counting = self.counting;
        let (plate, clones, astray, uncut) = {
            let camera = self.here();
            let s = lock(&camera.state);
            (s.look.plate.is_some(), s.look.clones.as_ref().map_or(0, |c| c.count), s.astray > 0 && s.holds(), s.uncut)
        };
        let n = self.countdown.to_string();
        let plate_text = if counting == Some(Grab::Plate) {
            tr("Taking the empty room in {n}…").field("n", &n)
        } else if plate {
            tr("Take the empty room again")
        } else {
            tr("Take the empty room")
        };
        let clone_text = if counting == Some(Grab::Clone) { tr("Copying you in {n}…").field("n", &n) } else { tr("Add a clone") };
        let full = clones >= Clones::MAX;
        let shows = |effects: &[&str]| effects.contains(&effect) && !unavailable;
        let problem = if effect == "mosh" {
            packets_problem.clone()
        } else if effect == "cloak" && !plate {
            tr("Take the empty room first.")
        } else if fx::PLATE.contains(&effect) && astray {
            tr("The picture changed. Take the empty room again.")
        } else if effect == "clones" && uncut {
            tr("Take the empty room first so you can be cut out.")
        } else {
            String::new()
        };
        json!({
            "active": self.paired.on(),
            "effect": self.effect_index(),
            "hint": if hint.is_empty() { String::new() } else { tr(hint) },
            "show-plate": fx::PLATE.contains(&effect),
            "plate-text": plate_text,
            "plate-enabled": counting.is_none(),
            "show-clone": effect == "clones",
            "clone-text": clone_text,
            "clone-enabled": counting.is_none() && !full,
            "show-clean": effect == "mosh" && !unavailable,
            "show-clear": effect == "clones" || effect == "light",
            "clear-enabled": effect != "clones" || clones > 0,
            "show-buttons": effect == "clones" || effect == "light" || (effect == "mosh" && !unavailable),
            "slider-show": [shows(&fx::EDGES), shows(&["light"]), shows(&["light"]), shows(&["slit"]), shows(&["mosh"])],
            "slider-value": self.sliders,
            "slider-text": self.sliders.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
            "show-direction": effect == "slit",
            "direction": self.across as i32,
            "problem": problem,
            "reset-shown": self.reset_shown(),
        })
    }

    /// What a fresh card has: no effect, the bands down and every slider at its own default.
    fn defaults() -> Value {
        let mut cfg = Map::new();
        cfg.insert("effect".into(), json!("off"));
        cfg.insert("across".into(), json!(false));
        for d in &SLIDERS {
            cfg.insert(d.key.into(), json!(d.default));
        }
        Value::Object(cfg)
    }

    fn reset_shown(&self) -> bool {
        off_default(&self.get_config(), &Self::defaults(), &[])
    }

    fn reset(&mut self, host: &mut dyn Host) {
        let cfg = reset_config(&self.get_config(), &Self::defaults(), &[]);
        // The effect that was running stops as it does when another is picked
        host.cancel_schedule(T_TICK);
        self.counting = None;
        lock(&self.here().state).grab = None;
        if self.set_config(&cfg).is_ok() {
            self.pending = false;
            self.apply(host);
            host.schedule_save();
        }
    }

    fn show(&self, host: &mut dyn Host) {
        let mut props = self.all_props(Some(&*host));
        // The edges of a cloak or clones are only cleaner with vision
        let edges = fx::EDGES.contains(&self.effect);
        if let (Value::Object(p), Value::Object(row)) = (&mut props, vision_row::props_for(&*host, edges, "", edges)) {
            p.extend(row);
        }
        host.set_ui_props("card", &props);
    }

    fn catch_up(&mut self, host: &mut dyn Host) {
        // Not the focused one: while the panels move it is still the camera they leave, and these settings are the next one's
        let picked = host.picked_source_id().unwrap_or_default();
        if picked != self.camera {
            if self.counting.take().is_some() {
                host.cancel_schedule(T_TICK);
            }
            lock(&self.here().state).grab = None;
            // With no camera picked the first stream's is the one these settings were for
            if self.camera.is_empty() {
                let mut list = lock(&self.cameras.list);
                if let Some(camera) = list.remove("") {
                    list.entry(picked.clone()).or_insert(camera);
                }
            }
            self.camera = picked;
            self.pending = true;
        }
        let mut poster = lock(&self.cameras.poster);
        if poster.is_none() {
            *poster = host.poster();
        }
        drop(poster);
        if self.pending {
            self.pending = false;
            self.apply(host);
        }
    }

    // ── Handlers ──────────────────────────────────────────────────────

    fn on_effect(&mut self, host: &mut dyn Host, index: usize) {
        let Some((key, _)) = EFFECTS.get(index) else { return };
        self.effect = key;
        host.cancel_schedule(T_TICK);
        self.counting = None;
        {
            let camera = self.here();
            let mut s = lock(&camera.state);
            (s.grab, s.forget) = (None, true);
        }
        self.apply(host);
        host.schedule_save();
    }

    fn start_countdown(&mut self, host: &mut dyn Host, what: Grab) {
        self.counting = Some(what);
        self.countdown = COUNTDOWN_S;
        host.schedule(1000, T_TICK);
        self.show(host);
    }

    fn tick(&mut self, host: &mut dyn Host) {
        if self.counting.is_none() {
            return;
        }
        self.countdown -= 1;
        if self.countdown <= 0 {
            lock(&self.here().state).grab = self.counting.take();
        } else {
            host.schedule(1000, T_TICK);
        }
        self.show(host);
    }

    fn clear(&mut self, host: &mut dyn Host) {
        {
            let camera = self.here();
            let mut s = lock(&camera.state);
            if self.effect == "clones" {
                Arc::make_mut(&mut s.look).clones = None;
            }
            s.forget = true;
        }
        self.show(host);
    }

    fn clean_up(&mut self, host: &mut dyn Host) {
        // off and on again: the phone is asked for a keyframe and a new Mosher lets it through
        let camera = self.here();
        if lock(&camera.state).moshing {
            host.change_packets(NAME, None);
            host.change_packets(NAME, Some(Arc::new(MosherFactory { settings: camera.mosh.clone(), clean_up: true })));
        }
    }

    /// Everything after a setting changed: the camera's look, its step, packets and the card.
    fn apply(&mut self, host: &mut dyn Host) {
        let camera = self.here();
        {
            let mut s = lock(&camera.state);
            s.look = Arc::new(Look {
                effect: self.effect.into(),
                plate: s.look.plate.clone(),
                clones: s.look.clones.clone(),
                edges: self.slider("edges"),
                fade: self.slider("fade"),
                brightness: self.slider("brightness"),
                spread: self.slider("spread"),
                across: self.across,
            });
            // Off and Datamosh have no picture step to drop the effect before
            s.forget |= !fx::EFFECTS.contains(&self.effect);
        }
        *lock(&camera.mosh) = Mosh { drop_keyframes: true, repeats: self.slider("smear") as u32 };
        host.refresh_frame_step();
        self.refresh(host);
    }

    /// Packets and the card, after anything that changes what the effect needs.
    fn refresh(&mut self, host: &mut dyn Host) {
        let camera = self.here();
        let mosh = self.effect == "mosh" && host.packets_problem().is_empty();
        if std::mem::replace(&mut lock(&camera.state).moshing, mosh) != mosh {
            let factory: Option<Arc<dyn telescope_core::host::PacketStepFactory>> = mosh.then(|| Arc::new(MosherFactory { settings: camera.mosh.clone(), clean_up: false }) as _);
            host.change_packets(NAME, factory);
        }
        self.show(host);
    }

    fn set_slider(&mut self, host: &mut dyn Host, i: usize, value: i64) {
        self.sliders[i] = value.clamp(SLIDERS[i].lo, SLIDERS[i].hi);
        self.apply(host);
        host.schedule_save();
    }
}

impl Plugin for FunPackPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Fun pack").into(),
            about: n_("Add silly effects like clones, an invisibility cloak, light painting, retro looks and datamosh.").into(),
            category: "look".into(),
            icon: "sparkle".into(),
            optional: true,
            in_presets: true,
            // an effect on one camera stays on that camera
            device_local: true,
            ..Default::default()
        }
    }

    fn copy(&self, camera: &str) -> Option<Box<dyn Plugin>> {
        Some(Box::new(FunPackPlugin { camera: camera.into(), counting: None, pending: false, ..self.clone() }))
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
        host.set_ui_props("card", &FunPackPlugin::fixed_props());
        self.show(host);
    }

    fn shutdown(&mut self, host: &mut dyn Host) {
        if std::mem::take(&mut lock(&self.here().state).moshing) {
            host.change_packets(NAME, None);
        }
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.catch_up(host);
        if let Some(on) = self.paired.hear(event) {
            host.set_ui_props("card", &json!({"active": on}));
        }
        match event {
            Event::CameraForgotten { source_id } => _ = lock(&self.cameras.list).remove(source_id),
            Event::SourceSelected { .. } | Event::DeviceChanged { .. } => self.refresh(host),
            Event::StreamTransportChanged | Event::StreamStopped | Event::StreamStarted { .. } | Event::VisionStateChanged { .. } => self.refresh(host),
            e if vision_row::changes_it(e) => self.show(host),
            Event::TimerFired { owner, token } if owner == NAME && token == T_TICK => self.tick(host),
            Event::Posted { owner, token, .. } if owner == NAME && token == T_TAKEN => self.show(host),
            _ => {}
        }
    }

    fn switched_on(&self) -> Option<Switched> {
        let at = self.effect_index();
        Some(Switched::new(at != 0, &tr(EFFECTS[at].1)).set_to(json!(EFFECTS[at].0)))
    }

    fn set_switched_on(&mut self, host: &mut dyn Host, on: bool, was: &Value) {
        self.on_effect(host, if on { EFFECTS.iter().position(|e| was == e.0).unwrap_or(0) } else { 0 });
    }

    fn card(&mut self) -> Option<CardSpec> {
        let props = with_props(FunPackPlugin::fixed_props(), self.all_props(None));
        Some(CardSpec { ui: UiSpec { source: SlintSource::Text(UI.into()), component: "FunPackCard".into(), props }, region: "right".into() })
    }

    fn on_ui(&mut self, host: &mut dyn Host, event: &UiEvent) {
        if event.ui != "card" {
            return;
        }
        self.catch_up(host);
        let n = |i: usize| event.args.get(i).and_then(Value::as_f64).unwrap_or(0.0);
        match event.callback.as_str() {
            "effect-picked" => self.on_effect(host, n(0) as usize),
            "plate-clicked" => self.start_countdown(host, Grab::Plate),
            "clone-clicked" => self.start_countdown(host, Grab::Clone),
            "clean-clicked" => self.clean_up(host),
            "clear-clicked" => self.clear(host),
            "reset-clicked" => self.reset(host),
            "download-clicked" => host.download_vision(),
            "slider-moved" => self.set_slider(host, (n(0) as usize).min(4), n(1).round() as i64),
            "direction-picked" => {
                self.across = n(0) as usize == 1;
                self.apply(host);
                host.schedule_save();
            }
            _ => {}
        }
    }

    fn actions(&mut self) -> Vec<ActionSpec> {
        let group = tr("Fun pack");
        let options: Vec<(&str, String)> = EFFECTS.iter().map(|(_, t)| (*t, tr(t))).collect();
        let button = |id: &str, label: String| ActionSpec { id: id.into(), label, group: group.clone(), params: Vec::new(), repeats: false, on_release: false, current: None, keywords: String::new() };
        let smear = &SLIDERS[4];
        let label = tr("Datamosh smear");
        let spec = SliderSpec { id: "fun_pack.smear", label: &label, group: &group, keywords: "", minimum: smear.lo as f64, maximum: smear.hi as f64, step: 1.0, decimals: 0, suffix: "", has_default: true };
        vec![
            actions::choice_action("fun_pack.effect", &tr("Fun pack effect"), &group, "", &options),
            button("fun_pack.plate", tr("Take the empty room")),
            button("fun_pack.clone", tr("Add a clone")),
            button("fun_pack.clean", tr("Clean up the datamosh")),
            actions::slider_action(&spec, self.sliders[4] as f64),
        ]
    }

    fn why_not(&mut self, host: &mut dyn Host, id: &str, _params: &Value) -> Option<String> {
        if !self.paired.on() {
            return self.paired.why();
        }
        let wants: &[&str] = match id {
            "fun_pack.plate" => &fx::PLATE,
            "fun_pack.clone" => &["clones"],
            "fun_pack.clean" | "fun_pack.smear" => &["mosh"],
            _ => return None,
        };
        if !wants.contains(&self.effect) {
            let names: Vec<String> = EFFECTS.iter().filter(|(k, _)| wants.contains(k)).map(|(_, t)| tr(t)).collect();
            return Some(actions::pick_first(&names.iter().map(String::as_str).collect::<Vec<_>>()));
        }
        // The button that counts down says so itself
        let props = self.all_props(Some(host));
        let said = |key: &str| props[key].as_str().filter(|t| !t.is_empty()).map(String::from);
        match self.counting {
            Some(Grab::Plate) => said("plate-text"),
            Some(Grab::Clone) => said("clone-text"),
            None if self.effect == "mosh" => said("problem"),
            None => (id == "fun_pack.clone" && props["clone-enabled"] == false).then(|| tr("There's no room for another clone. Clear them to start again.")),
        }
    }

    fn run_action(&mut self, host: &mut dyn Host, id: &str, params: &Value) -> Option<String> {
        self.catch_up(host);
        // The card is dimmed until a phone is paired, and its shortcuts have nothing to do
        if !self.paired.on() {
            return None;
        }
        let unavailable = self.effect == "mosh" && !host.packets_problem().is_empty();
        match id {
            "fun_pack.effect" => {
                let shown: Vec<String> = EFFECTS.iter().map(|(_, t)| tr(t)).collect();
                let options: Vec<Choice> = EFFECTS.iter().zip(&shown).map(|((_, t), s)| Choice { value: t, shown: s, enabled: true }).collect();
                let (said, pick) = actions::choice_target(params, &options, Some(self.effect_index()), true)?;
                if pick {
                    self.on_effect(host, said);
                }
                Some(actions::slider_text(&tr("Fun pack effect"), &shown[said]))
            }
            "fun_pack.plate" => {
                if !fx::PLATE.contains(&self.effect) || self.counting.is_some() {
                    return None;
                }
                self.start_countdown(host, Grab::Plate);
                Some(tr("Take the empty room"))
            }
            "fun_pack.clone" => {
                let full = lock(&self.here().state).look.clones.as_ref().is_some_and(|c| c.count >= Clones::MAX);
                if self.effect != "clones" || self.counting.is_some() || full {
                    return None;
                }
                self.start_countdown(host, Grab::Clone);
                Some(tr("Add a clone"))
            }
            "fun_pack.clean" => {
                if self.effect != "mosh" || unavailable {
                    return None;
                }
                self.clean_up(host);
                Some(tr("Clean up the datamosh"))
            }
            "fun_pack.smear" => {
                if self.effect != "mosh" || unavailable {
                    return None;
                }
                let target = actions::slider_target(params, self.sliders[4], 1.0, SLIDERS[4].lo, SLIDERS[4].hi, Some(SLIDERS[4].default))?;
                self.set_slider(host, 4, target);
                Some(actions::slider_text(&tr("Datamosh smear"), &target.to_string()))
            }
            _ => None,
        }
    }

    // A camera that starts beside the shown one has its step frozen before any other hook
    fn on_profile_applied(&mut self, host: &mut dyn Host) {
        self.catch_up(host);
    }

    fn frame_step(&mut self) -> Option<FrameStep> {
        let effect = self.effect;
        if !fx::EFFECTS.contains(&effect) {
            return None;
        }
        let step = Box::new(FunStep { cameras: self.cameras.clone(), source: self.camera.clone(), camera: self.here(), effect, spares: Vec::new(), glyphs: None });
        // On the card while it has room, so it adds no trip down and back up between the steps that already run there
        let shader = |wgsl: &str, uniforms: Value, textures: Vec<(String, Frame)>| ShaderStep { keeps_geometry: false, wgsl: wgsl.into(), uniforms, textures };
        let card = match effect {
            "game_boy" => shader(GAME_BOY, game_boy_uniforms(1, 1), Vec::new()),
            "crt" => shader(CRT, json!({"pass_sizes": [3, 3]}), Vec::new()),
            "vhs" => shader(VHS, vhs_uniforms(0, 0, 1, 1), Vec::new()),
            "ascii" => shader(ASCII, ascii_uniforms(1, 1), vec![("glyphs".into(), Frame::new(1, 1, PixelFormat::Rgba, vec![0; 4]))]),
            _ => return Some(FrameStep::Cpu(step)),
        };
        Some(FrameStep::Either(card, step))
    }

    fn settings(&self) -> Vec<telescope_core::settings::SettingSpec> {
        use telescope_core::settings::SettingSpec;
        let effects: Vec<(&str, &str)> = EFFECTS.iter().map(|(k, _)| (*k, effect_text(k))).collect();
        let mut out = vec![SettingSpec::choice("effect", "Which fun effect is on", &effects, "off")];
        out.extend(SLIDERS.iter().map(|d| SettingSpec::number(d.key, d.tip, d.lo as f64, d.hi as f64, 0, d.default as f64)));
        out
    }

    fn preset_words(&self, saved: &Value) -> String {
        tr(EFFECTS.iter().find(|(key, _)| saved["effect"] == *key).unwrap_or(&EFFECTS[0]).1)
    }

    /// An effect this version doesn't have (5.4's stick figure) is Off, so a preset with it stays the one in use.
    fn preset_compare(&self, saved: &mut Value, _now: &mut Value) {
        if let Some(effect) = saved.get_mut("effect").filter(|e| !EFFECTS.iter().any(|(k, _)| *e == k)) {
            *effect = json!("off");
        }
    }

    fn get_config(&self) -> Value {
        let mut cfg = Map::new();
        cfg.insert("effect".into(), json!(self.effect));
        cfg.insert("across".into(), json!(self.across));
        for (d, v) in SLIDERS.iter().zip(self.sliders) {
            cfg.insert(d.key.into(), json!(v));
        }
        Value::Object(cfg)
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        let empty = Value::Object(Map::new());
        let cfg = if cfg.is_object() { cfg } else { &empty };
        self.effect = cfg.get("effect").and_then(Value::as_str).and_then(|e| EFFECTS.iter().find(|(k, _)| *k == e)).map_or("off", |(k, _)| *k);
        for (i, d) in SLIDERS.iter().enumerate() {
            self.sliders[i] = clamped_int(cfg.get(d.key).unwrap_or(&Value::Null), d.default, d.lo, d.hi);
        }
        self.across = cfg.get("across") == Some(&Value::Bool(true));
        // once, with the whole of it: the next hook with a host does it
        self.pending = true;
        Ok(())
    }

    fn apply_preset(&mut self, host: &mut dyn Host, cfg: &Value) -> Result<(), ConfigRejected> {
        self.set_config(cfg)?;
        self.catch_up(host);
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        vec![("Fun pack".into(), self.effect.into())]
    }
}

#[cfg(test)]
#[path = "fun_pack_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "fun_card_tests.rs"]
mod fun_card_tests;
