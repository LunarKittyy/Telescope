//! Steps the phone draws into the picture before it sends it, for a computer that can't keep up (docs/development/protocol.md, `draw`). The phone gets the
//! steps' own shaders, put into its language here, so there is one copy of each effect. Every picture says which list of steps it was drawn with, and
//! the pipeline leaves out exactly those for that picture: nothing has to be agreed on, and a phone that stops drawing is noticed on the same picture.

use base64::Engine;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::sync::Arc;
use telescope_core::frame::{Frame, FrameStage, PixelFormat, ShaderStep};
use telescope_core::orientation::Orientation;
use telescope_core::shader::{self, PassKind};

/// How many lists are remembered, for pictures still on their way when the next one is asked for.
const LISTS_KEPT: usize = 64;
/// A list that no picture shows after this long is asked for again, four times later each time: a warm phone holds on to it and starts by itself.
const ASK_AGAIN_NS: u64 = 3_000_000_000;
const ASK_AGAIN_MOST_NS: u64 = 300_000_000_000;
/// What a slider being dragged may send, so the lists leave a weak Wi-Fi to the video: a list as big as this has the next change wait a second.
const BYTES_A_SECOND: u64 = 200_000;
/// The phone's own limit for a picture's side (PictureSteps.kt), and what its 1 MB for a control leaves for a step's pictures.
const MOST_SIDE: u32 = 4096;
const MOST_PICTURE_BYTES: usize = 400_000;

/// A step for the phone: whose it is, the shader and what it is given for this size.
pub(crate) struct Part<'a> {
    pub owner: &'a str,
    pub stage: FrameStage,
    pub step: &'a ShaderStep,
    pub uniforms: &'a Value,
    pub pictures: &'a [(String, Frame)],
}

impl Part<'_> {
    /// Every picture its shader reads, the step's own and the ones for this size.
    fn all_pictures(&self) -> impl Iterator<Item = &Frame> {
        self.step.textures.iter().chain(self.pictures).map(|(_, f)| f)
    }

    /// Whether it's small enough to send: a grade from a big LUT file isn't.
    pub fn fits(&self) -> bool {
        self.all_pictures().all(|f| f.width.max(f.height) <= MOST_SIDE) && self.all_pictures().map(|f| f.data.len()).sum::<usize>() <= MOST_PICTURE_BYTES
    }
}

/// The steps of a list by plugin and stage, and the ones like them that stayed on this computer.
#[derive(Default)]
struct List {
    drawn: Vec<(String, FrameStage)>,
    left: Vec<(String, FrameStage, u64)>,
}

/// What a picture is known by on the phone, the same for the same pixels.
fn picture_id(f: &Frame) -> u64 {
    let mut hasher = DefaultHasher::new();
    (f.width, f.height, &**f.data).hash(&mut hasher);
    hasher.finish()
}

fn shader_id(step: &ShaderStep) -> u64 {
    let mut hasher = DefaultHasher::new();
    step.wgsl.hash(&mut hasher);
    hasher.finish()
}

/// One entry point in the phone's language, and what goes where: the names of its textures and of its blocks with their group and binding.
struct Drawn {
    source: String,
    /// Kept in half floats (PassKind::Soft).
    soft: bool,
    textures: Vec<(String, u32, u32)>,
    blocks: Vec<(String, u32, u32)>,
}

struct Translated {
    vertex: String,
    passes: Vec<Drawn>,
}

#[derive(Default)]
pub(crate) struct PhoneDraws {
    pub on: bool,
    number: u32,
    lists: VecDeque<(u32, List)>,
    /// What the last list was made from, when it was asked for, and how long to wait before it is asked for again.
    asked: Option<(u64, u64, u64)>,
    /// The pictures of the last list, told apart by where they are in memory: held so a new one can't be put in an old one's place.
    held: Vec<Arc<Vec<u8>>>,
    /// What those are known by on the phone.
    ids: Vec<u64>,
    /// The pictures the phone has for certain: in the list it was seen drawing and in every one sent since. They go out by their number alone.
    there: Vec<u64>,
    /// When the next change may go out.
    next: u64,
    body: Option<Value>,
    translated: HashMap<String, Option<Arc<Translated>>>,
    /// Whether the newest picture came with a list drawn into it.
    drawing: bool,
}

impl PhoneDraws {
    pub fn take(&mut self) -> Option<Value> {
        self.body.take()
    }

    /// Says in the log when the phone starts and stops.
    pub fn note_drawn(&mut self, drawing: bool) {
        if std::mem::replace(&mut self.drawing, drawing) != drawing {
            log::info!("{}", if drawing { "The phone draws effects now" } else { "The phone stopped drawing effects, this computer does them again" });
        }
    }

    /// Whether the phone was asked for anything yet.
    pub fn asked(&self) -> bool {
        self.asked.is_some()
    }

    /// Whether a picture drawn with list `number` has this step in it. A step newer than the list counts as in it when its plugin had others there, so
    /// the old look stays until the phone has the new one. A list from before this stream has whatever could be drawn.
    pub fn has(&self, number: u32, owner: &str, stage: FrameStage, step: &ShaderStep) -> bool {
        number != 0 && self.lists.iter().find(|(n, _)| *n == number).is_none_or(|(_, list)| {
            list.drawn.iter().any(|(o, s)| o == owner && *s == stage) && !list.left.iter().any(|(o, s, id)| o == owner && *s == stage && *id == shader_id(step))
        })
    }

    /// Whether this shader can run on a phone.
    pub fn portable(&mut self, step: &ShaderStep) -> bool {
        self.translate(step).is_some()
    }

    fn translate(&mut self, step: &ShaderStep) -> Option<Arc<Translated>> {
        if let Some(known) = self.translated.get(&step.wgsl) {
            return known.clone();
        }
        let made = translate(step).map(Arc::new).map_err(|why| log::info!("A step stays on this computer, its shader doesn't fit a phone: {why}")).ok();
        self.translated.insert(step.wgsl.clone(), made.clone());
        made
    }

    /// The steps the phone should draw now, on a picture of `size` that `turn` turns, and the ones that stay here. `drew` is the list the newest picture came with.
    pub fn want(&mut self, parts: &[Part], left: Vec<(String, FrameStage, &ShaderStep)>, size: (u32, u32), turn: Orientation, drew: u32, now: u64) {
        let parts = if self.on { parts } else { &[] };
        let current = self.lists.back().map_or(0, |(n, list)| if list.drawn.is_empty() { 0 } else { *n });
        if drew == 0 {
            self.there.clear();
        } else if drew == current {
            self.there.clone_from(&self.ids);
        }
        let mut hasher = DefaultHasher::new();
        let left: Vec<_> = left.into_iter().map(|(owner, stage, step)| (owner, stage, shader_id(step))).collect();
        (size, turn, &left).hash(&mut hasher);
        for part in parts {
            (part.owner, part.stage, &part.step.wgsl, part.uniforms.to_string()).hash(&mut hasher);
            part.all_pictures().for_each(|f| (f.width, Arc::as_ptr(&f.data) as usize).hash(&mut hasher));
        }
        let wanted = if parts.is_empty() { 0 } else { hasher.finish() };
        match self.asked {
            Some((had, at, wait)) if had == wanted && (drew == current || now.saturating_sub(at) < wait) => return,
            None if wanted == 0 && drew == 0 => return,
            // The newest change goes out with a later picture; an end never waits
            _ if wanted != 0 && now < self.next => return,
            _ => {}
        }
        let there = std::mem::take(&mut self.there);
        let steps: Vec<Value> = parts.iter().filter_map(|part| Some(for_phone(part, &*self.translate(part.step)?, turn.size(size), &there))).collect();
        // Starts where the clock says, so a list left on the phone by an earlier run isn't taken for one of these
        self.number = if self.number == 0 { (now >> 20) as u32 | 1 } else { self.number.wrapping_add(1).max(1) };
        self.lists.push_back((self.number, List { drawn: parts.iter().map(|p| (p.owner.to_string(), p.stage)).collect(), left }));
        if self.lists.len() > LISTS_KEPT {
            self.lists.pop_front();
        }
        // An end is asked for every time: something needs the clean picture
        let wait = self.asked.filter(|a| a.0 == wanted && wanted != 0).map_or(ASK_AGAIN_NS, |a| (a.2 * 4).min(ASK_AGAIN_MOST_NS));
        self.asked = Some((wanted, now, wait));
        self.held = parts.iter().flat_map(Part::all_pictures).map(|f| f.data.clone()).collect();
        self.ids = parts.iter().flat_map(Part::all_pictures).map(picture_id).collect();
        self.there = there.into_iter().filter(|id| self.ids.contains(id)).collect();
        let (w, h) = turn.size(size);
        log::info!("Asking the phone to draw {} steps at {w}x{h}: {}", parts.len(), parts.iter().map(|p| p.owner).collect::<Vec<_>>().join(", "));
        let (there, back) = turns(turn);
        let list = json!({"width": w, "height": h, "there": there, "back": back, "steps": steps});
        let text = if steps.is_empty() { String::new() } else { packed(&list) };
        self.next = now + text.len() as u64 * 1_000_000_000 / BYTES_A_SECOND;
        self.body = Some(json!({"action": "draw", "id": self.number, "steps": text}));
    }
}

/// Where a place in the turned picture is in the one that came in, and the other way round: x = a * u + b * v + c, y = d * u + e * v + f.
fn turns(turn: Orientation) -> ([i32; 6], [i32; 6]) {
    let read = |o: Orientation| {
        let line = |from_v: bool, flip: bool| {
            let by = if flip { -1 } else { 1 };
            [if from_v { 0 } else { by }, if from_v { by } else { 0 }, flip as i32]
        };
        let ([a, b, c], [d, e, f]) = (line(o.transpose, o.flip_x), line(!o.transpose, o.flip_y));
        [a, b, c, d, e, f]
    };
    let back = if turn.transpose { Orientation { transpose: true, flip_x: turn.flip_y, flip_y: turn.flip_x } } else { turn };
    (read(turn), read(back))
}

fn coded(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn packed(list: &Value) -> String {
    let mut out = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let _ = out.write_all(list.to_string().as_bytes());
    coded(&out.finish().unwrap_or_default())
}

/// The step as the phone gets it: each pass with its size, and by name what every texture and block of it is. The pictures in `there` go without their pixels.
fn for_phone(part: &Part, made: &Translated, (w, h): (u32, u32), there: &[u64]) -> Value {
    let own = part.step.textures.len() as u32;
    let first_pass = shader::pass_binding(part.step);
    let texture = |group: u32, binding: u32| match (group, binding) {
        (shader::GROUP_STEP, b) if b >= first_pass => format!("pass{}", b - first_pass),
        (shader::GROUP_STEP, b) => format!("picture{}", b - shader::BINDING_FIRST_TEXTURE),
        (_, shader::BINDING_HISTORY) => "last".into(),
        _ => "input".into(),
    };
    let count = made.passes.len();
    let passes: Vec<Value> = made.passes.iter().enumerate().map(|(k, pass)| {
        let (pw, ph) = if k + 1 == count { (w, h) } else { shader::pass_size(part.uniforms, k, w, h) };
        json!({
            // A pass that isn't wanted now goes out without a shader and reads as black
            "source": if k + 1 == count || shader::pass_wanted(part.uniforms, k) { pass.source.as_str() } else { "" }, "width": pw, "height": ph, "soft": pass.soft,
            "textures": pass.textures.iter().map(|(name, g, b)| (name.clone(), Value::from(texture(*g, *b)))).collect::<serde_json::Map<_, _>>(),
            "blocks": pass.blocks.iter().map(|(name, g, _)| (name.clone(), Value::from(if *g == shader::GROUP_STEP { "params" } else { "frame" }))).collect::<serde_json::Map<_, _>>(),
        })
    }).collect();
    let pictures: Vec<Value> = (0..own as usize).map(|i| {
        let (name, set) = &part.step.textures[i];
        let f = part.pictures.iter().find(|(n, _)| n == name).map_or(set, |(_, f)| f);
        let id = picture_id(f);
        json!({"width": f.width, "height": f.height, "id": format!("{id:x}"), "rgba": if there.contains(&id) { String::new() } else { coded(&f.data) }})
    }).collect();
    let params = shader::pack_uniforms(&part.step.wgsl, part.uniforms).unwrap_or_default();
    json!({"vertex": made.vertex, "passes": passes, "pictures": pictures, "params": coded(&params), "last": shader::uses_history(&part.step.wgsl)})
}

fn translate(step: &ShaderStep) -> Result<Translated, String> {
    if shader::uses_person_mask(&step.wgsl) || shader::uses_blurred(&step.wgsl) || step.textures.iter().any(|(_, f)| f.format != PixelFormat::Rgba) {
        return Err("it needs the person mask or the blur".into());
    }
    let source = shader::assemble(step)?;
    let module = naga::front::wgsl::parse_str(&source).map_err(|e| e.emit_to_string(&source))?;
    let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::default()).validate(&module).map_err(|e| e.emit_to_string(&source))?;
    let entry = |name: &str, stage| -> Result<Drawn, String> {
        use naga::back::glsl;
        // Row 0 is the top of the picture in every texture, as on the computer's card
        let options = glsl::Options { version: glsl::Version::new_gles(300), writer_flags: glsl::WriterFlags::ADJUST_COORDINATE_SPACE, ..Default::default() };
        let which = glsl::PipelineOptions { shader_stage: stage, entry_point: name.into(), multiview: None };
        let mut out = String::new();
        let mut writer = glsl::Writer::new(&mut out, &module, &info, &options, &which, naga::proc::BoundsCheckPolicies::default()).map_err(|e| e.to_string())?;
        let names = writer.write().map_err(|e| e.to_string())?;
        let place = |handle: naga::Handle<naga::GlobalVariable>| module.global_variables[handle].binding.map_or((0, 0), |b| (b.group, b.binding));
        let mut textures: Vec<_> = names.texture_mapping.iter().map(|(name, t)| (name.clone(), place(t.texture).0, place(t.texture).1)).collect();
        let mut blocks: Vec<_> = names.uniforms.iter().map(|(handle, name)| (name.clone(), place(*handle).0, place(*handle).1)).collect();
        textures.sort();
        blocks.sort();
        Ok(Drawn { source: out, soft: false, textures, blocks })
    };
    let vertex = entry(shader::VERTEX_ENTRY, naga::ShaderStage::Vertex)?.source;
    let mut passes = shader::passes(&step.wgsl).into_iter().enumerate()
        .map(|(k, kind)| Ok(Drawn { soft: kind == PassKind::Soft, ..entry(&shader::pass_entry(k), naga::ShaderStage::Fragment)? })).collect::<Result<Vec<_>, String>>()?;
    passes.push(entry(shader::FRAGMENT_ENTRY, naga::ShaderStage::Fragment)?);
    Ok(Translated { vertex, passes })
}

#[cfg(test)]
#[path = "phone_draw_tests.rs"]
mod tests;
