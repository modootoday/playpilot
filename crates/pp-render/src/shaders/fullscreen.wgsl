// Shared fullscreen triangle rasterized at the far plane.

struct FullscreenOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vid: u32) -> FullscreenOut {
    let p = vec2<f32>(f32((vid << 1u) & 2u), f32(vid & 2u)) * 2.0 - vec2<f32>(1.0);
    var out: FullscreenOut;
    out.clip_pos = vec4<f32>(p, 1.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}
