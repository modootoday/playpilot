//! Versioned baked chunk table and transactional, game-agnostic world loading.
//! The .ppworld JSON asset is stored as Raw in a pack; it references cooked IDs,
//! not authoring paths or a particular sample game.

use std::collections::{BTreeMap, BTreeSet};

use pp_assets::{
    AssetId, AssetKind, CookedAsset, PakSceneBundle, PakStreamingResolver, ResolverReport,
};
use pp_base::{EngineError, EngineResult};
use serde::{Deserialize, Serialize};

use crate::{
    ChunkCoord, ChunkState, HeightmapTerrain, StreamTransitions, WorldStreamer, cdlod::TerrainPatch,
};

pub const BAKED_WORLD_VERSION: u32 = 1;
const MAX_TABLE_BYTES: usize = 16 * 1024 * 1024;
const MAX_WORLD_CHUNKS: usize = 65_536;
const MAX_WORLD_ASSET_REFS: usize = 262_144;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakedTerrain {
    #[serde(with = "asset_hex")]
    pub heightfield: AssetId,
    /// World meters between adjacent heightfield samples.
    pub sample_spacing: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakedWorldChunk {
    pub coord: [i32; 2],
    #[serde(default)]
    pub terrain: Option<BakedTerrain>,
    #[serde(default, with = "asset_hex_list")]
    pub visual_assets: Vec<AssetId>,
    /// Additional dependencies while active (visual dependencies remain pinned).
    #[serde(default, with = "asset_hex_list")]
    pub active_assets: Vec<AssetId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BakedWorld {
    pub version: u32,
    pub cell_size: f64,
    pub chunks: Vec<BakedWorldChunk>,
}

// AssetId is 128 bits; decimal JSON numbers are lossy in JavaScript.
// The v1 world table uses the canonical 32-hex-digit text wire format.
mod asset_hex {
    use super::*;
    use serde::{Deserializer, Serializer};
    pub fn serialize<S: Serializer>(id: &AssetId, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(id)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<AssetId, D::Error> {
        let text = String::deserialize(d)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}
mod asset_hex_list {
    use super::*;
    use serde::{Deserializer, Serializer};
    pub fn serialize<S: Serializer>(ids: &[AssetId], s: S) -> Result<S::Ok, S::Error> {
        ids.iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<AssetId>, D::Error> {
        Vec::<String>::deserialize(d)?
            .into_iter()
            .map(|text| text.parse().map_err(serde::de::Error::custom))
            .collect()
    }
}

fn invalid(message: &str) -> EngineError {
    EngineError::InvalidArgument(message.into())
}

fn chunk_coord(chunk: &BakedWorldChunk) -> ChunkCoord {
    ChunkCoord::new(chunk.coord[0], chunk.coord[1])
}

fn is_runtime_asset(kind: AssetKind) -> bool {
    matches!(
        kind,
        AssetKind::Mesh
            | AssetKind::Texture
            | AssetKind::Material
            | AssetKind::Skeleton
            | AssetKind::Animation
            | AssetKind::Script
            | AssetKind::Scene
            | AssetKind::Heightfield
    )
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
        if self.version != BAKED_WORLD_VERSION
            || !self.cell_size.is_finite()
            || self.cell_size <= 0.0
            || self.chunks.len() > MAX_WORLD_CHUNKS
        {
            return Err(invalid(
                "invalid baked world version, cell size or chunk count",
            ));
        }
        let mut coords = BTreeSet::new();
        let mut total = 0usize;
        for chunk in &self.chunks {
            let coord = chunk_coord(chunk);
            let (x, z) = coord.center_world(self.cell_size);
            if !coords.insert(coord)
                || ![
                    x - self.cell_size * 0.5,
                    x + self.cell_size * 0.5,
                    z - self.cell_size * 0.5,
                    z + self.cell_size * 0.5,
                ]
                .into_iter()
                .all(f64::is_finite)
            {
                return Err(invalid("duplicate or out-of-range baked chunk coordinate"));
            }
            let mut seen = BTreeSet::new();
            if let Some(terrain) = &chunk.terrain {
                if !terrain.sample_spacing.is_finite()
                    || terrain.sample_spacing <= 0.0
                    || terrain.heightfield.0 == 0
                    || bundle
                        .entry(terrain.heightfield)
                        .is_none_or(|e| e.kind != AssetKind::Heightfield)
                {
                    return Err(invalid(
                        "invalid baked terrain spacing or heightfield reference",
                    ));
                }
                seen.insert(terrain.heightfield);
            }
            for &id in chunk.visual_assets.iter().chain(&chunk.active_assets) {
                if id.0 == 0
                    || !seen.insert(id)
                    || bundle.entry(id).is_none_or(|e| !is_runtime_asset(e.kind))
                {
                    return Err(invalid("duplicate or invalid baked chunk asset reference"));
                }
            }
            total = total
                .checked_add(seen.len())
                .filter(|&n| n <= MAX_WORLD_ASSET_REFS)
                .ok_or_else(|| {
                    EngineError::OutOfCapacity("too many baked world asset references".into())
                })?;
        }
        Ok(())
    }

    pub fn to_json(&self, bundle: &PakSceneBundle) -> EngineResult<Vec<u8>> {
        self.validate(bundle)?;
        let mut canonical = self.clone();
        canonical.chunks.sort_by_key(|chunk| chunk.coord);
        for chunk in &mut canonical.chunks {
            chunk.visual_assets.sort();
            chunk.active_assets.sort();
        }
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

#[derive(Debug)]
pub struct BakedWorldLoader {
    chunks: BTreeMap<ChunkCoord, BakedWorldChunk>,
    dependencies: BTreeMap<ChunkCoord, ChunkDependencies>,
    streamer: WorldStreamer,
    resolver: PakStreamingResolver,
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
        self.resolver.set_budget(bytes)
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
        let extent =
            |samples: u32| f64::from(samples.saturating_sub(1)) * f64::from(terrain.sample_spacing);
        let fits = |v: f64| v.is_finite() && (v - size).abs() <= size * 1e-6;
        if h.width < 2 || h.depth < 2 || !fits(extent(h.width)) || !fits(extent(h.depth)) {
            return Err(invalid(
                "heightfield footprint must match baked chunk cell size",
            ));
        }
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
            let old = self.chunk_assets(coord, old).unwrap_or(&empty);
            let new = self.chunk_assets(coord, new).unwrap_or(&empty);
            release.extend(old.difference(new).copied());
            acquire.extend(new.difference(old).copied());
        }
        let streaming = self.resolver.transition_pins(&release, &acquire)?;
        self.streamer = next;
        Ok(WorldLoadReport {
            transitions,
            streaming,
        })
    }

    /// Select CDLOD patches from absolute world-space camera coordinates.
    /// The returned transient CPU view is separate from the residency budget.
    pub fn terrain_view(
        &self,
        coord: ChunkCoord,
        camera_world: [f64; 2],
    ) -> EngineResult<Option<LoadedTerrainView>> {
        if self.state_of(coord) == ChunkState::Unloaded {
            return Ok(None);
        }
        let Some(meta) = self.chunks.get(&coord).and_then(|c| c.terrain.as_ref()) else {
            return Ok(None);
        };
        let Some(CookedAsset::Heightfield(h)) = self.resolver.asset(meta.heightfield) else {
            return Err(invalid("resident terrain payload missing"));
        };
        let (x, z) = coord.center_world(self.streamer.cell_size());
        let terrain = HeightmapTerrain::from_heights(
            h.width,
            h.depth,
            meta.sample_spacing,
            h.heights.clone(),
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
}
