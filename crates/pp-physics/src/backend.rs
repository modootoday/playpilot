//! Backend-agnostic physics trait and anti-tunneling swept weapon helper.

use std::collections::HashSet;

use pp_base::{DVec3, EngineError, EngineResult, Quat, Vec3};

use crate::abi::{
    CharacterMoveDesc, CharacterMoveResult, HeightfieldDesc, PhysicsBackendKind, PhysicsBodyDesc,
    PhysicsBodyPose, PhysicsHandleCounts, RaycastHit, SweepHit,
};
use crate::handles::{BodyHandle, CharacterHandle, ColliderHandle, from_raw_handle};

/// Canonical fixed simulation tick rate in Hertz.
pub const FIXED_STEP_HZ: f64 = 60.0;

/// Canonical fixed simulation step duration (`1 / 60` second).
pub const FIXED_STEP_DT: f32 = 1.0 / 60.0;

/// Maximum fixed sub-steps executed in a single [`PhysicsBackend::step`] call.
pub const MAX_SUBSTEPS_PER_CALL: u32 = 8;

/// Default gravitational acceleration vector (meters per second squared).
pub const DEFAULT_GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);

/// Upper bound on weapon sweep sub-steps to prevent unbounded CPU work.
const MAX_WEAPON_SUBSTEPS: u32 = 256;

/// Swappable 3D physics backend seam.
///
/// All higher-level gameplay, animation, and networking crates interact solely
/// with this trait and `pp-physics` handles/descriptors.
pub trait PhysicsBackend: Send {
    /// Returns the kind identifier for this backend implementation.
    fn backend_kind(&self) -> PhysicsBackendKind;

    /// Creates a rigid body and its attached primary collider.
    fn create_body(&mut self, desc: &PhysicsBodyDesc) -> EngineResult<BodyHandle>;

    /// Destroys a previously created rigid body and its owned collider.
    fn destroy_body(&mut self, handle: BodyHandle) -> EngineResult<()>;

    /// Reads the current world-space pose and velocity of a live rigid body.
    fn get_body_pose(&self, handle: BodyHandle) -> EngineResult<PhysicsBodyPose>;

    /// Sets the target pose for a kinematic rigid body.
    fn set_kinematic_target(
        &mut self,
        handle: BodyHandle,
        position: DVec3,
        rotation: Quat,
    ) -> EngineResult<()>;

    /// Advances the simulation accumulator by `dt` seconds using fixed 60 Hz ticks.
    ///
    /// Returns the number of fixed sub-steps executed during this call.
    fn step(&mut self, dt: f32) -> EngineResult<u32>;

    /// Casts a ray from `origin` along `direction` up to `max_distance`.
    fn raycast(
        &self,
        origin: DVec3,
        direction: Vec3,
        max_distance: f32,
    ) -> EngineResult<Option<RaycastHit>>;

    /// Sweeps a vertical capsule from `start` to `end` and returns the earliest hit.
    fn sweep_capsule(
        &self,
        start: DVec3,
        end: DVec3,
        half_height: f32,
        radius: f32,
        ignore_body: Option<BodyHandle>,
    ) -> EngineResult<Option<SweepHit>>;

    /// Creates a kinematic character controller at `position`.
    fn create_character(
        &mut self,
        position: DVec3,
        half_height: f32,
        radius: f32,
    ) -> EngineResult<CharacterHandle>;

    /// Destroys a previously created kinematic character controller.
    fn destroy_character(&mut self, handle: CharacterHandle) -> EngineResult<()>;

    /// Teleports a live kinematic character controller to a finite world-space `position`.
    fn set_character_position(
        &mut self,
        handle: CharacterHandle,
        position: DVec3,
    ) -> EngineResult<()> {
        let _ = (handle, position);
        Ok(())
    }

    /// Moves a kinematic character controller according to `desc`.
    fn move_character(
        &mut self,
        handle: CharacterHandle,
        desc: &CharacterMoveDesc,
    ) -> EngineResult<CharacterMoveResult>;

    /// Registers a regular heightfield terrain collider and returns its handle.
    fn add_heightfield(
        &mut self,
        desc: &HeightfieldDesc,
        heights: &[f32],
    ) -> EngineResult<ColliderHandle>;

    /// Removes a previously registered heightfield collider.
    fn remove_heightfield(&mut self, handle: ColliderHandle) -> EngineResult<()>;

    /// Returns the number of live rigid bodies.
    fn body_count(&self) -> usize;

    /// Returns live handle counts across all physics resource categories.
    fn live_handle_counts(&self) -> PhysicsHandleCounts;
}

/// Anti-tunneling sub-stepped weapon sweep helper with hit-once deduplication.
///
/// Tracks hit [`BodyHandle`] entries across one or more frames of a melee swing
/// so fast blades never tunnel through thin target capsules and never apply
/// duplicate damage to the same target within a single swing.
pub struct SweptWeaponQuery {
    substeps: u32,
    blade_radius: f32,
    hit_bodies: HashSet<BodyHandle>,
}

impl SweptWeaponQuery {
    /// Creates a new swept weapon query helper.
    pub fn new(blade_radius: f32, substeps: u32) -> EngineResult<Self> {
        if !blade_radius.is_finite() || blade_radius <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "blade_radius must be finite and positive".to_owned(),
            ));
        }
        if substeps == 0 || substeps > MAX_WEAPON_SUBSTEPS {
            return Err(EngineError::InvalidArgument(format!(
                "substeps must be within 1..={MAX_WEAPON_SUBSTEPS}"
            )));
        }
        Ok(Self {
            substeps,
            blade_radius,
            hit_bodies: HashSet::new(),
        })
    }

    /// Returns the configured sub-step count.
    #[inline]
    pub const fn substeps(&self) -> u32 {
        self.substeps
    }

    /// Returns the configured blade sweep radius.
    #[inline]
    pub const fn blade_radius(&self) -> f32 {
        self.blade_radius
    }

    /// Clears the hit-once deduplication set at the start of a new weapon swing.
    pub fn reset_swing(&mut self) {
        self.hit_bodies.clear();
    }

    /// Returns `true` if `handle` has already been hit during the current swing.
    #[inline]
    pub fn already_hit(&self, handle: BodyHandle) -> bool {
        self.hit_bodies.contains(&handle)
    }

    /// Returns the number of unique bodies hit during the current swing.
    #[inline]
    pub fn hit_count(&self) -> usize {
        self.hit_bodies.len()
    }

    /// Sweeps a blade segment from `(prev_base, prev_tip)` to `(curr_base, curr_tip)`
    /// across `substeps` interpolated segments and outer/mid ribbon segments.
    ///
    /// Each unique non-ignored body is reported at most once until
    /// [`Self::reset_swing`] is called.
    pub fn sweep_blade_arc(
        &mut self,
        backend: &dyn PhysicsBackend,
        prev_base: DVec3,
        prev_tip: DVec3,
        curr_base: DVec3,
        curr_tip: DVec3,
        ignore_body: Option<BodyHandle>,
    ) -> EngineResult<Vec<SweepHit>> {
        if !prev_base.is_finite()
            || !prev_tip.is_finite()
            || !curr_base.is_finite()
            || !curr_tip.is_finite()
        {
            return Err(EngineError::InvalidArgument(
                "blade arc endpoints must be finite".to_owned(),
            ));
        }

        let mut new_hits = Vec::new();
        let inv_steps = 1.0 / (self.substeps as f64);

        // Include the initial blade segment on step 0 so stationary overlaps at
        // swing startup are not missed.
        self.probe_segment(backend, prev_base, prev_tip, ignore_body, &mut new_hits)?;

        let mut prev_mid_step = prev_base.lerp(prev_tip, 0.5);
        let mut prev_tip_step = prev_tip;

        for step_idx in 1..=self.substeps {
            let t = (step_idx as f64) * inv_steps;
            let base_t = prev_base.lerp(curr_base, t);
            let tip_t = prev_tip.lerp(curr_tip, t);
            let mid_t = base_t.lerp(tip_t, 0.5);

            // Sweep along the interpolated blade axis.
            self.probe_segment(backend, base_t, tip_t, ignore_body, &mut new_hits)?;
            // Sweep along mid and tip ribbon edges to eliminate gaps on wide arcs.
            self.probe_segment(backend, prev_mid_step, mid_t, ignore_body, &mut new_hits)?;
            self.probe_segment(backend, prev_tip_step, tip_t, ignore_body, &mut new_hits)?;

            prev_mid_step = mid_t;
            prev_tip_step = tip_t;
        }

        Ok(new_hits)
    }

    fn probe_segment(
        &mut self,
        backend: &dyn PhysicsBackend,
        start: DVec3,
        end: DVec3,
        ignore_body: Option<BodyHandle>,
        out_hits: &mut Vec<SweepHit>,
    ) -> EngineResult<()> {
        let Some(hit) = backend.sweep_capsule(start, end, 0.0, self.blade_radius, ignore_body)?
        else {
            return Ok(());
        };
        if hit.body.is_invalid() {
            return Ok(());
        }
        let handle = from_raw_handle(hit.body);
        if self.hit_bodies.insert(handle) {
            out_hits.push(hit);
        }
        Ok(())
    }
}
