//! Hierarchical audio bus routing, mute/gain state, snapshots, and soft peak limiting.

use pp_base::{EngineError, EngineResult};

/// Logical routing buses in the audio mixer hierarchy.
///
/// Every non-master bus routes through [`AudioBus::Master`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioBus {
    /// Root mix bus applied to all child buses.
    Master,
    /// Music stems and score playback.
    Music,
    /// Gameplay sound effects.
    Sfx,
    /// User-interface feedback cues.
    Ui,
    /// Environmental ambience loops and beds.
    Ambient,
    /// Dialogue and voice-over channels.
    Voice,
}

impl AudioBus {
    /// Total number of mixer buses.
    pub const COUNT: usize = 6;

    /// All mixer buses in canonical index order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::Master,
        Self::Music,
        Self::Sfx,
        Self::Ui,
        Self::Ambient,
        Self::Voice,
    ];

    /// Returns the dense array index for this bus.
    #[inline]
    pub const fn index(self) -> usize {
        match self {
            Self::Master => 0,
            Self::Music => 1,
            Self::Sfx => 2,
            Self::Ui => 3,
            Self::Ambient => 4,
            Self::Voice => 5,
        }
    }

    /// Returns the parent bus in the routing hierarchy, or `None` for [`Self::Master`].
    #[inline]
    pub const fn parent(self) -> Option<Self> {
        match self {
            Self::Master => None,
            Self::Music | Self::Sfx | Self::Ui | Self::Ambient | Self::Voice => Some(Self::Master),
        }
    }
}

/// Linear volume and mute state for a single [`AudioBus`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BusState {
    /// Linear gain multiplier (`0.0` is silent, `1.0` is unity gain).
    pub volume: f32,
    /// When `true`, this bus (and any child buses) outputs silence.
    pub muted: bool,
}

impl Default for BusState {
    #[inline]
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

impl BusState {
    /// Validates that `volume` is finite and non-negative.
    #[inline]
    pub fn validate(&self) -> EngineResult<()> {
        validate_gain(self.volume, "bus volume")
    }
}

/// Validates that a linear gain value is finite and non-negative.
#[inline]
pub(crate) fn validate_gain(gain: f32, label: &str) -> EngineResult<()> {
    if !gain.is_finite() || gain < 0.0 {
        return Err(EngineError::InvalidArgument(format!(
            "{label} must be finite and non-negative, got {gain}"
        )));
    }
    Ok(())
}

/// Smooth-knee `tanh` + hard-clamp peak limiter preventing harsh clipping and NaNs.
///
/// Signals with absolute amplitude at or below `threshold` pass through unchanged.
/// Above `threshold`, gain follows a C1-continuous hyperbolic tangent curve that
/// asymptotically approaches `ceiling` and is strictly clamped to `[-ceiling, ceiling]`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SoftLimiter {
    /// Linear knee onset amplitude (`0.0 <= threshold < ceiling`).
    pub threshold: f32,
    /// Strict absolute output peak bound (`ceiling > 0.0`).
    pub ceiling: f32,
}

impl Default for SoftLimiter {
    #[inline]
    fn default() -> Self {
        Self {
            threshold: 0.75,
            ceiling: 1.0,
        }
    }
}

impl SoftLimiter {
    /// Constructs a validated [`SoftLimiter`].
    pub fn new(threshold: f32, ceiling: f32) -> EngineResult<Self> {
        let limiter = Self { threshold, ceiling };
        limiter.validate()?;
        Ok(limiter)
    }

    /// Validates that `threshold` and `ceiling` are finite and satisfy `0.0 <= threshold < ceiling`.
    pub fn validate(&self) -> EngineResult<()> {
        if !self.ceiling.is_finite() || self.ceiling <= 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "limiter ceiling must be finite and > 0, got {}",
                self.ceiling
            )));
        }
        if !self.threshold.is_finite() || self.threshold < 0.0 || self.threshold >= self.ceiling {
            return Err(EngineError::InvalidArgument(format!(
                "limiter threshold must satisfy 0.0 <= threshold < ceiling ({}), got {}",
                self.ceiling, self.threshold
            )));
        }
        Ok(())
    }

    /// Resolves safe `(threshold, ceiling)` bounds even if public fields were mutated directly.
    #[inline]
    fn effective_bounds(&self) -> (f32, f32) {
        let ceiling = if self.ceiling.is_finite() && self.ceiling > 0.0 {
            self.ceiling
        } else {
            1.0
        };
        let threshold = if self.threshold.is_finite() && self.threshold >= 0.0 {
            self.threshold.min(ceiling)
        } else {
            0.0
        };
        (threshold, ceiling)
    }

    /// Applies soft limiting to a single sample, sanitizing `NaN` to `0.0` and
    /// infinities to `±ceiling`.
    #[inline]
    pub fn process_sample(&self, sample: f32) -> f32 {
        let (threshold, ceiling) = self.effective_bounds();
        if sample.is_nan() {
            return 0.0;
        }
        if sample.is_infinite() {
            return if sample.is_sign_positive() {
                ceiling
            } else {
                -ceiling
            };
        }

        let abs = sample.abs();
        if abs <= threshold {
            return sample;
        }

        let knee = ceiling - threshold;
        if knee <= f32::EPSILON {
            return sample.clamp(-ceiling, ceiling);
        }

        let excess = abs - threshold;
        let shaped = threshold + knee * (excess / knee).tanh();
        let signed = if sample.is_sign_negative() {
            -shaped
        } else {
            shaped
        };
        signed.clamp(-ceiling, ceiling)
    }

    /// Applies stereo-linked soft limiting to preserve stereo image when limiting.
    ///
    /// If either input is `NaN`, that channel is replaced with `0.0` without
    /// corrupting the other channel. If either channel is infinite, each channel
    /// is limited independently via [`Self::process_sample`].
    #[inline]
    pub fn process_frame(&self, left: f32, right: f32) -> (f32, f32) {
        let l = if left.is_nan() { 0.0 } else { left };
        let r = if right.is_nan() { 0.0 } else { right };

        if l.is_infinite() || r.is_infinite() {
            return (self.process_sample(l), self.process_sample(r));
        }

        let (threshold, ceiling) = self.effective_bounds();
        let peak = l.abs().max(r.abs());
        if peak <= threshold || peak == 0.0 {
            return (l, r);
        }

        let limited_peak = self.process_sample(peak);
        let scale = limited_peak / peak;
        (
            (l * scale).clamp(-ceiling, ceiling),
            (r * scale).clamp(-ceiling, ceiling),
        )
    }

    /// Applies [`Self::process_sample`] in place across a mutable sample slice.
    pub fn process_buffer(&self, samples: &mut [f32]) {
        for sample in samples {
            *sample = self.process_sample(*sample);
        }
    }
}

/// Captures the full routing state of an [`AudioMixer`] for save/restore operations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MixerSnapshot {
    buses: [BusState; AudioBus::COUNT],
    limiter: SoftLimiter,
}

impl MixerSnapshot {
    /// Returns the snapshotted state for `bus`.
    #[inline]
    pub const fn bus_state(&self, bus: AudioBus) -> BusState {
        self.buses[bus.index()]
    }

    /// Returns the snapshotted [`SoftLimiter`].
    #[inline]
    pub const fn limiter(&self) -> SoftLimiter {
        self.limiter
    }
}

/// Multi-bus hierarchical audio mixer with snapshot/restore and soft peak limiting.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioMixer {
    buses: [BusState; AudioBus::COUNT],
    limiter: SoftLimiter,
}

impl Default for AudioMixer {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl AudioMixer {
    /// Creates a mixer with all buses at unity gain, unmuted, and a default [`SoftLimiter`].
    #[inline]
    pub const fn new() -> Self {
        Self {
            buses: [BusState {
                volume: 1.0,
                muted: false,
            }; AudioBus::COUNT],
            limiter: SoftLimiter {
                threshold: 0.75,
                ceiling: 1.0,
            },
        }
    }

    /// Creates a mixer using the provided validated [`SoftLimiter`].
    pub fn with_limiter(limiter: SoftLimiter) -> EngineResult<Self> {
        limiter.validate()?;
        Ok(Self {
            limiter,
            ..Self::new()
        })
    }

    /// Returns the current [`BusState`] for `bus`.
    #[inline]
    pub const fn bus_state(&self, bus: AudioBus) -> BusState {
        self.buses[bus.index()]
    }

    /// Sets the linear volume of `bus` after validating it is finite and non-negative.
    pub fn set_volume(&mut self, bus: AudioBus, volume: f32) -> EngineResult<()> {
        validate_gain(volume, "bus volume")?;
        self.buses[bus.index()].volume = volume;
        Ok(())
    }

    /// Returns the local linear volume of `bus` (ignoring parent gain and mute flags).
    #[inline]
    pub const fn volume(&self, bus: AudioBus) -> f32 {
        self.buses[bus.index()].volume
    }

    /// Sets the mute flag of `bus`.
    #[inline]
    pub fn set_muted(&mut self, bus: AudioBus, muted: bool) {
        self.buses[bus.index()].muted = muted;
    }

    /// Returns the local mute flag of `bus` (ignoring parent mute state).
    #[inline]
    pub const fn is_muted(&self, bus: AudioBus) -> bool {
        self.buses[bus.index()].muted
    }

    /// Returns `true` if `bus` or any ancestor bus in the hierarchy is muted.
    pub fn is_effectively_muted(&self, bus: AudioBus) -> bool {
        let mut cursor = Some(bus);
        while let Some(current) = cursor {
            if self.buses[current.index()].muted {
                return true;
            }
            cursor = current.parent();
        }
        false
    }

    /// Computes the effective linear gain for `bus`, multiplying along its parent
    /// chain up to [`AudioBus::Master`].
    ///
    /// Returns `0.0` if any bus along the chain is muted or holds an invalid gain.
    pub fn effective_gain(&self, bus: AudioBus) -> f32 {
        let mut gain = 1.0_f32;
        let mut cursor = Some(bus);
        while let Some(current) = cursor {
            let state = self.buses[current.index()];
            if state.muted || !state.volume.is_finite() || state.volume < 0.0 {
                return 0.0;
            }
            gain *= state.volume;
            if !gain.is_finite() {
                return f32::MAX;
            }
            cursor = current.parent();
        }
        gain
    }

    /// Returns a reference to the mixer's [`SoftLimiter`].
    #[inline]
    pub const fn limiter(&self) -> &SoftLimiter {
        &self.limiter
    }

    /// Replaces the mixer's [`SoftLimiter`] after validation.
    pub fn set_limiter(&mut self, limiter: SoftLimiter) -> EngineResult<()> {
        limiter.validate()?;
        self.limiter = limiter;
        Ok(())
    }

    /// Applies `bus`'s effective gain to a stereo sample pair and passes it through
    /// the mixer's [`SoftLimiter`].
    #[inline]
    pub fn mix_stereo(&self, bus: AudioBus, left: f32, right: f32) -> (f32, f32) {
        let gain = self.effective_gain(bus);
        if gain == 0.0 {
            return (0.0, 0.0);
        }
        self.limiter.process_frame(left * gain, right * gain)
    }

    /// Captures a copy of all bus states and limiter settings.
    #[inline]
    pub const fn snapshot(&self) -> MixerSnapshot {
        MixerSnapshot {
            buses: self.buses,
            limiter: self.limiter,
        }
    }

    /// Atomically validates and restores mixer state from `snapshot`.
    pub fn restore(&mut self, snapshot: &MixerSnapshot) -> EngineResult<()> {
        for state in &snapshot.buses {
            state.validate()?;
        }
        snapshot.limiter.validate()?;
        self.buses = snapshot.buses;
        self.limiter = snapshot.limiter;
        Ok(())
    }
}
