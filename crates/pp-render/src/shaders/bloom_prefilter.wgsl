// Extracts bright scene color into the first bloom level.

@group(0) @binding(0)
var hdr_tex: texture_2d<f32>;
@group(0) @binding(1)
var hdr_sampler: sampler;
@group(0) @binding(2)
var<uniform> post: PostParams;

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(hdr_tex));
    let knee = post.bloom_threshold * 0.5 + 1e-4;
    var sum = vec3<f32>(0.0);
    var total = 0.0;
    for (var i = 0; i < 4; i = i + 1) {
        let offset = vec2<f32>(f32(i % 2) * 2.0 - 1.0, f32(i / 2) * 2.0 - 1.0);
        let c = min(max(textureSampleLevel(hdr_tex, hdr_sampler, in.uv + offset * texel, 0.0).rgb, vec3<f32>(0.0)), vec3<f32>(40.0));
        let peak = max(c.r, max(c.g, c.b));
        let soft = clamp(peak - post.bloom_threshold + knee, 0.0, 2.0 * knee);
        let contribution = max(soft * soft / (4.0 * knee), peak - post.bloom_threshold) / max(peak, 1e-4);
        // Weighting by inverse brightness keeps single hot pixels from flickering.
        let weight = 1.0 / (1.0 + peak);
        sum = sum + c * contribution * weight;
        total = total + weight;
    }
    return vec4<f32>(sum / total, 1.0);
}
