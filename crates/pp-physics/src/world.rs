//! Pure deterministic headless 60 Hz 3D physics backend (`BuiltinPhysicsWorld`).
//!
//! Uses `pp_base::SlotMap` for ABA-safe generational handle tracking and strict
//! ascending-slot iteration order so two worlds given identical inputs produce
//! bit-identical trajectories and query results.

use pp_base::{DQuat, DVec3, EngineError, EngineResult, Quat, SlotMap, Vec3};

use crate::abi::{
    BodyKind, CharacterMoveDesc, CharacterMoveResult, ColliderShapeDesc, ColliderShapeKind,
    HeightfieldDesc, PhysicsBackendKind, PhysicsBodyDesc, PhysicsBodyPose, PhysicsHandleCounts,
    PhysicsLeakReport, PhysicsRawHandle, RaycastHit, SweepHit,
};
use crate::backend::{DEFAULT_GRAVITY, FIXED_STEP_HZ, MAX_SUBSTEPS_PER_CALL, PhysicsBackend};
use crate::handles::{
    BodyHandle, BodyMarker, CharacterHandle, CharacterMarker, ColliderHandle, ColliderMarker,
    ResourceTable, to_raw_handle,
};

const FIXED_STEP_DT_F64: f64 = 1.0 / FIXED_STEP_HZ;
const SWEEP_BISECTION_ITERS: u32 = 16;
const RAY_HEIGHTFIELD_BISECTION_ITERS: u32 = 12;
const GROUND_SNAP_EPS: f64 = 1.0e-4;
const WALKABLE_NORMAL_EPS: f32 = 1.0e-5;

struct ColliderEntry {
    is_heightfield: bool,
}

struct BodyEntry {
    kind: BodyKind,
    position: DVec3,
    rotation: Quat,
    linear_velocity: Vec3,
    mass: f32,
    inv_mass: f32,
    friction: f32,
    restitution: f32,
    linear_damping: f32,
    is_sensor: bool,
    use_gravity: bool,
    grounded: bool,
    shape: ColliderShapeDesc,
    collider: ColliderHandle,
    kinematic_target: Option<(DVec3, Quat)>,
}

struct CharacterEntry {
    position: DVec3,
    half_height: f32,
    radius: f32,
}

struct HeightfieldEntry {
    origin: DVec3,
    rows: u32,
    cols: u32,
    cell_size_x: f32,
    cell_size_z: f32,
    height_scale: f32,
    heights: Vec<f32>,
    collider: ColliderHandle,
}

impl HeightfieldEntry {
    fn max_x(&self) -> f64 {
        self.origin.x + ((self.cols - 1) as f64) * (self.cell_size_x as f64)
    }

    fn max_z(&self) -> f64 {
        self.origin.z + ((self.rows - 1) as f64) * (self.cell_size_z as f64)
    }

    fn sample_height_and_normal(&self, world_x: f64, world_z: f64) -> Option<(f64, Vec3)> {
        if world_x < self.origin.x
            || world_x > self.max_x()
            || world_z < self.origin.z
            || world_z > self.max_z()
        {
            return None;
        }
        let fx = (world_x - self.origin.x) / (self.cell_size_x as f64);
        let fz = (world_z - self.origin.z) / (self.cell_size_z as f64);
        let max_c = (self.cols - 2) as usize;
        let max_r = (self.rows - 2) as usize;
        let c0 = (fx.floor() as usize).min(max_c);
        let r0 = (fz.floor() as usize).min(max_r);
        let tx = (fx - (c0 as f64)).clamp(0.0, 1.0);
        let tz = (fz - (r0 as f64)).clamp(0.0, 1.0);

        let h00 = self.height_at(r0, c0);
        let h10 = self.height_at(r0, c0 + 1);
        let h01 = self.height_at(r0 + 1, c0);
        let h11 = self.height_at(r0 + 1, c0 + 1);

        // Exact triangle-plane interpolation matching PlayPilot's canonical quad diagonal
        // `(i00, i01, i11)` when `tx <= tz` and `(i00, i11, i10)` when `tx > tz`.
        let (rel_y, dh_dx, dh_dz) = if tx <= tz {
            let y = h00 + (h01 - h00) * tz + (h11 - h01) * tx;
            let gx = (h11 - h01) / (self.cell_size_x as f64);
            let gz = (h01 - h00) / (self.cell_size_z as f64);
            (y, gx, gz)
        } else {
            let y = h00 + (h10 - h00) * tx + (h11 - h10) * tz;
            let gx = (h10 - h00) / (self.cell_size_x as f64);
            let gz = (h11 - h10) / (self.cell_size_z as f64);
            (y, gx, gz)
        };
        let y = self.origin.y + rel_y;
        let normal = Vec3::new((-dh_dx) as f32, 1.0, (-dh_dz) as f32).normalize_or(Vec3::Y);
        Some((y, normal))
    }

    /// Samples a 5-point capsule footprint so the lower hemisphere stays tangent to
    /// sloped planes and convex ridges without clipping into uphill terrain.
    fn sample_capsule_support(
        &self,
        world_x: f64,
        world_z: f64,
        radius: f64,
    ) -> Option<(f64, Vec3)> {
        let (center_y, center_n) = self.sample_height_and_normal(world_x, world_z)?;
        let ny = f64::from(center_n.y.clamp(0.35, 1.0));
        // Exact vertical lift for a sphere of `radius` resting tangent to slope `normal`.
        let mut support_y = if ny < 0.999 {
            center_y + radius * (1.0 / ny - 1.0)
        } else {
            center_y
        };
        let mut support_n = center_n;
        let probe = (radius * 0.75).max(0.0);
        if probe > 1.0e-5 {
            // Vertical drop of the sphere surface at horizontal offset `0.75 * radius`:
            // `r * (1 - sqrt(1 - 0.75^2)) ~= 0.33856 * r`.
            let hemisphere_drop = radius * (1.0 - (1.0 - 0.75_f64 * 0.75_f64).sqrt());
            for (ox, oz) in [(probe, 0.0), (-probe, 0.0), (0.0, probe), (0.0, -probe)] {
                if let Some((sy, sn)) = self.sample_height_and_normal(world_x + ox, world_z + oz) {
                    let req_foot_y = sy - hemisphere_drop;
                    if req_foot_y > support_y {
                        support_y = req_foot_y;
                        support_n = sn;
                    }
                }
            }
        }
        Some((support_y, support_n))
    }

    fn height_at(&self, row: usize, col: usize) -> f64 {
        let cols = self.cols as usize;
        let idx = row * cols + col;
        let sample = self.heights.get(idx).copied().unwrap_or(0.0);
        (sample as f64) * (self.height_scale as f64)
    }

    fn signed_bounds_y(&self) -> (f64, f64) {
        let mut min_h = f64::INFINITY;
        let mut max_h = f64::NEG_INFINITY;
        for &h in &self.heights {
            let y = self.origin.y + (h as f64) * (self.height_scale as f64);
            if y < min_h {
                min_h = y;
            }
            if y > max_h {
                max_h = y;
            }
        }
        (min_h, max_h)
    }
}

/// Deterministic headless physics world implementing [`PhysicsBackend`].
pub struct BuiltinPhysicsWorld {
    gravity: Vec3,
    accumulator_sec: f64,
    total_steps: u64,
    allocations: u64,
    deallocations: u64,
    invalid_handle_errors: u64,
    bodies: ResourceTable<BodyMarker, BodyEntry>,
    colliders: ResourceTable<ColliderMarker, ColliderEntry>,
    characters: ResourceTable<CharacterMarker, CharacterEntry>,
    heightfields: SlotMap<HeightfieldEntry>,
}

impl Default for BuiltinPhysicsWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl BuiltinPhysicsWorld {
    /// Creates an empty deterministic physics world with default gravity.
    pub const fn new() -> Self {
        Self {
            gravity: DEFAULT_GRAVITY,
            accumulator_sec: 0.0,
            total_steps: 0,
            allocations: 0,
            deallocations: 0,
            invalid_handle_errors: 0,
            bodies: ResourceTable::new(),
            colliders: ResourceTable::new(),
            characters: ResourceTable::new(),
            heightfields: SlotMap::new(),
        }
    }

    /// Creates an empty deterministic physics world with custom gravity.
    pub fn with_gravity(gravity: Vec3) -> EngineResult<Self> {
        if !gravity.is_finite() {
            return Err(EngineError::InvalidArgument(
                "gravity must be finite".to_owned(),
            ));
        }
        Ok(Self {
            gravity,
            ..Self::new()
        })
    }

    /// Returns the world's gravitational acceleration vector.
    #[inline]
    pub const fn gravity(&self) -> Vec3 {
        self.gravity
    }

    /// Returns the total number of fixed 60 Hz simulation steps completed.
    #[inline]
    pub const fn total_steps(&self) -> u64 {
        self.total_steps
    }

    /// Returns a lifetime handle allocation and leak-tracking report for this world.
    pub fn leak_report(&self) -> PhysicsLeakReport {
        PhysicsLeakReport {
            allocations: self.allocations,
            deallocations: self.deallocations,
            invalid_handle_errors: self.invalid_handle_errors,
            counts: self.live_handle_counts(),
        }
    }

    /// Verifies that zero rigid bodies, colliders, characters, or heightfields remain live.
    pub fn assert_no_leaks(&self) -> EngineResult<()> {
        let report = self.leak_report();
        if !report.is_clean() {
            return Err(EngineError::Internal(format!(
                "physics leak detected: bodies={}, colliders={}, characters={}, heightfields={}",
                report.counts.bodies,
                report.counts.colliders,
                report.counts.characters,
                report.counts.heightfields,
            )));
        }
        Ok(())
    }

    /// Advances the world deterministically by exactly `ticks` fixed 60 Hz steps.
    pub fn step_fixed_ticks(&mut self, ticks: u32) -> EngineResult<u32> {
        for _ in 0..ticks {
            self.step_fixed(FIXED_STEP_DT_F64);
        }
        Ok(ticks)
    }

    /// Returns the current world-space center position of a live character controller.
    pub fn character_position(&self, handle: CharacterHandle) -> EngineResult<DVec3> {
        self.characters
            .get(handle)
            .map(|entry| entry.position)
            .ok_or_else(|| {
                EngineError::NotFound(format!(
                    "character handle ({}, {}) is invalid",
                    handle.index(),
                    handle.generation()
                ))
            })
    }

    /// Teleports a live character controller to a finite world-space `position`.
    pub fn set_character_position(
        &mut self,
        handle: CharacterHandle,
        position: DVec3,
    ) -> EngineResult<()> {
        if !position.is_finite() {
            return Err(EngineError::InvalidArgument(
                "character position must be finite".to_owned(),
            ));
        }
        let Some(entry) = self.characters.get_mut(handle) else {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            return Err(EngineError::NotFound(format!(
                "character handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        entry.position = position;
        Ok(())
    }

    /// Advances the world by exactly one fixed 60 Hz simulation sub-step.
    fn step_fixed(&mut self, dt: f64) {
        let dt_f32 = dt as f32;
        // Collect live body handles in deterministic ascending slot order.
        let handles: Vec<BodyHandle> = self.bodies.iter().map(|(h, _)| h).collect();

        // 1. Apply kinematic targets and integrate dynamic body velocities & positions.
        for &handle in &handles {
            if let Some(body) = self.bodies.get_mut(handle) {
                match body.kind {
                    BodyKind::Static => {
                        body.grounded = false;
                    }
                    BodyKind::Kinematic => {
                        body.grounded = false;
                        if let Some((target_pos, target_rot)) = body.kinematic_target.take() {
                            if dt > 0.0 {
                                body.linear_velocity =
                                    ((target_pos - body.position) / dt).as_vec3();
                            }
                            body.position = target_pos;
                            body.rotation = target_rot;
                        }
                    }
                    BodyKind::Dynamic => {
                        body.grounded = false;
                        if body.use_gravity {
                            body.linear_velocity += self.gravity * dt_f32;
                        }
                        let damping = (1.0 - body.linear_damping * dt_f32).max(0.0);
                        body.linear_velocity *= damping;
                        body.position += body.linear_velocity.as_dvec3() * dt;
                    }
                }
            }
        }

        // 2. Resolve dynamic body collisions against terrain heightfields.
        for &handle in &handles {
            if let Some(body) = self.bodies.get_mut(handle) {
                if body.kind != BodyKind::Dynamic || body.is_sensor {
                    continue;
                }
                let lowest_offset = shape_bottom_extent(&body.shape, body.rotation);
                for (_, hf) in self.heightfields.iter() {
                    let Some((ground_y, normal)) =
                        hf.sample_height_and_normal(body.position.x, body.position.z)
                    else {
                        continue;
                    };
                    let bottom_y = body.position.y - lowest_offset;
                    let penetration = ground_y - bottom_y;
                    if penetration > 0.0 {
                        body.position.y += penetration;
                        let vn = body.linear_velocity.dot(normal);
                        if vn < 0.0 {
                            let bounce = if vn.abs() > 0.5 {
                                body.restitution
                            } else {
                                0.0
                            };
                            let j = -(1.0 + bounce) * vn;
                            body.linear_velocity += normal * j;

                            // Apply simple tangential Coulomb friction damping.
                            let vt =
                                body.linear_velocity - normal * body.linear_velocity.dot(normal);
                            let vt_len = vt.length();
                            if vt_len > 1.0e-6 {
                                let max_friction = body.friction * j.abs();
                                let friction_scale = (max_friction / vt_len).min(1.0);
                                body.linear_velocity -= vt * friction_scale;
                            }
                        }
                        if normal.y > 0.35 {
                            body.grounded = true;
                        }
                    }
                }
            }
        }

        // 3. Resolve pairwise solid body collisions in deterministic order.
        let count = handles.len();
        for i in 0..count {
            for j in (i + 1)..count {
                let ha = handles[i];
                let hb = handles[j];
                let (Some(a), Some(b)) = (self.bodies.get(ha), self.bodies.get(hb)) else {
                    continue;
                };
                if a.is_sensor || b.is_sensor {
                    continue;
                }
                if a.kind != BodyKind::Dynamic && b.kind != BodyKind::Dynamic {
                    continue;
                }
                let Some((normal, penetration)) = compute_body_contact(a, b) else {
                    continue;
                };
                let inv_mass_a = if a.kind == BodyKind::Dynamic {
                    a.inv_mass
                } else {
                    0.0
                };
                let inv_mass_b = if b.kind == BodyKind::Dynamic {
                    b.inv_mass
                } else {
                    0.0
                };
                let total_inv_mass = inv_mass_a + inv_mass_b;
                if total_inv_mass <= 0.0 {
                    continue;
                }

                let correction = (penetration as f64) / (total_inv_mass as f64);
                let delta_a = normal.as_dvec3() * (-correction * (inv_mass_a as f64));
                let delta_b = normal.as_dvec3() * (correction * (inv_mass_b as f64));

                let rel_vel = b.linear_velocity - a.linear_velocity;
                let vn = rel_vel.dot(normal);
                let restitution = a.restitution.max(b.restitution);
                let friction = (a.friction * b.friction).sqrt();

                let mut impulse = Vec3::ZERO;
                if vn < 0.0 {
                    let bounce = if vn.abs() > 0.5 { restitution } else { 0.0 };
                    let j_norm = -(1.0 + bounce) * vn / total_inv_mass;
                    impulse += normal * j_norm;

                    let vt = rel_vel - normal * vn;
                    let vt_len = vt.length();
                    if vt_len > 1.0e-6 {
                        let jt =
                            (-vt_len / total_inv_mass).clamp(-j_norm * friction, j_norm * friction);
                        impulse += (vt / vt_len) * jt;
                    }
                }

                let b_supports_a = normal.y < -0.35;
                let a_supports_b = normal.y > 0.35;

                if let Some(body_a) = self.bodies.get_mut(ha)
                    && body_a.kind == BodyKind::Dynamic
                {
                    body_a.position += delta_a;
                    body_a.linear_velocity -= impulse * inv_mass_a;
                    if b_supports_a {
                        body_a.grounded = true;
                    }
                }
                if let Some(body_b) = self.bodies.get_mut(hb)
                    && body_b.kind == BodyKind::Dynamic
                {
                    body_b.position += delta_b;
                    body_b.linear_velocity += impulse * inv_mass_b;
                    if a_supports_b {
                        body_b.grounded = true;
                    }
                }
            }
        }

        self.total_steps += 1;
    }

    fn highest_walkable_ground(
        &self,
        x: f64,
        z: f64,
        foot_y: f64,
        max_step_up: f64,
    ) -> Option<(f64, Vec3)> {
        let mut best: Option<(f64, Vec3)> = None;
        for (_, hf) in self.heightfields.iter() {
            let Some((gy, normal)) = hf.sample_height_and_normal(x, z) else {
                continue;
            };
            if gy <= foot_y + max_step_up + GROUND_SNAP_EPS {
                match best {
                    Some((by, _)) if gy <= by => {}
                    _ => best = Some((gy, normal)),
                }
            }
        }
        best
    }

    /// Unconditional terrain footprint support query (no upper step-up cutoff) used
    /// to guarantee characters can never remain embedded below terrain after warps or falls.
    fn highest_terrain_at_footprint(&self, x: f64, z: f64, radius: f64) -> Option<(f64, Vec3)> {
        let mut best: Option<(f64, Vec3)> = None;
        for (_, hf) in self.heightfields.iter() {
            let Some((gy, normal)) = hf.sample_capsule_support(x, z, radius) else {
                continue;
            };
            match best {
                Some((by, _)) if gy <= by => {}
                _ => best = Some((gy, normal)),
            }
        }
        best
    }

    fn highest_body_support(
        &self,
        pos_xz: (f64, f64),
        radius: f32,
        foot_y: f64,
        max_step_up: f64,
    ) -> Option<(f64, Vec3)> {
        let mut best: Option<(f64, Vec3)> = None;
        let test_radius = radius as f64;
        for (_, body) in self.bodies.iter() {
            if body.is_sensor || body.kind == BodyKind::Dynamic {
                continue;
            }
            let top_y = match body.shape.kind {
                ColliderShapeKind::Box => {
                    let half = Vec3::new(
                        body.shape.params[0],
                        body.shape.params[1],
                        body.shape.params[2],
                    );
                    let world_half = rotated_box_world_half_extents(half, body.rotation);
                    let dx = (pos_xz.0 - body.position.x).abs();
                    let dz = (pos_xz.1 - body.position.z).abs();
                    if dx > (world_half.x as f64) + test_radius
                        || dz > (world_half.z as f64) + test_radius
                    {
                        continue;
                    }
                    body.position.y + (world_half.y as f64)
                }
                ColliderShapeKind::Sphere => {
                    let r = body.shape.params[0] as f64;
                    let dx = pos_xz.0 - body.position.x;
                    let dz = pos_xz.1 - body.position.z;
                    if dx * dx + dz * dz > (r + test_radius) * (r + test_radius) {
                        continue;
                    }
                    body.position.y + r
                }
                ColliderShapeKind::Capsule => {
                    let hh = body.shape.params[0] as f64;
                    let r = body.shape.params[1] as f64;
                    let dx = pos_xz.0 - body.position.x;
                    let dz = pos_xz.1 - body.position.z;
                    if dx * dx + dz * dz > (r + test_radius) * (r + test_radius) {
                        continue;
                    }
                    body.position.y + hh + r
                }
                ColliderShapeKind::Heightfield => continue,
            };
            if top_y <= foot_y + max_step_up + GROUND_SNAP_EPS
                && top_y >= foot_y - max_step_up - 0.5
            {
                match best {
                    Some((by, _)) if top_y <= by => {}
                    _ => best = Some((top_y, Vec3::Y)),
                }
            }
        }
        best
    }

    fn capsule_overlaps_world(
        &self,
        center: DVec3,
        half_height: f32,
        radius: f32,
        ignore_body: Option<BodyHandle>,
    ) -> Option<(PhysicsRawHandle, DVec3, Vec3)> {
        let mut hit: Option<(PhysicsRawHandle, DVec3, Vec3)> = None;

        for (handle, body) in self.bodies.iter() {
            if Some(handle) == ignore_body || body.is_sensor {
                continue;
            }
            if let Some((point, normal)) = capsule_vs_body(center, half_height, radius, body) {
                hit = Some((to_raw_handle(handle), point, normal));
                return hit;
            }
        }

        for (_, hf) in self.heightfields.iter() {
            let Some((gy, normal)) = hf.sample_height_and_normal(center.x, center.z) else {
                continue;
            };
            let bottom_y = center.y - (half_height as f64) - (radius as f64);
            if bottom_y <= gy {
                let point = DVec3::new(center.x, gy, center.z);
                hit = Some((PhysicsRawHandle::INVALID, point, normal));
                return hit;
            }
        }

        hit
    }
}

impl PhysicsBackend for BuiltinPhysicsWorld {
    fn backend_kind(&self) -> PhysicsBackendKind {
        PhysicsBackendKind::Null
    }

    fn create_body(&mut self, desc: &PhysicsBodyDesc) -> EngineResult<BodyHandle> {
        desc.validate()?;
        let rotation = desc.rotation_quat().normalize();
        let inv_mass = if desc.kind == BodyKind::Dynamic {
            1.0 / desc.mass
        } else {
            0.0
        };

        let collider = self.colliders.insert(ColliderEntry {
            is_heightfield: false,
        })?;

        let entry = BodyEntry {
            kind: desc.kind,
            position: desc.position_dvec3(),
            rotation,
            linear_velocity: desc.linear_velocity_vec3(),
            mass: desc.mass,
            inv_mass,
            friction: desc.friction,
            restitution: desc.restitution,
            linear_damping: desc.linear_damping,
            is_sensor: desc.is_sensor != 0,
            use_gravity: desc.use_gravity != 0 && desc.kind == BodyKind::Dynamic,
            grounded: false,
            shape: desc.shape,
            collider,
            kinematic_target: None,
        };

        let body_handle = match self.bodies.insert(entry) {
            Ok(h) => h,
            Err(err) => {
                let _ = self.colliders.remove(collider);
                return Err(err);
            }
        };
        self.allocations = self.allocations.saturating_add(1);

        Ok(body_handle)
    }

    fn destroy_body(&mut self, handle: BodyHandle) -> EngineResult<()> {
        let Some(body) = self.bodies.remove(handle) else {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            return Err(EngineError::NotFound(format!(
                "body handle ({}, {}) is invalid or already destroyed",
                handle.index(),
                handle.generation()
            )));
        };
        let _ = self.colliders.remove(body.collider);
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn get_body_pose(&self, handle: BodyHandle) -> EngineResult<PhysicsBodyPose> {
        let Some(body) = self.bodies.get(handle) else {
            return Err(EngineError::NotFound(format!(
                "body handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        let _ = body.mass;
        Ok(PhysicsBodyPose {
            position: [body.position.x, body.position.y, body.position.z],
            rotation: [
                body.rotation.x,
                body.rotation.y,
                body.rotation.z,
                body.rotation.w,
            ],
            linear_velocity: [
                body.linear_velocity.x,
                body.linear_velocity.y,
                body.linear_velocity.z,
            ],
            grounded: u8::from(body.grounded),
            reserved: [0; 3],
        })
    }

    fn set_kinematic_target(
        &mut self,
        handle: BodyHandle,
        position: DVec3,
        rotation: Quat,
    ) -> EngineResult<()> {
        if !position.is_finite() {
            return Err(EngineError::InvalidArgument(
                "kinematic target position must be finite".to_owned(),
            ));
        }
        let rot_len_sq = rotation.length_squared();
        if !rot_len_sq.is_finite() || rot_len_sq <= 1.0e-12 {
            return Err(EngineError::InvalidArgument(
                "kinematic target rotation must be finite and non-zero".to_owned(),
            ));
        }
        let Some(body) = self.bodies.get_mut(handle) else {
            return Err(EngineError::NotFound(format!(
                "body handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        if body.kind != BodyKind::Kinematic {
            return Err(EngineError::InvalidArgument(
                "set_kinematic_target requires a Kinematic body".to_owned(),
            ));
        }
        body.kinematic_target = Some((position, rotation.normalize()));
        Ok(())
    }

    fn step(&mut self, dt: f32) -> EngineResult<u32> {
        if !dt.is_finite() || dt < 0.0 {
            return Err(EngineError::InvalidArgument(
                "step dt must be finite and non-negative".to_owned(),
            ));
        }
        self.accumulator_sec += dt as f64;
        let mut substeps = 0u32;
        while self.accumulator_sec + 1.0e-12 >= FIXED_STEP_DT_F64 {
            if substeps >= MAX_SUBSTEPS_PER_CALL {
                // Prevent spiral-of-death by discarding excess accumulated backlog.
                self.accumulator_sec = 0.0;
                break;
            }
            self.step_fixed(FIXED_STEP_DT_F64);
            self.accumulator_sec -= FIXED_STEP_DT_F64;
            if self.accumulator_sec < 0.0 {
                self.accumulator_sec = 0.0;
            }
            substeps += 1;
        }
        Ok(substeps)
    }

    fn raycast(
        &self,
        origin: DVec3,
        direction: Vec3,
        max_distance: f32,
    ) -> EngineResult<Option<RaycastHit>> {
        if !origin.is_finite() || !direction.is_finite() {
            return Err(EngineError::InvalidArgument(
                "ray origin and direction must be finite".to_owned(),
            ));
        }
        if !max_distance.is_finite() || max_distance <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "ray max_distance must be finite and positive".to_owned(),
            ));
        }
        let dir_len = direction.length();
        if dir_len <= 1.0e-8 {
            return Err(EngineError::InvalidArgument(
                "ray direction must be non-zero".to_owned(),
            ));
        }
        let dir = (direction / dir_len).as_dvec3();
        let max_dist = max_distance as f64;

        let mut closest: Option<RaycastHit> = None;

        for (handle, body) in self.bodies.iter() {
            let hit = match body.shape.kind {
                ColliderShapeKind::Sphere => ray_vs_sphere(
                    origin,
                    dir,
                    max_dist,
                    body.position,
                    body.shape.params[0] as f64,
                ),
                ColliderShapeKind::Capsule => ray_vs_capsule(
                    origin,
                    dir,
                    max_dist,
                    body.position,
                    body.rotation,
                    body.shape.params[0] as f64,
                    body.shape.params[1] as f64,
                ),
                ColliderShapeKind::Box => ray_vs_box(
                    origin,
                    dir,
                    max_dist,
                    body.position,
                    body.rotation,
                    Vec3::new(
                        body.shape.params[0],
                        body.shape.params[1],
                        body.shape.params[2],
                    )
                    .as_dvec3(),
                ),
                ColliderShapeKind::Heightfield => None,
            };

            if let Some((dist, normal)) = hit {
                let is_better = match closest {
                    Some(prev) => (dist as f32) < prev.distance,
                    None => true,
                };
                if is_better {
                    let pt = origin + dir * dist;
                    closest = Some(RaycastHit {
                        body: to_raw_handle(handle),
                        distance: dist as f32,
                        reserved0: 0,
                        point: [pt.x, pt.y, pt.z],
                        normal: [normal.x, normal.y, normal.z],
                        reserved1: 0,
                    });
                }
            }
        }

        for (_, hf) in self.heightfields.iter() {
            if let Some((dist, normal)) = ray_vs_heightfield(origin, dir, max_dist, hf) {
                let is_better = match closest {
                    Some(prev) => (dist as f32) < prev.distance,
                    None => true,
                };
                if is_better {
                    let pt = origin + dir * dist;
                    closest = Some(RaycastHit {
                        body: PhysicsRawHandle::INVALID,
                        distance: dist as f32,
                        reserved0: 0,
                        point: [pt.x, pt.y, pt.z],
                        normal: [normal.x, normal.y, normal.z],
                        reserved1: 0,
                    });
                }
            }
        }

        Ok(closest)
    }

    fn sweep_capsule(
        &self,
        start: DVec3,
        end: DVec3,
        half_height: f32,
        radius: f32,
        ignore_body: Option<BodyHandle>,
    ) -> EngineResult<Option<SweepHit>> {
        if !start.is_finite() || !end.is_finite() {
            return Err(EngineError::InvalidArgument(
                "sweep endpoints must be finite".to_owned(),
            ));
        }
        if !half_height.is_finite() || half_height < 0.0 {
            return Err(EngineError::InvalidArgument(
                "sweep half_height must be finite and non-negative".to_owned(),
            ));
        }
        if !radius.is_finite() || radius <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "sweep radius must be finite and positive".to_owned(),
            ));
        }

        let sweep_vec = end - start;
        let sweep_len = sweep_vec.length();

        // Check immediate overlap at start (fraction = 0.0).
        if let Some((body_raw, point, normal)) =
            self.capsule_overlaps_world(start, half_height, radius, ignore_body)
        {
            return Ok(Some(SweepHit {
                body: body_raw,
                fraction: 0.0,
                distance: 0.0,
                point: [point.x, point.y, point.z],
                normal: [normal.x, normal.y, normal.z],
                reserved: 0,
            }));
        }

        if sweep_len <= 1.0e-12 {
            return Ok(None);
        }

        // Sample along the sweep segment conservatively to catch thin targets,
        // then refine the earliest hit with binary search.
        let min_step = (radius as f64 * 0.5).max(0.05);
        let samples = ((sweep_len / min_step).ceil() as usize).clamp(4, 256);

        let mut hit_interval: Option<(f64, f64, PhysicsRawHandle, DVec3, Vec3)> = None;
        let mut prev_t = 0.0;
        for idx in 1..=samples {
            let t = (idx as f64) / (samples as f64);
            let pos = start.lerp(end, t);
            if let Some((body_raw, point, normal)) =
                self.capsule_overlaps_world(pos, half_height, radius, ignore_body)
            {
                hit_interval = Some((prev_t, t, body_raw, point, normal));
                break;
            }
            prev_t = t;
        }

        let Some((mut lo, mut hi, mut body_raw, mut point, mut normal)) = hit_interval else {
            return Ok(None);
        };

        for _ in 0..SWEEP_BISECTION_ITERS {
            let mid = 0.5 * (lo + hi);
            let pos = start.lerp(end, mid);
            if let Some((h_body, h_point, h_normal)) =
                self.capsule_overlaps_world(pos, half_height, radius, ignore_body)
            {
                hi = mid;
                body_raw = h_body;
                point = h_point;
                normal = h_normal;
            } else {
                lo = mid;
            }
        }

        Ok(Some(SweepHit {
            body: body_raw,
            fraction: hi as f32,
            distance: (hi * sweep_len) as f32,
            point: [point.x, point.y, point.z],
            normal: [normal.x, normal.y, normal.z],
            reserved: 0,
        }))
    }

    fn create_character(
        &mut self,
        position: DVec3,
        half_height: f32,
        radius: f32,
    ) -> EngineResult<CharacterHandle> {
        if !position.is_finite() {
            return Err(EngineError::InvalidArgument(
                "character position must be finite".to_owned(),
            ));
        }
        if !half_height.is_finite() || half_height < 0.0 {
            return Err(EngineError::InvalidArgument(
                "character half_height must be finite and non-negative".to_owned(),
            ));
        }
        if !radius.is_finite() || radius <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "character radius must be finite and positive".to_owned(),
            ));
        }
        let handle = self.characters.insert(CharacterEntry {
            position,
            half_height,
            radius,
        })?;
        self.allocations = self.allocations.saturating_add(1);
        Ok(handle)
    }

    fn destroy_character(&mut self, handle: CharacterHandle) -> EngineResult<()> {
        if self.characters.remove(handle).is_none() {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            return Err(EngineError::NotFound(format!(
                "character handle ({}, {}) is invalid or already destroyed",
                handle.index(),
                handle.generation()
            )));
        }
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn set_character_position(
        &mut self,
        handle: CharacterHandle,
        position: DVec3,
    ) -> EngineResult<()> {
        BuiltinPhysicsWorld::set_character_position(self, handle, position)
    }

    fn move_character(
        &mut self,
        handle: CharacterHandle,
        desc: &CharacterMoveDesc,
    ) -> EngineResult<CharacterMoveResult> {
        desc.validate()?;
        let Some(entry) = self.characters.get(handle) else {
            return Err(EngineError::NotFound(format!(
                "character handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };

        let start_pos = entry.position;
        let half_height = desc.half_height.max(entry.half_height);
        let radius = desc.radius.max(entry.radius);
        let total_foot_offset = (half_height as f64) + (radius as f64);
        let step_height = desc.step_height as f64;
        let min_walkable_ny = desc.max_slope_deg.to_radians().cos();

        let desired = desc.displacement_vec3().as_dvec3();
        let move_len = desired.length();
        let max_substep_dist = (radius as f64 * 0.5).max(0.05);
        let max_character_substeps = 4096_usize;
        let move_substeps = if move_len.is_finite() {
            ((move_len / max_substep_dist).ceil() as usize).clamp(1, max_character_substeps)
        } else {
            1
        };
        let step_delta = desired / (move_substeps as f64);

        let mut target = start_pos;
        let mut hit_wall = false;
        let mut body_support_seen = false;
        let mut slope_deg = 0.0_f32;
        let mut active_step_delta = step_delta;

        for _ in 0..move_substeps {
            let prev_step_pos = target;
            target += active_step_delta;

            // 1. Check terrain slope clamping with oblique contour sliding.
            let prev_foot_y = prev_step_pos.y - total_foot_offset;
            if let Some((target_gy, target_n)) =
                self.highest_walkable_ground(target.x, target.z, prev_foot_y, step_height * 4.0)
            {
                let target_slope_deg = target_n.y.clamp(-1.0, 1.0).acos().to_degrees();
                let climbing = target_gy > prev_foot_y + GROUND_SNAP_EPS;
                if climbing && target_n.y + WALKABLE_NORMAL_EPS < min_walkable_ny {
                    let n_xz = Vec3::new(target_n.x, 0.0, target_n.z).normalize_or_zero();
                    let d_xz =
                        Vec3::new(active_step_delta.x as f32, 0.0, active_step_delta.z as f32);
                    let t_xz = Vec3::new(-n_xz.z, 0.0, n_xz.x);
                    let d_len = d_xz.length();
                    let along = if d_len > 1.0e-6 && t_xz.length_squared() > 0.5 {
                        d_xz.dot(t_xz)
                    } else {
                        0.0
                    };
                    // Purely head-on push stops cleanly; oblique push slides along the cliff contour.
                    if d_len <= 1.0e-6 || (along.abs() / d_len) < 0.05 {
                        target.x = prev_step_pos.x;
                        target.z = prev_step_pos.z;
                        hit_wall = true;
                        slope_deg = target_slope_deg;
                        break;
                    }
                    let slid = t_xz * along;
                    let candidate_x = prev_step_pos.x + f64::from(slid.x);
                    let candidate_z = prev_step_pos.z + f64::from(slid.z);
                    let prev_gy = self
                        .highest_terrain_at_footprint(
                            prev_step_pos.x,
                            prev_step_pos.z,
                            f64::from(radius),
                        )
                        .map_or(prev_foot_y, |(y, _)| y)
                        .max(prev_foot_y);
                    let still_too_steep = self
                        .highest_walkable_ground(
                            candidate_x,
                            candidate_z,
                            prev_gy,
                            step_height * 4.0,
                        )
                        .is_some_and(|(gy2, n2)| {
                            gy2 > prev_gy + GROUND_SNAP_EPS
                                && n2.y + WALKABLE_NORMAL_EPS < min_walkable_ny
                        });
                    if still_too_steep {
                        target.x = prev_step_pos.x;
                        target.z = prev_step_pos.z;
                        hit_wall = true;
                        slope_deg = target_slope_deg;
                        break;
                    }
                    target.x = candidate_x;
                    target.z = candidate_z;
                    hit_wall = true;
                    slope_deg = target_slope_deg;
                }
            }

            // 2. Resolve lateral wall collisions against solid bodies (with step-up check).
            for (_, body) in self.bodies.iter() {
                if body.is_sensor {
                    continue;
                }
                let Some((push, normal, top_y)) =
                    resolve_character_vs_body(target, half_height, radius, body)
                else {
                    continue;
                };
                let foot_y = target.y - total_foot_offset;
                // Allow stepping up onto ledges within step_height.
                if top_y <= foot_y + step_height + GROUND_SNAP_EPS
                    && top_y >= foot_y - GROUND_SNAP_EPS
                {
                    target.y = top_y + total_foot_offset;
                    if active_step_delta.y < 0.0 {
                        active_step_delta.y = 0.0;
                    }
                    body_support_seen = true;
                    slope_deg = 0.0;
                    continue;
                }
                if normal.y.abs() < min_walkable_ny {
                    let horiz_push = Vec3::new(push.x, 0.0, push.z);
                    target += horiz_push.as_dvec3();
                    // Slide remaining horizontal displacement along the wall tangent.
                    let n_xz = Vec3::new(normal.x, 0.0, normal.z).normalize_or_zero();
                    if n_xz.length_squared() > 0.0 {
                        let d_xz =
                            Vec3::new(active_step_delta.x as f32, 0.0, active_step_delta.z as f32);
                        let into = d_xz.dot(n_xz);
                        if into < 0.0 {
                            let slid = d_xz - n_xz * into;
                            active_step_delta.x = slid.x as f64;
                            active_step_delta.z = slid.z as f64;
                        }
                    }
                    hit_wall = true;
                } else {
                    target += push.as_dvec3();
                    if normal.y >= min_walkable_ny {
                        if active_step_delta.y < 0.0 {
                            active_step_delta.y = 0.0;
                        }
                        body_support_seen = true;
                        slope_deg = normal.y.clamp(-1.0, 1.0).acos().to_degrees();
                    }
                }
            }
        }

        // 3. Unconditional terrain footprint anti-sink + walkable ground snap.
        // Grounded describes the resulting position, not an earlier substep.
        let mut grounded = false;
        let cur_foot_y = target.y - total_foot_offset;
        let hf_ground = self.highest_terrain_at_footprint(target.x, target.z, f64::from(radius));
        let body_ground =
            self.highest_body_support((target.x, target.z), radius, cur_foot_y, step_height);

        let best_ground = match (hf_ground, body_ground) {
            (Some(a), Some(b)) => {
                if a.0 >= b.0 {
                    Some(a)
                } else {
                    Some(b)
                }
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        if let Some((gy, normal)) = best_ground {
            let g_slope_deg = normal.y.clamp(-1.0, 1.0).acos().to_degrees();
            if cur_foot_y < gy {
                // Unconditional anti-sink depenetration (even after warps or deep drops).
                target.y = gy + total_foot_offset;
                slope_deg = g_slope_deg;
                if normal.y + WALKABLE_NORMAL_EPS >= min_walkable_ny {
                    grounded = true;
                } else {
                    hit_wall = true;
                }
            } else if cur_foot_y <= gy + step_height + GROUND_SNAP_EPS
                && normal.y + WALKABLE_NORMAL_EPS >= min_walkable_ny
            {
                target.y = gy + total_foot_offset;
                grounded = true;
                slope_deg = g_slope_deg;
            }
        }

        // Dynamic bodies are deliberately excluded from the static ground-snap
        // query. Preserve actual terminal body support after a supporting
        // contact, without snapping or changing the resolved movement. A
        // downward contact probe uses the existing solver and ground epsilon
        // so a touching (already depenetrated) capsule still qualifies.
        if !grounded && body_support_seen {
            let probe = target - DVec3::Y * GROUND_SNAP_EPS;
            for (_, body) in self.bodies.iter() {
                if body.is_sensor {
                    continue;
                }
                if let Some((_, normal, _)) =
                    resolve_character_vs_body(probe, half_height, radius, body)
                    && normal.y >= min_walkable_ny
                {
                    grounded = true;
                    slope_deg = normal.y.clamp(-1.0, 1.0).acos().to_degrees();
                    break;
                }
            }
        }

        if let Some(entry_mut) = self.characters.get_mut(handle) {
            entry_mut.position = target;
            entry_mut.half_height = half_height;
            entry_mut.radius = radius;
        }

        let applied = (target - start_pos).as_vec3();
        Ok(CharacterMoveResult {
            position: [target.x, target.y, target.z],
            applied_displacement: [applied.x, applied.y, applied.z],
            slope_deg,
            grounded: u8::from(grounded),
            hit_wall: u8::from(hit_wall),
            reserved: [0; 6],
        })
    }

    fn add_heightfield(
        &mut self,
        desc: &HeightfieldDesc,
        heights: &[f32],
    ) -> EngineResult<ColliderHandle> {
        desc.validate(heights)?;
        let collider = self.colliders.insert(ColliderEntry {
            is_heightfield: true,
        })?;
        let entry = HeightfieldEntry {
            origin: desc.origin_dvec3(),
            rows: desc.rows,
            cols: desc.cols,
            cell_size_x: desc.cell_size_x,
            cell_size_z: desc.cell_size_z,
            height_scale: desc.height_scale,
            heights: heights.to_vec(),
            collider,
        };
        if let Err(err) = self.heightfields.insert(entry) {
            let _ = self.colliders.remove(collider);
            return Err(err);
        }
        self.allocations = self.allocations.saturating_add(1);
        Ok(collider)
    }

    fn remove_heightfield(&mut self, handle: ColliderHandle) -> EngineResult<()> {
        let Some(col) = self.colliders.get(handle) else {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            return Err(EngineError::NotFound(format!(
                "heightfield collider handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        if !col.is_heightfield {
            return Err(EngineError::InvalidArgument(
                "collider handle belongs to a rigid body, not a heightfield".to_owned(),
            ));
        }
        let target = self
            .heightfields
            .iter()
            .find_map(|(hf_h, hf)| (hf.collider == handle).then_some(hf_h));
        let Some(hf_handle) = target else {
            self.invalid_handle_errors = self.invalid_handle_errors.saturating_add(1);
            return Err(EngineError::NotFound(format!(
                "heightfield collider handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        let _ = self.heightfields.remove(hf_handle);
        let _ = self.colliders.remove(handle);
        self.deallocations = self.deallocations.saturating_add(1);
        Ok(())
    }

    fn body_count(&self) -> usize {
        self.bodies.len()
    }

    fn live_handle_counts(&self) -> PhysicsHandleCounts {
        PhysicsHandleCounts {
            bodies: self.bodies.len() as u32,
            colliders: self.colliders.len() as u32,
            characters: self.characters.len() as u32,
            heightfields: self.heightfields.len() as u32,
        }
    }
}

fn shape_bottom_extent(shape: &ColliderShapeDesc, rotation: Quat) -> f64 {
    match shape.kind {
        ColliderShapeKind::Sphere => shape.params[0] as f64,
        ColliderShapeKind::Capsule => {
            let hh = shape.params[0];
            let r = shape.params[1];
            let axis_y = (rotation * Vec3::Y).y.abs();
            ((hh * axis_y) + r) as f64
        }
        ColliderShapeKind::Box => {
            let half = Vec3::new(shape.params[0], shape.params[1], shape.params[2]);
            rotated_box_world_half_extents(half, rotation).y as f64
        }
        ColliderShapeKind::Heightfield => 0.0,
    }
}

fn rotated_box_world_half_extents(half: Vec3, rotation: Quat) -> Vec3 {
    let ax = rotation * Vec3::X;
    let ay = rotation * Vec3::Y;
    let az = rotation * Vec3::Z;
    Vec3::new(
        ax.x.abs() * half.x + ay.x.abs() * half.y + az.x.abs() * half.z,
        ax.y.abs() * half.x + ay.y.abs() * half.y + az.y.abs() * half.z,
        ax.z.abs() * half.x + ay.z.abs() * half.y + az.z.abs() * half.z,
    )
}

fn closest_point_on_segment(a: DVec3, b: DVec3, p: DVec3) -> DVec3 {
    let ab = b - a;
    let len_sq = ab.length_squared();
    if len_sq <= 1.0e-18 {
        return a;
    }
    let t = ((p - a).dot(ab) / len_sq).clamp(0.0, 1.0);
    a + ab * t
}

fn closest_points_segment_segment(a1: DVec3, b1: DVec3, a2: DVec3, b2: DVec3) -> (DVec3, DVec3) {
    let d1 = b1 - a1;
    let d2 = b2 - a2;
    let r = a1 - a2;
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);

    let (s, t) = if a <= 1.0e-18 && e <= 1.0e-18 {
        (0.0, 0.0)
    } else if a <= 1.0e-18 {
        (0.0, (f / e).clamp(0.0, 1.0))
    } else {
        let c = d1.dot(r);
        if e <= 1.0e-18 {
            ((-c / a).clamp(0.0, 1.0), 0.0)
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            let mut s = if denom > 1.0e-18 {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let mut t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
            (s, t)
        }
    };
    (a1 + d1 * s, a2 + d2 * t)
}

fn body_capsule_endpoints(body: &BodyEntry) -> (DVec3, DVec3, f64) {
    let hh = body.shape.params[0] as f64;
    let r = body.shape.params[1] as f64;
    let axis = (body.rotation * Vec3::Y).as_dvec3();
    (body.position - axis * hh, body.position + axis * hh, r)
}

/// Returns contact `(normal_from_a_to_b, penetration)` when bodies overlap.
fn compute_body_contact(a: &BodyEntry, b: &BodyEntry) -> Option<(Vec3, f32)> {
    match (a.shape.kind, b.shape.kind) {
        (ColliderShapeKind::Sphere, ColliderShapeKind::Sphere) => sphere_vs_sphere(
            a.position,
            a.shape.params[0] as f64,
            b.position,
            b.shape.params[0] as f64,
        ),
        (ColliderShapeKind::Sphere, ColliderShapeKind::Capsule) => {
            let (p0, p1, r_b) = body_capsule_endpoints(b);
            let closest = closest_point_on_segment(p0, p1, a.position);
            sphere_vs_sphere(a.position, a.shape.params[0] as f64, closest, r_b)
        }
        (ColliderShapeKind::Capsule, ColliderShapeKind::Sphere) => {
            let (p0, p1, r_a) = body_capsule_endpoints(a);
            let closest = closest_point_on_segment(p0, p1, b.position);
            sphere_vs_sphere(closest, r_a, b.position, b.shape.params[0] as f64)
        }
        (ColliderShapeKind::Capsule, ColliderShapeKind::Capsule) => {
            let (a0, a1, r_a) = body_capsule_endpoints(a);
            let (b0, b1, r_b) = body_capsule_endpoints(b);
            let (pa, pb) = closest_points_segment_segment(a0, a1, b0, b1);
            sphere_vs_sphere(pa, r_a, pb, r_b)
        }
        (ColliderShapeKind::Sphere, ColliderShapeKind::Box) => {
            let half = Vec3::new(b.shape.params[0], b.shape.params[1], b.shape.params[2]);
            sphere_vs_obb(
                a.position,
                a.shape.params[0] as f64,
                b.position,
                b.rotation,
                half,
            )
        }
        (ColliderShapeKind::Box, ColliderShapeKind::Sphere) => {
            let half = Vec3::new(a.shape.params[0], a.shape.params[1], a.shape.params[2]);
            sphere_vs_obb(
                b.position,
                b.shape.params[0] as f64,
                a.position,
                a.rotation,
                half,
            )
            .map(|(n, pen)| (-n, pen))
        }
        (ColliderShapeKind::Capsule, ColliderShapeKind::Box) => {
            let half = Vec3::new(b.shape.params[0], b.shape.params[1], b.shape.params[2]);
            let (a0, a1, r_a) = body_capsule_endpoints(a);
            let closest_on_axis = closest_point_on_segment(a0, a1, b.position);
            let c_a = closest_point_on_segment(
                a0,
                a1,
                closest_point_on_obb(closest_on_axis, b.position, b.rotation, half),
            );
            sphere_vs_obb(c_a, r_a, b.position, b.rotation, half)
        }
        (ColliderShapeKind::Box, ColliderShapeKind::Capsule) => {
            let half = Vec3::new(a.shape.params[0], a.shape.params[1], a.shape.params[2]);
            let (b0, b1, r_b) = body_capsule_endpoints(b);
            let closest_on_axis = closest_point_on_segment(b0, b1, a.position);
            let c_b = closest_point_on_segment(
                b0,
                b1,
                closest_point_on_obb(closest_on_axis, a.position, a.rotation, half),
            );
            sphere_vs_obb(c_b, r_b, a.position, a.rotation, half).map(|(n, pen)| (-n, pen))
        }
        (ColliderShapeKind::Box, ColliderShapeKind::Box) => obb_vs_obb(
            a.position,
            a.rotation,
            Vec3::new(a.shape.params[0], a.shape.params[1], a.shape.params[2]),
            b.position,
            b.rotation,
            Vec3::new(b.shape.params[0], b.shape.params[1], b.shape.params[2]),
        ),
        _ => None,
    }
}

fn sphere_vs_sphere(pa: DVec3, ra: f64, pb: DVec3, rb: f64) -> Option<(Vec3, f32)> {
    let diff = pb - pa;
    let dist_sq = diff.length_squared();
    let sum_r = ra + rb;
    if dist_sq >= sum_r * sum_r {
        return None;
    }
    let dist = dist_sq.sqrt();
    let normal = if dist > 1.0e-9 {
        (diff / dist).as_vec3()
    } else {
        Vec3::Y
    };
    Some((normal, (sum_r - dist) as f32))
}

fn closest_point_on_obb(point: DVec3, box_pos: DVec3, box_rot: Quat, half: Vec3) -> DVec3 {
    let inv_rot = box_rot.inverse();
    let local = (inv_rot * (point - box_pos).as_vec3()).clamp(-half, half);
    box_pos + (box_rot * local).as_dvec3()
}

fn sphere_vs_obb(
    sphere_pos: DVec3,
    sphere_r: f64,
    box_pos: DVec3,
    box_rot: Quat,
    half: Vec3,
) -> Option<(Vec3, f32)> {
    let inv_rot = box_rot.inverse();
    let local_p = inv_rot * (sphere_pos - box_pos).as_vec3();
    let clamped = local_p.clamp(-half, half);
    let diff_local = local_p - clamped;
    let dist_sq = diff_local.length_squared() as f64;
    if dist_sq >= sphere_r * sphere_r {
        return None;
    }
    if dist_sq > 1.0e-12 {
        let dist = dist_sq.sqrt();
        // Normal points from sphere (A) toward box (B).
        let n_local = -(diff_local / (dist as f32));
        Some((
            (box_rot * n_local).normalize_or(Vec3::Y),
            (sphere_r - dist) as f32,
        ))
    } else {
        // Sphere center lies inside box; push out along minimum penetration axis.
        let dx = half.x - local_p.x.abs();
        let dy = half.y - local_p.y.abs();
        let dz = half.z - local_p.z.abs();
        let (n_local, pen) = if dx <= dy && dx <= dz {
            (
                Vec3::new(if local_p.x >= 0.0 { -1.0 } else { 1.0 }, 0.0, 0.0),
                dx + sphere_r as f32,
            )
        } else if dy <= dz {
            (
                Vec3::new(0.0, if local_p.y >= 0.0 { -1.0 } else { 1.0 }, 0.0),
                dy + sphere_r as f32,
            )
        } else {
            (
                Vec3::new(0.0, 0.0, if local_p.z >= 0.0 { -1.0 } else { 1.0 }),
                dz + sphere_r as f32,
            )
        };
        Some(((box_rot * n_local).normalize_or(Vec3::Y), pen))
    }
}

/// Single linear contact from the 15 separating axes of oriented boxes.
/// All support distances use relative f64 coordinates. This is not a contact
/// manifold or angular solver; the caller retains its existing response.
fn obb_vs_obb(pa: DVec3, qa: Quat, ha: Vec3, pb: DVec3, qb: Quat, hb: Vec3) -> Option<(Vec3, f32)> {
    let delta = pb - pa;
    if !delta.is_finite()
        || !ha.is_finite()
        || !hb.is_finite()
        || ha.min_element() <= 0.0
        || hb.min_element() <= 0.0
    {
        return None;
    }
    let basis = |q: Quat| {
        let [x, y, z, w] = q.to_array().map(f64::from);
        let q = DQuat::from_xyzw(x, y, z, w);
        if !q.is_finite() || q.length_squared() == 0.0 {
            return None;
        }
        let q = q.normalize();
        Some([q * DVec3::X, q * DVec3::Y, q * DVec3::Z])
    };
    let aa = basis(qa)?;
    let bb = basis(qb)?;
    let ha = ha.as_dvec3();
    let hb = hb.as_dvec3();
    let mut best_depth = f64::INFINITY;
    let mut best_normal = DVec3::ZERO;
    let mut test_axis = |axis: DVec3| {
        // Scale before normalization so nonzero almost-parallel cross
        // products are not dropped by a length-squared cutoff.
        let max = axis.abs().max_element();
        if max == 0.0 {
            return Some(());
        }
        let scaled = axis / max;
        let n = scaled / scaled.length();
        let radius = |basis: [DVec3; 3], half: DVec3| {
            half.x * basis[0].dot(n).abs()
                + half.y * basis[1].dot(n).abs()
                + half.z * basis[2].dot(n).abs()
        };
        let signed = delta.dot(n);
        let depth = radius(aa, ha) + radius(bb, hb) - signed.abs();
        if !depth.is_finite() || depth <= 0.0 {
            return None;
        }
        // Fixed axis order and strict comparison preserve deterministic ties.
        if depth < best_depth {
            best_depth = depth;
            best_normal = if signed < 0.0 { -n } else { n };
        }
        Some(())
    };
    for axis in aa.into_iter().chain(bb) {
        test_axis(axis)?;
    }
    for a in aa {
        for b in bb {
            test_axis(a.cross(b))?;
        }
    }
    let normal = best_normal.as_vec3();
    let depth = best_depth as f32;
    // The existing contact seam is f32. Unrepresentable positive depths
    // cannot be safely passed to its positional correction.
    (normal.is_finite() && depth.is_finite() && depth > 0.0).then_some((normal, depth))
}

fn capsule_vs_body(
    center: DVec3,
    half_height: f32,
    radius: f32,
    body: &BodyEntry,
) -> Option<(DVec3, Vec3)> {
    let c0 = center - DVec3::Y * (half_height as f64);
    let c1 = center + DVec3::Y * (half_height as f64);
    let cr = radius as f64;

    match body.shape.kind {
        ColliderShapeKind::Sphere => {
            let br = body.shape.params[0] as f64;
            let closest = closest_point_on_segment(c0, c1, body.position);
            let diff = closest - body.position;
            let dist_sq = diff.length_squared();
            let sum_r = cr + br;
            if dist_sq > sum_r * sum_r {
                return None;
            }
            let dist = dist_sq.sqrt();
            let normal = if dist > 1.0e-9 {
                (diff / dist).as_vec3()
            } else {
                Vec3::Y
            };
            Some((body.position + normal.as_dvec3() * br, normal))
        }
        ColliderShapeKind::Capsule => {
            let (b0, b1, br) = body_capsule_endpoints(body);
            let (pa, pb) = closest_points_segment_segment(c0, c1, b0, b1);
            let diff = pa - pb;
            let dist_sq = diff.length_squared();
            let sum_r = cr + br;
            if dist_sq > sum_r * sum_r {
                return None;
            }
            let dist = dist_sq.sqrt();
            let normal = if dist > 1.0e-9 {
                (diff / dist).as_vec3()
            } else {
                Vec3::Y
            };
            Some((pb + normal.as_dvec3() * br, normal))
        }
        ColliderShapeKind::Box => {
            let half = Vec3::new(
                body.shape.params[0],
                body.shape.params[1],
                body.shape.params[2],
            );
            // Sample top, center, bottom of capsule axis and pick closest point to OBB.
            let samples = [c0, center, c1];
            let mut best: Option<(f64, DVec3, Vec3)> = None;
            for sample in samples {
                let obb_pt = closest_point_on_obb(sample, body.position, body.rotation, half);
                let refined_a = closest_point_on_segment(c0, c1, obb_pt);
                let refined_b = closest_point_on_obb(refined_a, body.position, body.rotation, half);
                let diff = refined_a - refined_b;
                let dist_sq = diff.length_squared();
                if dist_sq <= cr * cr {
                    let dist = dist_sq.sqrt();
                    let normal = if dist > 1.0e-9 {
                        (diff / dist).as_vec3()
                    } else {
                        Vec3::Y
                    };
                    match best {
                        Some((best_d, _, _)) if dist_sq >= best_d => {}
                        _ => best = Some((dist_sq, refined_b, normal)),
                    }
                }
            }
            best.map(|(_, pt, n)| (pt, n))
        }
        ColliderShapeKind::Heightfield => None,
    }
}

/// Returns `(push_vec, normal_away_from_body, body_top_y)` for character controller.
fn resolve_character_vs_body(
    center: DVec3,
    half_height: f32,
    radius: f32,
    body: &BodyEntry,
) -> Option<(Vec3, Vec3, f64)> {
    let dummy_char = BodyEntry {
        kind: BodyKind::Kinematic,
        position: center,
        rotation: Quat::IDENTITY,
        linear_velocity: Vec3::ZERO,
        mass: 1.0,
        inv_mass: 0.0,
        friction: 0.0,
        restitution: 0.0,
        linear_damping: 0.0,
        is_sensor: false,
        use_gravity: false,
        grounded: false,
        shape: ColliderShapeDesc::capsule(half_height, radius),
        collider: ColliderHandle::new(0, 0),
        kinematic_target: None,
    };
    let (normal_char_to_body, pen) = compute_body_contact(&dummy_char, body)?;
    let normal_away = -normal_char_to_body;
    let top_y = body.position.y + shape_bottom_extent(&body.shape, body.rotation);
    Some((normal_away * pen, normal_away, top_y))
}

fn ray_vs_sphere(
    origin: DVec3,
    dir: DVec3,
    max_dist: f64,
    center: DVec3,
    radius: f64,
) -> Option<(f64, Vec3)> {
    let oc = origin - center;
    let b = oc.dot(dir);
    let c = oc.dot(oc) - radius * radius;
    if c > 0.0 && b > 0.0 {
        return None;
    }
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    let t = (-b - disc.sqrt()).max(0.0);
    if t > max_dist {
        return None;
    }
    let hit = origin + dir * t;
    let normal = (hit - center).as_vec3().normalize_or(Vec3::Y);
    Some((t, normal))
}

fn ray_vs_capsule(
    origin: DVec3,
    dir: DVec3,
    max_dist: f64,
    center: DVec3,
    rotation: Quat,
    half_height: f64,
    radius: f64,
) -> Option<(f64, Vec3)> {
    let axis = (rotation * Vec3::Y).as_dvec3();
    let a = center - axis * half_height;
    let b = center + axis * half_height;
    let mut best: Option<(f64, Vec3)> = None;

    // Test endcap spheres.
    for cap in [a, b] {
        if let Some((t, n)) = ray_vs_sphere(origin, dir, max_dist, cap, radius) {
            best = match best {
                Some((bt, _)) if t >= bt => best,
                _ => Some((t, n)),
            };
        }
    }

    // Test finite cylinder body.
    let ba = b - a;
    let oa = origin - a;
    let baba = ba.dot(ba);
    if baba > 1.0e-12 {
        let bard = ba.dot(dir);
        let baoa = ba.dot(oa);
        let rdoa = dir.dot(oa);
        let oaoa = oa.dot(oa);

        let quad_a = baba - bard * bard;
        let quad_b = baba * rdoa - baoa * bard;
        let quad_c = baba * oaoa - baoa * baoa - radius * radius * baba;
        let disc = quad_b * quad_b - quad_a * quad_c;
        if disc >= 0.0 && quad_a.abs() > 1.0e-12 {
            let t = (-quad_b - disc.sqrt()) / quad_a;
            if (0.0..=max_dist).contains(&t) {
                let y = baoa + t * bard;
                if y >= 0.0 && y <= baba {
                    let hit = origin + dir * t;
                    let on_axis = a + ba * (y / baba);
                    let normal = (hit - on_axis).as_vec3().normalize_or(Vec3::Y);
                    best = match best {
                        Some((bt, _)) if t >= bt => best,
                        _ => Some((t, normal)),
                    };
                }
            }
        }
    }

    best
}

fn ray_vs_box(
    origin: DVec3,
    dir: DVec3,
    max_dist: f64,
    center: DVec3,
    rotation: Quat,
    half: DVec3,
) -> Option<(f64, Vec3)> {
    let inv_rot = rotation.inverse();
    let local_o = (inv_rot * (origin - center).as_vec3()).as_dvec3();
    let local_d = (inv_rot * dir.as_vec3()).as_dvec3();

    let mut t_min = 0.0_f64;
    let mut t_max = max_dist;
    let mut hit_normal = Vec3::Y;

    let axes = [
        (local_o.x, local_d.x, half.x, Vec3::X),
        (local_o.y, local_d.y, half.y, Vec3::Y),
        (local_o.z, local_d.z, half.z, Vec3::Z),
    ];

    for (o, d, h, axis_vec) in axes {
        if d.abs() < 1.0e-12 {
            if o < -h || o > h {
                return None;
            }
            continue;
        }
        let inv_d = 1.0 / d;
        let mut t1 = (-h - o) * inv_d;
        let mut t2 = (h - o) * inv_d;
        let mut n = -axis_vec;
        if t1 > t2 {
            core::mem::swap(&mut t1, &mut t2);
            n = axis_vec;
        }
        if t1 > t_min {
            t_min = t1;
            hit_normal = n;
        }
        if t2 < t_max {
            t_max = t2;
        }
        if t_min > t_max {
            return None;
        }
    }

    if t_min < 0.0 || t_min > max_dist {
        return None;
    }
    Some((t_min, (rotation * hit_normal).normalize_or(Vec3::Y)))
}

fn ray_vs_heightfield(
    origin: DVec3,
    dir: DVec3,
    max_dist: f64,
    hf: &HeightfieldEntry,
) -> Option<(f64, Vec3)> {
    let (min_y, max_y) = hf.signed_bounds_y();
    let aabb_min = DVec3::new(hf.origin.x, min_y, hf.origin.z);
    let aabb_max = DVec3::new(hf.max_x(), max_y, hf.max_z());
    let center = (aabb_min + aabb_max) * 0.5;
    let half = (aabb_max - aabb_min) * 0.5 + DVec3::splat(1.0e-3);
    let (t_enter, _) = ray_vs_box(origin, dir, max_dist, center, Quat::IDENTITY, half)?;

    let step = (hf.cell_size_x.min(hf.cell_size_z) as f64 * 0.5).max(0.1);
    let mut prev_t = t_enter;
    let mut prev_signed = {
        let p = origin + dir * prev_t;
        hf.sample_height_and_normal(p.x, p.z)
            .map(|(gy, _)| p.y - gy)
    };
    if let Some(s) = prev_signed
        && s <= 0.0
    {
        let p = origin + dir * prev_t;
        let (_, normal) = hf.sample_height_and_normal(p.x, p.z)?;
        return Some((prev_t, normal));
    }

    let mut t = prev_t + step;
    while t <= max_dist + step {
        let clamped_t = t.min(max_dist);
        let p = origin + dir * clamped_t;
        if let Some((gy, normal)) = hf.sample_height_and_normal(p.x, p.z) {
            let signed = p.y - gy;
            if signed <= 0.0 {
                // Binary-refine exact intersection between prev_t and clamped_t.
                if prev_signed.is_some() {
                    let mut lo = prev_t;
                    let mut hi = clamped_t;
                    let mut best_n = normal;
                    for _ in 0..RAY_HEIGHTFIELD_BISECTION_ITERS {
                        let mid = 0.5 * (lo + hi);
                        let mp = origin + dir * mid;
                        if let Some((mgy, mn)) = hf.sample_height_and_normal(mp.x, mp.z) {
                            if mp.y <= mgy {
                                hi = mid;
                                best_n = mn;
                            } else {
                                lo = mid;
                            }
                        } else {
                            lo = mid;
                        }
                    }
                    return Some((hi, best_n));
                }
                return Some((clamped_t, normal));
            }
            prev_signed = Some(signed);
        } else {
            prev_signed = None;
        }
        if clamped_t >= max_dist {
            break;
        }
        prev_t = clamped_t;
        t += step;
    }

    None
}

#[cfg(test)]
mod obb_contact_tests {
    use super::*;

    // Independent corner-interval construction. Derive the rotation matrix
    // directly from normalized quaternion components; interval translation
    // depth handles containment rather than just overlapping interval length.
    fn corner_oracle(qa: Quat, ha: Vec3, qb: Quat, hb: Vec3, delta: DVec3) -> (f64, DVec3) {
        let basis = |q: Quat| {
            let [x, y, z, w] = q.to_array().map(f64::from);
            let k = 2. / (x * x + y * y + z * z + w * w);
            [
                DVec3::new(
                    1. - k * (y * y + z * z),
                    k * (x * y + w * z),
                    k * (x * z - w * y),
                ),
                DVec3::new(
                    k * (x * y - w * z),
                    1. - k * (x * x + z * z),
                    k * (y * z + w * x),
                ),
                DVec3::new(
                    k * (x * z + w * y),
                    k * (y * z - w * x),
                    1. - k * (x * x + y * y),
                ),
            ]
        };
        let aa = basis(qa);
        let bb = basis(qb);
        let corners = |basis: [DVec3; 3], half: Vec3, center: DVec3| -> [DVec3; 8] {
            std::array::from_fn(|i| {
                let d = |axis: usize, extent: f32| {
                    f64::from(extent)
                        * if i & (1_usize << axis) == 0_usize {
                            -1.
                        } else {
                            1.
                        }
                };
                center + basis[0] * d(0, half.x) + basis[1] * d(1, half.y) + basis[2] * d(2, half.z)
            })
        };
        let a = corners(aa, ha, DVec3::ZERO);
        let b = corners(bb, hb, delta);
        let mut axes = Vec::from(aa);
        axes.extend(bb);
        for u in aa {
            for v in bb {
                axes.push(u.cross(v));
            }
        }
        let mut shallow = (f64::INFINITY, DVec3::ZERO);
        for axis in axes {
            if axis == DVec3::ZERO {
                continue;
            }
            let n = axis.normalize();
            let interval = |corners: &[DVec3; 8]| {
                corners
                    .iter()
                    .map(|p| p.dot(n))
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                        (lo.min(v), hi.max(v))
                    })
            };
            let (al, ah) = interval(&a);
            let (bl, bh) = interval(&b);
            let plus = ah - bl;
            let minus = bh - al;
            let depth = plus.min(minus);
            if depth < shallow.0 {
                shallow = (depth, if plus <= minus { n } else { -n });
            }
        }
        shallow
    }

    #[test]
    fn obb_sat_corner_oracle_and_precision() {
        let mut seed = 0x71b678cfa3d2b401_u64;
        let mut rand = || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((seed >> 40) as f32) / 16_777_216.
        };
        let mut separated = 0;
        let mut contacts = 0;
        let mut worst = 0_f64;
        let mut worst_unit = 0_f32;
        for _ in 0..4096 {
            let mut rot = || {
                Quat::from_rotation_z((rand() - 0.5) * 6.)
                    * Quat::from_rotation_y((rand() - 0.5) * 6.)
                    * Quat::from_rotation_x((rand() - 0.5) * 6.)
            };
            let qa = rot().normalize();
            let qb = rot().normalize();
            let ha = Vec3::new(0.05 + rand() * 2., 0.05 + rand() * 2., 0.05 + rand() * 2.);
            let hb = Vec3::new(0.05 + rand() * 2., 0.05 + rand() * 2., 0.05 + rand() * 2.);
            let delta = DVec3::new(
                (f64::from(rand()) - 0.5) * 9.,
                (f64::from(rand()) - 0.5) * 9.,
                (f64::from(rand()) - 0.5) * 9.,
            );
            let oracle = corner_oracle(qa, ha, qb, hb, delta);
            let actual = obb_vs_obb(DVec3::ZERO, qa, ha, delta, qb, hb);
            if oracle.0 <= 0. {
                separated += 1;
                assert!(
                    actual.is_none(),
                    "separated corner oracle {oracle:?} actual {actual:?}"
                );
            } else {
                contacts += 1;
                let (normal, depth) = actual.expect("positive corner overlap");
                let depth_err = (f64::from(depth) - oracle.0).abs();
                worst = worst.max(depth_err);
                worst_unit = worst_unit.max((normal.length() - 1.).abs());
                assert!(depth_err < 1e-6);
                assert!(
                    normal.dot(oracle.1.as_vec3()) > 1. - 2e-6,
                    "normal oracle mismatch"
                );
                let (swapped, reverse_depth) =
                    obb_vs_obb(delta, qb, hb, DVec3::ZERO, qa, ha).unwrap();
                assert!((depth - reverse_depth).abs() < 1e-6 && swapped.dot(normal) < -1. + 2e-6);
                let neg = |q: Quat| {
                    let [x, y, z, w] = q.to_array();
                    Quat::from_xyzw(-x, -y, -z, -w)
                };
                assert_eq!(
                    obb_vs_obb(DVec3::ZERO, neg(qa), ha, delta, neg(qb), hb),
                    actual
                );
            }
        }
        assert!(separated > 0 && contacts > 0);
        let half = Vec3::new(2., 0.5, 0.25);
        for angle in [0., 1e-7, 1e-5, 0.7] {
            let q = Quat::from_rotation_y(angle);
            for d in [0.375, 0.75] {
                let delta = DVec3::new(0., 0., d);
                let oracle = corner_oracle(Quat::IDENTITY, half, q, half, delta);
                let actual = obb_vs_obb(DVec3::ZERO, Quat::IDENTITY, half, delta, q, half);
                assert_eq!(actual.is_some(), oracle.0 > 0.);
                if let Some((n, p)) = actual {
                    assert!((f64::from(p) - oracle.0).abs() < 1e-6);
                    assert!(n.dot(oracle.1.as_vec3()) > 1. - 2e-6);
                }
            }
        }
        for delta in [
            DVec3::new(0., 0., 0.5),
            DVec3::new(4., 1., 0.),
            DVec3::new(4., 1., 0.5),
            DVec3::new(0., 0., 0.5009765625),
        ] {
            assert!(
                obb_vs_obb(
                    DVec3::ZERO,
                    Quat::IDENTITY,
                    half,
                    delta,
                    Quat::IDENTITY,
                    half
                )
                .is_none()
            );
        }
        let contained = obb_vs_obb(
            DVec3::ZERO,
            Quat::IDENTITY,
            Vec3::splat(2.),
            DVec3::new(0., 0., 0.25),
            Quat::IDENTITY,
            Vec3::splat(0.5),
        )
        .unwrap();
        assert_eq!(contained, (Vec3::Z, 2.25));
        let coincident = obb_vs_obb(
            DVec3::ZERO,
            Quat::IDENTITY,
            Vec3::ONE,
            DVec3::ZERO,
            Quat::IDENTITY,
            Vec3::ONE,
        );
        assert_eq!(coincident, Some((Vec3::X, 2.)));
        assert_eq!(
            coincident,
            obb_vs_obb(
                DVec3::ZERO,
                Quat::IDENTITY,
                Vec3::ONE,
                DVec3::ZERO,
                Quat::IDENTITY,
                Vec3::ONE
            )
        );
        let q = Quat::from_rotation_y(std::f32::consts::FRAC_PI_4);
        let delta = DVec3::new(0.2, 0., 0.2);
        let actual = obb_vs_obb(DVec3::ZERO, q, half, delta, q, half).unwrap();
        let shift = DVec3::new(100_000., -10_000., -100_000.);
        let shifted = obb_vs_obb(shift, q, half, shift + delta, q, half).unwrap();
        assert!((actual.1 - shifted.1).abs() < 1e-6 && actual.0.dot(shifted.0) > 1. - 2e-6);
        let thin = Vec3::new(1., 0.5, 1e-5);
        assert!(
            obb_vs_obb(
                DVec3::ZERO,
                Quat::IDENTITY,
                thin,
                DVec3::new(0., 0., 1e-5),
                Quat::IDENTITY,
                thin
            )
            .unwrap()
            .1 > 0.
        );
        assert!(
            obb_vs_obb(
                DVec3::ZERO,
                Quat::IDENTITY,
                thin,
                DVec3::new(0., 0., 3e-5),
                Quat::IDENTITY,
                thin
            )
            .is_none()
        );
        assert!(
            obb_vs_obb(
                DVec3::splat(1e308),
                Quat::IDENTITY,
                half,
                DVec3::splat(-1e308),
                Quat::IDENTITY,
                half
            )
            .is_none()
        );
        assert!(
            obb_vs_obb(
                DVec3::ZERO,
                Quat::IDENTITY,
                Vec3::splat(f32::MAX),
                DVec3::ZERO,
                Quat::IDENTITY,
                Vec3::splat(f32::MAX)
            )
            .is_none()
        );
        eprintln!(
            "OBB corner oracle cases=4096 separated={separated} contacts={contacts} max_depth_error={worst:.12} max_unit_error={worst_unit:.12}; containment depth={} and large-origin/near-parallel/thin/touch controls",
            contained.1
        );
    }
}
