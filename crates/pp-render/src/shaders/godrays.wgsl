// Half-resolution sun shafts: shadow-mapped in-scattering plus a screen-space sky term.

@group(1) @binding(0)
var depth_tex: texture_depth_2d;

const MARCH_STEPS: i32 = 14;
const MARCH_DISTANCE: f32 = 70.0;
const SCREEN_STEPS: i32 = 16;

// Light scattered toward the camera by haze between it and the first surface.
fn volumetric_scatter(uv: vec2<f32>, depth: f32, jitter: f32) -> f32 {
    let ray = view_ray(uv);
    let forward = -vec3<f32>(frame.view[0][2], frame.view[1][2], frame.view[2][2]);
    let surface = select(linear_depth(depth) / max(dot(ray, forward), 1e-3), MARCH_DISTANCE, depth_is_clear(depth));
    let reach = min(surface, MARCH_DISTANCE);
    let falloff = max(frame.fog_color_falloff.w, 1e-4);
    var lit = 0.0;
    for (var i = 0; i < MARCH_STEPS; i = i + 1) {
        let s = (f32(i) + jitter) / f32(MARCH_STEPS);
        // Quadratic spacing resolves shafts close to the camera.
        let t = reach * s * s;
        let p = frame.camera_pos_time.xyz + ray * t;
        let haze = exp(-falloff * max(p.y, 0.0));
        lit = lit + sun_visibility_unfiltered(p) * haze * s;
    }
    let optical_depth = lit * 2.0 * reach / f32(MARCH_STEPS) * frame.zenith_fog_density.w;
    let mu = dot(ray, sun_direction());
    return (1.0 - exp(-optical_depth)) * henyey_greenstein(mu, 0.62);
}

// Radial march toward the sun counting unoccluded sky.
fn screen_shafts(uv: vec2<f32>, jitter: f32) -> f32 {
    let to_sun = frame.sun_screen.xy - uv;
    let dist = length(to_sun);
    let step_uv = to_sun / max(dist, 1e-4) * (min(dist, 0.78) / f32(SCREEN_STEPS));
    let dims = vec2<i32>(textureDimensions(depth_tex));
    var p = uv + step_uv * jitter;
    var weight = 1.0;
    var open = 0.0;
    for (var i = 0; i < SCREEN_STEPS; i = i + 1) {
        if (all(p >= vec2<f32>(0.0)) && all(p <= vec2<f32>(1.0))) {
            let coord = min(vec2<i32>(p * vec2<f32>(dims)), dims - vec2<i32>(1));
            open = open + select(0.0, 1.0, depth_is_sky(textureLoad(depth_tex, coord, 0))) * weight;
        }
        p = p + step_uv;
        weight = weight * 0.915;
    }
    return open / 10.5 * exp(-dist * 1.9) * frame.sun_screen.z;
}

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let jitter = interleaved_gradient_noise(in.clip_pos.xy);
    let dims = vec2<i32>(textureDimensions(depth_tex));
    let coord = min(vec2<i32>(in.uv * vec2<f32>(dims)), dims - vec2<i32>(1));
    let depth = textureLoad(depth_tex, coord, 0);
    let intensity = frame.render_params.z;
    // The physical view transfer already includes atmospheric in-scattering.
    // Retain the explicit artistic screen-space shafts, not the legacy fog volume.
    var volumetric = vec3<f32>(0.0);
    let weight = frame.aerial_params.w;
    if (weight < 1.0) {
        volumetric = sun_radiance() * volumetric_scatter(in.uv, depth, jitter) * 1.1;
        if (weight > 0.0) { volumetric = volumetric * (1.0 - weight); }
    }
    let tint = mix(frame.horizon_fog_start.xyz, frame.sun_color_ambient.xyz, 0.78);
    let shafts = tint * screen_shafts(in.uv, jitter) * 0.42;
    return vec4<f32>(min((volumetric + shafts) * intensity, vec3<f32>(1.8)), 1.0);
}
