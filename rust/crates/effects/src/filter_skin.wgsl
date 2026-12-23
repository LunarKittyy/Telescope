// Skin smoothing: inside the person mask, wherever the colour is skin, a blend towards an edge-aware blur (7 x 7 taps), left out wherever
// the pixel differs from its blur by more than a pore would, which is an eye, a brow, a lip or the edge of the hair. Without a mask (no
// vision pack, or it can't say) nothing changes. The blur is made on a picture `gap` times smaller and only where the mask is, as
// filters_cpu.rs::skin does it.

struct Params {
    strength: f32,
    gap: f32,
}

const RANGE: f32 = 0.09;

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

// How much a colour looks like skin: the Cb and Cr that skin of every tone sits inside, with soft edges
fn skin_tone(c: vec3<f32>) -> f32 {
    let cb = 128.0 + 255.0 * (-0.168736 * c.r - 0.331264 * c.g + 0.5 * c.b);
    let cr = 128.0 + 255.0 * (0.5 * c.r - 0.418688 * c.g - 0.081312 * c.b);
    return smoothstep(69.0, 77.0, cb) * (1.0 - smoothstep(127.0, 135.0, cb)) * smoothstep(125.0, 133.0, cr) * (1.0 - smoothstep(173.0, 181.0, cr));
}

// The mean colour of a gap x gap block: every tap sits between four pixels
fn pass_0(at: vec2<i32>) -> telescope_soft {
    let start = vec2<f32>(at) * params.gap;
    let to = min(start + params.gap, frame.size);
    if !has_person_mask() || person_mask((start + to) * 0.5 / frame.size) <= 0.0 {
        return vec4<f32>(sample((start + to) * 0.5 / frame.size).rgb, 0.0);
    }
    let n = max(vec2<i32>(ceil((to - start) * 0.5)), vec2<i32>(1));
    let step = (to - start) / vec2<f32>(n);
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < n.y; j++) {
        for (var i = 0; i < n.x; i++) {
            sum += sample((start + (vec2<f32>(vec2<i32>(i, j)) + 0.5) * step) / frame.size).rgb;
        }
    }
    return vec4<f32>(sum / f32(n.x * n.y), 1.0);
}

fn pass_1(at: vec2<i32>) -> telescope_soft {
    let c = passed_0(at);
    if c.a == 0.0 {
        return c;
    }
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var j = -3; j <= 3; j++) {
        for (var i = -3; i <= 3; i++) {
            let q = passed_0(at + vec2<i32>(i, j)).rgb;
            let d = q - c.rgb;
            let w = exp(-f32(i * i + j * j) / 8.0 - dot(d, d) / (2.0 * RANGE * RANGE));
            sum += w * q;
            total += w;
        }
    }
    return vec4<f32>(sum / total, 1.0);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let c = sample(uv).rgb;
    if !has_person_mask() {
        return vec4<f32>(c, 1.0);
    }
    let m = person_mask(uv);
    if m < 0.02 {
        return vec4<f32>(c, 1.0);
    }
    let weight = params.strength * m * skin_tone(c);
    if weight < 0.004 {
        return vec4<f32>(c, 1.0);
    }
    let blurred = passed_smooth_1(uv * frame.size / (params.gap * vec2<f32>(passed_size_1()))).rgb;
    let keep = smoothstep(0.05, 0.14, abs(luma(c) - luma(blurred)));
    let by = weight * (1.0 - keep);
    return vec4<f32>(c + (blurred - c) * by, 1.0);
}
