//! Haptic rumble presets, commands, and swappable sink interfaces.

use pp_base::{EngineError, EngineResult};
use serde::{Deserialize, Serialize};

/// Canonical gameplay rumble presets mapped to tuned motor intensities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RumblePreset {
    /// Subtle tap for UI feedback, footsteps, or grazing hits.
    Light,
    /// Heavy impact for charged attacks or slam landings.
    Heavy,
    /// Sharp dual-motor spike when the player takes damage.
    Hurt,
    /// Long low-end rumble for boss roars or seismic events.
    BossRoar,
    /// Crisp high-frequency ping for a timed parry or deflect.
    Parry,
}

impl RumblePreset {
    /// Returns the slice of all built-in presets.
    pub fn all() -> &'static [Self] {
        &[
            Self::Light,
            Self::Heavy,
            Self::Hurt,
            Self::BossRoar,
            Self::Parry,
        ]
    }

    /// Converts this preset into its concrete motor [`RumbleCommand`].
    pub fn to_command(self) -> RumbleCommand {
        match self {
            Self::Light => RumbleCommand {
                low_freq: 0.15,
                high_freq: 0.35,
                duration_sec: 0.08,
            },
            Self::Heavy => RumbleCommand {
                low_freq: 0.85,
                high_freq: 0.45,
                duration_sec: 0.22,
            },
            Self::Hurt => RumbleCommand {
                low_freq: 0.70,
                high_freq: 0.90,
                duration_sec: 0.18,
            },
            Self::BossRoar => RumbleCommand {
                low_freq: 1.00,
                high_freq: 0.60,
                duration_sec: 0.65,
            },
            Self::Parry => RumbleCommand {
                low_freq: 0.40,
                high_freq: 1.00,
                duration_sec: 0.12,
            },
        }
    }
}

/// Dual-motor vibration command with normalized `[0.0, 1.0]` intensities.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RumbleCommand {
    /// Low-frequency (heavy motor) intensity in `[0.0, 1.0]`.
    pub low_freq: f32,
    /// High-frequency (fine motor) intensity in `[0.0, 1.0]`.
    pub high_freq: f32,
    /// Duration of the pulse in seconds (`>= 0.0`).
    pub duration_sec: f32,
}

impl RumbleCommand {
    /// Constructs and validates a rumble command.
    pub fn new(low_freq: f32, high_freq: f32, duration_sec: f32) -> EngineResult<Self> {
        Self {
            low_freq,
            high_freq,
            duration_sec,
        }
        .validated()
    }

    /// Validates that motor intensities are finite within `[0.0, 1.0]` and
    /// duration is finite and non-negative.
    pub fn validated(self) -> EngineResult<Self> {
        if !self.low_freq.is_finite() || !(0.0..=1.0).contains(&self.low_freq) {
            return Err(EngineError::InvalidArgument(
                "rumble low_freq must be finite and within 0.0..=1.0".to_owned(),
            ));
        }
        if !self.high_freq.is_finite() || !(0.0..=1.0).contains(&self.high_freq) {
            return Err(EngineError::InvalidArgument(
                "rumble high_freq must be finite and within 0.0..=1.0".to_owned(),
            ));
        }
        if !self.duration_sec.is_finite() || self.duration_sec < 0.0 {
            return Err(EngineError::InvalidArgument(
                "rumble duration_sec must be finite and >= 0.0".to_owned(),
            ));
        }
        Ok(self)
    }
}

/// Swappable backend interface for controller haptics and rumble motors.
pub trait HapticSink {
    /// Queues a raw dual-motor rumble command.
    fn enqueue(&mut self, command: RumbleCommand) -> EngineResult<()>;

    /// Queues a predefined [`RumblePreset`].
    fn trigger_preset(&mut self, preset: RumblePreset) -> EngineResult<()> {
        self.enqueue(preset.to_command())
    }

    /// Stops any active rumble immediately.
    fn stop_all(&mut self);

    /// Enables or disables haptic output.
    fn set_enabled(&mut self, enabled: bool);

    /// Returns whether haptic output is currently enabled.
    fn is_enabled(&self) -> bool;

    /// Advances internal rumble timers by `dt_sec`.
    fn tick(&mut self, dt_sec: f32);
}

/// Headless recording [`HapticSink`] for CI verification and non-controller builds.
#[derive(Debug, Clone)]
pub struct NullHapticSink {
    enabled: bool,
    recorded: Vec<RumbleCommand>,
    active_command: Option<RumbleCommand>,
    active_remaining_sec: f32,
    stop_count: u64,
}

impl Default for NullHapticSink {
    fn default() -> Self {
        Self::new()
    }
}

impl NullHapticSink {
    /// Creates an enabled empty recording sink.
    pub fn new() -> Self {
        Self {
            enabled: true,
            recorded: Vec::new(),
            active_command: None,
            active_remaining_sec: 0.0,
            stop_count: 0,
        }
    }

    /// Returns all recorded commands queued since creation or last drain.
    pub fn commands(&self) -> &[RumbleCommand] {
        &self.recorded
    }

    /// Drains and returns all recorded commands.
    pub fn drain_commands(&mut self) -> Vec<RumbleCommand> {
        std::mem::take(&mut self.recorded)
    }

    /// Returns the currently active rumble command, if its duration has not expired.
    pub fn active_command(&self) -> Option<RumbleCommand> {
        self.active_command
    }

    /// Returns the remaining duration of the currently active command in seconds.
    pub fn active_remaining_sec(&self) -> f32 {
        self.active_remaining_sec
    }

    /// Returns how many times [`HapticSink::stop_all`] has been called.
    pub fn stop_count(&self) -> u64 {
        self.stop_count
    }
}

impl HapticSink for NullHapticSink {
    fn enqueue(&mut self, command: RumbleCommand) -> EngineResult<()> {
        let validated = command.validated()?;
        if !self.enabled {
            return Ok(());
        }
        self.recorded.push(validated);
        if validated.duration_sec > 0.0 {
            self.active_command = Some(validated);
            self.active_remaining_sec = validated.duration_sec;
        } else {
            self.active_command = None;
            self.active_remaining_sec = 0.0;
        }
        Ok(())
    }

    fn stop_all(&mut self) {
        self.active_command = None;
        self.active_remaining_sec = 0.0;
        self.stop_count += 1;
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.active_command = None;
            self.active_remaining_sec = 0.0;
        }
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn tick(&mut self, dt_sec: f32) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 || self.active_command.is_none() {
            return;
        }
        self.active_remaining_sec -= dt_sec;
        if self.active_remaining_sec <= 0.0 {
            self.active_command = None;
            self.active_remaining_sec = 0.0;
        }
    }
}
