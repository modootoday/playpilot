//! Canonical v1 baked world metadata shared by offline and runtime consumers.

use crate::{AssetId, AssetKind, PakSceneBundle};
use pp_base::{EngineError, EngineResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
pub const BAKED_WORLD_VERSION: u32 = 1;
pub const MAX_TABLE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_WORLD_CHUNKS: usize = 65_536;
pub const MAX_WORLD_ASSET_REFS: usize = 262_144;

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
pub struct BakedWorldData {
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

impl BakedWorldData {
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
            let coord = chunk.coord;
            let [x, z] = coord.map(|v| (f64::from(v) + 0.5) * self.cell_size);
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

    /// Sorts only unordered metadata, retaining authored chunk membership.
    pub fn canonicalize(&mut self) {
        self.chunks.sort_by_key(|chunk| chunk.coord);
        for chunk in &mut self.chunks {
            chunk.visual_assets.sort();
            chunk.active_assets.sort();
        }
    }
}

/// Terrain grids cover exactly one centered world cell.
pub fn validate_terrain_footprint(
    width: u32,
    depth: u32,
    sample_spacing: f32,
    cell_size: f64,
) -> EngineResult<()> {
    let extent = |samples: u32| f64::from(samples.saturating_sub(1)) * f64::from(sample_spacing);
    let fits = |v: f64| v.is_finite() && (v - cell_size).abs() <= cell_size * 1e-6;
    if !sample_spacing.is_finite()
        || sample_spacing <= 0.0
        || !cell_size.is_finite()
        || cell_size <= 0.0
        || width < 2
        || depth < 2
        || !fits(extent(width))
        || !fits(extent(depth))
    {
        return Err(invalid(
            "heightfield footprint must match baked chunk cell size",
        ));
    }
    Ok(())
}
