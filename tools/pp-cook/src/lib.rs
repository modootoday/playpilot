//! Offline deterministic asset cooker library and CLI support for PlayPilot.
//!
//! All binary container layouts, heightfield codecs, asset identifiers, and
//! FNV-1a checksums are reused directly from `pp-assets` and `pp-base`.

#![forbid(unsafe_code)]

pub mod cooker;
pub mod gltf_cook;
pub mod lod;
pub mod manifest;
pub mod retarget;

pub use lod::generate_mesh_lods;
pub use retarget::{retarget_clip, validate_clip_binding};

pub use cooker::{
    CookConfig, CookReport, PakInspectionEntry, VerifyReport, cook_directory, extract_world_file,
    inspect_pak_file, verify_pak_file,
};
pub use gltf_cook::{
    CookedGltfScene, CookedNodeBinding, CookedTextureAsset, cook_gltf_bytes, cook_gltf_file,
    cook_png_bytes,
};
pub use manifest::{
    AssetEntryManifest, BossManifest, CombatManifest, CookManifest, HeightfieldManifest,
    MANIFEST_SCHEMA_VERSION, WorldManifest, validate_logical_path,
};
