// A decoder's picture in another encoding made into the camera's (BT.601 in the limited range), with the bytes the processor makes of it. Shared by convert.wgsl and compose.wgsl.

// Which of the decoder's pixels place `to` of a turned or flipped picture shows, `last` being its last one there: core's Orientation, 1 transposed, 2 and 4 counted from the right and from the bottom
fn origin(way: u32, to: vec2<u32>, last: vec2<u32>) -> vec2<u32> {
    let at = select(to, to.yx, (way & 1u) != 0u);
    return select(at, last - at, vec2<bool>((way & 2u) != 0u, (way & 4u) != 0u));
}

// x / 255 with the rounding range.rs uses
fn div255(x: i32) -> i32 {
    return (x + (x >> 8u) + 1) >> 8u;
}

// Full range BT.601 squeezed into the limited range, as range.rs does
fn squeeze_luma(p: i32) -> i32 {
    return 16 + div255(p * 219 + 127);
}

fn squeeze_chroma(p: i32) -> i32 {
    let d = p - 128;
    let q = div255(abs(d) * 224 + 127);
    return 128 + select(-q, q, d >= 0);
}

// A pixel's 8 bit RGB step for step as yuv.rs colour: every value fits its 16 bit lanes, so i32 maths gives the same bytes
fn cpu_colour(y: i32, u: i32, v: i32, m: vec4<i32>, green: vec4<i32>) -> vec3<i32> {
    let offsets = vec3<i32>((m.z * v) >> 11u, (-(green.x * u + green.y * v)) >> 11u, (m.w * u) >> 11u);
    let base = (((y - m.y) << 7u) * m.x) >> 16u;
    return clamp((vec3<i32>(base) + offsets) >> vec3<u32>(5u), vec3<i32>(0), vec3<i32>(255));
}

// Colours weighed back into BT.601 as OpenCV's fixed point does (yuv.rs weigh)
fn weigh(bias: i32, rgb: vec3<i32>, w: vec3<i32>) -> i32 {
    let parts = ((rgb << vec3<u32>(7u)) * w) >> vec3<u32>(16u);
    return (bias + parts.x + parts.y + parts.z + 32) >> 6u;
}
