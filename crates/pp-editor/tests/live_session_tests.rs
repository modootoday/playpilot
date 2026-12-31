#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use pp_assets::{
    AssetId, AssetKind, MaterialAssetChunk, MeshAssetBinding, MeshAssetChunk, MeshVertex,
    NodeWorldTransform, PakWriter, SceneAssetBindings, SceneNodeBinding, TextureAssetChunk,
    TexturePixelFormat, encode_heightfield, encode_material, encode_mesh,
    encode_scene_bindings_with_transforms, encode_texture,
};
use pp_base::{DVec3, EngineError, EngineResult};
use pp_editor::{
    LiveProjectSession, ProjectRunConfig, SceneBlueprint, SceneEntityEntry, StudioProject,
};
use pp_world::{BAKED_WORLD_VERSION, BakedTerrain, BakedWorld, BakedWorldChunk};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> EngineResult<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "playpilot_live_{prefix}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).map_err(|err| EngineError::Io(err.to_string()))?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn live_session_project_dir_edit_pick_undo_redo_save_and_hot_reload() -> EngineResult<()> {
    let temp = TempDirGuard::new("edit_flow")?;
    let proj_dir = temp.path.join("studio_edit_proj");
    let _ = StudioProject::scaffold(&proj_dir, "studio-edit", "Studio Edit Test")?;

    let cfg = ProjectRunConfig {
        ticks: 1,
        camera_position: [0.0, 2.0, 6.0],
        ..ProjectRunConfig::default()
    };
    let mut session = LiveProjectSession::open_project_dir(&proj_dir, &cfg)?;
    assert!(session.is_editable());
    assert_eq!(session.source_kind(), "project_dir");

    // Spawn a second entity offset from the starter root (id=1 at origin) and pick it directly.
    session.camera_mut().target = DVec3::new(4.0, 0.0, 0.0);
    let spawned_id = session.spawn_entity_in_front_of_camera()?;
    assert_eq!(session.selected_entity_id(), Some(spawned_id));
    let picked = session.pick_entity(0.0, 0.0, 16.0 / 9.0);
    assert_eq!(picked, Some(spawned_id));

    // Commit transform edit, verify undo/redo round-trip, and persist to disk.
    session.commit_selected_transform([3.5, 1.25, -2.0], 45.0, 1.5)?;
    let moved = session
        .blueprint_entities_world()
        .into_iter()
        .find(|(id, _, _)| *id == spawned_id);
    assert!(moved.is_some());
    if let Some((_, _, t)) = moved {
        assert!((t.position.x - 3.5).abs() < 1e-6);
        assert!((t.position.y - 1.25).abs() < 1e-6);
        assert!((t.scale.x - 1.5).abs() < 1e-5);
    }

    let undone = session.undo()?;
    assert!(undone.is_some());
    let after_undo = session
        .blueprint_entities_world()
        .into_iter()
        .find(|(id, _, _)| *id == spawned_id);
    if let Some((_, _, t)) = after_undo {
        assert!((t.position.x - 4.0).abs() < 1e-6);
    }

    let redone = session.redo()?;
    assert!(redone.is_some());
    session.save_project()?;

    // Re-open project from disk and confirm the edited entity persisted.
    let reopened = StudioProject::open(&proj_dir)?;
    let persisted = reopened
        .session()
        .document()
        .blueprint
        .entities
        .iter()
        .find(|e| e.id == spawned_id);
    assert!(persisted.is_some());
    if let Some(entry) = persisted {
        assert!((entry.position[0] - 3.5).abs() < 1e-6);
    }

    // Modify starter script on disk and verify live hot reload without quarantine.
    let script_path = proj_dir.join("scripts/main.luau");
    let updated_script = r#"--!strict
function on_tick(dt: number): string
    host.set_flag("hot_reloaded", true)
    return string.format("reloaded=%.4f", dt)
end
"#;
    fs::write(&script_path, updated_script).map_err(|err| EngineError::Io(err.to_string()))?;
    let reloaded = session.reload_scripts_from_disk()?;
    assert_eq!(reloaded, 1);
    let tick = session.step_fixed_tick()?;
    assert_eq!(tick.quarantined_scripts, 0);
    assert!(session.script_status_summary().contains("reloads=1"));
    assert!(session.script_status_summary().contains("flags=1"));
    Ok(())
}

#[test]
fn live_session_pak_with_cooked_scene_streaming_and_readonly_guards() -> EngineResult<()> {
    let temp = TempDirGuard::new("pak_stream")?;
    let pak_path = temp.path.join("live_bundle.pppak");

    let mut bp = SceneBlueprint::new("live_pak_scene");
    bp.entities.push(SceneEntityEntry::from_transform(
        1,
        "Prop",
        pp_base::WorldTransform::from_position(DVec3::new(0.0, 0.0, 0.0)),
    ));
    let bp_json = bp.serialize()?;

    let script_src = r#"--!strict
function on_tick(dt: number): string
    host.play_audio_3d("parry_chime", 1.0, 0.0, 0.0, 0.5, 1.0)
    local _hit = host.raycast(0.0, 0.0, 5.0, 0.0, 0.0, -1.0, 20.0)
    return string.format("dt=%.4f", dt)
end
"#;

    let mesh_id = AssetId::from_path("meshes/tri.ppmesh");
    let tex_id = AssetId::from_path("textures/tri.pptex");
    let mat_id = AssetId::from_path("materials/tri.ppmat");
    let bind_id = AssetId::from_path("scenes/tri.ppbindings");
    let hf_id = AssetId::from_path("terrain/chunk_0_0.ppfh");
    let world_id = AssetId::from_path("worlds/main.ppworld");

    let mesh_bytes = encode_mesh(&MeshAssetChunk {
        name: "tri".to_owned(),
        vertices: vec![
            MeshVertex {
                pos: [-1.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                ..MeshVertex::default()
            },
            MeshVertex {
                pos: [1.0, 0.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                ..MeshVertex::default()
            },
            MeshVertex {
                pos: [0.0, 2.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                ..MeshVertex::default()
            },
        ],
        indices: vec![0, 1, 2],
        material_index: 0,
        bounds_center: [0.0, 0.7, 0.0],
        bounds_radius: 1.6,
        skinned: false,
    })?;
    let tex_bytes = encode_texture(&TextureAssetChunk {
        width: 1,
        height: 1,
        format: TexturePixelFormat::Rgba8UnormSrgb,
        mips: vec![vec![210, 190, 165, 255]],
    })?;
    let mat_bytes = encode_material(&MaterialAssetChunk {
        albedo: Some(tex_id),
        ..MaterialAssetChunk::default()
    })?;
    let bindings = SceneAssetBindings {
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
    };
    let mut transforms: BTreeMap<u32, NodeWorldTransform> = BTreeMap::new();
    transforms.insert(
        0,
        [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 2.5, 0.0, -1.5, 1.0,
        ],
    );
    let bind_bytes = encode_scene_bindings_with_transforms(&bindings, &transforms)?;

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
        .map_err(|err| EngineError::Internal(format!("serialize world: {err}")))?;

    let mut writer = PakWriter::new();
    writer.add_entry(
        AssetId::from_path("scene.blueprint.json"),
        AssetKind::Scene,
        "scene.blueprint.json",
        bp_json.into_bytes(),
    )?;
    writer.add_entry(
        AssetId::from_path("scripts/main.luau"),
        AssetKind::Script,
        "scripts/main.luau",
        script_src.as_bytes().to_vec(),
    )?;
    writer.add_entry(mesh_id, AssetKind::Mesh, "meshes/tri.ppmesh", mesh_bytes)?;
    writer.add_entry(tex_id, AssetKind::Texture, "textures/tri.pptex", tex_bytes)?;
    writer.add_entry(
        mat_id,
        AssetKind::Material,
        "materials/tri.ppmat",
        mat_bytes,
    )?;
    writer.add_entry(
        bind_id,
        AssetKind::Scene,
        "scenes/tri.ppbindings",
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
        ticks: 2,
        stream_budget_bytes: 16 * 1024 * 1024,
        render_frames: 1,
        camera_position: [0.0, 2.0, 6.0],
    };
    let mut session = LiveProjectSession::open_pak_file(&pak_path, &cfg)?;
    assert!(!session.is_editable());
    assert_eq!(session.cooked_scenes().len(), 1);
    assert!(session.world_loader().is_some());

    let out = session.step_fixed_tick()?;
    assert_eq!(out.ticks_executed, 1);
    assert_eq!(out.world_chunks_loaded, 1);
    assert_eq!(out.quarantined_scripts, 0);
    assert_eq!(out.audio_cues.len(), 1);
    assert_eq!(out.audio_cues[0].cue_id, "parry_chime");
    assert!(out.resolver_report.is_some());
    assert!(session.raycasts_served() >= 1);

    // Read-only `.pppak` sessions cleanly reject editing mutations.
    assert!(session.spawn_entity_in_front_of_camera().is_err());
    assert!(
        session
            .commit_selected_transform([1.0, 0.0, 0.0], 0.0, 1.0)
            .is_err()
    );
    assert!(session.undo().is_err());
    assert!(session.redo().is_err());
    assert!(session.save_project().is_err());
    assert!(session.reload_scripts_from_disk().is_err());
    Ok(())
}

#[test]
fn playpilot_cli_edit_and_windowed_flags_validate_cleanly() -> EngineResult<()> {
    let bin = env!("CARGO_BIN_EXE_playpilot");
    let temp = TempDirGuard::new("cli_flags")?;
    let proj_dir = temp.path.join("flag_proj");
    let _ = StudioProject::scaffold(&proj_dir, "flag-proj", "Flag Project")?;

    // Missing directory for `edit`.
    let missing = Command::new(bin)
        .args(["edit"])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(!missing.status.success());

    // Conflicting `--windowed` and `--render-screenshot` on `run`.
    let conflict = Command::new(bin)
        .args([
            "run",
            &proj_dir.to_string_lossy(),
            "--windowed",
            "--render-screenshot",
            "out.png",
        ])
        .output()
        .map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(!conflict.status.success());
    let stderr = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        stderr.contains("cannot be combined"),
        "unexpected stderr: {stderr}"
    );

    // Without `native-player`, `--windowed` returns an explicit feature-gate message.
    if !cfg!(feature = "native-player") {
        let gated = Command::new(bin)
            .args(["run", &proj_dir.to_string_lossy(), "--windowed"])
            .output()
            .map_err(|err| EngineError::Io(err.to_string()))?;
        assert!(!gated.status.success());
        let gerr = String::from_utf8_lossy(&gated.stderr);
        assert!(gerr.contains("native-player"), "unexpected stderr: {gerr}");
    }
    Ok(())
}

#[test]
fn failed_disk_reload_preserves_live_script_effects() -> EngineResult<()> {
    let temp = TempDirGuard::new("reload_effects")?;
    let project = temp.path.join("reload_effects_project");
    let _ = StudioProject::scaffold(&project, "reload-effects", "Reload Effects")?;
    let path = project.join("scripts/main.luau");
    let old = r#"
host.set_flag("existing", true)
function on_tick(dt)
    if host.get_flag("existing") and not host.get_flag("candidate") then
        host.play_audio("old_tick")
    else
        host.play_audio("unexpected_flag")
    end
end
"#;
    fs::write(&path, old).map_err(|err| EngineError::Io(err.to_string()))?;
    let mut session = LiveProjectSession::open_project_dir(&project, &ProjectRunConfig::default())?;
    let first = session.step_fixed_tick()?;
    assert_eq!(
        first
            .audio_cues
            .iter()
            .map(|cue| cue.cue_id.as_str())
            .collect::<Vec<_>>(),
        ["old_tick"]
    );
    assert!(
        session
            .script_status_summary()
            .contains("reloads=0 flags=1")
    );
    let original_fov = session.camera().fov_deg;
    let prior_queries = session.raycasts_served();

    let broken = r#"
host.set_flag("existing", false)
host.set_flag("candidate", true)
assert(host.get_flag("candidate"))
host.play_audio("candidate_init")
host.camera_set_fov(100)
host.trigger_anim(0, 1, "candidate_animation", 0)
host.log("warn", "intentional candidate error")
host.raycast(0, 3, 0, 0, -1, 0, 10)
error("candidate initialization failed")
"#;
    fs::write(&path, broken).map_err(|err| EngineError::Io(err.to_string()))?;
    let err = session
        .reload_scripts_from_disk()
        .expect_err("candidate must fail");
    assert!(err.to_string().contains("candidate initialization failed"));
    let after_error = session.script_status_summary();
    let next = session.step_fixed_tick()?;
    let cues = next
        .audio_cues
        .iter()
        .map(|cue| cue.cue_id.as_str())
        .collect::<Vec<_>>();
    println!(
        "failed disk reload: error={err}; before_fov={original_fov}; after_fov={}; cues={cues:?}; anim={}; status_before_tick={after_error}; after_tick={}; queries={}->{}",
        session.camera().fov_deg,
        next.anim_triggers,
        session.script_status_summary(),
        prior_queries,
        session.raycasts_served()
    );
    assert_eq!(next.active_scripts, 1);
    assert_eq!(next.quarantined_scripts, 0);
    assert_eq!(session.raycasts_served(), prior_queries + 1);
    assert_eq!(cues, ["old_tick"]);
    assert_eq!(next.anim_triggers, 0);
    assert_eq!(session.camera().fov_deg, original_fov);
    assert!(
        session
            .script_status_summary()
            .contains("reloads=0 flags=1")
    );
    let next = session.step_fixed_tick()?;
    assert_eq!(
        next.audio_cues
            .iter()
            .map(|cue| cue.cue_id.as_str())
            .collect::<Vec<_>>(),
        ["old_tick"]
    );

    let valid = r#"
host.set_flag("candidate", true)
assert(host.get_flag("candidate"))
host.play_audio("committed_init")
host.camera_set_fov(80)
host.trigger_anim(0, 1, "committed_animation", 0)
function on_tick(dt)
    if host.get_flag("candidate") then host.play_audio("new_tick") end
end
"#;
    fs::write(&path, valid).map_err(|err| EngineError::Io(err.to_string()))?;
    assert_eq!(session.reload_scripts_from_disk()?, 1);
    let next = session.step_fixed_tick()?;
    let cues = next
        .audio_cues
        .iter()
        .map(|cue| cue.cue_id.as_str())
        .collect::<Vec<_>>();
    println!(
        "valid disk reload: cues={cues:?} fov={} anim={} status={}",
        session.camera().fov_deg,
        next.anim_triggers,
        session.script_status_summary()
    );
    assert_eq!(cues, ["committed_init", "new_tick"]);
    assert_eq!(next.anim_triggers, 1);
    assert_eq!(session.camera().fov_deg, 80.0);
    assert!(
        session
            .script_status_summary()
            .contains("reloads=1 flags=2")
    );
    let next = session.step_fixed_tick()?;
    assert_eq!(
        next.audio_cues
            .iter()
            .map(|cue| cue.cue_id.as_str())
            .collect::<Vec<_>>(),
        ["new_tick"]
    );
    assert_eq!(next.anim_triggers, 0);
    Ok(())
}

#[test]
fn live_save_rejects_stale_external_script_without_writing_project() -> EngineResult<()> {
    let temp = TempDirGuard::new("save_conflict")?;
    let root = temp.path.join("save_conflict_project");
    let _ = StudioProject::scaffold(&root, "save-conflict", "Save Conflict")?;
    let path = root.join(pp_editor::DEFAULT_STARTER_SCRIPT);
    let manifest = root.join(pp_editor::PROJECT_MANIFEST_FILENAME);
    let scene = root.join(pp_editor::DEFAULT_ENTRY_SCENE);
    let a = "function on_tick(dt) host.play_audio('source_a') end\n";
    let b = "function on_tick(dt) host.play_audio('source_b') end\n";
    let c = "error('candidate_c')\n";
    fs::write(&path, a).map_err(|e| EngineError::Io(e.to_string()))?;
    let mut live = LiveProjectSession::open_project_dir(&root, &ProjectRunConfig::default())?;
    let first = live.step_fixed_tick()?;
    assert_eq!(first.audio_cues[0].cue_id, "source_a");
    fs::write(&path, b).map_err(|e| EngineError::Io(e.to_string()))?;
    assert_eq!(live.reload_scripts_from_disk()?, 1);
    assert_eq!(live.step_fixed_tick()?.audio_cues[0].cue_id, "source_b");
    live.select_entity(Some(1));
    live.commit_selected_transform([3.0, 0.0, 0.0], 0.0, 1.0)?;
    let _ = live.undo()?;
    let _ = live.redo()?;
    let history = live.history_counts();
    let entities = live.blueprint_entities_world();
    let before_manifest = fs::read(&manifest).map_err(|e| EngineError::Io(e.to_string()))?;
    let before_scene = fs::read(&scene).map_err(|e| EngineError::Io(e.to_string()))?;
    let result = live.save_project();
    let after_script = fs::read(&path).map_err(|e| EngineError::Io(e.to_string()))?;
    let after_manifest = fs::read(&manifest).map_err(|e| EngineError::Io(e.to_string()))?;
    let after_scene = fs::read(&scene).map_err(|e| EngineError::Io(e.to_string()))?;
    println!(
        "stale external B: save_ok={} script_kept={} old_a_overwrote={} manifest_equal={} scene_equal={} history={history:?}",
        result.is_ok(),
        after_script == b.as_bytes(),
        after_script == a.as_bytes(),
        after_manifest == before_manifest,
        after_scene == before_scene
    );
    assert_eq!(
        after_script,
        b.as_bytes(),
        "ordinary scene save must not overwrite external B"
    );
    assert_eq!(after_manifest, before_manifest);
    assert_eq!(after_scene, before_scene);
    let err = result.expect_err("stale managed script must block Save");
    assert!(err.to_string().contains(pp_editor::DEFAULT_STARTER_SCRIPT));
    assert_eq!(live.history_counts(), history);
    assert_eq!(live.blueprint_entities_world(), entities);
    assert_eq!(live.step_fixed_tick()?.audio_cues[0].cue_id, "source_b");

    fs::write(&path, c).map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(live.reload_scripts_from_disk().is_err());
    assert!(live.save_project().is_err());
    assert_eq!(
        fs::read(&path).map_err(|e| EngineError::Io(e.to_string()))?,
        c.as_bytes()
    );
    assert_eq!(
        fs::read(&manifest).map_err(|e| EngineError::Io(e.to_string()))?,
        before_manifest
    );
    assert_eq!(
        fs::read(&scene).map_err(|e| EngineError::Io(e.to_string()))?,
        before_scene
    );
    assert_eq!(live.history_counts(), history);
    assert_eq!(live.blueprint_entities_world(), entities);
    assert_eq!(live.step_fixed_tick()?.audio_cues[0].cue_id, "source_b");
    println!("failed candidate C stays on disk; running B and unsaved scene/history preserved");

    fs::write(&path, b).map_err(|e| EngineError::Io(e.to_string()))?;
    let mut reopened = LiveProjectSession::open_project_dir(&root, &ProjectRunConfig::default())?;
    assert_eq!(reopened.step_fixed_tick()?.audio_cues[0].cue_id, "source_b");
    reopened.select_entity(Some(1));
    reopened.commit_selected_transform([4.0, 0.0, 0.0], 0.0, 1.0)?;
    reopened.save_project()?;
    assert_eq!(
        fs::read(&path).map_err(|e| EngineError::Io(e.to_string()))?,
        b.as_bytes()
    );
    let saved = StudioProject::open(&root)?;
    assert_eq!(
        saved.session().document().blueprint.entities[0].position,
        [4.0, 0.0, 0.0]
    );
    println!("explicit reopen B, normal scene save succeeds and preserves script");
    Ok(())
}

#[test]
fn live_save_preserves_failed_external_reload_source() -> EngineResult<()> {
    let temp = TempDirGuard::new("failed_reload_save")?;
    let root = temp.path.join("failed_reload_project");
    let _ = StudioProject::scaffold(&root, "failed-reload-save", "Failed Reload Save")?;
    let path = root.join(pp_editor::DEFAULT_STARTER_SCRIPT);
    let a = "function on_tick(dt) host.play_audio('old') end\n";
    let c = "error('authoring candidate C')\n";
    fs::write(&path, a).map_err(|e| EngineError::Io(e.to_string()))?;
    let mut live = LiveProjectSession::open_project_dir(&root, &ProjectRunConfig::default())?;
    assert_eq!(live.step_fixed_tick()?.audio_cues[0].cue_id, "old");
    fs::write(&path, c).map_err(|e| EngineError::Io(e.to_string()))?;
    assert!(live.reload_scripts_from_disk().is_err());
    let result = live.save_project();
    let actual = fs::read(&path).map_err(|e| EngineError::Io(e.to_string()))?;
    println!(
        "failed external C: save_ok={} script_kept={} old_a_overwrote={}",
        result.is_ok(),
        actual == c.as_bytes(),
        actual == a.as_bytes()
    );
    assert_eq!(actual, c.as_bytes());
    assert!(result.is_err());
    assert_eq!(live.step_fixed_tick()?.audio_cues[0].cue_id, "old");
    Ok(())
}

#[test]
fn live_save_normalizes_line_endings_and_recreates_missing_script() -> EngineResult<()> {
    let temp = TempDirGuard::new("save_normalization")?;
    let root = temp.path.join("normalization_project");
    let _ = StudioProject::scaffold(&root, "save-normalization", "Save Normalization")?;
    let path = root.join(pp_editor::DEFAULT_STARTER_SCRIPT);
    let lf = "function on_tick(dt) host.play_audio('same') end\n";
    let crlf = lf.replace("\n", "\r\n");
    fs::write(&path, &crlf).map_err(|e| EngineError::Io(e.to_string()))?;
    let mut live = LiveProjectSession::open_project_dir(&root, &ProjectRunConfig::default())?;
    live.select_entity(Some(1));
    live.commit_selected_transform([1.0, 0.0, 0.0], 0.0, 1.0)?;
    live.save_project()?;
    assert_eq!(
        fs::read(&path).map_err(|e| EngineError::Io(e.to_string()))?,
        lf.as_bytes()
    );
    live.commit_selected_transform([2.0, 0.0, 0.0], 0.0, 1.0)?;
    live.save_project()?;
    assert_eq!(
        fs::read(&path).map_err(|e| EngineError::Io(e.to_string()))?,
        lf.as_bytes()
    );
    fs::remove_file(&path).map_err(|e| EngineError::Io(e.to_string()))?;
    live.save_project()?;
    assert_eq!(
        fs::read(&path).map_err(|e| EngineError::Io(e.to_string()))?,
        lf.as_bytes()
    );
    let reopened = StudioProject::open(&root)?;
    assert_eq!(
        reopened.session().document().blueprint.entities[0].position,
        [2.0, 0.0, 0.0]
    );
    println!(
        "ordinary CRLF first and second Save preserved logical source; missing embedded fallback recreated"
    );
    Ok(())
}

#[test]
fn live_save_checks_all_managed_files_but_authoring_remains_intentional() -> EngineResult<()> {
    use pp_editor::{AiStudioCommand, AiStudioCommandBatch, StudioScriptAttachment};
    let temp = TempDirGuard::new("save_multiple")?;
    let root = temp.path.join("multiple_project");
    let mut project = StudioProject::scaffold(&root, "save-multiple", "Save Multiple")?;
    let second_id = "scripts/nested\\secondary.luau";
    let second_path = root.join("scripts/nested/secondary.luau");
    let main_path = root.join(pp_editor::DEFAULT_STARTER_SCRIPT);
    let manifest = root.join(pp_editor::PROJECT_MANIFEST_FILENAME);
    let scene = root.join(pp_editor::DEFAULT_ENTRY_SCENE);
    let old = "return 2\n";
    let updated = "return 3\n";
    let batch = |source: &str| {
        AiStudioCommandBatch::new(
            "author_script",
            vec![AiStudioCommand::AttachScript {
                entity_id: 1,
                script: StudioScriptAttachment {
                    script_id: second_id.to_owned(),
                    source: source.to_owned(),
                    enabled: false,
                },
            }],
        )
    };
    project.execute_batch_and_save(&batch(old))?;
    let mut live = LiveProjectSession::open_project_dir(&root, &ProjectRunConfig::default())?;
    live.select_entity(Some(1));
    live.commit_selected_transform([5.0, 0.0, 0.0], 0.0, 1.0)?;
    let before_manifest = fs::read(&manifest).map_err(|e| EngineError::Io(e.to_string()))?;
    let before_scene = fs::read(&scene).map_err(|e| EngineError::Io(e.to_string()))?;
    let before_main = fs::read(&main_path).map_err(|e| EngineError::Io(e.to_string()))?;
    // One later, disabled managed attachment differs even though the preceding
    // main script still matches. It is still a target of generic persistence.
    fs::write(&second_path, updated).map_err(|e| EngineError::Io(e.to_string()))?;
    let err = live.save_project().expect_err("secondary conflict");
    assert!(err.to_string().contains(second_id));
    assert_eq!(
        fs::read(&second_path).map_err(|e| EngineError::Io(e.to_string()))?,
        updated.as_bytes()
    );
    for (path, expected) in [
        (&manifest, &before_manifest),
        (&scene, &before_scene),
        (&main_path, &before_main),
    ] {
        assert_eq!(
            fs::read(path).map_err(|e| EngineError::Io(e.to_string()))?,
            *expected
        );
    }

    fs::write(&second_path, [0xff, 0xfe]).map_err(|e| EngineError::Io(e.to_string()))?;
    let err = live.save_project().expect_err("invalid UTF-8");
    assert!(err.to_string().contains("secondary.luau"));
    assert_eq!(
        fs::read(&second_path).map_err(|e| EngineError::Io(e.to_string()))?,
        [0xff, 0xfe]
    );
    assert_eq!(
        fs::read(&scene).map_err(|e| EngineError::Io(e.to_string()))?,
        before_scene
    );

    fs::remove_file(&second_path).map_err(|e| EngineError::Io(e.to_string()))?;
    fs::create_dir(&second_path).map_err(|e| EngineError::Io(e.to_string()))?;
    let err = live.save_project().expect_err("nonregular existing target");
    assert!(err.to_string().contains("not a regular file"));
    assert!(err.to_string().contains(second_id));
    assert!(second_path.is_dir());
    assert_eq!(
        fs::read(&scene).map_err(|e| EngineError::Io(e.to_string()))?,
        before_scene
    );
    fs::remove_dir(&second_path).map_err(|e| EngineError::Io(e.to_string()))?;
    fs::write(&second_path, updated).map_err(|e| EngineError::Io(e.to_string()))?;

    // The explicitly authored generic batch remains allowed to replace a file.
    let authored = "return 4\n";
    project.execute_batch_and_save(&batch(authored))?;
    assert_eq!(
        fs::read(&second_path).map_err(|e| EngineError::Io(e.to_string()))?,
        authored.as_bytes()
    );
    println!(
        "disabled second managed attachment lexical backslash alias preflight; invalid UTF-8/nonregular target rejected; explicit authoring still replaces script"
    );
    Ok(())
}
