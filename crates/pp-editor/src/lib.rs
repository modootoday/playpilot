//! Headless native studio editor core for the PlayPilot engine.
//!
//! Provides transform gizmo snapping, bounded undo/redo command history,
//! versioned double-precision scene blueprints, ECS-backed editor session
//! state, engine-owned inspector view models, and opt-in native GPU playback
//! and standalone Studio GUI (`--features native-player`).

#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
mod active_terrain;
pub mod bridge;
#[cfg(feature = "egui-overlay")]
pub mod egui_overlay;
pub mod gizmo;
#[cfg(not(target_arch = "wasm32"))]
pub mod live_session;
pub mod panels;
#[cfg(all(not(target_arch = "wasm32"), feature = "native-player"))]
pub mod player;
#[cfg(not(target_arch = "wasm32"))]
pub mod project;
#[cfg(not(target_arch = "wasm32"))]
pub mod runtime;
pub mod scene;
pub mod studio;
#[cfg(not(target_arch = "wasm32"))]
mod terrain_navigation;

pub use bridge::{
    STUDIO_BRIDGE_VERSION, StudioBridgeRequest, StudioBridgeResponse, dispatch_bridge_json,
    dispatch_bridge_request, request_mutates_document,
};
#[cfg(feature = "egui-overlay")]
pub use egui_overlay::{
    EguiOverlayRenderer, GameHudFrame, StudioPanelActions, StudioPanelState, WorldAtlasHud,
    WorldMapMarker, WorldMarkerKind, WorldTelemetryHud,
};
pub use gizmo::{
    DEFAULT_HISTORY_CAPACITY, GizmoMode, GizmoSnap, TransformCommand, UndoRedoStack,
    ray_aabb_intersect, screen_to_world_ray,
};
#[cfg(not(target_arch = "wasm32"))]
pub use live_session::{
    LiveAudioCue, LiveLightingState, LiveProjectSession, LiveTickOutput, OrbitCamera,
    StaticLodDistance, StaticLodUpdate,
};
pub use panels::{
    DEFAULT_HOT_RELOAD_CAPACITY, DEFAULT_PROFILER_CAPACITY, EditorDockLayout, HotReloadKind,
    HotReloadMonitor, HotReloadStatusEntry, ProfilerHistory, RenderGraphInspector,
    RenderGraphPassView,
};
#[cfg(all(not(target_arch = "wasm32"), feature = "native-player"))]
pub use player::{
    GpuRenderReceipt, GpuStaticLodRenderReceipt, TerrainPreviewLimits, TerrainPreviewReceipt,
    WindowMode, render_project_screenshot, render_project_screenshot_selected_lods,
    render_project_screenshot_with_lod, render_project_screenshot_with_terrain,
    run_windowed_player, run_windowed_player_selected_lods, run_windowed_player_with_lod,
};
pub use pp_base::{DQuat, DVec3, EngineError, EngineResult, FrameStats, Vec3, WorldTransform};
pub use pp_ecs::{EntityId, LocalTransform, Parent, World};
#[cfg(not(target_arch = "wasm32"))]
pub use project::{
    CookStagingReport, DEFAULT_ENTRY_SCENE, DEFAULT_STARTER_SCRIPT, PROJECT_MANIFEST_FILENAME,
    StudioProject, validate_project_relative_path,
};
#[cfg(not(target_arch = "wasm32"))]
pub use runtime::{ProjectRunConfig, ProjectRunReport, ProjectRuntime};
pub use scene::{EditorSession, SCENE_BLUEPRINT_VERSION, SceneBlueprint, SceneEntityEntry};
pub use studio::{
    AI_STUDIO_COMMAND_JSON_SCHEMA, AiStudioBatchReceipt, AiStudioCommand, AiStudioCommandBatch,
    AiStudioSession, DEFAULT_STUDIO_HISTORY_CAPACITY, PROJECT_MANIFEST_JSON_SCHEMA,
    PROJECT_MANIFEST_VERSION, PlaytestBalanceMetrics, PlaytestCollisionMetrics,
    PlaytestPerfMetrics, ProjectManifest, STUDIO_DOCUMENT_VERSION, StudioDocument,
    StudioLightingSpec, StudioMaterialSpec, StudioPlaytestConfig, StudioPlaytestReport,
    StudioScriptAttachment, StudioTransactionHistory,
};
#[cfg(not(target_arch = "wasm32"))]
pub use terrain_navigation::{TerrainRoute, TerrainRouteRequest, query_pak_terrain_route};
