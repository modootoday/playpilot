//! State-machine animation graph with layered crossfade weights, typed
//! parameters/triggers, exit-time transitions, and exact once-per-loop-crossing
//! event firing.

use std::collections::{BTreeMap, HashSet};

use pp_base::{EngineError, EngineResult};

/// Maximum number of times a single event tag can fire during one `update` call.
/// Guards against pathological delta times causing unbounded allocations.
const MAX_EVENT_CROSSINGS_PER_UPDATE: usize = 64;

/// Definition of an animation clip bound to a state.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimClipDef {
    /// Logical clip identifier.
    pub id: String,
    /// Total duration in seconds. Must be finite and strictly positive.
    pub duration_sec: f32,
    /// Whether playback wraps around at the end of the clip.
    pub looping: bool,
}

impl AnimClipDef {
    /// Creates a validated clip definition.
    pub fn new(id: impl Into<String>, duration_sec: f32, looping: bool) -> EngineResult<Self> {
        let id = id.into();
        if id.is_empty() {
            return Err(EngineError::InvalidArgument(
                "clip id must not be empty".to_owned(),
            ));
        }
        if !duration_sec.is_finite() || duration_sec <= 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "clip '{id}' duration must be finite and positive, got {duration_sec}"
            )));
        }
        Ok(Self {
            id,
            duration_sec,
            looping,
        })
    }
}

/// Event marker placed along a clip's normalized timeline `[0.0, 1.0]`.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimEvent {
    /// Normalized playback position in `[0.0, 1.0]`.
    pub normalized_time: f32,
    /// Event tag emitted when playback crosses `normalized_time`.
    pub tag: String,
}

impl AnimEvent {
    /// Creates a validated animation event marker.
    pub fn new(normalized_time: f32, tag: impl Into<String>) -> EngineResult<Self> {
        let tag = tag.into();
        if tag.is_empty() {
            return Err(EngineError::InvalidArgument(
                "event tag must not be empty".to_owned(),
            ));
        }
        if !normalized_time.is_finite() || !(0.0..=1.0).contains(&normalized_time) {
            return Err(EngineError::InvalidArgument(format!(
                "event '{tag}' normalized_time must be in [0.0, 1.0], got {normalized_time}"
            )));
        }
        Ok(Self {
            normalized_time,
            tag,
        })
    }
}

/// State definition registered inside an [`AnimGraph`].
#[derive(Debug, Clone, PartialEq)]
pub struct AnimStateDef {
    /// Unique state name within the graph.
    pub name: String,
    /// Clip played while this state is active.
    pub clip: AnimClipDef,
    /// Playback speed multiplier (`1.0` = nominal speed).
    pub speed: f32,
    /// Event markers emitted as the clip advances.
    pub events: Vec<AnimEvent>,
}

impl AnimStateDef {
    /// Creates a new state definition with default speed `1.0` and no events.
    pub fn new(name: impl Into<String>, clip: AnimClipDef) -> EngineResult<Self> {
        let name = name.into();
        if name.is_empty() {
            return Err(EngineError::InvalidArgument(
                "state name must not be empty".to_owned(),
            ));
        }
        Ok(Self {
            name,
            clip,
            speed: 1.0,
            events: Vec::new(),
        })
    }

    /// Sets the playback speed multiplier.
    pub fn with_speed(mut self, speed: f32) -> EngineResult<Self> {
        if !speed.is_finite() || speed < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "state '{}' speed must be finite and non-negative, got {speed}",
                self.name
            )));
        }
        self.speed = speed;
        Ok(self)
    }

    /// Replaces the event marker list on this state.
    pub fn with_events(mut self, events: Vec<AnimEvent>) -> Self {
        self.events = events;
        self
    }
}

/// Condition evaluated to decide whether an [`AnimTransition`] can fire.
#[derive(Debug, Clone, PartialEq)]
pub enum AnimCondition {
    /// Fires when the float parameter is strictly greater than `threshold`.
    FloatGreater { param: String, threshold: f32 },
    /// Fires when the float parameter is strictly less than `threshold`.
    FloatLess { param: String, threshold: f32 },
    /// Fires when the float parameter lies inside `[min, max]`.
    FloatInRange { param: String, min: f32, max: f32 },
    /// Fires when the boolean parameter equals `value`.
    BoolEquals { param: String, value: bool },
    /// Fires when the named trigger is set; consumed when the transition fires.
    Trigger(String),
}

/// Directed transition between states in an [`AnimGraph`].
#[derive(Debug, Clone, PartialEq)]
pub struct AnimTransition {
    /// Source state name, or `"*"` to match any active state.
    pub from: String,
    /// Destination state name.
    pub to: String,
    /// Crossfade duration in seconds (`0.0` for an instant snap).
    pub crossfade_sec: f32,
    /// Optional normalized exit time in `[0.0, 1.0]` required before firing.
    pub exit_time: Option<f32>,
    /// Conditions that must all hold for the transition to fire.
    pub conditions: Vec<AnimCondition>,
    /// Higher values take precedence when multiple transitions are eligible.
    pub priority: i32,
}

impl AnimTransition {
    /// Creates a transition between two states with a crossfade duration.
    pub fn new(
        from: impl Into<String>,
        to: impl Into<String>,
        crossfade_sec: f32,
    ) -> EngineResult<Self> {
        let from = from.into();
        let to = to.into();
        if from.is_empty() || to.is_empty() {
            return Err(EngineError::InvalidArgument(
                "transition endpoints must not be empty".to_owned(),
            ));
        }
        if !crossfade_sec.is_finite() || crossfade_sec < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "transition crossfade_sec must be finite and non-negative, got {crossfade_sec}"
            )));
        }
        Ok(Self {
            from,
            to,
            crossfade_sec,
            exit_time: None,
            conditions: Vec::new(),
            priority: 0,
        })
    }

    /// Requires the active clip to reach `normalized_time` before transitioning.
    pub fn with_exit_time(mut self, normalized_time: f32) -> EngineResult<Self> {
        if !normalized_time.is_finite() || !(0.0..=1.0).contains(&normalized_time) {
            return Err(EngineError::InvalidArgument(format!(
                "exit_time must be in [0.0, 1.0], got {normalized_time}"
            )));
        }
        self.exit_time = Some(normalized_time);
        Ok(self)
    }

    /// Adds a condition that must be satisfied for the transition to fire.
    pub fn with_condition(mut self, condition: AnimCondition) -> Self {
        self.conditions.push(condition);
        self
    }

    /// Sets transition priority (higher wins).
    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }
}

/// Snapshot of a single contributing state during pose sampling.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimLayerSample {
    /// State name.
    pub state: String,
    /// Bound clip ID.
    pub clip_id: String,
    /// Current normalized playback time in `[0.0, 1.0]`.
    pub normalized_time: f32,
    /// Normalized blend weight in `[0.0, 1.0]`.
    pub weight: f32,
}

#[derive(Debug, Clone)]
struct ActivePlayback {
    state: String,
    normalized_time: f32,
    at_start: bool,
    blend_elapsed: f32,
    blend_duration: f32,
}

#[derive(Debug, Clone)]
struct FadingPlayback {
    state: String,
    normalized_time: f32,
    start_weight: f32,
}

/// Animation state-machine graph with crossfade blending, layered weights,
/// parameters/triggers, exit-time transitions, and loop-crossing event emission.
#[derive(Debug, Clone, Default)]
pub struct AnimGraph {
    states: BTreeMap<String, AnimStateDef>,
    transitions: Vec<AnimTransition>,
    float_params: BTreeMap<String, f32>,
    bool_params: BTreeMap<String, bool>,
    triggers: HashSet<String>,
    layer_weights: BTreeMap<String, f32>,
    active: Option<ActivePlayback>,
    fading: Vec<FadingPlayback>,
}

impl AnimGraph {
    /// Creates an empty animation graph.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a state definition. The first registered state becomes the
    /// initial active state automatically if none is set yet.
    pub fn add_state(&mut self, state: AnimStateDef) -> EngineResult<()> {
        if self.states.contains_key(&state.name) {
            return Err(EngineError::InvalidArgument(format!(
                "state '{}' is already registered",
                state.name
            )));
        }
        let name = state.name.clone();
        self.states.insert(name.clone(), state);
        if self.active.is_none() {
            self.active = Some(ActivePlayback {
                state: name,
                normalized_time: 0.0,
                at_start: true,
                blend_elapsed: 0.0,
                blend_duration: 0.0,
            });
        }
        Ok(())
    }

    /// Resets the graph to start immediately in `state_name`.
    pub fn set_initial_state(&mut self, state_name: &str) -> EngineResult<()> {
        if !self.states.contains_key(state_name) {
            return Err(EngineError::NotFound(format!(
                "animation state '{state_name}'"
            )));
        }
        self.fading.clear();
        self.active = Some(ActivePlayback {
            state: state_name.to_owned(),
            normalized_time: 0.0,
            at_start: true,
            blend_elapsed: 0.0,
            blend_duration: 0.0,
        });
        Ok(())
    }

    /// Registers a transition between existing states (or from wildcard `"*"`).
    pub fn add_transition(&mut self, transition: AnimTransition) -> EngineResult<()> {
        if transition.from != "*" && !self.states.contains_key(&transition.from) {
            return Err(EngineError::NotFound(format!(
                "source animation state '{}'",
                transition.from
            )));
        }
        if !self.states.contains_key(&transition.to) {
            return Err(EngineError::NotFound(format!(
                "destination animation state '{}'",
                transition.to
            )));
        }
        self.transitions.push(transition);
        Ok(())
    }

    /// Returns the name of the current active state, if any.
    pub fn current_state(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.state.as_str())
    }

    /// Returns the normalized playback time of the current active state.
    pub fn current_normalized_time(&self) -> f32 {
        self.active.as_ref().map_or(0.0, |a| a.normalized_time)
    }

    /// Returns `true` if a crossfade blend is currently in progress.
    pub fn is_crossfading(&self) -> bool {
        !self.fading.is_empty()
    }

    /// Sets a float parameter. Non-finite values are ignored.
    pub fn set_float(&mut self, name: impl Into<String>, value: f32) {
        if value.is_finite() {
            self.float_params.insert(name.into(), value);
        }
    }

    /// Gets a float parameter value if present.
    pub fn get_float(&self, name: &str) -> Option<f32> {
        self.float_params.get(name).copied()
    }

    /// Sets a boolean parameter.
    pub fn set_bool(&mut self, name: impl Into<String>, value: bool) {
        self.bool_params.insert(name.into(), value);
    }

    /// Gets a boolean parameter value if present.
    pub fn get_bool(&self, name: &str) -> Option<bool> {
        self.bool_params.get(name).copied()
    }

    /// Sets a trigger that will be consumed by the first matching transition.
    pub fn fire_trigger(&mut self, name: impl Into<String>) {
        self.triggers.insert(name.into());
    }

    /// Returns `true` if the named trigger is currently armed.
    pub fn has_trigger(&self, name: &str) -> bool {
        self.triggers.contains(name)
    }

    /// Clears a trigger without firing a transition.
    pub fn clear_trigger(&mut self, name: &str) {
        self.triggers.remove(name);
    }

    /// Sets an additive/override animation layer weight clamped to `[0.0, 1.0]`.
    pub fn set_layer_weight(&mut self, layer: impl Into<String>, weight: f32) -> EngineResult<()> {
        if !weight.is_finite() {
            return Err(EngineError::InvalidArgument(format!(
                "layer weight must be finite, got {weight}"
            )));
        }
        self.layer_weights
            .insert(layer.into(), weight.clamp(0.0, 1.0));
        Ok(())
    }

    /// Gets the weight of a named layer (`0.0` if unset).
    pub fn layer_weight(&self, layer: &str) -> f32 {
        self.layer_weights.get(layer).copied().unwrap_or(0.0)
    }

    /// Forces a transition into `target_state` over `crossfade_sec`.
    pub fn force_state(&mut self, target_state: &str, crossfade_sec: f32) -> EngineResult<()> {
        if !self.states.contains_key(target_state) {
            return Err(EngineError::NotFound(format!(
                "animation state '{target_state}'"
            )));
        }
        if !crossfade_sec.is_finite() || crossfade_sec < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "crossfade_sec must be finite and non-negative, got {crossfade_sec}"
            )));
        }
        self.begin_transition(target_state, crossfade_sec);
        Ok(())
    }

    /// Returns the normalized blend samples contributing to the current frame.
    /// The sum of weights across returned samples is `1.0` whenever a state is active.
    pub fn sample_layers(&self) -> Vec<AnimLayerSample> {
        let Some(active) = &self.active else {
            return Vec::new();
        };
        let Some(active_def) = self.states.get(&active.state) else {
            return Vec::new();
        };

        let alpha = if self.fading.is_empty() || active.blend_duration <= 0.0 {
            1.0
        } else {
            // Easing both ends avoids the velocity kinks of a linear crossfade.
            let progress = (active.blend_elapsed / active.blend_duration).clamp(0.0, 1.0);
            progress * progress * (3.0 - 2.0 * progress)
        };

        let mut samples = Vec::with_capacity(1 + self.fading.len());
        let fade_scale = 1.0 - alpha;
        if fade_scale > 0.0 {
            for fading in &self.fading {
                if let Some(def) = self.states.get(&fading.state) {
                    let w = fading.start_weight * fade_scale;
                    if w > 0.0 {
                        samples.push(AnimLayerSample {
                            state: fading.state.clone(),
                            clip_id: def.clip.id.clone(),
                            normalized_time: fading.normalized_time,
                            weight: w,
                        });
                    }
                }
            }
        }
        samples.push(AnimLayerSample {
            state: active.state.clone(),
            clip_id: active_def.clip.id.clone(),
            normalized_time: active.normalized_time,
            weight: alpha,
        });
        samples
    }

    /// Advances the graph by `dt_sec`, evaluates transitions, updates crossfade
    /// weights, and returns all event tags crossed during this update in
    /// chronological order.
    pub fn update(&mut self, dt_sec: f32) -> Vec<String> {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return Vec::new();
        }
        let Some(mut active) = self.active.take() else {
            return Vec::new();
        };
        let Some(active_def) = self.states.get(&active.state).cloned() else {
            self.active = Some(active);
            return Vec::new();
        };

        // Advance active clip time and collect events crossed exactly once per loop.
        let prev_t = active.normalized_time;
        let delta_t = (dt_sec * active_def.speed) / active_def.clip.duration_sec;
        let unwrapped_curr = prev_t + delta_t;
        let fired_events = collect_crossed_events(
            &active_def.events,
            prev_t,
            unwrapped_curr,
            active_def.clip.looping,
            active.at_start,
        );

        active.at_start = false;
        active.normalized_time = if active_def.clip.looping {
            unwrapped_curr.rem_euclid(1.0)
        } else {
            unwrapped_curr.clamp(0.0, 1.0)
        };

        // Advance crossfade timer and outgoing fading states.
        if !self.fading.is_empty() {
            active.blend_elapsed += dt_sec;
            for fading in &mut self.fading {
                if let Some(def) = self.states.get(&fading.state) {
                    let f_delta = (dt_sec * def.speed) / def.clip.duration_sec;
                    let f_unwrapped = fading.normalized_time + f_delta;
                    fading.normalized_time = if def.clip.looping {
                        f_unwrapped.rem_euclid(1.0)
                    } else {
                        f_unwrapped.clamp(0.0, 1.0)
                    };
                }
            }
            if active.blend_duration <= 0.0 || active.blend_elapsed >= active.blend_duration {
                self.fading.clear();
            }
        }

        let current_t = active.normalized_time;
        let current_state = active.state.clone();
        self.active = Some(active);

        // Evaluate the highest-priority eligible transition.
        if let Some(chosen_idx) = self.select_transition(
            &current_state,
            prev_t,
            unwrapped_curr,
            current_t,
            active_def.clip.looping,
        ) {
            let chosen = self.transitions[chosen_idx].clone();
            for cond in &chosen.conditions {
                if let AnimCondition::Trigger(name) = cond {
                    self.triggers.remove(name);
                }
            }
            self.begin_transition(&chosen.to, chosen.crossfade_sec);
        }

        fired_events
    }

    fn begin_transition(&mut self, target_state: &str, crossfade_sec: f32) {
        if crossfade_sec <= 0.0 || self.active.is_none() {
            self.fading.clear();
            self.active = Some(ActivePlayback {
                state: target_state.to_owned(),
                normalized_time: 0.0,
                at_start: true,
                blend_elapsed: 0.0,
                blend_duration: 0.0,
            });
            return;
        }

        let existing = self.sample_layers();
        let weight_sum: f32 = existing.iter().map(|s| s.weight).sum();
        let norm = if weight_sum > 0.0 && weight_sum.is_finite() {
            1.0 / weight_sum
        } else {
            1.0
        };

        self.fading = existing
            .into_iter()
            .filter(|s| s.weight > 0.0)
            .map(|s| FadingPlayback {
                state: s.state,
                normalized_time: s.normalized_time,
                start_weight: s.weight * norm,
            })
            .collect();

        self.active = Some(ActivePlayback {
            state: target_state.to_owned(),
            normalized_time: 0.0,
            at_start: true,
            blend_elapsed: 0.0,
            blend_duration: crossfade_sec,
        });
    }

    fn select_transition(
        &self,
        current_state: &str,
        prev_t: f32,
        unwrapped_curr: f32,
        current_t: f32,
        looping: bool,
    ) -> Option<usize> {
        let mut best: Option<(i32, usize)> = None;
        for (idx, tr) in self.transitions.iter().enumerate() {
            if tr.from != "*" && tr.from != current_state {
                continue;
            }
            if tr.to == current_state && tr.from == "*" {
                continue;
            }
            if let Some(exit_t) = tr.exit_time {
                let reached = if looping {
                    (prev_t < exit_t && unwrapped_curr >= exit_t)
                        || unwrapped_curr >= 1.0 + exit_t
                        || current_t >= exit_t
                } else {
                    current_t >= exit_t
                };
                if !reached {
                    continue;
                }
            }
            if !self.conditions_met(&tr.conditions) {
                continue;
            }
            match best {
                Some((best_prio, _)) if tr.priority <= best_prio => {}
                _ => best = Some((tr.priority, idx)),
            }
        }
        best.map(|(_, idx)| idx)
    }

    fn conditions_met(&self, conditions: &[AnimCondition]) -> bool {
        conditions.iter().all(|cond| match cond {
            AnimCondition::FloatGreater { param, threshold } => self
                .float_params
                .get(param)
                .is_some_and(|v| *v > *threshold),
            AnimCondition::FloatLess { param, threshold } => self
                .float_params
                .get(param)
                .is_some_and(|v| *v < *threshold),
            AnimCondition::FloatInRange { param, min, max } => self
                .float_params
                .get(param)
                .is_some_and(|v| *v >= *min && *v <= *max),
            AnimCondition::BoolEquals { param, value } => {
                self.bool_params.get(param).is_some_and(|v| v == value)
            }
            AnimCondition::Trigger(name) => self.triggers.contains(name),
        })
    }
}

/// Collects event tags crossed between `prev_t` and `unwrapped_curr`, firing
/// each event at most once per loop crossing and sorting chronologically.
fn collect_crossed_events(
    events: &[AnimEvent],
    prev_t: f32,
    unwrapped_curr: f32,
    looping: bool,
    at_start: bool,
) -> Vec<String> {
    if events.is_empty() || unwrapped_curr < prev_t {
        return Vec::new();
    }

    let mut fired: Vec<(f32, &str)> = Vec::new();

    for ev in events {
        let e = ev.normalized_time.clamp(0.0, 1.0);
        if !looping {
            let clamped_curr = unwrapped_curr.clamp(0.0, 1.0);
            let hit = (at_start && e == 0.0) || (e > prev_t && e <= clamped_curr);
            if hit {
                fired.push((e, ev.tag.as_str()));
            }
            continue;
        }

        let mut count = 0usize;
        if e == 0.0 {
            if at_start && count < MAX_EVENT_CROSSINGS_PER_UPDATE {
                fired.push((0.0, ev.tag.as_str()));
                count += 1;
            }
            let mut k = prev_t.floor() + 1.0;
            while k <= unwrapped_curr && count < MAX_EVENT_CROSSINGS_PER_UPDATE {
                if k > prev_t {
                    fired.push((k, ev.tag.as_str()));
                    count += 1;
                }
                k += 1.0;
            }
        } else {
            let start_k = prev_t.floor();
            let mut k = start_k;
            while k + e <= unwrapped_curr && count < MAX_EVENT_CROSSINGS_PER_UPDATE {
                let crossing = k + e;
                if crossing > prev_t {
                    fired.push((crossing, ev.tag.as_str()));
                    count += 1;
                }
                k += 1.0;
            }
        }
    }

    fired.sort_by(|a, b| a.0.total_cmp(&b.0));
    fired.into_iter().map(|(_, tag)| tag.to_owned()).collect()
}
