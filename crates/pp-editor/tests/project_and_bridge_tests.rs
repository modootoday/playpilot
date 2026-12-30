//! Integration tests for disk-backed `StudioProject`, JSON/stdio bridge, and `playpilot` CLI.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use pp_assets::{AssetId, AssetKind, PakWriter};
use pp_base::{EngineError, EngineResult};
use pp_editor::{
    AiStudioCommand, AiStudioCommandBatch, AiStudioSession, DEFAULT_ENTRY_SCENE,
    DEFAULT_STARTER_SCRIPT, PROJECT_MANIFEST_FILENAME, ProjectManifest, ProjectRunConfig,
    ProjectRuntime, STUDIO_BRIDGE_VERSION, StudioBridgeRequest, StudioBridgeResponse,
    StudioPlaytestConfig, StudioProject, StudioScriptAttachment, dispatch_bridge_json,
    dispatch_bridge_request, validate_project_relative_path,
};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> EngineResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "playpilot_editor_test_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path)
            .map_err(|err| EngineError::Io(format!("failed to create temp dir: {err}")))?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn project_scaffold_open_save_and_script_sync_roundtrip() -> EngineResult<()> {
    let temp = TempDirGuard::new("roundtrip")?;
    let project_dir = temp.path.join("my_game");

    let mut project = StudioProject::scaffold(&project_dir, "my-game", "My External Game")?;
    assert!(project_dir.join(PROJECT_MANIFEST_FILENAME).is_file());
    assert!(project_dir.join(DEFAULT_ENTRY_SCENE).is_file());
    assert!(project_dir.join(DEFAULT_STARTER_SCRIPT).is_file());
    assert!(project_dir.join("assets").is_dir());

    let batch = AiStudioCommandBatch::new(
        "spawn_player_and_ai",
        vec![
            AiStudioCommand::SpawnEntity {
                id: 2,
                name: "Player".to_owned(),
                parent_id: Some(1),
                position: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: [1.0, 1.0, 1.0],
            },
            AiStudioCommand::AttachScript {
                entity_id: 2,
                script: StudioScriptAttachment {
                    script_id: "scripts/player.luau".to_owned(),
                    source: "--!strict\nfunction on_tick(dt: number): number return dt end\n"
                        .to_owned(),
                    enabled: true,
                },
            },
        ],
    );
    let receipt = project.execute_batch_and_save(&batch)?;
    assert_eq!(receipt.commands_applied, 2);
    assert!(project_dir.join("scripts/player.luau").is_file());

    // Simulate an external editor modifying the Luau file directly on disk.
    let updated_lua = "--!strict\n-- updated externally\nreturn 42\n";
    fs::write(project_dir.join("scripts/player.luau"), updated_lua)
        .map_err(|err| EngineError::Io(err.to_string()))?;

    let reopened = StudioProject::open(&project_dir)?;
    assert_eq!(reopened.session().document().blueprint.entities.len(), 2);
    assert!(
        reopened
            .session()
            .document()
            .manifest
            .scripts
            .iter()
            .any(|s| s == "scripts/player.luau")
    );
    let scripts = reopened
        .session()
        .document()
        .scripts
        .get(&2)
        .ok_or_else(|| EngineError::NotFound("missing player scripts".to_owned()))?;
    assert_eq!(scripts[0].source, updated_lua);
    Ok(())
}

#[test]
fn project_rejects_path_traversal_and_duplicate_scaffold() -> EngineResult<()> {
    for bad in [
        "",
        "/",
        "\\windows\\system32",
        "../escape.json",
        "scenes/../../escape.json",
        "./scenes/main.json",
        "scenes//main.json",
    ] {
        assert!(
            validate_project_relative_path(bad).is_err(),
            "expected '{bad}' to be rejected"
        );
    }
    assert_eq!(
        validate_project_relative_path("scripts/ai/enemy.luau")?,
        PathBuf::from("scripts").join("ai").join("enemy.luau")
    );

    let temp = TempDirGuard::new("dup")?;
    let project_dir = temp.path.join("game");
    let _ = StudioProject::scaffold(&project_dir, "dup-game", "Dup Game")?;
    assert!(StudioProject::scaffold(&project_dir, "dup-game", "Dup Game").is_err());
    Ok(())
}

#[test]
fn studio_bridge_handles_all_requests_and_atomic_rollback() -> EngineResult<()> {
    let manifest = ProjectManifest::new("bridge-test", "Bridge Test", "scenes/main.studio.json");
    let mut session = AiStudioSession::new(manifest)?;

    let schemas = dispatch_bridge_request(&mut session, StudioBridgeRequest::GetSchemas);
    assert!(schemas.ok);
    assert_eq!(schemas.version, STUDIO_BRIDGE_VERSION);

    let bad_json = dispatch_bridge_json(&mut session, "{not valid json");
    assert!(!bad_json.ok);
    assert!(bad_json.error.is_some());

    let spawn_json = r#"{
      "method": "execute_batch",
      "batch": {
        "version": 1,
        "label": "spawn_two",
        "commands": [
          {
            "op": "spawn_entity",
            "id": 1,
            "name": "Root",
            "parent_id": null,
            "position": [0.0, 0.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0]
          },
          {
            "op": "spawn_entity",
            "id": 2,
            "name": "Child",
            "parent_id": 1,
            "position": [0.0, 1.0, 0.0],
            "rotation": [0.0, 0.0, 0.0, 1.0],
            "scale": [1.0, 1.0, 1.0]
          }
        ]
      }
    }"#;
    let spawn_resp = dispatch_bridge_json(&mut session, spawn_json);
    assert!(spawn_resp.ok);
    assert_eq!(session.document().blueprint.entities.len(), 2);

    // Reject despawning parent with active child -> document unchanged.
    let bad_del = dispatch_bridge_request(
        &mut session,
        StudioBridgeRequest::ExecuteBatch {
            batch: AiStudioCommandBatch::new(
                "bad_delete",
                vec![AiStudioCommand::DespawnEntity { id: 1 }],
            ),
        },
    );
    assert!(!bad_del.ok);
    assert_eq!(session.document().blueprint.entities.len(), 2);

    let inspect = dispatch_bridge_request(&mut session, StudioBridgeRequest::Inspect);
    assert!(inspect.ok);
    let undo = dispatch_bridge_request(&mut session, StudioBridgeRequest::Undo);
    assert!(undo.ok);
    assert!(session.document().blueprint.entities.is_empty());

    let redo = dispatch_bridge_request(&mut session, StudioBridgeRequest::Redo);
    assert!(redo.ok);
    assert_eq!(session.document().blueprint.entities.len(), 2);

    let playtest = dispatch_bridge_request(
        &mut session,
        StudioBridgeRequest::RunPlaytest {
            config: StudioPlaytestConfig {
                seed: 7,
                ticks: 30,
                target_fps: 60.0,
            },
        },
    );
    assert!(playtest.ok);

    let export = dispatch_bridge_request(&mut session, StudioBridgeRequest::ExportBlueprint);
    assert!(export.ok);
    Ok(())
}

#[test]
fn playpilot_cli_end_to_end_new_apply_playtest_and_stdio() -> EngineResult<()> {
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let temp = TempDirGuard::new("cli")?;
    let project_dir = temp.path.join("cli_game");
    let batch_path = temp.path.join("batch.json");

    let new_out = Command::new(bin)
        .args([
            "new",
            &project_dir.to_string_lossy(),
            "--id",
            "cli-game",
            "--name",
            "CLI Game",
        ])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(
        new_out.status.success(),
        "new failed: {}",
        String::from_utf8_lossy(&new_out.stderr)
    );

    let batch_json = r#"{
      "version": 1,
      "label": "add_beacon",
      "commands": [
        {
          "op": "spawn_entity",
          "id": 2,
          "name": "Beacon",
          "parent_id": 1,
          "position": [2.0, 0.0, 3.0],
          "rotation": [0.0, 0.0, 0.0, 1.0],
          "scale": [1.0, 1.0, 1.0]
        }
      ]
    }"#;
    fs::write(&batch_path, batch_json).map_err(|err| EngineError::Io(err.to_string()))?;

    let apply_out = Command::new(bin)
        .args([
            "apply",
            &project_dir.to_string_lossy(),
            &batch_path.to_string_lossy(),
        ])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(
        apply_out.status.success(),
        "apply failed: {}",
        String::from_utf8_lossy(&apply_out.stderr)
    );

    let playtest_out = Command::new(bin)
        .args([
            "playtest",
            &project_dir.to_string_lossy(),
            "--seed",
            "99",
            "--ticks",
            "30",
        ])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(
        playtest_out.status.success(),
        "playtest failed: {}",
        String::from_utf8_lossy(&playtest_out.stderr)
    );
    let playtest_val: serde_json::Value = serde_json::from_slice(&playtest_out.stdout)
        .map_err(|err| EngineError::CorruptData(err.to_string()))?;
    assert_eq!(playtest_val["passed"], true);
    assert_eq!(playtest_val["balance"]["entity_count"], 2);

    // Exercise newline-delimited studio-stdio session (spawn + persist + inspect).
    let mut child = Command::new(bin)
        .args(["studio-stdio", &project_dir.to_string_lossy()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| EngineError::Internal("missing child stdin".to_owned()))?;
        writeln!(
            stdin,
            "{{\"method\":\"execute_batch\",\"batch\":{{\"version\":1,\"label\":\"stdio_spawn\",\"commands\":[{{\"op\":\"spawn_entity\",\"id\":3,\"name\":\"Lamp\",\"parent_id\":1,\"position\":[4.0,1.0,0.0],\"rotation\":[0.0,0.0,0.0,1.0],\"scale\":[1.0,1.0,1.0]}}]}}}}"
        )
        .map_err(|err| EngineError::Io(err.to_string()))?;
        writeln!(stdin, "{{\"method\":\"inspect\"}}")
            .map_err(|err| EngineError::Io(err.to_string()))?;
    }
    let stdio_out = child
        .wait_with_output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(stdio_out.status.success());
    let stdout_text = String::from_utf8_lossy(&stdio_out.stdout);
    let lines: Vec<&str> = stdout_text.lines().collect();
    assert_eq!(lines.len(), 2);
    let resp0: StudioBridgeResponse =
        serde_json::from_str(lines[0]).map_err(|err| EngineError::CorruptData(err.to_string()))?;
    assert!(resp0.ok);

    let reopened = StudioProject::open(&project_dir)?;
    assert_eq!(reopened.session().document().blueprint.entities.len(), 3);
    Ok(())
}

#[test]
fn project_stage_and_runtime_run_executes_real_luau_from_dir_and_pppak() -> EngineResult<()> {
    let temp = TempDirGuard::new("runtime")?;
    let project_dir = temp.path.join("ext_game");
    let staging_dir = temp.path.join("staging");
    let pak_path = temp.path.join("ext_game.pppak");

    let project = StudioProject::scaffold(&project_dir, "ext-game", "External Game")?;
    let cfg = ProjectRunConfig { ticks: 30 };

    let dir_a = ProjectRuntime::run_project_dir(&project_dir, &cfg)?;
    let dir_b = ProjectRuntime::run_project_dir(&project_dir, &cfg)?;
    assert!(dir_a.passed);
    assert_eq!(dir_a.source_kind, "project_dir");
    assert_eq!(dir_a.ticks_executed, 30);
    assert_eq!(dir_a.entities_spawned, 1);
    assert_eq!(dir_a.scripts_loaded, 1);
    assert_eq!(dir_a.active_scripts, 1);
    assert_eq!(dir_a.quarantined_scripts, 0);
    assert_eq!(dir_a.state_digest, dir_b.state_digest);

    let staged = project.stage_for_cook(&staging_dir)?;
    assert_eq!(staged.blueprint_entities, 1);
    assert_eq!(staged.scripts_written, 1);
    assert!(staging_dir.join("scene.blueprint.json").is_file());
    assert!(staging_dir.join("scripts/main.luau").is_file());

    // Reject staging inside project root.
    assert!(
        project
            .stage_for_cook(project_dir.join("nested_stage"))
            .is_err()
    );

    // Pack the staged blueprint + script into a real `.pppak` bundle.
    let mut writer = PakWriter::new();
    let bp_bytes = fs::read(staging_dir.join("scene.blueprint.json"))
        .map_err(|err| EngineError::Io(err.to_string()))?;
    let script_bytes = fs::read(staging_dir.join("scripts/main.luau"))
        .map_err(|err| EngineError::Io(err.to_string()))?;
    writer.add_entry(
        AssetId::from_path("scene.blueprint.json"),
        AssetKind::Scene,
        "scene.blueprint.json",
        bp_bytes,
    )?;
    writer.add_entry(
        AssetId::from_path("scripts/main.luau"),
        AssetKind::Script,
        "scripts/main.luau",
        script_bytes,
    )?;
    let pak_bytes = writer.finish()?;
    fs::write(&pak_path, pak_bytes).map_err(|err| EngineError::Io(err.to_string()))?;

    let pak_run = ProjectRuntime::run_pak_file(&pak_path, &cfg)?;
    assert!(pak_run.passed);
    assert_eq!(pak_run.source_kind, "pppak");
    assert_eq!(pak_run.pak_entries, 2);
    assert_eq!(pak_run.state_digest, dir_a.state_digest);

    // Exercise `playpilot run` CLI against both project dir and `.pppak`.
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let cli_dir = Command::new(bin)
        .args(["run", &project_dir.to_string_lossy(), "--ticks", "30"])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(
        cli_dir.status.success(),
        "playpilot run dir failed: {}",
        String::from_utf8_lossy(&cli_dir.stderr)
    );
    let cli_pak = Command::new(bin)
        .args(["run", &pak_path.to_string_lossy(), "--ticks", "30"])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(
        cli_pak.status.success(),
        "playpilot run pppak failed: {}",
        String::from_utf8_lossy(&cli_pak.stderr)
    );
    let cli_pak_json: serde_json::Value = serde_json::from_slice(&cli_pak.stdout)
        .map_err(|err| EngineError::CorruptData(err.to_string()))?;
    assert_eq!(cli_pak_json["passed"], true);
    assert_eq!(cli_pak_json["state_digest"], dir_a.state_digest);
    Ok(())
}
