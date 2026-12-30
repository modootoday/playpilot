//! Loads, draws, and evicts the scenes of a cooked `.pppak`, the way a streaming game would.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use pp_anim::{RigPlayback, RiggedSkeletonPlayer};
use pp_assets::{AssetId, AssetKind, PakReader};
use pp_base::{EngineError, EngineResult, Vec3};
use pp_render::{CookedScene, GpuResourceUsage, GpuSceneRenderer};

use crate::assets::{Bounds, cooked_rig};
use crate::gallery::{HEIGHT, Studio, WIDTH, save_shot};
use crate::knight::FrameDraws;

/// How often every scene is loaded, drawn, and evicted again.
const LOADS: usize = 4;

/// What loading one scene over and over showed.
#[derive(Debug)]
struct PackReceipt {
    name: String,
    parts: usize,
    materials: usize,
    rigs: usize,
    /// GPU memory of the scene while it was loaded.
    loaded: GpuResourceUsage,
    decode_ms: f64,
    upload_ms: f64,
    /// Uploads that outlived their eviction.
    leaks: usize,
    /// Bytes that the driver allocator still held after each eviction, if it can tell.
    allocated: Vec<u64>,
    /// Pixels of the last picture.
    rgba: Vec<u8>,
}

/// Ids and names of every scene in the pack.
fn scenes(pak: &PakReader) -> impl Iterator<Item = (AssetId, String)> {
    let entries = pak.list_entries().into_iter();
    entries
        .filter(|entry| entry.kind == AssetKind::Scene && entry.name.ends_with(".ppbindings"))
        .map(|entry| (entry.id, entry.name.clone()))
}

fn live_uploads(usage: GpuResourceUsage) -> usize {
    usage.meshes + usage.skinned_meshes + usage.texture_sets
}

/// Loads, draws, and evicts one scene [`LOADS`] times.
fn cycle_scene(
    renderer: &mut GpuSceneRenderer,
    studio: &Studio,
    pak: &PakReader,
    (id, name): (AssetId, String),
) -> EngineResult<PackReceipt> {
    let empty = renderer.resource_usage();
    let mut receipt = PackReceipt {
        name,
        parts: 0,
        materials: 0,
        rigs: 0,
        loaded: empty,
        decode_ms: 0.0,
        upload_ms: 0.0,
        leaks: 0,
        allocated: Vec::with_capacity(LOADS),
        rgba: Vec::new(),
    };
    for _ in 0..LOADS {
        let start = Instant::now();
        let scene = CookedScene::from_pak(pak, id)?;
        receipt.decode_ms = start.elapsed().as_secs_f64() * 1000.0;

        let start = Instant::now();
        let uploaded = renderer.upload_cooked_scene(&scene)?;
        receipt.upload_ms = start.elapsed().as_secs_f64() * 1000.0;
        let usage = renderer.resource_usage();
        receipt.loaded = GpuResourceUsage {
            meshes: usage.meshes - empty.meshes,
            skinned_meshes: usage.skinned_meshes - empty.skinned_meshes,
            texture_sets: usage.texture_sets - empty.texture_sets,
            mesh_bytes: usage.mesh_bytes - empty.mesh_bytes,
            texture_bytes: usage.texture_bytes - empty.texture_bytes,
        };
        (receipt.parts, receipt.materials) = (scene.parts.len(), scene.materials.len());
        receipt.rigs = scene.rigs.len();

        renderer.set_materials(&uploaded.materials)?;
        let bounds = Bounds::of(scene.parts.iter().map(|part| &part.levels[0]))?;
        let model = bounds.stand(Vec3::ZERO, 0.5, 1.5);
        let mut frame = FrameDraws {
            items: vec![studio.floor()],
            ..FrameDraws::default()
        };
        frame.items.extend(uploaded.static_draws(model, 0, 0));
        for (index, rig) in scene.rigs.iter().enumerate() {
            let rig = Arc::new(cooked_rig(&rig.skeleton, &rig.clips)?);
            let mut player = RiggedSkeletonPlayer::new(rig);
            if !player.rig().clips().is_empty() {
                player.play(0, RigPlayback::default())?;
                player.advance(player.rig().clips()[0].duration_sec * 0.25);
            }
            let first_bone = frame.bones.len() as u32;
            let draws = uploaded.skinned_draws(index, model, first_bone, 0, 0);
            frame.skinned.extend(draws);
            frame.bones.extend_from_slice(player.skin_matrices());
        }
        let (eye, target) = (Vec3::new(0.0, 1.3, 3.6), Vec3::new(0.0, 0.75, 0.0));
        let shot = frame.view("", eye, target, 34.0);
        receipt.rgba = renderer.render_frame_to_rgba8(&shot.input(studio))?;

        renderer.release_cooked_scene(uploaded)?;
        renderer.set_materials(&[])?;
        receipt.leaks += live_uploads(renderer.resource_usage()) - live_uploads(empty);
        receipt.allocated.extend(allocated_bytes(renderer)?);
    }
    Ok(receipt)
}

/// Waits until freed memory is really gone and asks the driver allocator what is left.
fn allocated_bytes(renderer: &GpuSceneRenderer) -> EngineResult<Option<u64>> {
    let device = renderer.device();
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|error| EngineError::Internal(format!("GPU did not become idle: {error}")))?;
    let report = device.generate_allocator_report();
    Ok(report.map(|report| report.total_allocated_bytes))
}

/// Renders every scene of the pack at `path` into `out_dir` and reports its GPU memory.
pub(crate) fn render_pack(path: &str, out_dir: &str) -> EngineResult<()> {
    let out_dir = Path::new(out_dir);
    std::fs::create_dir_all(out_dir)?;
    let pak = PakReader::open_file(path)?;
    let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT)?;
    let studio = Studio::new(&mut renderer)?;
    let mut leaks = 0;
    let mut count = 0;
    for scene in scenes(&pak) {
        let start = Instant::now();
        let receipt = cycle_scene(&mut renderer, &studio, &pak, scene)?;
        let details = format!(
            "scene={} parts={} materials={} rigs={} mesh_bytes={} texture_bytes={} decode_ms={:.1} upload_ms={:.1} loads={LOADS} leaks={} allocated_after_evictions={:?}",
            receipt.name,
            receipt.parts,
            receipt.materials,
            receipt.rigs,
            receipt.loaded.mesh_bytes,
            receipt.loaded.texture_bytes,
            receipt.decode_ms,
            receipt.upload_ms,
            receipt.leaks,
            receipt.allocated,
        );
        let file = out_dir.join(format!("pack_{count}.png"));
        save_shot(&file, &receipt.rgba, start, "pack", &details)?;
        leaks += receipt.leaks;
        count += 1;
    }
    if count == 0 {
        return Err(EngineError::NotFound(format!("'{path}' has no scene")));
    }
    if leaks > 0 {
        return Err(EngineError::Internal(format!("{leaks} uploads leaked")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::third_party;
    use pp_cook::{CookConfig, cook_directory};

    /// Cooks pinned glTF sample models the way a project directory is cooked.
    fn cook(models: &[&str], root: &Path) -> PakReader {
        for model in models {
            let source = third_party(&format!("gltf-sample-assets/Models/{model}/glTF"))
                .expect("workspace root");
            let target = root.join("assets").join(model.to_ascii_lowercase());
            std::fs::create_dir_all(&target).expect("project directory");
            for entry in std::fs::read_dir(source).expect("pinned model") {
                let entry = entry.expect("model file");
                std::fs::copy(entry.path(), target.join(entry.file_name())).expect("copy");
            }
        }
        let pack = root.with_extension("pppak");
        cook_directory(&CookConfig::new(root, &pack)).expect("project cooks");
        PakReader::open_file(&pack).expect("readable pack")
    }

    #[test]
    fn cooked_scenes_load_draw_and_leave_nothing_behind() {
        let root = std::env::temp_dir().join(format!("pp-pack-{}", std::process::id()));
        let pak = cook(&["BoomBox", "SimpleSkin"], &root);
        std::fs::remove_dir_all(&root).expect("remove project");
        std::fs::remove_file(root.with_extension("pppak")).expect("remove pack");

        let mut renderer = GpuSceneRenderer::new_headless(WIDTH, HEIGHT).expect("renderer");
        let studio = Studio::new(&mut renderer).expect("studio");
        let empty = renderer.resource_usage();
        let floor = FrameDraws {
            items: vec![studio.floor()],
            ..FrameDraws::default()
        };
        let (eye, target) = (Vec3::new(0.0, 1.3, 3.6), Vec3::new(0.0, 0.75, 0.0));
        let backdrop = renderer
            .render_frame_to_rgba8(&floor.view("", eye, target, 34.0).input(&studio))
            .expect("backdrop");
        let mut rigs = 0;
        let mut names = Vec::new();
        for scene in scenes(&pak) {
            let receipt = cycle_scene(&mut renderer, &studio, &pak, scene).expect("cycle");
            let changed = receipt
                .rgba
                .as_chunks::<4>()
                .0
                .iter()
                .zip(backdrop.as_chunks::<4>().0)
                .filter(|(a, b)| a.iter().zip(*b).any(|(a, b)| a.abs_diff(*b) > 24))
                .count();
            eprintln!(
                "{}: parts={} {:?} changed={changed} leaks={} allocated={:?}",
                receipt.name, receipt.parts, receipt.loaded, receipt.leaks, receipt.allocated
            );
            assert!(changed > 5_000, "{} covers {changed} pixels", receipt.name);
            assert_eq!(receipt.leaks, 0);
            // The first load may grow buffers that every later frame reuses.
            let settled = receipt.allocated.iter().skip(1);
            assert!(
                settled.is_sorted_by(|a, b| a >= b),
                "{:?}",
                receipt.allocated
            );
            assert_eq!(renderer.resource_usage(), empty);
            rigs += receipt.rigs;
            names.push(receipt.name);
        }
        assert_eq!(names.len(), 2, "{names:?}");
        assert_eq!(rigs, 1);
    }
}
