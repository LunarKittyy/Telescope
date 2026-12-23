// Desk mode's Black and white cleanup, as sheet.rs's black_and_white does it (desk_warp.wgsl comes first): each pixel against the mean of
// the block around it, which follows the light across the sheet. The mean is worked out at an eighth of the size.

fn grey_of(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.299, 0.587, 0.114));
}

fn pass_0(at: vec2<i32>) -> telescope_soft {
    return vec4<f32>(grey_of(shrunk_at(at)), 0.0, 0.0, 1.0);
}

// Half the block in small pixels, less what shrinking and stretching spread it already
fn reach(whole: f32, small: f32) -> f32 {
    let wide = params.block * small / whole;
    return 0.5 * sqrt(max(wide * wide - 3.0, 1.0));
}

fn pass_1(at: vec2<i32>) -> telescope_soft {
    let far = reach(params.rect.w, params.small.y);
    let n = i32(ceil(far));
    var sum = 0.0;
    for (var j = -n; j <= n; j++) {
        sum += passed_0(at + vec2<i32>(0, j)).r * clamp(far + 0.5 - f32(abs(j)), 0.0, 1.0);
    }
    return vec4<f32>(sum / (2.0 * far), 0.0, 0.0, 1.0);
}

fn pass_2(at: vec2<i32>) -> telescope_soft {
    let far = reach(params.rect.z, params.small.x);
    let n = i32(ceil(far));
    var sum = 0.0;
    for (var i = -n; i <= n; i++) {
        sum += passed_1(at + vec2<i32>(i, 0)).r * clamp(far + 0.5 - f32(abs(i)), 0.0, 1.0);
    }
    return vec4<f32>(sum / (2.0 * far), 0.0, 0.0, 1.0);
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
    let mean = passed_smooth_2((p.xy + 0.5) / params.rect.zw).r;
    return vec4<f32>(vec3<f32>(select(0.0, 1.0, grey_of(warp_at(p.xy)) > mean - 12.0 / 255.0)), 1.0);
}
