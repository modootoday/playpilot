struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
    @location(3) uv_rm: vec4<f32>,
    @location(5) inst_pos_scale: vec4<f32>,
    @location(6) inst_rot_phase: vec4<f32>,
    @location(7) inst_color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) color: vec3<f32>,
    @location(3) height_t: f32,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    let blade = displace_foliage(
        in.pos,
        in.uv_rm.y,
        in.inst_pos_scale,
        in.inst_rot_phase,
        frame.camera_pos_time.w,
        frame.counts.y,
        frame.interactors,
    );
    let rotated = rotate_yaw(in.normal, in.inst_rot_phase.x);

    var out: VsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(blade.world_pos, 1.0);
    out.world_pos = blade.world_pos;
    // Blend toward the ground normal so a field of blades shades as one soft surface.
    out.world_normal = normalize(mix(rotated, vec3<f32>(0.0, 1.0, 0.0), 0.45));
    out.color = in.color.rgb * in.inst_color.rgb * (0.85 + blade.height_t * in.inst_color.a);
    out.height_t = blade.height_t;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let n = normalize(in.world_normal);
    let v = safe_normalize(frame.camera_pos_time.xyz - in.world_pos, n);
    let l = sun_direction();
    let sun = sun_radiance() * sun_visibility(in.world_pos, n, l);

    // Wrapped diffuse plus forward transmission through thin blades.
    let wrap = clamp((dot(n, l) + 0.45) / 1.45, 0.0, 1.0);
    let through = pow(clamp(dot(-v, l), 0.0, 1.0), 4.0) * in.height_t;
    let transmit_tint = vec3<f32>(1.12, 1.06, 0.62);
    let h = safe_normalize(v + l, n);
    let sheen = pow(clamp(dot(n, h), 0.0, 1.0), 24.0) * in.height_t * 0.05;

    // Blade roots sit inside the canopy and receive little light of any kind.
    let canopy = mix(0.28, 1.0, in.height_t);
    var color = in.color * environment_diffuse(n) * canopy;
    color = color + in.color * sun * (wrap * 0.55 * canopy);
    color = color + in.color * transmit_tint * sun * (through * 0.85) + sun * sheen;

    let count = i32(clamp(frame.counts.x, 0.0, 16.0));
    for (var i = 0; i < count; i = i + 1) {
        let light = frame.point_lights[i];
        let delta = light.pos_radius.xyz - in.world_pos;
        let d2 = dot(delta, delta);
        let window = max(1.0 - sqrt(d2) / max(light.pos_radius.w, 0.1), 0.0);
        let atten = window * window / (1.0 + d2 * 0.20);
        color = color + in.color * light.color_intensity.xyz * (light.color_intensity.w * atten * canopy * 0.28);
    }
    return vec4<f32>(max(apply_fog(color, in.world_pos), vec3<f32>(0.0)), 1.0);
}
