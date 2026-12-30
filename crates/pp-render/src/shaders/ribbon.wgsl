struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(in.pos, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let u = clamp(in.uv.x, 0.0, 1.0);
    let v = clamp(in.uv.y, 0.0, 1.0);

    // Feathered cross-blade falloff with a radiant hot white-gold leading core.
    let edge_feather = smoothstep(0.0, 0.14, v) * smoothstep(1.0, 0.84, v);
    let core = pow(v, 3.0);
    let wispy = 0.86 + 0.14 * sin(u * 28.0 + v * 6.5);
    let alpha = clamp(in.color.a * edge_feather * wispy, 0.0, 1.0);
    if (alpha <= 0.002) {
        discard;
    }

    let white_gold = vec3<f32>(1.0, 0.93, 0.74);
    let hot_boost = white_gold * core * 1.15 * max(in.color.a, 0.18);
    let rgb = max(in.color.rgb * (0.82 + core * 0.42) + hot_boost, vec3<f32>(0.0));
    return vec4<f32>(rgb, alpha);
}
