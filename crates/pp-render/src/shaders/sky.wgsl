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

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) ndc: vec2<f32>,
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
    out.clip_pos = vec4<f32>(p, 1.0, 1.0);
    out.ndc = p;
    return out;
}

fn hash21(p: vec2<f32>) -> f32 {
    let q = fract(p * vec2<f32>(123.34, 456.21));
    let r = q + dot(q, q + 45.32);
    return fract(r.x * r.y);
}

fn noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash21(i), hash21(i + vec2<f32>(1.0, 0.0)), u.x),
        mix(hash21(i + vec2<f32>(0.0, 1.0)), hash21(i + vec2<f32>(1.0, 1.0)), u.x),
        u.y,
    );
}

fn fbm_clouds(p: vec2<f32>, octaves: i32) -> f32 {
    var acc = 0.0;
    var amp = 0.52;
    var freq = p;
    let rot = mat2x2<f32>(0.80, -0.60, 0.60, 0.80);
    for (var i = 0; i < octaves; i = i + 1) {
        acc = acc + amp * noise2(freq);
        freq = rot * freq * 2.07 + vec2<f32>(1.7, 9.2);
        amp = amp * 0.49;
    }
    return acc;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let far_w = frame.inv_view_proj * vec4<f32>(in.ndc.x, in.ndc.y, 1.0, 1.0);
    let far_pos = far_w.xyz / max(far_w.w, 1e-5);
    let dir = normalize(far_pos - frame.camera_pos_time.xyz);
    let sun_dir = normalize(frame.sun_dir_intensity.xyz);
    let time = frame.camera_pos_time.w;

    let zenith = frame.zenith_fog_density.xyz;
    let horizon = frame.horizon_fog_start.xyz;
    let ground = frame.ground_fog_end.xyz;
    let sun_col = frame.sun_color_ambient.xyz;
    let sun_int = frame.sun_dir_intensity.w;

    let h = clamp(dir.y, 0.0, 1.0);
    // Rayleigh-like zenith-to-horizon gradient.
    let grad = pow(h, 0.52);
    var sky = mix(horizon, zenith, grad);
    if (dir.y < 0.0) {
        let g = clamp(-dir.y * 4.0, 0.0, 1.0);
        sky = mix(horizon * 0.85, ground, g);
    }

    // Golden horizon haze band.
    let band = exp(-abs(dir.y) * 7.5);
    sky = sky + mix(horizon, sun_col, 0.45) * band * 0.42;

    // Mie forward scatter corona + crisp HDR sun disc.
    let mu = max(dot(dir, sun_dir), 0.0);
    let mie_wide = pow(mu, 6.0) * 0.36;
    let mie_tight = pow(mu, 64.0) * 0.95;
    let sun_disc = smoothstep(0.9986, 0.9994, dot(dir, sun_dir)) * 8.5;
    sky = sky + sun_col * (mie_wide + mie_tight + sun_disc) * (0.28 + sun_int * 0.14);

    // Layered animated volumetric twilight clouds backlit near the sun disc.
    if (dir.y > 0.015) {
        let horiz_fade = smoothstep(0.015, 0.24, dir.y);
        let plane_uv = dir.xz / (dir.y + 0.20);
        let sun_uv_dir = normalize(sun_dir.xz + vec2<f32>(1e-4, 0.0));

        // High-altitude wispy cirrus veil.
        let cirrus_uv = plane_uv * 2.6 + vec2<f32>(time * 0.0055, time * 0.0022);
        let cirrus_warp = vec2<f32>(
            fbm_clouds(cirrus_uv * 0.75, 3),
            fbm_clouds(cirrus_uv * 0.75 + vec2<f32>(5.2, 1.3), 3),
        ) - vec2<f32>(0.5);
        let cirrus_d = fbm_clouds(cirrus_uv + cirrus_warp * 0.65, 4);
        let cirrus_mask = smoothstep(0.46, 0.80, cirrus_d) * horiz_fade * 0.42;
        let cirrus_backlit = pow(mu, 4.0) * 1.15 + 0.28;
        let cirrus_col = mix(zenith * 1.65 + horizon * 0.42, sun_col * 1.45 + horizon * 0.55, clamp(cirrus_backlit, 0.0, 1.0));
        sky = mix(sky, cirrus_col, cirrus_mask);

        // Mid-altitude volumetric cloud banks with directional sun-offset self-shadowing.
        let bank_uv = plane_uv * 1.65 + vec2<f32>(time * 0.011, time * 0.0045);
        let warp = vec2<f32>(
            fbm_clouds(bank_uv * 0.95 + vec2<f32>(2.4, 7.1), 4),
            fbm_clouds(bank_uv * 0.95 + vec2<f32>(8.7, 3.3), 4),
        ) - vec2<f32>(0.5);
        let warped_uv = bank_uv + warp * 0.58;
        let density = fbm_clouds(warped_uv, 5);
        let shadow_sample = fbm_clouds(warped_uv + sun_uv_dir * 0.16, 4);
        let self_lit = clamp(1.0 - max(shadow_sample - density, 0.0) * 4.2, 0.14, 1.0);

        let cloud_alpha = smoothstep(0.44, 0.78, density) * horiz_fade * 0.74;
        let edge_glow = smoothstep(0.40, 0.56, density) * (1.0 - smoothstep(0.58, 0.86, density));
        let silver_lining = (pow(mu, 7.0) * 1.75 + pow(mu, 2.0) * 0.62) * (0.35 + edge_glow * 1.45);

        let dark_base = zenith * 0.58 + ground * 0.28;
        let warm_mid = mix(horizon * 1.08, sun_col * 0.92, 0.42);
        var cloud_col = mix(dark_base, warm_mid, self_lit * 0.78);
        cloud_col = cloud_col + sun_col * silver_lining * (0.45 + sun_int * 0.14);
        sky = mix(sky, cloud_col, cloud_alpha);
    }

    return vec4<f32>(max(sky, vec3<f32>(0.0)), 1.0);
}
