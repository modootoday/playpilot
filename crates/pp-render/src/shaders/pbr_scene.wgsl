const PI: f32 = 3.14159265359;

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
var shadow_map: texture_depth_2d_array;
@group(0) @binding(2)
var shadow_sampler: sampler_comparison;

@group(1) @binding(0)
var albedo_array: texture_2d_array<f32>;
@group(1) @binding(1)
var normal_array: texture_2d_array<f32>;
@group(1) @binding(2)
var orm_array: texture_2d_array<f32>;
@group(1) @binding(3)
var material_sampler: sampler;
@group(1) @binding(4)
var<storage, read> bone_matrices: array<mat4x4<f32>>;
@group(1) @binding(5)
var ssao_tex: texture_2d<f32>;
@group(1) @binding(6)
var ssao_sampler: sampler;

struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) uv_rm: vec4<f32>,
    @location(4) emissive_ao: vec4<f32>,
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
    @location(9) tint: vec4<f32>,
    @location(10) emissive_override: vec4<f32>,
    @location(11) mat_params: vec4<f32>,
};

struct SkinnedVsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) tangent: vec4<f32>,
    @location(3) uv: vec2<f32>,
    @location(4) color: vec4<f32>,
    @location(5) rm_mat_ao: vec4<f32>,
    @location(6) emissive: vec3<f32>,
    @location(7) weights: vec4<f32>,
    @location(8) joints: vec4<u32>,
    @location(9) model_0: vec4<f32>,
    @location(10) model_1: vec4<f32>,
    @location(11) model_2: vec4<f32>,
    @location(12) model_3: vec4<f32>,
    @location(13) tint: vec4<f32>,
    @location(14) emissive_boost: vec4<f32>,
    @location(15) mat_params: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) rough_metal_ao: vec3<f32>,
    @location(4) emissive: vec3<f32>,
    @location(5) uv_mat_kind: vec4<f32>,
    @location(6) world_tangent: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    let world_p = model * vec4<f32>(in.pos, 1.0);
    let normal_m = mat3x3<f32>(in.model_0.xyz, in.model_1.xyz, in.model_2.xyz);
    let raw_n = normal_m * in.normal;
    let n_len = length(raw_n);
    let world_n = select(vec3<f32>(0.0, 1.0, 0.0), raw_n / n_len, n_len > 1e-5);

    var out: VsOut;
    out.clip_pos = frame.view_proj * world_p;
    out.world_pos = world_p.xyz;
    out.world_normal = world_n;
    out.color = in.color * in.tint;
    out.rough_metal_ao = vec3<f32>(
        clamp(in.uv_rm.z, 0.04, 1.0),
        clamp(in.uv_rm.w, 0.0, 1.0),
        clamp(in.emissive_ao.w, 0.05, 1.0),
    );
    if (in.emissive_override.w > 0.5) {
        out.emissive = in.emissive_override.xyz;
    } else {
        out.emissive = in.emissive_ao.xyz;
    }
    out.uv_mat_kind = vec4<f32>(in.uv_rm.x, in.uv_rm.y, clamp(in.mat_params.x, 0.0, 5.0), 0.0);
    out.world_tangent = vec4<f32>(1.0, 0.0, 0.0, 1.0);
    return out;
}

@vertex
fn vs_skinned(in: SkinnedVsIn) -> VsOut {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    let bone_offset = u32(max(in.mat_params.y, 0.0));
    let bone_count = max(u32(max(in.mat_params.z, 0.0)), 1u);
    let buf_len = arrayLength(&bone_matrices);

    var skin_pos = vec4<f32>(0.0);
    var skin_nrm = vec3<f32>(0.0);
    var skin_tan = vec3<f32>(0.0);
    let w_sum = in.weights.x + in.weights.y + in.weights.z + in.weights.w;
    let inv_w = select(1.0, 1.0 / w_sum, w_sum > 1e-5);
    let norm_w = in.weights * inv_w;

    for (var i = 0u; i < 4u; i = i + 1u) {
        let w = norm_w[i];
        if (w <= 0.0001) {
            continue;
        }
        let local_j = min(in.joints[i], bone_count - 1u);
        let bone_idx = min(bone_offset + local_j, buf_len - 1u);
        let bm = bone_matrices[bone_idx];
        skin_pos = skin_pos + (bm * vec4<f32>(in.pos, 1.0)) * w;
        let bm3 = mat3x3<f32>(bm[0].xyz, bm[1].xyz, bm[2].xyz);
        skin_nrm = skin_nrm + (bm3 * in.normal) * w;
        skin_tan = skin_tan + (bm3 * in.tangent.xyz) * w;
    }

    let world_p = model * skin_pos;
    let normal_m = mat3x3<f32>(in.model_0.xyz, in.model_1.xyz, in.model_2.xyz);
    let raw_n = normal_m * skin_nrm;
    let n_len = length(raw_n);
    let world_n = select(vec3<f32>(0.0, 1.0, 0.0), raw_n / n_len, n_len > 1e-5);
    let raw_t = normal_m * skin_tan;
    let t_len = length(raw_t);
    let world_t = select(vec3<f32>(1.0, 0.0, 0.0), raw_t / t_len, t_len > 1e-5);

    var out: VsOut;
    out.clip_pos = frame.view_proj * world_p;
    out.world_pos = world_p.xyz;
    out.world_normal = world_n;
    out.color = in.color * in.tint;
    out.rough_metal_ao = vec3<f32>(
        clamp(in.rm_mat_ao.x, 0.04, 1.0),
        clamp(in.rm_mat_ao.y, 0.0, 1.0),
        clamp(in.rm_mat_ao.w, 0.05, 1.0),
    );
    if (in.emissive_boost.w > 1.5) {
        out.emissive = in.emissive + in.emissive_boost.xyz;
    } else if (in.emissive_boost.w > 0.5) {
        out.emissive = in.emissive_boost.xyz;
    } else {
        out.emissive = in.emissive;
    }
    let inst_mat = in.mat_params.x;
    let mat_id = clamp(select(in.rm_mat_ao.z, inst_mat, inst_mat > 0.5), 0.0, 5.0);
    out.uv_mat_kind = vec4<f32>(in.uv.x, in.uv.y, mat_id, 1.0);
    out.world_tangent = vec4<f32>(world_t, in.tangent.w);
    return out;
}

fn dist_ggx(ndh: f32, rough: f32) -> f32 {
    let a = rough * rough;
    let a2 = a * a;
    let d = ndh * ndh * (a2 - 1.0) + 1.0;
    return a2 / max(PI * d * d, 1e-5);
}

fn geom_schlick(ndv: f32, rough: f32) -> f32 {
    let r = rough + 1.0;
    let k = (r * r) * 0.125;
    return ndv / max(ndv * (1.0 - k) + k, 1e-5);
}

fn fresnel_schlick(cos_t: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_t, 0.0, 1.0), 5.0);
}

fn sample_cascade_pcf(world_pos: vec3<f32>, light_vp: mat4x4<f32>, layer: i32, bias: f32) -> f32 {
    let lp = light_vp * vec4<f32>(world_pos, 1.0);
    let proj = lp.xyz / max(lp.w, 1e-5);
    let uv = vec2<f32>(proj.x * 0.5 + 0.5, 0.5 - proj.y * 0.5);
    if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || proj.z < 0.0 || proj.z > 1.0) {
        return 1.0;
    }
    let texel = frame.shadow_params.z;
    var vis = 0.0;
    let depth = proj.z - bias;
    for (var y = -1; y <= 1; y = y + 1) {
        for (var x = -1; x <= 1; x = x + 1) {
            let off = vec2<f32>(f32(x), f32(y)) * texel;
            vis = vis + textureSampleCompareLevel(shadow_map, shadow_sampler, uv + off, layer, depth);
        }
    }
    return vis / 9.0;
}

fn eval_shadow(world_pos: vec3<f32>, n: vec3<f32>, l: vec3<f32>, cam_dist: f32) -> f32 {
    let ndl = max(dot(n, l), 0.0);
    let base_bias = frame.shadow_params.w;
    let slope_bias = base_bias * (1.2 + (1.0 - ndl) * 2.8);
    let normal_off = n * (0.11 * (1.0 - ndl * 0.45));
    let wp = world_pos + normal_off;

    let split0 = frame.shadow_params.x;
    let far1 = frame.shadow_params.y;
    let s0 = sample_cascade_pcf(wp, frame.light_vp_0, 0, slope_bias);
    if (cam_dist < split0 * 0.78) {
        return s0;
    }
    let s1 = sample_cascade_pcf(wp, frame.light_vp_1, 1, slope_bias * 2.4);
    let blend = smoothstep(split0 * 0.78, split0, cam_dist);
    let shadow = mix(s0, s1, blend);
    let fade = smoothstep(far1 * 0.85, far1, cam_dist);
    return mix(shadow, 1.0, fade);
}

fn eval_brdf(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, albedo: vec3<f32>, rough: f32, metal: f32, f0: vec3<f32>) -> vec3<f32> {
    let h_raw = v + l;
    let h = select(n, normalize(h_raw), dot(h_raw, h_raw) > 1e-8);
    let ndl = max(dot(n, l), 0.0);
    let ndv = max(dot(n, v), 1e-4);
    let ndh = max(dot(n, h), 0.0);
    let hdv = max(dot(h, v), 0.0);

    let ndf = dist_ggx(ndh, rough);
    let g = geom_schlick(ndv, rough) * geom_schlick(ndl, rough);
    let f = fresnel_schlick(hdv, f0);
    let spec = (ndf * g * f) / max(4.0 * ndv * ndl, 1e-4);
    let kd = (vec3<f32>(1.0) - f) * (1.0 - metal);
    let diff = kd * albedo / PI;
    return (diff + spec) * ndl;
}

fn hash31(p: vec3<f32>) -> f32 {
    let q = fract(p * 0.1031);
    let r = q + dot(q, q.yzx + 33.33);
    return fract((r.x + r.y) * r.z);
}

fn noise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);

    let n000 = hash31(i + vec3<f32>(0.0, 0.0, 0.0));
    let n100 = hash31(i + vec3<f32>(1.0, 0.0, 0.0));
    let n010 = hash31(i + vec3<f32>(0.0, 1.0, 0.0));
    let n110 = hash31(i + vec3<f32>(1.0, 1.0, 0.0));
    let n001 = hash31(i + vec3<f32>(0.0, 0.0, 1.0));
    let n101 = hash31(i + vec3<f32>(1.0, 0.0, 1.0));
    let n011 = hash31(i + vec3<f32>(0.0, 1.0, 1.0));
    let n111 = hash31(i + vec3<f32>(1.0, 1.0, 1.0));

    let nx00 = mix(n000, n100, u.x);
    let nx10 = mix(n010, n110, u.x);
    let nx01 = mix(n001, n101, u.x);
    let nx11 = mix(n011, n111, u.x);

    let nxy0 = mix(nx00, nx10, u.y);
    let nxy1 = mix(nx01, nx11, u.y);
    return mix(nxy0, nxy1, u.z);
}

fn fbm3(p: vec3<f32>) -> f32 {
    return noise3(p) * 0.65 + noise3(p * 2.13 + vec3<f32>(17.3, 9.2, 4.7)) * 0.35;
}

struct TriplanarSample {
    albedo: vec3<f32>,
    orm: vec3<f32>,
    normal_ws: vec3<f32>,
};

fn sample_triplanar_layer(
    world_pos: vec3<f32>,
    dpx: vec3<f32>,
    dpy: vec3<f32>,
    base_n: vec3<f32>,
    tri_w: vec3<f32>,
    scale: f32,
    layer: i32,
    normal_strength: f32,
) -> TriplanarSample {
    let uv_x = world_pos.zy * scale;
    let uv_y = world_pos.xz * scale;
    let uv_z = world_pos.xy * scale;
    let ddx_x = dpx.zy * scale;
    let ddy_x = dpy.zy * scale;
    let ddx_y = dpx.xz * scale;
    let ddy_y = dpy.xz * scale;
    let ddx_z = dpx.xy * scale;
    let ddy_z = dpy.xy * scale;

    let ax = textureSampleGrad(albedo_array, material_sampler, uv_x, layer, ddx_x, ddy_x).rgb;
    let ay = textureSampleGrad(albedo_array, material_sampler, uv_y, layer, ddx_y, ddy_y).rgb;
    let az = textureSampleGrad(albedo_array, material_sampler, uv_z, layer, ddx_z, ddy_z).rgb;
    let albedo = ax * tri_w.x + ay * tri_w.y + az * tri_w.z;

    let ox = textureSampleGrad(orm_array, material_sampler, uv_x, layer, ddx_x, ddy_x).rgb;
    let oy = textureSampleGrad(orm_array, material_sampler, uv_y, layer, ddx_y, ddy_y).rgb;
    let oz = textureSampleGrad(orm_array, material_sampler, uv_z, layer, ddx_z, ddy_z).rgb;
    let orm = ox * tri_w.x + oy * tri_w.y + oz * tri_w.z;

    // Whiteout-style world-space triplanar normal combination.
    var tx = textureSampleGrad(normal_array, material_sampler, uv_x, layer, ddx_x, ddy_x).rgb * 2.0 - vec3<f32>(1.0);
    var ty = textureSampleGrad(normal_array, material_sampler, uv_y, layer, ddx_y, ddy_y).rgb * 2.0 - vec3<f32>(1.0);
    var tz = textureSampleGrad(normal_array, material_sampler, uv_z, layer, ddx_z, ddy_z).rgb * 2.0 - vec3<f32>(1.0);
    tx = vec3<f32>(tx.xy * normal_strength, max(tx.z, 0.25));
    ty = vec3<f32>(ty.xy * normal_strength, max(ty.z, 0.25));
    tz = vec3<f32>(tz.xy * normal_strength, max(tz.z, 0.25));

    let nx = vec3<f32>(0.0, tx.y, tx.x) + base_n * vec3<f32>(tx.z, 1.0, 1.0);
    let ny = vec3<f32>(ty.x, 0.0, ty.y) + base_n * vec3<f32>(1.0, ty.z, 1.0);
    let nz = vec3<f32>(tz.x, tz.y, 0.0) + base_n * vec3<f32>(1.0, 1.0, tz.z);
    let n_sum = nx * tri_w.x + ny * tri_w.y + nz * tri_w.z;
    let n_len = length(n_sum);
    let normal_ws = select(base_n, n_sum / n_len, n_len > 1e-4);

    var out: TriplanarSample;
    out.albedo = albedo;
    out.orm = orm;
    out.normal_ws = normal_ws;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    // Hoist derivatives into uniform control flow for WebGPU/Tint textureSampleGrad compliance.
    let dpx = dpdx(in.world_pos);
    let dpy = dpdy(in.world_pos);
    let duvx = dpdx(in.uv_mat_kind.xy);
    let duvy = dpdy(in.uv_mat_kind.xy);

    let base_n = normalize(in.world_normal);
    let to_cam = frame.camera_pos_time.xyz - in.world_pos;
    let cam_dist = length(to_cam);
    let v = to_cam / max(cam_dist, 1e-5);
    let l_sun = normalize(frame.sun_dir_intensity.xyz);

    let enable_ssao = frame.feature_params.x > 0.5;
    let enable_normal_maps = frame.feature_params.z > 0.5;
    let ssao_strength = frame.feature_params.w;

    var albedo = max(in.color.rgb, vec3<f32>(0.0));
    var rough = in.rough_metal_ao.x;
    var metal = in.rough_metal_ao.y;
    var ao = mix(0.65, 1.0, clamp(in.rough_metal_ao.z, 0.0, 1.0));
    var n = base_n;

    // Sample mipmapped 6-layer PBR texture atlas and blend with vertex colors.
    let em_mag = dot(in.emissive, in.emissive);
    let mat_layer = i32(clamp(round(in.uv_mat_kind.z), 0.0, 5.0));
    let is_skinned = in.uv_mat_kind.w > 0.5;
    let slope = 1.0 - abs(base_n.y);
    // Keep default stone atlas off smooth glossy showcase props unless explicitly assigned.
    let static_stone_gate = select(
        (1.0 - smoothstep(0.45, 0.78, metal)) * smoothstep(0.40, 0.62, rough),
        1.0,
        is_skinned || mat_layer != 0,
    );
    let tex_mask = (1.0 - smoothstep(0.05, 0.40, em_mag)) * static_stone_gate;
    let use_triplanar = !is_skinned && (mat_layer == 1 || slope > 0.25);

    if (use_triplanar && tex_mask > 0.01) {
        var tri_w = pow(abs(base_n), vec3<f32>(4.0));
        tri_w = tri_w / max(tri_w.x + tri_w.y + tri_w.z, 1e-5);
        let tri_scale = select(0.24, 0.19, mat_layer == 1 || mat_layer == 2);
        let norm_str = select(0.0, 0.52, enable_normal_maps);

        let primary = sample_triplanar_layer(in.world_pos, dpx, dpy, base_n, tri_w, tri_scale, mat_layer, norm_str);
        var tri_albedo = primary.albedo;
        var tri_orm = primary.orm;
        var tri_n = primary.normal_ws;

        // Blend MossEarth (1) on flat tops with SlateCliff (2) on steep rock slopes.
        if (mat_layer == 1) {
            let cliff_blend = smoothstep(0.18, 0.42, slope);
            if (cliff_blend > 0.01) {
                let cliff = sample_triplanar_layer(in.world_pos, dpx, dpy, base_n, tri_w, 0.17, 2, select(0.0, 0.88, enable_normal_maps));
                tri_albedo = mix(tri_albedo, cliff.albedo, cliff_blend);
                tri_orm = mix(tri_orm, cliff.orm, cliff_blend);
                let tri_n_mix = mix(tri_n, cliff.normal_ws, cliff_blend);
                let tri_n_len = length(tri_n_mix);
                tri_n = select(base_n, tri_n_mix / max(tri_n_len, 1e-5), tri_n_len > 1e-5);
            }
        }

        let blend_amt = select(0.46, 0.62, mat_layer == 1 || mat_layer == 2) * tex_mask * (1.0 - smoothstep(65.0, 165.0, cam_dist));
        let detail_mul = mix(vec3<f32>(1.0), tri_albedo * 1.55, blend_amt);
        albedo = albedo * clamp(detail_mul, vec3<f32>(0.38), vec3<f32>(1.72));
        rough = clamp(mix(rough, tri_orm.g, blend_amt * 0.72), 0.06, 0.98);
        ao = ao * mix(1.0, tri_orm.r, 0.55 * blend_amt);
        if (enable_normal_maps) {
            let n_mix = mix(base_n, tri_n, blend_amt * 0.92);
            let n_mix_len = length(n_mix);
            n = select(base_n, n_mix / max(n_mix_len, 1e-5), n_mix_len > 1e-5);
        }
    } else if (tex_mask > 0.01) {
        let atlas_uv = select(in.world_pos.xz * 0.24, in.uv_mat_kind.xy * 1.6, is_skinned);
        let atlas_ddx = select(dpx.xz * 0.24, duvx * 1.6, is_skinned);
        let atlas_ddy = select(dpy.xz * 0.24, duvy * 1.6, is_skinned);
        let tex_albedo = textureSampleGrad(albedo_array, material_sampler, atlas_uv, mat_layer, atlas_ddx, atlas_ddy).rgb;
        let tex_normal_enc = textureSampleGrad(normal_array, material_sampler, atlas_uv, mat_layer, atlas_ddx, atlas_ddy).rgb;
        let tex_orm = textureSampleGrad(orm_array, material_sampler, atlas_uv, mat_layer, atlas_ddx, atlas_ddy).rgb;

        let blend_amt = select(0.36, 0.48, is_skinned) * tex_mask * (1.0 - smoothstep(55.0, 145.0, cam_dist));
        let detail_mul = mix(vec3<f32>(1.0), tex_albedo * 1.48, blend_amt);
        albedo = albedo * clamp(detail_mul, vec3<f32>(0.42), vec3<f32>(1.65));
        rough = clamp(mix(rough, tex_orm.g, blend_amt * 0.68), 0.06, 0.98);
        if (is_skinned) {
            metal = clamp(mix(metal, tex_orm.b, 0.26 * tex_mask), 0.0, 1.0);
        }
        ao = ao * mix(1.0, tex_orm.r, 0.48 * blend_amt);

        if (enable_normal_maps) {
            let ts_n = tex_normal_enc * 2.0 - vec3<f32>(1.0);
            if (is_skinned) {
                let t_ortho = in.world_tangent.xyz - base_n * dot(in.world_tangent.xyz, base_n);
                let t_len = length(t_ortho);
                let t_vec = select(vec3<f32>(1.0, 0.0, 0.0), t_ortho / t_len, t_len > 1e-4);
                let b_vec = cross(base_n, t_vec) * in.world_tangent.w;
                let mapped = normalize(t_vec * (ts_n.x * 0.72) + b_vec * (ts_n.y * 0.72) + base_n * max(ts_n.z, 0.22));
                let m_mix = mix(base_n, mapped, blend_amt * 0.92);
                let m_len = length(m_mix);
                n = select(base_n, m_mix / max(m_len, 1e-5), m_len > 1e-5);
            } else {
                let ref_t = select(vec3<f32>(1.0, 0.0, 0.0), vec3<f32>(0.0, 0.0, 1.0), abs(base_n.x) > 0.85);
                let t_vec = normalize(ref_t - base_n * dot(ref_t, base_n));
                let b_vec = cross(base_n, t_vec);
                let mapped = normalize(t_vec * (ts_n.x * 0.42) + b_vec * (ts_n.y * 0.42) + base_n * max(ts_n.z, 0.28));
                let m_mix = mix(base_n, mapped, blend_amt * 0.78);
                let m_len = length(m_mix);
                n = select(base_n, m_mix / max(m_len, 1e-5), m_len > 1e-5);
            }
        }
    }

    // Fast world-space procedural micro-detail on non-emissive dielectric stone, ash, and terrain.
    let detail_mask = clamp((1.0 - metal * 1.15) * (1.0 - smoothstep(0.02, 0.28, em_mag)), 0.0, 1.0)
        * (1.0 - smoothstep(42.0, 115.0, cam_dist));
    if (detail_mask > 0.01 && !is_skinned) {
        let p_macro = in.world_pos * 0.42;
        let p_micro = in.world_pos * 1.95;
        let n_macro = fbm3(p_macro);
        let n_micro = fbm3(p_micro);
        let combined = n_macro * 0.62 + n_micro * 0.38;

        // Subtle weathered variation + mossy undertone.
        let al_mod = 1.0 + (combined - 0.5) * 0.24 * detail_mask;
        let crevice = smoothstep(0.34, 0.14, n_micro) * 0.14 * detail_mask;
        let moss_hint = smoothstep(0.54, 0.78, n_macro) * smoothstep(0.35, 0.88, base_n.y) * 0.10 * detail_mask;
        albedo = albedo * (al_mod - crevice);
        albedo = mix(albedo, albedo * vec3<f32>(0.84, 1.05, 0.76), moss_hint);

        // Weathered roughness grit.
        rough = clamp(rough + (n_micro - 0.5) * 0.16 * detail_mask, 0.08, 0.98);

        // Finite-difference world-space normal perturbation gated by enable_normal_maps.
        if (enable_normal_maps) {
            let eps = 0.075;
            let dx = fbm3(p_micro + vec3<f32>(eps, 0.0, 0.0)) - n_micro;
            let dy = fbm3(p_micro + vec3<f32>(0.0, eps, 0.0)) - n_micro;
            let dz = fbm3(p_micro + vec3<f32>(0.0, 0.0, eps)) - n_micro;
            let grad = vec3<f32>(dx, dy, dz) / eps;
            let tangent_grad = grad - base_n * dot(grad, base_n);
            let bump_str = 0.10 * detail_mask * smoothstep(0.30, 0.85, rough);
            let n_raw = n - tangent_grad * bump_str;
            let n_len = length(n_raw);
            n = select(n, n_raw / n_len, n_len > 1e-4);
        }
    }

    let f0 = mix(vec3<f32>(0.04), albedo, metal);

    // Direct sun + 2-cascade PCF soft shadow (NOT darkened by SSAO!).
    let shadow = eval_shadow(in.world_pos, base_n, l_sun, cam_dist);
    let sun_rad = frame.sun_color_ambient.xyz * frame.sun_dir_intensity.w;
    var lo = eval_brdf(n, v, l_sun, albedo, rough, metal, f0) * sun_rad * shadow;

    // Dynamic point lights (up to 16, NOT darkened by SSAO!).
    let pl_count = i32(clamp(frame.counts_exposure.x, 0.0, 16.0));
    for (var i = 0; i < pl_count; i = i + 1) {
        let lp = frame.point_lights[i].pos_radius.xyz;
        let radius = max(frame.point_lights[i].pos_radius.w, 0.1);
        let lcol = frame.point_lights[i].color_intensity.xyz * frame.point_lights[i].color_intensity.w;
        let delta = lp - in.world_pos;
        let d2 = dot(delta, delta);
        let d = sqrt(max(d2, 1e-5));
        if (d < radius) {
            let ldir = delta / d;
            let falloff = pow(clamp(1.0 - (d / radius), 0.0, 1.0), 2.0);
            let atten = falloff / (1.0 + d2 * 0.20);
            lo = lo + eval_brdf(n, v, ldir, albedo, rough, metal, f0) * lcol * atten;
        }
    }

    // Half-res bilaterally-blurred SSAO applied ONLY to hemisphere/indirect ambient light.
    let screen_uv = clamp(in.clip_pos.xy / max(frame.render_params.xy, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
    let ssao_sample = textureSampleLevel(ssao_tex, ssao_sampler, screen_uv, 0.0).r;
    let ssao_factor = select(
        1.0,
        clamp(mix(1.0, ssao_sample, ssao_strength), 0.15, 1.0),
        enable_ssao,
    );
    let ambient_ao = ao * ssao_factor;

    // Hemisphere ambient (cool zenith / warm ground bounce) + metallic IBL approximation.
    let hemi = n.y * 0.5 + 0.5;
    let ground_lift = max(frame.ground_fog_end.xyz, vec3<f32>(0.08, 0.075, 0.10));
    let sky_lift = frame.zenith_fog_density.xyz * 1.9 + frame.horizon_fog_start.xyz * 0.90;
    let sky_amb = mix(ground_lift, sky_lift, hemi);
    let ambient_str = max(frame.sun_color_ambient.w, 0.28);
    let kd_amb = (1.0 - metal * 0.78);
    var ambient = albedo * sky_amb * ambient_str * ambient_ao * kd_amb * 1.55;

    let albedo_lum = dot(albedo, vec3<f32>(0.2126, 0.7152, 0.0722));
    // Oxide damping prevents low-albedo blackened steel from washing out to mirror-silver.
    let metal_oxide_atten = mix(1.0, clamp(albedo_lum * 3.8 + 0.14, 0.14, 1.0), metal);

    // Subtle cool sky bounce fill so fluted stone columns retain sculptural detail without bleaching dark metals.
    let fill_dir = normalize(vec3<f32>(0.35, 0.45, 0.82));
    let fill_ndl = max(dot(n, fill_dir), 0.0);
    let fill_col = mix(frame.zenith_fog_density.xyz * 1.55, frame.horizon_fog_start.xyz * 0.72, 0.35);
    ambient = ambient + eval_brdf(n, v, fill_dir, albedo, rough, metal, f0) * fill_col * ambient_str * 0.82 * fill_ndl * metal_oxide_atten * mix(0.35, 1.0, ssao_factor);

    // Specular environment reflection approximation — roughness- and oxide-attenuated to preserve obsidian armor.
    let r_vec = reflect(-v, n);
    let r_hemi = r_vec.y * 0.5 + 0.5;
    let smoothness = 1.0 - rough;
    let env_col = mix(ground_lift, mix(frame.horizon_fog_start.xyz * 0.76, frame.zenith_fog_density.xyz * 1.32, r_hemi), smoothstep(-0.2, 0.6, r_vec.y));
    let env_sun = pow(max(dot(r_vec, l_sun), 0.0), mix(48.0, 8.0, rough)) * sun_rad * 0.20 * smoothness * smoothness;
    let f_env_raw = f0 + (max(vec3<f32>(smoothness), f0) - f0) * pow(clamp(1.0 - max(dot(n, v), 0.0), 0.0, 1.0), 5.0);
    let f_env = f_env_raw * mix(vec3<f32>(1.0), clamp(albedo * 3.5 + vec3<f32>(0.16), vec3<f32>(0.16), vec3<f32>(1.0)), metal);
    ambient = ambient + (env_col * (0.42 + ambient_str * 0.66) + env_sun) * f_env * (smoothness * 0.62 + 0.04) * metal_oxide_atten * ao * mix(0.45, 1.0, ssao_factor);

    // Crisp grazing rim light tinted warm gold for obsidian-iron silhouette separation.
    let ndv_rim = clamp(dot(base_n, v), 0.08, 1.0);
    let rim = pow(clamp(1.0 - ndv_rim, 0.0, 1.0), 3.8);
    let rim_col = mix(frame.horizon_fog_start.xyz * 0.65, frame.sun_color_ambient.xyz, 0.68);
    let rim_strength = mix(0.16 + 0.14 * shadow, 0.22 + 0.18 * shadow, metal);
    let rim_light = rim_col * rim * rim_strength * (0.40 + 0.60 * hemi) * mix(1.0, clamp(albedo_lum * 3.0 + 0.45, 0.45, 1.0), metal);

    var color = lo + ambient + rim_light + in.emissive;

    // Exponential height fog + Mie aerial perspective.
    let fog_start = frame.horizon_fog_start.w;
    let fog_dist = max(cam_dist - fog_start, 0.0);
    let h_falloff = frame.fog_color_falloff.w;
    let h_factor = exp(-max(in.world_pos.y, 0.0) * h_falloff);
    let fog_amt = clamp(1.0 - exp(-fog_dist * frame.zenith_fog_density.w * (0.55 + 0.45 * h_factor)), 0.0, 0.92);
    let view_dir = -v;
    let mie = pow(max(dot(view_dir, l_sun), 0.0), 6.0);
    let fog_col = mix(frame.fog_color_falloff.xyz, frame.sun_color_ambient.xyz * 0.88, mie * 0.32);
    color = mix(color, fog_col, fog_amt);

    return vec4<f32>(max(color, vec3<f32>(0.0)), in.color.a);
}
