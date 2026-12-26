// The person cutout worked out on the card: core::person_net's layers one dispatch each, then the mask fitted to the picture's own edges.
// Reading from memory is what takes long, so loops ask for several numbers before they use the first, and long sums are made in groups of 8 x 8 first.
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
    // where the sums of every 8 x 8 pixels that came out go, for a gain made of their mean
    sums: u32,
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

const MOST: u32 = 96u;
var<workgroup> part: array<vec4<f32>, MOST>;
var<workgroup> mean: array<vec4<f32>, MOST>;
var<workgroup> middle: array<vec4<f32>, MOST>;

fn groups(w: u32, h: u32) -> u32 {
    return ((w + 7u) / 8u) * ((h + 7u) / 8u);
}

// What all 64 left in part, for the first of them: eight add up eight each, since one reading 64 after another takes longer than most layers
fn gathered(j: u32) -> vec4<f32> {
    workgroupBarrier();
    if j < 8u {
        middle[j] = part[j] + part[j + 8u] + part[j + 16u] + part[j + 24u] + part[j + 32u] + part[j + 40u] + part[j + 48u] + part[j + 56u];
    }
    workgroupBarrier();
    var all = vec4<f32>(0.0);
    if j == 0u {
        all = middle[0] + middle[1] + middle[2] + middle[3] + middle[4] + middle[5] + middle[6] + middle[7];
    }
    return all;
}

// Leaves what the 8 x 8 pixels of a w x h picture came to, for the squeeze that wants their mean
fn leave_sum(j: u32, v: vec4<f32>, group: vec3<u32>, w: u32, h: u32) {
    if job.sums != NONE {
        part[j] = v;
        let all = gathered(j);
        if j == 0u {
            data[job.sums + group.z * groups(w, h) + group.y * ((w + 7u) / 8u) + group.x] = all;
        }
    }
}

fn gained(i: u32, px: u32) -> vec4<f32> {
    let has = job.gain != NONE;
    return data[job.from_at + i * job.w * job.h + px] * select(vec4<f32>(1.0), data[select(0u, job.gain + i, has)], has);
}

@compute @workgroup_size(8, 8)
fn point(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    var sum = vec4<f32>(0.0);
    if id.x < job.w && id.y < job.h {
        let area = job.w * job.h;
        let px = id.y * job.w + id.x;
        let at = job.weights + id.z * job.ins * 4u;
        sum = weights[job.weights + job.outs * job.ins * 4u + id.z];
        var i = 0u;
        for (; i + 4u <= job.ins; i += 4u) {
            let a = gained(i, px);
            let b = gained(i + 1u, px);
            let c = gained(i + 2u, px);
            let d = gained(i + 3u, px);
            sum += block(at + i * 4u, a) + block(at + i * 4u + 4u, b) + block(at + i * 4u + 8u, c) + block(at + i * 4u + 12u, d);
        }
        for (; i < job.ins; i++) {
            sum += block(at + i * 4u, gained(i, px));
        }
        if job.more != NONE {
            sum += data[job.more + id.z * area + px];
        }
        sum = acted(sum);
        data[job.to_at + id.z * area + px] = sum;
    }
    leave_sum(j, sum, group, job.w, job.h);
}

// Two and three pixels of a plane from `at` on by their weights; those past the picture count nothing
fn two(plane: u32, by: u32, at: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(i32(job.w), i32(job.h));
    let row = plane + u32(clamp(at.y, 0, size.y - 1)) * job.w;
    let x = at.xx + vec2<i32>(0, 1);
    let there = select(vec2<f32>(0.0), vec2<f32>(1.0), x >= vec2<i32>(0) & x < size.xx) * select(0.0, 1.0, at.y >= 0 && at.y < size.y);
    let q = row + vec2<u32>(clamp(x, vec2<i32>(0), size.xx - 1));
    return weights[by] * data[q.x] * there.x + weights[by + 1u] * data[q.y] * there.y;
}

fn three(plane: u32, by: u32, at: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(i32(job.w), i32(job.h));
    let x = at.x + 2;
    let there = select(0.0, 1.0, x >= 0 && x < size.x && at.y >= 0 && at.y < size.y);
    return two(plane, by, at) + weights[by + 2u] * data[plane + u32(clamp(at.y, 0, size.y - 1)) * job.w + u32(clamp(x, 0, size.x - 1))] * there;
}

@compute @workgroup_size(8, 8)
fn deep(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let w = job.w / job.stride;
    let h = job.h / job.stride;
    var sum = vec4<f32>(0.0);
    if id.x < w && id.y < h {
        let source = job.from_at + id.z * job.w * job.h;
        let own = job.weights + id.z * job.size * job.size;
        sum = weights[job.weights + job.outs * job.size * job.size + id.z];
        let at = vec2<i32>(id.xy * job.stride) - i32(job.pad);
        sum += three(source, own, at) + three(source, own + job.size, at + vec2<i32>(0, 1)) + three(source, own + 2u * job.size, at + vec2<i32>(0, 2));
        if job.size > 3u {
            sum += two(source, own + 3u, at + vec2<i32>(3, 0)) + two(source, own + 8u, at + vec2<i32>(3, 1)) + two(source, own + 13u, at + vec2<i32>(3, 2))
                + three(source, own + 15u, at + vec2<i32>(0, 3)) + two(source, own + 18u, at + vec2<i32>(3, 3))
                + three(source, own + 20u, at + vec2<i32>(0, 4)) + two(source, own + 23u, at + vec2<i32>(3, 4));
        }
        sum = acted(sum);
        if job.more != NONE {
            sum += data[source + id.y * job.w + id.x];
        }
        data[job.to_at + id.z * w * h + id.y * w + id.x] = sum;
    }
    leave_sum(j, sum, group, w, h);
}

// The mean is made of what the layers left for every 8 x 8 pixels (job.from_at, and job.more of a picture half the size)
@compute @workgroup_size(64)
fn squeeze(@builtin(local_invocation_index) j: u32) {
    // Each plane's sum is shared out over this many of the 64
    let share = max(64u / job.ins, 1u);
    let whole = groups(job.w, job.h);
    let low = groups(job.w / 2u, job.h / 2u);
    let area = f32(job.w * job.h);
    for (var k = j; k < job.ins * share; k += 64u) {
        let plane = k % job.ins;
        var sum = vec4<f32>(0.0);
        for (var t = k / job.ins; t < whole; t += share) {
            sum += data[job.from_at + plane * whole + t];
        }
        sum /= area;
        if job.more != NONE {
            var half = vec4<f32>(0.0);
            for (var t = k / job.ins; t < low; t += share) {
                half += data[job.more + plane * low + t];
            }
            sum += half / (area / 4.0);
        }
        part[k] = sum;
    }
    workgroupBarrier();
    for (var k = j; k < job.ins; k += 64u) {
        var all = vec4<f32>(0.0);
        for (var t = 0u; t < share; t++) {
            all += part[t * job.ins + k];
        }
        mean[k] = all;
    }
    workgroupBarrier();
    var out = job.weights;
    if job.mid > 0u {
        mixed(j, job.weights, job.ins, job.mid);
        for (var k = j; k < job.mid; k += 64u) {
            mean[k] = max(weights[job.weights + job.mid * job.ins * 4u + k] + shared_out(k, job.mid), vec4<f32>(0.0));
        }
        workgroupBarrier();
        out = job.weights + job.mid * (job.ins * 4u + 1u);
    }
    let ins = select(job.ins, job.mid, job.mid > 0u);
    mixed(j, out, ins, job.outs);
    for (var k = j; k < job.outs; k += 64u) {
        let v = weights[out + job.outs * ins * 4u + k] + shared_out(k, job.outs);
        data[job.to_at + k] = 1.0 / (1.0 + exp(-clamp(v, vec4<f32>(-40.0), vec4<f32>(40.0))));
    }
}

// The n planes of the mean mixed by the weights at `at` into `outs`, each shared out over as many of the 64 as there are for it: a part for each in part
fn mixed(j: u32, at: u32, n: u32, outs: u32) {
    let share = max(64u / outs, 1u);
    for (var k = j; k < outs * share; k += 64u) {
        let own = at + k % outs * n * 4u;
        var v = vec4<f32>(0.0);
        for (var i = k / outs; i < n; i += 2u * share) {
            let next = min(i + share, n - 1u);
            v += block(own + i * 4u, mean[i]) + block(own + next * 4u, mean[next] * select(0.0, 1.0, i + share < n));
        }
        part[k] = v;
    }
    workgroupBarrier();
}

fn shared_out(k: u32, outs: u32) -> vec4<f32> {
    var v = vec4<f32>(0.0);
    for (var t = k; t < outs * max(64u / outs, 1u); t += outs) {
        v += part[t];
    }
    return v;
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
fn last(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    var sum = vec4<f32>(0.0);
    let there = id.x < job.w && id.y < job.h;
    if there {
        let area = job.w * job.h;
        let px = id.y * job.w + id.x;
        sum = weights[job.weights + 4u * job.ins];
        for (var i = 0u; i < job.ins; i++) {
            let v = data[job.from_at + i * area + px];
            let at = job.weights + i;
            sum += vec4<f32>(dot(weights[at], v), dot(weights[at + job.ins], v), dot(weights[at + 2u * job.ins], v), dot(weights[at + 3u * job.ins], v));
        }
        data[job.to_at + px] = sum;
    }
    leave_word(j, sum, there, id.xy, group.y * ((job.w + 7u) / 8u) + group.x);
}

// The picture's side. kept holds two small pictures (256 x 144, or 144 x 256 of a tall one), this frame's and the last one's in turn: Y, U and V in xyz and the mask in w. How certain the model was comes after them, then the light and the remembered room (core::person_room) as Y, U, V and for how many pictures each pixel was seen.

const N: u32 = 36864u;
// person_cut's SIDEWAYS
const SIDEWAYS: f32 = 0.2;
const LIGHT: u32 = 2u * N + 4u;
const ROOM: u32 = LIGHT + 4u;
// core::second_look's: how the light changed and whether nobody is there, then for each cell what it was (Y, U, V) and when it last moved, and after those two bits for each pixel with what the second look said of it, 8 pixels a number
const STANDS: u32 = ROOM + 4u * N;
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
    // the piece of the picture the small one shows (person_cut's View) and what the last one showed: left, top, width and height as shares
    piece: vec4<f32>,
    was: vec4<f32>,
    // the last one's size, the size the whole picture is looked at in, and where in kept this run's word goes
    was_size: vec2<i32>,
    whole: vec2<i32>,
    word: u32,
    // whether the model is told what is known from before
    aware: u32,
    // the size the room is kept at
    room_size: vec2<u32>,
    // how many cells are watched for standing still, the seconds since the first picture, and how much of this one they take on (1 in the first)
    cells: vec2<u32>,
    now: f32,
    settles: f32,
    // what a second look found, 1 for nobody at all and 2 for somebody, and when it looked
    found: u32,
    looked_at: f32,
    spare: vec2<u32>,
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
    return spread(t, (frame.piece.xy + at / size * frame.piece.zw) * scale, frame.piece.zw / size * scale, taps);
}

// The mean of taps x taps samples of the piece `size` big from `start` on, four at a time
fn spread(t: texture_2d<f32>, start: vec2<f32>, size: vec2<f32>, taps: u32) -> f32 {
    let step = size / f32(taps);
    let all = taps * taps;
    var sum = 0.0;
    for (var k = 0u; k < all; k += 4u) {
        let n = vec4<u32>(k, k + 1u, k + 2u, k + 3u);
        let x = start.x + (vec4<f32>(n % taps) + 0.5) * step.x;
        let y = start.y + (vec4<f32>(n / taps) + 0.5) * step.y;
        let found = vec4<f32>(textureSampleLevel(t, smp, vec2<f32>(x.x, y.x), 0.0).r, textureSampleLevel(t, smp, vec2<f32>(x.y, y.y), 0.0).r,
            textureSampleLevel(t, smp, vec2<f32>(x.z, y.z), 0.0).r, textureSampleLevel(t, smp, vec2<f32>(x.w, y.w), 0.0).r);
        sum += dot(found, select(vec4<f32>(0.0), vec4<f32>(1.0), n < vec4<u32>(all)));
    }
    return sum / f32(all);
}

// The last picture's small one where this one has p, with a mask below 0 where it didn't look
fn before(p: vec2<i32>) -> vec4<f32> {
    let half = (1u - frame.turn) * N;
    if all(frame.was == frame.piece) && all(frame.was_size == frame.size) {
        return kept[half + here(p)];
    }
    let c = clamp(p, vec2<i32>(0), frame.size - 1);
    let at = (frame.piece.xy + (vec2<f32>(c) + 0.5) / vec2<f32>(frame.size) * frame.piece.zw - frame.was.xy) / frame.was.zw;
    if any(at < vec2<f32>(0.0)) || any(at >= vec2<f32>(1.0)) {
        return vec4<f32>(0.0, 0.0, 0.0, -1.0);
    }
    let most = vec2<f32>(frame.was_size) - 1.0;
    let q = clamp(at * vec2<f32>(frame.was_size) - 0.5, vec2<f32>(0.0), most);
    let a = vec2<u32>(q);
    let b = min(a + 1u, vec2<u32>(most));
    let w = u32(frame.was_size.x);
    let top = mix(kept[half + a.y * w + a.x], kept[half + a.y * w + b.x], fract(q.x));
    let below = mix(kept[half + b.y * w + a.x], kept[half + b.y * w + b.x], fract(q.x));
    return mix(top, below, fract(q.y));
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

// By how much two colours differ, chroma counting twice
fn apart(a: vec3<f32>, b: vec3<f32>) -> f32 {
    let d = abs(a - b);
    return max(d.x, 2.0 * max(d.y, d.z));
}

// The room at a place of the picture, and how well it is known there (0 to 1)
fn remembered(at: vec2<f32>) -> vec4<f32> {
    let most = vec2<f32>(frame.room_size) - 1.0;
    let q = clamp(at * vec2<f32>(frame.room_size) - 0.5, vec2<f32>(0.0), most);
    let a = vec2<u32>(q);
    let b = min(a + 1u, vec2<u32>(most));
    let w = frame.room_size.x;
    let scale = vec4<f32>(1.0, 1.0, 1.0, 1.0 / 6.0);
    let one = vec4<f32>(1e4, 1e4, 1e4, 1.0);
    let top = mix(min(kept[ROOM + a.y * w + a.x] * scale, one), min(kept[ROOM + a.y * w + b.x] * scale, one), fract(q.x));
    let below = mix(min(kept[ROOM + b.y * w + a.x] * scale, one), min(kept[ROOM + b.y * w + b.x] * scale, one), fract(q.x));
    return mix(top, below, fract(q.y));
}

// The picture as small as the model takes it, and what it is told of each pixel besides its colours (person_net's Aware): its last answer, how far the picture is from the room, whether that is known, and how much it changed
@compute @workgroup_size(8, 8)
fn look(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    let at = vec2<f32>(id.xy);
    let now = vec3<f32>(averaged(luma, at, frame.taps, vec2<f32>(1.0)), averaged(blue, at, frame.chroma_taps, frame.chroma_scale), averaged(red, at, frame.chroma_taps, frame.chroma_scale));
    kept[frame.turn * N + here(o)] = vec4<f32>(now, 0.0);
    var told = vec4<f32>(0.0);
    if frame.aware == 1u {
        let size = frame.piece.zw / vec2<f32>(frame.size);
        let start = frame.piece.xy + vec2<f32>(o) * size;
        let room = (remembered(start + 0.25 * size) + remembered(start + vec2<f32>(0.75, 0.25) * size) + remembered(start + vec2<f32>(0.25, 0.75) * size) + remembered(start + 0.75 * size)) / 4.0;
        if room.w > 0.99 {
            told.y = min(apart(now, room.xyz) * 8.0, 2.0);
            told.z = 1.0;
        }
        if frame.follows != 0u {
            let last = before(o);
            told.x = max(last.w, 0.0) * 2.0 - 1.0;
            told.w = select(min(apart(now, last.xyz) * 20.0, 2.0), 0.0, last.w < 0.0);
        }
    }
    data[frame.work + here(o)] = told;
}

// What the pixel at p of the model's picture and what is told of it count by the seven weights at `by`; one past the picture counts nothing
fn looked(by: u32, p: vec2<i32>) -> vec4<f32> {
    let at = here(seen_at(p));
    let c = colour(kept[frame.turn * N + at]);
    let seen = weights[by] * c.r + weights[by + 1u] * c.g + weights[by + 2u] * c.b + block(by + 3u, data[frame.work + at]);
    return select(vec4<f32>(0.0), seen, all(p < stood()));
}

@compute @workgroup_size(8, 8)
fn first(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let whole = stood();
    let w = u32(whole.x / 2);
    let h = u32(whole.y / 2);
    var sum = vec4<f32>(0.0);
    if id.x < w && id.y < h {
        let own = job.weights + id.z * 63u;
        sum = weights[job.weights + job.outs * 63u + id.z];
        for (var y = 0u; y < 3u; y++) {
            let p = vec2<i32>(id.xy) * 2 + vec2<i32>(0, i32(y));
            sum += looked(own + y * 21u, p) + looked(own + y * 21u + 7u, p + vec2<i32>(1, 0)) + looked(own + y * 21u + 14u, p + vec2<i32>(2, 0));
        }
        sum = acted(sum);
        data[job.to_at + id.z * w * h + id.y * w + id.x] = sum;
    }
    leave_sum(j, sum, group, w, h);
}

fn sure(v: vec4<f32>) -> vec4<f32> {
    return round(255.0 / (1.0 + exp(-clamp(v, vec4<f32>(-40.0), vec4<f32>(40.0)))));
}

fn answered(at: vec2<i32>) -> f32 {
    let p = stood_at(at);
    return sure(data[frame.answer + u32(p.y / 2 * (stood().x / 2) + p.x / 2)])[u32(p.y % 2 * 2 + p.x % 2)];
}

var<workgroup> corner: array<vec4<f32>, 64>;

fn both_ends(a: vec4<f32>, b: vec4<f32>) -> vec4<f32> {
    return vec4<f32>(min(a.xy, b.xy), max(a.zw, b.zw));
}

// The ends of what all 64 have, for the first of them
fn all_ends(j: u32, own: vec4<f32>) -> vec4<f32> {
    corner[j] = own;
    workgroupBarrier();
    if j < 8u {
        middle[j] = both_ends(both_ends(both_ends(corner[j], corner[j + 8u]), both_ends(corner[j + 16u], corner[j + 24u])),
            both_ends(both_ends(corner[j + 32u], corner[j + 40u]), both_ends(corner[j + 48u], corner[j + 56u])));
    }
    workgroupBarrier();
    var all = own;
    if j == 0u {
        all = both_ends(both_ends(both_ends(middle[0], middle[1]), both_ends(middle[2], middle[3])), both_ends(both_ends(middle[4], middle[5]), both_ends(middle[6], middle[7])));
    }
    return all;
}

// What `certain` asks of the answer, for each 8 x 8 blocks of it: two numbers for how sure it is, two for where it's cut off, and from where to where someone plainly is
fn leave_word(j: u32, said: vec4<f32>, there: bool, at: vec2<u32>, tile: u32) {
    let last = vec2<u32>(stood()) / 2u - 1u;
    var word = vec4<f32>(0.0);
    var ends = vec4<f32>(1e4, 1e4, -1.0, -1.0);
    if there {
        let v = sure(said);
        if all(v >= vec4<f32>(128.0)) {
            let block = vec2<i32>(at) * 2;
            let one = vec2<f32>(seen_at(block));
            let other = vec2<f32>(seen_at(block + 1));
            ends = vec4<f32>(min(one, other), max(one, other) + 1.0);
        }
        let plain = vec4<f32>(v >= vec4<f32>(128.0));
        let edge = vec4<f32>(vec4<bool>(at.x == 0u, at.x == last.x, at.y == 0u, at.y == last.y));
        word = vec4<f32>(dot(v, vec4<f32>(v >= vec4<f32>(230.0))), dot(v, vec4<f32>(1.0)),
            edge.x * (plain.x + plain.z) + edge.y * (plain.y + plain.w) + edge.z * (plain.x + plain.y), edge.w * (plain.z + plain.w));
    }
    part[j] = word;
    word = gathered(j);
    ends = all_ends(j, ends);
    if j == 0u {
        data[job.sums + 2u * tile] = word;
        data[job.sums + 2u * tile + 1u] = ends;
    }
}

// person_cut's certainty: how much of what might be a person plainly is one, less for one from the sides; and its person_in: from where to where someone plainly is, in the small picture's pixels. From what `last` left, with its job
@compute @workgroup_size(64)
fn certain(@builtin(local_invocation_index) j: u32) {
    var word = vec4<f32>(0.0);
    var ends = vec4<f32>(1e4, 1e4, -1.0, -1.0);
    for (var i = j; i < groups(job.w, job.h); i += 64u) {
        word += data[job.sums + 2u * i];
        ends = both_ends(ends, data[job.sums + 2u * i + 1u]);
    }
    part[j] = word;
    word = gathered(j);
    ends = all_ends(j, ends);
    if j == 0u {
        // Someone who is only there another way up still is
        if kept[STANDS].w > 0.0 && frame.follows != 2u {
            ends = vec4<f32>(1e4, 1e4, -1.0, -1.0);
        }
        kept[2u * N + 2u * frame.word] = vec4<f32>(max(word.x / (word.y + 80.0 * 255.0) - select(0.0, SIDEWAYS, word.z > 2.0 * word.w + 8.0), 0.0), f32(frame.run), 0.0, 0.0);
        kept[2u * N + 2u * frame.word + 1u] = ends;
    }
}

fn inside(p: vec2<i32>) -> bool {
    return p.x >= 0 && p.y >= 0 && p.x < frame.size.x && p.y < frame.size.y;
}

// Pictures of a few numbers around 8 x 8 pixels, worked out once for all of them
var<workgroup> around: array<vec4<f32>, 512>;

fn masked(p: vec2<i32>) -> f32 {
    if frame.follows == 2u {
        return max(before(p).w, 0.0);
    }
    return select(answered(p) / 255.0, 0.0, kept[STANDS].w > 0.0);
}

// The model's answer as this picture's mask; where it didn't look at this one the last one's, fitted to this one's edges. What is only half sure is made one or the other for what follows (job.to_at).
// And where the room behind the person (core::person_room) may be learnt, which is where nobody is near: 1 there and 2 where the picture stood still too
@compute @workgroup_size(64)
fn answer(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let corner = vec2<i32>(group.xy * 8u) - 2;
    for (var i = j; i < 144u; i += 64u) {
        around[i].x = masked(clamp(corner + vec2<i32>(i32(i % 12u), i32(i / 12u)), vec2<i32>(0), frame.size - 1));
    }
    workgroupBarrier();
    let at = (j / 8u) * 12u + j % 8u;
    let o = corner + 2 + vec2<i32>(i32(j % 8u), i32(j / 8u));
    if !inside(o) {
        return;
    }
    let mask = around[at + 26u].x;
    kept[frame.turn * N + here(o)].w = mask;
    data[job.to_at + here(o)] = vec4<f32>(smoothstep(0.3, 0.7, mask), 0.0, 0.0, 0.0);
    var most = 0.0;
    for (var k = 0u; k < 25u; k++) {
        most = max(most, around[at + k / 5u * 12u + k % 5u].x);
    }
    let last = before(o);
    let still = frame.follows == 0u || (last.w >= 0.0 && apart(kept[frame.turn * N + here(o)].xyz, last.xyz) < 12.0 / 255.0);
    data[frame.work + N + here(o)] = vec4<f32>(select(select(1.0, 2.0, still), 0.0, most >= 0.05), 0.0, 0.0, 0.0);
}

fn picked(t: texture_2d<f32>, at: vec2<f32>, scale: vec2<f32>) -> f32 {
    // A tap reads two pixels a side
    let taps = clamp(u32(ceil(f32(textureDimensions(t).x) * scale.x / f32(frame.room_size.x) / 2.0 - 0.01)), 1u, 4u);
    let size = vec2<f32>(frame.room_size);
    return spread(t, at / size * scale, scale / size, taps);
}

// By how much a pixel of the room's size differs from the known room, with 1 where it says something: every seventh does
fn off_room(at: vec2<u32>, now: vec4<f32>) -> vec4<f32> {
    let i = at.y * frame.room_size.x + at.x;
    if i % 7u != 0u || i / 7u >= frame.room_size.x * frame.room_size.y / 7u || now.w <= 0.0 {
        return vec4<f32>(0.0);
    }
    let room = kept[ROOM + i];
    return select(vec4<f32>(0.0), vec4<f32>(now.xyz - room.xyz, 1.0), room.w > 3.0);
}

// Where the sums for the light go: one for each 8 x 8 pixels of the room's size, in the sixth of the work pictures
fn room_tile(group: vec2<u32>) -> u32 {
    return frame.work + 6u * N + group.y * ((frame.room_size.x + 7u) / 8u) + group.x;
}

// The picture at the room's size, with what may be learnt of it, and by how much it differs
@compute @workgroup_size(8, 8)
fn look_round(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    var off = vec4<f32>(0.0);
    if all(id.xy < frame.room_size) {
        let at = vec2<f32>(id.xy);
        let within = ((at + 0.5) / vec2<f32>(frame.room_size) - frame.piece.xy) / frame.piece.zw;
        var may = 0.0;
        if all(within >= vec2<f32>(0.0)) && all(within < vec2<f32>(1.0)) {
            may = data[frame.work + N + here(vec2<i32>(within * vec2<f32>(frame.size)))].x;
        }
        let now = vec4<f32>(picked(luma, at, vec2<f32>(1.0)), picked(blue, at, frame.chroma_scale), picked(red, at, frame.chroma_scale), may);
        data[frame.work + 2u * N + id.y * frame.room_size.x + id.x] = now;
        off = off_room(id.xy, now);
    }
    part[j] = off;
    off = gathered(j);
    if j == 0u {
        data[room_tile(group.xy)] = off;
    }
}

fn all_tiles(j: u32) -> vec4<f32> {
    let many = groups(frame.room_size.x, frame.room_size.y);
    var sum = vec4<f32>(0.0);
    for (var i = j; i < many; i += 256u) {
        let a = data[room_tile(vec2<u32>(i, 0u))];
        let b = data[room_tile(vec2<u32>(min(i + 64u, many - 1u), 0u))] * select(0.0, 1.0, i + 64u < many);
        let c = data[room_tile(vec2<u32>(min(i + 128u, many - 1u), 0u))] * select(0.0, 1.0, i + 128u < many);
        let d = data[room_tile(vec2<u32>(min(i + 192u, many - 1u), 0u))] * select(0.0, 1.0, i + 192u < many);
        sum += a + b + c + d;
    }
    return sum;
}

// By how much the light on the known room changed, and by how many pixels that says so
@compute @workgroup_size(64)
fn light(@builtin(local_invocation_index) j: u32) {
    part[j] = all_tiles(j);
    let sum = gathered(j);
    if j == 0u {
        kept[LIGHT] = vec4<f32>(sum.xyz / max(sum.w, 1.0), sum.w);
    }
}

// How many pixels of each 8 x 8 are another room even in that light
@compute @workgroup_size(8, 8)
fn others(@builtin(global_invocation_id) id: vec3<u32>, @builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    var other = 0.0;
    if all(id.xy < frame.room_size) {
        let i = id.y * frame.room_size.x + id.x;
        if i % 7u == 0u {
            let d = off_room(id.xy, data[frame.work + 2u * N + i]);
            other = select(0.0, 1.0, d.w > 0.0 && apart(d.xyz, kept[LIGHT].xyz) > 14.0 / 255.0);
        }
    }
    part[j] = vec4<f32>(other, 0.0, 0.0, 0.0);
    other = gathered(j).x;
    if j == 0u {
        data[room_tile(group.xy)] = vec4<f32>(other, 0.0, 0.0, 0.0);
    }
}

// Whether it is still the same room
@compute @workgroup_size(64)
fn same_room(@builtin(local_invocation_index) j: u32) {
    part[j] = all_tiles(j);
    let other = gathered(j).x;
    if j == 0u {
        let off = kept[LIGHT];
        var told = vec4<f32>(off.xyz, 1.0);
        if off.w <= 0.05 * f32(frame.room_size.x * frame.room_size.y / 7u) {
            told = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        } else if other > 0.22 * off.w {
            told = vec4<f32>(0.0);
        }
        kept[LIGHT] = told;
    }
}

@compute @workgroup_size(8, 8)
fn learn(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= frame.room_size) {
        return;
    }
    let i = id.y * frame.room_size.x + id.x;
    let now = data[frame.work + 2u * N + i];
    let light = kept[LIGHT];
    let room = kept[ROOM + i];
    let times = room.w * light.w;
    let lit = room.xyz + light.xyz * 0.5;
    if now.w > 1.0 {
        kept[ROOM + i] = vec4<f32>(mix(lit, now.xyz, max(1.0 / (times + 1.0), 0.08)), min(times + 1.0, 60.0));
    } else {
        kept[ROOM + i] = vec4<f32>(lit, times);
    }
}

// What of the room's picture a cell shows, a quarter of it from each of four places
fn cell_now(at: vec2<i32>) -> vec3<f32> {
    let p = vec2<f32>(clamp(at, vec2<i32>(0), vec2<i32>(frame.cells) - 1));
    let by = vec2<f32>(frame.room_size) / vec2<f32>(frame.cells);
    let a = vec2<u32>((p + 0.25) * by);
    let b = vec2<u32>((p + 0.75) * by);
    let source = frame.work + 2u * N;
    let w = frame.room_size.x;
    return (data[source + a.y * w + a.x].xyz + data[source + a.y * w + b.x].xyz + data[source + b.y * w + a.x].xyz + data[source + b.y * w + b.x].xyz) / 4.0;
}

// Second_look's Stood: by how much each cell, with the five by five around it, is off what it was
@compute @workgroup_size(64)
fn stands(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let corner = vec2<i32>(group.xy * 8u) - 2;
    for (var i = j; i < 144u; i += 64u) {
        around[i] = vec4<f32>(cell_now(corner + vec2<i32>(i32(i % 12u), i32(i / 12u))), 0.0);
    }
    workgroupBarrier();
    let o = group.xy * 8u + vec2<u32>(j % 8u, j / 8u);
    if any(o >= frame.cells) {
        return;
    }
    var sum = vec3<f32>(0.0);
    for (var k = 0u; k < 25u; k++) {
        sum += around[(j / 8u + k / 5u) * 12u + j % 8u + k % 5u].xyz;
    }
    let i = o.y * frame.cells.x + o.x;
    data[frame.work + N + i] = vec4<f32>(sum / 25.0 - kept[STANDS + 1u + i].xyz, 0.0);
}

// How many cells are this far off, in quarters of a level from -32 to 32, for each of Y, U and V
var<workgroup> counted: array<atomic<u32>, 768>;

// By how much the light changed everywhere: the middle of every 13th cell
@compute @workgroup_size(64)
fn stand_light(@builtin(local_invocation_index) j: u32) {
    for (var i = j; i < 768u; i += 64u) {
        atomicStore(&counted[i], 0u);
    }
    workgroupBarrier();
    let all = frame.cells.x * frame.cells.y;
    for (var i = j * 13u; i < all; i += 832u) {
        let off = vec3<u32>(clamp(data[frame.work + N + i].xyz * 1020.0 + 128.0, vec3<f32>(0.0), vec3<f32>(255.0)));
        atomicAdd(&counted[off.x], 1u);
        atomicAdd(&counted[256u + off.y], 1u);
        atomicAdd(&counted[512u + off.z], 1u);
    }
    workgroupBarrier();
    if j < 3u {
        let half = (all + 12u) / 13u / 2u;
        var sum = 0u;
        var at = 0u;
        for (; at < 255u; at++) {
            sum += atomicLoad(&counted[j * 256u + at]);
            if sum > half {
                break;
            }
        }
        part[j] = vec4<f32>((f32(at) + 0.5 - 128.0) / 1020.0);
    }
    workgroupBarrier();
    if j == 0u {
        kept[STANDS] = vec4<f32>(part[0].x, part[1].x, part[2].x, kept[STANDS].w);
    }
}

fn cell_tile(group: vec2<u32>) -> u32 {
    return frame.work + 6u * N + group.y * ((frame.cells.x + 7u) / 8u) + group.x;
}

// Which cells moved, with those within two of them, and how many of every 8 x 8 did just now and since the second look
@compute @workgroup_size(64)
fn stirs(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let corner = vec2<i32>(group.xy * 8u) - 2;
    let light = kept[STANDS].xyz;
    for (var i = j; i < 144u; i += 64u) {
        let p = corner + vec2<i32>(i32(i % 12u), i32(i / 12u));
        var moved = 0.0;
        if all(p >= vec2<i32>(0)) && all(p < vec2<i32>(frame.cells)) && frame.follows != 0u {
            moved = select(0.0, 1.0, apart(data[frame.work + N + u32(p.y) * frame.cells.x + u32(p.x)].xyz, light) > 7.0 / 255.0);
        }
        around[i].x = moved;
    }
    workgroupBarrier();
    var word = vec4<f32>(0.0);
    let o = group.xy * 8u + vec2<u32>(j % 8u, j / 8u);
    if all(o < frame.cells) {
        var moved = 0.0;
        for (var k = 0u; k < 25u; k++) {
            moved = max(moved, around[(j / 8u + k / 5u) * 12u + j % 8u + k % 5u].x);
        }
        let i = o.y * frame.cells.x + o.x;
        let was = kept[STANDS + 1u + i];
        var at = select(was.w, frame.now, moved > 0.0);
        if frame.follows == 0u {
            at = -1.0 / 30.0;
        }
        kept[STANDS + 1u + i] = vec4<f32>(was.xyz + data[frame.work + N + i].xyz * select(frame.settles, 1.0, moved > 0.0 || frame.follows == 0u), at);
        word = vec4<f32>(select(0.0, 1.0, at > frame.now - 0.05), select(0.0, 1.0, at > frame.looked_at), 0.0, 0.0);
    }
    part[j] = word;
    word = gathered(j);
    if j == 0u {
        data[cell_tile(group.xy)] = word;
    }
}

// Whether nobody is there: once a second look says so, until something moves
@compute @workgroup_size(64)
fn nobody_there(@builtin(local_invocation_index) j: u32) {
    var word = vec4<f32>(0.0);
    for (var i = j; i < groups(frame.cells.x, frame.cells.y); i += 64u) {
        word += data[cell_tile(vec2<u32>(i, 0u))];
    }
    part[j] = word;
    word = gathered(j);
    if j == 0u {
        let still = word.xy < vec2<f32>(0.002 * f32(frame.cells.x * frame.cells.y));
        var nobody = kept[STANDS].w > 0.0;
        if frame.found != 0u {
            nobody = frame.found == 1u && still.y;
        }
        kept[STANDS].w = select(0.0, 1.0, nobody && still.x && frame.follows != 0u);
    }
}

// What the second look says of a place of the picture: 1 lets go of what is there, unless it moved since, and 2 where someone may be again
fn let_go(at: vec2<f32>) -> u32 {
    let cell = min(vec2<u32>(at * vec2<f32>(frame.cells)), frame.cells - 1u);
    let fine = min(vec2<u32>(at * vec2<f32>(frame.cells * 2u)), frame.cells * 2u - 1u);
    let i = fine.y * frame.cells.x * 2u + fine.x;
    let bits = u32(kept[STANDS + 1u + frame.cells.x * frame.cells.y + i / 32u][i / 8u % 4u]);
    let says = (bits >> (2u * (i % 8u))) & 3u;
    return select(says, 0u, says == 1u && kept[STANDS + 1u + cell.y * frame.cells.x + cell.x].w > frame.looked_at);
}

// There this picture is the room, or nothing is known of it any more
@compute @workgroup_size(8, 8)
fn let_go_room(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= frame.room_size) {
        return;
    }
    let says = let_go((vec2<f32>(id.xy) + 0.5) / vec2<f32>(frame.room_size));
    if says > 0u {
        let i = id.y * frame.room_size.x + id.x;
        kept[ROOM + i] = vec4<f32>(data[frame.work + 2u * N + i].xyz, select(0.0, 60.0, says == 1u));
    }
}

// And nobody was in the last answer the next picture goes by
@compute @workgroup_size(8, 8)
fn let_go_mask(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var gone = 0.0;
    for (var k = 0u; k < 4u; k++) {
        let at = (vec2<f32>(o) + 0.25 + 0.5 * vec2<f32>(vec2<u32>(k % 2u, k / 2u))) / vec2<f32>(frame.size);
        gone += select(0.0, 0.25, let_go(frame.piece.xy + at * frame.piece.zw) == 1u);
    }
    kept[frame.turn * N + here(o)].w *= 1.0 - gone;
}

// The mask with what is only half sure made one or the other: half sure is what lets a room shine through
fn decided(p: vec2<i32>) -> f32 {
    return smoothstep(0.3, 0.7, kept[frame.turn * N + here(p)].w);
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
// Its means across, in four pictures: guide and mask, mask times guide and itself, and the guide's products; then down, and the line they make
@compute @workgroup_size(64)
fn lines(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let corner = vec2<i32>(group.xy * 8u);
    let n = f32(2 * REACH + 1);
    for (var i = j; i < 128u; i += 64u) {
        let at = vec2<i32>(corner.x + i32(i % 8u), clamp(corner.y + i32(i / 8u) - REACH, 0, frame.size.y - 1));
        var a = vec4<f32>(0.0);
        var b = vec4<f32>(0.0);
        var c = vec4<f32>(0.0);
        var d = vec4<f32>(0.0);
        for (var x = -REACH; x <= REACH; x++) {
            let g = guide(at + vec2<i32>(x, 0));
            let m = mask(at + vec2<i32>(x, 0));
            a += vec4<f32>(g, m);
            b += vec4<f32>(g, m) * m;
            c += vec4<f32>(g.x * g, 0.0);
            d += vec4<f32>(g.y * g.y, g.y * g.z, g.z * g.z, 0.0);
        }
        around[i] = a / n;
        around[i + 128u] = b / n;
        around[i + 256u] = c / n;
        around[i + 384u] = d / n;
    }
    workgroupBarrier();
    let o = corner + vec2<i32>(i32(j % 8u), i32(j / 8u));
    if !inside(o) {
        return;
    }
    var a = vec4<f32>(0.0);
    var b = vec4<f32>(0.0);
    var c = vec4<f32>(0.0);
    var d = vec4<f32>(0.0);
    for (var y = 0u; y <= u32(2 * REACH); y++) {
        let at = j + y * 8u;
        a += around[at];
        b += around[at + 128u];
        c += around[at + 256u];
        d += around[at + 384u];
    }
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

// The lines' means across for 8 x 8 pixels and the rows line_at needs around them
fn lines_across(corner: vec2<i32>, j: u32) {
    for (var i = j; i < 128u; i += 64u) {
        let p = vec2<i32>(corner.x + i32(i % 8u), clamp(corner.y + i32(i / 8u) - REACH, 0, frame.size.y - 1));
        var line = vec4<f32>(0.0);
        var about = vec4<f32>(0.0);
        for (var x = -REACH; x <= REACH; x++) {
            let at = frame.work + 5u * N + here(p + vec2<i32>(x, 0));
            line += data[at];
            about += data[at + N];
        }
        around[i] = line / f32(2 * REACH + 1);
        around[i + 128u] = about / f32(2 * REACH + 1);
    }
}

// How much is left of the outline and the inside, which are sharp of their own, on the way to the plain soft mask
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

// The averaged line at pixel j of the 8 x 8, down after lines_across, and the mask around it
fn line_at(o: vec2<i32>, j: u32) -> Line {
    var line = vec4<f32>(0.0);
    var about = vec4<f32>(0.0);
    for (var y = 0u; y <= u32(2 * REACH); y++) {
        line += around[j + y * 8u];
        about += around[j + y * 8u + 128u];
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
@compute @workgroup_size(64)
fn put_right(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let corner = vec2<i32>(group.xy * 8u);
    lines_across(corner, j);
    workgroupBarrier();
    let o = corner + vec2<i32>(i32(j % 8u), i32(j / 8u));
    if !inside(o) {
        return;
    }
    let line = line_at(o, j);
    let said = clamp((dot(line.fitted.xyz, guide(o)) + line.fitted.w - 0.15) / 0.7, 0.0, 1.0);
    var m = mix(mask(o), said, smoothstep(0.1, 0.4, line.explained));
    if line.outer <= 0.05 {
        m = 0.0;
    } else if line.inner >= 0.95 {
        m = 1.0;
    }
    data[job.to_at + here(o)] = vec4<f32>(m, 0.0, 0.0, 0.0);
}

// Gives back what the picture's edges took of the first mask where there's person left on all four sides within 4: a highlight in the wall's colour, not room (person_cut's mended)
@compute @workgroup_size(8, 8)
fn mend(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if !inside(o) {
        return;
    }
    var sides = vec4<f32>(0.0);
    for (var by = 1; by <= 4; by++) {
        sides = max(sides, vec4<f32>(
            select(0.0, mask(o - vec2<i32>(by, 0)), o.x >= by),
            select(0.0, mask(o + vec2<i32>(by, 0)), o.x + by < frame.size.x),
            select(0.0, mask(o - vec2<i32>(0, by)), o.y >= by),
            select(0.0, mask(o + vec2<i32>(0, by)), o.y + by < frame.size.y)));
    }
    let left = min(min(sides.x, sides.y), min(sides.z, sides.w));
    data[job.to_at + here(o)] = vec4<f32>(max(mask(o), min(decided(o), left)), 0.0, 0.0, 0.0);
}

// What the composite draws the edge from: in the first layer the line, with the ramp and what it misses of the mask worked in, in the second how far it is to be trusted and the mask
@compute @workgroup_size(64)
fn lines_down(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let corner = vec2<i32>(group.xy * 8u);
    lines_across(corner, j);
    workgroupBarrier();
    let o = corner + vec2<i32>(i32(j % 8u), i32(j / 8u));
    if !inside(o) {
        return;
    }
    let found = line_at(o, j);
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
        m = mix(select(min(found.soft, 0.5), 1.0, found.soft >= 0.8), m, sharp);
    }
    textureStore(fit, o, 0, line);
    textureStore(fit, o, 1, vec4<f32>(trust, m, 0.0, 0.0));
}

// Colours that are plainly the wall's or the person's, multiplied by how plainly, with that in w: the small pictures the edge's own colours come from. And the mean of every block of four by four
@compute @workgroup_size(64)
fn beside(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let corner = vec2<i32>(group.xy * 8u);
    let o = corner + vec2<i32>(i32(j % 8u), i32(j / 8u));
    var wall = vec4<f32>(0.0);
    var person = vec4<f32>(0.0);
    if inside(o) {
        var inner = 1.0;
        var outer = 0.0;
        for (var k = 0; k < 9; k++) {
            let p = o + vec2<i32>(k % 3 - 1, k / 3 - 1);
            inner = min(inner, mask(p));
            outer = max(outer, data[frame.work + here(p)].x);
        }
        let own = vec4<f32>(kept[frame.turn * N + here(o)].xyz, 1.0);
        wall = own * max(1.0 - outer * 20.0, 0.0);
        person = own * max(inner * 20.0 - 19.0, 0.0);
        data[frame.work + N + here(o)] = wall;
        data[frame.work + 2u * N + here(o)] = person;
    }
    around[j] = wall;
    around[j + 64u] = person;
    workgroupBarrier();
    if j < 8u {
        let which = j / 4u;
        let q = vec2<u32>(j % 2u, j % 4u / 2u);
        var sum = vec4<f32>(0.0);
        for (var k = 0u; k < 16u; k++) {
            sum += around[which * 64u + (q.y * 4u + k / 4u) * 8u + q.x * 4u + k % 4u];
        }
        data[frame.work + (which + 3u) * N + here(corner / 4 + vec2<i32>(q))] = sum / 16.0;
    }
}

// Where in around the pictures carry works from start: beside's two, 12 a side, their blocks, 8 a side, and the means of those, 4 a side
const NEAR: u32 = 0u;
const BLOCKS: u32 = 288u;
const FAR: u32 = 416u;

fn carry_load(corner: vec2<i32>, j: u32) {
    for (var i = j; i < 288u; i += 64u) {
        let k = i % 144u;
        around[NEAR + i] = data[frame.work + (1u + i / 144u) * N + here(corner + vec2<i32>(i32(k % 12u), i32(k / 12u)) - 2)];
    }
    for (var i = j; i < 128u; i += 64u) {
        let k = i % 64u;
        let p = clamp(corner / 4 + vec2<i32>(i32(k % 8u), i32(k / 8u)) - 3, vec2<i32>(0), frame.size / 4 - 1);
        around[BLOCKS + i] = data[frame.work + (3u + i / 64u) * N + here(p)];
    }
}

// The mean of five by five of the blocks around each
fn carry_far(corner: vec2<i32>, j: u32) {
    if j < 32u {
        let k = j % 16u;
        let first = corner / 4 - 3;
        let p = clamp(corner / 4 + vec2<i32>(i32(k % 4u), i32(k / 4u)) - 1, vec2<i32>(0), frame.size / 4 - 1) - first;
        var sum = vec4<f32>(0.0);
        for (var t = 0; t < 25; t++) {
            let q = p + vec2<i32>(t % 5 - 2, t / 5 - 2);
            sum += around[BLOCKS + j / 16u * 64u + u32(q.y * 8 + q.x)];
        }
        around[FAR + j] = sum / 25.0;
    }
}

// person_cut's carried: the colour from the five by five around, where that has nothing from the blocks, and how far that got
fn carried(which: u32, o: vec2<i32>, corner: vec2<i32>) -> vec4<f32> {
    var near = vec4<f32>(0.0);
    let own = vec2<u32>(o - corner);
    for (var k = 0u; k < 25u; k++) {
        near += around[NEAR + which * 144u + (own.y + k / 5u) * 12u + own.x + k % 5u];
    }
    near /= 25.0;
    let at = (vec2<f32>(o) + 0.5) / 4.0 - 0.5;
    let f = fract(at);
    let p = vec2<u32>(vec2<i32>(floor(at)) - corner / 4 + 1);
    let far_at = FAR + which * 16u + p.y * 4u + p.x;
    let far = mix(mix(around[far_at], around[far_at + 1u], f.x), mix(around[far_at + 4u], around[far_at + 5u], f.x), f.y);
    let here_by = min(near.w * 8.0, 1.0);
    let there_by = (1.0 - here_by) * min(far.w * 8.0, 1.0);
    let all = here_by + there_by;
    return vec4<f32>((near.xyz * here_by / max(near.w, 1e-5) + far.xyz * there_by / max(far.w, 1e-5)) / max(all, 1e-3), all);
}

// The wall's colour carried in under the edge and the person's carried out over it, in the composite's third and fourth layer
@compute @workgroup_size(64)
fn carry(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) j: u32) {
    let corner = vec2<i32>(group.xy * 8u);
    carry_load(corner, j);
    workgroupBarrier();
    carry_far(corner, j);
    workgroupBarrier();
    let o = corner + vec2<i32>(i32(j % 8u), i32(j / 8u));
    if !inside(o) {
        return;
    }
    let wall = carried(0u, o, corner);
    var person = carried(1u, o, corner);
    let own = kept[frame.turn * N + here(o)].xyz;
    // Nobody sure anywhere near: the picture's own colour, which changes nothing
    person = vec4<f32>(select(person.xyz, own, person.w < 0.05), person.w);
    textureStore(fit, o, 2, wall);
    textureStore(fit, o, 3, person);
}

// How much of each pixel of the whole picture is room, for the blur
@compute @workgroup_size(8, 8)
fn whole_room(@builtin(global_invocation_id) id: vec3<u32>) {
    let o = vec2<i32>(id.xy);
    if any(o >= frame.whole) {
        return;
    }
    let at = ((vec2<f32>(o) + 0.5) / vec2<f32>(frame.whole) - frame.piece.xy) / frame.piece.zw;
    var person = 0.0;
    if all(at >= vec2<f32>(0.0)) && all(at < vec2<f32>(1.0)) {
        let q = clamp(at * vec2<f32>(frame.size) - 0.5, vec2<f32>(0.0), vec2<f32>(frame.size) - 1.0);
        let a = vec2<i32>(q);
        let top = mix(data[frame.work + here(a)].x, data[frame.work + here(a + vec2<i32>(1, 0))].x, fract(q.x));
        let below = mix(data[frame.work + here(a + vec2<i32>(0, 1))].x, data[frame.work + here(a + 1)].x, fract(q.x));
        person = mix(top, below, fract(q.y));
    }
    // A third of a person in a pixel is already too much for a blur of the room
    textureStore(room, o, vec4<f32>(max(1.0 - 3.0 * person, 0.0), 0.0, 0.0, 1.0));
}
