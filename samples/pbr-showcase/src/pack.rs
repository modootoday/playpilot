//! Loads, draws, and evicts the scenes of a cooked `.pppak`, the way a streaming game would.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use pp_anim::{Rig, RigPlayback, RiggedSkeletonPlayer};
use pp_assets::{
    AssetId, AssetKind, CookedAsset, PakReader, PakSceneBundle, PakStreamingResolver,
    ResolverReport, SelectedMesh,
};
use pp_base::{EngineError, EngineResult, Mat4, Vec3};
use pp_render::{CookedScene, GpuPakCache, GpuResourceUsage, GpuSceneRenderer, mesh_nodes};

use crate::assets::Bounds;
use crate::gallery::{HEIGHT, Studio, WIDTH, save_shot};
use crate::knight::FrameDraws;

/// Placement of skinned meshes, which their joints move instead of a node.
const REST: [Mat4; 1] = [Mat4::IDENTITY];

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
        let bounds = Bounds::of_placed(scene.parts.iter().map(|part| {
            let nodes = if part.rig.is_some() {
                &REST
            } else {
                &part.nodes[..]
            };
            (&part.levels[0], nodes)
        }))?;
        let model = bounds.stand(Vec3::ZERO, 0.5, 1.5);
        let mut frame = FrameDraws {
            items: vec![studio.floor()],
            ..FrameDraws::default()
        };
        frame.items.extend(uploaded.static_draws(model, 0, 0));
        for (index, rig) in scene.rigs.iter().enumerate() {
            let rig = Arc::new(Rig::from_cooked(&rig.skeleton, &rig.clips)?);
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

/// Distances in meters at which the coarser levels of a mesh take over.
const LOD_DISTANCES: [f64; 8] = [4.0, 8.0, 16.0, 32.0, 64.0, 128.0, 256.0, 512.0];

/// Bytes after which a sync that spreads its uploads starts no other.
const UPLOAD_LIMIT: u64 = 16 << 20;

/// Calls of `sync` after which uploads count as stuck.
const MOST_SYNCS: usize = 10_000;

/// Rounds over all scenes of a pack, each seen from another distance.
const ROUNDS: [f64; 4] = [2.0, 10.0, 2.0, 100.0];

/// What visiting the scenes of a pack in turn showed.
#[derive(Debug)]
struct StreamReceipt {
    visits: usize,
    /// Memory that the resolver may keep decoded, just enough for the largest scene.
    budget_bytes: u64,
    evictions: usize,
    /// Most GPU memory in use at once by meshes and textures.
    peak_gpu_bytes: u64,
    slowest_sync_ms: f64,
    /// Most calls of `sync` that a visit needed until all was uploaded.
    most_syncs: usize,
    /// Uploads left once the cache was cleared.
    leaks: usize,
    /// Pixels of the last visit to every scene, for each round.
    shots: Vec<Vec<u8>>,
}

/// Meshes to draw for one scene at `distance`, and all assets that they need.
fn view_scene(
    bundle: &PakSceneBundle,
    scene: AssetId,
    distance: f64,
) -> EngineResult<(Vec<SelectedMesh>, Vec<AssetId>)> {
    let bindings = bundle.bindings().find(|(id, _)| *id == scene);
    let (_, bindings) =
        bindings.ok_or_else(|| EngineError::NotFound(format!("no scene {scene}")))?;
    let mut meshes = Vec::new();
    for mesh in &bindings.meshes {
        let distances = LOD_DISTANCES
            .get(..mesh.lods.len())
            .ok_or_else(|| EngineError::OutOfCapacity("mesh has too many detail levels".into()))?;
        meshes.push(bundle.select_mesh(mesh.mesh, distance, distances)?);
    }
    let clips = bindings.animations.iter().map(|animation| animation.clip);
    let roots: Vec<_> = meshes.iter().map(|mesh| mesh.mesh).chain(clips).collect();
    let needs = bundle.dependency_closure(&roots)?;
    Ok((meshes, needs))
}

/// Visits every scene of a pack in turn while memory only suffices for one of them.
fn stream_scenes(
    renderer: &mut GpuSceneRenderer,
    studio: &Studio,
    upload_limit: Option<u64>,
    open: impl Fn() -> EngineResult<PakSceneBundle>,
) -> EngineResult<StreamReceipt> {
    let empty = renderer.resource_usage();
    let mut sizes = PakStreamingResolver::new(open()?, u64::MAX);
    let scenes: Vec<_> = sizes.bundle().bindings().map(|(id, _)| id).collect();
    let mut budget_bytes = 0;
    for &scene in &scenes {
        for distance in ROUNDS {
            let (_, needs) = view_scene(sizes.bundle(), scene, distance)?;
            sizes.transition_pins(&[], &needs)?;
            budget_bytes = budget_bytes.max(sizes.used_bytes());
            sizes.transition_pins(&needs, &[])?;
            sizes.set_budget(0);
            sizes.set_budget(u64::MAX);
        }
    }

    let mut resolver = PakStreamingResolver::new(open()?, budget_bytes);
    let mut cache = upload_limit.map_or_else(GpuPakCache::default, GpuPakCache::with_upload_limit);
    let mut receipt = StreamReceipt {
        visits: 0,
        budget_bytes,
        evictions: 0,
        peak_gpu_bytes: 0,
        slowest_sync_ms: 0.0,
        most_syncs: 0,
        leaks: 0,
        shots: Vec::new(),
    };
    let mut pinned = Vec::new();
    for distance in ROUNDS {
        for &scene in &scenes {
            let (meshes, needs) = view_scene(resolver.bundle(), scene, distance)?;
            let mut report = resolver.transition_pins(&pinned, &needs)?;
            pinned = needs;
            receipt.evictions += report.evicted.len();
            let mut syncs = 0;
            while syncs == 0 || cache.deferred_count() > 0 {
                let start = Instant::now();
                cache.sync(renderer, &resolver, &report)?;
                renderer.queue().submit([]);
                let sync_ms = start.elapsed().as_secs_f64() * 1000.0;
                receipt.slowest_sync_ms = receipt.slowest_sync_ms.max(sync_ms);
                report = ResolverReport::default();
                syncs += 1;
                if syncs > MOST_SYNCS {
                    return Err(EngineError::Internal("uploads do not finish".into()));
                }
            }
            receipt.most_syncs = receipt.most_syncs.max(syncs);
            let usage = renderer.resource_usage();
            let bytes = usage.mesh_bytes + usage.texture_bytes;
            let empty_bytes = empty.mesh_bytes + empty.texture_bytes;
            receipt.peak_gpu_bytes = receipt.peak_gpu_bytes.max(bytes - empty_bytes);

            renderer.set_materials(cache.materials())?;
            let frame = streamed_frame(studio, &resolver, &cache, scene, &meshes)?;
            let (eye, target) = (Vec3::new(0.0, 1.3, 3.6), Vec3::new(0.0, 0.75, 0.0));
            let shot = frame.view("", eye, target, 34.0);
            let rgba = renderer.render_frame_to_rgba8(&shot.input(studio))?;
            receipt.shots.push(rgba);
            receipt.visits += 1;
        }
    }
    cache.clear(renderer)?;
    renderer.set_materials(&[])?;
    receipt.leaks = live_uploads(renderer.resource_usage()) - live_uploads(empty);
    Ok(receipt)
}

/// Stands the streamed `meshes` of `scene` on the studio floor, posed by its first clip.
fn streamed_frame(
    studio: &Studio,
    resolver: &PakStreamingResolver,
    cache: &GpuPakCache,
    scene: AssetId,
    meshes: &[SelectedMesh],
) -> EngineResult<FrameDraws> {
    let missing = || EngineError::Internal("a pinned asset was not streamed in".into());
    let mut frame = FrameDraws {
        items: vec![studio.floor()],
        ..FrameDraws::default()
    };
    let placed = resolver.bundle().bindings_with_transforms(scene)?;
    let bindings = &placed.bindings;
    let mut chunks = Vec::new();
    for mesh in meshes {
        let Some(CookedAsset::Mesh(chunk)) = resolver.asset(mesh.mesh) else {
            return Err(missing());
        };
        let nodes = if chunk.skinned {
            REST.to_vec()
        } else {
            mesh_nodes(&placed, mesh.base)
        };
        chunks.push((chunk, nodes));
    }
    let measured = chunks.iter().map(|(chunk, nodes)| (*chunk, &nodes[..]));
    let model = Bounds::of_placed(measured)?.stand(Vec3::ZERO, 0.5, 1.5);
    for (mesh, (_, nodes)) in meshes.iter().zip(&chunks) {
        let users = bindings
            .nodes
            .iter()
            .filter(|node| node.meshes.contains(&mesh.base));
        let mut skeletons: Vec<_> = users.filter_map(|node| node.skeleton).collect();
        skeletons.sort_unstable();
        skeletons.dedup();
        if skeletons.is_empty() {
            for &node in nodes {
                let draw = cache.static_draw(*mesh, model * node, 0);
                frame.items.push(draw.ok_or_else(missing)?);
            }
        }
        for id in skeletons {
            let Some(CookedAsset::Skeleton(skeleton)) = resolver.asset(id) else {
                return Err(missing());
            };
            let moving = bindings
                .animations
                .iter()
                .filter(|clip| clip.skeleton == id);
            let clips = moving.filter_map(|clip| match resolver.asset(clip.clip) {
                Some(CookedAsset::Animation(clip)) => Some(clip),
                _ => None,
            });
            let mut player =
                RiggedSkeletonPlayer::new(Arc::new(Rig::from_cooked(skeleton, clips)?));
            if !player.rig().clips().is_empty() {
                player.play(0, RigPlayback::default())?;
                player.advance(player.rig().clips()[0].duration_sec * 0.25);
            }
            let skin = player.skin_matrices();
            let bones = (frame.bones.len() as u32, skin.len() as u32);
            let draw = cache.skinned_draw(*mesh, model, bones, 0);
            frame.skinned.push(draw.ok_or_else(missing)?);
            frame.bones.extend_from_slice(skin);
        }
    }
    Ok(frame)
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
    for limit in [None, Some(UPLOAD_LIMIT)] {
        let open = || PakSceneBundle::open_file(path);
        let streamed = stream_scenes(&mut renderer, &studio, limit, open)?;
        println!(
            "pack stream ok: upload_limit={limit:?} visits={} budget_bytes={} evictions={} peak_gpu_bytes={} slowest_sync_ms={:.1} most_syncs={} leaks={}",
            streamed.visits,
            streamed.budget_bytes,
            streamed.evictions,
            streamed.peak_gpu_bytes,
            streamed.slowest_sync_ms,
            streamed.most_syncs,
            streamed.leaks,
        );
        leaks += streamed.leaks;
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
    use pp_anim::{
        AnimCondition, AnimGraph, AnimStateDef, AnimTransition, FootLocker, RigLegs, RigSpring,
        SpringBoneConfig,
    };
    use pp_cook::{CookConfig, cook_directory};

    /// Cooks pinned glTF directories, given with a name for each, the way a project directory
    /// is cooked.
    fn cook(models: &[(&str, &str)], root: &Path) -> Vec<u8> {
        for (name, source) in models {
            let source = third_party(source).expect("workspace root");
            let target = root.join("assets").join(name);
            std::fs::create_dir_all(&target).expect("project directory");
            for entry in std::fs::read_dir(source).expect("pinned model") {
                let entry = entry.expect("model file");
                let copy = target.join(entry.file_name());
                assert!(std::fs::copy(entry.path(), copy).is_ok(), "copy fixture");
            }
        }
        let pack = root.with_extension("pppak");
        cook_directory(&CookConfig::new(root, &pack)).expect("project cooks");
        let bytes = std::fs::read(&pack).expect("readable pack");
        std::fs::remove_dir_all(root).expect("remove project");
        std::fs::remove_file(pack).expect("remove pack");
        bytes
    }

    #[test]
    fn cooked_scenes_load_draw_and_leave_nothing_behind() {
        let root = std::env::temp_dir().join(format!("pp-pack-{}", std::process::id()));
        let bytes: Arc<[u8]> = cook(
            &[
                ("boombox", "gltf-sample-assets/Models/BoomBox/glTF"),
                ("simpleskin", "gltf-sample-assets/Models/SimpleSkin/glTF"),
            ],
            &root,
        )
        .into();
        let pak = PakReader::from_bytes(Arc::clone(&bytes)).expect("valid pack");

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

        let open = || PakSceneBundle::from_bytes(Arc::clone(&bytes));
        let streamed = stream_scenes(&mut renderer, &studio, None, open).expect("stream");
        eprintln!(
            "visits={} budget={} evictions={} peak={}",
            streamed.visits, streamed.budget_bytes, streamed.evictions, streamed.peak_gpu_bytes
        );
        assert!(streamed.evictions >= streamed.visits);
        assert_eq!(streamed.leaks, 0);
        assert_eq!(renderer.resource_usage(), empty);
        // Coming back to a scene shows it exactly as before it was evicted.
        assert_eq!(streamed.shots[..2], streamed.shots[4..6]);
        assert_ne!(streamed.shots[0], streamed.shots[1]);

        // The smallest slices end with the same pictures.
        let sliced = stream_scenes(&mut renderer, &studio, Some(1), open).expect("stream");
        assert_eq!((streamed.most_syncs, sliced.leaks), (1, 0));
        assert!(sliced.most_syncs > 1);
        assert!(
            sliced.shots == streamed.shots,
            "limited uploads look different"
        );

        // Assets that arrive one at a time show up once all that they need is there.
        let mut resolver = PakStreamingResolver::new(open().expect("pack"), u64::MAX);
        let mut cache = GpuPakCache::with_upload_limit(1);
        let mut wanted = Vec::new();
        let ids: Vec<_> = resolver.bundle().bindings().map(|(id, _)| id).collect();
        for scene in ids {
            let (meshes, needs) = view_scene(resolver.bundle(), scene, 2.0).expect("scene");
            for id in needs {
                resolver.request(id, 0).expect("known asset");
            }
            wanted.extend(meshes);
        }
        let ready = |cache: &GpuPakCache| {
            let drawn = |mesh: &&SelectedMesh| {
                cache.static_draw(**mesh, Mat4::IDENTITY, 0).is_some()
                    || cache
                        .skinned_draw(**mesh, Mat4::IDENTITY, (0, 2), 0)
                        .is_some()
            };
            wanted.iter().filter(drawn).count()
        };
        let mut steps = Vec::new();
        while resolver.pending_count() > 0 || cache.deferred_count() > 0 {
            let report = resolver.step(1);
            cache.sync(&mut renderer, &resolver, &report).expect("sync");
            steps.push(ready(&cache));
            assert!(steps.len() < MOST_SYNCS, "uploads do not finish");
        }
        assert_eq!(
            (steps[0], steps.last()),
            (0, Some(&wanted.len())),
            "{steps:?}"
        );
        assert!(steps.is_sorted(), "{steps:?}");

        // Materials whose textures are gone wait for them, but not as deferred.
        let materials: Vec<_> = wanted.iter().map(|mesh| mesh.material).collect();
        resolver.transition_pins(&[], &materials).expect("pins");
        resolver.set_budget(0);
        cache
            .sync(&mut renderer, &resolver, &ResolverReport::default())
            .expect("sync");
        assert!(materials.iter().all(|&id| resolver.asset(id).is_some()));
        assert_eq!((cache.materials().len(), cache.deferred_count()), (1, 0));
        resolver.transition_pins(&materials, &[]).expect("pins");

        // Even without the report of an eviction nothing stays on the GPU.
        resolver.set_budget(0);
        cache
            .sync(&mut renderer, &resolver, &ResolverReport::default())
            .expect("sync");
        assert_eq!(ready(&cache), 0);
        assert_eq!(renderer.resource_usage(), empty);
    }

    /// Lets a graph go from standing to walking, and returns the player after `frames` frames
    /// with the farthest that a joint moved in one of them.
    fn walk(rig: &Arc<Rig>, crossfade_sec: f32, frames: usize) -> (RiggedSkeletonPlayer, f32) {
        const DT: f32 = 1.0 / 60.0;
        let mut graph = AnimGraph::new();
        for name in ["Idle_Loop", "Walk_Loop"] {
            let clip = rig.clip_def(name, true).expect("cooked clip");
            let state = AnimStateDef::new(name, clip).expect("state");
            graph.add_state(state).expect("new state");
        }
        let start = AnimTransition::new("Idle_Loop", "Walk_Loop", crossfade_sec)
            .expect("transition")
            .with_condition(AnimCondition::Trigger("walk".into()));
        graph.add_transition(start).expect("known states");

        let mut player = RiggedSkeletonPlayer::new(Arc::clone(rig));
        player.follow(&graph, 0.0).expect("clips");
        let mut farthest = 0.0_f32;
        for frame in 0..frames {
            if frame == 30 {
                graph.fire_trigger("walk");
            }
            let before = player.joint_matrices().to_vec();
            graph.update(DT);
            player.follow(&graph, DT).expect("clips");
            let moved = before.iter().zip(player.joint_matrices());
            farthest = moved.fold(farthest, |most, (a, b)| {
                most.max((a.w_axis - b.w_axis).length())
            });
        }
        (player, farthest)
    }

    /// Cooks the animation library into a pack and loads its rig from there.
    fn cooked_person(project: &str) -> Arc<Rig> {
        let root = std::env::temp_dir().join(format!("{project}-{}", std::process::id()));
        let bytes = cook(&[("person", "universal-animation-library/glTF")], &root);
        let pak = PakReader::from_bytes(bytes.into()).expect("valid pack");
        let (id, _) = scenes(&pak).next().expect("scene");
        let scene = CookedScene::from_pak(&pak, id).expect("cooked scene");
        let cooked = &scene.rigs[0];
        Arc::new(Rig::from_cooked(&cooked.skeleton, &cooked.clips).expect("rig"))
    }

    #[test]
    fn a_cooked_rig_follows_a_graph_and_reaches_for_targets() {
        let rig = cooked_person("pp-reach");
        let (_, cut) = walk(&rig, 0.0, 90);
        let (_, faded) = walk(&rig, 0.3, 90);
        eprintln!(
            "joints={} clips={} farthest step: cut {cut:.3} m, crossfade {faded:.3} m",
            rig.joints().len(),
            rig.clips().len()
        );
        assert!(faded < cut * 0.5, "{faded} against {cut}");

        let (mut reaching, _) = walk(&rig, 0.3, 1);
        let joint = |name: &str| rig.joint_index(name).expect("joint");
        let at = |player: &RiggedSkeletonPlayer, joint: usize| {
            player.joint_matrices()[joint].w_axis.truncate()
        };
        let foot = joint("DEF-foot.L");
        let hand = joint("DEF-hand.R");
        let step = at(&reaching, foot) + Vec3::new(0.0, 0.3, 0.2);
        let shelf = at(&reaching, joint("DEF-head")) + Vec3::new(-0.3, 0.1, 0.3);
        let level = reaching.joint_matrices()[foot];
        assert!(reaching.reach(foot, step, None).expect("leg"));
        assert!(reaching.reach(hand, shelf, None).expect("arm"));
        for (joint, target) in [(foot, step), (hand, shelf)] {
            let miss = (at(&reaching, joint) - target).length();
            assert!(miss < 1e-4, "{joint} misses by {miss}");
        }
        let turned = reaching.joint_matrices()[foot] - level;
        assert!(turned.x_axis.length() + turned.y_axis.length() < 1e-4);
    }

    #[test]
    fn exact_stepped_packs_hold_source_keys_in_direct_and_streamed_rigs()
    -> Result<(), Box<dyn std::error::Error>> {
        use pp_anim::RigSample;
        use pp_assets::{TrackInterpolation, decode_scene_bindings};
        use pp_base::Quat;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("pp-step-playback-{}-{unique}", std::process::id()));
        std::fs::create_dir(&root)?;
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                if let (Ok(path), Ok(temp)) =
                    (self.0.canonicalize(), std::env::temp_dir().canonicalize())
                    && path.parent() == Some(temp.as_path())
                    && path
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy().starts_with("pp-step-playback-"))
                {
                    let _ = std::fs::remove_dir_all(path);
                }
            }
        }
        let fixture = Fixture(root);
        let input = fixture.0.join("src");
        std::fs::create_dir(&input)?;
        let source_paths = [
            "universal-animation-library/glTF/AnimationLibrary_Godot_Standard.gltf",
            "cc0-rigged-characters/GLB/blocky_01_hero.glb",
        ];
        for source in [
            source_paths[0],
            source_paths[1],
            "universal-animation-library/glTF/AnimationLibrary_Godot_Standard.bin",
        ] {
            let path = third_party(source)?;
            let name = path.file_name().ok_or("missing source basename")?;
            std::fs::copy(&path, input.join(name))?;
        }
        let output = fixture.0.join("scene.pppak");
        let mut config = CookConfig::new(&input, &output);
        config.validate_references = true;
        cook_directory(&config)?;
        let pak = PakReader::open_file(&output)?;
        let mut resolver =
            PakStreamingResolver::new(PakSceneBundle::from_reader(pak.clone())?, 64 * 1024 * 1024);
        let mut counts = [0usize; 2];
        for (at, path) in source_paths.into_iter().enumerate() {
            let source = pp_cook::cook_gltf_file(&third_party(path)?)?;
            let basename = Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or("missing source name")?;
            let id = AssetId::from_path(&format!("{basename}.ppbindings"));
            let binding = decode_scene_bindings(pak.read_bytes(id)?)?;
            let direct = CookedScene::from_pak(&pak, id)?;
            assert_eq!(direct.rigs.len(), 1);
            let decoded = &direct.rigs[0];
            assert_eq!(decoded.clips, source.animations);
            let mut roots = binding.skeletons.clone();
            roots.extend(binding.animations.iter().map(|a| a.clip));
            resolver.transition_pins(&[], &roots)?;
            let Some(CookedAsset::Skeleton(skeleton)) = resolver.asset(binding.skeletons[0]) else {
                return Err("streamed skeleton missing".into());
            };
            let streamed = binding
                .animations
                .iter()
                .map(|a| match resolver.asset(a.clip) {
                    Some(CookedAsset::Animation(clip)) => Ok(clip),
                    _ => Err("streamed clip missing"),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut direct_player = RiggedSkeletonPlayer::new(Arc::new(Rig::from_cooked(
                &decoded.skeleton,
                &decoded.clips,
            )?));
            let mut stream_player =
                RiggedSkeletonPlayer::new(Arc::new(Rig::from_cooked(skeleton, streamed)?));
            // Compare each varying source STEP track at an interior time and
            // at the exact right key, independently of the runtime sampler.
            for (index, clip) in source.animations.iter().enumerate() {
                for ch in &clip.channels {
                    let joint = usize::from(ch.joint_index);
                    macro_rules! verify_track {
                        ($mode:expr,$times:expr,$values:expr,$field:ident,$compare:expr) => {
                            if $mode == TrackInterpolation::Step
                                && let Some(lo) = $values.windows(2).position(|v| v[0] != v[1])
                            {
                                let left = $times[lo];
                                let right = $times[lo + 1];
                                let middle = left + (right - left) * 0.5;
                                assert!(left < middle && middle < right);
                                for (time, key) in [(middle, lo), (right, lo + 1)] {
                                    direct_player.show(
                                        &[RigSample {
                                            clip: index,
                                            time_sec: time,
                                            weight: 1.,
                                        }],
                                        0.,
                                    )?;
                                    stream_player.play(
                                        index,
                                        RigPlayback {
                                            looping: false,
                                            start_sec: time,
                                            ..RigPlayback::default()
                                        },
                                    )?;
                                    stream_player.advance(0.);
                                    let expected = $values[key];
                                    let close = $compare;
                                    assert!(
                                        close(direct_player.pose()[joint].$field, expected),
                                        "direct {at}/{index}/{joint} {}",
                                        stringify!($field)
                                    );
                                    assert!(
                                        close(stream_player.pose()[joint].$field, expected),
                                        "stream {at}/{index}/{joint} {}",
                                        stringify!($field)
                                    );
                                }
                                counts[at] += 1;
                            }
                        };
                    }
                    verify_track!(
                        ch.interpolation.translation,
                        ch.translation_times,
                        ch.translations,
                        translation,
                        |v: Vec3, expected: [f32; 3]| (v - Vec3::from_array(expected)).length()
                            < 1e-5
                    );
                    verify_track!(
                        ch.interpolation.rotation,
                        ch.rotation_times,
                        ch.rotations,
                        rotation,
                        |v: Quat, expected: [f32; 4]| (v
                            .dot(Quat::from_array(expected).normalize())
                            .abs()
                            - 1.)
                            .abs()
                            < 1e-5
                    );
                    verify_track!(
                        ch.interpolation.scale,
                        ch.scale_times,
                        ch.scales,
                        scale,
                        |v: Vec3, expected: [f32; 3]| (v - Vec3::from_array(expected)).length()
                            < 1e-5
                    );
                }
            }
            resolver.transition_pins(&roots, &[])?;
        }
        assert_eq!(counts, [263, 77]);
        eprintln!(
            "exact source STEP hold and right-key checks through direct and streamed runtime: {:?}",
            counts
        );
        Ok(())
    }

    /// What a [`FootLocker`] does to someone walking over flat ground, in meters.
    struct WalkReceipt {
        /// Movement of a foot for each frame in which it is planted, without and with the locker.
        slip: [f32; 2],
        /// Most that a foot is lifted above its animation.
        lift: f32,
        /// Most that the shift of a foot against its animation changes in one frame.
        jump: f32,
    }

    fn walk_locked(rig: &Arc<Rig>) -> WalkReceipt {
        const DT: f32 = 1.0 / 60.0;
        let legs = RigLegs::new(rig, "DEF-hips", ["DEF-foot.L", "DEF-foot.R"]).expect("legs");
        let mut locker = FootLocker::default();
        let mut player = RiggedSkeletonPlayer::new(Arc::clone(rig));
        let clip = rig.clip_index("Walk_Loop").expect("clip");
        player.play(clip, RigPlayback::default()).expect("clip");
        let mut last = [[Vec3::ZERO; 2]; 2];
        let mut slip = [0.0; 2];
        let (mut frames, mut lift, mut jump) = (0, 0.0_f32, 0.0_f32);
        for frame in 0..240 {
            // A bit faster than the steps of the clip, as gameplay often is.
            let root = Mat4::from_translation(Vec3::Z * (1.3 * DT * frame as f32));
            let ankles = |player: &RiggedSkeletonPlayer| {
                legs.ankles.map(|ankle| {
                    root.transform_point3(player.joint_matrices()[ankle].w_axis.truncate())
                })
            };
            player.advance(DT);
            let free = ankles(&player);
            let before = locker.planted();
            locker
                .apply_to_rig(&mut player, &legs, root, DT, |_, _| Some(0.0))
                .expect("legs of this rig");
            let now = [free, ankles(&player)];
            for foot in 0..2 {
                let shift = |ankles: &[[Vec3; 2]; 2]| ankles[1][foot] - ankles[0][foot];
                lift = lift.max(shift(&now).y);
                jump = jump.max((shift(&now) - shift(&last)).length());
                if before[foot] && locker.planted()[foot] {
                    frames += 1;
                    for (slip, (now, last)) in slip.iter_mut().zip(now.iter().zip(&last)) {
                        *slip += (now[foot] - last[foot]).with_y(0.0).length();
                    }
                }
            }
            last = now;
        }
        assert!(frames > 90, "{frames} planted frames");
        WalkReceipt {
            slip: slip.map(|slip| slip / frames as f32),
            lift,
            jump,
        }
    }

    #[test]
    fn a_cooked_rig_plants_its_feet_and_swings_its_chains() {
        let rig = cooked_person("pp-plant");
        let WalkReceipt { slip, lift, jump } = walk_locked(&rig);
        let [free, locked] = slip;
        eprintln!(
            "slip per planted frame: free {free:.5} m, locked {locked:.5} m, lift {lift:.4} m, jump {jump:.4} m"
        );
        assert!(locked < free * 0.1, "{locked} against {free}");
        assert!(lift < 0.01, "a planted foot is lifted by {lift}");
        assert!(jump < 0.02, "a foot jumps by {jump} when it is released");

        // Standing across a ledge, with an arm that hangs loose in the wind.
        const DT: f32 = 1.0 / 60.0;
        let legs = RigLegs::new(&rig, "DEF-hips", ["DEF-foot.L", "DEF-foot.R"]).expect("legs");
        let joint = |name: &str| rig.joint_index(name).expect("joint");
        let (shoulder, hand) = (joint("DEF-upper_arm.R"), joint("DEF-hand.R"));
        let config = SpringBoneConfig {
            stiffness: 2.0,
            wind: Vec3::X * 6.0,
            max_bend_angle_rad: 3.0,
            ..SpringBoneConfig::default()
        };
        let mut arm = RigSpring::new(&rig, shoulder, hand, 1.0, config).expect("arm");
        let mut locker = FootLocker::default();
        let mut player = RiggedSkeletonPlayer::new(Arc::clone(&rig));
        let idle = rig.clip_index("Idle_Loop").expect("clip");
        player.play(idle, RigPlayback::default()).expect("clip");
        let ledge = |x: f32, _| Some(if x > 0.0 { 0.2 } else { 0.0 });
        let mut animated = Vec::new();
        for _ in 0..180 {
            player.advance(DT);
            animated = player.joint_matrices().to_vec();
            locker
                .apply_to_rig(&mut player, &legs, Mat4::IDENTITY, DT, ledge)
                .expect("legs of this rig");
            arm.apply(&mut player, Mat4::IDENTITY, DT, &[])
                .expect("arm of this rig");
        }
        let moved = |joint: usize| {
            (player.joint_matrices()[joint].w_axis - animated[joint].w_axis).truncate()
        };
        let [left, right] = legs.ankles.map(moved);
        assert!(
            (left.y - 0.2).abs() < 0.01,
            "left foot on the ledge: {left}"
        );
        assert!(right.y.abs() < 0.01, "right foot on the ground: {right}");
        assert!(moved(hand).x > 0.1, "wind moves the hand: {}", moved(hand));
    }
}
