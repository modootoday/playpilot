//! Headless native studio editor core for the PlayPilot engine.
//!
//! Provides transform gizmo snapping, bounded undo/redo command history,
//! versioned double-precision scene blueprints, ECS-backed editor session
//! state, and engine-owned inspector view models suitable for binding to an
//! `egui` front end without requiring GPU or windowing dependencies in CI.

#![forbid(unsafe_code)]

pub mod bridge;
#[cfg(feature = "egui-overlay")]
pub mod egui_overlay;
pub mod gizmo;
pub mod panels;
#[cfg(not(target_arch = "wasm32"))]
pub mod project;
#[cfg(not(target_arch = "wasm32"))]
pub mod runtime;
pub mod scene;
pub mod studio;

pub use bridge::{
    STUDIO_BRIDGE_VERSION, StudioBridgeRequest, StudioBridgeResponse, dispatch_bridge_json,
    dispatch_bridge_request, request_mutates_document,
};
#[cfg(feature = "egui-overlay")]
pub use egui_overlay::{EguiOverlayRenderer, GameHudFrame, StudioPanelActions, StudioPanelState};
pub use gizmo::{
    DEFAULT_HISTORY_CAPACITY, GizmoMode, GizmoSnap, TransformCommand, UndoRedoStack,
    ray_aabb_intersect, screen_to_world_ray,
};
pub use panels::{
    DEFAULT_HOT_RELOAD_CAPACITY, DEFAULT_PROFILER_CAPACITY, EditorDockLayout, HotReloadKind,
    HotReloadMonitor, HotReloadStatusEntry, ProfilerHistory, RenderGraphInspector,
    RenderGraphPassView,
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
