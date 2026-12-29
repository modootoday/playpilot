//! Deterministic in-memory `glTF 2.0` (`.glb`/`.gltf`) and `.png` asset
//! cooking into canonical `PPMH` (`MeshAssetChunk`) and `PPTX`
//! (`TextureAssetChunk`) representations.

use std::io::Cursor;

use pp_assets::{
    MAX_MESH_INDICES, MAX_MESH_NAME_BYTES, MAX_MESH_VERTICES, MAX_TEX_DIMENSION, MeshAssetChunk,
    MeshVertex, TextureAssetChunk, TexturePixelFormat, generate_rgba8_mipmaps,
};
use pp_base::{EngineError, EngineResult};

const MAX_EMBEDDED_BUFFER_BYTES: usize = 256 * 1024 * 1024;
const MAX_PNG_DECODE_BYTES: usize = (MAX_TEX_DIMENSION as usize) * (MAX_TEX_DIMENSION as usize) * 8;

/// Decodes a `.glb` or self-contained `.gltf` buffer strictly in memory (zero
/// filesystem traversal) and cooks all triangle mesh primitives into
/// [`MeshAssetChunk`]s with normals, tangents, normalized skinning weights,
/// and bounding spheres.
pub fn cook_gltf_bytes(bytes: &[u8], logical_name: &str) -> EngineResult<Vec<MeshAssetChunk>> {
    let gltf = gltf::Gltf::from_slice(bytes).map_err(|err| {
        EngineError::InvalidArgument(format!("failed to parse glTF '{logical_name}': {err}"))
    })?;

    let buffers = resolve_in_memory_buffers(&gltf, logical_name)?;
    let mesh_count = gltf.document.meshes().len();
    let base_stem = logical_stem(logical_name);
    let mut chunks = Vec::new();

    for mesh in gltf.document.meshes() {
        let prim_count = mesh.primitives().len();
        let mesh_base_name = match mesh.name().map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => name.to_owned(),
            None if mesh_count > 1 => format!("{base_stem}_{}", mesh.index()),
            None => base_stem.clone(),
        };

        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles {
                return Err(EngineError::InvalidArgument(format!(
                    "glTF '{logical_name}' mesh '{}' primitive {} uses unsupported mode {:?} (expected Triangles)",
                    mesh_base_name,
                    primitive.index(),
                    primitive.mode()
                )));
            }

            let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
            let positions: Vec<[f32; 3]> = reader
                .read_positions()
                .ok_or_else(|| {
                    EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' mesh '{}' primitive {} is missing POSITION attribute",
                        mesh_base_name,
                        primitive.index()
                    ))
                })?
                .collect();

            if positions.len() > MAX_MESH_VERTICES {
                return Err(EngineError::OutOfCapacity(format!(
                    "glTF '{logical_name}' vertex count {} exceeds maximum {MAX_MESH_VERTICES}",
                    positions.len()
                )));
            }
            for (vi, pos) in positions.iter().enumerate() {
                ensure_finite_slice("POSITION", logical_name, vi, &pos[..])?;
            }

            let vertex_count = positions.len();
            let indices: Vec<u32> = match reader.read_indices() {
                Some(iter) => iter.into_u32().collect(),
                None => (0..vertex_count)
                    .map(|i| {
                        u32::try_from(i).map_err(|_| {
                            EngineError::OutOfCapacity(format!(
                                "glTF '{logical_name}' vertex index overflows u32"
                            ))
                        })
                    })
                    .collect::<EngineResult<Vec<u32>>>()?,
            };

            if indices.len() > MAX_MESH_INDICES {
                return Err(EngineError::OutOfCapacity(format!(
                    "glTF '{logical_name}' index count {} exceeds maximum {MAX_MESH_INDICES}",
                    indices.len()
                )));
            }
            if !indices.len().is_multiple_of(3) {
                return Err(EngineError::InvalidArgument(format!(
                    "glTF '{logical_name}' mesh '{}' primitive {} index count {} is not a multiple of 3",
                    mesh_base_name,
                    primitive.index(),
                    indices.len()
                )));
            }
            for (ii, &idx) in indices.iter().enumerate() {
                if (idx as usize) >= vertex_count {
                    return Err(EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' index[{ii}] = {idx} out of bounds for {vertex_count} vertices"
                    )));
                }
            }

            let normals = match reader.read_normals() {
                Some(iter) => {
                    let raw: Vec<[f32; 3]> = iter.collect();
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' NORMAL count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    let mut out = Vec::with_capacity(vertex_count);
                    for (vi, n) in raw.into_iter().enumerate() {
                        ensure_finite_slice("NORMAL", logical_name, vi, &n[..])?;
                        out.push(normalize_or_fallback(n, [0.0, 1.0, 0.0]));
                    }
                    out
                }
                None => compute_vertex_normals(&positions, &indices),
            };

            let uvs = match reader.read_tex_coords(0) {
                Some(iter) => {
                    let raw: Vec<[f32; 2]> = iter.into_f32().collect();
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' TEXCOORD_0 count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    for (vi, uv) in raw.iter().enumerate() {
                        ensure_finite_slice("TEXCOORD_0", logical_name, vi, &uv[..])?;
                    }
                    raw
                }
                None => vec![[0.0, 0.0]; vertex_count],
            };

            let colors = match reader.read_colors(0) {
                Some(iter) => {
                    let raw: Vec<[f32; 4]> = iter.into_rgba_f32().collect();
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' COLOR_0 count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    for (vi, col) in raw.iter().enumerate() {
                        ensure_finite_slice("COLOR_0", logical_name, vi, &col[..])?;
                    }
                    raw
                }
                None => vec![[1.0, 1.0, 1.0, 1.0]; vertex_count],
            };

            let tangents = match reader.read_tangents() {
                Some(iter) => {
                    let raw: Vec<[f32; 4]> = iter.collect();
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' TANGENT count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    let mut out = Vec::with_capacity(vertex_count);
                    for (vi, t) in raw.into_iter().enumerate() {
                        ensure_finite_slice("TANGENT", logical_name, vi, &t[..])?;
                        let ortho = orthogonalize_tangent(normals[vi], [t[0], t[1], t[2]]);
                        let w = if t[3] < 0.0 { -1.0 } else { 1.0 };
                        out.push([ortho[0], ortho[1], ortho[2], w]);
                    }
                    out
                }
                None => compute_tangents(&positions, &normals, &uvs, &indices),
            };

            let joints_opt = reader
                .read_joints(0)
                .map(|iter| iter.into_u16().collect::<Vec<[u16; 4]>>());
            let weights_opt = reader
                .read_weights(0)
                .map(|iter| iter.into_f32().collect::<Vec<[f32; 4]>>());

            let skinned = joints_opt.is_some() || weights_opt.is_some();

            let joints = match joints_opt {
                Some(raw) => {
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' JOINTS_0 count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    raw
                }
                None => vec![[0u16; 4]; vertex_count],
            };

            let weights = match weights_opt {
                Some(raw) => {
                    if raw.len() != vertex_count {
                        return Err(EngineError::InvalidArgument(format!(
                            "glTF '{logical_name}' WEIGHTS_0 count {} != POSITION count {vertex_count}",
                            raw.len()
                        )));
                    }
                    let mut out = Vec::with_capacity(vertex_count);
                    for (vi, w) in raw.into_iter().enumerate() {
                        out.push(normalize_weights(logical_name, vi, w)?);
                    }
                    out
                }
                None => vec![[0.0f32; 4]; vertex_count],
            };

            let mut vertices = Vec::with_capacity(vertex_count);
            for i in 0..vertex_count {
                vertices.push(MeshVertex {
                    pos: positions[i],
                    normal: normals[i],
                    tangent: tangents[i],
                    uv: uvs[i],
                    color: colors[i],
                    joints: joints[i],
                    weights: weights[i],
                });
            }

            let (bounds_center, bounds_radius) = compute_bounding_sphere(&positions);
            let raw_name = if prim_count > 1 {
                format!("{mesh_base_name}_p{}", primitive.index())
            } else {
                mesh_base_name.clone()
            };
            let name = truncate_utf8(&raw_name, MAX_MESH_NAME_BYTES);
            let material_index = primitive.material().index().unwrap_or(0) as u32;

            chunks.push(MeshAssetChunk {
                name,
                vertices,
                indices,
                material_index,
                bounds_center,
                bounds_radius,
                skinned,
            });
        }
    }

    if chunks.is_empty() {
        return Err(EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' contains no mesh primitives"
        )));
    }

    Ok(chunks)
}

/// Decodes an 8-bit PNG (RGB, RGBA, Grayscale, GrayscaleAlpha, or Indexed via
/// expansion) into RGBA8 and generates its complete 2x2 box-filter mipmap chain.
pub fn cook_png_bytes(bytes: &[u8], srgb: bool) -> EngineResult<TextureAssetChunk> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder
        .read_info()
        .map_err(|err| EngineError::InvalidArgument(format!("failed to read PNG header: {err}")))?;

    let info = reader.info();
    let width = info.width;
    let height = info.height;
    if width == 0 || height == 0 || width > MAX_TEX_DIMENSION || height > MAX_TEX_DIMENSION {
        return Err(EngineError::InvalidArgument(format!(
            "PNG dimensions {width}x{height} out of valid range 1..={MAX_TEX_DIMENSION}"
        )));
    }

    let out_buf_size = reader.output_buffer_size().ok_or_else(|| {
        EngineError::OutOfCapacity("PNG output buffer size overflows usize".to_owned())
    })?;
    if out_buf_size > MAX_PNG_DECODE_BYTES {
        return Err(EngineError::OutOfCapacity(format!(
            "PNG decoded buffer size {out_buf_size} exceeds maximum {MAX_PNG_DECODE_BYTES}"
        )));
    }

    let mut raw = vec![0u8; out_buf_size];
    let output_info = reader.next_frame(&mut raw).map_err(|err| {
        EngineError::InvalidArgument(format!("failed to decode PNG frame: {err}"))
    })?;

    if output_info.bit_depth != png::BitDepth::Eight {
        return Err(EngineError::InvalidArgument(format!(
            "unsupported PNG bit depth {:?} (expected 8-bit)",
            output_info.bit_depth
        )));
    }

    let data = &raw[..output_info.buffer_size()];
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| EngineError::OutOfCapacity("PNG pixel count overflow".to_owned()))?;
    let rgba_len = pixel_count
        .checked_mul(4)
        .ok_or_else(|| EngineError::OutOfCapacity("PNG RGBA8 buffer size overflow".to_owned()))?;

    let rgba = match output_info.color_type {
        png::ColorType::Rgba => {
            if data.len() != rgba_len {
                return Err(EngineError::InvalidArgument(format!(
                    "PNG RGBA payload size mismatch: expected {rgba_len}, got {}",
                    data.len()
                )));
            }
            data.to_vec()
        }
        png::ColorType::Rgb => {
            let expected = pixel_count
                .checked_mul(3)
                .ok_or_else(|| EngineError::OutOfCapacity("PNG RGB size overflow".to_owned()))?;
            if data.len() != expected {
                return Err(EngineError::InvalidArgument(format!(
                    "PNG RGB payload size mismatch: expected {expected}, got {}",
                    data.len()
                )));
            }
            let mut out = Vec::with_capacity(rgba_len);
            for px in data.as_chunks::<3>().0 {
                out.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
            out
        }
        png::ColorType::Grayscale => {
            if data.len() != pixel_count {
                return Err(EngineError::InvalidArgument(format!(
                    "PNG Grayscale payload size mismatch: expected {pixel_count}, got {}",
                    data.len()
                )));
            }
            let mut out = Vec::with_capacity(rgba_len);
            for &g in data {
                out.extend_from_slice(&[g, g, g, 255]);
            }
            out
        }
        png::ColorType::GrayscaleAlpha => {
            let expected = pixel_count.checked_mul(2).ok_or_else(|| {
                EngineError::OutOfCapacity("PNG GrayscaleAlpha size overflow".to_owned())
            })?;
            if data.len() != expected {
                return Err(EngineError::InvalidArgument(format!(
                    "PNG GrayscaleAlpha payload size mismatch: expected {expected}, got {}",
                    data.len()
                )));
            }
            let mut out = Vec::with_capacity(rgba_len);
            for px in data.as_chunks::<2>().0 {
                out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            out
        }
        png::ColorType::Indexed => {
            return Err(EngineError::InvalidArgument(
                "PNG indexed color was not expanded to RGB/RGBA".to_owned(),
            ));
        }
    };

    let mips = generate_rgba8_mipmaps(width, height, &rgba)?;
    let format = if srgb {
        TexturePixelFormat::Rgba8UnormSrgb
    } else {
        TexturePixelFormat::Rgba8Unorm
    };

    Ok(TextureAssetChunk {
        width,
        height,
        format,
        mips,
    })
}

fn resolve_in_memory_buffers(gltf: &gltf::Gltf, logical_name: &str) -> EngineResult<Vec<Vec<u8>>> {
    let mut resolved = Vec::with_capacity(gltf.document.buffers().len());
    for buffer in gltf.document.buffers() {
        let data = match buffer.source() {
            gltf::buffer::Source::Bin => {
                let blob = gltf.blob.as_ref().ok_or_else(|| {
                    EngineError::InvalidArgument(format!(
                        "glTF '{logical_name}' buffer {} references GLB binary chunk, but no BIN chunk is present",
                        buffer.index()
                    ))
                })?;
                if blob.len() > MAX_EMBEDDED_BUFFER_BYTES {
                    return Err(EngineError::OutOfCapacity(format!(
                        "glTF '{logical_name}' BIN chunk exceeds maximum {MAX_EMBEDDED_BUFFER_BYTES} bytes"
                    )));
                }
                blob.clone()
            }
            gltf::buffer::Source::Uri(uri) => {
                decode_data_uri_base64(uri, logical_name, buffer.index())?
            }
        };

        if data.len() < buffer.length() {
            return Err(EngineError::InvalidArgument(format!(
                "glTF '{logical_name}' buffer {} length {} is smaller than declared {}",
                buffer.index(),
                data.len(),
                buffer.length()
            )));
        }
        resolved.push(data);
    }
    Ok(resolved)
}

fn decode_data_uri_base64(
    uri: &str,
    logical_name: &str,
    buffer_index: usize,
) -> EngineResult<Vec<u8>> {
    let rest = uri.strip_prefix("data:").ok_or_else(|| {
        EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' buffer {buffer_index} uses unsupported external URI '{uri}' (only GLB BIN or embedded data:...;base64,... URIs are allowed)"
        ))
    })?;
    let (_, encoded) = rest.split_once(";base64,").ok_or_else(|| {
        EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' buffer {buffer_index} data URI must use ';base64,' encoding"
        ))
    })?;

    decode_base64_strict(encoded).map_err(|msg| {
        EngineError::InvalidArgument(format!(
            "glTF '{logical_name}' buffer {buffer_index} invalid base64 payload: {msg}"
        ))
    })
}

fn decode_base64_strict(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: Vec<u8> = input
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .collect();
    if cleaned.is_empty() {
        return Ok(Vec::new());
    }
    if !cleaned.len().is_multiple_of(4) {
        return Err(format!(
            "base64 length {} is not a multiple of 4",
            cleaned.len()
        ));
    }

    let max_out = (cleaned.len() / 4)
        .checked_mul(3)
        .ok_or_else(|| "base64 output size overflow".to_owned())?;
    if max_out > MAX_EMBEDDED_BUFFER_BYTES {
        return Err(format!(
            "base64 decoded size {max_out} exceeds maximum {MAX_EMBEDDED_BUFFER_BYTES} bytes"
        ));
    }

    let mut out = Vec::with_capacity(max_out);
    let num_chunks = cleaned.len() / 4;
    for (ci, chunk) in cleaned.as_chunks::<4>().0.iter().enumerate() {
        let is_last = ci + 1 == num_chunks;
        let pad_count = chunk.iter().rev().take_while(|&&b| b == b'=').count();
        if pad_count > 2 || (pad_count > 0 && !is_last) {
            return Err("invalid base64 padding".to_owned());
        }

        let a = b64_val(chunk[0])?;
        let b = b64_val(chunk[1])?;
        let c = if chunk[2] == b'=' {
            0
        } else {
            b64_val(chunk[2])?
        };
        let d = if chunk[3] == b'=' {
            0
        } else {
            b64_val(chunk[3])?
        };

        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            out.push((b << 4) | (c >> 2));
        }
        if chunk[3] != b'=' {
            out.push((c << 6) | d);
        }
    }
    Ok(out)
}

fn b64_val(byte: u8) -> Result<u8, String> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        other => Err(format!("unexpected base64 byte 0x{other:02x}")),
    }
}

fn ensure_finite_slice(
    attr: &str,
    logical_name: &str,
    vertex_idx: usize,
    vals: &[f32],
) -> EngineResult<()> {
    for (c, &v) in vals.iter().enumerate() {
        if !v.is_finite() {
            return Err(EngineError::InvalidArgument(format!(
                "glTF '{logical_name}' {attr}[{vertex_idx}][{c}] is not finite: {v}"
            )));
        }
    }
    Ok(())
}

fn normalize_weights(logical_name: &str, vertex_idx: usize, w: [f32; 4]) -> EngineResult<[f32; 4]> {
    let mut sum = 0.0f32;
    for (c, &val) in w.iter().enumerate() {
        if !val.is_finite() || val < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "glTF '{logical_name}' WEIGHTS_0[{vertex_idx}][{c}] must be finite and >= 0.0, got {val}"
            )));
        }
        sum += val;
    }
    if sum > 1e-8 {
        let inv = 1.0 / sum;
        Ok([w[0] * inv, w[1] * inv, w[2] * inv, w[3] * inv])
    } else {
        Ok([0.0, 0.0, 0.0, 0.0])
    }
}

fn compute_vertex_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut acc = vec![[0.0f32; 3]; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let e1 = sub3(positions[i1], positions[i0]);
        let e2 = sub3(positions[i2], positions[i0]);
        let n = cross3(e1, e2);
        for idx in [i0, i1, i2] {
            acc[idx] = add3(acc[idx], n);
        }
    }
    acc.into_iter()
        .map(|n| normalize_or_fallback(n, [0.0, 1.0, 0.0]))
        .collect()
}

fn compute_tangents(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Vec<[f32; 4]> {
    let vcount = positions.len();
    let mut tan1 = vec![[0.0f32; 3]; vcount];
    let mut tan2 = vec![[0.0f32; 3]; vcount];

    for tri in indices.as_chunks::<3>().0 {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        let p0 = positions[i0];
        let p1 = positions[i1];
        let p2 = positions[i2];
        let uv0 = uvs[i0];
        let uv1 = uvs[i1];
        let uv2 = uvs[i2];

        let e1 = sub3(p1, p0);
        let e2 = sub3(p2, p0);
        let du1 = uv1[0] - uv0[0];
        let dv1 = uv1[1] - uv0[1];
        let du2 = uv2[0] - uv0[0];
        let dv2 = uv2[1] - uv0[1];

        let denom = du1 * dv2 - du2 * dv1;
        if denom.abs() <= 1e-8 || !denom.is_finite() {
            continue;
        }
        let r = 1.0 / denom;
        let sdir = [
            (e1[0] * dv2 - e2[0] * dv1) * r,
            (e1[1] * dv2 - e2[1] * dv1) * r,
            (e1[2] * dv2 - e2[2] * dv1) * r,
        ];
        let tdir = [
            (e2[0] * du1 - e1[0] * du2) * r,
            (e2[1] * du1 - e1[1] * du2) * r,
            (e2[2] * du1 - e1[2] * du2) * r,
        ];
        if sdir.iter().chain(&tdir).all(|v| v.is_finite()) {
            for idx in [i0, i1, i2] {
                tan1[idx] = add3(tan1[idx], sdir);
                tan2[idx] = add3(tan2[idx], tdir);
            }
        }
    }

    let mut tangents = Vec::with_capacity(vcount);
    for i in 0..vcount {
        let n = normals[i];
        let t = orthogonalize_tangent(n, tan1[i]);
        let handedness = if dot3(cross3(n, t), tan2[i]) < 0.0 {
            -1.0
        } else {
            1.0
        };
        tangents.push([t[0], t[1], t[2], handedness]);
    }
    tangents
}

fn orthogonalize_tangent(n: [f32; 3], t: [f32; 3]) -> [f32; 3] {
    let ndt = dot3(n, t);
    let ortho = [t[0] - n[0] * ndt, t[1] - n[1] * ndt, t[2] - n[2] * ndt];
    let len_sq = dot3(ortho, ortho);
    if len_sq > 1e-12 && len_sq.is_finite() {
        let inv = 1.0 / len_sq.sqrt();
        [ortho[0] * inv, ortho[1] * inv, ortho[2] * inv]
    } else {
        // Fallback arbitrary tangent guaranteed orthogonal to n.
        let axis = if n[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
        normalize_or_fallback(cross3(axis, n), [1.0, 0.0, 0.0])
    }
}

fn compute_bounding_sphere(positions: &[[f32; 3]]) -> ([f32; 3], f32) {
    let Some(&first) = positions.first() else {
        return ([0.0, 0.0, 0.0], 0.0);
    };
    let mut min_p = first;
    let mut max_p = first;
    for &p in positions {
        for c in 0..3 {
            min_p[c] = min_p[c].min(p[c]);
            max_p[c] = max_p[c].max(p[c]);
        }
    }
    let center = [
        (min_p[0] + max_p[0]) * 0.5,
        (min_p[1] + max_p[1]) * 0.5,
        (min_p[2] + max_p[2]) * 0.5,
    ];
    let mut radius_sq = 0.0f32;
    for &p in positions {
        let d = sub3(p, center);
        radius_sq = radius_sq.max(dot3(d, d));
    }
    (center, radius_sq.sqrt())
}

fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize_or_fallback(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let len_sq = dot3(v, v);
    if len_sq > 1e-12 && len_sq.is_finite() {
        let inv = 1.0 / len_sq.sqrt();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        fallback
    }
}

fn logical_stem(logical_name: &str) -> String {
    let file_part = logical_name.rsplit('/').next().unwrap_or(logical_name);
    match file_part.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => file_part.to_owned(),
    }
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}
