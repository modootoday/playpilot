//! Curved subdivision that rounds off the facets of low-resolution skinned meshes.

use std::collections::BTreeMap;

use pp_base::Vec3;
use pp_render::{SkinnedMeshData, SkinnedVertex};

/// Share of the full curvature given to new vertices, as usual for Phong tessellation.
const CURVATURE: f32 = 0.75;

/// Smooth normals shared by all vertices at one position.
///
/// Curving by them keeps seams closed, even where vertices differ in normal or material.
pub(crate) struct SmoothNormals(BTreeMap<[u32; 3], Vec3>);

impl SmoothNormals {
    /// Averages the normals of `vertices`, given as positions and normals.
    pub(crate) fn of(vertices: impl Iterator<Item = ([f32; 3], [f32; 3])>) -> Self {
        let mut sums = BTreeMap::new();
        for (position, normal) in vertices {
            *sums.entry(Self::key(position)).or_insert(Vec3::ZERO) += Vec3::from_array(normal);
        }
        Self(sums)
    }

    fn key(position: [f32; 3]) -> [u32; 3] {
        // Adding zero turns negative zero into positive zero.
        position.map(|x| (x + 0.0).to_bits())
    }

    /// Point halfway between `a` and `b` on the curved surface.
    fn halfway(&self, a: [f32; 3], b: [f32; 3]) -> Vec3 {
        let middle = (Vec3::from_array(a) + Vec3::from_array(b)) * 0.5;
        let drop_to_plane = |corner: [f32; 3]| {
            let normal = self.0.get(&Self::key(corner)).copied().unwrap_or_default();
            let normal = normal.normalize_or_zero();
            normal * (middle - Vec3::from_array(corner)).dot(normal)
        };
        middle - (drop_to_plane(a) + drop_to_plane(b)) * (0.5 * CURVATURE)
    }
}

/// Splits every triangle into four and bends the new edges along the surface.
pub(crate) fn refine(mesh: &SkinnedMeshData, normals: &SmoothNormals) -> SkinnedMeshData {
    let mut refined = SkinnedMeshData {
        vertices: mesh.vertices.clone(),
        indices: Vec::with_capacity(mesh.indices.len() * 4),
        bind_pose_inv: mesh.bind_pose_inv,
    };
    let mut middles = BTreeMap::new();
    for &[a, b, c] in mesh.indices.as_chunks::<3>().0 {
        let [ab, bc, ca] = [(a, b), (b, c), (c, a)].map(|(from, to)| {
            *middles
                .entry((from.min(to), from.max(to)))
                .or_insert_with(|| {
                    let ends = [from, to].map(|index| mesh.vertices[index as usize]);
                    let mut middle = blend(&ends[0], &ends[1]);
                    middle.pos = normals.halfway(ends[0].pos, ends[1].pos).to_array();
                    refined.vertices.push(middle);
                    refined.vertices.len() as u32 - 1
                })
        });
        refined
            .indices
            .extend_from_slice(&[a, ab, ca, ab, b, bc, ca, bc, c, ab, bc, ca]);
    }
    refined
}

/// Average of two vertices, keeping the four strongest joints.
fn blend(a: &SkinnedVertex, b: &SkinnedVertex) -> SkinnedVertex {
    fn mean<const N: usize>(a: [f32; N], b: [f32; N]) -> [f32; N] {
        std::array::from_fn(|i| (a[i] + b[i]) * 0.5)
    }
    let mut shares = BTreeMap::new();
    for vertex in [a, b] {
        for (joint, weight) in vertex.joints.iter().zip(vertex.weights) {
            *shares.entry(*joint).or_insert(0.0) += weight;
        }
    }
    let mut shares: Vec<(u32, f32)> = shares.into_iter().collect();
    shares.sort_by(|x, y| y.1.total_cmp(&x.1));
    shares.resize(4, (0, 0.0));
    let total: f32 = shares.iter().map(|(_, weight)| weight).sum();
    let unit = |v: [f32; 3], fallback| Vec3::from_array(v).normalize_or(fallback);
    let normal = unit(mean(a.normal, b.normal), Vec3::from_array(a.normal));
    let [x, y, z, _] = mean(a.tangent, b.tangent);
    SkinnedVertex {
        pos: mean(a.pos, b.pos),
        normal: normal.to_array(),
        tangent: unit([x, y, z], Vec3::X).extend(a.tangent[3]).to_array(),
        uv: mean(a.uv, b.uv),
        color: mean(a.color, b.color),
        rough_metal_mat_ao: mean(a.rough_metal_mat_ao, b.rough_metal_mat_ao),
        emissive: mean(a.emissive, b.emissive),
        joints: std::array::from_fn(|i| shares[i].0),
        weights: std::array::from_fn(|i| shares[i].1 / total.max(1e-6)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_base::Mat4;
    use pp_render::HUMANOID_BONE_COUNT;

    /// Unit octahedron whose top and bottom follow different joints.
    fn octahedron() -> SkinnedMeshData {
        let corners = [
            Vec3::X,
            Vec3::Z,
            Vec3::NEG_X,
            Vec3::NEG_Z,
            Vec3::Y,
            Vec3::NEG_Y,
        ];
        let vertices = corners.map(|corner| SkinnedVertex {
            pos: corner.to_array(),
            normal: corner.to_array(),
            tangent: [1.0, 0.0, 0.0, 1.0],
            uv: [0.0; 2],
            color: [1.0; 4],
            rough_metal_mat_ao: [0.5, 0.0, 0.0, 1.0],
            emissive: [0.0; 3],
            joints: [u32::from(corner.y > 0.0), 0, 0, 0],
            weights: [1.0, 0.0, 0.0, 0.0],
        });
        let sides = (0..4_u32).flat_map(|i| {
            let next = (i + 1) % 4;
            [next, i, 4, i, next, 5]
        });
        SkinnedMeshData {
            vertices: vertices.to_vec(),
            indices: sides.collect(),
            bind_pose_inv: [Mat4::IDENTITY; HUMANOID_BONE_COUNT],
        }
    }

    #[test]
    fn refining_rounds_the_surface_and_keeps_it_closed() {
        let mesh = octahedron();
        let normals = SmoothNormals::of(mesh.vertices.iter().map(|v| (v.pos, v.normal)));
        let refined = refine(&mesh, &normals);
        assert!(refined.is_valid());
        assert_eq!(refined.indices.len(), mesh.indices.len() * 4);
        // Twelve edges gain one shared vertex each, so no edge is split twice.
        assert_eq!(refined.vertices.len(), 6 + 12);
        for vertex in &refined.vertices[6..] {
            let radius = Vec3::from_array(vertex.pos).length();
            assert!(
                (0.85..=1.0).contains(&radius),
                "{radius}, flat would be 0.71"
            );
        }
        for triangle in refined.indices.as_chunks::<3>().0 {
            let [a, b, c] = triangle.map(|i| Vec3::from_array(refined.vertices[i as usize].pos));
            assert!((b - a).cross(c - a).dot(a + b + c) > 0.0);
        }
    }
}
