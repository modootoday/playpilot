// Color map of a material and its opacity, shared by the depth and color passes of cutouts.
@group(1) @binding(1)
var albedo_array: texture_2d_array<f32>;
@group(1) @binding(4)
var material_sampler: sampler;

// Opacity from which a surface hides what is behind it. Depth passes keep only those pixels,
// and the color pass reaches full strength there and blends the thinner fringe.
const SOLID_ALPHA: f32 = 0.5;

fn cutout_alpha(uv: vec2<f32>, duvx: vec2<f32>, duvy: vec2<f32>) -> f32 {
    return textureSampleGrad(albedo_array, material_sampler, uv, 0u, duvx, duvy).a;
}
