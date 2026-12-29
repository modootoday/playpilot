struct PostParams {
    texel_bloom: vec4<f32>,
    grading_exposure: vec4<f32>,
    shadow_tint_srgb: vec4<f32>,
    highlight_tint_pad: vec4<f32>,
};

@group(0) @binding(0)
var hdr_tex: texture_2d<f32>;
@group(0) @binding(1)
var hdr_sampler: sampler;
@group(0) @binding(2)
var<uniform> post: PostParams;

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) vid: u32) -> VsOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    var out: VsOut;
    let p = pos[vid];
    out.clip_pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

fn bright_extract(c: vec3<f32>, thresh: f32) -> vec3<f32> {
    let luma = dot(max(c, vec3<f32>(0.0)), vec3<f32>(0.2126, 0.7152, 0.0722));
    let soft_knee = thresh + 0.18;
    let soft = clamp((luma - soft_knee + 0.42) / 0.84, 0.0, 1.0);
    let contrib = max(luma - soft_knee, 0.0) + soft * soft * 0.18;
    // Gently cap single-channel bloom spill so golden flames glow warmly without turning flat white-yellow.
    let weight = min(contrib / max(luma, 1e-4), 0.85);
    return min(c, vec3<f32>(4.5)) * weight;
}

fn aces_filmic(x: vec3<f32>) -> vec3<f32> {
    let c = max(x, vec3<f32>(0.0));
    let a = 2.51;
    let b = 0.03;
    let cc = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((c * (a * c + b)) / (c * (cc * c + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let texel = post.texel_bloom.xy;
    let bloom_thresh = post.texel_bloom.z;
    let bloom_int = post.texel_bloom.w;
    let exposure = post.grading_exposure.x;
    let contrast = post.grading_exposure.y;
    let saturation = post.grading_exposure.z;
    let vignette = post.grading_exposure.w;
    let shadow_tint = post.shadow_tint_srgb.xyz;
    let manual_srgb = post.shadow_tint_srgb.w;
    let highlight_tint = post.highlight_tint_pad.xyz;

    let base = textureSampleLevel(hdr_tex, hdr_sampler, in.uv, 0.0).rgb;

    // Dual-ring wide soft bloom extracted from bright HDR pixels.
    var bloom = vec3<f32>(0.0);
    let ring1 = texel * 3.5;
    let ring2 = texel * 9.5;
    let dirs = array<vec2<f32>, 8>(
        vec2<f32>(1.0, 0.0),
        vec2<f32>(-1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, -1.0),
        vec2<f32>(0.707, 0.707),
        vec2<f32>(-0.707, 0.707),
        vec2<f32>(0.707, -0.707),
        vec2<f32>(-0.707, -0.707),
    );
    for (var i = 0; i < 8; i = i + 1) {
        let s1 = textureSampleLevel(hdr_tex, hdr_sampler, in.uv + dirs[i] * ring1, 0.0).rgb;
        let s2 = textureSampleLevel(hdr_tex, hdr_sampler, in.uv + dirs[i] * ring2, 0.0).rgb;
        bloom = bloom + bright_extract(s1, bloom_thresh) * 0.65 + bright_extract(s2, bloom_thresh) * 0.35;
    }
    bloom = bloom * (1.0 / 8.0) * bloom_int;

    var hdr = (base + bloom) * exposure;
    var mapped = aces_filmic(hdr);

    // Subtle filmic split-tone grading (shadow vs highlight tint).
    let luma = dot(mapped, vec3<f32>(0.2126, 0.7152, 0.0722));
    let tint = mix(shadow_tint, highlight_tint, smoothstep(0.18, 0.85, luma));
    mapped = mapped * tint;

    // Gentle contrast around a lower pivot so shadows keep atmospheric slate detail.
    let pivot = 0.42;
    let soft_contrast = mix(1.0, contrast, 0.65);
    mapped = clamp((mapped - pivot) * soft_contrast + pivot, vec3<f32>(0.0), vec3<f32>(1.0));
    let l2 = dot(mapped, vec3<f32>(0.2126, 0.7152, 0.0722));
    mapped = clamp(mix(vec3<f32>(l2), mapped, saturation), vec3<f32>(0.0), vec3<f32>(1.0));

    // Soft radial vignette.
    let centered = in.uv * 2.0 - 1.0;
    let v = 1.0 - dot(centered, centered) * vignette * 0.42;
    mapped = mapped * clamp(v, 0.35, 1.0);

    let out_rgb = select(mapped, linear_to_srgb(mapped), manual_srgb > 0.5);
    return vec4<f32>(out_rgb, 1.0);
}
