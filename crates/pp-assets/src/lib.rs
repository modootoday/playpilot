//! Asset identification, deterministic binary containers, heightfield codecs,
//! LRU memory budgeting, and priority streaming for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod budget;
pub mod guid;
pub mod heightfield;
pub mod pak;
pub mod stream;

pub use budget::LruBudget;
pub use guid::{AssetId, AssetKind, AssetRegistry, normalize_logical_path};
pub use heightfield::{
    HEIGHTFIELD_CHECKSUM_SIZE, HEIGHTFIELD_HEADER_SIZE, HEIGHTFIELD_MAGIC, HEIGHTFIELD_VERSION,
    HeightfieldChunk, decode_heightfield, encode_heightfield,
};
pub use pak::{PAK_HEADER_SIZE, PAK_MAGIC, PAK_VERSION, PakEntry, PakReader, PakWriter};
pub use stream::{HotReloadEvent, NoopReloadSource, ReloadSource, StepReport, StreamingLoader};
