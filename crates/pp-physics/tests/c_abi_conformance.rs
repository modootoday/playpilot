//! C-ABI conformance tests verifying vtable invariants, zero implicit padding
//! in `#[repr(C)]` descriptors, and backend swappability via `&mut dyn PhysicsBackend`.

#![forbid(unsafe_code)]

use core::mem::{align_of, offset_of, size_of};

use pp_base::{DVec3, EngineError, EngineResult, Quat, Vec3};
use pp_physics::{
    BodyHandle, BodyKind, BuiltinPhysicsWorld, CharacterHandle, CharacterMoveDesc,
    CharacterMoveResult, ColliderHandle, ColliderShapeDesc, ColliderShapeKind, FIXED_STEP_DT,
    HeightfieldDesc, PHYSICS_C_ABI_VERSION, PhysicsBackend, PhysicsBackendKind, PhysicsBodyDesc,
    PhysicsBodyPose, PhysicsCAbiVTable, PhysicsHandleCounts, PhysicsRawHandle, PhysicsStatus,
    RaycastHit, SweepHit, from_raw_handle, to_raw_handle,
};

/// Asserts that a sequence of `(offset, field_size)` pairs covers `0..total_size`
/// contiguously with zero implicit compiler padding bytes.
fn assert_no_implicit_padding(type_name: &str, total_size: usize, fields: &[(usize, usize)]) {
    let mut cursor = 0usize;
    for &(offset, field_size) in fields {
        assert_eq!(
            offset, cursor,
            "{type_name} has implicit padding before offset {offset} (expected {cursor})"
        );
        cursor += field_size;
    }
    assert_eq!(
        cursor, total_size,
        "{type_name} has trailing implicit padding (fields end at {cursor}, size is {total_size})"
    );
}

#[test]
fn physics_repr_c_descriptors_have_zero_implicit_padding() {
    assert_no_implicit_padding(
        "PhysicsRawHandle",
        size_of::<PhysicsRawHandle>(),
        &[
            (offset_of!(PhysicsRawHandle, index), size_of::<u32>()),
            (offset_of!(PhysicsRawHandle, generation), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "ColliderShapeDesc",
        size_of::<ColliderShapeDesc>(),
        &[
            (
                offset_of!(ColliderShapeDesc, kind),
                size_of::<ColliderShapeKind>(),
            ),
            (offset_of!(ColliderShapeDesc, reserved), size_of::<u32>()),
            (offset_of!(ColliderShapeDesc, params), size_of::<[f32; 4]>()),
        ],
    );

    assert_no_implicit_padding(
        "PhysicsBodyDesc",
        size_of::<PhysicsBodyDesc>(),
        &[
            (offset_of!(PhysicsBodyDesc, position), size_of::<[f64; 3]>()),
            (offset_of!(PhysicsBodyDesc, rotation), size_of::<[f32; 4]>()),
            (
                offset_of!(PhysicsBodyDesc, linear_velocity),
                size_of::<[f32; 3]>(),
            ),
            (offset_of!(PhysicsBodyDesc, mass), size_of::<f32>()),
            (offset_of!(PhysicsBodyDesc, friction), size_of::<f32>()),
            (offset_of!(PhysicsBodyDesc, restitution), size_of::<f32>()),
            (
                offset_of!(PhysicsBodyDesc, linear_damping),
                size_of::<f32>(),
            ),
            (offset_of!(PhysicsBodyDesc, kind), size_of::<BodyKind>()),
            (offset_of!(PhysicsBodyDesc, is_sensor), size_of::<u8>()),
            (offset_of!(PhysicsBodyDesc, use_gravity), size_of::<u8>()),
            (offset_of!(PhysicsBodyDesc, reserved), size_of::<[u8; 2]>()),
            (offset_of!(PhysicsBodyDesc, reserved_pad), size_of::<u32>()),
            (
                offset_of!(PhysicsBodyDesc, shape),
                size_of::<ColliderShapeDesc>(),
            ),
        ],
    );

    assert_no_implicit_padding(
        "PhysicsBodyPose",
        size_of::<PhysicsBodyPose>(),
        &[
            (offset_of!(PhysicsBodyPose, position), size_of::<[f64; 3]>()),
            (offset_of!(PhysicsBodyPose, rotation), size_of::<[f32; 4]>()),
            (
                offset_of!(PhysicsBodyPose, linear_velocity),
                size_of::<[f32; 3]>(),
            ),
            (offset_of!(PhysicsBodyPose, grounded), size_of::<u8>()),
            (offset_of!(PhysicsBodyPose, reserved), size_of::<[u8; 3]>()),
        ],
    );

    assert_no_implicit_padding(
        "HeightfieldDesc",
        size_of::<HeightfieldDesc>(),
        &[
            (offset_of!(HeightfieldDesc, origin), size_of::<[f64; 3]>()),
            (offset_of!(HeightfieldDesc, rows), size_of::<u32>()),
            (offset_of!(HeightfieldDesc, cols), size_of::<u32>()),
            (offset_of!(HeightfieldDesc, cell_size_x), size_of::<f32>()),
            (offset_of!(HeightfieldDesc, cell_size_z), size_of::<f32>()),
            (offset_of!(HeightfieldDesc, height_scale), size_of::<f32>()),
            (offset_of!(HeightfieldDesc, reserved), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "CharacterMoveDesc",
        size_of::<CharacterMoveDesc>(),
        &[
            (
                offset_of!(CharacterMoveDesc, displacement),
                size_of::<[f32; 3]>(),
            ),
            (offset_of!(CharacterMoveDesc, half_height), size_of::<f32>()),
            (offset_of!(CharacterMoveDesc, radius), size_of::<f32>()),
            (
                offset_of!(CharacterMoveDesc, max_slope_deg),
                size_of::<f32>(),
            ),
            (offset_of!(CharacterMoveDesc, step_height), size_of::<f32>()),
            (offset_of!(CharacterMoveDesc, dt), size_of::<f32>()),
        ],
    );

    assert_no_implicit_padding(
        "CharacterMoveResult",
        size_of::<CharacterMoveResult>(),
        &[
            (
                offset_of!(CharacterMoveResult, position),
                size_of::<[f64; 3]>(),
            ),
            (
                offset_of!(CharacterMoveResult, applied_displacement),
                size_of::<[f32; 3]>(),
            ),
            (offset_of!(CharacterMoveResult, slope_deg), size_of::<f32>()),
            (offset_of!(CharacterMoveResult, grounded), size_of::<u8>()),
            (offset_of!(CharacterMoveResult, hit_wall), size_of::<u8>()),
            (
                offset_of!(CharacterMoveResult, reserved),
                size_of::<[u8; 6]>(),
            ),
        ],
    );

    assert_no_implicit_padding(
        "RaycastHit",
        size_of::<RaycastHit>(),
        &[
            (offset_of!(RaycastHit, body), size_of::<PhysicsRawHandle>()),
            (offset_of!(RaycastHit, distance), size_of::<f32>()),
            (offset_of!(RaycastHit, reserved0), size_of::<u32>()),
            (offset_of!(RaycastHit, point), size_of::<[f64; 3]>()),
            (offset_of!(RaycastHit, normal), size_of::<[f32; 3]>()),
            (offset_of!(RaycastHit, reserved1), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "SweepHit",
        size_of::<SweepHit>(),
        &[
            (offset_of!(SweepHit, body), size_of::<PhysicsRawHandle>()),
            (offset_of!(SweepHit, fraction), size_of::<f32>()),
            (offset_of!(SweepHit, distance), size_of::<f32>()),
            (offset_of!(SweepHit, point), size_of::<[f64; 3]>()),
            (offset_of!(SweepHit, normal), size_of::<[f32; 3]>()),
            (offset_of!(SweepHit, reserved), size_of::<u32>()),
        ],
    );

    assert_no_implicit_padding(
        "PhysicsHandleCounts",
        size_of::<PhysicsHandleCounts>(),
        &[
            (offset_of!(PhysicsHandleCounts, bodies), size_of::<u32>()),
            (offset_of!(PhysicsHandleCounts, colliders), size_of::<u32>()),
            (
                offset_of!(PhysicsHandleCounts, characters),
                size_of::<u32>(),
            ),
            (
                offset_of!(PhysicsHandleCounts, heightfields),
                size_of::<u32>(),
            ),
        ],
    );
}

#[test]
fn physics_vtable_header_alignment_and_rejection_invariants() {
    let ptr_size = size_of::<usize>();
    assert_eq!(align_of::<PhysicsCAbiVTable>(), ptr_size.max(4));
    assert_no_implicit_padding(
        "PhysicsCAbiVTable",
        size_of::<PhysicsCAbiVTable>(),
        &[
            (offset_of!(PhysicsCAbiVTable, abi_version), size_of::<u32>()),
            (offset_of!(PhysicsCAbiVTable, struct_size), size_of::<u32>()),
            (offset_of!(PhysicsCAbiVTable, user_data), ptr_size),
            (offset_of!(PhysicsCAbiVTable, destroy_world), ptr_size),
            (offset_of!(PhysicsCAbiVTable, create_body), ptr_size),
            (offset_of!(PhysicsCAbiVTable, destroy_body), ptr_size),
            (offset_of!(PhysicsCAbiVTable, get_body_pose), ptr_size),
            (
                offset_of!(PhysicsCAbiVTable, set_kinematic_target),
                ptr_size,
            ),
            (offset_of!(PhysicsCAbiVTable, step), ptr_size),
            (offset_of!(PhysicsCAbiVTable, raycast), ptr_size),
            (offset_of!(PhysicsCAbiVTable, sweep_capsule), ptr_size),
            (offset_of!(PhysicsCAbiVTable, move_character), ptr_size),
            (offset_of!(PhysicsCAbiVTable, add_heightfield), ptr_size),
            (offset_of!(PhysicsCAbiVTable, body_count), ptr_size),
            (offset_of!(PhysicsCAbiVTable, live_handle_counts), ptr_size),
        ],
    );

    let valid = PhysicsCAbiVTable::empty();
    assert!(valid.is_header_valid());
    assert_eq!(valid.abi_version, PHYSICS_C_ABI_VERSION);
    assert_eq!(valid.struct_size as usize, size_of::<PhysicsCAbiVTable>());

    let mut bad_version = valid;
    bad_version.abi_version = PHYSICS_C_ABI_VERSION + 1;
    assert!(!bad_version.is_header_valid());

    let mut bad_size = valid;
    bad_size.struct_size = valid.struct_size.saturating_sub(4);
    assert!(!bad_size.is_header_valid());

    assert_eq!(PhysicsStatus::Ok as u32, 0);
    assert_eq!(PhysicsStatus::InternalError as u32, 5);
    assert_eq!(PhysicsBackendKind::Null as u32, 0);
    assert_eq!(PhysicsBackendKind::Rapier as u32, 1);
    assert_eq!(PhysicsBackendKind::Jolt as u32, 2);
}

struct MockForeignPhysicsBackend {
    next_id: u32,
    counts: PhysicsHandleCounts,
    last_pos: [f64; 3],
}

impl MockForeignPhysicsBackend {
    const fn new() -> Self {
        Self {
            next_id: 1,
            counts: PhysicsHandleCounts {
                bodies: 0,
                colliders: 0,
                characters: 0,
                heightfields: 0,
            },
            last_pos: [0.0, 0.0, 0.0],
        }
    }

    fn alloc_raw(&mut self) -> PhysicsRawHandle {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        PhysicsRawHandle {
            index: id,
            generation: 1,
        }
    }
}

impl PhysicsBackend for MockForeignPhysicsBackend {
    fn backend_kind(&self) -> PhysicsBackendKind {
        PhysicsBackendKind::Jolt
    }

    fn create_body(&mut self, desc: &PhysicsBodyDesc) -> EngineResult<BodyHandle> {
        desc.validate()?;
        self.counts.bodies = self.counts.bodies.saturating_add(1);
        self.counts.colliders = self.counts.colliders.saturating_add(1);
        self.last_pos = desc.position;
        Ok(from_raw_handle(self.alloc_raw()))
    }

    fn destroy_body(&mut self, handle: BodyHandle) -> EngineResult<()> {
        if to_raw_handle(handle).is_invalid() || self.counts.bodies == 0 {
            return Err(EngineError::NotFound("invalid body".into()));
        }
        self.counts.bodies = self.counts.bodies.saturating_sub(1);
        self.counts.colliders = self.counts.colliders.saturating_sub(1);
        Ok(())
    }

    fn get_body_pose(&self, _handle: BodyHandle) -> EngineResult<PhysicsBodyPose> {
        Ok(PhysicsBodyPose {
            position: self.last_pos,
            rotation: [0.0, 0.0, 0.0, 1.0],
            linear_velocity: [0.0, 0.0, 0.0],
            grounded: 0,
            reserved: [0; 3],
        })
    }

    fn set_kinematic_target(
        &mut self,
        _handle: BodyHandle,
        position: DVec3,
        _rotation: Quat,
    ) -> EngineResult<()> {
        self.last_pos = [position.x, position.y, position.z];
        Ok(())
    }

    fn step(&mut self, _dt: f32) -> EngineResult<u32> {
        Ok(1)
    }

    fn raycast(
        &self,
        _origin: DVec3,
        _direction: Vec3,
        _max_distance: f32,
    ) -> EngineResult<Option<RaycastHit>> {
        Ok(None)
    }

    fn sweep_capsule(
        &self,
        _start: DVec3,
        _end: DVec3,
        _half_height: f32,
        _radius: f32,
        _ignore_body: Option<BodyHandle>,
    ) -> EngineResult<Option<SweepHit>> {
        Ok(None)
    }

    fn create_character(
        &mut self,
        _position: DVec3,
        _half_height: f32,
        _radius: f32,
    ) -> EngineResult<CharacterHandle> {
        self.counts.characters = self.counts.characters.saturating_add(1);
        Ok(from_raw_handle(self.alloc_raw()))
    }

    fn destroy_character(&mut self, _handle: CharacterHandle) -> EngineResult<()> {
        self.counts.characters = self.counts.characters.saturating_sub(1);
        Ok(())
    }

    fn move_character(
        &mut self,
        _handle: CharacterHandle,
        desc: &CharacterMoveDesc,
    ) -> EngineResult<CharacterMoveResult> {
        Ok(CharacterMoveResult {
            position: [
                desc.displacement[0] as f64,
                desc.displacement[1] as f64,
                desc.displacement[2] as f64,
            ],
            applied_displacement: desc.displacement,
            slope_deg: 0.0,
            grounded: 1,
            hit_wall: 0,
            reserved: [0; 6],
        })
    }

    fn add_heightfield(
        &mut self,
        desc: &HeightfieldDesc,
        heights: &[f32],
    ) -> EngineResult<ColliderHandle> {
        desc.validate(heights)?;
        self.counts.heightfields = self.counts.heightfields.saturating_add(1);
        self.counts.colliders = self.counts.colliders.saturating_add(1);
        Ok(from_raw_handle(self.alloc_raw()))
    }

    fn remove_heightfield(&mut self, _handle: ColliderHandle) -> EngineResult<()> {
        self.counts.heightfields = self.counts.heightfields.saturating_sub(1);
        self.counts.colliders = self.counts.colliders.saturating_sub(1);
        Ok(())
    }

    fn body_count(&self) -> usize {
        self.counts.bodies as usize
    }

    fn live_handle_counts(&self) -> PhysicsHandleCounts {
        self.counts
    }
}

fn run_physics_round_trip(
    backend: &mut dyn PhysicsBackend,
    expected_kind: PhysicsBackendKind,
) -> EngineResult<()> {
    assert_eq!(backend.backend_kind(), expected_kind);
    let hf = backend.add_heightfield(
        &HeightfieldDesc::new(DVec3::new(-5.0, 0.0, -5.0), 2, 2, 10.0, 10.0),
        &[0.0; 4],
    )?;
    let body = backend.create_body(&PhysicsBodyDesc::new(
        BodyKind::Kinematic,
        DVec3::new(0.0, 2.0, 0.0),
        ColliderShapeDesc::sphere(0.5),
    ))?;
    backend.set_kinematic_target(body, DVec3::new(1.0, 2.0, 3.0), Quat::IDENTITY)?;
    assert_eq!(backend.step(FIXED_STEP_DT)?, 1);
    let pose = backend.get_body_pose(body)?;
    assert!((pose.position[0] - 1.0).abs() < 1e-5);
    assert_eq!(backend.body_count(), 1);

    let ch = backend.create_character(DVec3::new(0.0, 1.0, 0.0), 0.5, 0.35)?;
    let _ = backend.move_character(
        ch,
        &CharacterMoveDesc::new(Vec3::new(0.2, 0.0, 0.0), 0.5, 0.35, FIXED_STEP_DT),
    )?;
    backend.destroy_character(ch)?;
    backend.destroy_body(body)?;
    backend.remove_heightfield(hf)?;
    assert_eq!(backend.body_count(), 0);
    assert!(backend.live_handle_counts().is_empty());
    Ok(())
}

#[test]
fn physics_backends_are_swappable_via_trait_object() -> EngineResult<()> {
    let mut builtin = BuiltinPhysicsWorld::new();
    run_physics_round_trip(&mut builtin, PhysicsBackendKind::Null)?;

    let mut mock_jolt = MockForeignPhysicsBackend::new();
    run_physics_round_trip(&mut mock_jolt, PhysicsBackendKind::Jolt)?;
    Ok(())
}
