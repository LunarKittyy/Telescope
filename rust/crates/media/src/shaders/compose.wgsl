// One plane of several pictures laid out in one (core::compose): the same whole number sums as the processor's compositor (core::image blended and exact_tail),
// so the bytes are the same. Only rounded corners and fades go through the card's own blending and may round by one.

@group(0) @binding(0) var plane: texture_2d<f32>;
@group(0) @binding(1) var other: texture_2d<f32>;
// Rows of (first source, second source, their weights out of 2048), or for a mix (column of the old, of the new, share of the new)
@group(0) @binding(2) var lines: texture_2d<u32>;
struct Tile {
    // The box with its border and the box the picture fills, in pixels of the finished picture
    outer: vec4<u32>,
    inner: vec4<u32>,
    // The corners' radii (outer, inner), the border's level (256 for none), the share of 256 it covers what's under it
    look: vec4<u32>,
    // The first sample of the stream's plane that shows, how often it is halved, the first column rounded as the end of a row
    source: vec4<u32>,
    // The rows of its taps (across, down), the finished picture's size
    taps: vec4<u32>,
    // Pixels a sample each way, what is drawn (0 a tile, 2 a tile from the texture's second channel, 1 the whole plane as it is), the plane's size.
    // For a decoder's picture in another encoding what is drawn also has that (16 and 32, as convert.wgsl) and which plane it is for times 256; plane is its luma then and other its chroma
    plane: vec4<u32>,
    // yuv.rs card_terms of that encoding
    matrix: vec4<i32>,
    green: vec4<i32>,
    // For a decoder's picture that is read turned: the last sample of its plane, and how origin() reads it
    turned: vec4<u32>,
}
@group(0) @binding(3) var<uniform> tile: Tile;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // Two triangles over the samples the box touches
    let corner = vec2<u32>(select(0u, 1u, i == 1u || i == 2u || i == 4u), select(0u, 1u, i == 2u || i == 4u || i == 5u));
    let scale = tile.plane.x;
    let low = tile.outer.xy / scale;
    let high = (tile.outer.xy + tile.outer.zw + scale - 1u) / scale;
    let at = vec2<f32>(select(low, high, corner == vec2<u32>(1u))) / vec2<f32>(tile.plane.zw);
    return vec4<f32>(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0);
}

// A sample of a decoder's picture in another encoding, as the camera's
fn encoded(at: vec2<u32>) -> i32 {
    let luma = tile.plane.y < 256u;
    let uv = vec2<i32>(round(textureLoad(other, select(at, at / 2u, luma), 0).rg * 255.0));
    let y = i32(round(textureLoad(plane, select(at * 2u, at, luma), 0).r * 255.0));
    let red = tile.plane.y >= 512u;
    if (tile.plane.y & 48u) == 32u {
        if luma {
            return squeeze_luma(y);
        }
        return squeeze_chroma(select(uv.x, uv.y, red));
    }
    let rgb = cpu_colour(y, uv.x - 128, uv.y - 128, tile.matrix, tile.green);
    if luma {
        return weigh(16 << 6u, rgb, vec3<i32>(8421, 16515, 3211));
    }
    return select(weigh(128 << 6u, rgb, vec3<i32>(-4850, -9535, 14385)), weigh(128 << 6u, rgb, vec3<i32>(14385, -12059, -2327)), red);
}

fn byte(to: vec2<u32>) -> i32 {
    let at = origin(tile.turned.z, to, tile.turned.xy);
    if (tile.plane.y & 48u) != 0u {
        return encoded(at);
    }
    let texel = textureLoad(plane, at, 0);
    return i32(round(select(texel.r, texel.g, tile.plane.y == 2u) * 255.0));
}

fn halved(at: vec2<u32>) -> i32 {
    return (byte(at) + byte(at + vec2<u32>(1u, 0u)) + byte(at + vec2<u32>(0u, 1u)) + byte(at + vec2<u32>(1u, 1u)) + 2) >> 2u;
}

// A sample of the region that shows, after its halvings
fn sample(x: u32, y: u32) -> i32 {
    let at = vec2<u32>(x, y);
    if tile.source.z == 0u {
        return byte(tile.source.xy + at);
    }
    if tile.source.z == 1u {
        return halved(tile.source.xy + at * 2u);
    }
    let first = tile.source.xy + at * 4u;
    return (halved(first) + halved(first + vec2<u32>(2u, 0u)) + halved(first + vec2<u32>(0u, 2u)) + halved(first + vec2<u32>(2u, 2u)) + 2) >> 2u;
}

fn scaled(at: vec2<u32>) -> i32 {
    let tx = vec4<i32>(textureLoad(lines, vec2<u32>(at.x, tile.taps.x), 0));
    let ty = vec4<i32>(textureLoad(lines, vec2<u32>(at.y, tile.taps.y), 0));
    let a = sample(u32(tx.x), u32(ty.x));
    if tx.w == 0 && ty.w == 0 {
        return a;
    }
    let top = a * tx.z + sample(u32(tx.y), u32(ty.x)) * tx.w;
    let bottom = sample(u32(tx.x), u32(ty.y)) * tx.z + sample(u32(tx.y), u32(ty.y)) * tx.w;
    if at.x >= tile.source.w {
        return clamp((ty.z * top + ty.w * bottom + 2097152) >> 22u, 0, 255);
    }
    return ((((top >> 4u) * ty.z) >> 16u) + (((bottom >> 4u) * ty.w) >> 16u) + 2) >> 2u;
}

// How much of one pixel of the finished picture a box with rounded corners covers
fn covers(at: vec2<u32>, box: vec4<u32>, radius: u32) -> f32 {
    if any(at < box.xy) || any(at >= box.xy + box.zw) {
        return 0.0;
    }
    let within = at - box.xy;
    let corner = min(within, box.zw - 1u - within);
    if radius == 0u || any(corner >= vec2<u32>(radius)) {
        return 1.0;
    }
    let away = f32(radius) - (vec2<f32>(corner) + 0.5);
    return clamp(f32(radius) - length(away) + 0.5, 0.0, 1.0);
}

// The same for a sample of this plane: a colour sample is as covered as its pixels are on average
fn coverage(at: vec2<u32>, box: vec4<u32>, radius: u32) -> f32 {
    if tile.plane.x == 1u {
        return covers(at, box, radius);
    }
    var sum = 0.0;
    var n = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let p = at * 2u + vec2<u32>(i & 1u, i >> 1u);
        if all(p < tile.taps.zw) {
            sum += covers(p, box, radius);
            n += 1.0;
        }
    }
    return sum / max(n, 1.0);
}

@fragment
fn fs_tile(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<u32>(pos.xy);
    let share = f32(tile.look.w) / 256.0;
    if tile.plane.y == 1u {
        return vec4<f32>(textureLoad(plane, at, 0).r * share, 0.0, 0.0, share);
    }
    let inner = coverage(at, tile.inner, tile.look.y);
    var level = 0.0;
    if inner > 0.0 {
        level = f32(scaled(at - tile.inner.xy / tile.plane.x)) * inner;
    }
    var bare = 1.0 - inner;
    if tile.look.z < 256u {
        let outer = coverage(at, tile.outer, tile.look.x);
        level += f32(tile.look.z) * outer * bare;
        bare *= 1.0 - outer;
    }
    return vec4<f32>(level / 255.0 * share, 0.0, 0.0, (1.0 - bare) * share);
}

// One halving of the region that shows, for a tile that needs more of them than the tile's own shader does
@fragment
fn fs_halve(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(f32(halved(tile.source.xy + vec2<u32>(pos.xy) * 2u)) / 255.0, 0.0, 0.0, 1.0);
}

// The old drawing (plane) and the new one (other) as one
@fragment
fn fs_mix(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<u32>(pos.xy);
    var a = at;
    var b = at;
    var share = i32(tile.look.w);
    if tile.plane.y == 1u {
        let column = textureLoad(lines, vec2<u32>(at.x, tile.taps.x), 0);
        let row = textureLoad(lines, vec2<u32>(at.y, tile.taps.y), 0);
        a = vec2<u32>(column.x, row.x);
        b = vec2<u32>(column.y, row.y);
        share = i32((column.z * row.z + 128u) >> 8u);
    }
    let was = i32(round(textureLoad(plane, a, 0).r * 255.0));
    let now = i32(round(textureLoad(other, b, 0).r * 255.0));
    return vec4<f32>(f32((was * (256 - share) + now * share + 128) >> 8u) / 255.0, 0.0, 0.0, 1.0);
}
