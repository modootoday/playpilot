// Opt-in flat lower-atmosphere view transfer. Reference coefficients come
// from sky_model.rs, packed in FrameUniforms, in inverse meters.
struct AerialTransfer {
    transmittance: vec3<f32>,
    inscatter: vec3<f32>,
};

// Stable (1-exp(-x))/x for nonnegative optical depth or normalized height.
fn exponential_mean(x: f32) -> f32 {
    if (x < 0.01) {
        return 1.0 - 0.5 * x + x * x / 6.0;
    }
    return (1.0 - exp(-x)) / x;
}

// Integral of exp(-max(height,0)/H) along a straight view segment in meters.
// Order endpoints so only nonpositive exponential arguments are evaluated.
fn aerial_column(distance: f32, h0: f32, h1: f32, scale_height: f32) -> f32 {
    let lo = min(h0, h1);
    let hi = max(h0, h1);
    if (hi <= 0.0) {
        return distance;
    }
    if (lo >= 0.0) {
        return distance * exp(-lo / scale_height) * exponential_mean((hi - lo) / scale_height);
    }
    // A segment crossing sea level has a constant-density lower fraction.
    let below = -lo / (hi - lo);
    return distance * (below + (1.0 - below) * exponential_mean(hi / scale_height));
}

fn aerial_transfer(world_pos: vec3<f32>) -> AerialTransfer {
    let identity = AerialTransfer(vec3<f32>(1.0), vec3<f32>(0.0));
    if (!aerial_enabled()) {
        return identity;
    }
    let ray = world_pos - frame.camera_pos_time.xyz;
    let distance = length(ray);
    // Also rejects NaN/infinite geometry. The flat lower-atmosphere model
    // is not meaningful at astronomical distances.
    if (!(distance > 0.0 && distance <= 1.0e8)) {
        return identity;
    }
    let altitude = frame.aerial_params.z;
    let target_altitude = altitude + ray.y;
    let r_column = aerial_column(distance, altitude, target_altitude, frame.aerial_rayleigh.w);
    let m_column = aerial_column(distance, altitude, target_altitude, frame.aerial_mie.z);
    let r_tau = frame.aerial_rayleigh.xyz * (r_column * frame.aerial_params.x);
    let m_tau = frame.aerial_mie.y * (m_column * frame.aerial_params.y);
    let m_scatter = frame.aerial_mie.x * (m_column * frame.aerial_params.y);
    let tau = r_tau + vec3<f32>(m_tau);
    let through = exp(-tau);
    let mu = clamp(dot(ray / distance, sun_direction()), -1.0, 1.0);
    let phase_r = 3.0 * (1.0 + mu * mu) / (16.0 * PI);
    let phase_m = henyey_greenstein(mu, frame.aerial_mie.w);
    // The existing key is already attenuated (or an artistic moon), so do
    // not attenuate it a second time. Approximate its incident radiance as
    // constant over the path. Treat the existing sky gradient as isotropic
    // incident radiance. Species' column-averaged source is integrated with
    // Beer-Lambert; no spherical ozone or multiple-order integration.
    let key = max(sun_radiance(), vec3<f32>(0.0));
    let ambient = max(0.5 * (frame.zenith_fog_density.xyz + frame.horizon_fog_start.xyz), vec3<f32>(0.0));
    let source_tau = key * (r_tau * phase_r + vec3<f32>(m_scatter * phase_m))
        + ambient * (r_tau + vec3<f32>(m_scatter));
    let airlight = source_tau * vec3<f32>(
        exponential_mean(tau.x), exponential_mean(tau.y), exponential_mean(tau.z));
    return AerialTransfer(through, airlight);
}

fn apply_aerial(color: vec3<f32>, world_pos: vec3<f32>) -> vec3<f32> {
    let transfer = aerial_transfer(world_pos);
    return color * transfer.transmittance + transfer.inscatter;
}

// Effects previously received no artistic transfer. Blend physical
// transmittance against identity and physical airlight against zero.
fn weighted_aerial_transfer(world_pos: vec3<f32>) -> AerialTransfer {
    let transfer = aerial_transfer(world_pos);
    let weight = frame.aerial_params.w;
    if (weight <= 0.0 || weight >= 1.0) { return transfer; }
    return AerialTransfer(mix(vec3<f32>(1.0), transfer.transmittance, weight),
                          transfer.inscatter * weight);
}