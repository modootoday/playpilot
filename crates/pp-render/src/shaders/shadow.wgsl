struct ShadowUniforms {
    light_vp: mat4x4<f32>,
    time_params: vec4<f32>,
    interactors: array<vec4<f32>, 4>,
};

@group(0) @binding(0)
var<uniform> shadow: ShadowUniforms;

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
    let s = sin(yaw);
    let c = cos(yaw);
    let sc = in.inst_pos_scale.w;
    let local = vec3<f32>(in.pos.x * sc, in.pos.y * sc * h_mul, in.pos.z * sc);
    let rot = vec3<f32>(local.x * c - local.z * s, local.y, local.x * s + local.z * c);
    var wp = in.inst_pos_scale.xyz + rot;

    let bend = in.uv_rm.y * in.uv_rm.y;
    let t = shadow.time_params.x;
    let wind = sin(t * 1.9 + wp.x * 0.25 + wp.z * 0.19 + phase) * 0.16 * bend;
    wp.x = wp.x + wind;
    wp.z = wp.z + wind * 0.45;
    return shadow.light_vp * vec4<f32>(wp, 1.0);
}
