// The person cutout worked out on the card: core::person_net's layers one dispatch each, then the mask fitted to the picture's own edges.
// Numbers are kept four channels together, one plane of the picture after the other: data[at + plane * w * h + y * w + x].

const NONE: u32 = 0xffffffffu;

struct Job {
    from_at: u32,
    to_at: u32,
    weights: u32,
    gain: u32,
    // what is added to the answer (point), the half size picture (squeeze, merge) or 1 to add what came in (deep)
    more: u32,
    act: u32,
    size: u32,
    stride: u32,
    w: u32,
    h: u32,
    // planes of four channels in and out, and for squeeze in between
    ins: u32,
    outs: u32,
    mid: u32,
    pad: u32,
    spare0: u32,
    spare1: u32,
}

@group(0) @binding(0) var<storage, read_write> data: array<vec4<f32>>;
@group(0) @binding(1) var<storage, read> weights: array<vec4<f32>>;
@group(0) @binding(2) var<uniform> job: Job;

fn acted(v: vec4<f32>) -> vec4<f32> {
    if job.act == 1u {
        return max(v, vec4<f32>(0.0));
    }
    if job.act == 2u {
        return v * clamp(v + 3.0, vec4<f32>(0.0), vec4<f32>(6.0)) / 6.0;
    }
    return v;
}

fn block(at: u32, v: vec4<f32>) -> vec4<f32> {
    return weights[at] * v.x + weights[at + 1u] * v.y + weights[at + 2u] * v.z + weights[at + 3u] * v.w;
}

@compute @workgroup_size(8, 8)
fn point(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= job.w || id.y >= job.h {
        return;
    }
    let area = job.w * job.h;
    let px = id.y * job.w + id.x;
    var at = job.weights + id.z * job.ins * 4u;
    var sum = weights[job.weights + job.outs * job.ins * 4u + id.z];
    for (var i = 0u; i < job.ins; i++) {
        var v = data[job.from_at + i * area + px];
        if job.gain != NONE {
            v *= data[job.gain + i];
        }
        sum += block(at, v);
        at += 4u;
    }
    if job.more != NONE {
        sum += data[job.more + id.z * area + px];
    }
    data[job.to_at + id.z * area + px] = acted(sum);
}

@compute @workgroup_size(8, 8)
fn deep(@builtin(global_invocation_id) id: vec3<u32>) {
    let w = job.w / job.stride;
    let h = job.h / job.stride;
    if id.x >= w || id.y >= h {
        return;
    }
    let source = job.from_at + id.z * job.w * job.h;
    let own = job.weights + id.z * job.size * job.size;
    var sum = weights[job.weights + job.outs * job.size * job.size + id.z];
    for (var ky = 0u; ky < job.size; ky++) {
        let y = i32(id.y * job.stride + ky) - i32(job.pad);
        if y < 0 || y >= i32(job.h) {
            continue;
        }
        for (var kx = 0u; kx < job.size; kx++) {
            let x = i32(id.x * job.stride + kx) - i32(job.pad);
            if x >= 0 && x < i32(job.w) {
                sum += weights[own + ky * job.size + kx] * data[source + u32(y) * job.w + u32(x)];
            }
        }
    }
    sum = acted(sum);
    if job.more != NONE {
        sum += data[source + id.y * job.w + id.x];
    }
    data[job.to_at + id.z * w * h + id.y * w + id.x] = sum;
}

var<workgroup> part: array<vec4<f32>, 64>;
var<workgroup> mean: array<vec4<f32>, 32>;
var<workgroup> middle: array<vec4<f32>, 32>;

@compute @workgroup_size(64)
fn squeeze(@builtin(local_invocation_index) j: u32) {
    // Each plane's sum is shared out over this many of the 64
    let share = 64u / job.ins;
    let plane = j % job.ins;
    let turn = j / job.ins;
    let area = job.w * job.h;
    var sum = vec4<f32>(0.0);
    if turn < share {
        for (var px = turn; px < area; px += share) {
            sum += data[job.from_at + plane * area + px];
        }
        sum /= f32(area);
        if job.more != NONE {
            let low = area / 4u;
            var half = vec4<f32>(0.0);
            for (var px = turn; px < low; px += share) {
                half += data[job.more + plane * low + px];
            }
            sum += half / f32(low);
        }
    }
    part[j] = sum;
    workgroupBarrier();
    if j < job.ins {
        var all = vec4<f32>(0.0);
        for (var t = 0u; t < share; t++) {
            all += part[t * job.ins + j];
        }
        mean[j] = all;
    }
    workgroupBarrier();
    if j < job.mid {
        var v = weights[job.weights + job.mid * job.ins * 4u + j];
        for (var i = 0u; i < job.ins; i++) {
            v += block(job.weights + (j * job.ins + i) * 4u, mean[i]);
        }
        middle[j] = max(v, vec4<f32>(0.0));
    }
    workgroupBarrier();
    if j < job.outs {
        var v: vec4<f32>;
        if job.mid > 0u {
            let at = job.weights + job.mid * (job.ins * 4u + 1u);
            v = weights[at + job.outs * job.mid * 4u + j];
            for (var i = 0u; i < job.mid; i++) {
                v += block(at + (j * job.mid + i) * 4u, middle[i]);
            }
        } else {
            v = weights[job.weights + job.outs * job.ins * 4u + j];
            for (var i = 0u; i < job.ins; i++) {
                v += block(job.weights + (j * job.ins + i) * 4u, mean[i]);
            }
        }
        data[job.to_at + j] = 1.0 / (1.0 + exp(-clamp(v, vec4<f32>(-40.0), vec4<f32>(40.0))));
    }
}

@compute @workgroup_size(8, 8)
fn merge(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= job.w || id.y >= job.h {
        return;
    }
    let area = job.w * job.h;
    let px = id.y * job.w + id.x;
    let lw = job.w / 2u;
    let lh = job.h / 2u;
    // Halfway between pixels of the smaller picture: a quarter from the farther row and column
    let near = id.xy / 2u;
    let far = vec2<u32>(clamp(vec2<i32>(near) + select(vec2<i32>(1), vec2<i32>(-1), id.xy % 2u == vec2<u32>(0u)), vec2<i32>(0), vec2<i32>(i32(lw) - 1, i32(lh) - 1)));
    var sum = weights[job.weights + job.outs * job.ins * 4u + id.z];
    for (var i = 0u; i < job.ins; i++) {
        let low = job.more + i * lw * lh;
        let up = 0.5625 * data[low + near.y * lw + near.x] + 0.1875 * (data[low + near.y * lw + far.x] + data[low + far.y * lw + near.x]) + 0.0625 * data[low + far.y * lw + far.x];
        sum += block(job.weights + (id.z * job.ins + i) * 4u, data[job.from_at + i * area + px] * data[job.gain + i] + up);
    }
    data[job.to_at + id.z * area + px] = max(sum, vec4<f32>(0.0));
}

@compute @workgroup_size(8, 8)
fn last(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= job.w || id.y >= job.h {
        return;
    }
    let area = job.w * job.h;
    let px = id.y * job.w + id.x;
    var sum = weights[job.weights + 4u * job.ins];
    for (var i = 0u; i < job.ins; i++) {
        let v = data[job.from_at + i * area + px];
        let at = job.weights + i;
        sum += vec4<f32>(dot(weights[at], v), dot(weights[at + job.ins], v), dot(weights[at + 2u * job.ins], v), dot(weights[at + 3u * job.ins], v));
    }
    data[job.to_at + px] = sum;
}

// The picture's side. kept holds two small pictures (256 x 144, or 144 x 256 of a tall one), this frame's and the last one's in turn: Y, U and V in xyz and the mask in w. How certain the model was comes after them.

const N: u32 = 36864u;
// How far a pixel's fit to the picture reaches
const REACH: i32 = 4;

struct Frame {
    // which half of kept is this frame's, and whether the other one is the frame before
    turn: u32,
    follows: u32,
    // taps a side for the luma plane and for the chroma ones
    taps: u32,
    chroma_taps: u32,
    // the model's answer and room to work in, in data
    answer: u32,
    work: u32,
    // how much of the edge is the plain soft mask (0 to 1), and how far the border is pulled in, in mask pixels
    soft: f32,
    cut: f32,
    // the share of the plane the picture fills (an odd size has half a chroma sample more)
    chroma_scale: vec2<f32>,
    // the ramp between room and person
    low: f32,
    high: f32,
    // the small picture's size
    size: vec2<i32>,
    // quarter turns anticlockwise that stand the person up for the model (person_cut's WayUp), and which run this is
    way: u32,
    run: u32,
}

@group(1) @binding(0) var luma: texture_2d<f32>;
@group(1) @binding(1) var blue: texture_2d<f32>;
@group(1) @binding(2) var red: texture_2d<f32>;
@group(1) @binding(3) var smp: sampler;
@group(1) @binding(4) var<storage, read_write> kept: array<vec4<f32>>;
@group(1) @binding(5) var<uniform> frame: Frame;
@group(1) @binding(6) var fit: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(7) var room: texture_storage_2d<rgba16float, write>;

fn here(p: vec2<i32>) -> u32 {
    let c = clamp(p, vec2<i32>(0), frame.size - 1);
    return u32(c.y * frame.size.x + c.x);
}

fn averaged(t: texture_2d<f32>, at: vec2<f32>, taps: u32, scale: vec2<f32>) -> f32 {
    let size = vec2<f32>(frame.size);
    var sum = 0.0;
    for (var y = 0u; y < taps; y++) {
        for (var x = 0u; x < taps; x++) {
            sum += textureSampleLevel(t, smp, (at + (vec2<f32>(f32(x), f32(y)) + 0.5) / f32(taps)) / size * scale, 0.0).r;
        }
    }
    return sum / f32(taps * taps);
}

@compute @workgroup_size(8, 8)
fn shrink(@builtin(global_invocation_id) id: vec3<u32>) {
    if !inside(vec2<i32>(id.xy)) {
        return;
    }
    let at = vec2<f32>(id.xy);
    let y = averaged(luma, at, frame.taps, vec2<f32>(1.0));
    let u = averaged(blue, at, frame.chroma_taps, frame.chroma_scale);
    let v = averaged(red, at, frame.chroma_taps, frame.chroma_scale);
    kept[frame.turn * N + here(vec2<i32>(id.xy))] = vec4<f32>(y, u, v, 0.0);
}

// BT.601 limited, as convert.wgsl and the CPU read YUV
fn colour(p: vec4<f32>) -> vec3<f32> {
    let c = 1.164383 * (p.x * 255.0 - 16.0);
    let u = p.y * 255.0 - 128.0;
    let v = p.z * 255.0 - 128.0;
    return clamp(vec3<f32>(c + 1.596027 * v, c - 0.391762 * u - 0.812968 * v, c + 2.017232 * u) / 255.0, vec3<f32>(0.0), vec3<f32>(1.0));
}

// The size of the picture the model gets
fn stood() -> vec2<i32> {
    return select(frame.size, frame.size.yx, frame.way % 2u == 1u);
}

// Where the small picture has the pixel at p of the model's
fn seen_at(p: vec2<i32>) -> vec2<i32> {
    switch frame.way {
        case 1u: { return vec2<i32>(frame.size.x - 1 - p.y, p.x); }
        case 2u: { return frame.size - 1 - p; }
        case 3u: { return vec2<i32>(p.y, frame.size.y - 1 - p.x); }
        default: { return p; }
    }
}

// And the other way round
fn stood_at(p: vec2<i32>) -> vec2<i32> {
    switch frame.way {
        case 1u: { return vec2<i32>(p.y, frame.size.x - 1 - p.x); }
        case 2u: { return frame.size - 1 - p; }
        case 3u: { return vec2<i32>(frame.size.y - 1 - p.y, p.x); }
        default: { return p; }
    }
}

@compute @workgroup_size(8, 8)
fn first(@builtin(global_invocation_id) id: vec3<u32>) {
    let whole = stood();
    let w = u32(whole.x / 2);
    let h = u32(whole.y / 2);
    if id.x >= w || id.y >= h {
        return;
    }
    let own = job.weights + id.z * 27u;
    var sum = weights[job.weights + job.outs * 27u + id.z];
    for (var k = 0u; k < 9u; k++) {
        let p = vec2<i32>(id.xy) * 2 + vec2<i32>(i32(k % 3u), i32(k / 3u));
        if p.x < whole.x && p.y < whole.y {
            let c = colour(kept[frame.turn * N + here(seen_at(p))]);
            sum += weights[own + k * 3u] * c.r + weights[own + k * 3u + 1u] * c.g + weights[own + k * 3u + 2u] * c.b;
        }
    }
    data[job.to_at + id.z * w * h + id.y * w + id.x] = acted(sum);
}

fn sure(v: vec4<f32>) -> vec4<f32> {
    return round(255.0 / (1.0 + exp(-clamp(v, vec4<f32>(-40.0), vec4<f32>(40.0)))));
}

fn answered(at: vec2<i32>) -> f32 {
    let p = stood_at(at);
    return sure(data[frame.answer + u32(p.y / 2 * (stood().x / 2) + p.x / 2)])[u32(p.y % 2 * 2 + p.x % 2)];
}

// person_cut's certainty: how much of what might be a person plainly is one
@compute @workgroup_size(64)
fn certain(@builtin(local_invocation_index) j: u32) {
    var sum = vec2<f32>(0.0);
    for (var i = j; i < N / 4u; i += 64u) {
        let v = sure(data[frame.answer + i]);
        sum += vec2<f32>(dot(v, vec4<f32>(v >= vec4<f32>(230.0))), dot(v, vec4<f32>(1.0)));
    }
    part[j] = vec4<f32>(sum, 0.0, 0.0);
    workgroupBarrier();
    if j == 0u {
        for (var i = 1u; i < 64u; i++) {
            sum += part[i].xy;
        }
        kept[2u * N] = vec4<f32>(sum.x / (sum.y + 80.0 * 255.0), f32(frame.run), 0.0, 0.0);
    }
}

fn inside(p: vec2<i32>) -> bool {
    return p.x >= 0 && p.y >= 0 && p.x < frame.size.x && p.y < frame.size.y;
}

// ops::firm_mask, across: how many plainly-person pixels are near and how many somewhat sure ones are closer still
@compute @workgroup_size(8, 8)
fn firm_across(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var near = 0.0;
    var some = 0.0;
    for (var d = -8; d <= 8; d++) {
        let p = o + vec2<i32>(d, 0);
        if inside(p) {
            let v = answered(p);
            near += select(0.0, 1.0, v >= 200.0);
            some += select(0.0, 1.0, v >= 40.0 && abs(d) <= 4);
        }
    }
    data[frame.work + here(o)] = vec4<f32>(near, some, answered(o), 0.0);
}

// And down, then the last frame's mask carried over where the picture stood still
@compute @workgroup_size(8, 8)
fn firm_down(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    if frame.follows == 2u {
        // The model didn't look at this picture: the last one's mask, fitted to this one's edges
        kept[frame.turn * N + here(o)].w = kept[(1u - frame.turn) * N + here(o)].w;
        return;
    }
    var near = 0.0;
    var some = 0.0;
    for (var d = -8; d <= 8; d++) {
        let p = o + vec2<i32>(0, d);
        if inside(p) {
            let v = data[frame.work + here(p)];
            near += v.x;
            some += select(0.0, v.y, abs(d) <= 4);
        }
    }
    let v = data[frame.work + here(o)].z;
    var mask = v / 255.0;
    if v < 20.0 {
        mask = 0.0;
    } else if v >= 40.0 && near > 0.0 && some / 81.0 >= 0.85 {
        mask = 1.0;
    }
    if frame.follows == 1u {
        var moved = 0.0;
        for (var k = 0; k < 9; k++) {
            let at = here(o + vec2<i32>(k % 3 - 1, k / 3 - 1));
            let d = abs(kept[frame.turn * N + at].xyz - kept[(1u - frame.turn) * N + at].xyz);
            moved += max(d.x, 2.0 * max(d.y, d.z));
        }
        let keep = 0.6 * clamp(1.0 - (moved / 9.0 * 255.0 - 3.0) / 6.0, 0.0, 1.0);
        mask = mix(mask, kept[(1u - frame.turn) * N + here(o)].w, keep);
    }
    kept[frame.turn * N + here(o)].w = mask;
}

// The mask with what is only half sure made one or the other: half sure is what lets a room shine through
@compute @workgroup_size(8, 8)
fn decide(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    data[frame.work + here(o)] = vec4<f32>(smoothstep(0.3, 0.7, kept[frame.turn * N + here(o)].w), 0.0, 0.0, 0.0);
}

// From here on job.from_at says which picture of data has the mask to go by and job.to_at where the one that comes out goes
fn mask(p: vec2<i32>) -> f32 {
    return data[job.from_at + here(p)].x;
}

// The mask, its border pulled in by frame.cut pixels
@compute @workgroup_size(8, 8)
fn pull_in(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var least = mask(o);
    let reach = i32(ceil(max(frame.cut, 0.0)));
    for (var y = -reach; y <= reach; y++) {
        for (var x = -reach; x <= reach; x++) {
            let past = clamp(f32(max(abs(x), abs(y))) - frame.cut, 0.0, 1.0);
            least = min(least, mix(mask(o + vec2<i32>(x, y)), 1.0, past));
        }
    }
    data[job.to_at + here(o)] = vec4<f32>(least, 0.0, 0.0, 0.0);
}

fn guide(p: vec2<i32>) -> vec3<f32> {
    return kept[frame.turn * N + here(p)].xyz * vec3<f32>(1.0, 2.0, 2.0);
}

// The guided filter: around every pixel the mask as one straight line of the picture's Y, U and V, which then draws the mask at any size.
// Its means across, in four pictures: guide and mask, mask times guide and itself, and the guide's products
@compute @workgroup_size(8, 8)
fn means_across(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var a = vec4<f32>(0.0);
    var b = vec4<f32>(0.0);
    var c = vec4<f32>(0.0);
    var d = vec4<f32>(0.0);
    for (var x = -REACH; x <= REACH; x++) {
        let g = guide(o + vec2<i32>(x, 0));
        let m = mask(o + vec2<i32>(x, 0));
        a += vec4<f32>(g, m);
        b += vec4<f32>(g, m) * m;
        c += vec4<f32>(g.x * g, 0.0);
        d += vec4<f32>(g.y * g.y, g.y * g.z, g.z * g.z, 0.0);
    }
    let to = frame.work + N + here(o);
    let n = f32(2 * REACH + 1);
    data[to] = a / n;
    data[to + N] = b / n;
    data[to + 2u * N] = c / n;
    data[to + 3u * N] = d / n;
}

@compute @workgroup_size(8, 8)
fn lines(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var a = vec4<f32>(0.0);
    var b = vec4<f32>(0.0);
    var c = vec4<f32>(0.0);
    var d = vec4<f32>(0.0);
    for (var y = -REACH; y <= REACH; y++) {
        let at = frame.work + N + here(o + vec2<i32>(0, y));
        a += data[at];
        b += data[at + N];
        c += data[at + 2u * N];
        d += data[at + 3u * N];
    }
    let n = f32(2 * REACH + 1);
    let g = a.xyz / n;
    let m = a.w / n;
    let with_mask = b.xyz / n - g * m;
    let c3 = c.xyz / n - g.x * g;
    let d3 = d.xyz / n - vec3<f32>(g.y * g.y, g.y * g.z, g.z * g.z);
    let eps = 3e-5;
    let xx = max(c3.x, 0.0) + eps;
    let yy = max(d3.x, 0.0) + eps;
    let zz = max(d3.z, 0.0) + eps;
    // The symmetric 3 x 3 inverse, by its cofactors
    let i0 = yy * zz - d3.y * d3.y;
    let i1 = c3.z * d3.y - c3.y * zz;
    let i2 = c3.y * d3.y - c3.z * yy;
    let det = max(xx * i0 + c3.y * i1 + c3.z * i2, 1e-14);
    let slope = vec3<f32>(
        dot(vec3<f32>(i0, i1, i2), with_mask),
        dot(vec3<f32>(i1, xx * zz - c3.z * c3.z, c3.y * c3.z - xx * d3.y), with_mask),
        dot(vec3<f32>(i2, c3.y * c3.z - xx * d3.y, xx * yy - c3.y * c3.y), with_mask)) / det;
    let to = frame.work + 5u * N + here(o);
    data[to] = vec4<f32>(slope, m - dot(slope, g));
    // How much of the mask the line explains, how much there is to explain, and the mask's own mean
    data[to + N] = vec4<f32>(dot(slope, with_mask), b.w / n - m * m, m, 0.0);
}

@compute @workgroup_size(8, 8)
fn lines_across(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var line = vec4<f32>(0.0);
    var about = vec4<f32>(0.0);
    for (var x = -REACH; x <= REACH; x++) {
        let at = frame.work + 5u * N + here(o + vec2<i32>(x, 0));
        line += data[at];
        about += data[at + N];
    }
    let to = frame.work + N + here(o);
    data[to] = line / f32(2 * REACH + 1);
    data[to + N] = about / f32(2 * REACH + 1);
}

// How much is left of the outline, the inside and the hairs, which are sharp of their own, on the way to the plain soft mask
fn sharpness() -> f32 {
    return max(1.0 - 4.0 * frame.soft, 0.0);
}

struct Line {
    fitted: vec4<f32>,
    explained: f32,
    // the mask's mean around
    soft: f32,
    // the least and the most of the mask right around
    inner: f32,
    outer: f32,
}

// The averaged line at a pixel, down after lines_across, and the mask around it
fn line_at(o: vec2<i32>) -> Line {
    var line = vec4<f32>(0.0);
    var about = vec4<f32>(0.0);
    for (var y = -REACH; y <= REACH; y++) {
        let at = frame.work + N + here(o + vec2<i32>(0, y));
        line += data[at];
        about += data[at + N];
    }
    var inner = 1.0;
    var outer = 0.0;
    for (var k = 0; k < 9; k++) {
        let near = mask(o + vec2<i32>(k % 3 - 1, k / 3 - 1));
        inner = min(inner, near);
        outer = max(outer, near);
    }
    let n = f32(2 * REACH + 1);
    return Line(line / n, about.x / max(about.y, 1e-4 * n), about.z / n, inner, outer);
}

// The mask by the lines' word where they explain it, but only along its own edge
@compute @workgroup_size(8, 8)
fn put_right(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    let line = line_at(o);
    let said = clamp((dot(line.fitted.xyz, guide(o)) + line.fitted.w - 0.15) / 0.7, 0.0, 1.0);
    var m = mix(mask(o), said, smoothstep(0.1, 0.4, line.explained));
    if line.outer <= 0.05 {
        m = 0.0;
    } else if line.inner >= 0.95 {
        m = 1.0;
    }
    data[job.to_at + here(o)] = vec4<f32>(m, 0.0, 0.0, 0.0);
}

// What the composite draws the edge from: in the first layer the line, with the ramp and what it misses of the mask worked in, in the second how far it is to be trusted and the mask. And how much of each pixel is room, for the blur
@compute @workgroup_size(8, 8)
fn lines_down(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    let found = line_at(o);
    var m = mask(o);
    let steep = 1.0 / (frame.high - frame.low);
    var line = vec4<f32>(found.fitted.xyz * steep * vec3<f32>(1.0, 2.0, 2.0), (m - dot(found.fitted.xyz, guide(o)) - frame.low) * steep);
    var trust = smoothstep(0.5, 0.9, found.explained);
    // Away from the mask's own edge a bright or dark thing in the room would pass for a bit of the person
    if found.outer <= 0.05 || found.inner >= 0.95 {
        m = round(found.inner);
        line = vec4<f32>(0.0, 0.0, 0.0, m);
        trust = 1.0;
    }
    if frame.soft > 0.0 {
        let sharp = sharpness();
        line = mix(line, vec4<f32>(0.0, 0.0, 0.0, found.soft), frame.soft);
        trust = mix(1.0, trust, sharp);
        m = mix(select(min(found.soft, 0.6), 1.0, found.soft >= 0.95), m, sharp);
    }
    textureStore(fit, o, 0, line);
    textureStore(fit, o, 1, vec4<f32>(trust, m, 0.0, 0.0));
    // A third of a person in a pixel is already too much for a blur of the room
    textureStore(room, o, vec4<f32>(max(1.0 - 3.0 * data[frame.work + here(o)].x, 0.0), 0.0, 0.0, 1.0));
}

// Colours that are plainly the wall's or the person's, multiplied by how plainly, with that in w: the small pictures the edge's own colours come from
@compute @workgroup_size(8, 8)
fn beside(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var inner = 1.0;
    var outer = 0.0;
    for (var k = 0; k < 9; k++) {
        let p = o + vec2<i32>(k % 3 - 1, k / 3 - 1);
        inner = min(inner, mask(p));
        outer = max(outer, data[frame.work + here(p)].x);
    }
    let own = vec4<f32>(kept[frame.turn * N + here(o)].xyz, 1.0);
    data[frame.work + N + here(o)] = own * max(1.0 - outer * 20.0, 0.0);
    data[frame.work + 2u * N + here(o)] = own * max(inner * 20.0 - 19.0, 0.0);
}

// The mean of every block of four by four
@compute @workgroup_size(8, 8)
fn blocks(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if o.x >= frame.size.x / 4 || o.y >= frame.size.y / 4 {
        return;
    }
    for (var which = 1u; which <= 2u; which++) {
        var sum = vec4<f32>(0.0);
        for (var k = 0; k < 16; k++) {
            sum += data[frame.work + which * N + here(o * 4 + vec2<i32>(k % 4, k / 4))];
        }
        data[frame.work + (which + 2u) * N + here(o)] = sum / 16.0;
    }
}

fn block_at(which: u32, p: vec2<i32>) -> vec4<f32> {
    return data[frame.work + which * N + here(clamp(p, vec2<i32>(0), frame.size / 4 - 1))];
}

// And the mean of five by five of those around each
@compute @workgroup_size(8, 8)
fn blocks_around(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if o.x >= frame.size.x / 4 || o.y >= frame.size.y / 4 {
        return;
    }
    for (var which = 3u; which <= 4u; which++) {
        var sum = vec4<f32>(0.0);
        for (var k = 0; k < 25; k++) {
            sum += block_at(which, o + vec2<i32>(k % 5 - 2, k / 5 - 2));
        }
        data[frame.work + (which + 2u) * N + here(o)] = sum / 25.0;
    }
}

// person_cut's carried: the colour from the five by five around, where that has nothing from the blocks, and how far that got
fn carried(which: u32, o: vec2<i32>) -> vec4<f32> {
    var near = vec4<f32>(0.0);
    for (var k = 0; k < 25; k++) {
        near += data[frame.work + which * N + here(o + vec2<i32>(k % 5 - 2, k / 5 - 2))];
    }
    near /= 25.0;
    let at = (vec2<f32>(o) + 0.5) / 4.0 - 0.5;
    let p = vec2<i32>(floor(at));
    let f = fract(at);
    let far = mix(mix(block_at(which + 4u, p), block_at(which + 4u, p + vec2<i32>(1, 0)), f.x), mix(block_at(which + 4u, p + vec2<i32>(0, 1)), block_at(which + 4u, p + vec2<i32>(1, 1)), f.x), f.y);
    let here_by = min(near.w * 8.0, 1.0);
    let there_by = (1.0 - here_by) * min(far.w * 8.0, 1.0);
    let all = here_by + there_by;
    return vec4<f32>((near.xyz * here_by / max(near.w, 1e-5) + far.xyz * there_by / max(far.w, 1e-5)) / max(all, 1e-3), all);
}

// The wall's colour carried in under the edge and the person's carried out over it, in the composite's third and fourth layer
@compute @workgroup_size(8, 8)
fn carry(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    let wall = carried(1u, o);
    var person = carried(2u, o);
    let own = kept[frame.turn * N + here(o)].xyz;
    // Nobody sure anywhere near: the picture's own colour, which changes nothing
    person = vec4<f32>(select(person.xyz, own, person.w < 0.05), person.w);
    textureStore(fit, o, 2, wall);
    data[frame.work + 8u * N + here(o)] = wall;
    data[frame.work + 9u * N + here(o)] = person;
}

const WEIGHS: vec3<f32> = vec3<f32>(1.0, 2.0, 2.0);

// How far each pixel that is plainly the wall's is from the wall's colour around it, squared, for `carried` once more
@compute @workgroup_size(8, 8)
fn uneven(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var outer = 0.0;
    for (var k = 0; k < 9; k++) {
        outer = max(outer, data[frame.work + here(o + vec2<i32>(k % 3 - 1, k / 3 - 1))].x);
    }
    let off = (kept[frame.turn * N + here(o)].xyz - data[frame.work + 8u * N + here(o)].xyz) * WEIGHS;
    data[frame.work + N + here(o)] = vec4<f32>(min(dot(off, off), 25.0 / 65025.0), 0.0, 0.0, 1.0) * max(1.0 - outer * 20.0, 0.0);
}

// Loose hairs in front of an even wall, in the composite's fifth layer: how much nearer to the person's colour than what is around it a pixel is, as a line of its Y, U and V, and in the fourth layer's w how far to go by that
@compute @workgroup_size(8, 8)
fn hairs(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    let wall = data[frame.work + 8u * N + here(o)];
    let person = data[frame.work + 9u * N + here(o)];
    let to = (person.xyz - wall.xyz) * WEIGHS;
    let apart = dot(to, to);
    var near = 0.0;
    for (var k = 0; k < 121; k++) {
        near = max(near, select(0.0, 1.0, data[frame.work + here(o + vec2<i32>(k % 11 - 5, k / 11 - 5))].x > 0.5));
    }
    near *= (1.0 - smoothstep(2.5, 3.5, sqrt(max(carried(1u, o).x, 0.0)) * 255.0)) * smoothstep(25.0, 50.0, sqrt(apart) * 255.0) * wall.w * person.w * sharpness();
    var line = vec4<f32>(0.0);
    if near > 0.0 {
        var around = vec3<f32>(0.0);
        for (var k = 0; k < 9; k++) {
            around += kept[frame.turn * N + here(o + vec2<i32>(k % 3 - 1, k / 3 - 1))].xyz;
        }
        let slope = to * WEIGHS / apart / 0.4;
        line = vec4<f32>(slope, -dot(slope, around / 9.0) - 0.5);
    }
    textureStore(fit, o, 3, vec4<f32>(person.xyz, near));
    textureStore(fit, o, 4, line);
}
