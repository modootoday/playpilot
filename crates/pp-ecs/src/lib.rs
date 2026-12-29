//! Archetype-based, structure-of-arrays (SoA) Entity-Component-System and
//! double-precision (`f64`) transform hierarchy for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod archetype;
pub mod entity;
pub mod hierarchy;
pub mod world;

pub use archetype::{
    Archetype, ArchetypeId, Component, ComponentColumn, ComponentSet, QueryPairMutParts,
    QueryTripleMutParts, Tick, TypedColumn,
};
pub use entity::{EntityId, EntityMarker, EntityMeta};
pub use hierarchy::{GlobalTransform, LocalTransform, Parent, propagate_transforms};
pub use pp_base::{DQuat, DVec3, EngineError, EngineResult, Handle, SlotMap, Vec3, WorldTransform};
pub use world::{CommandBuffer, SpawnToken, World};
