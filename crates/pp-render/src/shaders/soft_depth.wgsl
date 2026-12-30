// Scene depth access for transparent effects that fade out where they touch geometry.

@group(1) @binding(0)
var scene_depth: texture_depth_2d;

fn soft_fade(clip_pos: vec4<f32>, distance: f32) -> f32 {
    let surface = linear_depth(textureLoad(scene_depth, vec2<i32>(clip_pos.xy), 0));
    return clamp((surface - linear_depth(clip_pos.z)) / distance, 0.0, 1.0);
}
