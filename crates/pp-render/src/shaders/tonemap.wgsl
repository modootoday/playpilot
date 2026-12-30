// Composites bloom and applies the baked tonemapping and grading table.

@group(0) @binding(0)
var hdr_tex: texture_2d<f32>;
@group(0) @binding(1)
var hdr_sampler: sampler;
@group(0) @binding(2)
var<uniform> post: PostParams;
@group(1) @binding(0)
var bloom_tex: texture_2d<f32>;
@group(1) @binding(1)
var grading_lut: texture_3d<f32>;

const LUT_SIZE: f32 = 32.0;
const LUT_MIN_EV: f32 = -10.0;
const LUT_MAX_EV: f32 = 6.0;

fn grade(color: vec3<f32>) -> vec3<f32> {
    let ev = log2(max(color, vec3<f32>(1e-5)));
    let t = clamp((ev - LUT_MIN_EV) / (LUT_MAX_EV - LUT_MIN_EV), vec3<f32>(0.0), vec3<f32>(1.0));
    let coord = t * ((LUT_SIZE - 1.0) / LUT_SIZE) + 0.5 / LUT_SIZE;
    return textureSampleLevel(grading_lut, hdr_sampler, coord, 0.0).rgb;
}

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let centered = in.uv * 2.0 - 1.0;
    let radius2 = dot(centered, centered);
    let fringe = centered * radius2 * post.chromatic_aberration * 0.5;
    let base = vec3<f32>(
        textureSampleLevel(hdr_tex, hdr_sampler, in.uv + fringe, 0.0).r,
        textureSampleLevel(hdr_tex, hdr_sampler, in.uv, 0.0).g,
        textureSampleLevel(hdr_tex, hdr_sampler, in.uv - fringe, 0.0).b,
    );
    let bloom = textureSampleLevel(bloom_tex, hdr_sampler, in.uv, 0.0).rgb;
    let vignette = clamp(1.0 - radius2 * post.vignette * 0.42, 0.35, 1.0);
    // Vignetting before the display transform rolls off like a lens instead of a grey overlay.
    let color = grade((base + bloom * post.bloom_intensity) * vignette);
    // Triangular dither hides 8-bit banding in smooth skies.
    let noise = fract(52.9829189 * fract(dot(in.clip_pos.xy, vec2<f32>(0.06711056, 0.00583715))));
    return vec4<f32>(color + (noise - 0.5) / 255.0, 1.0);
}
