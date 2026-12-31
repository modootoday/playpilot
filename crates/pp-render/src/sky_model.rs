//! Physically based clear-sky model driving a full day and night cycle.

use pp_base::Vec3;

use crate::atmosphere::AtmosphereParams;

const PLANET_RADIUS: f32 = 6_360_000.0;
const ATMOSPHERE_RADIUS: f32 = 6_420_000.0;
/// Rayleigh scattering per meter at sea level for red, green, and blue.
pub(crate) const RAYLEIGH: Vec3 = Vec3::new(5.802e-6, 13.558e-6, 33.1e-6);
pub(crate) const RAYLEIGH_SCALE_HEIGHT: f32 = 8_000.0;
pub(crate) const MIE_SCATTERING: f32 = 3.996e-6;
pub(crate) const MIE_EXTINCTION: f32 = 4.44e-6;
pub(crate) const MIE_SCALE_HEIGHT: f32 = 1_200.0;
pub(crate) const MIE_ANISOTROPY: f32 = 0.8;
const OZONE_ABSORPTION: Vec3 = Vec3::new(0.650e-6, 1.881e-6, 0.085e-6);
/// Top-of-atmosphere solar irradiance in renderer radiance units.
const SUN_IRRADIANCE: f32 = 7.0;
/// Direct moonlight relative to sunlight, raised far above reality to stay readable.
const MOON_RATIO: f32 = 0.16;
/// Ambient multiplier added at full night, standing in for eyes adapted to the dark.
const NIGHT_ADAPTATION: f32 = 0.84;

/// Extinction coefficients and scattering densities at an altitude.
struct Medium {
    rayleigh: f32,
    mie: f32,
    extinction: Vec3,
}

fn medium_at(altitude: f32) -> Medium {
    let rayleigh = (-altitude / RAYLEIGH_SCALE_HEIGHT).exp();
    let mie = (-altitude / MIE_SCALE_HEIGHT).exp();
    let ozone = (1.0 - (altitude - 25_000.0).abs() / 15_000.0).max(0.0);
    Medium {
        rayleigh,
        mie,
        extinction: RAYLEIGH * rayleigh
            + Vec3::splat(MIE_EXTINCTION * mie)
            + OZONE_ABSORPTION * ozone,
    }
}

/// Distance to a planet-centered sphere, or `None` when the ray misses it ahead.
fn sphere_exit(origin: Vec3, dir: Vec3, radius: f32) -> Option<(f32, f32)> {
    let b = origin.dot(dir);
    let disc = b * b - (origin.length_squared() - radius * radius);
    (disc >= 0.0).then(|| (-b - disc.sqrt(), -b + disc.sqrt()))
}

/// Fraction of light surviving from space to `origin` along `dir`, zero below the horizon.
fn transmittance(origin: Vec3, dir: Vec3) -> Vec3 {
    if sphere_exit(origin, dir, PLANET_RADIUS).is_some_and(|(near, _)| near > 0.0) {
        return Vec3::ZERO;
    }
    let Some((_, far)) = sphere_exit(origin, dir, ATMOSPHERE_RADIUS) else {
        return Vec3::ONE;
    };
    const STEPS: u32 = 24;
    let mut depth = Vec3::ZERO;
    let mut previous = 0.0;
    for step in 1..=STEPS {
        // Quadratic spacing concentrates samples in the dense lower atmosphere.
        let t = far * (step as f32 / STEPS as f32).powi(2);
        let altitude = (origin + dir * (0.5 * (previous + t))).length() - PLANET_RADIUS;
        depth += medium_at(altitude).extinction * (t - previous);
        previous = t;
    }
    (-depth).exp()
}

/// Single-scattered sky radiance seen from the ground along `dir`.
fn sky_radiance(dir: Vec3, sun_dir: Vec3) -> Vec3 {
    let origin = Vec3::new(0.0, PLANET_RADIUS + 50.0, 0.0);
    let Some((_, far)) = sphere_exit(origin, dir, ATMOSPHERE_RADIUS) else {
        return Vec3::ZERO;
    };
    let mu = dir.dot(sun_dir);
    let phase_rayleigh = 3.0 / (16.0 * core::f32::consts::PI) * (1.0 + mu * mu);
    let phase_mie = crate::atmosphere::henyey_greenstein(mu, MIE_ANISOTROPY);
    const STEPS: u32 = 24;
    let mut radiance = Vec3::ZERO;
    let mut through = Vec3::ONE;
    let mut previous = 0.0;
    for step in 1..=STEPS {
        let t = far * (step as f32 / STEPS as f32).powi(2);
        let length = t - previous;
        let point = origin + dir * (0.5 * (previous + t));
        previous = t;
        let medium = medium_at(point.length() - PLANET_RADIUS);
        let sun = transmittance(point, sun_dir);
        // Isotropic feedback stands in for the higher scattering orders.
        let feedback = 0.045;
        let scattered = RAYLEIGH * medium.rayleigh * (sun * phase_rayleigh + sun * feedback)
            + sun * (MIE_SCATTERING * medium.mie * phase_mie);
        radiance += through * scattered * length;
        through *= (-medium.extinction * length).exp();
    }
    radiance * SUN_IRRADIANCE
}

fn azimuth_average(elevation: f32, sun_dir: Vec3) -> Vec3 {
    const SAMPLES: u32 = 8;
    let (sin_e, cos_e) = elevation.sin_cos();
    (0..SAMPLES)
        .map(|i| {
            let (s, c) = (core::f32::consts::TAU * i as f32 / SAMPLES as f32).sin_cos();
            sky_radiance(Vec3::new(c * cos_e, sin_e, s * cos_e), sun_dir)
        })
        .sum::<Vec3>()
        / SAMPLES as f32
}

/// Unit direction toward the sun for a solar `hour` in `[0, 24)`, highest at 12.
pub fn sun_direction_at(hour: f32) -> Vec3 {
    let angle = (hour.rem_euclid(24.0) - 6.0) / 12.0 * core::f32::consts::PI;
    let (sin, cos) = angle.sin_cos();
    Vec3::new(cos * 0.92, sin * 0.88, -0.42).normalize()
}

/// Derives sky, sunlight, fog, and ambient settings for a solar `hour` in `[0, 24)`.
///
/// Daylight and twilight integrate Rayleigh, Mie, and ozone extinction through a spherical
/// atmosphere, so sunsets redden and the blue hour appears without hand-tuned colors. At night
/// the moon becomes the key light from the opposite side of the sky.
pub fn atmosphere_at_time(hour: f32) -> AtmosphereParams {
    let sun_dir = sun_direction_at(hour);
    let ground = Vec3::new(0.0, PLANET_RADIUS + 50.0, 0.0);
    let night_zenith = Vec3::new(0.0030, 0.0050, 0.0115);
    let night_horizon = Vec3::new(0.0120, 0.0170, 0.0295);

    let zenith = sky_radiance(Vec3::Y, sun_dir) + night_zenith;
    let mut horizon = azimuth_average(0.10, sun_dir) + night_horizon;
    // Single scattering turns low-sun haze green; higher orders wash that cast out.
    horizon.y = horizon.y.min(0.5 * (horizon.x + horizon.z));
    let sunlight = transmittance(ground, sun_dir) * SUN_IRRADIANCE * 0.5;

    // Crossfade the key light to the moon once direct sunlight has died out.
    let sun_strength = sunlight.max_element();
    let moonlight = Vec3::new(0.62, 0.74, 1.0) * (SUN_IRRADIANCE * 0.5 * MOON_RATIO);
    let (key_dir, key) = if sun_strength > moonlight.max_element() {
        (sun_dir, sunlight)
    } else {
        (
            Vec3::new(-sun_dir.x, sun_dir.y.abs().max(0.35), sun_dir.z).normalize(),
            moonlight,
        )
    };
    let intensity = key.max_element().max(1e-4);
    let daylight = (sun_strength / (SUN_IRRADIANCE * 0.5)).clamp(0.0, 1.0);
    let night = ((-sun_dir.y - 0.05) / 0.25).clamp(0.0, 1.0);
    let fog_color = horizon * 0.85 + zenith * 0.10;
    AtmosphereParams {
        zenith_color: zenith,
        horizon_color: horizon,
        ground_color: (horizon + key * key_dir.y.max(0.0) * 0.12) * Vec3::new(0.20, 0.17, 0.13),
        sun_direction: key_dir,
        sun_color: key / intensity,
        sun_intensity: intensity,
        fog_color,
        fog_density: 0.0070 - 0.0040 * daylight,
        fog_start: 18.0 + 22.0 * daylight,
        fog_end: 260.0 + 190.0 * daylight,
        ambient_intensity: 0.34 + 0.10 * daylight + NIGHT_ADAPTATION * night,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noon_is_blue_and_white_while_sunset_reddens() {
        let noon = atmosphere_at_time(12.0);
        assert!(noon.zenith_color.z > 2.0 * noon.zenith_color.x);
        assert!(noon.sun_color.z > 0.7);
        assert!(noon.sun_direction.y > 0.85);

        let sunset = atmosphere_at_time(17.6);
        assert!(sunset.sun_color.x > 2.0 * sunset.sun_color.z);
        assert!(sunset.sun_intensity < noon.sun_intensity);
        assert!(sunset.horizon_color.x > sunset.horizon_color.z);
    }

    #[test]
    fn night_uses_moonlight_from_above_the_horizon() {
        let night = atmosphere_at_time(0.0);
        assert!(night.sun_direction.y > 0.0);
        assert!(night.sun_color.z > night.sun_color.x);
        let noon = atmosphere_at_time(12.0);
        assert!(night.zenith_color.length() < 0.05 * noon.zenith_color.length());
        assert!(night.sun_intensity < 0.2 * noon.sun_intensity);
    }

    #[test]
    fn every_hour_yields_finite_positive_settings() {
        for quarter in 0..96 {
            let a = atmosphere_at_time(quarter as f32 * 0.25);
            for color in [a.zenith_color, a.horizon_color, a.sun_color, a.fog_color] {
                assert!(color.is_finite() && color.min_element() >= 0.0);
            }
            assert!((a.sun_direction.length() - 1.0).abs() < 1e-4);
            assert!(a.sun_intensity > 0.0 && a.fog_end > a.fog_start);
        }
    }
}
