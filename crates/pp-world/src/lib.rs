//! Open-world streaming, floating origin management, procedural terrain with
//! sculpting undo/redo, foliage scatter and interaction, persistent world state,
//! checksummed save slots, and asynchronous player trace primitives.

#![forbid(unsafe_code)]

pub mod baked_world;
pub mod biome;
pub mod cdlod;
pub mod cell_grid;
pub mod corridor_grade;
pub mod corridor_plan;
pub mod corridor_surface;
pub mod coverage;
pub mod foliage;
pub mod geo_clipmap;
pub mod net_trace;
pub mod polyline;
pub mod road_network;
pub mod state;
pub mod streaming;
pub mod terrain;
pub mod terrain_ops;

pub use baked_world::{
    BAKED_WORLD_VERSION, BakedTerrain, BakedWorld, BakedWorldChunk, BakedWorldLoader,
    LoadedTerrainView, ResidentTerrain, WorldLoadReport,
};
pub use biome::normalize_squared_weights;
pub use cell_grid::{BoundedCellWriter, CellGridStreamer, CellWindow, FiniteCellGrid};
pub use corridor_grade::{CorridorGradeRequest, CorridorGradeResult, grade_heightfield_corridor};
pub use corridor_plan::{CorridorPlanRequest, CorridorPlanResult, plan_heightfield_corridor};
pub use corridor_surface::{
    CorridorEdgeSlope, CorridorFaceSlope, CorridorSurfaceAudit, CorridorSurfaceAuditRequest,
    audit_heightfield_corridor_surface,
};
pub use coverage::{CoverageReadiness, CoverageTier};
pub use foliage::{FoliageInstance, FoliageSystem, PaintPatchConfig, ScatterConfig};
pub use geo_clipmap::{
    AnalyticalHeightField, GeoClipmap, GeoClipmapConfig, GeoClipmapRing, GeoClipmapVertex,
    build_geo_clipmap_ring,
};
pub use net_trace::{
    AsyncTraceHub, BLOODSTAIN_MAX_FRAMES, BLOODSTAIN_SAMPLE_HZ, BLOODSTAIN_WINDOW_SECS,
    BloodstainFrame, BloodstainPlayer, BloodstainRecorder, BloodstainTrace, EntitySnapshot,
    FLOOR_MESSAGE_TEMPLATES, FLOOR_MESSAGE_WORDS, FloorMessage, NearestInteractable, SnapshotFrame,
    SnapshotInterpolator, StateDelta, apply_delta, diff_state, format_message, lerp_angle_shortest,
    wrap_angle_pi,
};
pub use polyline::{PlanarAabb, PolylineField, PolylineHit};
pub use state::{
    CURRENT_SAVE_SCHEMA_VERSION, FogGate, GraceSite, MemorySaveStorage, MigrationFn, RestOutcome,
    SaveEnvelope, SaveManager, SaveSlotId, SaveSlotMeta, SaveStorage, WorldStateManager,
};
pub use streaming::{
    ChunkCoord, ChunkState, FloatingOrigin, StreamTransitions, WorldStreamer, snap_xz_origin,
};
pub use terrain::{BiomeWeights, HeightmapTerrain, TerrainBrush, TerrainBrushMode, TerrainConfig};
