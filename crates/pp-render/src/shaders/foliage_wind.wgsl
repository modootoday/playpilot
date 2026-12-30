// Shared wind sway and interactor push for instanced foliage, used by both the
// color and shadow passes so blades and their shadows never separate.

struct FoliageVertex {
    world_pos: vec3<f32>,
    height_t: f32,
};

fn rotate_yaw(v: vec3<f32>, yaw: f32) -> vec3<f32> {
    let s = sin(yaw);
    let c = cos(yaw);
    return vec3<f32>(v.x * c - v.z * s, v.y, v.x * s + v.z * c);
}

fn displace_foliage(
    pos: vec3<f32>,
    height_uv: f32,
    inst_pos_scale: vec4<f32>,
    inst_rot_phase: vec4<f32>,
    time: f32,
    interactor_count: f32,
    interactors: array<vec4<f32>, 4>,
) -> FoliageVertex {
    let phase = inst_rot_phase.z;
    let stiff = max(inst_rot_phase.w, 0.2);
    let local = vec3<f32>(pos.x, pos.y * inst_rot_phase.y, pos.z) * inst_pos_scale.w;
    var wp = inst_pos_scale.xyz + rotate_yaw(local, inst_rot_phase.x);

    let ht = clamp(height_uv, 0.0, 1.0);
    let bend = ht * ht;

    // Slow gust fronts travelling across the field modulate a faster flutter.
    let front = sin(time * 0.62 + wp.x * 0.055 + wp.z * 0.041) * 0.5 + 0.5;
    let gust = sin(time * 1.45 + wp.x * 0.16 + wp.z * 0.13 + phase) * 0.55
        + sin(time * 3.10 + wp.x * 0.42 - wp.z * 0.35 + phase * 1.7) * 0.25;
    let sway = gust * (0.55 + 0.75 * front);
    wp.x = wp.x + (sway * 0.20 + 0.05 + front * 0.09) * bend / stiff;
    wp.z = wp.z + sway * 0.11 * bend / stiff;
    wp.y = wp.y - abs(sway) * 0.03 * bend;

    // Radial push away from dynamic interactors.
    var sources = interactors;
    let count = i32(clamp(interactor_count, 0.0, 4.0));
    for (var i = 0; i < count; i = i + 1) {
        let radius = max(sources[i].w, 0.2);
        let diff = wp.xz - sources[i].xz;
        let d = length(diff);
        if (d < radius && d > 1e-4) {
            let push = 1.0 - d / radius;
            let dir = diff / d;
            wp.x = wp.x + dir.x * push * 0.65 * bend;
            wp.z = wp.z + dir.y * push * 0.65 * bend;
            wp.y = wp.y - push * 0.28 * bend;
        }
    }

    var out: FoliageVertex;
    out.world_pos = wp;
    out.height_t = ht;
    return out;
}
