//! The Filters plugin: the basic filters of a photo or video editor (denoise, dehaze, clarity, sharpen, skin smoothing, vignette, glow and
//! film grain), which look at the pixels around each one where Colour grading changes each pixel alone. One plugin puts steps in two places
//! of the picture's path (`staged_frame_steps`): the clean-up and the detail work in the effects stage, before the grade, and the finish
//! (glow, vignette, grain) in the colour stage after the grade's own step, so the grade doesn't change them. Every step is a shader with a
//! CPU twin (filters_cpu.rs) for when core::balance keeps the steps off the card, and a filter at its neutral value has no step at all.

use crate::filters_cpu as cpu;
use crate::imgops::Gray;
use crate::shared::mask_small;
use serde_json::{json, Value};
use telescope_core::controls::{slider, switch, Controls};
use telescope_core::event::Event;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use telescope_core::frame::{CpuStep, Frame, FrameContext, FrameStage, FrameStep, ShaderStep, Touch};
use telescope_core::host::Host;
use telescope_core::i18n::n_;
use telescope_core::plugin::{ConfigRejected, Plugin, PluginInfo, Switched};
use telescope_core::vision::{self, status_text};

pub const NAME: &str = "filters";

const SHARPEN: &str = include_str!("filter_sharpen.wgsl");
const CLARITY: &str = include_str!("filter_clarity.wgsl");
const DEHAZE: &str = include_str!("filter_dehaze.wgsl");
const DENOISE_SPACE: &str = include_str!("filter_denoise_space.wgsl");
const DENOISE_TIME: &str = include_str!("filter_denoise_time.wgsl");
const SKIN: &str = include_str!("filter_skin.wgsl");
const FINISH: &str = include_str!("filter_finish.wgsl");

/// A slider of the card: saved name, label, tooltip, lowest, highest, default, the heading above it (if it starts a section) and which
/// slider has to be above 0 for this one to show (a radius means nothing while the amount is 0).
pub struct SliderDef {
    pub key: &'static str,
    pub icon: &'static str,
    pub label: &'static str,
    pub tip: &'static str,
    /// What the setting is, for the tools that list it (not translated).
    pub about: &'static str,
    pub lo: i64,
    pub hi: i64,
    pub default: i64,
    pub heading: &'static str,
    pub after: Option<usize>,
}

pub const DENOISE: usize = 0;
pub const OVER_TIME: usize = 1;
pub const DEHAZE_AT: usize = 2;
pub const SKIN_AT: usize = 3;
pub const SHARPEN_AT: usize = 4;
pub const RADIUS: usize = 5;
pub const THRESHOLD: usize = 6;
pub const CLARITY_AT: usize = 7;
pub const VIGNETTE: usize = 8;
pub const VIGNETTE_SIZE: usize = 9;
pub const VIGNETTE_ROUND: usize = 10;
pub const GLOW: usize = 11;
pub const GLOW_SIZE: usize = 12;
pub const GRAIN: usize = 13;
pub const GRAIN_SIZE: usize = 14;

pub const SLIDERS: [SliderDef; 15] = [
    SliderDef { key: "denoise", icon: "denoise", label: n_("Denoise"), tip: n_("Smooth the noise in each frame while keeping the edges."), about: "Smooths the noise in each frame and keeps the edges", lo: 0, hi: 100, default: 0, heading: n_("Clean up"), after: None },
    SliderDef { key: "denoise_time", icon: "timer", label: n_("Over time"), tip: n_("Average the parts that hold still with the frames before them to clean up a dim room, without ghosting on anything that moves."), about: "Averages the parts that hold still with the frames before them (cleans a dim room, moving parts are left out)", lo: 0, hi: 100, default: 0, heading: "", after: None },
    SliderDef { key: "dehaze", icon: "sun", label: n_("Dehaze"), tip: n_("Lift the washed-out look of a dirty lens, a window behind you or a cheap camera."), about: "Takes the washed-out look off a dirty lens, a window behind the person or a cheap camera", lo: 0, hi: 100, default: 0, heading: "", after: None },
    SliderDef { key: "skin", icon: "person", label: n_("Skin smoothing"), tip: n_("Soften skin inside the person mask without blurring eyes, brows, hair and edges."), about: "Softens skin inside the person mask and keeps eyes, brows, hair and edges sharp (needs the vision pack)", lo: 0, hi: 100, default: 0, heading: "", after: None },
    SliderDef { key: "sharpen", icon: "sharpen", label: n_("Sharpen"), tip: n_("Make edges crisper without a white outline."), about: "Makes edges crisper with no white outline", lo: 0, hi: 100, default: 0, heading: n_("Detail"), after: None },
    SliderDef { key: "sharpen_radius", icon: "aperture", label: n_("Radius"), tip: n_("Set how wide the detail Sharpen picks up is."), about: "How wide the detail Sharpen picks up is, in tenths of a pixel (only has an effect while sharpen is above 0)", lo: 5, hi: 30, default: 10, heading: "", after: Some(SHARPEN_AT) },
    SliderDef { key: "sharpen_threshold", icon: "sliders", label: n_("Threshold"), tip: n_("Leave detail smaller than this alone for smooth skin and walls."), about: "Detail smaller than this is left alone by Sharpen (only has an effect while sharpen is above 0)", lo: 0, hi: 100, default: 20, heading: "", after: Some(SHARPEN_AT) },
    SliderDef { key: "clarity", icon: "contrast", label: n_("Clarity"), tip: n_("Add contrast to the mid-sized detail so a flat picture looks less flat, or go below 0 to soften it."), about: "Contrast in the mid-sized detail; below 0 softens instead", lo: -100, hi: 100, default: 0, heading: "", after: None },
    SliderDef { key: "vignette", icon: "corners", label: n_("Vignette"), tip: n_("Darken the corners, or lighten them below 0."), about: "Darkens the corners, or lightens them below 0", lo: -100, hi: 100, default: 0, heading: n_("Finish"), after: None },
    SliderDef { key: "vignette_size", icon: "zoom", label: n_("Size"), tip: n_("Set the size of the clear area in the middle."), about: "How much of the picture stays clear of the vignette (only has an effect while vignette is not 0)", lo: 0, hi: 100, default: 50, heading: "", after: Some(VIGNETTE) },
    SliderDef { key: "vignette_round", icon: "aspect", label: n_("Roundness"), tip: n_("Shape the vignette from the frame's own shape to a circle."), about: "Vignette shape, from the frame's own shape to a circle (only has an effect while vignette is not 0)", lo: 0, hi: 100, default: 50, heading: "", after: Some(VIGNETTE) },
    SliderDef { key: "glow", icon: "sparkle", label: n_("Glow"), tip: n_("Add a soft bloom around the bright parts, like an old lens or a diffusion filter."), about: "A soft bloom around the bright parts", lo: 0, hi: 100, default: 0, heading: "", after: None },
    SliderDef { key: "glow_size", icon: "blur", label: n_("Spread"), tip: n_("Set how far the glow reaches."), about: "How far the glow reaches (only has an effect while glow is above 0)", lo: 0, hi: 100, default: 50, heading: "", after: Some(GLOW) },
    SliderDef { key: "grain", icon: "grain", label: n_("Film grain"), tip: n_("Add grain that moves every frame and is strongest in the mid-tones, like film."), about: "Grain that moves every frame, strongest in the mid-tones", lo: 0, hi: 100, default: 0, heading: "", after: None },
    SliderDef { key: "grain_size", icon: "grid", label: n_("Grain size"), tip: n_("Set how coarse the film grain is."), about: "How coarse the film grain is (only has an effect while film grain is above 0)", lo: 0, hi: 100, default: 25, heading: "", after: Some(GRAIN) },
];

/// What the card says about the phone's own filters: sharpening twice looks worse than once.
const CAMERA_NOTE: &str = n_("Also on the phone");
const CAMERA_NOTE_DETAIL: &str = n_("The Camera card has the phone's own Sharpening and Noise reduction. Using both looks worse.");

/// What the sliders say, as the numbers the shaders and filters_cpu.rs take.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub values: [i64; 15],
}

impl Default for Settings {
    fn default() -> Self {
        Settings { values: std::array::from_fn(|i| SLIDERS[i].default) }
    }
}

impl Settings {
    fn v(&self, i: usize) -> f32 {
        self.values[i] as f32
    }

    pub fn denoise_space(&self) -> Option<cpu::DenoiseSpace> {
        (self.values[DENOISE] > 0).then(|| cpu::DenoiseSpace { range: 0.02 + 0.13 * self.v(DENOISE) / 100.0 })
    }

    pub fn denoise_time(&self) -> Option<cpu::DenoiseTime> {
        (self.values[OVER_TIME] > 0).then(|| cpu::DenoiseTime { tolerance: 0.02 + 0.06 * self.v(OVER_TIME) / 100.0, keep: 0.5 + 0.4 * self.v(OVER_TIME) / 100.0 })
    }

    pub fn dehaze(&self) -> Option<cpu::Dehaze> {
        (self.values[DEHAZE_AT] > 0).then(|| cpu::Dehaze { strength: self.v(DEHAZE_AT) / 100.0 })
    }

    pub fn skin(&self) -> Option<cpu::Skin> {
        (self.values[SKIN_AT] > 0).then(|| cpu::Skin { strength: self.v(SKIN_AT) / 100.0 })
    }

    pub fn sharpen(&self) -> Option<cpu::Sharpen> {
        (self.values[SHARPEN_AT] > 0).then(|| cpu::Sharpen { amount: 2.0 * self.v(SHARPEN_AT) / 100.0, sigma: self.v(RADIUS) / 10.0, gate: 0.1 * self.v(THRESHOLD) / 100.0 })
    }

    pub fn clarity(&self) -> Option<cpu::Clarity> {
        // Up to 1.5 more of the detail; below 0 only as far as the blur itself, so softening never turns the detail upside down
        (self.values[CLARITY_AT] != 0).then(|| cpu::Clarity { amount: if self.values[CLARITY_AT] < 0 { self.v(CLARITY_AT) / 100.0 } else { 1.5 * self.v(CLARITY_AT) / 100.0 } })
    }

    pub fn finish(&self) -> Option<cpu::Finish> {
        let on = self.values[VIGNETTE] != 0 || self.values[GLOW] > 0 || self.values[GRAIN] > 0;
        on.then(|| cpu::Finish {
            vignette: self.v(VIGNETTE) / 100.0,
            vignette_inner: 0.15 + 0.7 * self.v(VIGNETTE_SIZE) / 100.0,
            vignette_round: self.v(VIGNETTE_ROUND) / 100.0,
            glow: self.v(GLOW) / 100.0,
            glow_radius: 20.0 + 80.0 * self.v(GLOW_SIZE) / 100.0,
            grain: self.v(GRAIN) / 100.0,
            grain_size: 1.0 + 3.0 * self.v(GRAIN_SIZE) / 100.0,
        })
    }

    /// The steps with the stage each one belongs in. Clean-up and detail come first, in the effects stage; the finish is in the colour stage,
    /// where the grade's own step is already ahead of it. Nothing at a neutral value has a step.
    pub fn steps(&self) -> Vec<(FrameStage, FrameStep)> {
        self.steps_with(&Memories::default(), true)
    }

    /// The same, with the memories the CPU denoise over time keeps its last pictures in (the plugin's, so a new step for a changed setting
    /// goes on from them) and whether skin smoothing has any chance of a person mask (no vision pack means none, ever).
    pub fn steps_with(&self, memories: &Memories, skin_possible: bool) -> Vec<(FrameStage, FrameStep)> {
        let mut out = Vec::new();
        let mut early = |step: FrameStep| out.push((FrameStage::Effects, step));
        if let Some(p) = self.denoise_time() {
            let (run_memories, forget_memories, (tolerance, keep)) = (memories.clone(), memories.clone(), (p.tolerance, p.keep));
            let step = Pixels::new(move |planes, meta, _| {
                // The registry is locked only to find the stream's own memory, so streams don't wait for each other's frames
                let memory = run_memories.lock().unwrap_or_else(|e| e.into_inner()).entry(meta.source.to_string()).or_default().clone();
                let mut memory = memory.lock().unwrap_or_else(|e| e.into_inner());
                cpu::denoise_time(planes, &mut memory, &p, meta.source, meta.time_ns)
            }).forgetting(move |source| {
                let memory = forget_memories.lock().unwrap_or_else(|e| e.into_inner()).get(source).cloned();
                if let Some(memory) = memory {
                    memory.lock().unwrap_or_else(|e| e.into_inner()).reset();
                }
            });
            early(FrameStep::Either(shader(DENOISE_TIME, json!({"tolerance": tolerance, "keep": keep, "pass_sizes": [2]})), Box::new(step)));
        }
        if let Some(p) = self.denoise_space() {
            early(FrameStep::Either(shader(DENOISE_SPACE, json!({"range": p.range})), Box::new(Pixels::new(move |planes, _, _| cpu::denoise_space(planes, &p)))));
        }
        if let Some(p) = self.dehaze() {
            early(FrameStep::Either(shader(DEHAZE, json!({"strength": p.strength, "pass_sizes": [2, 2]})), Box::new(Pixels::new(move |planes, _, _| cpu::dehaze(planes, &p)))));
        }
        if let Some(p) = self.clarity() {
            let amount = p.amount;
            let uniforms = move |w: u32, h: u32| {
                let gap = cpu::clarity_step(h as usize) as u32;
                json!({"amount": amount, "gap": gap, "pass_sizes": [smaller(w, h, gap), smaller(w, h, gap)]})
            };
            early(FrameStep::Either(shader(CLARITY, uniforms(1, 1)), Box::new(Pixels::new(move |planes, _, _| cpu::clarity(planes, &p)).sized(uniforms))));
        }
        if let Some(p) = self.sharpen() {
            let (amount, sigma, gate) = (p.amount, p.sigma, p.gate);
            let uniforms = move |w: u32, h: u32| {
                let (shrink, taps) = cpu::sharpen_taps(sigma, h as usize);
                let small = if shrink > 0 { json!(smaller(w, h, shrink)) } else { json!(0) };
                json!({"amount": amount, "gate": gate, "shrink": shrink, "taps": taps, "pass_sizes": [small, small]})
            };
            early(FrameStep::Either(shader(SHARPEN, uniforms(1, 1)), Box::new(Pixels::new(move |planes, _, _| cpu::sharpen(planes, &p)).sized(uniforms))));
        }
        if let Some(p) = self.skin().filter(|_| skin_possible) {
            let strength = p.strength;
            let uniforms = move |w: u32, h: u32| {
                let gap = cpu::skin_step(h as usize) as u32;
                json!({"strength": strength, "gap": gap, "pass_sizes": [smaller(w, h, gap), smaller(w, h, gap)]})
            };
            early(FrameStep::Either(shader(SKIN, uniforms(1, 1)), Box::new(Pixels::masked(move |planes, _, mask| {
                if let Some(mask) = mask {
                    cpu::skin(planes, mask, &p)
                }
            }).sized(uniforms))));
        }
        if let Some(p) = self.finish() {
            let look = json!({"vignette": p.vignette, "inner": p.vignette_inner, "round": p.vignette_round, "glow": p.glow, "grain": p.grain, "grain_size": p.grain_size});
            let (glows, radius) = (p.glow > 0.0, p.glow_radius);
            let uniforms = move |w: u32, h: u32| {
                let gap = cpu::glow_step(radius, h as usize) as u32;
                let (quarter, small) = if glows { (json!(smaller(w, h, 4)), json!(smaller(w, h, gap))) } else { (json!(0), json!(0)) };
                let mut all = look.clone();
                (all["gap"], all["pass_sizes"]) = (json!(gap), json!([quarter, small, small, small]));
                all
            };
            out.push((FrameStage::Colour, FrameStep::Either(shader(FINISH, uniforms(1, 1)), Box::new(Pixels::new(move |planes, meta, _| cpu::finish(planes, &p, meta.number)).sized(uniforms)))));
        }
        out
    }
}

/// The size of a picture of w x h made `by` times smaller, its last blocks cut off by the edge.
fn smaller(w: u32, h: u32, by: u32) -> [u32; 2] {
    [w.div_ceil(by), h.div_ceil(by)]
}

fn shader(wgsl: &str, uniforms: Value) -> ShaderStep {
    ShaderStep { keeps_geometry: false, wgsl: wgsl.into(), uniforms, textures: Vec::new() }
}

/// What the CPU denoise over time remembers, by the stream it saw, each in a lock of its own. The plugin keeps it, so moving a slider
/// (which makes every step new) doesn't make the average start again.
pub type Memories = Arc<Mutex<HashMap<String, Arc<Mutex<cpu::Memory>>>>>;

/// What a CPU filter is told about the frame it runs on.
pub struct Meta<'a> {
    pub number: u32,
    pub time_ns: u64,
    pub source: &'a str,
}

type Run = Box<dyn FnMut(&mut cpu::Planes, &mut Meta, Option<&Gray>) + Send>;

/// What a CPU twin may take for one frame before it steps aside: a step that holds up the stream is worse than a picture without the filter.
pub const CPU_BUDGET_MS: u64 = 20;
/// The budget a step is held to: CPU_BUDGET_MS, except in a test that checks the picture and not the clock.
fn budget_ms() -> u64 {
    #[cfg(test)]
    if tests_ignore_the_clock::get() {
        return u64::MAX;
    }
    CPU_BUDGET_MS
}

/// A test that checks what a step does to a picture must not fail because a busy machine took longer than the budget.
#[cfg(test)]
pub(crate) mod tests_ignore_the_clock {
    use std::cell::Cell;

    thread_local!(static IGNORE: Cell<bool> = const { Cell::new(false) });

    pub fn get() -> bool {
        IGNORE.with(Cell::get)
    }

    pub fn set(on: bool) {
        IGNORE.with(|i| i.set(on));
    }
}

/// How many frames it then lets pass untouched before it tries again, doubling each time the try is too slow again (up to CPU_REST_MOST).
pub const CPU_REST_FRAMES: u32 = 60;
pub const CPU_REST_MOST: u32 = 960;
/// How many frames a mask-needing step waits before it looks for a mask again once there was none.
const NO_MASK_REST: u32 = 30;

/// A filter's CPU twin as a frame step, on the frame's planes. It times itself, and a
/// frame that took longer than CPU_BUDGET_MS makes it skip the next CPU_REST_FRAMES (the picture comes out as the camera made it), and
/// twice as many each time it's still too slow when it tries again, so a heavy filter on a big picture settles into rare tries instead
/// of pulsing. That is what happens when a game keeps the card busy and the processor is the only place left.
struct Pixels {
    run: Run,
    wants_mask: bool,
    resting: AtomicU32,
    /// How many tries in a row were too slow.
    slow: u32,
    /// For a filter that keeps pictures of its own: told when the picture's geometry changed, to drop them.
    forget: Option<Box<dyn Fn(&str) + Send>>,
    /// The shader's uniforms for a picture of a size, where they depend on it.
    sized: Option<SizedUniforms>,
}

type SizedUniforms = Box<dyn Fn(u32, u32) -> Value + Send>;

impl Pixels {
    fn new(run: impl FnMut(&mut cpu::Planes, &mut Meta, Option<&Gray>) + Send + 'static) -> Pixels {
        Pixels { run: Box::new(run), wants_mask: false, resting: AtomicU32::new(0), slow: 0, forget: None, sized: None }
    }

    /// One that needs the person mask and leaves the frame alone while there is none.
    fn masked(run: impl FnMut(&mut cpu::Planes, &mut Meta, Option<&Gray>) + Send + 'static) -> Pixels {
        Pixels { run: Box::new(run), wants_mask: true, resting: AtomicU32::new(0), slow: 0, forget: None, sized: None }
    }

    fn forgetting(mut self, forget: impl Fn(&str) + Send + 'static) -> Pixels {
        self.forget = Some(Box::new(forget));
        self
    }

    fn sized(mut self, uniforms: impl Fn(u32, u32) -> Value + Send + 'static) -> Pixels {
        self.sized = Some(Box::new(uniforms));
        self
    }
}

impl CpuStep for Pixels {
    fn keeps_geometry(&self) -> bool {
        true
    }

    /// Not one that keeps pictures of its own (denoise over time), or that asks for the person mask
    fn pixels_only(&self) -> bool {
        self.forget.is_none() && !self.wants_mask
    }

    fn card_uniforms(&mut self, width: u32, height: u32) -> Option<Value> {
        self.sized.as_ref().map(|uniforms| uniforms(width, height))
    }

    fn forget_history(&mut self, source: &str) {
        if let Some(forget) = &self.forget {
            forget(source);
        }
    }

    fn touch(&self, _ctx: &dyn FrameContext) -> Touch {
        if self.resting.load(Ordering::Relaxed) > 0 {
            self.resting.fetch_sub(1, Ordering::Relaxed);
            return Touch::Nothing;
        }
        Touch::Changes
    }

    fn too_slow(&self) -> bool {
        self.slow > 0
    }

    fn process(&mut self, frame: &mut Frame, ctx: &dyn FrameContext) {
        let began = std::time::Instant::now();
        // A try after a rest is only kept when it was quick, so a filter that stays too slow doesn't show up on one frame in every few hundred
        let before = (self.slow > 0).then(|| frame.data.clone());
        let mask = if self.wants_mask {
            match mask_small(ctx, frame, (frame.width as usize).div_ceil(2), (frame.height as usize).div_ceil(2)) {
                Some(mask) => Some(mask),
                None => {
                    // nothing to do without one, and a step that says it changes the frame brings it down from the card to find out
                    self.resting.store(NO_MASK_REST, Ordering::Relaxed);
                    return;
                }
            }
        } else {
            None
        };
        let source = ctx.source_id().to_string();
        let mut meta = Meta { number: frame.number as u32, time_ns: frame.time_ns, source: &source };
        cpu::on_planes(frame, |planes| (self.run)(planes, &mut meta, mask.as_ref()));
        self.timed(began, frame, before);
    }
}

impl Pixels {
    /// Notes how long a frame took, and steps aside for a while when it was too long.
    fn timed(&mut self, began: std::time::Instant, frame: &mut Frame, before: Option<Arc<Vec<u8>>>) {
        if began.elapsed().as_millis() as u64 > budget_ms() {
            if let Some(before) = before {
                frame.replace_data(before.to_vec());
            }
            self.slow += 1;
            let rest = (CPU_REST_FRAMES << (self.slow - 1).min(8)).min(CPU_REST_MOST);
            if self.slow == 1 {
                log::info!("A Filters step took {} ms on the processor for a {}x{} frame; it rests for {rest} frames and tries again", began.elapsed().as_millis(), frame.width, frame.height);
            }
            self.resting.store(rest, Ordering::Relaxed);
        } else {
            self.slow = 0;
        }
    }
}

#[derive(Clone)]
pub struct FiltersPlugin {
    controls: Controls,
    /// The sliders of the table, as the steps take them.
    settings: Settings,
    memories: Memories,
    /// There is, or could be, a vision pack to give skin smoothing its person mask.
    skin_possible: bool,
}

impl Default for FiltersPlugin {
    fn default() -> Self {
        FiltersPlugin::new()
    }
}

impl FiltersPlugin {
    pub fn new() -> FiltersPlugin {
        let on = switch("on", n_("Filters"), true).in_header().tip(n_("Turn every filter off to see the picture without them."))
            .about("Whether the filters are applied (off shows the picture without them)").shortcut("filters.on", n_("Filters"));
        let sliders = SLIDERS.iter().enumerate().map(|(i, s)| {
            let c = slider(s.key, s.label, s.lo..=s.hi, s.default).tip(s.tip).about(s.about).icon(s.icon).section(s.heading).needs("on");
            let c = if let Some(parent) = s.after { c.under(SLIDERS[parent].key) } else { c };
            match i {
                RADIUS => c.tenths().unit(" px"),
                VIGNETTE | CLARITY_AT => c.signed(),
                SKIN_AT => c.needs("skin-available").with_vision(),
                _ => c,
            }
        });
        let controls = Controls::new(NAME, n_("Filters"), n_("Sharpen, clean up and finish the picture like a photo editor."), "sliders", std::iter::once(on).chain(sliders).collect())
            .resets(n_("Set every filter back to neutral.")).note(CAMERA_NOTE, CAMERA_NOTE_DETAIL).fact("skin-available", json!(true));
        FiltersPlugin { controls, settings: Settings::default(), memories: Memories::default(), skin_possible: true }
    }

    pub fn is_on(&self) -> bool {
        self.controls.on("on")
    }

    /// The filters that aren't at neutral.
    fn used(&self) -> Vec<&'static str> {
        SLIDERS.iter().enumerate().filter(|(i, s)| self.settings.values[*i] != s.default && s.after.is_none()).map(|(_, s)| s.key).collect()
    }

    fn read_controls(&mut self) {
        self.settings.values = std::array::from_fn(|i| self.controls.number(SLIDERS[i].key));
    }

    /// What the card says about skin smoothing. Without a pack (missing, failing or still on its way) it has no mask to work with, so its step stays out until there is.
    fn show(&mut self, host: &mut dyn Host) {
        let (state, pack) = (host.vision_state(), host.vision_pack());
        let possible = state != vision::MISSING && state != vision::FAILED && !pack.downloading;
        let smoothing = self.settings.values[SKIN_AT] > 0;
        if possible != self.skin_possible {
            self.skin_possible = possible;
            if self.is_on() && smoothing {
                host.refresh_frame_step();
            }
        }
        let (text, download) = status_text(smoothing || !possible, "", false, &state, &pack);
        self.controls.say(json!({"skin-available": possible, "vision-text": text, "vision-download": download, "vision-failed": download && !pack.error.is_empty()}));
        self.controls.show(host);
    }
}

impl Plugin for FiltersPlugin {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            name: NAME.into(),
            title: n_("Filters").into(),
            about: n_("Add photo editor filters like sharpen, clarity, dehaze, denoise, skin smoothing, vignette, glow and film grain.").into(),
            category: "look".into(),
            icon: "sliders".into(),
            optional: true,
            in_presets: true,
            // how noisy or soft a picture is depends on the camera
            device_local: true,
            // The clean-up goes before the grade; staged_frame_steps puts the finish after it
            frame_stage: FrameStage::Effects,
            ..Default::default()
        }
    }

    fn copy(&self, _camera: &str) -> Option<Box<dyn Plugin>> {
        Some(Box::new(FiltersPlugin { memories: Memories::default(), ..self.clone() }))
    }

    fn card_controls_mut(&mut self) -> Option<&mut Controls> {
        Some(&mut self.controls)
    }

    fn card_controls(&self) -> Option<&Controls> {
        Some(&self.controls)
    }

    fn switched_on(&self) -> Option<Switched> {
        Some(Switched::from(self.is_on() && !self.used().is_empty()).set_to(self.controls.config()))
    }

    fn set_switched_on(&mut self, host: &mut dyn Host, on: bool, was: &Value) {
        // At neutral by now, by Reset or a preset: the switch alone would do nothing
        if on && self.used().is_empty() {
            self.controls.set_config(was);
        }
        self.controls.set("on", json!(on));
        host.schedule_save();
        self.on_control(host, "on");
    }

    fn on_control(&mut self, host: &mut dyn Host, _key: &str) {
        self.read_controls();
        self.show(host);
        host.refresh_frame_step();
    }

    fn setup(&mut self, host: &mut dyn Host) {
        self.show(host);
    }

    fn on_event(&mut self, host: &mut dyn Host, event: &Event) {
        self.controls.hear(host, event);
        if crate::vision_row::changes_it(event) {
            self.show(host);
        }
    }

    fn on_stream_stop(&mut self, _host: &mut dyn Host) {
        // A stopped stream's pictures are 24 MiB each at 1080p; a running one starts its average again from its next frame
        self.memories.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    fn staged_frame_steps(&mut self) -> Vec<(FrameStage, FrameStep)> {
        if !self.is_on() || self.settings.denoise_time().is_none() {
            // Nothing is averaging, so nothing needs the pictures it kept
            self.memories.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        if self.is_on() { self.settings.steps_with(&self.memories, self.skin_possible) } else { Vec::new() }
    }

    fn set_config(&mut self, cfg: &Value) -> Result<(), ConfigRejected> {
        self.controls.set_config(cfg);
        self.read_controls();
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let used = self.used();
        let state = if !self.is_on() { "off".to_string() } else if used.is_empty() { "on, nothing set".to_string() } else { format!("on, {}", used.join(" ")) };
        vec![("Filters".into(), state)]
    }
}

#[cfg(test)]
#[path = "filters_tests.rs"]
mod tests;
