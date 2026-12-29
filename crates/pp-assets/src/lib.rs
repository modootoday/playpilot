//! Asset identification, deterministic binary containers, heightfield codecs,
//! LRU memory budgeting, and priority streaming for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod budget;
pub mod guid;
pub mod heightfield;
pub mod mesh_codec;
pub mod pak;
pub mod stream;
pub mod tex_codec;

pub use budget::LruBudget;
pub use guid::{AssetId, AssetKind, AssetRegistry, normalize_logical_path};
pub use heightfield::{
    HEIGHTFIELD_CHECKSUM_SIZE, HEIGHTFIELD_HEADER_SIZE, HEIGHTFIELD_MAGIC, HEIGHTFIELD_VERSION,
    HeightfieldChunk, decode_heightfield, encode_heightfield,
};
pub use mesh_codec::{
    MAX_MESH_INDICES, MAX_MESH_NAME_BYTES, MAX_MESH_VERTICES, MESH_CHECKSUM_SIZE, MESH_HEADER_SIZE,
    MESH_MAGIC, MESH_VERSION, MESH_VERTEX_STRIDE, MeshAssetChunk, MeshVertex, decode_mesh,
    encode_mesh,
};
pub use pak::{PAK_HEADER_SIZE, PAK_MAGIC, PAK_VERSION, PakEntry, PakReader, PakWriter};
pub use stream::{HotReloadEvent, NoopReloadSource, ReloadSource, StepReport, StreamingLoader};
pub use tex_codec::{
    MAX_TEX_DIMENSION, TEX_CHECKSUM_SIZE, TEX_HEADER_SIZE, TEX_MAGIC, TEX_VERSION,
    TextureAssetChunk, TexturePixelFormat, decode_texture, encode_texture, full_mip_count,
    generate_rgba8_mipmaps,
};
