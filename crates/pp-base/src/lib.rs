//! Foundational math, handles, arenas, deterministic RNG, hashing, and
//! diagnostics for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod arena;
pub mod diag;
pub mod error;
pub mod handle;
pub mod hash;
pub mod math;
pub mod rng;

pub use arena::{FrameArena, Pool};
pub use diag::{
    CrashEntry, CrashRingBuffer, FrameStats, NoopProfiler, ProfilerSink, ProfilerSpan, Severity,
};
pub use error::{EngineError, EngineResult};
pub use handle::{Handle, SlotMap};
pub use hash::{fnv1a_32, fnv1a_64};
pub use math::{
    DMat4, DQuat, DVec3, Mat4, Quat, Vec2, Vec3, Vec4, WorldTransform, WorldVec3,
    to_camera_relative,
};
pub use rng::{RngSnapshot, SeededRng};

/// Engine name identifier.
pub const ENGINE_NAME: &str = "PlayPilot";

/// Semantic version string read from Cargo metadata.
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_metadata_is_valid() {
        assert_eq!(ENGINE_NAME, "PlayPilot");
        assert!(!ENGINE_VERSION.is_empty());
    }
}
