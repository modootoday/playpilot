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
    @builtin(vertex_index) vid: u32,
    @location(0) pos_size: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) params: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) softness: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    let corner = quad[in.vid];
    let to_cam = normalize(frame.camera_pos_time.xyz - in.pos_size.xyz);
    let ref_up = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(to_cam.y) > 0.99);
    let right = normalize(cross(ref_up, to_cam));
    let up = cross(to_cam, right);

    let rot = in.params.z;
    let sr = sin(rot);
    let cr = cos(rot);
    let rc = vec2<f32>(corner.x * cr - corner.y * sr, corner.x * sr + corner.y * cr);
    let wp = in.pos_size.xyz + (right * rc.x + up * rc.y) * in.pos_size.w;

    var out: VsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(wp, 1.0);
    out.uv = corner;
    out.color = in.color;
    out.softness = max(in.params.y, 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let r = length(in.uv);
    let alpha = pow(clamp(1.0 - r, 0.0, 1.0), in.softness) * in.color.a;
    if (alpha <= 0.002) {
        discard;
    }
    return vec4<f32>(in.color.rgb * alpha, alpha);
}
