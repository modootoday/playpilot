//! Versioned baked chunk table and transactional, game-agnostic world loading.
//! The .ppworld JSON asset is stored as Raw in a pack; it references cooked IDs,
//! not authoring paths or a particular sample game.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use pp_assets::{
    AssetId, AssetKind, CookedAsset, PakSceneBundle, PakStreamingResolver, ResolverReport,
    SelectedMesh,
};
use pp_base::{EngineError, EngineResult};
use serde::{Deserialize, Serialize};

use crate::{
    ChunkCoord, ChunkState, HeightmapTerrain, StreamTransitions, WorldStreamer, cdlod::TerrainPatch,
};

pub use pp_assets::baked_world::{BAKED_WORLD_VERSION, BakedTerrain, BakedWorldChunk};
use pp_assets::baked_world::{
    BakedWorldData, MAX_TABLE_BYTES, MAX_WORLD_ASSET_REFS, validate_terrain_footprint,
};

/// Runtime-facing world metadata, retaining the existing public literal API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "BakedWorldData", into = "BakedWorldData")]
pub struct BakedWorld {
    pub version: u32,
    pub cell_size: f64,
    pub chunks: Vec<BakedWorldChunk>,
}
impl From<BakedWorldData> for BakedWorld {
    fn from(value: BakedWorldData) -> Self {
        Self {
            version: value.version,
            cell_size: value.cell_size,
            chunks: value.chunks,
        }
    }
}
impl From<BakedWorld> for BakedWorldData {
    fn from(value: BakedWorld) -> Self {
        Self {
            version: value.version,
            cell_size: value.cell_size,
            chunks: value.chunks,
        }
    }
}
fn invalid(message: &str) -> EngineError {
    EngineError::InvalidArgument(message.into())
}
fn chunk_coord(chunk: &BakedWorldChunk) -> ChunkCoord {
    ChunkCoord::new(chunk.coord[0], chunk.coord[1])
}

impl BakedWorld {
    /// Parses bounded metadata and validates declared references against a bundle.
    pub fn from_json(bytes: &[u8], bundle: &PakSceneBundle) -> EngineResult<Self> {
        if bytes.len() > MAX_TABLE_BYTES {
            return Err(EngineError::OutOfCapacity(
                "baked world metadata exceeds 16 MiB".into(),
            ));
        }
        let world: Self = serde_json::from_slice(bytes)
            .map_err(|e| invalid(&format!("invalid baked world JSON: {e}")))?;
        world.validate(bundle)?;
        Ok(world)
    }

    /// Load a .ppworld Raw entry through the pack's payload checksum.
    pub fn from_pack(bundle: &PakSceneBundle, id: AssetId) -> EngineResult<Self> {
        let entry = bundle
            .entry(id)
            .ok_or_else(|| EngineError::NotFound(format!("missing world table {id}")))?;
        if entry.kind != AssetKind::Raw
            || !entry
                .name
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ppworld"))
        {
            return Err(invalid("expected a .ppworld Raw entry"));
        }
        Self::from_json(bundle.read_bytes(id)?, bundle)
    }

    pub fn validate(&self, bundle: &PakSceneBundle) -> EngineResult<()> {
        BakedWorldData::from(self.clone()).validate(bundle)
    }
    pub fn to_json(&self, bundle: &PakSceneBundle) -> EngineResult<Vec<u8>> {
        self.validate(bundle)?;
        let mut canonical = BakedWorldData::from(self.clone());
        canonical.canonicalize();
        let bytes = serde_json::to_vec(&canonical)
            .map_err(|e| invalid(&format!("baked world encode failed: {e}")))?;
        if bytes.len() > MAX_TABLE_BYTES {
            return Err(EngineError::OutOfCapacity(
                "baked world metadata exceeds 16 MiB".into(),
            ));
        }
        Ok(bytes)
    }
}

#[derive(Debug)]
pub struct WorldLoadReport {
    pub transitions: StreamTransitions,
    pub streaming: ResolverReport,
}

/// Borrowed decoded authored terrain for a currently resident chunk.
/// Physics consumers must separately require Active residency; Visual assets
/// are deliberately resident too. No collider or CDLOD allocation occurs.
#[derive(Debug, Clone, Copy)]
pub struct ResidentTerrain<'a> {
    pub heightfield: AssetId,
    pub center_world: [f64; 2],
    pub corner_world: [f64; 2],
    pub width: u32,
    pub depth: u32,
    pub sample_spacing: f32,
    pub heights: &'a [f32],
}
/// An owned heightfield and matching terrain-local CDLOD leaves for one chunk.
#[derive(Debug)]
pub struct LoadedTerrainView {
    /// Terrain grid is centered on this absolute world XZ anchor.
    pub center_world: [f64; 2],
    pub terrain: HeightmapTerrain,
    pub patches: Vec<TerrainPatch>,
}

/// Owns world pins; the resolver is exposed read-only so callers cannot release
/// another chunk's ownership. GPU uploads/releases are consumer responsibilities.
#[derive(Debug)]
struct ChunkDependencies {
    visual: BTreeSet<AssetId>,
    active: BTreeSet<AssetId>,
}

/// CPU ownership generation for a pending selected-only LOD. A consumer
/// acknowledges only a complete root actually submitted with this mesh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelectedLodTicket {
    owner: u64,
    epoch: u64,
    target: SelectedMesh,
}
impl SelectedLodTicket {
    pub fn mesh(self) -> SelectedMesh {
        self.target
    }
}

#[derive(Debug)]
struct SelectedVisualLods {
    owner: u64,
    /// Each managed binding root contributes only its own eligible bases.
    roots: BTreeMap<AssetId, Vec<SelectedMesh>>,
    alternatives: BTreeMap<AssetId, SelectedMesh>,
    hard: BTreeMap<ChunkCoord, ChunkDependencies>,
    current: BTreeMap<AssetId, SelectedMesh>,
    pending: BTreeMap<AssetId, SelectedMesh>,
    independently_hard: BTreeSet<AssetId>,
    epoch: u64,
    denied: Option<BTreeSet<AssetId>>,
}
impl SelectedVisualLods {
    fn base(coarse: SelectedMesh) -> SelectedMesh {
        SelectedMesh {
            mesh: coarse.base,
            level: 0,
            ..coarse
        }
    }

    fn hard_assets(&self, coord: ChunkCoord, state: ChunkState) -> Option<&BTreeSet<AssetId>> {
        let deps = self.hard.get(&coord)?;
        match state {
            ChunkState::Unloaded => None,
            ChunkState::Visual => Some(&deps.visual),
            ChunkState::Active => Some(&deps.active),
        }
    }

    fn pins(&self) -> BTreeSet<AssetId> {
        self.current
            .values()
            .chain(self.pending.values())
            .map(|s| s.mesh)
            .collect()
    }

    fn next_epoch(&self) -> EngineResult<u64> {
        self.epoch
            .checked_add(1)
            .ok_or_else(|| EngineError::OutOfCapacity("selected LOD epoch overflow".into()))
    }
}
fn effective_root_closure<'a>(
    bundle: &PakSceneBundle,
    cache: &'a mut BTreeMap<AssetId, Vec<AssetId>>,
    count: &mut usize,
    root: AssetId,
) -> EngineResult<&'a [AssetId]> {
    if let std::collections::btree_map::Entry::Vacant(entry) = cache.entry(root) {
        let ids = bundle.dependency_closure(&[root])?;
        *count = count
            .checked_add(ids.len())
            .filter(|&n| n <= MAX_WORLD_ASSET_REFS)
            .ok_or_else(|| {
                EngineError::OutOfCapacity("effective dependency cache exceeds limit".into())
            })?;
        entry.insert(ids);
    }
    Ok(&cache[&root])
}
#[derive(Debug)]
pub struct BakedWorldLoader {
    chunks: BTreeMap<ChunkCoord, BakedWorldChunk>,
    dependencies: BTreeMap<ChunkCoord, ChunkDependencies>,
    streamer: WorldStreamer,
    resolver: PakStreamingResolver,
    supplemental_lod_meshes: BTreeSet<AssetId>,
    selected_lods: Option<SelectedVisualLods>,
    updated: bool,
}

impl BakedWorldLoader {
    pub fn new(
        world: BakedWorld,
        bundle: PakSceneBundle,
        budget_bytes: u64,
        active_radius: f64,
        visual_radius: f64,
        unload_radius: f64,
    ) -> EngineResult<Self> {
        world.validate(&bundle)?;
        let streamer =
            WorldStreamer::new(world.cell_size, active_radius, visual_radius, unload_radius)?;
        // Explicit untrusted-pack acceptance: full typed linkage validation is
        // separate from lazy residency. No decoded payload remains cached here.
        bundle.verify_bindings()?;
        let mut closures: BTreeMap<AssetId, Vec<AssetId>> = BTreeMap::new();
        let mut dependencies = BTreeMap::new();
        let mut expanded = 0usize;
        let mut cached = 0usize;
        for chunk in &world.chunks {
            let mut expand = |roots: Vec<AssetId>| -> EngineResult<BTreeSet<AssetId>> {
                let mut ids = BTreeSet::new();
                for root in roots {
                    if let std::collections::btree_map::Entry::Vacant(entry) = closures.entry(root)
                    {
                        let closure = bundle.dependency_closure(&[root])?;
                        cached = cached
                            .checked_add(closure.len())
                            .filter(|&n| n <= MAX_WORLD_ASSET_REFS)
                            .ok_or_else(|| {
                                EngineError::OutOfCapacity(
                                    "world dependency cache exceeds limit".into(),
                                )
                            })?;
                        entry.insert(closure);
                    }
                    ids.extend(closures[&root].iter().copied());
                    if ids.len() > MAX_WORLD_ASSET_REFS {
                        return Err(EngineError::OutOfCapacity(
                            "chunk dependency closure exceeds limit".into(),
                        ));
                    }
                }
                Ok(ids)
            };
            let visual = expand(
                chunk
                    .terrain
                    .iter()
                    .map(|t| t.heightfield)
                    .chain(chunk.visual_assets.iter().copied())
                    .collect(),
            )?;
            let mut active = expand(chunk.active_assets.clone())?;
            active.extend(&visual);
            expanded = expanded
                .checked_add(active.len())
                .filter(|&n| n <= MAX_WORLD_ASSET_REFS)
                .ok_or_else(|| {
                    EngineError::OutOfCapacity("world dependency closure exceeds limit".into())
                })?;
            dependencies.insert(chunk_coord(chunk), ChunkDependencies { visual, active });
        }
        let chunks = world
            .chunks
            .into_iter()
            .map(|c| (chunk_coord(&c), c))
            .collect();
        Ok(Self {
            chunks,
            dependencies,
            streamer,
            resolver: PakStreamingResolver::new(bundle, budget_bytes),
            supplemental_lod_meshes: BTreeSet::new(),
            selected_lods: None,
            updated: false,
        })
    }

    /// Optional active-ring hysteresis before the next update.
    pub fn with_active_hysteresis(mut self, margin: f64) -> EngineResult<Self> {
        self.streamer = self.streamer.with_active_hysteresis(margin)?;
        Ok(self)
    }

    pub fn resolver(&self) -> &PakStreamingResolver {
        &self.resolver
    }
    pub fn state_of(&self, coord: ChunkCoord) -> ChunkState {
        self.streamer.state_of(coord)
    }
    pub fn resident_chunks(&self) -> impl Iterator<Item = (ChunkCoord, ChunkState)> + '_ {
        self.streamer.loaded_chunks()
    }
    /// Set the budget without breaking live pins. If current ownership exceeds
    /// the new budget it stays resident; subsequent transitions must fit.
    pub fn set_budget(&mut self, bytes: u64) -> ResolverReport {
        if let Some(lods) = self.selected_lods.as_mut() {
            lods.denied = None;
        }
        self.resolver.set_budget(bytes)
    }

    /// Explicit authored visual roots of a baked chunk, without terrain,
    /// expanded dependencies or active-only roots. The caller must separately
    /// check current chunk residency before using these as visual ownership.
    pub fn chunk_visual_roots(&self, coord: ChunkCoord) -> Option<&[AssetId]> {
        self.chunks
            .get(&coord)
            .map(|chunk| chunk.visual_assets.as_slice())
    }

    /// Read the baked root dependency closure for a chunk and residency state.
    /// Visual ownership includes terrain, material, textures and referenced skins;
    /// Active adds the graph of active roots (including their clip skeletons).
    pub fn chunk_assets(&self, coord: ChunkCoord, state: ChunkState) -> Option<&BTreeSet<AssetId>> {
        let deps = self.dependencies.get(&coord)?;
        match state {
            ChunkState::Unloaded => None,
            ChunkState::Visual => Some(&deps.visual),
            ChunkState::Active => Some(&deps.active),
        }
    }
    /// Configure a separate warm selected-only ownership policy before the
    /// first world update. The public baked closure remains unchanged.
    /// Each accepted root/base must be a rigid direct authored visual table,
    /// with exactly one smaller, dependency-compatible coarse mesh.
    pub fn enable_selected_visual_lods(
        &mut self,
        selections: &[(AssetId, SelectedMesh)],
    ) -> EngineResult<()> {
        if self.updated || self.selected_lods.is_some() || !self.supplemental_lod_meshes.is_empty()
        {
            return Err(invalid(
                "selected visual LOD configuration must precede the first update",
            ));
        }
        if selections.len() > MAX_WORLD_ASSET_REFS {
            return Err(EngineError::OutOfCapacity(
                "selected visual LOD count exceeds limit".into(),
            ));
        }
        let bundle = self.resolver.bundle();
        let authored: BTreeSet<_> = self
            .chunks
            .values()
            .flat_map(|chunk| chunk.visual_assets.iter().copied())
            .collect();
        let mut roots = BTreeMap::<AssetId, Vec<SelectedMesh>>::new();
        let mut alternatives = BTreeMap::new();
        let mut mesh_ids = BTreeSet::new();
        for &(root, coarse) in selections {
            let placed = bundle.bindings_with_transforms(root)?;
            if !authored.contains(&root)
                || coarse.level != 1
                || placed.node_world_transforms.is_none()
                || !placed.bindings.skeletons.is_empty()
                || !placed.bindings.animations.is_empty()
                || placed
                    .bindings
                    .nodes
                    .iter()
                    .any(|node| node.skeleton.is_some())
                || !placed.node_instances().any(|node| {
                    node.world_transform.is_some() && node.binding.meshes.contains(&coarse.base)
                })
                || !placed
                    .bindings
                    .meshes
                    .iter()
                    .any(|b| b.mesh == coarse.base && b.lods.len() == 1)
                || !mesh_ids.insert(coarse.base)
                || !mesh_ids.insert(coarse.mesh)
            {
                return Err(invalid("invalid selected visual LOD configuration"));
            }
            let base = SelectedVisualLods::base(coarse);
            let base_dependencies = bundle.mesh_dependencies(base)?;
            let coarse_dependencies = bundle.mesh_dependencies(coarse)?;
            let base_other: BTreeSet<_> = base_dependencies
                .into_iter()
                .filter(|&id| id != base.mesh)
                .collect();
            let coarse_other: BTreeSet<_> = coarse_dependencies
                .into_iter()
                .filter(|&id| id != coarse.mesh)
                .collect();
            // The encoded PPMH byte length is the resolver's actual logical
            // mesh floor (header/checksum dominate its decoded field charge).
            let base_bytes = bundle
                .entry(base.mesh)
                .ok_or_else(|| invalid("missing base mesh"))?
                .len;
            let coarse_bytes = bundle
                .entry(coarse.mesh)
                .ok_or_else(|| invalid("missing coarse mesh"))?
                .len;
            if base_other != coarse_other
                || coarse_bytes >= base_bytes
                || !matches!(bundle.decode(base.mesh)?, CookedAsset::Mesh(mesh) if !mesh.skinned)
                || !matches!(bundle.decode(coarse.mesh)?, CookedAsset::Mesh(mesh) if !mesh.skinned)
            {
                return Err(invalid(
                    "selected LOD must be smaller, rigid and dependency compatible",
                ));
            }
            roots.entry(root).or_default().push(coarse);
            alternatives.insert(coarse.base, coarse);
        }
        let mut cached = BTreeMap::<AssetId, Vec<AssetId>>::new();
        let mut hard = BTreeMap::new();
        let mut expanded = 0usize;
        let mut cached_count = 0usize;
        for (&coord, chunk) in &self.chunks {
            let mut visual = BTreeSet::new();
            if let Some(terrain) = &chunk.terrain {
                visual.extend(
                    effective_root_closure(
                        bundle,
                        &mut cached,
                        &mut cached_count,
                        terrain.heightfield,
                    )?
                    .iter()
                    .copied(),
                );
            }
            for &root in &chunk.visual_assets {
                let removed: BTreeSet<_> = roots
                    .get(&root)
                    .into_iter()
                    .flatten()
                    .map(|s| s.base)
                    .collect();
                // Only remove this direct visual root's contribution.
                // Other direct roots and terrain may still own the same ID.
                visual.extend(
                    effective_root_closure(bundle, &mut cached, &mut cached_count, root)?
                        .iter()
                        .copied()
                        .filter(|id| !removed.contains(id)),
                );
            }
            let mut active = visual.clone();
            for &root in &chunk.active_assets {
                active.extend(
                    effective_root_closure(bundle, &mut cached, &mut cached_count, root)?
                        .iter()
                        .copied(),
                );
            }
            if active.len() > MAX_WORLD_ASSET_REFS {
                return Err(EngineError::OutOfCapacity(
                    "effective chunk closure exceeds limit".into(),
                ));
            }
            expanded = expanded
                .checked_add(active.len())
                .filter(|&n| n <= MAX_WORLD_ASSET_REFS)
                .ok_or_else(|| {
                    EngineError::OutOfCapacity("effective world closure exceeds limit".into())
                })?;
            hard.insert(coord, ChunkDependencies { visual, active });
        }
        // Tokens are process-local feedback identities, never serialized or
        // used for gameplay decisions. Do not wrap into a foreign owner.
        static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);
        let owner = loop {
            let id = NEXT_OWNER.load(Ordering::Relaxed);
            let next = id.checked_add(1).ok_or_else(|| {
                EngineError::OutOfCapacity("selected LOD owner token overflow".into())
            })?;
            if NEXT_OWNER
                .compare_exchange_weak(id, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                break id;
            }
        };
        self.selected_lods = Some(SelectedVisualLods {
            owner,
            roots,
            alternatives,
            hard,
            current: BTreeMap::new(),
            pending: BTreeMap::new(),
            independently_hard: BTreeSet::new(),
            epoch: 0,
            denied: None,
        });
        Ok(())
    }

    /// Actual effective hard closure in opt-in mode; canonical baked closure
    /// remains available through chunk_assets. Selected mesh pins are separate.
    pub fn effective_chunk_assets(
        &self,
        coord: ChunkCoord,
        state: ChunkState,
    ) -> Option<&BTreeSet<AssetId>> {
        if let Some(lods) = &self.selected_lods {
            lods.hard_assets(coord, state)
        } else {
            self.chunk_assets(coord, state)
        }
    }

    pub fn selected_visual_lods_enabled(&self) -> bool {
        self.selected_lods.is_some()
    }

    /// Current selected mesh and any admitted pending ticket (not necessarily
    /// GPU-ready). The old selection is retained until accepted submission.
    pub fn selected_visual_lod(
        &self,
        base: AssetId,
    ) -> Option<(SelectedMesh, Option<SelectedLodTicket>)> {
        let lods = self.selected_lods.as_ref()?;
        Some((
            *lods.current.get(&base)?,
            lods.pending.get(&base).map(|&target| SelectedLodTicket {
                owner: lods.owner,
                epoch: lods.epoch,
                target,
            }),
        ))
    }

    /// Desired coarse bases. All other current owners request their base.
    /// Cancel obsolete pending pins before trying new dual-fit admissions.
    /// Capacity denial leaves the current selection intact.
    pub fn request_selected_visual_lods(
        &mut self,
        desired: &BTreeSet<AssetId>,
    ) -> EngineResult<(ResolverReport, bool)> {
        let lods = self
            .selected_lods
            .as_mut()
            .ok_or_else(|| invalid("selected visual LOD mode not configured"))?;
        if desired.iter().any(|id| !lods.current.contains_key(id)) {
            return Err(invalid("selected visual LOD request not currently owned"));
        }
        let targets: BTreeMap<_, _> = lods
            .current
            .iter()
            .filter_map(|(&base, &current)| {
                let coarse = lods.alternatives[&base];
                let target = if desired.contains(&base) && !lods.independently_hard.contains(&base)
                {
                    coarse
                } else {
                    SelectedVisualLods::base(coarse)
                };
                (target != current).then_some((base, target))
            })
            .collect();
        let cancel: Vec<_> = lods
            .pending
            .iter()
            .filter(|(base, mesh)| targets.get(base) != Some(mesh))
            .map(|(_, mesh)| mesh.mesh)
            .collect();
        let mut report = ResolverReport::default();
        if !cancel.is_empty() {
            let epoch = lods.next_epoch()?;
            report = self.resolver.transition_pins(&cancel, &[])?;
            lods.pending
                .retain(|base, mesh| targets.get(base) == Some(mesh));
            lods.epoch = epoch;
            lods.denied = None;
        }
        let acquire: Vec<_> = targets
            .iter()
            .filter(|(base, _)| !lods.pending.contains_key(base))
            .map(|(_, mesh)| mesh.mesh)
            .collect();
        let request: BTreeSet<_> = targets.values().map(|s| s.mesh).collect();
        if acquire.is_empty() {
            lods.denied = None;
            return Ok((report, false));
        }
        if lods.denied.as_ref() == Some(&request) {
            return Ok((report, true));
        }
        let epoch = lods.next_epoch()?;
        match self.resolver.transition_pins(&[], &acquire) {
            Ok(added) => {
                report.loaded.extend(added.loaded);
                report.evicted.extend(added.evicted);
                report.failed.extend(added.failed);
                lods.pending = targets;
                lods.epoch = epoch;
                lods.denied = None;
                Ok((report, false))
            }
            Err(EngineError::OutOfCapacity(_)) => {
                lods.denied = Some(request);
                Ok((report, true))
            }
            Err(error) => Err(error),
        }
    }

    /// Release previous current pins for valid, actually submitted complete
    /// roots. Stale/cancelled/duplicate tickets cannot mutate ownership.
    pub fn acknowledge_selected_visual_lods(
        &mut self,
        tickets: &[SelectedLodTicket],
    ) -> EngineResult<ResolverReport> {
        let Some(lods) = self.selected_lods.as_mut() else {
            return Ok(ResolverReport::default());
        };
        let accepted: BTreeMap<_, _> = tickets
            .iter()
            .filter(|ticket| {
                ticket.owner == lods.owner
                    && ticket.epoch == lods.epoch
                    && lods.pending.get(&ticket.target.base) == Some(&ticket.target)
            })
            .map(|ticket| (ticket.target.base, ticket.target))
            .collect();
        if accepted.is_empty() {
            return Ok(ResolverReport::default());
        }
        let epoch = lods.next_epoch()?;
        let releases: Vec<_> = accepted
            .keys()
            .map(|base| lods.current[base].mesh)
            .collect();
        let report = self.resolver.transition_pins(&releases, &[])?;
        for (base, mesh) in accepted {
            lods.current.insert(base, mesh);
            lods.pending.remove(&base);
        }
        lods.epoch = epoch;
        lods.denied = None;
        Ok(report)
    }
    /// Optional authored coarse mesh pins held in addition to unchanged hard
    /// chunk dependencies. These IDs alone are not evidence of GPU readiness.
    pub fn supplemental_lod_meshes(&self) -> &BTreeSet<AssetId> {
        &self.supplemental_lod_meshes
    }

    /// Atomically replace optional level-1 mesh pins for direct visual roots.
    /// Only transform-bearing rigid tables with exactly one authored coarse
    /// level qualify; the existing base and all non-mesh dependencies must
    /// already be hard-owned by a current visual chunk. Repeated selections
    /// share one supplemental pin. Failure leaves previous ownership intact.
    pub fn set_visual_lod_supplements(
        &mut self,
        selections: &[(AssetId, SelectedMesh)],
    ) -> EngineResult<ResolverReport> {
        if self.selected_lods.is_some() {
            return Err(invalid(
                "selected and supplemental visual LOD modes cannot be mixed",
            ));
        }
        if selections.len() > MAX_WORLD_ASSET_REFS {
            return Err(EngineError::OutOfCapacity(
                "too many supplemental LOD selections".into(),
            ));
        }
        let mut desired = BTreeSet::new();
        for &(root, selected) in selections {
            let bundle = self.resolver.bundle();
            let placed = bundle.bindings_with_transforms(root)?;
            if selected.level != 1
                || placed.node_world_transforms.is_none()
                || !placed.bindings.skeletons.is_empty()
                || !placed.bindings.animations.is_empty()
                || placed
                    .bindings
                    .nodes
                    .iter()
                    .any(|node| node.skeleton.is_some())
                || !placed.node_instances().any(|node| {
                    node.world_transform.is_some() && node.binding.meshes.contains(&selected.base)
                })
                || !placed
                    .bindings
                    .meshes
                    .iter()
                    .any(|binding| binding.mesh == selected.base && binding.lods.len() == 1)
                || !matches!(self.resolver.asset(selected.base), Some(CookedAsset::Mesh(mesh)) if !mesh.skinned)
            {
                return Err(invalid("invalid supplemental static LOD selection"));
            }
            let dependencies = bundle.mesh_dependencies(selected)?;
            let hard_owned = self.resident_chunks().any(|(coord, _)| {
                self.chunk_visual_roots(coord)
                    .is_some_and(|roots| roots.contains(&root))
                    && self
                        .chunk_assets(coord, ChunkState::Visual)
                        .is_some_and(|hard| {
                            hard.contains(&selected.base)
                                && dependencies
                                    .iter()
                                    .filter(|&&id| id != selected.mesh)
                                    .all(|id| hard.contains(id) && self.resolver.ref_count(*id) > 0)
                        })
            });
            if !hard_owned || self.resolver.ref_count(selected.base) == 0 {
                return Err(invalid(
                    "supplemental LOD requires current hard visual ownership",
                ));
            }
            desired.insert(selected.mesh);
        }
        let release: Vec<_> = self
            .supplemental_lod_meshes
            .difference(&desired)
            .copied()
            .collect();
        let acquire: Vec<_> = desired
            .difference(&self.supplemental_lod_meshes)
            .copied()
            .collect();
        if release.is_empty() && acquire.is_empty() {
            return Ok(ResolverReport::default());
        }
        let report = self.resolver.transition_pins(&release, &acquire)?;
        self.supplemental_lod_meshes = desired;
        Ok(report)
    }

    fn validate_terrain(&self, chunk: &BakedWorldChunk) -> EngineResult<()> {
        let Some(terrain) = &chunk.terrain else {
            return Ok(());
        };
        let staged;
        let asset = if let Some(asset) = self.resolver.asset(terrain.heightfield) {
            asset
        } else {
            staged = self.resolver.bundle().decode(terrain.heightfield)?;
            &staged
        };
        let CookedAsset::Heightfield(h) = asset else {
            return Err(invalid("baked terrain is not a decoded heightfield"));
        };
        let size = self.streamer.cell_size();
        validate_terrain_footprint(h.width, h.depth, terrain.sample_spacing, size)?;
        Ok(())
    }

    /// Update the real baked chunk set and atomically transition owned pins.
    /// A corrupted asset, impossible footprint or insufficient budget leaves
    /// streamer state and existing ownership unchanged.
    pub fn update(&mut self, x: f64, z: f64) -> EngineResult<WorldLoadReport> {
        if !x.is_finite() || !z.is_finite() {
            return Err(invalid("non-finite world camera"));
        }
        let mut next = self.streamer.clone();
        let transitions = next.update_filtered(x, z, |coord| self.chunks.contains_key(&coord));
        let coords: BTreeSet<_> = self
            .streamer
            .loaded_chunks()
            .map(|(coord, _)| coord)
            .chain(next.loaded_chunks().map(|(coord, _)| coord))
            .collect();
        let mut release = Vec::new();
        let mut acquire = Vec::new();
        for coord in coords {
            let chunk = &self.chunks[&coord];
            let old = self.streamer.state_of(coord);
            let new = next.state_of(coord);
            if old == new {
                continue;
            }
            if old == ChunkState::Unloaded {
                self.validate_terrain(chunk)?;
            }
            let empty = BTreeSet::new();
            let old = self.effective_chunk_assets(coord, old).unwrap_or(&empty);
            let new = self.effective_chunk_assets(coord, new).unwrap_or(&empty);
            release.extend(old.difference(new).copied());
            acquire.extend(new.difference(old).copied());
        }
        if let Some(lods) = &self.selected_lods
            && !transitions.is_empty()
        {
            let epoch = lods.next_epoch()?;
            let mut visible = BTreeMap::new();
            let mut independently_hard = BTreeSet::new();
            for (coord, state) in next.loaded_chunks() {
                let chunk = &self.chunks[&coord];
                if let Some(hard) = lods.hard_assets(coord, state) {
                    independently_hard.extend(
                        hard.iter()
                            .filter(|id| lods.alternatives.contains_key(id))
                            .copied(),
                    );
                }
                for root in &chunk.visual_assets {
                    for &coarse in lods.roots.get(root).into_iter().flatten() {
                        visible.insert(coarse.base, coarse);
                    }
                }
            }
            let current: BTreeMap<_, _> = visible
                .into_iter()
                .map(|(base, coarse)| {
                    let chosen = if independently_hard.contains(&base) {
                        SelectedVisualLods::base(coarse)
                    } else {
                        lods.current
                            .get(&base)
                            .copied()
                            .unwrap_or_else(|| SelectedVisualLods::base(coarse))
                    };
                    (base, chosen)
                })
                .collect();
            let old = lods.pins();
            let new: BTreeSet<_> = current.values().map(|s| s.mesh).collect();
            release.extend(old.difference(&new).copied());
            acquire.extend(new.difference(&old).copied());
            let streaming = self.resolver.transition_pins(&release, &acquire)?;
            let lods = self.selected_lods.as_mut().expect("configured above");
            lods.current = current;
            lods.pending.clear();
            lods.independently_hard = independently_hard;
            lods.epoch = epoch;
            lods.denied = None;
            self.streamer = next;
            self.updated = true;
            return Ok(WorldLoadReport {
                transitions,
                streaming,
            });
        }
        // Mandatory chunk changes, including active-only acquisitions, take
        // priority over all optional detail. Release optional pins inside the
        // same preflight, so an impossible hard transition changes neither.
        let hard_changed = !release.is_empty() || !acquire.is_empty();
        if hard_changed {
            release.extend(self.supplemental_lod_meshes.iter().copied());
        }
        let streaming = self.resolver.transition_pins(&release, &acquire)?;
        if hard_changed {
            self.supplemental_lod_meshes.clear();
        }
        self.streamer = next;
        self.updated = true;
        Ok(WorldLoadReport {
            transitions,
            streaming,
        })
    }

    /// Actual resident terrain payload without copying samples or decoding
    /// unloaded assets. The grid is centered using its authored extents,
    /// including a tolerated footprint difference from the nominal cell.
    pub fn resident_terrain(&self, coord: ChunkCoord) -> EngineResult<Option<ResidentTerrain<'_>>> {
        let state = self.state_of(coord);
        if state == ChunkState::Unloaded {
            return Ok(None);
        }
        let Some(meta) = self.chunks.get(&coord).and_then(|c| c.terrain.as_ref()) else {
            return Ok(None);
        };
        if !self
            .effective_chunk_assets(coord, state)
            .is_some_and(|ids| ids.contains(&meta.heightfield))
            || self.resolver.ref_count(meta.heightfield) == 0
        {
            return Err(invalid("resident terrain has no hard owner"));
        }
        let Some(CookedAsset::Heightfield(h)) = self.resolver.asset(meta.heightfield) else {
            return Err(invalid("resident terrain payload missing"));
        };
        let size = self.streamer.cell_size();
        validate_terrain_footprint(h.width, h.depth, meta.sample_spacing, size)?;
        let (x, z) = coord.center_world(size);
        let spacing = f64::from(meta.sample_spacing);
        let corner = [
            x - f64::from(h.width - 1) * spacing * 0.5,
            z - f64::from(h.depth - 1) * spacing * 0.5,
        ];
        if !corner.iter().chain([x, z].iter()).all(|v| v.is_finite()) {
            return Err(invalid("resident terrain origin is not finite"));
        }
        Ok(Some(ResidentTerrain {
            heightfield: meta.heightfield,
            center_world: [x, z],
            corner_world: corner,
            width: h.width,
            depth: h.depth,
            sample_spacing: meta.sample_spacing,
            heights: &h.heights,
        }))
    }
    /// Select CDLOD patches from absolute world-space camera coordinates.
    /// The returned transient CPU view is separate from the residency budget.
    pub fn terrain_view(
        &self,
        coord: ChunkCoord,
        camera_world: [f64; 2],
    ) -> EngineResult<Option<LoadedTerrainView>> {
        let Some(source) = self.resident_terrain(coord)? else {
            return Ok(None);
        };
        let [x, z] = source.center_world;
        let terrain = HeightmapTerrain::from_heights(
            source.width,
            source.depth,
            source.sample_spacing,
            source.heights.to_vec(),
        )?;
        let patches = terrain.cdlod_patches([camera_world[0] - x, camera_world[1] - z])?;
        Ok(Some(LoadedTerrainView {
            center_world: [x, z],
            terrain,
            patches,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_assets::{
        MaterialAssetChunk, MeshAssetBinding, MeshAssetChunk, MeshVertex, PakWriter,
        SceneAssetBindings, SceneNodeBinding, SkeletonAssetChunk, SkeletonJoint, TextureAssetChunk,
        TexturePixelFormat, encode_heightfield, encode_material, encode_mesh,
        encode_scene_bindings, encode_skeleton, encode_texture,
    };
    use std::sync::Arc;

    fn fixture() -> (PakSceneBundle, AssetId, AssetId, AssetId, AssetId) {
        let mut w = PakWriter::new();
        let entry = |w: &mut PakWriter, path: &str, kind: AssetKind, data: Vec<u8>| {
            let id = AssetId::from_path(path);
            w.add_entry(id, kind, path, data).unwrap();
            id
        };
        let ground = entry(
            &mut w,
            "ground.ppfh",
            AssetKind::Heightfield,
            encode_heightfield(3, 3, &[0., 1., 2., 1., 2., 3., 2., 3., 4.]).unwrap(),
        );
        let shared = entry(
            &mut w,
            "scripts/shared.luau",
            AssetKind::Script,
            b"return 1".to_vec(),
        );
        let active_a = entry(
            &mut w,
            "scripts/a.luau",
            AssetKind::Script,
            b"return 2".to_vec(),
        );
        let active_b = entry(
            &mut w,
            "scripts/b.luau",
            AssetKind::Script,
            b"return 3".to_vec(),
        );
        let mesh = MeshAssetChunk {
            name: "mesh".into(),
            vertices: vec![
                MeshVertex {
                    weights: [1., 0., 0., 0.],
                    ..Default::default()
                };
                3
            ],
            indices: vec![0, 1, 2],
            material_index: 0,
            bounds_center: [0.; 3],
            bounds_radius: 1.,
            skinned: true,
        };
        let mesh = entry(
            &mut w,
            "mesh.ppmesh",
            AssetKind::Mesh,
            encode_mesh(&mesh).unwrap(),
        );
        let tex = entry(
            &mut w,
            "color.pptex",
            AssetKind::Texture,
            encode_texture(&TextureAssetChunk {
                width: 1,
                height: 1,
                format: TexturePixelFormat::Rgba8UnormSrgb,
                mips: vec![vec![255; 4]],
            })
            .unwrap(),
        );
        let mat = entry(
            &mut w,
            "material.ppmat",
            AssetKind::Material,
            encode_material(&MaterialAssetChunk {
                albedo: Some(tex),
                ..Default::default()
            })
            .unwrap(),
        );
        let skin = entry(
            &mut w,
            "skin.ppsk",
            AssetKind::Skeleton,
            encode_skeleton(&SkeletonAssetChunk {
                name: "skin".into(),
                joints: vec![SkeletonJoint::default()],
            })
            .unwrap(),
        );
        let binding = SceneAssetBindings {
            meshes: vec![MeshAssetBinding {
                mesh,
                material: mat,
                lods: vec![],
            }],
            nodes: vec![SceneNodeBinding {
                node_index: 0,
                meshes: vec![mesh],
                skeleton: Some(skin),
            }],
            skeletons: vec![skin],
            animations: vec![],
        };
        entry(
            &mut w,
            "mesh.ppbindings",
            AssetKind::Scene,
            encode_scene_bindings(&binding).unwrap(),
        );
        let world = BakedWorld {
            version: 1,
            cell_size: 10.0,
            chunks: vec![
                BakedWorldChunk {
                    coord: [25_000, -25_000],
                    terrain: Some(BakedTerrain {
                        heightfield: ground,
                        sample_spacing: 5.0,
                    }),
                    visual_assets: vec![shared, mesh],
                    active_assets: vec![active_a],
                },
                BakedWorldChunk {
                    coord: [25_001, -25_000],
                    terrain: Some(BakedTerrain {
                        heightfield: ground,
                        sample_spacing: 5.0,
                    }),
                    visual_assets: vec![shared, mesh],
                    active_assets: vec![active_b],
                },
            ],
        };
        let table = entry(
            &mut w,
            "map.ppworld",
            AssetKind::Raw,
            serde_json::to_vec(&world).unwrap(),
        );
        (
            PakSceneBundle::from_bytes(Arc::from(w.finish().unwrap())).unwrap(),
            table,
            shared,
            active_a,
            active_b,
        )
    }

    #[test]
    fn sparse_world_streams_real_chunks_shared_assets_and_world_relative_cdlod() {
        let (bundle, table, shared, a, b) = fixture();
        let manifest = BakedWorld::from_pack(&bundle, table).unwrap();
        let encoded = manifest.to_json(&bundle).unwrap();
        let json = String::from_utf8(encoded).unwrap();
        assert!(json.contains(&format!(r#""{shared}""#)));
        assert!(
            BakedWorld::from_json(
                json.replace(&format!(r#""{shared}""#), "1").as_bytes(),
                &bundle
            )
            .is_err()
        );
        let mut backwards = manifest.clone();
        backwards.chunks.reverse();
        assert_eq!(
            manifest.to_json(&bundle).unwrap(),
            backwards.to_json(&bundle).unwrap()
        );
        let mut world = BakedWorldLoader::new(manifest, bundle, 10_000, 5.0, 15.0, 25.0).unwrap();
        let ca = ChunkCoord::new(25_000, -25_000);
        let cb = ChunkCoord::new(25_001, -25_000);
        let (x, z) = ca.center_world(10.0);
        let report = world.update(x, z).unwrap();
        assert_eq!(report.transitions.activated, [ca]);
        assert_eq!(report.transitions.visual_loaded, [cb]);
        assert_eq!(world.resident_chunks().count(), 2);
        assert_eq!(world.resolver().ref_count(shared), 2);
        for name in ["mesh.ppmesh", "material.ppmat", "color.pptex", "skin.ppsk"] {
            assert_eq!(
                world.resolver().ref_count(AssetId::from_path(name)),
                2,
                "{name}"
            );
        }
        assert_eq!(world.resolver().ref_count(a), 1);
        assert_eq!(world.resolver().ref_count(b), 0);
        let view = world.terrain_view(ca, [x, z]).unwrap().unwrap();
        assert_eq!(view.center_world, [x, z]);
        assert_eq!(
            view.patches,
            view.terrain.cdlod_patches([0.0, 0.0]).unwrap()
        );
        let before = world.resolver().used_bytes();
        assert!(world.update(f64::NAN, z).is_err());
        assert_eq!(world.resolver().used_bytes(), before);
        let report = world.update(x + 10.0, z).unwrap();
        assert_eq!(report.transitions.activated, [cb]);
        assert_eq!(report.transitions.downgraded_to_visual, [ca]);
        assert_eq!(world.resolver().ref_count(shared), 2);
        for name in ["mesh.ppmesh", "material.ppmat", "color.pptex", "skin.ppsk"] {
            assert_eq!(
                world.resolver().ref_count(AssetId::from_path(name)),
                2,
                "{name}"
            );
        }
        assert_eq!(world.resolver().ref_count(a), 0);
        assert_eq!(world.resolver().ref_count(b), 1);
        // A lower budget does not invalidate live chunks. Teleporting away is
        // always able to release its ownership even if currently over budget.
        world.set_budget(0);
        let report = world.update(x + 1000.0, z).unwrap();
        assert_eq!(report.transitions.unloaded, [ca, cb]);
        assert_eq!(world.resident_chunks().count(), 0);
        assert_eq!(world.resolver().ref_count(shared), 0);
        assert_eq!(world.resolver().used_bytes(), 0);
        assert!(report.streaming.evicted.iter().any(|e| e.id == shared));
    }

    #[test]
    fn resident_terrain_borrows_actual_payload_and_tolerated_extent() {
        let (bundle, table, _, _, _) = fixture();
        let mut manifest = BakedWorld::from_pack(&bundle, table).unwrap();
        let ca = ChunkCoord::new(25_000, -25_000);
        let spacing = f32::from_bits(5.0f32.to_bits() + 1);
        let chunk = manifest
            .chunks
            .iter_mut()
            .find(|c| chunk_coord(c) == ca)
            .unwrap();
        chunk.terrain.as_mut().unwrap().sample_spacing = spacing;
        let mut world = BakedWorldLoader::new(manifest, bundle, 10_000, 5., 15., 25.).unwrap();
        assert!(world.resident_terrain(ca).unwrap().is_none());
        let (x, z) = ca.center_world(10.);
        world.update(x, z).unwrap();
        let source = world.resident_terrain(ca).unwrap().unwrap();
        assert_eq!(source.center_world, [x, z]);
        assert_eq!(
            (source.width, source.depth, source.sample_spacing),
            (3, 3, spacing)
        );
        assert_eq!(
            source.corner_world,
            [x - f64::from(spacing), z - f64::from(spacing)]
        );
        assert_ne!(source.corner_world, [x - 5., z - 5.]);
        let Some(CookedAsset::Heightfield(decoded)) = world.resolver().asset(source.heightfield)
        else {
            panic!("missing decoded heightfield")
        };
        assert_eq!(source.heights.as_ptr(), decoded.heights.as_ptr());
        assert_eq!(source.heights.len(), 9);
        let id = source.heightfield;
        world.update(x + 10., z).unwrap();
        assert_eq!(world.state_of(ca), ChunkState::Visual);
        assert!(world.resident_terrain(ca).unwrap().is_some());
        assert!(world.resolver().ref_count(id) > 0);
        world.update(x + 1000., z).unwrap();
        assert!(world.resident_terrain(ca).unwrap().is_none());
        println!(
            "actual borrowed height samples and non-nominal f64 corner, Active/Visual/Unloaded ownership"
        );
    }
    #[test]
    fn bad_world_metadata_or_insufficient_budget_never_commits_chunk_state() {
        let (bundle, table, _, _, _) = fixture();
        let manifest = BakedWorld::from_pack(&bundle, table).unwrap();
        let mut invalid_world = manifest.clone();
        invalid_world.chunks.push(invalid_world.chunks[0].clone());
        assert!(invalid_world.validate(&bundle).is_err());
        let mut invalid_world = manifest.clone();
        invalid_world.chunks[0]
            .terrain
            .as_mut()
            .unwrap()
            .sample_spacing = 2.0;
        let (x, z) = ChunkCoord::new(25_000, -25_000).center_world(10.0);
        let mut invalid_loader =
            BakedWorldLoader::new(invalid_world, bundle, 10_000, 5.0, 15.0, 25.0).unwrap();
        assert!(invalid_loader.update(x, z).is_err());
        assert_eq!(invalid_loader.resident_chunks().count(), 0);
        assert_eq!(invalid_loader.resolver().resident_count(), 0);
        let (bundle, table, _, _, _) = fixture();
        let manifest = BakedWorld::from_pack(&bundle, table).unwrap();
        let mut tiny = BakedWorldLoader::new(manifest, bundle, 1, 5.0, 15.0, 25.0).unwrap();
        assert!(tiny.update(x, z).is_err());
        assert_eq!(tiny.resident_chunks().count(), 0);
        assert_eq!(tiny.resolver().used_bytes(), 0);
    }

    #[test]
    fn v1_world_wire_stays_byte_compatible() {
        let old = r#"{"version":1,"cell_size":10.0,"chunks":[{"coord":[-1,2],"terrain":null,"visual_assets":["00000000000000000000000000000001"],"active_assets":[]}]}"#;
        let world: BakedWorld = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&world).unwrap(), old);
        let shared: BakedWorldData = serde_json::from_str(old).unwrap();
        assert_eq!(serde_json::to_string(&shared).unwrap(), old);
    }
    /// Optional explicit cross-crate CLI acceptance; ordinary workspace tests
    /// exercise the same loader with the local fixture above.
    #[test]
    #[ignore = "run with PLAYPILOT_WORLD_ACCEPTANCE_PACK from pp-cook CLI integration test"]
    fn accepts_cli_baked_external_world() {
        let path = std::env::var_os("PLAYPILOT_WORLD_ACCEPTANCE_PACK").expect("CLI pack path");
        let bytes = std::fs::read(path).expect("read CLI pack");
        let bundle = PakSceneBundle::from_bytes(std::sync::Arc::from(bytes)).unwrap();
        let table = AssetId::from_path("map.ppworld");
        let world = BakedWorld::from_pack(&bundle, table).unwrap();
        assert_eq!(world.chunks.len(), 2);
        let mut loader = BakedWorldLoader::new(world, bundle, 10_000_000, 5., 15., 25.).unwrap();
        let a = ChunkCoord::new(25000, -25000);
        let b = ChunkCoord::new(25001, -25000);
        let shared = AssetId::from_path("scene/actor.glb.ppbindings");
        let (x, z) = a.center_world(10.);
        let report = loader.update(x, z).unwrap();
        assert_eq!(report.transitions.activated, [a]);
        assert_eq!(report.transitions.visual_loaded, [b]);
        assert_eq!(loader.resolver().ref_count(shared), 2);
        assert!(loader.terrain_view(a, [x, z]).unwrap().is_some());
        assert_eq!(
            loader.update(x + 10., z).unwrap().transitions.activated,
            [b]
        );
        loader.set_budget(0);
        assert_eq!(
            loader.update(x + 1000., z).unwrap().transitions.unloaded,
            [a, b]
        );
        assert_eq!(loader.resolver().used_bytes(), 0);
        println!(
            "CLI pack: 2 chunks; shared binding pins 2; terrain CDLOD available; final logical residency 0"
        );
    }
}
