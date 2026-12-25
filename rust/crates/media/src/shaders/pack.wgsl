
// Appended to convert.wgsl: the decoder's NV12 as tight I420 straight into memory, turned or flipped on the way, with no division per pixel.
// Works in blocks of 8 x 2, so the picture that comes out is a multiple of 8 wide and even in height.
@group(0) @binding(5) var<storage, read_write> laid: array<u32>;

// How the picture is read, as origin() takes it
override way: u32 = 0u;
// The decoder's encoding: 0 as the camera's, 16 BT.709, 32 full range, 48 both
override colour: u32 = 0u;

struct Block {
    // Upper left, upper right, lower left, lower right
    luma: vec4<f32>,
    chroma: vec2<f32>,
}

fn whole(v: vec4<f32>) -> vec4<i32> {
    return vec4<i32>(round(v * 255.0));
}

// A gather's four (x lower left, y lower right, z upper right, w upper left) as the output's upper left, upper right, lower left and lower right
fn placed(g: vec4<f32>) -> vec4<f32> {
    var v = g.wzxy;
    v = select(v, v.yxwz, (way & 2u) != 0u);
    v = select(v, v.zwxy, (way & 4u) != 0u);
    return select(v, v.xzyw, (way & 1u) != 0u);
}

// Four pixels and the chroma they share, in the camera's colours as from_nv12 makes them
fn block(at: vec2<u32>) -> Block {
    let size = select(conv.settings.zw, conv.settings.wz, (way & 1u) != 0u);
    let spot = origin(way, at, size / 2u - 1u);
    let g = textureGather(0, p0, smp, (vec2<f32>(spot * 2u) + 1.0) / vec2<f32>(size));
    let uv = textureLoad(p1, vec2<i32>(spot), 0).rg;
    if colour == 0u {
        return Block(placed(g), uv);
    }
    let y = whole(g);
    let c = vec2<i32>(round(uv * 255.0));
    if colour == 32u {
        let luma = vec4<i32>(squeeze_luma(y.x), squeeze_luma(y.y), squeeze_luma(y.z), squeeze_luma(y.w));
        return Block(placed(vec4<f32>(luma) / 255.0), vec2<f32>(f32(squeeze_chroma(c.x)), f32(squeeze_chroma(c.y))) / 255.0);
    }
    let w = vec3<i32>(8421, 16515, 3211);
    let d = c - 128;
    let corner = cpu_colour(y.w, d.x, d.y, conv.matrix, conv.green);
    let luma = vec4<i32>(weigh(1024, cpu_colour(y.x, d.x, d.y, conv.matrix, conv.green), w), weigh(1024, cpu_colour(y.y, d.x, d.y, conv.matrix, conv.green), w), weigh(1024, cpu_colour(y.z, d.x, d.y, conv.matrix, conv.green), w), weigh(1024, corner, w));
    // The upper left pixel's colour gives the chroma back
    let u = weigh(8192, corner, vec3<i32>(-4850, -9535, 14385));
    let v = weigh(8192, corner, vec3<i32>(14385, -12059, -2327));
    return Block(placed(vec4<f32>(luma) / 255.0), vec2<f32>(f32(u), f32(v)) / 255.0);
}

@compute @workgroup_size(8, 4)
fn pack_main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = conv.settings.zw;
    let across = size.x / 8u;
    if id.x >= across || id.y >= size.y / 2u {
        return;
    }
    let at = vec2<u32>(id.x * 4u, id.y);
    let a = block(at);
    let b = block(at + vec2<u32>(1u, 0u));
    let c = block(at + vec2<u32>(2u, 0u));
    let d = block(at + vec2<u32>(3u, 0u));
    let row = id.y * across * 4u + id.x * 2u;
    laid[row] = pack4x8unorm(vec4<f32>(a.luma.xy, b.luma.xy));
    laid[row + 1u] = pack4x8unorm(vec4<f32>(c.luma.xy, d.luma.xy));
    laid[row + across * 2u] = pack4x8unorm(vec4<f32>(a.luma.zw, b.luma.zw));
    laid[row + across * 2u + 1u] = pack4x8unorm(vec4<f32>(c.luma.zw, d.luma.zw));
    // U then V, each a word per block and half as many rows
    let blue = across * 2u * size.y + id.y * across + id.x;
    laid[blue] = pack4x8unorm(vec4<f32>(a.chroma.x, b.chroma.x, c.chroma.x, d.chroma.x));
    laid[blue + across * (size.y / 2u)] = pack4x8unorm(vec4<f32>(a.chroma.y, b.chroma.y, c.chroma.y, d.chroma.y));
}

// Three R8Unorm I420 planes (Y in p0, U in p1, V in p2) as tight I420 straight into memory, in 8 x 2 blocks.
@compute @workgroup_size(8, 4)
fn pack_planes_main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = conv.settings.zw;
    let across = size.x / 8u;
    if id.x >= across || id.y >= size.y / 2u {
        return;
    }
    let inv = 1.0 / vec2<f32>(size);
    let y0 = f32(id.y * 2u) + 1.0;
    let x0 = f32(id.x * 8u) + 1.0;
    let a = textureGather(0, p0, smp, vec2<f32>(x0, y0) * inv).wzxy;
    let b = textureGather(0, p0, smp, vec2<f32>(x0 + 2.0, y0) * inv).wzxy;
    let c = textureGather(0, p0, smp, vec2<f32>(x0 + 4.0, y0) * inv).wzxy;
    let d = textureGather(0, p0, smp, vec2<f32>(x0 + 6.0, y0) * inv).wzxy;
    let row = id.y * across * 4u + id.x * 2u;
    laid[row] = pack4x8unorm(vec4<f32>(a.xy, b.xy));
    laid[row + 1u] = pack4x8unorm(vec4<f32>(c.xy, d.xy));
    laid[row + across * 2u] = pack4x8unorm(vec4<f32>(a.zw, b.zw));
    laid[row + across * 2u + 1u] = pack4x8unorm(vec4<f32>(c.zw, d.zw));
    let cx = i32(id.x * 4u);
    let cy = i32(id.y);
    let u = vec4<f32>(
        textureLoad(p1, vec2<i32>(cx, cy), 0).r,
        textureLoad(p1, vec2<i32>(cx + 1, cy), 0).r,
        textureLoad(p1, vec2<i32>(cx + 2, cy), 0).r,
        textureLoad(p1, vec2<i32>(cx + 3, cy), 0).r,
    );
    let v = vec4<f32>(
        textureLoad(p2, vec2<i32>(cx, cy), 0).r,
        textureLoad(p2, vec2<i32>(cx + 1, cy), 0).r,
        textureLoad(p2, vec2<i32>(cx + 2, cy), 0).r,
        textureLoad(p2, vec2<i32>(cx + 3, cy), 0).r,
    );
    let blue = across * 2u * size.y + id.y * across + id.x;
    laid[blue] = pack4x8unorm(u);
    laid[blue + across * (size.y / 2u)] = pack4x8unorm(v);
}

// One 2 x 2 block of an RGBA picture converted to BT.601 limited with the exact integer maths of convert.wgsl.
fn rgba_block(at: vec2<i32>) -> Block {
    let c00 = bytes(textureLoad(p0, at, 0).rgb);
    let c10 = bytes(textureLoad(p0, at + vec2<i32>(1, 0), 0).rgb);
    let c01 = bytes(textureLoad(p0, at + vec2<i32>(0, 1), 0).rgb);
    let c11 = bytes(textureLoad(p0, at + vec2<i32>(1, 1), 0).rgb);
    let y = vec4<i32>(
        16 + ((66 * c00.r + 129 * c00.g + 25 * c00.b + 128) >> 8u),
        16 + ((66 * c10.r + 129 * c10.g + 25 * c10.b + 128) >> 8u),
        16 + ((66 * c01.r + 129 * c01.g + 25 * c01.b + 128) >> 8u),
        16 + ((66 * c11.r + 129 * c11.g + 25 * c11.b + 128) >> 8u),
    );
    let avg = (c00 + c10 + c01 + c11 + vec3<i32>(2)) / 4;
    let u = ((-38 * avg.r - 74 * avg.g + 112 * avg.b + 128) >> 8u) + 128;
    let v = ((112 * avg.r - 94 * avg.g - 18 * avg.b + 128) >> 8u) + 128;
    return Block(vec4<f32>(y) / 255.0, vec2<f32>(f32(u), f32(v)) / 255.0);
}

// An RGBA picture (p0) converted and packed as tight I420 straight into memory, in 8 x 2 blocks.
@compute @workgroup_size(8, 4)
fn pack_rgba_main(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = conv.settings.zw;
    let across = size.x / 8u;
    if id.x >= across || id.y >= size.y / 2u {
        return;
    }
    let at = vec2<i32>(i32(id.x * 8u), i32(id.y * 2u));
    let a = rgba_block(at);
    let b = rgba_block(at + vec2<i32>(2, 0));
    let c = rgba_block(at + vec2<i32>(4, 0));
    let d = rgba_block(at + vec2<i32>(6, 0));
    let row = id.y * across * 4u + id.x * 2u;
    laid[row] = pack4x8unorm(vec4<f32>(a.luma.xy, b.luma.xy));
    laid[row + 1u] = pack4x8unorm(vec4<f32>(c.luma.xy, d.luma.xy));
    laid[row + across * 2u] = pack4x8unorm(vec4<f32>(a.luma.zw, b.luma.zw));
    laid[row + across * 2u + 1u] = pack4x8unorm(vec4<f32>(c.luma.zw, d.luma.zw));
    let blue = across * 2u * size.y + id.y * across + id.x;
    laid[blue] = pack4x8unorm(vec4<f32>(a.chroma.x, b.chroma.x, c.chroma.x, d.chroma.x));
    laid[blue + across * (size.y / 2u)] = pack4x8unorm(vec4<f32>(a.chroma.y, b.chroma.y, c.chroma.y, d.chroma.y));
}
