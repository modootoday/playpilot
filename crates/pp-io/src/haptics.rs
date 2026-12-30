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

/// Maximum number of concurrent overlapping rumble pulses held by [`HapticMixer`].
pub const MAX_CONCURRENT_HAPTIC_PULSES: usize = 16;

#[derive(Debug, Clone, Copy)]
struct ActivePulse {
    low_freq: f32,
    high_freq: f32,
    remaining_sec: f32,
}

/// Bounded multi-pulse haptic mixer combining overlapping rumble commands via
/// max-envelope blending and master intensity scaling.
#[derive(Debug, Clone)]
pub struct HapticMixer {
    enabled: bool,
    master_intensity: f32,
    pulses: Vec<ActivePulse>,
}

impl Default for HapticMixer {
    fn default() -> Self {
        Self::new()
    }
}

impl HapticMixer {
    /// Creates an enabled mixer at full master intensity (`1.0`).
    pub fn new() -> Self {
        Self {
            enabled: true,
            master_intensity: 1.0,
            pulses: Vec::with_capacity(MAX_CONCURRENT_HAPTIC_PULSES),
        }
    }

    /// Sets the global rumble multiplier in `[0.0, 1.0]`.
    pub fn set_master_intensity(&mut self, scale: f32) -> EngineResult<()> {
        if !scale.is_finite() || !(0.0..=1.0).contains(&scale) {
            return Err(EngineError::InvalidArgument(
                "haptic master_intensity must be finite and within 0.0..=1.0".to_owned(),
            ));
        }
        self.master_intensity = scale;
        Ok(())
    }

    /// Returns the global rumble intensity multiplier in `[0.0, 1.0]`.
    #[inline]
    pub const fn master_intensity(&self) -> f32 {
        self.master_intensity
    }

    /// Returns the number of currently active overlapping pulses.
    #[inline]
    pub fn active_pulse_count(&self) -> usize {
        self.pulses.len()
    }

    /// Returns the blended `(low_freq, high_freq)` motor output scaled by
    /// [`Self::master_intensity`], or `(0.0, 0.0)` when disabled or idle.
    pub fn current_output(&self) -> (f32, f32) {
        if !self.enabled || self.pulses.is_empty() {
            return (0.0, 0.0);
        }
        let mut low = 0.0_f32;
        let mut high = 0.0_f32;
        for pulse in &self.pulses {
            if pulse.low_freq > low {
                low = pulse.low_freq;
            }
            if pulse.high_freq > high {
                high = pulse.high_freq;
            }
        }
        (
            (low * self.master_intensity).clamp(0.0, 1.0),
            (high * self.master_intensity).clamp(0.0, 1.0),
        )
    }
}

impl HapticSink for HapticMixer {
    fn enqueue(&mut self, command: RumbleCommand) -> EngineResult<()> {
        let validated = command.validated()?;
        if !self.enabled || validated.duration_sec <= 0.0 {
            return Ok(());
        }
        if self.pulses.len() >= MAX_CONCURRENT_HAPTIC_PULSES
            && let Some((evict_idx, _)) = self
                .pulses
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.remaining_sec.total_cmp(&b.1.remaining_sec))
        {
            let _ = self.pulses.swap_remove(evict_idx);
        }
        self.pulses.push(ActivePulse {
            low_freq: validated.low_freq,
            high_freq: validated.high_freq,
            remaining_sec: validated.duration_sec,
        });
        Ok(())
    }

    fn stop_all(&mut self) {
        self.pulses.clear();
    }

    fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.pulses.clear();
        }
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn tick(&mut self, dt_sec: f32) {
        if !dt_sec.is_finite() || dt_sec <= 0.0 || self.pulses.is_empty() {
            return;
        }
        self.pulses.retain_mut(|pulse| {
            pulse.remaining_sec -= dt_sec;
            pulse.remaining_sec > 0.0
        });
    }
}
