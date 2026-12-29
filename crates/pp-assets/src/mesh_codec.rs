//! Canonical `.ppmesh` binary mesh chunk codec (`PPMH` v1).
//!
//! Binary layout (all multi-byte values are little-endian):
//! - `[0..4]`:   magic `b"PPMH"`
//! - `[4..8]`:   format version `u32` (`1`)
//! - `[8..12]`:  `flags: u32` (bit 0 = `skinned`; reserved bits must be `0`)
//! - `[12..16]`: `material_index: u32`
//! - `[16..28]`: `bounds_center: [f32; 3]`
//! - `[28..32]`: `bounds_radius: f32` (finite and `>= 0.0`)
//! - `[32..36]`: `name_len: u32` (UTF-8 byte length, `<= MAX_MESH_NAME_BYTES`)
//! - `[36..40]`: `vertex_count: u32` (`<= MAX_MESH_VERTICES`)
//! - `[40..44]`: `index_count: u32` (`<= MAX_MESH_INDICES`)
//! - `[44..44 + name_len]`: UTF-8 mesh name bytes
//! - `[.. + vertex_count * 88]`: interleaved [`MeshVertex`] records
//! - `[.. + index_count * 4]`: `u32` triangle indices (`< vertex_count`)
//! - `[end-8..end]`: FNV-1a 64-bit checksum covering all preceding bytes

use pp_base::{EngineError, EngineResult, fnv1a_64};

/// File magic for `.ppmesh` mesh chunks.
pub const MESH_MAGIC: [u8; 4] = *b"PPMH";
/// Current `.ppmesh` binary format version.
pub const MESH_VERSION: u32 = 1;
/// Maximum allowed vertices per mesh chunk to guard against OOM allocations.
pub const MAX_MESH_VERTICES: usize = 2_000_000;
/// Maximum allowed indices per mesh chunk to guard against OOM allocations.
pub const MAX_MESH_INDICES: usize = 6_000_000;
/// Maximum allowed UTF-8 byte length for a mesh chunk name.
pub const MAX_MESH_NAME_BYTES: usize = 4096;
/// Fixed header size in bytes.
pub const MESH_HEADER_SIZE: usize = 44;
/// Trailing FNV-1a 64-bit checksum size in bytes.
pub const MESH_CHECKSUM_SIZE: usize = 8;
/// Serialized byte stride of a single [`MeshVertex`].
pub const MESH_VERTEX_STRIDE: usize = 88;

const FLAG_SKINNED: u32 = 1 << 0;

/// Single interleaved mesh vertex with PBR and optional skinning attributes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshVertex {
    pub pos: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub joints: [u16; 4],
    pub weights: [f32; 4],
}

impl Default for MeshVertex {
    fn default() -> Self {
        Self {
            pos: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            uv: [0.0, 0.0],
            color: [1.0, 1.0, 1.0, 1.0],
            joints: [0, 0, 0, 0],
            weights: [0.0, 0.0, 0.0, 0.0],
        }
    }
}

/// Decoded mesh asset chunk ready for `.pppak` storage or GPU upload.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshAssetChunk {
    pub name: String,
    pub vertices: Vec<MeshVertex>,
    pub indices: Vec<u32>,
    pub material_index: u32,
    pub bounds_center: [f32; 3],
    pub bounds_radius: f32,
    pub skinned: bool,
}

/// Encodes a [`MeshAssetChunk`] into canonical little-endian `.ppmesh` bytes.
pub fn encode_mesh(chunk: &MeshAssetChunk) -> EngineResult<Vec<u8>> {
    let name_bytes = chunk.name.as_bytes();
    if name_bytes.len() > MAX_MESH_NAME_BYTES {
        return Err(EngineError::InvalidArgument(format!(
            "mesh name length {} exceeds maximum {MAX_MESH_NAME_BYTES}",
            name_bytes.len()
        )));
    }
    if chunk.vertices.len() > MAX_MESH_VERTICES {
        return Err(EngineError::OutOfCapacity(format!(
            "mesh vertex count {} exceeds maximum {MAX_MESH_VERTICES}",
            chunk.vertices.len()
        )));
    }
    if chunk.indices.len() > MAX_MESH_INDICES {
        return Err(EngineError::OutOfCapacity(format!(
            "mesh index count {} exceeds maximum {MAX_MESH_INDICES}",
            chunk.indices.len()
        )));
    }
    if !chunk.indices.is_empty() && chunk.vertices.is_empty() {
        return Err(EngineError::InvalidArgument(
            "mesh has indices but zero vertices".to_owned(),
        ));
    }
    validate_vec3_finite("bounds_center", chunk.bounds_center)
        .map_err(EngineError::InvalidArgument)?;
    if !chunk.bounds_radius.is_finite() || chunk.bounds_radius < 0.0 {
        return Err(EngineError::InvalidArgument(format!(
            "mesh bounds_radius must be finite and >= 0.0, got {}",
            chunk.bounds_radius
        )));
    }

    let vertex_bytes = chunk
        .vertices
        .len()
        .checked_mul(MESH_VERTEX_STRIDE)
        .ok_or_else(|| EngineError::OutOfCapacity("mesh vertex buffer size overflow".to_owned()))?;
    let index_bytes =
        chunk.indices.len().checked_mul(4).ok_or_else(|| {
            EngineError::OutOfCapacity("mesh index buffer size overflow".to_owned())
        })?;
    let total_bytes = MESH_HEADER_SIZE
        .checked_add(name_bytes.len())
        .and_then(|n| n.checked_add(vertex_bytes))
        .and_then(|n| n.checked_add(index_bytes))
        .and_then(|n| n.checked_add(MESH_CHECKSUM_SIZE))
        .ok_or_else(|| EngineError::OutOfCapacity("mesh total buffer size overflow".to_owned()))?;

    let name_len = u32::try_from(name_bytes.len())
        .map_err(|_| EngineError::OutOfCapacity("mesh name length overflows u32".to_owned()))?;
    let vertex_count = u32::try_from(chunk.vertices.len())
        .map_err(|_| EngineError::OutOfCapacity("mesh vertex count overflows u32".to_owned()))?;
    let index_count = u32::try_from(chunk.indices.len())
        .map_err(|_| EngineError::OutOfCapacity("mesh index count overflows u32".to_owned()))?;

    let flags = if chunk.skinned { FLAG_SKINNED } else { 0 };
    let mut out = crate::codec_buffer(total_bytes)?;
    out.extend_from_slice(&MESH_MAGIC);
    out.extend_from_slice(&MESH_VERSION.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&chunk.material_index.to_le_bytes());
    write_f32_slice(&mut out, &chunk.bounds_center);
    out.extend_from_slice(&chunk.bounds_radius.to_le_bytes());
    out.extend_from_slice(&name_len.to_le_bytes());
    out.extend_from_slice(&vertex_count.to_le_bytes());
    out.extend_from_slice(&index_count.to_le_bytes());
    out.extend_from_slice(name_bytes);

    for (idx, v) in chunk.vertices.iter().enumerate() {
        validate_vertex(idx, v).map_err(EngineError::InvalidArgument)?;
        write_f32_slice(&mut out, &v.pos);
        write_f32_slice(&mut out, &v.normal);
        write_f32_slice(&mut out, &v.tangent);
        write_f32_slice(&mut out, &v.uv);
        write_f32_slice(&mut out, &v.color);
        for &joint in &v.joints {
            out.extend_from_slice(&joint.to_le_bytes());
        }
        write_f32_slice(&mut out, &v.weights);
    }

    let vcount = chunk.vertices.len();
    for (idx, &index) in chunk.indices.iter().enumerate() {
        if (index as usize) >= vcount {
            return Err(EngineError::InvalidArgument(format!(
                "mesh index[{idx}] = {index} out of bounds for {vcount} vertices"
            )));
        }
        out.extend_from_slice(&index.to_le_bytes());
    }

    let checksum = fnv1a_64(&out);
    out.extend_from_slice(&checksum.to_le_bytes());
    Ok(out)
}

/// Decodes and integrity-checks a `.ppmesh` binary mesh chunk.
pub fn decode_mesh(bytes: &[u8]) -> EngineResult<MeshAssetChunk> {
    let min_size = MESH_HEADER_SIZE + MESH_CHECKSUM_SIZE;
    if bytes.len() < min_size {
        return Err(EngineError::CorruptData(
            "mesh buffer smaller than minimum header + checksum size".to_owned(),
        ));
    }

    let body_len = bytes.len() - MESH_CHECKSUM_SIZE;
    let body = &bytes[..body_len];
    let stored_checksum = read_u64_le(&bytes[body_len..], 0)?;
    let computed_checksum = fnv1a_64(body);
    if computed_checksum != stored_checksum {
        return Err(EngineError::CorruptData(format!(
            "mesh checksum mismatch: expected {stored_checksum:#018x}, got {computed_checksum:#018x}"
        )));
    }

    if body[0..4] != MESH_MAGIC {
        return Err(EngineError::CorruptData("invalid mesh magic".to_owned()));
    }
    let version = read_u32_le(body, 4)?;
    if version != MESH_VERSION {
        return Err(EngineError::CorruptData(format!(
            "unsupported mesh version: {version} (expected {MESH_VERSION})"
        )));
    }
    let flags = read_u32_le(body, 8)?;
    if (flags & !FLAG_SKINNED) != 0 {
        return Err(EngineError::CorruptData(format!(
            "unsupported mesh flags: {flags:#010x}"
        )));
    }
    let skinned = (flags & FLAG_SKINNED) != 0;
    let material_index = read_u32_le(body, 12)?;
    let bounds_center = [
        read_f32_le(body, 16)?,
        read_f32_le(body, 20)?,
        read_f32_le(body, 24)?,
    ];
    validate_vec3_finite("bounds_center", bounds_center).map_err(EngineError::CorruptData)?;
    let bounds_radius = read_f32_le(body, 28)?;
    if !bounds_radius.is_finite() || bounds_radius < 0.0 {
        return Err(EngineError::CorruptData(format!(
            "mesh bounds_radius must be finite and >= 0.0, got {bounds_radius}"
        )));
    }

    let name_len = read_u32_le(body, 32)? as usize;
    let vertex_count = read_u32_le(body, 36)? as usize;
    let index_count = read_u32_le(body, 40)? as usize;

    if name_len > MAX_MESH_NAME_BYTES {
        return Err(EngineError::CorruptData(format!(
            "mesh name length {name_len} exceeds maximum {MAX_MESH_NAME_BYTES}"
        )));
    }
    if vertex_count > MAX_MESH_VERTICES {
        return Err(EngineError::CorruptData(format!(
            "mesh vertex count {vertex_count} exceeds maximum {MAX_MESH_VERTICES}"
        )));
    }
    if index_count > MAX_MESH_INDICES {
        return Err(EngineError::CorruptData(format!(
            "mesh index count {index_count} exceeds maximum {MAX_MESH_INDICES}"
        )));
    }
    if index_count > 0 && vertex_count == 0 {
        return Err(EngineError::CorruptData(
            "mesh has indices but zero vertices".to_owned(),
        ));
    }

    let vertex_bytes = vertex_count
        .checked_mul(MESH_VERTEX_STRIDE)
        .ok_or_else(|| EngineError::CorruptData("mesh vertex buffer size overflow".to_owned()))?;
    let index_bytes = index_count
        .checked_mul(4)
        .ok_or_else(|| EngineError::CorruptData("mesh index buffer size overflow".to_owned()))?;
    let expected_body_len = MESH_HEADER_SIZE
        .checked_add(name_len)
        .and_then(|n| n.checked_add(vertex_bytes))
        .and_then(|n| n.checked_add(index_bytes))
        .ok_or_else(|| EngineError::CorruptData("mesh body size overflow".to_owned()))?;

    if body.len() != expected_body_len {
        return Err(EngineError::CorruptData(format!(
            "mesh body size mismatch: expected {expected_body_len}, got {}",
            body.len()
        )));
    }

    let mut offset = MESH_HEADER_SIZE;
    let name_slice = &body[offset..offset + name_len];
    let name = std::str::from_utf8(name_slice)
        .map_err(|err| EngineError::CorruptData(format!("mesh name is not valid UTF-8: {err}")))?
        .to_owned();
    offset += name_len;

    let mut vertices = crate::codec_buffer(vertex_count)?;
    for idx in 0..vertex_count {
        let pos = [
            read_f32_le(body, offset)?,
            read_f32_le(body, offset + 4)?,
            read_f32_le(body, offset + 8)?,
        ];
        let normal = [
            read_f32_le(body, offset + 12)?,
            read_f32_le(body, offset + 16)?,
            read_f32_le(body, offset + 20)?,
        ];
        let tangent = [
            read_f32_le(body, offset + 24)?,
            read_f32_le(body, offset + 28)?,
            read_f32_le(body, offset + 32)?,
            read_f32_le(body, offset + 36)?,
        ];
        let uv = [
            read_f32_le(body, offset + 40)?,
            read_f32_le(body, offset + 44)?,
        ];
        let color = [
            read_f32_le(body, offset + 48)?,
            read_f32_le(body, offset + 52)?,
            read_f32_le(body, offset + 56)?,
            read_f32_le(body, offset + 60)?,
        ];
        let joints = [
            read_u16_le(body, offset + 64)?,
            read_u16_le(body, offset + 66)?,
            read_u16_le(body, offset + 68)?,
            read_u16_le(body, offset + 70)?,
        ];
        let weights = [
            read_f32_le(body, offset + 72)?,
            read_f32_le(body, offset + 76)?,
            read_f32_le(body, offset + 80)?,
            read_f32_le(body, offset + 84)?,
        ];
        let vertex = MeshVertex {
            pos,
            normal,
            tangent,
            uv,
            color,
            joints,
            weights,
        };
        validate_vertex(idx, &vertex).map_err(EngineError::CorruptData)?;
        vertices.push(vertex);
        offset += MESH_VERTEX_STRIDE;
    }

    let mut indices = crate::codec_buffer(index_count)?;
    for idx in 0..index_count {
        let index = read_u32_le(body, offset)?;
        if (index as usize) >= vertex_count {
            return Err(EngineError::CorruptData(format!(
                "mesh index[{idx}] = {index} out of bounds for {vertex_count} vertices"
            )));
        }
        indices.push(index);
        offset += 4;
    }

    Ok(MeshAssetChunk {
        name,
        vertices,
        indices,
        material_index,
        bounds_center,
        bounds_radius,
        skinned,
    })
}

fn validate_vec3_finite(label: &str, v: [f32; 3]) -> Result<(), String> {
    for (c, &val) in v.iter().enumerate() {
        if !val.is_finite() {
            return Err(format!("mesh {label}[{c}] is not finite: {val}"));
        }
    }
    Ok(())
}

fn validate_vertex(idx: usize, v: &MeshVertex) -> Result<(), String> {
    for (label, vals) in [
        ("pos", &v.pos[..]),
        ("normal", &v.normal[..]),
        ("tangent", &v.tangent[..]),
        ("uv", &v.uv[..]),
        ("color", &v.color[..]),
    ] {
        for (c, &val) in vals.iter().enumerate() {
            if !val.is_finite() {
                return Err(format!(
                    "mesh vertex[{idx}].{label}[{c}] is not finite: {val}"
                ));
            }
        }
    }
    for (c, &w) in v.weights.iter().enumerate() {
        if !w.is_finite() || w < 0.0 {
            return Err(format!(
                "mesh vertex[{idx}].weights[{c}] must be finite and >= 0.0, got {w}"
            ));
        }
    }
    Ok(())
}

fn write_f32_slice(out: &mut Vec<u8>, values: &[f32]) {
    for &v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn read_u16_le(buf: &[u8], offset: usize) -> EngineResult<u16> {
    let slice = buf
        .get(offset..offset + 2)
        .ok_or_else(|| EngineError::CorruptData("unexpected EOF reading u16".to_owned()))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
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

fn read_f32_le(buf: &[u8], offset: usize) -> EngineResult<f32> {
    Ok(f32::from_bits(read_u32_le(buf, offset)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn sample_triangle() -> MeshAssetChunk {
        MeshAssetChunk {
            name: "tri_hero".to_owned(),
            vertices: vec![
                MeshVertex {
                    pos: [0.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.0, 0.0],
                    color: [1.0, 0.5, 0.25, 1.0],
                    joints: [0, 1, 0, 0],
                    weights: [0.75, 0.25, 0.0, 0.0],
                },
                MeshVertex {
                    pos: [1.0, 0.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [1.0, 0.0],
                    color: [0.5, 1.0, 0.25, 1.0],
                    joints: [1, 2, 0, 0],
                    weights: [0.5, 0.5, 0.0, 0.0],
                },
                MeshVertex {
                    pos: [0.0, 1.0, 0.0],
                    normal: [0.0, 0.0, 1.0],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                    uv: [0.0, 1.0],
                    color: [0.25, 0.5, 1.0, 1.0],
                    joints: [2, 0, 0, 0],
                    weights: [1.0, 0.0, 0.0, 0.0],
                },
            ],
            indices: vec![0, 1, 2],
            material_index: 3,
            bounds_center: [0.5, 0.5, 0.0],
            bounds_radius: 0.70710677,
            skinned: true,
        }
    }

    fn resign(mut body: Vec<u8>) -> Vec<u8> {
        let checksum = fnv1a_64(&body);
        body.extend_from_slice(&checksum.to_le_bytes());
        body
    }

    #[test]
    fn mesh_codec_round_trips_sample_triangle() {
        let chunk = sample_triangle();
        let encoded = encode_mesh(&chunk).expect("encode");
        let decoded = decode_mesh(&encoded).expect("decode");
        assert_eq!(decoded, chunk);
    }

    #[test]
    fn mesh_codec_detects_every_single_bit_flip() {
        let encoded = encode_mesh(&sample_triangle()).expect("encode");
        for idx in 0..encoded.len() {
            let mut corrupted = encoded.clone();
            corrupted[idx] ^= 0x01;
            assert!(
                matches!(decode_mesh(&corrupted), Err(EngineError::CorruptData(_))),
                "bit flip at byte {idx} was not rejected"
            );
        }
    }

    #[test]
    fn mesh_codec_rejects_bad_magic_version_truncation_and_counts() {
        assert!(decode_mesh(&[]).is_err());
        assert!(decode_mesh(&[0u8; 51]).is_err());

        let encoded = encode_mesh(&sample_triangle()).expect("encode");
        let body = encoded[..encoded.len() - MESH_CHECKSUM_SIZE].to_vec();

        // Bad magic with valid checksum.
        let mut bad_magic = body.clone();
        bad_magic[0] = b'X';
        assert!(matches!(
            decode_mesh(&resign(bad_magic)),
            Err(EngineError::CorruptData(_))
        ));

        // Bad version with valid checksum.
        let mut bad_ver = body.clone();
        bad_ver[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert!(matches!(
            decode_mesh(&resign(bad_ver)),
            Err(EngineError::CorruptData(_))
        ));

        // Unknown flags with valid checksum.
        let mut bad_flags = body.clone();
        bad_flags[8..12].copy_from_slice(&0x2u32.to_le_bytes());
        assert!(matches!(
            decode_mesh(&resign(bad_flags)),
            Err(EngineError::CorruptData(_))
        ));

        // Excessive vertex count (must fail cleanly without OOM).
        let mut huge_verts = body.clone();
        huge_verts[36..40].copy_from_slice(&((MAX_MESH_VERTICES as u32) + 1).to_le_bytes());
        assert!(matches!(
            decode_mesh(&resign(huge_verts)),
            Err(EngineError::CorruptData(_))
        ));

        // Excessive index count.
        let mut huge_indices = body.clone();
        huge_indices[40..44].copy_from_slice(&((MAX_MESH_INDICES as u32) + 1).to_le_bytes());
        assert!(matches!(
            decode_mesh(&resign(huge_indices)),
            Err(EngineError::CorruptData(_))
        ));

        // Truncated body.
        let truncated = body[..body.len() - 4].to_vec();
        assert!(matches!(
            decode_mesh(&resign(truncated)),
            Err(EngineError::CorruptData(_))
        ));
    }

    #[test]
    fn mesh_codec_rejects_bad_indices_non_finite_and_nan_weights() {
        let mut bad_index = sample_triangle();
        bad_index.indices[2] = 99;
        assert!(encode_mesh(&bad_index).is_err());

        let mut nan_pos = sample_triangle();
        nan_pos.vertices[0].pos[0] = f32::NAN;
        assert!(encode_mesh(&nan_pos).is_err());

        let mut inf_norm = sample_triangle();
        inf_norm.vertices[0].normal[1] = f32::INFINITY;
        assert!(encode_mesh(&inf_norm).is_err());

        let mut nan_weight = sample_triangle();
        nan_weight.vertices[0].weights[1] = f32::NAN;
        assert!(encode_mesh(&nan_weight).is_err());

        let mut neg_weight = sample_triangle();
        neg_weight.vertices[0].weights[0] = -0.1;
        assert!(encode_mesh(&neg_weight).is_err());

        let mut neg_radius = sample_triangle();
        neg_radius.bounds_radius = -1.0;
        assert!(encode_mesh(&neg_radius).is_err());

        // Also test forged checksum carrying an out-of-bounds index and NaN weight.
        let valid = encode_mesh(&sample_triangle()).expect("encode");
        let mut forged = valid[..valid.len() - MESH_CHECKSUM_SIZE].to_vec();
        let last_idx_off = forged.len() - 4;
        forged[last_idx_off..].copy_from_slice(&42u32.to_le_bytes());
        assert!(matches!(
            decode_mesh(&resign(forged)),
            Err(EngineError::CorruptData(_))
        ));

        let mut forged_nan = valid[..valid.len() - MESH_CHECKSUM_SIZE].to_vec();
        let name_len = sample_triangle().name.len();
        let weight_off = MESH_HEADER_SIZE + name_len + 72;
        forged_nan[weight_off..weight_off + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(matches!(
            decode_mesh(&resign(forged_nan)),
            Err(EngineError::CorruptData(_))
        ));
    }

    #[test]
    fn mesh_codec_supports_empty_vertex_and_index_lists() {
        let empty = MeshAssetChunk {
            name: String::new(),
            vertices: Vec::new(),
            indices: Vec::new(),
            material_index: 0,
            bounds_center: [0.0, 0.0, 0.0],
            bounds_radius: 0.0,
            skinned: false,
        };
        let encoded = encode_mesh(&empty).expect("encode empty");
        let decoded = decode_mesh(&encoded).expect("decode empty");
        assert_eq!(decoded, empty);
    }

    fn arb_vertex() -> impl Strategy<Value = MeshVertex> {
        (
            prop::array::uniform3(-1000.0f32..1000.0f32),
            prop::array::uniform3(-1.0f32..1.0f32),
            prop::array::uniform4(-1.0f32..1.0f32),
            prop::array::uniform2(-16.0f32..16.0f32),
            prop::array::uniform4(0.0f32..1.0f32),
            prop::array::uniform4(0u16..64u16),
            prop::array::uniform4(0.0f32..1.0f32),
        )
            .prop_map(
                |(pos, normal, tangent, uv, color, joints, weights)| MeshVertex {
                    pos,
                    normal,
                    tangent,
                    uv,
                    color,
                    joints,
                    weights,
                },
            )
    }

    proptest! {
        #[test]
        fn mesh_codec_round_trips_arbitrary_chunks(
            name in "[a-zA-Z0-9_./-]{0,32}",
            vertices in prop::collection::vec(arb_vertex(), 1..=32),
            raw_indices in prop::collection::vec(0usize..32usize, 0..=96),
            material_index in any::<u32>(),
            bounds_center in prop::array::uniform3(-1000.0f32..1000.0f32),
            bounds_radius in 0.0f32..10_000.0f32,
            skinned in any::<bool>(),
        ) {
            let vlen = vertices.len();
            let indices: Vec<u32> = raw_indices.into_iter().map(|i| (i % vlen) as u32).collect();
            let chunk = MeshAssetChunk {
                name,
                vertices,
                indices,
                material_index,
                bounds_center,
                bounds_radius,
                skinned,
            };
            let encoded = encode_mesh(&chunk).expect("encode");
            let decoded = decode_mesh(&encoded).expect("decode");
            prop_assert_eq!(decoded.name, chunk.name);
            prop_assert_eq!(decoded.material_index, chunk.material_index);
            prop_assert_eq!(decoded.skinned, chunk.skinned);
            prop_assert_eq!(decoded.bounds_radius.to_bits(), chunk.bounds_radius.to_bits());
            for (a, b) in decoded.bounds_center.iter().zip(chunk.bounds_center.iter()) {
                prop_assert_eq!(a.to_bits(), b.to_bits());
            }
            prop_assert_eq!(decoded.vertices.len(), chunk.vertices.len());
            for (va, vb) in decoded.vertices.iter().zip(chunk.vertices.iter()) {
                prop_assert_eq!(va.joints, vb.joints);
                for (a, b) in va.pos.iter().chain(&va.normal).chain(&va.tangent).chain(&va.uv).chain(&va.color).chain(&va.weights)
                    .zip(vb.pos.iter().chain(&vb.normal).chain(&vb.tangent).chain(&vb.uv).chain(&vb.color).chain(&vb.weights))
                {
                    prop_assert_eq!(a.to_bits(), b.to_bits());
                }
            }
            prop_assert_eq!(decoded.indices, chunk.indices);
        }
    }
}
