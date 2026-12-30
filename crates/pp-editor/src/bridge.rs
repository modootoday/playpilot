//! Framework-agnostic JSON request/response bridge for the AI-Native Studio session.
//!
//! External AI tools, IDE plugins, and the `playpilot studio-stdio` CLI drive
//! [`AiStudioSession`] over newline-delimited JSON using [`StudioBridgeRequest`]
//! and [`StudioBridgeResponse`].

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::studio::{
    AI_STUDIO_COMMAND_JSON_SCHEMA, AiStudioCommandBatch, AiStudioSession,
    PROJECT_MANIFEST_JSON_SCHEMA, StudioPlaytestConfig,
};

/// Current protocol version emitted by [`StudioBridgeResponse`].
pub const STUDIO_BRIDGE_VERSION: u32 = 1;

/// Validated JSON command envelope accepted by the Studio bridge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case", deny_unknown_fields)]
pub enum StudioBridgeRequest {
    /// Returns the active [`crate::studio::StudioDocument`] and undo/redo depths.
    Inspect,
    /// Applies a transactional command batch with full rollback on error.
    ExecuteBatch {
        /// Ordered command batch to apply atomically.
        batch: AiStudioCommandBatch,
    },
    /// Reverts the most recent committed mutation transaction.
    Undo,
    /// Reapplies the most recently undone mutation transaction.
    Redo,
    /// Executes a deterministic headless playtest against the active document.
    RunPlaytest {
        /// Seed, tick count, and FPS budget configuration.
        config: StudioPlaytestConfig,
    },
    /// Exports the active scene blueprint JSON.
    ExportBlueprint,
    /// Returns embedded JSON Schemas for project manifests and command batches.
    GetSchemas,
}

/// Structured JSON envelope returned by [`dispatch_bridge_request`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StudioBridgeResponse {
    /// Bridge protocol version (always [`STUDIO_BRIDGE_VERSION`]).
    pub version: u32,
    /// `true` when the request succeeded without error.
    pub ok: bool,
    /// Error summary when `ok` is `false`.
    pub error: Option<String>,
    /// Method-specific JSON payload when `ok` is `true`.
    pub payload: Option<Value>,
}

impl StudioBridgeResponse {
    fn success(payload: Value) -> Self {
        Self {
            version: STUDIO_BRIDGE_VERSION,
            ok: true,
            error: None,
            payload: Some(payload),
        }
    }

    fn failure(message: impl Into<String>) -> Self {
        Self {
            version: STUDIO_BRIDGE_VERSION,
            ok: false,
            error: Some(message.into()),
            payload: None,
        }
    }
}

/// Returns `true` when `request` can mutate the active [`crate::studio::StudioDocument`].
#[inline]
pub const fn request_mutates_document(request: &StudioBridgeRequest) -> bool {
    matches!(
        request,
        StudioBridgeRequest::ExecuteBatch { .. }
            | StudioBridgeRequest::Undo
            | StudioBridgeRequest::Redo
    )
}

/// Dispatches a parsed [`StudioBridgeRequest`] against `session`.
pub fn dispatch_bridge_request(
    session: &mut AiStudioSession,
    request: StudioBridgeRequest,
) -> StudioBridgeResponse {
    match request {
        StudioBridgeRequest::Inspect => match serde_json::to_value(session.document()) {
            Ok(document) => StudioBridgeResponse::success(json!({
                "document": document,
                "undo_depth": session.undo_len(),
                "redo_depth": session.redo_len(),
                "last_undo_label": session.history().peek_undo_label(),
            })),
            Err(err) => StudioBridgeResponse::failure(format!("failed to encode document: {err}")),
        },
        StudioBridgeRequest::ExecuteBatch { batch } => match session.execute_batch(&batch) {
            Ok(receipt) => match serde_json::to_value(&receipt) {
                Ok(value) => StudioBridgeResponse::success(value),
                Err(err) => {
                    StudioBridgeResponse::failure(format!("failed to encode receipt: {err}"))
                }
            },
            Err(err) => StudioBridgeResponse::failure(err.to_string()),
        },
        StudioBridgeRequest::Undo => {
            let label = session.undo();
            StudioBridgeResponse::success(json!({
                "undone": label.is_some(),
                "label": label,
                "undo_depth": session.undo_len(),
                "redo_depth": session.redo_len(),
            }))
        }
        StudioBridgeRequest::Redo => {
            let label = session.redo();
            StudioBridgeResponse::success(json!({
                "redone": label.is_some(),
                "label": label,
                "undo_depth": session.undo_len(),
                "redo_depth": session.redo_len(),
            }))
        }
        StudioBridgeRequest::RunPlaytest { config } => {
            match session.run_headless_playtest(&config) {
                Ok(report) => match serde_json::to_value(&report) {
                    Ok(value) => StudioBridgeResponse::success(value),
                    Err(err) => StudioBridgeResponse::failure(format!(
                        "failed to encode playtest report: {err}"
                    )),
                },
                Err(err) => StudioBridgeResponse::failure(err.to_string()),
            }
        }
        StudioBridgeRequest::ExportBlueprint => {
            match serde_json::to_value(&session.document().blueprint) {
                Ok(blueprint) => StudioBridgeResponse::success(blueprint),
                Err(err) => StudioBridgeResponse::failure(format!(
                    "failed to encode scene blueprint: {err}"
                )),
            }
        }
        StudioBridgeRequest::GetSchemas => {
            let manifest_schema: Result<Value, _> =
                serde_json::from_str(PROJECT_MANIFEST_JSON_SCHEMA);
            let command_schema: Result<Value, _> =
                serde_json::from_str(AI_STUDIO_COMMAND_JSON_SCHEMA);
            match (manifest_schema, command_schema) {
                (Ok(manifest), Ok(command_batch)) => StudioBridgeResponse::success(json!({
                    "project_manifest": manifest,
                    "command_batch": command_batch,
                })),
                (Err(err), _) | (_, Err(err)) => StudioBridgeResponse::failure(format!(
                    "failed to decode embedded schema: {err}"
                )),
            }
        }
    }
}

/// Parses a JSON [`StudioBridgeRequest`] string and dispatches it against `session`.
pub fn dispatch_bridge_json(
    session: &mut AiStudioSession,
    input_json: &str,
) -> StudioBridgeResponse {
    match serde_json::from_str::<StudioBridgeRequest>(input_json) {
        Ok(request) => dispatch_bridge_request(session, request),
        Err(err) => StudioBridgeResponse::failure(format!("invalid bridge request JSON: {err}")),
    }
}
