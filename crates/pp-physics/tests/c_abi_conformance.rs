//! C-ABI conformance tests verifying vtable invariants, zero implicit padding
//! in `#[repr(C)]` descriptors, and backend swappability via `&mut dyn PhysicsBackend`.

#![forbid(unsafe_code)]

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};

use pp_base::{DVec3, EngineError, EngineResult, Quat, Vec3};
use pp_physics::{
    BodyHandle, BodyKind, BuiltinPhysicsWorld, CharacterHandle, CharacterMoveDesc,
    CharacterMoveResult, ColliderHandle, ColliderShapeDesc, ColliderShapeKind, FIXED_STEP_DT,
    HeightfieldDesc, PHYSICS_C_ABI_VERSION, PhysicsBackend, PhysicsBackendKind, PhysicsBodyDesc,
    PhysicsBodyPose, PhysicsCAbiVTable, PhysicsHandleCounts, PhysicsLeakReport, PhysicsRawHandle,
    PhysicsStatus, RaycastHit, SweepHit, from_raw_handle, to_raw_handle,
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

    assert_no_implicit_padding(
        "PhysicsLeakReport",
        size_of::<PhysicsLeakReport>(),
        &[
            (offset_of!(PhysicsLeakReport, allocations), size_of::<u64>()),
            (
                offset_of!(PhysicsLeakReport, deallocations),
                size_of::<u64>(),
            ),
            (
                offset_of!(PhysicsLeakReport, invalid_handle_errors),
                size_of::<u64>(),
            ),
            (
                offset_of!(PhysicsLeakReport, counts),
                size_of::<PhysicsHandleCounts>(),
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
        origin: DVec3,
        direction: Vec3,
        max_distance: f32,
    ) -> EngineResult<Option<RaycastHit>> {
        if !max_distance.is_finite() || max_distance <= 0.0 || self.counts.bodies == 0 {
            return Ok(None);
        }
        let dir_len = direction.length();
        if !dir_len.is_finite() || dir_len <= 1e-6 {
            return Ok(None);
        }
        let dir = direction / dir_len;
        let target = DVec3::new(self.last_pos[0], self.last_pos[1], self.last_pos[2]);
        let to_target = target - origin;
        let proj =
            to_target.x * dir.x as f64 + to_target.y * dir.y as f64 + to_target.z * dir.z as f64;
        if proj < 0.0 || proj > max_distance as f64 {
            return Ok(None);
        }
        let closest = DVec3::new(
            origin.x + dir.x as f64 * proj,
            origin.y + dir.y as f64 * proj,
            origin.z + dir.z as f64 * proj,
        );
        let dx = closest.x - target.x;
        let dy = closest.y - target.y;
        let dz = closest.z - target.z;
        if dx * dx + dy * dy + dz * dz <= 1.0 {
            return Ok(Some(RaycastHit {
                body: PhysicsRawHandle {
                    index: 1,
                    generation: 1,
                },
                distance: proj as f32,
                reserved0: 0,
                point: [closest.x, closest.y, closest.z],
                normal: [-dir.x, -dir.y, -dir.z],
                reserved1: 0,
            }));
        }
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

extern "C" fn stub_destroy_world(_user_data: *mut c_void) {}

extern "C" fn stub_create_body(
    _user_data: *mut c_void,
    _desc: *const PhysicsBodyDesc,
    _out_handle: *mut PhysicsRawHandle,
) -> PhysicsStatus {
    PhysicsStatus::Unsupported
}

extern "C" fn stub_destroy_body(
    _user_data: *mut c_void,
    _handle: PhysicsRawHandle,
) -> PhysicsStatus {
    PhysicsStatus::InvalidHandle
}

extern "C" fn stub_get_body_pose(
    _user_data: *const c_void,
    _handle: PhysicsRawHandle,
    _out_pose: *mut PhysicsBodyPose,
) -> PhysicsStatus {
    PhysicsStatus::InvalidHandle
}

extern "C" fn stub_set_kinematic_target(
    _user_data: *mut c_void,
    _handle: PhysicsRawHandle,
    _position: *const f64,
    _rotation: *const f32,
) -> PhysicsStatus {
    PhysicsStatus::InvalidHandle
}

extern "C" fn stub_step(
    _user_data: *mut c_void,
    _dt: f32,
    _out_substeps: *mut u32,
) -> PhysicsStatus {
    PhysicsStatus::Ok
}

extern "C" fn stub_raycast(
    _user_data: *const c_void,
    _origin: *const f64,
    _direction: *const f32,
    _max_distance: f32,
    _out_hit: *mut RaycastHit,
    _out_has_hit: *mut u8,
) -> PhysicsStatus {
    PhysicsStatus::Ok
}

extern "C" fn stub_sweep_capsule(
    _user_data: *const c_void,
    _start: *const f64,
    _end: *const f64,
    _half_height: f32,
    _radius: f32,
    _ignore_body: PhysicsRawHandle,
    _out_hit: *mut SweepHit,
    _out_has_hit: *mut u8,
) -> PhysicsStatus {
    PhysicsStatus::Ok
}

extern "C" fn stub_move_character(
    _user_data: *mut c_void,
    _handle: PhysicsRawHandle,
    _desc: *const CharacterMoveDesc,
    _out_result: *mut CharacterMoveResult,
) -> PhysicsStatus {
    PhysicsStatus::Unsupported
}

extern "C" fn stub_add_heightfield(
    _user_data: *mut c_void,
    _desc: *const HeightfieldDesc,
    _heights_ptr: *const f32,
    _heights_len: u64,
    _out_handle: *mut PhysicsRawHandle,
) -> PhysicsStatus {
    PhysicsStatus::Unsupported
}

extern "C" fn stub_body_count(_user_data: *const c_void) -> u64 {
    0
}

extern "C" fn stub_live_handle_counts(
    _user_data: *const c_void,
    _out_counts: *mut PhysicsHandleCounts,
) -> PhysicsStatus {
    PhysicsStatus::Ok
}

/// Validates complete `PhysicsCAbiVTable` slot registration via safe
/// `extern "C" fn` shims and checks `#[repr(C)]` descriptor round-trips.
///
/// Direct invocation of `unsafe extern "C" fn` pointers requires `unsafe { .. }`,
/// which is intentionally forbidden under `#![forbid(unsafe_code)]`; runtime
/// calls stay inside safe Rust traits (`&mut dyn PhysicsBackend`), while any
/// foreign C/C++ DLL loader lives in an isolated adapter shim.
#[test]
fn physics_vtable_registers_all_extern_c_slots_and_round_trips_descriptors() -> EngineResult<()> {
    let mut table = PhysicsCAbiVTable::empty();
    table.destroy_world = Some(stub_destroy_world);
    table.create_body = Some(stub_create_body);
    table.destroy_body = Some(stub_destroy_body);
    table.get_body_pose = Some(stub_get_body_pose);
    table.set_kinematic_target = Some(stub_set_kinematic_target);
    table.step = Some(stub_step);
    table.raycast = Some(stub_raycast);
    table.sweep_capsule = Some(stub_sweep_capsule);
    table.move_character = Some(stub_move_character);
    table.add_heightfield = Some(stub_add_heightfield);
    table.body_count = Some(stub_body_count);
    table.live_handle_counts = Some(stub_live_handle_counts);

    assert!(table.is_header_valid());
    assert!(table.is_complete());
    table.validate()?;

    let mut missing = table;
    missing.raycast = None;
    assert!(!missing.is_complete());
    assert!(missing.validate().is_err());

    let mut bad_ver = table;
    bad_ver.abi_version = PHYSICS_C_ABI_VERSION + 1;
    assert!(bad_ver.validate().is_err());

    let mut bad_sz = table;
    bad_sz.struct_size = bad_sz.struct_size.saturating_sub(8);
    assert!(bad_sz.validate().is_err());
    assert!(table.destroy_world.is_some());
    assert!(table.create_body.is_some());
    assert!(table.destroy_body.is_some());
    assert!(table.get_body_pose.is_some());
    assert!(table.set_kinematic_target.is_some());
    assert!(table.step.is_some());
    assert!(table.raycast.is_some());
    assert!(table.sweep_capsule.is_some());
    assert!(table.move_character.is_some());
    assert!(table.add_heightfield.is_some());
    assert!(table.body_count.is_some());
    assert!(table.live_handle_counts.is_some());

    // Validate `#[repr(C)]` descriptor construction, validation, and status conversion.
    let body_desc = PhysicsBodyDesc::new(
        BodyKind::Dynamic,
        DVec3::new(2.0, 3.0, -4.0),
        ColliderShapeDesc::capsule(0.6, 0.35),
    );
    body_desc.validate()?;
    assert_eq!(body_desc.position_dvec3(), DVec3::new(2.0, 3.0, -4.0));
    assert_eq!(body_desc.rotation_quat(), Quat::IDENTITY);
    assert_eq!(body_desc.linear_velocity_vec3(), Vec3::ZERO);

    let hf_desc = HeightfieldDesc::new(DVec3::new(-4.0, 0.0, -4.0), 2, 2, 8.0, 8.0);
    hf_desc.validate(&[0.0; 4])?;
    assert_eq!(hf_desc.origin_dvec3(), DVec3::new(-4.0, 0.0, -4.0));

    let move_desc = CharacterMoveDesc::new(Vec3::new(0.5, 0.0, -0.25), 0.5, 0.35, FIXED_STEP_DT);
    move_desc.validate()?;
    assert_eq!(move_desc.displacement_vec3(), Vec3::new(0.5, 0.0, -0.25));

    assert!(PhysicsStatus::Ok.is_ok());
    assert!(PhysicsStatus::Ok.into_result("ok").is_ok());
    assert!(PhysicsStatus::InvalidHandle.into_result("stale").is_err());
    assert!(PhysicsStatus::Unsupported.into_result("jolt").is_err());

    let raw = PhysicsRawHandle {
        index: 7,
        generation: 3,
    };
    let typed: BodyHandle = from_raw_handle(raw);
    assert_eq!(to_raw_handle(typed), raw);
    assert!(PhysicsRawHandle::INVALID.is_invalid());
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

/// Executes the full plug-in lifecycle (`create_body` with collider -> `step`
/// -> `raycast` hit & miss -> `destroy_body`) through `&mut dyn PhysicsBackend`
/// using `#[repr(C)]` descriptors.
#[test]
fn physics_plugin_swap_executes_full_lifecycle() -> EngineResult<()> {
    let mut mock = MockForeignPhysicsBackend::new();
    let backend: &mut dyn PhysicsBackend = &mut mock;

    let body = backend.create_body(&PhysicsBodyDesc::new(
        BodyKind::Kinematic,
        DVec3::new(0.0, 1.5, -5.0),
        ColliderShapeDesc::sphere(0.75),
    ))?;
    assert_eq!(backend.body_count(), 1);
    assert_eq!(backend.live_handle_counts().colliders, 1);

    assert_eq!(backend.step(FIXED_STEP_DT)?, 1);
    let hit = backend
        .raycast(DVec3::new(0.0, 1.5, 0.0), Vec3::NEG_Z, 10.0)?
        .ok_or_else(|| EngineError::NotFound("expected raycast hit".into()))?;
    assert!((hit.distance - 5.0).abs() < 1e-4);
    assert!((hit.point_dvec3().z + 5.0).abs() < 1e-4);
    assert!(hit.normal_vec3().z > 0.99);

    let miss = backend.raycast(DVec3::new(0.0, 1.5, 0.0), Vec3::X, 10.0)?;
    assert!(miss.is_none());

    backend.destroy_body(body)?;
    assert_eq!(backend.body_count(), 0);
    assert!(backend.live_handle_counts().is_empty());
    Ok(())
}
