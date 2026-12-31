//! Substepped Verlet spring-bone simulation for secondary motion (hair, capes,
//! tails, props) with stiffness, damping, gravity, wind, bend-angle clamping,
//! and sphere collider push-out.

use pp_base::{EngineError, EngineResult, Quat, Vec3};

const EPS: f32 = 1e-6;
const MAX_AUTO_SUBSTEPS: u32 = 32;
const MAX_DT_SEC: f32 = 0.1;
/// Root displacement in meters that is always treated as motion instead of a teleport.
const MAX_ROOT_STEP: f32 = 2.5;
/// Common period of every gust frequency, so wrapping the clock is seamless.
const GUST_PERIOD_SEC: f32 = 20.0;

/// Spherical obstacle collider used to push spring-bone nodes out of bodies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSphereCollider {
    /// Center of the sphere in world space.
    pub center: Vec3,
    /// Sphere radius in meters.
    pub radius: f32,
}

impl SpringSphereCollider {
    /// Creates a validated sphere collider.
    pub fn new(center: Vec3, radius: f32) -> EngineResult<Self> {
        if !center.is_finite() {
            return Err(EngineError::InvalidArgument(
                "sphere collider center must be finite".to_owned(),
            ));
        }
        if !radius.is_finite() || radius < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "sphere collider radius must be finite and non-negative, got {radius}"
            )));
        }
        Ok(Self { center, radius })
    }

    /// Pushes `point` out of this sphere if its distance from `center` is less
    /// than `self.radius + point_radius`.
    pub fn resolve(&self, point: Vec3, point_radius: f32) -> Vec3 {
        if !point.is_finite() {
            return self.center + Vec3::X * (self.radius + point_radius.max(0.0));
        }
        let min_dist = self.radius + point_radius.max(0.0);
        let delta = point - self.center;
        let dist_sq = delta.length_squared();
        if dist_sq >= min_dist * min_dist {
            return point;
        }
        let dir = if dist_sq > EPS * EPS {
            delta / dist_sq.sqrt()
        } else {
            Vec3::Y
        };
        self.center + dir * min_dist
    }
}

/// Physical parameters governing a [`SpringBoneChain`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringBoneConfig {
    /// Restoring stiffness pulling each node back toward its rest direction.
    pub stiffness: f32,
    /// Velocity damping loss in `[0.0, 1.0]` per integration substep by default.
    /// A chain with an explicit damping reference duration interprets this loss
    /// over that reference duration instead.
    pub damping: f32,
    /// Constant gravitational acceleration in world space.
    pub gravity: Vec3,
    /// External wind acceleration in world space.
    pub wind: Vec3,
    /// Maximum bend angle in radians away from each segment's rest direction.
    pub max_bend_angle_rad: f32,
    /// Collision radius of each simulated node.
    pub point_radius: f32,
    /// Minimum number of Verlet substeps per `update` call.
    pub substeps: u32,
}

impl Default for SpringBoneConfig {
    fn default() -> Self {
        Self {
            stiffness: 60.0,
            damping: 0.12,
            gravity: Vec3::new(0.0, -9.81, 0.0),
            wind: Vec3::ZERO,
            max_bend_angle_rad: std::f32::consts::FRAC_PI_2,
            point_radius: 0.02,
            substeps: 4,
        }
    }
}

/// Substepped Verlet spring-bone chain with anchored root and rest-pose memory.
#[derive(Debug, Clone)]
pub struct SpringBoneChain {
    positions: Vec<Vec3>,
    prev_positions: Vec<Vec3>,
    lengths: Vec<f32>,
    local_rest_offsets: Vec<Vec3>,
    local_rest_dirs: Vec<Vec3>,
    config: SpringBoneConfig,
    /// Root rotation of the previous update, interpolated toward the current one.
    last_rotation: Option<Quat>,
    /// Duration of the substep encoded by the current/previous position pair.
    last_sub_dt: Option<f32>,
    /// Optional reference duration for the configured damping loss.
    damping_reference_step: Option<f32>,
    /// Simulated time driving wind gusts, wrapped to stay precise.
    gust_time: f32,
}

impl SpringBoneChain {
    /// Builds a spring-bone chain from world/local rest-pose node positions.
    /// Requires at least two finite nodes with strictly positive segment lengths.
    pub fn new(rest_positions: Vec<Vec3>, config: SpringBoneConfig) -> EngineResult<Self> {
        if rest_positions.len() < 2 {
            return Err(EngineError::InvalidArgument(
                "spring bone chain requires at least 2 positions".to_owned(),
            ));
        }
        if rest_positions.iter().any(|p| !p.is_finite()) {
            return Err(EngineError::InvalidArgument(
                "spring bone rest positions must be finite".to_owned(),
            ));
        }
        let origin = rest_positions[0];
        let mut lengths = Vec::with_capacity(rest_positions.len() - 1);
        let mut local_rest_dirs = Vec::with_capacity(rest_positions.len() - 1);
        for window in rest_positions.windows(2) {
            let delta = window[1] - window[0];
            let len = delta.length();
            if len <= EPS {
                return Err(EngineError::InvalidArgument(
                    "spring bone segment length must be positive".to_owned(),
                ));
            }
            lengths.push(len);
            local_rest_dirs.push(delta / len);
        }
        let local_rest_offsets = rest_positions.iter().map(|p| *p - origin).collect();

        Ok(Self {
            prev_positions: rest_positions.clone(),
            positions: rest_positions,
            lengths,
            local_rest_offsets,
            local_rest_dirs,
            config,
            last_rotation: None,
            last_sub_dt: None,
            damping_reference_step: None,
            gust_time: 0.0,
        })
    }

    /// Returns the current simulated world-space node positions.
    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }

    /// Returns a reference to the chain's physics configuration.
    pub fn config(&self) -> &SpringBoneConfig {
        &self.config
    }

    /// Returns a mutable reference to the chain's physics configuration.
    pub fn config_mut(&mut self) -> &mut SpringBoneConfig {
        &mut self.config
    }

    /// Returns the optional reference duration used to interpret the damping loss.
    pub fn damping_reference_step(&self) -> Option<f32> {
        self.damping_reference_step
    }

    /// Selects elapsed-time damping using a finite, positive reference duration.
    ///
    /// With `Some(reference)`, a substep of duration `h` retains
    /// `(1 - damping)^(h / reference)` of the predictor velocity. The retained
    /// base is the same f32 factor as the default per-substep mode; the exact
    /// reference-duration path evaluates the original factor without exponentiation.
    /// `None` selects the default per-substep damping interpretation. Changing
    /// this setting does not change existing motion history. Reset clears motion
    /// history but retains the selected damping interpretation. Invalid reference
    /// durations are rejected without changing configuration or simulation state.
    pub fn set_damping_reference_step(&mut self, reference: Option<f32>) -> EngineResult<()> {
        if reference.is_some_and(|value| !value.is_finite() || value <= 0.0) {
            return Err(EngineError::InvalidArgument(
                "spring damping reference duration must be finite and positive".to_owned(),
            ));
        }
        self.damping_reference_step = reference;
        Ok(())
    }

    /// Immediately resets all nodes to the transformed rest pose and zeroes velocity.
    pub fn reset(&mut self, root_position: Vec3, root_rotation: Quat) {
        let rot = safe_normalize_quat(root_rotation);
        let root = if root_position.is_finite() {
            root_position
        } else {
            self.positions[0]
        };
        for (idx, offset) in self.local_rest_offsets.iter().enumerate() {
            let pos = root + rot * *offset;
            self.positions[idx] = pos;
            self.prev_positions[idx] = pos;
        }
        self.last_rotation = Some(rot);
        self.last_sub_dt = None;
    }

    /// Carries the whole chain along when the root jumps further than motion could explain.
    fn follow_teleport(&mut self, root_position: Vec3) {
        let jump = root_position - self.positions[0];
        let reach: f32 = self.lengths.iter().sum();
        if jump.length() > (reach * 2.0).max(MAX_ROOT_STEP) {
            for position in self.positions.iter_mut().chain(&mut self.prev_positions) {
                *position += jump;
            }
        }
    }

    /// Advances the chain simulation by `dt_sec` using substepped Verlet integration.
    ///
    /// The root moves continuously across substeps, so fast characters drag the chain smoothly.
    /// Configured wind arrives in gusts that travel from the root to the tip.
    /// Predictor history is transported across representable substep durations;
    /// force integration remains timestep-dependent, and default damping remains
    /// per-substep unless a reference duration is explicitly selected.
    /// An unrepresentable duration or ratio leaves the chain unchanged; reset
    /// clears the previous interval if necessary.
    pub fn update(
        &mut self,
        root_position: Vec3,
        root_rotation: Quat,
        dt_sec: f32,
        colliders: &[SpringSphereCollider],
    ) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 || !root_position.is_finite() {
            return;
        }

        let dt = dt_sec.min(MAX_DT_SEC);
        let rot = safe_normalize_quat(root_rotation);
        let base_substeps = self.config.substeps.max(1);
        let needed_for_dt = (dt / 0.008).ceil().clamp(1.0, MAX_AUTO_SUBSTEPS as f32) as u32;
        let substeps = base_substeps.max(needed_for_dt).min(MAX_AUTO_SUBSTEPS);
        let sub_dt = dt / substeps as f32;
        // The position difference carries the preceding substep predictor
        // displacement, not velocity in meters per second. Preserve its rate when
        // the interval changes, including changes to automatic/configured substeps.
        // Reject an unrepresentable interval or duration ratio before mutating history.
        if !sub_dt.is_finite() || sub_dt <= 0.0 {
            return;
        }
        let history_scale = match self.last_sub_dt {
            Some(previous) if previous != sub_dt => sub_dt / previous,
            _ => 1.0,
        };
        if !history_scale.is_finite() || history_scale <= 0.0 {
            return;
        }
        let sub_dt_sq = sub_dt * sub_dt;

        let defaults = SpringBoneConfig::default();
        let damping = if self.config.damping.is_finite() {
            self.config.damping.clamp(0.0, 1.0)
        } else {
            defaults.damping
        };
        let drag = 1.0 - damping;
        let drag = match self.damping_reference_step {
            Some(reference) if sub_dt != reference && drag > 0.0 && drag < 1.0 => {
                // f64 can represent the ratio of any positive finite f32 durations.
                // Underflow of the final retention to zero is valid attenuation.
                f64::from(drag).powf(f64::from(sub_dt) / f64::from(reference)) as f32
            }
            _ => drag,
        };
        let stiffness = if self.config.stiffness.is_finite() {
            self.config.stiffness.max(0.0)
        } else {
            defaults.stiffness
        };
        let gravity = safe_vec(self.config.gravity);
        let wind = safe_vec(self.config.wind);
        let flutter_dir = wind.cross(Vec3::Y);
        let max_angle = if self.config.max_bend_angle_rad.is_finite() {
            self.config
                .max_bend_angle_rad
                .clamp(0.0, std::f32::consts::PI)
        } else {
            defaults.max_bend_angle_rad
        };
        let max_cos = max_angle.cos();
        let point_radius = if self.config.point_radius.is_finite() {
            self.config.point_radius.max(0.0)
        } else {
            defaults.point_radius
        };

        self.follow_teleport(root_position);
        let start_position = self.positions[0];
        let start_rotation = self.last_rotation.replace(rot).unwrap_or(rot);

        for step in 1..=substeps {
            let progress = step as f32 / substeps as f32;
            let root = start_position.lerp(root_position, progress);
            let step_rotation = start_rotation.slerp(rot, progress);
            self.gust_time = (self.gust_time + sub_dt) % GUST_PERIOD_SEC;
            self.positions[0] = root;
            self.prev_positions[0] = root;

            for i in 1..self.positions.len() {
                let parent = self.positions[i - 1];
                let curr = self.positions[i];
                let prev = self.prev_positions[i];
                let seg_len = self.lengths[i - 1];
                let rest_dir =
                    (step_rotation * self.local_rest_dirs[i - 1]).normalize_or(Vec3::NEG_Y);
                let (gust, flutter) = gust_at(self.gust_time, i);
                let ext_acc = gravity + wind * gust + flutter_dir * flutter;

                let vel = if step == 1 && history_scale != 1.0 {
                    (curr - prev) * history_scale * drag
                } else {
                    (curr - prev) * drag
                };
                let rest_target = parent + rest_dir * seg_len;
                let spring_acc = (rest_target - curr) * stiffness;

                let raw_next = curr + vel + (spring_acc + ext_acc) * sub_dt_sq;
                let raw_finite = raw_next.is_finite();

                // Enforce maximum bend angle around the segment rest direction.
                let mut dir = if raw_finite {
                    (raw_next - parent).normalize_or(rest_dir)
                } else {
                    rest_dir
                };
                dir = clamp_direction_cone(dir, rest_dir, max_angle, max_cos);
                let mut next = parent + dir * seg_len;

                // Push node outside all sphere colliders (collision wins over exact length).
                for collider in colliders {
                    next = collider.resolve(next, point_radius);
                }

                // Shift prev by the rigid constraint correction so clamping and
                // collisions never inject artificial slingshot velocity.
                let corrected_prev = if raw_finite {
                    let candidate = curr + (next - raw_next);
                    if candidate.is_finite() {
                        candidate
                    } else {
                        next
                    }
                } else {
                    next
                };
                self.prev_positions[i] = corrected_prev;
                self.positions[i] = next;
            }
            self.last_sub_dt = Some(sub_dt);
        }
    }
}

/// Collection of spring-bone chains sharing a common set of sphere colliders.
#[derive(Debug, Clone, Default)]
pub struct SpringBoneManager {
    chains: Vec<SpringBoneChain>,
    colliders: Vec<SpringSphereCollider>,
}

impl SpringBoneManager {
    /// Creates an empty spring-bone manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a spring-bone chain and returns its index.
    pub fn add_chain(&mut self, chain: SpringBoneChain) -> usize {
        let index = self.chains.len();
        self.chains.push(chain);
        index
    }

    /// Returns a reference to a registered chain.
    pub fn get(&self, index: usize) -> Option<&SpringBoneChain> {
        self.chains.get(index)
    }

    /// Returns a mutable reference to a registered chain.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut SpringBoneChain> {
        self.chains.get_mut(index)
    }

    /// Returns the number of registered chains.
    pub fn len(&self) -> usize {
        self.chains.len()
    }

    /// Returns `true` if no chains are registered.
    pub fn is_empty(&self) -> bool {
        self.chains.is_empty()
    }

    /// Adds a shared sphere collider.
    pub fn add_collider(&mut self, collider: SpringSphereCollider) {
        self.colliders.push(collider);
    }

    /// Removes all shared sphere colliders.
    pub fn clear_colliders(&mut self) {
        self.colliders.clear();
    }

    /// Returns the shared sphere colliders.
    pub fn colliders(&self) -> &[SpringSphereCollider] {
        &self.colliders
    }

    /// Advances every registered chain against the shared collider set.
    pub fn update_all(&mut self, root_position: Vec3, root_rotation: Quat, dt_sec: f32) {
        for chain in &mut self.chains {
            chain.update(root_position, root_rotation, dt_sec, &self.colliders);
        }
    }

    /// Resets every registered chain to its rest pose.
    pub fn reset_all(&mut self, root_position: Vec3, root_rotation: Quat) {
        for chain in &mut self.chains {
            chain.reset(root_position, root_rotation);
        }
    }
}

/// Wind strength multiplier and sideways flutter for a node, delayed toward the chain tip.
fn gust_at(time: f32, node: usize) -> (f32, f32) {
    let phase = std::f32::consts::TAU / GUST_PERIOD_SEC * time;
    let lag = node as f32 * 0.7;
    let gust = 1.0 + 0.28 * (phase * 7.0 - lag).sin() + 0.17 * (phase * 17.0 - lag * 1.6).sin();
    let flutter = 0.22 * (phase * 26.0 - lag * 1.3).sin() + 0.12 * (phase * 41.0 - lag * 2.1).sin();
    (gust, flutter)
}

fn clamp_direction_cone(dir: Vec3, rest_dir: Vec3, max_angle: f32, max_cos: f32) -> Vec3 {
    let dot = dir.dot(rest_dir).clamp(-1.0, 1.0);
    if dot >= max_cos {
        return dir;
    }
    if max_angle <= EPS {
        return rest_dir;
    }
    let tangent = dir - rest_dir * dot;
    let t_dir = if tangent.length_squared() > EPS * EPS {
        tangent.normalize()
    } else {
        let basis = if rest_dir.y.abs() < 0.9 {
            Vec3::Y
        } else {
            Vec3::X
        };
        rest_dir.cross(basis).normalize()
    };
    rest_dir * max_cos + t_dir * max_angle.sin()
}

fn safe_normalize_quat(q: Quat) -> Quat {
    let len_sq = q.length_squared();
    if len_sq > EPS * EPS && len_sq.is_finite() {
        q / len_sq.sqrt()
    } else {
        Quat::IDENTITY
    }
}

fn safe_vec(v: Vec3) -> Vec3 {
    if v.is_finite() { v } else { Vec3::ZERO }
}

#[cfg(test)]
mod history_tests {
    use super::*;

    fn encoded_velocity(chain: &SpringBoneChain, h: f32) -> Vec3 {
        (chain.positions[1] - chain.prev_positions[1]) / h
    }

    fn seeded_chain(h: f32) -> EngineResult<SpringBoneChain> {
        let config = SpringBoneConfig {
            stiffness: 0.0,
            damping: 0.0,
            gravity: Vec3::X * (3.0 / h),
            wind: Vec3::ZERO,
            substeps: 1,
            ..SpringBoneConfig::default()
        };
        let mut chain = SpringBoneChain::new(vec![Vec3::ZERO, Vec3::NEG_Y], config)?;
        chain.update(Vec3::ZERO, Quat::IDENTITY, h, &[]);
        chain.config_mut().gravity = Vec3::ZERO;
        Ok(chain)
    }

    #[test]
    fn force_free_history_transports_velocity_between_substep_durations() -> EngineResult<()> {
        let h = 1.0 / 240.0;
        let mut worst_error = 0.0_f32;
        for (label, schedule) in [
            ("equal", [h, h, h, h]),
            ("half", [h * 0.5; 4]),
            ("longer", [h * 1.5; 4]),
            ("alternating", [h * 0.5, h, h * 1.5, h]),
        ] {
            let mut chain = seeded_chain(h)?;
            let before = encoded_velocity(&chain, h);
            assert!((before - Vec3::X * 3.0).length() < 0.001);
            for (i, step) in schedule.into_iter().enumerate() {
                chain.update(Vec3::ZERO, Quat::IDENTITY, step, &[]);
                let after = encoded_velocity(&chain, step);
                // The existing constraint correction intentionally preserves the raw
                // predictor displacement, not the final geometric arc displacement.
                let error = (after - before).length();
                worst_error = worst_error.max(error);
                println!(
                    "history {label} step={i} h={step:.9} before={before:?} after={after:?} error={error:.9}"
                );
                assert!((chain.positions[1].length() - 1.0).abs() < 1e-5);
            }
        }
        assert!(worst_error < 0.001, "encoded velocity error {worst_error}");
        Ok(())
    }

    #[test]
    fn fixed_step_history_reference_trace() -> EngineResult<()> {
        let mut chain = SpringBoneChain::new(
            vec![Vec3::ZERO, Vec3::NEG_Y * 0.2, Vec3::NEG_Y * 0.4],
            SpringBoneConfig {
                stiffness: 9.0,
                damping: 0.012,
                wind: Vec3::new(0.2, 0.0, 1.0),
                ..SpringBoneConfig::default()
            },
        )?;
        let mut reference = chain.clone();
        let mut hash = 0xcbf29ce484222325_u64;
        for frame in 0..120 {
            let root = Vec3::new(frame as f32 * 0.025, 0.0, 0.0);
            let turn = Quat::from_rotation_y(frame as f32 * 0.003);
            let sphere = SpringSphereCollider::new(root + Vec3::NEG_Y * 0.2, 0.12)?;
            chain.update(root, turn, 1.0 / 60.0, &[sphere]);
            // With equal intervals the old displacement expression must remain
            // bit-identical, including constraints, gusts and collision correction.
            reference.last_sub_dt = None;
            reference.update(root, turn, 1.0 / 60.0, &[sphere]);
            for (actual, expected) in chain
                .positions
                .iter()
                .chain(&chain.prev_positions)
                .zip(reference.positions.iter().chain(&reference.prev_positions))
            {
                assert_eq!(
                    actual.to_array().map(f32::to_bits),
                    expected.to_array().map(f32::to_bits)
                );
            }
            for position in chain.positions.iter().chain(&chain.prev_positions) {
                assert!(position.is_finite());
                for lane in position.to_array() {
                    hash = (hash ^ u64::from(lane.to_bits())).wrapping_mul(0x100000001b3);
                }
            }
        }
        println!("fixed step trace hash={hash:#018x}");
        Ok(())
    }

    #[test]
    fn configured_and_automatic_substeps_transport_once() -> EngineResult<()> {
        let h = 1.0 / 240.0;
        let mut chain = seeded_chain(h)?;
        // Same frame duration but different configured counts; automatic steps
        // then override the minimum, including the existing dt and count caps.
        for (frame_dt, count, expected_h) in [
            (h, 2, h / 2.0),
            (h, 4, h / 4.0),
            (1.0 / 30.0, 1, (1.0 / 30.0) / 5.0),
            (1.0 / 60.0, 4, h),
            (0.2, 64, 0.1 / 32.0),
            (1.0 / 120.0, 4, h / 2.0),
        ] {
            chain.config_mut().substeps = count;
            chain.update(Vec3::ZERO, Quat::IDENTITY, frame_dt, &[]);
            assert_eq!(chain.last_sub_dt, Some(expected_h));
            let v = encoded_velocity(&chain, expected_h);
            println!("substep frame={frame_dt} requested={count} h={expected_h} encoded={v:?}");
            assert!((v - Vec3::X * 3.0).length() < 0.001);
            assert!((chain.positions[1].length() - 1.0).abs() < 1e-5);
        }
        Ok(())
    }

    #[test]
    fn history_clone_invalid_reset_and_translation() -> EngineResult<()> {
        let h = 1.0 / 240.0;
        let mut chain = seeded_chain(h)?;
        let before = chain.clone();
        for (root, dt) in [
            (Vec3::X, 0.0),
            (Vec3::X, -h),
            (Vec3::X, f32::NAN),
            (Vec3::X, f32::INFINITY),
            (Vec3::splat(f32::NAN), h),
        ] {
            chain.update(root, Quat::from_rotation_y(0.4), dt, &[]);
            assert_eq!(chain.positions, before.positions);
            assert_eq!(chain.prev_positions, before.prev_positions);
            assert_eq!(chain.last_rotation, before.last_rotation);
            assert_eq!(chain.last_sub_dt, before.last_sub_dt);
            assert_eq!(chain.gust_time, before.gust_time);
        }
        chain.config_mut().substeps = 32;
        chain.update(Vec3::X, Quat::IDENTITY, f32::from_bits(1), &[]);
        assert_eq!(chain.positions, before.positions);
        assert_eq!(chain.prev_positions, before.prev_positions);
        assert_eq!(chain.last_sub_dt, before.last_sub_dt);
        assert_eq!(chain.gust_time, before.gust_time);
        chain.config_mut().substeps = 1;
        let mut cloned = chain.clone();
        chain.update(Vec3::ZERO, Quat::IDENTITY, h / 2.0, &[]);
        cloned.update(Vec3::ZERO, Quat::IDENTITY, h / 2.0, &[]);
        assert_eq!(chain.positions, cloned.positions);
        assert_eq!(chain.prev_positions, cloned.prev_positions);
        let jump = Vec3::new(4.0, 0.0, -5.0);
        chain.update(jump, Quat::IDENTITY, h, &[]);
        assert_eq!(chain.positions[0], jump);
        assert!((encoded_velocity(&chain, h) - Vec3::X * 3.0).length() < 0.001);
        chain.reset(jump, Quat::IDENTITY);
        assert_eq!(chain.last_sub_dt, None);
        assert_eq!(chain.positions, chain.prev_positions);
        chain.update(jump, Quat::IDENTITY, h / 4.0, &[]);
        assert_eq!(chain.positions, chain.prev_positions);

        // A representable tiny duration may make the next ratio overflow.
        let mut tiny = seeded_chain(h)?;
        tiny.reset(Vec3::ZERO, Quat::IDENTITY);
        tiny.update(Vec3::ZERO, Quat::IDENTITY, f32::from_bits(1), &[]);
        let snapshot = tiny.clone();
        tiny.update(Vec3::X * 10.0, Quat::IDENTITY, h, &[]);
        assert_eq!(tiny.positions, snapshot.positions);
        assert_eq!(tiny.prev_positions, snapshot.prev_positions);
        assert_eq!(tiny.last_sub_dt, snapshot.last_sub_dt);
        assert_eq!(tiny.last_rotation, snapshot.last_rotation);
        assert_eq!(tiny.gust_time, snapshot.gust_time);
        Ok(())
    }

    #[test]
    fn reference_damping_matches_elapsed_time() -> EngineResult<()> {
        let h_ref = 1.0_f32 / 240.0;
        let loss = 0.012_f32;
        let expected = 3.0_f64 * f64::from(1.0 - loss).powf(0.5 / f64::from(h_ref));
        let mut max_error = 0.0_f64;
        for (label, schedule) in [
            ("30Hz", vec![1.0_f32 / 30.0; 15]),
            ("60Hz", vec![1.0_f32 / 60.0; 30]),
            ("120Hz", vec![1.0_f32 / 120.0; 60]),
            (
                "alternating",
                [1.0_f32 / 120.0, 1.0 / 120.0, 1.0 / 60.0].repeat(15),
            ),
        ] {
            let mut chain = seeded_chain(h_ref)?;
            chain.config_mut().substeps = 4;
            chain.config_mut().damping = loss;
            chain.set_damping_reference_step(Some(h_ref))?;
            let mut per_step = chain.clone();
            per_step.set_damping_reference_step(None)?;
            let mut elapsed = 0.0_f64;
            let mut count = 0_u32;
            for frame_dt in schedule {
                let substeps = if frame_dt > 0.03 { 5 } else { 4 };
                chain.update(Vec3::ZERO, Quat::IDENTITY, frame_dt, &[]);
                per_step.update(Vec3::ZERO, Quat::IDENTITY, frame_dt, &[]);
                assert_eq!(chain.last_sub_dt, Some(frame_dt / substeps as f32));
                count += substeps;
                elapsed += f64::from(frame_dt);
            }
            assert!((elapsed - 0.5).abs() < 1e-6);
            let actual = encoded_velocity(&chain, chain.last_sub_dt.unwrap());
            let old = encoded_velocity(&per_step, per_step.last_sub_dt.unwrap());
            let old_expected = 3.0_f64 * f64::from(1.0 - loss).powi(count as i32);
            assert!((f64::from(old.x) - old_expected).abs() < 0.001);
            if label == "60Hz" {
                assert_eq!(chain.positions, per_step.positions);
                assert_eq!(chain.prev_positions, per_step.prev_positions);
            }
            println!("default per-step {label}: velocity={old:?} expected={old_expected:.9}");
            let error = (f64::from(actual.x) - expected).abs();
            max_error = max_error.max(error);
            println!(
                "damping {label}: elapsed={elapsed:.9} n={count} velocity={actual:?} expected={expected:.9} error={error:.9}"
            );
            assert!(actual.y.abs() < 0.001 && actual.z.abs() < 0.001);
        }
        assert!(max_error < 0.001, "elapsed damping error {max_error}");
        Ok(())
    }

    #[test]
    fn reference_damping_configuration_edges_and_fixed_step_parity() -> EngineResult<()> {
        let h = 1.0 / 240.0;
        let mut chain = seeded_chain(h)?;
        assert_eq!(chain.damping_reference_step(), None);
        let before = chain.clone();
        chain.set_damping_reference_step(Some(h))?;
        assert_eq!(chain.positions, before.positions);
        assert_eq!(chain.prev_positions, before.prev_positions);
        assert_eq!(chain.last_sub_dt, before.last_sub_dt);
        for invalid in [0.0, -0.0, -h, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(chain.set_damping_reference_step(Some(invalid)).is_err());
            assert_eq!(chain.damping_reference_step(), Some(h));
            assert_eq!(chain.positions, before.positions);
            assert_eq!(chain.prev_positions, before.prev_positions);
            assert_eq!(chain.last_sub_dt, before.last_sub_dt);
            assert_eq!(chain.gust_time, before.gust_time);
        }
        assert_eq!(chain.clone().damping_reference_step(), Some(h));
        chain.reset(Vec3::ZERO, Quat::IDENTITY);
        assert_eq!(chain.damping_reference_step(), Some(h));
        assert_eq!(chain.last_sub_dt, None);
        assert_eq!(chain.positions, chain.prev_positions);
        chain.set_damping_reference_step(None)?;
        assert_eq!(chain.damping_reference_step(), None);

        for (loss, expected_loss) in [
            (0.0, 0.0),
            (1.0, 1.0),
            (-0.2, 0.0),
            (1.2, 1.0),
            (f32::NAN, SpringBoneConfig::default().damping),
        ] {
            let mut chain = seeded_chain(h)?;
            chain.config_mut().damping = loss;
            chain.set_damping_reference_step(Some(h))?;
            chain.update(Vec3::ZERO, Quat::IDENTITY, h / 2.0, &[]);
            let actual = encoded_velocity(&chain, h / 2.0);
            let oracle = 3.0 * f64::from(1.0_f32 - expected_loss).sqrt();
            assert!((f64::from(actual.x) - oracle).abs() < 0.001 && actual.is_finite());
            if expected_loss == 1.0 {
                assert_eq!(chain.positions, chain.prev_positions);
            }
        }

        for (reference, expected) in [(f32::from_bits(1), 0.0), (f32::MAX, 3.0)] {
            let mut chain = seeded_chain(h)?;
            chain.config_mut().damping = 0.012;
            chain.set_damping_reference_step(Some(reference))?;
            chain.update(Vec3::ZERO, Quat::IDENTITY, h, &[]);
            assert!((encoded_velocity(&chain, h).x - expected).abs() < 0.001);
        }

        // Same actual fixed reference step with nonzero restoring force, gravity,
        // wind, root motion/rotation, and colliders. Compare all histories per frame.
        let mut per_step = SpringBoneChain::new(
            vec![Vec3::ZERO, Vec3::NEG_Y * 0.2, Vec3::NEG_Y * 0.4],
            SpringBoneConfig {
                stiffness: 9.0,
                damping: 0.012,
                wind: Vec3::new(0.2, 0.0, 1.0),
                ..SpringBoneConfig::default()
            },
        )?;
        let mut calibrated = per_step.clone();
        calibrated.set_damping_reference_step(Some(h))?;
        let mut hash = 0xcbf29ce484222325_u64;
        for frame in 0..120 {
            let root = Vec3::new(frame as f32 * 0.025, 0.0, 0.0);
            let turn = Quat::from_rotation_y(frame as f32 * 0.003);
            let sphere = SpringSphereCollider::new(root + Vec3::NEG_Y * 0.2, 0.12)?;
            per_step.update(root, turn, 1.0 / 60.0, &[sphere]);
            calibrated.update(root, turn, 1.0 / 60.0, &[sphere]);
            for (a, b) in per_step
                .positions
                .iter()
                .chain(&per_step.prev_positions)
                .zip(
                    calibrated
                        .positions
                        .iter()
                        .chain(&calibrated.prev_positions),
                )
            {
                assert_eq!(
                    a.to_array().map(f32::to_bits),
                    b.to_array().map(f32::to_bits)
                );
                for lane in b.to_array() {
                    hash = (hash ^ u64::from(lane.to_bits())).wrapping_mul(0x100000001b3);
                }
            }
        }
        println!("reference damping fixed trace hash={hash:#018x}");
        Ok(())
    }
}
