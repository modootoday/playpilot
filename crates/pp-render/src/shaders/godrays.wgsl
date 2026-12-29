struct PointLightData {
    pos_radius: vec4<f32>,
    color_intensity: vec4<f32>,
};

struct FrameUniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    light_vp_0: mat4x4<f32>,
    light_vp_1: mat4x4<f32>,
    camera_pos_time: vec4<f32>,
    sun_dir_intensity: vec4<f32>,
    sun_color_ambient: vec4<f32>,
    zenith_fog_density: vec4<f32>,
    horizon_fog_start: vec4<f32>,
    ground_fog_end: vec4<f32>,
    fog_color_falloff: vec4<f32>,
    shadow_params: vec4<f32>,
    counts_exposure: vec4<f32>,
    interactors: array<vec4<f32>, 4>,
    point_lights: array<PointLightData, 16>,
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    inv_proj: mat4x4<f32>,
    feature_params: vec4<f32>,
    render_params: vec4<f32>,
    sun_screen: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> frame: FrameUniforms;
@group(0) @binding(1)
var depth_tex: texture_depth_2d;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: VsOut;
    let p = pos[vid];
    out.clip_pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn interleaved_gradient_noise(pix: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pix, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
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
    let march_dir = select(vec2<f32>(0.0), to_sun / dist_uv, dist_uv > 1e-4);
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
