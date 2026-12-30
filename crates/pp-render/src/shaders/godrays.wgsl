@group(0) @binding(1)
var depth_tex: texture_depth_2d;

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let enabled = frame.feature_params.y;
    let intensity = frame.render_params.z;
    let sun_vis = frame.sun_screen.z;
    if (enabled < 0.5 || intensity <= 0.001 || sun_vis <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }

    let dims = vec2<i32>(textureDimensions(depth_tex));
    let sun_uv = frame.sun_screen.xy;
    let to_sun = sun_uv - in.uv;
    let dist_uv = length(to_sun);
    let max_march = min(dist_uv, 0.78);
    let march_dir = to_sun / max(dist_uv, 1e-4);
    let step_uv = march_dir * (max_march / 16.0);

    // Subtle per-pixel jitter eliminates radial banding with 16 taps.
    let jitter = interleaved_gradient_noise(in.clip_pos.xy);
    var uv = in.uv + step_uv * jitter;
    var accum = 0.0;
    var decay_w = 1.0;

    for (var i = 0; i < 16; i = i + 1) {
        if (uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0) {
            let coord = clamp(vec2<i32>(uv * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
            let d = textureLoad(depth_tex, coord, 0);
            let sky_trans = select(0.0, 1.0, d >= 0.9999);
            accum = accum + sky_trans * decay_w;
        }
        uv = uv + step_uv;
        decay_w = decay_w * 0.915;
    }

    let normalized_shaft = accum / 10.5;
    let radial_falloff = exp(-dist_uv * 1.45);
    let shaft = normalized_shaft * radial_falloff * intensity * sun_vis;

    let sun_col = frame.sun_color_ambient.xyz;
    let horizon_col = frame.horizon_fog_start.xyz;
    let scatter_tint = mix(horizon_col, sun_col, 0.78) * vec3<f32>(1.08, 0.96, 0.76);
    let scatter = min(scatter_tint * shaft, vec3<f32>(1.8));
    return vec4<f32>(max(scatter, vec3<f32>(0.0)), 1.0);
}
