//! Three-ring open-world chunk streaming with hysteresis and `f64` floating origin rebasing.

use std::collections::BTreeMap;

use pp_base::{DVec3, EngineError, EngineResult, Mat4, Vec3, WorldTransform, to_camera_relative};
use serde::{Deserialize, Serialize};

/// Integer chunk grid coordinate on the horizontal XZ plane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ChunkCoord {
    pub x: i32,
    pub z: i32,
}

impl ChunkCoord {
    /// Creates a new chunk coordinate.
    #[inline]
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// Maps a world XZ coordinate into the containing chunk coordinate.
    pub fn from_world(x: f64, z: f64, cell_size: f64) -> Self {
        let cx = (x / cell_size)
            .floor()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
        let cz = (z / cell_size)
            .floor()
            .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
        Self { x: cx, z: cz }
    }

    /// Returns the world-space XZ center of this chunk.
    #[inline]
    pub fn center_world(self, cell_size: f64) -> (f64, f64) {
        (
            (self.x as f64 + 0.5) * cell_size,
            (self.z as f64 + 0.5) * cell_size,
        )
    }
}

/// Residency state for a streamed world chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ChunkState {
    /// Not resident in memory.
    #[default]
    Unloaded,
    /// Visual-only LOD mesh resident (far ring).
    Visual,
    /// Full simulation, physics, and interaction resident (near ring).
    Active,
}

/// Chunk state transitions produced by a single [`WorldStreamer::update`] tick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamTransitions {
    /// Chunks that entered [`ChunkState::Active`] (from `Unloaded` or `Visual`).
    pub activated: Vec<ChunkCoord>,
    /// Chunks that loaded into [`ChunkState::Visual`] from `Unloaded`.
    pub visual_loaded: Vec<ChunkCoord>,
    /// Chunks that downgraded from [`ChunkState::Active`] to [`ChunkState::Visual`].
    pub downgraded_to_visual: Vec<ChunkCoord>,
    /// Chunks that transitioned to [`ChunkState::Unloaded`] and were evicted.
    pub unloaded: Vec<ChunkCoord>,
}

impl StreamTransitions {
    /// Returns `true` when no chunk changed state during this tick.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.activated.is_empty()
            && self.visual_loaded.is_empty()
            && self.downgraded_to_visual.is_empty()
            && self.unloaded.is_empty()
    }
}

/// Deterministic three-ring (`Active` / `Visual` / `Unloaded`) chunk streamer with hysteresis.
#[derive(Debug, Clone)]
pub struct WorldStreamer {
    cell_size: f64,
    active_radius: f64,
    active_hysteresis: f64,
    visual_radius: f64,
    unload_radius: f64,
    states: BTreeMap<ChunkCoord, ChunkState>,
}

impl WorldStreamer {
    /// Constructs a streamer with validated ring radii.
    ///
    /// Contract: `cell_size > 0`, `0 <= active_radius <= visual_radius <= unload_radius`,
    /// all values finite. The band `(visual_radius, unload_radius]` provides unload hysteresis.
    /// The retention radius may span at most 512 cells in each direction.
    pub fn new(
        cell_size: f64,
        active_radius: f64,
        visual_radius: f64,
        unload_radius: f64,
    ) -> EngineResult<Self> {
        if !cell_size.is_finite() || cell_size <= 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "cell_size must be finite and positive, got {cell_size}"
            )));
        }
        if !active_radius.is_finite() || active_radius < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "active_radius must be finite and non-negative, got {active_radius}"
            )));
        }
        if !visual_radius.is_finite() || visual_radius < active_radius {
            return Err(EngineError::InvalidArgument(format!(
                "visual_radius ({visual_radius}) must be finite and >= active_radius ({active_radius})"
            )));
        }
        if !unload_radius.is_finite() || unload_radius < visual_radius {
            return Err(EngineError::InvalidArgument(format!(
                "unload_radius ({unload_radius}) must be finite and >= visual_radius ({visual_radius})"
            )));
        }
        // Cap both the scan window and retained residency before converting to integers.
        if unload_radius / cell_size > 512.0 {
            return Err(EngineError::OutOfCapacity(
                "stream radius exceeds 512 cells".into(),
            ));
        }
        Ok(Self {
            cell_size,
            active_radius,
            active_hysteresis: 0.0,
            visual_radius,
            unload_radius,
            states: BTreeMap::new(),
        })
    }

    /// Configures an optional hysteresis margin before `Active` chunks downgrade to `Visual`.
    pub fn with_active_hysteresis(mut self, margin: f64) -> EngineResult<Self> {
        if !margin.is_finite() || margin < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "active hysteresis margin must be finite and non-negative, got {margin}"
            )));
        }
        self.active_hysteresis = margin;
        Ok(self)
    }

    #[inline]
    pub const fn cell_size(&self) -> f64 {
        self.cell_size
    }

    #[inline]
    pub const fn active_radius(&self) -> f64 {
        self.active_radius
    }

    #[inline]
    pub const fn visual_radius(&self) -> f64 {
        self.visual_radius
    }

    #[inline]
    pub const fn unload_radius(&self) -> f64 {
        self.unload_radius
    }

    /// Returns the current residency state of `coord`.
    #[inline]
    pub fn state_of(&self, coord: ChunkCoord) -> ChunkState {
        self.states
            .get(&coord)
            .copied()
            .unwrap_or(ChunkState::Unloaded)
    }

    /// Iterates over all currently resident (`Visual` or `Active`) chunks in deterministic order.
    pub fn loaded_chunks(&self) -> impl Iterator<Item = (ChunkCoord, ChunkState)> + '_ {
        self.states.iter().map(|(&coord, &state)| (coord, state))
    }

    /// Total number of resident chunks (`Active` + `Visual`).
    #[inline]
    pub fn loaded_count(&self) -> usize {
        self.states.len()
    }

    /// Number of chunks currently in [`ChunkState::Active`].
    pub fn active_count(&self) -> usize {
        self.states
            .values()
            .filter(|&&s| s == ChunkState::Active)
            .count()
    }

    /// Number of chunks currently in [`ChunkState::Visual`].
    pub fn visual_count(&self) -> usize {
        self.states
            .values()
            .filter(|&&s| s == ChunkState::Visual)
            .count()
    }

    /// Updates chunk residency around world position `(player_x, player_z)`.
    pub fn update(&mut self, player_x: f64, player_z: f64) -> StreamTransitions {
        self.update_filtered(player_x, player_z, |_| true)
    }

    /// Update only eligible baked chunks. Existing ineligible chunks are unloaded.
    pub fn update_filtered(
        &mut self,
        player_x: f64,
        player_z: f64,
        eligible: impl Fn(ChunkCoord) -> bool,
    ) -> StreamTransitions {
        let mut transitions = StreamTransitions::default();
        if !player_x.is_finite() || !player_z.is_finite() {
            return transitions;
        }

        let active_exit = (self.active_radius + self.active_hysteresis).min(self.unload_radius);
        let mut to_remove = Vec::new();
        let mut to_update = Vec::new();

        // Phase 1: evaluate currently loaded chunks for promotion, downgrade, or eviction.
        for (&coord, &current) in &self.states {
            if !eligible(coord) {
                to_remove.push(coord);
                transitions.unloaded.push(coord);
                continue;
            }
            let dist = chunk_distance(coord, self.cell_size, player_x, player_z);
            match current {
                ChunkState::Active => {
                    if dist > self.unload_radius {
                        to_remove.push(coord);
                        transitions.unloaded.push(coord);
                    } else if dist > active_exit {
                        to_update.push((coord, ChunkState::Visual));
                        transitions.downgraded_to_visual.push(coord);
                    }
                }
                ChunkState::Visual => {
                    if dist <= self.active_radius {
                        to_update.push((coord, ChunkState::Active));
                        transitions.activated.push(coord);
                    } else if dist > self.unload_radius {
                        to_remove.push(coord);
                        transitions.unloaded.push(coord);
                    }
                }
                ChunkState::Unloaded => {
                    to_remove.push(coord);
                }
            }
        }

        for coord in to_remove {
            self.states.remove(&coord);
        }
        for (coord, state) in to_update {
            self.states.insert(coord, state);
        }

        // Phase 2: scan chunks within visual_radius to load newly entered cells.
        let cell_span = (self.visual_radius / self.cell_size).ceil() as i64 + 1;
        let center = ChunkCoord::from_world(player_x, player_z, self.cell_size);
        let min_x = (center.x as i64)
            .saturating_sub(cell_span)
            .max(i32::MIN as i64) as i32;
        let max_x = (center.x as i64)
            .saturating_add(cell_span)
            .min(i32::MAX as i64) as i32;
        let min_z = (center.z as i64)
            .saturating_sub(cell_span)
            .max(i32::MIN as i64) as i32;
        let max_z = (center.z as i64)
            .saturating_add(cell_span)
            .min(i32::MAX as i64) as i32;

        for cz in min_z..=max_z {
            for cx in min_x..=max_x {
                let coord = ChunkCoord::new(cx, cz);
                if !eligible(coord) || self.states.contains_key(&coord) {
                    continue;
                }
                let dist = chunk_distance(coord, self.cell_size, player_x, player_z);
                if dist <= self.active_radius {
                    self.states.insert(coord, ChunkState::Active);
                    transitions.activated.push(coord);
                } else if dist <= self.visual_radius {
                    self.states.insert(coord, ChunkState::Visual);
                    transitions.visual_loaded.push(coord);
                }
            }
        }

        transitions.activated.sort();
        transitions.visual_loaded.sort();
        transitions.downgraded_to_visual.sort();
        transitions.unloaded.sort();
        transitions
    }
}

#[inline]
fn chunk_distance(coord: ChunkCoord, cell_size: f64, player_x: f64, player_z: f64) -> f64 {
    let (cx, cz) = coord.center_world(cell_size);
    let dx = cx - player_x;
    let dz = cz - player_z;
    dx.hypot(dz)
}

/// Snaps horizontal world coordinates to a zero-height origin on a square grid.
///
/// Uses division, rounding to nearest (ties away from zero), and multiplication
/// in that order. X/Z signed zeros are retained; Y is ignored and returned as
/// positive zero. Returns None for invalid spacing, nonfinite X/Z, or overflow
/// of a quotient or product. At extreme magnitudes the ordinary f64 precision
/// limits still apply; this is not a general world-position validator.
pub fn snap_xz_origin(world_pos: DVec3, spacing: f64) -> Option<DVec3> {
    if !spacing.is_finite()
        || spacing <= 0.0
        || !world_pos.x.is_finite()
        || !world_pos.z.is_finite()
    {
        return None;
    }
    let x = world_pos.x / spacing;
    let z = world_pos.z / spacing;
    if !x.is_finite() || !z.is_finite() {
        return None;
    }
    let origin = DVec3::new(x.round() * spacing, 0.0, z.round() * spacing);
    origin.is_finite().then_some(origin)
}

/// Double-precision floating origin that rebases local space whenever the camera
/// drifts past `threshold`, preserving sub-millimeter `f32` precision at vast distances.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatingOrigin {
    origin: DVec3,
    threshold: f64,
}

impl FloatingOrigin {
    /// Creates a floating origin starting at world zero with the given rebase `threshold`.
    pub fn new(threshold: f64) -> EngineResult<Self> {
        Self::with_origin(DVec3::ZERO, threshold)
    }

    /// Creates a floating origin starting at `origin` with the given rebase `threshold`.
    pub fn with_origin(origin: DVec3, threshold: f64) -> EngineResult<Self> {
        if !origin.is_finite() {
            return Err(EngineError::InvalidArgument(
                "floating origin must be finite".to_owned(),
            ));
        }
        if !threshold.is_finite() || threshold <= 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "floating origin threshold must be finite and positive, got {threshold}"
            )));
        }
        Ok(Self { origin, threshold })
    }

    /// Current world-space origin anchor in double precision.
    #[inline]
    pub const fn origin(&self) -> DVec3 {
        self.origin
    }

    /// Distance threshold triggering a rebase.
    #[inline]
    pub const fn threshold(&self) -> f64 {
        self.threshold
    }

    /// Rebases the origin if `local_pos` is at or beyond `threshold` from local zero.
    ///
    /// Returns `Some(shift)` when rebased, where callers should subtract `shift` from
    /// every local-space position so their world coordinates remain invariant.
    pub fn maybe_rebase(&mut self, local_pos: DVec3) -> Option<DVec3> {
        if !local_pos.is_finite() {
            return None;
        }
        if local_pos.length() >= self.threshold {
            let shift = local_pos;
            let next = self.origin + shift;
            if !next.is_finite() {
                return None;
            }
            self.origin = next;
            Some(shift)
        } else {
            None
        }
    }

    /// Converts a local double-precision position into world coordinates.
    #[inline]
    pub fn to_world(&self, local_pos: DVec3) -> DVec3 {
        self.origin + local_pos
    }

    /// Converts a world double-precision position into local origin-relative coordinates.
    #[inline]
    pub fn to_local(&self, world_pos: DVec3) -> DVec3 {
        world_pos - self.origin
    }

    /// Converts a world position directly into camera-relative `f32` space.
    #[inline]
    pub fn to_camera_relative_f32(&self, world_pos: DVec3) -> Vec3 {
        to_camera_relative(world_pos, self.origin)
    }

    /// Builds an `f32` model matrix relative to this floating origin.
    #[inline]
    pub fn to_camera_relative_matrix(&self, transform: &WorldTransform) -> Mat4 {
        transform.to_camera_relative_matrix(self.origin)
    }
}

#[cfg(test)]
mod snapped_origin_tests {
    use super::snap_xz_origin;
    use pp_base::DVec3;

    #[test]
    fn ties_signed_zero_and_independent_nearest_grid() {
        let bits = |v: DVec3| v.to_array().map(f64::to_bits);
        let mut checked = 0;
        for k in [0.5_f64, 1.5] {
            let tie = k * 512.0;
            let low = f64::from_bits(tie.to_bits() - 1);
            let high = f64::from_bits(tie.to_bits() + 1);
            for sign in [-1.0, 1.0] {
                for (v, index) in [(low, k.floor()), (tie, k.ceil()), (high, k.ceil())] {
                    let p = DVec3::new(sign * v, f64::NAN, -sign * v);
                    assert_eq!(
                        snap_xz_origin(p, 512.0).map(bits),
                        Some(bits(DVec3::new(
                            sign * index * 512.0,
                            0.0,
                            -sign * index * 512.0
                        )))
                    );
                    checked += 1;
                }
            }
        }
        for spacing in [0.125_f64, 3.0, 512.0, 1024.0] {
            for i in -80..=80 {
                // Independent nearest integer on an exactly representable eighth-cell lattice.
                let n: i32 = i;
                let expected = if n < 0 { -((-n + 4) / 8) } else { (n + 4) / 8 };
                let v = f64::from(n) * spacing / 8.0;
                let x = f64::from(expected) * spacing;
                let x = if expected == 0 { x.copysign(v) } else { x };
                let p = DVec3::new(v, f64::INFINITY, -v);
                let result = DVec3::new(x, 0.0, -x);
                assert_eq!(snap_xz_origin(p, spacing).map(bits), Some(bits(result)));
                assert_eq!(
                    snap_xz_origin(result, spacing).map(bits),
                    Some(bits(result))
                );
                assert!((v - x).abs() <= spacing / 2.0);
                checked += 1;
            }
        }
        assert_eq!(
            snap_xz_origin(DVec3::new(-0.0, f64::NAN, 0.0), 512.0).map(bits),
            Some(bits(DVec3::new(-0.0, 0.0, 0.0)))
        );
        eprintln!("independent snapped origin: {checked} tie/lattice cases");
    }

    #[test]
    fn rejects_invalid_horizontal_inputs_and_nonfinite_intermediates() {
        for spacing in [0.0, -0.0, -1.0, f64::INFINITY, f64::NAN] {
            assert!(snap_xz_origin(DVec3::ZERO, spacing).is_none());
        }
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(snap_xz_origin(DVec3::new(v, 0.0, 0.0), 512.0).is_none());
            assert!(snap_xz_origin(DVec3::new(0.0, 0.0, v), 512.0).is_none());
        }
        assert!(snap_xz_origin(DVec3::new(f64::MAX, 0.0, 0.0), f64::MIN_POSITIVE).is_none());
        assert!(snap_xz_origin(DVec3::new(f64::MAX, 0.0, 0.0), f64::MAX * 0.6).is_none());
        assert_eq!(
            snap_xz_origin(DVec3::new(f64::MAX, f64::NAN, -f64::MAX), f64::MAX),
            Some(DVec3::new(f64::MAX, 0.0, -f64::MAX))
        );
        let small = f64::from_bits(1);
        assert_eq!(
            snap_xz_origin(DVec3::new(small, 0.0, -small), small),
            Some(DVec3::new(small, 0.0, -small))
        );
    }
}
