//! Monumental luminous tree with buttress roots, forking limbs, and a crown of leaves.

use std::f32::consts::{PI, TAU};

use pp_base::{Mat4, Quat, Vec3};

use crate::mesh::{
    MeshData, PbrVertex, build_cylinder_mesh, build_sphere_mesh, lerp, lerp_col4, push_sweep,
};
use crate::sweep::Sweep;

/// Main limbs leaving the trunk.
const LIMBS: usize = 9;
/// Child branches of a limb and of a branch.
const FORKS: [usize; 2] = [5, 4];
/// Leaves on every twig.
const LEAVES_PER_TWIG: usize = 26;

/// Builds a monumental luminous tree standing `height` tall on the origin.
///
/// `trunk_color` tints the bark and `glow_color` is the radiance the leaves give off.
pub fn build_spectral_tree_mesh(
    height: f32,
    trunk_color: [f32; 4],
    glow_color: [f32; 3],
) -> MeshData {
    let height = height.abs().max(4.0);
    let tint = |bark: [f32; 3], glow: [f32; 3], limit: [f32; 3]| {
        let channel = |i: usize| (trunk_color[i] * bark[i] + glow_color[i] * glow[i]).min(limit[i]);
        [channel(0), channel(1), channel(2), 1.0]
    };
    let mut tree = Tree {
        mesh: MeshData::new(),
        height,
        bark: trunk_color,
        glow: glow_color,
        inner_leaf: tint([0.55, 0.48, 0.32], [0.52, 0.42, 0.16], [0.96, 0.84, 0.42]),
        outer_leaf: tint([0.72, 0.50, 0.24], [0.24, 0.18, 0.08], [0.82, 0.58, 0.24]),
        crown: Vec3::Y * height * 0.62,
        random: 0x9E37_79B9,
    };
    tree.roots();
    tree.trunk_and_limbs();
    tree.mesh
}

/// Two inexpensive procedural crown silhouettes sharing a tree's height and palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeProxyDetail {
    /// Individual tree visible in the middle distance.
    Medium,
    /// Tree-shaped representative of a distant canopy cluster.
    Far,
}

/// Builds a rooted, opaque low-poly trunk and clustered crown proxy.
///
/// Shares the detailed spectral tree's bark and leaf palette, rather than a
/// large full-detail tree or a view-facing texture. Far grove coverage is
/// represented by multiple independently rooted instances of this proxy.
pub fn build_spectral_tree_proxy_mesh(
    height: f32,
    trunk_color: [f32; 4],
    glow_color: [f32; 3],
    detail: TreeProxyDetail,
) -> MeshData {
    let leaf = |bark: [f32; 3], glow: [f32; 3], limit: [f32; 3]| {
        let channel = |i: usize| (trunk_color[i] * bark[i] + glow_color[i] * glow[i]).min(limit[i]);
        [channel(0), channel(1), channel(2), 1.0]
    };
    let inner = leaf([0.55, 0.48, 0.32], [0.52, 0.42, 0.16], [0.96, 0.84, 0.42]);
    let outer = leaf([0.72, 0.50, 0.24], [0.24, 0.18, 0.08], [0.82, 0.58, 0.24]);
    let emission = [
        glow_color[0] * 0.16,
        glow_color[1] * 0.12,
        glow_color[2] * 0.045,
    ];
    build_tree_proxy_with_palette(height, trunk_color, inner, outer, emission, detail)
}

/// Builds an opaque rooted tree proxy with an ordinary, non-emissive palette.
///
/// Colors are authored independently for bark, crown center, and outer crown.
/// Medium uses a forked trunk and asymmetric crown; Far retains the shared proxy geometry.
pub fn build_ordinary_tree_proxy_mesh(
    height: f32,
    bark: [f32; 4],
    inner_leaf: [f32; 4],
    outer_leaf: [f32; 4],
    detail: TreeProxyDetail,
) -> MeshData {
    match detail {
        TreeProxyDetail::Medium => build_ordinary_medium_tree(height, bark, inner_leaf, outer_leaf),
        TreeProxyDetail::Far => {
            build_tree_proxy_with_palette(height, bark, inner_leaf, outer_leaf, [0.0; 3], detail)
        }
    }
}

fn build_ordinary_medium_tree(
    height: f32,
    bark: [f32; 4],
    inner: [f32; 4],
    outer: [f32; 4],
) -> MeshData {
    let h = height.abs().max(4.0);
    let mut candidate = MeshData::new();
    let trunk = build_cylinder_mesh(
        h * 0.043,
        h * 0.016,
        h * 0.62,
        6,
        bark,
        [0.78, 0.04],
        [0.; 3],
    );
    candidate.append_transformed(
        &trunk,
        Mat4::from_translation(Vec3::Y * h * 0.29),
        None,
        None,
    );
    // Two actual connected tapered woody branches start within the trunk
    // and end within the deliberately asymmetric upper clumps.
    for (start, end) in [
        (Vec3::new(0., 0.43, 0.), Vec3::new(-0.20, 0.71, -0.04)),
        (Vec3::new(0., 0.38, 0.), Vec3::new(0.20, 0.64, 0.07)),
    ] {
        let a = start * h;
        let b = end * h;
        let axis = b - a;
        let branch = build_cylinder_mesh(
            h * 0.022,
            h * 0.008,
            axis.length(),
            4,
            bark,
            [0.78, 0.04],
            [0.; 3],
        );
        candidate.append_transformed(
            &branch,
            Mat4::from_rotation_translation(
                Quat::from_rotation_arc(Vec3::Y, axis.normalize()),
                (a + b) * 0.5,
            ),
            None,
            None,
        );
    }
    // Deliberately unequal clump heights, offsets, ring phases and radii.
    // Fixed deterministic profile, no per-root shape data.
    let clumps = [
        (Vec3::new(-0.02, 0.79, 0.015), Vec3::new(0.23, 0.20, 0.225)),
        (
            Vec3::new(-0.20, 0.63, 0.035),
            Vec3::new(0.185, 0.165, 0.185),
        ),
        (Vec3::new(0.20, 0.66, -0.025), Vec3::new(0.185, 0.18, 0.18)),
        (Vec3::new(0.025, 0.63, 0.205), Vec3::new(0.18, 0.16, 0.15)),
        (Vec3::new(-0.065, 0.68, -0.20), Vec3::new(0.18, 0.17, 0.155)),
        (Vec3::new(0.13, 0.81, -0.08), Vec3::new(0.15, 0.16, 0.14)),
    ];
    for (k, (center, radii)) in clumps.into_iter().enumerate() {
        let center = center * h;
        let radii = radii * h;
        let base = candidate.vertices.len() as u32;
        let vertex = |q: Vec3, uv: [f32; 2]| {
            let position = center + q * radii;
            let normal = (q / radii).normalize();
            PbrVertex::new(
                position.to_array(),
                normal.to_array(),
                if k == 0 { inner } else { outer },
                [uv[0], uv[1], 0.62, 0.],
                [0.; 3],
                1.,
            )
        };
        candidate.vertices.push(vertex(Vec3::NEG_Y, [0.5, 0.]));
        for ring in 0..2 {
            let y = if ring == 0 { -0.36 } else { 0.42 };
            for j in 0..=6 {
                let j0 = j % 6;
                let angle = j0 as f32 * TAU / 6. + k as f32 * 0.37 + ring as f32 * 0.21;
                let radial = [0.99, 0.90, 0.98, 0.93, 1., 0.89][(j0 + k + ring * 2) % 6];
                let q = Vec3::new(angle.cos() * radial, y, angle.sin() * radial);
                candidate
                    .vertices
                    .push(vertex(q, [j as f32 / 6., (y + 1.) / 2.]));
            }
        }
        candidate.vertices.push(vertex(Vec3::Y, [0.5, 1.]));
        let mut face = |i: u32, j: u32, k: u32| {
            let mut idx = [base + i, base + j, base + k];
            let v = idx.map(|i| Vec3::from_array(candidate.vertices[i as usize].pos));
            let n = (v[1] - v[0]).cross(v[2] - v[0]);
            if n.dot((v[0] + v[1] + v[2]) / 3. - center) < 0. {
                idx.swap(1, 2);
            }
            candidate.indices.extend(idx);
        };
        for j in 0..6u32 {
            face(0, 1 + j, 2 + j);
            face(1 + j, 8 + j, 2 + j);
            face(2 + j, 8 + j, 9 + j);
            face(15, 9 + j, 8 + j);
        }
    }
    candidate
}

fn build_tree_proxy_with_palette(
    height: f32,
    trunk_color: [f32; 4],
    inner: [f32; 4],
    outer: [f32; 4],
    emission: [f32; 3],
    detail: TreeProxyDetail,
) -> MeshData {
    let h = height.abs().max(4.0);
    let mut mesh = MeshData::new();
    let trunk = build_cylinder_mesh(
        h * 0.043,
        h * 0.016,
        h * 0.62,
        if detail == TreeProxyDetail::Far { 4 } else { 6 },
        trunk_color,
        [0.78, 0.04],
        [0.0; 3],
    );
    mesh.append_transformed(
        &trunk,
        Mat4::from_translation(Vec3::Y * h * 0.29),
        None,
        None,
    );
    let (rings, segments, lobes): (_, _, &[(Vec3, Vec3)]) = match detail {
        TreeProxyDetail::Medium => (
            3,
            6,
            &[
                (Vec3::new(0.0, 0.79, 0.0), Vec3::new(0.22, 0.20, 0.23)),
                (Vec3::new(-0.22, 0.64, 0.04), Vec3::new(0.19, 0.15, 0.18)),
                (Vec3::new(0.22, 0.67, -0.04), Vec3::new(0.19, 0.17, 0.18)),
                (Vec3::new(0.04, 0.65, 0.22), Vec3::new(0.19, 0.14, 0.18)),
                (Vec3::new(-0.04, 0.69, -0.22), Vec3::new(0.19, 0.16, 0.18)),
            ],
        ),
        TreeProxyDetail::Far => (
            3,
            6,
            &[
                (Vec3::new(0.0, 0.76, 0.0), Vec3::new(0.30, 0.23, 0.32)),
                (Vec3::new(-0.21, 0.65, 0.09), Vec3::new(0.28, 0.17, 0.26)),
                (Vec3::new(0.22, 0.68, -0.09), Vec3::new(0.28, 0.18, 0.26)),
            ],
        ),
    };
    for (index, (center, radii)) in lobes.iter().enumerate() {
        let tint = if index == 0 { inner } else { outer };
        let crown = if detail == TreeProxyDetail::Far {
            build_faceted_canopy(tint, emission)
        } else {
            build_sphere_mesh(1.0, rings, segments, tint, 0.62, 0.0, emission)
        };
        mesh.append_transformed(
            &crown,
            Mat4::from_translation(*center * h) * Mat4::from_scale(*radii * h),
            None,
            None,
        );
    }
    mesh
}

// Twelve-triangle, smoothly shaded sixfold crown for subpixel/far silhouettes.
// This is intentionally a volume proxy rather than an exact leaf representation.
fn build_faceted_canopy(color: [f32; 4], emissive: [f32; 3]) -> MeshData {
    let mut mesh = MeshData::new();
    let vertex = |p: Vec3| {
        PbrVertex::new(
            p.to_array(),
            p.normalize_or(Vec3::Y).to_array(),
            color,
            [0.0, 0.0, 0.62, 0.0],
            emissive,
            1.0,
        )
    };
    for k in 0..6 {
        let angle = k as f32 * TAU / 6.0;
        let next = (k + 1) as f32 * TAU / 6.0;
        let p = Vec3::new(angle.cos(), 0.0, angle.sin());
        let q = Vec3::new(next.cos(), 0.0, next.sin());
        mesh.push_tri(vertex(Vec3::Y), vertex(q), vertex(p));
        mesh.push_tri(vertex(-Vec3::Y), vertex(p), vertex(q));
    }
    mesh
}

struct Tree {
    mesh: MeshData,
    height: f32,
    bark: [f32; 4],
    glow: [f32; 3],
    inner_leaf: [f32; 4],
    outer_leaf: [f32; 4],
    /// Center of the foliage, from which leaves turn outward.
    crown: Vec3,
    random: u32,
}

impl Tree {
    /// Next repeatable random number between `low` and `high`.
    fn random(&mut self, low: f32, high: f32) -> f32 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 17;
        self.random ^= self.random << 5;
        lerp(low, high, (self.random >> 8) as f32 / 16_777_216.0)
    }

    /// Appends a bark tube, brighter where `glow` is higher.
    fn limb(&mut self, sweep: &Sweep, sides: usize, rows: usize, glow: f32) {
        let color = lerp_col4(
            [
                self.bark[0] * 0.55,
                self.bark[1] * 0.48,
                self.bark[2] * 0.40,
                1.0,
            ],
            self.bark,
            (glow * 3.0).min(1.0),
        );
        let emissive = [
            self.glow[0] * glow,
            self.glow[1] * glow * 0.8,
            self.glow[2] * glow * 0.5,
        ];
        push_sweep(
            &mut self.mesh,
            sweep,
            [sides, rows],
            color,
            [0.78, 0.04],
            emissive,
        );
    }

    /// Buttress roots that flow out of the trunk and dive into the ground.
    fn roots(&mut self) {
        let h = self.height;
        for index in 0..9 {
            let angle = index as f32 / 9.0 * TAU + self.random(-0.2, 0.2);
            let reach = h * self.random(0.15, 0.27);
            let bend = self.random(-0.45, 0.45);
            let at = |turn: f32, out: f32, y: f32| {
                let (sin, cos) = (angle + turn).sin_cos();
                Vec3::new(cos * out, y * h, sin * out)
            };
            let points = vec![
                (at(0.0, h * 0.020, 0.200), h * 0.016),
                (at(0.0, h * 0.042, 0.095), h * 0.026),
                (at(bend * 0.2, h * 0.082, 0.028), h * 0.024),
                (at(bend * 0.6, reach * 0.65, 0.006), h * 0.015),
                (at(bend, reach, -0.040), h * 0.004),
            ];
            let side = at(0.0, 1.0, 0.0).with_y(0.0).cross(Vec3::Y);
            self.limb(&Sweep::new(points, side), 7, 14, 0.03);
        }
    }

    fn trunk_and_limbs(&mut self) {
        let h = self.height;
        // Three strands wind around each other into one gnarled trunk.
        for strand in 0..3 {
            let points = (0..=8).map(|step| {
                let t = step as f32 / 8.0;
                let turn = strand as f32 / 3.0 * TAU + t * 3.4;
                let spread = h * lerp(0.036, 0.010, t);
                let lean = Vec3::new((t * 3.1).sin(), 0.0, (t * 2.3).sin()) * h * 0.022;
                let center = Vec3::new(
                    turn.cos() * spread,
                    h * (t * 0.60 - 0.02),
                    turn.sin() * spread,
                ) + lean;
                (center, h * lerp(0.046, 0.013, t.powf(0.8)))
            });
            self.limb(&Sweep::new(points.collect(), Vec3::Z), 10, 30, 0.07);
        }

        for index in 0..LIMBS {
            // Golden-angle steps keep limbs from shading each other.
            let angle = index as f32 * 2.4 + self.random(-0.2, 0.2);
            let rank = index as f32 / (LIMBS - 1) as f32;
            let climb = lerp(0.42, 1.25, rank) + self.random(-0.08, 0.08);
            let direction = Vec3::new(
                angle.cos() * climb.cos(),
                climb.sin(),
                angle.sin() * climb.cos(),
            );
            let start = Vec3::new(0.0, h * lerp(0.36, 0.56, rank), 0.0);
            let length = h * lerp(0.36, 0.27, rank);
            self.branch(start, direction, length, h * 0.017, 0);
        }
    }

    /// Grows a bending branch and everything it carries.
    fn branch(&mut self, start: Vec3, direction: Vec3, length: f32, radius: f32, level: usize) {
        let across = direction.cross(Vec3::Y).normalize_or(Vec3::X);
        let sway = across * self.random(-0.16, 0.16) * length;
        // Heavy limbs sag before their tips reach for the light.
        let sag = Vec3::Y * length * self.random(0.02, 0.09);
        let sweep = Sweep::new(
            vec![
                (start, radius),
                (
                    start + direction * length * 0.35 + sway - sag,
                    radius * 0.72,
                ),
                (
                    start + direction * length * 0.70 + sway * 0.4,
                    radius * 0.46,
                ),
                (start + direction * length + sag * 1.6, radius * 0.16),
            ],
            across,
        );
        let (sides, rows) = [(7, 12), (5, 7), (3, 3)][level.min(2)];
        self.limb(&sweep, sides, rows, [0.10, 0.16, 0.24][level.min(2)]);

        let Some(&forks) = FORKS.get(level) else {
            self.leaves(&sweep);
            return;
        };
        for fork in 0..forks {
            let v = lerp(0.38, 1.0, fork as f32 / (forks - 1) as f32);
            let forward = sweep.direction(v);
            let turn = fork as f32 * 2.4 + self.random(-0.5, 0.5);
            let aside = sweep.outward(turn / TAU, v);
            // The last fork carries the branch on; the others spread sideways.
            let open = if fork + 1 == forks { 0.25 } else { 0.95 };
            let onward = (forward + aside * open + Vec3::Y * 0.18).normalize_or(Vec3::Y);
            let size = self.random(0.42, 0.56);
            let (origin, thickness) = sweep.center(v);
            self.branch(origin, onward, length * size, thickness * 0.80, level + 1);
        }
    }

    /// Scatters leaves around a twig.
    fn leaves(&mut self, twig: &Sweep) {
        for index in 0..LEAVES_PER_TWIG {
            let v = lerp(0.10, 1.0, index as f32 / (LEAVES_PER_TWIG - 1) as f32);
            let turn = index as f32 * 0.382 + self.random(0.0, 0.15);
            let away = twig.outward(turn, v);
            let hang = Vec3::Y * self.random(-0.55, 0.35);
            let forward = (away + twig.direction(v) * 0.7 + hang).normalize_or(Vec3::Y);
            let stem = twig.center(v).0 + away * self.height * self.random(0.0, 0.016);
            let length = self.height * self.random(0.026, 0.044);
            self.leaf(stem, forward, length);
        }
    }

    /// Appends one folded leaf, visible from both sides.
    fn leaf(&mut self, stem: Vec3, forward: Vec3, length: f32) {
        let spin = self.random(0.0, PI);
        let flat = forward.cross(Vec3::Y).normalize_or(Vec3::X);
        let side = flat * spin.cos() + flat.cross(forward) * spin.sin();
        let up = side.cross(forward);
        let middle = stem + forward * length * 0.45;
        let half = side * length * 0.27;
        let raise = up * length * 0.09;
        let corners = [
            stem,
            middle + half + raise,
            stem + forward * length,
            middle - half + raise,
        ];

        // Leaves deep in the crown are shaded; the outer shell catches the light.
        let outward = middle - self.crown;
        let depth = (outward.length() / (self.height * 0.36)).clamp(0.0, 1.0);
        let shell = outward.normalize_or(Vec3::Y);
        let color = lerp_col4(self.inner_leaf, self.outer_leaf, self.random(0.0, 1.0));
        let radiance = lerp(0.30, 0.13, depth) * self.random(0.6, 1.3);
        let emissive = [
            self.glow[0] * radiance,
            self.glow[1] * radiance * 0.72,
            self.glow[2] * radiance * 0.28,
        ];
        let ao = lerp(0.45, 1.0, depth);
        let corner = |index: usize, face: Vec3| {
            let uv = [[0.5, 0.0], [1.0, 0.45], [0.5, 1.0], [0.0, 0.45]][index];
            PbrVertex::new(
                corners[index].to_array(),
                (shell * 0.8 + face * 0.6).normalize_or(shell).to_array(),
                color,
                [uv[0], uv[1], 0.62, 0.0],
                emissive,
                ao,
            )
        };
        let front = |index| corner(index, up);
        self.mesh.push_quad(front(0), front(1), front(2), front(3));
        let back = |index| corner(index, -up);
        self.mesh.push_quad(back(0), back(3), back(2), back(1));
    }
}

#[cfg(test)]
mod proxy_tests {
    use super::*;

    // Orthographic triangle coverage, independent of the proxy generator.
    // Compare three azimuths against the detailed tree at a fixed 64px scale.
    fn silhouette(mesh: &MeshData, yaw: f32) -> Vec<bool> {
        let mut mask = vec![false; 64 * 64];
        let (sin, cos) = yaw.sin_cos();
        let point = |id: u32| {
            let [x, y, z] = mesh.vertices[id as usize].pos;
            [32.0 + (x * cos + z * sin) * 3.0, 58.0 - y * 3.0]
        };
        let edge = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
            (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
        };
        for tri in mesh.indices.as_chunks::<3>().0 {
            let [a, b, c] = [point(tri[0]), point(tri[1]), point(tri[2])];
            if edge(a, b, c).abs() < 1e-6 {
                continue;
            }
            let bounds = |axis: usize| {
                let min = a[axis].min(b[axis]).min(c[axis]).floor().clamp(0.0, 63.0) as usize;
                let max = a[axis].max(b[axis]).max(c[axis]).ceil().clamp(0.0, 63.0) as usize;
                min..=max
            };
            for y in bounds(1) {
                for x in bounds(0) {
                    let p = [x as f32 + 0.5, y as f32 + 0.5];
                    let e = [edge(a, b, p), edge(b, c, p), edge(c, a, p)];
                    if e.iter().all(|v| *v >= 0.0) || e.iter().all(|v| *v <= 0.0) {
                        mask[y * 64 + x] = true;
                    }
                }
            }
        }
        mask
    }

    #[test]
    fn proxy_triangle_cost_and_projected_coverage_against_detailed_tree() {
        let bark = [0.36, 0.24, 0.14, 1.0];
        let glow = [1.0, 0.7, 0.3];
        let full = build_spectral_tree_mesh(16.0, bark, glow);
        let medium = build_spectral_tree_proxy_mesh(16.0, bark, glow, TreeProxyDetail::Medium);
        let far = build_spectral_tree_proxy_mesh(16.0, bark, glow, TreeProxyDetail::Far);
        assert!(full.indices.len() > medium.indices.len());
        assert!(medium.indices.len() > far.indices.len());
        assert_eq!(far.indices.len() / 3, 52);
        for mesh in [&medium, &far] {
            assert!(
                mesh.indices
                    .iter()
                    .all(|i| (*i as usize) < mesh.vertices.len())
            );
            assert!(
                mesh.vertices
                    .iter()
                    .all(|v| v.pos.iter().chain(&v.normal).all(|x| x.is_finite()))
            );
            let min = mesh
                .vertices
                .iter()
                .map(|v| v.pos[1])
                .fold(f32::INFINITY, f32::min);
            let max = mesh
                .vertices
                .iter()
                .map(|v| v.pos[1])
                .fold(f32::NEG_INFINITY, f32::max);
            assert!(min <= 0.0 && min > -1.0 && max > 14.0 && max <= 16.0);
        }
        eprintln!(
            "tree triangles: full={} medium={} far={}",
            full.indices.len() / 3,
            medium.indices.len() / 3,
            far.indices.len() / 3
        );
        for yaw in [0.0, 0.7, 1.4] {
            let reference = silhouette(&full, yaw);
            let n = reference.iter().filter(|b| **b).count();
            for (kind, mesh) in [("medium", &medium), ("far", &far)] {
                let proxy = silhouette(mesh, yaw);
                let p = proxy.iter().filter(|b| **b).count();
                let intersection = proxy
                    .iter()
                    .zip(&reference)
                    .filter(|(a, b)| **a && **b)
                    .count();
                let union = n + p - intersection;
                eprintln!(
                    "{kind} yaw={yaw}: detailed={n}px proxy={p}px coverage ratio={:.3} IoU={:.3}",
                    p as f64 / n as f64,
                    intersection as f64 / union as f64
                );
                assert!(intersection > 0 && p > 0);
                assert!(p * 4 >= n && p <= n * 3);
            }
        }
    }
}
