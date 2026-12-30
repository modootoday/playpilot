//! Deterministic heightmap terrain generation, bilinear sampling, biome weights,
//! brush sculpting with sparse undo/redo deltas, and `.ppfh` binary codec reuse.

use pp_assets::{HeightfieldChunk, decode_heightfield, encode_heightfield};
use pp_base::{EngineError, EngineResult, SeededRng, Vec3, fnv1a_64};
use serde::{Deserialize, Serialize};

const MAX_UNDO_STEPS: usize = 64;

/// Sculpting brush operation mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TerrainBrushMode {
    Raise,
    Lower,
    Smooth,
    Flatten,
}

/// Parameters for a single terrain sculpting stroke.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TerrainBrush {
    pub mode: TerrainBrushMode,
    pub radius: f32,
    pub strength: f32,
    pub target_height: f32,
}

/// Normalized biome blending weights derived from height and slope.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BiomeWeights {
    pub meadow: f32,
    pub earth: f32,
    pub slate: f32,
    pub snow: f32,
}

impl BiomeWeights {
    /// Sum of all four biome weights (approximately `1.0`).
    #[inline]
    pub fn sum(self) -> f32 {
        self.meadow + self.earth + self.slate + self.snow
    }
}

/// Configuration for deterministic multi-octave fBm + ridge terrain generation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TerrainConfig {
    pub width: u32,
    pub depth: u32,
    pub cell_size: f32,
    pub seed: u64,
    pub base_height: f32,
    pub amplitude: f32,
    pub frequency: f32,
    pub octaves: u32,
    pub ridge_weight: f32,
    pub flat_center_radius: f32,
    pub flat_blend_radius: f32,
}

impl Default for TerrainConfig {
    fn default() -> Self {
        Self {
            width: 65,
            depth: 65,
            cell_size: 2.0,
            seed: 0x5EED_CAFE_0001,
            base_height: 0.0,
            amplitude: 16.0,
            frequency: 0.025,
            octaves: 4,
            ridge_weight: 0.35,
            flat_center_radius: 10.0,
            flat_blend_radius: 26.0,
        }
    }
}

#[derive(Debug, Clone)]
struct BrushDelta {
    /// Sparse list of `(linear_index, before_height, after_height)`.
    entries: Vec<(usize, f32, f32)>,
}

/// Centered heightmap terrain supporting deterministic noise generation,
/// sculpting with sparse undo/redo deltas, biome classification, and `.ppfh` I/O.
#[derive(Debug, Clone)]
pub struct HeightmapTerrain {
    width: u32,
    depth: u32,
    cell_size: f32,
    heights: Vec<f32>,
    range: std::sync::OnceLock<(f32, f32)>,
    undo_stack: Vec<BrushDelta>,
    redo_stack: Vec<BrushDelta>,
}

impl HeightmapTerrain {
    /// Generates a deterministic terrain using multi-octave fBm mixed with ridge noise.
    pub fn generate(config: TerrainConfig) -> EngineResult<Self> {
        validate_dimensions(config.width, config.depth, config.cell_size)?;
        if !(1..=32).contains(&config.octaves) {
            return Err(EngineError::InvalidArgument(
                "terrain octaves must be in 1..=32".to_owned(),
            ));
        }
        if !config.base_height.is_finite()
            || !config.amplitude.is_finite()
            || !config.frequency.is_finite()
            || config.frequency <= 0.0
            || !config.ridge_weight.is_finite()
            || !config.flat_center_radius.is_finite()
            || config.flat_center_radius < 0.0
            || !config.flat_blend_radius.is_finite()
            || config.flat_blend_radius < 0.0
        {
            return Err(EngineError::InvalidArgument(
                "terrain config parameters must be finite and within valid bounds".to_owned(),
            ));
        }

        let perm = build_perm_table(config.seed);
        let ridge_weight = config.ridge_weight.clamp(0.0, 1.0);
        let blend_end = config.flat_center_radius.max(config.flat_blend_radius);
        let half_w = (config.width - 1) as f32 * config.cell_size * 0.5;
        let half_d = (config.depth - 1) as f32 * config.cell_size * 0.5;

        let total = (config.width as usize)
            .checked_mul(config.depth as usize)
            .ok_or_else(|| EngineError::OutOfCapacity("terrain grid size overflow".to_owned()))?;
        let max_lattice =
            half_w.max(half_d) * config.frequency * (1u32 << (config.octaves - 1)) as f32;
        if max_lattice >= i32::MAX as f32 || total > 4096 * 4096 {
            return Err(EngineError::OutOfCapacity(
                "terrain exceeds lattice or 16M sample limit".into(),
            ));
        }
        let mut heights = Vec::new();
        heights
            .try_reserve_exact(total)
            .map_err(|_| EngineError::OutOfCapacity("height grid allocation failed".into()))?;

        for gz in 0..config.depth {
            let wz = gz as f32 * config.cell_size - half_d;
            for gx in 0..config.width {
                let wx = gx as f32 * config.cell_size - half_w;
                let r = (wx * wx + wz * wz).sqrt();

                let mask = if r <= config.flat_center_radius {
                    0.0
                } else if r >= blend_end || blend_end <= config.flat_center_radius {
                    1.0
                } else {
                    let t =
                        (r - config.flat_center_radius) / (blend_end - config.flat_center_radius);
                    t * t * (3.0 - 2.0 * t)
                };

                let fbm = sample_fbm(
                    &perm,
                    wx * config.frequency,
                    wz * config.frequency,
                    config.octaves,
                );
                let ridge = sample_ridge(
                    &perm,
                    wx * config.frequency * 0.85,
                    wz * config.frequency * 0.85,
                    config.octaves,
                );
                let blended = fbm * (1.0 - ridge_weight) + (ridge * 2.0 - 1.0) * ridge_weight;
                let h = config.base_height + blended * config.amplitude * mask;
                if !h.is_finite() {
                    return Err(EngineError::InvalidArgument(
                        "generated non-finite height".into(),
                    ));
                }
                heights.push(h);
            }
        }

        Ok(Self {
            width: config.width,
            depth: config.depth,
            cell_size: config.cell_size,
            heights,
            range: std::sync::OnceLock::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    /// Constructs a terrain from raw row-major finite height samples.
    pub fn from_heights(
        width: u32,
        depth: u32,
        cell_size: f32,
        heights: Vec<f32>,
    ) -> EngineResult<Self> {
        validate_dimensions(width, depth, cell_size)?;
        let expected = (width as usize)
            .checked_mul(depth as usize)
            .ok_or_else(|| EngineError::OutOfCapacity("terrain grid size overflow".to_owned()))?;
        if heights.len() != expected {
            return Err(EngineError::InvalidArgument(format!(
                "height sample count mismatch: expected {expected}, got {}",
                heights.len()
            )));
        }
        if let Some((idx, &val)) = heights.iter().enumerate().find(|(_, v)| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(format!(
                "terrain contains non-finite height at index {idx}: {val}"
            )));
        }
        Ok(Self {
            width,
            depth,
            cell_size,
            heights,
            range: std::sync::OnceLock::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    #[inline]
    pub const fn width(&self) -> u32 {
        self.width
    }

    #[inline]
    pub const fn depth(&self) -> u32 {
        self.depth
    }

    #[inline]
    pub const fn cell_size(&self) -> f32 {
        self.cell_size
    }

    #[inline]
    pub fn heights(&self) -> &[f32] {
        &self.heights
    }

    /// Returns `(min_x, max_x, min_z, max_z)` world-space horizontal bounds.
    #[inline]
    pub fn world_bounds(&self) -> (f32, f32, f32, f32) {
        let half_w = (self.width - 1) as f32 * self.cell_size * 0.5;
        let half_d = (self.depth - 1) as f32 * self.cell_size * 0.5;
        (-half_w, half_w, -half_d, half_d)
    }

    /// Returns the raw height sample at integer grid coordinate `(gx, gz)`.
    pub fn sample_grid(&self, gx: u32, gz: u32) -> Option<f32> {
        if gx >= self.width || gz >= self.depth {
            return None;
        }
        let idx = gz as usize * self.width as usize + gx as usize;
        self.heights.get(idx).copied()
    }

    /// Bilinearly interpolated height at world position `(x, z)`, clamped to bounds.
    pub fn height_at(&self, x: f32, z: f32) -> f32 {
        let (min_x, _, min_z, _) = self.world_bounds();
        let fx = ((x - min_x) / self.cell_size).clamp(0.0, (self.width - 1) as f32);
        let fz = ((z - min_z) / self.cell_size).clamp(0.0, (self.depth - 1) as f32);

        let x0 = fx.floor() as u32;
        let z0 = fz.floor() as u32;
        let x1 = (x0 + 1).min(self.width - 1);
        let z1 = (z0 + 1).min(self.depth - 1);

        let tx = fx - x0 as f32;
        let tz = fz - z0 as f32;

        let w = self.width as usize;
        let h00 = self.heights[z0 as usize * w + x0 as usize];
        let h10 = self.heights[z0 as usize * w + x1 as usize];
        let h01 = self.heights[z1 as usize * w + x0 as usize];
        let h11 = self.heights[z1 as usize * w + x1 as usize];

        let hx0 = h00 + (h10 - h00) * tx;
        let hx1 = h01 + (h11 - h01) * tx;
        hx0 + (hx1 - hx0) * tz
    }

    /// Unit surface normal at `(x, z)` estimated via central finite differences.
    pub fn normal_at(&self, x: f32, z: f32) -> Vec3 {
        let eps = self.cell_size.max(0.01) * 0.5;
        let h_l = self.height_at(x - eps, z);
        let h_r = self.height_at(x + eps, z);
        let h_d = self.height_at(x, z - eps);
        let h_u = self.height_at(x, z + eps);
        Vec3::new(h_l - h_r, 2.0 * eps, h_d - h_u).normalize_or(Vec3::Y)
    }

    /// Normalized slope in `[0.0, 1.0]` (`1.0 - normal.y`), where `0.0` is flat and `1.0` is vertical.
    pub fn slope_at(&self, x: f32, z: f32) -> f32 {
        (1.0 - self.normal_at(x, z).y.clamp(0.0, 1.0)).clamp(0.0, 1.0)
    }

    /// Slope angle in radians at `(x, z)`.
    pub fn slope_radians_at(&self, x: f32, z: f32) -> f32 {
        self.normal_at(x, z).y.clamp(-1.0, 1.0).acos()
    }

    /// Computes normalized biome blending weights from world position height and slope.
    pub fn biome_weights_at(&self, x: f32, z: f32) -> BiomeWeights {
        let h = self.height_at(x, z);
        let slope = self.slope_at(x, z);

        let &(min_h, max_h) = self.range.get_or_init(|| self.height_range());
        let span = (max_h - min_h).max(1.0);
        let norm_h = ((h - min_h) / span).clamp(0.0, 1.0);

        let snow_raw = smoothstep(0.68, 0.90, norm_h) * (1.0 - smoothstep(0.30, 0.65, slope));
        let slate_raw = smoothstep(0.18, 0.45, slope);
        let earth_raw = smoothstep(0.06, 0.25, slope) * (1.0 - slate_raw * 0.6)
            + smoothstep(0.50, 0.72, norm_h) * 0.35;
        let meadow_raw =
            (1.0 - smoothstep(0.12, 0.32, slope)) * (1.0 - smoothstep(0.45, 0.75, norm_h));

        let total = meadow_raw + earth_raw + slate_raw + snow_raw;
        if total <= 1e-6 {
            return BiomeWeights {
                meadow: 1.0,
                earth: 0.0,
                slate: 0.0,
                snow: 0.0,
            };
        }
        let inv = 1.0 / total;
        BiomeWeights {
            meadow: meadow_raw * inv,
            earth: earth_raw * inv,
            slate: slate_raw * inv,
            snow: snow_raw * inv,
        }
    }

    /// Bakes synchronous thermal erosion into a new terrain without brush history.
    /// Each cardinal edge exchanges one eighth of the rise above the talus slope.
    /// The outer boundary is closed. Scratch space is one additional height grid.
    pub fn eroded(&self, iterations: u32, talus_slope: f32) -> EngineResult<Self> {
        if !talus_slope.is_finite() || talus_slope < 0.0 || iterations > 1024 {
            return Err(EngineError::InvalidArgument(
                "expected finite nonnegative slope and at most 1024 iterations".into(),
            ));
        }
        let mut current = Vec::new();
        let mut next = Vec::new();
        for grid in [&mut current, &mut next] {
            grid.try_reserve_exact(self.heights.len())
                .map_err(|_| EngineError::OutOfCapacity("erosion grid allocation failed".into()))?;
        }
        current.extend_from_slice(&self.heights);
        let threshold = f64::from(talus_slope) * f64::from(self.cell_size);
        let w = self.width as usize;
        for _ in 0..iterations {
            next.clear();
            for (i, &height) in current.iter().enumerate() {
                let center = f64::from(height);
                let mut result = center;
                let mut exchange = |j: usize| {
                    let diff = f64::from(current[j]) - center;
                    result += (diff.abs() - threshold).max(0.0).copysign(diff) * 0.125;
                };
                if i % w != 0 {
                    exchange(i - 1);
                }
                if i % w != w - 1 {
                    exchange(i + 1);
                }
                if i >= w {
                    exchange(i - w);
                }
                if i < current.len() - w {
                    exchange(i + w);
                }
                next.push(result as f32);
            }
            std::mem::swap(&mut current, &mut next);
        }
        Self::from_heights(self.width, self.depth, self.cell_size, current)
    }

    /// Applies a sculpting brush centered at `(x, z)` and pushes a sparse undo delta.
    ///
    /// Returns the number of grid vertices modified.
    pub fn apply_brush(&mut self, x: f32, z: f32, brush: TerrainBrush) -> usize {
        if !x.is_finite()
            || !z.is_finite()
            || !brush.radius.is_finite()
            || brush.radius <= 0.0
            || !brush.strength.is_finite()
            || !brush.target_height.is_finite()
        {
            return 0;
        }

        let (min_x, _, min_z, _) = self.world_bounds();
        let gx_min = (((x - brush.radius - min_x) / self.cell_size).floor() as isize).max(0) as u32;
        let gx_max = (((x + brush.radius - min_x) / self.cell_size).ceil() as isize)
            .max(0)
            .min((self.width - 1) as isize) as u32;
        let gz_min = (((z - brush.radius - min_z) / self.cell_size).floor() as isize).max(0) as u32;
        let gz_max = (((z + brush.radius - min_z) / self.cell_size).ceil() as isize)
            .max(0)
            .min((self.depth - 1) as isize) as u32;

        let w = self.width as usize;
        let mut entries = Vec::new();

        for gz in gz_min..=gz_max {
            let wz = min_z + gz as f32 * self.cell_size;
            let dz = wz - z;
            for gx in gx_min..=gx_max {
                let wx = min_x + gx as f32 * self.cell_size;
                let dx = wx - x;
                let dist = (dx * dx + dz * dz).sqrt();
                if dist >= brush.radius {
                    continue;
                }
                let t = 1.0 - dist / brush.radius;
                let falloff = t * t;
                let idx = gz as usize * w + gx as usize;
                let old_h = self.heights[idx];

                let new_h = match brush.mode {
                    TerrainBrushMode::Raise => old_h + brush.strength * falloff,
                    TerrainBrushMode::Lower => old_h - brush.strength * falloff,
                    TerrainBrushMode::Flatten => {
                        let alpha = (brush.strength * falloff).clamp(0.0, 1.0);
                        old_h + (brush.target_height - old_h) * alpha
                    }
                    TerrainBrushMode::Smooth => {
                        let avg = neighbor_average(&self.heights, self.width, self.depth, gx, gz);
                        let alpha = (brush.strength * falloff).clamp(0.0, 1.0);
                        old_h + (avg - old_h) * alpha
                    }
                };

                if new_h.is_finite() && (new_h - old_h).abs() > 0.0 {
                    entries.push((idx, old_h, new_h));
                }
            }
        }

        if entries.is_empty() {
            return 0;
        }
        // Delay writes until every smoothing sample has read the original surface.
        for &(idx, _, height) in &entries {
            self.heights[idx] = height;
        }
        self.range.take();
        let modified = entries.len();
        self.undo_stack.push(BrushDelta { entries });
        if self.undo_stack.len() > MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
        modified
    }

    /// Reverts the most recent sculpting brush stroke. Returns `false` if history is empty.
    pub fn undo_brush(&mut self) -> bool {
        let Some(delta) = self.undo_stack.pop() else {
            return false;
        };
        self.range.take();
        for &(idx, before, _) in delta.entries.iter().rev() {
            if let Some(slot) = self.heights.get_mut(idx) {
                *slot = before;
            }
        }
        self.redo_stack.push(delta);
        true
    }

    /// Re-applies the most recently undone sculpting stroke. Returns `false` if none exists.
    pub fn redo_brush(&mut self) -> bool {
        let Some(delta) = self.redo_stack.pop() else {
            return false;
        };
        self.range.take();
        for &(idx, _, after) in &delta.entries {
            if let Some(slot) = self.heights.get_mut(idx) {
                *slot = after;
            }
        }
        self.undo_stack.push(delta);
        true
    }

    /// Number of strokes currently available to undo.
    #[inline]
    pub fn undo_depth(&self) -> usize {
        self.undo_stack.len()
    }

    /// Number of strokes currently available to redo.
    #[inline]
    pub fn redo_depth(&self) -> usize {
        self.redo_stack.len()
    }

    /// Returns a cloned [`HeightfieldChunk`] matching `pp_assets`.
    pub fn to_heightfield_chunk(&self) -> HeightfieldChunk {
        HeightfieldChunk {
            width: self.width,
            depth: self.depth,
            heights: self.heights.clone(),
        }
    }

    /// Encodes the terrain height grid using the canonical `pp-assets` `.ppfh` codec.
    pub fn to_ppfh(&self) -> EngineResult<Vec<u8>> {
        encode_heightfield(self.width, self.depth, &self.heights)
    }

    /// Decodes a `.ppfh` byte buffer via `pp-assets` into a [`HeightmapTerrain`].
    pub fn from_ppfh(bytes: &[u8], cell_size: f32) -> EngineResult<Self> {
        let chunk = decode_heightfield(bytes)?;
        Self::from_heights(chunk.width, chunk.depth, cell_size, chunk.heights)
    }

    fn height_range(&self) -> (f32, f32) {
        let mut min_h = f32::INFINITY;
        let mut max_h = f32::NEG_INFINITY;
        for &h in &self.heights {
            if h < min_h {
                min_h = h;
            }
            if h > max_h {
                max_h = h;
            }
        }
        if !min_h.is_finite() || !max_h.is_finite() {
            (0.0, 1.0)
        } else {
            (min_h, max_h)
        }
    }
}

fn validate_dimensions(width: u32, depth: u32, cell_size: f32) -> EngineResult<()> {
    if width < 2 || depth < 2 {
        return Err(EngineError::InvalidArgument(format!(
            "terrain dimensions must be at least 2x2, got {width}x{depth}"
        )));
    }
    if !(cell_size * width.max(depth) as f32).is_finite() || cell_size <= 0.0 {
        return Err(EngineError::InvalidArgument(format!(
            "terrain cell_size must be finite and positive, got {cell_size}"
        )));
    }
    Ok(())
}

fn neighbor_average(heights: &[f32], width: u32, depth: u32, gx: u32, gz: u32) -> f32 {
    let mut sum = 0.0_f32;
    let mut count = 0_u32;
    let w = width as usize;

    let x0 = gx.saturating_sub(1);
    let x1 = (gx + 1).min(width - 1);
    let z0 = gz.saturating_sub(1);
    let z1 = (gz + 1).min(depth - 1);

    for nz in z0..=z1 {
        for nx in x0..=x1 {
            sum += heights[nz as usize * w + nx as usize];
            count += 1;
        }
    }
    if count > 0 {
        sum / count as f32
    } else {
        heights[gz as usize * w + gx as usize]
    }
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if (edge1 - edge0).abs() <= f32::EPSILON {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn build_perm_table(seed: u64) -> [u8; 256] {
    let mixed = fnv1a_64(&seed.to_le_bytes());
    let mut rng = SeededRng::new(mixed);
    let mut table = [0u8; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        *slot = i as u8;
    }
    for i in (1..256).rev() {
        let j = (rng.next_u32() as usize) % (i + 1);
        table.swap(i, j);
    }
    table
}

#[inline]
fn fade(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

fn hash_lattice(perm: &[u8; 256], ix: i32, iz: i32) -> f32 {
    let x = perm[(ix.rem_euclid(256)) as usize] as usize;
    let v = perm[(x + iz.rem_euclid(256) as usize) & 255];
    (v as f32 / 127.5) - 1.0
}

fn value_noise_2d(perm: &[u8; 256], x: f32, z: f32) -> f32 {
    let ix = (x.floor() as i32).rem_euclid(256);
    let iz = (z.floor() as i32).rem_euclid(256);
    let fx = fade(x - x.floor());
    let fz = fade(z - z.floor());

    let n00 = hash_lattice(perm, ix, iz);
    let n10 = hash_lattice(perm, ix + 1, iz);
    let n01 = hash_lattice(perm, ix, iz + 1);
    let n11 = hash_lattice(perm, ix + 1, iz + 1);

    let nx0 = n00 + (n10 - n00) * fx;
    let nx1 = n01 + (n11 - n01) * fx;
    nx0 + (nx1 - nx0) * fz
}

fn sample_fbm(perm: &[u8; 256], x: f32, z: f32, octaves: u32) -> f32 {
    let mut sum = 0.0_f32;
    let mut amp = 1.0_f32;
    let mut freq = 1.0_f32;
    let mut norm = 0.0_f32;
    for _ in 0..octaves {
        sum += value_noise_2d(perm, x * freq, z * freq) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}

fn sample_ridge(perm: &[u8; 256], x: f32, z: f32, octaves: u32) -> f32 {
    let mut sum = 0.0_f32;
    let mut amp = 1.0_f32;
    let mut freq = 1.0_f32;
    let mut norm = 0.0_f32;
    for _ in 0..octaves {
        let n = value_noise_2d(perm, x * freq, z * freq);
        let r = 1.0 - n.abs();
        sum += (r * r) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
    }
    if norm > 0.0 { sum / norm } else { 0.0 }
}
