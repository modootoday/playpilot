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

fn fbm_clouds(p: vec2<f32>) -> f32 {
    var acc = 0.0;
    var amp = 0.52;
    var freq = p;
    for (var i = 0; i < 4; i = i + 1) {
        acc = acc + amp * noise2(freq);
        freq = freq * 2.07 + vec2<f32>(1.7, 9.2);
        amp = amp * 0.48;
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

    // Mie forward scatter corona + crisp sun disc.
    let mu = max(dot(dir, sun_dir), 0.0);
    let mie_wide = pow(mu, 6.0) * 0.36;
    let mie_tight = pow(mu, 64.0) * 0.95;
    let sun_disc = smoothstep(0.9986, 0.9994, dot(dir, sun_dir)) * 8.0;
    sky = sky + sun_col * (mie_wide + mie_tight + sun_disc) * (0.28 + sun_int * 0.14);

    // Subtle twilight cloud wisps above the horizon.
    if (dir.y > 0.025) {
        let uv = dir.xz / (dir.y + 0.18) * 1.45 + vec2<f32>(time * 0.008, time * 0.003);
        let c = fbm_clouds(uv);
        let mask = smoothstep(0.46, 0.78, c) * smoothstep(0.025, 0.22, dir.y) * 0.45;
        let cloud_lit = mix(zenith * 1.8, sun_col * 0.95 + horizon * 0.55, pow(mu, 2.5) * 0.75 + 0.25);
        sky = mix(sky, cloud_lit, mask);
    }

    return vec4<f32>(max(sky, vec3<f32>(0.0)), 1.0);
}
