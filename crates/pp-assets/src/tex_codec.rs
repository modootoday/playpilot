//! Canonical `.pptex` binary texture chunk codec (`PPTX` v1) and shared
//! RGBA8 2x2 box-filter mipmap generator.
//!
//! Binary layout (all multi-byte values are little-endian):
//! - `[0..4]`:   magic `b"PPTX"`
//! - `[4..8]`:   format version `u32` (`1`)
//! - `[8..12]`:  `width: u32` (`1..=MAX_TEX_DIMENSION`)
//! - `[12..16]`: `height: u32` (`1..=MAX_TEX_DIMENSION`)
//! - `[16..20]`: `format: u32` (`0` = `Rgba8Unorm`, `1` = `Rgba8UnormSrgb`)
//! - `[20..24]`: `mip_count: u32` (`1..=full_mip_count(width, height)`)
//! - Repeated `mip_count` times:
//!   - `mip_len: u32` (must equal exact `mip_width * mip_height * 4`)
//!   - raw RGBA8 pixel bytes (`mip_len` bytes)
//! - `[end-8..end]`: FNV-1a 64-bit checksum covering all preceding bytes

use pp_base::{EngineError, EngineResult, fnv1a_64};

/// File magic for `.pptex` texture chunks.
pub const TEX_MAGIC: [u8; 4] = *b"PPTX";
/// Current `.pptex` binary format version.
pub const TEX_VERSION: u32 = 1;
/// Maximum allowed texture width or height in pixels.
pub const MAX_TEX_DIMENSION: u32 = 4096;
/// Fixed header size in bytes.
pub const TEX_HEADER_SIZE: usize = 24;
/// Trailing FNV-1a 64-bit checksum size in bytes.
pub const TEX_CHECKSUM_SIZE: usize = 8;

/// Supported RGBA8 pixel formats for `.pptex` chunks.
#[repr(u32)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TexturePixelFormat {
    Rgba8Unorm = 0,
    Rgba8UnormSrgb = 1,
}

impl TexturePixelFormat {
    /// Returns the binary format tag.
    #[inline]
    pub const fn to_u32(self) -> u32 {
        self as u32
    }

    /// Decodes a binary format tag into a [`TexturePixelFormat`].
    #[inline]
    pub const fn from_u32(tag: u32) -> Option<Self> {
        match tag {
            0 => Some(Self::Rgba8Unorm),
            1 => Some(Self::Rgba8UnormSrgb),
            _ => None,
        }
    }
}

/// Decoded RGBA8 mipmapped texture asset chunk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextureAssetChunk {
    pub width: u32,
    pub height: u32,
    pub format: TexturePixelFormat,
    pub mips: Vec<Vec<u8>>,
}

/// Computes the full mipmap count down to `1x1` for the given non-zero dimensions.
pub fn full_mip_count(width: u32, height: u32) -> u32 {
    let mut w = width.max(1);
    let mut h = height.max(1);
    let mut count = 1u32;
    while w > 1 || h > 1 {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        count += 1;
    }
    count
}

fn mip_dimensions(width: u32, height: u32, level: usize) -> (u32, u32) {
    let shift = level.min(31) as u32;
    let w = (width >> shift).max(1);
    let h = (height >> shift).max(1);
    (w, h)
}

fn expected_rgba8_len(width: u32, height: u32) -> EngineResult<usize> {
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| EngineError::OutOfCapacity("texture buffer size overflow".to_owned()))
}

fn validate_dimensions(width: u32, height: u32) -> EngineResult<()> {
    if width == 0 || height == 0 {
        return Err(EngineError::InvalidArgument(format!(
            "texture dimensions must be non-zero, got {width}x{height}"
        )));
    }
    if width > MAX_TEX_DIMENSION || height > MAX_TEX_DIMENSION {
        return Err(EngineError::InvalidArgument(format!(
            "texture dimensions {width}x{height} exceed maximum {MAX_TEX_DIMENSION}"
        )));
    }
    Ok(())
}

/// Generates a full RGBA8 mipmap chain from level 0 down to `1x1` using exact
/// 2x2 box-filter downsampling with edge clamping for odd dimensions.
pub fn generate_rgba8_mipmaps(
    width: u32,
    height: u32,
    base_rgba: &[u8],
) -> EngineResult<Vec<Vec<u8>>> {
    validate_dimensions(width, height)?;
    let base_len = expected_rgba8_len(width, height)?;
    if base_rgba.len() != base_len {
        return Err(EngineError::InvalidArgument(format!(
            "base RGBA8 buffer length mismatch: expected {base_len} for {width}x{height}, got {}",
            base_rgba.len()
        )));
    }

    let mip_count = full_mip_count(width, height) as usize;
    let mut mips = crate::codec_buffer(mip_count)?;
    let mut base = crate::codec_buffer(base_rgba.len())?;
    base.extend_from_slice(base_rgba);
    mips.push(base);

    let mut src_w = width;
    let mut src_h = height;
    while src_w > 1 || src_h > 1 {
        let dst_w = (src_w / 2).max(1);
        let dst_h = (src_h / 2).max(1);
        let prev = &mips[mips.len() - 1];
        let dst_len = expected_rgba8_len(dst_w, dst_h)?;
        let mut next = crate::codec_buffer(dst_len)?;
        next.resize(dst_len, 0u8);

        let sw = src_w as usize;
        let sh = src_h as usize;
        let dw = dst_w as usize;
        let dh = dst_h as usize;

        for dy in 0..dh {
            let sy0 = (dy * 2).min(sh - 1);
            let sy1 = (sy0 + 1).min(sh - 1);
            for dx in 0..dw {
                let sx0 = (dx * 2).min(sw - 1);
                let sx1 = (sx0 + 1).min(sw - 1);

                let i00 = (sy0 * sw + sx0) * 4;
                let i10 = (sy0 * sw + sx1) * 4;
                let i01 = (sy1 * sw + sx0) * 4;
                let i11 = (sy1 * sw + sx1) * 4;
                let out_i = (dy * dw + dx) * 4;

                for c in 0..4 {
                    let sum = u32::from(prev[i00 + c])
                        + u32::from(prev[i10 + c])
                        + u32::from(prev[i01 + c])
                        + u32::from(prev[i11 + c]);
                    next[out_i + c] = ((sum + 2) / 4) as u8;
                }
            }
        }

        mips.push(next);
        src_w = dst_w;
        src_h = dst_h;
    }

    Ok(mips)
}

/// Encodes a [`TextureAssetChunk`] into canonical little-endian `.pptex` bytes.
pub fn encode_texture(chunk: &TextureAssetChunk) -> EngineResult<Vec<u8>> {
    validate_dimensions(chunk.width, chunk.height)?;
    let max_mips = full_mip_count(chunk.width, chunk.height) as usize;
    if chunk.mips.is_empty() || chunk.mips.len() > max_mips {
        return Err(EngineError::InvalidArgument(format!(
            "texture mip count {} out of valid range 1..={max_mips} for {}x{}",
            chunk.mips.len(),
            chunk.width,
            chunk.height
        )));
    }

    let mut payload_bytes = 0usize;
    for (level, mip) in chunk.mips.iter().enumerate() {
        let (mw, mh) = mip_dimensions(chunk.width, chunk.height, level);
        let expected_len = expected_rgba8_len(mw, mh)?;
        if mip.len() != expected_len {
            return Err(EngineError::InvalidArgument(format!(
                "texture mip[{level}] ({mw}x{mh}) length mismatch: expected {expected_len}, got {}",
                mip.len()
            )));
        }
        payload_bytes = payload_bytes
            .checked_add(4)
            .and_then(|n| n.checked_add(expected_len))
            .ok_or_else(|| {
                EngineError::OutOfCapacity("texture payload size overflow".to_owned())
            })?;
    }

    let total_bytes = TEX_HEADER_SIZE
        .checked_add(payload_bytes)
        .and_then(|n| n.checked_add(TEX_CHECKSUM_SIZE))
        .ok_or_else(|| EngineError::OutOfCapacity("texture total size overflow".to_owned()))?;
    let mip_count = u32::try_from(chunk.mips.len())
        .map_err(|_| EngineError::OutOfCapacity("texture mip count overflows u32".to_owned()))?;

    let mut out = crate::codec_buffer(total_bytes)?;
    out.extend_from_slice(&TEX_MAGIC);
    out.extend_from_slice(&TEX_VERSION.to_le_bytes());
    out.extend_from_slice(&chunk.width.to_le_bytes());
    out.extend_from_slice(&chunk.height.to_le_bytes());
    out.extend_from_slice(&chunk.format.to_u32().to_le_bytes());
    out.extend_from_slice(&mip_count.to_le_bytes());

    for mip in &chunk.mips {
        let mip_len = u32::try_from(mip.len()).map_err(|_| {
            EngineError::OutOfCapacity("texture mip length overflows u32".to_owned())
        })?;
        out.extend_from_slice(&mip_len.to_le_bytes());
        out.extend_from_slice(mip);
    }

    let checksum = fnv1a_64(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    Ok(out)
}

/// Decodes and integrity-checks a `.pptex` binary texture chunk.
pub fn decode_texture(bytes: &[u8]) -> EngineResult<TextureAssetChunk> {
    let min_size = TEX_HEADER_SIZE + TEX_CHECKSUM_SIZE;
    if bytes.len() < min_size {
        return Err(EngineError::CorruptData(
            "texture buffer smaller than minimum header + checksum size".to_owned(),
        ));
    }

    let body_len = bytes.len() - TEX_CHECKSUM_SIZE;
    let body = &bytes[..body_len];
    let stored_checksum = read_u64_le(&bytes[body_len..], 0)?;
    let computed_checksum = fnv1a_64(body);
    if computed_checksum != stored_checksum {
        return Err(EngineError::CorruptData(format!(
            "texture checksum mismatch: expected {stored_checksum:#018x}, got {computed_checksum:#018x}"
        )));
    }

    if body[0..4] != TEX_MAGIC {
        return Err(EngineError::CorruptData("invalid texture magic".to_owned()));
    }
    let version = read_u32_le(body, 4)?;
    if version != TEX_VERSION {
        return Err(EngineError::CorruptData(format!(
            "unsupported texture version: {version} (expected {TEX_VERSION})"
        )));
    }
    let width = read_u32_le(body, 8)?;
    let height = read_u32_le(body, 12)?;
    validate_dimensions(width, height).map_err(|e| EngineError::CorruptData(e.to_string()))?;

    let format_tag = read_u32_le(body, 16)?;
    let format = TexturePixelFormat::from_u32(format_tag).ok_or_else(|| {
        EngineError::CorruptData(format!(
            "unsupported texture pixel format tag: {format_tag}"
        ))
    })?;

    let mip_count = read_u32_le(body, 20)? as usize;
    let max_mips = full_mip_count(width, height) as usize;
    if mip_count == 0 || mip_count > max_mips {
        return Err(EngineError::CorruptData(format!(
            "texture mip count {mip_count} out of valid range 1..={max_mips} for {width}x{height}"
        )));
    }

    let mut expected_body_len = TEX_HEADER_SIZE;
    let mut expected_lengths = [0usize; u32::BITS as usize];
    for (level, slot) in expected_lengths[..mip_count].iter_mut().enumerate() {
        let (mw, mh) = mip_dimensions(width, height, level);
        let mip_len =
            expected_rgba8_len(mw, mh).map_err(|e| EngineError::CorruptData(e.to_string()))?;
        expected_body_len = expected_body_len
            .checked_add(4)
            .and_then(|n| n.checked_add(mip_len))
            .ok_or_else(|| EngineError::CorruptData("texture body size overflow".to_owned()))?;
        *slot = mip_len;
    }

    if body.len() != expected_body_len {
        return Err(EngineError::CorruptData(format!(
            "texture body size mismatch: expected {expected_body_len}, got {}",
            body.len()
        )));
    }

    let mut offset = TEX_HEADER_SIZE;
    let mut mips = crate::codec_buffer(mip_count)?;
    for (level, expected_len) in expected_lengths.into_iter().take(mip_count).enumerate() {
        let stored_len = read_u32_le(body, offset)? as usize;
        if stored_len != expected_len {
            return Err(EngineError::CorruptData(format!(
                "texture mip[{level}] length mismatch: expected {expected_len}, got {stored_len}"
            )));
        }
        offset += 4;
        let mut mip = crate::codec_buffer(expected_len)?;
        mip.extend_from_slice(&body[offset..offset + expected_len]);
        mips.push(mip);
        offset += expected_len;
    }

    Ok(TextureAssetChunk {
        width,
        height,
        format,
        mips,
    })
}

fn read_u32_le(buf: &[u8], offset: usize) -> EngineResult<u32> {
    let slice = buf
        .get(offset..offset + 4)
        .ok_or_else(|| EngineError::CorruptData("unexpected EOF reading u32".to_owned()))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_le(buf: &[u8], offset: usize) -> EngineResult<u64> {
    let slice = buf
        .get(offset..offset + 8)
        .ok_or_else(|| EngineError::CorruptData("unexpected EOF reading u64".to_owned()))?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn resign(mut body: Vec<u8>) -> Vec<u8> {
        let checksum = fnv1a_64(&body);
        body.extend_from_slice(&checksum.to_le_bytes());
        body
    }

    #[test]
    fn mipmap_generation_box_filters_down_to_1x1() {
        // 4x2 texture where left 2x2 is (0, 100, 200, 255) and right 2x2 is (200, 100, 0, 255)
        let mut base = Vec::with_capacity(4 * 2 * 4);
        for _y in 0..2 {
            for x in 0..4 {
                if x < 2 {
                    base.extend_from_slice(&[0, 100, 200, 255]);
                } else {
                    base.extend_from_slice(&[200, 100, 0, 255]);
                }
            }
        }
        let mips = generate_rgba8_mipmaps(4, 2, &base).expect("generate mips");
        assert_eq!(mips.len(), 3);
        assert_eq!(mips[0].len(), 4 * 2 * 4);
        assert_eq!(mips[1], vec![0, 100, 200, 255, 200, 100, 0, 255]);
        assert_eq!(mips[2], vec![100, 100, 100, 255]);
    }

    #[test]
    fn mipmap_generation_handles_odd_dimensions_and_rejects_bad_inputs() {
        let odd_base = [40u8, 80, 120, 255].repeat(3 * 5);
        let mips = generate_rgba8_mipmaps(3, 5, &odd_base).expect("odd mips");
        assert_eq!(mips.len(), 3);
        assert_eq!(mips[0].len(), 3 * 5 * 4);
        assert_eq!(mips[1].len(), 2 * 4);
        assert_eq!(mips[2], vec![40, 80, 120, 255]);

        assert!(generate_rgba8_mipmaps(0, 4, &[]).is_err());
        assert!(generate_rgba8_mipmaps(4, 0, &[]).is_err());
        assert!(generate_rgba8_mipmaps(MAX_TEX_DIMENSION + 1, 1, &[]).is_err());
        assert!(generate_rgba8_mipmaps(2, 2, &[0u8; 4]).is_err());
    }

    #[test]
    fn texture_codec_detects_bit_flip_and_header_corruption() {
        let base = vec![
            12u8, 34, 56, 255, 78, 90, 112, 255, 134, 156, 178, 255, 190, 212, 234, 255,
        ];
        let mips = generate_rgba8_mipmaps(2, 2, &base).expect("mips");
        let chunk = TextureAssetChunk {
            width: 2,
            height: 2,
            format: TexturePixelFormat::Rgba8UnormSrgb,
            mips,
        };
        let encoded = encode_texture(&chunk).expect("encode");
        assert_eq!(decode_texture(&encoded).expect("decode"), chunk);

        for idx in 0..encoded.len() {
            let mut corrupted = encoded.clone();
            corrupted[idx] ^= 0x01;
            assert!(
                matches!(decode_texture(&corrupted), Err(EngineError::CorruptData(_))),
                "bit flip at byte {idx} was not rejected"
            );
        }

        let body = encoded[..encoded.len() - TEX_CHECKSUM_SIZE].to_vec();

        // Bad magic.
        let mut bad_magic = body.clone();
        bad_magic[0] = b'Z';
        assert!(matches!(
            decode_texture(&resign(bad_magic)),
            Err(EngineError::CorruptData(_))
        ));

        // Bad version.
        let mut bad_ver = body.clone();
        bad_ver[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert!(matches!(
            decode_texture(&resign(bad_ver)),
            Err(EngineError::CorruptData(_))
        ));

        // Oversized dimension.
        let mut bad_dim = body.clone();
        bad_dim[8..12].copy_from_slice(&(MAX_TEX_DIMENSION + 1).to_le_bytes());
        assert!(matches!(
            decode_texture(&resign(bad_dim)),
            Err(EngineError::CorruptData(_))
        ));

        // Unknown pixel format.
        let mut bad_fmt = body.clone();
        bad_fmt[16..20].copy_from_slice(&7u32.to_le_bytes());
        assert!(matches!(
            decode_texture(&resign(bad_fmt)),
            Err(EngineError::CorruptData(_))
        ));

        // Corrupt mip length field.
        let mut bad_mip_len = body.clone();
        bad_mip_len[TEX_HEADER_SIZE..TEX_HEADER_SIZE + 4].copy_from_slice(&12u32.to_le_bytes());
        assert!(matches!(
            decode_texture(&resign(bad_mip_len)),
            Err(EngineError::CorruptData(_))
        ));
    }

    proptest! {
        #[test]
        fn texture_codec_round_trips_generated_mip_chains(
            width in 1u32..=16u32,
            height in 1u32..=16u32,
            is_srgb in any::<bool>(),
            data in prop::collection::vec(any::<u8>(), 16 * 16 * 4),
        ) {
            let base_len = (width * height * 4) as usize;
            let mips = generate_rgba8_mipmaps(width, height, &data[..base_len]).expect("mips");
            let chunk = TextureAssetChunk {
                width,
                height,
                format: if is_srgb {
                    TexturePixelFormat::Rgba8UnormSrgb
                } else {
                    TexturePixelFormat::Rgba8Unorm
                },
                mips,
            };
            let encoded = encode_texture(&chunk).expect("encode");
            let decoded = decode_texture(&encoded).expect("decode");
            prop_assert_eq!(decoded, chunk);
        }
    }
}
