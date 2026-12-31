// Full-resolution sky: scattering gradient, sun, stars, and the upsampled cloud layer.

// The sky is rasterized at the camera's cleared depth, never over opaque geometry.
@vertex
fn vs_sky(@builtin(vertex_index) vid: u32) -> FullscreenOut {
    let p = vec2<f32>(f32((vid << 1u) & 2u), f32(vid & 2u)) * 2.0 - vec2<f32>(1.0);
    var out: FullscreenOut;
    out.clip_pos = vec4<f32>(p, select(1.0, 0.0, reverse_depth()), 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@group(1) @binding(0)
var clouds_tex: texture_2d<f32>;
@group(1) @binding(1)
var clouds_sampler: sampler;

fn hash33(p: vec3<f32>) -> vec3<f32> {
    var q = fract(p * vec3<f32>(0.1031, 0.1030, 0.0973));
    q = q + dot(q, q.yxz + 33.33);
    return fract((q.xxy + q.yxx) * q.zyx);
}

fn starfield(dir: vec3<f32>, time: f32) -> vec3<f32> {
    let p = dir * 210.0;
    let cell = floor(p);
    let rnd = hash33(cell);
    let present = step(0.988, rnd.x);
    let center = cell + 0.5 + (rnd.yzx - 0.5) * 0.5;
    let falloff = exp(-dot(p - center, p - center) * 9.0);
    let twinkle = 0.72 + 0.28 * sin(time * (1.5 + rnd.y * 3.0) + rnd.z * 40.0);
    let tint = mix(vec3<f32>(1.0, 0.80, 0.62), vec3<f32>(0.68, 0.82, 1.0), rnd.z);
    return tint * (present * falloff * twinkle * (0.35 + 2.4 * rnd.y * rnd.y));
}

// Nine taps cover one tile of the half-resolution march jitter and average it away.
fn sample_clouds(uv: vec2<f32>) -> vec4<f32> {
    let texel = 1.0 / vec2<f32>(textureDimensions(clouds_tex));
    var sum = vec4<f32>(0.0);
    for (var i = 0; i < 9; i = i + 1) {
        let offset = vec2<f32>(f32(i % 3 - 1), f32(i / 3 - 1));
        sum = sum + textureSampleLevel(clouds_tex, clouds_sampler, uv + offset * texel, 0.0);
    }
    return sum / 9.0;
}

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let dir = view_ray(in.uv);
    let clouds = sample_clouds(in.uv);
    let sun_dir = sun_direction();
    let mu = dot(dir, sun_dir);
    let sun = sun_radiance();
    let zenith = frame.zenith_fog_density.xyz;
    let horizon = frame.horizon_fog_start.xyz;

    // Relative air mass thickens scattering toward the horizon.
    let up = max(dir.y, 0.0);
    let air_mass = 1.0 / (up + 0.15 * pow(up * 57.3 + 3.885, -1.253) + 0.012);
    let haze = 1.0 - exp(-0.115 * (air_mass - 1.0));
    let rayleigh = 0.75 * (1.0 + mu * mu);
    var sky = mix(zenith, horizon, clamp(haze, 0.0, 1.0)) * mix(rayleigh, 1.0, 0.55);

    // Low sun warms the horizon around its azimuth and leaves the opposite side cooler.
    let low_sun = 1.0 - smoothstep(0.05, 0.55, sun_dir.y);
    let toward = pow(0.5 + 0.5 * mu, 3.0);
    sky = sky + frame.sun_color_ambient.xyz * horizon * haze * low_sun * toward * 0.85;

    // Mie aureole and a limb-darkened solar disc.
    let aureole = henyey_greenstein(mu, 0.76) * 0.055 + henyey_greenstein(mu, 0.985) * 0.0035;
    let disc = smoothstep(0.99895, 0.99925, mu);
    let limb = 0.55 + 0.45 * smoothstep(0.99895, 0.99985, mu);
    let above = smoothstep(-0.02, 0.01, dir.y);
    let night = 1.0 - smoothstep(0.010, 0.035, luminance(zenith));
    let sky_through = above * night;
    sky = sky + sun * (aureole + disc * limb * 7.0 * above);
    sky = sky + starfield(dir, frame.camera_pos_time.w) * sky_through * smoothstep(0.02, 0.30, dir.y) * pow(clouds.a, 6.0);

    sky = sky * clouds.a + clouds.rgb;
    let below = smoothstep(0.0, -0.18, dir.y);
    sky = mix(sky, frame.ground_fog_end.xyz + frame.fog_color_falloff.xyz * 0.35, below);
    return vec4<f32>(max(sky, vec3<f32>(0.0)), 1.0);
}
