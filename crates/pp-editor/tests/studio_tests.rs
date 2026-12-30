//! Integration tests for the AI-Native Studio blueprint schemas, transactional
//! command bus, atomic rollback, undo/redo, ECS sync, and headless playtests.

#![forbid(unsafe_code)]

use pp_base::EngineResult;
use pp_ecs::World;
use pp_editor::{
    AI_STUDIO_COMMAND_JSON_SCHEMA, AiStudioCommand, AiStudioCommandBatch, AiStudioSession,
    PROJECT_MANIFEST_JSON_SCHEMA, PROJECT_MANIFEST_VERSION, ProjectManifest,
    STUDIO_DOCUMENT_VERSION, StudioDocument, StudioLightingSpec, StudioMaterialSpec,
    StudioPlaytestConfig, StudioPlaytestReport, StudioScriptAttachment,
};

fn sample_manifest() -> ProjectManifest {
    ProjectManifest::new("souls-arena", "Souls Arena Prototype", "scenes/arena.json")
}

#[test]
fn project_manifest_and_embedded_schemas_validate() -> EngineResult<()> {
    let manifest_schema: serde_json::Value = serde_json::from_str(PROJECT_MANIFEST_JSON_SCHEMA)
        .map_err(|err| pp_base::EngineError::CorruptData(err.to_string()))?;
    assert_eq!(manifest_schema["title"], "PlayPilot ProjectManifest");

    let command_schema: serde_json::Value = serde_json::from_str(AI_STUDIO_COMMAND_JSON_SCHEMA)
        .map_err(|err| pp_base::EngineError::CorruptData(err.to_string()))?;
    assert_eq!(command_schema["title"], "PlayPilot AiStudioCommandBatch");

    let manifest = sample_manifest();
    assert_eq!(manifest.schema_version, PROJECT_MANIFEST_VERSION);
    let json = manifest.serialize()?;
    let decoded = ProjectManifest::deserialize(&json)?;
    assert_eq!(decoded, manifest);

    let mut bad_slug = manifest.clone();
    bad_slug.project_id = "Invalid Slug!".to_owned();
    assert!(bad_slug.validate().is_err());

    let mut bad_fps = manifest.clone();
    bad_fps.target_fps = 10;
    assert!(bad_fps.validate().is_err());

    let mut bad_tick = manifest;
    bad_tick.fixed_tick_hz = 500;
    assert!(bad_tick.validate().is_err());

    Ok(())
}

#[test]
fn command_batch_executes_from_json_with_all_ops() -> EngineResult<()> {
    let batch_json = r#"{
      "version": 1,
      "label": "build_arena",
      "commands": [
        {
          "op": "spawn_entity",
          "id": 1,
          "name": "Player",
          "parent_id": null,
          "position": [0.0, 0.0, 0.0],
          "rotation": [0.0, 0.0, 0.0, 1.0],
          "scale": [1.0, 1.0, 1.0]
        },
        {
          "op": "spawn_entity",
          "id": 2,
          "name": "Sword",
          "parent_id": 1,
          "position": [0.6, 1.0, 0.2],
          "rotation": [0.0, 0.0, 0.0, 1.0],
          "scale": [1.0, 1.0, 1.0]
        },
        {
          "op": "spawn_entity",
          "id": 3,
          "name": "Boss",
          "parent_id": null,
          "position": [0.0, 0.0, 14.0],
          "rotation": [0.0, 1.0, 0.0, 0.0],
          "scale": [2.0, 2.0, 2.0]
        },
        {
          "op": "set_transform",
          "id": 3,
          "position": [0.0, 0.0, 12.0],
          "rotation": [0.0, 1.0, 0.0, 0.0],
          "scale": [2.0, 2.0, 2.0]
        },
        {
          "op": "set_material",
          "entity_id": 3,
          "material": {
            "base_color": [0.25, 0.12, 0.1, 1.0],
            "metallic": 0.7,
            "roughness": 0.35,
            "emissive": [0.8, 0.2, 0.05],
            "shader_id": "shaders/souls_boss.wgsl"
          }
        },
        {
          "op": "set_lighting",
          "lighting": {
            "sun_direction": [-0.3, -0.9, -0.2],
            "sun_color": [1.0, 0.85, 0.7],
            "sun_intensity": 4.2,
            "ambient_intensity": 0.18,
            "fog_density": 0.006,
            "exposure": 1.15
          }
        },
        {
          "op": "attach_script",
          "entity_id": 3,
          "script": {
            "script_id": "scripts/boss_ai.luau",
            "source": "return { phase = 1 }",
            "enabled": true
          }
        },
        {
          "op": "run_playtest",
          "config": {
            "seed": 42,
            "ticks": 60,
            "target_fps": 60.0
          }
        }
      ]
    }"#;

    let batch = AiStudioCommandBatch::from_json(batch_json)?;
    assert_eq!(batch.version, STUDIO_DOCUMENT_VERSION);

    let mut session = AiStudioSession::new(sample_manifest())?;
    let receipt = session.execute_batch(&batch)?;
    assert_eq!(receipt.commands_applied, 8);
    assert_eq!(receipt.undo_depth, 1);
    assert_eq!(session.document().blueprint.entities.len(), 3);
    assert_eq!(session.document().materials.len(), 1);
    assert_eq!(session.document().scripts.len(), 1);

    let report = receipt
        .playtest_report
        .ok_or_else(|| pp_base::EngineError::Internal("missing playtest report".to_owned()))?;
    assert!(report.passed);
    assert_eq!(report.balance.entity_count, 3);
    assert_eq!(report.balance.script_count, 1);
    assert_eq!(report.balance.enabled_script_count, 1);
    assert_eq!(report.balance.material_count, 1);
    assert!(report.balance.has_lighting_override);
    assert_eq!(report.collision.overlap_pairs, 0);
    assert_eq!(report.collision.out_of_bounds_entities, 0);
    assert_eq!(report.perf.ticks_executed, 60);

    // Detach script in a follow-up batch.
    let detach_batch = AiStudioCommandBatch::new(
        "detach_boss_ai",
        vec![AiStudioCommand::DetachScript {
            entity_id: 3,
            script_id: "scripts/boss_ai.luau".to_owned(),
        }],
    );
    let _ = session.execute_batch(&detach_batch)?;
    assert!(session.document().scripts.is_empty());
    assert_eq!(session.undo_len(), 2);

    // Undo restores the attached script; redo removes it again.
    assert_eq!(session.undo().as_deref(), Some("detach_boss_ai"));
    assert_eq!(session.document().scripts.len(), 1);
    assert_eq!(session.redo().as_deref(), Some("detach_boss_ai"));
    assert!(session.document().scripts.is_empty());

    Ok(())
}

#[test]
fn atomic_rollback_preserves_document_and_history_on_error() -> EngineResult<()> {
    let mut session = AiStudioSession::new(sample_manifest())?;
    let _ = session.execute_command(AiStudioCommand::SpawnEntity {
        id: 1,
        name: "Parent".to_owned(),
        parent_id: None,
        position: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    })?;
    let _ = session.execute_command(AiStudioCommand::SpawnEntity {
        id: 2,
        name: "Child".to_owned(),
        parent_id: Some(1),
        position: [0.0, 1.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
    })?;

    let snapshot = session.document().clone();
    let undo_before = session.undo_len();
    let redo_before = session.redo_len();

    // Reject batch that mutates lighting and then tries to despawn a parent with a live child.
    let bad_parent_despawn = AiStudioCommandBatch::new(
        "bad_parent_despawn",
        vec![
            AiStudioCommand::SetLighting {
                lighting: StudioLightingSpec {
                    exposure: 2.5,
                    ..StudioLightingSpec::default()
                },
            },
            AiStudioCommand::DespawnEntity { id: 1 },
        ],
    );
    assert!(session.execute_batch(&bad_parent_despawn).is_err());
    assert_eq!(session.document(), &snapshot);
    assert_eq!(session.undo_len(), undo_before);
    assert_eq!(session.redo_len(), redo_before);

    // Reject batch that adds a valid entity and fails on an invalid material at the end.
    let bad_material_tail = AiStudioCommandBatch::new(
        "bad_material_tail",
        vec![
            AiStudioCommand::SpawnEntity {
                id: 9,
                name: "Transient".to_owned(),
                parent_id: None,
                position: [5.0, 0.0, 5.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            AiStudioCommand::SetMaterial {
                entity_id: 9,
                material: StudioMaterialSpec {
                    roughness: 1.5,
                    ..StudioMaterialSpec::default()
                },
            },
        ],
    );
    assert!(session.execute_batch(&bad_material_tail).is_err());
    assert_eq!(session.document(), &snapshot);
    assert_eq!(session.undo_len(), undo_before);
    assert_eq!(session.redo_len(), redo_before);

    Ok(())
}

#[test]
fn document_roundtrip_ecs_sync_and_playtest_diagnostics() -> EngineResult<()> {
    let mut session = AiStudioSession::new(sample_manifest())?;

    // Empty scene emits warning and stays deterministic.
    let empty_cfg = StudioPlaytestConfig {
        seed: 7,
        ticks: 30,
        target_fps: 60.0,
    };
    let empty_a = session.run_headless_playtest(&empty_cfg)?;
    let empty_b = session.run_headless_playtest(&empty_cfg)?;
    assert_eq!(empty_a.state_digest, empty_b.state_digest);
    assert!(
        empty_a
            .balance
            .warnings
            .iter()
            .any(|w| w.contains("no entities"))
    );

    // Spawn two overlapping entities and attach a disabled script.
    let batch = AiStudioCommandBatch::new(
        "overlap_setup",
        vec![
            AiStudioCommand::SpawnEntity {
                id: 10,
                name: "Alpha".to_owned(),
                parent_id: None,
                position: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [2.0, 2.0, 2.0],
            },
            AiStudioCommand::SpawnEntity {
                id: 11,
                name: "Beta".to_owned(),
                parent_id: None,
                position: [0.5, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [2.0, 2.0, 2.0],
            },
            AiStudioCommand::AttachScript {
                entity_id: 10,
                script: StudioScriptAttachment {
                    script_id: "scripts/disabled.luau".to_owned(),
                    source: "return 1".to_owned(),
                    enabled: false,
                },
            },
        ],
    );
    let _ = session.execute_batch(&batch)?;

    // StudioDocument JSON round-trip preserves everything.
    let doc_json = session.document().to_json()?;
    let restored_doc = StudioDocument::from_json(&doc_json)?;
    assert_eq!(&restored_doc, session.document());

    // ECS sync spawns every blueprint entity.
    let mut world = World::new();
    let id_map = session.sync_to_ecs(&mut world)?;
    assert_eq!(id_map.len(), 2);
    assert_eq!(world.len(), 2);

    // Overlap and disabled-script warnings are surfaced and report JSON round-trips.
    let report = session.run_headless_playtest(&empty_cfg)?;
    assert_eq!(report.collision.overlap_pairs, 1);
    assert!(report.collision.max_penetration > 1.4);
    assert!(
        report
            .balance
            .warnings
            .iter()
            .any(|w| w.contains("overlapping"))
    );
    assert!(
        report
            .balance
            .warnings
            .iter()
            .any(|w| w.contains("disabled"))
    );

    let report_json = report.to_json()?;
    let decoded_report = StudioPlaytestReport::from_json(&report_json)?;
    assert_eq!(decoded_report.schema_version, report.schema_version);
    assert_eq!(decoded_report.passed, report.passed);
    assert_eq!(decoded_report.state_digest, report.state_digest);
    assert_eq!(decoded_report.balance, report.balance);
    assert_eq!(
        decoded_report.collision.overlap_pairs,
        report.collision.overlap_pairs
    );
    assert_eq!(
        decoded_report.collision.out_of_bounds_entities,
        report.collision.out_of_bounds_entities
    );
    assert_eq!(
        decoded_report.collision.rhi_leaks,
        report.collision.rhi_leaks
    );
    assert_eq!(
        decoded_report.perf.ticks_executed,
        report.perf.ticks_executed
    );
    assert_eq!(decoded_report.perf.budget_fps, report.perf.budget_fps);
    assert_eq!(decoded_report.perf.within_budget, report.perf.within_budget);

    let assert_approx = |left: f64, right: f64, label: &str| {
        let tol = 1e-6 * right.abs().max(1.0);
        assert!(
            (left - right).abs() <= tol,
            "{label} mismatch: left={left} right={right} tol={tol}"
        );
    };
    assert_approx(
        decoded_report.collision.max_penetration,
        report.collision.max_penetration,
        "collision.max_penetration",
    );
    assert_approx(
        decoded_report.perf.avg_tick_us,
        report.perf.avg_tick_us,
        "perf.avg_tick_us",
    );
    assert_approx(
        decoded_report.perf.p95_tick_us,
        report.perf.p95_tick_us,
        "perf.p95_tick_us",
    );
    assert_approx(
        decoded_report.perf.max_tick_us,
        report.perf.max_tick_us,
        "perf.max_tick_us",
    );
    assert_approx(
        decoded_report.perf.estimated_fps,
        report.perf.estimated_fps,
        "perf.estimated_fps",
    );

    Ok(())
}
