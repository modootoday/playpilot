// Half-resolution ground-truth ambient occlusion: two horizon slices per pixel
// integrated against the cosine lobe. Writes visibility and linear view depth.

@group(0) @binding(1)
var depth_tex: texture_depth_2d;

const SLICES: i32 = 2;
const STEPS: i32 = 5;

fn view_position(coord: vec2<i32>, dims: vec2<i32>) -> vec3<f32> {
    let c = clamp(coord, vec2<i32>(0), dims - vec2<i32>(1));
    let uv = (vec2<f32>(c) + vec2<f32>(0.5)) / vec2<f32>(dims);
    let depth = textureLoad(depth_tex, c, 0);
    if (reverse_depth()) {
        let ray = frame.inv_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 1.0, 1.0);
        // Perspective ray has z=-1 before division. Avoid w=0 on the cleared sky.
        return ray.xyz * linear_depth(depth);
    }
    let vp = frame.inv_proj * vec4<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return vp.xyz / max(vp.w, 1e-6);
}

fn reverse_sky_at(coord: vec2<i32>, dims: vec2<i32>) -> bool {
    return reverse_depth() && depth_is_clear(textureLoad(depth_tex, clamp(coord, vec2<i32>(0), dims - vec2<i32>(1)), 0));
}

// Reconstructs the face normal from whichever neighbor lies on the same surface.
fn view_normal(coord: vec2<i32>, dims: vec2<i32>, p: vec3<f32>) -> vec3<f32> {
    let right = view_position(coord + vec2<i32>(1, 0), dims) - p;
    let left = p - view_position(coord - vec2<i32>(1, 0), dims);
    let down = view_position(coord + vec2<i32>(0, 1), dims) - p;
    let up = p - view_position(coord - vec2<i32>(0, 1), dims);
    let right_sky = reverse_sky_at(coord + vec2<i32>(1, 0), dims);
    let left_sky = reverse_sky_at(coord - vec2<i32>(1, 0), dims);
    let down_sky = reverse_sky_at(coord + vec2<i32>(0, 1), dims);
    let up_sky = reverse_sky_at(coord - vec2<i32>(0, 1), dims);
    let dx = select(left, right, !right_sky && (left_sky || abs(right.z) < abs(left.z)));
    let dy = select(up, down, !down_sky && (up_sky || abs(down.z) < abs(up.z)));
    if ((right_sky && left_sky) || (down_sky && up_sky)) {
        return vec3<f32>(0.0, 0.0, 1.0);
    }
    return safe_normalize(cross(dy, dx), vec3<f32>(0.0, 0.0, 1.0));
}

fn horizon_arc(h: f32, n: f32) -> f32 {
    return 0.25 * (cos(n) + 2.0 * h * sin(n) - cos(2.0 * h - n));
}

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let dims = vec2<i32>(textureDimensions(depth_tex));
    let coord = min(vec2<i32>(in.clip_pos.xy) * 2, dims - vec2<i32>(1));
    if (depth_is_sky(textureLoad(depth_tex, coord, 0))) {
        return vec4<f32>(1.0, 60000.0, 0.0, 1.0);
    }

    let raw_p = view_position(coord, dims);
    let n = view_normal(coord, dims, raw_p);
    let depth = -raw_p.z;
    let v = safe_normalize(-raw_p, vec3<f32>(0.0, 0.0, 1.0));
    // Lift the origin so reconstruction error on flat ground does not self-occlude.
    let p = raw_p + n * (0.004 + depth * 0.0015);

    let radius = 0.75 + min(depth * 0.02, 0.9);
    let radius_px = clamp(radius * frame.proj[1][1] * 0.5 * f32(dims.y) / max(depth, 0.05), 4.0, 140.0);
    let noise = interleaved_gradient_noise(in.clip_pos.xy);
    let step_noise = fract(noise * 7.13 + 0.37);

    var visibility = 0.0;
    for (var s = 0; s < SLICES; s = s + 1) {
        let phi = (f32(s) + noise) * PI / f32(SLICES);
        let dir = vec2<f32>(cos(phi), sin(phi));
        let dir_v = vec3<f32>(dir, 0.0);
        let ortho = dir_v - v * dot(dir_v, v);
        let axis = safe_normalize(cross(ortho, v), vec3<f32>(1.0, 0.0, 0.0));
        let proj_n = n - axis * dot(n, axis);
        let proj_len = max(length(proj_n), 1e-4);
        let cos_n = clamp(dot(proj_n, v) / proj_len, -1.0, 1.0);
        let gamma = select(-1.0, 1.0, dot(ortho, proj_n) >= 0.0) * acos(cos_n);

        let low = vec2<f32>(cos(gamma + PI * 0.5), cos(gamma - PI * 0.5));
        var horizon = low;
        for (var i = 0; i < STEPS; i = i + 1) {
            let t = (f32(i) + step_noise) / f32(STEPS);
            // Screen-space Y points down while view-space Y points up.
            let off = vec2<i32>(round(vec2<f32>(dir.x, -dir.y) * (t * t * radius_px + 1.5)));
            let d0 = view_position(coord + off, dims) - p;
            let d1 = view_position(coord - off, dims) - p;
            let len = max(vec2<f32>(length(d0), length(d1)), vec2<f32>(1e-4));
            let weight = clamp(vec2<f32>(1.6) - 1.6 * len / radius, vec2<f32>(0.0), vec2<f32>(1.0))
                * vec2<f32>(select(1.0, 0.0, reverse_sky_at(coord + off, dims)),
                    select(1.0, 0.0, reverse_sky_at(coord - off, dims)));
            let cosines = vec2<f32>(dot(d0, v), dot(d1, v)) / len;
            horizon = max(horizon, mix(low, cosines, weight));
        }
        let h0 = -acos(clamp(horizon.y, -1.0, 1.0));
        let h1 = acos(clamp(horizon.x, -1.0, 1.0));
        visibility = visibility + proj_len * (horizon_arc(h0, gamma) + horizon_arc(h1, gamma));
    }

    let fade = smoothstep(60.0, 130.0, depth);
    let ao = mix(clamp(visibility / f32(SLICES), 0.03, 1.0), 1.0, fade);
    return vec4<f32>(ao, depth, 0.0, 1.0);
}
