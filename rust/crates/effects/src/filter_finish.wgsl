// The finish, drawn over the graded picture so the grade doesn't change it: glow, then the vignette, then film grain. Each is skipped
// (and costs nothing) while its amount is 0.
//
// Glow is the bright part of the picture blurred wide and screened back on, worked out `gap` times smaller: passes 0 and 1
// average the bright part of each gap x gap block, passes 2 and 3 blur that along each way. The vignette darkens or lightens
// towards the corners. The grain is brightness only, bunched towards 0 like film, strongest in the mid-tones, one cell of it
// `cell` whole pixels wide, and different every frame; filters_cpu.rs::finish has the same hash.

struct Params {
    vignette: f32,
    inner: f32,
    round: f32,
    glow: f32,
    gap: f32,
    grain: f32,
    grain_size: f32,
}

const GLOW_FROM: f32 = 0.55;

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

fn pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

fn grain(y: f32, uv: vec2<f32>) -> f32 {
    let cell = max(floor(params.grain_size * frame.size.y / 1080.0 + 0.5), 1.0);
    let at = vec2<u32>(uv * frame.size / cell);
    let h = pcg(at.x + pcg(at.y + pcg(frame.number)));
    let a = f32(h) / 4294967296.0;
    let b = f32(pcg(h ^ 0x9E3779B9u)) / 4294967296.0;
    let tones = 0.25 + 0.75 * 4.0 * y * (1.0 - y);
    return (a + b - 1.0) * params.grain * 0.12 * tones;
}

// The bright part at a quarter of the size: every tap sits between four pixels, so it is their mean
fn pass_0(at: vec2<i32>) -> telescope_soft {
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            let c = sample((vec2<f32>(at) * 4.0 + vec2<f32>(vec2<i32>(i, j)) * 2.0 + 1.0) / frame.size).rgb;
            sum += c * smoothstep(GLOW_FROM, 1.0, luma(c));
        }
    }
    return vec4<f32>(sum * 0.25, 1.0);
}

// The mean of that over a gap x gap block of the picture
fn pass_1(at: vec2<i32>) -> telescope_soft {
    let start = vec2<f32>(at) * params.gap * 0.25;
    let end = min(start + params.gap * 0.25, frame.size * 0.25);
    let n = max(vec2<i32>(ceil((end - start) * 0.5)), vec2<i32>(1));
    let step = (end - start) / vec2<f32>(n);
    let size = vec2<f32>(passed_size_0());
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < n.y; j++) {
        for (var i = 0; i < n.x; i++) {
            sum += passed_smooth_0((start + (vec2<f32>(vec2<i32>(i, j)) + 0.5) * step) / size).rgb;
        }
    }
    return vec4<f32>(sum / f32(n.x * n.y), 1.0);
}

// A Gaussian of sigma 2 over 13 pixels, read in pairs: each tap sits between two pixels, closer to the one that counts more
const SPREAD = array<vec2<f32>, 4>(vec2<f32>(0.0, 0.199676), vec2<f32>(1.407333, 0.297323), vec2<f32>(3.294215, 0.091848), vec2<f32>(5.201813, 0.010991));

fn pass_2(at: vec2<i32>) -> telescope_soft {
    let size = vec2<f32>(passed_size_1());
    let here = (vec2<f32>(at) + 0.5) / size;
    var sum = passed_smooth_1(here).rgb * SPREAD[0].y;
    for (var i = 1; i < 4; i++) {
        let by = vec2<f32>(SPREAD[i].x / size.x, 0.0);
        sum += (passed_smooth_1(here + by).rgb + passed_smooth_1(here - by).rgb) * SPREAD[i].y;
    }
    return vec4<f32>(sum, 1.0);
}

fn pass_3(at: vec2<i32>) -> telescope_soft {
    let size = vec2<f32>(passed_size_2());
    let here = (vec2<f32>(at) + 0.5) / size;
    var sum = passed_smooth_2(here).rgb * SPREAD[0].y;
    for (var i = 1; i < 4; i++) {
        let by = vec2<f32>(0.0, SPREAD[i].x / size.y);
        sum += (passed_smooth_2(here + by).rgb + passed_smooth_2(here - by).rgb) * SPREAD[i].y;
    }
    return vec4<f32>(sum, 1.0);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    var c = sample(uv).rgb;
    if params.glow > 0.0 {
        // The last column and row of blocks may reach past the picture
        let glow = passed_smooth_3(uv * frame.size / (params.gap * vec2<f32>(passed_size_3()))).rgb;
        c = 1.0 - (1.0 - c) * (1.0 - min(glow * params.glow, vec3<f32>(1.0)));
    }
    if params.vignette != 0.0 {
        let aspect = frame.size.x / frame.size.y;
        let q = vec2<f32>((uv.x * 2.0 - 1.0) * (1.0 + (aspect - 1.0) * params.round), uv.y * 2.0 - 1.0);
        let corner = sqrt(2.0 + (aspect * aspect + 1.0 - 2.0) * params.round);
        let t = clamp((length(q) / corner - params.inner) / (1.0 - params.inner + 1e-4), 0.0, 1.0);
        let v = t * t * (3.0 - 2.0 * t);
        if params.vignette > 0.0 {
            c = c * (1.0 - params.vignette * v);
        } else {
            c = c + (1.0 - c) * (-params.vignette * v * 0.6);
        }
    }
    if params.grain > 0.0 {
        c = c + grain(clamp(luma(c), 0.0, 1.0), uv);
    }
    return vec4<f32>(c, 1.0);
}
