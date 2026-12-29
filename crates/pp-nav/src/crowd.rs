//! Multi-agent crowd steering with predictive velocity-obstacle avoidance,
//! separation, pairwise overlap resolution, and ramp/bridge elevation tracking.

use pp_base::{EngineError, EngineResult, Handle, SlotMap, Vec3};

use crate::abi::NavAgentParams;
use crate::path::NavBackend;

/// Generational handle referencing a live agent inside [`NavCrowd`].
pub type AgentHandle = Handle<NavAgent>;

/// Live navigation agent managed by [`NavCrowd`].
#[derive(Debug, Clone, PartialEq)]
pub struct NavAgent {
    /// Current 3D world-space position.
    pub position: Vec3,
    /// Current horizontal velocity in meters per second.
    pub velocity: Vec3,
    /// Active navigation goal, if one is assigned.
    pub target: Option<Vec3>,
    /// Last resolved polygon index on the navigation backend.
    pub current_poly: Option<u32>,
    /// Smoothed 3D waypoint path toward `target`.
    pub path: Vec<Vec3>,
    /// Index of the next waypoint in `path`.
    pub next_waypoint: usize,
    /// Agent physical and steering parameters.
    pub params: NavAgentParams,
    /// Whether the agent has reached its current target.
    pub arrived: bool,
}

impl NavAgent {
    /// Returns `true` if the agent has an active target it has not yet reached.
    #[inline]
    pub fn is_moving(&self) -> bool {
        self.target.is_some() && !self.arrived
    }

    /// Returns the remaining unvisited waypoints along the current path.
    #[inline]
    pub fn remaining_waypoints(&self) -> &[Vec3] {
        self.path.get(self.next_waypoint..).unwrap_or(&[])
    }
}

/// Multi-agent navigation crowd controller decoupled behind [`NavBackend`].
#[derive(Default)]
pub struct NavCrowd {
    agents: SlotMap<NavAgent>,
}

impl NavCrowd {
    /// Creates an empty navigation crowd.
    #[inline]
    pub const fn new() -> Self {
        Self {
            agents: SlotMap::new(),
        }
    }

    /// Registers a new agent at `position` with validated `params`.
    pub fn add_agent(
        &mut self,
        position: Vec3,
        params: NavAgentParams,
    ) -> EngineResult<AgentHandle> {
        if !position.is_finite() {
            return Err(EngineError::InvalidArgument(
                "agent position must be finite".to_owned(),
            ));
        }
        validate_agent_params(&params)?;
        self.agents.insert(NavAgent {
            position,
            velocity: Vec3::ZERO,
            target: None,
            current_poly: None,
            path: Vec::new(),
            next_waypoint: 0,
            params,
            arrived: false,
        })
    }

    /// Removes an agent from the crowd, invalidating its handle.
    #[inline]
    pub fn remove_agent(&mut self, handle: AgentHandle) -> Option<NavAgent> {
        self.agents.remove(handle)
    }

    /// Returns a shared reference to the live agent referenced by `handle`.
    #[inline]
    pub fn get_agent(&self, handle: AgentHandle) -> Option<&NavAgent> {
        self.agents.get(handle)
    }

    /// Returns the number of live agents in this crowd.
    #[inline]
    pub const fn len(&self) -> usize {
        self.agents.len()
    }

    /// Returns `true` if there are no live agents.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    /// Iterates over all live `(AgentHandle, &NavAgent)` pairs in slot order.
    pub fn iter(&self) -> impl Iterator<Item = (AgentHandle, &NavAgent)> {
        self.agents.iter()
    }

    /// Plans a smooth 3D path from the agent's current position to `target`
    /// using `nav` and assigns it as the active destination.
    pub fn set_target(
        &mut self,
        handle: AgentHandle,
        target: Vec3,
        nav: &dyn NavBackend,
    ) -> EngineResult<()> {
        if !target.is_finite() {
            return Err(EngineError::InvalidArgument(
                "target position must be finite".to_owned(),
            ));
        }
        let start_pos = self
            .agents
            .get(handle)
            .ok_or_else(|| EngineError::NotFound("agent handle is invalid".to_owned()))?
            .position;

        let path = nav.find_path(start_pos, target)?;
        let current_poly = nav
            .find_nearest_poly(start_pos, f32::INFINITY)
            .map(|(p, _)| p);

        let agent = self
            .agents
            .get_mut(handle)
            .ok_or_else(|| EngineError::NotFound("agent handle is invalid".to_owned()))?;

        let mut next_waypoint = 0;
        if path.len() > 1 && dist_xz(agent.position, path[0]) <= 0.1 {
            next_waypoint = 1;
        }
        let arrived = path.is_empty()
            || (next_waypoint + 1 >= path.len()
                && path
                    .last()
                    .is_some_and(|goal| is_at_goal(agent.position, *goal, &agent.params)));

        agent.target = Some(target);
        agent.current_poly = current_poly;
        agent.path = path;
        agent.next_waypoint = next_waypoint;
        agent.arrived = arrived;
        if arrived {
            agent.velocity = Vec3::ZERO;
        }
        Ok(())
    }

    /// Clears any active target and stops the specified agent.
    pub fn clear_target(&mut self, handle: AgentHandle) -> EngineResult<()> {
        let agent = self
            .agents
            .get_mut(handle)
            .ok_or_else(|| EngineError::NotFound("agent handle is invalid".to_owned()))?;
        agent.target = None;
        agent.path.clear();
        agent.next_waypoint = 0;
        agent.velocity = Vec3::ZERO;
        agent.arrived = false;
        Ok(())
    }

    /// Advances all agents by `dt` seconds with velocity-obstacle avoidance,
    /// separation, pairwise overlap resolution, and navmesh surface projection.
    pub fn update(&mut self, dt: f32, nav: &dyn NavBackend) -> EngineResult<()> {
        if !dt.is_finite() || dt < 0.0 {
            return Err(EngineError::InvalidArgument(
                "dt must be finite and non-negative".to_owned(),
            ));
        }
        if dt == 0.0 || self.agents.is_empty() {
            return Ok(());
        }

        // Snapshot frame state so every agent steers symmetrically.
        let mut snapshots: Vec<AgentSnapshot> = self
            .agents
            .iter()
            .map(|(handle, agent)| AgentSnapshot {
                handle,
                position: agent.position,
                velocity: agent.velocity,
                params: agent.params,
                desired_vel: compute_desired_velocity(agent),
            })
            .collect();

        // Compute avoided velocity and integrate positions.
        let mut new_velocities = Vec::with_capacity(snapshots.len());
        let mut new_positions = Vec::with_capacity(snapshots.len());

        for i in 0..snapshots.len() {
            let self_snap = &snapshots[i];
            let steered = apply_avoidance(i, &snapshots);
            let delta = steered - self_snap.velocity;
            let max_dv = self_snap.params.max_acceleration * dt;
            let vel = if delta.length() > max_dv && max_dv > 0.0 {
                self_snap.velocity + delta.normalize() * max_dv
            } else {
                steered
            };
            let next_pos = self_snap.position + Vec3::new(vel.x * dt, 0.0, vel.z * dt);
            new_velocities.push(vel);
            new_positions.push(next_pos);
        }

        for i in 0..snapshots.len() {
            snapshots[i].velocity = new_velocities[i];
            snapshots[i].position = new_positions[i];
        }

        // Pairwise overlap resolution on matching vertical layers.
        resolve_overlaps(&mut snapshots);

        // Project every agent onto the navmesh and update arrival status.
        for snap in snapshots {
            let Some(agent) = self.agents.get_mut(snap.handle) else {
                continue;
            };
            let search_radius =
                (snap.params.radius + snap.params.max_speed * dt + snap.params.height).max(2.0);
            let mut projected_pos = snap.position;
            if let Some((poly_idx, closest)) = nav
                .find_nearest_poly(snap.position, search_radius)
                .or_else(|| nav.find_nearest_poly(snap.position, f32::INFINITY))
            {
                projected_pos = closest;
                if let Some(height) = nav.sample_height(poly_idx, projected_pos) {
                    projected_pos.y = height;
                }
                agent.current_poly = Some(poly_idx);
            }

            agent.position = projected_pos;
            agent.velocity = Vec3::new(snap.velocity.x, 0.0, snap.velocity.z);
            advance_waypoints(agent);
        }

        Ok(())
    }
}

struct AgentSnapshot {
    handle: AgentHandle,
    position: Vec3,
    velocity: Vec3,
    params: NavAgentParams,
    desired_vel: Vec3,
}

fn validate_agent_params(params: &NavAgentParams) -> EngineResult<()> {
    if !params.radius.is_finite() || params.radius <= 0.0 {
        return Err(EngineError::InvalidArgument(
            "agent radius must be finite and strictly positive".to_owned(),
        ));
    }
    if !params.height.is_finite() || params.height <= 0.0 {
        return Err(EngineError::InvalidArgument(
            "agent height must be finite and strictly positive".to_owned(),
        ));
    }
    if !params.max_speed.is_finite() || params.max_speed < 0.0 {
        return Err(EngineError::InvalidArgument(
            "agent max_speed must be finite and non-negative".to_owned(),
        ));
    }
    if !params.max_acceleration.is_finite() || params.max_acceleration < 0.0 {
        return Err(EngineError::InvalidArgument(
            "agent max_acceleration must be finite and non-negative".to_owned(),
        ));
    }
    if !params.separation_weight.is_finite() || params.separation_weight < 0.0 {
        return Err(EngineError::InvalidArgument(
            "agent separation_weight must be finite and non-negative".to_owned(),
        ));
    }
    if !params.arrival_tolerance.is_finite() || params.arrival_tolerance < 0.0 {
        return Err(EngineError::InvalidArgument(
            "agent arrival_tolerance must be finite and non-negative".to_owned(),
        ));
    }
    if !params.avoidance_horizon.is_finite() || params.avoidance_horizon < 0.0 {
        return Err(EngineError::InvalidArgument(
            "agent avoidance_horizon must be finite and non-negative".to_owned(),
        ));
    }
    Ok(())
}

#[inline]
fn dist_xz(a: Vec3, b: Vec3) -> f32 {
    (a.x - b.x).hypot(a.z - b.z)
}

#[inline]
fn same_elevation_layer(a: &AgentSnapshot, b: &AgentSnapshot) -> bool {
    let vertical_clearance = (a.params.height + b.params.height) * 0.5;
    (a.position.y - b.position.y).abs() < vertical_clearance
}

#[inline]
fn is_at_goal(pos: Vec3, goal: Vec3, params: &NavAgentParams) -> bool {
    dist_xz(pos, goal) <= params.arrival_tolerance
        && (pos.y - goal.y).abs() <= params.height.max(0.5)
}

fn compute_desired_velocity(agent: &NavAgent) -> Vec3 {
    if !agent.is_moving() {
        return Vec3::ZERO;
    }
    let Some(&wp) = agent.path.get(agent.next_waypoint) else {
        return Vec3::ZERO;
    };
    let to_wp = Vec3::new(wp.x - agent.position.x, 0.0, wp.z - agent.position.z);
    let dist = to_wp.length();
    if dist <= 1e-5 {
        return Vec3::ZERO;
    }
    let is_final = agent.next_waypoint + 1 >= agent.path.len();
    let speed = if is_final {
        let slow_radius = (agent.params.radius * 2.0).max(agent.params.arrival_tolerance * 2.0);
        if dist < slow_radius {
            agent.params.max_speed * (dist / slow_radius).clamp(0.25, 1.0)
        } else {
            agent.params.max_speed
        }
    } else {
        agent.params.max_speed
    };
    (to_wp / dist) * speed
}

fn apply_avoidance(self_idx: usize, snapshots: &[AgentSnapshot]) -> Vec3 {
    let me = &snapshots[self_idx];
    let mut adjusted = me.desired_vel;
    if me.params.max_speed <= 0.0 {
        return Vec3::ZERO;
    }

    let horizon = me.params.avoidance_horizon;
    let mut avoid_force = Vec3::ZERO;
    let mut sep_force = Vec3::ZERO;

    for (other_idx, other) in snapshots.iter().enumerate() {
        if other_idx == self_idx || !same_elevation_layer(me, other) {
            continue;
        }
        let rel_pos = Vec3::new(
            other.position.x - me.position.x,
            0.0,
            other.position.z - me.position.z,
        );
        let dist = rel_pos.length();
        let combined_radius = me.params.radius + other.params.radius;
        let safety_radius = combined_radius * 1.15;

        // Proximity separation keeps agents from crowding even while stationary.
        let sep_range = combined_radius * 1.75;
        if dist < sep_range {
            let away = if dist > 1e-5 {
                -rel_pos / dist
            } else if self_idx < other_idx {
                Vec3::X
            } else {
                Vec3::NEG_X
            };
            let strength = (1.0 - dist / sep_range) * me.params.max_speed;
            sep_force += away * (strength * me.params.separation_weight);
        }

        // Predictive velocity-obstacle avoidance.
        if horizon > 0.0 {
            let other_vel = if other.velocity.length_squared() > 1e-4 {
                other.velocity
            } else {
                other.desired_vel
            };
            let rel_vel = me.desired_vel - other_vel;
            let rel_vel_sq = rel_vel.length_squared();
            if rel_vel_sq > 1e-5 {
                let t_closest = (rel_pos.dot(rel_vel) / rel_vel_sq).clamp(0.0, horizon);
                let closest_vec = rel_pos - rel_vel * t_closest;
                let closest_dist = closest_vec.length();
                if closest_dist < safety_radius {
                    let urgency = (safety_radius - closest_dist) / safety_radius;
                    let time_weight = 1.0 / (t_closest + 0.25);

                    // Deterministic right-hand tangent breaks head-on deadlocks cleanly.
                    let lateral = if dist > 1e-5 {
                        Vec3::new(rel_pos.z, 0.0, -rel_pos.x) / dist
                    } else {
                        Vec3::Z
                    };
                    let push = if closest_dist > 1e-4 {
                        let away = -closest_vec / closest_dist;
                        (away * 0.65 + lateral * 0.35).normalize()
                    } else {
                        lateral
                    };
                    avoid_force += push * (urgency * time_weight * me.params.max_speed);
                }
            }
        }
    }

    adjusted += avoid_force + sep_force;
    let speed = adjusted.length();
    if speed > me.params.max_speed {
        adjusted = (adjusted / speed) * me.params.max_speed;
    }
    adjusted
}

fn resolve_overlaps(snapshots: &mut [AgentSnapshot]) {
    const ITERATIONS: usize = 2;
    let count = snapshots.len();
    for _ in 0..ITERATIONS {
        for i in 0..count {
            for j in (i + 1)..count {
                if !same_elevation_layer(&snapshots[i], &snapshots[j]) {
                    continue;
                }
                let dx = snapshots[j].position.x - snapshots[i].position.x;
                let dz = snapshots[j].position.z - snapshots[i].position.z;
                let dist = dx.hypot(dz);
                let min_dist = snapshots[i].params.radius + snapshots[j].params.radius;
                if dist >= min_dist {
                    continue;
                }
                let (nx, nz) = if dist > 1e-5 {
                    (dx / dist, dz / dist)
                } else {
                    (1.0, 0.0)
                };
                let push = (min_dist - dist) * 0.5;
                snapshots[i].position.x -= nx * push;
                snapshots[i].position.z -= nz * push;
                snapshots[j].position.x += nx * push;
                snapshots[j].position.z += nz * push;
            }
        }
    }
}

fn advance_waypoints(agent: &mut NavAgent) {
    if !agent.is_moving() {
        return;
    }
    let wp_radius = (agent.params.radius * 0.9).max(agent.params.arrival_tolerance);
    while agent.next_waypoint + 1 < agent.path.len() {
        let wp = agent.path[agent.next_waypoint];
        if dist_xz(agent.position, wp) <= wp_radius
            && (agent.position.y - wp.y).abs() <= agent.params.height.max(0.5)
        {
            agent.next_waypoint += 1;
        } else {
            break;
        }
    }

    if agent.next_waypoint + 1 >= agent.path.len()
        && let Some(&goal) = agent.path.last()
        && is_at_goal(agent.position, goal, &agent.params)
    {
        agent.arrived = true;
        agent.velocity = Vec3::ZERO;
    }
}
