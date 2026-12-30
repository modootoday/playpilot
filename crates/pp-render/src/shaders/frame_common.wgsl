// Shared frame uniform block and helpers prepended to every scene-space shader.

const PI: f32 = 3.14159265359;

struct PointLightData {
    pos_radius: vec4<f32>,
    color_intensity: vec4<f32>,
};

struct FrameUniforms {
    view_proj: mat4x4<f32>,
    inv_view_proj: mat4x4<f32>,
    // One world-to-light matrix per shadow cascade.
    light_vp: array<mat4x4<f32>, 3>,
    view: mat4x4<f32>,
    proj: mat4x4<f32>,
    inv_proj: mat4x4<f32>,
    camera_pos_time: vec4<f32>,
    sun_dir_intensity: vec4<f32>,
    sun_color_ambient: vec4<f32>,
    zenith_fog_density: vec4<f32>,
    horizon_fog_start: vec4<f32>,
    ground_fog_end: vec4<f32>,
    fog_color_falloff: vec4<f32>,
    // xyz: view-space far depth per cascade, w: inverse shadow map resolution.
    cascade_splits: vec4<f32>,
    // xyz: world-space size of one shadow texel per cascade.
    cascade_texels: vec4<f32>,
    // x: point light count, y: interactor count, z: cloud coverage.
    counts: vec4<f32>,
    // x: SSAO, y: god-rays, z: normal maps, w: SSAO strength.
    feature_params: vec4<f32>,
    // xy: render resolution, z: god-ray intensity.
    render_params: vec4<f32>,
    // xy: sun UV, z: sun visibility.
    sun_screen: vec4<f32>,
    interactors: array<vec4<f32>, 4>,
    point_lights: array<PointLightData, 16>,
};

@group(0) @binding(0)
var<uniform> frame: FrameUniforms;

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn safe_normalize(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let len = length(v);
    return select(fallback, v / max(len, 1e-6), len > 1e-5);
}

fn interleaved_gradient_noise(pix: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(pix, vec2<f32>(0.06711056, 0.00583715))));
}

fn henyey_greenstein(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    let denom = max(1.0 + g2 - 2.0 * g * cos_theta, 1e-4);
    return (1.0 - g2) / (4.0 * PI * denom * sqrt(denom));
}

fn sun_direction() -> vec3<f32> {
    return safe_normalize(frame.sun_dir_intensity.xyz, vec3<f32>(0.0, 1.0, 0.0));
}

fn sun_radiance() -> vec3<f32> {
    return frame.sun_color_ambient.xyz * frame.sun_dir_intensity.w;
}

// Normalized world-space ray through a screen UV.
fn view_ray(uv: vec2<f32>) -> vec3<f32> {
    let far = frame.inv_view_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 1.0, 1.0);
    return normalize(far.xyz / far.w - frame.camera_pos_time.xyz);
}

// View-space distance in front of the camera for a depth buffer value.
fn linear_depth(depth: f32) -> f32 {
    return frame.proj[3][2] / min(depth + frame.proj[2][2], -1e-6);
}
