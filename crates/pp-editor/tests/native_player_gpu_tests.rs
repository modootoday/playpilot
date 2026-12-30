#![cfg(all(not(target_arch = "wasm32"), feature = "native-player"))]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use pp_assets::{
    AssetId, AssetKind, MaterialAssetChunk, MeshAssetBinding, MeshAssetChunk, MeshVertex,
    NodeWorldTransform, PakWriter, SceneAssetBindings, SceneNodeBinding, TextureAssetChunk,
    TexturePixelFormat, encode_material, encode_mesh, encode_scene_bindings_with_transforms,
    encode_texture,
};
use pp_base::{DVec3, EngineError, EngineResult, WorldTransform};
use pp_editor::{
    ProjectRunConfig, SceneBlueprint, SceneEntityEntry, StudioProject, WindowMode,
    render_project_screenshot,
};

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
            "playpilot_gpu_{prefix}_{}_{nanos}",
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
fn native_player_renders_cooked_pak_and_project_to_png_with_zero_gpu_leaks() -> EngineResult<()> {
    let temp = TempDirGuard::new("screenshot")?;
    let proj_dir = temp.path.join("gpu_proj");
    let _ = StudioProject::scaffold(&proj_dir, "gpu-proj", "GPU Project")?;
    let proj_png = temp.path.join("proj_edit.png");

    let cfg = ProjectRunConfig {
        ticks: 2,
        camera_position: [0.0, 2.5, 6.5],
        ..ProjectRunConfig::default()
    };
    let proj_receipt =
        render_project_screenshot(&proj_dir, &cfg, WindowMode::Edit, &proj_png, 320, 180)?;
    assert_eq!(proj_receipt.source_kind, "project_dir");
    assert_eq!(proj_receipt.mode, "edit");
    assert!(proj_receipt.draw_calls >= 1);
    assert_eq!(proj_receipt.gpu_leaks_meshes, 0);
    assert_eq!(proj_receipt.gpu_leaks_textures, 0);
    assert_eq!(proj_receipt.gpu_leaks_bytes, 0);
    let proj_bytes = fs::read(&proj_png).map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(proj_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // Build a `.pppak` containing a real cooked mesh + material + PPSB v2 transform.
    let pak_path = temp.path.join("cooked_gpu.pppak");
    let pak_png = temp.path.join("pak_play.png");
    let mut bp = SceneBlueprint::new("cooked_gpu_scene");
    bp.entities.push(SceneEntityEntry::from_transform(
        1,
        "Marker",
        WorldTransform::from_position(DVec3::new(-1.5, 0.5, 0.0)),
    ));

    let mesh_id = AssetId::from_path("meshes/quad.ppmesh");
    let tex_id = AssetId::from_path("textures/quad.pptex");
    let mat_id = AssetId::from_path("materials/quad.ppmat");
    let bind_id = AssetId::from_path("scenes/quad.ppbindings");

    let mesh_bytes = encode_mesh(&MeshAssetChunk {
        name: "quad".to_owned(),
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
        mips: vec![vec![220, 160, 110, 255]],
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
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.5, 0.0, 0.0, 1.0,
        ],
    );
    let bind_bytes = encode_scene_bindings_with_transforms(&bindings, &transforms)?;

    let mut writer = PakWriter::new();
    writer.add_entry(
        AssetId::from_path("scene.blueprint.json"),
        AssetKind::Scene,
        "scene.blueprint.json",
        bp.serialize()?.into_bytes(),
    )?;
    writer.add_entry(mesh_id, AssetKind::Mesh, "meshes/quad.ppmesh", mesh_bytes)?;
    writer.add_entry(tex_id, AssetKind::Texture, "textures/quad.pptex", tex_bytes)?;
    writer.add_entry(
        mat_id,
        AssetKind::Material,
        "materials/quad.ppmat",
        mat_bytes,
    )?;
    writer.add_entry(
        bind_id,
        AssetKind::Scene,
        "scenes/quad.ppbindings",
        bind_bytes,
    )?;
    fs::write(&pak_path, writer.finish()?).map_err(|err| EngineError::Io(err.to_string()))?;

    let pak_receipt =
        render_project_screenshot(&pak_path, &cfg, WindowMode::Play, &pak_png, 320, 180)?;
    assert_eq!(pak_receipt.source_kind, "pppak");
    assert_eq!(pak_receipt.mode, "play");
    assert_eq!(pak_receipt.cooked_scenes_uploaded, 1);
    assert!(pak_receipt.draw_calls >= 3);
    assert_eq!(pak_receipt.gpu_leaks_meshes, 0);
    assert_eq!(pak_receipt.gpu_leaks_textures, 0);
    assert_eq!(pak_receipt.gpu_leaks_bytes, 0);
    let pak_bytes = fs::read(&pak_png).map_err(|err| EngineError::Io(err.to_string()))?;
    assert!(pak_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    Ok(())
}
