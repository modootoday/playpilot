//! Standalone native GPU player (`playpilot run --windowed` / `--render-screenshot`)
//! and standalone windowed Studio editor (`playpilot edit <project_dir>`).
//!
//! Compiled strictly behind `--features native-player` so default workspace tests
//! and `wasm32-unknown-unknown` builds remain completely free of desktop GPU and
//! audio hardware requirements.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use pp_assets::{AssetId, ResolverReport};
use pp_audio::{CpalAudioBackend, ProceduralSfxKind};
use pp_base::{DVec3, EngineError, EngineResult, FrameStats, Mat4, Vec3};
use pp_physics::FIXED_STEP_DT;
use pp_render::{
    AtmosphereParams, DebugLineBatch, EnvironmentMood, GpuCookedScene, GpuMeshId, GpuPakCache,
    GpuResourceUsage, GpuSceneRenderer, PbrMaterial, RenderCamera, SceneDrawItem, SceneFrameInput,
    SceneLightingParams, build_box_mesh,
};
use pp_world::baked_world::SelectedLodTicket;
use serde::{Deserialize, Serialize};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::egui_overlay::{EguiOverlayRenderer, GameHudFrame, StudioPanelState};
use crate::live_session::{
    LiveAudioCue, LiveCookedDrawSource, LiveLightingState, LiveProjectSession, StaticLodDistance,
};
use crate::panels::{HotReloadKind, HotReloadMonitor, ProfilerHistory, RenderGraphInspector};
use crate::runtime::ProjectRunConfig;

const DEFAULT_WINDOW_WIDTH: u32 = 1280;
const DEFAULT_WINDOW_HEIGHT: u32 = 720;
const MIN_SCREENSHOT_DIM: u32 = 64;
const MAX_SCREENSHOT_DIM: u32 = 4096;
const STREAM_UPLOAD_LIMIT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_FRAME_DELTA_SEC: f32 = 0.1;

/// Execution mode for the standalone native GPU player/editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowMode {
    /// Clean runtime view (`playpilot run --windowed`); `F1` still toggles Studio overlay.
    Play,
    /// Full Studio authoring view (`playpilot edit <project_dir>`); panel and picking start active.
    Edit,
}

impl WindowMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Play => "play",
            Self::Edit => "edit",
        }
    }
}

/// Deterministic summary emitted by [`render_project_screenshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuRenderReceipt {
    /// Project slug or scene name.
    pub project_id: String,
    /// Input source kind (`"project_dir"` or `"pppak"`).
    pub source_kind: String,
    /// Window mode (`"play"` or `"edit"`).
    pub mode: String,
    /// GPU adapter description reported by `wgpu`.
    pub adapter: String,
    /// Graphics API backend name (Vulkan / DX12 / Metal).
    pub backend: String,
    /// Rendered image width in pixels.
    pub width: u32,
    /// Rendered image height in pixels.
    pub height: u32,
    /// Fixed 60 Hz ticks stepped before capture.
    pub ticks_executed: u32,
    /// Total static draw items submitted on the captured frame.
    pub draw_calls: usize,
    /// Number of retained eager `.ppbindings` scenes uploaded to GPU.
    pub cooked_scenes_uploaded: usize,
    /// Number of `.ppworld` chunks resident at capture time.
    pub streamed_chunks_loaded: usize,
    /// Live GPU mesh leaks remaining after full teardown.
    pub gpu_leaks_meshes: usize,
    /// Live GPU texture-set leaks remaining after full teardown.
    pub gpu_leaks_textures: usize,
    /// Live GPU bytes remaining after full teardown.
    pub gpu_leaks_bytes: u64,
    /// Output PNG file path written on disk.
    pub output_png: String,
}

/// Additional receipt for the explicit static LOD screenshot API. The old
/// GpuRenderReceipt is unchanged. Counts are submitted static draw geometry,
/// not GPU-culled or rasterized triangles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuStaticLodRenderReceipt {
    pub render: GpuRenderReceipt,
    pub budget_denied: bool,
    pub coarse_draw_items: usize,
    pub coarse_submitted_triangles: usize,
}

/// Bounded native authored terrain screenshot preview, independent of the
/// resolver budget. Limits count unique full grids and their actual tracked
/// static GPU buffer bytes, including simultaneously staged replacements.
#[derive(Debug, Clone, Copy)]
pub struct TerrainPreviewLimits {
    pub max_coords: usize,
    pub max_vertices: usize,
    pub max_mesh_bytes: u64,
}
impl Default for TerrainPreviewLimits {
    fn default() -> Self {
        Self {
            max_coords: 64,
            max_vertices: 262_144,
            max_mesh_bytes: 32 * 1024 * 1024,
        }
    }
}

/// Submitted terrain geometry, not rasterized triangles or total driver VRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerrainPreviewReceipt {
    pub coordinates: usize,
    pub unique_grids: usize,
    pub unique_vertices: usize,
    pub submitted_triangles: usize,
    pub mesh_bytes: u64,
}

type TerrainKey = (AssetId, u32);
type TerrainPlacement = (TerrainKey, [f64; 2]);
struct TerrainGeometry {
    mesh: GpuMeshId,
    vertices: usize,
    triangles: usize,
    bytes: u64,
}
struct TerrainPreview {
    limits: TerrainPreviewLimits,
    ready: bool,
    coords: BTreeMap<pp_world::ChunkCoord, TerrainPlacement>,
    geometry: BTreeMap<TerrainKey, TerrainGeometry>,
}
fn terrain_counts(
    t: pp_world::baked_world::ResidentTerrain<'_>,
) -> EngineResult<(usize, usize, u64)> {
    let invalid = || EngineError::InvalidArgument("invalid native terrain grid".into());
    let capacity = || EngineError::OutOfCapacity("native terrain preview grid limit".into());
    if t.width < 2 || t.depth < 2 || !t.sample_spacing.is_finite() || t.sample_spacing <= 0.0 {
        return Err(invalid());
    }
    let v = (t.width as usize)
        .checked_mul(t.depth as usize)
        .ok_or_else(capacity)?;
    let tris = (t.width as usize - 1)
        .checked_mul(t.depth as usize - 1)
        .and_then(|n| n.checked_mul(2))
        .ok_or_else(capacity)?;
    if v > 262_144 || tris > 524_288 {
        return Err(capacity());
    }
    if t.heights.len() != v {
        return Err(invalid());
    }
    // Every grid vertex is referenced. Triangle-list width is therefore
    // determined by v-1; both winding buffers are included.
    let bytes = v as u64 * 72 + tris as u64 * 6 * if v <= 65_536 { 2 } else { 4 };
    Ok((v, tris, bytes))
}

fn neutral_terrain_mesh(
    t: pp_world::baked_world::ResidentTerrain<'_>,
) -> EngineResult<pp_render::MeshData> {
    let (v, tris, _) = terrain_counts(t)?;
    let invalid = || EngineError::InvalidArgument("unrepresentable native terrain geometry".into());
    let mut mesh = pp_render::MeshData::new();
    mesh.vertices
        .try_reserve_exact(v)
        .map_err(|_| EngineError::OutOfCapacity("terrain vertices".into()))?;
    mesh.indices
        .try_reserve_exact(tris * 3)
        .map_err(|_| EngineError::OutOfCapacity("terrain indices".into()))?;
    for z in 0..t.depth {
        for x in 0..t.width {
            let local = |i: u32, n: u32| {
                (f64::from(i) - f64::from(n - 1) * 0.5) * f64::from(t.sample_spacing)
            };
            let xx = local(x, t.width);
            let zz = local(z, t.depth);
            let y = t.heights[(z * t.width + x) as usize];
            let pos = [xx as f32, y, zz as f32];
            if !pos.iter().all(|x| x.is_finite())
                || (f64::from(pos[0]) - xx).abs() > 0.001
                || (f64::from(pos[2]) - zz).abs() > 0.001
            {
                return Err(invalid());
            }
            mesh.vertices.push(pp_render::PbrVertex::new(
                pos,
                [0.; 3],
                [1.; 4],
                [0., 0., 0.92, 0.04],
                [0.; 3],
                1.,
            ));
        }
    }
    for z in 0..t.depth - 1 {
        for x in 0..t.width - 1 {
            let a = z * t.width + x;
            let b = a + 1;
            let c = a + t.width;
            let d = c + 1;
            // Same fixed diagonal and upward winding as the builtin heightfield.
            mesh.indices.extend_from_slice(&[a, c, d, a, d, b]);
        }
    }
    for tri in mesh.indices.as_chunks::<3>().0 {
        let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        let pos = |i: usize| Vec3::from_array(mesh.vertices[i].pos);
        let n = (pos(b) - pos(a)).cross(pos(c) - pos(a));
        if !n.is_finite() || n.y <= 0.0 {
            return Err(invalid());
        }
        for i in [a, b, c] {
            mesh.vertices[i].normal = (Vec3::from_array(mesh.vertices[i].normal) + n).to_array();
        }
    }
    for vertex in &mut mesh.vertices {
        vertex.normal = Vec3::from_array(vertex.normal)
            .try_normalize()
            .ok_or_else(invalid)?
            .to_array();
    }
    Ok(mesh)
}

impl TerrainPreview {
    fn new(limits: TerrainPreviewLimits) -> EngineResult<Self> {
        let hard = TerrainPreviewLimits::default();
        if limits.max_coords == 0
            || limits.max_coords > hard.max_coords
            || limits.max_vertices == 0
            || limits.max_vertices > hard.max_vertices
            || limits.max_mesh_bytes == 0
            || limits.max_mesh_bytes > hard.max_mesh_bytes
        {
            return Err(EngineError::InvalidArgument(
                "invalid native terrain preview limits".into(),
            ));
        }
        Ok(Self {
            limits,
            ready: false,
            coords: BTreeMap::new(),
            geometry: BTreeMap::new(),
        })
    }
    fn placements(
        session: &LiveProjectSession,
        limit: usize,
    ) -> EngineResult<BTreeMap<pp_world::ChunkCoord, TerrainPlacement>> {
        let loader = session.world_loader().ok_or_else(|| {
            EngineError::InvalidArgument("terrain preview requires an authored cooked world".into())
        })?;
        let mut coords = BTreeMap::new();
        for (coord, _) in loader.resident_chunks() {
            if let Some(t) = loader.resident_terrain(coord)? {
                if coords.len() == limit {
                    return Err(EngineError::OutOfCapacity(
                        "terrain preview coordinates".into(),
                    ));
                }
                coords.insert(
                    coord,
                    ((t.heightfield, t.sample_spacing.to_bits()), t.center_world),
                );
            }
        }
        Ok(coords)
    }
    fn sync(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        session: &LiveProjectSession,
    ) -> EngineResult<()> {
        self.ready = false;
        let coords = Self::placements(session, self.limits.max_coords)?;
        let loader = session.world_loader().expect("checked world");
        let desired: BTreeSet<_> = coords.values().map(|(key, _)| *key).collect();
        let mut pending = BTreeMap::new();
        let mut peak_v: usize = self.geometry.values().map(|g| g.vertices).sum();
        let mut peak_b: u64 = self.geometry.values().map(|g| g.bytes).sum();
        for (&coord, &(key, _)) in &coords {
            if self.geometry.contains_key(&key) || pending.contains_key(&key) {
                continue;
            }
            let source = loader
                .resident_terrain(coord)?
                .ok_or_else(|| EngineError::InvalidArgument("missing preview terrain".into()))?;
            let (v, tris, bytes) = terrain_counts(source)?;
            peak_v = peak_v
                .checked_add(v)
                .ok_or_else(|| EngineError::OutOfCapacity("terrain preview vertices".into()))?;
            peak_b = peak_b
                .checked_add(bytes)
                .ok_or_else(|| EngineError::OutOfCapacity("terrain preview bytes".into()))?;
            if peak_v > self.limits.max_vertices || peak_b > self.limits.max_mesh_bytes {
                return Err(EngineError::OutOfCapacity(
                    "native terrain preview staged peak".into(),
                ));
            }
            pending.insert(key, (source, v, tris, bytes));
        }
        let mut staged = BTreeMap::new();
        for (key, (source, v, tris, bytes)) in pending {
            let result = neutral_terrain_mesh(source).and_then(|mesh| {
                if pp_render::static_mesh_buffer_bytes(mesh.vertices.len(), &mesh.indices) != bytes
                {
                    return Err(EngineError::InvalidArgument(
                        "terrain preview buffer estimate mismatch".into(),
                    ));
                }
                renderer.upload_mesh(&mesh)
            });
            match result {
                Ok(mesh) => {
                    staged.insert(
                        key,
                        TerrainGeometry {
                            mesh,
                            vertices: v,
                            triangles: tris,
                            bytes,
                        },
                    );
                }
                Err(e) => {
                    for g in staged.into_values() {
                        renderer.release_mesh(g.mesh)?;
                    }
                    return Err(e);
                }
            }
        }
        // Publish only after every desired grid is ready; release last owners.
        self.geometry.append(&mut staged);
        let obsolete: Vec<_> = self
            .geometry
            .keys()
            .filter(|key| !desired.contains(key))
            .copied()
            .collect();
        for key in obsolete {
            renderer.release_mesh(self.geometry[&key].mesh)?;
            self.geometry.remove(&key);
        }
        self.coords = coords;
        self.ready = true;
        Ok(())
    }
    fn append_draws(
        &self,
        session: &LiveProjectSession,
        draws: &mut Vec<SceneDrawItem>,
    ) -> EngineResult<()> {
        if !self.ready || Self::placements(session, self.limits.max_coords)? != self.coords {
            return Err(EngineError::InvalidArgument(
                "terrain preview snapshot not synchronized".into(),
            ));
        }
        let eye = session.camera().eye_position();
        for &(key, center) in self.coords.values() {
            let rel = DVec3::new(center[0], 0., center[1]) - eye;
            let local = rel.as_vec3();
            if !local.is_finite() || (local.as_dvec3() - rel).abs().max_element() > 0.001 {
                return Err(EngineError::InvalidArgument(
                    "terrain preview camera-relative placement precision".into(),
                ));
            }
            draws.push(
                SceneDrawItem::new(self.geometry[&key].mesh, Mat4::from_translation(local))
                    .with_pbr_material(0),
            );
        }
        Ok(())
    }
    fn receipt(&self) -> TerrainPreviewReceipt {
        TerrainPreviewReceipt {
            coordinates: self.coords.len(),
            unique_grids: self.geometry.len(),
            unique_vertices: self.geometry.values().map(|g| g.vertices).sum(),
            submitted_triangles: self
                .coords
                .values()
                .map(|(key, _)| self.geometry[key].triangles)
                .sum(),
            mesh_bytes: self.geometry.values().map(|g| g.bytes).sum(),
        }
    }
    fn release(self, renderer: &mut GpuSceneRenderer) -> EngineResult<()> {
        let mut result = Ok(());
        for g in self.geometry.into_values() {
            result = result.and(renderer.release_mesh(g.mesh));
        }
        result
    }
}
/// GPU-side resources owned for a live [`LiveProjectSession`].
struct GpuProjectScene {
    terrain: Option<TerrainPreview>,
    ground_mesh: GpuMeshId,
    entity_box_mesh: GpuMeshId,
    cooked_scenes: Vec<GpuCookedScene>,
    pak_cache: GpuPakCache,
    synced_resident: Option<BTreeSet<AssetId>>,
    eager_order: Vec<(usize, LiveCookedDrawSource)>,
    streamed_order: BTreeMap<AssetId, usize>,
}

impl GpuProjectScene {
    fn new(renderer: &mut GpuSceneRenderer, session: &LiveProjectSession) -> EngineResult<Self> {
        let ground_mesh = renderer.upload_mesh(&build_box_mesh(
            Vec3::new(40.0, 0.1, 40.0),
            [0.24, 0.25, 0.28, 1.0],
            0.92,
            0.04,
            [0.0; 3],
        ))?;
        let entity_box_mesh = renderer.upload_mesh(&build_box_mesh(
            Vec3::new(0.5, 0.5, 0.5),
            [0.82, 0.78, 0.70, 1.0],
            0.55,
            0.12,
            [0.0; 3],
        ))?;

        let mut cooked_scenes = Vec::with_capacity(session.cooked_scenes().len());
        for scene in session.cooked_scenes() {
            cooked_scenes.push(renderer.upload_cooked_scene(scene)?);
        }

        let mut eager_order = Vec::with_capacity(cooked_scenes.len());
        let mut streamed_order = BTreeMap::new();
        for (ordinal, &source) in session.cooked_draw_order().iter().enumerate() {
            match source {
                LiveCookedDrawSource::Eager(_) => eager_order.push((ordinal, source)),
                LiveCookedDrawSource::StreamedStatic(root) => {
                    streamed_order.insert(root, ordinal);
                }
            }
        }
        Ok(Self {
            terrain: None,
            ground_mesh,
            entity_box_mesh,
            cooked_scenes,
            pak_cache: GpuPakCache::with_upload_limit(STREAM_UPLOAD_LIMIT_BYTES),
            synced_resident: None,
            eager_order,
            streamed_order,
        })
    }

    fn sync_streamed(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        session: &LiveProjectSession,
        report: Option<&ResolverReport>,
    ) -> EngineResult<()> {
        if let Some(terrain) = &mut self.terrain {
            terrain.sync(renderer, session)?;
        }
        let Some(loader) = session.world_loader() else {
            return Ok(());
        };
        let resolver = loader.resolver();
        if report.is_some() || self.synced_resident.is_none() {
            // Several fixed ticks can precede one GPU frame. Reconcile against
            // actual current residency, not just the last incremental report.
            let current: BTreeSet<_> = resolver.resident_ids().collect();
            let mut combined = report.cloned().unwrap_or_default();
            combined.loaded.extend(
                current
                    .iter()
                    .filter(|id| {
                        self.synced_resident
                            .as_ref()
                            .is_none_or(|previous| !previous.contains(id))
                    })
                    .copied(),
            );
            combined.loaded.sort_unstable();
            combined.loaded.dedup();
            self.synced_resident = Some(current);
            self.pak_cache.sync(renderer, resolver, &combined)?;
        } else if self.pak_cache.deferred_count() > 0 {
            self.pak_cache
                .sync(renderer, resolver, &ResolverReport::default())?;
        }
        Ok(())
    }

    /// Apply full-eye optional LOD policy before the same frame's cache sync,
    /// even when no fixed tick runs. Merge the actual resolver reports.
    fn sync_streamed_with_lod(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        session: &mut LiveProjectSession,
        report: Option<&ResolverReport>,
        policy: Option<StaticLodDistance>,
    ) -> EngineResult<bool> {
        let update = session.update_static_lod(policy)?;
        if let Some(lod_report) = update.report {
            let mut combined = report.cloned().unwrap_or_default();
            combined.loaded.extend(lod_report.loaded);
            combined.evicted.extend(lod_report.evicted);
            combined.failed.extend(lod_report.failed);
            self.sync_streamed(renderer, session, Some(&combined))?;
        } else {
            self.sync_streamed(renderer, session, report)?;
        }
        Ok(update.budget_denied)
    }

    #[cfg(test)]
    fn build_draws_and_materials(
        &self,
        renderer: &mut GpuSceneRenderer,
        session: &LiveProjectSession,
        show_debug: bool,
    ) -> EngineResult<(Vec<SceneDrawItem>, DebugLineBatch)> {
        let (draws, debug, _) =
            self.build_draws_with_selected_ack(renderer, session, show_debug)?;
        Ok((draws, debug))
    }

    fn build_draws_with_selected_ack(
        &self,
        renderer: &mut GpuSceneRenderer,
        session: &LiveProjectSession,
        show_debug: bool,
    ) -> EngineResult<(Vec<SceneDrawItem>, DebugLineBatch, Vec<SelectedLodTicket>)> {
        let mut materials: Vec<PbrMaterial> = Vec::with_capacity(16);
        // [0] subtle slate ground plane.
        materials.push(PbrMaterial {
            base_color: [0.22, 0.23, 0.26],
            metallic: 0.04,
            roughness: 0.92,
            emissive: [0.0; 3],
            normal_scale: 1.0,
            textures: None,
        });
        // [1] default ivory entity proxy.
        materials.push(PbrMaterial {
            base_color: [0.78, 0.72, 0.62],
            metallic: 0.12,
            roughness: 0.52,
            emissive: [0.0; 3],
            normal_scale: 1.0,
            textures: None,
        });

        let mut entity_mat_rows: BTreeMap<u64, u32> = BTreeMap::new();
        for (&ent_id, spec) in session.materials() {
            let row = materials.len() as u32;
            materials.push(PbrMaterial {
                base_color: [spec.base_color[0], spec.base_color[1], spec.base_color[2]],
                metallic: spec.metallic,
                roughness: spec.roughness,
                emissive: spec.emissive,
                normal_scale: 1.0,
                textures: None,
            });
            entity_mat_rows.insert(ent_id, row);
        }

        let mut cooked_offsets = Vec::with_capacity(self.cooked_scenes.len());
        for scene in &self.cooked_scenes {
            let offset = materials.len() as u32;
            materials.extend_from_slice(&scene.materials);
            cooked_offsets.push(offset);
        }
        let first_streamed_material = materials.len() as u32;
        if !self.pak_cache.materials().is_empty() {
            materials.extend_from_slice(self.pak_cache.materials());
        }
        renderer.set_materials(&materials)?;

        let cam = session.camera();
        let mut draws: Vec<SceneDrawItem> = Vec::with_capacity(32);
        let mut debug = DebugLineBatch::new();
        let mut tickets = Vec::new();

        // Ground slab anchored at world (0, -0.1, 0) in camera-relative coordinates.
        if let Some(terrain) = &self.terrain {
            terrain.append_draws(session, &mut draws)?;
        } else {
            let ground_rel = cam.to_relative(DVec3::new(0.0, -0.1, 0.0));
            draws.push(
                SceneDrawItem::new(self.ground_mesh, Mat4::from_translation(ground_rel))
                    .with_pbr_material(0),
            );
        }

        let selected = session.selected_entity_id();
        for (id, _, transform) in session.blueprint_entities_world() {
            let rel_pos = cam.to_relative(transform.position);
            let rot = transform.rotation.as_quat();
            let scale = transform.scale;
            let model = Mat4::from_scale_rotation_translation(scale, rot, rel_pos);
            let mat_row = entity_mat_rows.get(&id).copied().unwrap_or(1);
            draws.push(SceneDrawItem::new(self.entity_box_mesh, model).with_pbr_material(mat_row));

            let is_selected = selected == Some(id);
            if show_debug || is_selected {
                let half = scale * 0.55;
                let color = if is_selected {
                    [0.95, 0.78, 0.34, 1.0]
                } else {
                    [0.42, 0.78, 0.54, 0.9]
                };
                debug.push_aabb(rel_pos - half, rel_pos + half, color);
            }
        }

        // Preserve original pack table order across eager and streamed roots,
        // including the relative order of transparent/equal-depth draws.
        let scene_model = Mat4::from_translation(cam.to_relative(DVec3::ZERO));
        // Ownership is the union of raw visual roots of resident chunks,
        // not the resolver's expanded active pins or unpinned LRU entries.
        let roots: BTreeSet<_> = session
            .world_loader()
            .into_iter()
            .flat_map(|loader| {
                loader
                    .resident_chunks()
                    .filter_map(|(coord, _)| loader.chunk_visual_roots(coord))
            })
            .flatten()
            .copied()
            .collect();
        let eye = cam.eye_position();
        // Only eager tables and current visual roots take part in the frame
        // ordering. The complete archive table list was indexed once at init.
        let mut ready_sources = self.eager_order.clone();
        ready_sources.extend(roots.iter().filter_map(|root| {
            self.streamed_order
                .get(root)
                .map(|&ordinal| (ordinal, LiveCookedDrawSource::StreamedStatic(*root)))
        }));
        ready_sources.sort_unstable_by_key(|(ordinal, _)| *ordinal);
        for (_, source) in ready_sources {
            match source {
                LiveCookedDrawSource::Eager(index) => {
                    let scene = &self.cooked_scenes[index];
                    draws.extend(scene.static_draws(scene_model, cooked_offsets[index], 0));
                }
                LiveCookedDrawSource::StreamedStatic(root) => {
                    let Some(instances) = session.streamed_static_scene(root) else {
                        continue;
                    };
                    let start = draws.len();
                    let ticket_start = tickets.len();
                    for (selected, canonical) in instances {
                        let mut relative = *canonical;
                        relative[12] -= eye.x;
                        relative[13] -= eye.y;
                        relative[14] -= eye.z;
                        let model = Mat4::from_cols_array(&relative.map(|v| v as f32));
                        let item = model
                            .is_finite()
                            .then(|| {
                                if let Some((current, pending)) =
                                    session.selected_only_lod(selected.base)
                                {
                                    // During a warm handoff the committed mesh
                                    // must remain available, independent of LOD0.
                                    let current = self.pak_cache.static_draw(
                                        current,
                                        model,
                                        first_streamed_material,
                                    )?;
                                    if let Some(ticket) = pending
                                        && let Some(item) = self.pak_cache.static_draw(
                                            ticket.mesh(),
                                            model,
                                            first_streamed_material,
                                        )
                                    {
                                        tickets.push(ticket);
                                        return Some(item);
                                    }
                                    return Some(current);
                                } // Hard-owned base must be ready before optional
                                // coarse publication, so a warm root can always
                                // return to base without a second readiness gap.
                                let base = self.pak_cache.static_draw(
                                    *selected,
                                    model,
                                    first_streamed_material,
                                )?;
                                Some(
                                    session
                                        .selected_static_lod(selected.base)
                                        .and_then(|coarse| {
                                            self.pak_cache.static_draw(
                                                coarse,
                                                model,
                                                first_streamed_material,
                                            )
                                        })
                                        .unwrap_or(base),
                                )
                            })
                            .flatten();
                        let Some(item) = item else {
                            // Publish only a complete ready root. A missing
                            // upload can temporarily leave the region unrepresented.
                            draws.truncate(start);
                            tickets.truncate(ticket_start);
                            break;
                        };
                        draws.push(item);
                    }
                }
            }
        }

        Ok((draws, debug, tickets))
    }

    // A skipped swapchain frame (Ok without the render callback) is not an
    // accepted frame. Only actual submission or completed readback can retire
    // old selected pins; sync real eviction reports after the submission.
    fn accept_selected_submission(
        &mut self,
        renderer: &mut GpuSceneRenderer,
        session: &mut LiveProjectSession,
        submitted: bool,
        tickets: &[SelectedLodTicket],
    ) -> EngineResult<()> {
        if submitted && !tickets.is_empty() {
            let report = session.acknowledge_selected_only_lods(tickets)?;
            self.sync_streamed(renderer, session, Some(&report))?;
        }
        Ok(())
    }

    fn release(mut self, renderer: &mut GpuSceneRenderer) -> EngineResult<GpuResourceUsage> {
        let mut result = renderer.release_mesh(self.ground_mesh);
        if let Some(terrain) = self.terrain {
            result = result.and(terrain.release(renderer));
        }
        result = result.and(renderer.release_mesh(self.entity_box_mesh));
        for scene in self.cooked_scenes {
            result = result.and(renderer.release_cooked_scene(scene));
        }
        result = result.and(self.pak_cache.clear(renderer));
        result?;
        Ok(renderer.resource_usage())
    }
}

fn build_render_camera(session: &LiveProjectSession) -> RenderCamera {
    let cam = session.camera();
    RenderCamera {
        position: Vec3::ZERO,
        target: cam.forward(),
        up: Vec3::Y,
        fov_y_rad: cam.fov_deg.clamp(15.0, 110.0).to_radians(),
        near: cam.near,
        far: cam.far,
    }
}

fn build_lighting_params(state: LiveLightingState, time_sec: f32) -> SceneLightingParams {
    let mut atmosphere = AtmosphereParams::from_mood(EnvironmentMood::Dawn);
    atmosphere.sun_direction = state.sun_direction();
    atmosphere.fog_density = state.fog_density.max(0.0);
    SceneLightingParams {
        atmosphere,
        bloom_intensity: state.bloom_intensity.max(0.0),
        time_sec,
        enable_ssao: state.enable_ssao,
        enable_god_rays: state.enable_god_rays,
        enable_normal_maps: state.enable_normal_maps,
        ssao_strength: state.ssao_strength.clamp(0.0, 2.0),
        god_ray_intensity: state.god_ray_intensity.clamp(0.0, 2.0),
        ..SceneLightingParams::default()
    }
}

fn sync_panel_from_session(
    studio: &mut StudioPanelState,
    session: &LiveProjectSession,
    renderer: &GpuSceneRenderer,
    frame_ms: f32,
    draw_count: usize,
) {
    let light = session.lighting();
    studio.sun_elevation_deg = light.sun_elevation_deg;
    studio.sun_azimuth_deg = light.sun_azimuth_deg;
    studio.fog_density = light.fog_density;
    studio.bloom_intensity = light.bloom_intensity;
    studio.exposure = light.exposure;
    studio.enable_ssao = light.enable_ssao;
    studio.enable_god_rays = light.enable_god_rays;
    studio.enable_normal_maps = light.enable_normal_maps;
    studio.ssao_strength = light.ssao_strength;
    studio.god_ray_intensity = light.god_ray_intensity;

    let (undo_count, redo_count) = session.history_counts();
    studio.undo_count = undo_count;
    studio.redo_count = redo_count;
    studio.script_status = session.script_status_summary();
    studio.render_adapter = format!("{} ({})", renderer.adapter_name(), renderer.backend_name());
    studio.frame_ms = frame_ms;
    studio.draw_count = draw_count;

    if let Some((label, pos, yaw, scale)) = session.selected_entity_ui_fields() {
        studio.selected_entity_label = Some(label);
        studio.selected_position = pos;
        studio.selected_yaw_deg = yaw;
        studio.selected_scale = scale;
    } else {
        studio.selected_entity_label = None;
    }
}

fn dispatch_audio_cues(
    audio: &CpalAudioBackend,
    session: &LiveProjectSession,
    cues: &[LiveAudioCue],
) {
    if !audio.is_active() || cues.is_empty() {
        return;
    }
    let cam = session.camera();
    let eye = cam.eye_position();
    let right = cam.right();
    for cue in cues {
        let lower = cue.cue_id.to_ascii_lowercase();
        let kind = if lower.contains("parry") {
            ProceduralSfxKind::ParryChime
        } else if lower.contains("heal") || lower.contains("chime") {
            ProceduralSfxKind::HealChime
        } else if lower.contains("hit") || lower.contains("impact") {
            ProceduralSfxKind::HitImpact
        } else if lower.contains("step") || lower.contains("foot") {
            ProceduralSfxKind::Footstep
        } else if lower.contains("heavy") || lower.contains("swing") {
            ProceduralSfxKind::HeavySwing
        } else if lower.contains("block") || lower.contains("shield") {
            ProceduralSfxKind::ShieldBlock
        } else if lower.contains("roar") || lower.contains("boss") {
            ProceduralSfxKind::BossRoar
        } else if lower.contains("slash") || lower.contains("attack") {
            ProceduralSfxKind::LightSlash
        } else if lower.contains("dodge") || lower.contains("roll") {
            ProceduralSfxKind::DodgeRustle
        } else {
            ProceduralSfxKind::BeaconHum
        };

        let (gain, pan) = if let Some(pos) = cue.position {
            let delta = DVec3::new(pos[0], pos[1], pos[2]) - eye;
            let dist = delta.length().max(1.0);
            let atten = (1.0 / (1.0 + dist * 0.08)) as f32;
            let pan_val = if dist > 1e-4 {
                (delta / dist).as_vec3().dot(right).clamp(-1.0, 1.0)
            } else {
                0.0
            };
            ((cue.gain * atten).clamp(0.0, 1.0), pan_val)
        } else {
            (cue.gain.clamp(0.0, 1.0), 0.0)
        };
        audio.trigger_sfx(kind, gain, pan);
    }
}

/// Renders a project directory or cooked `.pppak` bundle offscreen to a PNG file and
/// verifies zero GPU resource leaks on teardown.
pub fn render_project_screenshot(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    out_png: impl AsRef<Path>,
    width: u32,
    height: u32,
) -> EngineResult<GpuRenderReceipt> {
    Ok(render_project_screenshot_internal(
        target, config, mode, out_png, width, height, None, false, None,
    )?
    .0
    .render)
}

/// Opt in to caller-defined native static visual root distance LOD when
/// capturing a cooked world. Existing screenshot entry stays base LOD0.
/// Pending or denied supplemental uploads use the hard-owned ready base.
pub fn render_project_screenshot_with_lod(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    out_png: impl AsRef<Path>,
    width: u32,
    height: u32,
    policy: StaticLodDistance,
) -> EngineResult<GpuStaticLodRenderReceipt> {
    render_project_screenshot_internal(
        target,
        config,
        mode,
        out_png,
        width,
        height,
        Some(policy),
        false,
        None,
    )
    .map(|r| r.0)
}

/// Capture a native cooked world with explicit warm selected-only LOD pins.
/// The original ready level is retained until actual readback succeeds.
pub fn render_project_screenshot_selected_lods(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    out_png: impl AsRef<Path>,
    width: u32,
    height: u32,
    policy: StaticLodDistance,
) -> EngineResult<GpuStaticLodRenderReceipt> {
    render_project_screenshot_internal(
        target,
        config,
        mode,
        out_png,
        width,
        height,
        Some(policy),
        true,
        None,
    )
    .map(|r| r.0)
}

/// Capture actual resident authored terrain rather than the decorative slab.
/// Explicit native screenshot opt-in. Full grids, no CDLOD or seam repair.
/// A capacity/precision failure returns an error rather than a partial image.
pub fn render_project_screenshot_with_terrain(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    out_png: impl AsRef<Path>,
    width: u32,
    height: u32,
    limits: TerrainPreviewLimits,
) -> EngineResult<(GpuRenderReceipt, TerrainPreviewReceipt)> {
    let (render, terrain) = render_project_screenshot_internal(
        target,
        config,
        mode,
        out_png,
        width,
        height,
        None,
        false,
        Some(limits),
    )?;
    Ok((render.render, terrain.expect("explicit terrain preview")))
}
#[expect(
    clippy::too_many_arguments,
    reason = "private entry preserves existing public call shapes"
)]
fn render_project_screenshot_internal(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    out_png: impl AsRef<Path>,
    width: u32,
    height: u32,
    policy: Option<StaticLodDistance>,
    selected_only: bool,
    terrain_limits: Option<TerrainPreviewLimits>,
) -> EngineResult<(GpuStaticLodRenderReceipt, Option<TerrainPreviewReceipt>)> {
    config.validate()?;
    if !(MIN_SCREENSHOT_DIM..=MAX_SCREENSHOT_DIM).contains(&width)
        || !(MIN_SCREENSHOT_DIM..=MAX_SCREENSHOT_DIM).contains(&height)
    {
        return Err(EngineError::InvalidArgument(format!(
            "screenshot dimensions must be within {MIN_SCREENSHOT_DIM}..={MAX_SCREENSHOT_DIM}, got {width}x{height}"
        )));
    }

    let mut session = if selected_only {
        LiveProjectSession::open_pak_file_selected_lods(target.as_ref(), config)?
    } else {
        LiveProjectSession::open_path(target.as_ref(), config)?
    };
    if mode == WindowMode::Edit && !session.is_editable() {
        return Err(EngineError::InvalidArgument(
            "edit mode requires a StudioProject directory, not a read-only .pppak".to_owned(),
        ));
    }

    let mut last_report: Option<ResolverReport> = None;
    let mut streamed_chunks = 0usize;
    for _ in 0..config.ticks {
        let tick = session.step_fixed_tick()?;
        if tick.resolver_report.is_some() {
            last_report = tick.resolver_report;
        }
        streamed_chunks = tick.world_chunks_loaded;
    }

    let mut renderer = GpuSceneRenderer::new_headless(width, height)?;
    let adapter = renderer.adapter_name().to_owned();
    let backend = renderer.backend_name().to_owned();

    let mut gpu_scene = GpuProjectScene::new(&mut renderer, &session)?;
    gpu_scene.terrain = terrain_limits.map(TerrainPreview::new).transpose()?;
    let cooked_scenes_uploaded = gpu_scene.cooked_scenes.len();
    let budget_denied = gpu_scene.sync_streamed_with_lod(
        &mut renderer,
        &mut session,
        last_report.as_ref(),
        policy,
    )?;

    let show_debug = matches!(mode, WindowMode::Edit);
    let (draws, debug_lines, tickets) =
        gpu_scene.build_draws_with_selected_ack(&mut renderer, &session, show_debug)?;
    let draw_calls = draws.len();
    let mut coarse_meshes = HashMap::new();
    if let Some(loader) = session.world_loader().filter(|_| policy.is_some()) {
        for root in loader
            .resident_chunks()
            .filter_map(|(coord, _)| loader.chunk_visual_roots(coord))
            .flatten()
        {
            if let Some(instances) = session.streamed_static_scene(*root) {
                for (base, _) in instances {
                    let mut levels = Vec::new();
                    if let Some((current, pending)) = session.selected_only_lod(base.base) {
                        levels.push(current);
                        levels.extend(pending.map(SelectedLodTicket::mesh));
                    } else {
                        levels.extend(session.selected_static_lod(base.base));
                    }
                    for selected in levels.into_iter().filter(|selected| selected.level == 1) {
                        let Some(draw) =
                            gpu_scene.pak_cache.static_draw(selected, Mat4::IDENTITY, 0)
                        else {
                            continue;
                        };
                        if let Some(pp_assets::CookedAsset::Mesh(mesh)) =
                            loader.resolver().asset(selected.mesh)
                        {
                            coarse_meshes.insert(draw.mesh, mesh.indices.len() / 3);
                        }
                    }
                }
            }
        }
    }
    let mut coarse_draw_items = 0;
    let mut coarse_submitted_triangles = 0_usize;
    for draw in &draws {
        if let Some(&tris) = coarse_meshes.get(&draw.mesh) {
            coarse_draw_items += 1;
            coarse_submitted_triangles = coarse_submitted_triangles.saturating_add(tris);
        }
    }
    let frame_input = SceneFrameInput {
        camera: build_render_camera(&session),
        lighting: build_lighting_params(session.lighting(), config.ticks as f32 * FIXED_STEP_DT),
        draw_items: &draws,
        debug_lines: (!debug_lines.vertices.is_empty()).then_some(&debug_lines),
        ..SceneFrameInput::default()
    };

    let rgba = renderer.render_frame_to_rgba8(&frame_input)?;
    gpu_scene.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
    let out_path = out_png.as_ref();
    GpuSceneRenderer::save_rgba8_png(out_path, width, height, &rgba)?;

    let terrain_receipt = gpu_scene.terrain.as_ref().map(TerrainPreview::receipt);
    let leaks = gpu_scene.release(&mut renderer)?;

    Ok((
        GpuStaticLodRenderReceipt {
            budget_denied,
            coarse_draw_items,
            coarse_submitted_triangles,
            render: GpuRenderReceipt {
                project_id: session.project_id().to_owned(),
                source_kind: session.source_kind().to_owned(),
                mode: mode.as_str().to_owned(),
                adapter,
                backend,
                width,
                height,
                ticks_executed: config.ticks,
                draw_calls,
                cooked_scenes_uploaded,
                streamed_chunks_loaded: streamed_chunks,
                gpu_leaks_meshes: leaks.meshes + leaks.skinned_meshes,
                gpu_leaks_textures: leaks.texture_sets,
                gpu_leaks_bytes: leaks.mesh_bytes + leaks.texture_bytes,
                output_png: out_path.to_string_lossy().into_owned(),
            },
        },
        terrain_receipt,
    ))
}

/// Launches the interactive windowed GPU player (`WindowMode::Play`) or standalone
/// PlayPilot Studio editor (`WindowMode::Edit`).
pub fn run_windowed_player(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
) -> EngineResult<()> {
    run_windowed_player_internal(target, config, mode, None, false)
}

/// Opt in to caller-defined distance LOD for supported static visual roots
/// in the native player. Existing entrypoint and ProjectRunConfig are unchanged.
pub fn run_windowed_player_with_lod(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    policy: StaticLodDistance,
) -> EngineResult<()> {
    run_windowed_player_internal(target, config, mode, Some(policy), false)
}

/// Native cooked-world explicit warm selected-only LOD player. Existing
/// supplemental and default entrypoints keep their original ownership.
pub fn run_windowed_player_selected_lods(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    policy: StaticLodDistance,
) -> EngineResult<()> {
    run_windowed_player_internal(target, config, mode, Some(policy), true)
}
fn run_windowed_player_internal(
    target: impl AsRef<Path>,
    config: &ProjectRunConfig,
    mode: WindowMode,
    policy: Option<StaticLodDistance>,
    selected_only: bool,
) -> EngineResult<()> {
    config.validate()?;
    let session = if selected_only {
        LiveProjectSession::open_pak_file_selected_lods(target.as_ref(), config)?
    } else {
        LiveProjectSession::open_path(target.as_ref(), config)?
    };
    if mode == WindowMode::Edit && !session.is_editable() {
        return Err(EngineError::InvalidArgument(
            "playpilot edit requires a StudioProject directory".to_owned(),
        ));
    }

    let event_loop = EventLoop::new()
        .map_err(|err| EngineError::Internal(format!("failed to create event loop: {err}")))?;

    let mut app = NativePlayerApp {
        session,
        mode,
        lod_policy: policy,
        window: None,
        renderer: None,
        overlay: None,
        gpu_scene: None,
        audio: CpalAudioBackend::new(),
        studio: StudioPanelState {
            visible: matches!(mode, WindowMode::Edit),
            picking_enabled: matches!(mode, WindowMode::Edit),
            show_debug_wireframes: matches!(mode, WindowMode::Edit),
            master_volume: 0.75,
            ..StudioPanelState::default()
        },
        profiler: ProfilerHistory::new(120),
        graph_inspector: RenderGraphInspector::new(),
        hot_reload: HotReloadMonitor::new(32),
        start_time: Instant::now(),
        last_frame: Instant::now(),
        sim_accumulator: 0.0,
        frame_index: 0,
        rmb_down: false,
        last_cursor: None,
        modifiers: ModifiersState::empty(),
        pressed_keys: Vec::new(),
        pending_error: None,
        title_path: target.as_ref().to_path_buf(),
    };

    let run_res = event_loop.run_app(&mut app);
    app.teardown();
    if let Some(err) = app.pending_error.take() {
        return Err(err);
    }
    run_res.map_err(|err| EngineError::Internal(format!("window event loop error: {err}")))
}

struct NativePlayerApp {
    session: LiveProjectSession,
    mode: WindowMode,
    lod_policy: Option<StaticLodDistance>,
    window: Option<Arc<Window>>,
    renderer: Option<GpuSceneRenderer>,
    overlay: Option<EguiOverlayRenderer>,
    gpu_scene: Option<GpuProjectScene>,
    audio: CpalAudioBackend,
    studio: StudioPanelState,
    profiler: ProfilerHistory,
    graph_inspector: RenderGraphInspector,
    hot_reload: HotReloadMonitor,
    start_time: Instant,
    last_frame: Instant,
    sim_accumulator: f32,
    frame_index: u64,
    rmb_down: bool,
    last_cursor: Option<(f64, f64)>,
    modifiers: ModifiersState,
    pressed_keys: Vec<KeyCode>,
    pending_error: Option<EngineError>,
    title_path: PathBuf,
}

impl NativePlayerApp {
    fn teardown(&mut self) {
        if let (Some(scene), Some(renderer)) = (self.gpu_scene.take(), self.renderer.as_mut()) {
            let _ = scene.release(renderer);
        }
        self.overlay = None;
        self.renderer = None;
        self.window = None;
    }

    fn key_held(&self, key: KeyCode) -> bool {
        self.pressed_keys.contains(&key)
    }

    fn set_key(&mut self, key: KeyCode, pressed: bool) {
        if pressed {
            if !self.pressed_keys.contains(&key) {
                self.pressed_keys.push(key);
            }
        } else {
            self.pressed_keys.retain(|k| *k != key);
        }
    }

    fn update_camera_movement(&mut self, dt: f32) {
        let speed = 8.0 * f64::from(dt);
        let mut right = 0.0;
        let mut forward = 0.0;
        let mut up = 0.0;
        if self.key_held(KeyCode::KeyD) {
            right += speed;
        }
        if self.key_held(KeyCode::KeyA) {
            right -= speed;
        }
        if self.key_held(KeyCode::KeyW) {
            forward += speed;
        }
        if self.key_held(KeyCode::KeyS) {
            forward -= speed;
        }
        if self.key_held(KeyCode::KeyE) {
            up += speed;
        }
        if self.key_held(KeyCode::KeyQ) {
            up -= speed;
        }
        if right != 0.0 || forward != 0.0 || up != 0.0 {
            self.session.camera_mut().pan_local(right, forward, up);
        }
    }

    fn handle_pick_click(&mut self) {
        if !self.studio.picking_enabled {
            return;
        }
        let (Some(cursor), Some(window)) = (self.last_cursor, self.window.as_ref()) else {
            return;
        };
        let size = window.inner_size();
        if size.width == 0 || size.height == 0 {
            return;
        }
        let ndc_x = (cursor.0 / f64::from(size.width)) as f32 * 2.0 - 1.0;
        let ndc_y = 1.0 - (cursor.1 / f64::from(size.height)) as f32 * 2.0;
        let aspect = size.width as f32 / size.height as f32;
        if let Some(hit) = self.session.pick_entity(ndc_x, ndc_y, aspect) {
            self.session.select_entity(Some(hit));
            self.studio.scene_json_status = format!("Selected entity #{hit}");
        }
    }

    fn reload_scripts(&mut self) {
        let now_ms = self.start_time.elapsed().as_millis() as u64;
        match self.session.reload_scripts_from_disk() {
            Ok(count) => {
                self.hot_reload.record_success(
                    format!("{count} script(s)"),
                    HotReloadKind::Script,
                    now_ms,
                );
                self.studio.scene_json_status = format!("Reloaded {count} script(s) from disk");
            }
            Err(err) => {
                let msg = err.to_string();
                self.hot_reload
                    .record_error("scripts", HotReloadKind::Script, now_ms, msg.clone());
                self.studio.scene_json_status = format!("Script reload error: {msg}");
            }
        }
    }

    fn save_project_status(&mut self) {
        match self.session.save_project() {
            Ok(()) => {
                self.studio.scene_json_status = "Project saved to disk".to_owned();
            }
            Err(err) => {
                self.studio.scene_json_status = format!("Save failed: {err}");
            }
        }
    }

    fn render_and_step(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let raw_dt = now.duration_since(self.last_frame).as_secs_f32();
        self.last_frame = now;
        let dt = raw_dt.clamp(0.0, MAX_FRAME_DELTA_SEC);

        self.audio.set_master_volume(self.studio.master_volume);
        self.audio.set_muted(self.studio.audio_muted);
        self.update_camera_movement(dt);

        self.sim_accumulator = (self.sim_accumulator + dt).min(MAX_FRAME_DELTA_SEC * 2.0);
        let sim_start = Instant::now();
        let mut last_report: Option<ResolverReport> = None;
        while self.sim_accumulator >= FIXED_STEP_DT {
            match self.session.step_fixed_tick() {
                Ok(out) => {
                    dispatch_audio_cues(&self.audio, &self.session, &out.audio_cues);
                    if out.resolver_report.is_some() {
                        last_report = out.resolver_report;
                    }
                }
                Err(err) => {
                    self.pending_error = Some(err);
                    event_loop.exit();
                    return;
                }
            }
            self.sim_accumulator -= FIXED_STEP_DT;
        }
        let sim_dt_ms = sim_start.elapsed().as_secs_f32() * 1000.0;

        let (Some(window), Some(renderer), Some(overlay), Some(gpu_scene)) = (
            self.window.as_ref(),
            self.renderer.as_mut(),
            self.overlay.as_mut(),
            self.gpu_scene.as_mut(),
        ) else {
            return;
        };

        match gpu_scene.sync_streamed_with_lod(
            renderer,
            &mut self.session,
            last_report.as_ref(),
            self.lod_policy,
        ) {
            Ok(true) => {
                self.studio.scene_json_status = if self
                    .session
                    .world_loader()
                    .is_some_and(|loader| loader.selected_visual_lods_enabled())
                {
                    "Optional LOD budget denied; current level retained"
                } else {
                    "Optional LOD budget denied; base retained"
                }
                .to_owned()
            }
            Ok(false) => {}
            Err(err) => self.studio.scene_json_status = format!("Stream sync error: {err}"),
        }

        let render_start = Instant::now();
        let (draws, debug_lines, tickets) = match gpu_scene.build_draws_with_selected_ack(
            renderer,
            &self.session,
            self.studio.show_debug_wireframes,
        ) {
            Ok(pair) => pair,
            Err(err) => {
                self.pending_error = Some(err);
                event_loop.exit();
                return;
            }
        };
        let draw_count = draws.len();
        let elapsed_sec = self.start_time.elapsed().as_secs_f32();
        let frame_input = SceneFrameInput {
            camera: build_render_camera(&self.session),
            lighting: build_lighting_params(self.session.lighting(), elapsed_sec),
            draw_items: &draws,
            debug_lines: (!debug_lines.vertices.is_empty()).then_some(&debug_lines),
            ..SceneFrameInput::default()
        };

        let hud = GameHudFrame {
            show_controls_hint: true,
            controls_lines: if matches!(self.mode, WindowMode::Edit) {
                vec![
                    "RMB Drag: Orbit | Wheel: Zoom | WASD/QE: Pan".to_owned(),
                    "LMB: Pick | F1: Studio | F2: Reload | F5: Bounds".to_owned(),
                    "N: Spawn | Ctrl+Z/Y: Undo/Redo | Ctrl+S: Save".to_owned(),
                ]
            } else {
                vec![
                    "RMB Drag: Orbit | Wheel: Zoom | WASD/QE: Pan".to_owned(),
                    "F1: Studio | F5: Bounds | Esc: Exit".to_owned(),
                ]
            },
            status_badges: vec![format!(
                "{} [{}]",
                self.session.project_id(),
                self.mode.as_str()
            )],
            ..GameHudFrame::default()
        };

        let size_px = window.inner_size();
        let scale = window.scale_factor() as f32;
        let studio = &mut self.studio;
        let profiler = &self.profiler;
        let graph_inspector = &self.graph_inspector;
        let hot_reload = &self.hot_reload;
        let mut actions = Default::default();
        let mut submitted = false;

        if let Err(err) =
            renderer.render_frame_to_surface(&frame_input, |device, queue, enc, view| {
                submitted = true;
                actions = overlay.render(
                    device,
                    queue,
                    enc,
                    view,
                    window,
                    (size_px.width, size_px.height, scale),
                    &hud,
                    studio,
                    profiler,
                    graph_inspector,
                    hot_reload,
                );
            })
        {
            self.pending_error = Some(err);
            event_loop.exit();
            return;
        }

        if let Err(err) =
            gpu_scene.accept_selected_submission(renderer, &mut self.session, submitted, &tickets)
        {
            self.pending_error = Some(err);
            event_loop.exit();
            return;
        }
        // Propagate Studio UI lighting edits back into session state.
        self.session.set_lighting(LiveLightingState {
            sun_elevation_deg: self.studio.sun_elevation_deg,
            sun_azimuth_deg: self.studio.sun_azimuth_deg,
            fog_density: self.studio.fog_density,
            bloom_intensity: self.studio.bloom_intensity,
            exposure: self.studio.exposure,
            enable_ssao: self.studio.enable_ssao,
            enable_god_rays: self.studio.enable_god_rays,
            enable_normal_maps: self.studio.enable_normal_maps,
            ssao_strength: self.studio.ssao_strength,
            god_ray_intensity: self.studio.god_ray_intensity,
        });

        if actions.hot_reload_script {
            self.reload_scripts();
        }
        if actions.undo_transform {
            match self.session.undo() {
                Ok(Some(label)) => self.studio.scene_json_status = format!("Undid '{label}'"),
                Ok(None) => {}
                Err(err) => self.studio.scene_json_status = format!("Undo failed: {err}"),
            }
        }
        if actions.redo_transform {
            match self.session.redo() {
                Ok(Some(label)) => self.studio.scene_json_status = format!("Redid '{label}'"),
                Ok(None) => {}
                Err(err) => self.studio.scene_json_status = format!("Redo failed: {err}"),
            }
        }
        if actions.commit_selected_transform {
            let p = self.studio.selected_position;
            match self.session.commit_selected_transform(
                [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])],
                self.studio.selected_yaw_deg,
                self.studio.selected_scale.max(0.05),
            ) {
                Ok(()) => self.studio.scene_json_status = "Committed transform".to_owned(),
                Err(err) => self.studio.scene_json_status = format!("Transform failed: {err}"),
            }
        }
        if actions.save_slot || actions.export_scene_json {
            self.save_project_status();
        }

        let render_dt_ms = render_start.elapsed().as_secs_f32() * 1000.0;
        let frame_ms = (sim_dt_ms + render_dt_ms).max(0.01);
        self.frame_index = self.frame_index.saturating_add(1);
        self.profiler.push(FrameStats {
            frame_index: self.frame_index,
            sim_dt_ms,
            render_dt_ms,
            draw_calls: draw_count as u32,
            triangles: 0,
            entity_count: self.session.blueprint().entities.len() as u32,
        });

        if let Some(renderer_ref) = self.renderer.as_ref() {
            sync_panel_from_session(
                &mut self.studio,
                &self.session,
                renderer_ref,
                frame_ms,
                draw_count,
            );
        }
        if let Some(window_ref) = self.window.as_ref() {
            window_ref.request_redraw();
        }
    }
}

impl ApplicationHandler for NativePlayerApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let title = match self.mode {
            WindowMode::Play => format!(
                "PlayPilot Player - {} ({})",
                self.session.project_id(),
                self.title_path.display()
            ),
            WindowMode::Edit => format!(
                "PlayPilot Studio - {} ({})",
                self.session.project_id(),
                self.title_path.display()
            ),
        };
        let attrs = Window::default_attributes()
            .with_title(title)
            .with_inner_size(LogicalSize::new(
                f64::from(DEFAULT_WINDOW_WIDTH),
                f64::from(DEFAULT_WINDOW_HEIGHT),
            ));
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                self.pending_error = Some(EngineError::Internal(format!(
                    "failed to create window: {err}"
                )));
                event_loop.exit();
                return;
            }
        };
        let size = window.inner_size();
        let mut renderer = match GpuSceneRenderer::new_for_window(
            Arc::clone(&window),
            size.width.max(1),
            size.height.max(1),
        ) {
            Ok(r) => r,
            Err(err) => {
                self.pending_error = Some(err);
                event_loop.exit();
                return;
            }
        };
        let overlay =
            EguiOverlayRenderer::new(renderer.device(), renderer.surface_format(), &window);
        let gpu_scene = match GpuProjectScene::new(&mut renderer, &self.session) {
            Ok(s) => s,
            Err(err) => {
                self.pending_error = Some(err);
                event_loop.exit();
                return;
            }
        };

        sync_panel_from_session(&mut self.studio, &self.session, &renderer, 0.0, 0);
        window.request_redraw();
        self.window = Some(window);
        self.renderer = Some(renderer);
        self.overlay = Some(overlay);
        self.gpu_scene = Some(gpu_scene);
        self.last_frame = Instant::now();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let mut consumed = false;
        if let (Some(overlay), Some(window)) = (self.overlay.as_mut(), self.window.as_ref()) {
            consumed = overlay.on_window_event(window, &event);
        }

        match event {
            WindowEvent::CloseRequested => {
                self.teardown();
                event_loop.exit();
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = self.renderer.as_mut()
                    && size.width > 0
                    && size.height > 0
                {
                    renderer.resize(size.width, size.height);
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }
            WindowEvent::CursorMoved { position, .. } => {
                if self.rmb_down
                    && !consumed
                    && let Some((px, py)) = self.last_cursor
                {
                    let dx = position.x - px;
                    let dy = position.y - py;
                    self.session.camera_mut().orbit(-dx * 0.006, dy * 0.006);
                }
                self.last_cursor = Some((position.x, position.y));
            }
            WindowEvent::MouseWheel { delta, .. } if !consumed => {
                let scroll = match delta {
                    MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                    MouseScrollDelta::PixelDelta(p) => p.y * 0.02,
                };
                self.session.camera_mut().zoom((-scroll * 0.12).exp());
            }
            WindowEvent::MouseInput { state, button, .. } if !consumed => match button {
                MouseButton::Right => {
                    self.rmb_down = state == ElementState::Pressed;
                }
                MouseButton::Left if state == ElementState::Pressed => {
                    self.handle_pick_click();
                }
                _ => {}
            },
            WindowEvent::KeyboardInput { event: key_ev, .. } => {
                if let PhysicalKey::Code(code) = key_ev.physical_key {
                    let pressed = key_ev.state == ElementState::Pressed;
                    self.set_key(code, pressed);
                    if pressed && !key_ev.repeat && !consumed {
                        let ctrl = self.modifiers.control_key() || self.modifiers.super_key();
                        match code {
                            KeyCode::Escape => {
                                self.teardown();
                                event_loop.exit();
                            }
                            KeyCode::F1 => {
                                self.studio.visible = !self.studio.visible;
                            }
                            KeyCode::F2 => {
                                self.reload_scripts();
                            }
                            KeyCode::F5 => {
                                self.studio.show_debug_wireframes =
                                    !self.studio.show_debug_wireframes;
                            }
                            KeyCode::KeyN if matches!(self.mode, WindowMode::Edit) => {
                                match self.session.spawn_entity_in_front_of_camera() {
                                    Ok(id) => {
                                        self.studio.scene_json_status =
                                            format!("Spawned entity #{id}");
                                    }
                                    Err(err) => {
                                        self.studio.scene_json_status =
                                            format!("Spawn failed: {err}");
                                    }
                                }
                            }
                            KeyCode::KeyZ if ctrl && matches!(self.mode, WindowMode::Edit) => {
                                let _ = self.session.undo();
                            }
                            KeyCode::KeyY if ctrl && matches!(self.mode, WindowMode::Edit) => {
                                let _ = self.session.redo();
                            }
                            KeyCode::KeyS if ctrl && matches!(self.mode, WindowMode::Edit) => {
                                self.save_project_status();
                            }
                            _ => {}
                        }
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                self.render_and_step(event_loop);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod streamed_static_tests {
    use super::*;
    use pp_assets::{
        AssetId, AssetKind, MaterialAssetChunk, MeshAssetBinding, MeshAssetChunk, MeshVertex,
        PakWriter, SceneAssetBindings, SceneNodeBinding, SelectedMesh, TextureAssetChunk,
        TexturePixelFormat, encode_material, encode_mesh, encode_scene_bindings_with_transforms,
        encode_texture,
    };
    use pp_world::{BAKED_WORLD_VERSION, BakedWorld, BakedWorldChunk};

    struct Fixture {
        path: PathBuf,
        a: (AssetId, SelectedMesh),
        b: (AssetId, SelectedMesh),
        shared: (AssetId, SelectedMesh),
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn root(
        writer: &mut PakWriter,
        name: &str,
        x_positions: &[f32],
        color: [u8; 4],
    ) -> EngineResult<(AssetId, SelectedMesh)> {
        root_with_lod(writer, name, x_positions, color, false)
    }

    fn root_with_lod(
        writer: &mut PakWriter,
        name: &str,
        x_positions: &[f32],
        color: [u8; 4],
        lod: bool,
    ) -> EngineResult<(AssetId, SelectedMesh)> {
        root_with_lod_count(writer, name, x_positions, color, usize::from(lod))
    }

    fn root_with_lod_count(
        writer: &mut PakWriter,
        name: &str,
        x_positions: &[f32],
        color: [u8; 4],
        lod_count: usize,
    ) -> EngineResult<(AssetId, SelectedMesh)> {
        root_with_lod_count_and_width(writer, name, x_positions, color, lod_count, None)
    }

    fn root_with_lod_count_and_width(
        writer: &mut PakWriter,
        name: &str,
        x_positions: &[f32],
        color: [u8; 4],
        lod_count: usize,
        wide_base: Option<bool>,
    ) -> EngineResult<(AssetId, SelectedMesh)> {
        let mesh_name = format!("meshes/{name}.ppmesh");
        let mat_name = format!("materials/{name}.ppmat");
        let tex_name = format!("textures/{name}.pptex");
        let bind_name = format!("scenes/{name}.ppbindings");
        let mesh = AssetId::from_path(&mesh_name);
        let material = AssetId::from_path(&mat_name);
        let tex = AssetId::from_path(&tex_name);
        let binding = AssetId::from_path(&bind_name);
        let corner = |pos| MeshVertex {
            pos,
            normal: [0.0, 0.0, 1.0],
            ..MeshVertex::default()
        };
        let mut mesh_chunk = MeshAssetChunk {
            name: name.to_owned(),
            vertices: vec![
                corner([-0.65, 0.0, 0.0]),
                corner([0.65, 0.0, 0.0]),
                corner([0.0, 1.5, 0.0]),
            ],
            indices: vec![0, 1, 2],
            material_index: 0,
            bounds_center: [0.0, 0.6, 0.0],
            bounds_radius: 1.2,
            skinned: false,
        };
        if let Some(wide_base) = wide_base {
            assert_eq!(lod_count, 1);
            mesh_chunk.vertices.resize(65_537, mesh_chunk.vertices[0]);
            mesh_chunk.indices[0] = if wide_base { 65_535 } else { 65_536 };
        }
        let lods = if lod_count > 0 {
            assert!(lod_count <= 2);
            let lod_name = format!("meshes/{name}-lod{lod_count}.ppmesh");
            let lod_id = AssetId::from_path(&lod_name);
            writer.add_entry(
                lod_id,
                AssetKind::Mesh,
                &lod_name,
                encode_mesh(&mesh_chunk)?,
            )?;
            let mut lods = vec![lod_id];
            if lod_count == 2 {
                let mid_name = format!("meshes/{name}-lod1.ppmesh");
                let mid_id = AssetId::from_path(&mid_name);
                let mut middle = mesh_chunk.clone();
                middle.vertices.push(corner([0.0, 0.0, 0.0]));
                middle.indices = vec![0, 3, 2, 3, 1, 2];
                writer.add_entry(mid_id, AssetKind::Mesh, &mid_name, encode_mesh(&middle)?)?;
                lods.insert(0, mid_id);
            }
            // Same authored triangular silhouette, subdivided base geometry
            // (four triangles versus the one-triangle coarse level).
            if let Some(wide_base) = wide_base {
                // Same triangle twice; two narrow windings exactly equal
                // one wide triangle's allocation at equal vertex counts.
                let i = if wide_base { 65_536 } else { 65_535 };
                mesh_chunk.indices = vec![i, 1, 2, i, 1, 2];
            } else {
                mesh_chunk.vertices.extend([
                    corner([0.0, 0.0, 0.0]),
                    corner([0.325, 0.75, 0.0]),
                    corner([-0.325, 0.75, 0.0]),
                ]);
                mesh_chunk.indices = vec![0, 3, 5, 3, 1, 4, 5, 4, 2, 3, 4, 5];
            }
            lods
        } else {
            Vec::new()
        };
        writer.add_entry(mesh, AssetKind::Mesh, &mesh_name, encode_mesh(&mesh_chunk)?)?;
        writer.add_entry(
            tex,
            AssetKind::Texture,
            &tex_name,
            encode_texture(&TextureAssetChunk {
                width: 1,
                height: 1,
                format: TexturePixelFormat::Rgba8UnormSrgb,
                mips: vec![color.to_vec()],
            })?,
        )?;
        writer.add_entry(
            material,
            AssetKind::Material,
            &mat_name,
            encode_material(&MaterialAssetChunk {
                albedo: Some(tex),
                metallic_factor: 0.0,
                roughness_factor: 0.8,
                ..MaterialAssetChunk::default()
            })?,
        )?;
        let bindings = SceneAssetBindings {
            meshes: vec![MeshAssetBinding {
                mesh,
                material,
                lods,
            }],
            nodes: x_positions
                .iter()
                .enumerate()
                .map(|(index, _)| SceneNodeBinding {
                    node_index: index as u32,
                    meshes: vec![mesh],
                    skeleton: None,
                })
                .collect(),
            skeletons: Vec::new(),
            animations: Vec::new(),
        };
        let transforms = x_positions
            .iter()
            .enumerate()
            .map(|(index, &x)| {
                (
                    index as u32,
                    Mat4::from_scale_rotation_translation(
                        Vec3::new(0.85, 1.1, 1.0),
                        pp_base::Quat::IDENTITY,
                        Vec3::new(x, 0.1, 0.0),
                    )
                    .to_cols_array()
                    .map(f64::from),
                )
            })
            .collect();
        writer.add_entry(
            binding,
            AssetKind::Scene,
            &bind_name,
            encode_scene_bindings_with_transforms(&bindings, &transforms)?,
        )?;
        Ok((
            binding,
            SelectedMesh {
                base: mesh,
                mesh,
                material,
                level: 0,
            },
        ))
    }

    fn fixture() -> EngineResult<Fixture> {
        fixture_with_active_b(false)
    }

    fn fixture_with_active_b(active_b: bool) -> EngineResult<Fixture> {
        fixture_with_options(active_b, false)
    }

    fn fixture_with_options(active_b: bool, lod: bool) -> EngineResult<Fixture> {
        fixture_variant(FixtureOptions {
            active_b,
            lod,
            ..FixtureOptions::default()
        })
    }

    #[derive(Default)]
    struct FixtureOptions {
        active_b: bool,
        lod: bool,
        lod_a: bool,
        multi_lod: bool,
        wide_base: Option<bool>,
        terrain: bool,
        active_global_second: bool,
        active_global_b: bool,
        direct_base_b: bool,
        active_shared_base_second: bool,
        direct_shared_base_second: bool,
    }

    fn fixture_variant(options: FixtureOptions) -> EngineResult<Fixture> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| EngineError::Internal(e.to_string()))?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "pp_streamed_static_{}_{stamp}.pppak",
            std::process::id()
        ));
        let mut writer = PakWriter::new();
        let a = root_with_lod(
            &mut writer,
            "region_a",
            &[0.0],
            [255, 40, 30, 255],
            options.lod_a,
        )?;
        // A second canonical node intentionally lies near A although its root
        // belongs only to B. This makes ownership loss observable in pixels
        // rather than relying on the far node being outside the frustum.
        let b = root(&mut writer, "region_b", &[2.0, 160.0], [30, 200, 255, 255])?;
        let shared = if options.wide_base.is_some() {
            root_with_lod_count_and_width(
                &mut writer,
                "shared",
                &[-1.3, 60.0],
                [50, 255, 30, 255],
                1,
                options.wide_base,
            )?
        } else if options.multi_lod {
            root_with_lod_count(&mut writer, "shared", &[-1.3, 60.0], [50, 255, 30, 255], 2)?
        } else if options.lod {
            root_with_lod(
                &mut writer,
                "shared",
                &[-1.3, 60.0],
                [50, 255, 30, 255],
                true,
            )?
        } else {
            root(&mut writer, "shared", &[-1.3], [50, 255, 30, 255])?
        };
        let global = root(&mut writer, "global", &[-2.6], [220, 160, 40, 255])?;
        let terrain = if options.terrain {
            let name = "terrain/grid.ppfh";
            let id = AssetId::from_path(name);
            writer.add_entry(
                id,
                AssetKind::Heightfield,
                name,
                pp_assets::encode_heightfield(3, 3, &[2., 3., 4., 3., 4., 5., 4., 5., 6.])?,
            )?;
            Some(pp_world::BakedTerrain {
                heightfield: id,
                sample_spacing: 8.0,
            })
        } else {
            None
        };
        let world = BakedWorld {
            version: BAKED_WORLD_VERSION,
            cell_size: 16.0,
            chunks: vec![
                BakedWorldChunk {
                    coord: [0, 0],
                    terrain: terrain.clone(),
                    visual_assets: vec![a.0, shared.0],
                    active_assets: if options.active_b {
                        vec![b.0, global.0]
                    } else {
                        Vec::new()
                    },
                },
                BakedWorldChunk {
                    coord: [1, 0],
                    terrain: terrain.clone(),
                    visual_assets: if options.direct_shared_base_second {
                        vec![shared.0, shared.1.base]
                    } else {
                        vec![shared.0]
                    },
                    active_assets: [
                        options.active_global_second.then_some(global.0),
                        options.active_shared_base_second.then_some(shared.1.base),
                    ]
                    .into_iter()
                    .flatten()
                    .collect(),
                },
                BakedWorldChunk {
                    coord: [10, 0],
                    terrain: terrain.clone(),
                    visual_assets: if options.direct_base_b {
                        vec![b.0, shared.1.base]
                    } else {
                        vec![b.0, shared.0]
                    },
                    active_assets: if options.active_global_b {
                        vec![global.0]
                    } else {
                        Vec::new()
                    },
                },
            ],
        };
        let name = "world/main.ppworld";
        writer.add_entry(
            AssetId::from_path(name),
            AssetKind::Raw,
            name,
            serde_json::to_vec(&world).map_err(|e| EngineError::Internal(e.to_string()))?,
        )?;
        std::fs::write(&path, writer.finish()?).map_err(|e| EngineError::Io(e.to_string()))?;
        Ok(Fixture { path, a, b, shared })
    }

    fn readback(
        renderer: &mut GpuSceneRenderer,
        session: &LiveProjectSession,
        draws: &[SceneDrawItem],
    ) -> EngineResult<Vec<u8>> {
        renderer.render_frame_to_rgba8(&SceneFrameInput {
            camera: build_render_camera(session),
            lighting: build_lighting_params(session.lighting(), 0.0),
            draw_items: draws,
            ..SceneFrameInput::default()
        })
    }

    struct AuthoredPreviewFixture {
        dir: PathBuf,
        pack: PathBuf,
    }
    impl Drop for AuthoredPreviewFixture {
        fn drop(&mut self) {
            // Delete only the explicitly named synthetic fixture files.
            for name in [
                "ground.heightfield.json",
                "other.heightfield.json",
                "preview.world-chunks.json",
                "preview.pppak",
            ] {
                let _ = std::fs::remove_file(self.dir.join(name));
            }
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
    fn authored_preview_fixture() -> EngineResult<Option<AuthoredPreviewFixture>> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let exe = std::env::current_exe().map_err(|e| EngineError::Io(e.to_string()))?;
        let cooker = exe
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(if cfg!(windows) {
                "pp-cook.exe"
            } else {
                "pp-cook"
            });
        if !cooker.is_file() {
            println!("external cooker absent; build pp-cook for actual authored terrain preview");
            return Ok(None);
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| EngineError::Internal(e.to_string()))?
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("pp-preview-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
        let pack = dir.join("preview.pppak");
        let fixture = AuthoredPreviewFixture { dir, pack };
        for (name, heights) in [
            ("ground", [-6., -3., -2., -4., -7., -1., -4., -1., 2.]),
            ("other", [2., 6., 3., 4., 8., 5., -1., 3., 1.]),
        ] {
            let json = serde_json::json!({"schema":"heightfield","schema_version":1,"width":3,"depth":3,"cell_size_meters":32.0,"heights":heights});
            std::fs::write(
                fixture.dir.join(format!("{name}.heightfield.json")),
                serde_json::to_vec(&json).unwrap(),
            )
            .map_err(|e| EngineError::Io(e.to_string()))?;
        }
        let json = serde_json::json!({"version":1,"cell_size":64.0,"chunks":[
            {"coord":[0,0],"terrain":{"heightfield":"ground.heightfield.json","sample_spacing":32.0},"visual_assets":[],"active_assets":[]},
            {"coord":[1,0],"terrain":{"heightfield":"ground.heightfield.json","sample_spacing":32.0},"visual_assets":[],"active_assets":[]},
            {"coord":[10,0],"terrain":{"heightfield":"other.heightfield.json","sample_spacing":32.0},"visual_assets":[],"active_assets":[]}
        ]});
        std::fs::write(
            fixture.dir.join("preview.world-chunks.json"),
            serde_json::to_vec(&json).unwrap(),
        )
        .map_err(|e| EngineError::Io(e.to_string()))?;
        // The generated output is absent from the input tree during this one cook.
        let cooked = std::process::Command::new(&cooker)
            .args(["cook", "--input"])
            .arg(&fixture.dir)
            .arg("--output")
            .arg(&fixture.pack)
            .arg("--validate-refs")
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            cooked.status.success(),
            "{}",
            String::from_utf8_lossy(&cooked.stderr)
        );
        let verified = std::process::Command::new(&cooker)
            .args(["verify", "--input"])
            .arg(&fixture.pack)
            .output()
            .map_err(|e| EngineError::Io(e.to_string()))?;
        assert!(
            verified.status.success(),
            "{}",
            String::from_utf8_lossy(&verified.stderr)
        );
        println!(
            "actual authored terrain preview cook+verify {}",
            String::from_utf8_lossy(&verified.stdout)
        );
        Ok(Some(fixture))
    }

    #[test]
    fn neutral_terrain_preview_grid_validates_and_matches_planar_normal() -> EngineResult<()> {
        let h = [0., 2., 4., 1., 3., 5.];
        let source = pp_world::baked_world::ResidentTerrain {
            heightfield: AssetId::from_path("fixture.ppfh"),
            center_world: [-10000., 20000.],
            corner_world: [-10002., 19999.],
            width: 3,
            depth: 2,
            sample_spacing: 2.,
            heights: &h,
        };
        let mesh = neutral_terrain_mesh(source)?;
        assert_eq!(mesh.indices, [0, 3, 4, 0, 4, 1, 1, 4, 5, 1, 5, 2]);
        let normal = Vec3::new(-1., 1., -0.5).normalize();
        for v in &mesh.vertices {
            assert!((Vec3::from_array(v.normal) - normal).length() < 1e-6);
        }
        assert!(
            neutral_terrain_mesh(pp_world::baked_world::ResidentTerrain { width: 1, ..source })
                .is_err()
        );
        assert!(
            neutral_terrain_mesh(pp_world::baked_world::ResidentTerrain {
                heights: &h[..5],
                ..source
            })
            .is_err()
        );
        assert!(
            neutral_terrain_mesh(pp_world::baked_world::ResidentTerrain {
                sample_spacing: f32::NAN,
                ..source
            })
            .is_err()
        );
        assert!(
            neutral_terrain_mesh(pp_world::baked_world::ResidentTerrain {
                heights: &[0., 0., 0., 0., 0., f32::NAN],
                ..source
            })
            .is_err()
        );
        assert!(
            neutral_terrain_mesh(pp_world::baked_world::ResidentTerrain {
                width: u32::MAX,
                depth: u32::MAX,
                ..source
            })
            .is_err()
        );
        assert!(
            TerrainPreview::new(TerrainPreviewLimits {
                max_coords: 0,
                ..TerrainPreviewLimits::default()
            })
            .is_err()
        );
        Ok(())
    }
    #[test]
    fn external_authored_terrain_preview_draws_actual_nonplanar_grid() -> EngineResult<()> {
        let Some(fixture) = authored_preview_fixture()? else {
            return Ok(());
        };
        let mut session =
            LiveProjectSession::open_pak_file(&fixture.pack, &ProjectRunConfig::default())?;
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([32., 35., 55.], DVec3::new(45., -3., 25.));
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let loader = session.world_loader().unwrap();
        let coords: Vec<_> = loader
            .resident_chunks()
            .filter(|(coord, _)| loader.resident_terrain(*coord).unwrap().is_some())
            .collect();
        assert_eq!(coords.len(), 2);
        let a = loader.resident_terrain(coords[0].0)?.unwrap();
        let b = loader.resident_terrain(coords[1].0)?.unwrap();
        assert_eq!(a.heightfield, b.heightfield);
        let hit = session
            .terrain_test_ray(DVec3::new(16., 40., 24.))?
            .unwrap();
        assert_eq!(hit.body, pp_physics::PhysicsRawHandle::INVALID);
        // h = 1/4 * -6 + 1/4 * -4 + 1/2 * -7 = -6 at this nonplanar point.
        assert!((hit.point[1] + 6.).abs() < 0.01);
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        let (default_draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(default_draws.len(), 1);
        assert_eq!(default_draws[0].mesh, gpu.ground_mesh);
        let default_frame = readback(&mut renderer, &session, &default_draws)?;
        gpu.terrain = Some(TerrainPreview::new(TerrainPreviewLimits::default())?);
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        let (draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        let frame = readback(&mut renderer, &session, &draws)?;
        let actual = renderer.static_frame_receipt();
        let empty = readback(&mut renderer, &session, &[])?;
        let changed = frame
            .as_chunks::<4>()
            .0
            .iter()
            .zip(empty.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        // An independent literal reference draws the same authored positions
        // and triangles; flat reference normals are enough to establish
        // visible geometry (this is not the production normal-quality oracle).
        let mut mesh = pp_render::MeshData::new();
        for z in 0..3 {
            for x in 0..3 {
                mesh.vertices.push(pp_render::PbrVertex::new(
                    [
                        (x as f32 - 1.) * 32.,
                        a.heights[z * 3 + x],
                        (z as f32 - 1.) * 32.,
                    ],
                    [0., 1., 0.],
                    [1.; 4],
                    [0., 0., 0.92, 0.04],
                    [0.; 3],
                    1.,
                ));
            }
        }
        mesh.indices = vec![
            0, 3, 4, 0, 4, 1, 1, 4, 5, 1, 5, 2, 3, 6, 7, 3, 7, 4, 4, 7, 8, 4, 8, 5,
        ];
        let actual_mesh = neutral_terrain_mesh(a)?;
        assert_eq!(actual_mesh.indices, mesh.indices);
        for (actual, expected) in actual_mesh.vertices.iter().zip(&mesh.vertices) {
            assert_eq!(actual.pos.map(f32::to_bits), expected.pos.map(f32::to_bits));
            let normal = Vec3::from_array(actual.normal);
            assert!(normal.is_finite() && normal.y > 0. && (normal.length() - 1.).abs() < 1e-6);
        }
        let reference = renderer.upload_mesh(&mesh)?;
        let eye = session.camera().eye_position();
        let reference_draws = [a, b].map(|t| {
            SceneDrawItem::new(
                reference,
                Mat4::from_translation(
                    (DVec3::new(t.center_world[0], 0., t.center_world[1]) - eye).as_vec3(),
                ),
            )
            .with_pbr_material(0)
        });
        let reference_frame = readback(&mut renderer, &session, &reference_draws)?;
        let reference_visible = reference_frame
            .as_chunks::<4>()
            .0
            .iter()
            .zip(empty.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(reference_visible > 0);
        let terrain_draws = draws.iter().filter(|d| d.mesh != gpu.ground_mesh).count();
        let usage = renderer.resource_usage();
        println!(
            "actual native authored terrain capability: resident={coords:?}, shared source, ground ray={:?}, submitted={} terrain_draws={terrain_draws}, actual terrain visible pixels={changed}, independent literal terrain visible pixels={reference_visible}, tracked={usage:?}, actual scene pass={:?}",
            hit.point,
            draws.len(),
            actual.scene
        );
        renderer.release_mesh(reference)?;
        let receipt = gpu.terrain.as_ref().unwrap().receipt();
        assert_eq!(
            receipt,
            TerrainPreviewReceipt {
                coordinates: 2,
                unique_grids: 1,
                unique_vertices: 9,
                submitted_triangles: 16,
                mesh_bytes: 744
            }
        );
        assert_eq!(draws[0].mesh, draws[1].mesh);
        assert_ne!(default_frame, frame);
        if let Some(dir) = std::env::var_os("PLAYPILOT_TERRAIN_PREVIEW_EVIDENCE_DIR") {
            let dir = PathBuf::from(dir);
            std::fs::create_dir_all(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
            GpuSceneRenderer::save_rgba8_png(dir.join("slab.png"), 320, 180, &default_frame)?;
            GpuSceneRenderer::save_rgba8_png(dir.join("terrain.png"), 320, 180, &frame)?;
        }
        let old_handle = draws[0].mesh;
        // Same committed snapshot, no incremental report: no replacement.
        gpu.sync_streamed(&mut renderer, &session, None)?;
        assert_eq!(
            gpu.terrain
                .as_ref()
                .unwrap()
                .geometry
                .values()
                .next()
                .unwrap()
                .mesh,
            old_handle
        );
        let original_camera = *session.camera();
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([180., 35., 32.], DVec3::new(120., -3., 32.));
        let visual = session.step_fixed_tick()?.resolver_report;
        assert!(
            gpu.build_draws_and_materials(&mut renderer, &session, false)
                .is_ok()
        ); // ownership unchanged despite Active→Visual
        gpu.sync_streamed(&mut renderer, &session, visual.as_ref())?;
        let visual_coords: Vec<_> = session.world_loader().unwrap().resident_chunks().collect();
        assert!(
            visual_coords
                .iter()
                .any(|(_, state)| *state == pp_world::ChunkState::Visual)
        );
        assert_eq!(gpu.terrain.as_ref().unwrap().receipt(), receipt);
        assert_eq!(
            gpu.terrain
                .as_ref()
                .unwrap()
                .geometry
                .values()
                .next()
                .unwrap()
                .mesh,
            old_handle
        );

        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([672., 35., 55.], DVec3::new(672., 3., 25.));
        let moved = session.step_fixed_tick()?.resolver_report;
        assert!(
            gpu.build_draws_and_materials(&mut renderer, &session, false)
                .is_err()
        );
        let before = renderer.resource_usage();
        // New grid alone fits 744 bytes; peak old+new does not.
        gpu.terrain.as_mut().unwrap().limits.max_mesh_bytes = 744;
        assert!(
            gpu.sync_streamed(&mut renderer, &session, moved.as_ref())
                .is_err()
        );
        assert_eq!(renderer.resource_usage(), before);
        assert!(
            gpu.build_draws_and_materials(&mut renderer, &session, false)
                .is_err()
        );
        gpu.terrain.as_mut().unwrap().limits.max_mesh_bytes =
            TerrainPreviewLimits::default().max_mesh_bytes;
        gpu.sync_streamed(&mut renderer, &session, moved.as_ref())?;
        let (other_draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(other_draws.len(), 1);
        assert_ne!(other_draws[0].mesh, old_handle);
        assert_eq!(gpu.terrain.as_ref().unwrap().receipt().coordinates, 1);
        assert_eq!(renderer.resource_usage(), before);
        let other = readback(&mut renderer, &session, &other_draws)?;
        assert_ne!(other, empty);
        *session.camera_mut() = original_camera;
        let returned = session.step_fixed_tick()?.resolver_report;
        gpu.sync_streamed(&mut renderer, &session, returned.as_ref())?;
        let (return_draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(gpu.terrain.as_ref().unwrap().receipt(), receipt);
        assert_eq!(readback(&mut renderer, &session, &return_draws)?, frame);
        println!(
            "terrain preview lifecycle: {receipt:?}, visual={visual_coords:?}, other coords=1, return exact, actual peak refusal retains GPU buffers; selected draws={:?}",
            actual.scene
        );
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        assert_eq!(
            terrain_draws, 2,
            "actual two coordinate terrain preview draws required, not decorative slab"
        );
        assert_eq!(draws.len(), 2);
        // Actual public screenshot path; fixture owns only this named output.
        let output = fixture.dir.join("native-preview.png");
        let cfg = ProjectRunConfig {
            camera_position: [32., 35., 55.],
            ..ProjectRunConfig::default()
        };
        let result = render_project_screenshot_with_terrain(
            &fixture.pack,
            &cfg,
            WindowMode::Play,
            &output,
            320,
            180,
            TerrainPreviewLimits::default(),
        );
        let exists = output.is_file();
        if exists {
            std::fs::remove_file(&output).map_err(|e| EngineError::Io(e.to_string()))?;
        }
        let (shot, terrain) = result?;
        assert!(exists);
        assert_eq!(terrain, receipt);
        assert_eq!((shot.gpu_leaks_meshes, shot.gpu_leaks_bytes), (0, 0));
        Ok(())
    }
    #[test]
    fn external_static_visual_roots_follow_residency_and_hydrate_late_gpu() -> EngineResult<()> {
        let fixture = fixture()?;
        let cfg = ProjectRunConfig {
            camera_position: [0.0, 2.5, 6.5],
            ..ProjectRunConfig::default()
        };
        let mut session = LiveProjectSession::open_pak_file(&fixture.path, &cfg)?;
        let first = session
            .step_fixed_tick()?
            .resolver_report
            .expect("initial residency");
        assert!(!first.loaded.is_empty());
        session.camera_mut().target.x += 0.5;
        let last = session
            .step_fixed_tick()?
            .resolver_report
            .expect("updated camera");
        assert!(last.loaded.is_empty());
        let resolver = session.world_loader().expect("world").resolver();
        let refs_a = resolver.ref_count(fixture.a.0);
        let refs_b = resolver.ref_count(fixture.b.0);
        let refs_shared = resolver.ref_count(fixture.shared.0);
        assert_eq!((refs_a, refs_b, refs_shared), (1, 0, 2));
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        let eager = gpu.cooked_scenes.len();
        let before = renderer.resource_usage();
        gpu.sync_streamed(&mut renderer, &session, Some(&last))?;
        let hydrated = gpu
            .pak_cache
            .static_draw(fixture.a.1, Mat4::IDENTITY, 0)
            .is_some();
        let after = renderer.resource_usage();
        let (draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        let actual = readback(&mut renderer, &session, &draws)?;
        let eye = session.camera().eye_position();
        let b_matches = |draw: &SceneDrawItem| {
            let wx = f64::from(draw.model.w_axis.x) + eye.x;
            (wx - 2.0).abs() < 1e-4 || (wx - 160.0).abs() < 1e-4
        };
        let absent_root_nodes = draws.iter().filter(|draw| b_matches(draw)).count();
        let expected_draws: Vec<_> = draws
            .iter()
            .filter(|draw| !b_matches(draw))
            .copied()
            .collect();
        let expected = readback(&mut renderer, &session, &expected_draws)?;
        if let Some(dir) = std::env::var_os("PLAYPILOT_STREAMED_STATIC_EVIDENCE_DIR") {
            let dir = PathBuf::from(dir);
            std::fs::create_dir_all(&dir).map_err(|e| EngineError::Io(e.to_string()))?;
            GpuSceneRenderer::save_rgba8_png(dir.join("actual.png"), 320, 180, &actual)?;
            GpuSceneRenderer::save_rgba8_png(
                dir.join("ownership-filter-reference.png"),
                320,
                180,
                &expected,
            )?;
        }
        let pixel_delta = actual
            .as_chunks::<4>()
            .0
            .iter()
            .zip(expected.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        let leaks = gpu.release(&mut renderer)?;
        assert_eq!(leaks, GpuResourceUsage::default());
        println!(
            "late GPU initial_loaded={} last_loaded={} refs_a={refs_a} refs_b={refs_b} refs_shared={refs_shared} eager={eager} before={before:?} after={after:?} hydrated={hydrated} actual_draws={} expected_draws={} absent_root_nodes={absent_root_nodes} pixel_delta={pixel_delta} adapter={} backend={} leaks={leaks:?}",
            first.loaded.len(),
            last.loaded.len(),
            draws.len(),
            expected_draws.len(),
            renderer.adapter_name(),
            renderer.backend_name()
        );
        assert!(
            hydrated
                && eager == 1
                && absent_root_nodes == 0
                && draws.len() == 4
                && pixel_delta == 0,
            "resident visual roots must hydrate even after earlier reports and unowned root nodes must not draw"
        );
        Ok(())
    }
    #[test]
    fn external_static_roots_transition_retained_and_evicted_cache() -> EngineResult<()> {
        let fixture = fixture()?;
        let cfg = ProjectRunConfig {
            camera_position: [0.0, 2.5, 6.5],
            ..ProjectRunConfig::default()
        };
        let mut session = LiveProjectSession::open_pak_file(&fixture.path, &cfg)?;
        session.step_fixed_tick()?;
        let a_budget = session.world_loader().unwrap().resolver().used_bytes();
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        // A joining GPU can have no current report at all. Limit uploads to
        // show pending roots do not appear before every resource is ready.
        gpu.pak_cache = GpuPakCache::with_upload_limit(1);
        let (cold, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(cold.len(), 2);
        gpu.sync_streamed(&mut renderer, &session, None)?;
        let deferred = gpu.pak_cache.deferred_count();
        assert!(deferred > 0);
        let (pending, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert!(pending.len() < 4);
        let mut slices = 1;
        while gpu.pak_cache.deferred_count() > 0 && slices < 16 {
            gpu.sync_streamed(&mut renderer, &session, None)?;
            slices += 1;
        }
        assert_eq!(gpu.pak_cache.deferred_count(), 0);
        let (settled_a, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(settled_a.len(), 4);
        let mut order = [
            (fixture.a.0, 0.0_f32),
            (fixture.shared.0, -1.3),
            (AssetId::from_path("scenes/global.ppbindings"), -2.6),
        ];
        order.sort_by_key(|entry| entry.0);
        let eye = session.camera().eye_position();
        for (draw, (_, x)) in settled_a.iter().skip(1).zip(order) {
            assert_eq!(draw.model.w_axis.x, (f64::from(x) - eye.x) as f32);
        }
        let a_pixels = readback(&mut renderer, &session, &settled_a)?;
        let a_usage = renderer.resource_usage();
        let mut b_cfg = cfg;
        b_cfg.camera_position[0] = 160.0;
        let mut fresh_b = LiveProjectSession::open_pak_file(&fixture.path, &b_cfg)?;
        fresh_b.step_fixed_tick()?;
        let b_budget = fresh_b.world_loader().unwrap().resolver().used_bytes();
        drop(fresh_b);

        session.camera_mut().target.x += 160.0;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let resolver = session.world_loader().unwrap().resolver();
        assert_eq!(
            (
                resolver.ref_count(fixture.a.0),
                resolver.ref_count(fixture.b.0),
                resolver.ref_count(fixture.shared.0)
            ),
            (0, 1, 1)
        );
        assert!(resolver.asset(fixture.a.1.mesh).is_some());
        // A remains cached, but is logically absent. B is not yet GPU ready.
        let (before_b_sync, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(before_b_sync.len(), 3);
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        let mut b_slices = 1;
        while gpu.pak_cache.deferred_count() > 0 && b_slices < 16 {
            gpu.sync_streamed(&mut renderer, &session, None)?;
            b_slices += 1;
        }
        assert_eq!(gpu.pak_cache.deferred_count(), 0);
        let (settled_b, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(settled_b.len(), 5);
        assert!(
            gpu.pak_cache
                .static_draw(fixture.a.1, Mat4::IDENTITY, 0)
                .is_some()
        );
        let eye = session.camera().eye_position();
        let a_rel = (-eye.x) as f32;
        assert!(
            !settled_b
                .iter()
                .skip(1)
                .any(|draw| draw.model.w_axis.x == a_rel)
        );
        // Region B has two distinct authored nodes. Same cache mesh/material,
        // independently computed camera-relative transform, correct offset3.
        let mut b_items = Vec::new();
        for x in [2.0, 160.0] {
            let model = Mat4::from_scale_rotation_translation(
                Vec3::new(0.85, 1.1, 1.0),
                pp_base::Quat::IDENTITY,
                session
                    .camera()
                    .to_relative(DVec3::new(x, f64::from(0.1_f32), 0.0)),
            );
            let expected = gpu.pak_cache.static_draw(fixture.b.1, model, 3).unwrap();
            assert!(settled_b.contains(&expected));
            b_items.push(expected);
        }
        let b_pixels = readback(&mut renderer, &session, &settled_b)?;
        let without_b: Vec<_> = settled_b
            .iter()
            .filter(|d| !b_items.contains(d))
            .copied()
            .collect();
        let absent_b_pixels = readback(&mut renderer, &session, &without_b)?;
        let b_delta = b_pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(absent_b_pixels.as_chunks::<4>().0.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(b_delta > 0);
        let b_usage = renderer.resource_usage();
        assert_eq!(session.step_fixed_tick()?.resolver_report, None);
        gpu.sync_streamed(&mut renderer, &session, None)?;
        assert_eq!(renderer.resource_usage(), b_usage);
        assert_eq!(
            gpu.build_draws_and_materials(&mut renderer, &session, false)?
                .0,
            settled_b
        );
        session.camera_mut().target.x -= 160.0;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        let (returned, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(returned.len(), 4);
        assert_eq!(readback(&mut renderer, &session, &returned)?, a_pixels);
        let retained_usage = renderer.resource_usage();
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());

        // Derive a budget from the actual isolated pinned working sets. A
        // transition must fit B but evict unpinned A as needed.
        let budget = a_budget.max(b_budget).max(1024);
        let mut bounded_cfg = cfg;
        bounded_cfg.stream_budget_bytes = budget;
        let mut bounded = LiveProjectSession::open_pak_file(&fixture.path, &bounded_cfg)?;
        let load = bounded.step_fixed_tick()?.resolver_report.unwrap();
        let mut gpu = GpuProjectScene::new(&mut renderer, &bounded)?;
        gpu.sync_streamed(&mut renderer, &bounded, Some(&load))?;
        let before_use = renderer.resource_usage();
        let old_mesh = gpu
            .pak_cache
            .static_draw(fixture.a.1, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        bounded.camera_mut().target.x += 160.0;
        let transition = bounded.step_fixed_tick()?.resolver_report.unwrap();
        assert!(!transition.evicted.is_empty());
        let resolver = bounded.world_loader().unwrap().resolver();
        assert!(resolver.used_bytes() <= budget);
        assert_eq!(resolver.ref_count(fixture.a.0), 0);
        gpu.sync_streamed(&mut renderer, &bounded, Some(&transition))?;
        assert!(
            gpu.pak_cache
                .static_draw(fixture.a.1, Mat4::IDENTITY, 0)
                .is_none()
        );
        let (bounded_b, _) = gpu.build_draws_and_materials(&mut renderer, &bounded, false)?;
        assert_eq!(bounded_b.len(), 5);
        assert!(!bounded_b.iter().any(|draw| draw.mesh == old_mesh));
        assert_eq!(readback(&mut renderer, &bounded, &bounded_b)?, b_pixels);
        let after_use = renderer.resource_usage();
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        println!(
            "cold={} first_pending={} first_deferred={deferred} slices_a={slices} slices_b={b_slices} A_draws={} pre_B_sync={} B_draws={} B_visible_pixels={b_delta} return_exact=true retained_A={a_usage:?} retained_B={b_usage:?} returned_retained={retained_usage:?} isolated_budget_A={a_budget} B={b_budget} chosen={budget} actual_used={} evictions={} bounded_before={before_use:?} bounded_after={after_use:?} leaks0",
            cold.len(),
            pending.len(),
            settled_a.len(),
            before_b_sync.len(),
            settled_b.len(),
            resolver.used_bytes(),
            transition.evicted.len()
        );
        Ok(())
    }

    #[test]
    fn active_dependency_is_not_visual_root_ownership() -> EngineResult<()> {
        let fixture = fixture_with_active_b(true)?;
        let mut session =
            LiveProjectSession::open_pak_file(&fixture.path, &ProjectRunConfig::default())?;
        let initial = session.step_fixed_tick()?.resolver_report.unwrap();
        let resolver = session.world_loader().unwrap().resolver();
        assert_eq!(resolver.ref_count(fixture.b.0), 1); // Active dependency only here.
        assert_eq!(
            resolver.ref_count(AssetId::from_path("scenes/global.ppbindings")),
            1
        );
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        assert_eq!(gpu.cooked_scenes.len(), 1); // Active-only never-visual root retains eager behavior.
        gpu.sync_streamed(&mut renderer, &session, Some(&initial))?;
        let b_mesh = gpu
            .pak_cache
            .static_draw(fixture.b.1, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(draws.len(), 4);
        assert!(!draws.iter().any(|d| d.mesh == b_mesh));
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        println!(
            "active-only B pin1 and cached GPU ready: B visual draws0; global active-only fallback eager1, actual total4; leaks0"
        );
        Ok(())
    }
    #[test]
    fn explicit_mixed_rigged_root_keeps_existing_eager_fallback() -> EngineResult<()> {
        // Independent mixed typed pack, using the existing fixture's owned
        // temporary path solely for cleanup.
        let fixture = fixture()?;
        let mut writer = PakWriter::new();
        let material_name = "materials/mixed.ppmat";
        let material = AssetId::from_path(material_name);
        writer.add_entry(
            material,
            AssetKind::Material,
            material_name,
            encode_material(&MaterialAssetChunk::default())?,
        )?;
        let skeleton_name = "rigs/mixed.ppskel";
        let skeleton = AssetId::from_path(skeleton_name);
        writer.add_entry(
            skeleton,
            AssetKind::Skeleton,
            skeleton_name,
            pp_assets::encode_skeleton(&pp_assets::SkeletonAssetChunk {
                name: "rig".into(),
                joints: vec![pp_assets::SkeletonJoint::default()],
            })?,
        )?;
        let mut meshes = Vec::new();
        for skinned in [false, true] {
            let name = if skinned {
                "meshes/mixed_skin.ppmesh"
            } else {
                "meshes/mixed_static.ppmesh"
            };
            let mesh = AssetId::from_path(name);
            let corner = |x, y| MeshVertex {
                pos: [x, y, 0.0],
                normal: [0.0, 0.0, 1.0],
                weights: if skinned {
                    [1.0, 0.0, 0.0, 0.0]
                } else {
                    [0.0; 4]
                },
                ..MeshVertex::default()
            };
            writer.add_entry(
                mesh,
                AssetKind::Mesh,
                name,
                encode_mesh(&MeshAssetChunk {
                    name: name.into(),
                    vertices: vec![corner(0.0, 0.0), corner(1.0, 0.0), corner(0.0, 1.0)],
                    indices: vec![0, 1, 2],
                    material_index: 0,
                    bounds_center: [0.0; 3],
                    bounds_radius: 2.0,
                    skinned,
                })?,
            )?;
            meshes.push(MeshAssetBinding {
                mesh,
                material,
                lods: Vec::new(),
            });
        }
        let bindings = SceneAssetBindings {
            nodes: vec![
                SceneNodeBinding {
                    node_index: 0,
                    meshes: vec![meshes[0].mesh],
                    skeleton: None,
                },
                SceneNodeBinding {
                    node_index: 1,
                    meshes: vec![meshes[1].mesh],
                    skeleton: Some(skeleton),
                },
            ],
            meshes,
            skeletons: vec![skeleton],
            animations: Vec::new(),
        };
        let transform = Mat4::IDENTITY.to_cols_array().map(f64::from);
        let transforms = BTreeMap::from([(0, transform), (1, transform)]);
        let name = "scenes/mixed.ppbindings";
        let mixed = AssetId::from_path(name);
        writer.add_entry(
            mixed,
            AssetKind::Scene,
            name,
            encode_scene_bindings_with_transforms(&bindings, &transforms)?,
        )?;
        let world = BakedWorld {
            version: BAKED_WORLD_VERSION,
            cell_size: 16.0,
            chunks: vec![BakedWorldChunk {
                coord: [10, 0],
                terrain: None,
                visual_assets: vec![mixed],
                active_assets: Vec::new(),
            }],
        };
        let name = "world/main.ppworld";
        writer.add_entry(
            AssetId::from_path(name),
            AssetKind::Raw,
            name,
            serde_json::to_vec(&world).map_err(|e| EngineError::Internal(e.to_string()))?,
        )?;
        std::fs::write(&fixture.path, writer.finish()?)
            .map_err(|e| EngineError::Io(e.to_string()))?;
        let mut session =
            LiveProjectSession::open_pak_file(&fixture.path, &ProjectRunConfig::default())?;
        session.step_fixed_tick()?;
        assert_eq!(
            session.world_loader().unwrap().resolver().ref_count(mixed),
            0
        );
        assert!(session.streamed_static_scene(mixed).is_none());
        assert_eq!(session.cooked_scenes().len(), 1);
        assert_eq!(session.cooked_scenes()[0].rigs.len(), 1);
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.sync_streamed(&mut renderer, &session, None)?;
        let usage = renderer.resource_usage();
        let (draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(draws.len(), 2); // Existing ground + static part; the old player did not animate skin draws.
        assert_eq!(usage.skinned_meshes, 1);
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        println!(
            "mixed explicit root unowned pin0 retains eager scene1, static ground+part draw2 and skinned upload1 (no new animated draw claim), leaks0"
        );
        Ok(())
    }
    #[test]
    fn external_static_authored_lod_distance_render_path() -> EngineResult<()> {
        let fixture = fixture_with_options(false, true)?;
        let mut session =
            LiveProjectSession::open_pak_file(&fixture.path, &ProjectRunConfig::default())?;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let near_camera = *session.camera();
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        let base = fixture.shared.1;
        let base_handle = gpu
            .pak_cache
            .static_draw(base, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (near_draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        let near_pixels = readback(&mut renderer, &session, &near_draws)?;
        assert_eq!(
            near_draws.iter().filter(|d| d.mesh == base_handle).count(),
            2
        );
        let threshold = 16.0_f64;
        let mut observed = Vec::new();
        for eye in [[0.0, 30.0, 6.0], [25.0, 2.0, 6.0]] {
            *session.camera_mut() = crate::live_session::OrbitCamera::from_eye_and_target(
                eye,
                DVec3::new(eye[0], 0.5, 0.0),
            );
            let actual_eye = session.camera().eye_position();
            // Independent conservative sphere oracle for fixture's diagonal
            // nonuniform scale (max stretch1.1) and canonical centers.
            let distance = [-1.3_f32, 60.0]
                .iter()
                .map(|x| {
                    (actual_eye
                        - DVec3::new(
                            f64::from(*x),
                            f64::from(0.1_f32) + f64::from(0.6_f32) * f64::from(1.1_f32),
                            0.0,
                        ))
                    .length()
                        - f64::from(1.2_f32) * f64::from(1.1_f32)
                })
                .fold(f64::INFINITY, f64::min)
                .max(0.0);
            assert!(distance > threshold);
            let resolver = session.world_loader().unwrap().resolver();
            assert_eq!(resolver.ref_count(fixture.shared.0), 2);
            let selected = resolver
                .bundle()
                .select_mesh(base.base, distance, &[threshold])?;
            assert_eq!(selected.level, 1);
            let base_tris = match resolver.asset(base.base).unwrap() {
                pp_assets::CookedAsset::Mesh(m) => m.indices.len() / 3,
                _ => unreachable!(),
            };
            let coarse_tris = match resolver.bundle().decode(selected.mesh)? {
                pp_assets::CookedAsset::Mesh(m) => m.indices.len() / 3,
                _ => unreachable!(),
            };
            // Explicit caller policy now follows the same production native
            // frame path, against the identical independent selected level.
            let policy = StaticLodDistance::new(threshold)?;
            assert!(!gpu.sync_streamed_with_lod(
                &mut renderer,
                &mut session,
                None,
                Some(policy)
            )?);
            let (far_draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
            let far_pixels = readback(&mut renderer, &session, &far_draws)?;
            let coarse_handle = gpu
                .pak_cache
                .static_draw(selected, Mat4::IDENTITY, 0)
                .map(|d| d.mesh);
            let base_nodes = far_draws.iter().filter(|d| d.mesh == base_handle).count();
            let coarse_nodes = far_draws
                .iter()
                .filter(|d| Some(d.mesh) == coarse_handle)
                .count();
            let refs = session.world_loader().unwrap().resolver();
            println!(
                "eye={actual_eye:?} distance={distance:.5} threshold={threshold} selected_level={} base_tris={base_tris} coarse_tris={coarse_tris} base_nodes={base_nodes} coarse_nodes={coarse_nodes} base_ref={} coarse_ref={} logical_used={} draws={} rgba_bytes={} tracked_usage={:?}",
                selected.level,
                refs.ref_count(base.base),
                refs.ref_count(selected.mesh),
                refs.used_bytes(),
                far_draws.len(),
                far_pixels.len(),
                renderer.resource_usage()
            );
            observed.push((base_nodes, coarse_nodes));
        }
        *session.camera_mut() = near_camera;
        assert!(!gpu.sync_streamed_with_lod(
            &mut renderer,
            &mut session,
            None,
            Some(StaticLodDistance::new(threshold)?)
        )?);
        let (returned, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(returned.iter().filter(|d| d.mesh == base_handle).count(), 2);
        assert_eq!(readback(&mut renderer, &session, &returned)?, near_pixels);
        // Walk the existing shared root from two visual owners to one, then
        // approach the second canonical node rather than the first.
        *session.camera_mut() = crate::live_session::OrbitCamera::from_eye_and_target(
            [85.0, 2.0, 6.0],
            DVec3::new(85.0, 0.0, 0.0),
        );
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(fixture.shared.0),
            1
        );
        assert!(!gpu.sync_streamed_with_lod(
            &mut renderer,
            &mut session,
            Some(&report),
            Some(StaticLodDistance::new(threshold)?)
        )?);
        let selected = session.selected_static_lod(base.base).unwrap();
        let coarse_handle = gpu
            .pak_cache
            .static_draw(selected, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (one_owner, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(
            one_owner.iter().filter(|d| d.mesh == coarse_handle).count(),
            2
        );
        *session.camera_mut() = crate::live_session::OrbitCamera::from_eye_and_target(
            [60.0, 2.0, 6.0],
            DVec3::new(60.0, 0.0, 0.0),
        );
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(fixture.shared.0),
            1
        );
        assert!(!gpu.sync_streamed_with_lod(
            &mut renderer,
            &mut session,
            Some(&report),
            Some(StaticLodDistance::new(threshold)?)
        )?);
        let (second_near, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(
            second_near.iter().filter(|d| d.mesh == base_handle).count(),
            2
        );
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(selected.mesh),
            0
        );
        println!(
            "shared owner2->1 retains two coarse nodes; approaching second canonical node returns both to base, optional ref0"
        );
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        println!(
            "near/return exact actual pixels; shared two nodes, teardown zero; far observed={observed:?} required=[(0,2),(0,2)]"
        );
        assert_eq!(
            observed,
            vec![(0, 2), (0, 2)],
            "explicit caller-selected authored coarse LOD must be drawn once per shared node"
        );
        Ok(())
    }
    fn lod_loader(fixture: &Fixture, budget: u64) -> EngineResult<pp_world::BakedWorldLoader> {
        let bundle = pp_assets::PakSceneBundle::open_file(&fixture.path)?;
        let world = BakedWorld::from_pack(&bundle, AssetId::from_path("world/main.ppworld"))?;
        pp_world::BakedWorldLoader::new(world, bundle, budget, 24.0, 48.0, 72.0)
    }

    #[test]
    fn optional_lod_mandatory_graph_priority_and_invalid_requests() -> EngineResult<()> {
        let fixture = fixture_variant(FixtureOptions {
            lod: true,
            active_global_second: true,
            active_global_b: true,
            ..FixtureOptions::default()
        })?;
        let mut probe = lod_loader(&fixture, 32 * 1024 * 1024)?;
        probe.update(0.0, 6.0)?;
        let cold = probe.resolver().used_bytes();
        let selected =
            probe
                .resolver()
                .bundle()
                .select_mesh(fixture.shared.1.base, 32.0, &[16.0])?;
        assert_eq!(
            probe
                .resolver()
                .bundle()
                .select_mesh(fixture.shared.1.base, 16.0, &[16.0])?,
            selected
        );
        assert!(
            probe
                .resolver()
                .bundle()
                .select_mesh(fixture.shared.1.base, 16.0, &[])
                .is_err()
        );
        assert!(
            probe
                .resolver()
                .bundle()
                .select_mesh(fixture.shared.1.base, 16.0, &[16.0, 32.0])
                .is_err()
        );
        probe.set_visual_lod_supplements(&[(fixture.shared.0, selected)])?;
        let supplement = probe.resolver().used_bytes() - cold;
        assert!(supplement > 0);
        let mut active = lod_loader(&fixture, 32 * 1024 * 1024)?;
        active.update(2.0, 6.0)?;
        let active_hard = active.resolver().used_bytes();
        let budget = active_hard.max(cold + supplement);
        assert!(budget < active_hard + supplement);
        let mut loader = lod_loader(&fixture, budget)?;
        loader.update(0.0, 6.0)?;
        let global = AssetId::from_path("scenes/global.ppbindings");
        assert_eq!(loader.resolver().ref_count(global), 0);
        let acquired = loader.set_visual_lod_supplements(&[
            (fixture.shared.0, selected),
            (fixture.shared.0, selected),
        ])?;
        assert_eq!(loader.resolver().ref_count(selected.mesh), 1);
        assert!(acquired.loaded.contains(&selected.mesh));
        let snapshot = loader.resolver().used_bytes();
        let wrong_mat = SelectedMesh {
            material: fixture.a.1.material,
            ..selected
        };
        for bad in [
            (fixture.b.0, selected),
            (fixture.shared.0, fixture.shared.1),
            (fixture.shared.0, wrong_mat),
        ] {
            assert!(loader.set_visual_lod_supplements(&[bad]).is_err());
            assert_eq!(loader.resolver().used_bytes(), snapshot);
            assert_eq!(loader.resolver().ref_count(selected.mesh), 1);
        }
        assert_eq!(
            loader.state_of(pp_world::ChunkCoord::new(1, 0)),
            pp_world::ChunkState::Visual
        );
        let transition = loader.update(2.0, 6.0)?;
        assert!(
            transition
                .transitions
                .activated
                .contains(&pp_world::ChunkCoord::new(1, 0))
        );
        assert_eq!(loader.resolver().ref_count(global), 1);
        assert_eq!(loader.resolver().ref_count(fixture.shared.0), 2);
        assert!(loader.supplemental_lod_meshes().is_empty());
        assert_eq!(loader.resolver().ref_count(selected.mesh), 0);
        assert!(loader.resolver().used_bytes() <= budget);

        // A genuine hard failure must not even release the old optional pin.
        let mut far_probe = lod_loader(&fixture, 32 * 1024 * 1024)?;
        far_probe.update(160.0, 6.0)?;
        let far_hard = far_probe.resolver().used_bytes();
        assert!(far_hard > cold + supplement);
        let mut failure = lod_loader(&fixture, cold + supplement)?;
        failure.update(0.0, 6.0)?;
        failure.set_visual_lod_supplements(&[(fixture.shared.0, selected)])?;
        let previous_ids: Vec<_> = failure.resolver().resident_ids().collect();
        let previous_states: Vec<_> = failure.resident_chunks().collect();
        let previous_used = failure.resolver().used_bytes();
        assert!(matches!(
            failure.update(160.0, 6.0),
            Err(EngineError::OutOfCapacity(_))
        ));
        assert_eq!(
            failure.resolver().resident_ids().collect::<Vec<_>>(),
            previous_ids
        );
        assert_eq!(
            failure.resident_chunks().collect::<Vec<_>>(),
            previous_states
        );
        assert_eq!(failure.resolver().used_bytes(), previous_used);
        assert_eq!(failure.resolver().ref_count(selected.mesh), 1);
        assert_eq!(failure.resolver().ref_count(fixture.shared.0), 2);
        println!(
            "mandatory graph same-root promotion cold={cold} optional={supplement} active_hard={active_hard} budget={budget} global_pin1 shared_pin2 optional0; actual impossible far_hard={far_hard} budget={} preserves previous hard+optional exactly",
            cold + supplement
        );
        Ok(())
    }

    #[test]
    fn optional_lod_pending_fallback_and_public_screenshot() -> EngineResult<()> {
        let fixture = fixture_variant(FixtureOptions {
            lod: true,
            lod_a: true,
            ..FixtureOptions::default()
        })?;
        let cfg = ProjectRunConfig::default();
        let mut session = LiveProjectSession::open_pak_file(&fixture.path, &cfg)?;
        let initial = session.step_fixed_tick()?.resolver_report.unwrap();
        let near = *session.camera();
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.pak_cache = GpuPakCache::with_upload_limit(1);
        gpu.sync_streamed(&mut renderer, &session, Some(&initial))?;
        for _ in 0..16 {
            if gpu.pak_cache.deferred_count() == 0 {
                break;
            }
            gpu.sync_streamed(&mut renderer, &session, None)?;
        }
        assert_eq!(gpu.pak_cache.deferred_count(), 0);
        let policy = StaticLodDistance::new(16.0)?;
        assert!(StaticLodDistance::new(0.0).is_err());
        assert!(StaticLodDistance::new(f64::NAN).is_err());
        assert!(StaticLodDistance::new(f64::INFINITY).is_err());
        let base_a = gpu
            .pak_cache
            .static_draw(fixture.a.1, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let base_shared = gpu
            .pak_cache
            .static_draw(fixture.shared.1, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (near_draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        let near_pixels = readback(&mut renderer, &session, &near_draws)?;
        *session.camera_mut() = crate::live_session::OrbitCamera::from_eye_and_target(
            [0.0, 30.0, 6.0],
            DVec3::new(0.0, 0.5, 0.0),
        );
        let (reference, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        let base_pixels = readback(&mut renderer, &session, &reference)?;
        assert_eq!(reference.len(), 5);
        assert_eq!(reference.iter().filter(|d| d.mesh == base_a).count(), 1);
        assert_eq!(
            reference.iter().filter(|d| d.mesh == base_shared).count(),
            2
        );
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        assert!(gpu.pak_cache.deferred_count() > 0);
        let (pending, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(pending.len(), 5);
        let pending_base = pending
            .iter()
            .filter(|d| d.mesh == base_a || d.mesh == base_shared)
            .count();
        assert!((1..=2).contains(&pending_base)); // exactly one base's complete instances.
        let pending_pixels = readback(&mut renderer, &session, &pending)?;
        for _ in 0..16 {
            if gpu.pak_cache.deferred_count() == 0 {
                break;
            }
            assert!(!gpu.sync_streamed_with_lod(
                &mut renderer,
                &mut session,
                None,
                Some(policy)
            )?);
        }
        assert_eq!(gpu.pak_cache.deferred_count(), 0);
        let (done, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(done.len(), 5);
        assert!(
            !done
                .iter()
                .any(|d| d.mesh == base_a || d.mesh == base_shared)
        );
        let done_pixels = readback(&mut renderer, &session, &done)?;
        let delta = |a: &[u8], b: &[u8]| {
            a.as_chunks::<4>()
                .0
                .iter()
                .zip(b.as_chunks::<4>().0)
                .filter(|(a, b)| a != b)
                .count()
        };
        println!(
            "warm pending base_instances={pending_base}/3 no dropped draws, same-camera pending delta={} complete coarse delta={} triangles12->3 draws5 stable",
            delta(&base_pixels, &pending_pixels),
            delta(&base_pixels, &done_pixels)
        );
        *session.camera_mut() = near;
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .supplemental_lod_meshes()
                .len(),
            0
        );
        let (ret, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(readback(&mut renderer, &session, &ret)?, near_pixels);
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());

        let cfg = ProjectRunConfig {
            ticks: 1,
            camera_position: [0.0, 30.0, 6.0],
            ..cfg
        };
        let off_path = fixture.path.with_extension("off.png");
        let on_path = fixture.path.with_extension("on.png");
        let off =
            render_project_screenshot(&fixture.path, &cfg, WindowMode::Play, &off_path, 320, 180)?;
        let on = render_project_screenshot_with_lod(
            &fixture.path,
            &cfg,
            WindowMode::Play,
            &on_path,
            320,
            180,
            policy,
        )?;
        assert_eq!(off.draw_calls, on.render.draw_calls);
        assert_eq!(on.coarse_draw_items, 3);
        assert_eq!(on.coarse_submitted_triangles, 3);
        assert!(!on.budget_denied);
        assert_eq!((off.gpu_leaks_bytes, on.render.gpu_leaks_bytes), (0, 0));
        for p in [&off_path, &on_path] {
            assert!(
                std::fs::read(p)
                    .map_err(|e| EngineError::Io(e.to_string()))?
                    .starts_with(b"\x89PNG\r\n\x1a\n")
            );
            std::fs::remove_file(p).map_err(|e| EngineError::Io(e.to_string()))?;
        }
        println!(
            "public native screenshot opt-in actual coarse_draw_items={} coarse_submitted_triangles={} default+opt-in draws={} leaks0",
            on.coarse_draw_items, on.coarse_submitted_triangles, off.draw_calls
        );
        Ok(())
    }

    #[test]
    fn optional_lod_budget_rejection_and_direct_base_owner() -> EngineResult<()> {
        let fixture = fixture_variant(FixtureOptions {
            lod: true,
            direct_base_b: true,
            ..FixtureOptions::default()
        })?;
        let policy = StaticLodDistance::new(16.0)?;
        let cfg = ProjectRunConfig::default();
        let mut probe = lod_loader(&fixture, 32 * 1024 * 1024)?;
        probe.update(0.0, 6.0)?;
        let hard = probe.resolver().used_bytes();
        let selected =
            probe
                .resolver()
                .bundle()
                .select_mesh(fixture.shared.1.base, 32.0, &[16.0])?;
        probe.set_visual_lod_supplements(&[(fixture.shared.0, selected)])?;
        let total = probe.resolver().used_bytes();
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut denied = LiveProjectSession::open_pak_file(
            &fixture.path,
            &ProjectRunConfig {
                stream_budget_bytes: hard,
                ..cfg
            },
        )?;
        let report = denied.step_fixed_tick()?.resolver_report.unwrap();
        let mut gpu = GpuProjectScene::new(&mut renderer, &denied)?;
        gpu.sync_streamed(&mut renderer, &denied, Some(&report))?;
        *denied.camera_mut() = crate::live_session::OrbitCamera::from_eye_and_target(
            [0.0, 30.0, 6.0],
            DVec3::new(0.0, 0.5, 0.0),
        );
        let (before, _) = gpu.build_draws_and_materials(&mut renderer, &denied, false)?;
        let before_pixels = readback(&mut renderer, &denied, &before)?;
        assert!(gpu.sync_streamed_with_lod(&mut renderer, &mut denied, None, Some(policy))?);
        assert!(gpu.sync_streamed_with_lod(&mut renderer, &mut denied, None, Some(policy))?);
        let (after, _) = gpu.build_draws_and_materials(&mut renderer, &denied, false)?;
        assert_eq!(before, after);
        assert_eq!(before_pixels, readback(&mut renderer, &denied, &after)?);
        assert_eq!(denied.world_loader().unwrap().resolver().used_bytes(), hard);
        assert_eq!(
            denied
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(selected.mesh),
            0
        );
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());

        let mut session = LiveProjectSession::open_pak_file(
            &fixture.path,
            &ProjectRunConfig {
                stream_budget_bytes: total,
                ..cfg
            },
        )?;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        *session.camera_mut() = crate::live_session::OrbitCamera::from_eye_and_target(
            [0.0, 30.0, 6.0],
            DVec3::new(0.0, 0.5, 0.0),
        );
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(selected.mesh),
            1
        );
        let base_handle = gpu
            .pak_cache
            .static_draw(fixture.shared.1, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let coarse_handle = gpu
            .pak_cache
            .static_draw(selected, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        *session.camera_mut() = crate::live_session::OrbitCamera::from_eye_and_target(
            [160.0, 2.0, 6.0],
            DVec3::new(160.0, 0.0, 0.0),
        );
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let resolver = session.world_loader().unwrap().resolver();
        assert_eq!(resolver.ref_count(fixture.shared.0), 0);
        assert_eq!(resolver.ref_count(fixture.shared.1.base), 1); // Direct mesh root is hard-owned.
        assert_eq!(resolver.ref_count(selected.mesh), 0);
        assert!(!gpu.sync_streamed_with_lod(
            &mut renderer,
            &mut session,
            Some(&report),
            Some(policy)
        )?);
        let (far, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert!(
            !far.iter()
                .any(|d| d.mesh == base_handle || d.mesh == coarse_handle)
        );
        assert_eq!(far.len(), 4);
        let resolver = session.world_loader().unwrap().resolver();
        assert!(
            report
                .evicted
                .iter()
                .any(|eviction| eviction.id == selected.mesh)
        );
        assert!(resolver.asset(selected.mesh).is_none());
        assert!(
            gpu.pak_cache
                .static_draw(selected, Mat4::IDENTITY, 0)
                .is_none()
        );
        println!(
            "denied budget={hard} exact base pixels, optional0; admitted budget={total}, last visual owner0 direct base ref1 optional0, actual far draws{} evictions={} coarse_resident={} tracked={:?}",
            far.len(),
            report.evicted.len(),
            resolver.asset(selected.mesh).is_some(),
            renderer.resource_usage()
        );
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        Ok(())
    }
    #[test]
    fn one_threshold_policy_keeps_multi_level_chain_at_base() -> EngineResult<()> {
        let fixture = fixture_variant(FixtureOptions {
            multi_lod: true,
            ..FixtureOptions::default()
        })?;
        let mut session =
            LiveProjectSession::open_pak_file(&fixture.path, &ProjectRunConfig::default())?;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        *session.camera_mut() = crate::live_session::OrbitCamera::from_eye_and_target(
            [0.0, 30.0, 6.0],
            DVec3::new(0.0, 0.5, 0.0),
        );
        let base = gpu
            .pak_cache
            .static_draw(fixture.shared.1, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        assert!(!gpu.sync_streamed_with_lod(
            &mut renderer,
            &mut session,
            None,
            Some(StaticLodDistance::new(16.0)?)
        )?);
        let (draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(draws.iter().filter(|d| d.mesh == base).count(), 2);
        assert!(
            session
                .world_loader()
                .unwrap()
                .supplemental_lod_meshes()
                .is_empty()
        );
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        let mut loader = lod_loader(&fixture, 32 * 1024 * 1024)?;
        loader.update(0.0, 6.0)?;
        let level1 =
            loader
                .resolver()
                .bundle()
                .select_mesh(fixture.shared.1.base, 20.0, &[16.0, 32.0])?;
        assert_eq!(level1.level, 1);
        assert!(
            loader
                .set_visual_lod_supplements(&[(fixture.shared.0, level1)])
                .is_err()
        );
        assert_eq!(loader.resolver().ref_count(level1.mesh), 0);
        println!(
            "two authored coarse levels: single-threshold native policy intentionally leaves base2, loader rejects ambiguous level1 supplementation"
        );
        Ok(())
    }
    // Cross-crate acceptance: the cooker CLI test writes two real external
    // packs to an explicitly requested directory, so no cooker dependency is
    // added to the player. Local acceptance sets the directory for this test.
    #[test]
    fn external_compacted_cook_native_readback() -> EngineResult<()> {
        let Some(dir) = std::env::var_os("PLAYPILOT_COMPACTION_EVIDENCE_DIR") else {
            println!("external cooker handoff not supplied; set PLAYPILOT_COMPACTION_EVIDENCE_DIR");
            return Ok(());
        };
        let dir = PathBuf::from(dir);
        let mut outputs = Vec::new();
        let mut usage = Vec::new();
        let mut packs = vec![
            ("sparse", dir.join("sparse.pppak")),
            ("reference", dir.join("reference.pppak")),
        ];
        if let Some(old) = std::env::var_os("PLAYPILOT_COMPACTION_ORIGINAL_PACK") {
            packs.push(("original", PathBuf::from(old)));
        }
        for (name, path) in packs {
            let cfg = ProjectRunConfig {
                camera_position: [1.0, 4.0, 6.0],
                ..ProjectRunConfig::default()
            };
            let mut session = LiveProjectSession::open_pak_file(&path, &cfg)?;
            let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
            let gpu = GpuProjectScene::new(&mut renderer, &session)?;
            assert_eq!(gpu.cooked_scenes.len(), 1);
            usage.push(renderer.resource_usage());
            let mut frames = Vec::new();
            for view in [
                DVec3::new(1.0, 4.0, 6.0),
                DVec3::new(-3.0, 2.0, 4.0),
                DVec3::new(4.5, 5.0, -4.0),
            ] {
                *session.camera_mut() = crate::OrbitCamera::from_eye_and_target(
                    view.to_array(),
                    DVec3::new(1.25, 0.0, 0.0),
                );
                let (draws, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
                assert_eq!(draws.len(), 3);
                let frame = readback(&mut renderer, &session, &draws)?;
                let ground = readback(&mut renderer, &session, &draws[..1])?;
                let visible = frame
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(ground.as_chunks::<4>().0)
                    .filter(|(a, b)| a != b)
                    .count();
                assert!(visible > 0, "fixture must contribute pixels");
                println!(
                    "external cook {name} eye={:?} draws={} visible_delta={visible}",
                    session.camera().eye_position(),
                    draws.len()
                );
                frames.push(frame);
            }
            println!(
                "external cook {name} usage={:?} adapter={} backend={}",
                renderer.resource_usage(),
                renderer.adapter_name(),
                renderer.backend_name()
            );
            assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
            outputs.push(frames);
        }
        for other in &outputs[1..] {
            for (i, (a, b)) in outputs[0].iter().zip(other).enumerate() {
                assert_eq!(a, b, "view {i}");
            }
        }
        if usage.len() == 3 {
            assert_eq!(usage[0], usage[1]);
            assert_eq!(usage[2].mesh_bytes - usage[0].mesh_bytes, 1020 * 72);
            println!(
                "same sparse source original→recook tracked mesh bytes {}→{}",
                usage[2].mesh_bytes, usage[0].mesh_bytes
            );
        }
        println!(
            "external cook exact three 57600-pixel frames; mesh_bytes={}/{} delta={} bytes, texture_bytes={}/{}, leaks0",
            usage[0].mesh_bytes,
            usage[1].mesh_bytes,
            usage[0].mesh_bytes as i128 - usage[1].mesh_bytes as i128,
            usage[0].texture_bytes,
            usage[1].texture_bytes
        );
        Ok(())
    }

    #[test]
    fn terrain_ownership_independent_of_visual_lod_pins() -> EngineResult<()> {
        let fixture = fixture_variant(FixtureOptions {
            lod: true,
            terrain: true,
            ..FixtureOptions::default()
        })?;
        let cfg = ProjectRunConfig::default();
        let terrain = AssetId::from_path("terrain/grid.ppfh");
        let a = pp_world::ChunkCoord::new(0, 0);
        let shared = pp_world::ChunkCoord::new(1, 0);
        let ray_a = DVec3::new(8., 40., 8.);
        let ray_shared = DVec3::new(24., 40., 8.);
        let policy = StaticLodDistance::new(16.0)?;
        for mode in 0..3 {
            let mut session = if mode == 2 {
                LiveProjectSession::open_pak_file_selected_lods(&fixture.path, &cfg)?
            } else {
                LiveProjectSession::open_pak_file(&fixture.path, &cfg)?
            };
            let report = session.step_fixed_tick()?.resolver_report.unwrap();
            let initial = session.active_terrain_snapshot();
            let request = crate::TerrainRouteRequest {
                start: [4., 3., 4.],
                goal: [12., 5., 12.],
                max_snap: 0.05,
                max_slope_deg: 45.,
                max_triangles: 64,
                max_waypoints: 32,
            };
            let initial_route = session.query_active_terrain_route(&request)?;
            assert_eq!(initial.len(), 1); // default eye just beyond the second active radius
            assert!(initial.contains_key(&a));
            assert_eq!(
                session
                    .world_loader()
                    .unwrap()
                    .resolver()
                    .ref_count(terrain),
                2
            );
            assert!((session.terrain_test_ray(ray_a)?.unwrap().point[1] - 4.).abs() < 0.05);
            let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
            let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
            gpu.terrain = Some(TerrainPreview::new(TerrainPreviewLimits::default())?);
            gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
            let terrain_receipt = gpu.terrain.as_ref().unwrap().receipt();
            assert_eq!(
                (terrain_receipt.coordinates, terrain_receipt.unique_grids),
                (2, 1)
            );
            let terrain_handle = gpu
                .terrain
                .as_ref()
                .unwrap()
                .geometry
                .values()
                .next()
                .unwrap()
                .mesh;
            let near_used = session.world_loader().unwrap().resolver().used_bytes();
            *session.camera_mut() =
                crate::OrbitCamera::from_eye_and_target([0., 30., 6.], DVec3::new(0., 0.5, 0.));
            gpu.sync_streamed_with_lod(
                &mut renderer,
                &mut session,
                None,
                (mode != 0).then_some(policy),
            )?;
            let (draws, _, tickets) =
                gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
            assert_eq!(readback(&mut renderer, &session, &draws)?.len(), 230400);
            gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
            if mode == 2 {
                assert_eq!(
                    session
                        .selected_only_lod(fixture.shared.1.base)
                        .unwrap()
                        .0
                        .level,
                    1
                );
                let report = session.set_selected_lod_budget(near_used)?;
                assert!(report.evicted.iter().any(|e| e.id == fixture.shared.1.base));
                gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
                let _ = session.set_selected_lod_budget(cfg.stream_budget_bytes)?;
            }
            assert_eq!(session.active_terrain_snapshot(), initial);
            assert_eq!(session.query_active_terrain_route(&request)?, initial_route);
            assert_eq!(
                session
                    .world_loader()
                    .unwrap()
                    .resolver()
                    .ref_count(terrain),
                2
            );
            assert!((session.terrain_test_ray(ray_a)?.unwrap().point[1] - 4.).abs() < 0.05);
            *session.camera_mut() =
                crate::OrbitCamera::from_eye_and_target([36., 2., 8.], DVec3::new(36., 0., 12.));
            let report = session.step_fixed_tick()?.resolver_report.unwrap();
            gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
            let loader = session.world_loader().unwrap();
            assert_eq!(loader.state_of(a), pp_world::ChunkState::Visual);
            assert_eq!(loader.state_of(shared), pp_world::ChunkState::Active);
            assert_eq!(loader.resolver().ref_count(terrain), 2);
            assert_eq!(
                session
                    .active_terrain_snapshot()
                    .keys()
                    .copied()
                    .collect::<Vec<_>>(),
                vec![shared]
            );
            assert!(session.terrain_test_ray(ray_a)?.is_none());
            assert!(session.query_active_terrain_route(&request).is_err());
            assert!((session.terrain_test_ray(ray_shared)?.unwrap().point[1] - 4.).abs() < 0.05);
            assert_eq!(gpu.terrain.as_ref().unwrap().receipt(), terrain_receipt);
            assert_eq!(
                gpu.terrain
                    .as_ref()
                    .unwrap()
                    .geometry
                    .values()
                    .next()
                    .unwrap()
                    .mesh,
                terrain_handle
            );
            assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
            println!(
                "actual native terrain mode {mode}: terrain hard refs2, independent LOD selection/pressure, Active→Visual removes ray while shared Active stays; GPU release leaks0"
            );
        }
        Ok(())
    }
    #[test]
    fn selected_static_index_width_cost_uses_actual_buffers() -> EngineResult<()> {
        for wide_base in [false, true] {
            let fixture = fixture_variant(FixtureOptions {
                wide_base: Some(wide_base),
                ..FixtureOptions::default()
            })?;
            let mut session = LiveProjectSession::open_pak_file_selected_lods(
                &fixture.path,
                &ProjectRunConfig::default(),
            )?;
            let report = session.step_fixed_tick()?.resolver_report.unwrap();
            let base = fixture.shared.1;
            let mut renderer = GpuSceneRenderer::new_headless(160, 120)?;
            let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
            gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
            let near_used = session.world_loader().unwrap().resolver().used_bytes();
            let near_usage = renderer.resource_usage();
            *session.camera_mut() =
                crate::OrbitCamera::from_eye_and_target([0., 30., 6.], DVec3::new(0., 0.5, 0.));
            let policy = StaticLodDistance::new(16.)?;
            let (baseline, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
            let baseline_pixels = readback(&mut renderer, &session, &baseline)?;
            gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?;
            let (chosen, _, tickets) =
                gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
            assert_eq!(readback(&mut renderer, &session, &chosen)?, baseline_pixels);
            if wide_base {
                assert_eq!(tickets.len(), 2);
                let (current, pending) = session.selected_only_lod(base.base).unwrap();
                assert_eq!(current.level, 0);
                let target = pending.unwrap().mesh();
                assert_eq!(target.level, 1);
                gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
                let evicted = session.set_selected_lod_budget(near_used)?;
                assert!(evicted.evicted.iter().any(|e| e.id == base.base));
                gpu.sync_streamed(&mut renderer, &session, Some(&evicted))?;
                let usage = renderer.resource_usage();
                assert_eq!(near_usage.mesh_bytes - usage.mesh_bytes, 36);
                let (after, _, ack) =
                    gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
                assert!(ack.is_empty());
                assert_eq!(readback(&mut renderer, &session, &after)?, baseline_pixels);
                println!(
                    "actual width-crossing selected eligible U32 base to U16 coarse: tracked {}→{}, saved36B after actual eviction, same pixels",
                    near_usage.mesh_bytes, usage.mesh_bytes
                );
            } else {
                assert!(tickets.is_empty());
                assert!(session.selected_only_lod(base.base).is_none());
                assert_eq!(renderer.resource_usage(), near_usage);
                println!(
                    "actual width-crossing selected ineligible U16 base and U32 coarse equal GPU bytes; base retained with exact pixels despite smaller cooked index payload"
                );
            }
            assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        }
        Ok(())
    }
    #[test]
    fn warm_selected_static_lod_releases_previous_base_pin() -> EngineResult<()> {
        let fixture = fixture_with_options(false, true)?;
        let mut session = LiveProjectSession::open_pak_file_selected_lods(
            &fixture.path,
            &ProjectRunConfig::default(),
        )?;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let base = fixture.shared.1;
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        let base_handle = gpu
            .pak_cache
            .static_draw(base, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (near, _) = gpu.build_draws_and_materials(&mut renderer, &session, false)?;
        assert_eq!(near.iter().filter(|d| d.mesh == base_handle).count(), 2);
        let near_pixels = readback(&mut renderer, &session, &near)?;
        assert_eq!(near_pixels.len(), 230400);
        let near_camera = *session.camera();
        let near_usage = renderer.resource_usage();
        let near_used = session.world_loader().unwrap().resolver().used_bytes();
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([0.0, 30.0, 6.0], DVec3::new(0.0, 0.5, 0.0));
        let policy = StaticLodDistance::new(16.0)?;
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        let selected = session
            .selected_only_lod(base.base)
            .unwrap()
            .1
            .unwrap()
            .mesh();
        let coarse = gpu
            .pak_cache
            .static_draw(selected, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (far, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        let pixels = readback(&mut renderer, &session, &far)?;
        assert_eq!(pixels.len(), 230400);
        assert_eq!(far.iter().filter(|d| d.mesh == base_handle).count(), 0);
        assert_eq!(far.iter().filter(|d| d.mesh == coarse).count(), 2);
        assert_eq!(tickets.len(), 2);
        gpu.accept_selected_submission(&mut renderer, &mut session, false, &tickets)?;
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(base.base),
            1
        );
        // Revert desire before acceptance; delayed ticket cannot release the
        // current base. Re-request and submit actual far geometry again.
        let far_camera = *session.camera();
        *session.camera_mut() = near_camera;
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(base.base),
            1
        );
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(selected.mesh),
            0
        );
        *session.camera_mut() = far_camera;
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        let (far_again, _, new_tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert_eq!(readback(&mut renderer, &session, &far_again)?, pixels);
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &new_tickets)?;
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &new_tickets)?;
        let loader = session.world_loader().unwrap();
        let resolver = loader.resolver();
        let base_ref = resolver.ref_count(base.base);
        let coarse_ref = resolver.ref_count(selected.mesh);
        let used = resolver.used_bytes();
        let usage = renderer.resource_usage();
        assert!(
            loader
                .chunk_assets(
                    pp_world::ChunkCoord::new(0, 0),
                    pp_world::ChunkState::Visual
                )
                .unwrap()
                .contains(&base.base)
        );
        println!(
            "warm selected capability: actual base0/coarse2 draws, near logical={near_used} far logical={used}, near tracked={near_usage:?} far tracked={usage:?}, base_ref={base_ref} coarse_ref={coarse_ref}, prior canonical closure intact, actual accepted far readback"
        );
        assert_eq!(coarse_ref, 1);
        assert_eq!(base_ref, 0);
        assert!(loader.resolver().asset(base.base).is_some()); // unpinned LRU
        assert!(
            !loader
                .effective_chunk_assets(
                    pp_world::ChunkCoord::new(0, 0),
                    pp_world::ChunkState::Visual
                )
                .unwrap()
                .contains(&base.base)
        );
        let evicted = session.set_selected_lod_budget(near_used)?;
        assert!(evicted.evicted.iter().any(|e| e.id == base.base));
        gpu.sync_streamed(&mut renderer, &session, Some(&evicted))?;
        assert!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .asset(base.base)
                .is_none()
        );
        assert!(gpu.pak_cache.static_draw(base, Mat4::IDENTITY, 0).is_none());
        let far_used = session.world_loader().unwrap().resolver().used_bytes();
        let far_usage = renderer.resource_usage();
        assert_eq!(near_used - far_used, 300);
        // Six-to-three packed vertices and twelve-to-three indices, both windings.
        // Adaptive U16: 3 * 72 + 9 * 2 * 2 = 252 (prior U32 was 288).
        assert_eq!(near_usage.mesh_bytes - far_usage.mesh_bytes, 252);
        let (after_pressure, _, ack) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert!(ack.is_empty());
        assert_eq!(readback(&mut renderer, &session, &after_pressure)?, pixels);
        // The original near budget accommodates either representation but not
        // both; a genuine near request cannot release current ready coarse.
        *session.camera_mut() = near_camera;
        let (coarse_near, _, _) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        let coarse_near_pixels = readback(&mut renderer, &session, &coarse_near)?;
        assert!(gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        let (denied, _, denied_ack) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert!(denied_ack.is_empty());
        assert_eq!(denied.iter().filter(|d| d.mesh == coarse).count(), 2);
        assert_eq!(
            readback(&mut renderer, &session, &denied)?,
            coarse_near_pixels
        );
        assert!(gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        let report = session.set_selected_lod_budget(used)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, Some(policy))?);
        let (returned, _, return_tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert_eq!(readback(&mut renderer, &session, &returned)?, near_pixels);
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &return_tickets)?;
        let report = session.set_selected_lod_budget(near_used)?;
        assert!(report.evicted.iter().any(|e| e.id == selected.mesh));
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        assert_eq!(
            session.world_loader().unwrap().resolver().used_bytes(),
            near_used
        );
        assert_eq!(renderer.resource_usage(), near_usage);
        println!(
            "actual eviction: same owned roots logical {near_used}→{far_used}, tracked mesh {}→{}, base asset and GPU handle absent; same-camera far pixels exact. Near dual-fit denied at {near_used} retains coarse exact, budget {used} admits base and exact near pixels, coarse evicted on pressure; canceled/stale/skipped/duplicate feedback checked",
            near_usage.mesh_bytes, far_usage.mesh_bytes
        );
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        assert_eq!(
            base_ref, 0,
            "selected-only policy must release previous base pin after accepted warm handoff"
        );
        Ok(())
    }

    #[test]
    fn selected_only_mandatory_graph_priority_and_independent_hard_base() -> EngineResult<()> {
        let fixture = fixture_variant(FixtureOptions {
            lod: true,
            active_global_second: true,
            active_global_b: true,
            active_shared_base_second: true,
            ..FixtureOptions::default()
        })?;
        let base = fixture.shared.1;
        let mut canonical = lod_loader(&fixture, 32 * 1024 * 1024)?;
        canonical.update(0.0, 6.0)?;
        let cold = canonical.resolver().used_bytes();
        let coarse = canonical
            .resolver()
            .bundle()
            .select_mesh(base.base, 16.0, &[16.0])?;
        canonical.set_visual_lod_supplements(&[(fixture.shared.0, coarse)])?;
        let dual = canonical.resolver().used_bytes();
        let mut active = lod_loader(&fixture, 32 * 1024 * 1024)?;
        active.update(2.0, 6.0)?;
        let active_budget = active.resolver().used_bytes();
        let budget = dual.max(active_budget);

        // Pending optional work may not block a feasible same-owner Active
        // promotion. An independent direct raw base is now a hard owner.
        let mut pending = lod_loader(&fixture, budget)?;
        pending.enable_selected_visual_lods(&[(fixture.shared.0, coarse)])?;
        pending.update(0.0, 6.0)?;
        let desired = BTreeSet::from([base.base]);
        assert!(!pending.request_selected_visual_lods(&desired)?.1);
        let ticket = pending.selected_visual_lod(base.base).unwrap().1.unwrap();
        // A different loader configured with the exact same pack, epoch and
        // candidate cannot acknowledge this loader's submission ticket.
        let mut foreign = lod_loader(&fixture, budget)?;
        foreign.enable_selected_visual_lods(&[(fixture.shared.0, coarse)])?;
        foreign.update(0.0, 6.0)?;
        assert!(!foreign.request_selected_visual_lods(&desired)?.1);
        let foreign_ticket = foreign.selected_visual_lod(base.base).unwrap().1.unwrap();
        assert_eq!(foreign_ticket.mesh(), ticket.mesh());
        assert_ne!(foreign_ticket, ticket);
        assert_eq!(
            pending.acknowledge_selected_visual_lods(&[foreign_ticket])?,
            ResolverReport::default()
        );
        assert_eq!(
            pending.selected_visual_lod(base.base).unwrap().1,
            Some(ticket)
        );
        assert_eq!(pending.resolver().ref_count(base.base), 1);
        assert_eq!(pending.resolver().ref_count(coarse.mesh), 1);
        pending.update(2.0, 6.0)?;
        assert_eq!(pending.resolver().ref_count(base.base), 2);
        assert_eq!(pending.resolver().ref_count(coarse.mesh), 0);
        assert_eq!(pending.resolver().ref_count(fixture.shared.0), 2);
        assert_eq!(pending.selected_visual_lod(base.base), Some((base, None)));
        pending.acknowledge_selected_visual_lods(&[ticket])?;
        assert_eq!(pending.resolver().ref_count(base.base), 2);
        assert!(!pending.request_selected_visual_lods(&desired)?.1);
        assert_eq!(pending.selected_visual_lod(base.base), Some((base, None)));

        // Genuine hard budget failure cannot release a pending pin, change
        // ticket generation, mutate bytes or publish new chunk states.
        let mut failed = lod_loader(&fixture, dual)?;
        failed.enable_selected_visual_lods(&[(fixture.shared.0, coarse)])?;
        failed.update(0.0, 6.0)?;
        assert!(!failed.request_selected_visual_lods(&desired)?.1);
        let previous_selection = failed.selected_visual_lod(base.base);
        let previous_ids = failed.resolver().resident_ids().collect::<Vec<_>>();
        let previous_states = failed.resident_chunks().collect::<Vec<_>>();
        let previous_used = failed.resolver().used_bytes();
        assert!(matches!(
            failed.update(160.0, 6.0),
            Err(EngineError::OutOfCapacity(_))
        ));
        assert_eq!(
            failed.resolver().resident_ids().collect::<Vec<_>>(),
            previous_ids
        );
        assert_eq!(
            failed.resident_chunks().collect::<Vec<_>>(),
            previous_states
        );
        assert_eq!(failed.resolver().used_bytes(), previous_used);
        assert_eq!(failed.selected_visual_lod(base.base), previous_selection);
        assert_eq!(failed.resolver().ref_count(coarse.mesh), 1);
        assert_eq!(failed.resolver().ref_count(base.base), 1);

        // Actual warm GPU-selected coarse after explicit memory pressure.
        let cfg = ProjectRunConfig {
            stream_budget_bytes: budget,
            camera_position: [0.0, 2.5, 6.0],
            ..ProjectRunConfig::default()
        };
        let mut session = LiveProjectSession::open_pak_file_selected_lods(&fixture.path, &cfg)?;
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        let policy = Some(StaticLodDistance::new(16.0)?);
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([0.0, 30.0, 6.0], DVec3::new(0.0, 0.5, 0.0));
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, policy)?);
        let (draws, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        readback(&mut renderer, &session, &draws)?;
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
        let report = session.set_selected_lod_budget(cold)?;
        assert!(report.evicted.iter().any(|e| e.id == base.base));
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        assert!(gpu.pak_cache.static_draw(base, Mat4::IDENTITY, 0).is_none());
        let report = session.set_selected_lod_budget(budget)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        // Full XYZ still desires coarse, but the same root now has a distinct
        // hard raw base owner. Force base and drop coarse atomically to fit.
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([2.0, 30.0, 6.0], DVec3::new(2.0, 0.5, 0.0));
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, Some(&report), policy)?);
        let resolver = session.world_loader().unwrap().resolver();
        assert_eq!(resolver.ref_count(base.base), 2);
        assert_eq!(resolver.ref_count(coarse.mesh), 0);
        assert_eq!(resolver.ref_count(fixture.shared.0), 2);
        let ready_base = gpu
            .pak_cache
            .static_draw(base, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (draws, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert!(tickets.is_empty());
        assert_eq!(draws.iter().filter(|d| d.mesh == ready_base).count(), 2);
        readback(&mut renderer, &session, &draws)?;
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([0.0, 30.0, 6.0], DVec3::new(0.0, 0.5, 0.0));
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, Some(&report), policy)?);
        let (draws, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        readback(&mut renderer, &session, &draws)?;
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(base.base),
            0
        );
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());

        // Independent direct raw visual root, not an active-only dependency,
        // also prevents substituting that base while the other root is visible.
        let direct = fixture_variant(FixtureOptions {
            lod: true,
            direct_shared_base_second: true,
            ..FixtureOptions::default()
        })?;
        let mut loader = lod_loader(&direct, 32 * 1024 * 1024)?;
        let coarse = loader
            .resolver()
            .bundle()
            .select_mesh(direct.shared.1.base, 16.0, &[16.0])?;
        loader.enable_selected_visual_lods(&[(direct.shared.0, coarse)])?;
        loader.update(0.0, 6.0)?;
        assert_eq!(loader.resolver().ref_count(direct.shared.1.base), 2);
        assert!(
            !loader
                .request_selected_visual_lods(&BTreeSet::from([direct.shared.1.base]))?
                .1
        );
        assert_eq!(loader.resolver().ref_count(coarse.mesh), 0);
        println!(
            "selected mandatory cold={cold} dual={dual} active mandatory={active_budget} budget={budget}: pending cancellation + stale ack, real hard failure preserves states/pins/bytes={previous_used}; warm coarse evicted old base then same-root active raw base acquired and coarse released, both owners2/base draw2; hard departure permits coarse again; independent direct raw visual base preserved"
        );
        Ok(())
    }

    // Real typed pack with two distinct eligible bases inside one explicit
    // authored root. Existing scene/mesh/material codecs are unchanged.
    fn combined_selected_fixture() -> EngineResult<Fixture> {
        let original = fixture_variant(FixtureOptions {
            lod: true,
            lod_a: true,
            ..FixtureOptions::default()
        })?;
        let reader = pp_assets::PakReader::open_file(&original.path)?;
        let mut placed =
            pp_assets::decode_scene_bindings_with_transforms(reader.read_bytes(original.a.0)?)?;
        let shared = pp_assets::decode_scene_bindings_with_transforms(
            reader.read_bytes(original.shared.0)?,
        )?;
        let mut transforms = placed.node_world_transforms.take().unwrap();
        let offset = placed
            .bindings
            .nodes
            .iter()
            .map(|n| n.node_index)
            .max()
            .unwrap()
            + 1;
        placed.bindings.meshes.extend(shared.bindings.meshes);
        placed
            .bindings
            .nodes
            .extend(shared.bindings.nodes.into_iter().map(|mut node| {
                node.node_index += offset;
                node
            }));
        transforms.extend(
            shared
                .node_world_transforms
                .unwrap()
                .into_iter()
                .map(|(index, mat)| (index + offset, mat)),
        );
        let world_id = AssetId::from_path("world/main.ppworld");
        let mut world: BakedWorld = serde_json::from_slice(reader.read_bytes(world_id)?)
            .map_err(|e| EngineError::Internal(e.to_string()))?;
        for chunk in &mut world.chunks {
            chunk.visual_assets.retain(|id| *id != original.a.0);
        }
        let mut writer = PakWriter::new();
        for entry in reader.list_entries() {
            if [original.a.0, original.shared.0, world_id].contains(&entry.id) {
                continue;
            }
            writer.add_entry(
                entry.id,
                entry.kind,
                &entry.name,
                reader.read_bytes(entry.id)?.to_vec(),
            )?;
        }
        writer.add_entry(
            original.shared.0,
            AssetKind::Scene,
            "scenes/shared.ppbindings",
            encode_scene_bindings_with_transforms(&placed.bindings, &transforms)?,
        )?;
        writer.add_entry(
            world_id,
            AssetKind::Raw,
            "world/main.ppworld",
            serde_json::to_vec(&world).map_err(|e| EngineError::Internal(e.to_string()))?,
        )?;
        let path = original.path.with_extension("combined.pppak");
        std::fs::write(&path, writer.finish()?).map_err(|e| EngineError::Io(e.to_string()))?;
        Ok(Fixture {
            path,
            a: (original.shared.0, original.a.1),
            b: original.b,
            shared: original.shared,
        })
    }

    #[test]
    fn selected_only_complete_root_pending_and_public_native_screenshot() -> EngineResult<()> {
        let fixture = combined_selected_fixture()?;
        let cfg = ProjectRunConfig::default();
        let distance = StaticLodDistance::new(16.0)?;
        let policy = Some(distance);
        let far =
            crate::OrbitCamera::from_eye_and_target([0.0, 30.0, 6.0], DVec3::new(0.0, 0.5, 0.0));

        // Deliberately hydrate only one actual base + pending pair. The
        // second base has no GPU mapping; the root's already prepared first
        // node and ticket must both be discarded, even on successful readback.
        let mut cold = LiveProjectSession::open_pak_file_selected_lods(&fixture.path, &cfg)?;
        cold.step_fixed_tick()?;
        *cold.camera_mut() = far;
        assert!(!cold.update_static_lod(policy)?.budget_denied);
        let (current, pending) = cold.selected_only_lod(fixture.a.1.base).unwrap();
        let target = pending.unwrap().mesh();
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &cold)?;
        let resolver = cold.world_loader().unwrap().resolver();
        let mut ids = resolver.bundle().mesh_dependencies(current)?;
        ids.extend(resolver.bundle().mesh_dependencies(target)?);
        ids.sort_unstable();
        ids.dedup();
        gpu.pak_cache.sync(
            &mut renderer,
            resolver,
            &ResolverReport {
                loaded: ids,
                ..ResolverReport::default()
            },
        )?;
        assert!(
            gpu.pak_cache
                .static_draw(current, Mat4::IDENTITY, 0)
                .is_some()
        );
        assert!(
            gpu.pak_cache
                .static_draw(target, Mat4::IDENTITY, 0)
                .is_some()
        );
        assert!(
            gpu.pak_cache
                .static_draw(fixture.shared.1, Mat4::IDENTITY, 0)
                .is_none()
        );
        let (incomplete, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &cold, false)?;
        assert_eq!(incomplete.len(), 2); // ground and global eager only
        assert!(tickets.is_empty());
        readback(&mut renderer, &cold, &incomplete)?;
        gpu.accept_selected_submission(&mut renderer, &mut cold, true, &tickets)?;
        assert_eq!(
            cold.world_loader()
                .unwrap()
                .resolver()
                .ref_count(current.mesh),
            1
        );
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());

        // Warm full root, actual 1-byte upload scheduling budget: first
        // optional upload can switch only its own complete base instances.
        let mut session = LiveProjectSession::open_pak_file_selected_lods(&fixture.path, &cfg)?;
        let near = *session.camera();
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.pak_cache = GpuPakCache::with_upload_limit(1);
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        for _ in 0..32 {
            if gpu.pak_cache.deferred_count() == 0 {
                break;
            }
            gpu.sync_streamed(&mut renderer, &session, None)?;
        }
        assert_eq!(gpu.pak_cache.deferred_count(), 0);
        let (base_draws, _, _) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert_eq!(base_draws.len(), 5);
        let base_pixels = readback(&mut renderer, &session, &base_draws)?;
        *session.camera_mut() = far;
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, policy)?);
        assert!(gpu.pak_cache.deferred_count() > 0);
        let (pending_draws, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert_eq!(pending_draws.len(), 5);
        assert!((1..=2).contains(&tickets.len()));
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(fixture.a.1.base),
            1
        );
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(fixture.shared.1.base),
            1
        );
        readback(&mut renderer, &session, &pending_draws)?;
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
        for _ in 0..16 {
            if gpu.pak_cache.deferred_count() == 0 {
                break;
            }
            assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, policy)?);
        }
        let (settled, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert_eq!(settled.len(), 5);
        readback(&mut renderer, &session, &settled)?;
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(fixture.a.1.base),
            0
        );
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(fixture.shared.1.base),
            0
        );
        *session.camera_mut() = near;
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, policy)?);
        let (returned, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert_eq!(readback(&mut renderer, &session, &returned)?, base_pixels);
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());

        let png = fixture.path.with_extension("selected-screenshot.png");
        let far_cfg = ProjectRunConfig {
            camera_position: [0.0, 30.0, 6.0],
            ..cfg
        };
        let receipt = render_project_screenshot_selected_lods(
            &fixture.path,
            &far_cfg,
            WindowMode::Play,
            &png,
            320,
            180,
            distance,
        )?;
        assert_eq!(receipt.render.draw_calls, 5);
        assert_eq!(receipt.coarse_draw_items, 3);
        assert_eq!(receipt.coarse_submitted_triangles, 3);
        assert_eq!(receipt.render.gpu_leaks_bytes, 0);
        assert!(png.is_file());
        std::fs::remove_file(png).map_err(|e| EngineError::Io(e.to_string()))?;
        println!(
            "selected complete-root: incomplete root contributes no draws/tickets despite ready first pending mesh and successful readback, bounded pending actual draws5 and both base refs1 until accepted, settled refs0 and exact near return; public native selected screenshot draws5/coarse3/tri3/leaks0"
        );
        Ok(())
    }

    #[test]
    fn selected_only_region_shared_owners_and_multilevel_fallback() -> EngineResult<()> {
        let fixture = fixture_variant(FixtureOptions {
            lod: true,
            direct_base_b: true,
            ..FixtureOptions::default()
        })?;
        let cfg = ProjectRunConfig::default();
        let policy = Some(StaticLodDistance::new(16.0)?);
        let base = fixture.shared.1;
        let mut session = LiveProjectSession::open_pak_file_selected_lods(&fixture.path, &cfg)?;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        let near_used = session.world_loader().unwrap().resolver().used_bytes();
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([0.0, 30.0, 6.0], DVec3::new(0.0, 0.5, 0.0));
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, None, policy)?);
        let (draws, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        readback(&mut renderer, &session, &draws)?;
        gpu.accept_selected_submission(&mut renderer, &mut session, true, &tickets)?;
        let coarse = session.selected_only_lod(base.base).unwrap().0;
        assert_eq!(coarse.level, 1);
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(fixture.shared.0),
            2
        );
        let report = session.set_selected_lod_budget(near_used)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        assert!(gpu.pak_cache.static_draw(base, Mat4::IDENTITY, 0).is_none());
        let report = session.set_selected_lod_budget(cfg.stream_budget_bytes)?;
        gpu.sync_streamed(&mut renderer, &session, Some(&report))?;
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([85.0, 2.0, 6.0], DVec3::new(85.0, 0.0, 0.0));
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, Some(&report), policy)?);
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(fixture.shared.0),
            1
        );
        assert_eq!(session.selected_only_lod(base.base), Some((coarse, None)));
        let coarse_handle = gpu
            .pak_cache
            .static_draw(coarse, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (one_owner, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert!(tickets.is_empty());
        assert_eq!(
            one_owner
                .iter()
                .filter(|draw| draw.mesh == coarse_handle)
                .count(),
            2
        );
        readback(&mut renderer, &session, &one_owner)?;
        // The last shared binding owner unloads. The distant chunk owns a raw
        // base asset independently, not a draw instance of the departed root.
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([160.0, 2.0, 6.0], DVec3::new(160.0, 0.0, 0.0));
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, Some(&report), policy)?);
        let loader = session.world_loader().unwrap();
        assert_eq!(loader.resolver().ref_count(fixture.shared.0), 0);
        assert_eq!(loader.resolver().ref_count(coarse.mesh), 0);
        assert_eq!(loader.resolver().ref_count(base.base), 1);
        assert!(session.selected_only_lod(base.base).is_none());
        let base_handle = gpu
            .pak_cache
            .static_draw(base, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (last, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert!(tickets.is_empty());
        assert!(
            !last
                .iter()
                .any(|d| d.mesh == coarse_handle || d.mesh == base_handle)
        );
        readback(&mut renderer, &session, &last)?;
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());

        // A two-lower-level chain is intentionally ineligible for the one-
        // threshold selected-only policy. Actual native draw remains base.
        let multi = fixture_variant(FixtureOptions {
            multi_lod: true,
            ..FixtureOptions::default()
        })?;
        let mut session = LiveProjectSession::open_pak_file_selected_lods(&multi.path, &cfg)?;
        let report = session.step_fixed_tick()?.resolver_report.unwrap();
        *session.camera_mut() =
            crate::OrbitCamera::from_eye_and_target([0.0, 30.0, 6.0], DVec3::new(0.0, 0.5, 0.0));
        let mut renderer = GpuSceneRenderer::new_headless(320, 180)?;
        let mut gpu = GpuProjectScene::new(&mut renderer, &session)?;
        assert!(!gpu.sync_streamed_with_lod(&mut renderer, &mut session, Some(&report), policy)?);
        assert!(session.selected_only_lod(multi.shared.1.base).is_none());
        let base_handle = gpu
            .pak_cache
            .static_draw(multi.shared.1, Mat4::IDENTITY, 0)
            .unwrap()
            .mesh;
        let (draws, _, tickets) =
            gpu.build_draws_with_selected_ack(&mut renderer, &session, false)?;
        assert!(tickets.is_empty());
        assert_eq!(draws.iter().filter(|d| d.mesh == base_handle).count(), 2);
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .resolver()
                .ref_count(multi.shared.1.base),
            2
        );
        readback(&mut renderer, &session, &draws)?;
        assert_eq!(gpu.release(&mut renderer)?, GpuResourceUsage::default());
        println!(
            "selected actual shared raw owner2→1→0, coarse node count2→2→0 across camera region transitions, previously evicted base not required; last raw base hard ref1 but not drawn. Actual multilevel fallback base2 and no selected ticket, leaks0."
        );
        Ok(())
    }
}
