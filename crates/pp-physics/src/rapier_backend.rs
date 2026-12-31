//! Optional Apache-2.0 Rapier3D backend adapter implementing [`PhysicsBackend`].
//!
//! All `rapier3d` and `nalgebra` types remain strictly private to this module;
//! zero third-party types appear in any public signature or struct field.

use std::collections::HashMap;

use pp_base::{DVec3, EngineError, EngineResult, Quat, Vec3};
use rapier3d::control::KinematicCharacterController;
use rapier3d::na::{DMatrix, Isometry3, Point3, Quaternion, UnitQuaternion, Vector3};
use rapier3d::prelude::{
    ActiveEvents, CCDSolver, ColliderBuilder, ColliderHandle as RapierColliderHandle, ColliderSet,
    DefaultBroadPhase, ImpulseJointSet, IntegrationParameters, IslandManager, MultibodyJointSet,
    NarrowPhase, PhysicsPipeline, QueryFilter, QueryPipeline, Ray, RigidBodyBuilder,
    RigidBodyHandle as RapierBodyHandle, RigidBodySet, SharedShape,
};

use crate::abi::{
    BodyKind, CharacterMoveDesc, CharacterMoveResult, ColliderShapeDesc, ColliderShapeKind,
    HeightfieldDesc, PhysicsBackendKind, PhysicsBodyDesc, PhysicsBodyPose, PhysicsHandleCounts,
    PhysicsRawHandle, RaycastHit, SweepHit,
};
use crate::backend::{DEFAULT_GRAVITY, FIXED_STEP_HZ, MAX_SUBSTEPS_PER_CALL, PhysicsBackend};
use crate::handles::{
    BodyHandle, BodyMarker, CharacterHandle, CharacterMarker, ColliderHandle, ColliderMarker,
    ResourceTable, to_raw_handle,
};

const FIXED_STEP_DT_F64: f64 = 1.0 / FIXED_STEP_HZ;

struct RapierBodyRecord {
    rapier_body: RapierBodyHandle,
    collider: ColliderHandle,
    kind: BodyKind,
}

struct RapierColliderRecord {
    rapier_collider: RapierColliderHandle,
    owner_body: Option<BodyHandle>,
}

struct RapierCharacterRecord {
    position: DVec3,
    half_height: f32,
    radius: f32,
}

/// Optional Rapier3D-backed implementation of [`PhysicsBackend`].
pub struct RapierPhysicsBackend {
    gravity: Vec3,
    accumulator_sec: f64,
    rigid_bodies: RigidBodySet,
    colliders: ColliderSet,
    integration_params: IntegrationParameters,
    pipeline: PhysicsPipeline,
    islands: IslandManager,
    broad_phase: DefaultBroadPhase,
    narrow_phase: NarrowPhase,
    impulse_joints: ImpulseJointSet,
    multibody_joints: MultibodyJointSet,
    ccd_solver: CCDSolver,
    query_pipeline: QueryPipeline,
    body_map: ResourceTable<BodyMarker, RapierBodyRecord>,
    collider_map: ResourceTable<ColliderMarker, RapierColliderRecord>,
    rapier_to_body: HashMap<RapierBodyHandle, BodyHandle>,
    characters: ResourceTable<CharacterMarker, RapierCharacterRecord>,
    heightfield_count: usize,
}

impl Default for RapierPhysicsBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl RapierPhysicsBackend {
    /// Creates an empty Rapier3D physics world with default gravity.
    pub fn new() -> Self {
        let integration_params = IntegrationParameters {
            dt: FIXED_STEP_DT_F64 as f32,
            ..Default::default()
        };
        Self {
            gravity: DEFAULT_GRAVITY,
            accumulator_sec: 0.0,
            rigid_bodies: RigidBodySet::new(),
            colliders: ColliderSet::new(),
            integration_params,
            pipeline: PhysicsPipeline::new(),
            islands: IslandManager::new(),
            broad_phase: DefaultBroadPhase::new(),
            narrow_phase: NarrowPhase::new(),
            impulse_joints: ImpulseJointSet::new(),
            multibody_joints: MultibodyJointSet::new(),
            ccd_solver: CCDSolver::new(),
            query_pipeline: QueryPipeline::new(),
            body_map: ResourceTable::new(),
            collider_map: ResourceTable::new(),
            rapier_to_body: HashMap::new(),
            characters: ResourceTable::new(),
            heightfield_count: 0,
        }
    }

    fn refresh_query_pipeline(&mut self) {
        self.query_pipeline.update(&self.colliders);
    }

    fn raw_handle_for_collider(&self, r_col: RapierColliderHandle) -> PhysicsRawHandle {
        self.colliders
            .get(r_col)
            .and_then(|c| c.parent())
            .and_then(|rb| self.rapier_to_body.get(&rb).copied())
            .map(to_raw_handle)
            .unwrap_or(PhysicsRawHandle::INVALID)
    }

    fn step_fixed(&mut self) {
        let gravity = vec3_to_na(self.gravity);
        self.pipeline.step(
            &gravity,
            &self.integration_params,
            &mut self.islands,
            &mut self.broad_phase,
            &mut self.narrow_phase,
            &mut self.rigid_bodies,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            &mut self.ccd_solver,
            Some(&mut self.query_pipeline),
            &(),
            &(),
        );
    }
}

impl PhysicsBackend for RapierPhysicsBackend {
    fn backend_kind(&self) -> PhysicsBackendKind {
        PhysicsBackendKind::Rapier
    }

    fn create_body(&mut self, desc: &PhysicsBodyDesc) -> EngineResult<BodyHandle> {
        desc.validate()?;
        let pos = desc.position_dvec3();
        let rot = desc.rotation_quat().normalize();
        let iso = isometry_from_dvec_quat(pos, rot);

        let rb_builder = match desc.kind {
            BodyKind::Static => RigidBodyBuilder::fixed(),
            BodyKind::Dynamic => RigidBodyBuilder::dynamic()
                .linvel(vec3_to_na(desc.linear_velocity_vec3()))
                .linear_damping(desc.linear_damping)
                .gravity_scale(if desc.use_gravity != 0 { 1.0 } else { 0.0 }),
            BodyKind::Kinematic => RigidBodyBuilder::kinematic_position_based(),
        };
        let r_body = self.rigid_bodies.insert(rb_builder.position(iso).build());

        let mut col_builder = shape_to_rapier_collider(&desc.shape)?
            .friction(desc.friction)
            .restitution(desc.restitution)
            .sensor(desc.is_sensor != 0)
            .active_events(ActiveEvents::COLLISION_EVENTS);
        if desc.kind == BodyKind::Dynamic {
            col_builder = col_builder.mass(desc.mass);
        }
        let r_col =
            self.colliders
                .insert_with_parent(col_builder.build(), r_body, &mut self.rigid_bodies);

        let col_handle = self.collider_map.insert(RapierColliderRecord {
            rapier_collider: r_col,
            owner_body: None,
        })?;

        let body_handle = match self.body_map.insert(RapierBodyRecord {
            rapier_body: r_body,
            collider: col_handle,
            kind: desc.kind,
        }) {
            Ok(h) => h,
            Err(err) => {
                let _ = self.collider_map.remove(col_handle);
                let _ = self.rigid_bodies.remove(
                    r_body,
                    &mut self.islands,
                    &mut self.colliders,
                    &mut self.impulse_joints,
                    &mut self.multibody_joints,
                    true,
                );
                return Err(err);
            }
        };

        if let Some(rec) = self.collider_map.get_mut(col_handle) {
            rec.owner_body = Some(body_handle);
        }
        self.rapier_to_body.insert(r_body, body_handle);
        self.refresh_query_pipeline();
        Ok(body_handle)
    }

    fn destroy_body(&mut self, handle: BodyHandle) -> EngineResult<()> {
        let Some(rec) = self.body_map.remove(handle) else {
            return Err(EngineError::NotFound(format!(
                "body handle ({}, {}) is invalid or already destroyed",
                handle.index(),
                handle.generation()
            )));
        };
        self.rapier_to_body.remove(&rec.rapier_body);
        let _ = self.collider_map.remove(rec.collider);
        let _ = self.rigid_bodies.remove(
            rec.rapier_body,
            &mut self.islands,
            &mut self.colliders,
            &mut self.impulse_joints,
            &mut self.multibody_joints,
            true,
        );
        self.refresh_query_pipeline();
        Ok(())
    }

    fn get_body_pose(&self, handle: BodyHandle) -> EngineResult<PhysicsBodyPose> {
        let Some(rec) = self.body_map.get(handle) else {
            return Err(EngineError::NotFound(format!(
                "body handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        let Some(rb) = self.rigid_bodies.get(rec.rapier_body) else {
            return Err(EngineError::Internal(
                "rapier rigid body missing for live handle".to_owned(),
            ));
        };
        let t = rb.translation();
        let q = rb.rotation().quaternion();
        let v = rb.linvel();
        Ok(PhysicsBodyPose {
            position: [t.x as f64, t.y as f64, t.z as f64],
            rotation: [q.i, q.j, q.k, q.w],
            linear_velocity: [v.x, v.y, v.z],
            grounded: 0,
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
        let Some(rec) = self.body_map.get(handle) else {
            return Err(EngineError::NotFound(format!(
                "body handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        if rec.kind != BodyKind::Kinematic {
            return Err(EngineError::InvalidArgument(
                "set_kinematic_target requires a Kinematic body".to_owned(),
            ));
        }
        let Some(rb) = self.rigid_bodies.get_mut(rec.rapier_body) else {
            return Err(EngineError::Internal(
                "rapier rigid body missing for live handle".to_owned(),
            ));
        };
        rb.set_next_kinematic_position(isometry_from_dvec_quat(position, rotation.normalize()));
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
                self.accumulator_sec = 0.0;
                break;
            }
            self.step_fixed();
            self.accumulator_sec -= FIXED_STEP_DT_F64;
            if self.accumulator_sec < 0.0 {
                self.accumulator_sec = 0.0;
            }
            substeps += 1;
        }
        let _ = self.gravity;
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
        let len = direction.length();
        if len <= 1.0e-8 {
            return Err(EngineError::InvalidArgument(
                "ray direction must be non-zero".to_owned(),
            ));
        }
        let dir = direction / len;
        let ray = Ray::new(point_from_dvec3(origin), vec3_to_na(dir));
        let Some((r_col, intersection)) = self.query_pipeline.cast_ray_and_get_normal(
            &self.rigid_bodies,
            &self.colliders,
            &ray,
            max_distance,
            true,
            QueryFilter::default(),
        ) else {
            return Ok(None);
        };
        let hit_pt = ray.point_at(intersection.time_of_impact);
        let n = intersection.normal;
        Ok(Some(RaycastHit {
            body: self.raw_handle_for_collider(r_col),
            distance: intersection.time_of_impact,
            reserved0: 0,
            point: [hit_pt.x as f64, hit_pt.y as f64, hit_pt.z as f64],
            normal: [n.x, n.y, n.z],
            reserved1: 0,
        }))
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
        let delta = (end - start).as_vec3();
        let dist = delta.length();
        let shape = if half_height > 0.0 {
            SharedShape::capsule_y(half_height, radius)
        } else {
            SharedShape::ball(radius)
        };
        let mut filter = QueryFilter::default().exclude_sensors();
        if let Some(ignore) = ignore_body
            && let Some(rec) = self.body_map.get(ignore)
        {
            filter = filter.exclude_rigid_body(rec.rapier_body);
        }
        let start_iso = isometry_from_dvec_quat(start, Quat::IDENTITY);
        let vel = if dist > 1.0e-6 {
            vec3_to_na(delta)
        } else {
            Vector3::zeros()
        };
        let options = rapier3d::parry::query::ShapeCastOptions::with_max_time_of_impact(1.0);
        let Some((r_col, hit)) = self.query_pipeline.cast_shape(
            &self.rigid_bodies,
            &self.colliders,
            &start_iso,
            &vel,
            shape.as_ref(),
            options,
            filter,
        ) else {
            return Ok(None);
        };
        let p = hit.witness1;
        let n = hit.normal1;
        Ok(Some(SweepHit {
            body: self.raw_handle_for_collider(r_col),
            fraction: hit.time_of_impact,
            distance: hit.time_of_impact * dist,
            point: [p.x as f64, p.y as f64, p.z as f64],
            normal: [n.x, n.y, n.z],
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
        if !half_height.is_finite() || half_height < 0.0 || !radius.is_finite() || radius <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "character dimensions must be finite with half_height >= 0 and radius > 0"
                    .to_owned(),
            ));
        }
        self.characters.insert(RapierCharacterRecord {
            position,
            half_height,
            radius,
        })
    }

    fn destroy_character(&mut self, handle: CharacterHandle) -> EngineResult<()> {
        if self.characters.remove(handle).is_none() {
            return Err(EngineError::NotFound(format!(
                "character handle ({}, {}) is invalid or already destroyed",
                handle.index(),
                handle.generation()
            )));
        }
        Ok(())
    }

    fn set_character_position(
        &mut self,
        handle: CharacterHandle,
        position: DVec3,
    ) -> EngineResult<()> {
        if !position.is_finite() {
            return Err(EngineError::InvalidArgument(
                "character position must be finite".to_owned(),
            ));
        }
        let Some(rec) = self.characters.get_mut(handle) else {
            return Err(EngineError::NotFound(format!(
                "character handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        rec.position = position;
        Ok(())
    }

    fn move_character(
        &mut self,
        handle: CharacterHandle,
        desc: &CharacterMoveDesc,
    ) -> EngineResult<CharacterMoveResult> {
        desc.validate()?;
        let Some(rec) = self.characters.get_mut(handle) else {
            return Err(EngineError::NotFound(format!(
                "character handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        let half_height = desc.half_height.max(rec.half_height);
        let radius = desc.radius.max(rec.radius);
        let total_foot_offset = f64::from(half_height) + f64::from(radius);
        let shape = SharedShape::capsule_y(half_height, radius);
        let controller = KinematicCharacterController {
            up: Vector3::y_axis(),
            offset: rapier3d::control::CharacterLength::Absolute(0.02),
            slide: true,
            max_slope_climb_angle: desc.max_slope_deg.to_radians(),
            min_slope_slide_angle: (desc.max_slope_deg + 2.0).to_radians(),
            autostep: Some(rapier3d::control::CharacterAutostep {
                max_height: rapier3d::control::CharacterLength::Absolute(desc.step_height),
                min_width: rapier3d::control::CharacterLength::Absolute(radius * 0.5),
                include_dynamic_bodies: false,
            }),
            snap_to_ground: Some(rapier3d::control::CharacterLength::Absolute(
                desc.step_height,
            )),
            ..Default::default()
        };

        let iso = isometry_from_dvec_quat(rec.position, Quat::IDENTITY);
        let desired = vec3_to_na(desc.displacement_vec3());
        let movement = controller.move_shape(
            desc.dt,
            &self.rigid_bodies,
            &self.colliders,
            &self.query_pipeline,
            shape.as_ref(),
            &iso,
            desired,
            QueryFilter::default().exclude_sensors(),
            |_| {},
        );
        let applied = na_to_vec3(movement.translation);
        let mut next_pos = rec.position + applied.as_dvec3();
        let mut grounded = movement.grounded;

        // Post-move anti-sink guard: if embedded below a static surface, push up cleanly.
        let probe_origin = point_from_dvec3(DVec3::new(next_pos.x, next_pos.y + 8.0, next_pos.z));
        let probe_ray = Ray::new(probe_origin, Vector3::new(0.0, -1.0, 0.0));
        if let Some((_, hit)) = self.query_pipeline.cast_ray_and_get_normal(
            &self.rigid_bodies,
            &self.colliders,
            &probe_ray,
            16.0,
            true,
            QueryFilter::default().exclude_sensors(),
        ) {
            let hit_y = f64::from(probe_ray.point_at(hit.time_of_impact).y);
            let min_center_y = hit_y + total_foot_offset;
            if next_pos.y < min_center_y {
                next_pos.y = min_center_y;
                if hit.normal.y >= desc.max_slope_deg.to_radians().cos() {
                    grounded = true;
                }
            }
        }

        let final_applied = (next_pos - rec.position).as_vec3();
        rec.position = next_pos;
        rec.half_height = half_height;
        rec.radius = radius;

        Ok(CharacterMoveResult {
            position: [rec.position.x, rec.position.y, rec.position.z],
            applied_displacement: [final_applied.x, final_applied.y, final_applied.z],
            slope_deg: 0.0,
            grounded: u8::from(grounded),
            hit_wall: u8::from(movement.is_sliding_down_slope),
            reserved: [0; 6],
        })
    }

    fn add_heightfield(
        &mut self,
        desc: &HeightfieldDesc,
        heights: &[f32],
    ) -> EngineResult<ColliderHandle> {
        desc.validate(heights)?;
        let rows = desc.rows as usize;
        let cols = desc.cols as usize;
        let matrix = DMatrix::from_fn(rows, cols, |r, c| heights[r * cols + c] * desc.height_scale);
        let size_x = ((desc.cols - 1) as f32) * desc.cell_size_x;
        let size_z = ((desc.rows - 1) as f32) * desc.cell_size_z;
        let scale = Vector3::new(size_x, 1.0, size_z);
        let origin = desc.origin_dvec3();
        let center = DVec3::new(
            origin.x + (size_x as f64) * 0.5,
            origin.y,
            origin.z + (size_z as f64) * 0.5,
        );
        let col = ColliderBuilder::heightfield(matrix, scale)
            .position(isometry_from_dvec_quat(center, Quat::IDENTITY))
            .build();
        let r_col = self.colliders.insert(col);
        let handle = self.collider_map.insert(RapierColliderRecord {
            rapier_collider: r_col,
            owner_body: None,
        })?;
        self.heightfield_count += 1;
        self.refresh_query_pipeline();
        Ok(handle)
    }

    fn remove_heightfield(&mut self, handle: ColliderHandle) -> EngineResult<()> {
        let Some(rec) = self.collider_map.get(handle) else {
            return Err(EngineError::NotFound(format!(
                "heightfield collider handle ({}, {}) is invalid",
                handle.index(),
                handle.generation()
            )));
        };
        if rec.owner_body.is_some() {
            return Err(EngineError::InvalidArgument(
                "collider handle belongs to a rigid body, not a heightfield".to_owned(),
            ));
        }
        let r_col = rec.rapier_collider;
        let _ = self.collider_map.remove(handle);
        let _ = self
            .colliders
            .remove(r_col, &mut self.islands, &mut self.rigid_bodies, true);
        self.heightfield_count = self.heightfield_count.saturating_sub(1);
        self.refresh_query_pipeline();
        Ok(())
    }

    fn body_count(&self) -> usize {
        self.body_map.len()
    }

    fn live_handle_counts(&self) -> PhysicsHandleCounts {
        PhysicsHandleCounts {
            bodies: self.body_map.len() as u32,
            colliders: self.collider_map.len() as u32,
            characters: self.characters.len() as u32,
            heightfields: self.heightfield_count as u32,
        }
    }
}

fn shape_to_rapier_collider(shape: &ColliderShapeDesc) -> EngineResult<ColliderBuilder> {
    match shape.kind {
        ColliderShapeKind::Sphere => Ok(ColliderBuilder::ball(shape.params[0])),
        ColliderShapeKind::Capsule => {
            Ok(ColliderBuilder::capsule_y(shape.params[0], shape.params[1]))
        }
        ColliderShapeKind::Box => Ok(ColliderBuilder::cuboid(
            shape.params[0],
            shape.params[1],
            shape.params[2],
        )),
        ColliderShapeKind::Heightfield => Err(EngineError::InvalidArgument(
            "use add_heightfield for heightfield colliders".to_owned(),
        )),
    }
}

#[inline]
fn vec3_to_na(v: Vec3) -> Vector3<f32> {
    Vector3::new(v.x, v.y, v.z)
}

#[inline]
fn na_to_vec3(v: Vector3<f32>) -> Vec3 {
    Vec3::new(v.x, v.y, v.z)
}

#[inline]
fn point_from_dvec3(p: DVec3) -> Point3<f32> {
    Point3::new(p.x as f32, p.y as f32, p.z as f32)
}

#[inline]
fn isometry_from_dvec_quat(pos: DVec3, rot: Quat) -> Isometry3<f32> {
    let q = UnitQuaternion::new_normalize(Quaternion::new(rot.w, rot.x, rot.y, rot.z));
    Isometry3::from_parts(
        Vector3::new(pos.x as f32, pos.y as f32, pos.z as f32).into(),
        q,
    )
}
