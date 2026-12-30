//! Deterministic foliage scattering over terrain, wind sway, dynamic blade bending,
//! and brush-based patch painting/removal.

use std::f32::consts::TAU;

use pp_base::{EngineError, EngineResult, SeededRng, Vec3};
use serde::{Deserialize, Serialize};

use crate::terrain::HeightmapTerrain;

/// Single GPU-ready foliage instance anchored to the terrain surface.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FoliageInstance {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: f32,
    pub scale: f32,
    pub bend_dir: [f32; 2],
    pub bend_amount: f32,
}

/// Parameters controlling deterministic radial foliage scattering.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ScatterConfig {
    pub seed: u64,
    pub count: usize,
    pub min_radius: f32,
    pub max_radius: f32,
    pub max_slope: f32,
    pub min_scale: f32,
    pub max_scale: f32,
    pub center: [f32; 2],
}

impl Default for ScatterConfig {
    fn default() -> Self {
        Self {
            seed: 0xF011_A6E0_0001,
            count: 256,
            min_radius: 4.0,
            max_radius: 40.0,
            max_slope: 0.25,
            min_scale: 0.75,
            max_scale: 1.35,
            center: [0.0, 0.0],
        }
    }
}

/// Parameters for painting a circular foliage brush patch.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PaintPatchConfig {
    pub center_x: f32,
    pub center_z: f32,
    pub radius: f32,
    pub count: usize,
    pub max_slope: f32,
    pub seed: u64,
}

/// Manages instanced foliage placement, ambient wind sway, and interactor bending.
#[derive(Debug, Clone)]
pub struct FoliageSystem {
    instances: Vec<FoliageInstance>,
    wind_dir: [f32; 2],
    wind_strength: f32,
    wind_time: f32,
}

impl Default for FoliageSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl FoliageSystem {
    /// Creates an empty foliage system with default wind along `+X`.
    pub fn new() -> Self {
        Self {
            instances: Vec::new(),
            wind_dir: [1.0, 0.0],
            wind_strength: 0.0,
            wind_time: 0.0,
        }
    }

    /// Deterministically scatters foliage over `terrain` respecting radial and slope rules.
    pub fn scatter(terrain: &HeightmapTerrain, config: ScatterConfig) -> EngineResult<Self> {
        Self::scatter_masked(terrain, config, |_, _| u8::MAX)
    }

    /// Applies a world-space density mask to the seeded scatter. Zero excludes a point,
    /// 255 keeps it, and intermediate values thin candidates without moving survivors.
    pub fn scatter_masked(
        terrain: &HeightmapTerrain,
        config: ScatterConfig,
        mut density: impl FnMut(f32, f32) -> u8,
    ) -> EngineResult<Self> {
        if !config.min_radius.is_finite()
            || config.min_radius < 0.0
            || !(config.max_radius * config.max_radius).is_finite()
            || config.max_radius < config.min_radius
            || !config.max_slope.is_finite()
            || config.max_slope < 0.0
            || !config.min_scale.is_finite()
            || !config.max_scale.is_finite()
            || config.min_scale <= 0.0
            || config.max_scale < config.min_scale
            || !config.center[0].is_finite()
            || !config.center[1].is_finite()
        {
            return Err(EngineError::InvalidArgument(
                "invalid foliage scatter configuration".to_owned(),
            ));
        }

        let mut system = Self::new();
        if config.count == 0 {
            return Ok(system);
        }

        if config.count > 1_000_000 {
            return Err(EngineError::OutOfCapacity(
                "scatter exceeds one million candidates".into(),
            ));
        }
        system
            .instances
            .try_reserve_exact(config.count)
            .map_err(|_| EngineError::OutOfCapacity("foliage allocation failed".into()))?;
        let mut mask_rng = SeededRng::new(config.seed ^ 0x44A2_27A5_6C15_093B);
        let mut candidates = 0;
        let mut rng = SeededRng::new(config.seed);
        let (min_x, max_x, min_z, max_z) = terrain.world_bounds();
        let r_min_sq = config.min_radius * config.min_radius;
        let r_max_sq = config.max_radius * config.max_radius;
        let max_attempts = config.count.saturating_mul(16).max(16);

        for _ in 0..max_attempts {
            if candidates >= config.count {
                break;
            }
            let angle = rng.next_f32() * TAU;
            let u = rng.next_f32();
            let radius = (r_min_sq + u * (r_max_sq - r_min_sq)).sqrt();
            let x = config.center[0] + angle.cos() * radius;
            let z = config.center[1] + angle.sin() * radius;

            if x < min_x || x > max_x || z < min_z || z > max_z {
                continue;
            }
            if terrain.slope_at(x, z) > config.max_slope {
                continue;
            }

            let y = terrain.height_at(x, z);
            let yaw = rng.next_f32() * TAU;
            let scale = config.min_scale + rng.next_f32() * (config.max_scale - config.min_scale);
            candidates += 1;
            let threshold = density(x, z);
            let roll = (u64::from(mask_rng.next_u32()) * 255) >> 32;
            if roll >= u64::from(threshold) {
                continue;
            }
            system.instances.push(FoliageInstance {
                x,
                y,
                z,
                yaw,
                scale,
                bend_dir: [1.0, 0.0],
                bend_amount: 0.0,
            });
        }

        Ok(system)
    }

    #[inline]
    pub fn instances(&self) -> &[FoliageInstance] {
        &self.instances
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.instances.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }

    /// Sets the global wind direction (normalized internally) and strength.
    pub fn set_wind(&mut self, dir: [f32; 2], strength: f32) {
        let len = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
        if len.is_finite() && len > 1e-6 {
            self.wind_dir = [dir[0] / len, dir[1] / len];
        }
        if strength.is_finite() {
            self.wind_strength = strength.max(0.0);
        }
    }

    /// Current normalized wind direction.
    #[inline]
    pub const fn wind_dir(&self) -> [f32; 2] {
        self.wind_dir
    }

    /// Current ambient wind strength.
    #[inline]
    pub const fn wind_strength(&self) -> f32 {
        self.wind_strength
    }

    /// Advances ambient wind animation across all foliage instances.
    pub fn step_wind(&mut self, dt: f32) {
        if dt.is_finite() && dt > 0.0 {
            self.wind_time += dt;
        }
        for inst in &mut self.instances {
            let phase = self.wind_time * 2.2 + inst.x * 0.37 + inst.z * 0.29;
            let gust = 0.5 + 0.5 * phase.sin();
            let sway = (self.wind_strength * (0.35 + 0.65 * gust)).clamp(0.0, 1.0);
            inst.bend_dir = self.wind_dir;
            inst.bend_amount = sway;
        }
    }

    /// Bends blades near `pos` outward smoothly; blades outside `radius` return toward wind sway.
    pub fn update_interactor(&mut self, pos: Vec3, radius: f32) {
        if !pos.is_finite() || !radius.is_finite() || radius <= 0.0 {
            return;
        }
        let inv_r = 1.0 / radius;
        let wind_base = self.wind_strength.clamp(0.0, 1.0);

        for inst in &mut self.instances {
            let dx = inst.x - pos.x;
            let dz = inst.z - pos.z;
            let dist_sq = dx * dx + dz * dz;
            if dist_sq < radius * radius {
                let dist = dist_sq.sqrt();
                let dir = if dist > 1e-5 {
                    [dx / dist, dz / dist]
                } else {
                    self.wind_dir
                };
                let falloff = (1.0 - dist * inv_r).clamp(0.0, 1.0);
                let bend = falloff * falloff;
                inst.bend_dir = dir;
                inst.bend_amount = bend.max(wind_base);
            } else if wind_base <= 0.0 {
                inst.bend_amount *= 0.5;
                if inst.bend_amount < 1e-4 {
                    inst.bend_amount = 0.0;
                }
            }
        }
    }

    /// Deterministically paints additional instances inside a circular brush patch.
    pub fn paint_patch(&mut self, terrain: &HeightmapTerrain, config: PaintPatchConfig) -> usize {
        if config.count == 0
            || !config.center_x.is_finite()
            || !config.center_z.is_finite()
            || !config.radius.is_finite()
            || config.radius <= 0.0
            || !config.max_slope.is_finite()
            || config.max_slope < 0.0
        {
            return 0;
        }
        let mut rng = SeededRng::new(config.seed);
        let (min_x, max_x, min_z, max_z) = terrain.world_bounds();
        let max_attempts = config.count.saturating_mul(16).max(16);
        let mut added = 0;

        for _ in 0..max_attempts {
            if added >= config.count {
                break;
            }
            let angle = rng.next_f32() * TAU;
            let dist = rng.next_f32().sqrt() * config.radius;
            let x = config.center_x + angle.cos() * dist;
            let z = config.center_z + angle.sin() * dist;
            if x < min_x || x > max_x || z < min_z || z > max_z {
                continue;
            }
            if terrain.slope_at(x, z) > config.max_slope {
                continue;
            }
            let y = terrain.height_at(x, z);
            self.instances.push(FoliageInstance {
                x,
                y,
                z,
                yaw: rng.next_f32() * TAU,
                scale: 0.75 + rng.next_f32() * 0.6,
                bend_dir: self.wind_dir,
                bend_amount: 0.0,
            });
            added += 1;
        }
        added
    }

    /// Removes all foliage instances within horizontal `radius` of `(center_x, center_z)`.
    pub fn remove_in_radius(&mut self, center_x: f32, center_z: f32, radius: f32) -> usize {
        if !center_x.is_finite() || !center_z.is_finite() || !radius.is_finite() || radius < 0.0 {
            return 0;
        }
        let r_sq = radius * radius;
        let before = self.instances.len();
        self.instances.retain(|inst| {
            let dx = inst.x - center_x;
            let dz = inst.z - center_z;
            dx * dx + dz * dz > r_sq
        });
        before - self.instances.len()
    }
}
