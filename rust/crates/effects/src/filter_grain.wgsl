// What the grain adds to a pixel of brightness y (goes after filter_finish.wgsl, and with GRAIN_ALONE of filters.rs is a shader of its own).

fn pcg(v: u32) -> u32 {
    let s = v * 747796405u + 2891336453u;
    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;
    return (w >> 22u) ^ w;
}

fn grain(y: f32, uv: vec2<f32>) -> f32 {
    let cell = max(floor(params.grain_size * frame.size.y / 1080.0 + 0.5), 1.0);
    let at = vec2<u32>(uv * frame.size / cell);
    let h = pcg(at.x + pcg(at.y + pcg(frame.number)));
    let a = f32(h) / 4294967296.0;
    let b = f32(pcg(h ^ 0x9E3779B9u)) / 4294967296.0;
    let tones = 0.25 + 0.75 * 4.0 * y * (1.0 - y);
    return (a + b - 1.0) * params.grain * 0.12 * tones;
}

