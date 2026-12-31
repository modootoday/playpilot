//! Game-agnostic analytical elevation and camera-snapped geometry clipmaps.
//!
//! World coordinates remain f64; generated vertices are f32 relative to each
//! ring's three-dimensional anchor. The renderer supplies its own materials and
//! converts the anchor to camera-relative coordinates at submission time.

use pp_base::{DVec3, EngineError, EngineResult, Vec3};

/// Deterministic, allocation-free-on-query elevation source in world meters.
/// Implementations may blend authored and procedural terrain; the clipmap
/// neither stores nor constrains the dimensions of the underlying world.
pub trait AnalyticalHeightField {
    /// Returns elevation at the world-space XZ coordinate.
    fn height_at(&self, x: f64, z: f64) -> f64;
}

impl<F: Fn(f64, f64) -> f64> AnalyticalHeightField for F {
    fn height_at(&self, x: f64, z: f64) -> f64 {
        self(x, z)
    }
}

/// Configuration shared by every level in a nested dyadic clipmap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoClipmapConfig {
    /// Number of cells per side, divisible by four.
    pub grid_cells: u32,
    /// Number of nested levels including the solid center.
    pub ring_count: u32,
    /// Base level's grid step in world meters; each next level doubles it.
    pub base_step: f64,
    /// Number of coarse cells overlapping the next finer level.
    pub overlap_cells: u32,
    /// Downward displacement per coarse cell step at the inner overlap.
    pub overlap_bias_per_step: f64,
    /// Vertical skirt depth per level's cell step; choose sufficient depth for the
    /// field's local relief and resolution. Horizontal overlap does not bound
    /// arbitrary discontinuities in elevation.
    pub skirt_depth_per_step: f64,
    /// Minimum skirt depth in world meters.
    pub minimum_skirt_depth: f64,
}

impl Default for GeoClipmapConfig {
    fn default() -> Self {
        Self {
            grid_cells: 48,
            ring_count: 9,
            base_step: 2.0,
            overlap_cells: 1,
            overlap_bias_per_step: 0.03,
            skirt_depth_per_step: 0.75,
            minimum_skirt_depth: 2.0,
        }
    }
}

impl GeoClipmapConfig {
    /// Validate allocation bounds and the required overlap geometry.
    pub fn validate(self) -> EngineResult<()> {
        if !(8..=256).contains(&self.grid_cells)
            || !self.grid_cells.is_multiple_of(4)
            || !(1..=16).contains(&self.ring_count)
            || self.overlap_cells == 0
            || self.overlap_cells >= self.grid_cells / 4
            || !self.base_step.is_finite()
            || self.base_step <= 0.0
            || !self.overlap_bias_per_step.is_finite()
            || self.overlap_bias_per_step < 0.0
            || !self.skirt_depth_per_step.is_finite()
            || self.skirt_depth_per_step < 0.0
            || !self.minimum_skirt_depth.is_finite()
            || self.minimum_skirt_depth <= 0.0
        {
            return Err(invalid("invalid geo-clipmap dimensions or parameters"));
        }
        let step = self.base_step * f64::from(1u32 << (self.ring_count - 1));
        let span = f64::from(self.grid_cells) * step;
        let drop = (step * self.skirt_depth_per_step).max(self.minimum_skirt_depth);
        if !(span as f32).is_finite()
            || (self.base_step as f32) == 0.0
            || !(drop as f32).is_finite()
            || (drop as f32) == 0.0
            || !(step * self.overlap_bias_per_step).is_finite()
        {
            return Err(invalid("geo-clipmap local extent exceeds f32 range"));
        }
        Ok(())
    }

    /// Validated cell spacing for a particular level.
    pub fn step(self, level: u32) -> EngineResult<f64> {
        self.validate()?;
        if level >= self.ring_count {
            return Err(invalid("geo-clipmap level out of range"));
        }
        Ok(self.base_step * f64::from(1u32 << level))
    }

    /// Anchor snapped to twice the level's spacing, including negative coordinates.
    pub fn snapped_anchor(self, level: u32, camera_xz: [f64; 2]) -> EngineResult<[f64; 2]> {
        let step = self.step(level)?;
        let snap = step * 2.0;
        let anchor = camera_xz.map(|v| (v / snap).round() * snap);
        if camera_xz.iter().any(|v| !v.is_finite())
            || anchor
                .iter()
                .any(|&v| !v.is_finite() || v + step == v || v - step == v)
        {
            return Err(invalid("camera coordinate cannot represent clipmap grid"));
        }
        Ok(anchor)
    }
}

fn invalid(message: &str) -> EngineError {
    EngineError::InvalidArgument(message.to_owned())
}

/// Renderer-neutral vertex: local position in meters and upward unit normal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoClipmapVertex {
    /// Position relative to the ring anchor.
    pub position: [f32; 3],
    /// Smooth surface normal (skirt vertices retain the surface normal).
    pub normal: [f32; 3],
}

/// One level's mesh and exact world origin.
#[derive(Debug, Clone, PartialEq)]
pub struct GeoClipmapRing {
    /// Level index, zero is the solid finest grid.
    pub level: u32,
    /// Grid spacing in meters.
    pub step: f64,
    /// Canonical XYZ world-space anchor; elevation sampled at its center.
    pub anchor: DVec3,
    /// Render-neutral geometry in ring-local coordinates.
    pub vertices: Vec<GeoClipmapVertex>,
    /// CCW upward surface and outward skirt triangle indices.
    pub indices: Vec<u32>,
}

impl GeoClipmapRing {
    /// Translates the ring to a floating render origin, subtracting in f64 first.
    pub fn translation_from(&self, render_origin: DVec3) -> EngineResult<Vec3> {
        let translation = (self.anchor - render_origin).as_vec3();
        if !render_origin.is_finite() || !translation.is_finite() {
            return Err(invalid(
                "ring translation exceeds finite render coordinates",
            ));
        }
        Ok(translation)
    }

    /// Triangle count, including all perimeter skirts.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

/// Builds one ring mesh from a double-precision analytical field.
pub fn build_geo_clipmap_ring(
    config: GeoClipmapConfig,
    field: &(impl AnalyticalHeightField + ?Sized),
    level: u32,
    camera_xz: [f64; 2],
) -> EngineResult<GeoClipmapRing> {
    let step = config.step(level)?;
    let anchor = config.snapped_anchor(level, camera_xz)?;
    let height = field.height_at(anchor[0], anchor[1]);
    if !height.is_finite() {
        return Err(invalid("nonfinite analytical height"));
    }
    let anchor = DVec3::new(anchor[0], height, anchor[1]);
    let n = config.grid_cells;
    let half = (n / 2) as i32;
    let hole = (n / 4 - config.overlap_cells) as i32;
    let stride = n + 1;
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let vertex_cap = stride * stride + n * 8;
    let index_cap = n * n * 6 + n * 24;
    vertices
        .try_reserve_exact(vertex_cap as usize)
        .map_err(|_| EngineError::OutOfCapacity("clipmap vertex allocation failed".to_owned()))?;
    indices
        .try_reserve_exact(index_cap as usize)
        .map_err(|_| EngineError::OutOfCapacity("clipmap index allocation failed".to_owned()))?;
    let epsilon = step * 0.5;
    if epsilon == 0.0 {
        return Err(invalid("clipmap normal interval underflow"));
    }
    for z in 0..=n {
        let iz = z as i32 - half;
        for x in 0..=n {
            let ix = x as i32 - half;
            let (lx, lz) = (f64::from(ix) * step, f64::from(iz) * step);
            let (wx, wz) = (anchor.x + lx, anchor.z + lz);
            if !(wx + epsilon).is_finite()
                || !(wz + epsilon).is_finite()
                || !(wx - epsilon).is_finite()
                || !(wz - epsilon).is_finite()
                || wx + epsilon == wx
                || wx - epsilon == wx
                || wz + epsilon == wz
                || wz - epsilon == wz
            {
                return Err(invalid("world coordinate cannot represent normal interval"));
            }
            let h = field.height_at(wx, wz);
            let hx = field.height_at(wx - epsilon, wz) - field.height_at(wx + epsilon, wz);
            let hz = field.height_at(wx, wz - epsilon) - field.height_at(wx, wz + epsilon);
            let slope = DVec3::new(hx, 2.0 * epsilon, hz);
            let scale = slope.abs().max_element();
            if !h.is_finite() || !slope.is_finite() || scale <= 0.0 {
                return Err(invalid("invalid analytical height or derivative"));
            }
            let normal = (slope / scale).normalize().as_vec3();
            let biased = level > 0
                && ix.abs() <= hole + config.overlap_cells as i32
                && iz.abs() <= hole + config.overlap_cells as i32;
            let y = h
                - anchor.y
                - if biased {
                    step * config.overlap_bias_per_step
                } else {
                    0.0
                };
            let pos = DVec3::new(lx, y, lz).as_vec3();
            if !pos.is_finite() || !normal.is_finite() {
                return Err(invalid("nonfinite ring-local geometry"));
            }
            vertices.push(GeoClipmapVertex {
                position: pos.to_array(),
                normal: normal.to_array(),
            });
        }
    }
    for z in 0..n {
        let iz = z as i32 - half;
        for x in 0..n {
            let ix = x as i32 - half;
            if level > 0 && ix >= -hole && ix < hole && iz >= -hole && iz < hole {
                continue;
            }
            let a = z * stride + x;
            indices.extend_from_slice(&[a, a + stride, a + stride + 1, a, a + stride + 1, a + 1]);
        }
    }
    let drop = (step * config.skirt_depth_per_step).max(config.minimum_skirt_depth);
    let mut skirt = |a: u32, b: u32, flip: bool| -> EngineResult<()> {
        let mut va = vertices[a as usize];
        let mut vb = vertices[b as usize];
        for v in [&mut va, &mut vb] {
            let top = v.position[1];
            v.position[1] = (f64::from(top) - drop) as f32;
            if !v.position[1].is_finite() || v.position[1] >= top {
                return Err(invalid("skirt depth cannot be represented locally"));
            }
        }
        let base = vertices.len() as u32;
        vertices.extend_from_slice(&[va, vb]);
        if flip {
            indices.extend_from_slice(&[a, base, base + 1, a, base + 1, b]);
        } else {
            indices.extend_from_slice(&[a, b, base + 1, a, base + 1, base]);
        }
        Ok(())
    };
    for k in 0..n {
        skirt(k, k + 1, false)?;
        skirt(n * stride + k, n * stride + k + 1, true)?;
        skirt(k * stride, (k + 1) * stride, true)?;
        skirt(k * stride + n, (k + 1) * stride + n, false)?;
    }
    Ok(GeoClipmapRing {
        level,
        step,
        anchor,
        vertices,
        indices,
    })
}

/// Cached nested clipmap mesh set. A failed refresh never changes committed geometry.
#[derive(Debug, Clone)]
pub struct GeoClipmap {
    config: GeoClipmapConfig,
    rings: Vec<GeoClipmapRing>,
}

impl GeoClipmap {
    /// Creates an empty clipmap; initial refresh builds every level.
    pub fn new(config: GeoClipmapConfig) -> EngineResult<Self> {
        config.validate()?;
        Ok(Self {
            config,
            rings: Vec::new(),
        })
    }

    /// Immutable geometry in finest-to-coarsest order.
    pub fn rings(&self) -> &[GeoClipmapRing] {
        &self.rings
    }

    /// Refresh dirty levels, prioritizing fine levels within the budget.
    ///
    /// Initial load, explicit field invalidation/warp, or a camera departure from the
    /// finest committed footprint forces an atomic full refresh. For normal movement,
    /// defer candidates that would leave an uncovered coarse hole, even if this means
    /// updating a coarser level first. The normal update never exceeds the budget.
    pub fn update(
        &mut self,
        field: &(impl AnalyticalHeightField + ?Sized),
        camera_xz: [f64; 2],
        max_rebuilds: usize,
        force_full: bool,
    ) -> EngineResult<Vec<u32>> {
        if max_rebuilds == 0 {
            return Err(invalid("clipmap rebuild budget must be positive"));
        }
        let target: Vec<[f64; 2]> = (0..self.config.ring_count)
            .map(|level| self.config.snapped_anchor(level, camera_xz))
            .collect::<EngineResult<_>>()?;
        let mut full = force_full || self.rings.is_empty();
        if let Some(inner) = self.rings.first() {
            let half = f64::from(self.config.grid_cells) * inner.step * 0.5;
            full |= (camera_xz[0] - inner.anchor.x).abs() >= half
                || (camera_xz[1] - inner.anchor.z).abs() >= half;
        }
        let mut dirty = Vec::new();
        if !full {
            let mut proposed: Vec<[f64; 2]> = self
                .rings
                .iter()
                .map(|r| [r.anchor.x, r.anchor.z])
                .collect();
            let covers = |anchors: &[[f64; 2]]| -> EngineResult<bool> {
                for (level, pair) in anchors.windows(2).enumerate() {
                    let coarse_step = self.config.step(level as u32 + 1)?;
                    let margin = f64::from(self.config.overlap_cells) * coarse_step;
                    if (pair[0][0] - pair[1][0]).abs() > margin
                        || (pair[0][1] - pair[1][1]).abs() > margin
                    {
                        return Ok(false);
                    }
                }
                Ok(true)
            };
            while dirty.len() < max_rebuilds {
                let mut selected = None;
                for (level, &new) in target.iter().enumerate() {
                    let old = proposed[level];
                    if old == new {
                        continue;
                    }
                    proposed[level] = new;
                    if covers(&proposed)? {
                        selected = Some(level as u32);
                        break;
                    }
                    proposed[level] = old;
                }
                let Some(level) = selected else { break };
                dirty.push(level);
            }
        }
        if full {
            dirty = (0..self.config.ring_count).collect();
        }
        let staged = dirty
            .iter()
            .map(|&level| build_geo_clipmap_ring(self.config, field, level, camera_xz))
            .collect::<EngineResult<Vec<_>>>()?;
        if full {
            self.rings = staged;
        } else {
            for ring in staged {
                let level = ring.level as usize;
                self.rings[level] = ring;
            }
        }
        Ok(dirty)
    }
}
