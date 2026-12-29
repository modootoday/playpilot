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

fn load_depth_uv(uv: vec2<f32>, dims: vec2<i32>) -> f32 {
    let clamped_uv = clamp(uv, vec2<f32>(0.0), vec2<f32>(0.99999));
    let coord = clamp(vec2<i32>(clamped_uv * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
    return textureLoad(depth_tex, coord, 0);
}

fn reconstruct_view_pos(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let vp = frame.inv_proj * ndc;
    return vp.xyz / max(vp.w, 1e-6);
}

fn interleaved_gradient_noise(pix: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pix, vec2<f32>(0.06711056, 0.00583715))));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if (frame.feature_params.x < 0.5) {
        return vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }

    let dims = vec2<i32>(textureDimensions(depth_tex));
    let full_texel = 1.0 / max(vec2<f32>(dims), vec2<f32>(1.0));
    let d_c = load_depth_uv(in.uv, dims);
    if (d_c >= 0.9999) {
        return vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }

    let p_c = reconstruct_view_pos(in.uv, d_c);
    let d_l = load_depth_uv(in.uv - vec2<f32>(full_texel.x, 0.0), dims);
    let d_r = load_depth_uv(in.uv + vec2<f32>(full_texel.x, 0.0), dims);
    let d_u = load_depth_uv(in.uv - vec2<f32>(0.0, full_texel.y), dims);
    let d_d = load_depth_uv(in.uv + vec2<f32>(0.0, full_texel.y), dims);

    let p_l = reconstruct_view_pos(in.uv - vec2<f32>(full_texel.x, 0.0), d_l);
    let p_r = reconstruct_view_pos(in.uv + vec2<f32>(full_texel.x, 0.0), d_r);
    let p_u = reconstruct_view_pos(in.uv - vec2<f32>(0.0, full_texel.y), d_u);
    let p_d = reconstruct_view_pos(in.uv + vec2<f32>(0.0, full_texel.y), d_d);

    let dx_r = p_r - p_c;
    let dx_l = p_c - p_l;
    let dx = select(dx_l, dx_r, abs(dx_r.z) < abs(dx_l.z));
    let dy_d = p_d - p_c;
    let dy_u = p_c - p_u;
    let dy = select(dy_u, dy_d, abs(dy_d.z) < abs(dy_u.z));

    let n_raw = cross(dy, dx);
    let n_len = length(n_raw);
    let view_n = select(vec3<f32>(0.0, 0.0, 1.0), n_raw / n_len, n_len > 1e-6);

    // Build rotated tangent frame from interleaved gradient noise.
    let angle = interleaved_gradient_noise(in.clip_pos.xy) * 6.2831853;
    let rvec = vec3<f32>(cos(angle), sin(angle), 0.0);
    let tangent_raw = rvec - view_n * dot(rvec, view_n);
    let t_len = length(tangent_raw);
    let tangent = select(vec3<f32>(1.0, 0.0, 0.0), tangent_raw / t_len, t_len > 1e-5);
    let bitangent = cross(view_n, tangent);
    let tbn = mat3x3<f32>(tangent, bitangent, view_n);

    // 12-tap hemisphere kernel distributed from tight contact crevices to wider grounding.
    var kernel = array<vec3<f32>, 12>(
        vec3<f32>(0.092, 0.036, 0.140),
        vec3<f32>(-0.118, 0.088, 0.165),
        vec3<f32>(0.045, -0.175, 0.180),
        vec3<f32>(-0.185, -0.110, 0.240),
        vec3<f32>(0.265, 0.135, 0.260),
        vec3<f32>(-0.065, 0.310, 0.290),
        vec3<f32>(0.320, -0.215, 0.340),
        vec3<f32>(-0.370, 0.145, 0.360),
        vec3<f32>(0.115, 0.440, 0.420),
        vec3<f32>(-0.285, -0.415, 0.450),
        vec3<f32>(0.530, 0.080, 0.510),
        vec3<f32>(-0.490, 0.390, 0.560),
    );

    let view_dist = max(-p_c.z, 0.1);
    let radius = clamp(0.65 + view_dist * 0.018, 0.65, 1.55);
    let bias = 0.045 + view_dist * 0.0025;
    let dist_fade = 1.0 - smoothstep(42.0, 125.0, view_dist);

    var occlusion = 0.0;
    for (var i = 0; i < 12; i = i + 1) {
        let sample_dir = tbn * kernel[i];
        let sample_pos = p_c + sample_dir * radius;
        let offset = frame.proj * vec4<f32>(sample_pos, 1.0);
        if (offset.w <= 1e-5) {
            continue;
        }
        let s_ndc = offset.xy / offset.w;
        let s_uv = vec2<f32>(s_ndc.x * 0.5 + 0.5, 0.5 - s_ndc.y * 0.5);
        if (s_uv.x < 0.0 || s_uv.x > 1.0 || s_uv.y < 0.0 || s_uv.y > 1.0) {
            continue;
        }
        let s_depth = load_depth_uv(s_uv, dims);
        if (s_depth >= 0.9999) {
            continue;
        }
        let scene_pos = reconstruct_view_pos(s_uv, s_depth);
        let range_check = smoothstep(0.0, 1.0, radius / max(abs(p_c.z - scene_pos.z), 1e-4));
        if (scene_pos.z >= sample_pos.z + bias) {
            occlusion = occlusion + range_check;
        }
    }

    let raw_ao = 1.0 - (occlusion / 12.0) * dist_fade;
    let ao = clamp(raw_ao, 0.25, 1.0);
    return vec4<f32>(ao, ao, ao, 1.0);
}
