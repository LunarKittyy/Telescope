// Sharpen: the brightness detail (what's left of a pixel once a blur of it is taken away) added back, held in three ways. Detail
// smaller than the threshold (`gate`) is left alone so skin and walls stay as they are, and nothing ends up brighter than its brightest
// neighbour or darker than its darkest by more than `HALO`, so a strong edge gets steeper without a white outline. The blur is a Gaussian,
// as wide as the radius says (filters_cpu.rs::sharpen_taps): a narrow one is read straight off the picture, a wide one is made `shrink` times
// smaller. The change is added to all three colours so the hue stays.

struct Params {
    amount: f32,
    gate: f32,
    // How many times smaller the blur is made, 0 to read it off the picture
    shrink: f32,
    // Where the blur's two taps to each side sit along an axis and how much they count: every tap is between two pixels
    taps: vec4<f32>,
}

const HALO: f32 = 0.03;

fn light(uv: vec2<f32>) -> f32 {
    return dot(sample(uv).rgb, vec3<f32>(0.299, 0.587, 0.114));
}

fn place(i: i32) -> vec2<f32> {
    let t = select(params.taps.zw, params.taps.xy, i == 1 || i == 2);
    return vec2<f32>(select(t.x, -t.x, i < 2), t.y);
}

fn pass_0(at: vec2<i32>) -> telescope_soft {
    let n = i32(max(params.shrink * 0.5, 1.0));
    var sum = 0.0;
    for (var j = 0; j < n; j++) {
        for (var i = 0; i < n; i++) {
            sum += light((vec2<f32>(at) * params.shrink + vec2<f32>(vec2<i32>(i, j)) * 2.0 + 1.0) / frame.size);
        }
    }
    return vec4<f32>(sum / f32(n * n), 0.0, 0.0, 1.0);
}

fn pass_1(at: vec2<i32>) -> telescope_soft {
    let size = vec2<f32>(passed_size_0());
    var sum = 0.0;
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            let x = place(i);
            let y = place(j);
            sum += passed_smooth_0((vec2<f32>(at) + 0.5 + vec2<f32>(x.x, y.x)) / size).r * x.y * y.y;
        }
    }
    return vec4<f32>(sum, 0.0, 0.0, 1.0);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let c = sample(uv).rgb;
    let y = light(uv);
    let px = 1.0 / frame.size;
    var blur = 0.0;
    if params.shrink > 0.0 {
        blur = passed_smooth_1(uv * frame.size / (params.shrink * vec2<f32>(passed_size_1()))).r;
    } else {
        for (var j = 0; j < 4; j++) {
            for (var i = 0; i < 4; i++) {
                let across = place(i);
                let down = place(j);
                blur += light(uv + vec2<f32>(across.x, down.x) * px) * (across.y * down.y);
            }
        }
    }
    let d = y - blur;
    var gate = 1.0;
    if params.gate > 0.0 {
        gate = smoothstep(params.gate, 2.0 * params.gate, abs(d));
    }
    let wanted = params.amount * d * gate;
    if wanted == 0.0 {
        return vec4<f32>(c, 1.0);
    }
    var lo = y;
    var hi = y;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let t = light(uv + vec2<f32>(f32(i), f32(j)) * px);
            lo = min(lo, t);
            hi = max(hi, t);
        }
    }
    return vec4<f32>(clamp(c + clamp(y + wanted, lo - HALO, hi + HALO) - y, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
