// Edge-directed antialiasing on sRGB-encoded color, then output encoding.

@group(0) @binding(0)
var ldr_tex: texture_2d<f32>;
@group(0) @binding(1)
var ldr_sampler: sampler;
@group(0) @binding(2)
var<uniform> post: PostParams;

const EDGE_THRESHOLD: f32 = 0.10;
const EDGE_THRESHOLD_MIN: f32 = 0.035;
const SUBPIXEL: f32 = 0.70;
const SEARCH_STEPS: i32 = 9;

fn luma_at(uv: vec2<f32>) -> f32 {
    return dot(textureSampleLevel(ldr_tex, ldr_sampler, uv, 0.0).rgb, vec3<f32>(0.299, 0.587, 0.114));
}

fn antialiased(uv: vec2<f32>) -> vec3<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(ldr_tex));
    let color = textureSampleLevel(ldr_tex, ldr_sampler, uv, 0.0).rgb;
    let m = dot(color, vec3<f32>(0.299, 0.587, 0.114));
    let n = luma_at(uv + vec2<f32>(0.0, -texel.y));
    let s = luma_at(uv + vec2<f32>(0.0, texel.y));
    let w = luma_at(uv + vec2<f32>(-texel.x, 0.0));
    let e = luma_at(uv + vec2<f32>(texel.x, 0.0));
    let hi = max(m, max(max(n, s), max(w, e)));
    let lo = min(m, min(min(n, s), min(w, e)));
    let range = hi - lo;
    if (range < max(EDGE_THRESHOLD_MIN, hi * EDGE_THRESHOLD)) {
        return color;
    }
    let nw = luma_at(uv - texel);
    let se = luma_at(uv + texel);
    let ne = luma_at(uv + vec2<f32>(texel.x, -texel.y));
    let sw = luma_at(uv + vec2<f32>(-texel.x, texel.y));

    // Subpixel blend softens isolated bright or dark pixels.
    let average = (2.0 * (n + s + w + e) + nw + ne + sw + se) / 12.0;
    let isolation = smoothstep(0.0, 1.0, clamp(abs(average - m) / range, 0.0, 1.0));
    let subpixel = isolation * isolation * SUBPIXEL;

    let horizontal = abs(nw + sw - 2.0 * w) + 2.0 * abs(n + s - 2.0 * m) + abs(ne + se - 2.0 * e)
        >= abs(nw + ne - 2.0 * n) + 2.0 * abs(w + e - 2.0 * m) + abs(sw + se - 2.0 * s);
    let before = select(w, n, horizontal);
    let after = select(e, s, horizontal);
    let toward_before = abs(before - m) >= abs(after - m);
    let step_length = select(texel.x, texel.y, horizontal) * select(1.0, -1.0, toward_before);
    let normal = select(vec2<f32>(step_length, 0.0), vec2<f32>(0.0, step_length), horizontal);
    let edge_luma = 0.5 * (m + select(after, before, toward_before));
    let gradient = 0.25 * max(abs(before - m), abs(after - m));

    // Walk both ways along the edge until its contrast ends.
    let along = select(vec2<f32>(0.0, texel.y), vec2<f32>(texel.x, 0.0), horizontal);
    let origin = uv + normal * 0.5;
    var distance_a = 0.0;
    var distance_b = 0.0;
    var end_a = 0.0;
    var end_b = 0.0;
    var done_a = false;
    var done_b = false;
    var stride = 1.0;
    for (var i = 0; i < SEARCH_STEPS; i = i + 1) {
        if (!done_a) {
            distance_a = distance_a + stride;
            end_a = luma_at(origin - along * distance_a) - edge_luma;
            done_a = abs(end_a) >= gradient;
        }
        if (!done_b) {
            distance_b = distance_b + stride;
            end_b = luma_at(origin + along * distance_b) - edge_luma;
            done_b = abs(end_b) >= gradient;
        }
        if (done_a && done_b) {
            break;
        }
        stride = select(1.5, 3.0, i > 4);
    }
    let near_end = select(end_b, end_a, distance_a < distance_b);
    let crossing = (near_end < 0.0) != (m < edge_luma);
    let shift = select(0.0, 0.5 - min(distance_a, distance_b) / (distance_a + distance_b), crossing);
    return textureSampleLevel(ldr_tex, ldr_sampler, uv + normal * max(shift, subpixel), 0.0).rgb;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let hi = pow((c + 0.055) / 1.055, vec3<f32>(2.4));
    return select(hi, c / 12.92, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    var color = textureSampleLevel(ldr_tex, ldr_sampler, in.uv, 0.0).rgb;
    if (post.antialias > 0.5) {
        color = antialiased(in.uv);
    }
    return vec4<f32>(select(srgb_to_linear(color), color, post.encode_srgb > 0.5), 1.0);
}
