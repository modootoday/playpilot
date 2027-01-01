//! Integration tests for disk-backed `StudioProject`, JSON/stdio bridge, and `playpilot` CLI.

#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use pp_assets::{
    AssetId, AssetKind, MaterialAssetChunk, MeshAssetBinding, MeshAssetChunk, MeshVertex,
    NodeWorldTransform, PakWriter, SceneAssetBindings, SceneNodeBinding, TextureAssetChunk,
    TexturePixelFormat, encode_heightfield, encode_material, encode_mesh, encode_scene_bindings,
    encode_scene_bindings_with_transforms, encode_texture,
};
use pp_base::{DVec3, EngineError, EngineResult, WorldTransform};
use pp_editor::{
    AiStudioCommand, AiStudioCommandBatch, AiStudioSession, DEFAULT_ENTRY_SCENE,
    DEFAULT_STARTER_SCRIPT, PROJECT_MANIFEST_FILENAME, ProjectManifest, ProjectRunConfig,
    ProjectRuntime, STUDIO_BRIDGE_VERSION, SceneBlueprint, SceneEntityEntry, StudioBridgeRequest,
    StudioBridgeResponse, StudioPlaytestConfig, StudioProject, StudioScriptAttachment,
    dispatch_bridge_json, dispatch_bridge_request, validate_project_relative_path,
};
use pp_world::{BAKED_WORLD_VERSION, BakedTerrain, BakedWorld, BakedWorldChunk};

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
    let cfg = ProjectRunConfig {
        ticks: 30,
        ..ProjectRunConfig::default()
    };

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

#[test]
fn project_runtime_full_engine_loop_streams_world_raycasts_audio_and_cooked_scene()
-> EngineResult<()> {
    let temp = TempDirGuard::new("full_engine_loop")?;
    let pak_path = temp.path.join("wave3_full.pppak");

    // 1. Blueprint with a target entity sitting in front of the raycast origin.
    let mut blueprint = SceneBlueprint::new("wave3-full");
    blueprint.entities.push(SceneEntityEntry::from_transform(
        1,
        "TargetProp",
        WorldTransform::from_position(DVec3::new(0.0, 1.0, 0.0)),
    ));
    let bp_json = blueprint.serialize()?;

    // 2. Typed Luau gameplay script exercising raycast, audio, anim, flags, and camera APIs.
    let script_src = r#"--!strict
local fired: boolean = false

function on_tick(_dt: number): ()
    if fired then
        return
    end
    fired = true
    local hit = host.raycast(0.0, 1.0, 5.0, 0.0, 0.0, -1.0, 20.0)
    if hit ~= nil then
        host.set_flag("wave3_ready", true)
    end
    host.play_audio("step", 0.8, 1.0)
    host.play_audio_3d("torch", 1.0, 1.0, 0.0, 0.7, 1.0)
    host.trigger_anim(0, 0, "idle", 0.1)
    host.camera_set_fov(72.0)
    host.camera_focus(0.0, 1.0, 0.0, 0.2)
end
"#;

    // 3. Cooked mesh, texture, material, and .ppbindings entry.
    let mesh_id = AssetId::from_path("meshes/prop.ppmesh");
    let tex_id = AssetId::from_path("textures/prop_albedo.pptex");
    let mat_id = AssetId::from_path("materials/prop.ppmat");
    let bind_id = AssetId::from_path("scenes/prop.ppbindings");
    let hf_id = AssetId::from_path("terrain/chunk_0_0.ppfh");
    let world_id = AssetId::from_path("worlds/main.ppworld");

    let mesh_bytes = encode_mesh(&MeshAssetChunk {
        name: "prop".to_owned(),
        vertices: vec![
            MeshVertex {
                pos: [0.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                ..MeshVertex::default()
            },
            MeshVertex {
                pos: [1.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                ..MeshVertex::default()
            },
            MeshVertex {
                pos: [0.0, 1.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                ..MeshVertex::default()
            },
        ],
        indices: vec![0, 1, 2],
        material_index: 0,
        bounds_center: [0.3, 0.3, 0.0],
        bounds_radius: 1.0,
        skinned: false,
    })?;
    let tex_bytes = encode_texture(&TextureAssetChunk {
        width: 1,
        height: 1,
        format: TexturePixelFormat::Rgba8UnormSrgb,
        mips: vec![vec![200, 180, 160, 255]],
    })?;
    let mat_bytes = encode_material(&MaterialAssetChunk {
        albedo: Some(tex_id),
        ..MaterialAssetChunk::default()
    })?;
    let bind_bytes = encode_scene_bindings(&SceneAssetBindings {
        meshes: vec![MeshAssetBinding {
            mesh: mesh_id,
            material: mat_id,
            lods: Vec::new(),
        }],
        nodes: vec![SceneNodeBinding {
            node_index: 0,
            meshes: vec![mesh_id],
            skeleton: None,
        }],
        skeletons: Vec::new(),
        animations: Vec::new(),
    })?;

    // 4. Baked 5x5 heightfield (4 * 16.0 == 64.0 cell size) + .ppworld table.
    let hf_bytes = encode_heightfield(5, 5, &[0.0; 25])?;
    let baked_world = BakedWorld {
        version: BAKED_WORLD_VERSION,
        cell_size: 64.0,
        chunks: vec![BakedWorldChunk {
            coord: [0, 0],
            terrain: Some(BakedTerrain {
                heightfield: hf_id,
                sample_spacing: 16.0,
            }),
            visual_assets: vec![mesh_id],
            active_assets: Vec::new(),
        }],
    };
    let world_json = serde_json::to_vec(&baked_world)
        .map_err(|err| EngineError::Internal(format!("serialize baked world: {err}")))?;

    let mut writer = PakWriter::new();
    writer.add_entry(
        AssetId::from_path("scene.blueprint.json"),
        AssetKind::Scene,
        "scene.blueprint.json",
        bp_json.into_bytes(),
    )?;
    writer.add_entry(
        AssetId::from_path("scripts/gameplay.luau"),
        AssetKind::Script,
        "scripts/gameplay.luau",
        script_src.as_bytes().to_vec(),
    )?;
    writer.add_entry(mesh_id, AssetKind::Mesh, "meshes/prop.ppmesh", mesh_bytes)?;
    writer.add_entry(
        tex_id,
        AssetKind::Texture,
        "textures/prop_albedo.pptex",
        tex_bytes,
    )?;
    writer.add_entry(
        mat_id,
        AssetKind::Material,
        "materials/prop.ppmat",
        mat_bytes,
    )?;
    writer.add_entry(
        bind_id,
        AssetKind::Scene,
        "scenes/prop.ppbindings",
        bind_bytes,
    )?;
    writer.add_entry(
        hf_id,
        AssetKind::Heightfield,
        "terrain/chunk_0_0.ppfh",
        hf_bytes,
    )?;
    writer.add_entry(world_id, AssetKind::Raw, "worlds/main.ppworld", world_json)?;
    fs::write(&pak_path, writer.finish()?).map_err(|err| EngineError::Io(err.to_string()))?;

    let cfg = ProjectRunConfig {
        ticks: 10,
        stream_budget_bytes: 16 * 1024 * 1024,
        render_frames: 2,
        camera_position: [0.0, 2.0, 6.0],
    };
    let run_a = ProjectRuntime::run_pak_file(&pak_path, &cfg)?;
    let run_b = ProjectRuntime::run_pak_file(&pak_path, &cfg)?;

    assert!(run_a.passed);
    assert_eq!(run_a.quarantined_scripts, 0);
    assert_eq!(run_a.rhi_leaks, 0);
    assert_eq!(run_a.cooked_scenes_decoded, 1);
    assert_eq!(run_a.cooked_parts_decoded, 1);
    assert_eq!(run_a.cooked_materials_decoded, 1);
    assert_eq!(run_a.cooked_node_instances, 1);
    assert_eq!(run_a.cooked_world_transforms_verified, 0);
    assert_eq!(run_a.world_chunks_loaded, 1);
    assert!(run_a.streamed_assets_resident >= 3);
    assert!(run_a.stream_used_bytes > 0);
    assert!(run_a.raycasts_served >= 1);
    assert!(run_a.audio_cues_played >= 2);
    assert!(run_a.anim_triggers_emitted >= 1);
    assert!(run_a.camera_commands_applied >= 2);
    assert_eq!(run_a.world_flags_set, 1);
    assert_eq!(run_a.render_frames_executed, 2);
    assert_eq!(run_a.state_digest, run_b.state_digest);

    // Verify `playpilot run` CLI accepts the new Wave 3 flags and matches digest.
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let cli_out = Command::new(bin)
        .args([
            "run",
            &pak_path.to_string_lossy(),
            "--ticks",
            "10",
            "--stream-budget-mb",
            "16",
            "--render-frames",
            "2",
            "--camera",
            "0,2,6",
        ])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(
        cli_out.status.success(),
        "playpilot run wave3 failed: {}",
        String::from_utf8_lossy(&cli_out.stderr)
    );
    let cli_json: serde_json::Value = serde_json::from_slice(&cli_out.stdout)
        .map_err(|err| EngineError::CorruptData(err.to_string()))?;
    assert_eq!(cli_json["passed"], true);
    assert_eq!(cli_json["state_digest"], run_a.state_digest);
    assert_eq!(cli_json["world_chunks_loaded"], 1);
    assert_eq!(cli_json["world_flags_set"], 1);
    assert_eq!(cli_json["rhi_leaks"], 0);
    Ok(())
}

#[test]
fn project_runtime_validates_ppsb_v2_world_transforms_and_cook_cli_e2e() -> EngineResult<()> {
    let temp = TempDirGuard::new("ppsb_v2_e2e")?;
    let pak_path = temp.path.join("scene_v2.pppak");
    let corrupt_pak_path = temp.path.join("scene_v2_corrupt.pppak");

    let mesh_id = AssetId::from_path("meshes/part.ppmesh");
    let mat_id = AssetId::from_path("materials/part.ppmat");
    let bind_id = AssetId::from_path("scenes/assembly.ppbindings");

    let mesh_bytes = encode_mesh(&MeshAssetChunk {
        name: "part".to_owned(),
        vertices: vec![
            MeshVertex {
                pos: [0.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                ..MeshVertex::default()
            },
            MeshVertex {
                pos: [1.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                ..MeshVertex::default()
            },
            MeshVertex {
                pos: [0.0, 1.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                ..MeshVertex::default()
            },
        ],
        indices: vec![0, 1, 2],
        material_index: 0,
        bounds_center: [0.3, 0.3, 0.0],
        bounds_radius: 1.0,
        skinned: false,
    })?;
    let mat_bytes = encode_material(&MaterialAssetChunk::default())?;
    let bindings = SceneAssetBindings {
        meshes: vec![MeshAssetBinding {
            mesh: mesh_id,
            material: mat_id,
            lods: Vec::new(),
        }],
        nodes: vec![
            SceneNodeBinding {
                node_index: 0,
                meshes: vec![mesh_id],
                skeleton: None,
            },
            SceneNodeBinding {
                node_index: 1,
                meshes: vec![mesh_id],
                skeleton: None,
            },
        ],
        skeletons: Vec::new(),
        animations: Vec::new(),
    };
    let mut transforms: BTreeMap<u32, NodeWorldTransform> = BTreeMap::new();
    // Node 0: translation + nonuniform scale.
    transforms.insert(
        0,
        [
            2.0, 0.0, 0.0, 0.0, 0.0, 1.5, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 10.25, 3.0, -4.5, 1.0,
        ],
    );
    // Node 1: translation + shear.
    transforms.insert(
        1,
        [
            1.0, 0.0, 0.0, 0.0, 0.25, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -6.0, 1.5, 8.75, 1.0,
        ],
    );
    let bind_bytes = encode_scene_bindings_with_transforms(&bindings, &transforms)?;

    let mut writer = PakWriter::new();
    writer.add_entry(
        mesh_id,
        AssetKind::Mesh,
        "meshes/part.ppmesh",
        mesh_bytes.clone(),
    )?;
    writer.add_entry(
        mat_id,
        AssetKind::Material,
        "materials/part.ppmat",
        mat_bytes.clone(),
    )?;
    writer.add_entry(
        bind_id,
        AssetKind::Scene,
        "scenes/assembly.ppbindings",
        bind_bytes.clone(),
    )?;
    fs::write(&pak_path, writer.finish()?).map_err(|err| EngineError::Io(err.to_string()))?;

    let cfg = ProjectRunConfig {
        ticks: 5,
        render_frames: 1,
        ..ProjectRunConfig::default()
    };
    let run_a = ProjectRuntime::run_pak_file(&pak_path, &cfg)?;
    let run_b = ProjectRuntime::run_pak_file(&pak_path, &cfg)?;
    assert!(run_a.passed);
    assert_eq!(run_a.cooked_scenes_decoded, 1);
    assert_eq!(run_a.cooked_node_instances, 2);
    assert_eq!(run_a.cooked_world_transforms_verified, 2);
    assert_eq!(run_a.rhi_leaks, 0);
    assert_eq!(run_a.state_digest, run_b.state_digest);

    // Corrupt a byte inside the PPSB v2 payload and confirm runtime rejects it cleanly.
    let mut bad_bytes = bind_bytes;
    let last = bad_bytes.len().saturating_sub(1);
    bad_bytes[last] ^= 0xFF;
    let mut bad_writer = PakWriter::new();
    bad_writer.add_entry(mesh_id, AssetKind::Mesh, "meshes/part.ppmesh", mesh_bytes)?;
    bad_writer.add_entry(
        mat_id,
        AssetKind::Material,
        "materials/part.ppmat",
        mat_bytes,
    )?;
    bad_writer.add_entry(
        bind_id,
        AssetKind::Scene,
        "scenes/assembly.ppbindings",
        bad_bytes,
    )?;
    fs::write(&corrupt_pak_path, bad_writer.finish()?)
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(ProjectRuntime::run_pak_file(&corrupt_pak_path, &cfg).is_err());

    // Exercise `playpilot cook` missing-cooker error path cleanly.
    let proj_dir = temp.path.join("cook_proj");
    let cooked_out = temp.path.join("cooked_proj.pppak");
    let _ = StudioProject::scaffold(&proj_dir, "cook-proj", "Cook Project")?;
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let missing_cook = Command::new(bin)
        .args([
            "cook",
            &proj_dir.to_string_lossy(),
            "--output",
            &cooked_out.to_string_lossy(),
            "--cooker",
            &temp.path.join("no_such_pp_cook.exe").to_string_lossy(),
        ])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(!missing_cook.status.success());

    // If sibling `pp-cook` binary exists alongside `playpilot`, run full `cook -> run` E2E.
    let cooker_name = if cfg!(windows) {
        "pp-cook.exe"
    } else {
        "pp-cook"
    };
    if let Some(dir) = std::path::Path::new(bin).parent() {
        let cooker = dir.join(cooker_name);
        if cooker.is_file() {
            let cook_out = Command::new(bin)
                .args([
                    "cook",
                    &proj_dir.to_string_lossy(),
                    "--output",
                    &cooked_out.to_string_lossy(),
                    "--cooker",
                    &cooker.to_string_lossy(),
                ])
                .output()
                .map_err(|err| EngineError::Io(err.to_string()))?;
            assert!(
                cook_out.status.success(),
                "playpilot cook failed: {}",
                String::from_utf8_lossy(&cook_out.stderr)
            );
            let run_out = Command::new(bin)
                .args(["run", &cooked_out.to_string_lossy(), "--ticks", "5"])
                .output()
                .map_err(|err| EngineError::Io(err.to_string()))?;
            assert!(
                run_out.status.success(),
                "playpilot run on cooked pak failed: {}",
                String::from_utf8_lossy(&run_out.stderr)
            );
            let run_json: serde_json::Value = serde_json::from_slice(&run_out.stdout)
                .map_err(|err| EngineError::CorruptData(err.to_string()))?;
            assert_eq!(run_json["passed"], true);
            assert_eq!(run_json["source_kind"], "pppak");
        }
    }
    Ok(())
}

#[test]
fn project_stage_cook_and_run_streams_authored_world_chunks_e2e() -> EngineResult<()> {
    let temp = TempDirGuard::new("world_chunks_e2e")?;
    let proj_dir = temp.path.join("world_e2e");
    let stage_dir = temp.path.join("stage_e2e");
    let cooked_pak = temp.path.join("world_e2e.pppak");

    let project = StudioProject::scaffold(&proj_dir, "world-e2e", "World E2E")?;

    let hf_path = proj_dir.join("assets/terrain/ground.heightfield.json");
    if let Some(parent) = hf_path.parent() {
        fs::create_dir_all(parent).map_err(|err| EngineError::Io(err.to_string()))?;
    }
    let hf_json = r#"{
  "schema": "heightfield",
  "schema_version": 1,
  "width": 5,
  "depth": 5,
  "cell_size_meters": 16.0,
  "heights": [
    0.0, 0.0, 0.0, 0.0, 0.0,
    0.0, 0.0, 0.0, 0.0, 0.0,
    0.0, 0.0, 0.0, 0.0, 0.0,
    0.0, 0.0, 0.0, 0.0, 0.0,
    0.0, 0.0, 0.0, 0.0, 0.0
  ]
}"#;
    fs::write(&hf_path, hf_json).map_err(|err| EngineError::Io(err.to_string()))?;

    let wc_path = proj_dir.join("worlds/main.world-chunks.json");
    if let Some(parent) = wc_path.parent() {
        fs::create_dir_all(parent).map_err(|err| EngineError::Io(err.to_string()))?;
    }
    let wc_json = r#"{
  "version": 1,
  "cell_size": 64.0,
  "chunks": [
    {
      "coord": [0, 0],
      "terrain": {
        "heightfield": "assets/terrain/ground.heightfield.json",
        "sample_spacing": 16.0
      },
      "visual_assets": [],
      "active_assets": ["scripts/main.luau"]
    }
  ]
}"#;
    fs::write(&wc_path, wc_json).map_err(|err| EngineError::Io(err.to_string()))?;

    let report = project.stage_for_cook(&stage_dir)?;
    assert_eq!(report.assets_copied, 1);
    assert_eq!(report.worlds_copied, 1);
    assert_eq!(report.scripts_written, 1);
    assert!(stage_dir.join("scene.blueprint.json").is_file());
    assert!(stage_dir.join("scripts/main.luau").is_file());
    assert!(
        stage_dir
            .join("assets/terrain/ground.heightfield.json")
            .is_file()
    );
    assert!(stage_dir.join("worlds/main.world-chunks.json").is_file());

    // When sibling `pp-cook` binary is present, verify full `cook -> run` world streaming E2E.
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let cooker_name = if cfg!(windows) {
        "pp-cook.exe"
    } else {
        "pp-cook"
    };
    if let Some(dir) = std::path::Path::new(bin).parent() {
        let cooker = dir.join(cooker_name);
        if cooker.is_file() {
            let cook_out = Command::new(bin)
                .args([
                    "cook",
                    &proj_dir.to_string_lossy(),
                    "--output",
                    &cooked_pak.to_string_lossy(),
                    "--cooker",
                    &cooker.to_string_lossy(),
                ])
                .output()
                .map_err(|err| EngineError::Io(err.to_string()))?;
            assert!(
                cook_out.status.success(),
                "playpilot cook world-chunks failed: {}",
                String::from_utf8_lossy(&cook_out.stderr)
            );

            let run_out = Command::new(bin)
                .args([
                    "run",
                    &cooked_pak.to_string_lossy(),
                    "--ticks",
                    "10",
                    "--render-frames",
                    "2",
                    "--camera",
                    "0,2,6",
                ])
                .output()
                .map_err(|err| EngineError::Io(err.to_string()))?;
            assert!(
                run_out.status.success(),
                "playpilot run world-chunks failed: {}",
                String::from_utf8_lossy(&run_out.stderr)
            );
            let run_json: serde_json::Value = serde_json::from_slice(&run_out.stdout)
                .map_err(|err| EngineError::CorruptData(err.to_string()))?;
            assert_eq!(run_json["passed"], true);
            assert_eq!(run_json["source_kind"], "pppak");
            assert_eq!(run_json["world_chunks_loaded"], 1);
            assert!(run_json["streamed_assets_resident"].as_u64().unwrap_or(0) >= 2);
            assert!(run_json["stream_used_bytes"].as_u64().unwrap_or(0) > 0);
            assert_eq!(run_json["rhi_leaks"], 0);
        }
    }
    Ok(())
}

#[test]
fn authored_active_terrain_raycast_live_and_headless_e2e() -> EngineResult<()> {
    use pp_editor::{LiveProjectSession, OrbitCamera};
    use pp_world::{ChunkCoord, ChunkState};
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let cooker = std::path::Path::new(bin)
        .parent()
        .unwrap()
        .join(if cfg!(windows) {
            "pp-cook.exe"
        } else {
            "pp-cook"
        });
    if !cooker.is_file() {
        println!("external cooker not built; build pp-cook for authored terrain E2E");
        return Ok(());
    }
    let temp = TempDirGuard::new("active_terrain_e2e")?;
    let proj = temp.path.join("project");
    let pak = temp.path.join("terrain.pppak");
    let mut project = StudioProject::scaffold(&proj, "active-terrain", "Active terrain fixture")?;
    let script = r#"
local function check(label, x, z, y, nx, nz)
    local h = host.raycast(x, 40, z, 0, -1, 0, 80)
    if h ~= nil and h.entity_raw == 0 and math.abs(h.px-x) < 0.001 and math.abs(h.pz-z) < 0.001
        and math.abs(h.py-y) < 0.05 and math.abs(h.distance-(40-y)) < 0.05
        and h.ny > 0.95 and math.abs(h.nx-nx) < 0.03 and math.abs(h.nz-nz) < 0.03 then
        host.set_flag(label, true)
        host.play_audio(label, 0.5, 1.0)
    end
end
function on_init()
    if host.raycast(24,40,40,0,-1,0,80) == nil then
        host.set_flag("init_clear", true)
    end
end
function on_tick(_dt)
    check("terrain_a",24,40,7.5,-0.1238,-0.0619)
    check("terrain_shared",88,40,7.5,-0.1238,-0.0619)
    check("terrain_b",540,-360,12.5,0.1204,-0.2408)
end
"#;
    project.execute_batch_and_save(&AiStudioCommandBatch::new(
        "ground_probe",
        vec![AiStudioCommand::AttachScript {
            entity_id: 1,
            script: StudioScriptAttachment {
                script_id: "scripts/terrain_probe.luau".into(),
                source: script.into(),
                enabled: true,
            },
        }],
    ))?;
    let terrain = proj.join("assets/terrain");
    fs::create_dir_all(&terrain).map_err(|e| EngineError::Io(e.to_string()))?;
    let grid = |width: u32, spacing: f32, heights: Vec<f32>| serde_json::json!({"schema":"heightfield","schema_version":1,"width":width,"depth":width,"cell_size_meters":spacing,"heights":heights});
    let a = grid(
        3,
        32.0,
        (0..3)
            .flat_map(|z| (0..3).map(move |x| 2.0 + 4.0 * x as f32 + 2.0 * z as f32))
            .collect(),
    );
    let b = grid(
        5,
        16.0,
        (0..5)
            .flat_map(|z| (0..5).map(move |x| 10.0 - 2.0 * x as f32 + 4.0 * z as f32))
            .collect(),
    );
    fs::write(
        terrain.join("a.heightfield.json"),
        serde_json::to_vec(&a).unwrap(),
    )
    .map_err(|e| EngineError::Io(e.to_string()))?;
    fs::write(
        terrain.join("b.heightfield.json"),
        serde_json::to_vec(&b).unwrap(),
    )
    .map_err(|e| EngineError::Io(e.to_string()))?;
    let worlds = proj.join("worlds");
    fs::create_dir_all(&worlds).map_err(|e| EngineError::Io(e.to_string()))?;
    let world = serde_json::json!({"version":1,"cell_size":64.0,"chunks":[
        {"coord":[0,0],"terrain":{"heightfield":"assets/terrain/a.heightfield.json","sample_spacing":32.0},"visual_assets":[],"active_assets":[]},
        {"coord":[1,0],"terrain":{"heightfield":"assets/terrain/a.heightfield.json","sample_spacing":32.0},"visual_assets":[],"active_assets":[]},
        {"coord":[8,-6],"terrain":{"heightfield":"assets/terrain/b.heightfield.json","sample_spacing":16.0},"visual_assets":[],"active_assets":[]}
    ]});
    fs::write(
        worlds.join("terrain.world-chunks.json"),
        serde_json::to_vec(&world).unwrap(),
    )
    .map_err(|e| EngineError::Io(e.to_string()))?;
    let cooked = Command::new(bin)
        .arg("cook")
        .arg(&proj)
        .arg("--output")
        .arg(&pak)
        .arg("--cooker")
        .arg(&cooker)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        cooked.status.success(),
        "{}",
        String::from_utf8_lossy(&cooked.stderr)
    );
    let verified = Command::new(&cooker)
        .args(["verify", "--input"])
        .arg(&pak)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    println!(
        "actual external authoring cook+verify {}",
        String::from_utf8_lossy(&verified.stdout).trim()
    );

    let cases = [
        ([32.0, 2.0, 32.0], 3),
        ([180.0, 2.0, 32.0], 2),
        ([544.0, 2.0, -352.0], 2),
    ];
    let mut observed = Vec::new();
    for (eye, wanted) in cases {
        let camera = format!("{},{},{}", eye[0], eye[1], eye[2]);
        let run = Command::new(bin)
            .arg("run")
            .arg(&pak)
            .args(["--ticks", "3", "--render-frames", "0", "--camera", &camera])
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&run.stdout).unwrap();
        assert_eq!(report["passed"], true);
        assert_eq!(report["source_kind"], "pppak");
        let flags = report["world_flags_set"].as_u64().unwrap();
        println!(
            "headless authored terrain eye={eye:?} affirmative flags={flags} required={wanted} report={report}"
        );
        observed.push(flags);
    }
    let cfg = ProjectRunConfig {
        camera_position: cases[0].0,
        ..ProjectRunConfig::default()
    };
    let mut session = LiveProjectSession::open_pak_file(&pak, &cfg)?;
    let mut live = Vec::new();
    for eye in [cases[0].0, cases[0].0, cases[1].0, cases[2].0, cases[0].0] {
        *session.camera_mut() =
            OrbitCamera::from_eye_and_target(eye, DVec3::new(eye[0], 0.0, eye[2] + 4.0));
        let tick = session.step_fixed_tick()?;
        assert_eq!(tick.quarantined_scripts, 0);
        let loader = session.world_loader().unwrap();
        let states = [
            loader.state_of(ChunkCoord::new(0, 0)),
            loader.state_of(ChunkCoord::new(1, 0)),
            loader.state_of(ChunkCoord::new(8, -6)),
        ];
        if eye == cases[1].0 {
            assert_eq!(states[0], ChunkState::Visual);
            assert!(
                loader
                    .resolver()
                    .asset(AssetId::from_path("assets/terrain/a.ppfh"))
                    .is_some()
            );
        }
        let mut cues: Vec<_> = tick.audio_cues.into_iter().map(|cue| cue.cue_id).collect();
        cues.sort();
        println!(
            "live authored terrain eye={eye:?} states={states:?} affirmative cues={cues:?} {}",
            session.script_status_summary()
        );
        live.push(cues);
    }
    assert_eq!(
        observed,
        vec![3, 2, 2],
        "headless Active terrain affirmative ray checks, including unchanged init miss"
    );
    assert_eq!(
        live,
        vec![
            vec!["terrain_a".to_owned(), "terrain_shared".to_owned()],
            vec!["terrain_a".to_owned(), "terrain_shared".to_owned()],
            vec!["terrain_shared".to_owned()],
            vec!["terrain_b".to_owned()],
            vec!["terrain_a".to_owned(), "terrain_shared".to_owned()]
        ],
        "live terrain physics follows Active coordinates, not resolver residency"
    );
    let rectangular = serde_json::json!({"schema":"heightfield","schema_version":1,
        "width":3,"depth":2,"cell_size_meters":32.0,"heights":[2.,6.,10.,4.,8.,12.]});
    fs::write(
        terrain.join("a.heightfield.json"),
        serde_json::to_vec(&rectangular).unwrap(),
    )
    .map_err(|e| EngineError::Io(e.to_string()))?;
    let invalid = Command::new(bin)
        .arg("cook")
        .arg(&proj)
        .arg("--output")
        .arg(temp.path.join("invalid.pppak"))
        .arg("--cooker")
        .arg(&cooker)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    let error = String::from_utf8_lossy(&invalid.stderr);
    assert!(
        !invalid.status.success() && error.contains("footprint"),
        "{error}"
    );
    println!("actual authored rectangular terrain footprint rejected: {error}");
    Ok(())
}

#[test]
fn authored_active_terrain_route_cli_e2e() -> EngineResult<()> {
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let cooker = std::path::Path::new(bin)
        .parent()
        .unwrap()
        .join(if cfg!(windows) {
            "pp-cook.exe"
        } else {
            "pp-cook"
        });
    if !cooker.is_file() {
        println!("external cooker not built; build pp-cook for authored terrain route E2E");
        return Ok(());
    }
    let temp = TempDirGuard::new("active_terrain_route")?;
    let proj = temp.path.join("project");
    let pak = temp.path.join("terrain.pppak");
    let mut project = StudioProject::scaffold(&proj, "terrain-route", "Terrain route fixture")?;
    let script = r#"
local function check(label,x,z,y)
    local h=host.raycast(x,40,z,0,-1,0,80)
    if h ~= nil and h.entity_raw==0 and math.abs(h.py-y)<0.01 and math.abs(h.px-x)<0.001 and math.abs(h.pz-z)<0.001 then
        host.set_flag(label,true)
        host.play_audio(label,0.5,1.0)
    end
end
function on_init()
    if host.raycast(16,40,24,0,-1,0,80)==nil then host.set_flag("init_clear",true) end
end
function on_tick(_dt)
    check("start_ground",16,24,2.75)
    check("goal_ground",112,24,8.0)
end
"#;
    project.execute_batch_and_save(&AiStudioCommandBatch::new(
        "terrain_probe",
        vec![AiStudioCommand::AttachScript {
            entity_id: 1,
            script: StudioScriptAttachment {
                script_id: "scripts/route_probe.luau".into(),
                source: script.into(),
                enabled: true,
            },
        }],
    ))?;
    let terrain = proj.join("assets/terrain");
    let worlds = proj.join("worlds");
    fs::create_dir_all(&terrain).map_err(|e| EngineError::Io(e.to_string()))?;
    fs::create_dir_all(&worlds).map_err(|e| EngineError::Io(e.to_string()))?;
    // Two nonplanar authored grids with the same exact shared border.
    let grids = [
        [0., 2., 4., 1., 5., 5., 2., 3., 6.],
        [4., 6., 8., 5., 8., 9., 6., 7., 10.],
    ];
    for (name, heights) in ["a", "b"].into_iter().zip(grids) {
        let grid = serde_json::json!({"schema":"heightfield","schema_version":1,"width":3,"depth":3,"cell_size_meters":32.0,"heights":heights});
        fs::write(
            terrain.join(format!("{name}.heightfield.json")),
            serde_json::to_vec(&grid).unwrap(),
        )
        .map_err(|e| EngineError::Io(e.to_string()))?;
    }
    let world = serde_json::json!({"version":1,"cell_size":64.0,"chunks":[
        {"coord":[0,0],"terrain":{"heightfield":"assets/terrain/a.heightfield.json","sample_spacing":32.0},"visual_assets":[],"active_assets":[]},
        {"coord":[1,0],"terrain":{"heightfield":"assets/terrain/b.heightfield.json","sample_spacing":32.0},"visual_assets":[],"active_assets":[]}
    ]});
    fs::write(
        worlds.join("route.world-chunks.json"),
        serde_json::to_vec(&world).unwrap(),
    )
    .map_err(|e| EngineError::Io(e.to_string()))?;
    let cooked = Command::new(bin)
        .arg("cook")
        .arg(&proj)
        .arg("--output")
        .arg(&pak)
        .arg("--cooker")
        .arg(&cooker)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        cooked.status.success(),
        "{}",
        String::from_utf8_lossy(&cooked.stderr)
    );
    let verified = Command::new(&cooker)
        .args(["verify", "--input"])
        .arg(&pak)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    println!(
        "external route authored cook+verify {}",
        String::from_utf8_lossy(&verified.stdout)
    );
    let physical = Command::new(bin)
        .arg("run")
        .arg(&pak)
        .args(["--camera", "64,2,32", "--ticks", "2"])
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        physical.status.success(),
        "{}",
        String::from_utf8_lossy(&physical.stderr)
    );
    let physical: serde_json::Value = serde_json::from_slice(&physical.stdout).unwrap();
    assert_eq!(physical["world_flags_set"], 3);
    assert_eq!(physical["audio_cues_played"], 4);
    assert_eq!(physical["quarantined_scripts"], 0);
    println!(
        "existing native ground oracle both authored nonplanar endpoints and init miss: {physical}"
    );
    let bytes_before = fs::read(&pak).map_err(|e| EngineError::Io(e.to_string()))?;
    let route = Command::new(bin)
        .arg("terrain-route")
        .arg(&pak)
        .args([
            "--camera",
            "64,2,32",
            "--start",
            "16,2.75,24",
            "--goal",
            "112,8,24",
            "--max-snap",
            "0.05",
            "--max-slope",
            "45",
            "--max-triangles",
            "64",
            "--max-waypoints",
            "32",
        ])
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    println!(
        "explicit terrain-route exit={:?} stdout={} stderr={}",
        route.status.code(),
        String::from_utf8_lossy(&route.stdout),
        String::from_utf8_lossy(&route.stderr)
    );
    assert!(
        route.status.success(),
        "explicit bounded external terrain route capability: {}",
        String::from_utf8_lossy(&route.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&route.stdout).unwrap();
    let points = result["waypoints"].as_array().unwrap();
    assert!(points.len() >= 3 && points.len() <= 32);
    assert!(
        points
            .iter()
            .any(|p| (p[0].as_f64().unwrap() - 64.0).abs() < 0.001)
    );
    let start = points.first().unwrap();
    let goal = points.last().unwrap();
    for (point, expected) in [(start, [16., 2.75, 24.]), (goal, [112., 8., 24.])] {
        for i in 0..3 {
            assert!((point[i].as_f64().unwrap() - expected[i]).abs() < 0.05);
        }
    }
    assert_eq!(
        fs::read(&pak).map_err(|e| EngineError::Io(e.to_string()))?,
        bytes_before
    );
    // Independently evaluate each segment on the original two triangle planes,
    // not bilinear interpolation or the pathfinding implementation.
    let ground = |x: f64, z: f64| {
        let tile = usize::from(x >= 64.0);
        let fx = (x - tile as f64 * 64.0) / 32.0;
        let fz = z / 32.0;
        let ix = (fx.floor() as usize).min(1);
        let iz = (fz.floor() as usize).min(1);
        let (u, v) = (fx - ix as f64, fz - iz as f64);
        let h = |dx, dz| grids[tile][(iz + dz) * 3 + ix + dx];
        if u <= v {
            h(0, 0) * (1. - v) + h(0, 1) * (v - u) + h(1, 1) * u
        } else {
            h(0, 0) * (1. - u) + h(1, 1) * v + h(1, 0) * (u - v)
        }
    };
    let path: Vec<DVec3> = points
        .iter()
        .map(|p| {
            DVec3::new(
                p[0].as_f64().unwrap(),
                p[1].as_f64().unwrap(),
                p[2].as_f64().unwrap(),
            )
        })
        .collect();
    let mut maximum = 0.0_f64;
    for segment in path.windows(2) {
        for step in 0..=16 {
            let p = segment[0].lerp(segment[1], f64::from(step) / 16.0);
            assert!((0.0..=128.0).contains(&p.x) && (0.0..=64.0).contains(&p.z));
            maximum = maximum.max((p.y - ground(p.x, p.z)).abs());
        }
    }
    assert!(maximum < 0.001, "independent surface deviation {maximum}");
    // This first quad is deliberately nonplanar: bilinear h2.5 would
    // disagree with the actual diagonal height2.75 at the start.
    assert_eq!(ground(16., 24.), 2.75);

    use pp_editor::{LiveProjectSession, OrbitCamera, TerrainRouteRequest};
    use pp_world::{ChunkCoord, ChunkState};
    let request = TerrainRouteRequest {
        start: [16., 2.75, 24.],
        goal: [112., 8., 24.],
        max_snap: 0.05,
        max_slope_deg: 45.,
        max_triangles: 64,
        max_waypoints: 32,
    };
    let config = ProjectRunConfig {
        camera_position: [64., 2., 32.],
        ..ProjectRunConfig::default()
    };
    let mut directory = LiveProjectSession::open_project_dir(&proj, &config)?;
    directory.step_fixed_tick()?;
    assert!(
        directory
            .query_active_terrain_route(&request)
            .unwrap_err()
            .to_string()
            .contains("no baked world")
    );
    let mut session = LiveProjectSession::open_pak_file(&pak, &config)?;
    assert!(session.query_active_terrain_route(&request).is_err());
    session.step_fixed_tick()?;
    let stamp = (
        session.ticks_executed(),
        session.raycasts_served(),
        session.script_status_summary(),
    );
    let live = session.query_active_terrain_route(&request)?;
    assert_eq!(serde_json::to_value(&live).unwrap(), result);
    assert_eq!(session.query_active_terrain_route(&request)?, live);
    assert_eq!(
        (
            session.ticks_executed(),
            session.raycasts_served(),
            session.script_status_summary()
        ),
        stamp
    );
    *session.camera_mut() =
        OrbitCamera::from_eye_and_target([180., 2., 32.], DVec3::new(180., 0., 36.));
    let error = session.query_active_terrain_route(&request).unwrap_err();
    assert!(error.to_string().contains("camera moved"));
    session.step_fixed_tick()?;
    let loader = session.world_loader().unwrap();
    assert_eq!(loader.state_of(ChunkCoord::new(0, 0)), ChunkState::Visual);
    assert!(
        loader
            .resolver()
            .asset(AssetId::from_path("assets/terrain/a.ppfh"))
            .is_some()
    );
    assert!(session.query_active_terrain_route(&request).is_err());
    *session.camera_mut() =
        OrbitCamera::from_eye_and_target([64., 2., 32.], DVec3::new(64., 0., 36.));
    assert!(session.query_active_terrain_route(&request).is_err());
    session.step_fixed_tick()?;
    assert_eq!(session.query_active_terrain_route(&request)?, live);
    let cli_args = [
        "--camera",
        "64,2,32",
        "--start",
        "16,2.75,24",
        "--goal",
        "112,8,24",
        "--max-snap",
        "0.05",
        "--max-slope",
        "45",
        "--max-triangles",
        "64",
        "--max-waypoints",
        "32",
    ];
    let repeat = Command::new(bin)
        .arg("terrain-route")
        .arg(&pak)
        .args(cli_args)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(repeat.status.success());
    assert_eq!(repeat.stdout, route.stdout);
    for (index, value) in [
        (3, "16,20,24"),
        (7, "NaN"),
        (9, "0"),
        (11, "15"),
        (13, "7"),
        (11, "65537"),
    ] {
        let mut args = cli_args;
        args[index] = value;
        let denied = Command::new(bin)
            .arg("terrain-route")
            .arg(&pak)
            .args(args)
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            !denied.status.success() && denied.stdout.is_empty(),
            "unexpected route success for {args:?}"
        );
    }
    // An extra invalid UTF-8 script is intentionally unreadable by the
    // existing live runtime; the standalone route query must not read/execute
    // unrelated scripts. Copy only this synthetic fixture's typed entries.
    let source = pp_assets::PakReader::open_file(&pak)?;
    let mut writer = PakWriter::new();
    for entry in source.list_entries() {
        writer.add_entry(
            entry.id,
            entry.kind,
            &entry.name,
            source.read_bytes(entry.id)?.to_vec(),
        )?;
    }
    let name = "scripts/not_utf8.luau";
    writer.add_entry(
        AssetId::from_path(name),
        AssetKind::Script,
        name,
        vec![0xff, 0xfe],
    )?;
    let unreadable = temp.path.join("unrelated-script.pppak");
    fs::write(&unreadable, writer.finish()?).map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(LiveProjectSession::open_pak_file(&unreadable, &config).is_err());
    let standalone = Command::new(bin)
        .arg("terrain-route")
        .arg(&unreadable)
        .args(cli_args)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        standalone.status.success(),
        "{}",
        String::from_utf8_lossy(&standalone.stderr)
    );
    assert_eq!(standalone.stdout, route.stdout);
    assert_eq!(
        fs::read(&pak).map_err(|e| EngineError::Io(e.to_string()))?,
        bytes_before
    );
    println!(
        "actual authored external CLI/live exact route, independent {} segment samples max surface error={maximum}, two immutable repeated queries/no tick or query effects, moved/Visual and cap/slope/snap rejection, unrelated invalid UTF8 script runtime fails but standalone exact, unchanged pack",
        path.len().saturating_sub(1) * 17
    );
    Ok(())
}

#[test]
fn authored_offline_corridor_grading_cli_seam_and_runtime() -> EngineResult<()> {
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let cooker = PathBuf::from(bin).with_file_name(if cfg!(windows) {
        "pp-cook.exe"
    } else {
        "pp-cook"
    });
    if !cooker.is_file() {
        println!("external cooker absent; build pp-cook for authored corridor E2E");
        return Ok(());
    }
    let temp = TempDirGuard::new("offline_corridor")?;
    let source = temp.path.join("source");
    let graded = temp.path.join("graded");
    fs::create_dir(&source).map_err(|e| EngineError::Io(e.to_string()))?;
    fs::create_dir(&graded).map_err(|e| EngineError::Io(e.to_string()))?;
    // Existing route fixture's exact compatible seam, not the repeated
    // (intentionally mismatching) terrain mesh-reuse fixture.
    let grids = [
        [0., 2., 4., 1., 5., 5., 2., 3., 6.],
        [4., 6., 8., 5., 8., 9., 6., 7., 10.],
    ];
    let world = serde_json::json!({"version":1,"cell_size":64.0,"chunks":[
        {"coord":[0,0],"terrain":{"heightfield":"a.ppfh","sample_spacing":32.0},"visual_assets":[],"active_assets":[]},
        {"coord":[1,0],"terrain":{"heightfield":"b.ppfh","sample_spacing":32.0},"visual_assets":[],"active_assets":[]}
    ]});
    let world_bytes = serde_json::to_vec(&world).unwrap();
    let put = |p: &std::path::Path, data: &[u8]| {
        fs::write(p, data).map_err(|e| EngineError::Io(e.to_string()))
    };
    for (name, heights) in ["a", "b"].into_iter().zip(grids) {
        put(
            &source.join(format!("{name}.ppfh")),
            &encode_heightfield(3, 3, &heights)?,
        )?;
    }
    for dir in [&source, &graded] {
        put(&dir.join("corridor.world-chunks.json"), &world_bytes)?;
    }
    let cook = |dir: &std::path::Path, pack: &std::path::Path| -> EngineResult<()> {
        let out = Command::new(&cooker)
            .args(["cook", "--input"])
            .arg(dir)
            .arg("--output")
            .arg(pack)
            .arg("--validate-refs")
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let out = Command::new(&cooker)
            .args(["verify", "--input"])
            .arg(pack)
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "actual authored corridor pack verification {}",
            String::from_utf8_lossy(&out.stdout)
        );
        Ok(())
    };
    let old_pack = temp.path.join("before.pppak");
    cook(&source, &old_pack)?;
    let route =
        |pack: &std::path::Path, start: &str, goal: &str| -> EngineResult<serde_json::Value> {
            let out = Command::new(bin)
                .arg("terrain-route")
                .arg(pack)
                .args([
                    "--camera",
                    "64,2,32",
                    "--start",
                    start,
                    "--goal",
                    goal,
                    "--max-snap",
                    "0.05",
                    "--max-slope",
                    "45",
                    "--max-triangles",
                    "64",
                    "--max-waypoints",
                    "32",
                ])
                .output()
                .map_err(|e| EngineError::Io(e.to_string()))?;
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            serde_json::from_slice(&out.stdout).map_err(|e| EngineError::Io(e.to_string()))
        };
    let baseline = route(&old_pack, "16,2.75,24", "112,8,24")?;
    assert!(
        baseline["waypoints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == &serde_json::json!([64., 4.5, 16.]))
    );
    println!("actual existing external seam route {baseline}");
    let grade = |input: &std::path::Path,
                 output: &std::path::Path,
                 corner: &str|
     -> EngineResult<std::process::Output> {
        Command::new(bin)
            .arg("grade-corridor")
            .arg(input)
            .arg("--output")
            .arg(output)
            .args([
                "--corner",
                corner,
                "--spacing",
                "32",
                "--point",
                "0,8,32",
                "--point",
                "128,0,32",
                "--core-half-width",
                "8",
                "--outer-half-width",
                "32",
                "--max-samples",
                "18",
                "--max-segments",
                "2",
                "--max-work",
                "36",
            ])
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))
    };
    for (name, corner) in [("a", "0,0"), ("b", "64,0")] {
        let input = source.join(format!("{name}.ppfh"));
        let output = graded.join(format!("{name}.ppfh"));
        let old = fs::read(&input).map_err(|e| EngineError::Io(e.to_string()))?;
        let result = grade(&input, &output, corner)?;
        println!(
            "actual grade-corridor {name} exit={:?} stdout={} stderr={}",
            result.status.code(),
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            result.status.success(),
            "explicit offline corridor grading capability: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(&input).unwrap(), old);
    }
    let expected = [
        [0., 2., 4., 8., 6., 4., 2., 3., 6.],
        [4., 6., 8., 4., 2., 0., 6., 7., 10.],
    ];
    let mut actual = Vec::new();
    for (name, expected) in ["a", "b"].into_iter().zip(expected) {
        let out =
            pp_assets::decode_heightfield(&fs::read(graded.join(format!("{name}.ppfh"))).unwrap())?;
        assert_eq!((out.width, out.depth), (3, 3));
        assert_eq!(
            out.heights.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.map(f32::to_bits)
        );
        actual.push(out);
    }
    for z in 0..3 {
        assert_eq!(
            actual[0].sample(2, z).unwrap().to_bits(),
            actual[1].sample(0, z).unwrap().to_bits()
        );
    }
    let new_pack = temp.path.join("after.pppak");
    cook(&graded, &new_pack)?;
    let route = route(&new_pack, "16,7,32", "112,1,32")?;
    assert!(route["waypoints"].as_array().unwrap().len() >= 3);
    println!("actual graded external compatible seam route {route}; outside boundary rows exact");
    // Independent triangle-plane oracle for every actual graded route segment.
    let path: Vec<_> = route["waypoints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            DVec3::new(
                p[0].as_f64().unwrap(),
                p[1].as_f64().unwrap(),
                p[2].as_f64().unwrap(),
            )
        })
        .collect();
    let mut max_error = 0.0_f64;
    for pair in path.windows(2) {
        for step in 0..=16 {
            let p = pair[0].lerp(pair[1], f64::from(step) / 16.);
            assert!((0.0..=128.0).contains(&p.x) && (0.0..=64.0).contains(&p.z));
            let tile = usize::from(p.x >= 64.);
            let fx = (p.x - tile as f64 * 64.) / 32.;
            let fz = p.z / 32.;
            let ix = (fx.floor() as usize).min(1);
            let iz = (fz.floor() as usize).min(1);
            let (u, v) = (fx - ix as f64, fz - iz as f64);
            let h = |dx, dz| f64::from(actual[tile].heights[(iz + dz) * 3 + ix + dx]);
            let target = if u <= v {
                h(0, 0) * (1. - v) + h(0, 1) * (v - u) + h(1, 1) * u
            } else {
                h(0, 0) * (1. - u) + h(1, 1) * v + h(1, 0) * (u - v)
            };
            max_error = max_error.max((p.y - target).abs());
        }
    }
    assert!(max_error < 0.001);
    let cfg = ProjectRunConfig {
        camera_position: [64., 2., 32.],
        ..ProjectRunConfig::default()
    };
    let mut live = pp_editor::LiveProjectSession::open_pak_file(&new_pack, &cfg)?;
    let request = pp_editor::TerrainRouteRequest {
        start: [16., 7., 32.],
        goal: [112., 1., 32.],
        max_snap: 0.05,
        max_slope_deg: 45.,
        max_triangles: 64,
        max_waypoints: 32,
    };
    live.step_fixed_tick()?;
    assert_eq!(
        serde_json::to_value(live.query_active_terrain_route(&request)?).unwrap(),
        route
    );
    *live.camera_mut() =
        pp_editor::OrbitCamera::from_eye_and_target([180., 2., 32.], DVec3::new(120., 0., 32.));
    live.step_fixed_tick()?;
    let loader = live.world_loader().unwrap();
    let a = pp_world::ChunkCoord::new(0, 0);
    let b = pp_world::ChunkCoord::new(1, 0);
    assert_eq!(loader.state_of(a), pp_world::ChunkState::Visual);
    assert_eq!(loader.state_of(b), pp_world::ChunkState::Active);
    assert!(loader.resident_terrain(a)?.is_some());
    assert!(live.query_active_terrain_route(&request).is_err());
    println!(
        "actual graded route independent {} samples max error {max_error}, live exact, Visual keeps terrain payload but excluded from Active route",
        (path.len() - 1) * 17
    );
    // Repeated processing is byte deterministic; create_new prevents writing
    // any existing destination, even when it is the actual input.
    let input = source.join("a.ppfh");
    let output = graded.join("a.ppfh");
    let before = fs::read(&input).unwrap();
    let final_bytes = fs::read(&output).unwrap();
    let repeat = temp.path.join("repeat.ppfh");
    assert!(grade(&input, &repeat, "0,0")?.status.success());
    assert_eq!(fs::read(&repeat).unwrap(), final_bytes);
    assert!(!grade(&input, &output, "0,0")?.status.success());
    assert!(!grade(&input, &input, "0,0")?.status.success());
    assert_eq!(fs::read(&input).unwrap(), before);
    assert_eq!(fs::read(&output).unwrap(), final_bytes);
    let invalid = temp.path.join("invalid.ppfh");
    assert!(!grade(&input, &invalid, "NaN,0")?.status.success());
    assert!(!invalid.exists());
    let corrupt = temp.path.join("corrupt.ppfh");
    put(&corrupt, b"not a PPFH")?;
    assert!(!grade(&corrupt, &invalid, "0,0")?.status.success());
    assert!(!invalid.exists());

    // Actual runtime physics through the existing benign downward-ray host
    // path, independent of the corridor and route algorithms. Separate packs
    // keep the original three-entry capability RED/route predicate intact.
    for (dir, label, heights) in [
        (&source, "before", [3., 8.5, 4.5, 2.]),
        (&graded, "after", [7., 1., 4., 2.]),
    ] {
        let script = format!(
            r#"
local function check(label,x,z,y)
    local hit=host.raycast(x,40,z,0,-1,0,80)
    if hit~=nil and hit.entity_raw==0 and math.abs(hit.py-y)<0.01 and math.abs(hit.px-x)<0.001 and math.abs(hit.pz-z)<0.001 then
        host.set_flag(label,true)
    end
end
function on_init()
    if host.raycast(16,40,32,0,-1,0,80)==nil then host.set_flag("init_clear",true) end
end
function on_tick(_dt)
    check("left",16,32,{})
    check("right",112,32,{})
    check("seam",64,16,{})
    check("outside",32,0,{})
end
"#,
            heights[0], heights[1], heights[2], heights[3]
        );
        put(&dir.join("probe.luau"), script.as_bytes())?;
        let pack = temp.path.join(format!("{label}-physics.pppak"));
        cook(dir, &pack)?;
        let physical = Command::new(bin)
            .arg("run")
            .arg(&pack)
            .args(["--camera", "64,2,32", "--ticks", "2"])
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            physical.status.success(),
            "{}",
            String::from_utf8_lossy(&physical.stderr)
        );
        let physical: serde_json::Value = serde_json::from_slice(&physical.stdout).unwrap();
        println!(
            "actual corridor {label} four positive ground controls plus init miss expected heights {heights:?}: {physical}"
        );
        assert_eq!(physical["world_flags_set"], 5);
        assert_eq!(physical["quarantined_scripts"], 0);
    }

    #[cfg(feature = "native-player")]
    {
        use pp_editor::{TerrainPreviewLimits, WindowMode, render_project_screenshot_with_terrain};
        let cfg = ProjectRunConfig {
            camera_position: [64., 35., 55.],
            ..ProjectRunConfig::default()
        };
        let before_png = temp.path.join("before.png");
        let after_png = temp.path.join("after.png");
        let (base, base_grid) = render_project_screenshot_with_terrain(
            &old_pack,
            &cfg,
            WindowMode::Play,
            &before_png,
            320,
            180,
            TerrainPreviewLimits::default(),
        )?;
        let (new, new_grid) = render_project_screenshot_with_terrain(
            &new_pack,
            &cfg,
            WindowMode::Play,
            &after_png,
            320,
            180,
            TerrainPreviewLimits::default(),
        )?;
        assert_eq!(base_grid, new_grid);
        assert_eq!(
            (
                base_grid.coordinates,
                base_grid.unique_grids,
                base_grid.submitted_triangles
            ),
            (2, 2, 16)
        );
        assert_eq!((base.gpu_leaks_bytes, new.gpu_leaks_bytes), (0, 0));
        assert_ne!(
            fs::read(&before_png).unwrap(),
            fs::read(&after_png).unwrap()
        );
        if let Some(dir) = std::env::var_os("PLAYPILOT_CORRIDOR_GRADE_EVIDENCE_DIR") {
            let dir = PathBuf::from(dir);
            fs::create_dir_all(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
            fs::copy(&before_png, dir.join("before.png"))
                .map_err(|e| EngineError::Io(e.to_string()))?;
            fs::copy(&after_png, dir.join("after.png"))
                .map_err(|e| EngineError::Io(e.to_string()))?;
        }
        println!(
            "actual same-camera native neutral terrain PNGs differ, both {base_grid:?}, teardown zero"
        );
    }
    Ok(())
}

#[test]
fn authored_offline_centerline_planner_cli_detours_and_grades() -> EngineResult<()> {
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let temp = TempDirGuard::new("corridor_planner")?;
    let input = temp.path.join("ridge.ppfh");
    // Five by five, spacing four metres. A twelve-metre ridge bars
    // the direct centre row. The final row deliberately has a low gap.
    let grid = [
        0., 0., 12., 0., 0., 0., 0., 12., 0., 0., 0., 0., 12., 0., 0., 0., 0., 12., 0., 0., 0., 0.,
        0., 0., 0.,
    ];
    let original = encode_heightfield(5, 5, &grid)?;
    fs::write(&input, &original).map_err(|e| EngineError::Io(e.to_string()))?;
    // Existing explicit grade-corridor is a positive capability control,
    // not the proposed planner: the caller supplies this direct profile.
    let direct = temp.path.join("direct-authored.ppfh");
    let grade =
        |output: &std::path::Path, points: &[[f64; 3]]| -> EngineResult<std::process::Output> {
            let mut cmd = Command::new(bin);
            cmd.arg("grade-corridor")
                .arg(&input)
                .arg("--output")
                .arg(output)
                .args([
                    "--corner",
                    "0,0",
                    "--spacing",
                    "4",
                    "--core-half-width",
                    "1",
                    "--outer-half-width",
                    "6",
                    "--max-samples",
                    "25",
                    "--max-segments",
                    "24",
                    "--max-work",
                    "600",
                ]);
            for p in points {
                cmd.arg("--point")
                    .arg(format!("{},{},{}", p[0], p[1], p[2]));
            }
            cmd.output().map_err(|e| EngineError::Io(e.to_string()))
        };
    let old = grade(&direct, &[[0., 0., 8.], [16., 0., 8.]])?;
    assert!(
        old.status.success(),
        "{}",
        String::from_utf8_lossy(&old.stderr)
    );
    assert_ne!(fs::read(&direct).unwrap(), original);
    assert_eq!(fs::read(&input).unwrap(), original);
    println!(
        "existing explicit authored direct grade succeeds, source unchanged, direct ridge grade 12/4=3 > chosen 0.25: {}",
        String::from_utf8_lossy(&old.stdout)
    );
    let plan = || -> EngineResult<std::process::Output> {
        Command::new(bin)
            .arg("plan-corridor")
            .arg(&input)
            .args([
                "--corner",
                "0,0",
                "--spacing",
                "4",
                "--start-grid",
                "0,2",
                "--goal-grid",
                "4,2",
                "--max-grade",
                "0.25",
                "--grade-weight",
                "2",
                "--max-samples",
                "25",
                "--max-work",
                "150",
                "--max-points",
                "25",
            ])
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))
    };
    let out = plan()?;
    println!(
        "actual plan-corridor exit={:?} stdout={} stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "explicit bounded offline centerline planner capability: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let ids: Vec<usize> = result["sample_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_u64().unwrap() as usize)
        .collect();
    let points: Vec<[f64; 3]> = serde_json::from_value(result["points"].clone()).unwrap();
    assert_eq!(ids.first(), Some(&10));
    assert_eq!(ids.last(), Some(&14));
    assert!(ids.contains(&22));
    assert_eq!(ids.len(), points.len());
    let mut length = 0.;
    for (&id, p) in ids.iter().zip(&points) {
        assert_eq!(
            *p,
            [
                (id % 5) as f64 * 4.,
                f64::from(grid[id]),
                (id / 5) as f64 * 4.
            ]
        );
        assert_eq!(p[1], 0.);
    }
    for pair in points.windows(2) {
        let dx = pair[1][0] - pair[0][0];
        let dz = pair[1][2] - pair[0][2];
        assert!(
            (dx.abs() == 4. && dz == 0.)
                || (dz.abs() == 4. && dx == 0.)
                || (dx == dz && dx.abs() == 4.)
        );
        length += dx.hypot(dz);
    }
    assert!(length > 16.);
    assert!((result["cost"].as_f64().unwrap() - length).abs() < 1e-10);
    assert_eq!(result["max_edge_grade"].as_f64(), Some(0.));
    assert_eq!(plan()?.stdout, out.stdout);
    assert_eq!(fs::read(&input).unwrap(), original);
    let output = temp.path.join("detour.ppfh");
    let graded = grade(&output, &points)?;
    assert!(
        graded.status.success(),
        "{}",
        String::from_utf8_lossy(&graded.stderr)
    );
    let decoded = pp_assets::decode_heightfield(&fs::read(&output).unwrap())?;
    for &id in &ids {
        assert_eq!(decoded.heights[id].to_bits(), grid[id].to_bits());
    }
    assert_ne!(decoded.heights, grid);
    println!(
        "actual planner profile consumed by existing explicit grading; length {length}, source centerline exact, shoulder changes"
    );
    // Independent distance-to-straight-segment oracle on every raw node.
    let mut expected = [0.0_f32; 25];
    let mut changed = 0;
    let mut outside = 0;
    for id in 0..25 {
        let x = (id % 5) as f64 * 4.;
        let z = (id / 5) as f64 * 4.;
        let mut distance = f64::INFINITY;
        for seg in points.windows(2) {
            let dx = seg[1][0] - seg[0][0];
            let dz = seg[1][2] - seg[0][2];
            let t = ((x - seg[0][0]) * dx + (z - seg[0][2]) * dz) / (dx * dx + dz * dz);
            let t = t.clamp(0., 1.);
            distance = distance.min((x - seg[0][0] - t * dx).hypot(z - seg[0][2] - t * dz));
        }
        expected[id] = if distance >= 6. {
            outside += 1;
            grid[id]
        } else if distance <= 1. {
            0.
        } else {
            let u = (distance - 1.) / 5.;
            (f64::from(grid[id]) * (10. * u.powi(3) - 15. * u.powi(4) + 6. * u.powi(5))) as f32
        };
        if distance >= 6. {
            assert_eq!(decoded.heights[id].to_bits(), grid[id].to_bits());
        }
        assert!((decoded.heights[id] - expected[id]).abs() < 1e-6);
        changed += usize::from(decoded.heights[id].to_bits() != grid[id].to_bits());
    }
    assert!(outside > 0 && changed > 0);
    println!(
        "actual planned grade independently checked all 25 samples: changed={changed} outside={outside}, values={:?}",
        decoded.heights
    );
    // Actual read-only CLI blocked/no-route/cap controls, no partial stdout.
    let reject = |extra: &[&str]| -> EngineResult<std::process::Output> {
        let mut cmd = Command::new(bin);
        cmd.arg("plan-corridor").arg(&input).args([
            "--corner",
            "0,0",
            "--spacing",
            "4",
            "--start-grid",
            "0,2",
            "--goal-grid",
            "4,2",
            "--max-grade",
            "0.25",
            "--grade-weight",
            "2",
            "--max-samples",
            "25",
            "--max-work",
            "150",
            "--max-points",
            "25",
        ]);
        cmd.args(extra)
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))
    };
    for flags in [
        &["--blocked-sample", "22"][..],
        &["--blocked-sample", "10"][..],
        &["--blocked-sample", "25"][..],
        &["--max-work", "1"][..],
    ] {
        let out = reject(flags)?;
        assert!(!out.status.success() && out.stdout.is_empty());
    }
    assert_eq!(fs::read(&input).unwrap(), original);

    // Independent brute-force cross-product oracle over the actual graded
    // canonical triangle grid, then ask the new read-only audit capability.
    let mut expected_faces = BTreeMap::new();
    for z in 0..4 {
        for x in 0..4 {
            let a = z * 5 + x;
            let b = a + 1;
            let c = a + 5;
            let d = c + 1;
            for (triangle, face) in [[a, c, d], [a, d, b]].into_iter().enumerate() {
                if !ids
                    .windows(2)
                    .any(|edge| face.contains(&edge[0]) && face.contains(&edge[1]))
                {
                    continue;
                }
                let point = |id: usize| {
                    DVec3::new(
                        (id % 5) as f64 * 4.,
                        f64::from(decoded.heights[id]),
                        (id / 5) as f64 * 4.,
                    )
                };
                let n = (point(face[1]) - point(face[0])).cross(point(face[2]) - point(face[0]));
                expected_faces.insert((z * 4 + x) * 2 + triangle, n.x.hypot(n.z) / n.y.abs());
            }
        }
    }
    let maximum = expected_faces.values().copied().fold(0.0_f64, f64::max);
    let violating = expected_faces.values().filter(|&&v| v > 1.).count();
    assert!(maximum > 1. && violating > 0);
    println!(
        "actual graded planner independent raw incident-face oracle: faces={} violating={violating} maximum={maximum}, actual longitudinal grade0",
        expected_faces.len()
    );
    let mut audit = Command::new(bin);
    audit.arg("audit-corridor-surface").arg(&output).args([
        "--corner",
        "0,0",
        "--spacing",
        "4",
        "--max-face-grade",
        "1",
        "--max-samples",
        "25",
        "--max-segments",
        "24",
        "--max-faces",
        "48",
    ]);
    for id in &ids {
        audit.arg("--sample-id").arg(id.to_string());
    }
    let audited = audit.output().map_err(|e| EngineError::Io(e.to_string()))?;
    println!(
        "actual audit-corridor-surface exit={:?} stdout={} stderr={}",
        audited.status.code(),
        String::from_utf8_lossy(&audited.stdout),
        String::from_utf8_lossy(&audited.stderr)
    );
    assert!(
        audited.status.success(),
        "explicit authored corridor incident-face diagnostic capability: {}",
        String::from_utf8_lossy(&audited.stderr)
    );
    let diagnostic: serde_json::Value = serde_json::from_slice(&audited.stdout).unwrap();
    assert_eq!(diagnostic["passed"], false);
    assert_eq!(diagnostic["max_edge_grade"].as_f64(), Some(0.));
    assert_eq!(
        diagnostic["unique_faces"].as_u64(),
        Some(expected_faces.len() as u64)
    );
    assert_eq!(
        diagnostic["violating_faces"].as_u64(),
        Some(violating as u64)
    );
    assert!((diagnostic["max_face_grade"].as_f64().unwrap() - maximum).abs() < 1e-12);
    let returned_faces = diagnostic["faces"].as_array().unwrap();
    assert_eq!(returned_faces.len(), expected_faces.len());
    let returned_ids: Vec<_> = returned_faces
        .iter()
        .map(|face| face["face_id"].as_u64().unwrap() as usize)
        .collect();
    assert_eq!(
        returned_ids,
        expected_faces.keys().copied().collect::<Vec<_>>()
    );
    for face in diagnostic["faces"].as_array().unwrap() {
        let id = face["face_id"].as_u64().unwrap() as usize;
        assert!((face["grade"].as_f64().unwrap() - expected_faces[&id]).abs() < 1e-12);
    }
    assert_eq!(
        audit
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?
            .stdout,
        audited.stdout
    );
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(
        fs::read(&output).unwrap(),
        encode_heightfield(5, 5, &decoded.heights)?
    );
    let cooker = PathBuf::from(bin).with_file_name(if cfg!(windows) {
        "pp-cook.exe"
    } else {
        "pp-cook"
    });
    if !cooker.is_file() {
        println!(
            "external cooker absent; build pp-cook for authored planner runtime/preview handoff"
        );
        return Ok(());
    }
    let world = serde_json::json!({"version":1,"cell_size":16.0,"chunks":[{"coord":[0,0],"terrain":{"heightfield":"terrain.ppfh","sample_spacing":4.0},"visual_assets":[],"active_assets":[]}]});
    let mut packs = Vec::new();
    for (label, bytes, heights) in [
        ("before", original.clone(), grid),
        ("after", fs::read(&output).unwrap(), expected),
    ] {
        let dir = temp.path.join(label);
        fs::create_dir(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
        fs::write(dir.join("terrain.ppfh"), bytes).map_err(|e| EngineError::Io(e.to_string()))?;
        fs::write(
            dir.join("planner.world-chunks.json"),
            serde_json::to_vec(&world).unwrap(),
        )
        .map_err(|e| EngineError::Io(e.to_string()))?;
        // Positive downward ray controls on centreline, changed shoulder
        // and untouched outside. Independent source/expected samples.
        let probe = format!(
            r#"
local function check(label,x,z,y)
  local h=host.raycast(x,40,z,0,-1,0,80)
  if h~=nil and h.entity_raw==0 and math.abs(h.py-y)<0.02 then host.set_flag(label,true) end
end
function on_init()
  if host.raycast(2,40,10,0,-1,0,80)==nil then host.set_flag("init_clear",true) end
end
function on_tick(_dt)
  check("center",2,10,0)
  check("shoulder",8,12,{})
  check("outside",8,0,{})
end
"#,
            heights[17], heights[2]
        );
        fs::write(dir.join("probe.luau"), probe).map_err(|e| EngineError::Io(e.to_string()))?;
        let pack = temp.path.join(format!("{label}.pppak"));
        let out = Command::new(&cooker)
            .args(["cook", "--input"])
            .arg(&dir)
            .arg("--output")
            .arg(&pack)
            .arg("--validate-refs")
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let out = Command::new(&cooker)
            .args(["verify", "--input"])
            .arg(&pack)
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "actual planner {label} cook/verify {}",
            String::from_utf8_lossy(&out.stdout)
        );
        let out = Command::new(bin)
            .arg("run")
            .arg(&pack)
            .args(["--camera", "8,2,8", "--ticks", "2"])
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["world_flags_set"], 4);
        assert_eq!(report["quarantined_scripts"], 0);
        println!(
            "actual planner {label} runtime centre0 shoulder{} outside{}: {report}",
            heights[17], heights[2]
        );
        packs.push(pack);
    }
    let route = Command::new(bin)
        .arg("terrain-route")
        .arg(&packs[1])
        .args([
            "--camera",
            "8,2,8",
            "--start",
            "0,0,8",
            "--goal",
            "16,0,8",
            "--max-snap",
            "0.05",
            "--max-slope",
            "45",
            "--max-triangles",
            "64",
            "--max-waypoints",
            "64",
        ])
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    // The original separate runtime query at exactly these endpoints, snap
    // and slope policy was observed to fail: edge grade zero does not imply
    // traversable adjacent triangles. Preserve that as a strict negative.
    assert!(!route.status.success() && route.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&route.stderr).contains("no navigable path between start and goal")
    );
    println!(
        "actual independent same-endpoint 45deg runtime route correctly rejects: {}",
        String::from_utf8_lossy(&route.stderr)
    );
    let same_side = Command::new(bin)
        .arg("terrain-route")
        .arg(&packs[1])
        .args([
            "--camera",
            "8,2,8",
            "--start",
            "0,0,2",
            "--goal",
            "3,0,10",
            "--max-snap",
            "0.05",
            "--max-slope",
            "45",
            "--max-triangles",
            "64",
            "--max-waypoints",
            "64",
        ])
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        same_side.status.success(),
        "{}",
        String::from_utf8_lossy(&same_side.stderr)
    );
    let same_side: serde_json::Value = serde_json::from_slice(&same_side.stdout).unwrap();
    assert!(same_side["waypoints"].as_array().unwrap().len() >= 2);
    println!(
        "actual independent same-side 45deg runtime route (not planner algorithm): {same_side}"
    );
    #[cfg(feature = "native-player")]
    {
        use pp_editor::{TerrainPreviewLimits, WindowMode, render_project_screenshot_with_terrain};
        let cfg = ProjectRunConfig {
            camera_position: [8., 20., 25.],
            ..ProjectRunConfig::default()
        };
        let mut shots = Vec::new();
        for (label, pack) in ["before", "after"].into_iter().zip(&packs) {
            let png = temp.path.join(format!("{label}.png"));
            let (render, terrain) = render_project_screenshot_with_terrain(
                pack,
                &cfg,
                WindowMode::Play,
                &png,
                320,
                180,
                TerrainPreviewLimits::default(),
            )?;
            assert_eq!(
                (
                    terrain.coordinates,
                    terrain.unique_grids,
                    terrain.unique_vertices,
                    terrain.submitted_triangles,
                    terrain.mesh_bytes
                ),
                (1, 1, 25, 32, 2184)
            );
            assert_eq!(render.gpu_leaks_bytes, 0);
            if let Some(dir) = std::env::var_os("PLAYPILOT_CORRIDOR_PLANNER_EVIDENCE_DIR") {
                let dir = PathBuf::from(dir);
                fs::create_dir_all(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
                fs::copy(&png, dir.join(format!("{label}.png")))
                    .map_err(|e| EngineError::Io(e.to_string()))?;
            }
            shots.push(fs::read(png).unwrap());
        }
        assert_ne!(shots[0], shots[1]);
        println!(
            "actual same-camera bare terrain planner before/after native PNG changes, both25 vertices/32 tris/2184B, teardown0"
        );
    }
    Ok(())
}

#[test]
fn authored_corridor_surface_audit_cli_axis_diagonal_controls() -> EngineResult<()> {
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let temp = TempDirGuard::new("surface_audit")?;
    let input = temp.path.join("face.ppfh");
    let heights = [0., 0., 4., 0.];
    let bytes = encode_heightfield(2, 2, &heights)?;
    fs::write(&input, &bytes).map_err(|e| EngineError::Io(e.to_string()))?;
    // Canonical diagonal a→d is flat in height while the a,c,d face
    // has an independent cross-product slope sqrt(8). a,d,b is level.
    let a = DVec3::new(0., 0., 0.);
    let c = DVec3::new(0., 4., 2.);
    let d = DVec3::new(2., 0., 2.);
    let n = (c - a).cross(d - a);
    let reference = n.x.hypot(n.z) / n.y.abs();
    assert_eq!(reference, 8.0_f64.sqrt());
    println!("independent raw diagonal slope oracle: edge0, face0 {reference}, face1 0");
    let audit = |ids: &[usize]| -> EngineResult<serde_json::Value> {
        let mut cmd = Command::new(bin);
        cmd.arg("audit-corridor-surface").arg(&input).args([
            "--corner",
            "0,0",
            "--spacing",
            "2",
            "--max-face-grade",
            "1",
            "--max-samples",
            "4",
            "--max-segments",
            "4",
            "--max-faces",
            "8",
        ]);
        for id in ids {
            cmd.arg("--sample-id").arg(id.to_string());
        }
        let out = cmd.output().map_err(|e| EngineError::Io(e.to_string()))?;
        println!(
            "actual axis/diagonal audit exit={:?} stdout={} stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success(),
            "explicit authored incident-face audit capability: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).map_err(|e| EngineError::Io(e.to_string()))
    };
    let diagonal = audit(&[0, 3])?;
    assert_eq!(diagonal["passed"], false);
    assert_eq!(diagonal["max_edge_grade"], 0.);
    assert_eq!(diagonal["unique_faces"], 2);
    assert_eq!(diagonal["violating_faces"], 1);
    assert!((diagonal["max_face_grade"].as_f64().unwrap() - reference).abs() < 1e-12);
    let axis = audit(&[0, 1])?;
    assert_eq!(axis["passed"], true);
    assert_eq!(axis["unique_faces"], 1);
    assert_eq!(axis["max_face_grade"], 0.);
    let repeated = audit(&[0, 3, 1, 0])?;
    assert_eq!(repeated["unique_faces"], 2);
    assert_eq!(fs::read(&input).unwrap(), bytes);

    // Malformed and bounded requests are unsuccessful without JSON output.
    for (ids, limit, faces) in [
        (&[1, 2][..], "1", "8"),
        (&[0, 0][..], "1", "8"),
        (&[0, 4][..], "1", "8"),
        (&[0, 3][..], "NaN", "8"),
        (&[0, 3][..], "1", "1"),
    ] {
        let mut cmd = Command::new(bin);
        cmd.arg("audit-corridor-surface").arg(&input).args([
            "--corner",
            "0,0",
            "--spacing",
            "2",
            "--max-face-grade",
            limit,
            "--max-samples",
            "4",
            "--max-segments",
            "4",
            "--max-faces",
            faces,
        ]);
        for id in ids {
            cmd.arg("--sample-id").arg(id.to_string());
        }
        let out = cmd.output().map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(!out.status.success() && out.stdout.is_empty());
    }
    assert_eq!(fs::read(&input).unwrap(), bytes);

    // Separate positive planar authored field, all incident faces slope .5.
    let dir = temp.path.join("plane");
    fs::create_dir(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
    let planar = dir.join("plane.ppfh");
    let plane_bytes = encode_heightfield(3, 3, &[0., 1., 2., 0., 1., 2., 0., 1., 2.])?;
    fs::write(&planar, &plane_bytes).map_err(|e| EngineError::Io(e.to_string()))?;
    let out = Command::new(bin)
        .arg("audit-corridor-surface")
        .arg(&planar)
        .args([
            "--corner",
            "0,0",
            "--spacing",
            "2",
            "--sample-id",
            "0",
            "--sample-id",
            "4",
            "--sample-id",
            "8",
            "--max-face-grade",
            "0.5",
            "--max-samples",
            "9",
            "--max-segments",
            "2",
            "--max-faces",
            "4",
        ])
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let positive: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(positive["passed"], true);
    assert_eq!(positive["max_face_grade"], 0.5);
    assert_eq!(positive["unique_faces"], 4);
    assert_eq!(positive["violating_faces"], 0);
    println!("actual separate positive planar audit equality: {positive}");
    let cooker = PathBuf::from(bin).with_file_name(if cfg!(windows) {
        "pp-cook.exe"
    } else {
        "pp-cook"
    });
    if !cooker.is_file() {
        println!(
            "external cooker absent; positive planar raw audit executed, cooked route control skipped"
        );
        return Ok(());
    }
    let world = serde_json::json!({"version":1,"cell_size":4.0,"chunks":[{"coord":[0,0],"terrain":{"heightfield":"plane.ppfh","sample_spacing":2.0},"visual_assets":[],"active_assets":[]}]});
    fs::write(
        dir.join("plane.world-chunks.json"),
        serde_json::to_vec(&world).unwrap(),
    )
    .map_err(|e| EngineError::Io(e.to_string()))?;
    let pack = temp.path.join("plane.pppak");
    let out = Command::new(&cooker)
        .args(["cook", "--input"])
        .arg(&dir)
        .arg("--output")
        .arg(&pack)
        .arg("--validate-refs")
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = Command::new(&cooker)
        .args(["verify", "--input"])
        .arg(&pack)
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    println!(
        "actual positive planar original cooker verify {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let route = Command::new(bin)
        .arg("terrain-route")
        .arg(&pack)
        .args([
            "--camera",
            "2,2,2",
            "--start",
            "0,0,0",
            "--goal",
            "4,2,4",
            "--max-snap",
            "0.05",
            "--max-slope",
            "45",
            "--max-triangles",
            "64",
            "--max-waypoints",
            "64",
        ])
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(
        route.status.success(),
        "{}",
        String::from_utf8_lossy(&route.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&route.stdout).unwrap();
    assert!(result["waypoints"].as_array().unwrap().len() >= 2);
    println!(
        "actual separate planar runtime route positive (not a raw audit certification) {result}"
    );
    assert_eq!(fs::read(&planar).unwrap(), plane_bytes);
    Ok(())
}

#[test]
fn authored_corridor_face_repair_cli_fixed_and_collateral_controls() -> EngineResult<()> {
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let temp = TempDirGuard::new("face_repair")?;
    let input = temp.path.join("isolated.ppfh");
    let output = temp.path.join("repaired.ppfh");
    let heights = [0., 0., -0.0, 4., 0., 0., 0., 0., 0.];
    let original = encode_heightfield(3, 3, &heights)?;
    fs::write(&input, &original).map_err(|e| EngineError::Io(e.to_string()))?;
    let face_slope = |h: &[f32], face: [usize; 3]| {
        let p =
            |id: usize| DVec3::new((id % 3) as f64 * 2., f64::from(h[id]), (id / 3) as f64 * 2.);
        let n = (p(face[1]) - p(face[0])).cross(p(face[2]) - p(face[0]));
        n.x.hypot(n.z) / n.y.abs()
    };
    assert_eq!(face_slope(&heights, [0, 3, 4]), 8.0_f64.sqrt());
    let repair = |source: &std::path::Path,
                  dest: &std::path::Path,
                  max_cut: &str,
                  mutable: usize|
     -> EngineResult<std::process::Output> {
        Command::new(bin)
            .arg("repair-corridor-faces")
            .arg(source)
            .arg("--output")
            .arg(dest)
            .args([
                "--corner",
                "0,0",
                "--spacing",
                "2",
                "--sample-id",
                "0",
                "--sample-id",
                "4",
                "--max-face-grade",
                "1",
                "--max-cut",
                max_cut,
                "--max-fill",
                "4",
                "--max-samples",
                "9",
                "--max-segments",
                "8",
                "--max-faces",
                "16",
                "--max-work",
                "128",
            ])
            .arg("--mutable-sample-id")
            .arg(mutable.to_string())
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))
    };
    let before = Command::new(bin)
        .arg("audit-corridor-surface")
        .arg(&input)
        .args([
            "--corner",
            "0,0",
            "--spacing",
            "2",
            "--sample-id",
            "0",
            "--sample-id",
            "4",
            "--max-face-grade",
            "1",
            "--max-samples",
            "9",
            "--max-segments",
            "8",
            "--max-faces",
            "16",
        ])
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(before.status.success());
    let audit: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
    assert_eq!(audit["passed"], false);
    assert_eq!(audit["max_edge_grade"], 0.);
    assert_eq!(audit["violating_faces"], 1);
    println!("actual isolated original raw audit: {audit}; independent diagonal face sqrt(8)");
    let result = repair(&input, &output, "4", 3)?;
    println!(
        "actual explicit repair exit={:?} stdout={} stderr={}",
        result.status.code(),
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        result.status.success(),
        "explicit constrained repair capability: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = fs::read(&output).unwrap();
    let decoded = pp_assets::decode_heightfield(&bytes)?;
    assert!(
        decoded.heights[3] > 14142.0_f32 / 10000.0
            && f64::from(decoded.heights[3]) <= 2.0_f64.sqrt()
    );
    assert!(face_slope(&decoded.heights, [0, 3, 4]) <= 1.);
    let mut next_up = decoded.heights.clone();
    next_up[3] = f32::from_bits(next_up[3].to_bits() + 1);
    assert!(face_slope(&next_up, [0, 3, 4]) > 1.);
    assert_eq!(face_slope(&decoded.heights, [0, 4, 1]), 0.);
    for (id, original_height) in heights.iter().enumerate() {
        if id != 3 {
            assert_eq!(decoded.heights[id].to_bits(), original_height.to_bits());
        }
    }
    for z in 0..2 {
        for x in 0..2 {
            let a = z * 3 + x;
            for face in [[a, a + 3, a + 4], [a, a + 4, a + 1]] {
                if face.contains(&3) {
                    assert!(
                        face_slope(&decoded.heights, face) <= face_slope(&heights, face).max(1.)
                    );
                }
            }
        }
    }
    let repeat = temp.path.join("repeat.ppfh");
    assert!(repair(&input, &repeat, "4", 3)?.status.success());
    assert_eq!(fs::read(&repeat).unwrap(), bytes);
    for (name, cut, mutable) in [
        ("limited", "1", 3),
        ("fixed", "4", 2),
        ("centerline", "4", 0),
    ] {
        let rejected = temp.path.join(format!("{name}.ppfh"));
        let r = repair(&input, &rejected, cut, mutable)?;
        assert!(!r.status.success() && !rejected.exists());
    }
    let collateral = temp.path.join("collateral.ppfh");
    let mut high_neighbor = heights;
    high_neighbor[6] = 8.;
    let collateral_bytes = encode_heightfield(3, 3, &high_neighbor)?;
    fs::write(&collateral, &collateral_bytes).unwrap();
    let mut local_candidate = high_neighbor;
    local_candidate[3] = decoded.heights[3];
    let old = face_slope(&high_neighbor, [3, 6, 7]);
    let new = face_slope(&local_candidate, [3, 6, 7]);
    assert!(new > old && old > 1.);
    println!("independent nonincident face collateral grade {old} -> {new}");
    let rejected = temp.path.join("collateral_rejected.ppfh");
    assert!(!repair(&collateral, &rejected, "4", 3)?.status.success() && !rejected.exists());
    assert_eq!(fs::read(&collateral).unwrap(), collateral_bytes);
    assert!(!repair(&input, &output, "4", 3)?.status.success());
    assert_eq!(fs::read(&output).unwrap(), bytes);
    let cooker = PathBuf::from(bin).with_file_name(if cfg!(windows) {
        "pp-cook.exe"
    } else {
        "pp-cook"
    });
    if cooker.is_file() {
        let mut packs = Vec::new();
        for (name, raw, h) in [
            ("before", &original, heights[3]),
            ("after", &bytes, decoded.heights[3]),
        ] {
            let dir = temp.path.join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("terrain.ppfh"), raw).unwrap();
            let world = serde_json::json!({"version":1,"cell_size":4.0,"chunks":[{"coord":[0,0],"terrain":{"heightfield":"terrain.ppfh","sample_spacing":2.0},"visual_assets":[],"active_assets":[]}]});
            fs::write(
                dir.join("repair.world-chunks.json"),
                serde_json::to_vec(&world).unwrap(),
            )
            .unwrap();
            let probe = format!(
                r#"
function on_tick(_dt)
  local function check(name,x,z,y)
    local hit=host.raycast(x,20,z,0,-1,0,40)
    if hit~=nil and hit.entity_raw==0 and math.abs(hit.py-y)<0.02 then host.set_flag(name,true) end
  end
  check("centerline",1,1,0)
  check("changed",0,2,{h})
  check("interior",0.5,1.5,{})
  check("outside",4,4,0)
end
"#,
                h * 0.5
            );
            fs::write(dir.join("probe.luau"), probe).unwrap();
            let pack = temp.path.join(format!("{name}.pppak"));
            let cook = Command::new(&cooker)
                .args(["cook", "--input"])
                .arg(&dir)
                .arg("--output")
                .arg(&pack)
                .arg("--validate-refs")
                .output()
                .unwrap();
            assert!(
                cook.status.success(),
                "{}",
                String::from_utf8_lossy(&cook.stderr)
            );
            let verify = Command::new(&cooker)
                .args(["verify", "--input"])
                .arg(&pack)
                .output()
                .unwrap();
            assert!(verify.status.success());
            let runtime = Command::new(bin)
                .arg("run")
                .arg(&pack)
                .args(["--camera", "2,2,2", "--ticks", "2"])
                .output()
                .unwrap();
            assert!(
                runtime.status.success(),
                "{}",
                String::from_utf8_lossy(&runtime.stderr)
            );
            let report: serde_json::Value = serde_json::from_slice(&runtime.stdout).unwrap();
            assert_eq!(report["world_flags_set"], 4);
            assert_eq!(report["quarantined_scripts"], 0);
            println!(
                "actual repaired terrain {name} cook/verify {} physics rays vertex {h} and midpoint {}, {report}",
                String::from_utf8_lossy(&verify.stdout),
                h * 0.5
            );
            packs.push(pack);
        }
        let route = Command::new(bin)
            .arg("terrain-route")
            .arg(&packs[1])
            .args([
                "--camera",
                "2,2,2",
                "--start",
                "0,0,0",
                "--goal",
                "2,0,2",
                "--max-snap",
                "0.05",
                "--max-slope",
                "45",
                "--max-triangles",
                "64",
                "--max-waypoints",
                "64",
            ])
            .output()
            .unwrap();
        assert!(route.status.success());
        let route_json: serde_json::Value = serde_json::from_slice(&route.stdout).unwrap();
        assert_eq!(route_json["walkable_polygons"], 8);
        assert_eq!(
            route_json["waypoints"],
            serde_json::json!([[0., 0., 0.], [2., 0., 2.]])
        );
        println!(
            "separate actual repaired route exit {:?}: {} {}",
            route.status.code(),
            String::from_utf8_lossy(&route.stdout),
            String::from_utf8_lossy(&route.stderr)
        );
        #[cfg(feature = "native-player")]
        {
            use pp_editor::{
                TerrainPreviewLimits, WindowMode, render_project_screenshot_with_terrain,
            };
            let cfg = ProjectRunConfig {
                camera_position: [2., 7., 9.],
                ..ProjectRunConfig::default()
            };
            let mut shots = Vec::new();
            for (name, pack) in ["before", "after"].into_iter().zip(&packs) {
                let png = temp.path.join(format!("{name}.png"));
                let (render, terrain) = render_project_screenshot_with_terrain(
                    pack,
                    &cfg,
                    WindowMode::Play,
                    &png,
                    320,
                    180,
                    TerrainPreviewLimits::default(),
                )?;
                assert_eq!(
                    (
                        terrain.coordinates,
                        terrain.unique_grids,
                        terrain.unique_vertices,
                        terrain.submitted_triangles,
                        terrain.mesh_bytes
                    ),
                    (1, 1, 9, 8, 744)
                );
                assert_eq!(render.gpu_leaks_bytes, 0);
                if let Some(dir) = std::env::var_os("PLAYPILOT_CORRIDOR_REPAIR_EVIDENCE_DIR") {
                    let dir = PathBuf::from(dir);
                    fs::create_dir_all(&dir).unwrap();
                    fs::copy(&png, dir.join(format!("{name}.png"))).unwrap();
                }
                shots.push(fs::read(png).unwrap());
            }
            assert_ne!(shots[0], shots[1]);
            println!(
                "actual native same-camera before/after neutral terrain PNG differs, 9 vertices/8 tris/744B each, teardown zero"
            );
        }
    } else {
        println!(
            "external cooker unavailable; raw repair executed, cooked/native controls skipped"
        );
    }
    assert_eq!(fs::read(&input).unwrap(), original);
    Ok(())
}

#[test]
fn authored_corridor_face_repair_ridge_independent_oracle() -> EngineResult<()> {
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let temp = TempDirGuard::new("face_repair_ridge")?;
    let input = temp.path.join("ridge.ppfh");
    let graded = temp.path.join("graded.ppfh");
    let mut raw = [0.0_f32; 25];
    for id in [2, 7, 12, 17] {
        raw[id] = 12.;
    }
    let original = encode_heightfield(5, 5, &raw)?;
    fs::write(&input, &original).unwrap();
    let plan = Command::new(bin)
        .arg("plan-corridor")
        .arg(&input)
        .args([
            "--corner",
            "0,0",
            "--spacing",
            "4",
            "--start-grid",
            "0,2",
            "--goal-grid",
            "4,2",
            "--max-grade",
            "0.25",
            "--grade-weight",
            "2",
            "--max-samples",
            "25",
            "--max-work",
            "150",
            "--max-points",
            "25",
        ])
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(plan.status.success());
    let plan: serde_json::Value = serde_json::from_slice(&plan.stdout).unwrap();
    let ids: Vec<usize> = serde_json::from_value(plan["sample_ids"].clone()).unwrap();
    let points: Vec<[f64; 3]> = serde_json::from_value(plan["points"].clone()).unwrap();
    assert_eq!(ids, [10, 16, 22, 23, 18, 13, 14]);
    let mut grade = Command::new(bin);
    grade
        .arg("grade-corridor")
        .arg(&input)
        .arg("--output")
        .arg(&graded)
        .args([
            "--corner",
            "0,0",
            "--spacing",
            "4",
            "--core-half-width",
            "1",
            "--outer-half-width",
            "6",
            "--max-samples",
            "25",
            "--max-segments",
            "24",
            "--max-work",
            "600",
        ]);
    for [x, y, z] in points {
        grade.arg("--point").arg(format!("{x},{y},{z}"));
    }
    let result = grade.output().map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(result.status.success());
    let bytes = fs::read(&graded).unwrap();
    let original_grid = pp_assets::decode_heightfield(&bytes)?.heights;
    assert_eq!(original_grid[12].to_bits(), 8.19072_f32.to_bits());
    assert_eq!(original_grid[17].to_bits(), 3.12016_f32.to_bits());
    let slope = |h: &[f32], f: [usize; 3]| {
        let p =
            |id: usize| DVec3::new((id % 5) as f64 * 4., f64::from(h[id]), (id / 5) as f64 * 4.);
        let n = (p(f[1]) - p(f[0])).cross(p(f[2]) - p(f[0]));
        n.x.hypot(n.z) / n.y.abs()
    };
    // Since all route heights are zero, use independent unit-height
    // plane slopes to compute symmetric admitted intervals directly.
    let mut faces = BTreeMap::new();
    let mut bounds = BTreeMap::<usize, f64>::new();
    let mut incident = Vec::new();
    for z in 0..4 {
        for x in 0..4 {
            let a = z * 5 + x;
            for (k, f) in [[a, a + 5, a + 6], [a, a + 6, a + 1]]
                .into_iter()
                .enumerate()
            {
                let id = 2 * (z * 4 + x) + k;
                faces.insert(id, f);
                if !ids
                    .windows(2)
                    .any(|e| f.contains(&e[0]) && f.contains(&e[1]))
                {
                    continue;
                }
                incident.push(id);
                let free: Vec<_> = f.into_iter().filter(|j| !ids.contains(j)).collect();
                assert!(free.len() <= 1);
                if let Some(&j) = free.first() {
                    let mut unit = [0.; 25];
                    unit[j] = 1.;
                    let bound = 1. / slope(&unit, f);
                    bounds
                        .entry(j)
                        .and_modify(|b| *b = b.min(bound))
                        .or_insert(bound);
                    println!(
                        "ridge incident {id} third {j} interval [{},{}], before {}",
                        -bound,
                        bound,
                        slope(&original_grid, f)
                    );
                } else {
                    assert!(slope(&original_grid, f) <= 1.);
                }
            }
        }
    }
    assert_eq!(incident, [14, 16, 17, 21, 22, 23, 26, 27, 28, 29, 30]);
    assert_eq!(bounds[&12], 4.);
    assert!((bounds[&17] - 8.0_f64.sqrt()).abs() < 1e-12);
    let mut proposed = original_grid.clone();
    for j in [12, 17] {
        let upper = bounds[&j];
        let mut candidate = upper as f32;
        if f64::from(candidate) > upper {
            candidate = f32::from_bits(candidate.to_bits() - 1);
        }
        assert!(f64::from(original_grid[j] - candidate) < 5.);
        proposed[j] = candidate;
        assert!(f64::from(f32::from_bits(candidate.to_bits() + 1)) > upper);
    }
    let mut touched = Vec::new();
    let mut violations = Vec::new();
    for (&id, &f) in &faces {
        let a = slope(&original_grid, f);
        let b = slope(&proposed, f);
        if incident.contains(&id) {
            assert!(b <= 1.);
        } else if f.contains(&12) || f.contains(&17) {
            touched.push(id);
            if b > a.max(1.) {
                violations.push(id);
            }
            println!("ridge collateral face {id}, {a} -> {b}");
        }
    }
    assert_eq!(touched, [10, 11, 12, 18, 19, 20]);
    assert_eq!(violations, [11]);
    println!(
        "actual ridge independent nearest candidates 12={} 17={}, collateral violation face11; this local candidate rejected, not global infeasibility",
        proposed[12], proposed[17]
    );
    let rejected = temp.path.join("ridge-repair.ppfh");
    let mut repair = Command::new(bin);
    repair
        .arg("repair-corridor-faces")
        .arg(&graded)
        .arg("--output")
        .arg(&rejected)
        .args([
            "--corner",
            "0,0",
            "--spacing",
            "4",
            "--mutable-sample-id",
            "12",
            "--mutable-sample-id",
            "17",
            "--max-face-grade",
            "1",
            "--max-cut",
            "5",
            "--max-fill",
            "0",
            "--max-samples",
            "25",
            "--max-segments",
            "24",
            "--max-faces",
            "48",
            "--max-work",
            "600",
        ]);
    for id in ids {
        repair.arg("--sample-id").arg(id.to_string());
    }
    let out = repair
        .output()
        .map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(!out.status.success() && out.stdout.is_empty() && !rejected.exists());
    assert!(String::from_utf8_lossy(&out.stderr).contains("collateral face 11 rejected"));
    println!(
        "actual ridge rejection: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(fs::read(&input).unwrap(), original);
    assert_eq!(fs::read(&graded).unwrap(), bytes);
    Ok(())
}
