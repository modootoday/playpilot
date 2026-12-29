//! Canonical `.pppak` binary container codec shared between runtime and cooker.
//!
//! Binary layout (all multi-byte integers are little-endian):
//! - Header (32 bytes):
//!   - `[0..4]`:   magic `b"PPAK"`
//!   - `[4..8]`:   format version `u32` (`1`)
//!   - `[8..12]`:  entry count `u32`
//!   - `[12..20]`: TOC byte offset `u64`
//!   - `[20..28]`: TOC byte length `u64`
//!   - `[28..32]`: FNV-1a 32-bit checksum over header `[0..28]` extended with TOC bytes
//! - Payload region (`[32..toc_offset]`): concatenated entry bytes sorted by [`AssetId`].
//! - TOC region (`[toc_offset..toc_offset + toc_length]`): entries sorted strictly
//!   by ascending [`AssetId`], each formatted as:
//!   - `id: [u8; 16]`
//!   - `kind: u8`
//!   - `flags: u8` (must be `0` in version `1`)
//!   - `name_len: u16`
//!   - `data_offset: u64`
//!   - `data_len: u64`
//!   - `data_checksum: u32` (FNV-1a 32-bit checksum of entry payload)
//!   - `name: [u8; name_len]` (UTF-8)

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use pp_base::hash::{fnv1a_32, fnv1a_32_extend};
use pp_base::{EngineError, EngineResult};

use crate::guid::{AssetId, AssetKind};

/// File magic for `.pppak` archives.
pub const PAK_MAGIC: [u8; 4] = *b"PPAK";
/// Current `.pppak` container format version.
pub const PAK_VERSION: u32 = 1;
/// Fixed header size in bytes.
pub const PAK_HEADER_SIZE: usize = 32;
/// Fixed prefix size of each TOC entry before its UTF-8 name bytes.
const TOC_ENTRY_FIXED_SIZE: usize = 16 + 1 + 1 + 2 + 8 + 8 + 4;
/// Offset of the header/TOC checksum within the header.
const HEADER_CHECKSUM_OFFSET: usize = 28;

/// Metadata describing a single entry inside a `.pppak` container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakEntry {
    pub id: AssetId,
    pub kind: AssetKind,
    pub name: String,
    pub offset: u64,
    pub len: u64,
    pub checksum: u32,
}

#[derive(Debug, Clone)]
struct PendingEntry {
    kind: AssetKind,
    name: String,
    bytes: Vec<u8>,
}

/// Deterministic builder for `.pppak` binary containers.
///
/// Entries are stored in a [`BTreeMap`] keyed by [`AssetId`], guaranteeing
/// byte-identical output regardless of insertion order.
#[derive(Debug, Default, Clone)]
pub struct PakWriter {
    entries: BTreeMap<AssetId, PendingEntry>,
}

impl PakWriter {
    /// Creates an empty writer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an asset entry to the container.
    ///
    /// Returns an error if `id` is duplicated or if `name` exceeds `u16::MAX` bytes.
    pub fn add_entry(
        &mut self,
        id: AssetId,
        kind: AssetKind,
        name: impl Into<String>,
        bytes: impl Into<Vec<u8>>,
    ) -> EngineResult<()> {
        let name = name.into();
        if name.len() > usize::from(u16::MAX) {
            return Err(EngineError::InvalidArgument(format!(
                "pak entry name exceeds {} bytes: {}",
                u16::MAX,
                name.len()
            )));
        }
        if self.entries.contains_key(&id) {
            return Err(EngineError::InvalidArgument(format!(
                "duplicate AssetId in pak writer: {id}"
            )));
        }
        self.entries.insert(
            id,
            PendingEntry {
                kind,
                name,
                bytes: bytes.into(),
            },
        );
        Ok(())
    }

    /// Number of entries currently staged in the writer.
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Serializes all staged entries into a deterministic `.pppak` byte buffer.
    pub fn finish(self) -> EngineResult<Vec<u8>> {
        let entry_count = u32::try_from(self.entries.len()).map_err(|_| {
            EngineError::OutOfCapacity("pak entry count exceeds u32::MAX".to_owned())
        })?;

        let mut payload_total: u64 = 0;
        let mut toc_total: u64 = 0;
        for entry in self.entries.values() {
            payload_total = payload_total
                .checked_add(entry.bytes.len() as u64)
                .ok_or_else(|| {
                    EngineError::OutOfCapacity("pak payload size overflow".to_owned())
                })?;
            let entry_toc_size = (TOC_ENTRY_FIXED_SIZE as u64)
                .checked_add(entry.name.len() as u64)
                .ok_or_else(|| EngineError::OutOfCapacity("pak TOC size overflow".to_owned()))?;
            toc_total = toc_total
                .checked_add(entry_toc_size)
                .ok_or_else(|| EngineError::OutOfCapacity("pak TOC size overflow".to_owned()))?;
        }

        let toc_offset = (PAK_HEADER_SIZE as u64)
            .checked_add(payload_total)
            .ok_or_else(|| EngineError::OutOfCapacity("pak TOC offset overflow".to_owned()))?;
        let total_size_u64 = toc_offset
            .checked_add(toc_total)
            .ok_or_else(|| EngineError::OutOfCapacity("pak total size overflow".to_owned()))?;
        let total_size = usize::try_from(total_size_u64).map_err(|_| {
            EngineError::OutOfCapacity("pak total size exceeds addressable memory".to_owned())
        })?;

        let mut out = Vec::with_capacity(total_size);
        out.resize(PAK_HEADER_SIZE, 0);

        let toc_capacity = usize::try_from(toc_total).map_err(|_| {
            EngineError::OutOfCapacity("pak TOC size exceeds addressable memory".to_owned())
        })?;
        let mut toc = Vec::with_capacity(toc_capacity);

        for (id, entry) in &self.entries {
            let data_offset = out.len() as u64;
            let data_len = entry.bytes.len() as u64;
            let data_checksum = fnv1a_32(&entry.bytes);
            out.extend_from_slice(&entry.bytes);

            let name_bytes = entry.name.as_bytes();
            let name_len = u16::try_from(name_bytes.len()).map_err(|_| {
                EngineError::InvalidArgument("pak entry name exceeds u16::MAX bytes".to_owned())
            })?;

            toc.extend_from_slice(&id.to_le_bytes());
            toc.push(entry.kind.to_u8());
            toc.push(0); // reserved flags for v1
            toc.extend_from_slice(&name_len.to_le_bytes());
            toc.extend_from_slice(&data_offset.to_le_bytes());
            toc.extend_from_slice(&data_len.to_le_bytes());
            toc.extend_from_slice(&data_checksum.to_le_bytes());
            toc.extend_from_slice(name_bytes);
        }

        let toc_len = toc.len() as u64;
        out.extend_from_slice(&toc);

        // Write header prefix before computing header + TOC checksum.
        out[0..4].copy_from_slice(&PAK_MAGIC);
        out[4..8].copy_from_slice(&PAK_VERSION.to_le_bytes());
        out[8..12].copy_from_slice(&entry_count.to_le_bytes());
        out[12..20].copy_from_slice(&toc_offset.to_le_bytes());
        out[20..28].copy_from_slice(&toc_len.to_le_bytes());

        let checksum = fnv1a_32_extend(fnv1a_32(&out[0..HEADER_CHECKSUM_OFFSET]), &toc);
        out[HEADER_CHECKSUM_OFFSET..PAK_HEADER_SIZE].copy_from_slice(&checksum.to_le_bytes());

        Ok(out)
    }

    /// Serializes the container and writes it to `path`.
    ///
    /// On `wasm32`, returns [`EngineError::InvalidArgument`] because direct
    /// filesystem I/O is unavailable.
    pub fn write_to_file(self, path: impl AsRef<Path>) -> EngineResult<()> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            Err(EngineError::InvalidArgument(
                "filesystem pak I/O is unavailable on wasm32".to_owned(),
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let bytes = self.finish()?;
            std::fs::write(path, bytes)?;
            Ok(())
        }
    }
}

/// Zero-copy reader for `.pppak` binary containers.
#[derive(Debug, Clone)]
pub struct PakReader {
    data: Arc<[u8]>,
    entries: BTreeMap<AssetId, PakEntry>,
}

impl PakReader {
    /// Parses and integrity-checks a `.pppak` container from a shared buffer.
    ///
    /// Verifies the header magic, version, bounds, non-overlapping payload
    /// ranges, strict [`AssetId`] ordering, and the combined header/TOC FNV-1a
    /// checksum.
    pub fn from_bytes(data: Arc<[u8]>) -> EngineResult<Self> {
        let header = data
            .get(0..PAK_HEADER_SIZE)
            .ok_or_else(|| EngineError::CorruptData("pak smaller than header size".to_owned()))?;

        if header[0..4] != PAK_MAGIC {
            return Err(EngineError::CorruptData("invalid pak magic".to_owned()));
        }

        let version = read_u32_le(header, 4)?;
        if version != PAK_VERSION {
            return Err(EngineError::CorruptData(format!(
                "unsupported pak version: {version} (expected {PAK_VERSION})"
            )));
        }

        let entry_count = read_u32_le(header, 8)? as usize;
        let toc_offset = read_u64_le(header, 12)?;
        let toc_length = read_u64_le(header, 20)?;
        let stored_checksum = read_u32_le(header, HEADER_CHECKSUM_OFFSET)?;

        if toc_offset < PAK_HEADER_SIZE as u64 {
            return Err(EngineError::CorruptData(
                "pak TOC offset overlaps header".to_owned(),
            ));
        }

        let toc_end = toc_offset
            .checked_add(toc_length)
            .ok_or_else(|| EngineError::CorruptData("pak TOC bounds overflow".to_owned()))?;
        let toc_start_usize = usize::try_from(toc_offset)
            .map_err(|_| EngineError::CorruptData("pak TOC offset overflows usize".to_owned()))?;
        let toc_end_usize = usize::try_from(toc_end)
            .map_err(|_| EngineError::CorruptData("pak TOC end overflows usize".to_owned()))?;

        let toc = data
            .get(toc_start_usize..toc_end_usize)
            .ok_or_else(|| EngineError::CorruptData("pak TOC extends past EOF".to_owned()))?;

        let computed_checksum = fnv1a_32_extend(fnv1a_32(&header[0..HEADER_CHECKSUM_OFFSET]), toc);
        if computed_checksum != stored_checksum {
            return Err(EngineError::CorruptData(format!(
                "pak header/TOC checksum mismatch: expected {stored_checksum:#010x}, got {computed_checksum:#010x}"
            )));
        }

        let min_toc_bytes = (entry_count as u64)
            .checked_mul(TOC_ENTRY_FIXED_SIZE as u64)
            .ok_or_else(|| {
                EngineError::CorruptData("pak entry count overflows TOC size".to_owned())
            })?;
        if min_toc_bytes > toc_length {
            return Err(EngineError::CorruptData(format!(
                "pak entry count {entry_count} requires at least {min_toc_bytes} TOC bytes, got {toc_length}"
            )));
        }

        let mut entries = BTreeMap::new();
        let mut cursor = 0usize;
        let mut prev_id: Option<AssetId> = None;
        let mut payload_ranges: Vec<(u64, u64)> = Vec::with_capacity(entry_count);

        for idx in 0..entry_count {
            let fixed_end = cursor
                .checked_add(TOC_ENTRY_FIXED_SIZE)
                .ok_or_else(|| EngineError::CorruptData("pak TOC cursor overflow".to_owned()))?;
            let fixed = toc.get(cursor..fixed_end).ok_or_else(|| {
                EngineError::CorruptData(format!("truncated pak TOC entry at index {idx}"))
            })?;

            let mut id_bytes = [0u8; 16];
            id_bytes.copy_from_slice(&fixed[0..16]);
            let id = AssetId::from_le_bytes(id_bytes);

            if let Some(prev) = prev_id
                && id <= prev
            {
                return Err(EngineError::CorruptData(
                    "pak TOC entries are not strictly sorted by AssetId".to_owned(),
                ));
            }
            prev_id = Some(id);

            let kind = AssetKind::try_from(fixed[16])?;
            let flags = fixed[17];
            if flags != 0 {
                return Err(EngineError::CorruptData(format!(
                    "unsupported pak entry flags: {flags:#04x}"
                )));
            }
            let name_len = read_u16_le(fixed, 18)? as usize;
            let data_offset = read_u64_le(fixed, 20)?;
            let data_len = read_u64_le(fixed, 28)?;
            let data_checksum = read_u32_le(fixed, 36)?;

            let name_end = fixed_end
                .checked_add(name_len)
                .ok_or_else(|| EngineError::CorruptData("pak name bounds overflow".to_owned()))?;
            let name_bytes = toc.get(fixed_end..name_end).ok_or_else(|| {
                EngineError::CorruptData(format!("truncated pak entry name at index {idx}"))
            })?;
            let name = std::str::from_utf8(name_bytes)
                .map_err(|_| {
                    EngineError::CorruptData("pak entry name is not valid UTF-8".to_owned())
                })?
                .to_owned();

            let data_end = data_offset.checked_add(data_len).ok_or_else(|| {
                EngineError::CorruptData("pak entry payload bounds overflow".to_owned())
            })?;
            if data_offset < PAK_HEADER_SIZE as u64 || data_end > toc_offset {
                return Err(EngineError::CorruptData(format!(
                    "pak entry {id} payload [{data_offset}..{data_end}) outside payload region [{PAK_HEADER_SIZE}..{toc_offset})"
                )));
            }
            payload_ranges.push((data_offset, data_end));

            entries.insert(
                id,
                PakEntry {
                    id,
                    kind,
                    name,
                    offset: data_offset,
                    len: data_len,
                    checksum: data_checksum,
                },
            );
            cursor = name_end;
        }

        if cursor != toc.len() {
            return Err(EngineError::CorruptData(
                "pak TOC contains trailing unconsumed bytes".to_owned(),
            ));
        }

        payload_ranges.sort_unstable_by_key(|range| range.0);
        for pair in payload_ranges.windows(2) {
            if pair[0].1 > pair[1].0 {
                return Err(EngineError::CorruptData(
                    "pak entry payloads overlap".to_owned(),
                ));
            }
        }

        Ok(Self { data, entries })
    }

    /// Reads a `.pppak` container from disk into memory and validates it.
    ///
    /// On `wasm32`, returns [`EngineError::InvalidArgument`] because direct
    /// filesystem I/O is unavailable.
    pub fn open_file(path: impl AsRef<Path>) -> EngineResult<Self> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            Err(EngineError::InvalidArgument(
                "filesystem pak I/O is unavailable on wasm32".to_owned(),
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let bytes = std::fs::read(path)?;
            Self::from_bytes(Arc::from(bytes))
        }
    }

    /// Number of entries in the archive.
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the archive contains an entry for `id`.
    pub fn contains(&self, id: AssetId) -> bool {
        self.entries.contains_key(&id)
    }

    /// Returns the TOC metadata for `id`, if present.
    pub fn entry(&self, id: AssetId) -> Option<&PakEntry> {
        self.entries.get(&id)
    }

    /// Lists all TOC entries in deterministic ascending [`AssetId`] order.
    pub fn list_entries(&self) -> Vec<&PakEntry> {
        self.entries.values().collect()
    }

    /// Borrows the raw entry payload as a zero-copy slice and verifies its
    /// per-entry FNV-1a checksum.
    pub fn read_bytes(&self, id: AssetId) -> EngineResult<&[u8]> {
        let entry = self
            .entries
            .get(&id)
            .ok_or_else(|| EngineError::NotFound(format!("asset {id} not in pak")))?;

        let start = usize::try_from(entry.offset)
            .map_err(|_| EngineError::CorruptData("pak entry offset overflows usize".to_owned()))?;
        let end = entry
            .offset
            .checked_add(entry.len)
            .ok_or_else(|| EngineError::CorruptData("pak entry end overflow".to_owned()))?;
        let end_usize = usize::try_from(end)
            .map_err(|_| EngineError::CorruptData("pak entry end overflows usize".to_owned()))?;

        let slice = self.data.get(start..end_usize).ok_or_else(|| {
            EngineError::CorruptData(format!("pak entry {id} slice out of bounds"))
        })?;

        let actual_checksum = fnv1a_32(slice);
        if actual_checksum != entry.checksum {
            return Err(EngineError::CorruptData(format!(
                "pak entry {id} checksum mismatch: expected {:#010x}, got {actual_checksum:#010x}",
                entry.checksum
            )));
        }

        Ok(slice)
    }

    /// Returns the underlying archive byte buffer.
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }
}

fn read_u16_le(slice: &[u8], offset: usize) -> EngineResult<u16> {
    let bytes = slice
        .get(offset..offset + 2)
        .ok_or_else(|| EngineError::CorruptData("unexpected end of pak buffer".to_owned()))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32_le(slice: &[u8], offset: usize) -> EngineResult<u32> {
    let bytes = slice
        .get(offset..offset + 4)
        .ok_or_else(|| EngineError::CorruptData("unexpected end of pak buffer".to_owned()))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64_le(slice: &[u8], offset: usize) -> EngineResult<u64> {
    let bytes = slice
        .get(offset..offset + 8)
        .ok_or_else(|| EngineError::CorruptData("unexpected end of pak buffer".to_owned()))?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn pak_is_byte_identical_regardless_of_insertion_order() {
        let a_id = AssetId::from_path("a/mesh.ppms");
        let b_id = AssetId::from_path("b/tex.pptex");
        let c_id = AssetId::from_path("c/script.rhai");

        let mut w1 = PakWriter::new();
        w1.add_entry(a_id, AssetKind::Mesh, "a/mesh.ppms", b"mesh-bytes".to_vec())
            .expect("add a");
        w1.add_entry(b_id, AssetKind::Texture, "b/tex.pptex", b"tex".to_vec())
            .expect("add b");
        w1.add_entry(
            c_id,
            AssetKind::Script,
            "c/script.rhai",
            b"print(1);".to_vec(),
        )
        .expect("add c");

        let mut w2 = PakWriter::new();
        w2.add_entry(
            c_id,
            AssetKind::Script,
            "c/script.rhai",
            b"print(1);".to_vec(),
        )
        .expect("add c");
        w2.add_entry(a_id, AssetKind::Mesh, "a/mesh.ppms", b"mesh-bytes".to_vec())
            .expect("add a");
        w2.add_entry(b_id, AssetKind::Texture, "b/tex.pptex", b"tex".to_vec())
            .expect("add b");

        let bytes1 = w1.finish().expect("finish w1");
        let bytes2 = w2.finish().expect("finish w2");
        assert_eq!(bytes1, bytes2);
    }

    #[test]
    fn pak_read_bytes_is_zero_copy_slice_into_arc() {
        let id = AssetId::from_path("data/blob.bin");
        let payload = b"zero-copy-payload".to_vec();
        let mut writer = PakWriter::new();
        writer
            .add_entry(id, AssetKind::Raw, "data/blob.bin", payload.clone())
            .expect("add");
        let arc: Arc<[u8]> = Arc::from(writer.finish().expect("finish"));
        let base_start = arc.as_ptr() as usize;
        let base_end = base_start + arc.len();

        let reader = PakReader::from_bytes(arc).expect("open");
        let slice = reader.read_bytes(id).expect("read");
        let slice_start = slice.as_ptr() as usize;
        let slice_end = slice_start + slice.len();

        assert_eq!(slice, payload.as_slice());
        assert!(slice_start >= base_start && slice_end <= base_end);
        assert_eq!(slice_start - base_start, PAK_HEADER_SIZE);
    }

    #[test]
    fn pak_detects_bit_flip_in_header_toc_and_payload() {
        let id = AssetId::from_path("asset/one.bin");
        let mut writer = PakWriter::new();
        writer
            .add_entry(id, AssetKind::Raw, "asset/one.bin", b"0123456789".to_vec())
            .expect("add");
        let valid = writer.finish().expect("finish");

        // Header flip.
        let mut bad_header = valid.clone();
        bad_header[4] ^= 0x01;
        assert!(PakReader::from_bytes(Arc::from(bad_header)).is_err());

        // TOC flip (last byte).
        let mut bad_toc = valid.clone();
        let last = bad_toc.len() - 1;
        bad_toc[last] ^= 0x01;
        assert!(PakReader::from_bytes(Arc::from(bad_toc)).is_err());

        // Payload flip: header/TOC remain valid, read_bytes catches corruption.
        let mut bad_payload = valid;
        bad_payload[PAK_HEADER_SIZE] ^= 0x80;
        let reader = PakReader::from_bytes(Arc::from(bad_payload)).expect("toc still valid");
        assert!(matches!(
            reader.read_bytes(id),
            Err(EngineError::CorruptData(_))
        ));
    }

    #[test]
    fn pak_rejects_duplicate_entries_and_missing_reads() {
        let id = AssetId::from_path("dup.bin");
        let mut writer = PakWriter::new();
        writer
            .add_entry(id, AssetKind::Raw, "dup.bin", b"a".to_vec())
            .expect("first add");
        assert!(
            writer
                .add_entry(id, AssetKind::Raw, "dup.bin", b"b".to_vec())
                .is_err()
        );

        let reader =
            PakReader::from_bytes(Arc::from(writer.finish().expect("finish"))).expect("open");
        assert!(matches!(
            reader.read_bytes(AssetId::from_path("missing.bin")),
            Err(EngineError::NotFound(_))
        ));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pak_write_and_open_file_round_trip() {
        let temp_path = std::env::temp_dir().join(format!(
            "pp_assets_pak_test_{}_{}.pppak",
            std::process::id(),
            fnv1a_32(b"round-trip")
        ));
        let id = AssetId::from_path("audio/click.wav");
        let payload = b"RIFF-fake-audio".to_vec();

        let mut writer = PakWriter::new();
        writer
            .add_entry(id, AssetKind::Audio, "audio/click.wav", payload.clone())
            .expect("add");
        writer.write_to_file(&temp_path).expect("write file");

        let reader = PakReader::open_file(&temp_path).expect("open file");
        assert_eq!(reader.entry_count(), 1);
        assert_eq!(reader.read_bytes(id).expect("read"), payload.as_slice());

        let _ = std::fs::remove_file(&temp_path);
    }

    #[test]
    fn pak_rejects_excessive_entry_count_without_oom() {
        let mut bytes = vec![0u8; PAK_HEADER_SIZE];
        bytes[0..4].copy_from_slice(&PAK_MAGIC);
        bytes[4..8].copy_from_slice(&PAK_VERSION.to_le_bytes());
        bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        bytes[12..20].copy_from_slice(&(PAK_HEADER_SIZE as u64).to_le_bytes());
        bytes[20..28].copy_from_slice(&0u64.to_le_bytes());
        let checksum = fnv1a_32(&bytes[0..HEADER_CHECKSUM_OFFSET]);
        bytes[HEADER_CHECKSUM_OFFSET..PAK_HEADER_SIZE].copy_from_slice(&checksum.to_le_bytes());

        let err = PakReader::from_bytes(Arc::from(bytes)).expect_err("must reject entry count");
        assert!(matches!(err, EngineError::CorruptData(_)));
    }

    proptest! {
        #[test]
        fn pak_round_trips_arbitrary_entries_and_order(
            raw_entries in prop::collection::vec(
                (
                    any::<u128>(),
                    0u8..=8u8,
                    "[a-z0-9_/.-]{0,32}",
                    prop::collection::vec(any::<u8>(), 0..64),
                ),
                0..16,
            )
        ) {
            let mut dedup: BTreeMap<AssetId, (AssetKind, String, Vec<u8>)> = BTreeMap::new();
            let mut forward_list = Vec::new();
            for (raw_id, kind_tag, name, bytes) in raw_entries {
                let id = AssetId::new(raw_id);
                let kind = AssetKind::from_u8(kind_tag).expect("valid kind tag");
                if dedup.insert(id, (kind, name.clone(), bytes.clone())).is_none() {
                    forward_list.push((id, kind, name, bytes));
                }
            }

            let mut w_fwd = PakWriter::new();
            for (id, kind, name, bytes) in &forward_list {
                w_fwd.add_entry(*id, *kind, name.clone(), bytes.clone()).expect("add fwd");
            }
            let mut w_rev = PakWriter::new();
            for (id, kind, name, bytes) in forward_list.iter().rev() {
                w_rev.add_entry(*id, *kind, name.clone(), bytes.clone()).expect("add rev");
            }

            let bytes_fwd = w_fwd.finish().expect("finish fwd");
            let bytes_rev = w_rev.finish().expect("finish rev");
            prop_assert_eq!(&bytes_fwd, &bytes_rev);

            let reader = PakReader::from_bytes(Arc::from(bytes_fwd)).expect("open");
            prop_assert_eq!(reader.entry_count(), dedup.len());

            let listed = reader.list_entries();
            prop_assert_eq!(listed.len(), dedup.len());
            for (entry, (expected_id, (expected_kind, expected_name, expected_bytes))) in
                listed.iter().zip(dedup.iter())
            {
                prop_assert_eq!(entry.id, *expected_id);
                prop_assert_eq!(entry.kind, *expected_kind);
                prop_assert_eq!(&entry.name, expected_name);
                prop_assert_eq!(reader.read_bytes(*expected_id).expect("read"), expected_bytes.as_slice());
            }
        }
    }
}
