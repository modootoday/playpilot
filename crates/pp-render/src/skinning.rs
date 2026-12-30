//! Pure safe GPU-skinned armored humanoid mesh builder and bone packing.
//!
//! Canonical bone indices (`0..14`) match `pp-anim::HumanoidPose` order:
//! `0=pelvis`, `1=torso`, `2=head`, `3=left_upper_arm`, `4=left_forearm`,
//! `5=right_upper_arm`, `6=right_forearm`, `7=left_thigh`, `8=left_shin`,
//! `9=right_thigh`, `10=right_shin`, `11=weapon_socket`, `12=shield_socket`,
//! `13=cape_anchor`.

use core::f32::consts::{PI, TAU};

use pp_base::{Mat4, Vec3};

use crate::armor::{GauntletFinish, Hand, HelmFinish, Part, push_gauntlet, push_helm_details};
use crate::textures::MaterialAtlasId;

/// Number of bones in the canonical humanoid skeleton.
pub const HUMANOID_BONE_COUNT: usize = 14;

/// Stride in `u32` words of a packed [`SkinnedVertex`] uploaded to the GPU.
/// Layout: `pos(3), normal(3), tangent(4), uv(2), color(4), rough_metal_mat_ao(4),
/// emissive(3), weights(4), joints(4)` = 31 words (124 bytes).
pub const SKINNED_VERTEX_WORDS: usize = 31;

/// Stride in bytes of a packed [`SkinnedVertex`].
pub const SKINNED_VERTEX_BYTES: usize = SKINNED_VERTEX_WORDS * core::mem::size_of::<u32>();

// Proportions matching `crates/pp-anim/src/pose.rs` exactly.
const HIP_HALF_WIDTH: f32 = 0.115;
const HIP_HEIGHT: f32 = 0.92;
const THIGH_LEN: f32 = 0.45;
const PELVIS_TO_TORSO_Y: f32 = 0.09;
const TORSO_TO_HEAD_Y: f32 = 0.52;
const SHOULDER_HALF_WIDTH: f32 = 0.225;
const SHOULDER_Y: f32 = 0.44;
const UPPER_ARM_LEN: f32 = 0.30;
const FOREARM_LEN: f32 = 0.28;
/// Rest height of both wrists.
const WRIST_HEIGHT: f32 = HIP_HEIGHT + PELVIS_TO_TORSO_Y + SHOULDER_Y - UPPER_ARM_LEN - FOREARM_LEN;
/// Dark leather under the gauntlet plates.
const GLOVE_COLOR: [f32; 4] = [0.045, 0.032, 0.024, 1.0];
const CAPE_OFFSET_Y: f32 = 0.47;
const CAPE_OFFSET_Z: f32 = 0.12;

/// Skinned vertex carrying PBR material attributes, tangent frame, and 4-bone weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkinnedVertex {
    /// Rest-pose character-root position (`-Z` forward, `+Y` up, `+X` right).
    pub pos: [f32; 3],
    /// Unit outward normal in rest pose.
    pub normal: [f32; 3],
    /// Unit tangent `[tx, ty, tz, handedness]`.
    pub tangent: [f32; 4],
    /// Texture coordinates for material atlas sampling.
    pub uv: [f32; 2],
    /// Linear base color `[r, g, b, a]`.
    pub color: [f32; 4],
    /// Packed `[roughness, metallic, material_id, ao]`.
    pub rough_metal_mat_ao: [f32; 4],
    /// Linear HDR emissive radiance `[r, g, b]`.
    pub emissive: [f32; 3],
    /// Up to 4 bone indices in `0..HUMANOID_BONE_COUNT`.
    pub joints: [u32; 4],
    /// Normalized bone blend weights summing to `1.0`.
    pub weights: [f32; 4],
}

impl SkinnedVertex {
    /// Packs the 23 non-skinning float attributes into a plain `[f32; 23]`.
    #[inline]
    pub const fn to_raw_f32(&self) -> [f32; 23] {
        [
            self.pos[0],
            self.pos[1],
            self.pos[2],
            self.normal[0],
            self.normal[1],
            self.normal[2],
            self.tangent[0],
            self.tangent[1],
            self.tangent[2],
            self.tangent[3],
            self.uv[0],
            self.uv[1],
            self.color[0],
            self.color[1],
            self.color[2],
            self.color[3],
            self.rough_metal_mat_ao[0],
            self.rough_metal_mat_ao[1],
            self.rough_metal_mat_ao[2],
            self.rough_metal_mat_ao[3],
            self.emissive[0],
            self.emissive[1],
            self.emissive[2],
        ]
    }

    /// Returns the 4 bone blend weights.
    #[inline]
    pub const fn to_raw_weights(&self) -> [f32; 4] {
        self.weights
    }

    /// Returns the 4 bone indices.
    #[inline]
    pub const fn to_raw_joints(&self) -> [u32; 4] {
        self.joints
    }

    /// Safely packs all attributes (floats via `f32::to_bits`) into 31 `u32` words.
    #[inline]
    pub fn to_raw_words(&self) -> [u32; SKINNED_VERTEX_WORDS] {
        let f = self.to_raw_f32();
        let w = self.weights;
        let j = self.joints;
        [
            f[0].to_bits(),
            f[1].to_bits(),
            f[2].to_bits(),
            f[3].to_bits(),
            f[4].to_bits(),
            f[5].to_bits(),
            f[6].to_bits(),
            f[7].to_bits(),
            f[8].to_bits(),
            f[9].to_bits(),
            f[10].to_bits(),
            f[11].to_bits(),
            f[12].to_bits(),
            f[13].to_bits(),
            f[14].to_bits(),
            f[15].to_bits(),
            f[16].to_bits(),
            f[17].to_bits(),
            f[18].to_bits(),
            f[19].to_bits(),
            f[20].to_bits(),
            f[21].to_bits(),
            f[22].to_bits(),
            w[0].to_bits(),
            w[1].to_bits(),
            w[2].to_bits(),
            w[3].to_bits(),
            j[0],
            j[1],
            j[2],
            j[3],
        ]
    }
}

/// Indexed skinned mesh with inverse bind matrices matching canonical humanoid bones.
#[derive(Debug, Clone)]
pub struct SkinnedMeshData {
    /// Interleaved skinned vertices.
    pub vertices: Vec<SkinnedVertex>,
    /// CCW triangle indices (`len % 3 == 0`).
    pub indices: Vec<u32>,
    /// Inverse bind-pose matrices indexed by bone (`0..14`).
    pub bind_pose_inv: [Mat4; HUMANOID_BONE_COUNT],
}

impl SkinnedMeshData {
    /// Packs every vertex into 31 contiguous `u32` words for safe GPU upload.
    pub fn packed_words(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.vertices.len() * SKINNED_VERTEX_WORDS);
        for v in &self.vertices {
            out.extend_from_slice(&v.to_raw_words());
        }
        out
    }

    /// Validates index bounds, finite vertex data, and normalized bone weights
    /// against the canonical 14-bone humanoid rig.
    pub fn is_valid(&self) -> bool {
        self.is_valid_for_bone_count(HUMANOID_BONE_COUNT)
    }

    /// Validates index bounds, finite vertex data, and normalized bone weights
    /// against an arbitrary skeleton joint count (for imported glTF rigs).
    pub fn is_valid_for_bone_count(&self, bone_count: usize) -> bool {
        if bone_count == 0 || !self.indices.len().is_multiple_of(3) {
            return false;
        }
        let vlen = self.vertices.len();
        if self.indices.iter().any(|&i| (i as usize) >= vlen) {
            return false;
        }
        self.vertices.iter().all(|v| {
            let finite = v.pos.iter().all(|x| x.is_finite())
                && v.normal.iter().all(|x| x.is_finite())
                && v.tangent.iter().all(|x| x.is_finite())
                && v.uv.iter().all(|x| x.is_finite())
                && v.color.iter().all(|x| x.is_finite())
                && v.rough_metal_mat_ao.iter().all(|x| x.is_finite())
                && v.emissive.iter().all(|x| x.is_finite())
                && v.weights.iter().all(|x| x.is_finite() && *x >= 0.0);
            let joints_ok = v.joints.iter().all(|&j| (j as usize) < bone_count);
            let wsum: f32 = v.weights.iter().sum();
            finite && joints_ok && (wsum - 1.0).abs() < 1e-3
        })
    }
}

/// Visual and proportion customization for [`build_skinned_humanoid_mesh`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HumanoidMeshConfig {
    /// Uniform height/volume scale factor.
    pub scale: f32,
    /// Primary plate armor linear RGBA color.
    pub primary_color: [f32; 4],
    /// Secondary gilded/bronze trim RGBA color.
    pub trim_color: [f32; 4],
    /// Under-armor cloth/tabard/surcoat RGBA color.
    pub cloth_color: [f32; 4],
    /// HDR emissive visor slit color.
    pub visor_emissive: [f32; 3],
    /// Enables tall gothic horned crown spires on the greathelm.
    pub horned_crown: bool,
    /// Widens pauldrons, breastplate keel, and leg plate silhouettes.
    pub heavy_armor: bool,
}

impl Default for HumanoidMeshConfig {
    fn default() -> Self {
        Self {
            scale: 1.0,
            primary_color: [0.46, 0.48, 0.52, 1.0],
            trim_color: [0.76, 0.58, 0.28, 1.0],
            cloth_color: [0.22, 0.14, 0.14, 1.0],
            visor_emissive: [0.15, 0.12, 0.08],
            horned_crown: false,
            heavy_armor: false,
        }
    }
}

/// Returns the canonical neutral rest-pose bone positions (scaled by `scale`).
pub fn canonical_bind_positions(scale: f32) -> [Vec3; HUMANOID_BONE_COUNT] {
    let s = sanitize_scale(scale);
    let torso_y = HIP_HEIGHT + PELVIS_TO_TORSO_Y;
    let head_y = torso_y + TORSO_TO_HEAD_Y;
    let shoulder_y = torso_y + SHOULDER_Y;
    let elbow_y = shoulder_y - UPPER_ARM_LEN;
    let wrist_y = elbow_y - FOREARM_LEN;
    let knee_y = HIP_HEIGHT - THIGH_LEN;

    [
        Vec3::new(0.0, HIP_HEIGHT, 0.0) * s,                  // 0 pelvis
        Vec3::new(0.0, torso_y, 0.0) * s,                     // 1 torso
        Vec3::new(0.0, head_y, 0.0) * s,                      // 2 head
        Vec3::new(-SHOULDER_HALF_WIDTH, shoulder_y, 0.0) * s, // 3 left_upper_arm
        Vec3::new(-SHOULDER_HALF_WIDTH, elbow_y, 0.0) * s,    // 4 left_forearm
        Vec3::new(SHOULDER_HALF_WIDTH, shoulder_y, 0.0) * s,  // 5 right_upper_arm
        Vec3::new(SHOULDER_HALF_WIDTH, elbow_y, 0.0) * s,     // 6 right_forearm
        Vec3::new(-HIP_HALF_WIDTH, HIP_HEIGHT, 0.0) * s,      // 7 left_thigh
        Vec3::new(-HIP_HALF_WIDTH, knee_y, 0.0) * s,          // 8 left_shin
        Vec3::new(HIP_HALF_WIDTH, HIP_HEIGHT, 0.0) * s,       // 9 right_thigh
        Vec3::new(HIP_HALF_WIDTH, knee_y, 0.0) * s,           // 10 right_shin
        Vec3::new(SHOULDER_HALF_WIDTH, wrist_y, 0.0) * s,     // 11 weapon_socket
        Vec3::new(-SHOULDER_HALF_WIDTH - 0.08, wrist_y + 0.12, -0.04) * s, // 12 shield_socket
        Vec3::new(0.0, torso_y + CAPE_OFFSET_Y, CAPE_OFFSET_Z) * s, // 13 cape_anchor
    ]
}

/// Builds a continuous sculpted medieval plate-armor humanoid mesh in neutral rest pose.
pub fn build_skinned_humanoid_mesh(config: HumanoidMeshConfig) -> SkinnedMeshData {
    let s = sanitize_scale(config.scale);
    let bulk = if config.heavy_armor { 1.18 } else { 1.0 };
    let bind_pos = canonical_bind_positions(s);
    let mut bind_pose_inv = [Mat4::IDENTITY; HUMANOID_BONE_COUNT];
    for (idx, pos) in bind_pos.iter().enumerate() {
        bind_pose_inv[idx] = Mat4::from_translation(-*pos);
    }

    let mut mesh = SkinnedMeshData {
        vertices: Vec::with_capacity(8192),
        indices: Vec::with_capacity(48_000),
        bind_pose_inv,
    };

    let steel_mat = MaterialAtlasId::HammeredSteel as u32 as f32;
    let cloth_mat = MaterialAtlasId::WovenCloth as u32 as f32;
    let bronze_mat = MaterialAtlasId::FlagstoneBronze as u32 as f32;

    let steel_rm = [0.34, 0.88, steel_mat];
    let trim_rm = [0.28, 0.90, bronze_mat];
    let cloth_rm = [0.86, 0.02, cloth_mat];

    // 1. Continuous pelvis -> waist -> flared breastplate -> gorget torso tube.
    let torso_rings = [
        RingSpec {
            y: 0.82,
            rx: 0.165 * bulk,
            rz: 0.120 * bulk,
            keel: 0.012,
            z_off: 0.0,
            color: config.cloth_color,
            rm: cloth_rm,
            ao: 0.68,
            j0: 0,
            j1: 1,
            w0: 0.92,
        },
        RingSpec {
            y: 0.92,
            rx: 0.172 * bulk,
            rz: 0.132 * bulk,
            keel: 0.018,
            z_off: -0.005,
            color: config.trim_color,
            rm: trim_rm,
            ao: 0.80,
            j0: 0,
            j1: 1,
            w0: 0.72,
        },
        RingSpec {
            y: 1.00,
            rx: 0.156 * bulk,
            rz: 0.118 * bulk,
            keel: 0.016,
            z_off: -0.006,
            color: config.primary_color,
            rm: steel_rm,
            ao: 0.82,
            j0: 0,
            j1: 1,
            w0: 0.42,
        },
        RingSpec {
            y: 1.15,
            rx: 0.192 * bulk,
            rz: 0.146 * bulk,
            keel: 0.036 * bulk,
            z_off: -0.012,
            color: config.primary_color,
            rm: steel_rm,
            ao: 0.94,
            j0: 0,
            j1: 1,
            w0: 0.10,
        },
        RingSpec {
            y: 1.32,
            rx: 0.228 * bulk,
            rz: 0.162 * bulk,
            keel: 0.044 * bulk,
            z_off: -0.016,
            color: config.primary_color,
            rm: steel_rm,
            ao: 1.0,
            j0: 1,
            j1: 2,
            w0: 0.92,
        },
        RingSpec {
            y: 1.44,
            rx: 0.205 * bulk,
            rz: 0.134 * bulk,
            keel: 0.028 * bulk,
            z_off: -0.006,
            color: config.trim_color,
            rm: trim_rm,
            ao: 0.98,
            j0: 1,
            j1: 2,
            w0: 0.74,
        },
        RingSpec {
            y: 1.50,
            rx: 0.108 * bulk,
            rz: 0.102 * bulk,
            keel: 0.012,
            z_off: 0.0,
            color: config.primary_color,
            rm: steel_rm,
            ao: 0.84,
            j0: 1,
            j1: 2,
            w0: 0.46,
        },
        RingSpec {
            y: 1.56,
            rx: 0.094,
            rz: 0.094,
            keel: 0.006,
            z_off: 0.0,
            color: config.cloth_color,
            rm: cloth_rm,
            ao: 0.74,
            j0: 1,
            j1: 2,
            w0: 0.18,
        },
    ];
    push_sculpted_tube(&mut mesh, &torso_rings, 0.0, s, 32, true, true);

    // 2. Sculpted fauld/tasset waist plates & woven front/back tabard.
    let fauld_rings = [
        RingSpec {
            y: 0.93,
            rx: 0.182 * bulk,
            rz: 0.144 * bulk,
            keel: 0.020,
            z_off: 0.0,
            color: config.primary_color,
            rm: steel_rm,
            ao: 0.90,
            j0: 0,
            j1: 1,
            w0: 0.90,
        },
        RingSpec {
            y: 0.80,
            rx: 0.212 * bulk,
            rz: 0.168 * bulk,
            keel: 0.024,
            z_off: 0.0,
            color: config.primary_color,
            rm: steel_rm,
            ao: 0.84,
            j0: 0,
            j1: 1,
            w0: 0.95,
        },
        RingSpec {
            y: 0.69,
            rx: 0.228 * bulk,
            rz: 0.176 * bulk,
            keel: 0.018,
            z_off: 0.0,
            color: config.cloth_color,
            rm: cloth_rm,
            ao: 0.72,
            j0: 0,
            j1: 1,
            w0: 0.95,
        },
    ];
    push_fauld_skirt(&mut mesh, &fauld_rings, s, 32, config.trim_color, trim_rm);

    // 3. Sculpted visored greathelm (plus optional horned crown).
    build_greathelm(&mut mesh, &config, s, steel_rm, trim_rm);

    let pal = ArmorPalette {
        steel_rm,
        trim_rm,
        cloth_rm,
        bulk,
        scale: s,
    };

    // 4. Curved layered pauldrons + continuous arms (left and right).
    build_pauldron(&mut mesh, -1.0, &config, &pal);
    build_pauldron(&mut mesh, 1.0, &config, &pal);
    build_arm_tube(&mut mesh, -1.0, &config, &pal);
    build_arm_tube(&mut mesh, 1.0, &config, &pal);

    // 5. Continuous armored legs (cuisses, knee poleyns, greaves, sabatons).
    build_leg_and_sabaton(&mut mesh, -1.0, &config, &pal);
    build_leg_and_sabaton(&mut mesh, 1.0, &config, &pal);

    // 6. Short shoulder mantle anchored between torso (1) and cape_anchor (13).
    build_shoulder_mantle(&mut mesh, &config, &pal);

    mesh
}

struct RingSpec {
    y: f32,
    rx: f32,
    rz: f32,
    keel: f32,
    z_off: f32,
    color: [f32; 4],
    rm: [f32; 3],
    ao: f32,
    j0: u32,
    j1: u32,
    w0: f32,
}

/// Mesh rows between two authored rings of a tube.
const TUBE_ROWS: usize = 4;
/// How far an armor plate stands proud of the next one where their materials meet.
const PLATE_LIP: f32 = 0.005;

/// Smooth cross-section of a tube at one height.
#[derive(Clone, Copy)]
struct Profile {
    rx: f32,
    rz: f32,
    keel: f32,
    z_off: f32,
}

impl Profile {
    /// Surface point at `angle`. Forward is `-Z`, where the keel sharpens the plate.
    fn point(self, angle: f32, y: f32) -> Vec3 {
        let (sin, cos) = angle.sin_cos();
        let keel = (-cos).max(0.0).powf(2.4) * self.keel;
        Vec3::new(sin * self.rx, y, self.z_off + cos * self.rz - keel)
    }
}

/// Interpolates the rings at height `y` without bulging past any authored radius.
fn tube_profile(rings: &[RingSpec], y: f32) -> Profile {
    let last = rings.len() - 1;
    let low = rings[1..last].iter().take_while(|ring| ring.y <= y).count();
    let (a, b) = (&rings[low], &rings[low + 1]);
    let height = (b.y - a.y).max(1e-4);
    let t = ((y - a.y) / height).clamp(0.0, 1.0);
    let (t2, t3) = (t * t, t * t * t);
    let field = |get: fn(&RingSpec) -> f32| {
        let slope = |k: usize| {
            (get(&rings[k + 1]) - get(&rings[k])) / (rings[k + 1].y - rings[k].y).max(1e-4)
        };
        // The harmonic mean of both slopes keeps the curve monotone between rings.
        let tangent = |k: usize| {
            if k == 0 {
                return slope(0);
            }
            if k == last {
                return slope(last - 1);
            }
            let (before, after) = (slope(k - 1), slope(k));
            if before * after <= 0.0 {
                0.0
            } else {
                2.0 * before * after / (before + after)
            }
        };
        (2.0 * t3 - 3.0 * t2 + 1.0) * get(a)
            + (t3 - 2.0 * t2 + t) * height * tangent(low)
            + (3.0 * t2 - 2.0 * t3) * get(b)
            + (t3 - t2) * height * tangent(low + 1)
    };
    Profile {
        rx: field(|ring| ring.rx),
        rz: field(|ring| ring.rz),
        keel: field(|ring| ring.keel),
        z_off: field(|ring| ring.z_off),
    }
}

/// Point `lift` above the tube through `rings`.
fn tube_surface(rings: &[RingSpec], angle: f32, y: f32, lift: f32) -> Vec3 {
    let at = |angle, y| tube_profile(rings, y).point(angle, y);
    let around = at(angle + 0.01, y) - at(angle - 0.01, y);
    let upward = at(angle, y + 0.002) - at(angle, y - 0.002);
    at(angle, y) + around.cross(upward).normalize_or(Vec3::Y) * lift
}

/// Joints and weights a fraction `t` of the way from ring `a` to ring `b`.
fn blend_rings(a: &RingSpec, b: &RingSpec, t: f32) -> ([u32; 4], [f32; 4]) {
    if (a.j0, a.j1) == (b.j0, b.j1) {
        return norm_pair(a.j0, a.j1, a.w0 + (b.w0 - a.w0) * t);
    }
    let (from, to) = (a.w0.clamp(0.0, 1.0), b.w0.clamp(0.0, 1.0));
    (
        [a.j0, a.j1, b.j0, b.j1],
        [
            from * (1.0 - t),
            (1.0 - from) * (1.0 - t),
            to * t,
            (1.0 - to) * t,
        ],
    )
}

/// Pushes a smooth tube through `rings`, ordered bottom to top.
///
/// Materials change on a crisp, slightly raised plate edge midway between two rings.
fn push_sculpted_tube(
    mesh: &mut SkinnedMeshData,
    rings: &[RingSpec],
    x_center: f32,
    scale: f32,
    segs: usize,
    cap_bottom: bool,
    cap_top: bool,
) {
    if rings.len() < 2 || segs < 3 {
        return;
    }
    let stride = segs + 1;
    let base_vert = mesh.vertices.len() as u32;
    let ring_count = rings.len();
    let (bottom, top) = (rings[0].y, rings[ring_count - 1].y);
    let total_h = (top - bottom).max(0.05);

    let mut rows = 0;
    let mut push_row = |interval: usize, t: f32, upper: bool, lip: f32| {
        let (a, b) = (&rings[interval], &rings[interval + 1]);
        let style = if upper { b } else { a };
        let y = a.y + (b.y - a.y) * t;
        let profile = tube_profile(rings, y);
        let (below, above) = ((y - 0.002).max(bottom), (y + 0.002).min(top));
        let (under, over) = (tube_profile(rings, below), tube_profile(rings, above));
        let (joints, weights) = blend_rings(a, b, t);
        for si in 0..=segs {
            let u_frac = si as f32 / segs as f32;
            let ang = u_frac * TAU;
            let around = profile.point(ang + 0.01, y) - profile.point(ang - 0.01, y);
            let upward = over.point(ang, above) - under.point(ang, below);
            let normal = around.cross(upward).normalize_or(Vec3::Y);
            let tangent = around.normalize_or(Vec3::X);
            let pos = profile.point(ang, y) + normal * lip + Vec3::X * x_center;
            mesh.vertices.push(SkinnedVertex {
                pos: (pos * scale).to_array(),
                normal: normal.to_array(),
                tangent: tangent.extend(1.0).to_array(),
                uv: [u_frac * 2.0, (y - bottom) / total_h * 1.6],
                color: style.color,
                rough_metal_mat_ao: [
                    style.rm[0],
                    style.rm[1],
                    style.rm[2],
                    a.ao + (b.ao - a.ao) * t,
                ],
                emissive: [0.0; 3],
                joints,
                weights,
            });
        }
        rows += 1;
    };
    for interval in 0..ring_count - 1 {
        let (a, b) = (&rings[interval], &rings[interval + 1]);
        let seam = a.rm != b.rm || a.color != b.color;
        for row in 0..TUBE_ROWS {
            if seam && row * 2 == TUBE_ROWS {
                push_row(interval, 0.5, false, PLATE_LIP);
                push_row(interval, 0.53, true, 0.0);
            } else {
                push_row(
                    interval,
                    row as f32 / TUBE_ROWS as f32,
                    row * 2 >= TUBE_ROWS,
                    0.0,
                );
            }
        }
    }
    push_row(ring_count - 2, 1.0, true, 0.0);

    for ri in 0..rows - 1 {
        for si in 0..segs {
            let a = base_vert + (ri * stride + si) as u32;
            let b = a + 1;
            let c = a + stride as u32 + 1;
            let d = a + stride as u32;
            mesh.indices.extend_from_slice(&[a, c, d, a, b, c]);
        }
    }

    if cap_bottom {
        let r0 = &rings[0];
        let (joints, weights) = norm_pair(r0.j0, r0.j1, r0.w0);
        let center_idx = mesh.vertices.len() as u32;
        mesh.vertices.push(SkinnedVertex {
            pos: [x_center * scale, r0.y * scale, r0.z_off * scale],
            normal: [0.0, -1.0, 0.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            uv: [0.5, 0.5],
            color: r0.color,
            rough_metal_mat_ao: [r0.rm[0], r0.rm[1], r0.rm[2], r0.ao * 0.72],
            emissive: [0.0; 3],
            joints,
            weights,
        });
        for si in 0..segs {
            let a = base_vert + si as u32;
            let b = base_vert + si as u32 + 1;
            mesh.indices.extend_from_slice(&[center_idx, b, a]);
        }
    }

    if cap_top {
        let rt = &rings[ring_count - 1];
        let (joints, weights) = norm_pair(rt.j0, rt.j1, rt.w0);
        let top_start = base_vert + ((rows - 1) * stride) as u32;
        let center_idx = mesh.vertices.len() as u32;
        mesh.vertices.push(SkinnedVertex {
            pos: [x_center * scale, rt.y * scale, rt.z_off * scale],
            normal: [0.0, 1.0, 0.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            uv: [0.5, 0.5],
            color: rt.color,
            rough_metal_mat_ao: [rt.rm[0], rt.rm[1], rt.rm[2], rt.ao],
            emissive: [0.0; 3],
            joints,
            weights,
        });
        for si in 0..segs {
            let a = top_start + si as u32;
            let b = top_start + si as u32 + 1;
            mesh.indices.extend_from_slice(&[center_idx, a, b]);
        }
    }
}

fn push_fauld_skirt(
    mesh: &mut SkinnedMeshData,
    rings: &[RingSpec; 3],
    scale: f32,
    segs: usize,
    trim_color: [f32; 4],
    trim_rm: [f32; 3],
) {
    let stride = segs + 1;
    let base_vert = mesh.vertices.len() as u32;
    let [waist, hip, hem] = rings;
    let trim = (trim_color, trim_rm);
    // Plate, a gilded border, and cloth, each starting on a crisp edge.
    let rows = [
        (waist, hip, 0.0, (waist.color, waist.rm)),
        (waist, hip, 0.82, (hip.color, hip.rm)),
        (waist, hip, 0.82, trim),
        (hip, hem, 0.0, trim),
        (hip, hem, 0.0, (hem.color, hem.rm)),
        (hip, hem, 1.0, (hem.color, hem.rm)),
    ];

    for (a, b, t, (color, rm)) in rows {
        let mix = |get: fn(&RingSpec) -> f32| get(a) + (get(b) - get(a)) * t;
        let (y, rx, rz) = (mix(|r| r.y), mix(|r| r.rx), mix(|r| r.rz));
        let (keel, ao) = (mix(|r| r.keel), mix(|r| r.ao));
        // Blend the lower skirt toward the thighs so a stride stretches it gracefully.
        let leg_bias = 0.44 * (waist.y - y) / (waist.y - hem.y);
        for si in 0..=segs {
            let u_frac = si as f32 / segs as f32;
            let (sa, ca) = (u_frac * TAU).sin_cos();
            let front_keel = (-ca).max(0.0).powf(2.0) * keel;
            let pos = Vec3::new(sa * rx, y, ca * rz - front_keel) * scale;
            let normal =
                Vec3::new(sa / rx.max(1e-3), 0.14, ca / rz.max(1e-3)).normalize_or(Vec3::Y);
            let tangent = Vec3::new(ca, 0.0, -sa).normalize_or(Vec3::X);
            let (joints, weights) = if sa < -0.15 {
                norm_pair(0, 7, 1.0 - leg_bias)
            } else if sa > 0.15 {
                norm_pair(0, 9, 1.0 - leg_bias)
            } else {
                norm_pair(0, 1, 0.94)
            };
            mesh.vertices.push(SkinnedVertex {
                pos: pos.to_array(),
                normal: normal.to_array(),
                tangent: tangent.extend(1.0).to_array(),
                uv: [u_frac * 2.0, (waist.y - y) * 4.5],
                color,
                rough_metal_mat_ao: [rm[0], rm[1], rm[2], ao],
                emissive: [0.0; 3],
                joints,
                weights,
            });
        }
    }

    for ri in 0..rows.len() - 1 {
        for si in 0..segs {
            let a = base_vert + (ri * stride + si) as u32;
            let b = a + 1;
            let c = a + stride as u32 + 1;
            let d = a + stride as u32;
            mesh.indices.extend_from_slice(&[a, d, c, a, c, b]);
        }
    }
}

fn build_greathelm(
    mesh: &mut SkinnedMeshData,
    config: &HumanoidMeshConfig,
    scale: f32,
    steel_rm: [f32; 3],
    trim_rm: [f32; 3],
) {
    let helm_rings = [
        RingSpec {
            y: 1.50,
            rx: 0.118,
            rz: 0.128,
            keel: 0.024,
            z_off: -0.008,
            color: config.primary_color,
            rm: steel_rm,
            ao: 0.78,
            j0: 2,
            j1: 1,
            w0: 0.86,
        },
        RingSpec {
            y: 1.60,
            rx: 0.114,
            rz: 0.126,
            keel: 0.032,
            z_off: -0.012,
            color: config.primary_color,
            rm: steel_rm,
            ao: 0.96,
            j0: 2,
            j1: 1,
            w0: 1.0,
        },
        RingSpec {
            y: 1.69,
            rx: 0.112,
            rz: 0.122,
            keel: 0.028,
            z_off: -0.010,
            color: config.trim_color,
            rm: trim_rm,
            ao: 1.0,
            j0: 2,
            j1: 1,
            w0: 1.0,
        },
        RingSpec {
            y: 1.77,
            rx: 0.098,
            rz: 0.106,
            keel: 0.018,
            z_off: -0.006,
            color: config.primary_color,
            rm: steel_rm,
            ao: 1.0,
            j0: 2,
            j1: 1,
            w0: 1.0,
        },
        RingSpec {
            y: 1.83,
            rx: 0.056,
            rz: 0.064,
            keel: 0.010,
            z_off: -0.002,
            color: config.primary_color,
            rm: steel_rm,
            ao: 1.0,
            j0: 2,
            j1: 1,
            w0: 1.0,
        },
        RingSpec {
            y: 1.852,
            rx: 0.020,
            rz: 0.024,
            keel: 0.002,
            z_off: 0.0,
            color: config.primary_color,
            rm: steel_rm,
            ao: 1.0,
            j0: 2,
            j1: 1,
            w0: 1.0,
        },
    ];
    push_sculpted_tube(mesh, &helm_rings, 0.0, scale, 32, true, true);

    let part = |color, rough_metal_layer| Part {
        color,
        rough_metal_layer,
        emissive: [0.0; 3],
        bone: 2,
    };
    let finish = HelmFinish {
        steel: part(config.primary_color, steel_rm),
        trim: part(config.trim_color, trim_rm),
        glow: config.visor_emissive,
    };
    push_helm_details(mesh, &finish, scale, &|angle: f32, y: f32, lift: f32| {
        tube_surface(&helm_rings, PI + angle, y, lift)
    });

    if config.horned_crown {
        for side in [-1.0_f32, 1.0_f32] {
            push_horn(mesh, side, scale, config.trim_color, trim_rm);
        }
        // Central gothic crown spire on brow.
        push_spire(
            mesh,
            [0.0, 1.75, -0.095],
            0.17,
            0.022,
            scale,
            config.trim_color,
            trim_rm,
        );
        push_spire(
            mesh,
            [-0.055, 1.74, -0.075],
            0.11,
            0.018,
            scale,
            config.trim_color,
            trim_rm,
        );
        push_spire(
            mesh,
            [0.055, 1.74, -0.075],
            0.11,
            0.018,
            scale,
            config.trim_color,
            trim_rm,
        );
    }
}

fn push_horn(mesh: &mut SkinnedMeshData, side: f32, scale: f32, color: [f32; 4], rm: [f32; 3]) {
    let segs = 6_usize;
    let steps = 5_usize;
    let (joints, weights) = norm_pair(2, 1, 1.0);
    let base = mesh.vertices.len() as u32;
    let stride = segs + 1;

    for st in 0..=steps {
        let t = st as f32 / steps as f32;
        let rad = (0.028 * (1.0 - t * 0.88)).max(0.004) * scale;
        let cx = side * (0.088 + t * 0.14 + (t * 2.2).sin() * 0.025) * scale;
        let cy = (1.76 + t * 0.24 + t * t * 0.08) * scale;
        let cz = (-0.01 - t * 0.04 + (t * 2.4).cos() * 0.02) * scale;
        let center = Vec3::new(cx, cy, cz);

        for si in 0..=segs {
            let ang = si as f32 / segs as f32 * TAU;
            let (sa, ca) = ang.sin_cos();
            // Mirrored with the horn, which keeps the ring across its axis on both sides.
            let offset = Vec3::new(
                side * ca * rad * 0.7,
                sa * rad * 0.6,
                ca * rad * 0.7 + sa * rad * 0.3,
            );
            let n = offset.normalize_or(Vec3::Y);
            let pos = center + offset;
            mesh.vertices.push(SkinnedVertex {
                pos: pos.to_array(),
                normal: n.to_array(),
                tangent: [0.0, 1.0, 0.0, 1.0],
                uv: [si as f32 / segs as f32, t],
                color,
                rough_metal_mat_ao: [rm[0], rm[1], rm[2], 0.95],
                emissive: [0.0; 3],
                joints,
                weights,
            });
        }
    }

    for st in 0..steps {
        for si in 0..segs {
            let a = base + (st * stride + si) as u32;
            let b = a + 1;
            let c = a + stride as u32 + 1;
            let d = a + stride as u32;
            if side > 0.0 {
                mesh.indices.extend_from_slice(&[a, d, c, a, c, b]);
            } else {
                mesh.indices.extend_from_slice(&[a, c, d, a, b, c]);
            }
        }
    }
}

struct ArmorPalette {
    steel_rm: [f32; 3],
    trim_rm: [f32; 3],
    cloth_rm: [f32; 3],
    bulk: f32,
    scale: f32,
}

fn push_spire(
    mesh: &mut SkinnedMeshData,
    origin: [f32; 3],
    height: f32,
    radius: f32,
    scale: f32,
    color: [f32; 4],
    rm: [f32; 3],
) {
    let segs = 4_usize;
    let (joints, weights) = norm_pair(2, 1, 1.0);
    let apex = Vec3::new(
        origin[0] * scale,
        (origin[1] + height) * scale,
        origin[2] * scale,
    );
    let c = Vec3::new(origin[0] * scale, origin[1] * scale, origin[2] * scale);
    for i in 0..segs {
        let a0 = i as f32 / segs as f32 * TAU;
        let a1 = (i + 1) as f32 / segs as f32 * TAU;
        let p0 = c + Vec3::new(a0.cos() * radius * scale, 0.0, a0.sin() * radius * scale);
        let p1 = c + Vec3::new(a1.cos() * radius * scale, 0.0, a1.sin() * radius * scale);
        let n = (apex - p0).cross(p1 - p0).normalize_or(Vec3::Y);
        let idx = mesh.vertices.len() as u32;
        for (p, uv) in [(p0, [0.0, 0.0]), (p1, [1.0, 0.0]), (apex, [0.5, 1.0])] {
            mesh.vertices.push(SkinnedVertex {
                pos: p.to_array(),
                normal: n.to_array(),
                tangent: [1.0, 0.0, 0.0, 1.0],
                uv,
                color,
                rough_metal_mat_ao: [rm[0], rm[1], rm[2], 1.0],
                emissive: [0.0; 3],
                joints,
                weights,
            });
        }
        mesh.indices.extend_from_slice(&[idx, idx + 2, idx + 1]);
    }
}

fn build_pauldron(
    mesh: &mut SkinnedMeshData,
    side: f32,
    config: &HumanoidMeshConfig,
    pal: &ArmorPalette,
) {
    let upper_bone = if side < 0.0 { 3 } else { 5 };
    let sx = side * (SHOULDER_HALF_WIDTH + 0.015 * pal.bulk);
    let rings = [
        RingSpec {
            y: 1.33,
            rx: 0.118 * pal.bulk,
            rz: 0.120 * pal.bulk,
            keel: 0.016,
            z_off: 0.0,
            color: config.trim_color,
            rm: pal.trim_rm,
            ao: 0.88,
            j0: upper_bone,
            j1: 1,
            w0: 0.65,
        },
        RingSpec {
            y: 1.43,
            rx: 0.132 * pal.bulk,
            rz: 0.128 * pal.bulk,
            keel: 0.018,
            z_off: 0.0,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 1.0,
            j0: upper_bone,
            j1: 1,
            w0: 0.42,
        },
        RingSpec {
            y: 1.52,
            rx: 0.095 * pal.bulk,
            rz: 0.095 * pal.bulk,
            keel: 0.012,
            z_off: 0.0,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 1.0,
            j0: upper_bone,
            j1: 1,
            w0: 0.25,
        },
    ];
    push_sculpted_tube(mesh, &rings, sx, pal.scale, 24, true, true);
}

fn build_arm_tube(
    mesh: &mut SkinnedMeshData,
    side: f32,
    config: &HumanoidMeshConfig,
    pal: &ArmorPalette,
) {
    let upper = if side < 0.0 { 3 } else { 5 };
    let fore = if side < 0.0 { 4 } else { 6 };
    let x = side * SHOULDER_HALF_WIDTH;
    let bulk = pal.bulk;

    let rings = [
        // Flared gauntlet cuff, open toward the fist.
        RingSpec {
            y: 0.862,
            rx: 0.066 * bulk,
            rz: 0.066 * bulk,
            keel: 0.0,
            z_off: 0.0,
            color: config.trim_color,
            rm: pal.trim_rm,
            ao: 0.88,
            j0: fore,
            j1: upper,
            w0: 1.0,
        },
        RingSpec {
            y: 0.885,
            rx: 0.064 * bulk,
            rz: 0.064 * bulk,
            keel: 0.0,
            z_off: 0.0,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.92,
            j0: fore,
            j1: upper,
            w0: 1.0,
        },
        RingSpec {
            y: 0.935,
            rx: 0.054 * bulk,
            rz: 0.054 * bulk,
            keel: 0.004,
            z_off: 0.0,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.92,
            j0: fore,
            j1: upper,
            w0: 1.0,
        },
        RingSpec {
            y: 1.04,
            rx: 0.068 * bulk,
            rz: 0.068 * bulk,
            keel: 0.008,
            z_off: 0.0,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.94,
            j0: fore,
            j1: upper,
            w0: 0.92,
        },
        RingSpec {
            y: 1.15,
            rx: 0.076 * bulk,
            rz: 0.078 * bulk,
            keel: 0.018,
            z_off: 0.0,
            color: config.trim_color,
            rm: pal.trim_rm,
            ao: 0.96,
            j0: fore,
            j1: upper,
            w0: 0.50,
        },
        RingSpec {
            y: 1.26,
            rx: 0.072 * bulk,
            rz: 0.072 * bulk,
            keel: 0.008,
            z_off: 0.0,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.90,
            j0: upper,
            j1: fore,
            w0: 0.88,
        },
        RingSpec {
            y: 1.38,
            rx: 0.080 * bulk,
            rz: 0.080 * bulk,
            keel: 0.008,
            z_off: 0.0,
            color: config.cloth_color,
            rm: pal.cloth_rm,
            ao: 0.78,
            j0: upper,
            j1: 1,
            w0: 0.78,
        },
        RingSpec {
            y: 1.46,
            rx: 0.076 * bulk,
            rz: 0.076 * bulk,
            keel: 0.006,
            z_off: 0.0,
            color: config.cloth_color,
            rm: pal.cloth_rm,
            ao: 0.72,
            j0: upper,
            j1: 1,
            w0: 0.45,
        },
    ];
    push_sculpted_tube(mesh, &rings, x, pal.scale, 20, true, true);

    // The weapon hand follows the weapon socket, so its fingers always close on the grip.
    let (hand, bone) = if side < 0.0 {
        (Hand::Left, fore)
    } else {
        (Hand::Right, 11)
    };
    let part = |color, rough_metal_layer| Part {
        color,
        rough_metal_layer,
        emissive: [0.0; 3],
        bone,
    };
    let finish = GauntletFinish {
        steel: part(config.primary_color, pal.steel_rm),
        trim: part(config.trim_color, pal.trim_rm),
        glove: part(GLOVE_COLOR, pal.cloth_rm),
    };
    let wrist = Vec3::new(x, WRIST_HEIGHT, 0.0);
    push_gauntlet(mesh, &finish, pal.scale, wrist, hand);
}

fn build_leg_and_sabaton(
    mesh: &mut SkinnedMeshData,
    side: f32,
    config: &HumanoidMeshConfig,
    pal: &ArmorPalette,
) {
    let thigh = if side < 0.0 { 7 } else { 9 };
    let shin = if side < 0.0 { 8 } else { 10 };
    let x = side * HIP_HALF_WIDTH;
    let bulk = pal.bulk;

    let rings = [
        RingSpec {
            y: 0.04,
            rx: 0.070 * bulk,
            rz: 0.082 * bulk,
            keel: 0.014,
            z_off: -0.012,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.76,
            j0: shin,
            j1: thigh,
            w0: 1.0,
        },
        RingSpec {
            y: 0.24,
            rx: 0.078 * bulk,
            rz: 0.086 * bulk,
            keel: 0.022,
            z_off: -0.008,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.90,
            j0: shin,
            j1: thigh,
            w0: 1.0,
        },
        RingSpec {
            y: 0.40,
            rx: 0.088 * bulk,
            rz: 0.092 * bulk,
            keel: 0.024,
            z_off: -0.006,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.94,
            j0: shin,
            j1: thigh,
            w0: 0.88,
        },
        RingSpec {
            y: 0.47,
            rx: 0.094 * bulk,
            rz: 0.104 * bulk,
            keel: 0.036,
            z_off: -0.014,
            color: config.trim_color,
            rm: pal.trim_rm,
            ao: 1.0,
            j0: shin,
            j1: thigh,
            w0: 0.50,
        },
        RingSpec {
            y: 0.56,
            rx: 0.094 * bulk,
            rz: 0.098 * bulk,
            keel: 0.018,
            z_off: -0.004,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.94,
            j0: thigh,
            j1: shin,
            w0: 0.86,
        },
        RingSpec {
            y: 0.78,
            rx: 0.106 * bulk,
            rz: 0.112 * bulk,
            keel: 0.016,
            z_off: 0.0,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.88,
            j0: thigh,
            j1: 0,
            w0: 0.82,
        },
        RingSpec {
            y: 0.92,
            rx: 0.102 * bulk,
            rz: 0.106 * bulk,
            keel: 0.010,
            z_off: 0.0,
            color: config.cloth_color,
            rm: pal.cloth_rm,
            ao: 0.74,
            j0: thigh,
            j1: 0,
            w0: 0.46,
        },
    ];
    push_sculpted_tube(mesh, &rings, x, pal.scale, 24, true, true);

    // Armored forward-pointing sabaton boot.
    let boot_rings = [
        RingSpec {
            y: 0.00,
            rx: 0.068 * bulk,
            rz: 0.132 * bulk,
            keel: 0.016,
            z_off: -0.065,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.68,
            j0: shin,
            j1: thigh,
            w0: 1.0,
        },
        RingSpec {
            y: 0.048,
            rx: 0.066 * bulk,
            rz: 0.122 * bulk,
            keel: 0.022,
            z_off: -0.062,
            color: config.trim_color,
            rm: pal.trim_rm,
            ao: 0.86,
            j0: shin,
            j1: thigh,
            w0: 1.0,
        },
        RingSpec {
            y: 0.088,
            rx: 0.056 * bulk,
            rz: 0.072 * bulk,
            keel: 0.010,
            z_off: -0.025,
            color: config.primary_color,
            rm: pal.steel_rm,
            ao: 0.92,
            j0: shin,
            j1: thigh,
            w0: 1.0,
        },
    ];
    push_sculpted_tube(mesh, &boot_rings, x, pal.scale, 20, true, true);
}

/// Point of the unscaled mantle surface. `across` runs from -1 to 1 and `along` from the
/// collar at 0 to the hem at 1.
fn mantle_point(across: f32, along: f32, bulk: f32) -> Vec3 {
    const PLEATS: f32 = 4.0;
    let edge = across * across;
    // The hem is longest in the middle, and the sides wrap forward around the shoulders.
    let length = 0.525 - 0.13 * edge;
    let width = (0.20 + 0.11 * along.sqrt()) * bulk;
    let pleat = 0.022 * along * (across * PLEATS * std::f32::consts::PI).cos();
    // The cloth first spreads over the shoulders, which leaves room for a long cape below it.
    let spread = 1.0 - (1.0 - along / 0.10).max(0.0).powi(2);
    let hang = 0.14 + 0.105 * spread + 0.07 * along;
    Vec3::new(
        across * width,
        1.49 - along * length,
        hang - 0.10 * edge * edge + pleat,
    )
}

/// Two-sided pleated cloth over the upper back with a trimmed hem.
fn build_shoulder_mantle(
    mesh: &mut SkinnedMeshData,
    config: &HumanoidMeshConfig,
    pal: &ArmorPalette,
) {
    const COLUMNS: u32 = 32;
    const CLOTH_ROWS: u32 = 14;
    /// Where the trim starts along the length.
    const TRIM_START: f32 = 0.93;
    const THICKNESS: f32 = 0.004;
    const STEP: f32 = 0.01;
    /// Texture repeats per meter.
    const WEAVE: f32 = 5.0;

    // Rows gather near the collar, where the cloth bends most.
    // The first trim row repeats the last cloth row, which keeps the color edge sharp.
    let rows: Vec<(f32, bool)> = (0..=CLOTH_ROWS)
        .map(|row| (TRIM_START * (row as f32 / CLOTH_ROWS as f32).powi(2), false))
        .chain([(TRIM_START, true), (1.0, true)])
        .collect();
    for side in [1.0_f32, -1.0] {
        let base = mesh.vertices.len() as u32;
        for &(along, trim) in &rows {
            let (joints, weights) = norm_pair(1, 13, 1.0 - along * 0.65);
            let (color, rm) = if trim {
                (config.trim_color, pal.trim_rm)
            } else {
                (config.cloth_color, pal.cloth_rm)
            };
            for column in 0..=COLUMNS {
                let across = 2.0 * column as f32 / COLUMNS as f32 - 1.0;
                let point = |a: f32, l: f32| mantle_point(a, l, pal.bulk);
                let sideways = point(across + STEP, along) - point(across - STEP, along);
                let down = point(across, along + STEP) - point(across, (along - STEP).max(0.0));
                let normal = down.cross(sideways).normalize_or(Vec3::Z) * side;
                let flat = point(across, along);
                let pos = (flat + normal * THICKNESS * 0.5) * pal.scale;
                mesh.vertices.push(SkinnedVertex {
                    pos: pos.to_array(),
                    normal: normal.to_array(),
                    tangent: sideways.normalize_or(Vec3::X).extend(side).to_array(),
                    uv: [flat.x * WEAVE, -flat.y * WEAVE],
                    color,
                    rough_metal_mat_ao: [rm[0], rm[1], rm[2], 0.9],
                    emissive: [0.0; 3],
                    joints,
                    weights,
                });
            }
        }
        let stride = COLUMNS + 1;
        for row in 0..rows.len() as u32 - 1 {
            for column in 0..COLUMNS {
                let a = base + row * stride + column;
                let (b, c, d) = (a + 1, a + stride, a + stride + 1);
                mesh.indices.extend(if side > 0.0 {
                    [a, c, b, b, c, d]
                } else {
                    [a, b, c, b, d, c]
                });
            }
        }
    }
}

#[inline]
fn norm_pair(j0: u32, j1: u32, w0: f32) -> ([u32; 4], [f32; 4]) {
    let clamped = w0.clamp(0.0, 1.0);
    if j0 == j1 || clamped >= 0.9999 {
        ([j0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
    } else if clamped <= 0.0001 {
        ([j1, 0, 0, 0], [1.0, 0.0, 0.0, 0.0])
    } else {
        ([j0, j1, 0, 0], [clamped, 1.0 - clamped, 0.0, 0.0])
    }
}

#[inline]
fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.05 {
        scale.clamp(0.05, 12.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_skinned_humanoid_with_normalized_weights_and_bind_inv() {
        let cfg = HumanoidMeshConfig {
            horned_crown: true,
            heavy_armor: true,
            visor_emissive: [2.4, 1.5, 0.4],
            ..HumanoidMeshConfig::default()
        };
        let mesh = build_skinned_humanoid_mesh(cfg);

        assert!(
            mesh.is_valid(),
            "skinned humanoid mesh must pass validation"
        );
        assert!(mesh.vertices.len() > 500);
        assert!(mesh.indices.len() > 1500);

        let bind_pos = canonical_bind_positions(cfg.scale);
        for (i, pos) in bind_pos.iter().enumerate() {
            let identity_check = Mat4::from_translation(*pos) * mesh.bind_pose_inv[i];
            let err = (identity_check.to_cols_array()[12..15])
                .iter()
                .map(|x| x.abs())
                .fold(0.0_f32, f32::max);
            assert!(err < 1e-5, "bone {i} bind_pose_inv did not invert bind pos");
        }

        // Verify raw packing helpers produce matching byte/word lengths.
        let sample = &mesh.vertices[0];
        assert_eq!(sample.to_raw_f32().len(), 23);
        assert_eq!(sample.to_raw_joints().len(), 4);
        assert_eq!(sample.to_raw_weights().len(), 4);
        assert_eq!(
            mesh.packed_words().len(),
            mesh.vertices.len() * SKINNED_VERTEX_WORDS
        );
    }

    #[test]
    fn joint_blend_weights_cover_core_articulated_bones() {
        let mesh = build_skinned_humanoid_mesh(HumanoidMeshConfig::default());
        let mut touched = [false; HUMANOID_BONE_COUNT];
        for v in &mesh.vertices {
            for k in 0..4 {
                if v.weights[k] > 0.01 {
                    touched[v.joints[k] as usize] = true;
                }
            }
        }
        for bone in [0_usize, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 13] {
            assert!(
                touched[bone],
                "expected bone {bone} to influence humanoid mesh"
            );
        }
    }
}
