// ASCII (fun_effects.ascii): the picture shrunk to one pixel per character cell and turned to grey. Each cell is then drawn as the
// character of the ramp that grey picks, green on black. The characters come from the `glyphs` texture, ten of them one above the
// other, drawn by the CPU for this cell size. Pass 0 shrinks and keeps the number of each cell's character.

struct Params {
    // The cells across and down, the size of the pass, which it can't read from its own picture
    cells: vec2<f32>,
}

fn pass_0(at: vec2<i32>) -> vec4<f32> {
    // Every tap sits between four pixels, so it is their mean
    let cell = frame.size / params.cells;
    let n = max(vec2<i32>(ceil(cell * 0.5)), vec2<i32>(1));
    let step = cell / vec2<f32>(n);
    let start = vec2<f32>(at) * cell;
    var sum = vec3<f32>(0.0);
    for (var y = 0; y < n.y; y++) {
        for (var x = 0; x < n.x; x++) {
            sum += sample((start + (vec2<f32>(vec2<i32>(x, y)) + 0.5) * step) / frame.size).rgb;
        }
    }
    let c = vec3<i32>(round(sum / f32(n.x * n.y) * 255.0));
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
    let cells = passed_size_0();
    // The margin the whole cells leave is black
    if cell.x >= cells.x || cell.y >= cells.y || cw > i32(size.x) || ch > i32(size.y) {
        return vec4<f32>(0.0, 0.0, 0.0, 1.0);
    }
    let index = i32(round(passed_0(cell).r * 255.0));
    let inside = vec2<f32>(f32(pix.x % cw) + 0.5, f32(index * ch + pix.y % ch) + 0.5);
    return vec4<f32>(sample_texture(glyphs, inside / vec2<f32>(f32(cw), f32(ch * 10))).rgb, 1.0);
}
