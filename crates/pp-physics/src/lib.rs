//! Swappable 3D physics backend seam, C-ABI descriptors, deterministic
//! headless simulation world, and optional Rapier3D adapter for PlayPilot.
//!
//! Higher-level crates program exclusively against [`PhysicsBackend`], opaque
//! generational handles, and `#[repr(C)]` descriptors without depending on any
//! concrete third-party physics library types.

#![cfg_attr(not(feature = "c-abi-plugin"), forbid(unsafe_code))]

pub mod abi;
pub mod backend;
pub mod handles;
#[cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
pub mod plugin;
#[cfg(feature = "rapier-backend")]
pub mod rapier_backend;
pub mod world;

pub use abi::{
    BodyKind, CharacterMoveDesc, CharacterMoveResult, ColliderShapeDesc, ColliderShapeKind,
    HeightfieldDesc, PHYSICS_C_ABI_VERSION, PhysicsBackendKind, PhysicsBodyDesc, PhysicsBodyPose,
    PhysicsCAbiVTable, PhysicsHandleCounts, PhysicsLeakReport, PhysicsRawHandle, PhysicsStatus,
    RaycastHit, SweepHit,
};
pub use backend::{
    DEFAULT_GRAVITY, FIXED_STEP_DT, FIXED_STEP_HZ, MAX_SUBSTEPS_PER_CALL, PhysicsBackend,
    SweptWeaponQuery,
};
pub use handles::{
    BodyHandle, BodyMarker, CharacterHandle, CharacterMarker, ColliderHandle, ColliderMarker,
    from_raw_handle, invalid_raw_handle, to_raw_handle,
};
#[cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
pub use plugin::{CAbiPhysicsPlugin, PHYSICS_PLUGIN_CREATE_SYMBOL, PhysicsPluginCreateFn};
#[cfg(feature = "rapier-backend")]
pub use rapier_backend::RapierPhysicsBackend;
pub use world::BuiltinPhysicsWorld;
