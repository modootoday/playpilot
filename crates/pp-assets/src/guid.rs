//! Deterministic 128-bit asset identifiers, asset kind tags, and bidirectional
//! logical-path registry.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use pp_base::hash::{fnv1a_64, fnv1a_64_extend};
use pp_base::{EngineError, EngineResult};
use serde::{Deserialize, Serialize};

/// Domain separator mixed into the low 64 bits of [`AssetId::from_path`].
const ID_LO_DOMAIN: &[u8] = b"pp-asset-id-lo\0";

/// Normalizes a logical asset path into canonical forward-slash form.
///
/// Replaces backslashes with `/`, strips leading `/` and `./` prefixes, and
/// collapses consecutive `/` separators so path hashing is platform-independent.
pub fn normalize_logical_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut prev_slash = true;
    for ch in path.chars() {
        let normalized = if ch == '\\' { '/' } else { ch };
        if normalized == '/' {
            if !prev_slash {
                out.push('/');
                prev_slash = true;
            }
        } else {
            out.push(normalized);
            prev_slash = false;
        }
    }
    let mut trimmed = out.as_str();
    while let Some(rest) = trimmed.strip_prefix("./") {
        trimmed = rest;
    }
    while let Some(rest) = trimmed.strip_suffix('/') {
        trimmed = rest;
    }
    trimmed.to_owned()
}

/// Deterministic 128-bit asset identifier.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct AssetId(pub u128);

impl AssetId {
    /// Nil/sentinel identifier with value zero.
    pub const NIL: Self = Self(0);

    /// Constructs an identifier from a raw 128-bit integer.
    #[inline]
    pub const fn new(raw: u128) -> Self {
        Self(raw)
    }

    /// Derives a deterministic identifier from a logical asset path using
    /// dual domain-separated 64-bit FNV-1a hashes from `pp-base`.
    pub fn from_path(logical_path: &str) -> Self {
        let normalized = normalize_logical_path(logical_path);
        let bytes = normalized.as_bytes();
        let hi = fnv1a_64(bytes);
        let lo = fnv1a_64_extend(fnv1a_64(ID_LO_DOMAIN), bytes);
        Self((u128::from(hi) << 64) | u128::from(lo))
    }

    /// Returns the raw 128-bit integer value.
    #[inline]
    pub const fn as_u128(self) -> u128 {
        self.0
    }

    /// Returns `true` if this identifier is [`Self::NIL`].
    #[inline]
    pub const fn is_nil(self) -> bool {
        self.0 == 0
    }

    /// Encodes the identifier as 16 little-endian bytes.
    #[inline]
    pub const fn to_le_bytes(self) -> [u8; 16] {
        self.0.to_le_bytes()
    }

    /// Decodes an identifier from 16 little-endian bytes.
    #[inline]
    pub const fn from_le_bytes(bytes: [u8; 16]) -> Self {
        Self(u128::from_le_bytes(bytes))
    }
}

impl fmt::Display for AssetId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:032x}", self.0)
    }
}

impl FromStr for AssetId {
    type Err = EngineError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(EngineError::InvalidArgument(format!(
                "invalid AssetId hex string (expected 32 hex digits): {s}"
            )));
        }
        let raw = u128::from_str_radix(s, 16)
            .map_err(|e| EngineError::InvalidArgument(format!("invalid AssetId hex: {e}")))?;
        Ok(Self(raw))
    }
}

/// Canonical asset category stored in `.pppak` tables of contents and registries.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AssetKind {
    Mesh = 0,
    Texture = 1,
    Shader = 2,
    Heightfield = 3,
    Scene = 4,
    Script = 5,
    Audio = 6,
    Manifest = 7,
    Raw = 8,
    Skeleton = 9,
    Animation = 10,
    Material = 11,
}

impl AssetKind {
    /// Returns the compact binary tag for this kind.
    #[inline]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Decodes a compact binary tag into an [`AssetKind`].
    #[inline]
    pub const fn from_u8(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Mesh),
            1 => Some(Self::Texture),
            2 => Some(Self::Shader),
            3 => Some(Self::Heightfield),
            4 => Some(Self::Scene),
            5 => Some(Self::Script),
            6 => Some(Self::Audio),
            7 => Some(Self::Manifest),
            8 => Some(Self::Raw),
            9 => Some(Self::Skeleton),
            10 => Some(Self::Animation),
            11 => Some(Self::Material),
            _ => None,
        }
    }

    /// Returns a stable lowercase name for diagnostics and tooling.
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mesh => "mesh",
            Self::Texture => "texture",
            Self::Shader => "shader",
            Self::Heightfield => "heightfield",
            Self::Scene => "scene",
            Self::Script => "script",
            Self::Audio => "audio",
            Self::Manifest => "manifest",
            Self::Raw => "raw",
            Self::Skeleton => "skeleton",
            Self::Animation => "animation",
            Self::Material => "material",
        }
    }
}

impl TryFrom<u8> for AssetKind {
    type Error = EngineError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::from_u8(value)
            .ok_or_else(|| EngineError::CorruptData(format!("unknown AssetKind tag: {value}")))
    }
}

impl fmt::Display for AssetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
struct RegistryEntry {
    path: String,
    kind: AssetKind,
}

/// Deterministic bidirectional map between logical asset paths and [`AssetId`]s.
#[derive(Debug, Default, Clone)]
pub struct AssetRegistry {
    by_id: BTreeMap<AssetId, RegistryEntry>,
    by_path: BTreeMap<String, AssetId>,
}

impl AssetRegistry {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a logical path using its deterministic [`AssetId::from_path`].
    ///
    /// Re-registering the same normalized path updates its kind and returns the
    /// existing identifier. Hash collisions with a different path fail with
    /// [`EngineError::Internal`].
    pub fn register(&mut self, logical_path: &str, kind: AssetKind) -> EngineResult<AssetId> {
        let normalized = normalize_logical_path(logical_path);
        let id = AssetId::from_path(&normalized);
        self.register_normalized(id, normalized, kind)?;
        Ok(id)
    }

    /// Registers an explicit [`AssetId`] paired with a logical path.
    ///
    /// Rejects conflicting mappings where either the ID is already bound to a
    /// different path or the path is already bound to a different ID.
    pub fn register_with_id(
        &mut self,
        id: AssetId,
        logical_path: &str,
        kind: AssetKind,
    ) -> EngineResult<()> {
        let normalized = normalize_logical_path(logical_path);
        self.register_normalized(id, normalized, kind)
    }

    fn register_normalized(
        &mut self,
        id: AssetId,
        normalized: String,
        kind: AssetKind,
    ) -> EngineResult<()> {
        if let Some(existing_id) = self.by_path.get(&normalized)
            && *existing_id != id
        {
            return Err(EngineError::InvalidArgument(format!(
                "path '{normalized}' already registered under id {existing_id}, cannot rebind to {id}"
            )));
        }
        if let Some(existing) = self.by_id.get(&id)
            && existing.path != normalized
        {
            return Err(EngineError::Internal(format!(
                "AssetId collision for {id}: '{}' vs '{normalized}'",
                existing.path
            )));
        }
        self.by_path.insert(normalized.clone(), id);
        self.by_id.insert(
            id,
            RegistryEntry {
                path: normalized,
                kind,
            },
        );
        Ok(())
    }

    /// Looks up the identifier associated with `logical_path`.
    pub fn get_id(&self, logical_path: &str) -> Option<AssetId> {
        let normalized = normalize_logical_path(logical_path);
        self.by_path.get(&normalized).copied()
    }

    /// Looks up the normalized logical path associated with `id`.
    pub fn get_path(&self, id: AssetId) -> Option<&str> {
        self.by_id.get(&id).map(|e| e.path.as_str())
    }

    /// Looks up the [`AssetKind`] associated with `id`.
    pub fn get_kind(&self, id: AssetId) -> Option<AssetKind> {
        self.by_id.get(&id).map(|e| e.kind)
    }

    /// Removes an entry by identifier, returning its normalized logical path.
    pub fn remove_by_id(&mut self, id: AssetId) -> Option<String> {
        let entry = self.by_id.remove(&id)?;
        self.by_path.remove(&entry.path);
        Some(entry.path)
    }

    /// Removes an entry by logical path, returning its identifier.
    pub fn remove_by_path(&mut self, logical_path: &str) -> Option<AssetId> {
        let normalized = normalize_logical_path(logical_path);
        let id = self.by_path.remove(&normalized)?;
        self.by_id.remove(&id);
        Some(id)
    }

    /// Returns `true` if `id` is registered.
    pub fn contains_id(&self, id: AssetId) -> bool {
        self.by_id.contains_key(&id)
    }

    /// Returns `true` if `logical_path` is registered.
    pub fn contains_path(&self, logical_path: &str) -> bool {
        let normalized = normalize_logical_path(logical_path);
        self.by_path.contains_key(&normalized)
    }

    /// Number of registered entries.
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Returns `true` if no assets are registered.
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Iterates over all entries in ascending [`AssetId`] order.
    pub fn iter(&self) -> impl Iterator<Item = (AssetId, &str, AssetKind)> {
        self.by_id
            .iter()
            .map(|(id, entry)| (*id, entry.path.as_str(), entry.kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn normalize_logical_path_handles_separators_and_prefixes() {
        assert_eq!(
            normalize_logical_path("./models\\\\hero//body.mesh"),
            "models/hero/body.mesh"
        );
        assert_eq!(
            normalize_logical_path("/textures/albedo.png/"),
            "textures/albedo.png"
        );
        assert_eq!(
            normalize_logical_path("shaders/pbr.wgsl"),
            "shaders/pbr.wgsl"
        );
    }

    #[test]
    fn from_path_is_deterministic_and_normalized() {
        let a = AssetId::from_path("models/hero.mesh");
        let b = AssetId::from_path("./models\\hero.mesh");
        let c = AssetId::from_path("models/enemy.mesh");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(!a.is_nil());
    }

    #[test]
    fn asset_id_hex_rejects_invalid_strings() {
        assert!("".parse::<AssetId>().is_err());
        assert!("1234".parse::<AssetId>().is_err());
        assert!(
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
                .parse::<AssetId>()
                .is_err()
        );
        assert!(
            "+0000000000000000000000000000001"
                .parse::<AssetId>()
                .is_err()
        );
    }

    #[test]
    fn asset_kind_round_trips_all_variants() {
        let all = [
            AssetKind::Mesh,
            AssetKind::Texture,
            AssetKind::Shader,
            AssetKind::Heightfield,
            AssetKind::Scene,
            AssetKind::Script,
            AssetKind::Audio,
            AssetKind::Manifest,
            AssetKind::Raw,
            AssetKind::Skeleton,
            AssetKind::Animation,
            AssetKind::Material,
        ];
        for kind in all {
            assert_eq!(AssetKind::from_u8(kind.to_u8()), Some(kind));
            assert_eq!(AssetKind::try_from(kind.to_u8()), Ok(kind));
            assert_eq!(kind.to_string(), kind.as_str());
        }
        assert_eq!(AssetKind::from_u8(12), None);
        assert!(AssetKind::try_from(255).is_err());
    }

    #[test]
    fn registry_bidirectional_operations() {
        let mut reg = AssetRegistry::new();
        assert!(reg.is_empty());

        let id = reg
            .register("textures\\brick.png", AssetKind::Texture)
            .expect("register succeeds");
        assert_eq!(reg.len(), 1);
        assert_eq!(reg.get_id("textures/brick.png"), Some(id));
        assert_eq!(reg.get_path(id), Some("textures/brick.png"));
        assert_eq!(reg.get_kind(id), Some(AssetKind::Texture));

        // Conflicting explicit id for the same path must fail.
        assert!(
            reg.register_with_id(AssetId(42), "textures/brick.png", AssetKind::Raw)
                .is_err()
        );
        // Conflicting path for the same id must fail.
        assert!(
            reg.register_with_id(id, "textures/other.png", AssetKind::Texture)
                .is_err()
        );

        assert_eq!(reg.remove_by_path("textures/brick.png"), Some(id));
        assert!(reg.is_empty());
        assert_eq!(reg.get_path(id), None);
    }

    proptest! {
        #[test]
        fn asset_id_hex_round_trips(raw in any::<u128>()) {
            let id = AssetId::new(raw);
            let formatted = id.to_string();
            prop_assert_eq!(formatted.len(), 32);
            let parsed: AssetId = formatted.parse().expect("valid hex parses");
            prop_assert_eq!(parsed, id);

            let upper = formatted.to_ascii_uppercase();
            let parsed_upper: AssetId = upper.parse().expect("uppercase hex parses");
            prop_assert_eq!(parsed_upper, id);

            let bytes = id.to_le_bytes();
            prop_assert_eq!(AssetId::from_le_bytes(bytes), id);
        }
    }
}
