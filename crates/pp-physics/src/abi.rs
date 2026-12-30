//! `#[repr(C)]` C-ABI-ready descriptors, status codes, query hits, and foreign
//! backend vtable layout for `pp-physics`.
//!
//! All enums use explicit `#[repr(u32)]` discriminants, all boolean fields use
//! `u8` (`0` = false, `1` = true), and all struct padding is explicit so C/C++
//! plugins (for example a future Jolt Physics native backend) share an exact,
//! platform-deterministic binary layout.

use core::ffi::c_void;
use core::mem::size_of;

use pp_base::{DVec3, EngineError, EngineResult, Quat, Vec3};

/// Current C-ABI contract version for [`PhysicsCAbiVTable`].
pub const PHYSICS_C_ABI_VERSION: u32 = 1;

/// Identifies the concrete physics backend powering a [`crate::PhysicsBackend`].
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PhysicsBackendKind {
    /// Pure deterministic headless built-in backend for testing, CI, and server sim.
    Null = 0,
    /// Optional Apache-2.0 Rapier3D adapter backend.
    Rapier = 1,
    /// Future native Jolt Physics backend connected via C-ABI.
    Jolt = 2,
}

/// Status code returned by C-ABI physics backend entry points.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PhysicsStatus {
    /// The operation completed successfully.
    Ok = 0,
    /// One or more caller-supplied descriptor values or pointers were invalid.
    InvalidArgument = 1,
    /// A handle was null, stale, double-destroyed, or of the wrong resource kind.
    InvalidHandle = 2,
    /// An internal slot table reached its capacity limit.
    OutOfCapacity = 3,
    /// The requested feature is not supported by the active backend.
    Unsupported = 4,
    /// An unexpected internal backend failure occurred.
    InternalError = 5,
}

impl PhysicsStatus {
    /// Returns `true` if the status represents success.
    #[inline]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }

    /// Converts this status code into an [`EngineResult`].
    pub fn into_result(self, context: &str) -> EngineResult<()> {
        match self {
            Self::Ok => Ok(()),
            Self::InvalidArgument => Err(EngineError::InvalidArgument(context.to_owned())),
            Self::InvalidHandle => Err(EngineError::NotFound(context.to_owned())),
            Self::OutOfCapacity => Err(EngineError::OutOfCapacity(context.to_owned())),
            Self::Unsupported => Err(EngineError::InvalidArgument(format!(
                "unsupported: {context}"
            ))),
            Self::InternalError => Err(EngineError::Internal(context.to_owned())),
        }
    }
}

/// C-ABI-safe opaque handle representation mirroring `pp_base::Handle<T>`.
///
/// Generation `0` is permanently reserved as the invalid sentinel because
/// `pp_base::SlotMap` allocates live generations starting at `1`.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub struct PhysicsRawHandle {
    /// Slot table index.
    pub index: u32,
    /// Generational counter (`0` means invalid/null).
    pub generation: u32,
}

impl PhysicsRawHandle {
    /// Canonical invalid/null handle sentinel.
    pub const INVALID: Self = Self {
        index: 0,
        generation: 0,
    };

    /// Returns `true` when this handle is the invalid/null sentinel.
    #[inline]
    pub const fn is_invalid(self) -> bool {
        self.generation == 0
    }
}

/// Simulation integration class of a rigid body.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum BodyKind {
    /// Immovable collision body with infinite mass.
    Static = 0,
    /// Fully simulated body driven by forces, gravity, and impulses.
    Dynamic = 1,
    /// Script- or animation-driven body moved via kinematic target poses.
    Kinematic = 2,
}

/// Discriminant for [`ColliderShapeDesc`].
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ColliderShapeKind {
    /// Sphere parameterized by `params = [radius, 0, 0, 0]`.
    Sphere = 0,
    /// Y-aligned capsule parameterized by `params = [half_height, radius, 0, 0]`.
    Capsule = 1,
    /// Oriented box parameterized by `params = [half_x, half_y, half_z, 0]`.
    Box = 2,
    /// Heightfield metadata placeholder parameterized by `[rows, cols, cell_x, cell_z]`.
    Heightfield = 3,
}

/// Fixed-size C-ABI collider shape descriptor.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ColliderShapeDesc {
    /// Shape variant discriminant.
    pub kind: ColliderShapeKind,
    /// Explicit padding reserved for future ABI extensions; must be zero.
    pub reserved: u32,
    /// Shape parameters whose meaning is defined by [`ColliderShapeKind`].
    pub params: [f32; 4],
}

impl ColliderShapeDesc {
    /// Constructs a sphere collider descriptor.
    #[inline]
    pub const fn sphere(radius: f32) -> Self {
        Self {
            kind: ColliderShapeKind::Sphere,
            reserved: 0,
            params: [radius, 0.0, 0.0, 0.0],
        }
    }

    /// Constructs a Y-aligned capsule collider descriptor.
    ///
    /// `half_height` is half the length of the central cylindrical segment.
    #[inline]
    pub const fn capsule(half_height: f32, radius: f32) -> Self {
        Self {
            kind: ColliderShapeKind::Capsule,
            reserved: 0,
            params: [half_height, radius, 0.0, 0.0],
        }
    }

    /// Constructs an oriented box collider descriptor from half-extents.
    #[inline]
    pub const fn cuboid(half_extents: Vec3) -> Self {
        Self {
            kind: ColliderShapeKind::Box,
            reserved: 0,
            params: [half_extents.x, half_extents.y, half_extents.z, 0.0],
        }
    }

    /// Validates that shape dimensions are finite and strictly positive where required.
    pub fn validate(&self) -> EngineResult<()> {
        if self.params.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "collider shape params must be finite".to_owned(),
            ));
        }
        match self.kind {
            ColliderShapeKind::Sphere => {
                if self.params[0] <= 0.0 {
                    return Err(EngineError::InvalidArgument(
                        "sphere radius must be positive".to_owned(),
                    ));
                }
            }
            ColliderShapeKind::Capsule => {
                if self.params[0] < 0.0 || self.params[1] <= 0.0 {
                    return Err(EngineError::InvalidArgument(
                        "capsule requires half_height >= 0 and radius > 0".to_owned(),
                    ));
                }
            }
            ColliderShapeKind::Box => {
                if self.params[0] <= 0.0 || self.params[1] <= 0.0 || self.params[2] <= 0.0 {
                    return Err(EngineError::InvalidArgument(
                        "box half-extents must be positive".to_owned(),
                    ));
                }
            }
            ColliderShapeKind::Heightfield => {
                return Err(EngineError::InvalidArgument(
                    "use add_heightfield for heightfield colliders".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

/// C-ABI descriptor for creating a physics rigid body with its primary collider.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PhysicsBodyDesc {
    /// Initial world-space position in double precision.
    pub position: [f64; 3],
    /// Initial orientation quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    /// Initial linear velocity in meters per second.
    pub linear_velocity: [f32; 3],
    /// Body mass in kilograms (must be positive for dynamic bodies).
    pub mass: f32,
    /// Coulomb friction coefficient (`>= 0`).
    pub friction: f32,
    /// Restitution (bounciness) coefficient in `[0, 1]`.
    pub restitution: f32,
    /// Linear velocity damping factor per second (`>= 0`).
    pub linear_damping: f32,
    /// Body integration kind.
    pub kind: BodyKind,
    /// Non-zero when the collider acts as a non-solid sensor/trigger volume.
    pub is_sensor: u8,
    /// Non-zero when gravity should act on this body (dynamic bodies only).
    pub use_gravity: u8,
    /// Explicit padding reserved for future ABI flags; must be zero.
    pub reserved: [u8; 2],
    /// Explicit alignment padding before `shape`; must be zero.
    pub reserved_pad: u32,
    /// Primary collider shape attached to the body.
    pub shape: ColliderShapeDesc,
}

impl PhysicsBodyDesc {
    /// Creates a new body descriptor with sensible defaults.
    #[inline]
    pub const fn new(kind: BodyKind, position: DVec3, shape: ColliderShapeDesc) -> Self {
        Self {
            position: [position.x, position.y, position.z],
            rotation: [0.0, 0.0, 0.0, 1.0],
            linear_velocity: [0.0, 0.0, 0.0],
            mass: 1.0,
            friction: 0.5,
            restitution: 0.0,
            linear_damping: 0.05,
            kind,
            is_sensor: 0,
            use_gravity: match kind {
                BodyKind::Dynamic => 1,
                BodyKind::Static | BodyKind::Kinematic => 0,
            },
            reserved: [0; 2],
            reserved_pad: 0,
            shape,
        }
    }

    /// Returns the position as [`DVec3`].
    #[inline]
    pub const fn position_dvec3(&self) -> DVec3 {
        DVec3::new(self.position[0], self.position[1], self.position[2])
    }

    /// Returns the orientation as [`Quat`].
    #[inline]
    pub fn rotation_quat(&self) -> Quat {
        Quat::from_xyzw(
            self.rotation[0],
            self.rotation[1],
            self.rotation[2],
            self.rotation[3],
        )
    }

    /// Returns the initial linear velocity as [`Vec3`].
    #[inline]
    pub const fn linear_velocity_vec3(&self) -> Vec3 {
        Vec3::new(
            self.linear_velocity[0],
            self.linear_velocity[1],
            self.linear_velocity[2],
        )
    }

    /// Validates all numeric invariants of the descriptor.
    pub fn validate(&self) -> EngineResult<()> {
        if self.position.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "body position must be finite".to_owned(),
            ));
        }
        if self.rotation.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "body rotation must be finite".to_owned(),
            ));
        }
        let rot_len_sq = self.rotation_quat().length_squared();
        if rot_len_sq <= 1.0e-12 || !rot_len_sq.is_finite() {
            return Err(EngineError::InvalidArgument(
                "body rotation quaternion must be non-zero".to_owned(),
            ));
        }
        if self.linear_velocity.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "body linear velocity must be finite".to_owned(),
            ));
        }
        if !self.mass.is_finite() || (self.kind == BodyKind::Dynamic && self.mass <= 0.0) {
            return Err(EngineError::InvalidArgument(
                "dynamic body mass must be finite and positive".to_owned(),
            ));
        }
        if self.mass < 0.0 {
            return Err(EngineError::InvalidArgument(
                "body mass must be non-negative".to_owned(),
            ));
        }
        if !self.friction.is_finite() || self.friction < 0.0 {
            return Err(EngineError::InvalidArgument(
                "body friction must be finite and non-negative".to_owned(),
            ));
        }
        if !self.restitution.is_finite() || !(0.0..=1.0).contains(&self.restitution) {
            return Err(EngineError::InvalidArgument(
                "body restitution must be finite and within [0, 1]".to_owned(),
            ));
        }
        if !self.linear_damping.is_finite() || self.linear_damping < 0.0 {
            return Err(EngineError::InvalidArgument(
                "body linear_damping must be finite and non-negative".to_owned(),
            ));
        }
        self.shape.validate()
    }
}

/// C-ABI snapshot of a rigid body's pose and linear velocity.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PhysicsBodyPose {
    /// World-space body position in double precision.
    pub position: [f64; 3],
    /// Normalized orientation quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    /// Linear velocity in meters per second.
    pub linear_velocity: [f32; 3],
    /// Non-zero when the body is resting on a supporting surface.
    pub grounded: u8,
    /// Explicit alignment padding; must be zero.
    pub reserved: [u8; 3],
}

impl PhysicsBodyPose {
    /// Returns the position as [`DVec3`].
    #[inline]
    pub const fn position_dvec3(&self) -> DVec3 {
        DVec3::new(self.position[0], self.position[1], self.position[2])
    }

    /// Returns the orientation as [`Quat`].
    #[inline]
    pub fn rotation_quat(&self) -> Quat {
        Quat::from_xyzw(
            self.rotation[0],
            self.rotation[1],
            self.rotation[2],
            self.rotation[3],
        )
    }

    /// Returns the linear velocity as [`Vec3`].
    #[inline]
    pub const fn linear_velocity_vec3(&self) -> Vec3 {
        Vec3::new(
            self.linear_velocity[0],
            self.linear_velocity[1],
            self.linear_velocity[2],
        )
    }

    /// Returns `true` when the body is currently grounded.
    #[inline]
    pub const fn is_grounded(&self) -> bool {
        self.grounded != 0
    }
}

/// C-ABI descriptor for a regular heightfield terrain collider.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct HeightfieldDesc {
    /// World-space origin corner corresponding to sample `(row = 0, col = 0)`.
    pub origin: [f64; 3],
    /// Number of height samples along the Z axis (`>= 2`).
    pub rows: u32,
    /// Number of height samples along the X axis (`>= 2`).
    pub cols: u32,
    /// World-space spacing between adjacent columns along +X (`> 0`).
    pub cell_size_x: f32,
    /// World-space spacing between adjacent rows along +Z (`> 0`).
    pub cell_size_z: f32,
    /// Vertical multiplier applied to each height sample (`> 0`).
    pub height_scale: f32,
    /// Explicit alignment padding; must be zero.
    pub reserved: u32,
}

impl HeightfieldDesc {
    /// Creates a new heightfield descriptor with unit height scaling.
    #[inline]
    pub const fn new(
        origin: DVec3,
        rows: u32,
        cols: u32,
        cell_size_x: f32,
        cell_size_z: f32,
    ) -> Self {
        Self {
            origin: [origin.x, origin.y, origin.z],
            rows,
            cols,
            cell_size_x,
            cell_size_z,
            height_scale: 1.0,
            reserved: 0,
        }
    }

    /// Returns the world-space origin as [`DVec3`].
    #[inline]
    pub const fn origin_dvec3(&self) -> DVec3 {
        DVec3::new(self.origin[0], self.origin[1], self.origin[2])
    }

    /// Validates dimensions and verifies `heights.len() == rows * cols`.
    pub fn validate(&self, heights: &[f32]) -> EngineResult<()> {
        if self.origin.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "heightfield origin must be finite".to_owned(),
            ));
        }
        if self.rows < 2 || self.cols < 2 {
            return Err(EngineError::InvalidArgument(
                "heightfield requires rows >= 2 and cols >= 2".to_owned(),
            ));
        }
        if !self.cell_size_x.is_finite()
            || self.cell_size_x <= 0.0
            || !self.cell_size_z.is_finite()
            || self.cell_size_z <= 0.0
        {
            return Err(EngineError::InvalidArgument(
                "heightfield cell sizes must be finite and positive".to_owned(),
            ));
        }
        if !self.height_scale.is_finite() || self.height_scale <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "heightfield height_scale must be finite and positive".to_owned(),
            ));
        }
        let expected = (self.rows as usize)
            .checked_mul(self.cols as usize)
            .ok_or_else(|| {
                EngineError::InvalidArgument("heightfield sample count overflow".to_owned())
            })?;
        if heights.len() != expected {
            return Err(EngineError::InvalidArgument(format!(
                "heightfield sample count mismatch: expected {expected}, got {}",
                heights.len()
            )));
        }
        if heights.iter().any(|h| !h.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "heightfield samples must be finite".to_owned(),
            ));
        }
        Ok(())
    }
}

/// C-ABI input parameters for kinematic character controller movement.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CharacterMoveDesc {
    /// Desired world-space translation delta for this move call.
    pub displacement: [f32; 3],
    /// Character capsule half-height (cylindrical half-length).
    pub half_height: f32,
    /// Character capsule radius.
    pub radius: f32,
    /// Maximum walkable slope angle in degrees (`[0, 89.9]`).
    pub max_slope_deg: f32,
    /// Maximum vertical ledge height the character can auto-step up (`>= 0`).
    pub step_height: f32,
    /// Time step duration in seconds (`>= 0`).
    pub dt: f32,
}

impl CharacterMoveDesc {
    /// Creates a character move descriptor with standard action-RPG defaults.
    #[inline]
    pub const fn new(displacement: Vec3, half_height: f32, radius: f32, dt: f32) -> Self {
        Self {
            displacement: [displacement.x, displacement.y, displacement.z],
            half_height,
            radius,
            max_slope_deg: 45.0,
            step_height: 0.4,
            dt,
        }
    }

    /// Returns the desired displacement as [`Vec3`].
    #[inline]
    pub const fn displacement_vec3(&self) -> Vec3 {
        Vec3::new(
            self.displacement[0],
            self.displacement[1],
            self.displacement[2],
        )
    }

    /// Validates all fields of the character move descriptor.
    pub fn validate(&self) -> EngineResult<()> {
        if self.displacement.iter().any(|v| !v.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "character displacement must be finite".to_owned(),
            ));
        }
        if !self.half_height.is_finite() || self.half_height < 0.0 {
            return Err(EngineError::InvalidArgument(
                "character half_height must be finite and non-negative".to_owned(),
            ));
        }
        if !self.radius.is_finite() || self.radius <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "character radius must be finite and positive".to_owned(),
            ));
        }
        if !self.max_slope_deg.is_finite() || !(0.0..=89.9).contains(&self.max_slope_deg) {
            return Err(EngineError::InvalidArgument(
                "character max_slope_deg must be within [0, 89.9]".to_owned(),
            ));
        }
        if !self.step_height.is_finite() || self.step_height < 0.0 {
            return Err(EngineError::InvalidArgument(
                "character step_height must be finite and non-negative".to_owned(),
            ));
        }
        if !self.dt.is_finite() || self.dt < 0.0 {
            return Err(EngineError::InvalidArgument(
                "character dt must be finite and non-negative".to_owned(),
            ));
        }
        Ok(())
    }
}

/// C-ABI output returned by kinematic character controller movement.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CharacterMoveResult {
    /// Resulting character center position in double precision.
    pub position: [f64; 3],
    /// Actual displacement applied after clamping and collision sliding.
    pub applied_displacement: [f32; 3],
    /// Angle in degrees of the ground surface beneath the character.
    pub slope_deg: f32,
    /// Non-zero when the character is standing on walkable ground.
    pub grounded: u8,
    /// Non-zero when horizontal motion was blocked by a wall or steep slope.
    pub hit_wall: u8,
    /// Explicit alignment padding; must be zero.
    pub reserved: [u8; 6],
}

impl CharacterMoveResult {
    /// Returns the resulting position as [`DVec3`].
    #[inline]
    pub const fn position_dvec3(&self) -> DVec3 {
        DVec3::new(self.position[0], self.position[1], self.position[2])
    }

    /// Returns the applied displacement as [`Vec3`].
    #[inline]
    pub const fn applied_displacement_vec3(&self) -> Vec3 {
        Vec3::new(
            self.applied_displacement[0],
            self.applied_displacement[1],
            self.applied_displacement[2],
        )
    }

    /// Returns `true` when standing on walkable ground.
    #[inline]
    pub const fn is_grounded(&self) -> bool {
        self.grounded != 0
    }

    /// Returns `true` when blocked by a wall or unwalkable slope.
    #[inline]
    pub const fn is_hit_wall(&self) -> bool {
        self.hit_wall != 0
    }
}

/// C-ABI result of a physics raycast query.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RaycastHit {
    /// Hit body handle, or [`PhysicsRawHandle::INVALID`] for terrain heightfields.
    pub body: PhysicsRawHandle,
    /// Distance along the normalized ray direction to the hit point.
    pub distance: f32,
    /// Explicit alignment padding; must be zero.
    pub reserved0: u32,
    /// World-space contact point in double precision.
    pub point: [f64; 3],
    /// Outward surface normal at the contact point.
    pub normal: [f32; 3],
    /// Explicit alignment padding; must be zero.
    pub reserved1: u32,
}

impl RaycastHit {
    /// Returns the hit point as [`DVec3`].
    #[inline]
    pub const fn point_dvec3(&self) -> DVec3 {
        DVec3::new(self.point[0], self.point[1], self.point[2])
    }

    /// Returns the surface normal as [`Vec3`].
    #[inline]
    pub const fn normal_vec3(&self) -> Vec3 {
        Vec3::new(self.normal[0], self.normal[1], self.normal[2])
    }
}

/// C-ABI result of a swept capsule query.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SweepHit {
    /// Hit body handle, or [`PhysicsRawHandle::INVALID`] for terrain heightfields.
    pub body: PhysicsRawHandle,
    /// Normalized time of impact in `[0, 1]` along the sweep segment.
    pub fraction: f32,
    /// Distance traveled along the sweep segment at impact.
    pub distance: f32,
    /// World-space contact point in double precision.
    pub point: [f64; 3],
    /// Outward surface normal at the contact point.
    pub normal: [f32; 3],
    /// Explicit alignment padding; must be zero.
    pub reserved: u32,
}

impl SweepHit {
    /// Returns the hit point as [`DVec3`].
    #[inline]
    pub const fn point_dvec3(&self) -> DVec3 {
        DVec3::new(self.point[0], self.point[1], self.point[2])
    }

    /// Returns the surface normal as [`Vec3`].
    #[inline]
    pub const fn normal_vec3(&self) -> Vec3 {
        Vec3::new(self.normal[0], self.normal[1], self.normal[2])
    }
}

/// Live physics handle counters used for leak detection and diagnostics.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct PhysicsHandleCounts {
    /// Number of live rigid bodies.
    pub bodies: u32,
    /// Number of live colliders (owned by bodies and heightfields).
    pub colliders: u32,
    /// Number of live kinematic character controllers.
    pub characters: u32,
    /// Number of live terrain heightfields.
    pub heightfields: u32,
}

impl PhysicsHandleCounts {
    /// Returns the sum of all tracked live handles.
    #[inline]
    pub const fn total(self) -> u64 {
        self.bodies as u64
            + self.colliders as u64
            + self.characters as u64
            + self.heightfields as u64
    }

    /// Returns `true` when zero handles are currently live.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.total() == 0
    }
}

/// Lifetime allocation and leak-tracking report exposed by physics backends.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct PhysicsLeakReport {
    /// Total number of successful physics resource allocations.
    pub allocations: u64,
    /// Total number of successful physics resource deallocations.
    pub deallocations: u64,
    /// Number of rejected stale-handle or double-destroy operations.
    pub invalid_handle_errors: u64,
    /// Currently live handle counts by resource category.
    pub counts: PhysicsHandleCounts,
}

impl PhysicsLeakReport {
    /// Returns `true` when zero live physics handles remain.
    #[inline]
    pub const fn is_clean(&self) -> bool {
        self.counts.is_empty()
    }
}

/// Function-pointer table exposing a foreign C/C++ physics backend (for example
/// Jolt Physics) across the C-ABI seam.
///
/// Defining this layout requires zero `unsafe` code in Rust. Calling foreign
/// pointers belongs exclusively inside a future feature-gated plugin adapter.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct PhysicsCAbiVTable {
    /// Must equal [`PHYSICS_C_ABI_VERSION`].
    pub abi_version: u32,
    /// Must equal `size_of::<PhysicsCAbiVTable>() as u32`.
    pub struct_size: u32,
    /// Opaque backend instance pointer passed as the first argument to every hook.
    pub user_data: *mut c_void,
    /// Destroys the foreign physics world instance.
    pub destroy_world: Option<unsafe extern "C" fn(user_data: *mut c_void)>,
    /// Creates a rigid body described by `desc`.
    pub create_body: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            desc: *const PhysicsBodyDesc,
            out_handle: *mut PhysicsRawHandle,
        ) -> PhysicsStatus,
    >,
    /// Destroys a previously created rigid body handle.
    pub destroy_body: Option<
        unsafe extern "C" fn(user_data: *mut c_void, handle: PhysicsRawHandle) -> PhysicsStatus,
    >,
    /// Reads the pose of a live rigid body into `out_pose`.
    pub get_body_pose: Option<
        unsafe extern "C" fn(
            user_data: *const c_void,
            handle: PhysicsRawHandle,
            out_pose: *mut PhysicsBodyPose,
        ) -> PhysicsStatus,
    >,
    /// Sets the target pose for a kinematic rigid body.
    pub set_kinematic_target: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            handle: PhysicsRawHandle,
            position: *const f64,
            rotation: *const f32,
        ) -> PhysicsStatus,
    >,
    /// Advances the simulation using the fixed 60 Hz accumulator and outputs sub-step count.
    pub step: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            dt: f32,
            out_substeps: *mut u32,
        ) -> PhysicsStatus,
    >,
    /// Casts a ray and writes `out_hit` / `out_has_hit` (`0` or `1`).
    pub raycast: Option<
        unsafe extern "C" fn(
            user_data: *const c_void,
            origin: *const f64,
            direction: *const f32,
            max_distance: f32,
            out_hit: *mut RaycastHit,
            out_has_hit: *mut u8,
        ) -> PhysicsStatus,
    >,
    /// Sweeps a vertical capsule from `start` to `end`.
    pub sweep_capsule: Option<
        unsafe extern "C" fn(
            user_data: *const c_void,
            start: *const f64,
            end: *const f64,
            half_height: f32,
            radius: f32,
            ignore_body: PhysicsRawHandle,
            out_hit: *mut SweepHit,
            out_has_hit: *mut u8,
        ) -> PhysicsStatus,
    >,
    /// Moves a kinematic character controller and writes the resolved result.
    pub move_character: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            handle: PhysicsRawHandle,
            desc: *const CharacterMoveDesc,
            out_result: *mut CharacterMoveResult,
        ) -> PhysicsStatus,
    >,
    /// Registers a regular heightfield terrain collider.
    pub add_heightfield: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            desc: *const HeightfieldDesc,
            heights_ptr: *const f32,
            heights_len: u64,
            out_handle: *mut PhysicsRawHandle,
        ) -> PhysicsStatus,
    >,
    /// Returns the number of live rigid bodies.
    pub body_count: Option<unsafe extern "C" fn(user_data: *const c_void) -> u64>,
    /// Writes live handle counts into `out_counts`.
    pub live_handle_counts: Option<
        unsafe extern "C" fn(
            user_data: *const c_void,
            out_counts: *mut PhysicsHandleCounts,
        ) -> PhysicsStatus,
    >,
}

impl PhysicsCAbiVTable {
    /// Returns an unpopulated vtable initialized with the current ABI version and size.
    pub const fn empty() -> Self {
        Self {
            abi_version: PHYSICS_C_ABI_VERSION,
            struct_size: size_of::<Self>() as u32,
            user_data: core::ptr::null_mut(),
            destroy_world: None,
            create_body: None,
            destroy_body: None,
            get_body_pose: None,
            set_kinematic_target: None,
            step: None,
            raycast: None,
            sweep_capsule: None,
            move_character: None,
            add_heightfield: None,
            body_count: None,
            live_handle_counts: None,
        }
    }

    /// Validates that the vtable header matches this crate's ABI version and struct size.
    #[inline]
    pub const fn is_header_valid(&self) -> bool {
        self.abi_version == PHYSICS_C_ABI_VERSION && self.struct_size as usize == size_of::<Self>()
    }

    /// Returns `true` when the header matches this crate's ABI and all 12 function slots are set.
    #[inline]
    pub const fn is_complete(&self) -> bool {
        self.is_header_valid()
            && self.destroy_world.is_some()
            && self.create_body.is_some()
            && self.destroy_body.is_some()
            && self.get_body_pose.is_some()
            && self.set_kinematic_target.is_some()
            && self.step.is_some()
            && self.raycast.is_some()
            && self.sweep_capsule.is_some()
            && self.move_character.is_some()
            && self.add_heightfield.is_some()
            && self.body_count.is_some()
            && self.live_handle_counts.is_some()
    }

    /// Validates header version, struct size, and presence of every required callback slot.
    pub fn validate(&self) -> EngineResult<()> {
        if self.abi_version != PHYSICS_C_ABI_VERSION {
            return Err(EngineError::InvalidArgument(format!(
                "physics C-ABI version mismatch: expected {PHYSICS_C_ABI_VERSION}, got {}",
                self.abi_version
            )));
        }
        if self.struct_size as usize != size_of::<Self>() {
            return Err(EngineError::InvalidArgument(format!(
                "physics C-ABI struct size mismatch: expected {}, got {}",
                size_of::<Self>(),
                self.struct_size
            )));
        }
        let checks: [(&str, bool); 12] = [
            ("destroy_world", self.destroy_world.is_some()),
            ("create_body", self.create_body.is_some()),
            ("destroy_body", self.destroy_body.is_some()),
            ("get_body_pose", self.get_body_pose.is_some()),
            ("set_kinematic_target", self.set_kinematic_target.is_some()),
            ("step", self.step.is_some()),
            ("raycast", self.raycast.is_some()),
            ("sweep_capsule", self.sweep_capsule.is_some()),
            ("move_character", self.move_character.is_some()),
            ("add_heightfield", self.add_heightfield.is_some()),
            ("body_count", self.body_count.is_some()),
            ("live_handle_counts", self.live_handle_counts.is_some()),
        ];
        for (name, present) in checks {
            if !present {
                return Err(EngineError::InvalidArgument(format!(
                    "physics C-ABI vtable missing required slot '{name}'"
                )));
            }
        }
        Ok(())
    }
}
