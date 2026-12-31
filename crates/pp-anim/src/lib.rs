//! PlayPilot animation subsystem: state-machine animation graph with layered
//! crossfades and loop-crossing events, root-motion extraction and motor,
//! analytic/iterative inverse kinematics, foot planting, inertialized pose blending,
//! clip playback, limb reach, and swinging joints for skeletons of any shape, and substepped
//! Verlet spring bones with gusting wind.

#![forbid(unsafe_code)]

pub mod blend;
mod cooked;
pub mod foot_lock;
pub mod graph;
pub mod ik;
pub mod pose;
pub mod rig;
mod rig_control;
mod rig_spring;
pub mod root_motion;
pub mod spring_bone;

pub use blend::{PoseInertializer, blend_poses};
pub use foot_lock::{FootGroundContact, FootLockConfig, FootLocker, RigFootSurface, RigLegs};
pub use graph::{
    AnimClipDef, AnimCondition, AnimEvent, AnimGraph, AnimLayerSample, AnimStateDef, AnimTransition,
};
pub use ik::{
    FootPlacementResult, FootPlacementSolver, LookAtConstraint, TwoBoneIkResult, solve_fabrik,
    solve_two_bone_ik,
};
pub use pose::{
    CombatAnimPoseKind, HUMANOID_JOINT_COUNT, HumanoidPose, evaluate_humanoid_pose,
    gait_cycles_per_second,
};
pub use rig::{
    JointPose, Rig, RigChannel, RigClip, RigJoint, RigJointMask, RigPlayback, RigSample,
    RigTransition, RiggedSkeletonPlayer,
};
pub use rig_spring::RigSpring;
pub use root_motion::{
    RootMotionCurve, RootMotionKey, RootMotionMotor, compute_foot_lock_factor,
    sample_root_motion_delta,
};
pub use spring_bone::{SpringBoneChain, SpringBoneConfig, SpringBoneManager, SpringSphereCollider};
