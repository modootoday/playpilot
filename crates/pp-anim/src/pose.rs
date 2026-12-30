//! Procedural combat humanoid pose evaluator using two-bone IK for grounded
//! foot placement and expressive full-body dark-fantasy silhouettes.

use core::f32::consts::{FRAC_PI_2, PI, TAU};

use pp_base::{Mat4, Quat, Vec3};

use crate::ik::solve_two_bone_ik;

/// Canonical combat and locomotion pose archetypes evaluated by [`evaluate_humanoid_pose`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombatAnimPoseKind {
    /// Grounded combat-ready idle with subtle breathing sway.
    Idle,
    /// Balanced walking stride driven by `speed`.
    Walk,
    /// Aggressive forward-leaning sprint cycle.
    Sprint,
    /// Full tucked 360-degree forward somersault dodge roll.
    DodgeRoll,
    /// Crisp diagonal right-to-left light weapon slash.
    LightSlash,
    /// Wide overhead anticipation into a crushing heavy cleave.
    HeavyCleave,
    /// Raised forward shield guard stance.
    ShieldRaise,
    /// Quick outward shield deflect sweep.
    Parry,
    /// Heavy braced counter-swing immediately following a block.
    GuardCounter,
    /// Deep forward lunge thrust finisher.
    Riposte,
    /// Open recoiled posture after poise break.
    Staggered,
    /// Dramatic high-overhead two-handed hold with micro-tremor, releasing into a slam.
    DelayedWindup,
    /// Wide arched roar pose with weapon thrust skyward.
    Phase2Roar,
    /// Brief defensive crouch lifting a vessel toward the helm.
    Heal,
    /// Reverent kneeling rest pose with one knee grounded.
    KneelRest,
    /// Collapsed flat on the ground after defeat.
    Dead,
}

impl CombatAnimPoseKind {
    /// All 16 pose kinds in declaration order.
    pub const ALL: [Self; 16] = [
        Self::Idle,
        Self::Walk,
        Self::Sprint,
        Self::DodgeRoll,
        Self::LightSlash,
        Self::HeavyCleave,
        Self::ShieldRaise,
        Self::Parry,
        Self::GuardCounter,
        Self::Riposte,
        Self::Staggered,
        Self::DelayedWindup,
        Self::Phase2Roar,
        Self::Heal,
        Self::KneelRest,
        Self::Dead,
    ];
}

/// Articulated local-to-character-root skeletal transforms (`-Z` forward, `+Y` up, `+X` right).
///
/// Limb transforms place their origin at the proximal joint with local `-Y` running down the
/// limb segment. `weapon_socket` places its origin at the grip with local `+Y` running from
/// hilt toward tip. `shield_socket` places its origin at the mount with local `-Z` outward.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HumanoidPose {
    /// Pelvis / center-of-mass transform.
    pub pelvis: Mat4,
    /// Lower spine / chest transform.
    pub torso: Mat4,
    /// Neck-base / head transform.
    pub head: Mat4,
    /// Left shoulder-to-elbow transform.
    pub left_upper_arm: Mat4,
    /// Left elbow-to-wrist transform.
    pub left_forearm: Mat4,
    /// Right shoulder-to-elbow transform.
    pub right_upper_arm: Mat4,
    /// Right elbow-to-wrist transform.
    pub right_forearm: Mat4,
    /// Left hip-to-knee transform.
    pub left_thigh: Mat4,
    /// Left knee-to-ankle transform.
    pub left_shin: Mat4,
    /// Right hip-to-knee transform.
    pub right_thigh: Mat4,
    /// Right knee-to-ankle transform.
    pub right_shin: Mat4,
    /// Primary hand weapon grip socket (`+Y` points toward blade tip).
    pub weapon_socket: Mat4,
    /// Off-hand shield mount socket (`-Z` points outward).
    pub shield_socket: Mat4,
    /// Upper-back cloth anchor for secondary spring simulation.
    pub cape_anchor: Mat4,
    /// Root displacement offset relative to ground contact origin.
    pub root_offset: Vec3,
    /// Whole-body forward/backward pitch around the pelvis center in radians.
    pub root_pitch: f32,
}

/// Number of joints in [`HumanoidPose::joints`].
pub const HUMANOID_JOINT_COUNT: usize = 14;

impl HumanoidPose {
    /// Returns all joint transforms in skinning order, from pelvis to cape anchor.
    pub const fn joints(&self) -> [Mat4; HUMANOID_JOINT_COUNT] {
        [
            self.pelvis,
            self.torso,
            self.head,
            self.left_upper_arm,
            self.left_forearm,
            self.right_upper_arm,
            self.right_forearm,
            self.left_thigh,
            self.left_shin,
            self.right_thigh,
            self.right_shin,
            self.weapon_socket,
            self.shield_socket,
            self.cape_anchor,
        ]
    }

    /// Rebuilds a pose from transforms in [`joints`](Self::joints) order.
    pub const fn from_joints(
        joints: [Mat4; HUMANOID_JOINT_COUNT],
        root_offset: Vec3,
        root_pitch: f32,
    ) -> Self {
        let [
            pelvis,
            torso,
            head,
            left_upper_arm,
            left_forearm,
            right_upper_arm,
            right_forearm,
            left_thigh,
            left_shin,
            right_thigh,
            right_shin,
            weapon_socket,
            shield_socket,
            cape_anchor,
        ] = joints;
        Self {
            pelvis,
            torso,
            head,
            left_upper_arm,
            left_forearm,
            right_upper_arm,
            right_forearm,
            left_thigh,
            left_shin,
            right_thigh,
            right_shin,
            weapon_socket,
            shield_socket,
            cape_anchor,
            root_offset,
            root_pitch,
        }
    }

    /// Returns the left and right ankle positions in character space.
    pub fn ankle_positions(&self) -> [Vec3; 2] {
        [self.left_shin, self.right_shin]
            .map(|shin| shin.transform_point3(Vec3::new(0.0, -SHIN_LEN, 0.0)))
    }

    /// Bends the legs so the left and right ankles reach `targets` in character space.
    ///
    /// Knees keep the bend direction and twist they already have. Unreachable targets leave
    /// the leg fully extended toward them, and non-finite targets are ignored.
    pub fn place_ankles(&mut self, targets: [Vec3; 2]) {
        let ankles = self.ankle_positions();
        let legs = [
            (&mut self.left_thigh, &mut self.left_shin),
            (&mut self.right_thigh, &mut self.right_shin),
        ];
        for (((thigh, shin), ankle), target) in legs.into_iter().zip(ankles).zip(targets) {
            if !target.is_finite() {
                continue;
            }
            let hip = thigh.w_axis.truncate();
            let knee = shin.w_axis.truncate();
            // A straight leg has no bend direction, so lean its pole toward the knee's front.
            let pole = knee - thigh.z_axis.truncate() * 0.5;
            let solved = solve_two_bone_ik(hip, knee, ankle, target, pole);
            *thigh = aim_limb(thigh, solved.root, solved.mid);
            *shin = aim_limb(shin, solved.mid, solved.end);
        }
    }

    /// Moves every joint by `offset` in character space.
    pub fn translate_body(&mut self, offset: Vec3) {
        let shift = Mat4::from_translation(offset);
        let joints = self.joints().map(|joint| shift * joint);
        *self = Self::from_joints(joints, self.root_offset, self.root_pitch);
    }

    /// Returns `true` if every transform, offset, and pitch value is finite.
    pub fn is_finite(&self) -> bool {
        self.pelvis.is_finite()
            && self.torso.is_finite()
            && self.head.is_finite()
            && self.left_upper_arm.is_finite()
            && self.left_forearm.is_finite()
            && self.right_upper_arm.is_finite()
            && self.right_forearm.is_finite()
            && self.left_thigh.is_finite()
            && self.left_shin.is_finite()
            && self.right_thigh.is_finite()
            && self.right_shin.is_finite()
            && self.weapon_socket.is_finite()
            && self.shield_socket.is_finite()
            && self.cape_anchor.is_finite()
            && self.root_offset.is_finite()
            && self.root_pitch.is_finite()
    }
}

const HIP_HALF_WIDTH: f32 = 0.115;
const HIP_HEIGHT: f32 = 0.92;
const THIGH_LEN: f32 = 0.45;
const SHIN_LEN: f32 = 0.45;
const PELVIS_TO_TORSO_Y: f32 = 0.09;
const TORSO_TO_HEAD_Y: f32 = 0.52;
const SHOULDER_HALF_WIDTH: f32 = 0.225;
const SHOULDER_Y: f32 = 0.44;
const UPPER_ARM_LEN: f32 = 0.30;
const FOREARM_LEN: f32 = 0.28;
/// Ankle height of a foot standing flat on the ground.
pub(crate) const ANKLE_GROUND_Y: f32 = 0.04;
const CAPE_LOCAL_OFFSET: Vec3 = Vec3::new(0.0, 0.47, 0.12);

/// Evaluates a sanitized, finite [`HumanoidPose`] for the requested combat/locomotion state.
///
/// All scalar inputs are guarded against `NaN`/`Inf`. Grounded stances use
/// [`solve_two_bone_ik`] for left/right foot placement driven by `foot_ground_offsets`.
pub fn evaluate_humanoid_pose(
    kind: CombatAnimPoseKind,
    normalized_t: f32,
    speed: f32,
    lean_yaw: f32,
    foot_ground_offsets: [f32; 2],
) -> HumanoidPose {
    let t = sanitize_unit(normalized_t);
    let spd = sanitize_range(speed, 0.0, 12.0, 0.0);
    let lean = sanitize_range(lean_yaw, -0.65, 0.65, 0.0);
    let foot_l_off = sanitize_range(foot_ground_offsets[0], -0.35, 0.35, 0.0);
    let foot_r_off = sanitize_range(foot_ground_offsets[1], -0.35, 0.35, 0.0);
    let phase = t * TAU;

    // Default neutral combat-ready parameters.
    let mut pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.03, 0.0);
    let mut pelvis_rot = Quat::IDENTITY;
    let mut torso_euler: Vec3;
    let head_euler: Vec3;

    // Arm Euler angles (pitch X, yaw Y, roll Z) in torso space, applied to -Y limb vector.
    let l_uarm: Vec3;
    let l_farm: Vec3;
    let r_uarm: Vec3;
    let r_farm: Vec3;

    let mut weapon_local_rot = quat_euler(-0.65, 0.0, 0.08);
    // Turned from facing straight ahead toward the left, relative to the torso.
    let mut shield_local_rot = quat_euler(0.05, 0.85, 0.0);

    let mut foot_l_target = Vec3::new(-HIP_HALF_WIDTH - 0.04, ANKLE_GROUND_Y + foot_l_off, -0.10);
    let mut foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.05, ANKLE_GROUND_Y + foot_r_off, 0.12);
    let mut use_leg_ik = true;
    let mut manual_l_thigh = Vec3::ZERO;
    let mut manual_l_shin = Vec3::ZERO;
    let mut manual_r_thigh = Vec3::ZERO;
    let mut manual_r_shin = Vec3::ZERO;

    let mut root_offset = Vec3::ZERO;
    let mut root_pitch = 0.0_f32;
    let mut knee_pole_l = Vec3::new(-0.18, 0.50, -1.0);
    let mut knee_pole_r = Vec3::new(0.18, 0.50, -1.0);

    match kind {
        CombatAnimPoseKind::Idle => {
            let breath = phase.sin();
            // Weight drifts between the feet while the head keeps scanning ahead.
            let shift = phase.cos();
            pelvis_pos.x = shift * 0.016;
            pelvis_pos.y = HIP_HEIGHT - 0.045 + breath * 0.012;
            pelvis_rot = quat_euler(0.0, shift * 0.03, shift * 0.018);
            torso_euler = Vec3::new(
                -0.07 + breath * 0.03,
                0.12 - shift * 0.02,
                lean * -0.10 - shift * 0.026,
            );
            head_euler = Vec3::new(
                0.05 - breath * 0.02,
                -0.10 + (phase * 2.0).sin() * 0.03,
                0.0,
            );
            l_uarm = Vec3::new(0.38 + breath * 0.03, 0.28, -0.25);
            l_farm = Vec3::new(1.05, 0.10, 0.0);
            r_uarm = Vec3::new(0.32 - breath * 0.03, -0.20, 0.26);
            r_farm = Vec3::new(0.72, 0.0, 0.0);
            weapon_local_rot = quat_euler(-0.78, -0.12, 0.20);
        }
        CombatAnimPoseKind::Walk => {
            let amp = (spd / 3.5).clamp(0.35, 1.15);
            let s = phase.sin();
            let c = phase.cos();
            // The body vaults over the stance leg: highest and furthest sideways at midstance.
            pelvis_pos.x = c * 0.024 * amp;
            pelvis_pos.y = HIP_HEIGHT - 0.052 + (phase * 2.0).cos() * 0.016 * amp;
            pelvis_rot = quat_euler(-0.05 * amp, -s * 0.09 * amp, c * 0.04 * amp);
            torso_euler = Vec3::new(-0.12 * amp, s * 0.14 * amp, -lean * 0.25);
            head_euler = Vec3::new(0.09 * amp, -s * 0.08 * amp, 0.0);

            let stride_z = walk_stride(spd);
            let (z_l, lift_l) = gait_foot(t - 0.25, WALK_STANCE, stride_z, 0.12 * amp);
            let (z_r, lift_r) = gait_foot(t + 0.25, WALK_STANCE, stride_z, 0.12 * amp);
            foot_l_target = Vec3::new(
                -HIP_HALF_WIDTH - 0.02,
                ANKLE_GROUND_Y + foot_l_off + lift_l,
                z_l,
            );
            foot_r_target = Vec3::new(
                HIP_HALF_WIDTH + 0.02,
                ANKLE_GROUND_Y + foot_r_off + lift_r,
                z_r,
            );

            l_uarm = Vec3::new(0.36 + s * 0.32 * amp, 0.22, -0.20);
            l_farm = Vec3::new(0.95 + s.max(0.0) * 0.15, 0.0, 0.0);
            r_uarm = Vec3::new(0.24 - s * 0.35 * amp, -0.15, 0.24);
            r_farm = Vec3::new(0.68 + (-s).max(0.0) * 0.18, 0.0, 0.0);
            weapon_local_rot = quat_euler(-0.85, 0.0, 0.18);
        }
        CombatAnimPoseKind::Sprint => {
            let s = phase.sin();
            let c = phase.cos();
            // Both feet leave the ground between strides, where the body rides highest.
            let bounce = ((t - 0.19) * 2.0 * TAU).cos();
            pelvis_pos.y = HIP_HEIGHT - 0.11 + bounce * 0.05;
            pelvis_rot = quat_euler(-0.22, -s * 0.16, c * 0.07);
            torso_euler = Vec3::new(-0.42, s * 0.22, -lean * 0.42);
            head_euler = Vec3::new(0.45, -s * 0.12, 0.0);

            let stride_z = sprint_stride(spd);
            let (z_l, lift_l) = gait_foot(t - 0.25, SPRINT_STANCE, stride_z, 0.30);
            let (z_r, lift_r) = gait_foot(t + 0.25, SPRINT_STANCE, stride_z, 0.30);
            foot_l_target = Vec3::new(-HIP_HALF_WIDTH, ANKLE_GROUND_Y + foot_l_off + lift_l, z_l);
            foot_r_target = Vec3::new(HIP_HALF_WIDTH, ANKLE_GROUND_Y + foot_r_off + lift_r, z_r);

            l_uarm = Vec3::new(0.25 + s * 0.65, 0.18, -0.26);
            l_farm = Vec3::new(1.30, 0.0, 0.0);
            r_uarm = Vec3::new(-0.10 - s * 0.55, -0.25, 0.35);
            r_farm = Vec3::new(0.85, 0.0, 0.0);
            weapon_local_rot = quat_euler(-1.35, -0.2, 0.25);
        }
        CombatAnimPoseKind::DodgeRoll => {
            // Full 360-degree tucked forward somersault around pelvis center.
            let arc = (t * PI).sin();
            root_pitch = -t * TAU;
            let tuck = smoothstep(0.0, 0.18, t) * (1.0 - smoothstep(0.82, 1.0, t));
            pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.38 * tuck, -0.10 * arc);
            root_offset = Vec3::new(0.0, 0.0, -0.15 * arc);
            torso_euler = Vec3::new(-0.95 * tuck, 0.0, 0.0);
            head_euler = Vec3::new(-0.55 * tuck, 0.0, 0.0);
            l_uarm = Vec3::new(1.15 * tuck, 0.25, -0.35);
            l_farm = Vec3::new(1.65 * tuck + 0.5, 0.0, 0.0);
            r_uarm = Vec3::new(1.05 * tuck, -0.25, 0.35);
            r_farm = Vec3::new(1.55 * tuck + 0.5, 0.0, 0.0);
            use_leg_ik = false;
            manual_l_thigh = Vec3::new(1.55 * tuck + 0.2, 0.0, -0.10);
            manual_l_shin = Vec3::new(-1.85 * tuck - 0.25, 0.0, 0.0);
            manual_r_thigh = Vec3::new(1.50 * tuck + 0.2, 0.0, 0.10);
            manual_r_shin = Vec3::new(-1.80 * tuck - 0.25, 0.0, 0.0);
            weapon_local_rot = quat_euler(-1.1, 0.0, 0.4);
        }
        CombatAnimPoseKind::LightSlash => {
            // Crisp diagonal right-to-left slash: windup -> snap -> follow-through.
            let (wind, swing) = if t < 0.32 {
                (ease_out_cubic(t / 0.32), 0.0)
            } else if t < 0.62 {
                (1.0, ease_in_out_cubic((t - 0.32) / 0.30))
            } else {
                let rec = smoothstep(0.62, 1.0, t);
                (1.0 - rec * 0.75, 1.0 - rec * 0.35)
            };
            let twist = lerp(0.0, -0.58, wind) + lerp(0.0, 1.28, swing);
            pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.08 - 0.04 * swing, -0.12 * swing);
            torso_euler = Vec3::new(-0.18 - 0.14 * swing, twist, 0.10 * wind - 0.12 * swing);
            head_euler = Vec3::new(0.14, -twist * 0.55, 0.0);

            foot_l_target = Vec3::new(-HIP_HALF_WIDTH - 0.08, ANKLE_GROUND_Y + foot_l_off, -0.26);
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.08, ANKLE_GROUND_Y + foot_r_off, 0.20);

            l_uarm = Vec3::new(0.42 + 0.25 * swing, 0.35, -0.35 - 0.25 * swing);
            l_farm = Vec3::new(1.10, 0.0, 0.0);

            let r_pitch = lerp(0.35, 1.85, wind) - lerp(0.0, 1.15, swing);
            let r_yaw = lerp(-0.15, -1.05, wind) + lerp(0.0, 2.05, swing);
            let r_roll = lerp(0.25, 0.95, wind) - lerp(0.0, 1.45, swing);
            r_uarm = Vec3::new(r_pitch, r_yaw, r_roll);
            r_farm = Vec3::new(lerp(0.65, 0.22, swing), 0.0, 0.0);
            weapon_local_rot = quat_euler(lerp(-0.45, -1.35, swing), -0.25 * swing, 0.55 * wind);
        }
        CombatAnimPoseKind::HeavyCleave => {
            // Wide overhead coil into crushing downward-diagonal slam.
            let (raise, slam) = if t < 0.48 {
                (ease_out_cubic(t / 0.48), 0.0)
            } else if t < 0.72 {
                (1.0, ease_in_cubic((t - 0.48) / 0.24))
            } else {
                let rec = smoothstep(0.72, 1.0, t);
                (1.0 - rec * 0.45, 1.0 - rec * 0.22)
            };
            pelvis_pos = Vec3::new(
                0.0,
                HIP_HEIGHT - 0.04 + 0.04 * raise - 0.20 * slam,
                -0.22 * slam,
            );
            torso_euler = Vec3::new(
                lerp(-0.08, 0.34, raise) - lerp(0.0, 0.92, slam),
                lerp(0.0, -0.48, raise) + lerp(0.0, 0.98, slam),
                0.0,
            );
            head_euler = Vec3::new(-torso_euler.x * 0.55, -torso_euler.y * 0.45, 0.0);

            foot_l_target = Vec3::new(
                -HIP_HALF_WIDTH - 0.12,
                ANKLE_GROUND_Y + foot_l_off,
                -0.34 - 0.12 * slam,
            );
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.12, ANKLE_GROUND_Y + foot_r_off, 0.28);

            // Both hands drive the greatsword arc.
            let arm_pitch = lerp(0.45, 2.75, raise) - lerp(0.0, 2.05, slam);
            r_uarm = Vec3::new(arm_pitch, -0.35 * raise + 0.55 * slam, 0.28 * raise);
            r_farm = Vec3::new(lerp(0.65, 0.18, slam), 0.0, 0.0);
            l_uarm = Vec3::new(arm_pitch - 0.10, 0.48 * raise + 0.30 * slam, -0.22);
            l_farm = Vec3::new(lerp(0.85, 0.35, slam), 0.0, 0.0);
            weapon_local_rot = quat_euler(lerp(-2.55, -1.65, slam), 0.0, 0.10 * raise);
        }
        CombatAnimPoseKind::ShieldRaise => {
            let brace = smoothstep(0.0, 0.25, t);
            pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.12 * brace, 0.05 * brace);
            torso_euler = Vec3::new(-0.22 * brace, -0.28 * brace, 0.0);
            head_euler = Vec3::new(0.18 * brace, 0.24 * brace, 0.0);
            foot_l_target = Vec3::new(-HIP_HALF_WIDTH - 0.08, ANKLE_GROUND_Y + foot_l_off, -0.24);
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.08, ANKLE_GROUND_Y + foot_r_off, 0.24);

            l_uarm = Vec3::new(1.18 * brace + 0.35 * (1.0 - brace), 0.58 * brace, -0.18);
            l_farm = Vec3::new(1.38 * brace + 0.85 * (1.0 - brace), 0.22 * brace, 0.0);
            shield_local_rot = quat_euler(0.20 * brace, lerp(0.85, 0.34, brace), 0.0);

            r_uarm = Vec3::new(0.45, -0.45, 0.32);
            r_farm = Vec3::new(0.95, 0.0, 0.0);
            weapon_local_rot = quat_euler(-0.62, -0.25, 0.15);
        }
        CombatAnimPoseKind::Parry => {
            let sweep = if t < 0.35 {
                ease_out_cubic(t / 0.35)
            } else {
                1.0 - smoothstep(0.35, 1.0, t) * 0.65
            };
            pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.10, -0.08 * sweep);
            torso_euler = Vec3::new(-0.16, 0.48 * sweep - 0.22, -0.08 * sweep);
            head_euler = Vec3::new(0.12, -0.35 * sweep, 0.0);
            foot_l_target = Vec3::new(-HIP_HALF_WIDTH - 0.10, ANKLE_GROUND_Y + foot_l_off, -0.26);
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.10, ANKLE_GROUND_Y + foot_r_off, 0.22);

            // Outward deflect sweep with left arm + shield.
            l_uarm = Vec3::new(1.35, lerp(0.65, -0.95, sweep), lerp(-0.15, -0.65, sweep));
            l_farm = Vec3::new(lerp(1.25, 0.42, sweep), -0.35 * sweep, 0.0);
            shield_local_rot = quat_euler(0.10, lerp(0.10, 0.80, sweep), 0.40 * sweep);

            r_uarm = Vec3::new(0.18, -0.55, 0.42);
            r_farm = Vec3::new(0.75, 0.0, 0.0);
        }
        CombatAnimPoseKind::GuardCounter => {
            let (coil, drive) = if t < 0.35 {
                (ease_out_cubic(t / 0.35), 0.0)
            } else if t < 0.65 {
                (1.0, ease_out_cubic((t - 0.35) / 0.30))
            } else {
                let rec = smoothstep(0.65, 1.0, t);
                (1.0 - rec * 0.5, 1.0 - rec * 0.3)
            };
            pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.16, -0.26 * drive);
            torso_euler = Vec3::new(-0.34 * drive - 0.10, -0.65 * coil + 1.35 * drive, 0.0);
            head_euler = Vec3::new(0.28 * drive, -torso_euler.y * 0.45, 0.0);

            foot_l_target = Vec3::new(
                -HIP_HALF_WIDTH - 0.10,
                ANKLE_GROUND_Y + foot_l_off,
                -0.38 - 0.08 * drive,
            );
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.12, ANKLE_GROUND_Y + foot_r_off, 0.28);

            l_uarm = Vec3::new(1.15 - 0.25 * drive, 0.52, -0.25);
            l_farm = Vec3::new(1.30, 0.15, 0.0);

            r_uarm = Vec3::new(
                lerp(0.65, 1.48, drive),
                lerp(-0.95, 0.72, drive),
                lerp(0.65, -0.35, drive),
            );
            r_farm = Vec3::new(lerp(0.85, 0.15, drive), 0.0, 0.0);
            weapon_local_rot = quat_euler(-1.05, 0.0, 0.25);
        }
        CombatAnimPoseKind::Riposte => {
            // Deep lunging skewer thrust forward.
            let (draw, thrust) = if t < 0.28 {
                (ease_out_cubic(t / 0.28), 0.0)
            } else if t < 0.58 {
                (1.0, ease_out_cubic((t - 0.28) / 0.30))
            } else {
                let rec = smoothstep(0.58, 1.0, t);
                (1.0 - rec * 0.55, 1.0 - rec * 0.45)
            };
            pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.22 * thrust - 0.05, -0.36 * thrust);
            torso_euler = Vec3::new(-0.44 * thrust - 0.10, -0.38 * draw + 0.72 * thrust, 0.0);
            head_euler = Vec3::new(0.36 * thrust, -torso_euler.y * 0.5, 0.0);

            foot_l_target = Vec3::new(
                -HIP_HALF_WIDTH - 0.08,
                ANKLE_GROUND_Y + foot_l_off,
                -0.46 * thrust - 0.16,
            );
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.08, ANKLE_GROUND_Y + foot_r_off, 0.34);

            l_uarm = Vec3::new(0.35 - 0.35 * thrust, 0.35, -0.45);
            l_farm = Vec3::new(0.95, 0.0, 0.0);

            r_uarm = Vec3::new(
                lerp(0.15, 1.56, thrust),
                lerp(-0.45, 0.15, thrust),
                0.20 * (1.0 - thrust),
            );
            r_farm = Vec3::new(lerp(1.15, 0.06, thrust), 0.0, 0.0);
            weapon_local_rot = quat_euler(lerp(-0.65, -1.52, thrust), 0.0, 0.0);
        }
        CombatAnimPoseKind::Staggered => {
            let sway = (t * PI * 3.0).sin() * (1.0 - t * 0.6);
            let droop = smoothstep(0.0, 0.2, t) * (1.0 - smoothstep(0.8, 1.0, t) * 0.4);
            pelvis_pos = Vec3::new(sway * 0.06, HIP_HEIGHT - 0.18 * droop, 0.10 * droop);
            torso_euler = Vec3::new(0.28 * droop + sway * 0.05, sway * 0.18, sway * 0.12);
            head_euler = Vec3::new(0.32 * droop, -sway * 0.22, 0.14);
            foot_l_target = Vec3::new(-HIP_HALF_WIDTH - 0.14, ANKLE_GROUND_Y + foot_l_off, -0.18);
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.14, ANKLE_GROUND_Y + foot_r_off, 0.18);

            l_uarm = Vec3::new(0.12, 0.15, -0.68 * droop - 0.15);
            l_farm = Vec3::new(0.45, 0.0, 0.0);
            r_uarm = Vec3::new(0.10, -0.15, 0.72 * droop + 0.15);
            r_farm = Vec3::new(0.42, 0.0, 0.0);
            weapon_local_rot = quat_euler(-0.25, 0.0, 0.35);
        }
        CombatAnimPoseKind::DelayedWindup => {
            // Iconic punishing delayed boss attack:
            // [0.00..0.72]: high overhead two-handed raise & tense micro-tremor hold.
            // [0.72..0.88]: explosive crashing downswing.
            // [0.88..1.00]: heavy follow-through slammed near the ground.
            if t < 0.72 {
                let raise = ease_out_cubic((t / 0.28).clamp(0.0, 1.0));
                let hold_alpha = smoothstep(0.25, 0.72, t);
                let tremor = (t * 68.0).sin() * 0.022 * hold_alpha;
                let tremor_r = (t * 91.0).cos() * 0.018 * hold_alpha;

                pelvis_pos = Vec3::new(tremor * 0.25, HIP_HEIGHT + 0.03 * raise, 0.08 * raise);
                torso_euler = Vec3::new(
                    lerp(-0.08, 0.42, raise) + tremor,
                    lerp(0.0, -0.34, raise) + tremor_r,
                    tremor * 0.6,
                );
                head_euler = Vec3::new(-0.28 * raise, 0.28 * raise, 0.0);

                foot_l_target =
                    Vec3::new(-HIP_HALF_WIDTH - 0.12, ANKLE_GROUND_Y + foot_l_off, -0.30);
                foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.12, ANKLE_GROUND_Y + foot_r_off, 0.26);

                let arm_raise = lerp(0.45, 2.95, raise) + tremor * 1.4;
                r_uarm = Vec3::new(arm_raise, -0.18 + tremor_r, 0.26 * raise);
                r_farm = Vec3::new(lerp(0.65, 0.32, raise), 0.0, 0.0);
                l_uarm = Vec3::new(arm_raise - 0.06, 0.26 + tremor_r, -0.24 * raise);
                l_farm = Vec3::new(lerp(0.85, 0.42, raise), 0.0, 0.0);
                // Counter-rotate local blade axis so tip towers skyward overhead.
                weapon_local_rot = quat_euler(lerp(-0.95, -2.95, raise) + tremor, 0.0, 0.06);
            } else {
                let slam = ease_in_cubic(((t - 0.72) / 0.16).clamp(0.0, 1.0));
                let settle = smoothstep(0.88, 1.0, t);
                let slam_hold = slam - settle * 0.12;

                pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.26 * slam_hold, -0.30 * slam_hold);
                torso_euler = Vec3::new(
                    lerp(0.42, -0.78, slam_hold),
                    lerp(-0.34, 0.42, slam_hold),
                    0.0,
                );
                head_euler = Vec3::new(lerp(-0.28, 0.52, slam_hold), 0.0, 0.0);

                foot_l_target = Vec3::new(
                    -HIP_HALF_WIDTH - 0.14,
                    ANKLE_GROUND_Y + foot_l_off,
                    -0.44 * slam_hold - 0.20,
                );
                foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.14, ANKLE_GROUND_Y + foot_r_off, 0.34);

                let arm_drop = lerp(2.95, 0.58, slam_hold);
                r_uarm = Vec3::new(arm_drop, 0.25 * slam_hold, 0.10);
                r_farm = Vec3::new(lerp(0.32, 0.14, slam_hold), 0.0, 0.0);
                l_uarm = Vec3::new(arm_drop - 0.05, -0.10 * slam_hold + 0.20, -0.14);
                l_farm = Vec3::new(lerp(0.42, 0.22, slam_hold), 0.0, 0.0);
                weapon_local_rot = quat_euler(lerp(-2.95, -1.75, slam_hold), 0.0, 0.0);
            }
        }
        CombatAnimPoseKind::Phase2Roar => {
            let surge = smoothstep(0.0, 0.25, t) * (1.0 - smoothstep(0.85, 1.0, t) * 0.25);
            let shake = (t * 48.0).sin() * 0.03 * surge;
            pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.12 * surge, 0.0);
            torso_euler = Vec3::new(0.48 * surge + shake, shake * 0.8, 0.0);
            head_euler = Vec3::new(0.55 * surge, shake, 0.0);
            foot_l_target = Vec3::new(-HIP_HALF_WIDTH - 0.16, ANKLE_GROUND_Y + foot_l_off, -0.14);
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.16, ANKLE_GROUND_Y + foot_r_off, 0.14);

            // Left arm flung wide outward, right arm thrusting weapon skyward.
            l_uarm = Vec3::new(0.45 * surge, -0.45 * surge, -1.35 * surge - 0.2);
            l_farm = Vec3::new(0.38, 0.0, 0.0);
            r_uarm = Vec3::new(2.75 * surge + 0.3, -0.25, 0.55 * surge);
            r_farm = Vec3::new(0.18, 0.0, 0.0);
            weapon_local_rot = quat_euler(lerp(-0.95, -2.95, surge), 0.0, 0.0);
        }
        CombatAnimPoseKind::Heal => {
            let lift = smoothstep(0.0, 0.25, t) * (1.0 - smoothstep(0.75, 1.0, t));
            pelvis_pos = Vec3::new(0.0, HIP_HEIGHT - 0.14 * lift, 0.0);
            torso_euler = Vec3::new(-0.18 * lift, 0.0, 0.0);
            head_euler = Vec3::new(0.28 * lift, 0.0, 0.0);
            foot_l_target = Vec3::new(-HIP_HALF_WIDTH - 0.05, ANKLE_GROUND_Y + foot_l_off, -0.12);
            foot_r_target = Vec3::new(HIP_HALF_WIDTH + 0.05, ANKLE_GROUND_Y + foot_r_off, 0.12);

            l_uarm = Vec3::new(0.42, 0.28, -0.25);
            l_farm = Vec3::new(1.05, 0.0, 0.0);
            r_uarm = Vec3::new(lerp(0.35, 1.45, lift), -0.42 * lift, 0.22);
            r_farm = Vec3::new(lerp(0.75, 1.85, lift), 0.30 * lift, 0.0);
            weapon_local_rot = quat_euler(-0.9, 0.0, 0.3);
        }
        CombatAnimPoseKind::KneelRest => {
            // Reverent kneeling pose with right knee grounded and left foot planted forward.
            let breath = phase.sin() * 0.012;
            pelvis_pos = Vec3::new(0.0, 0.49 + breath, 0.0);
            torso_euler = Vec3::new(-0.22 + breath * 1.2, 0.0, 0.0);
            head_euler = Vec3::new(-0.30 - breath, 0.0, 0.0);
            use_leg_ik = false;
            manual_l_thigh = Vec3::new(1.52, 0.0, -0.06);
            manual_l_shin = Vec3::new(-1.55, 0.0, 0.0);
            manual_r_thigh = Vec3::new(0.06, 0.0, 0.06);
            manual_r_shin = Vec3::new(-1.56, 0.0, 0.0);

            l_uarm = Vec3::new(0.68, 0.24, -0.18);
            l_farm = Vec3::new(1.08, 0.0, 0.0);
            r_uarm = Vec3::new(0.58, -0.22, 0.18);
            r_farm = Vec3::new(0.95, 0.0, 0.0);
            weapon_local_rot = quat_euler(-1.15, 0.0, 0.08);
            knee_pole_l = Vec3::new(-0.18, 0.50, -1.0);
            knee_pole_r = Vec3::new(0.18, 0.05, -1.0);
        }
        CombatAnimPoseKind::Dead => {
            let fall = smoothstep(0.0, 1.0, t.max(0.85));
            pelvis_pos = Vec3::new(0.0, lerp(HIP_HEIGHT, 0.14, fall), 0.0);
            root_pitch = -FRAC_PI_2 * fall;
            torso_euler = Vec3::new(0.06, 0.12, 0.08);
            head_euler = Vec3::new(-0.18, 0.35, 0.20);
            l_uarm = Vec3::new(0.15, 0.0, -0.95);
            l_farm = Vec3::new(0.35, 0.0, 0.0);
            r_uarm = Vec3::new(0.12, 0.0, 1.15);
            r_farm = Vec3::new(0.28, 0.0, 0.0);
            use_leg_ik = false;
            manual_l_thigh = Vec3::new(0.05, 0.0, -0.16);
            manual_l_shin = Vec3::new(-0.12, 0.0, 0.0);
            manual_r_thigh = Vec3::new(0.08, 0.0, 0.20);
            manual_r_shin = Vec3::new(-0.20, 0.0, 0.0);
            weapon_local_rot = quat_euler(-0.4, 0.0, 0.5);
        }
    }

    // Planted attacks and guards drive their twist from the hips instead of only the spine.
    if use_leg_ik && !matches!(kind, CombatAnimPoseKind::Walk | CombatAnimPoseKind::Sprint) {
        let hip_twist = torso_euler.y * 0.34;
        torso_euler.y -= hip_twist;
        pelvis_rot *= Quat::from_rotation_y(hip_twist);
    }

    // Build pelvis -> torso -> head chain.
    let root_pitch_quat = Quat::from_rotation_x(root_pitch);
    let pelvis_rot_world = root_pitch_quat * pelvis_rot;
    let pelvis_mat = Mat4::from_rotation_translation(pelvis_rot_world, pelvis_pos);

    let torso_origin = pelvis_pos + pelvis_rot_world * Vec3::new(0.0, PELVIS_TO_TORSO_Y, 0.0);
    let torso_rot = pelvis_rot_world * quat_euler(torso_euler.x, torso_euler.y, torso_euler.z);
    let torso_mat = Mat4::from_rotation_translation(torso_rot, torso_origin);

    let head_origin = torso_origin + torso_rot * Vec3::new(0.0, TORSO_TO_HEAD_Y, 0.0);
    let head_rot = torso_rot * quat_euler(head_euler.x, head_euler.y, head_euler.z);
    let head_mat = Mat4::from_rotation_translation(head_rot, head_origin);

    let cape_origin = torso_origin + torso_rot * CAPE_LOCAL_OFFSET;
    let cape_anchor = Mat4::from_rotation_translation(torso_rot, cape_origin);

    // Arms (proximal joint origins, local -Y runs down limb).
    let (left_upper_arm, left_forearm, left_hand_pos, left_forearm_rot) = build_arm_chain(
        torso_origin,
        torso_rot,
        Vec3::new(-SHOULDER_HALF_WIDTH, SHOULDER_Y, 0.0),
        l_uarm,
        l_farm,
    );
    let (right_upper_arm, right_forearm, right_hand_pos, right_forearm_rot) = build_arm_chain(
        torso_origin,
        torso_rot,
        Vec3::new(SHOULDER_HALF_WIDTH, SHOULDER_Y, 0.0),
        r_uarm,
        r_farm,
    );

    let weapon_socket =
        Mat4::from_rotation_translation(right_forearm_rot * weapon_local_rot, right_hand_pos);
    // The shield hangs upright on the outside of the forearm, whichever way the arm bends.
    let shield_rot = torso_rot * shield_local_rot;
    let shield_mount_pos = left_hand_pos
        + left_forearm_rot * Vec3::new(0.0, 0.12, 0.0)
        + shield_rot * Vec3::new(0.0, 0.0, -0.10);
    let shield_socket = Mat4::from_rotation_translation(shield_rot, shield_mount_pos);

    // Legs: use analytic two-bone IK for grounded stances, direct joint angles otherwise.
    let (left_thigh, left_shin, right_thigh, right_shin) = if use_leg_ik {
        let hip_l = pelvis_pos + pelvis_rot_world * Vec3::new(-HIP_HALF_WIDTH, 0.0, 0.0);
        let hip_r = pelvis_pos + pelvis_rot_world * Vec3::new(HIP_HALF_WIDTH, 0.0, 0.0);
        let (lt, ls) = build_leg_ik(hip_l, foot_l_target, knee_pole_l);
        let (rt, rs) = build_leg_ik(hip_r, foot_r_target, knee_pole_r);
        (lt, ls, rt, rs)
    } else {
        let (lt, ls) = build_leg_fk(
            pelvis_pos,
            pelvis_rot_world,
            Vec3::new(-HIP_HALF_WIDTH, 0.0, 0.0),
            manual_l_thigh,
            manual_l_shin,
        );
        let (rt, rs) = build_leg_fk(
            pelvis_pos,
            pelvis_rot_world,
            Vec3::new(HIP_HALF_WIDTH, 0.0, 0.0),
            manual_r_thigh,
            manual_r_shin,
        );
        (lt, ls, rt, rs)
    };

    HumanoidPose {
        pelvis: pelvis_mat,
        torso: torso_mat,
        head: head_mat,
        left_upper_arm,
        left_forearm,
        right_upper_arm,
        right_forearm,
        left_thigh,
        left_shin,
        right_thigh,
        right_shin,
        weapon_socket,
        shield_socket,
        cape_anchor,
        root_offset,
        root_pitch,
    }
}

/// Moves a limb to `from` and turns it by the smallest rotation that points it at `to`.
fn aim_limb(limb: &Mat4, from: Vec3, to: Vec3) -> Mat4 {
    let rotation = Quat::from_mat4(limb).normalize();
    let current = rotation * Vec3::NEG_Y;
    let wanted = unit_or_fallback(to - from, current);
    let turn = Quat::from_rotation_arc(current, wanted);
    Mat4::from_rotation_translation((turn * rotation).normalize(), from)
}

/// Fraction of the walk cycle each foot spends on the ground.
const WALK_STANCE: f32 = 0.60;
/// Fraction of the sprint cycle each foot spends on the ground.
const SPRINT_STANCE: f32 = 0.38;

/// Distance the walking foot lands ahead of the hips, in meters.
fn walk_stride(speed: f32) -> f32 {
    0.34 * (speed / 1.8).clamp(0.4, 1.0)
}

/// Distance the sprinting foot lands ahead of the hips, in meters.
fn sprint_stride(speed: f32) -> f32 {
    0.46 * (speed / 6.0).clamp(0.75, 1.1)
}

/// Returns the cycles per second at which `kind` moves its stance feet at ground `speed`.
///
/// Advancing `normalized_t` of [`evaluate_humanoid_pose`] at this rate keeps feet from
/// sliding. `speed` is in meters per second for an unscaled character; divide it by the
/// character scale otherwise. Returns zero for poses without a gait and for invalid speeds.
pub fn gait_cycles_per_second(kind: CombatAnimPoseKind, speed: f32) -> f32 {
    let speed = sanitize_range(speed, 0.0, 12.0, 0.0);
    match kind {
        CombatAnimPoseKind::Walk => speed * WALK_STANCE / (2.0 * walk_stride(speed)),
        CombatAnimPoseKind::Sprint => speed * SPRINT_STANCE / (2.0 * sprint_stride(speed)),
        _ => 0.0,
    }
}

/// Fore-aft position and lift of one foot over a gait cycle starting at heel strike.
///
/// During stance the foot moves back at constant speed, which matches level ground motion.
/// The swing continues with the same velocity at both ends, giving toe-off follow-through.
fn gait_foot(cycle: f32, stance: f32, stride: f32, lift: f32) -> (f32, f32) {
    let p = cycle.rem_euclid(1.0);
    if p < stance {
        return (lerp(-stride, stride, p / stance), 0.0);
    }
    let q = (p - stance) / (1.0 - stance);
    let tangent = 2.0 * stride * (1.0 - stance) / stance;
    let (q2, q3) = (q * q, q * q * q);
    let z = (2.0 * q3 - 3.0 * q2 + 1.0) * stride + (q3 - 2.0 * q2 + q) * tangent
        - (3.0 * q2 - 2.0 * q3) * stride
        + (q3 - q2) * tangent;
    (z, lift * (PI * q).sin().powi(2))
}

fn build_arm_chain(
    torso_origin: Vec3,
    torso_rot: Quat,
    shoulder_local: Vec3,
    upper_euler: Vec3,
    forearm_euler: Vec3,
) -> (Mat4, Mat4, Vec3, Quat) {
    let shoulder_pos = torso_origin + torso_rot * shoulder_local;
    let upper_rot = torso_rot * quat_euler(upper_euler.x, upper_euler.y, upper_euler.z);
    let upper_mat = Mat4::from_rotation_translation(upper_rot, shoulder_pos);

    let elbow_pos = shoulder_pos + upper_rot * Vec3::new(0.0, -UPPER_ARM_LEN, 0.0);
    let fore_rot = upper_rot * quat_euler(forearm_euler.x, forearm_euler.y, forearm_euler.z);
    let fore_mat = Mat4::from_rotation_translation(fore_rot, elbow_pos);

    let hand_pos = elbow_pos + fore_rot * Vec3::new(0.0, -FOREARM_LEN, 0.0);
    (upper_mat, fore_mat, hand_pos, fore_rot)
}

fn build_leg_ik(hip_pos: Vec3, foot_target: Vec3, pole_world: Vec3) -> (Mat4, Mat4) {
    let mid_guess = hip_pos + Vec3::new(0.0, -THIGH_LEN, 0.0);
    let end_guess = mid_guess + Vec3::new(0.0, -SHIN_LEN, 0.0);
    let ik = solve_two_bone_ik(hip_pos, mid_guess, end_guess, foot_target, pole_world);

    let thigh_dir = unit_or_fallback(ik.mid - ik.root, Vec3::NEG_Y);
    let shin_dir = unit_or_fallback(ik.end - ik.mid, Vec3::NEG_Y);

    let thigh_rot = rotation_from_neg_y(thigh_dir);
    let shin_rot = rotation_from_neg_y(shin_dir);

    (
        Mat4::from_rotation_translation(thigh_rot, ik.root),
        Mat4::from_rotation_translation(shin_rot, ik.mid),
    )
}

fn build_leg_fk(
    pelvis_pos: Vec3,
    pelvis_rot: Quat,
    hip_local: Vec3,
    thigh_euler: Vec3,
    shin_euler: Vec3,
) -> (Mat4, Mat4) {
    let hip_pos = pelvis_pos + pelvis_rot * hip_local;
    let thigh_rot = pelvis_rot * quat_euler(thigh_euler.x, thigh_euler.y, thigh_euler.z);
    let thigh_mat = Mat4::from_rotation_translation(thigh_rot, hip_pos);

    let knee_pos = hip_pos + thigh_rot * Vec3::new(0.0, -THIGH_LEN, 0.0);
    let shin_rot = thigh_rot * quat_euler(shin_euler.x, shin_euler.y, shin_euler.z);
    let shin_mat = Mat4::from_rotation_translation(shin_rot, knee_pos);

    (thigh_mat, shin_mat)
}

/// Turns a limb hanging along `-Y` toward `dir` while its local `+X` stays on the right.
///
/// Anchoring the sideways axis keeps the front of the limb continuous when it swings past
/// horizontal, which a forward hint cannot do.
fn rotation_from_neg_y(dir: Vec3) -> Quat {
    let up = -unit_or_fallback(dir, Vec3::NEG_Y);
    let right = unit_or_fallback(Vec3::X - up * up.x, Vec3::Z);
    let back = unit_or_fallback(right.cross(up), Vec3::Z);
    let mat = Mat4::from_cols(
        right.extend(0.0),
        up.extend(0.0),
        back.extend(0.0),
        pp_base::Vec4::W,
    );
    let q = Quat::from_mat4(&mat);
    if q.is_finite() && q.length_squared() > 1e-8 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

#[inline]
fn quat_euler(pitch_x: f32, yaw_y: f32, roll_z: f32) -> Quat {
    Quat::from_rotation_y(yaw_y) * Quat::from_rotation_x(pitch_x) * Quat::from_rotation_z(roll_z)
}

#[inline]
fn unit_or_fallback(v: Vec3, fallback: Vec3) -> Vec3 {
    let len_sq = v.length_squared();
    if len_sq > 1e-8 && len_sq.is_finite() {
        v / len_sq.sqrt()
    } else {
        fallback
    }
}

#[inline]
fn sanitize_unit(x: f32) -> f32 {
    if x.is_finite() {
        x.rem_euclid(1.000_001).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[inline]
fn sanitize_range(x: f32, min: f32, max: f32, fallback: f32) -> f32 {
    if x.is_finite() {
        x.clamp(min, max)
    } else {
        fallback
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let span = (edge1 - edge0).max(1e-6);
    let t = ((x - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

#[inline]
fn ease_in_cubic(t: f32) -> f32 {
    let s = t.clamp(0.0, 1.0);
    s * s * s
}

#[inline]
fn ease_in_out_cubic(t: f32) -> f32 {
    let s = t.clamp(0.0, 1.0);
    if s < 0.5 {
        4.0 * s * s * s
    } else {
        1.0 - (-2.0 * s + 2.0).powi(3) * 0.5
    }
}
