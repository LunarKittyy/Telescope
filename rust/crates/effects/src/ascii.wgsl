// ASCII (fun_effects.ascii): the picture shrunk to one pixel per character cell and turned to grey. Each cell is then drawn as the
// character of the ramp that grey picks, green on black. The characters come from the `glyphs` texture, ten of them one above the
// other, drawn by the CPU for this cell size.
//
// Passes: 0 to 4 halve the picture (pictures.shrink halves while it can and rounds each average). Pass 5 shrinks what is left to
// one pixel per cell by area, turns it to grey and keeps the number of the character.

struct Params {
    // How many of the halving passes are used
    halvings: u32,
    // The cells across and down, the size of the last pass, which it can't read from its own picture
    cells: vec2<f32>,
}

fn bytes_at(p: vec2<i32>) -> vec3<f32> {
    return round(sample((vec2<f32>(p) + 0.5) / frame.size).rgb * 255.0);
}

fn halved(a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, d: vec3<f32>) -> vec4<f32> {
    return vec4<f32>(floor((a + b + c + d + 2.0) / 4.0) / 255.0, 1.0);
}

fn pass_0(at: vec2<i32>) -> vec4<f32> {
    let p = at * 2;
    return halved(bytes_at(p), bytes_at(p + vec2<i32>(1, 0)), bytes_at(p + vec2<i32>(0, 1)), bytes_at(p + vec2<i32>(1, 1)));
}

fn pass_1(at: vec2<i32>) -> vec4<f32> {
    let p = at * 2;
    return halved(round(passed_0(p).rgb * 255.0), round(passed_0(p + vec2<i32>(1, 0)).rgb * 255.0), round(passed_0(p + vec2<i32>(0, 1)).rgb * 255.0), round(passed_0(p + vec2<i32>(1, 1)).rgb * 255.0));
}

fn pass_2(at: vec2<i32>) -> vec4<f32> {
    let p = at * 2;
    return halved(round(passed_1(p).rgb * 255.0), round(passed_1(p + vec2<i32>(1, 0)).rgb * 255.0), round(passed_1(p + vec2<i32>(0, 1)).rgb * 255.0), round(passed_1(p + vec2<i32>(1, 1)).rgb * 255.0));
}

fn pass_3(at: vec2<i32>) -> vec4<f32> {
    let p = at * 2;
    return halved(round(passed_2(p).rgb * 255.0), round(passed_2(p + vec2<i32>(1, 0)).rgb * 255.0), round(passed_2(p + vec2<i32>(0, 1)).rgb * 255.0), round(passed_2(p + vec2<i32>(1, 1)).rgb * 255.0));
}

fn pass_4(at: vec2<i32>) -> vec4<f32> {
    let p = at * 2;
    return halved(round(passed_3(p).rgb * 255.0), round(passed_3(p + vec2<i32>(1, 0)).rgb * 255.0), round(passed_3(p + vec2<i32>(0, 1)).rgb * 255.0), round(passed_3(p + vec2<i32>(1, 1)).rgb * 255.0));
}

// The picture after the halvings, as bytes
fn halved_bytes(p: vec2<i32>) -> vec3<f32> {
    switch params.halvings {
        case 0u: { return bytes_at(p); }
        case 1u: { return round(passed_0(p).rgb * 255.0); }
        case 2u: { return round(passed_1(p).rgb * 255.0); }
        case 3u: { return round(passed_2(p).rgb * 255.0); }
        case 4u: { return round(passed_3(p).rgb * 255.0); }
        default: { return round(passed_4(p).rgb * 255.0); }
    }
}

fn halved_size() -> vec2<i32> {
    switch params.halvings {
        case 0u: { return vec2<i32>(frame.size); }
        case 1u: { return passed_size_0(); }
        case 2u: { return passed_size_1(); }
        case 3u: { return passed_size_2(); }
        case 4u: { return passed_size_3(); }
        default: { return passed_size_4(); }
    }
}

// How much source pixel s counts for pixel d of an area shrink from n to n / scale (OpenCV's area table)
fn area_weight(s: i32, d: i32, n: i32, scale: f32) -> f32 {
    let f1 = f32(d) * scale;
    let f2 = f1 + scale;
    let cell = min(scale, f32(n) - f1);
    let s2 = min(i32(floor(f2)), n - 1);
    let s1 = min(i32(ceil(f1)), s2);
    var w = 0.0;
    if s == s1 - 1 && f32(s1) - f1 > 1e-3 {
        w = (f32(s1) - f1) / cell;
    }
    if s >= s1 && s < s2 {
        w = 1.0 / cell;
    }
    if s == s2 && f2 - f32(s2) > 1e-3 {
        w = min(min(f2 - f32(s2), 1.0), cell) / cell;
    }
    return w;
}

// The grey of each cell's pixel of the shrunk picture, kept as the number of its character
fn pass_5(at: vec2<i32>) -> vec4<f32> {
    let n = halved_size();
    let m = vec2<i32>(params.cells);
    let scale = vec2<f32>(n) / vec2<f32>(m);
    let first = vec2<i32>(floor(vec2<f32>(at) * scale));
    let last = min(vec2<i32>(floor(vec2<f32>(at) * scale + scale)), n - vec2<i32>(1));
    var out = vec3<f32>(0.0);
    for (var y = first.y; y <= last.y; y++) {
        let beta = area_weight(y, at.y, n.y, scale.y);
        if beta == 0.0 {
            continue;
        }
        var across = vec3<f32>(0.0);
        for (var x = first.x; x <= last.x; x++) {
            across += halved_bytes(vec2<i32>(x, y)) * area_weight(x, at.x, n.x, scale.x);
        }
        out += across * beta;
    }
    let c = vec3<i32>(clamp(round(out), vec3<f32>(0.0), vec3<f32>(255.0)));
    // cv2.cvtColor's BGR2GRAY on 8-bit values: whole-number weights, rounded by the shift
    let grey = (c.r * 9798 + c.g * 19235 + c.b * 3735 + 16384) >> 15u;
    return vec4<f32>(f32(grey * 10 / 256) / 255.0, 0.0, 0.0, 1.0);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let size = frame.size;
    let pix = vec2<i32>(floor(uv * size));
    let cw = max(4, i32(size.x) / 150);
    let ch = cw * 2;
    let cell = vec2<i32>(pix.x / cw, pix.y / ch);
    let cells = passed_size_5();
    // The margin the whole cells leave is black
    if cell.x >= cells.x || cell.y >= cells.y || cw > i32(size.x) || ch > i32(size.y) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let index = i32(round(passed_5(cell).r * 255.0));
    let inside = vec2<f32>(f32(pix.x % cw) + 0.5, f32(index * ch + pix.y % ch) + 0.5);
    return vec4<f32>(sample_texture(glyphs, inside / vec2<f32>(f32(cw), f32(ch * 10))).rgb, 1.0);
}
