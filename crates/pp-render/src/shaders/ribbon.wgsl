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
};

@group(0) @binding(0)
var<uniform> frame: FrameUniforms;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(in.pos, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let u = clamp(in.uv.x, 0.0, 1.0);
    let v = clamp(in.uv.y, 0.0, 1.0);

    // Feathered cross-blade falloff with a radiant hot white-gold leading core.
    let edge_feather = smoothstep(0.0, 0.14, v) * smoothstep(1.0, 0.84, v);
    let core = pow(v, 3.0);
    let wispy = 0.86 + 0.14 * sin(u * 28.0 + v * 6.5);
    let alpha = clamp(in.color.a * edge_feather * wispy, 0.0, 1.0);
    if (alpha <= 0.002) {
        discard;
    }

    let white_gold = vec3<f32>(1.0, 0.93, 0.74);
    let hot_boost = white_gold * core * 1.15 * max(in.color.a, 0.18);
    let rgb = max(in.color.rgb * (0.82 + core * 0.42) + hot_boost, vec3<f32>(0.0));
    return vec4<f32>(rgb, alpha);
}
