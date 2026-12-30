struct ShadowUniforms {
    light_vp: mat4x4<f32>,
    // x: time, y: interactor count.
    time_params: vec4<f32>,
    interactors: array<vec4<f32>, 4>,
};

@group(0) @binding(0)
var<uniform> shadow: ShadowUniforms;

@group(1) @binding(0)
var<storage, read> bone_matrices: array<mat4x4<f32>>;

// Casters in front of the cascade volume are flattened onto the near plane, not clipped.
fn cascade_clip(world_pos: vec4<f32>) -> vec4<f32> {
    let clip = shadow.light_vp * world_pos;
    return vec4<f32>(clip.xy, max(clip.z, 0.0), clip.w);
}

@vertex
fn vs_static(
    @location(0) pos: vec3<f32>,
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
) -> @builtin(position) vec4<f32> {
    return cascade_clip(mat4x4<f32>(model_0, model_1, model_2, model_3) * vec4<f32>(pos, 1.0));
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
) -> @builtin(position) vec4<f32> {
    let model = mat4x4<f32>(model_0, model_1, model_2, model_3);
    let skin = blended_skin_matrix(weights, joints, mat_params);
    return cascade_clip(model * (skin * vec4<f32>(pos, 1.0)));
}

@vertex
fn vs_foliage(
    @location(0) pos: vec3<f32>,
    @location(3) uv_rm: vec4<f32>,
    @location(5) inst_pos_scale: vec4<f32>,
    @location(6) inst_rot_phase: vec4<f32>,
) -> @builtin(position) vec4<f32> {
    let blade = displace_foliage(
        pos,
        uv_rm.y,
        inst_pos_scale,
        inst_rot_phase,
        shadow.time_params.x,
        shadow.time_params.y,
        shadow.interactors,
    );
    return cascade_clip(vec4<f32>(blade.world_pos, 1.0));
}

struct CutoutOut {
    @builtin(position) clip_pos: vec4<f32>,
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
    return CutoutOut(cascade_clip(world_p), uv_rm.xy);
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
    return CutoutOut(cascade_clip(world_p), uv);
}

@fragment
fn fs_cutout(in: CutoutOut) {
    if (cutout_alpha(in.uv, dpdx(in.uv), dpdy(in.uv)) < SOLID_ALPHA) {
        discard;
    }
}
