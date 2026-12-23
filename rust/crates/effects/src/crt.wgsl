// CRT (fun_effects.Crt): the picture bulged like a curved screen, with a soft glow, scanlines, a phosphor mask and dark corners.
// The glow follows the CPU: pass 0 averages the picture in blocks a third of a side, pass 1 blurs the blocks 3 x 3, and the effect
// bends that on its small grid and widens it smoothly.

// The mean of three pixels in two taps: one between the first two, one on the third
const THREE = array<vec2<f32>, 2>(vec2<f32>(1.0, 2.0 / 3.0), vec2<f32>(2.5, 1.0 / 3.0));

fn pass_0(at: vec2<i32>) -> telescope_soft {
    let small = max(floor(frame.size / 3.0), vec2<f32>(1.0));
    let start = vec2<f32>(at) * frame.size / small;
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            sum += sample((start + vec2<f32>(THREE[i].x, THREE[j].x)) / frame.size).rgb * (THREE[i].y * THREE[j].y);
        }
    }
    return vec4<f32>(sum, 1.0);
}

fn pass_1(at: vec2<i32>) -> telescope_soft {
    let size = vec2<f32>(passed_size_0());
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            sum += passed_smooth_0((vec2<f32>(at) - 1.0 + vec2<f32>(THREE[i].x, THREE[j].x)) / size).rgb * (THREE[i].y * THREE[j].y);
        }
    }
    return vec4<f32>(sum, 1.0);
}

// Where the screen's place p (-1 to 1) looks on a picture of n pixels, from the bulge
fn small_axis(i: f32, n: f32) -> f32 {
    return -1.0 + i * 2.0 / max(n - 1.0, 1.0);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let size = frame.size;
    let pix = floor(uv * size);
    // The pixel's place on a screen that runs from -1 to 1
    let p = -1.0 + pix * 2.0 / max(size - vec2<f32>(1.0), vec2<f32>(1.0));
    let r2 = dot(p, p);
    let q = p * (1.0 + 0.06 * r2);
    // beyond the bulge the screen is black
    if abs(q.x) > 1.0 || abs(q.y) > 1.0 { return vec4<f32>(0.0, 0.0, 0.0, 1.0); }
    let at = (q + 1.0) * 0.5 * (size - vec2<f32>(1.0)) + vec2<f32>(0.5);
    let bent = sample(at / size).rgb;
    // The glow: where this pixel sits on the grid of blocks, bent there as on the CPU
    let small = vec2<f32>(passed_size_1());
    let u = clamp((pix + 0.5) * small / size - 0.5, vec2<f32>(0.0), small - 1.0);
    let sp = vec2<f32>(small_axis(u.x, small.x), small_axis(u.y, small.y));
    let sb = 1.0 + 0.06 * dot(sp, sp);
    let m = clamp((sp * sb + 1.0) * 0.5 * (small - 1.0), vec2<f32>(0.0), small - 1.0);
    let glow = passed_smooth_1((m + 0.5) / small).rgb;
    let lit = min(bent + glow * 0.25, vec3<f32>(1.0));
    // The scanline pitch, the dark corners and the colour of this column's phosphor
    let pitch = max(2u, u32(size.y) / 270u);
    var s = clamp(1.15 - 0.45 * r2, 0.0, 1.0);
    if u32(pix.y) % pitch == pitch - 1u { s *= 0.55; }
    var triad = vec3<f32>(0.82, 0.82, 0.82);
    let column = u32(pix.x) % 3u;
    if column == 0u { triad.b = 1.0; } else if column == 1u { triad.g = 1.0; } else { triad.r = 1.0; }
    return vec4<f32>(lit * floor(s * triad * 255.0) / 255.0, 1.0);
}
