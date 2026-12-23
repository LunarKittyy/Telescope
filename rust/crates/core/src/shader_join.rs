//! Neighbouring steps drawn as one shader. Each step's code goes in with its top-level names ending in its number, and its sample() is what the steps
//! before it make of the source, so nothing is drawn in between. The source is the picture as RGBA or as the camera's three planes.

use super::*;
use std::collections::BTreeSet;

/// The joined module's bindings in group 0. The source is one RGBA picture, or a plane at each of SOURCE.
pub const SOURCE: [u32; 3] = [0, 4, 5];
pub const SAMPLER: u32 = 1;
pub const FRAME: u32 = 2;
pub const MASK: u32 = 3;

/// The entry points for the picture: RGBA, RGBA with its brightness plane, the brightness plane alone and both colour planes.
pub const DRAW_RGBA: &str = "telescope_draw_rgba";
pub const DRAW_RGBA_Y: &str = "telescope_draw_rgba_y";
pub const DRAW_Y: &str = "telescope_draw_y";
pub const DRAW_UV: &str = "telescope_draw_uv";

/// What the first step reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    Rgba,
    /// BT.601 planes in the limited range, their colour samples blended between pixels.
    Planes,
    /// The same with every pixel taking the colour sample of its 2 x 2 block.
    Blocks,
}

/// What a step brings to a joined shader.
#[derive(Clone, Debug)]
pub struct Part {
    pub wgsl: String,
    /// The names of its textures.
    pub textures: Vec<String>,
    pub kind: StepKind,
    pub passes: Vec<PassKind>,
    pub params: bool,
    /// Its picture reads the source elsewhere than at the pixel it makes, so what comes before it is drawn first.
    pub around: bool,
    /// It reads the source many times over, which is cheaper from one RGBA picture than from three planes.
    pub many: bool,
}

/// What sits at a binding of group GROUP_STEP, by step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bound {
    Params(usize),
    Texture(usize, usize),
    Pass(usize, usize),
}

impl Part {
    /// None for a step that can't share a shader: one that uses its last frame, the shared blur or planes of its own.
    pub fn of(step: &ShaderStep) -> Option<Part> {
        let own_planes = [BLUR_PLANES, BLUR_CUTOUT].iter().any(|k| step.uniforms.get(*k).is_some()) || step.textures.iter().any(|(n, _)| [ROOM_PICTURE, BLUR_CUTOUT].contains(&n.as_str()));
        if uses_history(&step.wgsl) || uses_blurred(&step.wgsl) || own_planes {
            return None;
        }
        let kind = step_kind(&step.wgsl);
        Some(Part {
            textures: step.textures.iter().map(|(n, _)| n.clone()).collect(),
            kind,
            passes: passes(&step.wgsl),
            params: !params_layout(&step.wgsl).ok()?.is_empty(),
            around: kind == StepKind::Effect || reads_outside_passes(&step.wgsl) > 0,
            many: kind == StepKind::Effect && reads_outside_passes(&step.wgsl) > 1,
            wgsl: strip_comments(&step.wgsl),
        })
    }
}

/// The words of some code with where each starts: names and numbers, nothing in between.
fn words(code: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in code.char_indices().chain([(code.len(), ' ')]) {
        match (c.is_ascii_alphanumeric() || c == '_', start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((s, &code[s..i]));
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Each declaration outside any braces: what kind it is, its name and where it starts and ends.
fn declared(code: &str) -> Vec<(&str, &str, usize, usize)> {
    let depth_at = |i: usize| code[..i].bytes().fold(0i32, |d, b| d + (b == b'{') as i32 - (b == b'}') as i32);
    let words = words(code);
    let starts: Vec<usize> = (0..words.len()).filter(|&i| ["fn", "struct", "const", "override", "alias", "var"].contains(&words[i].1) && depth_at(words[i].0) == 0).collect();
    starts.iter().enumerate().filter_map(|(n, &i)| {
        // var<private> has a word between it and its name
        let name = words.get(i + 1 + (words[i].1 == "var" && code[words[i].0 + 3..].trim_start().starts_with('<')) as usize)?;
        Some((words[i].1, name.1, words[i].0, starts.get(n + 1).map_or(code.len(), |&j| words[j].0)))
    }).collect()
}

/// How often a shader's own picture reads the source: every call counts, and one in a loop or a helper as many.
fn reads_outside_passes(wgsl: &str) -> usize {
    let code = strip_comments(wgsl);
    declared(&code).into_iter().filter(|(kind, name, ..)| *kind == "fn" && !name.starts_with("pass_")).map(|(_, name, from, to)| {
        let body = words(&code[from..to]);
        let calls = body.iter().filter(|(_, w)| ["sample", "telescope_light"].contains(w)).count();
        calls * if name == ENTRY && !body.iter().any(|(_, w)| *w == "for") { 1 } else { 9 }
    }).sum()
}

/// The code with each of `names` given `suffix`, but for a field of that name (after a dot, or declared in a struct).
fn renamed(code: &str, names: &BTreeSet<String>, suffix: &str) -> String {
    let structs: Vec<(usize, usize)> = declared(code).into_iter().filter(|d| d.0 == "struct")
        .map(|(_, _, from, _)| (from + code[from..].find('{').unwrap_or(0), from + code[from..].find('}').unwrap_or(0))).collect();
    let mut out = String::with_capacity(code.len() + 256);
    let mut done = 0;
    for (at, word) in words(code) {
        let end = at + word.len();
        let field = code[..at].trim_end().ends_with('.') || (structs.iter().any(|&(a, b)| a < at && at < b) && code[end..].trim_start().starts_with(':'));
        out += &code[done..end];
        if names.contains(word) && !field {
            out += suffix;
        }
        done = end;
    }
    out + &code[done..]
}

/// What each binding of the joined module's group GROUP_STEP holds, in order from 0.
pub fn bindings(parts: &[&Part]) -> Vec<Bound> {
    parts.iter().enumerate().flat_map(|(k, p)| {
        p.params.then_some(Bound::Params(k)).into_iter().chain((0..p.textures.len()).map(move |i| Bound::Texture(k, i))).chain((0..p.passes.len()).map(move |i| Bound::Pass(k, i)))
    }).collect()
}

/// The entry point that makes step k's pass i.
pub fn pass_entry(k: usize, i: usize) -> String {
    format!("telescope_pass_{k}_{i}")
}

/// Whether a run of steps from this source only touches the brightness plane.
pub fn only_light(parts: &[&Part], source: Source) -> bool {
    source != Source::Rgba && parts.iter().all(|p| p.kind == StepKind::Light)
}

const LUMA_OF_BYTE: &str = "clamp((textureSampleLevel(telescope_source, telescope_sampler, uv, 0.0).r * 255.0 - 16.0) / 219.0, 0.0, 1.0)";

fn source_code(source: Source) -> String {
    if source == Source::Rgba {
        return "\
fn telescope_colour(uv: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(telescope_source, telescope_sampler, uv, 0.0).rgb;
}
fn telescope_brightness(uv: vec2<f32>) -> f32 {
    return telescope_luma(telescope_colour(uv));
}
".into();
    }
    let chroma = if source == Source::Planes {
        "vec2<f32>(textureSampleLevel(telescope_source_u, telescope_sampler, uv, 0.0).r, textureSampleLevel(telescope_source_v, telescope_sampler, uv, 0.0).r)"
    } else {
        "vec2<f32>(textureLoad(telescope_source_u, block, 0).r, textureLoad(telescope_source_v, block, 0).r)"
    };
    let block = if source == Source::Blocks { "    let block = clamp(vec2<i32>(floor(uv * frame.size)), vec2<i32>(0), vec2<i32>(frame.size) - 1) / 2;\n" } else { "" };
    format!("\
fn telescope_colour(uv: vec2<f32>) -> vec3<f32> {{
{block}    let c = {chroma} * 255.0 - 128.0;
    let y = 1.164383 * (textureSampleLevel(telescope_source, telescope_sampler, uv, 0.0).r * 255.0 - 16.0);
    return clamp(vec3<f32>(y + 1.596027 * c.y, y - 0.391762 * c.x - 0.812968 * c.y, y + 2.017232 * c.x) / 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
}}
fn telescope_brightness(uv: vec2<f32>) -> f32 {{
    return {LUMA_OF_BYTE};
}}
")
}

/// The module that draws these steps one after the other in one go.
pub fn module(parts: &[&Part], source: Source) -> String {
    let mut out = String::from("\
alias telescope_soft = vec4<f32>;

struct FrameInfo {
    size: vec2<f32>,
    time: f32,
    number: u32,
    has_mask: u32,
    has_history: u32,
}

");
    let sources = if source == Source::Rgba { 1 } else { 3 };
    for (binding, name) in SOURCE.iter().zip(["telescope_source", "telescope_source_u", "telescope_source_v"]).take(sources) {
        out += &format!("@group(0) @binding({binding}) var {name}: texture_2d<f32>;\n");
    }
    out += &format!("\
@group(0) @binding({SAMPLER}) var telescope_sampler: sampler;
@group(0) @binding({FRAME}) var<uniform> frame: FrameInfo;
@group(0) @binding({MASK}) var telescope_mask: texture_2d<f32>;

fn telescope_luma(c: vec3<f32>) -> f32 {{
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}}

fn sample_texture(t: texture_2d<f32>, uv: vec2<f32>) -> vec4<f32> {{
    return textureSampleLevel(t, telescope_sampler, uv, 0.0);
}}

fn person_mask(uv: vec2<f32>) -> f32 {{
    return textureSampleLevel(telescope_mask, telescope_sampler, uv, 0.0).r;
}}

fn has_person_mask() -> bool {{
    return frame.has_mask != 0u;
}}

");
    out += &source_code(source);
    if parts.iter().any(|p| p.passes.contains(&PassKind::Number)) {
        out += PACK_HELPERS;
    }
    let bound = bindings(parts);
    let at = |b: Bound| bound.iter().position(|x| *x == b).unwrap();
    // Up to here only brightness was asked for and changed, so a light() needs none of the colours
    let mut lit = true;
    for (k, part) in parts.iter().enumerate() {
        let suffix = format!("_s{k}");
        let before = |f: &str, first: &str| if k == 0 { format!("{first}(uv)") } else { format!("{f}_{}(uv)", k - 1) };
        out += &format!("\nfn sample{suffix}(uv: vec2<f32>) -> vec4<f32> {{\n    return vec4<f32>({}, 1.0);\n}}\n", before("telescope_after", "telescope_colour"));
        let light = if lit { before("telescope_light_after", "telescope_brightness") } else { format!("telescope_luma({})", before("telescope_after", "telescope_colour")) };
        out += &format!("fn telescope_light{suffix}(uv: vec2<f32>) -> f32 {{\n    return {light};\n}}\n");
        let mut names: BTreeSet<String> = declared(&part.wgsl).into_iter().map(|d| d.1.to_string()).collect();
        names.extend(["sample".into(), "telescope_light".into(), "params".into()]);
        if part.params {
            out += &format!("@group({GROUP_STEP}) @binding({}) var<uniform> params{suffix}: {PARAMS}{suffix};\n", at(Bound::Params(k)));
        }
        for (i, name) in part.textures.iter().enumerate() {
            out += &format!("@group({GROUP_STEP}) @binding({}) var {name}{suffix}: texture_2d<f32>;\n", at(Bound::Texture(k, i)));
            names.insert(name.clone());
        }
        for (i, kind) in part.passes.iter().enumerate() {
            out += &pass_helpers(i, *kind, at(Bound::Pass(k, i)) as u32, &suffix);
            names.extend(["passed", "passed_size", "passed_smooth"].map(|n| format!("{n}_{i}")));
            let value = if *kind == PassKind::Number { format!("telescope_pack(pass_{i}{suffix}(at))") } else { format!("pass_{i}{suffix}(at)") };
            out += &format!("\n@fragment\nfn {}(v: TelescopeVertex) -> @location(0) vec4<f32> {{\n    let at = vec2<i32>(floor(v.position.xy));\n    return {value};\n}}\n", pass_entry(k, i));
        }
        out += &renamed(&part.wgsl, &names, &suffix);
        let made = match part.kind {
            StepKind::Effect => format!("effect{suffix}(uv).rgb"),
            StepKind::Pixel => format!("pixel{suffix}(sample{suffix}(uv).rgb, uv)"),
            StepKind::Light => "c + by".into(),
        };
        let by = if part.kind == StepKind::Light { format!("    let c = sample{suffix}(uv).rgb;\n    let y = telescope_luma(c);\n    let by = light{suffix}(y, uv) - y;\n") } else { String::new() };
        out += &format!("\nfn telescope_after_{k}(uv: vec2<f32>) -> vec3<f32> {{\n{by}    return clamp({made}, vec3<f32>(0.0), vec3<f32>(1.0));\n}}\n");
        lit &= part.kind == StepKind::Light;
        if lit {
            out += &format!("fn telescope_light_after_{k}(uv: vec2<f32>) -> f32 {{\n    return light{suffix}(telescope_light{suffix}(uv), uv);\n}}\n");
        }
    }
    let last = parts.len() - 1;
    out += "
struct TelescopeVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn telescope_vs(@builtin(vertex_index) i: u32) -> TelescopeVertex {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: TelescopeVertex;
    out.position = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    return out;
}

struct TelescopePair {
    @location(0) a: vec4<f32>,
    @location(1) b: vec4<f32>,
}

fn telescope_y(c: vec3<f32>) -> vec4<f32> {
    return vec4<f32>((16.0 + dot(c, vec3<f32>(65.481, 128.553, 24.966))) / 255.0, 0.0, 0.0, 1.0);
}
";
    let y = if only_light(parts, source) {
        // What the steps change is added to the camera's own sample, so what they leave alone stays the same byte
        format!("vec4<f32>(textureSampleLevel(telescope_source, telescope_sampler, v.uv, 0.0).r + (telescope_light_after_{last}(v.uv) - telescope_brightness(v.uv)) * 219.0 / 255.0, 0.0, 0.0, 1.0)")
    } else {
        format!("telescope_y(telescope_after_{last}(v.uv))")
    };
    out += &format!("
@fragment
fn {DRAW_RGBA}(v: TelescopeVertex) -> @location(0) vec4<f32> {{
    return vec4<f32>(telescope_after_{last}(v.uv), 1.0);
}}

@fragment
fn {DRAW_RGBA_Y}(v: TelescopeVertex) -> TelescopePair {{
    let c = telescope_after_{last}(v.uv);
    return TelescopePair(vec4<f32>(c, 1.0), telescope_y(c));
}}

@fragment
fn {DRAW_Y}(v: TelescopeVertex) -> @location(0) vec4<f32> {{
    return {y};
}}

// The steps on the mean of the 2 x 2 pixels a colour sample stands for
@fragment
fn {DRAW_UV}(v: TelescopeVertex) -> TelescopePair {{
    let c = telescope_after_{last}(min((floor(v.position.xy) * 2.0 + 1.0) / frame.size, vec2<f32>(1.0)));
    let u = (128.0 + dot(c, vec3<f32>(-37.797, -74.203, 112.0))) / 255.0;
    let w = (128.0 + dot(c, vec3<f32>(112.0, -93.786, -18.214))) / 255.0;
    return TelescopePair(vec4<f32>(u, 0.0, 0.0, 1.0), vec4<f32>(w, 0.0, 0.0, 1.0));
}}
");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn part(wgsl: &str) -> Part {
        Part::of(&ShaderStep { keeps_geometry: true, wgsl: wgsl.into(), uniforms: json!({}), textures: Vec::new() }).unwrap()
    }

    const LIFT: &str = "struct Params { by: f32 }\nconst MOST: f32 = 1.0;\nfn by() -> f32 { return params.by; } // sample(\nfn light(y: f32, uv: vec2<f32>) -> f32 { return min(y + by(), MOST); }";

    #[test]
    fn a_joined_step_keeps_its_fields_and_gets_names_of_its_own() {
        let lift = part(LIFT);
        assert_eq!((lift.kind, lift.around, lift.params), (StepKind::Light, false, true));
        let m = module(&[&lift, &lift], Source::Planes);
        assert!(m.contains("struct Params_s1 { by: f32 }") && m.contains("fn by_s1() -> f32 { return params_s1.by; }") && m.contains("min(y + by_s0(), MOST_s0)"), "{m}");
        assert!(only_light(&[&lift, &lift], Source::Planes) && !only_light(&[&lift], Source::Rgba));
        assert_eq!(bindings(&[&lift, &lift]), [Bound::Params(0), Bound::Params(1)]);
    }

    #[test]
    fn a_step_that_looks_around_or_keeps_its_last_frame_is_told_apart() {
        let around = |body: &str| part(&format!("fn pass_0(at: vec2<i32>) -> vec4<f32> {{ return sample(vec2<f32>(at)); }}\nfn pixel(c: vec3<f32>, uv: vec2<f32>) -> vec3<f32> {{ return {body}; }}")).around;
        assert!(!around("c * passed_0(vec2<i32>(0)).rgb") && around("sample(uv + 0.1).rgb"));
        assert!(part("fn effect(uv: vec2<f32>) -> vec4<f32> { return sample(uv); }").around);
        let past = ShaderStep { keeps_geometry: true, wgsl: "fn effect(uv: vec2<f32>) -> vec4<f32> { return previous(uv); }".into(), uniforms: json!({}), textures: Vec::new() };
        assert!(Part::of(&past).is_none());
        // An effect() may have a helper of that name
        assert_eq!(step_kind("fn pixel(a: f32) -> f32 { return a; }\nfn effect(uv: vec2<f32>) -> vec4<f32> { return sample(uv); }"), StepKind::Effect);
    }
}
