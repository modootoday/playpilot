//! Frame-steppable live project session driving arbitrary PlayPilot projects
//! and `.pppak` bundles across ECS, physics/raycasts, chunk streaming, cooked
//! scenes, audio cue emission, sandboxed Luau scripting, and Studio editing.
//!
//! This module has zero GPU or windowing dependencies so default headless test
//! runs verify every session, ray-picking, transform, undo/redo, persistence,
//! hot-reload, and streaming invariant directly.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::active_terrain::ActiveTerrainColliders;
use pp_assets::{
    AssetId, AssetKind, CookedAsset, NodeWorldTransform, PakReader, PakSceneBundle, ResolverReport,
    SelectedMesh, decode_scene_bindings_with_transforms, validate_node_world_transform,
};
use pp_base::{DQuat, DVec3, EngineError, EngineResult, Vec3, WorldTransform, to_camera_relative};
use pp_ecs::{EntityId, GlobalTransform, LocalTransform, Parent, World, propagate_transforms};
use pp_physics::{
    BodyHandle, BodyKind, BuiltinPhysicsWorld, ColliderShapeDesc, FIXED_STEP_DT, PhysicsBackend,
    PhysicsBodyDesc, to_raw_handle,
};
use pp_render::CookedScene;
use pp_script::{
    BudgetKind, CameraCommand, LuauRuntime, ScriptBudget, ScriptCameraState, ScriptHealth,
    ScriptId, ScriptRaycastHandler, ScriptRaycastHit,
};
use pp_world::{BakedWorld, BakedWorldLoader, baked_world::SelectedLodTicket};

use crate::project::{StudioProject, validate_project_relative_path};
use crate::runtime::ProjectRunConfig;
use crate::scene::{SceneBlueprint, SceneEntityEntry};
use crate::studio::{AiStudioCommand, StudioLightingSpec, StudioMaterialSpec};

const MIN_ORBIT_DISTANCE: f64 = 1.5;
const MAX_ORBIT_DISTANCE: f64 = 500.0;
const MIN_PITCH_RAD: f64 = -1.45;
const MAX_PITCH_RAD: f64 = 1.45;
const DEFAULT_FOV_DEG: f32 = 55.0;
const DEFAULT_NEAR: f32 = 0.1;
const DEFAULT_FAR: f32 = 1000.0;

fn has_extension_ci(name: &str, expected: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case(expected))
}

/// Double-precision orbit camera supporting camera-relative rendering and ray picking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitCamera {
    /// World-space pivot point (`f64`).
    pub target: DVec3,
    /// Horizontal orbit angle in radians around `+Y`.
    pub yaw_rad: f64,
    /// Vertical orbit elevation angle in radians (`[-1.45, 1.45]`).
    pub pitch_rad: f64,
    /// Distance from `target` to eye in meters (`[1.5, 500.0]`).
    pub distance: f64,
    /// Vertical field of view in degrees.
    pub fov_deg: f32,
    /// Near clip plane distance in meters.
    pub near: f32,
    /// Far clip plane distance in meters.
    pub far: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self::from_eye_and_target([0.0, 2.5, 7.0], DVec3::new(0.0, 0.5, 0.0))
    }
}

impl OrbitCamera {
    /// Constructs an orbit camera looking from `eye` toward `target`.
    pub fn from_eye_and_target(eye: [f64; 3], target: DVec3) -> Self {
        let eye_vec = DVec3::new(eye[0], eye[1], eye[2]);
        let offset = eye_vec - target;
        let distance = offset
            .length()
            .clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
        let dir = if offset.length_squared() > 1e-12 {
            offset / offset.length()
        } else {
            DVec3::new(0.0, 0.35, 1.0).normalize()
        };
        let pitch_rad = dir
            .y
            .clamp(-1.0, 1.0)
            .asin()
            .clamp(MIN_PITCH_RAD, MAX_PITCH_RAD);
        let yaw_rad = dir.x.atan2(dir.z);
        Self {
            target,
            yaw_rad,
            pitch_rad,
            distance,
            fov_deg: DEFAULT_FOV_DEG,
            near: DEFAULT_NEAR,
            far: DEFAULT_FAR,
        }
    }

    /// World-space eye position derived from `(target, yaw_rad, pitch_rad, distance)`.
    pub fn eye_position(&self) -> DVec3 {
        let cp = self.pitch_rad.cos();
        let sp = self.pitch_rad.sin();
        let offset =
            DVec3::new(self.yaw_rad.sin() * cp, sp, self.yaw_rad.cos() * cp) * self.distance;
        self.target + offset
    }

    /// Unit forward direction from eye toward target (`f32`).
    pub fn forward(&self) -> Vec3 {
        let delta = self.target - self.eye_position();
        if delta.length_squared() > 1e-12 {
            delta.normalize().as_vec3()
        } else {
            Vec3::NEG_Z
        }
    }

    /// Unit camera-right vector projected orthogonal to world up (`f32`).
    pub fn right(&self) -> Vec3 {
        let fwd = self.forward();
        let cross = fwd.cross(Vec3::Y);
        if cross.length_squared() > 1e-8 {
            cross.normalize()
        } else {
            Vec3::X
        }
    }

    /// Unit camera-up vector orthogonal to forward and right (`f32`).
    pub fn up(&self) -> Vec3 {
        let r = self.right();
        let f = self.forward();
        let u = r.cross(f);
        if u.length_squared() > 1e-8 {
            u.normalize()
        } else {
            Vec3::Y
        }
    }

    /// Rotates yaw and clamped pitch angles in radians.
    pub fn orbit(&mut self, dyaw_rad: f64, dpitch_rad: f64) {
        if dyaw_rad.is_finite() {
            self.yaw_rad += dyaw_rad;
        }
        if dpitch_rad.is_finite() {
            self.pitch_rad = (self.pitch_rad + dpitch_rad).clamp(MIN_PITCH_RAD, MAX_PITCH_RAD);
        }
    }

    /// Scales orbit distance by `factor`, clamped to `[1.5, 500.0]`.
    pub fn zoom(&mut self, factor: f64) {
        if factor.is_finite() && factor > 0.0 {
            self.distance = (self.distance * factor).clamp(MIN_ORBIT_DISTANCE, MAX_ORBIT_DISTANCE);
        }
    }

    /// Pans the orbit target along local horizontal right, horizontal forward, and world up.
    pub fn pan_local(&mut self, right: f64, forward: f64, up: f64) {
        let r = self.right();
        let f = self.forward();
        let horiz_fwd = {
            let v = DVec3::new(f64::from(f.x), 0.0, f64::from(f.z));
            if v.length_squared() > 1e-8 {
                v.normalize()
            } else {
                DVec3::NEG_Z
            }
        };
        let horiz_right = DVec3::new(f64::from(r.x), 0.0, f64::from(r.z));
        let delta = horiz_right * right + horiz_fwd * forward + DVec3::Y * up;
        if delta.is_finite() {
            self.target += delta;
        }
    }

    /// Returns a world-space ray `(origin, unit_direction)` for normalized device coordinates
    /// `ndc_x` (`-1..=1` left-to-right) and `ndc_y` (`-1..=1` bottom-to-top).
    pub fn ray_from_ndc(&self, ndc_x: f32, ndc_y: f32, aspect: f32) -> (DVec3, DVec3) {
        let safe_aspect = if aspect.is_finite() && aspect > 1e-4 {
            aspect
        } else {
            16.0 / 9.0
        };
        let half_tan = (self.fov_deg.clamp(10.0, 120.0).to_radians() * 0.5).tan();
        let fwd = self.forward();
        let r = self.right();
        let u = self.up();
        let dir_f32 = fwd + r * (ndc_x * safe_aspect * half_tan) + u * (ndc_y * half_tan);
        let dir = DVec3::new(
            f64::from(dir_f32.x),
            f64::from(dir_f32.y),
            f64::from(dir_f32.z),
        );
        let unit = if dir.length_squared() > 1e-12 {
            dir.normalize()
        } else {
            DVec3::NEG_Z
        };
        (self.eye_position(), unit)
    }

    /// Converts an absolute `f64` world position into camera-relative `f32` coordinates.
    pub fn to_relative(&self, world_pos: DVec3) -> Vec3 {
        to_camera_relative(world_pos, self.eye_position())
    }
}

/// Game-agnostic audio cue emitted by Luau scripts during a live tick.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveAudioCue {
    /// Logical audio cue identifier.
    pub cue_id: String,
    /// Linear playback gain multiplier.
    pub gain: f32,
    /// Playback pitch multiplier.
    pub pitch: f32,
    /// Optional world-space emitter position for 3D attenuation and panning.
    pub position: Option<[f64; 3]>,
}

/// Per-tick runtime summary emitted by [`LiveProjectSession::step_fixed_tick`].
#[derive(Debug)]
pub struct LiveTickOutput {
    /// Total fixed ticks executed so far.
    pub ticks_executed: u64,
    /// Audio cues drained during this tick.
    pub audio_cues: Vec<LiveAudioCue>,
    /// Number of animation triggers emitted during this tick.
    pub anim_triggers: usize,
    /// Streaming resolver report emitted if `.ppworld` updated on this tick.
    pub resolver_report: Option<ResolverReport>,
    /// Number of currently resident `.ppworld` chunks.
    pub world_chunks_loaded: usize,
    /// Number of currently resident streamed assets.
    pub streamed_assets_resident: usize,
    /// Count of scripts in `Active` health.
    pub active_scripts: usize,
    /// Count of scripts in `Quarantined` health.
    pub quarantined_scripts: usize,
}

/// Lighting and post-processing controls synchronized between Studio UI and GPU renderer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveLightingState {
    /// Directional sun elevation angle in degrees.
    pub sun_elevation_deg: f32,
    /// Directional sun azimuth angle in degrees.
    pub sun_azimuth_deg: f32,
    /// Exponential atmospheric fog density.
    pub fog_density: f32,
    /// Additive bloom strength.
    pub bloom_intensity: f32,
    /// Camera exposure scalar.
    pub exposure: f32,
    /// Enables half-res SSAO.
    pub enable_ssao: bool,
    /// Enables volumetric crepuscular god-rays.
    pub enable_god_rays: bool,
    /// Enables tangent-space and triplanar normal mapping.
    pub enable_normal_maps: bool,
    /// SSAO contact darkening strength.
    pub ssao_strength: f32,
    /// God-ray additive scatter intensity.
    pub god_ray_intensity: f32,
}

impl Default for LiveLightingState {
    fn default() -> Self {
        Self {
            sun_elevation_deg: 28.0,
            sun_azimuth_deg: 38.0,
            fog_density: 0.004,
            bloom_intensity: 0.28,
            exposure: 1.0,
            enable_ssao: true,
            enable_god_rays: true,
            enable_normal_maps: true,
            ssao_strength: 0.72,
            god_ray_intensity: 0.36,
        }
    }
}

impl LiveLightingState {
    /// Populates sun angles, fog density, and exposure from a [`StudioLightingSpec`].
    pub fn apply_spec(&mut self, spec: &StudioLightingSpec) {
        let dir = Vec3::new(
            -spec.sun_direction[0],
            -spec.sun_direction[1],
            -spec.sun_direction[2],
        );
        if dir.is_finite() && dir.length_squared() > 1e-6 {
            let n = dir.normalize();
            self.sun_elevation_deg = n.y.clamp(-1.0, 1.0).asin().to_degrees().clamp(2.0, 88.0);
            self.sun_azimuth_deg = n.x.atan2(n.z).to_degrees();
        }
        if spec.fog_density.is_finite() && spec.fog_density >= 0.0 {
            self.fog_density = spec.fog_density;
        }
        if spec.exposure.is_finite() && spec.exposure > 0.0 {
            self.exposure = spec.exposure;
        }
    }

    /// Computes unit vector pointing toward the directional sun.
    pub fn sun_direction(&self) -> Vec3 {
        let el = self.sun_elevation_deg.clamp(2.0, 88.0).to_radians();
        let az = self.sun_azimuth_deg.to_radians();
        let ce = el.cos();
        Vec3::new(az.sin() * ce, el.sin(), az.cos() * ce).normalize()
    }
}

enum SessionBacking {
    Project(Box<StudioProject>),
    Pak {
        blueprint: SceneBlueprint,
        source_path: PathBuf,
    },
}

/// Explicit caller-supplied distance policy for managed rigid roots with
/// exactly one additional authored mesh level. The existing default is base
/// LOD0. At equality the coarse level is selected (no hysteresis).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaticLodDistance(f64);

impl StaticLodDistance {
    pub fn new(meters: f64) -> EngineResult<Self> {
        if !meters.is_finite() || meters <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "LOD distance must be positive and finite".into(),
            ));
        }
        Ok(Self(meters))
    }
}

/// Outcome of the optional supplemental residency decision. A denied
/// acquisition retains mandatory base ownership and previous optional pins.
#[derive(Debug, Default)]
pub struct StaticLodUpdate {
    pub report: Option<ResolverReport>,
    pub budget_denied: bool,
}

// Distance to the transformed authored bounding sphere. sqrt(||A||1 ||A||inf)
// bounds the greatest stretch of the linear matrix, including shear. Invalid
// or unrepresentable arithmetic is a finest-level fallback, not a cull.
fn authored_bound_distance(
    camera: DVec3,
    matrix: &NodeWorldTransform,
    center: [f32; 3],
    radius: f32,
) -> Option<f64> {
    let center = center.map(f64::from);
    let world = DVec3::new(
        matrix[0] * center[0] + matrix[4] * center[1] + matrix[8] * center[2] + matrix[12],
        matrix[1] * center[0] + matrix[5] * center[1] + matrix[9] * center[2] + matrix[13],
        matrix[2] * center[0] + matrix[6] * center[1] + matrix[10] * center[2] + matrix[14],
    );
    let one = (0..3)
        .map(|column| {
            (0..3)
                .map(|row| matrix[column * 4 + row].abs())
                .sum::<f64>()
        })
        .fold(0.0, f64::max);
    let infinity = (0..3)
        .map(|row| {
            (0..3)
                .map(|column| matrix[column * 4 + row].abs())
                .sum::<f64>()
        })
        .fold(0.0, f64::max);
    // Split the square roots to avoid overflow/underflow solely in the
    // intermediate product when the resulting stretch is representable.
    let reach = f64::from(radius) * one.sqrt() * infinity.sqrt();
    let distance = (world - camera).length();
    if !world.is_finite()
        || !camera.is_finite()
        || !reach.is_finite()
        || reach < 0.0
        || !distance.is_finite()
    {
        return None;
    }
    Some((distance - reach).max(0.0))
}

/// One cooked table in the original pack scene order. An eager index refers
/// to [LiveProjectSession::cooked_scenes]; a streamed root to
/// [LiveProjectSession::streamed_static_scene].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveCookedDrawSource {
    Eager(usize),
    StreamedStatic(AssetId),
}

/// Interactive, frame-steppable session powering both `playpilot run` (headless/windowed)
/// and standalone `playpilot edit <project_dir>`.
pub struct LiveProjectSession {
    project_id: String,
    source_kind: &'static str,
    backing: SessionBacking,
    world: World,
    physics: Arc<Mutex<BuiltinPhysicsWorld>>,
    body_to_entity: Arc<Mutex<BTreeMap<(u32, u32), u64>>>,
    id_map: BTreeMap<u64, EntityId>,
    entity_to_body: Vec<(EntityId, BodyHandle)>,
    raycasts_served: Arc<AtomicU64>,
    luau: LuauRuntime,
    script_ids: Vec<ScriptId>,
    world_flags: BTreeMap<String, bool>,
    cooked_scenes: Vec<CookedScene>,
    streamed_static_scenes: BTreeMap<AssetId, Vec<(SelectedMesh, NodeWorldTransform)>>,
    cooked_draw_order: Vec<LiveCookedDrawSource>,
    static_lod_selection: BTreeMap<AssetId, SelectedMesh>,
    selected_lod_bounds: BTreeMap<AssetId, ([f32; 3], f32)>,
    last_lod_view: Option<(DVec3, Option<StaticLodDistance>)>,
    last_lod_attempt: Option<(BTreeSet<AssetId>, bool)>,
    world_loader: Option<BakedWorldLoader>,
    last_stream_xz: Option<[f64; 2]>,
    active_terrain: ActiveTerrainColliders,
    camera: OrbitCamera,
    lighting: LiveLightingState,
    materials: BTreeMap<u64, StudioMaterialSpec>,
    selected_entity_id: Option<u64>,
    ticks_executed: u64,
    script_reloads: u32,
}

impl Drop for LiveProjectSession {
    fn drop(&mut self) {
        // Release raycast closure borrows cleanly before dropping physics/world state.
        self.luau.set_raycast_handler(None);
        // Drop cannot return an error; report any invariant fault rather than
        // silently claiming explicit collider teardown. Backend storage is
        // still owned by this session and is dropped afterwards.
        match self.physics.lock() {
            Ok(mut physics) => {
                if let Err(error) = self.active_terrain.clear(&mut *physics) {
                    eprintln!("active terrain teardown failed: {error}");
                }
            }
            Err(_) => eprintln!("active terrain teardown: physics mutex poisoned"),
        }
    }
}

impl LiveProjectSession {
    /// Opens a path automatically dispatching between a `StudioProject` directory and `.pppak`.
    pub fn open_path(path: impl AsRef<Path>, config: &ProjectRunConfig) -> EngineResult<Self> {
        let p = path.as_ref();
        if p.is_dir() {
            Self::open_project_dir(p, config)
        } else {
            Self::open_pak_file(p, config)
        }
    }

    /// Opens a mutable disk-backed [`StudioProject`] directory for live playback or editing.
    pub fn open_project_dir(
        root: impl AsRef<Path>,
        config: &ProjectRunConfig,
    ) -> EngineResult<Self> {
        config.validate()?;
        let project = StudioProject::open(root)?;
        let doc = project.session().document();

        let project_id = doc.manifest.project_id.clone();
        let blueprint = doc.blueprint.clone();
        let materials = doc.materials.clone();
        let mut lighting = LiveLightingState::default();
        lighting.apply_spec(&doc.lighting);

        let mut scripts: BTreeMap<String, String> = BTreeMap::new();
        for attachments in doc.scripts.values() {
            for attachment in attachments {
                if attachment.enabled {
                    scripts.insert(attachment.script_id.clone(), attachment.source.clone());
                }
            }
        }

        Self::build(
            project_id,
            "project_dir",
            SessionBacking::Project(Box::new(project)),
            &blueprint,
            &scripts,
            Vec::new(),
            BTreeMap::new(),
            Vec::new(),
            None,
            materials,
            lighting,
            config,
        )
    }

    /// Opens an immutable cooked `.pppak` bundle for live playback and streaming inspection.
    pub fn open_pak_file(
        pak_path: impl AsRef<Path>,
        config: &ProjectRunConfig,
    ) -> EngineResult<Self> {
        Self::open_pak_file_internal(pak_path.as_ref(), config, false)
    }

    /// Explicit opt-in to warm selected-only LOD ownership for a cooked
    /// world. Newly owned roots start at base; distance updates may request
    /// a smaller authored level while the current ready level remains pinned.
    pub fn open_pak_file_selected_lods(
        pak_path: impl AsRef<Path>,
        config: &ProjectRunConfig,
    ) -> EngineResult<Self> {
        Self::open_pak_file_internal(pak_path.as_ref(), config, true)
    }

    fn open_pak_file_internal(
        path_ref: &Path,
        config: &ProjectRunConfig,
        selected_only: bool,
    ) -> EngineResult<Self> {
        config.validate()?;
        let reader = PakReader::open_file(path_ref)?;

        let mut scene_bytes: Option<&[u8]> = None;
        let mut binding_ids: Vec<AssetId> = Vec::new();
        let mut world_id: Option<AssetId> = None;
        let mut scripts: BTreeMap<String, String> = BTreeMap::new();

        for entry in reader.list_entries() {
            match entry.kind {
                AssetKind::Scene if has_extension_ci(&entry.name, "ppbindings") => {
                    binding_ids.push(entry.id);
                }
                AssetKind::Scene if scene_bytes.is_none() => {
                    scene_bytes = Some(reader.read_bytes(entry.id)?);
                }
                AssetKind::Raw
                    if world_id.is_none() && has_extension_ci(&entry.name, "ppworld") =>
                {
                    world_id = Some(entry.id);
                }
                AssetKind::Script => {
                    let bytes = reader.read_bytes(entry.id)?;
                    let src = std::str::from_utf8(bytes).map_err(|err| {
                        EngineError::CorruptData(format!(
                            "script asset {} is not valid UTF-8: {err}",
                            entry.id
                        ))
                    })?;
                    scripts.insert(entry.id.to_string(), src.to_owned());
                }
                _ => {}
            }
        }

        let blueprint = if let Some(scene_raw) = scene_bytes {
            let scene_str = std::str::from_utf8(scene_raw).map_err(|err| {
                EngineError::CorruptData(format!("scene blueprint is not valid UTF-8: {err}"))
            })?;
            SceneBlueprint::deserialize(scene_str)?
        } else if !binding_ids.is_empty() || world_id.is_some() {
            let fallback_name = path_ref
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("cooked_bundle");
            SceneBlueprint::new(fallback_name)
        } else {
            return Err(EngineError::NotFound(
                "pppak bundle contains no Scene blueprint entry".to_owned(),
            ));
        };

        let mut authored_visual_roots = BTreeSet::new();
        let mut world_loader = if let Some(id) = world_id {
            // The reader shares its immutable pack bytes; the temporary index
            // copy permits existing per-scene validation below.
            let bundle = PakSceneBundle::from_reader(reader.clone())?;
            let baked_world = BakedWorld::from_pack(&bundle, id)?;
            authored_visual_roots.extend(
                baked_world
                    .chunks
                    .iter()
                    .flat_map(|chunk| chunk.visual_assets.iter().copied()),
            );
            let cell_size = baked_world.cell_size;
            Some(BakedWorldLoader::new(
                baked_world,
                bundle,
                config.stream_budget_bytes,
                cell_size * 1.5,
                cell_size * 3.0,
                cell_size * 4.5,
            )?)
        } else {
            None
        };

        let mut cooked_scenes = Vec::with_capacity(binding_ids.len());
        let mut streamed_static_scenes = BTreeMap::new();
        let mut selected_lod_bounds = BTreeMap::new();
        let mut selected_candidates = Vec::new();
        let mut cooked_draw_order = Vec::with_capacity(binding_ids.len());
        for binding_id in binding_ids {
            // Keep existing typed scene validation, including all LODs and
            // texture encoding. A qualifying root discards this temporary
            // decode instead of retaining the scene or uploading it eagerly.
            let scene = CookedScene::from_pak(&reader, binding_id)?;
            let placed = decode_scene_bindings_with_transforms(reader.read_bytes(binding_id)?)?;
            for instance in placed.node_instances() {
                if let Some(matrix) = instance.world_transform {
                    validate_node_world_transform(matrix)?;
                }
            }
            if authored_visual_roots.contains(&binding_id)
                && placed.node_world_transforms.is_some()
                && placed.bindings.skeletons.is_empty()
                && placed.bindings.animations.is_empty()
                && placed
                    .bindings
                    .nodes
                    .iter()
                    .all(|node| node.skeleton.is_none())
                && scene
                    .parts
                    .iter()
                    .all(|part| part.rig.is_none() && part.levels.iter().all(|mesh| !mesh.skinned))
            {
                let mut instances = Vec::new();
                // Same mesh-major/node order as the existing rigid cooked
                // path. A mesh without an authored node contributes no draw.
                for binding in &placed.bindings.meshes {
                    let selected = SelectedMesh {
                        base: binding.mesh,
                        mesh: binding.mesh,
                        material: binding.material,
                        level: 0,
                    };
                    for node in placed
                        .node_instances()
                        .filter(|node| node.binding.meshes.contains(&binding.mesh))
                    {
                        if let Some(matrix) = node.world_transform {
                            instances.push((selected, *matrix));
                        }
                    }
                }
                if selected_only {
                    // Rigid CookedScene parts are in binding order, with exactly
                    // one part per mesh. Keep only the compact base sphere.
                    for (binding, part) in placed.bindings.meshes.iter().zip(&scene.parts) {
                        if let [base, coarse] = part.levels.as_slice()
                            && let [coarse_id] = binding.lods.as_slice()
                            && instances.iter().any(|(s, _)| s.base == binding.mesh)
                        {
                            // Actual static packed vertices + both index windings;
                            // empty buffers keep a minimum word.
                            let mesh_bytes = |mesh: &pp_assets::MeshAssetChunk| {
                                pp_render::static_mesh_buffer_bytes(
                                    mesh.vertices.len(),
                                    &mesh.indices,
                                )
                            };
                            if mesh_bytes(coarse) < mesh_bytes(base)
                                && reader
                                    .entry(*coarse_id)
                                    .zip(reader.entry(binding.mesh))
                                    .is_some_and(|(c, b)| c.len < b.len)
                            {
                                selected_candidates.push((
                                    binding_id,
                                    SelectedMesh {
                                        base: binding.mesh,
                                        mesh: *coarse_id,
                                        material: binding.material,
                                        level: 1,
                                    },
                                ));
                                selected_lod_bounds
                                    .insert(binding.mesh, (base.bounds_center, base.bounds_radius));
                            }
                        }
                    }
                }
                streamed_static_scenes.insert(binding_id, instances);
                cooked_draw_order.push(LiveCookedDrawSource::StreamedStatic(binding_id));
            } else {
                cooked_draw_order.push(LiveCookedDrawSource::Eager(cooked_scenes.len()));
                cooked_scenes.push(scene);
            }
        }

        if selected_only {
            let loader = world_loader.as_mut().ok_or_else(|| {
                EngineError::InvalidArgument("selected-only LOD requires a baked world".into())
            })?;
            loader.enable_selected_visual_lods(&selected_candidates)?;
        }
        let project_id = blueprint.name.clone();
        let mut session = Self::build(
            project_id,
            "pppak",
            SessionBacking::Pak {
                blueprint: blueprint.clone(),
                source_path: path_ref.to_path_buf(),
            },
            &blueprint,
            &scripts,
            cooked_scenes,
            streamed_static_scenes,
            cooked_draw_order,
            world_loader,
            BTreeMap::new(),
            LiveLightingState::default(),
            config,
        )?;
        session.selected_lod_bounds = selected_lod_bounds;
        Ok(session)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal constructor wires independent session subsystems without wrapping overhead"
    )]
    fn build(
        project_id: String,
        source_kind: &'static str,
        backing: SessionBacking,
        blueprint: &SceneBlueprint,
        scripts: &BTreeMap<String, String>,
        cooked_scenes: Vec<CookedScene>,
        streamed_static_scenes: BTreeMap<AssetId, Vec<(SelectedMesh, NodeWorldTransform)>>,
        cooked_draw_order: Vec<LiveCookedDrawSource>,
        world_loader: Option<BakedWorldLoader>,
        materials: BTreeMap<u64, StudioMaterialSpec>,
        lighting: LiveLightingState,
        config: &ProjectRunConfig,
    ) -> EngineResult<Self> {
        blueprint.validate()?;

        let (world, physics_inner, id_map, entity_to_body, body_to_entity_map) =
            rebuild_ecs_and_physics(blueprint)?;

        let physics = Arc::new(Mutex::new(physics_inner));
        let body_to_entity = Arc::new(Mutex::new(body_to_entity_map));
        let raycasts_served = Arc::new(AtomicU64::new(0));

        let mut luau = LuauRuntime::new(ScriptBudget::headless_ci())?;
        install_raycast_handler(&mut luau, &physics, &body_to_entity, &raycasts_served);

        let camera = OrbitCamera::from_eye_and_target(config.camera_position, DVec3::ZERO);
        luau.set_camera_state(ScriptCameraState {
            position: camera.eye_position(),
            forward: camera.forward(),
            fov_deg: camera.fov_deg,
        });

        let mut script_ids = Vec::with_capacity(scripts.len());
        for (name, source) in scripts {
            let id = ScriptId::new(name.clone());
            luau.load_script(id.clone(), source)?;
            if let Err(err) = luau.call_hook(&id, "on_init", &[], BudgetKind::Init)
                && !matches!(err, EngineError::NotFound(_))
            {
                return Err(err);
            }
            script_ids.push(id);
        }

        let selected_entity_id = blueprint.entities.first().map(|e| e.id);

        Ok(Self {
            project_id,
            source_kind,
            backing,
            world,
            physics,
            body_to_entity,
            id_map,
            entity_to_body,
            raycasts_served,
            luau,
            script_ids,
            world_flags: BTreeMap::new(),
            cooked_scenes,
            streamed_static_scenes,
            cooked_draw_order,
            static_lod_selection: BTreeMap::new(),
            selected_lod_bounds: BTreeMap::new(),
            last_lod_view: None,
            last_lod_attempt: None,
            world_loader,
            last_stream_xz: None,
            active_terrain: ActiveTerrainColliders::default(),
            camera,
            lighting,
            materials,
            selected_entity_id,
            ticks_executed: 0,
            script_reloads: 0,
        })
    }

    /// Advances simulation, physics, streaming, scripts, and audio cues by one fixed 60 Hz tick.
    pub fn step_fixed_tick(&mut self) -> EngineResult<LiveTickOutput> {
        let mut resolver_report: Option<ResolverReport> = None;
        let cam_pos = self.camera.eye_position();
        if let Some(loader) = self.world_loader.as_mut() {
            let cam_xz = [cam_pos.x, cam_pos.z];
            let needs_update = self.last_stream_xz.is_none_or(|prev| {
                (prev[0] - cam_xz[0]).abs() > 1e-6 || (prev[1] - cam_xz[1]).abs() > 1e-6
            });
            if needs_update {
                let report = loader.update(cam_xz[0], cam_xz[1])?;
                // The loader has already committed. A failed collider
                // reconciliation must force retry even if the next camera
                // returns to the last successfully reconciled eye.
                self.last_stream_xz = None;
                if !report.transitions.is_empty() {
                    self.last_lod_view = None;
                    self.last_lod_attempt = None;
                }
                {
                    let mut physics = self
                        .physics
                        .lock()
                        .map_err(|_| EngineError::Internal("physics mutex poisoned".into()))?;
                    self.active_terrain.reconcile(&mut *physics, loader)?;
                }
                self.last_stream_xz = Some(cam_xz);
                // A same-camera retry after a failed reconcile returns an
                // actual report (possibly empty); the native cache reconciles
                // against the current immutable resident-ID snapshot.
                resolver_report = Some(report.streaming);
            }
        }

        self.luau.set_camera_state(ScriptCameraState {
            position: self.camera.eye_position(),
            forward: self.camera.forward(),
            fov_deg: self.camera.fov_deg,
        });
        self.luau.sync_from_world(&self.world);
        let _ = self.luau.tick_all(f64::from(FIXED_STEP_DT));
        let _ = self.luau.apply_commands_to_world(&mut self.world)?;
        let _ = propagate_transforms(&mut self.world)?;

        {
            let mut guard = self
                .physics
                .lock()
                .map_err(|_| EngineError::Internal("physics mutex poisoned".to_owned()))?;
            for &(ent, body) in &self.entity_to_body {
                if let Some(global) = self.world.get::<GlobalTransform>(ent) {
                    let t = global.0;
                    guard.set_kinematic_target(body, t.position, t.rotation.as_quat())?;
                }
            }
            let _ = guard.step(FIXED_STEP_DT)?;
        }

        let audio_cues = self
            .luau
            .drain_audio_cues()
            .into_iter()
            .map(|cue| LiveAudioCue {
                cue_id: cue.cue_id,
                gain: cue.gain,
                pitch: cue.pitch,
                position: cue.position.map(|p| [p.x, p.y, p.z]),
            })
            .collect();

        let anim_triggers = self.luau.drain_anim_triggers().len();

        for (key, value) in self.luau.drain_flag_mutations() {
            self.world_flags.insert(key, value);
        }

        for cmd in self.luau.drain_camera_commands() {
            match cmd {
                CameraCommand::SetFov { fov_deg } => {
                    self.camera.fov_deg = fov_deg.clamp(15.0, 110.0);
                }
                CameraCommand::FocusTarget { position, .. } => {
                    if position.is_finite() {
                        self.camera.target = position;
                    }
                }
                CameraCommand::Shake { .. } => {}
            }
        }

        self.ticks_executed = self.ticks_executed.saturating_add(1);

        let (active_scripts, quarantined_scripts) = self.script_health_counts();
        let (world_chunks_loaded, streamed_assets_resident) =
            if let Some(loader) = self.world_loader.as_ref() {
                (
                    loader.resident_chunks().count(),
                    loader.resolver().resident_count(),
                )
            } else {
                (0, 0)
            };

        Ok(LiveTickOutput {
            ticks_executed: self.ticks_executed,
            audio_cues,
            anim_triggers,
            resolver_report,
            world_chunks_loaded,
            streamed_assets_resident,
            active_scripts,
            quarantined_scripts,
        })
    }

    fn script_health_counts(&self) -> (usize, usize) {
        let mut active = 0usize;
        let mut quarantined = 0usize;
        for id in &self.script_ids {
            if let Some(stats) = self.luau.script_stats(id) {
                match stats.health {
                    ScriptHealth::Active => active = active.saturating_add(1),
                    ScriptHealth::Quarantined { .. } => {
                        quarantined = quarantined.saturating_add(1);
                    }
                }
            }
        }
        (active, quarantined)
    }

    fn resync_from_project(&mut self) -> EngineResult<()> {
        let (blueprint, materials) = match &self.backing {
            SessionBacking::Project(project) => {
                let doc = project.session().document();
                (doc.blueprint.clone(), doc.materials.clone())
            }
            SessionBacking::Pak { .. } => {
                return Err(EngineError::InvalidArgument(
                    "cannot mutate a read-only .pppak session".to_owned(),
                ));
            }
        };

        let (world, physics_inner, id_map, entity_to_body, body_to_entity_map) =
            rebuild_ecs_and_physics(&blueprint)?;
        self.world = world;
        {
            let mut p_guard = self
                .physics
                .lock()
                .map_err(|_| EngineError::Internal("physics mutex poisoned".to_owned()))?;
            *p_guard = physics_inner;
        }
        {
            let mut m_guard = self
                .body_to_entity
                .lock()
                .map_err(|_| EngineError::Internal("body map mutex poisoned".to_owned()))?;
            *m_guard = body_to_entity_map;
        }
        self.id_map = id_map;
        self.entity_to_body = entity_to_body;
        self.materials = materials;
        if let Some(sel) = self.selected_entity_id
            && !self.id_map.contains_key(&sel)
        {
            self.selected_entity_id = blueprint.entities.first().map(|e| e.id);
        }
        Ok(())
    }

    /// Returns the project slug or scene name.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// Returns `"project_dir"` or `"pppak"`.
    pub fn source_kind(&self) -> &'static str {
        self.source_kind
    }

    /// Returns `true` when backed by a mutable [`StudioProject`] directory.
    pub fn is_editable(&self) -> bool {
        matches!(self.backing, SessionBacking::Project(_))
    }

    /// Returns the optional source path for `.pppak` sessions.
    pub fn pak_source_path(&self) -> Option<&Path> {
        match &self.backing {
            SessionBacking::Pak { source_path, .. } => Some(source_path.as_path()),
            SessionBacking::Project(_) => None,
        }
    }

    /// Returns a reference to the active ECS world.
    pub fn world(&self) -> &World {
        &self.world
    }

    /// Returns the active scene blueprint.
    pub fn blueprint(&self) -> &SceneBlueprint {
        match &self.backing {
            SessionBacking::Project(project) => &project.session().document().blueprint,
            SessionBacking::Pak { blueprint, .. } => blueprint,
        }
    }

    /// Returns live `(blueprint_id, label, world_transform)` tuples for every blueprint entity.
    pub fn blueprint_entities_world(&self) -> Vec<(u64, String, WorldTransform)> {
        self.blueprint()
            .entities
            .iter()
            .filter_map(|entry| {
                let &ent = self.id_map.get(&entry.id)?;
                let transform = self
                    .world
                    .get::<GlobalTransform>(ent)
                    .map(|g| g.0)
                    .or_else(|| self.world.get::<LocalTransform>(ent).map(|l| l.0))
                    .unwrap_or_else(|| entry.to_transform());
                Some((entry.id, entry.name.clone(), transform))
            })
            .collect()
    }

    /// Returns per-entity authoring material overrides.
    pub fn materials(&self) -> &BTreeMap<u64, StudioMaterialSpec> {
        &self.materials
    }

    /// Returns retained decoded scenes using the eager rendering path. Fully
    /// rigid transform-bearing roots explicitly owned by world visual chunks
    /// instead use [Self::streamed_static_scene] and the streaming resolver.
    pub fn cooked_scenes(&self) -> &[CookedScene] {
        &self.cooked_scenes
    }

    /// Base-LOD mesh selections and canonical f64 node matrices of an explicitly
    /// authored static visual root. This descriptor does not imply residency or
    /// GPU readiness; the current chunk's visual ownership must be checked.
    pub fn streamed_static_scene(
        &self,
        root: AssetId,
    ) -> Option<&[(SelectedMesh, NodeWorldTransform)]> {
        self.streamed_static_scenes.get(&root).map(Vec::as_slice)
    }

    /// Original pack scene-table order across both retained eager and streamed
    /// roots, so splitting the upload paths does not reorder ready scene draws.
    pub fn cooked_draw_order(&self) -> &[LiveCookedDrawSource] {
        &self.cooked_draw_order
    }

    /// Reconcile opt-in static mesh LOD ownership from the full current camera
    /// eye, independently of XZ world streaming ticks. One closest transformed
    /// authored base sphere controls all instances of the same base mesh.
    /// This is a conservative distance policy, not screen-error or crossfade.
    /// Base pins remain hard-owned; this optionally adds only the coarse mesh.
    /// Call before GPU sync, and pass on the returned resolver report.
    pub fn update_static_lod(
        &mut self,
        policy: Option<StaticLodDistance>,
    ) -> EngineResult<StaticLodUpdate> {
        let Some(loader) = self.world_loader.as_mut() else {
            return Ok(StaticLodUpdate::default());
        };
        let eye = self.camera.eye_position();
        let view = (eye, policy);
        let selected_only = loader.selected_visual_lods_enabled();
        if !selected_only && self.last_lod_view == Some(view) {
            return Ok(StaticLodUpdate {
                report: None,
                budget_denied: self
                    .last_lod_attempt
                    .as_ref()
                    .is_some_and(|(_, denied)| *denied),
            });
        }
        let mut desired = BTreeMap::new();
        if let Some(policy) = policy {
            let roots: BTreeSet<_> = loader
                .resident_chunks()
                .filter_map(|(coord, _)| loader.chunk_visual_roots(coord))
                .flatten()
                .copied()
                .collect();
            let resolver = loader.resolver();
            let mut nearest = BTreeMap::<AssetId, (AssetId, f64)>::new();
            for root in roots {
                let Some(instances) = self.streamed_static_scenes.get(&root) else {
                    continue;
                };
                for (base, matrix) in instances {
                    if !resolver
                        .bundle()
                        .mesh_binding(base.base)
                        .is_some_and(|b| b.lods.len() == 1)
                    {
                        continue;
                    }
                    let bounds = if selected_only {
                        self.selected_lod_bounds.get(&base.base).copied()
                    } else if let Some(CookedAsset::Mesh(mesh)) = resolver.asset(base.base) {
                        Some((mesh.bounds_center, mesh.bounds_radius))
                    } else {
                        None
                    };
                    let Some((center, radius)) = bounds else {
                        continue;
                    };
                    let distance =
                        authored_bound_distance(eye, matrix, center, radius).unwrap_or(0.0);
                    let record = nearest.entry(base.base).or_insert((root, distance));
                    record.1 = record.1.min(distance);
                }
            }
            for (base, (root, distance)) in nearest {
                let selected = resolver.bundle().select_mesh(base, distance, &[policy.0])?;
                if selected.level == 1 {
                    desired.insert(base, (root, selected));
                }
            }
        }
        if selected_only {
            let bases: BTreeSet<_> = desired.keys().copied().collect();
            let (report, budget_denied) = loader.request_selected_visual_lods(&bases)?;
            return Ok(StaticLodUpdate {
                report: (report != ResolverReport::default()).then_some(report),
                budget_denied,
            });
        }
        let desired_ids: BTreeSet<_> = desired
            .values()
            .map(|(_, selected)| selected.mesh)
            .collect();
        let update = if desired_ids == *loader.supplemental_lod_meshes() {
            self.last_lod_attempt = Some((desired_ids, false));
            StaticLodUpdate::default()
        } else if self
            .last_lod_attempt
            .as_ref()
            .is_some_and(|(last, denied)| *denied && *last == desired_ids)
        {
            // Do not retry an unchanged denied request until the desired set or
            // a mandatory chunk transition changes.
            StaticLodUpdate {
                report: None,
                budget_denied: true,
            }
        } else {
            let selections: Vec<_> = desired.values().copied().collect();
            match loader.set_visual_lod_supplements(&selections) {
                Ok(report) => {
                    self.last_lod_attempt = Some((desired_ids, false));
                    StaticLodUpdate {
                        report: Some(report),
                        budget_denied: false,
                    }
                }
                Err(EngineError::OutOfCapacity(_)) => {
                    self.last_lod_attempt = Some((desired_ids, true));
                    StaticLodUpdate {
                        report: None,
                        budget_denied: true,
                    }
                }
                Err(error) => return Err(error),
            }
        };
        self.static_lod_selection = desired
            .into_iter()
            .map(|(base, (_, selected))| (base, selected))
            .collect();
        self.last_lod_view = Some(view);
        Ok(update)
    }

    /// Desired optional selection, but only while the loader actually owns
    /// its supplemental pin. A GPU consumer must still verify draw readiness.
    pub fn selected_static_lod(&self, base: AssetId) -> Option<SelectedMesh> {
        let selected = *self.static_lod_selection.get(&base)?;
        self.world_loader
            .as_ref()?
            .supplemental_lod_meshes()
            .contains(&selected.mesh)
            .then_some(selected)
    }

    /// Actual current selected-only mesh and pending CPU pin ticket.
    pub fn selected_only_lod(
        &self,
        base: AssetId,
    ) -> Option<(SelectedMesh, Option<SelectedLodTicket>)> {
        self.world_loader.as_ref()?.selected_visual_lod(base)
    }

    /// Accept complete-root submission feedback from the renderer. This must
    /// only follow actual successful submission, never merely prepared draws.
    pub fn acknowledge_selected_only_lods(
        &mut self,
        tickets: &[SelectedLodTicket],
    ) -> EngineResult<ResolverReport> {
        if let Some(loader) = self.world_loader.as_mut() {
            loader.acknowledge_selected_visual_lods(tickets)
        } else {
            Ok(ResolverReport::default())
        }
    }

    /// Explicit memory-pressure adjustment for selected-only sessions. Live
    /// pins remain protected, and the returned evictions must reach the cache.
    pub fn set_selected_lod_budget(&mut self, bytes: u64) -> EngineResult<ResolverReport> {
        let loader = self
            .world_loader
            .as_mut()
            .filter(|loader| loader.selected_visual_lods_enabled())
            .ok_or_else(|| {
                EngineError::InvalidArgument("not a selected-only LOD session".into())
            })?;
        Ok(loader.set_budget(bytes))
    }
    #[cfg(test)]
    pub(crate) fn active_terrain_snapshot(
        &self,
    ) -> BTreeMap<pp_world::ChunkCoord, (pp_physics::ColliderHandle, usize)> {
        self.active_terrain.snapshot()
    }

    #[cfg(test)]
    pub(crate) fn terrain_test_ray(
        &self,
        origin: DVec3,
    ) -> EngineResult<Option<pp_physics::RaycastHit>> {
        self.physics
            .lock()
            .map_err(|_| EngineError::Internal("physics mutex poisoned".into()))?
            .raycast(origin, Vec3::NEG_Y, 80.0)
    }
    /// Query only committed Active authored terrain after successful terrain
    /// reconciliation. A new XZ camera or dirty snapshot requires a successful
    /// fixed tick first. No scripts, physics or ownership changes occur here.
    pub fn query_active_terrain_route(
        &self,
        request: &crate::TerrainRouteRequest,
    ) -> EngineResult<crate::TerrainRoute> {
        let loader = self
            .world_loader
            .as_ref()
            .ok_or_else(|| EngineError::NotFound("session has no baked world".into()))?;
        let prev = self
            .last_stream_xz
            .ok_or_else(|| EngineError::NotFound("no reconciled Active terrain snapshot".into()))?;
        let eye = self.camera.eye_position();
        if !eye.is_finite() || (prev[0] - eye.x).abs() > 1e-6 || (prev[1] - eye.z).abs() > 1e-6 {
            return Err(EngineError::InvalidArgument(
                "camera moved; reconcile Active terrain before route query".into(),
            ));
        }
        crate::terrain_navigation::query_active_terrain_route(loader, request)
    }

    /// Returns the optional `.ppworld` streaming loader.
    pub fn world_loader(&self) -> Option<&BakedWorldLoader> {
        self.world_loader.as_ref()
    }

    /// Returns a shared reference to the orbit camera.
    pub fn camera(&self) -> &OrbitCamera {
        &self.camera
    }

    /// Returns a mutable reference to the orbit camera.
    pub fn camera_mut(&mut self) -> &mut OrbitCamera {
        &mut self.camera
    }

    /// Returns the active lighting and post-process state.
    pub fn lighting(&self) -> LiveLightingState {
        self.lighting
    }

    /// Updates lighting and post-process overrides from Studio UI controls.
    pub fn set_lighting(&mut self, lighting: LiveLightingState) {
        self.lighting = lighting;
    }

    /// Returns cumulative fixed ticks executed.
    pub fn ticks_executed(&self) -> u64 {
        self.ticks_executed
    }

    /// Returns total raycasts served to Luau scripts.
    pub fn raycasts_served(&self) -> u64 {
        self.raycasts_served.load(Ordering::Relaxed)
    }

    /// Returns cumulative successful disk script hot-reloads.
    pub fn script_reloads(&self) -> u32 {
        self.script_reloads
    }

    /// Returns `(active_scripts, quarantined_scripts)`.
    pub fn script_status_summary(&self) -> String {
        let (active, quarantined) = self.script_health_counts();
        format!(
            "active={active} quarantined={quarantined} reloads={} flags={} raycasts={}",
            self.script_reloads,
            self.world_flags.len(),
            self.raycasts_served()
        )
    }

    /// Returns the currently selected blueprint entity id, if any.
    pub fn selected_entity_id(&self) -> Option<u64> {
        self.selected_entity_id
    }

    /// Sets the currently selected blueprint entity id.
    pub fn select_entity(&mut self, id: Option<u64>) {
        self.selected_entity_id = id.filter(|v| self.id_map.contains_key(v));
    }

    /// Returns `(undo_count, redo_count)` for editable projects, or `(0, 0)` for `.pppak`.
    pub fn history_counts(&self) -> (usize, usize) {
        match &self.backing {
            SessionBacking::Project(project) => {
                (project.session().undo_len(), project.session().redo_len())
            }
            SessionBacking::Pak { .. } => (0, 0),
        }
    }

    /// Picks the closest blueprint entity intersected by a viewport NDC ray.
    pub fn pick_entity(&self, ndc_x: f32, ndc_y: f32, aspect: f32) -> Option<u64> {
        let (origin, dir) = self.camera.ray_from_ndc(ndc_x, ndc_y, aspect);
        let mut best: Option<(f64, u64)> = None;
        for (id, _, transform) in self.blueprint_entities_world() {
            let max_scale = transform
                .scale
                .x
                .abs()
                .max(transform.scale.y.abs())
                .max(transform.scale.z.abs());
            let radius = f64::from(max_scale.max(0.5) * 0.85);
            let oc = origin - transform.position;
            let b = oc.dot(dir);
            let c = oc.dot(oc) - radius * radius;
            let disc = b * b - c;
            if disc < 0.0 {
                continue;
            }
            let sqrt_d = disc.sqrt();
            let t = if -b - sqrt_d >= 0.0 {
                -b - sqrt_d
            } else if -b + sqrt_d >= 0.0 {
                -b + sqrt_d
            } else {
                continue;
            };
            if best.is_none_or(|(best_t, _)| t < best_t) {
                best = Some((t, id));
            }
        }
        best.map(|(_, id)| id)
    }

    /// Commits a transform edit on the currently selected entity through the transactional
    /// Studio command bus and re-syncs ECS and physics state.
    pub fn commit_selected_transform(
        &mut self,
        position: [f64; 3],
        yaw_deg: f32,
        uniform_scale: f32,
    ) -> EngineResult<()> {
        let Some(selected) = self.selected_entity_id else {
            return Err(EngineError::NotFound("no entity selected".to_owned()));
        };
        if !position.iter().all(|v| v.is_finite())
            || !yaw_deg.is_finite()
            || !uniform_scale.is_finite()
            || uniform_scale <= 0.0
        {
            return Err(EngineError::InvalidArgument(
                "transform values must be finite with positive scale".to_owned(),
            ));
        }
        let rot = DQuat::from_rotation_y(f64::from(yaw_deg).to_radians());
        let cmd = AiStudioCommand::SetTransform {
            id: selected,
            position,
            rotation: [rot.x, rot.y, rot.z, rot.w],
            scale: [uniform_scale; 3],
        };
        match &mut self.backing {
            SessionBacking::Project(project) => {
                project.session_mut().execute_command(cmd)?;
            }
            SessionBacking::Pak { .. } => {
                return Err(EngineError::InvalidArgument(
                    "cannot edit transforms on a read-only .pppak bundle".to_owned(),
                ));
            }
        }
        self.resync_from_project()
    }

    /// Spawns a new entity at the orbit camera's target position and selects it.
    pub fn spawn_entity_in_front_of_camera(&mut self) -> EngineResult<u64> {
        let target = self.camera.target;
        let next_id = match &mut self.backing {
            SessionBacking::Project(project) => {
                let max_id = project
                    .session()
                    .document()
                    .blueprint
                    .entities
                    .iter()
                    .map(|e| e.id)
                    .max()
                    .unwrap_or(0);
                let new_id = max_id.saturating_add(1);
                let cmd = AiStudioCommand::SpawnEntity {
                    id: new_id,
                    name: format!("Entity_{new_id}"),
                    parent_id: None,
                    position: [target.x, target.y, target.z],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                };
                project.session_mut().execute_command(cmd)?;
                new_id
            }
            SessionBacking::Pak { .. } => {
                return Err(EngineError::InvalidArgument(
                    "cannot spawn entities in a read-only .pppak bundle".to_owned(),
                ));
            }
        };
        self.selected_entity_id = Some(next_id);
        self.resync_from_project()?;
        Ok(next_id)
    }

    /// Undoes the most recent Studio transaction and re-syncs ECS/physics.
    pub fn undo(&mut self) -> EngineResult<Option<String>> {
        let label = match &mut self.backing {
            SessionBacking::Project(project) => project.session_mut().undo(),
            SessionBacking::Pak { .. } => {
                return Err(EngineError::InvalidArgument(
                    "undo is unavailable on read-only .pppak bundles".to_owned(),
                ));
            }
        };
        if label.is_some() {
            self.resync_from_project()?;
        }
        Ok(label)
    }

    /// Redoes the most recently undone Studio transaction and re-syncs ECS/physics.
    pub fn redo(&mut self) -> EngineResult<Option<String>> {
        let label = match &mut self.backing {
            SessionBacking::Project(project) => project.session_mut().redo(),
            SessionBacking::Pak { .. } => {
                return Err(EngineError::InvalidArgument(
                    "redo is unavailable on read-only .pppak bundles".to_owned(),
                ));
            }
        };
        if label.is_some() {
            self.resync_from_project()?;
        }
        Ok(label)
    }

    /// Saves the active [`StudioProject`] back to disk, rejecting an observed
    /// external managed-script conflict before writing project files.
    pub fn save_project(&self) -> EngineResult<()> {
        match &self.backing {
            SessionBacking::Project(project) => project.save_live_scene(),
            SessionBacking::Pak { .. } => Err(EngineError::InvalidArgument(
                "cannot save a read-only .pppak bundle".to_owned(),
            )),
        }
    }

    /// Reloads all enabled scripts from disk and applies transactional hot reload in Luau.
    pub fn reload_scripts_from_disk(&mut self) -> EngineResult<usize> {
        let (root, script_paths) = match &self.backing {
            SessionBacking::Project(project) => {
                let paths: Vec<String> = project.session().document().manifest.scripts.clone();
                (project.root().to_path_buf(), paths)
            }
            SessionBacking::Pak { .. } => {
                return Err(EngineError::InvalidArgument(
                    "script hot reload from disk requires a project directory".to_owned(),
                ));
            }
        };

        let mut reloaded = 0usize;
        for rel in script_paths {
            let safe_rel = validate_project_relative_path(&rel)?;
            let full_path = root.join(safe_rel);
            let source = fs::read_to_string(&full_path)
                .map_err(|err| EngineError::Io(format!("failed to read script '{rel}': {err}")))?;
            let id = ScriptId::new(rel.clone());
            self.luau.reload_script(&id, &source)?;
            if !self.script_ids.contains(&id) {
                self.script_ids.push(id);
            }
            reloaded = reloaded.saturating_add(1);
            self.script_reloads = self.script_reloads.saturating_add(1);
        }
        Ok(reloaded)
    }

    /// Helper returning editable `(position_f32, yaw_deg, uniform_scale)` for the selected entity.
    pub fn selected_entity_ui_fields(&self) -> Option<(String, [f32; 3], f32, f32)> {
        let sel_id = self.selected_entity_id?;
        let entry: &SceneEntityEntry = self.blueprint().entities.iter().find(|e| e.id == sel_id)?;
        let t = self
            .id_map
            .get(&sel_id)
            .and_then(|ent| self.world.get::<GlobalTransform>(*ent).map(|g| g.0))
            .unwrap_or_else(|| entry.to_transform());
        let yaw_deg = (2.0
            * (t.rotation.w * t.rotation.y + t.rotation.x * t.rotation.z)
                .atan2(1.0 - 2.0 * (t.rotation.y * t.rotation.y + t.rotation.z * t.rotation.z)))
        .to_degrees() as f32;
        let scale = t.scale.x.max(0.05);
        Some((
            format!("{} (#{sel_id})", entry.name),
            [
                t.position.x as f32,
                t.position.y as f32,
                t.position.z as f32,
            ],
            yaw_deg,
            scale,
        ))
    }
}

type BuiltSceneState = (
    World,
    BuiltinPhysicsWorld,
    BTreeMap<u64, EntityId>,
    Vec<(EntityId, BodyHandle)>,
    BTreeMap<(u32, u32), u64>,
);

fn rebuild_ecs_and_physics(blueprint: &SceneBlueprint) -> EngineResult<BuiltSceneState> {
    let mut world = World::new();
    let mut physics_inner = BuiltinPhysicsWorld::new();
    let mut id_map: BTreeMap<u64, EntityId> = BTreeMap::new();
    let mut entity_to_body: Vec<(EntityId, BodyHandle)> =
        Vec::with_capacity(blueprint.entities.len());
    let mut body_to_entity_map: BTreeMap<(u32, u32), u64> = BTreeMap::new();

    for entry in &blueprint.entities {
        let entity = world.spawn()?;
        let transform = entry.to_transform();
        let _ = world.insert(entity, LocalTransform(transform))?;
        let desc = PhysicsBodyDesc::new(
            BodyKind::Kinematic,
            transform.position,
            ColliderShapeDesc::sphere(0.5),
        );
        let body = physics_inner.create_body(&desc)?;
        let raw_body = to_raw_handle(body);
        body_to_entity_map.insert((raw_body.index, raw_body.generation), entity.to_raw());
        entity_to_body.push((entity, body));
        id_map.insert(entry.id, entity);
    }
    for entry in &blueprint.entities {
        if let Some(parent_id) = entry.parent_id
            && let (Some(&child_ent), Some(&parent_ent)) =
                (id_map.get(&entry.id), id_map.get(&parent_id))
        {
            let _ = world.insert(child_ent, Parent(parent_ent))?;
        }
    }
    let _ = propagate_transforms(&mut world)?;
    Ok((
        world,
        physics_inner,
        id_map,
        entity_to_body,
        body_to_entity_map,
    ))
}

fn install_raycast_handler(
    luau: &mut LuauRuntime,
    physics: &Arc<Mutex<BuiltinPhysicsWorld>>,
    body_to_entity: &Arc<Mutex<BTreeMap<(u32, u32), u64>>>,
    raycasts_served: &Arc<AtomicU64>,
) {
    let physics_ref = Arc::clone(physics);
    let map_ref = Arc::clone(body_to_entity);
    let count_ref = Arc::clone(raycasts_served);
    luau.set_raycast_handler(Some(ScriptRaycastHandler::new(
        move |origin, direction, max_distance| {
            count_ref.fetch_add(1, Ordering::Relaxed);
            let hit = physics_ref
                .lock()
                .ok()?
                .raycast(origin, direction, max_distance)
                .ok()
                .flatten()?;
            let hit_entity_raw = map_ref
                .lock()
                .ok()
                .and_then(|m| m.get(&(hit.body.index, hit.body.generation)).copied())
                .unwrap_or(0);
            Some(ScriptRaycastHit {
                hit_entity_raw,
                distance: hit.distance,
                point: DVec3::new(hit.point[0], hit.point[1], hit.point[2]),
                normal: Vec3::new(hit.normal[0], hit.normal[1], hit.normal[2]),
            })
        },
    )));
}

#[cfg(test)]
mod static_lod_bound_tests {
    use super::*;

    #[test]
    fn transformed_authored_sphere_is_conservative_and_invalid_is_finest() {
        // Strong shear, no decomposition. Independent transformed sample
        // points must be within the conservative authored sphere radius.
        let m = [
            1.0, 0.0, 0.0, 0.0, 2.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.5, 0.0, 10.0, 0.0, 0.0, 1.0,
        ];
        let camera = DVec3::ZERO;
        let lower = authored_bound_distance(camera, &m, [0.0; 3], 1.0).unwrap();
        assert!((lower - 7.0).abs() < 1e-12);
        for i in 0..360 {
            let a = f64::from(i) * std::f64::consts::TAU / 360.0;
            let point = DVec3::new(10.0 + a.cos() + 2.0 * a.sin(), a.sin(), 0.0);
            assert!(lower <= point.length());
        }
        let mut extreme = m;
        extreme[0] = f64::MAX;
        extreme[4] = f64::MAX;
        assert!(authored_bound_distance(camera, &extreme, [0.0; 3], 1.0).is_none());
        assert!(authored_bound_distance(DVec3::splat(f64::INFINITY), &m, [0.0; 3], 1.0).is_none());
        assert_eq!(
            authored_bound_distance(DVec3::new(10.0, 0.0, 0.0), &m, [0.0; 3], 1.0),
            Some(0.0)
        );
    }
}

#[cfg(test)]
mod active_terrain_tests {
    use super::*;
    use pp_assets::{PakWriter, encode_heightfield};
    use pp_world::{BAKED_WORLD_VERSION, BakedTerrain, BakedWorldChunk, ChunkCoord, ChunkState};

    struct TerrainPack(PathBuf);
    impl Drop for TerrainPack {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    fn fixture() -> EngineResult<TerrainPack> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| EngineError::Internal(e.to_string()))?
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "pp-active-terrain-{}-{stamp}.pppak",
            std::process::id()
        ));
        let mut writer = PakWriter::new();
        let a = AssetId::from_path("a.ppfh");
        let b = AssetId::from_path("b.ppfh");
        writer.add_entry(
            a,
            AssetKind::Heightfield,
            "a.ppfh",
            encode_heightfield(3, 3, &[2., 6., 10., 4., 8., 12., 6., 10., 14.])?,
        )?;
        let large: Vec<_> = (0..17)
            .flat_map(|z| (0..17).map(move |x| 10.0 + z as f32 - x as f32 * 0.5))
            .collect();
        writer.add_entry(
            b,
            AssetKind::Heightfield,
            "b.ppfh",
            encode_heightfield(17, 17, &large)?,
        )?;
        let chunks = [
            ([0, 0], a, 32.),
            ([1, 0], a, 32.),
            ([5000, -6000], b, 4.),
            ([5001, -6000], b, 4.),
        ]
        .into_iter()
        .map(|(coord, heightfield, sample_spacing)| BakedWorldChunk {
            coord,
            terrain: Some(BakedTerrain {
                heightfield,
                sample_spacing,
            }),
            visual_assets: Vec::new(),
            active_assets: Vec::new(),
        })
        .collect();
        let world = BakedWorld {
            version: BAKED_WORLD_VERSION,
            cell_size: 64.,
            chunks,
        };
        writer.add_entry(
            AssetId::from_path("terrain.ppworld"),
            AssetKind::Raw,
            "terrain.ppworld",
            serde_json::to_vec(&world).unwrap(),
        )?;
        writer.add_entry(
            AssetId::from_path("probe.luau"),
            AssetKind::Script,
            "probe.luau",
            b"function on_tick(_dt) host.raycast(24,40,40,0,-1,0,80) end".to_vec(),
        )?;
        fs::write(&path, writer.finish()?).map_err(|e| EngineError::Io(e.to_string()))?;
        Ok(TerrainPack(path))
    }

    fn eye(session: &mut LiveProjectSession, position: [f64; 3]) {
        *session.camera_mut() = OrbitCamera::from_eye_and_target(
            position,
            DVec3::new(position[0], 0.0, position[2] + 20.0),
        );
    }

    #[test]
    fn active_terrain_reconcile_rollback_retry_and_owned_handle_counts() -> EngineResult<()> {
        let pack = fixture()?;
        let cfg = ProjectRunConfig {
            camera_position: [32., 2., 32.],
            ..ProjectRunConfig::default()
        };
        let mut session = LiveProjectSession::open_pak_file(&pack.0, &cfg)?;
        assert!(session.active_terrain_snapshot().is_empty());
        session.step_fixed_tick()?;
        let initial = session.active_terrain_snapshot();
        assert_eq!(initial.len(), 2);
        assert_ne!(
            initial[&ChunkCoord::new(0, 0)].0,
            initial[&ChunkCoord::new(1, 0)].0
        );
        assert_eq!(initial.values().map(|entry| entry.1).sum::<usize>(), 72);
        assert_eq!(
            session
                .physics
                .lock()
                .unwrap()
                .live_handle_counts()
                .heightfields,
            2
        );
        let initial_body_count = session.physics.lock().unwrap().body_count();
        session.step_fixed_tick()?;
        assert_eq!(session.active_terrain_snapshot(), initial);
        eye(&mut session, [32., 40., 32.]); // same XZ, no churn
        session.step_fixed_tick()?;
        assert_eq!(session.active_terrain_snapshot(), initial);
        let a = DVec3::new(24., 40., 40.);
        assert!((session.terrain_test_ray(a)?.unwrap().point[1] - 7.5).abs() < 0.05);
        let shared = DVec3::new(88., 40., 40.);
        assert!((session.terrain_test_ray(shared)?.unwrap().point[1] - 7.5).abs() < 0.05);

        // One actual new collider succeeds inside the transaction, then
        // injected second-add failure rolls it back before old owners retire.
        let b_eye = [320032., 2., -383968.];
        eye(&mut session, b_eye);
        session.active_terrain.fail_after_additions(1);
        let before_ticks = session.ticks_executed;
        let before_queries = session.raycasts_served();
        assert!(matches!(
            session.step_fixed_tick(),
            Err(EngineError::OutOfCapacity(_))
        ));
        assert_eq!(session.ticks_executed, before_ticks);
        assert_eq!(session.raycasts_served(), before_queries);
        assert_eq!(session.active_terrain_snapshot(), initial);
        assert_eq!(
            session
                .physics
                .lock()
                .unwrap()
                .live_handle_counts()
                .heightfields,
            2
        );
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .state_of(ChunkCoord::new(5000, -6000)),
            ChunkState::Active
        );
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .state_of(ChunkCoord::new(0, 0)),
            ChunkState::Unloaded
        );
        assert!(session.last_stream_xz.is_none());
        let request = crate::TerrainRouteRequest {
            start: [320024., 17., -383960.],
            goal: [320028., 16.5, -383960.],
            max_snap: 0.1,
            max_slope_deg: 45.,
            max_triangles: 1024,
            max_waypoints: 64,
        };
        assert!(
            session
                .query_active_terrain_route(&request)
                .unwrap_err()
                .to_string()
                .contains("no reconciled Active terrain snapshot")
        );
        // Exact same camera retry sees committed Active coordinates even if
        // loader reports no new transitions.
        let retry = session.step_fixed_tick()?;
        assert!(retry.resolver_report.is_some());
        let moved = session.active_terrain_snapshot();
        assert_eq!(moved.len(), 2);
        assert_eq!(
            moved.values().map(|entry| entry.1).sum::<usize>(),
            2 * 17 * 17 * 4
        );
        assert_ne!(
            moved[&ChunkCoord::new(5000, -6000)].0,
            moved[&ChunkCoord::new(5001, -6000)].0
        );
        assert_eq!(
            session.physics.lock().unwrap().body_count(),
            initial_body_count
        );
        assert!(session.terrain_test_ray(a)?.is_none());
        let b = DVec3::new(320024., 40., -383960.);
        let hit = session.terrain_test_ray(b)?.unwrap();
        assert!((hit.point[1] - 17.).abs() < 0.05); // 10 - 0.125*24 + 0.25*40
        assert!((hit.point[0] - b.x).abs() < 1e-6 && (hit.point[2] - b.z).abs() < 1e-6);

        // If the caller returns to the previously successful camera following
        // a failed reconciliation, retry must still restore actual loader state.
        eye(&mut session, cfg.camera_position);
        session.active_terrain.fail_after_additions(1);
        assert!(session.step_fixed_tick().is_err());
        assert_eq!(session.active_terrain_snapshot(), moved);
        assert!(session.last_stream_xz.is_none());
        eye(&mut session, b_eye);
        session.step_fixed_tick()?;
        assert_eq!(session.active_terrain_snapshot(), moved);
        assert_eq!(
            session
                .world_loader()
                .unwrap()
                .state_of(ChunkCoord::new(5000, -6000)),
            ChunkState::Active
        );
        assert!(session.terrain_test_ray(b)?.is_some());
        // Actual explicit registry teardown; unrelated body count unchanged.
        session
            .active_terrain
            .clear(&mut *session.physics.lock().unwrap())?;
        assert!(session.active_terrain_snapshot().is_empty());
        assert_eq!(
            session
                .physics
                .lock()
                .unwrap()
                .live_handle_counts()
                .heightfields,
            0
        );
        assert_eq!(
            session.physics.lock().unwrap().body_count(),
            initial_body_count
        );

        // Real loader budget rejection precedes collider mutation.
        let low = ProjectRunConfig {
            stream_budget_bytes: 1024,
            ..cfg
        };
        let mut bounded = LiveProjectSession::open_pak_file(&pack.0, &low)?;
        bounded.step_fixed_tick()?;
        let previous = bounded.active_terrain_snapshot();
        let resident_ids = bounded
            .world_loader()
            .unwrap()
            .resolver()
            .resident_ids()
            .collect::<Vec<_>>();
        let ticks = bounded.ticks_executed;
        eye(&mut bounded, b_eye);
        assert!(matches!(
            bounded.step_fixed_tick(),
            Err(EngineError::OutOfCapacity(_))
        ));
        assert_eq!(bounded.active_terrain_snapshot(), previous);
        assert_eq!(bounded.ticks_executed, ticks);
        assert_eq!(
            bounded
                .world_loader()
                .unwrap()
                .resolver()
                .resident_ids()
                .collect::<Vec<_>>(),
            resident_ids
        );
        assert!(bounded.terrain_test_ray(a)?.is_some());
        assert!(bounded.terrain_test_ray(b)?.is_none());
        assert!(
            bounded
                .query_active_terrain_route(&request)
                .unwrap_err()
                .to_string()
                .contains("camera moved")
        );
        println!(
            "active terrain actual distinct handles, stationary/y-only unchanged; copies 72→2312B across shared sources, injected second-add rollback retains old handles/no tick/query; same-eye and return-to-old-eye recovery, f64 distant ray h≈{}, explicit clear heightfields0, 1024B resolver denial retains old terrain/body state",
            hit.point[1]
        );
        Ok(())
    }
}
