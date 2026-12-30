//! Logical input actions, multi-binding action maps, conflict detection,
//! device-specific prompt glyphs, input buffering, and coyote timers.

use std::collections::{BTreeMap, BTreeSet};

use pp_base::{EngineError, EngineResult, Vec2};
use serde::{Deserialize, Serialize};

/// Current JSON schema version written by [`ActionMap::to_json`].
pub const ACTION_MAP_SCHEMA_VERSION: u32 = 1;

/// Maximum allowed length for a key name or custom action identifier.
const MAX_IDENTIFIER_LEN: usize = 64;

/// Maximum allowed bindings stored per action to keep lookups bounded.
const MAX_BINDINGS_PER_ACTION: usize = 16;

/// Engine-level logical action independent of physical hardware keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum LogicalAction {
    /// Move forward or up.
    MoveUp,
    /// Move backward or down.
    MoveDown,
    /// Move left.
    MoveLeft,
    /// Move right.
    MoveRight,
    /// Jump or vault.
    Jump,
    /// Dodge roll or dash.
    Dodge,
    /// Light primary attack.
    AttackLight,
    /// Heavy or charged attack.
    AttackHeavy,
    /// Block or timed parry.
    Parry,
    /// Toggle target lock-on.
    LockOn,
    /// Interact with world objects or NPCs.
    Interact,
    /// Use healing consumable.
    Heal,
    /// Toggle pause menu.
    Pause,
    /// Confirm UI selection.
    Confirm,
    /// Cancel or go back in UI.
    Cancel,
    /// Navigate UI up.
    MenuUp,
    /// Navigate UI down.
    MenuDown,
    /// Navigate UI left.
    MenuLeft,
    /// Navigate UI right.
    MenuRight,
    /// Game-specific custom action identified by a non-empty name.
    Custom(String),
}

impl LogicalAction {
    /// Returns the slice of all built-in standard actions.
    pub fn standard_actions() -> &'static [Self] {
        &[
            Self::MoveUp,
            Self::MoveDown,
            Self::MoveLeft,
            Self::MoveRight,
            Self::Jump,
            Self::Dodge,
            Self::AttackLight,
            Self::AttackHeavy,
            Self::Parry,
            Self::LockOn,
            Self::Interact,
            Self::Heal,
            Self::Pause,
            Self::Confirm,
            Self::Cancel,
            Self::MenuUp,
            Self::MenuDown,
            Self::MenuLeft,
            Self::MenuRight,
        ]
    }

    /// Creates a validated custom action name.
    pub fn custom(name: impl Into<String>) -> EngineResult<Self> {
        let raw = name.into();
        let trimmed = validate_identifier(&raw, "custom action")?;
        Ok(Self::Custom(trimmed))
    }

    /// Returns a normalized copy of this action, rejecting invalid custom names.
    pub fn validated(&self) -> EngineResult<Self> {
        match self {
            Self::Custom(name) => Self::custom(name.as_str()),
            other => Ok(other.clone()),
        }
    }

    /// Returns a canonical string label for diagnostics and UI display.
    pub fn as_str(&self) -> &str {
        match self {
            Self::MoveUp => "move_up",
            Self::MoveDown => "move_down",
            Self::MoveLeft => "move_left",
            Self::MoveRight => "move_right",
            Self::Jump => "jump",
            Self::Dodge => "dodge",
            Self::AttackLight => "attack_light",
            Self::AttackHeavy => "attack_heavy",
            Self::Parry => "parry",
            Self::LockOn => "lock_on",
            Self::Interact => "interact",
            Self::Heal => "heal",
            Self::Pause => "pause",
            Self::Confirm => "confirm",
            Self::Cancel => "cancel",
            Self::MenuUp => "menu_up",
            Self::MenuDown => "menu_down",
            Self::MenuLeft => "menu_left",
            Self::MenuRight => "menu_right",
            Self::Custom(name) => name.as_str(),
        }
    }
}

/// Physical input binding targeting a keyboard key, mouse button, or gamepad button.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum InputBinding {
    /// Keyboard key label (normalized to trimmed ASCII uppercase).
    Key(String),
    /// Mouse button index (`0` = LMB, `1` = RMB, `2` = MMB, ...).
    MouseButton(u8),
    /// Standardized gamepad button index (`0` = South/A/Cross, `1` = East/B/Circle, ...).
    GamepadButton(u8),
}

impl InputBinding {
    /// Constructs a normalized keyboard key binding.
    pub fn key(name: impl Into<String>) -> EngineResult<Self> {
        let normalized = normalize_key_name(&name.into())?;
        Ok(Self::Key(normalized))
    }

    /// Validates and normalizes this binding.
    pub fn normalized(&self) -> EngineResult<Self> {
        match self {
            Self::Key(name) => Self::key(name.as_str()),
            Self::MouseButton(index) => Ok(Self::MouseButton(*index)),
            Self::GamepadButton(index) => Ok(Self::GamepadButton(*index)),
        }
    }

    /// Returns `true` if this binding belongs to the requested device family.
    pub fn matches_device(&self, device: InputDeviceKind) -> bool {
        matches!(
            (self, device),
            (
                Self::Key(_) | Self::MouseButton(_),
                InputDeviceKind::Keyboard
            ) | (
                Self::GamepadButton(_),
                InputDeviceKind::Xbox | InputDeviceKind::PlayStation | InputDeviceKind::SteamDeck,
            )
        )
    }

    /// Formats a user-facing prompt glyph for the specified device kind.
    pub fn glyph_for(&self, device: InputDeviceKind) -> String {
        match (self, device) {
            (Self::Key(key), _) => format_key_glyph(key),
            (Self::MouseButton(button), _) => format_mouse_glyph(*button),
            (Self::GamepadButton(button), InputDeviceKind::Xbox) => format_xbox_glyph(*button),
            (Self::GamepadButton(button), InputDeviceKind::PlayStation) => {
                format_playstation_glyph(*button)
            }
            (Self::GamepadButton(button), InputDeviceKind::SteamDeck) => {
                format_steam_deck_glyph(*button)
            }
            (Self::GamepadButton(button), InputDeviceKind::Keyboard) => {
                format!("Btn{button}")
            }
        }
    }
}

/// Active input device family used for glyph resolution and UI prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputDeviceKind {
    /// Keyboard and mouse.
    #[default]
    Keyboard,
    /// Xbox-compatible controller layout.
    Xbox,
    /// PlayStation DualShock / DualSense controller layout.
    PlayStation,
    /// Steam Deck integrated controller layout.
    SteamDeck,
}

/// Conflict report describing a single binding shared by two or more actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionConflict {
    /// The conflicting physical binding.
    pub binding: InputBinding,
    /// Sorted list of actions currently bound to [`Self::binding`].
    pub actions: Vec<LogicalAction>,
}

/// Per-frame physical input state queried by [`ActionMap`].
#[derive(Debug, Clone, Default)]
pub struct InputFrameState {
    previous_down: BTreeSet<InputBinding>,
    current_down: BTreeSet<InputBinding>,
    move_axis: Vec2,
    aim_axis: Vec2,
    active_device: InputDeviceKind,
}

impl InputFrameState {
    /// Creates an empty input state with no pressed bindings.
    pub fn new() -> Self {
        Self::default()
    }

    /// Advances frame edge tracking by copying current pressed bindings into previous state.
    pub fn begin_frame(&mut self) {
        self.previous_down.clone_from(&self.current_down);
    }

    /// Updates whether a physical binding is currently pressed.
    pub fn set_down(&mut self, binding: InputBinding, down: bool) -> EngineResult<()> {
        let normalized = binding.normalized()?;
        if down {
            self.current_down.insert(normalized);
        } else {
            self.current_down.remove(&normalized);
        }
        Ok(())
    }

    /// Returns `true` if the normalized binding is currently held down.
    pub fn is_binding_down(&self, binding: &InputBinding) -> bool {
        self.current_down.contains(binding)
    }

    /// Returns `true` if the normalized binding transitioned from up to down this frame.
    pub fn is_binding_just_pressed(&self, binding: &InputBinding) -> bool {
        self.current_down.contains(binding) && !self.previous_down.contains(binding)
    }

    /// Returns `true` if the normalized binding transitioned from down to up this frame.
    pub fn is_binding_just_released(&self, binding: &InputBinding) -> bool {
        !self.current_down.contains(binding) && self.previous_down.contains(binding)
    }

    /// Sets the analog movement vector, clamping non-zero magnitude to `<= 1.0`.
    pub fn set_move_axis(&mut self, axis: Vec2) {
        self.move_axis = sanitize_unit_vec2(axis);
    }

    /// Returns the current analog movement vector.
    pub fn move_axis(&self) -> Vec2 {
        self.move_axis
    }

    /// Sets the analog aim or camera vector, clamping non-zero magnitude to `<= 1.0`.
    pub fn set_aim_axis(&mut self, axis: Vec2) {
        self.aim_axis = sanitize_unit_vec2(axis);
    }

    /// Returns the current analog aim or camera vector.
    pub fn aim_axis(&self) -> Vec2 {
        self.aim_axis
    }

    /// Sets the active device family used for prompt glyphs.
    pub fn set_active_device(&mut self, device: InputDeviceKind) {
        self.active_device = device;
    }

    /// Returns the active device family.
    pub fn active_device(&self) -> InputDeviceKind {
        self.active_device
    }

    /// Clears all pressed bindings and zeroes axes.
    pub fn clear_all(&mut self) {
        self.previous_down.clear();
        self.current_down.clear();
        self.move_axis = Vec2::ZERO;
        self.aim_axis = Vec2::ZERO;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionBindingEntry {
    action: LogicalAction,
    bindings: Vec<InputBinding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionMapSnapshot {
    schema_version: u32,
    entries: Vec<ActionBindingEntry>,
}

/// Multi-binding map from [`LogicalAction`] to one or more [`InputBinding`]s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionMap {
    bindings: BTreeMap<LogicalAction, Vec<InputBinding>>,
}

impl Default for ActionMap {
    fn default() -> Self {
        Self::defaults()
    }
}

impl ActionMap {
    /// Creates an empty action map with no bindings.
    pub fn empty() -> Self {
        Self {
            bindings: BTreeMap::new(),
        }
    }

    /// Creates an action map populated with conflict-free default keyboard,
    /// mouse, and gamepad bindings for all standard actions.
    pub fn defaults() -> Self {
        let mut map = Self::empty();
        let entries: &[(LogicalAction, &[InputBinding])] = &[
            (LogicalAction::MoveUp, &[InputBinding::Key("W".to_owned())]),
            (
                LogicalAction::MoveDown,
                &[InputBinding::Key("S".to_owned())],
            ),
            (
                LogicalAction::MoveLeft,
                &[InputBinding::Key("A".to_owned())],
            ),
            (
                LogicalAction::MoveRight,
                &[InputBinding::Key("D".to_owned())],
            ),
            (
                LogicalAction::Jump,
                &[
                    InputBinding::Key("SPACE".to_owned()),
                    InputBinding::GamepadButton(0),
                ],
            ),
            (
                LogicalAction::Dodge,
                &[
                    InputBinding::Key("LSHIFT".to_owned()),
                    InputBinding::GamepadButton(1),
                ],
            ),
            (
                LogicalAction::AttackLight,
                &[InputBinding::MouseButton(0), InputBinding::GamepadButton(5)],
            ),
            (
                LogicalAction::AttackHeavy,
                &[InputBinding::MouseButton(1), InputBinding::GamepadButton(7)],
            ),
            (
                LogicalAction::Parry,
                &[
                    InputBinding::Key("Q".to_owned()),
                    InputBinding::GamepadButton(4),
                ],
            ),
            (
                LogicalAction::LockOn,
                &[
                    InputBinding::MouseButton(2),
                    InputBinding::GamepadButton(11),
                ],
            ),
            (
                LogicalAction::Interact,
                &[
                    InputBinding::Key("E".to_owned()),
                    InputBinding::GamepadButton(2),
                ],
            ),
            (
                LogicalAction::Heal,
                &[
                    InputBinding::Key("R".to_owned()),
                    InputBinding::GamepadButton(3),
                ],
            ),
            (
                LogicalAction::Pause,
                &[
                    InputBinding::Key("ESCAPE".to_owned()),
                    InputBinding::GamepadButton(9),
                ],
            ),
            (
                LogicalAction::Confirm,
                &[
                    InputBinding::Key("ENTER".to_owned()),
                    InputBinding::GamepadButton(8),
                ],
            ),
            (
                LogicalAction::Cancel,
                &[
                    InputBinding::Key("BACKSPACE".to_owned()),
                    InputBinding::GamepadButton(10),
                ],
            ),
            (
                LogicalAction::MenuUp,
                &[
                    InputBinding::Key("UP".to_owned()),
                    InputBinding::GamepadButton(12),
                ],
            ),
            (
                LogicalAction::MenuDown,
                &[
                    InputBinding::Key("DOWN".to_owned()),
                    InputBinding::GamepadButton(13),
                ],
            ),
            (
                LogicalAction::MenuLeft,
                &[
                    InputBinding::Key("LEFT".to_owned()),
                    InputBinding::GamepadButton(14),
                ],
            ),
            (
                LogicalAction::MenuRight,
                &[
                    InputBinding::Key("RIGHT".to_owned()),
                    InputBinding::GamepadButton(15),
                ],
            ),
        ];

        for (action, bindings) in entries {
            map.bindings.insert(action.clone(), bindings.to_vec());
        }
        map
    }

    /// Resets this map back to [`Self::defaults`].
    pub fn reset_defaults(&mut self) {
        *self = Self::defaults();
    }

    /// Returns all physical bindings registered for `action`.
    pub fn bindings_for(&self, action: &LogicalAction) -> &[InputBinding] {
        self.bindings.get(action).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Iterates over all actions present in this map in deterministic order.
    pub fn actions(&self) -> impl Iterator<Item = &LogicalAction> {
        self.bindings.keys()
    }

    /// Adds a binding to `action` if it is not already bound to it.
    pub fn bind(&mut self, action: LogicalAction, binding: InputBinding) -> EngineResult<()> {
        let action = action.validated()?;
        let binding = binding.normalized()?;
        let list = self.bindings.entry(action).or_default();
        if list.contains(&binding) {
            return Ok(());
        }
        if list.len() >= MAX_BINDINGS_PER_ACTION {
            return Err(EngineError::OutOfCapacity(format!(
                "action exceeds max bindings ({MAX_BINDINGS_PER_ACTION})"
            )));
        }
        list.push(binding);
        Ok(())
    }

    /// Replaces all bindings for `action` with a deduplicated validated list.
    pub fn set_bindings(
        &mut self,
        action: LogicalAction,
        bindings: Vec<InputBinding>,
    ) -> EngineResult<()> {
        let action = action.validated()?;
        let mut normalized_list = Vec::with_capacity(bindings.len());
        for binding in bindings {
            let normalized = binding.normalized()?;
            if !normalized_list.contains(&normalized) {
                if normalized_list.len() >= MAX_BINDINGS_PER_ACTION {
                    return Err(EngineError::OutOfCapacity(format!(
                        "action exceeds max bindings ({MAX_BINDINGS_PER_ACTION})"
                    )));
                }
                normalized_list.push(normalized);
            }
        }
        if normalized_list.is_empty() {
            self.bindings.remove(&action);
        } else {
            self.bindings.insert(action, normalized_list);
        }
        Ok(())
    }

    /// Removes `binding` from `action`, returning `true` if it was present.
    pub fn unbind(&mut self, action: &LogicalAction, binding: &InputBinding) -> bool {
        let Ok(normalized) = binding.normalized() else {
            return false;
        };
        let Some(list) = self.bindings.get_mut(action) else {
            return false;
        };
        let Some(index) = list.iter().position(|item| item == &normalized) else {
            return false;
        };
        list.remove(index);
        if list.is_empty() {
            self.bindings.remove(action);
        }
        true
    }

    /// Removes all bindings for `action`.
    pub fn clear_action(&mut self, action: &LogicalAction) {
        self.bindings.remove(action);
    }

    /// Replaces `old_binding` with `new_binding` on `action`.
    ///
    /// Returns [`EngineError::NotFound`] if `action` does not currently contain
    /// `old_binding`. Conflicts with other actions are permitted so callers can
    /// inspect and present them via [`Self::find_conflicts`].
    pub fn rebind(
        &mut self,
        action: &LogicalAction,
        old_binding: &InputBinding,
        new_binding: InputBinding,
    ) -> EngineResult<()> {
        let old_norm = old_binding.normalized()?;
        let new_norm = new_binding.normalized()?;
        let list = self.bindings.get_mut(action).ok_or_else(|| {
            EngineError::NotFound(format!("action '{}' has no bindings", action.as_str()))
        })?;
        let index = list
            .iter()
            .position(|item| item == &old_norm)
            .ok_or_else(|| {
                EngineError::NotFound(format!("binding not found on action '{}'", action.as_str()))
            })?;

        if old_norm == new_norm {
            return Ok(());
        }
        if list.contains(&new_norm) {
            list.remove(index);
        } else if let Some(slot) = list.get_mut(index) {
            *slot = new_norm;
        }
        Ok(())
    }

    /// Rebinds `action` from `old_binding` to `new_binding`, atomically swapping
    /// `new_binding` -> `old_binding` on any conflicting peer actions.
    ///
    /// Returns the sorted list of peer actions whose binding was swapped.
    pub fn rebind_swap(
        &mut self,
        action: &LogicalAction,
        old_binding: &InputBinding,
        new_binding: InputBinding,
    ) -> EngineResult<Vec<LogicalAction>> {
        let old_norm = old_binding.normalized()?;
        let new_norm = new_binding.normalized()?;
        self.rebind(action, &old_norm, new_norm.clone())?;
        if old_norm == new_norm {
            return Ok(Vec::new());
        }

        let mut swapped = Vec::new();
        for (peer_action, list) in &mut self.bindings {
            if peer_action == action {
                continue;
            }
            if let Some(pos) = list.iter().position(|item| item == &new_norm) {
                if list.contains(&old_norm) {
                    list.remove(pos);
                } else if let Some(slot) = list.get_mut(pos) {
                    *slot = old_norm.clone();
                }
                swapped.push(peer_action.clone());
            }
        }
        swapped.sort();
        Ok(swapped)
    }

    /// Rebinds `action` from `old_binding` to `new_binding`, removing `new_binding`
    /// from any conflicting peer actions so the binding remains unique.
    ///
    /// Returns the sorted list of displaced peer actions.
    pub fn rebind_exclusive(
        &mut self,
        action: &LogicalAction,
        old_binding: &InputBinding,
        new_binding: InputBinding,
    ) -> EngineResult<Vec<LogicalAction>> {
        let old_norm = old_binding.normalized()?;
        let new_norm = new_binding.normalized()?;
        self.rebind(action, &old_norm, new_norm.clone())?;
        if old_norm == new_norm {
            return Ok(Vec::new());
        }

        let mut displaced = Vec::new();
        let mut empty_peers = Vec::new();
        for (peer_action, list) in &mut self.bindings {
            if peer_action == action {
                continue;
            }
            if let Some(pos) = list.iter().position(|item| item == &new_norm) {
                list.remove(pos);
                displaced.push(peer_action.clone());
                if list.is_empty() {
                    empty_peers.push(peer_action.clone());
                }
            }
        }
        for peer in empty_peers {
            self.bindings.remove(&peer);
        }
        displaced.sort();
        Ok(displaced)
    }

    /// Finds every physical binding currently shared by two or more actions.
    pub fn find_conflicts(&self) -> Vec<ActionConflict> {
        let mut by_binding: BTreeMap<InputBinding, Vec<LogicalAction>> = BTreeMap::new();
        for (action, bindings) in &self.bindings {
            for binding in bindings {
                let actions = by_binding.entry(binding.clone()).or_default();
                if !actions.contains(action) {
                    actions.push(action.clone());
                }
            }
        }

        let mut conflicts = Vec::new();
        for (binding, mut actions) in by_binding {
            if actions.len() >= 2 {
                actions.sort();
                conflicts.push(ActionConflict { binding, actions });
            }
        }
        conflicts
    }

    /// Returns `true` if any binding for `action` is currently held down.
    pub fn is_down(&self, action: &LogicalAction, state: &InputFrameState) -> bool {
        self.bindings_for(action)
            .iter()
            .any(|binding| state.is_binding_down(binding))
    }

    /// Returns `true` if any binding for `action` was newly pressed this frame.
    pub fn just_pressed(&self, action: &LogicalAction, state: &InputFrameState) -> bool {
        self.bindings_for(action)
            .iter()
            .any(|binding| state.is_binding_just_pressed(binding))
    }

    /// Returns `true` if any binding for `action` was newly released this frame.
    pub fn just_released(&self, action: &LogicalAction, state: &InputFrameState) -> bool {
        self.bindings_for(action)
            .iter()
            .any(|binding| state.is_binding_just_released(binding))
    }

    /// Computes a combined digital + analog movement vector clamped to unit length.
    pub fn move_vector(&self, state: &InputFrameState) -> Vec2 {
        let mut x = state.move_axis().x;
        let mut y = state.move_axis().y;
        if self.is_down(&LogicalAction::MoveRight, state) {
            x += 1.0;
        }
        if self.is_down(&LogicalAction::MoveLeft, state) {
            x -= 1.0;
        }
        if self.is_down(&LogicalAction::MoveUp, state) {
            y += 1.0;
        }
        if self.is_down(&LogicalAction::MoveDown, state) {
            y -= 1.0;
        }
        sanitize_unit_vec2(Vec2::new(x, y))
    }

    /// Resolves a prompt glyph for `action` matching the requested `device`.
    pub fn glyph_for(&self, action: &LogicalAction, device: InputDeviceKind) -> Option<String> {
        self.bindings_for(action)
            .iter()
            .find(|binding| binding.matches_device(device))
            .map(|binding| binding.glyph_for(device))
    }

    /// Serializes this action map into deterministic pretty JSON.
    pub fn to_json(&self) -> EngineResult<String> {
        let entries = self
            .bindings
            .iter()
            .map(|(action, bindings)| ActionBindingEntry {
                action: action.clone(),
                bindings: bindings.clone(),
            })
            .collect();
        let snapshot = ActionMapSnapshot {
            schema_version: ACTION_MAP_SCHEMA_VERSION,
            entries,
        };
        serde_json::to_string_pretty(&snapshot)
            .map_err(|err| EngineError::Internal(format!("failed to serialize action map: {err}")))
    }

    /// Deserializes and validates an action map from JSON.
    pub fn from_json(json: &str) -> EngineResult<Self> {
        let snapshot: ActionMapSnapshot = serde_json::from_str(json)
            .map_err(|err| EngineError::CorruptData(format!("invalid action map json: {err}")))?;
        if snapshot.schema_version != ACTION_MAP_SCHEMA_VERSION {
            return Err(EngineError::CorruptData(format!(
                "unsupported action map schema version {}",
                snapshot.schema_version
            )));
        }

        let mut map = Self::empty();
        for entry in snapshot.entries {
            let action = entry.action.validated()?;
            for binding in entry.bindings {
                map.bind(action.clone(), binding)?;
            }
        }
        Ok(map)
    }
}

/// Windowed input buffer that preserves pressed actions briefly so early inputs
/// still trigger once a gameplay state allows them.
#[derive(Debug, Clone)]
pub struct InputBuffer {
    window_sec: f32,
    buffered: BTreeMap<LogicalAction, f32>,
}

impl InputBuffer {
    /// Creates a new input buffer with the given positive retention window in seconds.
    pub fn new(window_sec: f32) -> EngineResult<Self> {
        if !window_sec.is_finite() || window_sec <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "input buffer window_sec must be finite and > 0".to_owned(),
            ));
        }
        Ok(Self {
            window_sec,
            buffered: BTreeMap::new(),
        })
    }

    /// Returns the configured retention window in seconds.
    pub fn window_sec(&self) -> f32 {
        self.window_sec
    }

    /// Records or refreshes `action` in the buffer with the full window duration.
    pub fn push(&mut self, action: LogicalAction) {
        self.buffered.insert(action, self.window_sec);
    }

    /// Advances all buffered action timers by `dt_sec`, discarding expired entries.
    pub fn tick(&mut self, dt_sec: f32) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 {
            return;
        }
        self.buffered.retain(|_, remaining| {
            *remaining -= dt_sec;
            *remaining > 0.0
        });
    }

    /// Consumes `action` if it is still buffered, returning `true` when consumed.
    pub fn consume(&mut self, action: &LogicalAction) -> bool {
        self.buffered.remove(action).is_some()
    }

    /// Returns `true` if `action` is currently buffered.
    pub fn is_buffered(&self, action: &LogicalAction) -> bool {
        self.buffered.contains_key(action)
    }

    /// Returns the remaining time in seconds for `action`, or `0.0` if absent.
    pub fn remaining_sec(&self, action: &LogicalAction) -> f32 {
        self.buffered.get(action).copied().unwrap_or(0.0)
    }

    /// Clears all buffered actions.
    pub fn clear(&mut self) {
        self.buffered.clear();
    }

    /// Returns the number of currently buffered actions.
    pub fn len(&self) -> usize {
        self.buffered.len()
    }

    /// Returns `true` when no actions are currently buffered.
    pub fn is_empty(&self) -> bool {
        self.buffered.is_empty()
    }
}

/// Grace-period timer allowing jumps shortly after leaving solid ground.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoyoteTimer {
    duration_sec: f32,
    remaining_sec: f32,
}

impl CoyoteTimer {
    /// Creates a new coyote timer with a finite non-negative grace duration in seconds.
    pub fn new(duration_sec: f32) -> EngineResult<Self> {
        if !duration_sec.is_finite() || duration_sec < 0.0 {
            return Err(EngineError::InvalidArgument(
                "coyote timer duration_sec must be finite and >= 0".to_owned(),
            ));
        }
        Ok(Self {
            duration_sec,
            remaining_sec: 0.0,
        })
    }

    /// Returns the configured grace duration in seconds.
    pub fn duration_sec(&self) -> f32 {
        self.duration_sec
    }

    /// Updates the timer for the current grounded state and timestep.
    pub fn update(&mut self, grounded: bool, dt_sec: f32) {
        if grounded {
            self.remaining_sec = self.duration_sec;
        } else if dt_sec.is_finite() && dt_sec > 0.0 {
            self.remaining_sec = (self.remaining_sec - dt_sec).max(0.0);
        }
    }

    /// Returns `true` if a coyote jump is currently allowed.
    pub fn can_jump(&self) -> bool {
        self.remaining_sec > 0.0
    }

    /// Consumes the remaining coyote window, returning `true` if jumping was allowed.
    pub fn consume(&mut self) -> bool {
        if self.remaining_sec > 0.0 {
            self.remaining_sec = 0.0;
            true
        } else {
            false
        }
    }

    /// Returns the remaining grace time in seconds.
    pub fn remaining_sec(&self) -> f32 {
        self.remaining_sec
    }

    /// Clears any remaining coyote grace time.
    pub fn reset(&mut self) {
        self.remaining_sec = 0.0;
    }
}

fn validate_identifier(raw: &str, kind: &str) -> EngineResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} must not be empty"
        )));
    }
    if trimmed.len() > MAX_IDENTIFIER_LEN {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} exceeds max length ({MAX_IDENTIFIER_LEN})"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(EngineError::InvalidArgument(format!(
            "{kind} must not contain control characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn normalize_key_name(raw: &str) -> EngineResult<String> {
    let validated = validate_identifier(raw, "key name")?;
    Ok(validated.to_ascii_uppercase())
}

fn sanitize_unit_vec2(vec: Vec2) -> Vec2 {
    if !vec.x.is_finite() || !vec.y.is_finite() {
        return Vec2::ZERO;
    }
    let len_sq = vec.length_squared();
    if len_sq > 1.0 {
        vec / len_sq.sqrt()
    } else {
        vec
    }
}

fn format_key_glyph(key: &str) -> String {
    match key {
        "SPACE" => "Space".to_owned(),
        "LSHIFT" => "LShift".to_owned(),
        "RSHIFT" => "RShift".to_owned(),
        "LCTRL" => "LCtrl".to_owned(),
        "RCTRL" => "RCtrl".to_owned(),
        "LALT" => "LAlt".to_owned(),
        "RALT" => "RAlt".to_owned(),
        "ESCAPE" => "Esc".to_owned(),
        "ENTER" => "Enter".to_owned(),
        "BACKSPACE" => "Backspace".to_owned(),
        "TAB" => "Tab".to_owned(),
        "UP" => "Up".to_owned(),
        "DOWN" => "Down".to_owned(),
        "LEFT" => "Left".to_owned(),
        "RIGHT" => "Right".to_owned(),
        other => other.to_owned(),
    }
}

fn format_mouse_glyph(button: u8) -> String {
    match button {
        0 => "LMB".to_owned(),
        1 => "RMB".to_owned(),
        2 => "MMB".to_owned(),
        other => format!("MB{other}"),
    }
}

fn format_xbox_glyph(button: u8) -> String {
    match button {
        0 => "A".to_owned(),
        1 => "B".to_owned(),
        2 => "X".to_owned(),
        3 => "Y".to_owned(),
        4 => "LB".to_owned(),
        5 => "RB".to_owned(),
        6 => "LT".to_owned(),
        7 => "RT".to_owned(),
        8 => "View".to_owned(),
        9 => "Menu".to_owned(),
        10 => "LS".to_owned(),
        11 => "RS".to_owned(),
        12 => "D-Up".to_owned(),
        13 => "D-Down".to_owned(),
        14 => "D-Left".to_owned(),
        15 => "D-Right".to_owned(),
        other => format!("Btn{other}"),
    }
}

fn format_playstation_glyph(button: u8) -> String {
    match button {
        0 => "Cross".to_owned(),
        1 => "Circle".to_owned(),
        2 => "Square".to_owned(),
        3 => "Triangle".to_owned(),
        4 => "L1".to_owned(),
        5 => "R1".to_owned(),
        6 => "L2".to_owned(),
        7 => "R2".to_owned(),
        8 => "Create".to_owned(),
        9 => "Options".to_owned(),
        10 => "L3".to_owned(),
        11 => "R3".to_owned(),
        12 => "D-Up".to_owned(),
        13 => "D-Down".to_owned(),
        14 => "D-Left".to_owned(),
        15 => "D-Right".to_owned(),
        other => format!("Btn{other}"),
    }
}

fn format_steam_deck_glyph(button: u8) -> String {
    match button {
        0 => "A".to_owned(),
        1 => "B".to_owned(),
        2 => "X".to_owned(),
        3 => "Y".to_owned(),
        4 => "L1".to_owned(),
        5 => "R1".to_owned(),
        6 => "L2".to_owned(),
        7 => "R2".to_owned(),
        8 => "View".to_owned(),
        9 => "Menu".to_owned(),
        10 => "L3".to_owned(),
        11 => "R3".to_owned(),
        12 => "D-Up".to_owned(),
        13 => "D-Down".to_owned(),
        14 => "D-Left".to_owned(),
        15 => "D-Right".to_owned(),
        16 => "L4".to_owned(),
        17 => "R4".to_owned(),
        18 => "L5".to_owned(),
        19 => "R5".to_owned(),
        other => format!("Btn{other}"),
    }
}
