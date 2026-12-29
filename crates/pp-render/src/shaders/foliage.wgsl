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
@group(0) @binding(1)
var shadow_map: texture_depth_2d_array;
@group(0) @binding(2)
var shadow_sampler: sampler_comparison;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) uv_rm: vec4<f32>,
    @location(4) emissive_ao: vec4<f32>,
    @location(5) inst_pos_scale: vec4<f32>,
    @location(6) inst_rot_phase: vec4<f32>,
    @location(7) inst_color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) height_t: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let yaw = in.inst_rot_phase.x;
    let h_mul = in.inst_rot_phase.y;
    let phase = in.inst_rot_phase.z;
    let stiff = max(in.inst_rot_phase.w, 0.2);
    let sc = in.inst_pos_scale.w;
    let sy = sin(yaw);
    let cy = cos(yaw);

    let local = vec3<f32>(in.pos.x * sc, in.pos.y * sc * h_mul, in.pos.z * sc);
    let rot_p = vec3<f32>(local.x * cy - local.z * sy, local.y, local.x * sy + local.z * cy);
    var wp = in.inst_pos_scale.xyz + rot_p;

    let ht = clamp(in.uv_rm.y, 0.0, 1.0);
    let bend = ht * ht;
    let t = frame.camera_pos_time.w;

    // Multi-frequency wind sway.
    let gust = sin(t * 1.45 + wp.x * 0.16 + wp.z * 0.13 + phase) * 0.55
             + sin(t * 3.10 + wp.x * 0.42 - wp.z * 0.35 + phase * 1.7) * 0.25;
    wp.x = wp.x + (gust * 0.20 + 0.05) * bend / stiff;
    wp.z = wp.z + gust * 0.11 * bend / stiff;
    wp.y = wp.y - abs(gust) * 0.03 * bend;

    // Radial push bend away from up to 4 dynamic interactors.
    let icount = i32(clamp(frame.counts_exposure.y, 0.0, 4.0));
    for (var i = 0; i < icount; i = i + 1) {
        let ip = frame.interactors[i].xyz;
        let rad = max(frame.interactors[i].w, 0.2);
        let diff = wp.xz - ip.xz;
        let d = length(diff);
        if (d < rad && d > 1e-4) {
            let push = (1.0 - d / rad);
            let dir = diff / d;
            wp.x = wp.x + dir.x * push * 0.65 * bend;
            wp.z = wp.z + dir.y * push * 0.65 * bend;
            wp.y = wp.y - push * 0.28 * bend;
        }
    }

    let rn = vec3<f32>(in.normal.x * cy - in.normal.z * sy, in.normal.y, in.normal.x * sy + in.normal.z * cy);

    var out: VsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(wp, 1.0);
    out.world_pos = wp;
    out.world_normal = normalize(mix(rn, vec3<f32>(0.0, 1.0, 0.0), 0.45));
    out.color = in.color.rgb * in.inst_color.rgb * (0.85 + ht * in.inst_color.a);
    out.height_t = ht;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    let to_cam = frame.camera_pos_time.xyz - in.world_pos;
    let cam_dist = length(to_cam);
    let v = to_cam / max(cam_dist, 1e-5);
    let l = normalize(frame.sun_dir_intensity.xyz);
    let sun_rad = frame.sun_color_ambient.xyz * frame.sun_dir_intensity.w;

    // Shadow receive (single tight/wide blend).
    let lp0 = frame.light_vp_0 * vec4<f32>(in.world_pos, 1.0);
    let p0 = lp0.xyz / max(lp0.w, 1e-5);
    let uv0 = vec2<f32>(p0.x * 0.5 + 0.5, 0.5 - p0.y * 0.5);
    var shadow = 1.0;
    if (cam_dist < frame.shadow_params.x && uv0.x > 0.0 && uv0.x < 1.0 && uv0.y > 0.0 && uv0.y < 1.0) {
        shadow = textureSampleCompareLevel(shadow_map, shadow_sampler, uv0, 0, p0.z - frame.shadow_params.w * 2.0);
    }

    // Subsurface backlit translucency.
    let wrap_ndl = clamp((dot(n, l) + 0.45) / 1.45, 0.0, 1.0);
    let backlit = pow(clamp(dot(-v, l), 0.0, 1.0), 3.0) * in.height_t * 0.72;
    let base_ao = mix(0.42, 1.0, in.height_t);
    let amb = (frame.zenith_fog_density.xyz + frame.horizon_fog_start.xyz * 0.65) * frame.sun_color_ambient.w * base_ao;
    var color = in.color * (amb + sun_rad * (wrap_ndl * 0.72 + backlit) * mix(0.42, 1.0, shadow));

    // Distance height fog.
    let fog_dist = max(cam_dist - frame.horizon_fog_start.w, 0.0);
    let fog_amt = clamp(1.0 - exp(-fog_dist * frame.zenith_fog_density.w), 0.0, 0.90);
    color = mix(color, frame.fog_color_falloff.xyz, fog_amt);

    return vec4<f32>(max(color, vec3<f32>(0.0)), 1.0);
}
