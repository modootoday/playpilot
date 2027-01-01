struct VsIn {
    @location(0) pos: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) transmittance: vec3<f32>,
};

@vertex
fn vs_main(in: VsIn) -> VsOut {
    var out: VsOut;
    out.clip_pos = frame.view_proj * vec4<f32>(in.pos, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    out.transmittance = weighted_aerial_transfer(in.pos).transmittance;
    return out;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let u = clamp(in.uv.x, 0.0, 1.0);
    let v = clamp(in.uv.y, 0.0, 1.0);

    // Energy streaks race from the fresh edge toward the fading tail.
    let time = frame.camera_pos_time.w;
    let streak = 0.5 + 0.5 * sin(v * 34.0 + sin(u * 9.0 - time * 13.0) * 1.6);
    let filament = pow(streak, 5.0) * (1.0 - u * 0.65);
    let feather = smoothstep(0.0, 0.22, v) * smoothstep(1.0, 0.90, v);
    let core = exp(-pow((v - 0.84) * 9.0, 2.0));
    let alpha = clamp(in.color.a * feather, 0.0, 1.0) * soft_fade(in.clip_pos, 0.25);
    if (alpha <= 0.002) {
        discard;
    }

    // The core exceeds display white so bloom wraps the cutting edge in light.
    let body = in.color.rgb * (0.45 + 0.75 * v * v + filament * 1.1);
    let hot = mix(in.color.rgb, vec3<f32>(1.0, 0.95, 0.84), 0.75) * core * 4.5;
    return vec4<f32>(max(body + hot, vec3<f32>(0.0)) * in.transmittance, alpha);
}
