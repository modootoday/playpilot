//! Deterministic endpoint collapses for cooked triangle primitives.
//! A level retains the source bounding sphere and original vertex attributes.

use pp_assets::{MAX_MESH_INDICES, MAX_MESH_NAME_BYTES, MAX_MESH_VERTICES, MeshAssetChunk};
use pp_base::{DVec3, EngineError, EngineResult};

const NONE: u32 = u32::MAX;
const MAX_FAN: usize = 24;

fn buffer<T>(n: usize) -> EngineResult<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| EngineError::OutOfCapacity("LOD scratch allocation failed".into()))?;
    Ok(v)
}

fn position(mesh: &MeshAssetChunk, i: u32) -> DVec3 {
    DVec3::from(mesh.vertices[i as usize].pos.map(f64::from))
}

/// Per-primitive build data. Element zero describes the original mesh.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MeshBuildInfo {
    pub generated_tangents: bool,
    pub triangles_per_level: Vec<usize>,
}

impl MeshBuildInfo {
    pub(crate) fn build(
        mesh: &MeshAssetChunk,
        generated_tangents: bool,
    ) -> EngineResult<(Self, Vec<MeshAssetChunk>)> {
        let levels = generate_mesh_lods(mesh)?;
        let triangles_per_level = std::iter::once(mesh)
            .chain(&levels)
            .map(|level| level.indices.len() / 3)
            .collect();
        Ok((
            Self {
                generated_tangents,
                triangles_per_level,
            },
            levels,
        ))
    }
}

/// Produces up to three successively smaller levels after LOD0. A mesh with no
/// safe interior edge collapses has no additional levels. No vertices are welded.
pub fn generate_mesh_lods(mesh: &MeshAssetChunk) -> EngineResult<Vec<MeshAssetChunk>> {
    if mesh.indices.len() > MAX_MESH_INDICES || mesh.vertices.len() > MAX_MESH_VERTICES {
        return Err(EngineError::OutOfCapacity(
            "LOD mesh exceeds codec limits".into(),
        ));
    }
    if mesh.name.len() > MAX_MESH_NAME_BYTES
        || mesh.bounds_center.iter().any(|f| !f.is_finite())
        || !mesh.bounds_radius.is_finite()
        || mesh.bounds_radius < 0.0
        || !mesh.indices.len().is_multiple_of(3)
        || mesh
            .indices
            .iter()
            .any(|&i| i as usize >= mesh.vertices.len())
        || mesh.vertices.iter().any(|v| {
            v.pos
                .iter()
                .chain(&v.uv)
                .chain(&v.normal)
                .chain(&v.tangent)
                .chain(&v.weights)
                .chain(&v.color)
                .any(|f| !f.is_finite())
                || v.weights.iter().any(|&weight| weight < 0.0)
        })
    {
        return Err(EngineError::InvalidArgument("invalid LOD mesh data".into()));
    }
    let mut levels = buffer(3)?;
    for _ in 0..3 {
        let parent = levels.last().unwrap_or(mesh);
        if parent.indices.len() < 12 {
            break;
        }
        let Some(level) = simplify(parent)? else {
            break;
        };
        levels.push(level);
    }
    Ok(levels)
}

fn simplify(mesh: &MeshAssetChunk) -> EngineResult<Option<MeshAssetChunk>> {
    // Intrusive lists of incident corners avoid an allocation per vertex.
    let count = mesh.vertices.len();
    let mut first = buffer(count)?;
    first.resize(count, NONE);
    let mut next = buffer(mesh.indices.len())?;
    for (corner, &v) in mesh.indices.iter().enumerate() {
        next.push(std::mem::replace(&mut first[v as usize], corner as u32));
    }
    let mut locked = buffer(count)?;
    locked.resize(count, false);
    let mut replacement = buffer(count)?;
    replacement.extend(0..count as u32);
    let mut removed = 0;
    let mut ring = [(0, 0); MAX_FAN];
    for i in 0..count {
        if locked[i] {
            continue;
        }
        let mut corner = first[i];
        let mut n = 0;
        while corner != NONE && n < MAX_FAN {
            let k = corner as usize;
            let base = k - k % 3;
            ring[n] = (
                mesh.indices[base + (k + 1) % 3],
                mesh.indices[base + (k + 2) % 3],
            );
            n += 1;
            corner = next[k];
        }
        if corner != NONE || n < 4 {
            continue;
        }
        let fan = &mut ring[..n];
        // A single closed ring is required. Split UV seams and borders stay fixed.
        if !closed_ring(fan)
            || fan
                .iter()
                .any(|&(v, _)| locked[v as usize] || v as usize == i)
        {
            continue;
        }
        let center = position(mesh, i as u32);
        // Try the shortest edge first, using source order to break distance ties.
        fan.sort_unstable_by(|&(a, _), &(b, _)| {
            center
                .distance_squared(position(mesh, a))
                .total_cmp(&center.distance_squared(position(mesh, b)))
                .then(a.cmp(&b))
        });
        let candidate = fan
            .iter()
            .map(|&(v, _)| v)
            .find(|&v| compatible(mesh, i, v, fan, &first, &next));
        if let Some(v) = candidate {
            replacement[i] = v;
            locked[i] = true;
            for &(j, _) in fan.iter() {
                locked[j as usize] = true;
            }
            removed += 1;
        }
    }
    if removed == 0 {
        return Ok(None);
    }
    let mut indices = buffer(mesh.indices.len() - 6 * removed)?;
    let mut vertices = buffer(count - removed)?;
    first.fill(NONE);
    for tri in mesh.indices.as_chunks::<3>().0 {
        let t = tri.map(|v| replacement[v as usize]);
        if t != *tri && (t[0] == t[1] || t[1] == t[2] || t[2] == t[0]) {
            continue;
        }
        for v in t {
            let slot = &mut first[v as usize];
            if *slot == NONE {
                *slot = vertices.len() as u32;
                vertices.push(mesh.vertices[v as usize]);
            }
            indices.push(*slot);
        }
    }
    Ok(Some(MeshAssetChunk {
        name: mesh.name.clone(),
        vertices,
        indices,
        material_index: mesh.material_index,
        bounds_center: mesh.bounds_center,
        bounds_radius: mesh.bounds_radius,
        skinned: mesh.skinned,
    }))
}

fn closed_ring(fan: &mut [(u32, u32)]) -> bool {
    for k in 1..fan.len() {
        let end = fan[k - 1].1;
        if fan[..k].iter().any(|&(a, _)| a == end) {
            return false;
        }
        let Some(j) = fan[k..].iter().position(|&(a, _)| a == end) else {
            return false;
        };
        fan.swap(k, k + j);
    }
    fan[fan.len() - 1].1 == fan[0].0
}

fn compatible(
    mesh: &MeshAssetChunk,
    i: usize,
    v: u32,
    fan: &[(u32, u32)],
    first: &[u32],
    next: &[u32],
) -> bool {
    let src = &mesh.vertices[i];
    let dst = &mesh.vertices[v as usize];
    if src.tangent[3] != dst.tangent[3]
        || (mesh.skinned && (src.joints != dst.joints || src.weights != dst.weights))
    {
        return false;
    }
    // Disallow a new diagonal that is already part of another triangle.
    let mut corner = first[v as usize];
    let mut degree = 0;
    while corner != NONE {
        degree += 1;
        if degree > MAX_FAN {
            return false;
        }
        let k = corner as usize;
        for &other in &mesh.indices[k - k % 3..k - k % 3 + 3] {
            if other != v
                && fan.iter().any(|&(a, _)| a == other)
                && !fan.contains(&(v, other))
                && !fan.contains(&(other, v))
            {
                return false;
            }
        }
        corner = next[k];
    }
    let old = position(mesh, i as u32);
    let new = position(mesh, v);
    for &(a, b) in fan {
        if a == v || b == v {
            continue;
        }
        let pa = position(mesh, a);
        let pb = position(mesh, b);
        let before = (pa - old).cross(pb - old);
        let after = (pa - new).cross(pb - new);
        // Reject degeneracy, winding changes and folds over 60 degrees.
        if before.dot(after) <= 0.5 * before.length() * after.length() {
            return false;
        }
        let [u, w] = mesh.vertices[a as usize].uv.map(f64::from);
        let [x, y] = mesh.vertices[b as usize].uv.map(f64::from);
        let area = |[s, t]: [f64; 2]| (u - s) * (y - t) - (w - t) * (x - s);
        let uv = area(src.uv.map(f64::from));
        if uv != 0.0 && uv * area(dst.uv.map(f64::from)) <= 0.0 {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_assets::{MeshVertex, decode_mesh, encode_mesh};

    fn grid() -> MeshAssetChunk {
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for z in 0..9 {
            for x in 0..9 {
                vertices.push(MeshVertex {
                    pos: [x as f32, 0.0, z as f32],
                    uv: [x as f32 / 8.0, z as f32 / 8.0],
                    ..Default::default()
                });
                if x < 8 && z < 8 {
                    let a = z * 9 + x;
                    indices.extend([a, a + 9, a + 10, a, a + 10, a + 1]);
                }
            }
        }
        MeshAssetChunk {
            name: "grid".into(),
            vertices,
            indices,
            material_index: 7,
            bounds_center: [4.0, 0.0, 4.0],
            bounds_radius: 6.0,
            skinned: false,
        }
    }

    #[test]
    fn levels_preserve_boundary_winding_and_material() -> EngineResult<()> {
        let mut source = grid();
        source.name = "\u{00e9}".repeat(MAX_MESH_NAME_BYTES / 2);
        let levels = generate_mesh_lods(&source)?;
        assert!(!levels.is_empty());
        assert_eq!(levels, generate_mesh_lods(&source)?);
        let mut count = source.indices.len();
        for level in levels {
            assert!(level.indices.len() < count);
            count = level.indices.len();
            assert_eq!(level.material_index, source.material_index);
            assert_eq!(level.name, source.name);
            assert_eq!(level.bounds_center, source.bounds_center);
            assert_eq!(level.bounds_radius, source.bounds_radius);
            for v in &source.vertices {
                if [0.0, 8.0].contains(&v.pos[0]) || [0.0, 8.0].contains(&v.pos[2]) {
                    assert!(level.vertices.contains(v));
                }
            }
            for tri in level.indices.as_chunks::<3>().0 {
                let [a, b, c] = tri.map(|i| position(&level, i));
                assert!((b - a).cross(c - a).y > 0.0);
            }
            assert_eq!(decode_mesh(&encode_mesh(&level)?)?, level);
        }
        Ok(())
    }

    #[test]
    fn rejects_codec_invalid_metadata_before_simplification() {
        type InvalidCase = (&'static str, fn(&mut MeshAssetChunk));
        let cases: [InvalidCase; 6] = [
            ("nonfinite center", |m| m.bounds_center[1] = f32::NAN),
            ("infinite center", |m| m.bounds_center[0] = f32::INFINITY),
            ("negative radius", |m| m.bounds_radius = -1.0),
            ("nonfinite radius", |m| m.bounds_radius = f32::INFINITY),
            ("oversize UTF-8 name", |m| {
                m.name = "\u{00e9}".repeat(MAX_MESH_NAME_BYTES / 2 + 1);
            }),
            ("negative weight", |m| m.vertices[0].weights[0] = -0.5),
        ];
        let mut accepted = Vec::new();
        for small in [false, true] {
            for (label, mutate) in cases {
                let mut mesh = grid();
                if small {
                    mesh.indices.truncate(3);
                }
                mutate(&mut mesh);
                assert!(
                    matches!(encode_mesh(&mesh), Err(EngineError::InvalidArgument(_))),
                    "codec oracle rejected a different way: {label}"
                );
                if !matches!(
                    generate_mesh_lods(&mesh),
                    Err(EngineError::InvalidArgument(_))
                ) {
                    accepted.push((label, small));
                }
            }
        }
        assert!(accepted.is_empty(), "invalid LOD cases: {accepted:?}");
    }

    #[test]
    fn rejects_bad_geometry_and_locks_joint_discontinuities() -> EngineResult<()> {
        let mut mesh = grid();
        mesh.skinned = true;
        for (i, v) in mesh.vertices.iter_mut().enumerate() {
            v.joints[0] = i as u16;
            v.weights[0] = 1.0;
        }
        assert!(generate_mesh_lods(&mesh)?.is_empty());
        mesh.indices[0] = u32::MAX;
        assert!(generate_mesh_lods(&mesh).is_err());
        mesh.indices.pop();
        assert!(generate_mesh_lods(&mesh).is_err());
        Ok(())
    }
}
