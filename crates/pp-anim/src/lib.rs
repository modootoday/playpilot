//! PlayPilot animation subsystem: state-machine animation graph with layered
//! crossfades and loop-crossing events, root-motion extraction and motor,
//! analytic/iterative inverse kinematics, and substepped Verlet spring bones.

#![forbid(unsafe_code)]

pub mod graph;
pub mod ik;
pub mod pose;
pub mod root_motion;
pub mod spring_bone;

pub use graph::{
    AnimClipDef, AnimCondition, AnimEvent, AnimGraph, AnimLayerSample, AnimStateDef, AnimTransition,
};
pub use ik::{
    FootPlacementResult, FootPlacementSolver, LookAtConstraint, TwoBoneIkResult, solve_fabrik,
    solve_two_bone_ik,
};
pub use pose::{CombatAnimPoseKind, HumanoidPose, evaluate_humanoid_pose};
pub use root_motion::{
    RootMotionCurve, RootMotionKey, RootMotionMotor, compute_foot_lock_factor,
    sample_root_motion_delta,
};
pub use spring_bone::{SpringBoneChain, SpringBoneConfig, SpringBoneManager, SpringSphereCollider};
