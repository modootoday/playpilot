// Three-cascade directional shadow lookup with a 5x5 tent PCF filter.

@group(0) @binding(1)
var shadow_map: texture_depth_2d_array;
@group(0) @binding(2)
var shadow_sampler: sampler_comparison;

// 5x5 tent filter resolved with nine bilinear comparison taps.
fn shadow_tent_5x5(uv: vec2<f32>, layer: i32, depth: f32) -> f32 {
    let inv_size = frame.cascade_splits.w;
    let texel_uv = uv / inv_size;
    let base_texel = floor(texel_uv + vec2<f32>(0.5));
    let st = texel_uv + vec2<f32>(0.5) - base_texel;
    let base = (base_texel - vec2<f32>(0.5)) * inv_size;

    let w0 = vec2<f32>(4.0) - 3.0 * st;
    let w1 = vec2<f32>(7.0);
    let w2 = vec2<f32>(1.0) + 3.0 * st;
    let o0 = ((vec2<f32>(3.0) - 2.0 * st) / w0 - vec2<f32>(2.0)) * inv_size;
    let o1 = ((vec2<f32>(3.0) + st) / w1) * inv_size;
    let o2 = (st / w2 + vec2<f32>(2.0)) * inv_size;
    var wx = vec3<f32>(w0.x, w1.x, w2.x);
    var wy = vec3<f32>(w0.y, w1.y, w2.y);
    var ox = vec3<f32>(o0.x, o1.x, o2.x);
    var oy = vec3<f32>(o0.y, o1.y, o2.y);

    var sum = 0.0;
    for (var y = 0; y < 3; y = y + 1) {
        for (var x = 0; x < 3; x = x + 1) {
            let tap = base + vec2<f32>(ox[x], oy[y]);
            sum = sum + wx[x] * wy[y] * textureSampleCompareLevel(shadow_map, shadow_sampler, tap, layer, depth);
        }
    }
    return sum / 144.0;
}

fn sample_cascade(world_pos: vec3<f32>, n: vec3<f32>, l: vec3<f32>, cascade: i32) -> f32 {
    // Offset the receiver by the filter footprint so bias scales with texel size, not scene units.
    let texel = frame.cascade_texels[cascade];
    let ndl = clamp(dot(n, l), 0.0, 1.0);
    let sin_theta = sqrt(1.0 - ndl * ndl);
    let receiver = world_pos + n * (texel * 2.6 * sin_theta) + l * (texel * 1.2);
    let lp = frame.light_vp[cascade] * vec4<f32>(receiver, 1.0);
    let uv = vec2<f32>(lp.x * 0.5 + 0.5, 0.5 - lp.y * 0.5);
    let margin = 3.0 * frame.cascade_splits.w;
    if (any(uv < vec2<f32>(margin)) || any(uv > vec2<f32>(1.0 - margin)) || lp.z > 1.0) {
        return 1.0;
    }
    return shadow_tent_5x5(uv, cascade, max(lp.z, 0.0));
}

// Sun visibility in `0..1`, cross-fading cascades over the last tenth of each split.
fn sun_visibility(world_pos: vec3<f32>, n: vec3<f32>, l: vec3<f32>) -> f32 {
    let view_depth = -(frame.view * vec4<f32>(world_pos, 1.0)).z;
    let splits = frame.cascade_splits.xyz;
    if (view_depth >= splits.z) {
        return 1.0;
    }
    var cascade = 2;
    if (view_depth < splits.x) {
        cascade = 0;
    } else if (view_depth < splits.y) {
        cascade = 1;
    }
    let far = splits[cascade];
    let near_vis = sample_cascade(world_pos, n, l, cascade);
    let blend = smoothstep(far * 0.90, far, view_depth);
    if (blend <= 0.0) {
        return near_vis;
    }
    var next_vis = 1.0;
    if (cascade < 2) {
        next_vis = sample_cascade(world_pos, n, l, cascade + 1);
    }
    return mix(near_vis, next_vis, blend);
}

// Single-tap sun visibility for participating media, where noise averages out along the ray.
fn sun_visibility_unfiltered(world_pos: vec3<f32>) -> f32 {
    let view_depth = -(frame.view * vec4<f32>(world_pos, 1.0)).z;
    let splits = frame.cascade_splits.xyz;
    if (view_depth >= splits.z) {
        return 1.0;
    }
    let cascade = select(select(2, 1, view_depth < splits.y), 0, view_depth < splits.x);
    let lp = frame.light_vp[cascade] * vec4<f32>(world_pos, 1.0);
    let uv = vec2<f32>(lp.x * 0.5 + 0.5, 0.5 - lp.y * 0.5);
    return textureSampleCompareLevel(shadow_map, shadow_sampler, uv, cascade, clamp(lp.z - 0.001, 0.0, 1.0));
}
