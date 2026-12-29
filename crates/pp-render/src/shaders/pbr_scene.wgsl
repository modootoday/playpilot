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
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
    @location(9) tint: vec4<f32>,
    @location(10) emissive_override: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) rough_metal_ao: vec3<f32>,
    @location(4) emissive: vec3<f32>,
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

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let base_n = normalize(in.world_normal);
    let to_cam = frame.camera_pos_time.xyz - in.world_pos;
    let cam_dist = length(to_cam);
    let v = to_cam / max(cam_dist, 1e-5);
    let l_sun = normalize(frame.sun_dir_intensity.xyz);

    var albedo = max(in.color.rgb, vec3<f32>(0.0));
    var rough = in.rough_metal_ao.x;
    let metal = in.rough_metal_ao.y;
    let ao = mix(0.65, 1.0, clamp(in.rough_metal_ao.z, 0.0, 1.0));
    var n = base_n;

    // Fast world-space procedural micro-detail on non-emissive dielectric stone, ash, and terrain.
    let em_mag = dot(in.emissive, in.emissive);
    let detail_mask = clamp((1.0 - metal * 1.15) * (1.0 - smoothstep(0.02, 0.28, em_mag)), 0.0, 1.0)
        * (1.0 - smoothstep(42.0, 115.0, cam_dist));
    if (detail_mask > 0.01) {
        let p_macro = in.world_pos * 0.42;
        let p_micro = in.world_pos * 1.95;
        let n_macro = fbm3(p_macro);
        let n_micro = fbm3(p_micro);
        let combined = n_macro * 0.62 + n_micro * 0.38;

        // ±18% albedo variation + subtle weathered crevice darkening & mossy undertone.
        let al_mod = 1.0 + (combined - 0.5) * 0.36 * detail_mask;
        let crevice = smoothstep(0.34, 0.14, n_micro) * 0.18 * detail_mask;
        let moss_hint = smoothstep(0.54, 0.78, n_macro) * smoothstep(0.35, 0.88, base_n.y) * 0.12 * detail_mask;
        albedo = albedo * (al_mod - crevice);
        albedo = mix(albedo, albedo * vec3<f32>(0.84, 1.05, 0.76), moss_hint);

        // ±0.10 weathered roughness grit.
        rough = clamp(rough + (n_micro - 0.5) * 0.22 * detail_mask, 0.08, 0.98);

        // Finite-difference world-space normal perturbation for tactile stone/earth relief.
        let eps = 0.075;
        let dx = fbm3(p_micro + vec3<f32>(eps, 0.0, 0.0)) - n_micro;
        let dy = fbm3(p_micro + vec3<f32>(0.0, eps, 0.0)) - n_micro;
        let dz = fbm3(p_micro + vec3<f32>(0.0, 0.0, eps)) - n_micro;
        let grad = vec3<f32>(dx, dy, dz) / eps;
        let tangent_grad = grad - base_n * dot(grad, base_n);
        let bump_str = 0.14 * detail_mask * smoothstep(0.30, 0.85, rough);
        let n_raw = base_n - tangent_grad * bump_str;
        let n_len = length(n_raw);
        n = select(base_n, n_raw / n_len, n_len > 1e-4);
    }

    let f0 = mix(vec3<f32>(0.04), albedo, metal);

    // Directional sun + 2-cascade PCF soft shadow.
    let shadow = eval_shadow(in.world_pos, base_n, l_sun, cam_dist);
    let sun_rad = frame.sun_color_ambient.xyz * frame.sun_dir_intensity.w;
    var lo = eval_brdf(n, v, l_sun, albedo, rough, metal, f0) * sun_rad * shadow;

    // Dynamic point lights (up to 16).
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

    // Hemisphere ambient (cool zenith / warm ground bounce) + metallic IBL approximation.
    let hemi = n.y * 0.5 + 0.5;
    let ground_lift = max(frame.ground_fog_end.xyz, vec3<f32>(0.08, 0.075, 0.10));
    let sky_lift = frame.zenith_fog_density.xyz * 1.9 + frame.horizon_fog_start.xyz * 0.90;
    let sky_amb = mix(ground_lift, sky_lift, hemi);
    let ambient_str = max(frame.sun_color_ambient.w, 0.28);
    let kd_amb = (1.0 - metal * 0.78);
    var ambient = albedo * sky_amb * ambient_str * ao * kd_amb * 1.55;

    // Subtle cool sky bounce fill so fluted stone columns retain sculptural detail without harsh stripes.
    let fill_dir = normalize(vec3<f32>(0.35, 0.45, 0.82));
    let fill_ndl = max(dot(n, fill_dir), 0.0);
    let fill_col = mix(frame.zenith_fog_density.xyz * 2.2, frame.horizon_fog_start.xyz * 1.0, 0.40);
    ambient = ambient + eval_brdf(n, v, fill_dir, albedo, rough, metal, f0) * fill_col * ambient_str * 1.15 * fill_ndl;

    // Specular environment reflection approximation — strongly gated by smoothness to avoid floor glare.
    let r_vec = reflect(-v, n);
    let r_hemi = r_vec.y * 0.5 + 0.5;
    let smoothness = 1.0 - rough;
    let env_col = mix(ground_lift, mix(frame.horizon_fog_start.xyz, frame.zenith_fog_density.xyz * 2.1, r_hemi), smoothstep(-0.2, 0.6, r_vec.y));
    let env_sun = pow(max(dot(r_vec, l_sun), 0.0), mix(36.0, 5.0, rough)) * sun_rad * 0.34 * smoothness * smoothness;
    let f_env = fresnel_schlick(max(dot(n, v), 0.0), f0);
    ambient = ambient + (env_col * (0.62 + ambient_str * 1.0) + env_sun) * f_env * (smoothness * 0.78 + 0.06) * ao;

    // Soft grazing rim light for silhouette separation (clamped so pillars avoid dark vertical banding).
    let ndv_rim = clamp(dot(base_n, v), 0.08, 1.0);
    let rim = pow(clamp(1.0 - ndv_rim, 0.0, 1.0), 3.4);
    let rim_col = mix(frame.horizon_fog_start.xyz, frame.sun_color_ambient.xyz, 0.42);
    let rim_light = rim_col * rim * (0.16 + 0.14 * shadow) * (0.45 + 0.55 * hemi);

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
