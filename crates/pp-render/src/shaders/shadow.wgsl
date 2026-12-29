struct ShadowUniforms {
    light_vp: mat4x4<f32>,
    time_params: vec4<f32>,
    interactors: array<vec4<f32>, 4>,
};

@group(0) @binding(0)
var<uniform> shadow: ShadowUniforms;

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
    return shadow.light_vp * world_pos;
}

struct SkinnedShadowVsIn {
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
fn vs_skinned(in: SkinnedShadowVsIn) -> @builtin(position) vec4<f32> {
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
    return shadow.light_vp * world_pos;
}

struct FoliageVsIn {
    @location(0) pos: vec3<f32>,
    @location(3) uv_rm: vec4<f32>,
    @location(5) inst_pos_scale: vec4<f32>,
    @location(6) inst_rot_phase: vec4<f32>,
};

@vertex
fn vs_foliage(in: FoliageVsIn) -> @builtin(position) vec4<f32> {
    let yaw = in.inst_rot_phase.x;
    let h_mul = in.inst_rot_phase.y;
    let phase = in.inst_rot_phase.z;
    let stiff = max(in.inst_rot_phase.w, 0.2);
    let s = sin(yaw);
    let c = cos(yaw);
    let sc = in.inst_pos_scale.w;
    let local = vec3<f32>(in.pos.x * sc, in.pos.y * sc * h_mul, in.pos.z * sc);
    let rot = vec3<f32>(local.x * c - local.z * s, local.y, local.x * s + local.z * c);
    var wp = in.inst_pos_scale.xyz + rot;

    let ht = clamp(in.uv_rm.y, 0.0, 1.0);
    let bend = ht * ht;
    let t = shadow.time_params.x;

    // Multi-frequency wind sway matching foliage.wgsl.
    let gust = sin(t * 1.45 + wp.x * 0.16 + wp.z * 0.13 + phase) * 0.55
             + sin(t * 3.10 + wp.x * 0.42 - wp.z * 0.35 + phase * 1.7) * 0.25;
    wp.x = wp.x + (gust * 0.20 + 0.05) * bend / stiff;
    wp.z = wp.z + gust * 0.11 * bend / stiff;
    wp.y = wp.y - abs(gust) * 0.03 * bend;

    // Radial push bend away from up to 4 dynamic interactors.
    let icount = i32(clamp(shadow.time_params.y, 0.0, 4.0));
    for (var i = 0; i < icount; i = i + 1) {
        let ip = shadow.interactors[i].xyz;
        let rad = max(shadow.interactors[i].w, 0.2);
        let diff = wp.xz - ip.xz;
        let d = length(diff);
        if (d < rad && d > 1e-4) {
            let push = 1.0 - d / rad;
            let dir = diff / d;
            wp.x = wp.x + dir.x * push * 0.65 * bend;
            wp.z = wp.z + dir.y * push * 0.65 * bend;
            wp.y = wp.y - push * 0.28 * bend;
        }
    }

    return shadow.light_vp * vec4<f32>(wp, 1.0);
}
