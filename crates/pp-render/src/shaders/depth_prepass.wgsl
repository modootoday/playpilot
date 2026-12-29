struct FrameUniforms {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0)
var<uniform> frame: FrameUniforms;

@group(1) @binding(0)
var<storage, read> bone_matrices: array<mat4x4<f32>>;

struct MeshVsIn {
    @location(0) pos: vec3<f32>,
    @location(5) model_0: vec4<f32>,
    @location(6) model_1: vec4<f32>,
    @location(7) model_2: vec4<f32>,
    @location(8) model_3: vec4<f32>,
};

@vertex
fn vs_static(in: MeshVsIn) -> @builtin(position) vec4<f32> {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    let world_pos = model * vec4<f32>(in.pos, 1.0);
    return frame.view_proj * world_pos;
}

struct SkinnedDepthVsIn {
    @location(0) pos: vec3<f32>,
    @location(7) weights: vec4<f32>,
    @location(8) joints: vec4<u32>,
    @location(9) model_0: vec4<f32>,
    @location(10) model_1: vec4<f32>,
    @location(11) model_2: vec4<f32>,
    @location(12) model_3: vec4<f32>,
    @location(15) mat_params: vec4<f32>,
};

@vertex
fn vs_skinned(in: SkinnedDepthVsIn) -> @builtin(position) vec4<f32> {
    let model = mat4x4<f32>(in.model_0, in.model_1, in.model_2, in.model_3);
    let bone_offset = u32(max(in.mat_params.y, 0.0));
    let bone_count = max(u32(max(in.mat_params.z, 0.0)), 1u);
    let buf_len = arrayLength(&bone_matrices);

    var skin_pos = vec4<f32>(0.0);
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
        skin_pos = skin_pos + (bone_matrices[bone_idx] * vec4<f32>(in.pos, 1.0)) * w;
    }
    let world_pos = model * skin_pos;
    return frame.view_proj * world_pos;
}
