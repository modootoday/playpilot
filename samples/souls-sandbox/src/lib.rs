//! PlayPilot AAA Souls vertical slice sandbox.

#![forbid(unsafe_code)]

pub mod camera;
pub mod combat;
#[cfg(any(feature = "native-demo", feature = "web-demo"))]
pub mod game;
#[cfg(feature = "headless-cook")]
pub mod sim;

pub use camera::{CameraFrameOutput, LockOnTarget, SoulsCameraRig};
pub use combat::{
    AttackMoveDef, CombatAction, CombatHitOutcome, EquipLoadTier, FighterState, resolve_weapon_arc,
};
#[cfg(feature = "headless-cook")]
pub use sim::{
    SANDBOX_DT, SANDBOX_TICK_COUNT, SandboxReport, run_headless_sandbox,
    run_playtest_telemetry_harness,
};
