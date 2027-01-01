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
    @location(2) @interpolate(flat) softness: f32,
    @location(3) @interpolate(flat) fade_distance: f32,
};

// Isotropic ambient, forward-scattered sun, and point lights at the particle center.
fn particle_light(p: vec3<f32>, to_cam: vec3<f32>) -> vec3<f32> {
    let through = henyey_greenstein(dot(-to_cam, sun_direction()), 0.45);
    var light = environment_diffuse(vec3<f32>(0.0, 1.0, 0.0));
    light = light + sun_radiance() * sun_visibility_unfiltered(p) * (0.12 + through);
    for (var i = 0; i < i32(frame.counts.x); i = i + 1) {
        let source = frame.point_lights[i];
        let offset = source.pos_radius.xyz - p;
        let reach = clamp(1.0 - dot(offset, offset) / max(source.pos_radius.w * source.pos_radius.w, 1e-3), 0.0, 1.0);
        light = light + source.color_intensity.rgb * source.color_intensity.w * (reach * reach * 0.16);
    }
    return light;
}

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
    // Additive particles emit light themselves; alpha-blended smoke and dust receive it.
    let received = particle_light(in.pos_size.xyz, to_cam);
    let additive = in.params.x > 0.5;
    var color = in.color.rgb * select(received, vec3<f32>(1.0), additive);
    if (aerial_enabled()) {
        let transfer = weighted_aerial_transfer(in.pos_size.xyz);
        // Additive contributions are emitted light only. Alpha smoke receives
        // the surface-like airlight before premultiplied alpha compositing.
        color = color * transfer.transmittance + select(transfer.inscatter, vec3<f32>(0.0), additive);
    }
    out.color = vec4<f32>(color, in.color.a);
    out.fade_distance = clamp(in.pos_size.w * 0.8, 0.05, 1.5);
    out.softness = max(in.params.y, 0.5);
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let r = length(in.uv);
    let alpha = pow(clamp(1.0 - r, 0.0, 1.0), in.softness) * in.color.a * soft_fade(in.clip_pos, in.fade_distance);
    if (alpha <= 0.002) {
        discard;
    }
    return vec4<f32>(in.color.rgb * alpha, alpha);
}
