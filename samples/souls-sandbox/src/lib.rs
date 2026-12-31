//! PlayPilot AAA Souls vertical slice sandbox.

#![forbid(unsafe_code)]

pub mod camera;
pub mod combat;
#[cfg(any(feature = "native-demo", feature = "web-demo"))]
pub mod game;
pub mod open_world;
#[cfg(feature = "headless-cook")]
pub mod sim;

pub use camera::{CameraFrameOutput, LockOnTarget, SoulsCameraRig};
pub use combat::{
    AttackMoveDef, CombatAction, CombatHitOutcome, EquipLoadTier, FighterState, resolve_weapon_arc,
};
pub use open_world::{
    CLIPMAP_RING_COUNT, GRACE_WAYPOINTS, MACRO_LANDMARKS, RegionId, SeoulScaleWorldField,
    TravelMode, WORLD_AREA_KM2, WORLD_SPAN_M, WorldTourSmokeReport, run_world_tour_smoke,
};
#[cfg(feature = "headless-cook")]
pub use sim::{
    SANDBOX_DT, SANDBOX_TICK_COUNT, SandboxReport, run_headless_sandbox,
    run_playtest_telemetry_harness,
};
