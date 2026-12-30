@group(1) @binding(0)
var<storage, read> bone_matrices: array<mat4x4<f32>>;

// Must match the forward pass transform bit for bit so early-Z rejects nothing visible.
struct DepthOut {
    @builtin(position) @invariant clip_pos: vec4<f32>,
};

@vertex
fn vs_static(
    @location(0) pos: vec3<f32>,
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
) -> DepthOut {
    let model = mat4x4<f32>(model_0, model_1, model_2, model_3);
    let world_p = model * vec4<f32>(pos, 1.0);
    var out: DepthOut;
    out.clip_pos = frame.view_proj * world_p;
    return out;
}

@vertex
fn vs_skinned(
    @location(0) pos: vec3<f32>,
    @location(7) weights: vec4<f32>,
    @location(8) joints: vec4<u32>,
    @location(9) model_0: vec4<f32>,
    @location(10) model_1: vec4<f32>,
    @location(11) model_2: vec4<f32>,
    @location(12) model_3: vec4<f32>,
    @location(15) mat_params: vec4<f32>,
) -> DepthOut {
    let model = mat4x4<f32>(model_0, model_1, model_2, model_3);
    let skin = blended_skin_matrix(weights, joints, mat_params);
    let world_p = model * (skin * vec4<f32>(pos, 1.0));
    var out: DepthOut;
    out.clip_pos = frame.view_proj * world_p;
    return out;
}

struct CutoutOut {
    @builtin(position) @invariant clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_static_cutout(
    @location(0) pos: vec3<f32>,
    @location(3) uv_rm: vec4<f32>,
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
) -> CutoutOut {
    let world_p = mat4x4<f32>(model_0, model_1, model_2, model_3) * vec4<f32>(pos, 1.0);
    return CutoutOut(frame.view_proj * world_p, uv_rm.xy);
}

@vertex
fn vs_skinned_cutout(
    @location(0) pos: vec3<f32>,
    @location(3) uv: vec2<f32>,
    @location(7) weights: vec4<f32>,
    @location(8) joints: vec4<u32>,
    @location(9) model_0: vec4<f32>,
    @location(10) model_1: vec4<f32>,
    @location(11) model_2: vec4<f32>,
    @location(12) model_3: vec4<f32>,
    @location(15) mat_params: vec4<f32>,
) -> CutoutOut {
    let model = mat4x4<f32>(model_0, model_1, model_2, model_3);
    let skin = blended_skin_matrix(weights, joints, mat_params);
    let world_p = model * (skin * vec4<f32>(pos, 1.0));
    return CutoutOut(frame.view_proj * world_p, uv);
}

@fragment
fn fs_cutout(in: CutoutOut) {
    if (cutout_alpha(in.uv, dpdx(in.uv), dpdy(in.uv)) < SOLID_ALPHA) {
        discard;
    }
}
