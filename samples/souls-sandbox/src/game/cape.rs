//! Simulated pleated cloth cape skinned over side-by-side `SpringBoneChain` strands.

use pp_anim::{HumanoidPose, SpringBoneChain, SpringBoneConfig, SpringSphereCollider};
use pp_base::{EngineResult, Mat4, Quat, Vec3};
use pp_render::{HUMANOID_BONE_COUNT, MaterialAtlasId, SkinnedMeshData, SkinnedVertex};

/// Number of Verlet cloth strands hanging across the shoulders.
pub const CAPE_STRANDS: usize = 7;
/// Number of simulated nodes per strand from collar to hem.
pub const CAPE_STRAND_NODES: usize = 8;
/// Total skinning matrix count bound to each cape mesh (`CAPE_STRANDS * CAPE_STRAND_NODES`).
pub const CAPE_BONE_COUNT: usize = CAPE_STRANDS * CAPE_STRAND_NODES;

const NODE_SPACING: f32 = 0.145;
/// Unscaled cape width at the shoulders and at the hem.
const CAPE_WIDTH: [f32; 2] = [0.46, 0.96];
/// Mesh quads between neighboring simulated nodes along each axis.
const CAPE_SUBDIVISION: usize = 3;
/// Number of vertical pleats across the cloth and their depth at the hem.
const PLEATS: f32 = 5.5;
const PLEAT_DEPTH: f32 = 0.030;
/// Acceleration of the cloth per unit of travel speed through the air, in `1/s`.
const AIR_DRAG: f32 = 2.0;
/// Extra wind caught by the leeward edge so cross-winds fan the cloth open.
const WIND_FAN: f32 = 0.85;
/// Unscaled collar anchor relative to the humanoid torso joint.
const COLLAR: Vec3 = Vec3::new(0.0, 0.42, 0.175);
/// Joint index used by the rigid shoulder mantle inside `build_skinned_humanoid_mesh`.
const CAPE_ANCHOR_JOINT: u32 = 13;

/// Computes the character root matrix including procedural root bounce/offset.
#[inline]
pub fn character_root(world_pos: Vec3, yaw: f32, scale: f32, pose: &HumanoidPose) -> Mat4 {
    Mat4::from_scale_rotation_translation(
        Vec3::splat(scale),
        Quat::from_rotation_y(yaw),
        world_pos + pose.root_offset * scale,
    )
}

/// Removes the short rigid shoulder mantle triangles so the simulated cloth cape replaces them
/// cleanly with zero z-fighting.
pub fn remove_rigid_mantle(body: &mut SkinnedMeshData) {
    let uses_mantle_anchor = |index: &u32| {
        let vertex = &body.vertices[*index as usize];
        vertex
            .joints
            .iter()
            .zip(&vertex.weights)
            .any(|(joint, weight)| *joint == CAPE_ANCHOR_JOINT && *weight > 0.0)
    };
    let mut filtered = Vec::with_capacity(body.indices.len());
    for tri in body.indices.as_chunks::<3>().0 {
        if !tri.iter().any(uses_mantle_anchor) {
            filtered.extend_from_slice(tri);
        }
    }
    body.indices = filtered;
}

/// Multi-strand Verlet cloth simulation driven by torso collar anchors and body sphere colliders.
#[derive(Clone)]
pub struct SimulatedCape {
    strands: Vec<SpringBoneChain>,
    scale: f32,
    time_sec: f32,
}

impl SimulatedCape {
    /// Creates a new cape sized for `scale` and reset to the character's collar anchors.
    pub fn new(
        pose: &HumanoidPose,
        root: Mat4,
        yaw: f32,
        scale: f32,
        wind: Vec3,
    ) -> EngineResult<Self> {
        let config = SpringBoneConfig {
            stiffness: 10.0,
            damping: 0.012,
            wind,
            max_bend_angle_rad: 1.45,
            point_radius: 0.03 * scale,
            ..SpringBoneConfig::default()
        };
        let mut strands = (0..CAPE_STRANDS)
            .map(|strand| {
                let nodes = (0..CAPE_STRAND_NODES).map(|node| cape_rest(strand, node) * scale);
                SpringBoneChain::new(nodes.collect(), config)
            })
            .collect::<EngineResult<Vec<_>>>()?;
        let turn = Quat::from_rotation_y(yaw);
        for (strand, chain) in strands.iter_mut().enumerate() {
            // Preserve the existing damping at 60 Hz with four substeps,
            // and calibrate attenuation to that duration at other rates.
            chain.set_damping_reference_step(Some(1.0 / 240.0))?;
            chain.reset(collar(pose, root, strand), turn);
        }
        Ok(Self {
            strands,
            scale,
            time_sec: 0.0,
        })
    }

    /// Snaps all strands back to the character's current collar anchors.
    pub fn reset(&mut self, pose: &HumanoidPose, root: Mat4, yaw: f32) {
        let turn = Quat::from_rotation_y(yaw);
        for (strand, chain) in self.strands.iter_mut().enumerate() {
            chain.reset(collar(pose, root, strand), turn);
        }
    }

    /// Advances the cloth simulation in character-local space by `dt` seconds against torso,
    /// pelvis, and leg colliders, incorporating `character_velocity` as relative headwind.
    pub fn step(
        &mut self,
        pose: &HumanoidPose,
        root: Mat4,
        yaw: f32,
        wind: Vec3,
        character_velocity: Vec3,
        dt: f32,
    ) {
        let step_dt = dt.clamp(1.0 / 240.0, 1.0 / 20.0);
        let colliders = body_colliders(pose, root, self.scale);
        let turn = Quat::from_rotation_y(yaw);
        self.time_sec += step_dt;

        let max_travel = 8.0 * self.scale;
        for (strand, chain) in self.strands.iter_mut().enumerate() {
            // Traveling gusts ripple across neighboring strands out of phase.
            let phase = self.time_sec * 5.2 - strand as f32 * 0.75;
            let gust = 1.0 + 0.45 * phase.sin() + 0.25 * (phase * 2.3).sin();
            let anchor = collar(pose, root, strand);
            let travel = (anchor - chain.positions()[0]) / step_dt;
            let headwind = (travel + character_velocity).clamp_length_max(max_travel) * -AIR_DRAG;
            let combined_wind = wind + headwind;
            let across = strand as f32 / (CAPE_STRANDS - 1) as f32 - 0.5;
            let leeward = (turn * Vec3::X).dot(combined_wind.normalize_or_zero());
            chain.config_mut().wind = combined_wind * gust * (1.0 + WIND_FAN * across * leeward);
            chain.update(anchor, turn, step_dt, &colliders);
        }
    }

    /// Maximum distance between simulated strand root nodes and current collar anchors.
    pub fn collar_max_drift(&self, pose: &HumanoidPose, root: Mat4) -> f32 {
        self.strands
            .iter()
            .enumerate()
            .map(|(strand, chain)| {
                let anchor = collar(pose, root, strand);
                chain.positions()[0].distance(anchor)
            })
            .fold(0.0_f32, f32::max)
    }

    /// Builds `CAPE_BONE_COUNT` skinning matrices relative to `origin`, clamping hems to `ground_y`.
    pub fn bones(&self, origin: Vec3, ground_y: f32) -> Vec<Mat4> {
        let mut bones = Vec::with_capacity(CAPE_BONE_COUNT);
        for strand in 0..CAPE_STRANDS {
            for node in 0..CAPE_STRAND_NODES {
                let pos = self.node_clamped(strand, node, ground_y);
                let above = self.node_clamped(strand, node.saturating_sub(1), ground_y);
                let below =
                    self.node_clamped(strand, (node + 1).min(CAPE_STRAND_NODES - 1), ground_y);
                let left = self.node_clamped(strand.saturating_sub(1), node, ground_y);
                let right = self.node_clamped((strand + 1).min(CAPE_STRANDS - 1), node, ground_y);
                let up = (above - below).normalize_or(Vec3::Y);
                let back = (right - left).cross(up).normalize_or(Vec3::Z);
                let across = up.cross(back).normalize_or(Vec3::X);
                let frame = Mat4::from_cols(
                    (across * self.scale).extend(0.0),
                    (up * self.scale).extend(0.0),
                    (back * self.scale).extend(0.0),
                    (pos - origin).extend(1.0),
                );
                bones.push(frame * Mat4::from_translation(-cape_rest(strand, node)));
            }
        }
        bones
    }

    #[inline]
    fn node_clamped(&self, strand: usize, node: usize, ground_y: f32) -> Vec3 {
        let mut p = self.strands[strand].positions()[node];
        if p.y < ground_y {
            p.y = ground_y;
        }
        p
    }
}

/// Unscaled rest position of a cape node in character space.
fn cape_rest(strand: usize, node: usize) -> Vec3 {
    let along = node as f32 / (CAPE_STRAND_NODES - 1) as f32;
    let across = strand as f32 / (CAPE_STRANDS - 1) as f32 - 0.5;
    let drop = node as f32 * NODE_SPACING;
    let width = CAPE_WIDTH[0] + (CAPE_WIDTH[1] - CAPE_WIDTH[0]) * along;
    // Outer strands wrap subtly forward over the shoulders.
    let wrap = -across * across * 0.32;
    Vec3::new(across * width, 1.44 - drop, COLLAR.z + drop * 0.10 + wrap)
}

fn collar(pose: &HumanoidPose, root: Mat4, strand: usize) -> Vec3 {
    let rest = cape_rest(strand, 0);
    let anchor = Vec3::new(rest.x, COLLAR.y, rest.z);
    (root * pose.torso).transform_point3(anchor)
}

/// Spheres keeping the cloth outside the torso, pelvis, thighs, and shins.
fn body_colliders(pose: &HumanoidPose, root: Mat4, scale: f32) -> [SpringSphereCollider; 7] {
    let ball = |joint: Mat4, y: f32, radius: f32| SpringSphereCollider {
        center: (root * joint).transform_point3(Vec3::new(0.0, y, 0.0)),
        radius: radius * scale,
    };
    [
        ball(pose.torso, 0.28, 0.19),
        ball(pose.torso, 0.08, 0.18),
        ball(pose.pelvis, -0.06, 0.19),
        ball(pose.left_thigh, -0.24, 0.12),
        ball(pose.right_thigh, -0.24, 0.12),
        ball(pose.left_shin, -0.18, 0.10),
        ball(pose.right_shin, -0.18, 0.10),
    ]
}

fn pleat(across: f32, along: f32) -> (f32, f32) {
    let depth = PLEAT_DEPTH * (0.18 + 0.82 * along);
    let width = CAPE_WIDTH[0] + (CAPE_WIDTH[1] - CAPE_WIDTH[0]) * along;
    let turns = PLEATS * core::f32::consts::TAU;
    let (sin, cos) = (across * turns).sin_cos();
    (depth * sin, depth * cos * turns / width)
}

/// Builds a two-sided pleated cloth sheet whose vertices blend across the four surrounding
/// simulated strand nodes.
pub fn build_skinned_cape_mesh(outer_color: [f32; 3], lining_color: [f32; 3]) -> SkinnedMeshData {
    let columns = (CAPE_STRANDS - 1) * CAPE_SUBDIVISION;
    let rows = (CAPE_STRAND_NODES - 1) * CAPE_SUBDIVISION;
    let mut vertices = Vec::with_capacity(2 * (columns + 1) * (rows + 1));
    let mut indices = Vec::with_capacity(12 * columns * rows);

    for (side, color) in [(1.0_f32, outer_color), (-1.0_f32, lining_color)] {
        let base = vertices.len() as u32;
        for row in 0..=rows {
            for column in 0..=columns {
                let split = |at: usize, last: usize| {
                    let low = (at / CAPE_SUBDIVISION).min(last - 1);
                    let share = (at - low * CAPE_SUBDIVISION) as f32 / CAPE_SUBDIVISION as f32;
                    (low, share)
                };
                let (strand, s) = split(column, CAPE_STRANDS - 1);
                let (node, n) = split(row, CAPE_STRAND_NODES - 1);
                let corners = [
                    (strand, node, (1.0 - s) * (1.0 - n)),
                    (strand + 1, node, s * (1.0 - n)),
                    (strand, node + 1, (1.0 - s) * n),
                    (strand + 1, node + 1, s * n),
                ];
                let flat: Vec3 = corners.iter().map(|(s, n, w)| cape_rest(*s, *n) * *w).sum();
                let (across, along) = (column as f32 / columns as f32, row as f32 / rows as f32);
                let (fold, slope) = pleat(across, along);
                let pos = flat + Vec3::Z * (fold + side * 0.004);
                let normal = Vec3::new(-slope, 0.0, 1.0).normalize() * side;
                let tangent = Vec3::new(1.0, 0.0, slope).normalize();
                vertices.push(SkinnedVertex {
                    pos: pos.to_array(),
                    normal: normal.to_array(),
                    tangent: tangent.extend(side).to_array(),
                    uv: [across * 3.0, along * 5.0],
                    color: [color[0], color[1], color[2], 1.0],
                    rough_metal_mat_ao: [0.88, 0.0, MaterialAtlasId::WovenCloth as u32 as f32, 1.0],
                    emissive: [0.0; 3],
                    joints: corners.map(|(s, n, _)| (s * CAPE_STRAND_NODES + n) as u32),
                    weights: corners.map(|(_, _, w)| w),
                });
            }
        }
        let stride = columns as u32 + 1;
        for row in 0..rows as u32 {
            for column in 0..columns as u32 {
                let a = base + row * stride + column;
                let (b, c, d) = (a + 1, a + stride, a + stride + 1);
                if side > 0.0 {
                    indices.extend_from_slice(&[a, c, b, b, c, d]);
                } else {
                    indices.extend_from_slice(&[a, b, c, b, d, c]);
                }
            }
        }
    }

    SkinnedMeshData {
        vertices,
        indices,
        bind_pose_inv: [Mat4::IDENTITY; HUMANOID_BONE_COUNT],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_anim::{CombatAnimPoseKind, evaluate_humanoid_pose};

    fn idle_pose() -> HumanoidPose {
        evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2])
    }

    #[test]
    fn skinned_cape_mesh_is_valid_and_outward_wound() {
        let mesh = build_skinned_cape_mesh([0.24, 0.038, 0.044], [0.34, 0.18, 0.08]);
        assert!(mesh.is_valid_for_bone_count(CAPE_BONE_COUNT));
        for tri in mesh.indices.as_chunks::<3>().0 {
            let a = Vec3::from_array(mesh.vertices[tri[0] as usize].pos);
            let b = Vec3::from_array(mesh.vertices[tri[1] as usize].pos);
            let c = Vec3::from_array(mesh.vertices[tri[2] as usize].pos);
            let n = Vec3::from_array(mesh.vertices[tri[0] as usize].normal);
            assert!(
                (b - a).cross(c - a).dot(n) > 0.0,
                "triangle winding must agree with vertex normal"
            );
        }
    }

    #[test]
    fn simulated_cape_hangs_behind_body_and_scales_cleanly() -> EngineResult<()> {
        let pose = idle_pose();
        for scale in [1.0_f32, 2.05_f32] {
            let root = character_root(Vec3::ZERO, 0.0, scale, &pose);
            let mut calm = SimulatedCape::new(&pose, root, 0.0, scale, Vec3::ZERO)?;
            let mut windy = SimulatedCape::new(&pose, root, 0.0, scale, Vec3::new(6.0, 0.0, 0.0))?;
            let mut running = SimulatedCape::new(&pose, root, 0.0, scale, Vec3::ZERO)?;
            for _ in 0..180 {
                calm.step(&pose, root, 0.0, Vec3::ZERO, Vec3::ZERO, 1.0 / 60.0);
                windy.step(
                    &pose,
                    root,
                    0.0,
                    Vec3::new(6.0, 0.0, 0.0),
                    Vec3::ZERO,
                    1.0 / 60.0,
                );
                running.step(
                    &pose,
                    root,
                    0.0,
                    Vec3::ZERO,
                    Vec3::new(0.0, 0.0, -6.0),
                    1.0 / 60.0,
                );
            }
            assert!(calm.collar_max_drift(&pose, root) < 0.02 * scale);
            let bones = calm.bones(root.w_axis.truncate(), 0.06 * scale);
            assert_eq!(bones.len(), CAPE_BONE_COUNT);
            assert!(bones.iter().all(|m| m.is_finite()));

            let calm_hem = calm.strands[CAPE_STRANDS / 2].positions()[CAPE_STRAND_NODES - 1];
            let windy_hem = windy.strands[CAPE_STRANDS / 2].positions()[CAPE_STRAND_NODES - 1];
            let running_hem = running.strands[CAPE_STRANDS / 2].positions()[CAPE_STRAND_NODES - 1];
            assert!(
                calm_hem.z > 0.1 * scale,
                "cape hem must hang behind body at scale {scale}: {calm_hem:?}"
            );
            assert!(
                windy_hem.x > calm_hem.x + 0.15 * scale,
                "cross wind must push hem sideways at scale {scale}: calm={calm_hem:?} windy={windy_hem:?}"
            );
            assert!(
                running_hem.z > calm_hem.z + 0.1 * scale,
                "forward motion must trail hem behind body at scale {scale}: calm={calm_hem:?} running={running_hem:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn cape_timestep_switch_at_matched_elapsed_time() -> EngineResult<()> {
        let pose = idle_pose();
        let root = character_root(Vec3::ZERO, 0.0, 1.0, &pose);
        let mut fixed = SimulatedCape::new(&pose, root, 0.0, 1.0, Vec3::ZERO)?;
        let mut switched = fixed.clone();
        let mut per_step_fixed = fixed.clone();
        let mut per_step_switched = fixed.clone();
        for chain in per_step_fixed
            .strands
            .iter_mut()
            .chain(&mut per_step_switched.strands)
        {
            chain.set_damping_reference_step(None)?;
        }
        assert!(
            fixed
                .strands
                .iter()
                .all(|s| s.damping_reference_step() == Some(1.0 / 240.0))
        );
        let mut old_max_hem_distance = 0.0_f32;
        let mut max_hem_distance = 0.0_f32;
        let mut max_collar_drift = 0.0_f32;
        // Same four-second headwind/stop/reversal schedule, with steps split
        // only during alternate 60 Hz intervals. Values are supplied character
        // speeds; the existing relative headwind cap still applies.
        for frame in 0..240 {
            let velocity = Vec3::Z
                * match frame / 60 {
                    0 => -6.6,
                    1 => -55.0,
                    2 => 0.0,
                    _ => 32.0,
                };
            fixed.step(&pose, root, 0.0, Vec3::ZERO, velocity, 1.0 / 60.0);
            per_step_fixed.step(&pose, root, 0.0, Vec3::ZERO, velocity, 1.0 / 60.0);
            if frame % 2 == 0 {
                for _ in 0..2 {
                    switched.step(&pose, root, 0.0, Vec3::ZERO, velocity, 1.0 / 120.0);
                    per_step_switched.step(&pose, root, 0.0, Vec3::ZERO, velocity, 1.0 / 120.0);
                }
            } else {
                switched.step(&pose, root, 0.0, Vec3::ZERO, velocity, 1.0 / 60.0);
                per_step_switched.step(&pose, root, 0.0, Vec3::ZERO, velocity, 1.0 / 60.0);
            }
            for cape in [&fixed, &switched, &per_step_fixed, &per_step_switched] {
                let drift = cape.collar_max_drift(&pose, root);
                max_collar_drift = max_collar_drift.max(drift);
                assert!(drift < 0.02);
                assert!(
                    cape.strands
                        .iter()
                        .flat_map(|s| s.positions())
                        .all(|p| p.is_finite())
                );
                assert!(cape.bones(Vec3::ZERO, 0.06).iter().all(|m| m.is_finite()));
            }
            for (a, b) in fixed.strands.iter().zip(&per_step_fixed.strands) {
                for (x, y) in a.positions().iter().zip(b.positions()) {
                    assert_eq!(
                        x.to_array().map(f32::to_bits),
                        y.to_array().map(f32::to_bits)
                    );
                }
            }
            for (a, b) in per_step_fixed
                .strands
                .iter()
                .zip(&per_step_switched.strands)
            {
                let distance = a.positions()[CAPE_STRAND_NODES - 1]
                    .distance(b.positions()[CAPE_STRAND_NODES - 1]);
                old_max_hem_distance = old_max_hem_distance.max(distance);
            }
            for (a, b) in fixed.strands.iter().zip(&switched.strands) {
                let distance = a.positions()[CAPE_STRAND_NODES - 1]
                    .distance(b.positions()[CAPE_STRAND_NODES - 1]);
                max_hem_distance = max_hem_distance.max(distance);
            }
            if frame % 60 == 59 {
                println!(
                    "cape matched frame={} fixed_t={:.6} switched_t={:.6} fixed_hem={:?} switched_hem={:?}",
                    frame + 1,
                    fixed.time_sec,
                    switched.time_sec,
                    fixed.strands[3].positions()[7],
                    switched.strands[3].positions()[7]
                );
            }
        }
        assert!((fixed.time_sec - switched.time_sec).abs() < 1e-4);
        println!(
            "cape matched max_hem_distance={max_hem_distance:.6} old_per_step_max_hem_distance={old_max_hem_distance:.6} max_collar_drift={max_collar_drift:.6}"
        );
        Ok(())
    }
}
