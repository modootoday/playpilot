//! Tileable 3D Perlin-Worley noise volume that shapes raymarched clouds.

use pp_base::Vec3;

/// Edge length of the volume returned by [`generate_cloud_noise`].
pub const CLOUD_NOISE_SIZE: u32 = 48;

/// Scrambles a wrapped lattice cell; `layer` decorrelates noise layers sharing a period.
fn hash(cell: [i32; 3], period: i32, layer: u32) -> u32 {
    let mut h = layer.wrapping_mul(0x9e37_79b9);
    for axis in cell {
        h = (h ^ axis.rem_euclid(period) as u32).wrapping_mul(0x85eb_ca6b);
        h = (h ^ (h >> 15)).wrapping_mul(0xc2b2_ae35);
    }
    h ^ (h >> 16)
}

fn unit(bits: u32) -> f32 {
    (bits & 0xffff) as f32 / 65_535.0
}

/// Gradient noise in roughly `[-1, 1]` repeating every `period` cells.
fn perlin(p: Vec3, period: i32, layer: u32) -> f32 {
    let base = p.floor();
    let f = p - base;
    let fade = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    let corner = |dx: i32, dy: i32, dz: i32| {
        let cell = [base.x as i32 + dx, base.y as i32 + dy, base.z as i32 + dz];
        let h = hash(cell, period, layer);
        let gradient = Vec3::new(
            unit(h) * 2.0 - 1.0,
            unit(h >> 8) * 2.0 - 1.0,
            unit(h >> 16) * 2.0 - 1.0,
        );
        gradient.dot(f - Vec3::new(dx as f32, dy as f32, dz as f32))
    };
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let plane = |dz: i32| {
        lerp(
            lerp(corner(0, 0, dz), corner(1, 0, dz), fade.x),
            lerp(corner(0, 1, dz), corner(1, 1, dz), fade.x),
            fade.y,
        )
    };
    lerp(plane(0), plane(1), fade.z)
}

/// Inverted cellular noise in `[0, 1]`, one at feature points, repeating every `period` cells.
fn worley(p: Vec3, period: i32, layer: u32) -> f32 {
    let base = p.floor();
    let f = p - base;
    let mut nearest = 1.0_f32;
    for dz in -1..=1 {
        for dy in -1..=1 {
            for dx in -1..=1 {
                let cell = [base.x as i32 + dx, base.y as i32 + dy, base.z as i32 + dz];
                let h = hash(cell, period, layer);
                let point = Vec3::new(dx as f32, dy as f32, dz as f32)
                    + Vec3::new(unit(h), unit(h >> 8), unit(h >> 16));
                nearest = nearest.min((point - f).length_squared());
            }
        }
    }
    1.0 - nearest.sqrt()
}

/// Generates `CLOUD_NOISE_SIZE`³ RGBA8 texels tiling seamlessly on every axis.
///
/// Red holds the billowy Perlin-Worley base shape. Green, blue, and alpha hold inverted
/// Worley noise of rising frequency for eroding cloud edges.
pub fn generate_cloud_noise() -> Vec<u8> {
    let n = CLOUD_NOISE_SIZE;
    let mut texels = Vec::with_capacity((n * n * n * 4) as usize);
    for z in 0..n {
        for y in 0..n {
            for x in 0..n {
                let p = Vec3::new(x as f32, y as f32, z as f32) / n as f32;
                let cellular =
                    [4, 8, 14].map(|freq| worley(p * freq as f32, freq, 11 + freq as u32));
                let gradient = perlin(p * 4.0, 4, 3)
                    + 0.5 * perlin(p * 8.0, 8, 5)
                    + 0.25 * perlin(p * 16.0, 16, 7);
                let gradient = (gradient * 0.75 + 0.5).clamp(0.0, 1.0);
                // Dilating Perlin noise by Worley keeps it connected but gives it billows.
                let billow = cellular[0] * 0.65 + cellular[1] * 0.35;
                let base = billow + gradient * (1.0 - billow);
                let quantize = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                texels.extend([
                    quantize(base),
                    quantize(cellular[0]),
                    quantize(cellular[1]),
                    quantize(cellular[2]),
                ]);
            }
        }
    }
    texels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_tiles_and_spans_a_useful_range() {
        for probe in [Vec3::new(0.3, 1.7, 2.2), Vec3::new(3.9, 0.1, 3.4)] {
            let wrapped = probe + Vec3::new(4.0, -4.0, 8.0);
            assert!((worley(probe, 4, 1) - worley(wrapped, 4, 1)).abs() < 1e-4);
            assert!((perlin(probe, 4, 1) - perlin(wrapped, 4, 1)).abs() < 1e-4);
        }
        let texels = generate_cloud_noise();
        assert_eq!(texels.len(), (CLOUD_NOISE_SIZE.pow(3) * 4) as usize);
        for channel in 0..4 {
            let values = || texels.iter().skip(channel).step_by(4);
            assert!(values().max() > Some(&200));
            assert!(values().min() < Some(&110));
        }
    }
}
