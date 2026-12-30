@group(0) @binding(0)
var godrays_tex: texture_2d<f32>;
@group(0) @binding(1)
var godrays_sampler: sampler;

// A 13-tap diamond removes the march jitter left by the half-resolution pass.
@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(godrays_tex));
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            let ring = abs(x) + abs(y);
            if (ring <= 2) {
                let weight = 3.0 - f32(ring);
                sum = sum + textureSampleLevel(godrays_tex, godrays_sampler, in.uv + vec2<f32>(f32(x), f32(y)) * texel, 0.0).rgb * weight;
                total = total + weight;
            }
        }
    }
    return vec4<f32>(sum / total, 0.0);
}
