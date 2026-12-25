// The blurred copy of the picture a shader's blurred() reads: shrunk by area, blurred along each axis at the small size, and mixed with the weighted blur.

@group(0) @binding(0) var a: texture_2d<f32>;
@group(0) @binding(1) var b: texture_2d<f32>;
@group(0) @binding(3) var c: texture_2d<f32>;
@group(0) @binding(4) var d: texture_2d<f32>;
@group(0) @binding(5) var e: texture_2d<f32>;
@group(0) @binding(6) var smp: sampler;
@group(0) @binding(7) var edges: texture_2d_array<f32>;
// source size, target size, the direction of the blur, the size of an I420 picture's chroma planes, its taps, 1 when the first texture is weighted by the second, its sigma, the plane a composite makes, and the piece of the picture its cutout covers (left, top, width, height as shares)
struct Pass {
    src: vec2<u32>,
    dst: vec2<u32>,
    dir: vec2<u32>,
    chroma: vec2<u32>,
    taps: u32,
    weighted: u32,
    sigma: f32,
    plane: u32,
    piece: vec4<f32>,
}
@group(0) @binding(2) var<uniform> p: Pass;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Every source pixel an output pixel covers, by how much of it: the area average cv2.resize(INTER_AREA) takes
@fragment
fn fs_shrink(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let o = vec2<f32>(floor(pos.xy));
    if (p.src.x % (2u * p.dst.x) == 0u) && (p.src.y % (2u * p.dst.y) == 0u) {
        let kx = p.src.x / p.dst.x;
        let ky = p.src.y / p.dst.y;
        let base = vec2<f32>(f32(u32(o.x) * kx), f32(u32(o.y) * ky));
        let inv = 1.0 / vec2<f32>(p.src);
        var sum = vec3<f32>(0.0);
        for (var y = 0u; y < ky; y += 2u) {
            for (var x = 0u; x < kx; x += 2u) {
                sum += textureSampleLevel(a, smp, (base + vec2<f32>(f32(x) + 1.0, f32(y) + 1.0)) * inv, 0.0).rgb;
            }
        }
        return vec4<f32>(sum / f32((kx / 2u) * (ky / 2u)), 1.0);
    }
    let scale = vec2<f32>(p.src) / vec2<f32>(p.dst);
    let lo = o * scale;
    let hi = lo + scale;
    let first = vec2<u32>(floor(lo));
    let last = min(vec2<u32>(ceil(hi)), p.src);
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var y = first.y; y < last.y; y++) {
        let wy = min(f32(y + 1u), hi.y) - max(f32(y), lo.y);
        for (var x = first.x; x < last.x; x++) {
            let w = (min(f32(x + 1u), hi.x) - max(f32(x), lo.x)) * wy;
            sum += textureLoad(a, vec2<i32>(i32(x), i32(y)), 0).rgb * w;
            total += w;
        }
    }
    return vec4<f32>(sum / max(total, 1e-6), 1.0);
}

// One plane's area average at an output pixel o of the target, as fs_shrink makes it for colours
fn area_plane(t: texture_2d<f32>, src: vec2<u32>, o: vec2<f32>) -> f32 {
    if (src.x % (2u * p.dst.x) == 0u) && (src.y % (2u * p.dst.y) == 0u) {
        let kx = src.x / p.dst.x;
        let ky = src.y / p.dst.y;
        let base = vec2<f32>(f32(u32(o.x) * kx), f32(u32(o.y) * ky));
        let inv = 1.0 / vec2<f32>(src);
        var sum = 0.0;
        for (var y = 0u; y < ky; y += 2u) {
            for (var x = 0u; x < kx; x += 2u) {
                sum += textureSampleLevel(t, smp, (base + vec2<f32>(f32(x) + 1.0, f32(y) + 1.0)) * inv, 0.0).r;
            }
        }
        return sum / f32((kx / 2u) * (ky / 2u));
    }
    let scale = vec2<f32>(src) / vec2<f32>(p.dst);
    let lo = o * scale;
    let hi = lo + scale;
    let first = vec2<u32>(floor(lo));
    let last = min(vec2<u32>(ceil(hi)), src);
    var sum = 0.0;
    var total = 0.0;
    for (var y = first.y; y < last.y; y++) {
        let wy = min(f32(y + 1u), hi.y) - max(f32(y), lo.y);
        for (var x = first.x; x < last.x; x++) {
            let w = (min(f32(x + 1u), hi.x) - max(f32(x), lo.x)) * wy;
            sum += textureLoad(t, vec2<i32>(i32(x), i32(y)), 0).r * w;
            total += w;
        }
    }
    return sum / max(total, 1e-6);
}

// BT.601 limited, as convert.wgsl and the CPU read YUV
fn yuv_to_rgb(y: f32, u: f32, v: f32) -> vec3<f32> {
    let c = 1.164383 * (y * 255.0 - 16.0);
    let du = u * 255.0 - 128.0;
    let dv = v * 255.0 - 128.0;
    return clamp(vec3<f32>(c + 1.596027 * dv, c - 0.391762 * du - 0.812968 * dv, c + 2.017232 * du) / 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
}

// An I420 picture shrunk plane by plane (luma from a, chroma from b and c) and only then turned into colours, as the CPU does
@fragment
fn fs_shrink_yuv(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let o = vec2<f32>(floor(pos.xy));
    return vec4<f32>(yuv_to_rgb(area_plane(a, p.src, o), area_plane(b, p.chroma, o), area_plane(c, p.chroma, o)), 1.0);
}

// OpenCV's default border: the edge pixel isn't repeated
fn reflected(i: i32, n: i32) -> i32 {
    if n == 1 {
        return 0;
    }
    var k = i;
    loop {
        if k < 0 {
            k = -k;
        } else if k >= n {
            k = 2 * (n - 1) - k;
        } else {
            break;
        }
    }
    return k;
}

// Where the Gaussian reads j pixels along from o, and how much that counts
fn along(o: vec2<i32>, j: i32) -> vec2<i32> {
    let at = o + vec2<i32>(p.dir) * j;
    let size = vec2<i32>(p.dst);
    return vec2<i32>(reflected(at.x, size.x), reflected(at.y, size.y));
}

fn counts(j: i32) -> f32 {
    return exp(f32(j * j) * -0.5 / (p.sigma * p.sigma));
}

// One axis of the Gaussian
@fragment
fn fs_blur(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let reach = i32(p.taps / 2u);
    let o = vec2<i32>(pos.xy);
    var sum = textureLoad(a, o, 0);
    var norm = 1.0;
    for (var j = 1; j <= reach; j++) {
        let w = counts(j);
        sum += (textureLoad(a, along(o, j), 0) + textureLoad(a, along(o, -j), 0)) * w;
        norm += 2.0 * w;
    }
    return sum / norm;
}

struct Both {
    @location(0) plain: vec4<f32>,
    @location(1) weighted: vec4<f32>,
}

// The first axis of the plain blur and of the weighted one: there the colour is multiplied by the weight, which rides along in alpha
@fragment
fn fs_blur_both(@builtin(position) pos: vec4<f32>) -> Both {
    let reach = i32(p.taps / 2u);
    let o = vec2<i32>(pos.xy);
    let inv = 1.0 / vec2<f32>(p.dst);
    let v0 = textureLoad(a, o, 0);
    let w0 = textureSampleLevel(b, smp, (vec2<f32>(o) + 0.5) * inv, 0.0).r;
    var plain = v0;
    var weighted = vec4<f32>(v0.rgb * w0, w0);
    var norm = 1.0;
    for (var j = 1; j <= reach; j++) {
        let g = counts(j);
        let cp = along(o, j);
        let cm = along(o, -j);
        let vp = textureLoad(a, cp, 0);
        let vm = textureLoad(a, cm, 0);
        // The card's own weights come at another size than the blur is worked at
        let wp = textureSampleLevel(b, smp, (vec2<f32>(cp) + 0.5) * inv, 0.0).r;
        let wm = textureSampleLevel(b, smp, (vec2<f32>(cm) + 0.5) * inv, 0.0).r;
        plain += (vp + vm) * g;
        weighted += (vec4<f32>(vp.rgb * wp, wp) + vec4<f32>(vm.rgb * wm, wm)) * g;
        norm += 2.0 * g;
    }
    return Both(plain / norm, weighted / norm);
}

// The second axis of both, and what blurred_with does with them: the weighted blur where there's background to take from, the plain one where there isn't
@fragment
fn fs_finish_both(@builtin(position) pos: vec4<f32>) -> Both {
    let reach = i32(p.taps / 2u);
    let o = vec2<i32>(pos.xy);
    var plain = textureLoad(a, o, 0);
    var weighted = textureLoad(b, o, 0);
    var norm = 1.0;
    for (var j = 1; j <= reach; j++) {
        let g = counts(j);
        let cp = along(o, j);
        let cm = along(o, -j);
        plain += (textureLoad(a, cp, 0) + textureLoad(a, cm, 0)) * g;
        weighted += (textureLoad(b, cp, 0) + textureLoad(b, cm, 0)) * g;
        norm += 2.0 * g;
    }
    plain /= norm;
    let t = weighted / norm;
    let share = clamp(t.a * 4.0, 0.0, 1.0);
    return Both(plain, vec4<f32>(t.rgb / max(t.a, 1e-3) * share + plain.rgb * (1.0 - share), 1.0));
}

// How much of a pixel is person, from what person.wgsl's lines_down left in edges: by its colour where the line can be trusted, by the mask's outline where it can't, and all of it well inside (person_cut's shares)
fn person_share(uv: vec2<f32>, yuv: vec3<f32>) -> f32 {
    let line = textureSampleLevel(edges, smp, uv, 0, 0.0);
    let about = textureSampleLevel(edges, smp, uv, 1, 0.0);
    let by_colour = clamp(dot(line.xyz, yuv) + line.w, 0.0, 1.0);
    let outline = clamp((about.y - 0.5) / 0.25 + 0.5, 0.0, 1.0);
    return max(mix(outline, by_colour, about.x), smoothstep(0.5, 0.8, about.y));
}

// What taking the wall that was behind the person out of a pixel changes (person_cut's off_the_wall)
fn off_the_wall(uv: vec2<f32>, own: f32, part: f32) -> f32 {
    let wall = textureSampleLevel(edges, smp, uv, 2, 0.0);
    let person = textureSampleLevel(edges, smp, uv, 3, 0.0);
    let which = select(vec3<f32>(0.0), vec3<f32>(1.0), vec3<u32>(p.plane) == vec3<u32>(0u, 1u, 2u));
    let by = (own - dot(wall.xyz, which)) * (1.0 - part) * smoothstep(0.0, 0.5, part) * wall.w;
    let to = dot(person.xyz, which) - own;
    return clamp(by, min(to, 0.0) - 2.0 / 255.0, max(to, 0.0) + 2.0 / 255.0);
}

// One plane (p.plane: Y, U or V) of the result in YUV as the CPU lays it: the picture's own sample (a, b, c) over the blur (d, turned into that plane at the plane's own pixel) by the cutout (e, red), rounded as lay_over does
@fragment
fn fs_composite(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let o = vec2<i32>(floor(pos.xy));
    let uv = pos.xy / vec2<f32>(p.dst);
    var own = textureLoad(a, o, 0).r;
    if p.plane == 1u {
        own = textureLoad(b, o, 0).r;
    } else if p.plane == 2u {
        own = textureLoad(c, o, 0).r;
    }
    let rgb = textureSampleLevel(d, smp, uv, 0.0).rgb * 255.0;
    var room = 16.0 + 0.256788 * rgb.r + 0.504129 * rgb.g + 0.097906 * rgb.b;
    if p.plane == 1u {
        room = 128.0 - 0.148223 * rgb.r - 0.290993 * rgb.g + 0.439216 * rgb.b;
    } else if p.plane == 2u {
        room = 128.0 + 0.439216 * rgb.r - 0.367788 * rgb.g - 0.071427 * rgb.b;
    }
    // What the cutout doesn't cover is room
    let within = (uv - p.piece.xy) / p.piece.zw;
    let covered = all(within >= vec2<f32>(0.0)) && all(within < vec2<f32>(1.0));
    var share = textureSampleLevel(e, smp, uv, 0.0).r;
    if p.weighted == 1u {
        // The person found on the card, their edge as sharp as the picture's
        var yuv = vec3<f32>(textureSampleLevel(a, smp, uv, 0.0).r, textureSampleLevel(b, smp, uv, 0.0).r, textureSampleLevel(c, smp, uv, 0.0).r);
        // Not yuv[p.plane] = own: Direct3D's compiler refuses a write at an index it doesn't know
        yuv = select(yuv, vec3<f32>(own), vec3<u32>(p.plane) == vec3<u32>(0u, 1u, 2u));
        share = select(0.0, person_share(within, yuv), covered);
    }
    let cut = u32(round(clamp(share, 0.0, 1.0) * 255.0));
    if p.weighted == 1u && cut > 0u && cut < 255u {
        let part = f32(cut) / 255.0;
        return vec4<f32>(own * part + round(clamp(room, 0.0, 255.0)) / 255.0 * (1.0 - part) + off_the_wall(within, own, part), 0.0, 0.0, 1.0);
    }
    let top = u32(round(own * 255.0));
    let under = u32(round(clamp(room, 0.0, 255.0)));
    let x = top * cut + under * (255u - cut) + 128u;
    return vec4<f32>(f32((x + (x >> 8u)) >> 8u) / 255.0, 0.0, 0.0, 1.0);
}
