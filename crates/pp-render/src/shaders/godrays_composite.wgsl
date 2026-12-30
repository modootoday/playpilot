@group(0) @binding(0)
var godrays_tex: texture_2d<f32>;
@group(0) @binding(1)
var godrays_sampler: sampler;

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let scatter = textureSampleLevel(godrays_tex, godrays_sampler, in.uv, 0.0).rgb;
    return vec4<f32>(max(scatter, vec3<f32>(0.0)), 0.0);
}
