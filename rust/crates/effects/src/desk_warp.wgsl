// Desk mode's straightening: each pixel of the sheet's rectangle looks up where it came from through the perspective warp.

// r0, r1, r2: the inverse warp's rows (x, y, w) from the rectangle's own pixel numbers; rect: (x, y, width, height) in the frame; backdrop: the grey around it.
// For the cleanup: small the size the paper's light is worked out at, block the black and white window in pixels, untouched 1 to leave the picture alone.
struct Params {
    r0: vec4<f32>,
    r1: vec4<f32>,
    r2: vec4<f32>,
    rect: vec4<f32>,
    small: vec2<f32>,
    backdrop: f32,
    block: f32,
    untouched: f32,
}

// The colour of the sheet's pixel `local`, counted from its rectangle's corner.
fn warp_at(local: vec2<f32>) -> vec3<f32> {
    let at = vec3<f32>(local, 1.0);
    let w = dot(params.r2.xyz, at);
    var s = vec2<f32>(0.0);
    if w != 0.0 {
        s = vec2<f32>(dot(params.r0.xyz, at), dot(params.r1.xyz, at)) / w;
    }
    // A pixel's number is its middle
    return sample((s + 0.5) / frame.size).rgb;
}

// The mean colour of a small pixel's part of the sheet
fn shrunk_at(at: vec2<i32>) -> vec3<f32> {
    let cell = params.rect.zw / params.small;
    var sum = vec3<f32>(0.0);
    for (var j = 0; j < 4; j++) {
        for (var i = 0; i < 4; i++) {
            sum += warp_at((vec2<f32>(at) + (vec2<f32>(vec2<i32>(i, j)) + 0.5) / 4.0) * cell - 0.5);
        }
    }
    return sum / 16.0;
}

// Where the frame's pixel at uv sits in the sheet's rectangle, and whether it's inside it.
fn sheet_pixel(uv: vec2<f32>) -> vec3<f32> {
    let local = floor(uv * frame.size) - params.rect.xy;
    let inside = local.x >= 0.0 && local.y >= 0.0 && local.x < params.rect.z && local.y < params.rect.w;
    return vec3<f32>(local, select(0.0, 1.0, inside));
}
