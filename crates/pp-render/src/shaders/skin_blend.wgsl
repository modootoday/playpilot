// Shared four-influence linear blend skinning. Expects a module-scope
// `bone_matrices` storage array.

fn blended_skin_matrix(weights: vec4<f32>, joints: vec4<u32>, mat_params: vec4<f32>) -> mat4x4<f32> {
    let bone_offset = u32(max(mat_params.y, 0.0));
    let bone_count = max(u32(max(mat_params.z, 0.0)), 1u);
    let last_bone = arrayLength(&bone_matrices) - 1u;
    let w_sum = weights.x + weights.y + weights.z + weights.w;
    let w = weights * select(1.0, 1.0 / max(w_sum, 1e-5), w_sum > 1e-5);
    let j = min(joints, vec4<u32>(bone_count - 1u)) + vec4<u32>(bone_offset);
    return bone_matrices[min(j.x, last_bone)] * w.x
        + bone_matrices[min(j.y, last_bone)] * w.y
        + bone_matrices[min(j.z, last_bone)] * w.z
        + bone_matrices[min(j.w, last_bone)] * w.w;
}
