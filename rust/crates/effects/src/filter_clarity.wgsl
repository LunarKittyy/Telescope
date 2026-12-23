// Clarity: contrast in the mid-sized detail. The base is an edge-aware blur of the brightness (a grid of 9 x 9 taps, each counting less
// the further away it is and the more its brightness differs, so an edge isn't blurred across and gets no glowing outline), and what's
// left over is pushed up (or down, which softens) most in the mid-tones. The blur is made on a picture `gap` times smaller, a quarter of
// the radius, that keeps the dark and the bright side of every block apart. Each block gets the base for four brightnesses between its
// darkest and its brightest, and a pixel takes its own from between those.

struct Params {
    amount: f32,
    gap: f32,
}

const RANGE: f32 = 0.1;

// A block's pixels told as two brightnesses with the same mean, spread and lopsidedness: the two, the share of the brighter one, and how far
// the block's darkest and brightest pixels are past them
fn light(uv: vec2<f32>) -> f32 {
    return dot(sample(uv).rgb, vec3<f32>(0.299, 0.587, 0.114));
}

fn pass_0(at: vec2<i32>) -> telescope_soft {
    let start = vec2<f32>(at) * params.gap;
    let to = min(start + params.gap, frame.size);
    let n = clamp(vec2<i32>(ceil(to - start)), vec2<i32>(1), vec2<i32>(6));
    let step = (to - start) / vec2<f32>(n);
    let first = light((start + 0.5 * step) / frame.size);
    var low = first;
    var high = first;
    var sums = vec3<f32>(0.0);
    for (var j = 0; j < n.y; j++) {
        for (var i = 0; i < n.x; i++) {
            let y = light((start + (vec2<f32>(vec2<i32>(i, j)) + 0.5) * step) / frame.size);
            let d = y - first;
            sums += vec3<f32>(d, d * d, d * d * d);
            low = min(low, y);
            high = max(high, y);
        }
    }
    let moments = sums / f32(n.x * n.y);
    let spread = max(moments.y - moments.x * moments.x, 0.0);
    let lean = (moments.z - 3.0 * moments.x * moments.y + 2.0 * moments.x * moments.x * moments.x) / max(spread, 1e-7) * 0.5;
    let half = sqrt(lean * lean + spread);
    let mean = first + moments.x;
    let dark = max(mean + lean - half, low);
    let bright = min(mean + lean + half, high);
    let share = select(0.5, clamp((mean - dark) / max(bright - dark, 1e-6), 0.0, 1.0), bright - dark > 1e-4);
    return vec4<f32>(dark, bright, share, max(0.5 * (dark - low + high - bright), 0.0));
}

// A block's darkest brightness and how much brighter its brightest is
fn span(block: vec4<f32>) -> vec2<f32> {
    return vec2<f32>(block.x - block.w, block.y - block.x + 2.0 * block.w);
}

// How much a tap counts that is this far off in brightness: a bell curve, near enough
fn alike(d: vec4<f32>) -> vec4<f32> {
    let one = max(1.0 - d * d / (16.0 * RANGE * RANGE), vec4<f32>(0.0));
    let two = one * one;
    let four = two * two;
    return four * four;
}

// The base of a block for four brightnesses, from its darkest to its brightest. Every other tap in a circle does as well as all 81.
fn pass_1(at: vec2<i32>) -> telescope_soft {
    let own = span(passed_0(at));
    let y = own.x + own.y * vec4<f32>(0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0);
    var sum = vec4<f32>(0.0);
    var total = vec4<f32>(0.0);
    for (var j = -4; j <= 4; j++) {
        let across = exp(-f32(j * j) / 8.0);
        for (var i = abs(j) % 2 - 4; i <= 4; i += 2) {
            if i * i + j * j > 18 {
                continue;
            }
            let q = passed_0(at + vec2<i32>(i, j));
            let near = across * exp(-f32(i * i) / 8.0);
            let dark = near * (1.0 - q.z) * alike(q.x - y);
            let bright = near * q.z * alike(q.y - y);
            sum += dark * q.x + bright * q.y;
            total += dark + bright;
        }
    }
    return select(y, sum / max(total, vec4<f32>(1e-6)), total > vec4<f32>(1e-6));
}

// The base a block has for this brightness, and how much it counts: less when the block has no such brightness
fn base_at(at: vec2<i32>, y: f32, share: f32) -> vec2<f32> {
    let own = span(passed_0(at));
    let bases = passed_1(at);
    let p = clamp((y - own.x) / max(own.y, 0.001), 0.0, 1.0) * 3.0;
    let between = max(vec4<f32>(0.0), 1.0 - abs(p - vec4<f32>(0.0, 1.0, 2.0, 3.0)));
    let past = max(max(own.x - y, y - own.x - own.y), 0.0) / (0.25 * RANGE);
    let far = 1.0 / (1.0 + past * past);
    let weight = share * (far * far + 1e-6);
    return vec2<f32>(dot(bases, between) * weight, weight);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let c = sample(uv).rgb;
    let y = light(uv);
    let p = max(uv * frame.size / params.gap - 0.5, vec2<f32>(0.0));
    let i = vec2<i32>(p);
    let f = p - floor(p);
    let base = base_at(i, y, (1.0 - f.x) * (1.0 - f.y)) + base_at(i + vec2<i32>(1, 0), y, f.x * (1.0 - f.y))
        + base_at(i + vec2<i32>(0, 1), y, (1.0 - f.x) * f.y) + base_at(i + vec2<i32>(1, 1), y, f.x * f.y);
    let tones = 0.3 + 0.7 * 4.0 * y * (1.0 - y);
    return vec4<f32>(clamp(c + params.amount * (y - base.x / base.y) * tones, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
