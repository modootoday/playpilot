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
    /// Finest grid step in world meters; each next level doubles it.
    pub base_step: f64,
    /// Width of the outer transition band in fine cells.
    pub morph_width_cells: u32,
    /// Vertical skirt depth per level's cell step.
    pub skirt_depth_per_step: f64,
    /// Minimum skirt depth in world meters; both skirt settings zero disables skirts.
    pub minimum_skirt_depth: f64,
}

impl Default for GeoClipmapConfig {
    fn default() -> Self {
        Self {
            grid_cells: 48,
            ring_count: 9,
            base_step: 2.0,
            morph_width_cells: 4,
            skirt_depth_per_step: 0.75,
            minimum_skirt_depth: 2.0,
        }
    }
}

impl GeoClipmapConfig {
    /// Validate allocation bounds and disjoint inner hole/outer transition band.
    pub fn validate(self) -> EngineResult<()> {
        if !(8..=256).contains(&self.grid_cells)
            || !self.grid_cells.is_multiple_of(4)
            || !(1..=16).contains(&self.ring_count)
            || self.morph_width_cells == 0
            || self.morph_width_cells >= self.grid_cells / 4
            || !self.base_step.is_finite()
            || self.base_step <= 0.0
            || !self.skirt_depth_per_step.is_finite()
            || self.skirt_depth_per_step < 0.0
            || !self.minimum_skirt_depth.is_finite()
            || self.minimum_skirt_depth < 0.0
        {
            return Err(invalid("invalid geo-clipmap dimensions or parameters"));
        }
        let step = self.base_step * f64::from(1u32 << (self.ring_count - 1));
        let span = f64::from(self.grid_cells) * step;
        let drop = (step * self.skirt_depth_per_step).max(self.minimum_skirt_depth);
        if !(span as f32).is_finite()
            || (self.base_step as f32) == 0.0
            || !(drop as f32).is_finite()
            || (drop > 0.0 && (drop as f32) == 0.0)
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
    /// Inner hole center relative to this grid, in cells; absent on level zero.
    pub inner_hole_offset: Option<[i32; 2]>,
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

    /// Triangle count, including optional perimeter skirts.
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }
}

// Dyadic anchors share the coarser lattice. The immediate finer footprint is
// exactly N/2 coarse cells wide, centered no further than one coarse cell away.
fn hole_offset(coarse: [f64; 2], fine: [f64; 2], step: f64) -> EngineResult<[i32; 2]> {
    let mut result = [0; 2];
    for axis in 0..2 {
        let cell = (fine[axis] - coarse[axis]) / step;
        let rounded = cell.round();
        let tolerance =
            4.0 * f64::EPSILON * fine[axis].abs().max(coarse[axis].abs()).max(step) / step;
        if !cell.is_finite()
            || tolerance >= 0.25
            || (cell - rounded).abs() > tolerance
            || rounded.abs() > 1.0
        {
            return Err(invalid(
                "adjacent clipmap anchors do not share a bounded dyadic lattice",
            ));
        }
        result[axis] = rounded as i32;
    }
    Ok(result)
}

// The one-cell padded grid contains every fine normal sample. A morphing
// ring additionally caches the sparse outermost coarse-normal halo: only
// even tangential coordinates on the four sides require a second cell.
struct RingHeightCache {
    half: i32,
    stride: usize,
    grid: Vec<f64>,
    halo: Vec<f64>,
}

impl RingHeightCache {
    fn build(
        field: &(impl AnalyticalHeightField + ?Sized),
        anchor: [f64; 2],
        step: f64,
        n: u32,
        morph: bool,
    ) -> EngineResult<Self> {
        let half = (n / 2) as i32;
        let stride = (n + 3) as usize;
        let halo_count = if morph { 4 * (n / 2 + 1) as usize } else { 0 };
        let extent = half + if morph { 2 } else { 1 };
        for origin in anchor {
            let mut previous = f64::NEG_INFINITY;
            for i in -extent..=extent {
                let coordinate = origin + f64::from(i) * step;
                if !coordinate.is_finite() || coordinate <= previous {
                    return Err(invalid(
                        "world coordinate cannot represent padded clipmap grid",
                    ));
                }
                previous = coordinate;
            }
        }
        let sample = |x: i32, z: i32| -> EngineResult<f64> {
            let h = field.height_at(
                anchor[0] + f64::from(x) * step,
                anchor[1] + f64::from(z) * step,
            );
            if !h.is_finite() {
                return Err(invalid("nonfinite analytical height"));
            }
            Ok(h)
        };
        let mut grid = Vec::new();
        grid.try_reserve_exact(stride * stride).map_err(|_| {
            EngineError::OutOfCapacity("clipmap height cache allocation failed".to_owned())
        })?;
        for z in -half - 1..=half + 1 {
            for x in -half - 1..=half + 1 {
                grid.push(sample(x, z)?);
            }
        }
        let mut halo = Vec::new();
        halo.try_reserve_exact(halo_count).map_err(|_| {
            EngineError::OutOfCapacity("clipmap height halo allocation failed".to_owned())
        })?;
        if morph {
            // Every entry is distinct from the padded grid and from other
            // halo entries. Both coarse normal derivatives use a 2-step radius.
            for side in 0..4 {
                for tangent in (-half..=half).step_by(2) {
                    let (x, z) = match side {
                        0 => (-half - 2, tangent),
                        1 => (half + 2, tangent),
                        2 => (tangent, -half - 2),
                        _ => (tangent, half + 2),
                    };
                    halo.push(sample(x, z)?);
                }
            }
        }
        Ok(Self {
            half,
            stride,
            grid,
            halo,
        })
    }

    fn height(&self, x: i32, z: i32) -> EngineResult<f64> {
        let limit = self.half + 1;
        if x.abs() <= limit && z.abs() <= limit {
            return Ok(self.grid[(z + limit) as usize * self.stride + (x + limit) as usize]);
        }
        let outer = self.half + 2;
        let (side, tangent) = match (x, z) {
            (x, z) if x == -outer => (0, z),
            (x, z) if x == outer => (1, z),
            (x, z) if z == -outer => (2, x),
            (x, z) if z == outer => (3, x),
            _ => return Err(invalid("clipmap cache coordinate outside padded grid")),
        };
        if tangent.abs() > self.half || tangent.rem_euclid(2) != 0 {
            return Err(invalid("invalid coarse clipmap halo coordinate"));
        }
        let width = self.half as usize + 1;
        self.halo
            .get(side * width + ((tangent + self.half) / 2) as usize)
            .copied()
            .ok_or_else(|| invalid("missing coarse clipmap halo sample"))
    }

    fn surface(&self, x: i32, z: i32, step: f64, radius: i32) -> EngineResult<(f64, DVec3)> {
        let h = self.height(x, z)?;
        let slope = DVec3::new(
            self.height(x - radius, z)? - self.height(x + radius, z)?,
            2.0 * step * f64::from(radius),
            self.height(x, z - radius)? - self.height(x, z + radius)?,
        );
        let scale = slope.abs().max_element();
        if !slope.is_finite() || scale <= 0.0 {
            return Err(invalid("invalid analytical derivative"));
        }
        Ok((h, (slope / scale).normalize()))
    }
}

fn smootherstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Builds one ring mesh at the camera's current dyadic anchors.
/// Cached multi-ring users should use [GeoClipmap::update] to publish matching
/// topology atomically when adjacent anchors change.
pub fn build_geo_clipmap_ring(
    config: GeoClipmapConfig,
    field: &(impl AnalyticalHeightField + ?Sized),
    level: u32,
    camera_xz: [f64; 2],
) -> EngineResult<GeoClipmapRing> {
    let anchor = config.snapped_anchor(level, camera_xz)?;
    let finer = if level > 0 {
        Some(config.snapped_anchor(level - 1, camera_xz)?)
    } else {
        None
    };
    build_at(config, field, level, anchor, finer)
}

fn build_at(
    config: GeoClipmapConfig,
    field: &(impl AnalyticalHeightField + ?Sized),
    level: u32,
    anchor_xz: [f64; 2],
    finer: Option<[f64; 2]>,
) -> EngineResult<GeoClipmapRing> {
    let step = config.step(level)?;
    let inner_hole_offset = finer
        .map(|fine| hole_offset(anchor_xz, fine, step))
        .transpose()?;
    let n = config.grid_cells;
    let morph = level + 1 < config.ring_count;
    // Pass one samples each needed world coordinate once, including the
    // anchor. Pass two consumes the cache for vertices, normals and geomorph.
    let cache = RingHeightCache::build(field, anchor_xz, step, n, morph)?;
    let anchor = DVec3::new(anchor_xz[0], cache.height(0, 0)?, anchor_xz[1]);
    let half = (n / 2) as i32;
    let hole = (n / 4) as i32;
    let stride = n + 1;
    let drop = (step * config.skirt_depth_per_step).max(config.minimum_skirt_depth);
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let skirts = u32::from(drop > 0.0);
    vertices
        .try_reserve_exact((stride * stride + n * 8 * skirts) as usize)
        .map_err(|_| EngineError::OutOfCapacity("clipmap vertex allocation failed".to_owned()))?;
    indices
        .try_reserve_exact((n * n * 6 + n * 24 * skirts) as usize)
        .map_err(|_| EngineError::OutOfCapacity("clipmap index allocation failed".to_owned()))?;
    for z in 0..=n {
        let iz = z as i32 - half;
        for x in 0..=n {
            let ix = x as i32 - half;
            let (lx, lz) = (f64::from(ix) * step, f64::from(iz) * step);
            let (h, mut normal) = cache.surface(ix, iz, step, 1)?;
            let mut local_height = h - anchor.y;
            let edge = ix.abs().max(iz.abs());
            if morph && edge > half - config.morph_width_cells as i32 {
                // Both anchors are on the same global coarse lattice. Odd
                // vertices use the exact coarse edge or i00->i11 diagonal.
                let odd_x = ix.rem_euclid(2) != 0;
                let odd_z = iz.rem_euclid(2) != 0;
                let dx = i32::from(odd_x);
                let dz = i32::from(odd_z);
                let (ha, na) = cache.surface(ix - dx, iz - dz, step, 2)?;
                let (hb, nb) = cache.surface(ix + dx, iz + dz, step, 2)?;
                let t = smootherstep(
                    f64::from(edge - (half - config.morph_width_cells as i32))
                        / f64::from(config.morph_width_cells),
                );
                // Interpolate local heights to avoid large absolute-height sum overflow.
                let coarse_local = (ha - anchor.y) * 0.5 + (hb - anchor.y) * 0.5;
                let local = local_height;
                local_height = local * (1.0 - t) + coarse_local * t;
                let target = (na + nb).normalize();
                normal = normal.lerp(target, t).normalize();
            }
            let pos = DVec3::new(lx, local_height, lz).as_vec3();
            let normal = normal.as_vec3();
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
            if let Some([ox, oz]) = inner_hole_offset
                && ix >= ox - hole
                && ix < ox + hole
                && iz >= oz - hole
                && iz < oz + hole
            {
                continue;
            }
            let a = z * stride + x;
            indices.extend_from_slice(&[a, a + stride, a + stride + 1, a, a + stride + 1, a + 1]);
        }
    }
    if drop > 0.0 {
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
    }
    Ok(GeoClipmapRing {
        level,
        step,
        anchor,
        inner_hole_offset,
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

    /// Height of the actual committed surface at canonical world X/Z.
    ///
    /// Queries the finest covering ring first, excludes its actual moving
    /// inner-hole cells and never samples skirts or the analytical field.
    /// Interpolation follows the rendered a–d triangle diagonal using the
    /// stored f32 vertex coordinates promoted to f64. Outside the committed
    /// footprint, or on an uninitialized clipmap, returns None.
    pub fn surface_height_at(&self, world_x: f64, world_z: f64) -> Option<f64> {
        if !world_x.is_finite() || !world_z.is_finite() {
            return None;
        }
        let n = self.config.grid_cells as usize;
        let stride = n + 1;
        for ring in &self.rings {
            let x = world_x - ring.anchor.x;
            let z = world_z - ring.anchor.z;
            let axis = |i: usize, horizontal: bool| {
                let v = if horizontal {
                    &ring.vertices[i]
                } else {
                    &ring.vertices[i * stride]
                };
                f64::from(v.position[if horizontal { 0 } else { 2 }])
            };
            if x < axis(0, true) || x > axis(n, true) || z < axis(0, false) || z > axis(n, false) {
                continue;
            }
            // Actual stored positions, not ideal grid spacing. Binary search
            // keeps arbitrary configured step and f32-local rounding honest.
            let containing = |value: f64, horizontal: bool| {
                let (mut lo, mut hi) = (0, n + 1);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    if axis(mid, horizontal) <= value {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                lo.saturating_sub(1).min(n - 1)
            };
            let ix = containing(x, true);
            let iz = containing(z, false);
            // On an exact grid edge also consider the adjacent cell. This is
            // useful at the moving hole boundary, where one cell is absent.
            let alternate_x = ix.checked_sub(1).filter(|_| x == axis(ix, true));
            let alternate_z = iz.checked_sub(1).filter(|_| z == axis(iz, false));
            for cz in [Some(iz), alternate_z].into_iter().flatten() {
                for cx in [Some(ix), alternate_x].into_iter().flatten() {
                    if let Some([ox, oz]) = ring.inner_hole_offset {
                        let half = n as i32 / 2;
                        let hole_half = n as i32 / 4;
                        let (gx, gz) = (cx as i32 - half, cz as i32 - half);
                        if (ox - hole_half..ox + hole_half).contains(&gx)
                            && (oz - hole_half..oz + hole_half).contains(&gz)
                        {
                            continue;
                        }
                    }
                    let (x0, x1) = (axis(cx, true), axis(cx + 1, true));
                    let (z0, z1) = (axis(cz, false), axis(cz + 1, false));
                    if !(x1 > x0 && z1 > z0) {
                        continue;
                    }
                    let tx = ((x - x0) / (x1 - x0)).clamp(0.0, 1.0);
                    let tz = ((z - z0) / (z1 - z0)).clamp(0.0, 1.0);
                    let a = cz * stride + cx;
                    let h = |i: usize| f64::from(ring.vertices[i].position[1]);
                    let (h00, h10, h01, h11) = (h(a), h(a + 1), h(a + stride), h(a + stride + 1));
                    let local = if tx <= tz {
                        h00 + (h01 - h00) * tz + (h11 - h01) * tx
                    } else {
                        h00 + (h10 - h00) * tx + (h11 - h10) * tz
                    };
                    let result = ring.anchor.y + local;
                    return result.is_finite().then_some(result);
                }
            }
        }
        None
    }

    /// Refresh dirty levels with a bounded, atomic dependency group.
    ///
    /// Initial load, explicit field invalidation/warp, or camera departure
    /// from the finest committed footprint forces a full refresh. Normal
    /// updates defer anchor changes that cannot publish their associated
    /// inner-hole topology within the requested budget.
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
        let mut proposed: Vec<[f64; 2]> = self
            .rings
            .iter()
            .map(|r| [r.anchor.x, r.anchor.z])
            .collect();
        let dirty;
        if full {
            proposed = target;
            dirty = (0..self.config.ring_count).collect::<Vec<_>>();
        } else {
            let affected = |anchors: &[[f64; 2]]| -> EngineResult<Vec<u32>> {
                let mut changed = Vec::new();
                for (i, (&anchor, old)) in anchors.iter().zip(&self.rings).enumerate() {
                    let offset = if i > 0 {
                        Some(hole_offset(anchor, anchors[i - 1], old.step)?)
                    } else {
                        None
                    };
                    if anchor != [old.anchor.x, old.anchor.z] || offset != old.inner_hole_offset {
                        changed.push(i as u32);
                    }
                }
                Ok(changed)
            };
            // Search small contiguous target groups, preferring fine levels.
            // Updating one anchor may require rebuilding its successor's hole
            // despite an unchanged successor anchor. Commit every affected mesh.
            loop {
                let mut selected = None;
                'groups: for start in 0..target.len() {
                    if proposed[start] == target[start] {
                        continue;
                    }
                    for end in start + 1..=target.len().min(start + max_rebuilds.min(target.len()))
                    {
                        let mut candidate = proposed.clone();
                        candidate[start..end].copy_from_slice(&target[start..end]);
                        if let Ok(changed) = affected(&candidate)
                            && changed.len() <= max_rebuilds
                        {
                            selected = Some(candidate);
                            break 'groups;
                        }
                    }
                }
                let Some(candidate) = selected else { break };
                proposed = candidate;
            }
            dirty = affected(&proposed)?;
        }
        let staged = dirty
            .iter()
            .map(|&level| {
                let index = level as usize;
                let finer = index.checked_sub(1).map(|i| proposed[i]);
                build_at(self.config, field, level, proposed[index], finer)
            })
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
