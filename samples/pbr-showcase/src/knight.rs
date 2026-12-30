//! Procedural knight driven by every `pp-anim` stage and drawn with a simulated cloth cape.

use pp_anim::{
    FootLocker, HumanoidPose, PoseInertializer, SpringBoneChain, SpringBoneConfig,
    SpringSphereCollider,
};
use pp_base::{EngineResult, Mat4, Quat, Vec3};
use pp_render::{
    GpuMeshId, GpuSceneRenderer, GpuSkinnedMeshId, HUMANOID_BONE_COUNT, HumanoidMeshConfig,
    MaterialAtlasId, SceneDrawItem, SkinnedDrawItem, SkinnedMeshData, SkinnedVertex,
    build_heater_shield_mesh, build_skinned_humanoid_mesh, build_tapered_blade_mesh,
};

/// Simulation step of every knight in seconds.
pub(crate) const STEP_SEC: f32 = 1.0 / 60.0;
/// Time in which half of an animation change has blended in.
const INERTIA_HALF_LIFE: f32 = 0.06;

const STRANDS: usize = 9;
const STRAND_NODES: usize = 10;
const NODE_SPACING: f32 = 0.122;
/// Cape width at the shoulders and at the hem.
const CAPE_WIDTH: [f32; 2] = [0.46, 1.02];
/// Acceleration of the cloth per unit of speed through the air, in 1/s.
const AIR_DRAG: f32 = 2.2;
/// Mesh quads between neighboring simulated nodes.
const CAPE_SUBDIVISION: usize = 5;
/// Pleats across the cape and their depth at the hem.
const PLEATS: f32 = 6.5;
const PLEAT_DEPTH: f32 = 0.034;
/// How much more wind the leeward edge of the cape catches than its middle.
const WIND_FAN: f32 = 0.9;
/// Joint that only the rigid mantle of the body mesh follows.
const CAPE_ANCHOR: u32 = 13;
/// Cape collar relative to the torso joint.
const COLLAR: Vec3 = Vec3::new(0.0, 0.44, 0.17);

/// Draw lists of one frame shared by all knights in it.
#[derive(Default)]
pub(crate) struct FrameDraws {
    pub(crate) items: Vec<SceneDrawItem>,
    pub(crate) skinned: Vec<SkinnedDrawItem>,
    pub(crate) bones: Vec<Mat4>,
}

/// GPU meshes shared by every knight.
pub(crate) struct KnightMeshes {
    body: GpuSkinnedMeshId,
    bind_inverse: [Mat4; HUMANOID_BONE_COUNT],
    cape: GpuSkinnedMeshId,
    blade: GpuMeshId,
    shield: GpuMeshId,
}

impl KnightMeshes {
    pub(crate) fn upload(renderer: &mut GpuSceneRenderer) -> EngineResult<Self> {
        let mut body = build_skinned_humanoid_mesh(HumanoidMeshConfig {
            primary_color: [0.40, 0.42, 0.47, 1.0],
            cloth_color: [0.20, 0.035, 0.04, 1.0],
            visor_emissive: [0.0; 3],
            ..HumanoidMeshConfig::default()
        });
        remove_mantle(&mut body);
        let blade = build_tapered_blade_mesh(1.08, 0.075, 0.02, [0.72, 0.74, 0.78, 1.0], [0.0; 3]);
        let shield = build_heater_shield_mesh(
            0.50,
            0.68,
            0.06,
            [0.24, 0.05, 0.05, 1.0],
            [0.76, 0.58, 0.28, 1.0],
        );
        Ok(Self {
            bind_inverse: body.bind_pose_inv,
            body: renderer.upload_skinned_mesh(&body)?,
            cape: renderer
                .upload_skinned_mesh_with_bones(&build_cape_mesh(), STRANDS * STRAND_NODES)?,
            blade: renderer.upload_mesh(&blade)?,
            shield: renderer.upload_mesh(&shield)?,
        })
    }

    /// Adds `knight` to `frame`, moved by `shift` from where it was simulated.
    pub(crate) fn draw(&self, knight: &Knight, shift: Vec3, frame: &mut FrameDraws) {
        let root = Mat4::from_translation(shift) * knight.root;
        let mut skinned = |mesh, model, bones: &mut dyn Iterator<Item = Mat4>| {
            let mut draw = SkinnedDrawItem::new(mesh, model);
            draw.bone_offset = frame.bones.len() as u32;
            frame.bones.extend(bones);
            draw.bone_count = frame.bones.len() as u32 - draw.bone_offset;
            frame.skinned.push(draw);
        };
        let joints = knight.pose.joints();
        let mut body = joints.iter().zip(&self.bind_inverse).map(|(j, b)| *j * *b);
        skinned(self.body, root, &mut body);
        // Cape bones are relative to the feet, which keeps the bind-pose bounds meaningful.
        let origin = knight.root.w_axis.truncate();
        let mut cape = knight.cape.bones(origin).into_iter();
        skinned(self.cape, Mat4::from_translation(origin + shift), &mut cape);
        for (mesh, socket, material) in [
            (
                self.blade,
                knight.pose.weapon_socket,
                MaterialAtlasId::HammeredSteel,
            ),
            (
                self.shield,
                knight.pose.shield_socket,
                MaterialAtlasId::HammeredSteel,
            ),
        ] {
            frame
                .items
                .push(SceneDrawItem::new(mesh, root * socket).with_material(material as u32));
        }
    }
}

/// Drops the short rigid mantle, which the simulated cape replaces.
fn remove_mantle(body: &mut SkinnedMeshData) {
    let hangs = |index: &u32| {
        let vertex = &body.vertices[*index as usize];
        let on_anchor = |(joint, weight): (&u32, &f32)| *joint == CAPE_ANCHOR && *weight > 0.0;
        vertex.joints.iter().zip(&vertex.weights).any(on_anchor)
    };
    body.indices = body
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|triangle| !triangle.iter().any(hangs))
        .flatten()
        .copied()
        .collect();
}

/// Where a knight stands at one simulation step.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stance {
    /// Ground position under the pelvis.
    pub(crate) position: Vec3,
    /// Heading in radians; zero faces negative Z.
    pub(crate) yaw: f32,
}

impl Stance {
    /// Unit vector the knight walks along.
    pub(crate) fn forward(self) -> Vec3 {
        Quat::from_rotation_y(self.yaw) * Vec3::NEG_Z
    }
}

/// Simulated state of one knight. Cloning it takes a snapshot that can be drawn later.
#[derive(Clone)]
pub(crate) struct Knight {
    pub(crate) pose: HumanoidPose,
    root: Mat4,
    inertia: PoseInertializer,
    /// Foot planting; `None` shows the raw animation.
    feet: Option<FootLocker>,
    cape: Cape,
}

impl Knight {
    /// Creates a knight resting in `pose`, with cloth driven by `wind` acceleration.
    pub(crate) fn new(
        pose: HumanoidPose,
        stance: Stance,
        wind: Vec3,
        lock_feet: bool,
    ) -> EngineResult<Self> {
        let root = root_transform(&pose, stance);
        Ok(Self {
            pose,
            root,
            inertia: PoseInertializer::new(INERTIA_HALF_LIFE),
            feet: lock_feet.then(FootLocker::default),
            cape: Cape::new(&pose, root, stance.yaw, wind)?,
        })
    }

    /// Smooths the next pose change instead of snapping to it.
    pub(crate) fn begin_transition(&mut self) {
        self.inertia.begin_transition();
    }

    /// Advances one [`STEP_SEC`] toward `target` over terrain of height `ground(x, z)`.
    pub(crate) fn step(
        &mut self,
        target: &HumanoidPose,
        stance: Stance,
        ground: impl Fn(f32, f32) -> f32,
    ) {
        self.pose = self.inertia.update(target, STEP_SEC);
        self.root = root_transform(&self.pose, stance);
        if let Some(feet) = &mut self.feet {
            feet.apply(&mut self.pose, self.root, STEP_SEC, |x, z| {
                Some(ground(x, z))
            });
        }
        self.cape.step(&self.pose, self.root, stance.yaw);
    }

    /// World positions of the left and right ankles.
    pub(crate) fn ankles(&self) -> [Vec3; 2] {
        self.pose
            .ankle_positions()
            .map(|ankle| self.root.transform_point3(ankle))
    }

    /// World position of the middle of the cape hem.
    pub(crate) fn hem(&self) -> Vec3 {
        self.cape.strands[STRANDS / 2]
            .positions()
            .last()
            .copied()
            .unwrap_or_default()
    }
}

fn root_transform(pose: &HumanoidPose, stance: Stance) -> Mat4 {
    let turn = Quat::from_rotation_y(stance.yaw);
    Mat4::from_rotation_translation(turn, stance.position + turn * pose.root_offset)
}

/// Cloth made of Verlet strands hanging side by side from the collar.
#[derive(Clone)]
struct Cape {
    strands: Vec<SpringBoneChain>,
    /// Average wind acceleration.
    wind: Vec3,
    time_sec: f32,
}

impl Cape {
    fn new(pose: &HumanoidPose, root: Mat4, yaw: f32, wind: Vec3) -> EngineResult<Self> {
        let config = SpringBoneConfig {
            stiffness: 9.0,
            damping: 0.008,
            wind,
            max_bend_angle_rad: 1.5,
            point_radius: 0.03,
            ..SpringBoneConfig::default()
        };
        let mut strands = (0..STRANDS)
            .map(|strand| {
                let nodes = (0..STRAND_NODES).map(|node| cape_rest(strand, node));
                SpringBoneChain::new(nodes.collect(), config)
            })
            .collect::<EngineResult<Vec<_>>>()?;
        let turn = Quat::from_rotation_y(yaw);
        for (strand, chain) in strands.iter_mut().enumerate() {
            chain.reset(collar(pose, root, strand), turn);
        }
        Ok(Self {
            strands,
            wind,
            time_sec: 0.0,
        })
    }

    fn step(&mut self, pose: &HumanoidPose, root: Mat4, yaw: f32) {
        let colliders = body_colliders(pose, root);
        let turn = Quat::from_rotation_y(yaw);
        self.time_sec += STEP_SEC;
        for (strand, chain) in self.strands.iter_mut().enumerate() {
            // Gusts travel across the cloth, so neighboring strands ripple out of step.
            let phase = self.time_sec * 5.2 - strand as f32 * 0.75;
            let gust = 1.0 + 0.45 * phase.sin() + 0.25 * (phase * 2.3).sin();
            let anchor = collar(pose, root, strand);
            // Moving through still air feels like wind from ahead, which ripples down the cloth.
            let travel = (anchor - chain.positions()[0]) / STEP_SEC;
            let headwind = travel.clamp_length_max(8.0) * -AIR_DRAG;
            let wind = self.wind + headwind;
            // The leeward edge flies highest, so a side wind fans the cloth out.
            let across = strand as f32 / (STRANDS - 1) as f32 - 0.5;
            let leeward = (turn * Vec3::X).dot(wind.normalize_or_zero());
            chain.config_mut().wind = wind * gust * (1.0 + WIND_FAN * across * leeward);
            chain.update(anchor, turn, STEP_SEC, &colliders);
        }
    }

    fn node(&self, strand: usize, node: usize) -> Vec3 {
        self.strands[strand].positions()[node]
    }

    /// Skin matrix of every node relative to `origin`, oriented along the cloth surface.
    fn bones(&self, origin: Vec3) -> Vec<Mat4> {
        let mut bones = Vec::with_capacity(STRANDS * STRAND_NODES);
        for strand in 0..STRANDS {
            for node in 0..STRAND_NODES {
                let above = self.node(strand, node.saturating_sub(1));
                let below = self.node(strand, (node + 1).min(STRAND_NODES - 1));
                let left = self.node(strand.saturating_sub(1), node);
                let right = self.node((strand + 1).min(STRANDS - 1), node);
                let up = (above - below).normalize_or(Vec3::Y);
                let back = (right - left).cross(up).normalize_or(Vec3::Z);
                let across = up.cross(back);
                let frame = Mat4::from_cols(
                    across.extend(0.0),
                    up.extend(0.0),
                    back.extend(0.0),
                    (self.node(strand, node) - origin).extend(1.0),
                );
                bones.push(frame * Mat4::from_translation(-cape_rest(strand, node)));
            }
        }
        bones
    }
}

/// Rest position of a cape node in character space.
fn cape_rest(strand: usize, node: usize) -> Vec3 {
    let along = node as f32 / (STRAND_NODES - 1) as f32;
    let across = strand as f32 / (STRANDS - 1) as f32 - 0.5;
    let drop = node as f32 * NODE_SPACING;
    let width = CAPE_WIDTH[0] + (CAPE_WIDTH[1] - CAPE_WIDTH[0]) * along;
    // The outer strands wrap slightly forward around the shoulders.
    let wrap = -across * across * 0.32;
    Vec3::new(across * width, 1.45 - drop, COLLAR.z + drop * 0.10 + wrap)
}

fn collar(pose: &HumanoidPose, root: Mat4, strand: usize) -> Vec3 {
    let rest = cape_rest(strand, 0);
    let anchor = Vec3::new(rest.x, COLLAR.y, rest.z);
    (root * pose.torso).transform_point3(anchor)
}

/// Spheres keeping the cloth outside the torso, hips, and legs.
fn body_colliders(pose: &HumanoidPose, root: Mat4) -> [SpringSphereCollider; 7] {
    let ball = |joint: Mat4, y: f32, radius: f32| SpringSphereCollider {
        center: (root * joint).transform_point3(Vec3::new(0.0, y, 0.0)),
        radius,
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

/// Depth of the pleats at a point of the cape and its slope along the width.
///
/// Folds are pinned flat at the collar and deepen toward the hem.
fn pleat(across: f32, along: f32) -> (f32, f32) {
    let depth = PLEAT_DEPTH * (0.18 + 0.82 * along);
    let width = CAPE_WIDTH[0] + (CAPE_WIDTH[1] - CAPE_WIDTH[0]) * along;
    let turns = PLEATS * std::f32::consts::TAU;
    let (sin, cos) = (across * turns).sin_cos();
    (depth * sin, depth * cos * turns / width)
}

/// Two-sided cloth sheet whose vertices blend between the four surrounding strand nodes.
fn build_cape_mesh() -> SkinnedMeshData {
    let columns = (STRANDS - 1) * CAPE_SUBDIVISION;
    let rows = (STRAND_NODES - 1) * CAPE_SUBDIVISION;
    let mut vertices = Vec::with_capacity(2 * (columns + 1) * (rows + 1));
    let mut indices = Vec::with_capacity(12 * columns * rows);
    // The lining is lighter than the outside and faces the wearer.
    for (side, color) in [(1.0, [0.26, 0.030, 0.036]), (-1.0, [0.36, 0.20, 0.09])] {
        let base = vertices.len() as u32;
        for row in 0..=rows {
            for column in 0..=columns {
                let split = |at: usize, last: usize| {
                    let low = (at / CAPE_SUBDIVISION).min(last - 1);
                    let share = (at - low * CAPE_SUBDIVISION) as f32 / CAPE_SUBDIVISION as f32;
                    (low, share)
                };
                let (strand, s) = split(column, STRANDS - 1);
                let (node, n) = split(row, STRAND_NODES - 1);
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
                    rough_metal_mat_ao: [0.86, 0.0, MaterialAtlasId::WovenCloth as u32 as f32, 1.0],
                    emissive: [0.0; 3],
                    joints: corners.map(|(s, n, _)| (s * STRAND_NODES + n) as u32),
                    weights: corners.map(|(_, _, w)| w),
                });
            }
        }
        let stride = columns as u32 + 1;
        for row in 0..rows as u32 {
            for column in 0..columns as u32 {
                let a = base + row * stride + column;
                let (b, c, d) = (a + 1, a + stride, a + stride + 1);
                indices.extend(if side > 0.0 {
                    [a, c, b, b, c, d]
                } else {
                    [a, b, c, b, d, c]
                });
            }
        }
    }
    SkinnedMeshData {
        vertices,
        indices,
        // Node matrices from `Cape::bones` already include the inverse bind pose.
        bind_pose_inv: [Mat4::IDENTITY; HUMANOID_BONE_COUNT],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pp_anim::{CombatAnimPoseKind, evaluate_humanoid_pose};

    const ORIGIN: Stance = Stance {
        position: Vec3::ZERO,
        yaw: 0.0,
    };

    fn idle() -> HumanoidPose {
        evaluate_humanoid_pose(CombatAnimPoseKind::Idle, 0.0, 0.0, 0.0, [0.0; 2])
    }

    fn settled(wind: Vec3) -> Knight {
        let mut knight = Knight::new(idle(), ORIGIN, wind, true).expect("knight builds");
        for _ in 0..240 {
            knight.step(&idle(), ORIGIN, |_, _| 0.0);
        }
        knight
    }

    #[test]
    fn cape_mesh_is_valid_for_its_strand_nodes() {
        let mesh = build_cape_mesh();
        assert!(mesh.is_valid_for_bone_count(STRANDS * STRAND_NODES));
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let [a, b, c] =
                triangle.map(|index| Vec3::from_array(mesh.vertices[index as usize].pos));
            let normal = mesh.vertices[triangle[0] as usize].normal;
            let facing = (b - a).cross(c - a).dot(Vec3::from_array(normal));
            assert!(facing > 0.0, "triangle winding must match its normal");
        }
    }

    #[test]
    fn cape_hangs_behind_the_body_and_streams_with_the_wind() {
        let calm = settled(Vec3::ZERO);
        let hem = calm.hem();
        assert!(
            hem.y > 0.1 && hem.y < 0.6,
            "hem hangs near the calves: {hem}"
        );
        assert!(hem.z > 0.1, "cloth stays behind the legs: {hem}");
        let windy = settled(Vec3::new(8.0, 0.0, 0.0));
        assert!(windy.hem().x > hem.x + 0.2, "wind pushes the hem sideways");
        for bone in windy.cape.bones(Vec3::ZERO) {
            assert!(bone.is_finite());
        }
    }
}
