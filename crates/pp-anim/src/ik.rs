//! Analytic two-bone inverse kinematics, iterative length-preserving FABRIK,
//! yaw/pitch-clamped look-at aiming, and foot-placement offset solving.

use pp_base::{EngineError, EngineResult, Quat, Vec3};

const EPS: f32 = 1e-6;

/// Output of [`solve_two_bone_ik`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TwoBoneIkResult {
    /// Root joint position (preserved).
    pub root: Vec3,
    /// Solved middle joint (elbow/knee) position.
    pub mid: Vec3,
    /// Solved end effector position (reach-clamped if needed).
    pub end: Vec3,
    /// `true` if the target was beyond max reach or closer than min reach.
    pub clamped: bool,
}

/// Solves an analytic two-bone IK chain using the law of cosines.
///
/// The chain preserves exact upper (`|mid - root|`) and lower (`|end - mid|`)
/// segment lengths, clamps unreachable targets to `[|a - b|, a + b]`, and is
/// guaranteed NaN-free for degenerate or collinear inputs.
pub fn solve_two_bone_ik(
    root: Vec3,
    mid: Vec3,
    end: Vec3,
    target: Vec3,
    pole: Vec3,
) -> TwoBoneIkResult {
    if !root.is_finite()
        || !mid.is_finite()
        || !end.is_finite()
        || !target.is_finite()
        || !pole.is_finite()
    {
        return TwoBoneIkResult {
            root,
            mid,
            end,
            clamped: true,
        };
    }

    let len_upper = (mid - root).length();
    let len_lower = (end - mid).length();
    if len_upper <= EPS || len_lower <= EPS {
        return TwoBoneIkResult {
            root,
            mid,
            end,
            clamped: true,
        };
    }

    let max_reach = len_upper + len_lower;
    let min_reach = (len_upper - len_lower).abs();

    let to_target = target - root;
    let raw_dist = to_target.length();
    let dir = if raw_dist > EPS {
        to_target / raw_dist
    } else {
        fallback_direction(end - root, mid - root)
    };

    let clamped = raw_dist > max_reach + 1e-5 || raw_dist < min_reach - 1e-5;
    let dist = raw_dist.clamp(min_reach, max_reach);

    let bend_dir = orthogonal_bend_direction(dir, pole - root, mid - root);

    if dist <= EPS {
        // Only possible when len_upper == len_lower and target == root.
        return TwoBoneIkResult {
            root,
            mid: root + bend_dir * len_upper,
            end: root,
            clamped,
        };
    }

    let cos_alpha = ((len_upper * len_upper + dist * dist - len_lower * len_lower)
        / (2.0 * len_upper * dist))
        .clamp(-1.0, 1.0);
    let sin_alpha = (1.0 - cos_alpha * cos_alpha).max(0.0).sqrt();

    let new_mid = root + dir * (len_upper * cos_alpha) + bend_dir * (len_upper * sin_alpha);
    let new_end = root + dir * dist;

    TwoBoneIkResult {
        root,
        mid: new_mid,
        end: new_end,
        clamped,
    }
}

/// Iterative Forward And Backward Reaching Inverse Kinematics (FABRIK).
///
/// Preserves every segment length `|points[i + 1] - points[i]|` while keeping
/// `points[0]` anchored. Returns `true` if the end effector converged within
/// `tolerance` of `target`.
pub fn solve_fabrik(points: &mut [Vec3], target: Vec3, iterations: u32, tolerance: f32) -> bool {
    if points.len() < 2 || !target.is_finite() || !tolerance.is_finite() {
        return false;
    }
    if points.iter().any(|p| !p.is_finite()) {
        return false;
    }

    let last = points.len() - 1;
    let root = points[0];
    let tol = tolerance.max(0.0);

    let mut lengths = Vec::with_capacity(last);
    let mut total_len = 0.0_f32;
    for i in 0..last {
        let len = (points[i + 1] - points[i]).length();
        lengths.push(len);
        total_len += len;
    }

    let to_target = target - root;
    let dist_to_target = to_target.length();
    if dist_to_target >= total_len {
        let dir = if dist_to_target > EPS {
            to_target / dist_to_target
        } else {
            fallback_direction(points[last] - root, Vec3::Y)
        };
        for i in 0..last {
            points[i + 1] = points[i] + dir * lengths[i];
        }
        return (points[last] - target).length() <= tol;
    }

    bend_straight_chain(points, to_target);
    for _ in 0..iterations {
        if (points[last] - target).length() <= tol {
            return true;
        }

        // Backward pass: anchor end effector at target.
        points[last] = target;
        for i in (0..last).rev() {
            let delta = points[i] - points[i + 1];
            let dir = unit_or_fallback(delta, Vec3::NEG_Y);
            points[i] = points[i + 1] + dir * lengths[i];
        }

        // Forward pass: re-anchor root.
        points[0] = root;
        for i in 0..last {
            let delta = points[i + 1] - points[i];
            let dir = unit_or_fallback(delta, Vec3::Y);
            points[i + 1] = points[i] + dir * lengths[i];
        }
    }

    (points[last] - target).length() <= tol
}

/// Yaw/pitch-clamped smooth look-at aim constraint.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LookAtConstraint {
    /// Maximum absolute yaw angle in radians.
    pub max_yaw_rad: f32,
    /// Maximum absolute pitch angle in radians.
    pub max_pitch_rad: f32,
    /// Exponential smoothing rate (higher = snappier response).
    pub smoothing_speed: f32,
    current_yaw: f32,
    current_pitch: f32,
}

impl LookAtConstraint {
    /// Creates a validated look-at constraint starting at neutral aim `(0, 0)`.
    pub fn new(max_yaw_rad: f32, max_pitch_rad: f32, smoothing_speed: f32) -> EngineResult<Self> {
        if !max_yaw_rad.is_finite() || !(0.0..=std::f32::consts::PI).contains(&max_yaw_rad) {
            return Err(EngineError::InvalidArgument(format!(
                "max_yaw_rad must be in [0, PI], got {max_yaw_rad}"
            )));
        }
        if !max_pitch_rad.is_finite()
            || !(0.0..=std::f32::consts::FRAC_PI_2).contains(&max_pitch_rad)
        {
            return Err(EngineError::InvalidArgument(format!(
                "max_pitch_rad must be in [0, PI/2], got {max_pitch_rad}"
            )));
        }
        if !smoothing_speed.is_finite() || smoothing_speed < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "smoothing_speed must be finite and non-negative, got {smoothing_speed}"
            )));
        }
        Ok(Self {
            max_yaw_rad,
            max_pitch_rad,
            smoothing_speed,
            current_yaw: 0.0,
            current_pitch: 0.0,
        })
    }

    /// Returns the current smoothed yaw angle in radians.
    pub fn current_yaw(&self) -> f32 {
        self.current_yaw
    }

    /// Returns the current smoothed pitch angle in radians.
    pub fn current_pitch(&self) -> f32 {
        self.current_pitch
    }

    /// Resets smoothed aim angles back to neutral.
    pub fn reset(&mut self) {
        self.current_yaw = 0.0;
        self.current_pitch = 0.0;
    }

    /// Advances aim smoothing toward `target_dir` relative to `forward` (with `+Y` up)
    /// and returns the resulting aim rotation quaternion.
    pub fn update(&mut self, forward: Vec3, target_dir: Vec3, dt_sec: f32) -> Quat {
        let fwd = unit_or_fallback(forward, Vec3::NEG_Z);
        let right = unit_or_fallback(fwd.cross(Vec3::Y), Vec3::X);
        let up = unit_or_fallback(right.cross(fwd), Vec3::Y);

        let dir = if target_dir.is_finite() && target_dir.length_squared() > EPS * EPS {
            target_dir.normalize()
        } else {
            fwd
        };

        let x = dir.dot(right);
        let y = dir.dot(up);
        let z = dir.dot(fwd);
        let horiz = (x * x + z * z).sqrt();

        let target_yaw = x.atan2(z).clamp(-self.max_yaw_rad, self.max_yaw_rad);
        let target_pitch = y
            .atan2(horiz)
            .clamp(-self.max_pitch_rad, self.max_pitch_rad);

        if dt_sec.is_finite() && dt_sec > 0.0 {
            let alpha = (1.0 - (-self.smoothing_speed * dt_sec).exp()).clamp(0.0, 1.0);
            self.current_yaw += (target_yaw - self.current_yaw) * alpha;
            self.current_pitch += (target_pitch - self.current_pitch) * alpha;
        }

        Quat::from_axis_angle(up, -self.current_yaw)
            * Quat::from_axis_angle(right, self.current_pitch)
    }
}

/// Vertical offsets computed by [`FootPlacementSolver`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FootPlacementResult {
    /// Vertical pelvis adjustment (zero or negative to reach the lower foot).
    pub pelvis_offset_y: f32,
    /// Left foot vertical offset relative to the adjusted pelvis.
    pub left_foot_offset_y: f32,
    /// Right foot vertical offset relative to the adjusted pelvis.
    pub right_foot_offset_y: f32,
}

/// Computes pelvis drop and per-foot vertical offsets for uneven ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FootPlacementSolver {
    /// Maximum downward pelvis drop in meters.
    pub max_pelvis_drop: f32,
    /// Maximum vertical offset magnitude for each foot in meters.
    pub max_foot_offset: f32,
}

impl FootPlacementSolver {
    /// Creates a validated foot placement solver.
    pub fn new(max_pelvis_drop: f32, max_foot_offset: f32) -> EngineResult<Self> {
        if !max_pelvis_drop.is_finite() || max_pelvis_drop < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "max_pelvis_drop must be finite and non-negative, got {max_pelvis_drop}"
            )));
        }
        if !max_foot_offset.is_finite() || max_foot_offset < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "max_foot_offset must be finite and non-negative, got {max_foot_offset}"
            )));
        }
        Ok(Self {
            max_pelvis_drop,
            max_foot_offset,
        })
    }

    /// Computes pelvis and per-foot vertical offsets given sampled ground heights
    /// for the left foot, right foot, and nominal character base height.
    pub fn solve(
        &self,
        left_ground_y: f32,
        right_ground_y: f32,
        base_ground_y: f32,
    ) -> FootPlacementResult {
        if !left_ground_y.is_finite() || !right_ground_y.is_finite() || !base_ground_y.is_finite() {
            return FootPlacementResult {
                pelvis_offset_y: 0.0,
                left_foot_offset_y: 0.0,
                right_foot_offset_y: 0.0,
            };
        }

        let left_diff = left_ground_y - base_ground_y;
        let right_diff = right_ground_y - base_ground_y;

        let lowest = left_diff.min(right_diff).min(0.0);
        let pelvis_offset_y = lowest.max(-self.max_pelvis_drop);

        let left_foot_offset_y =
            (left_diff - pelvis_offset_y).clamp(-self.max_foot_offset, self.max_foot_offset);
        let right_foot_offset_y =
            (right_diff - pelvis_offset_y).clamp(-self.max_foot_offset, self.max_foot_offset);

        FootPlacementResult {
            pelvis_offset_y,
            left_foot_offset_y,
            right_foot_offset_y,
        }
    }
}

/// Nudges joints lying on the line to the target sideways.
///
/// FABRIK only moves joints along existing segments, so a straight chain aimed at a nearer
/// target would otherwise fold back on itself instead of bending.
fn bend_straight_chain(points: &mut [Vec3], to_target: Vec3) {
    let root = points[0];
    let axis = unit_or_fallback(to_target, Vec3::Y);
    let straight = points.iter().all(|p| {
        let offset = *p - root;
        (offset - axis * offset.dot(axis)).length_squared() <= 1e-4 * offset.length_squared()
    });
    if straight {
        let side = orthogonal_bend_direction(axis, Vec3::NEG_Z, Vec3::X);
        let last = points.len() - 1;
        for point in &mut points[1..last] {
            *point += side * ((*point - root).length() * 0.1);
        }
    }
}

fn unit_or_fallback(v: Vec3, fallback: Vec3) -> Vec3 {
    let len_sq = v.length_squared();
    if len_sq > EPS * EPS && len_sq.is_finite() {
        v / len_sq.sqrt()
    } else {
        fallback
    }
}

fn fallback_direction(primary: Vec3, secondary: Vec3) -> Vec3 {
    let len_sq = primary.length_squared();
    if len_sq > EPS * EPS && len_sq.is_finite() {
        return primary / len_sq.sqrt();
    }
    let len_sq = secondary.length_squared();
    if len_sq > EPS * EPS && len_sq.is_finite() {
        return secondary / len_sq.sqrt();
    }
    Vec3::X
}

fn orthogonal_bend_direction(dir: Vec3, pole_vec: Vec3, mid_vec: Vec3) -> Vec3 {
    let proj_pole = pole_vec - dir * pole_vec.dot(dir);
    if proj_pole.length_squared() > EPS * EPS {
        return proj_pole.normalize();
    }
    let proj_mid = mid_vec - dir * mid_vec.dot(dir);
    if proj_mid.length_squared() > EPS * EPS {
        return proj_mid.normalize();
    }
    let basis = if dir.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    dir.cross(basis).normalize()
}
