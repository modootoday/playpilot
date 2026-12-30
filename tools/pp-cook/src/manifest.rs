//! Engine-agnostic canonical manifest schemas and validation for `pp-cook`.
//!
//! All manifest inputs use a clean-room `MIT OR Apache-2.0` JSON schema tagged
//! by `"schema": "world" | "combat" | "boss" | "heightfield"`.

use std::collections::BTreeSet;

use pp_assets::{AssetKind, encode_heightfield, normalize_logical_path};
use pp_base::{EngineError, EngineResult};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Supported schema version for all canonical cooker manifests.
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Validates and normalizes a relative logical asset path.
///
/// Rejects empty paths, absolute paths, drive-letter prefixes, and `..`
/// traversal segments.
pub fn validate_logical_path(path: &str) -> EngineResult<String> {
    let raw = path.trim();
    if raw.is_empty() {
        return Err(EngineError::InvalidArgument(
            "logical asset path must not be empty".to_owned(),
        ));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(EngineError::InvalidArgument(format!(
            "logical asset path must be relative: '{path}'"
        )));
    }
    if raw.len() >= 2 && raw.as_bytes()[0].is_ascii_alphabetic() && raw.as_bytes()[1] == b':' {
        return Err(EngineError::InvalidArgument(format!(
            "logical asset path must not contain a drive prefix: '{path}'"
        )));
    }

    let normalized = normalize_logical_path(raw);
    if normalized.is_empty() {
        return Err(EngineError::InvalidArgument(format!(
            "logical asset path normalizes to empty string: '{path}'"
        )));
    }
    for segment in normalized.split('/') {
        if segment == ".." {
            return Err(EngineError::InvalidArgument(format!(
                "logical asset path must not contain parent traversal '..': '{path}'"
            )));
        }
    }
    Ok(normalized)
}

fn serialize_asset_kind<S>(kind: &AssetKind, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    serializer.serialize_str(kind.as_str())
}

fn deserialize_asset_kind<'de, D>(deserializer: D) -> Result<AssetKind, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    match raw.to_ascii_lowercase().as_str() {
        "mesh" => Ok(AssetKind::Mesh),
        "texture" => Ok(AssetKind::Texture),
        "shader" => Ok(AssetKind::Shader),
        "heightfield" => Ok(AssetKind::Heightfield),
        "scene" => Ok(AssetKind::Scene),
        "script" => Ok(AssetKind::Script),
        "audio" => Ok(AssetKind::Audio),
        "manifest" => Ok(AssetKind::Manifest),
        "raw" => Ok(AssetKind::Raw),
        "skeleton" => Ok(AssetKind::Skeleton),
        "animation" => Ok(AssetKind::Animation),
        "material" => Ok(AssetKind::Material),
        other => Err(serde::de::Error::custom(format!(
            "unknown asset kind '{other}'"
        ))),
    }
}

/// Asset reference declared inside a canonical manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetEntryManifest {
    pub path: String,
    #[serde(
        serialize_with = "serialize_asset_kind",
        deserialize_with = "deserialize_asset_kind"
    )]
    pub kind: AssetKind,
    #[serde(default)]
    pub tags: Vec<String>,
}

impl AssetEntryManifest {
    /// Validates this entry and returns its normalized logical path.
    pub fn validate(&self) -> EngineResult<String> {
        let normalized = validate_logical_path(&self.path)?;
        for tag in &self.tags {
            if tag.trim().is_empty() {
                return Err(EngineError::InvalidArgument(format!(
                    "asset entry '{normalized}' contains an empty tag"
                )));
            }
        }
        Ok(normalized)
    }
}

/// Canonical world definition manifest (`"schema": "world"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldManifest {
    pub schema_version: u32,
    pub world_id: String,
    pub title: String,
    #[serde(default)]
    pub cell_size_meters: Option<f64>,
    #[serde(default)]
    pub assets: Vec<AssetEntryManifest>,
}

impl WorldManifest {
    /// Validates schema version, identifiers, dimensions, and asset references.
    pub fn validate(&self) -> EngineResult<()> {
        validate_schema_version("world", self.schema_version)?;
        validate_non_empty("world_id", &self.world_id)?;
        validate_non_empty("title", &self.title)?;
        if let Some(cell_size) = self.cell_size_meters
            && (!cell_size.is_finite() || cell_size <= 0.0)
        {
            return Err(EngineError::InvalidArgument(format!(
                "world cell_size_meters must be finite and > 0, got {cell_size}"
            )));
        }
        validate_asset_entries("world", &self.assets)
    }
}

/// Canonical combat profile manifest (`"schema": "combat"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatManifest {
    pub schema_version: u32,
    pub profile_id: String,
    #[serde(default)]
    pub tick_rate_hz: Option<u32>,
    #[serde(default)]
    pub assets: Vec<AssetEntryManifest>,
}

impl CombatManifest {
    /// Validates schema version, identifiers, tick rate, and asset references.
    pub fn validate(&self) -> EngineResult<()> {
        validate_schema_version("combat", self.schema_version)?;
        validate_non_empty("profile_id", &self.profile_id)?;
        if let Some(tick_rate) = self.tick_rate_hz
            && tick_rate == 0
        {
            return Err(EngineError::InvalidArgument(
                "combat tick_rate_hz must be > 0".to_owned(),
            ));
        }
        validate_asset_entries("combat", &self.assets)
    }
}

/// Canonical boss encounter manifest (`"schema": "boss"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BossManifest {
    pub schema_version: u32,
    pub boss_id: String,
    pub display_name: String,
    pub phase_count: u32,
    #[serde(default)]
    pub assets: Vec<AssetEntryManifest>,
}

impl BossManifest {
    /// Validates schema version, identifiers, phase count, and asset references.
    pub fn validate(&self) -> EngineResult<()> {
        validate_schema_version("boss", self.schema_version)?;
        validate_non_empty("boss_id", &self.boss_id)?;
        validate_non_empty("display_name", &self.display_name)?;
        if self.phase_count == 0 {
            return Err(EngineError::InvalidArgument(
                "boss phase_count must be >= 1".to_owned(),
            ));
        }
        validate_asset_entries("boss", &self.assets)
    }
}

/// Canonical heightfield source manifest (`"schema": "heightfield"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeightfieldManifest {
    pub schema_version: u32,
    pub width: u32,
    pub depth: u32,
    #[serde(default)]
    pub cell_size_meters: Option<f32>,
    pub heights: Vec<f32>,
}

impl HeightfieldManifest {
    /// Validates dimensions, cell size, finite values, and exact sample count.
    pub fn validate(&self) -> EngineResult<()> {
        validate_schema_version("heightfield", self.schema_version)?;
        if self.width == 0 || self.depth == 0 {
            return Err(EngineError::InvalidArgument(format!(
                "heightfield dimensions must be non-zero, got {}x{}",
                self.width, self.depth
            )));
        }
        if let Some(cell_size) = self.cell_size_meters
            && (!cell_size.is_finite() || cell_size <= 0.0)
        {
            return Err(EngineError::InvalidArgument(format!(
                "heightfield cell_size_meters must be finite and > 0, got {cell_size}"
            )));
        }
        let expected_count = (self.width as usize)
            .checked_mul(self.depth as usize)
            .ok_or_else(|| {
                EngineError::OutOfCapacity("heightfield sample count overflow".to_owned())
            })?;
        if self.heights.len() != expected_count {
            return Err(EngineError::InvalidArgument(format!(
                "heightfield sample count mismatch: expected {expected_count} for {}x{}, got {}",
                self.width,
                self.depth,
                self.heights.len()
            )));
        }
        for (idx, &value) in self.heights.iter().enumerate() {
            if !value.is_finite() {
                return Err(EngineError::InvalidArgument(format!(
                    "heightfield contains non-finite value at index {idx}: {value}"
                )));
            }
        }
        Ok(())
    }

    /// Validates this manifest and encodes it into a `.ppfh` binary chunk via `pp-assets`.
    pub fn cook_ppfh(&self) -> EngineResult<Vec<u8>> {
        self.validate()?;
        encode_heightfield(self.width, self.depth, &self.heights)
    }
}

/// Top-level tagged union of all canonical JSON inputs accepted by `pp-cook`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "schema", rename_all = "lowercase")]
pub enum CookManifest {
    World(WorldManifest),
    Combat(CombatManifest),
    Boss(BossManifest),
    Heightfield(HeightfieldManifest),
}

impl CookManifest {
    /// Parses and validates a canonical JSON manifest from UTF-8 bytes.
    pub fn parse_json(bytes: &[u8]) -> EngineResult<Self> {
        let manifest: Self = serde_json::from_slice(bytes)
            .map_err(|err| EngineError::InvalidArgument(format!("invalid manifest JSON: {err}")))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Validates all domain invariants for this manifest variant.
    pub fn validate(&self) -> EngineResult<()> {
        match self {
            Self::World(m) => m.validate(),
            Self::Combat(m) => m.validate(),
            Self::Boss(m) => m.validate(),
            Self::Heightfield(m) => m.validate(),
        }
    }

    /// Returns any referenced asset entries declared by this manifest.
    pub fn referenced_assets(&self) -> &[AssetEntryManifest] {
        match self {
            Self::World(m) => &m.assets,
            Self::Combat(m) => &m.assets,
            Self::Boss(m) => &m.assets,
            Self::Heightfield(_) => &[],
        }
    }
}

fn validate_schema_version(schema: &str, version: u32) -> EngineResult<()> {
    if version != MANIFEST_SCHEMA_VERSION {
        return Err(EngineError::InvalidArgument(format!(
            "unsupported {schema} schema_version: {version} (expected {MANIFEST_SCHEMA_VERSION})"
        )));
    }
    Ok(())
}

fn validate_non_empty(field: &str, value: &str) -> EngineResult<()> {
    if value.trim().is_empty() {
        return Err(EngineError::InvalidArgument(format!(
            "manifest field '{field}' must not be empty"
        )));
    }
    Ok(())
}

fn validate_asset_entries(schema: &str, entries: &[AssetEntryManifest]) -> EngineResult<()> {
    let mut seen = BTreeSet::new();
    for entry in entries {
        let normalized = entry.validate()?;
        if !seen.insert(normalized.clone()) {
            return Err(EngineError::InvalidArgument(format!(
                "duplicate asset entry '{normalized}' in {schema} manifest"
            )));
        }
    }
    Ok(())
}
