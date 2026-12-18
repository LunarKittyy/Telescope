// VHS (fun_effects.Vhs): the picture shrunk to a third of its width and half its height, the colour smeared and slid to the side,
// the luma softened with a little noise on each line and a tracking band rolling up the screen, then scaled back up with a linear filter.
// The noise is a hash of (seed, t, line) that fun_effects.rs works out the same way. Both ways draw one picture.
//
// Passes, all at the small size: 0 the shrink in YCrCb (cv2's fixed-point weights), 1 the blurs and the noise, 2 back to RGB.

struct Params {
    t: u32,
    seed: u32,
    // The size of the shrunk picture, which a pass can't read from its own picture
    small: vec2<f32>,
}

fn pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

fn noise_word(k: u32) -> u32 {
    return pcg(pcg(pcg(params.seed) ^ params.t) ^ k);
}

// A whole number in lo..=hi
fn noise_between(k: u32, lo: i32, hi: i32) -> i32 {
    return lo + i32(noise_word(k) % u32(hi - lo + 1));
}

// Some cards give a negative i32 remainder the wrong value, so these add whole periods first and take the remainder of a positive number

// Where the mirrored edge (cv2's reflect 101) puts i on a row of n, for i less than 16 rows away
fn reflect(i: i32, n: i32) -> i32 {
    if n <= 1 { return 0; }
    let period = 2 * (n - 1);
    let m = i32(u32(i + 16 * period) % u32(period));
    if m >= n { return period - m; }
    return m;
}

// i on a row of n that wraps round (np.roll), for i less than 16 rows away
fn wrap(i: i32, n: i32) -> i32 {
    return i32(u32(i + 16 * n) % u32(n));
}

// The colour of one pixel of the shrunk picture: the pixels in its box, each counted by how much of it the box covers
fn area_cell(cell: vec2<i32>, small: vec2<f32>) -> vec3<f32> {
    let size = frame.size;
    let scale = size / small;
    let lo = vec2<f32>(cell) * scale;
    let hi = lo + scale;
    let first = vec2<i32>(floor(lo));
    let last = vec2<i32>(ceil(hi));
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    // A linear sample between two pixel centres mixes them: a pair of pixels on each axis is one tap
    for (var y = first.y; y < last.y; y += 2) {
        let wy0 = min(f32(y + 1), hi.y) - max(f32(y), lo.y);
        var wy1 = 0.0;
        if y + 1 < last.y { wy1 = min(f32(y + 2), hi.y) - max(f32(y + 1), lo.y); }
        let wy = wy0 + wy1;
        let ty = f32(y) + 0.5 + wy1 / wy;
        for (var x = first.x; x < last.x; x += 2) {
            let wx0 = min(f32(x + 1), hi.x) - max(f32(x), lo.x);
            var wx1 = 0.0;
            if x + 1 < last.x { wx1 = min(f32(x + 2), hi.x) - max(f32(x + 1), lo.x); }
            let wx = wx0 + wx1;
            let tx = f32(x) + 0.5 + wx1 / wx;
            sum += sample(vec2<f32>(tx, ty) / size).rgb * (wx * wy);
            total += wx * wy;
        }
    }
    return round(sum / total * 255.0);
}

// cv2's BGR2YCrCb, fixed point
fn pass_0(at: vec2<i32>) -> vec4<f32> {
    let c = vec3<i32>(area_cell(at, params.small));
    let l = (c.b * 1868 + c.g * 9617 + c.r * 4899 + 8192) >> 14u;
    let cr = clamp(((c.r - l) * 11682 + 2105344) >> 14u, 0, 255);
    let cb = clamp(((c.b - l) * 9241 + 2105344) >> 14u, 0, 255);
    return vec4<f32>(f32(l), f32(cr), f32(cb), 255.0) / 255.0;
}

fn small_byte(x: i32, row: i32, channel: i32) -> i32 {
    let c = passed_0(vec2<i32>(x, row));
    return i32(round(c[channel] * 255.0));
}

// The luma over 3 pixels with each line a little off and the band's lines slid sideways and brightened; the colour slid a few pixels and blurred over 9
fn pass_1(at: vec2<i32>) -> vec4<f32> {
    let sw = i32(params.small.x);
    let sh = i32(params.small.y);
    let row = at.y;
    let n = noise_between(u32(row), -12, 12);
    let band = wrap(sh - i32((params.t * 3u) % u32(sh + 40)), sh);
    let in_band = row >= max(band - 6, 0) && row < min(band + 6, sh);
    var x = at.x;
    if in_band {
        x = wrap(at.x - noise_between(0xffffffffu, -8, 8), sw);
    }
    var y = 0;
    for (var k = -1; k <= 1; k++) {
        y += small_byte(reflect(x + k, sw), row, 0);
    }
    y = (2 * y + 3) / 6;
    let by = (abs(n) * 255 + 127) / 255;
    if n < 0 { y = max(y - by, 0); } else { y = min(y + by, 255); }
    if in_band { y = min(y + 40, 255); }
    let shift = max(sw / 120, 1);
    var cr = 0;
    var cb = 0;
    for (var k = -4; k <= 4; k++) {
        let at_x = wrap(reflect(at.x + k, sw) - shift, sw);
        cr += small_byte(at_x, row, 1);
        cb += small_byte(at_x, row, 2);
    }
    cr = (2 * cr + 9) / 18;
    cb = (2 * cb + 9) / 18;
    return vec4<f32>(f32(y), f32(cr), f32(cb), 255.0) / 255.0;
}

// cv2's YCrCb2BGR, fixed point
fn pass_2(at: vec2<i32>) -> vec4<f32> {
    let p = passed_1(at);
    let l = i32(round(p.r * 255.0));
    let r = i32(round(p.g * 255.0)) - 128;
    let b = i32(round(p.b * 255.0)) - 128;
    let red = clamp(l + ((r * 22987 + 8192) >> 14u), 0, 255);
    let green = clamp(l + ((b * -5636 + r * -11698 + 8192) >> 14u), 0, 255);
    let blue = clamp(l + ((b * 29049 + 8192) >> 14u), 0, 255);
    return vec4<f32>(f32(red), f32(green), f32(blue), 255.0) / 255.0;
}

// cv2.resize(INTER_LINEAR) from the small picture back to the frame's size
fn effect(uv: vec2<f32>) -> vec4<f32> {
    let size = frame.size;
    let small = vec2<f32>(passed_size_2());
    let at = (floor(uv * size) + 0.5) * small / size - 0.5;
    let first = floor(at);
    let f = at - first;
    let p = vec2<i32>(first);
    let a = passed_2(p).rgb;
    let b = passed_2(p + vec2<i32>(1, 0)).rgb;
    let c = passed_2(p + vec2<i32>(0, 1)).rgb;
    let d = passed_2(p + vec2<i32>(1, 1)).rgb;
    return vec4<f32>(mix(mix(a, b, f.x), mix(c, d, f.x), f.y), 1.0);
}
