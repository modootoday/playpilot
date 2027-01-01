// Analytic sky environment shared by the sky pass, image-based lighting, and fog.

// Scales mood sky colors into scene radiance so indirect light tracks `ambient_intensity`.
fn environment_scale() -> f32 {
    return max(frame.sun_color_ambient.w, 0.05) * 3.0;
}

// Sunlit ground bounce seen from below the horizon.
fn ground_radiance() -> vec3<f32> {
    let sun_up = max(sun_direction().y, 0.0);
    return frame.ground_fog_end.xyz + frame.fog_color_falloff.xyz * 0.12 + sun_radiance() * sun_up * (0.10 / PI);
}

// Vertical sky gradient prefiltered for a specular lobe of the given roughness.
fn sky_gradient(dir: vec3<f32>, roughness: f32) -> vec3<f32> {
    let up = clamp(dir.y, 0.0, 1.0);
    let sky = mix(frame.horizon_fog_start.xyz, frame.zenith_fog_density.xyz, pow(up, mix(0.52, 0.85, roughness)));
    let width = mix(0.03, 0.75, roughness);
    return mix(ground_radiance(), sky, smoothstep(-width, width * 0.6, dir.y));
}

// Prefiltered specular environment radiance including the solar aureole.
fn environment_specular(dir: vec3<f32>, roughness: f32) -> vec3<f32> {
    let mu = clamp(dot(dir, sun_direction()), -1.0, 1.0);
    let aureole = henyey_greenstein(mu, mix(0.82, 0.30, roughness));
    return sky_gradient(dir, roughness) * environment_scale() + sun_radiance() * aureole * 0.16;
}

// Cosine-convolved environment radiance (irradiance over pi).
fn environment_diffuse(n: vec3<f32>) -> vec3<f32> {
    let hemi = n.y * 0.5 + 0.5;
    let sky = mix(frame.horizon_fog_start.xyz, frame.zenith_fog_density.xyz, 0.30 + 0.35 * hemi);
    let base = mix(ground_radiance(), sky, smoothstep(0.0, 1.0, hemi));
    let toward_sun = dot(n, sun_direction()) * 0.5 + 0.5;
    return base * environment_scale() + sun_radiance() * toward_sun * toward_sun * 0.022;
}

// Exponential height fog integrated analytically along the view ray.
fn apply_fog(color: vec3<f32>, world_pos: vec3<f32>) -> vec3<f32> {
    let weight = frame.aerial_params.w;
    if (weight >= 1.0) {
        return apply_aerial(color, world_pos);
    }
    let cam = frame.camera_pos_time.xyz;
    let ray = world_pos - cam;
    let dist = length(ray);
    let dir = ray / max(dist, 1e-4);
    let falloff = max(frame.fog_color_falloff.w, 1e-4);
    let climb = falloff * ray.y;
    let mean_density = exp(-falloff * max(cam.y, 0.0))
        * select(1.0 - 0.5 * climb, (1.0 - exp(-climb)) / climb, abs(climb) > 1e-3);
    let travelled = max(dist - frame.horizon_fog_start.w, 0.0);
    let optical_depth = travelled * frame.zenith_fog_density.w * (0.45 + 0.55 * clamp(mean_density, 0.0, 4.0));
    let amount = min(1.0 - exp(-optical_depth), 0.94);
    let forward = henyey_greenstein(dot(dir, sun_direction()), 0.68);
    let inscatter = frame.fog_color_falloff.xyz + sun_radiance() * forward * 0.10;
    let artistic = mix(color, inscatter, amount);
    if (weight <= 0.0) { return artistic; }
    return mix(artistic, apply_aerial(color, world_pos), weight);
}
