//! Monumental luminous tree with buttress roots, forking limbs, and a crown of leaves.

use std::f32::consts::{PI, TAU};

use pp_base::Vec3;

use crate::mesh::{MeshData, PbrVertex, lerp, lerp_col4, push_sweep};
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
