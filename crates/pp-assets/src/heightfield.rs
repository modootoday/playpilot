//! Canonical `.ppfh` binary heightfield chunk codec.
//!
//! Binary layout (all multi-byte values are little-endian):
//! - `[0..4]`:   magic `b"PPHF"`
//! - `[4..8]`:   format version `u32` (`1`)
//! - `[8..12]`:  `width: u32` (must be `> 0`)
//! - `[12..16]`: `depth: u32` (must be `> 0`)
//! - `[16..16 + width*depth*4]`: row-major finite `f32` height samples
//! - `[end-4..end]`: FNV-1a 32-bit checksum covering header and payload bytes

use pp_base::hash::fnv1a_32;
use pp_base::{EngineError, EngineResult};

/// File magic for `.ppfh` heightfield chunks.
pub const HEIGHTFIELD_MAGIC: [u8; 4] = *b"PPHF";
/// Current `.ppfh` binary format version.
pub const HEIGHTFIELD_VERSION: u32 = 1;
/// Fixed header size in bytes (`magic + version + width + depth`).
pub const HEIGHTFIELD_HEADER_SIZE: usize = 16;
/// Trailing checksum size in bytes.
pub const HEIGHTFIELD_CHECKSUM_SIZE: usize = 4;

/// Decoded heightfield chunk storing finite row-major heights (`z * width + x`).
#[derive(Debug, Clone, PartialEq)]
pub struct HeightfieldChunk {
    pub width: u32,
    pub depth: u32,
    pub heights: Vec<f32>,
}

impl HeightfieldChunk {
    /// Returns the height sample at grid coordinate `(x, z)`, if in bounds.
    pub fn sample(&self, x: u32, z: u32) -> Option<f32> {
        if x >= self.width || z >= self.depth {
            return None;
        }
        let idx = (z as usize)
            .checked_mul(self.width as usize)?
            .checked_add(x as usize)?;
        self.heights.get(idx).copied()
    }
}

/// Encodes a row-major grid of finite `f32` heights into `.ppfh` binary format.
pub fn encode_heightfield(width: u32, depth: u32, heights: &[f32]) -> EngineResult<Vec<u8>> {
    if width == 0 || depth == 0 {
        return Err(EngineError::InvalidArgument(format!(
            "heightfield dimensions must be non-zero, got {width}x{depth}"
        )));
    }
    let expected_count = (width as usize)
        .checked_mul(depth as usize)
        .ok_or_else(|| {
            EngineError::OutOfCapacity("heightfield sample count overflow".to_owned())
        })?;
    if heights.len() != expected_count {
        return Err(EngineError::InvalidArgument(format!(
            "heightfield sample count mismatch: expected {expected_count} for {width}x{depth}, got {}",
            heights.len()
        )));
    }

    let payload_bytes = expected_count.checked_mul(4).ok_or_else(|| {
        EngineError::OutOfCapacity("heightfield payload size overflow".to_owned())
    })?;
    let total_bytes = HEIGHTFIELD_HEADER_SIZE
        .checked_add(payload_bytes)
        .and_then(|n| n.checked_add(HEIGHTFIELD_CHECKSUM_SIZE))
        .ok_or_else(|| EngineError::OutOfCapacity("heightfield buffer size overflow".to_owned()))?;

    let mut out = crate::codec_buffer(total_bytes)?;
    out.extend_from_slice(&HEIGHTFIELD_MAGIC);
    out.extend_from_slice(&HEIGHTFIELD_VERSION.to_le_bytes());
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&depth.to_le_bytes());

    for (idx, &h) in heights.iter().enumerate() {
        if !h.is_finite() {
            return Err(EngineError::InvalidArgument(format!(
                "heightfield contains non-finite value at index {idx}: {h}"
            )));
        }
        out.extend_from_slice(&h.to_le_bytes());
    }

    let checksum = fnv1a_32(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    Ok(out)
}

/// Decodes and integrity-checks a `.ppfh` binary heightfield chunk.
pub fn decode_heightfield(bytes: &[u8]) -> EngineResult<HeightfieldChunk> {
    let min_size = HEIGHTFIELD_HEADER_SIZE + HEIGHTFIELD_CHECKSUM_SIZE;
    if bytes.len() < min_size {
        return Err(EngineError::CorruptData(
            "heightfield buffer smaller than minimum size".to_owned(),
        ));
    }

    let body_len = bytes.len() - HEIGHTFIELD_CHECKSUM_SIZE;
    let body = &bytes[0..body_len];
    let checksum_slice = &bytes[body_len..];
    let stored_checksum = u32::from_le_bytes([
        checksum_slice[0],
        checksum_slice[1],
        checksum_slice[2],
        checksum_slice[3],
    ]);
    let computed_checksum = fnv1a_32(body);
    if computed_checksum != stored_checksum {
        return Err(EngineError::CorruptData(format!(
            "heightfield checksum mismatch: expected {stored_checksum:#010x}, got {computed_checksum:#010x}"
        )));
    }

    if body[0..4] != HEIGHTFIELD_MAGIC {
        return Err(EngineError::CorruptData(
            "invalid heightfield magic".to_owned(),
        ));
    }
    let version = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
    if version != HEIGHTFIELD_VERSION {
        return Err(EngineError::CorruptData(format!(
            "unsupported heightfield version: {version} (expected {HEIGHTFIELD_VERSION})"
        )));
    }
    let width = u32::from_le_bytes([body[8], body[9], body[10], body[11]]);
    let depth = u32::from_le_bytes([body[12], body[13], body[14], body[15]]);
    if width == 0 || depth == 0 {
        return Err(EngineError::CorruptData(format!(
            "heightfield dimensions must be non-zero, got {width}x{depth}"
        )));
    }

    let expected_count = (width as usize)
        .checked_mul(depth as usize)
        .ok_or_else(|| EngineError::CorruptData("heightfield sample count overflow".to_owned()))?;
    let expected_payload_len = expected_count
        .checked_mul(4)
        .ok_or_else(|| EngineError::CorruptData("heightfield payload size overflow".to_owned()))?;

    let payload = &body[HEIGHTFIELD_HEADER_SIZE..];
    if payload.len() != expected_payload_len {
        return Err(EngineError::CorruptData(format!(
            "heightfield payload size mismatch: expected {expected_payload_len}, got {}",
            payload.len()
        )));
    }

    let mut heights = crate::codec_buffer(expected_count)?;
    for (idx, &chunk) in payload.as_chunks::<4>().0.iter().enumerate() {
        let value = f32::from_le_bytes(chunk);
        if !value.is_finite() {
            return Err(EngineError::CorruptData(format!(
                "heightfield contains non-finite value at index {idx}: {value}"
            )));
        }
        heights.push(value);
    }

    Ok(HeightfieldChunk {
        width,
        depth,
        heights,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn heightfield_rejects_invalid_inputs() {
        assert!(encode_heightfield(0, 4, &[]).is_err());
        assert!(encode_heightfield(4, 0, &[]).is_err());
        assert!(encode_heightfield(2, 2, &[1.0, 2.0]).is_err());
        assert!(encode_heightfield(2, 1, &[1.0, f32::NAN]).is_err());
        assert!(encode_heightfield(2, 1, &[1.0, f32::INFINITY]).is_err());
        assert!(decode_heightfield(&[]).is_err());
        assert!(decode_heightfield(&[0u8; 20]).is_err());
    }

    #[test]
    fn heightfield_detects_bit_flip_corruption() {
        let encoded = encode_heightfield(2, 2, &[0.0, 1.5, -2.25, 10.0]).expect("encode");
        let len = encoded.len();
        for idx in 0..len {
            let mut corrupted = encoded.clone();
            corrupted[idx] ^= 0x01;
            assert!(
                matches!(
                    decode_heightfield(&corrupted),
                    Err(EngineError::CorruptData(_))
                ),
                "bit flip at byte {idx} was not detected"
            );
        }
    }

    #[test]
    fn heightfield_sample_matches_row_major_layout() {
        let encoded = encode_heightfield(3, 2, &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]).expect("encode");
        let chunk = decode_heightfield(&encoded).expect("decode");
        assert_eq!(chunk.sample(0, 0), Some(1.0));
        assert_eq!(chunk.sample(2, 0), Some(3.0));
        assert_eq!(chunk.sample(1, 1), Some(5.0));
        assert_eq!(chunk.sample(3, 0), None);
        assert_eq!(chunk.sample(0, 2), None);
    }

    proptest! {
        #[test]
        fn heightfield_round_trips_finite_grids(
            width in 1u32..=16u32,
            depth in 1u32..=16u32,
            data in prop::collection::vec(-10_000.0f32..10_000.0f32, 256),
        ) {
            let count = (width * depth) as usize;
            let heights = &data[..count];
            let encoded = encode_heightfield(width, depth, heights).expect("encode");
            let decoded = decode_heightfield(&encoded).expect("decode");
            prop_assert_eq!(decoded.width, width);
            prop_assert_eq!(decoded.depth, depth);
            prop_assert_eq!(decoded.heights.len(), count);
            for (actual, expected) in decoded.heights.iter().zip(heights.iter()) {
                prop_assert_eq!(actual.to_bits(), expected.to_bits());
            }
        }
    }
}
