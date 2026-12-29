//! Full 14-crate + `pp-cook` headless AAA Souls vertical slice sandbox.

#![forbid(unsafe_code)]

pub mod camera;
pub mod combat;
#[cfg(feature = "native-demo")]
pub mod game;
pub mod sim;

pub use camera::{CameraFrameOutput, LockOnTarget, SoulsCameraRig};
pub use combat::{
    AttackMoveDef, CombatAction, CombatHitOutcome, EquipLoadTier, FighterState, resolve_weapon_arc,
};
pub use sim::{SANDBOX_DT, SANDBOX_TICK_COUNT, SandboxReport, run_headless_sandbox};
