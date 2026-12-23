// Desk mode's Contrast cleanup, as sheet.rs's whiten does it (desk_warp.wgsl comes first): the light on the paper is worked out at an
// eighth of the size, with the ink taken out by a 5 x 5 ellipse's max and what's left blurred, and divided out of the sheet.

// What paper comes out as, so the ink stays dark
const PAPER: f32 = 0.92;

fn pass_0(at: vec2<i32>) -> telescope_soft {
    return vec4<f32>(shrunk_at(at), 1.0);
}

fn pass_1(at: vec2<i32>) -> telescope_soft {
    var most = vec3<f32>(0.0);
    for (var dy = -2; dy <= 2; dy++) {
        for (var dx = -2; dx <= 2; dx++) {
            if abs(dy) < 2 || dx == 0 {
                most = max(most, passed_0(at + vec2<i32>(dx, dy)).rgb);
            }
        }
    }
    return vec4<f32>(most, 1.0);
}

// A Gaussian of sigma 2 along one axis: seven taps between pixels stand for thirteen
fn pass_2(at: vec2<i32>) -> telescope_soft {
    let uv = (vec2<f32>(at) + 0.5) / params.small;
    let px = vec2<f32>(0.0, 1.0 / params.small.y);
    var sum = passed_smooth_1(uv).rgb * 0.19968;
    sum += (passed_smooth_1(uv - 1.40732 * px).rgb + passed_smooth_1(uv + 1.40732 * px).rgb) * 0.29733;
    sum += (passed_smooth_1(uv - 3.29412 * px).rgb + passed_smooth_1(uv + 3.29412 * px).rgb) * 0.09185;
    sum += (passed_smooth_1(uv - 5.2018 * px).rgb + passed_smooth_1(uv + 5.2018 * px).rgb) * 0.01098;
    return vec4<f32>(sum, 1.0);
}

fn pass_3(at: vec2<i32>) -> telescope_soft {
    let uv = (vec2<f32>(at) + 0.5) / params.small;
    let px = vec2<f32>(1.0 / params.small.x, 0.0);
    var sum = passed_smooth_2(uv).rgb * 0.19968;
    sum += (passed_smooth_2(uv - 1.40732 * px).rgb + passed_smooth_2(uv + 1.40732 * px).rgb) * 0.29733;
    sum += (passed_smooth_2(uv - 3.29412 * px).rgb + passed_smooth_2(uv + 3.29412 * px).rgb) * 0.09185;
    sum += (passed_smooth_2(uv - 5.2018 * px).rgb + passed_smooth_2(uv + 5.2018 * px).rgb) * 0.01098;
    return vec4<f32>(sum, 1.0);
}

fn effect(uv: vec2<f32>) -> vec4<f32> {
    if params.untouched > 0.5 {
        return sample(uv);
    }
    let p = sheet_pixel(uv);
    // Paper around a sheet that keeps its shape
    if p.z == 0.0 {
        return vec4<f32>(1.0);
    }
    let paper = passed_smooth_3((p.xy + 0.5) / params.rect.zw).rgb;
    return vec4<f32>(min(warp_at(p.xy) * PAPER / max(paper, vec3<f32>(1.0 / 255.0)), vec3<f32>(1.0)), 1.0);
}
