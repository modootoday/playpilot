//! Transform gizmo modes, grid/angle/scale snapping, and bounded undo/redo history.

use std::collections::VecDeque;

use pp_base::{DQuat, DVec3, Vec3, WorldTransform};
use pp_ecs::EntityId;
use serde::{Deserialize, Serialize};

/// Default maximum number of transform commands retained by [`UndoRedoStack`].
pub const DEFAULT_HISTORY_CAPACITY: usize = 256;

/// Active manipulation mode for the viewport transform gizmo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GizmoMode {
    /// Translates the selected entity along world or local axes.
    #[default]
    Translate,
    /// Rotates the selected entity around world or local axes.
    Rotate,
    /// Scales the selected entity along local axes.
    Scale,
}

/// Snapping configuration applied to gizmo transform updates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GizmoSnap {
    /// Enables or disables snapping when [`Self::apply_snap`] is invoked.
    pub enabled: bool,
    /// Translation snap increment in meters.
    pub translate_step: f64,
    /// Rotation snap increment in degrees.
    pub rotate_deg_step: f64,
    /// Scale snap increment per axis.
    pub scale_step: f32,
}

impl GizmoSnap {
    /// Creates an enabled snapping configuration with the given increments.
    #[inline]
    pub const fn new(translate_step: f64, rotate_deg_step: f64, scale_step: f32) -> Self {
        Self {
            enabled: true,
            translate_step,
            rotate_deg_step,
            scale_step,
        }
    }

    /// Creates a snapping configuration with snapping disabled while preserving
    /// sensible default step sizes for when snapping is toggled on.
    #[inline]
    pub const fn disabled() -> Self {
        Self {
            enabled: false,
            translate_step: 0.25,
            rotate_deg_step: 15.0,
            scale_step: 0.1,
        }
    }

    /// Rounds `value` to the nearest multiple of `step`.
    ///
    /// Returns `value` unchanged when `step` is non-positive or when either
    /// input is non-finite.
    #[inline]
    pub fn snap_value(value: f64, step: f64) -> f64 {
        if !value.is_finite() || !step.is_finite() || step <= 0.0 {
            return value;
        }
        let snapped = (value / step).round() * step;
        if snapped == 0.0 { 0.0 } else { snapped }
    }

    /// Applies snapping for `mode` to `transform` if snapping is enabled.
    pub fn apply_snap(&self, mode: GizmoMode, transform: WorldTransform) -> WorldTransform {
        if !self.enabled {
            return transform;
        }
        match mode {
            GizmoMode::Translate => WorldTransform::new(
                DVec3::new(
                    Self::snap_value(transform.position.x, self.translate_step),
                    Self::snap_value(transform.position.y, self.translate_step),
                    Self::snap_value(transform.position.z, self.translate_step),
                ),
                transform.rotation,
                transform.scale,
            ),
            GizmoMode::Rotate => {
                let (rx_deg, ry_deg, rz_deg) = quat_to_euler_xyz_deg(transform.rotation);
                let snapped_rotation = euler_xyz_deg_to_quat(
                    Self::snap_value(rx_deg, self.rotate_deg_step),
                    Self::snap_value(ry_deg, self.rotate_deg_step),
                    Self::snap_value(rz_deg, self.rotate_deg_step),
                );
                WorldTransform::new(transform.position, snapped_rotation, transform.scale)
            }
            GizmoMode::Scale => {
                let step = f64::from(self.scale_step);
                WorldTransform::new(
                    transform.position,
                    transform.rotation,
                    Vec3::new(
                        Self::snap_value(f64::from(transform.scale.x), step) as f32,
                        Self::snap_value(f64::from(transform.scale.y), step) as f32,
                        Self::snap_value(f64::from(transform.scale.z), step) as f32,
                    ),
                )
            }
        }
    }
}

impl Default for GizmoSnap {
    #[inline]
    fn default() -> Self {
        Self::new(0.25, 15.0, 0.1)
    }
}

/// Converts a quaternion to intrinsic XYZ Euler angles in degrees.
fn quat_to_euler_xyz_deg(q: DQuat) -> (f64, f64, f64) {
    let len_sq = q.length_squared();
    let n = if len_sq > 0.0 && len_sq.is_finite() {
        q / len_sq.sqrt()
    } else {
        DQuat::IDENTITY
    };

    // Intrinsic XYZ rotation matrix elements expressed directly in quaternion components.
    let sin_y = (2.0 * (n.w * n.y + n.x * n.z)).clamp(-1.0, 1.0);
    let pitch_y = sin_y.asin();

    let (roll_x, yaw_z) = if sin_y.abs() >= 1.0 - 1e-12 {
        // At ±90° pitch, R_21 = sin(roll ± yaw) and R_11 = cos(roll ± yaw).
        let roll = (2.0 * (n.y * n.z + n.w * n.x)).atan2(1.0 - 2.0 * (n.x * n.x + n.z * n.z));
        (roll, 0.0)
    } else {
        let roll = (-2.0 * (n.y * n.z - n.w * n.x)).atan2(1.0 - 2.0 * (n.x * n.x + n.y * n.y));
        let yaw = (-2.0 * (n.x * n.y - n.w * n.z)).atan2(1.0 - 2.0 * (n.y * n.y + n.z * n.z));
        (roll, yaw)
    };

    (
        roll_x.to_degrees(),
        pitch_y.to_degrees(),
        yaw_z.to_degrees(),
    )
}

/// Builds a unit quaternion from intrinsic XYZ Euler angles in degrees.
fn euler_xyz_deg_to_quat(rx_deg: f64, ry_deg: f64, rz_deg: f64) -> DQuat {
    let qx = DQuat::from_rotation_x(rx_deg.to_radians());
    let qy = DQuat::from_rotation_y(ry_deg.to_radians());
    let qz = DQuat::from_rotation_z(rz_deg.to_radians());
    let q = qx * qy * qz;
    let len_sq = q.length_squared();
    if len_sq > 0.0 && len_sq.is_finite() {
        q / len_sq.sqrt()
    } else {
        DQuat::IDENTITY
    }
}

/// Reversible transform edit command targeting a single ECS entity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransformCommand {
    /// Target entity identifier.
    pub entity: EntityId,
    /// Local transform recorded before the edit.
    pub before: WorldTransform,
    /// Local transform applied by the edit.
    pub after: WorldTransform,
}

impl TransformCommand {
    /// Creates a new transform command capturing `before` and `after` states.
    #[inline]
    pub const fn new(entity: EntityId, before: WorldTransform, after: WorldTransform) -> Self {
        Self {
            entity,
            before,
            after,
        }
    }

    /// Returns a command with `before` and `after` swapped.
    #[inline]
    pub const fn inverted(self) -> Self {
        Self {
            entity: self.entity,
            before: self.after,
            after: self.before,
        }
    }
}

/// Bounded undo/redo stack for [`TransformCommand`] entries.
///
/// Pushing a new command clears the redo branch and evicts the oldest undo
/// entry when the stack is already at capacity.
#[derive(Debug, Clone)]
pub struct UndoRedoStack {
    undo_stack: VecDeque<TransformCommand>,
    redo_stack: Vec<TransformCommand>,
    capacity: usize,
}

impl UndoRedoStack {
    /// Creates an empty undo/redo stack holding at most `capacity` undo entries.
    pub fn new(capacity: usize) -> Self {
        Self {
            undo_stack: VecDeque::with_capacity(capacity.min(DEFAULT_HISTORY_CAPACITY)),
            redo_stack: Vec::new(),
            capacity,
        }
    }

    /// Records a new command, clears the redo branch, and evicts the oldest
    /// undo entry if at capacity.
    pub fn push(&mut self, command: TransformCommand) {
        self.redo_stack.clear();
        if self.capacity == 0 {
            return;
        }
        if self.undo_stack.len() == self.capacity {
            let _ = self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(command);
    }

    /// Moves the most recent undo command onto the redo stack and returns it.
    pub fn undo(&mut self) -> Option<TransformCommand> {
        let command = self.undo_stack.pop_back()?;
        self.redo_stack.push(command);
        Some(command)
    }

    /// Moves the most recent redo command back onto the undo stack and returns it.
    pub fn redo(&mut self) -> Option<TransformCommand> {
        let command = self.redo_stack.pop()?;
        if self.capacity > 0 {
            if self.undo_stack.len() == self.capacity {
                let _ = self.undo_stack.pop_front();
            }
            self.undo_stack.push_back(command);
        }
        Some(command)
    }

    /// Returns a reference to the next command that [`Self::undo`] would revert.
    #[inline]
    pub fn peek_undo(&self) -> Option<&TransformCommand> {
        self.undo_stack.back()
    }

    /// Returns a reference to the next command that [`Self::redo`] would reapply.
    #[inline]
    pub fn peek_redo(&self) -> Option<&TransformCommand> {
        self.redo_stack.last()
    }

    /// Returns `true` if at least one command can be undone.
    #[inline]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Returns `true` if at least one command can be redone.
    #[inline]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Returns the number of commands currently available to undo.
    #[inline]
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    /// Returns the number of commands currently available to redo.
    #[inline]
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Returns the maximum number of undo commands retained before eviction.
    #[inline]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Clears both undo and redo branches.
    #[inline]
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

impl Default for UndoRedoStack {
    #[inline]
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_CAPACITY)
    }
}
