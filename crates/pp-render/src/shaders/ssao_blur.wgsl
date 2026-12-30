// Depth-aware 5x5 bilateral blur over packed visibility and linear depth.

@group(0) @binding(0)
var ao_depth: texture_2d<f32>;

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let last = vec2<i32>(textureDimensions(ao_depth)) - vec2<i32>(1);
    let coord = vec2<i32>(in.clip_pos.xy);
    let center = textureLoad(ao_depth, clamp(coord, vec2<i32>(0), last), 0).rg;

    // Follow the local depth slope so grazing surfaces still blur along their plane.
    let l = textureLoad(ao_depth, clamp(coord - vec2<i32>(1, 0), vec2<i32>(0), last), 0).g;
    let r = textureLoad(ao_depth, clamp(coord + vec2<i32>(1, 0), vec2<i32>(0), last), 0).g;
    let u = textureLoad(ao_depth, clamp(coord - vec2<i32>(0, 1), vec2<i32>(0), last), 0).g;
    let d = textureLoad(ao_depth, clamp(coord + vec2<i32>(0, 1), vec2<i32>(0), last), 0).g;
    let limit = center.g * 0.04;
    let slope = vec2<f32>(
        select(center.g - l, r - center.g, abs(r - center.g) < abs(center.g - l)),
        select(center.g - u, d - center.g, abs(d - center.g) < abs(center.g - u)),
    );
    let gradient = clamp(slope, vec2<f32>(-limit), vec2<f32>(limit));
    let sharpness = 1.0 / (0.02 + center.g * 0.008);

    var sum = 0.0;
    var weight = 0.0;
    for (var y = -2; y <= 2; y = y + 1) {
        for (var x = -2; x <= 2; x = x + 1) {
            let s = textureLoad(ao_depth, clamp(coord + vec2<i32>(x, y), vec2<i32>(0), last), 0).rg;
            let off = vec2<f32>(f32(x), f32(y));
            let expected = center.g + dot(gradient, off);
            let w = exp(-dot(off, off) * 0.16 - abs(s.g - expected) * sharpness);
            sum = sum + s.r * w;
            weight = weight + w;
        }
    }
    return vec4<f32>(sum / max(weight, 1e-5), center.g, 0.0, 1.0);
}
