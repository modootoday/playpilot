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
var ssao_raw: texture_2d<f32>;
@group(0) @binding(2)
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

fn view_z_at(uv: vec2<f32>, dims: vec2<i32>) -> f32 {
    let clamped_uv = clamp(uv, vec2<f32>(0.0), vec2<f32>(0.99999));
    let coord = clamp(vec2<i32>(clamped_uv * vec2<f32>(dims)), vec2<i32>(0), dims - vec2<i32>(1));
    let depth = textureLoad(depth_tex, coord, 0);
    let ndc = vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    let vp = frame.inv_proj * ndc;
    return vp.z / max(vp.w, 1e-6);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    if (frame.feature_params.x < 0.5) {
        return vec4<f32>(1.0, 1.0, 1.0, 1.0);
    }

    let ao_dims = vec2<i32>(textureDimensions(ssao_raw));
    let depth_dims = vec2<i32>(textureDimensions(depth_tex));
    let center_coord = clamp(vec2<i32>(in.uv * vec2<f32>(ao_dims)), vec2<i32>(0), ao_dims - vec2<i32>(1));
    let center_ao = textureLoad(ssao_raw, center_coord, 0).r;
    let center_z = view_z_at(in.uv, depth_dims);
    let inv_ao = 1.0 / max(vec2<f32>(ao_dims), vec2<f32>(1.0));

    let z_sharpness = 2.6 / max(abs(center_z) * 0.14 + 0.35, 0.35);

    var sum = center_ao * 0.16;
    var wsum = 0.16;

    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            if (x == 0 && y == 0) {
                continue;
            }
            let sc = clamp(center_coord + vec2<i32>(x, y), vec2<i32>(0), ao_dims - vec2<i32>(1));
            let s_ao = textureLoad(ssao_raw, sc, 0).r;
            let s_uv = (vec2<f32>(sc) + vec2<f32>(0.5)) * inv_ao;
            let s_z = view_z_at(s_uv, depth_dims);
            let spatial = exp(-f32(x * x + y * y) * 0.22);
            let depth_w = exp(-abs(center_z - s_z) * z_sharpness);
            let w = spatial * depth_w;
            sum = sum + s_ao * w;
            wsum = wsum + w;
        }
    }

    let blurred = clamp(sum / max(wsum, 1e-5), 0.25, 1.0);
    return vec4<f32>(blurred, blurred, blurred, 1.0);
}
