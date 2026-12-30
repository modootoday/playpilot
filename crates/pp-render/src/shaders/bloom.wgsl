// Bloom pyramid: thresholded prefilter, 13-tap downsample, and tent upsample.

@group(0) @binding(0)
var source_tex: texture_2d<f32>;
@group(0) @binding(1)
var source_sampler: sampler;

fn tap(uv: vec2<f32>, offset: vec2<f32>, texel: vec2<f32>) -> vec3<f32> {
    return textureSampleLevel(source_tex, source_sampler, uv + offset * texel, 0.0).rgb;
}

fn source_texel() -> vec2<f32> {
    return 1.0 / vec2<f32>(textureDimensions(source_tex));
}

@fragment
fn fs_downsample(in: FullscreenOut) -> @location(0) vec4<f32> {
    let t = source_texel();
    var inner = tap(in.uv, vec2<f32>(-1.0, -1.0), t) + tap(in.uv, vec2<f32>(1.0, -1.0), t);
    inner = inner + tap(in.uv, vec2<f32>(-1.0, 1.0), t) + tap(in.uv, vec2<f32>(1.0, 1.0), t);
    var cross = tap(in.uv, vec2<f32>(-2.0, 0.0), t) + tap(in.uv, vec2<f32>(2.0, 0.0), t);
    cross = cross + tap(in.uv, vec2<f32>(0.0, -2.0), t) + tap(in.uv, vec2<f32>(0.0, 2.0), t);
    var corners = tap(in.uv, vec2<f32>(-2.0, -2.0), t) + tap(in.uv, vec2<f32>(2.0, -2.0), t);
    corners = corners + tap(in.uv, vec2<f32>(-2.0, 2.0), t) + tap(in.uv, vec2<f32>(2.0, 2.0), t);
    let center = tap(in.uv, vec2<f32>(0.0), t);
    return vec4<f32>(inner * 0.125 + cross * 0.0625 + corners * 0.03125 + center * 0.125, 1.0);
}

@fragment
fn fs_upsample(in: FullscreenOut) -> @location(0) vec4<f32> {
    let t = source_texel();
    var edges = tap(in.uv, vec2<f32>(-1.0, 0.0), t) + tap(in.uv, vec2<f32>(1.0, 0.0), t);
    edges = edges + tap(in.uv, vec2<f32>(0.0, -1.0), t) + tap(in.uv, vec2<f32>(0.0, 1.0), t);
    var corners = tap(in.uv, vec2<f32>(-1.0, -1.0), t) + tap(in.uv, vec2<f32>(1.0, -1.0), t);
    corners = corners + tap(in.uv, vec2<f32>(-1.0, 1.0), t) + tap(in.uv, vec2<f32>(1.0, 1.0), t);
    let center = tap(in.uv, vec2<f32>(0.0), t);
    return vec4<f32>(center * 0.25 + edges * 0.125 + corners * 0.0625, 1.0);
}
