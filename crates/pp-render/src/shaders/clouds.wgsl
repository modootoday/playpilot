// Half-resolution raymarched cloud layer: rgb = in-scattered light, a = transmittance.

@group(1) @binding(0)
var cloud_noise: texture_3d<f32>;
@group(1) @binding(1)
var noise_sampler: sampler;
@group(1) @binding(2)
var depth_tex: texture_depth_2d;

const SHELL_RADIUS: f32 = 650000.0;
const LAYER_BOTTOM: f32 = 1500.0;
const LAYER_TOP: f32 = 3300.0;
const VIEW_STEPS: i32 = 30;
const LIGHT_STEPS: i32 = 4;
const EXTINCTION: f32 = 0.020;

// Distance along a ray from sea level to a spherical shell at the given altitude.
fn shell_distance(up: f32, altitude: f32) -> f32 {
    let b = SHELL_RADIUS * up;
    return sqrt(b * b + altitude * (2.0 * SHELL_RADIUS + altitude)) - b;
}

fn layer_height(p: vec3<f32>) -> f32 {
    let curvature = dot(p.xz, p.xz) / (2.0 * SHELL_RADIUS);
    return clamp((p.y + curvature - LAYER_BOTTOM) / (LAYER_TOP - LAYER_BOTTOM), 0.0, 1.0);
}

fn remap01(v: f32, lo: f32, hi: f32) -> f32 {
    return clamp((v - lo) / max(hi - lo, 1e-4), 0.0, 1.0);
}

fn cloud_density(p: vec3<f32>, detailed: bool) -> f32 {
    let h = layer_height(p);
    let drift = p + vec3<f32>(14.0, 0.0, 6.0) * frame.camera_pos_time.w;
    let weather = textureSampleLevel(cloud_noise, noise_sampler, vec3<f32>(drift.xz / 41000.0, 0.37).xzy, 0.0).r;
    let coverage = clamp(frame.counts.z + (weather - 0.66) * 1.3, 0.0, 1.0);
    let shape = textureSampleLevel(cloud_noise, noise_sampler, drift / vec3<f32>(6400.0, 6400.0, 6400.0), 0.0);
    let billow = dot(shape.gba, vec3<f32>(0.55, 0.30, 0.15));
    let profile = smoothstep(0.0, 0.16, h) * smoothstep(1.0, 0.35, h);
    let base = remap01(shape.r, 0.30 * (1.0 - billow), 1.0) * profile;
    var density = clamp((base - mix(0.92, 0.42, coverage)) * 4.5, 0.0, 1.0);
    if (detailed && density > 0.0) {
        let detail = textureSampleLevel(cloud_noise, noise_sampler, drift / 1200.0 + vec3<f32>(0.0, frame.camera_pos_time.w * 0.004, 0.0), 0.0);
        let erosion = dot(detail.gba, vec3<f32>(0.50, 0.32, 0.18));
        // Wispy at the base, billowy toward the top.
        density = remap01(density, mix(erosion, 1.0 - erosion, clamp(h * 4.0, 0.0, 1.0)) * 0.78, 1.0);
    }
    return density;
}

// Nine evenly spread start offsets in a 3x3 tile. The sky averages exactly one tile, which
// leaves no trace of the pattern and nine times as many samples along the ray.
fn march_offset(frag_xy: vec2<f32>) -> f32 {
    let p = vec2<u32>(frag_xy);
    let rank = 3u * ((p.x + p.y) % 3u) + (p.x + 2u * p.y) % 3u;
    return (f32(rank) + 0.5) / 9.0;
}

@fragment
fn fs_main(in: FullscreenOut) -> @location(0) vec4<f32> {
    let clear = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    let dir = view_ray(in.uv);
    if (dir.y <= 0.012 || frame.counts.z <= 0.0) {
        return clear;
    }
    // Skip pixels that stay hidden behind geometry even after bilinear upsampling.
    let dims = vec2<i32>(textureDimensions(depth_tex));
    let center = vec2<i32>(in.uv * vec2<f32>(dims));
    var has_sky = false;
    for (var i = 0; i < 9; i = i + 1) {
        let offset = vec2<i32>(i % 3 - 1, i / 3 - 1) * 2;
        has_sky = has_sky || depth_is_clear(textureLoad(depth_tex, clamp(center + offset, vec2<i32>(0), dims - vec2<i32>(1)), 0));
    }
    if (!has_sky) {
        return clear;
    }

    let entry = shell_distance(dir.y, LAYER_BOTTOM);
    let span = min(shell_distance(dir.y, LAYER_TOP) - entry, 7500.0);
    let dt = span / f32(VIEW_STEPS);
    let sun = sun_direction();
    let mu = dot(dir, sun);
    // Forward lobe for the silver lining, backward lobe for bulk brightness.
    let phase = mix(henyey_greenstein(mu, -0.25), henyey_greenstein(mu, 0.72), 0.45) + 0.035;
    let sunlight = sun_radiance() * phase * 4.2;
    let zenith = frame.zenith_fog_density.xyz;
    let horizon = frame.horizon_fog_start.xyz;
    let ambient_top = mix(zenith, vec3<f32>(luminance(zenith)), 0.45) * 1.15 + mix(horizon, vec3<f32>(luminance(horizon)), 0.45) * 0.55;
    let ambient_base = ambient_top * 0.42 + frame.ground_fog_end.xyz * 0.40;

    var t = entry + dt * march_offset(in.clip_pos.xy);
    var light = vec3<f32>(0.0);
    var transmittance = 1.0;
    var depth_sum = 0.0;
    var depth_weight = 0.0;
    for (var i = 0; i < VIEW_STEPS; i = i + 1) {
        let p = dir * t;
        let density = cloud_density(p, true);
        if (density > 0.004) {
            var sun_depth = 0.0;
            var reach = 70.0;
            for (var j = 0; j < LIGHT_STEPS; j = j + 1) {
                sun_depth = sun_depth + cloud_density(p + sun * reach, false) * reach;
                reach = reach * 2.0;
            }
            sun_depth = sun_depth * EXTINCTION * 0.42;
            // Two attenuation octaves approximate multiple scattering inside thick clouds.
            let reaching = exp(-sun_depth) + 0.28 * exp(-sun_depth * 0.22);
            let powder = 1.0 - 0.62 * exp(-density * 9.0) * clamp(0.5 - 0.5 * mu, 0.0, 1.0);
            let ambient = mix(ambient_base, ambient_top, layer_height(p));
            let step_through = exp(-density * EXTINCTION * dt);
            let absorbed = transmittance * (1.0 - step_through);
            light = light + (sunlight * reaching * powder + ambient) * absorbed;
            depth_sum = depth_sum + t * absorbed;
            depth_weight = depth_weight + absorbed;
            transmittance = transmittance * step_through;
            if (transmittance < 0.015) {
                transmittance = 0.0;
                break;
            }
        }
        t = t + dt;
    }

    // Aerial perspective dissolves distant clouds into the horizon.
    let opacity = 1.0 - transmittance;
    let mean_distance = depth_sum / max(depth_weight, 1e-4);
    let clarity = exp(-max(mean_distance - 2500.0, 0.0) / 11000.0);
    return vec4<f32>(light * clarity, 1.0 - opacity * clarity);
}
