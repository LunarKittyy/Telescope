// Dehaze, after the dark channel prior: in a clear picture some colour of every small patch is close to black, so how bright the
// darkest colour of a patch is says how much haze lies over it. The air light is taken as nearly white, which is what a lamp, a window
// or a dirty lens does. The patch is a 5 x 5 grid of taps `gap` whole pixels apart (filters_cpu.rs::dehaze looks at the same pixels),
// worked out at half the size, a pass along each way.
// Haze adds light, and light adds up in linear values, so the camera's own (gamma encoded) values go to linear light, the haze comes
// out there and the result goes back.

struct Params {
    strength: f32,
}

const AIR: f32 = 0.92;
const MOST: f32 = 0.6;
const FLOOR: f32 = 0.25;
const GAMMA: f32 = 2.2;

fn gap() -> f32 {
    return max(1.0, floor(5.0 * frame.size.y / 1080.0 + 0.5));
}

// The darkest colour of five pixels across, kept apart for the even and the odd rows, which the taps down the picture alternate between
fn pass_0(at: vec2<i32>) -> vec4<f32> {
    var dark = vec2<f32>(1.0);
    for (var i = -2; i <= 2; i++) {
        let p = vec2<f32>(at * 2) + vec2<f32>(0.5 + f32(i) * gap(), 0.5);
        let a = sample(p / frame.size).rgb;
        let b = sample((p + vec2<f32>(0.0, 1.0)) / frame.size).rgb;
        dark = min(dark, vec2<f32>(min(a.r, min(a.g, a.b)), min(b.r, min(b.g, b.b))));
    }
    return vec4<f32>(dark, 0.0, 1.0);
}

// Of those the darkest of five down the picture
fn pass_1(at: vec2<i32>) -> vec4<f32> {
    var dark = 1.0;
    for (var j = -2; j <= 2; j++) {
        let row = clamp(at.y * 2 + j * i32(gap()), 0, i32(frame.size.y) - 1);
        let two = passed_0(vec2<i32>(at.x, row >> 1u));
        dark = min(dark, select(two.r, two.g, (row & 1) == 1));
    }
    return vec4<f32>(dark, 0.0, 0.0, 1.0);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    let c = sample(uv).rgb;
    let dark = passed_smooth_1(uv * frame.size * 0.5 / vec2<f32>(passed_size_1())).r / AIR;
    let t = max(1.0 - params.strength * MOST * pow(dark, GAMMA), FLOOR);
    let air = pow(AIR, GAMMA);
    let j = clamp((pow(c, vec3<f32>(GAMMA)) - air) / t + air, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(pow(j, vec3<f32>(1.0 / GAMMA)), 1.0);
}
