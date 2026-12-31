//! Pure-Rust deterministic procedural stereo PCM synthesizer.
//!
//! Synthesizes game-agnostic combat/feedback sound effects and a 2-stem
//! ambient/tension bed using [`pp_base::SeededRng`] and [`crate::SoftLimiter`]
//! with zero heap allocations during audio rendering.

use core::f32::consts::TAU;

use pp_base::SeededRng;

use crate::mixer::SoftLimiter;

/// Default output sample rate in Hz.
pub const DEFAULT_SAMPLE_RATE: f32 = 48_000.0;

/// Default deterministic PRNG seed for noise-based synthesis.
pub const DEFAULT_SYNTH_SEED: u64 = 0x5050_4155_4449_4f37;

/// Maximum simultaneous SFX voices before the oldest voice is stolen.
pub const MAX_SYNTH_VOICES: usize = 24;

/// Built-in procedural sound effect archetypes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProceduralSfxKind {
    /// Quick crisp blade whoosh.
    LightSlash,
    /// Deep wide sweeping swing.
    HeavySwing,
    /// Metallic/wooden impact block ring.
    ShieldBlock,
    /// Bright harmonic metallic parry bell chime.
    ParryChime,
    /// Punchy hit thud with filtered noise crunch.
    HitImpact,
    /// Deep sub-bass stagger shockwave drop.
    StaggerBoom,
    /// Soft cloth rustle for evasive movement.
    DodgeRustle,
    /// Ascending crystalline healing arpeggio.
    HealChime,
    /// Warm harmonic sustained beacon swell.
    BeaconHum,
    /// Short earthy footstep tap.
    Footstep,
    /// Low resonant growl/roar with rumble noise.
    BossRoar,
    /// Shimmering ethereal traversal swell.
    FogTraverse,
}

impl ProceduralSfxKind {
    /// All procedural SFX kinds in canonical order.
    pub const ALL: [Self; 12] = [
        Self::LightSlash,
        Self::HeavySwing,
        Self::ShieldBlock,
        Self::ParryChime,
        Self::HitImpact,
        Self::StaggerBoom,
        Self::DodgeRustle,
        Self::HealChime,
        Self::BeaconHum,
        Self::Footstep,
        Self::BossRoar,
        Self::FogTraverse,
    ];

    /// Total duration of the synthesized envelope in seconds.
    #[inline]
    pub const fn duration_sec(self) -> f32 {
        match self {
            Self::LightSlash => 0.18,
            Self::HeavySwing => 0.42,
            Self::ShieldBlock => 0.24,
            Self::ParryChime => 0.85,
            Self::HitImpact => 0.22,
            Self::StaggerBoom => 0.75,
            Self::DodgeRustle => 0.22,
            Self::HealChime => 0.95,
            Self::BeaconHum => 1.20,
            Self::Footstep => 0.11,
            Self::BossRoar => 1.10,
            Self::FogTraverse => 0.95,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct SynthVoice {
    active: bool,
    kind: ProceduralSfxKind,
    gain: f32,
    pan_left: f32,
    pan_right: f32,
    elapsed_sec: f32,
    duration_sec: f32,
    phase_a: f32,
    phase_b: f32,
    phase_c: f32,
    filter_lp: f32,
    filter_hp: f32,
    prev_noise: f32,
    trigger_seq: u64,
}

impl SynthVoice {
    const INACTIVE: Self = Self {
        active: false,
        kind: ProceduralSfxKind::LightSlash,
        gain: 0.0,
        pan_left: 0.0,
        pan_right: 0.0,
        elapsed_sec: 0.0,
        duration_sec: 0.0,
        phase_a: 0.0,
        phase_b: 0.0,
        phase_c: 0.0,
        filter_lp: 0.0,
        filter_hp: 0.0,
        prev_noise: 0.0,
        trigger_seq: 0,
    };
}

/// Pure-Rust deterministic stereo PCM synthesizer with capped polyphony,
/// tension-reactive 2-stem ambience, and soft peak limiting.
pub struct ProceduralSynth {
    sample_rate: f32,
    inv_sample_rate: f32,
    rng: SeededRng,
    limiter: SoftLimiter,
    voices: [SynthVoice; MAX_SYNTH_VOICES],
    next_seq: u64,
    target_tension: f32,
    current_tension: f32,
    master_volume: f32,
    muted: bool,
    // Stem 1: dark minor drone oscillators (D2/A2/F3 detuned pairs) + 1-pole LP state.
    drone_phases: [f32; 6],
    drone_lfo_phase: f32,
    drone_lp_l: f32,
    drone_lp_r: f32,
    // Stem 2: rhythmic heartbeat/tom + upper formant choir-like pad.
    pulse_clock_sec: f32,
    pulse_phase: f32,
    pad_phases: [f32; 4],
    pad_lfo_phase: f32,
    pad_lp_l: f32,
    pad_lp_r: f32,
}

impl Default for ProceduralSynth {
    #[inline]
    fn default() -> Self {
        Self::new(DEFAULT_SAMPLE_RATE)
    }
}

impl ProceduralSynth {
    /// Creates a new synthesizer configured for `sample_rate` Hz using the default seed.
    #[inline]
    pub fn new(sample_rate: f32) -> Self {
        Self::with_seed(sample_rate, DEFAULT_SYNTH_SEED)
    }

    /// Creates a new synthesizer configured for `sample_rate` Hz and a deterministic seed.
    pub fn with_seed(sample_rate: f32, seed: u64) -> Self {
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 {
            sample_rate
        } else {
            DEFAULT_SAMPLE_RATE
        };
        Self {
            sample_rate: sr,
            inv_sample_rate: 1.0 / sr,
            rng: SeededRng::new(seed),
            limiter: SoftLimiter::default(),
            voices: [SynthVoice::INACTIVE; MAX_SYNTH_VOICES],
            next_seq: 1,
            target_tension: 0.0,
            current_tension: 0.0,
            master_volume: 1.0,
            muted: false,
            drone_phases: [0.0; 6],
            drone_lfo_phase: 0.0,
            drone_lp_l: 0.0,
            drone_lp_r: 0.0,
            pulse_clock_sec: 0.0,
            pulse_phase: 0.0,
            pad_phases: [0.0; 4],
            pad_lfo_phase: 0.0,
            pad_lp_l: 0.0,
            pad_lp_r: 0.0,
        }
    }

    /// Returns the configured sample rate in Hz.
    #[inline]
    pub const fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Returns the number of currently active SFX voices.
    pub fn active_voice_count(&self) -> usize {
        self.voices.iter().filter(|v| v.active).count()
    }

    /// Triggers a procedural sound effect with linear `gain` and stereo `pan` in `[-1.0, 1.0]`.
    ///
    /// When all [`MAX_SYNTH_VOICES`] slots are occupied, the oldest voice is stolen cleanly.
    pub fn trigger_sfx(&mut self, kind: ProceduralSfxKind, gain: f32, pan: f32) {
        let clean_gain = if gain.is_finite() && gain > 0.0 {
            gain.min(4.0)
        } else {
            return;
        };
        let clean_pan = if pan.is_finite() {
            pan.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let angle = (clean_pan + 1.0) * 0.5 * core::f32::consts::FRAC_PI_2;
        let (pan_right, pan_left) = angle.sin_cos();
        self.start_voice(kind, clean_gain, pan_left, pan_right);
    }

    fn start_voice(
        &mut self,
        kind: ProceduralSfxKind,
        clean_gain: f32,
        pan_left: f32,
        pan_right: f32,
    ) {
        let slot = self.find_voice_slot();
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1).max(1);

        if let Some(voice) = self.voices.get_mut(slot) {
            *voice = SynthVoice {
                active: true,
                kind,
                gain: clean_gain,
                pan_left,
                pan_right,
                elapsed_sec: 0.0,
                duration_sec: kind.duration_sec(),
                phase_a: 0.0,
                phase_b: 0.0,
                phase_c: 0.0,
                filter_lp: 0.0,
                filter_hp: 0.0,
                prev_noise: 0.0,
                trigger_seq: seq,
            };
        }
    }

    /// Triggers a spatially attenuated and equal-power panned sound effect.
    ///
    /// Returns `true` when the emitter is audible and triggered, or `false`
    /// if silenced by distance culling or non-positive gain.
    pub fn trigger_spatial_sfx(
        &mut self,
        kind: ProceduralSfxKind,
        listener: &crate::spatial::AudioListener,
        source_pos: pp_base::Vec3,
        params: &crate::spatial::SpatialParams,
        base_gain: f32,
    ) -> bool {
        if !base_gain.is_finite() || base_gain <= 0.0 {
            return false;
        }
        let (pan_left, pan_right, distance_gain) =
            crate::spatial::spatial_pan_and_distance(listener, source_pos, params);
        let eff_gain = base_gain * distance_gain;
        if !eff_gain.is_finite() || eff_gain <= 1.0e-4 {
            return false;
        }
        // The spatial law already computed stereo amplitudes. Apply distance
        // once through the voice gain; clamp tiny endpoint rounding just as
        // compute_spatial_gains does for its public channel multipliers.
        self.start_voice(
            kind,
            eff_gain.min(4.0),
            pan_left.clamp(0.0, 1.0),
            pan_right.clamp(0.0, 1.0),
        );
        true
    }

    /// Sets the target ambient/tension intensity, clamped to `[0.0, 1.0]`.
    #[inline]
    pub fn set_tension(&mut self, tension: f32) {
        self.target_tension = if tension.is_finite() {
            tension.clamp(0.0, 1.0)
        } else {
            0.0
        };
    }

    /// Returns the target tension value in `[0.0, 1.0]`.
    #[inline]
    pub const fn tension(&self) -> f32 {
        self.target_tension
    }

    /// Sets the master output volume multiplier (`0.0..=2.0`).
    #[inline]
    pub fn set_master_volume(&mut self, vol: f32) {
        self.master_volume = if vol.is_finite() {
            vol.clamp(0.0, 2.0)
        } else {
            0.0
        };
    }

    /// Returns the current master volume multiplier.
    #[inline]
    pub const fn master_volume(&self) -> f32 {
        self.master_volume
    }

    /// Enables or disables output muting.
    #[inline]
    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }

    /// Returns `true` when output is muted.
    #[inline]
    pub const fn is_muted(&self) -> bool {
        self.muted
    }

    /// Renders interleaved stereo `f32` PCM (`[L0, R0, L1, R1, ...]`) into `out`.
    ///
    /// Every sample written is strictly finite and bounded to `[-1.0, 1.0]` by
    /// the internal [`SoftLimiter`]. If `out.len()` is odd, the trailing sample
    /// is set to `0.0`.
    pub fn render_interleaved_stereo(&mut self, out: &mut [f32]) {
        let (frames, remainder) = out.as_chunks_mut::<2>();
        let tension_slew = 1.0 - (-self.inv_sample_rate / 0.08).exp();
        let master = if self.muted { 0.0 } else { self.master_volume };

        for frame in frames {
            self.current_tension += (self.target_tension - self.current_tension) * tension_slew;

            let (mut sum_l, mut sum_r) = self.step_ambience();
            for voice in &mut self.voices {
                if !voice.active {
                    continue;
                }
                let noise = next_bipolar(&mut self.rng);
                let sample = step_voice(voice, noise, self.inv_sample_rate);
                sum_l += sample * voice.gain * voice.pan_left;
                sum_r += sample * voice.gain * voice.pan_right;
                voice.elapsed_sec += self.inv_sample_rate;
                if voice.elapsed_sec >= voice.duration_sec {
                    voice.active = false;
                }
            }

            let (l, r) = self.limiter.process_frame(sum_l * master, sum_r * master);
            frame[0] = l.clamp(-1.0, 1.0);
            frame[1] = r.clamp(-1.0, 1.0);
        }

        for rem in remainder {
            *rem = 0.0;
        }
    }

    fn find_voice_slot(&self) -> usize {
        let mut oldest_idx = 0usize;
        let mut oldest_seq = u64::MAX;
        for (idx, voice) in self.voices.iter().enumerate() {
            if !voice.active {
                return idx;
            }
            if voice.trigger_seq < oldest_seq {
                oldest_seq = voice.trigger_seq;
                oldest_idx = idx;
            }
        }
        oldest_idx
    }

    fn step_ambience(&mut self) -> (f32, f32) {
        let dt = self.inv_sample_rate;
        let tension = self.current_tension.clamp(0.0, 1.0);

        // Stem 1: dark D-minor drone (D2, A2, F3 detuned pairs) through gentle 1-pole LP.
        const DRONE_FREQS: [f32; 6] = [73.42, 73.78, 110.0, 109.55, 174.61, 175.12];
        self.drone_lfo_phase = advance_phase(self.drone_lfo_phase, 0.14, dt);
        let lfo = 0.85 + 0.15 * (self.drone_lfo_phase * TAU).sin();
        let mut raw_l = 0.0_f32;
        let mut raw_r = 0.0_f32;
        for (i, freq) in DRONE_FREQS.iter().enumerate() {
            let phase = advance_phase(self.drone_phases[i], *freq, dt);
            self.drone_phases[i] = phase;
            let sine = (phase * TAU).sin();
            let saw = phase * 2.0 - 1.0;
            let osc = sine * 0.65 + saw * 0.35;
            if i % 2 == 0 {
                raw_l += osc;
            } else {
                raw_r += osc;
            }
        }
        let drone_cutoff = 190.0 + 180.0 * tension;
        let drone_alpha = one_pole_alpha(drone_cutoff, dt);
        self.drone_lp_l += drone_alpha * (raw_l * (1.0 / 3.0) - self.drone_lp_l);
        self.drone_lp_r += drone_alpha * (raw_r * (1.0 / 3.0) - self.drone_lp_r);
        let drone_gain = 0.08 * lfo * (1.0 + 0.45 * tension);
        let stem1_l = self.drone_lp_l * drone_gain;
        let stem1_r = self.drone_lp_r * drone_gain;

        // Stem 2: pulsing low tom/heartbeat percussion + upper formant choir-like pad.
        let beat_period = 1.25 - 0.35 * tension; // ~48..66 double-pulse cycles per minute
        self.pulse_clock_sec += dt;
        if self.pulse_clock_sec >= beat_period {
            self.pulse_clock_sec -= beat_period;
        }
        let beat_a = self.pulse_clock_sec;
        let beat_b = (self.pulse_clock_sec - 0.24).max(-1.0);
        let env_a = (-beat_a * 11.0).exp();
        let env_b = if beat_b >= 0.0 {
            0.7 * (-beat_b * 13.0).exp()
        } else {
            0.0
        };
        let pulse_env = (env_a + env_b).min(1.0);
        let pulse_freq = 44.0 + 54.0 * pulse_env;
        self.pulse_phase = advance_phase(self.pulse_phase, pulse_freq, dt);
        let pulse = (self.pulse_phase * TAU).sin() * pulse_env * 0.34 * tension * tension;

        const PAD_FREQS: [f32; 4] = [293.66, 349.23, 440.0, 441.5]; // D4, F4, A4 detuned
        self.pad_lfo_phase = advance_phase(self.pad_lfo_phase, 0.32, dt);
        let vibrato = 1.0 + 0.004 * (self.pad_lfo_phase * TAU).sin();
        let mut pad_l = 0.0_f32;
        let mut pad_r = 0.0_f32;
        for (i, base_freq) in PAD_FREQS.iter().enumerate() {
            let phase = advance_phase(self.pad_phases[i], *base_freq * vibrato, dt);
            self.pad_phases[i] = phase;
            let fundamental = (phase * TAU).sin();
            let formant = (phase * TAU * 2.0).sin() * 0.45 + (phase * TAU * 3.0).sin() * 0.2;
            let voice = (fundamental * 0.6 + formant * 0.4) * 0.5;
            if i % 2 == 0 {
                pad_l += voice;
            } else {
                pad_r += voice;
            }
        }
        let pad_cutoff = 420.0 + 980.0 * tension;
        let pad_alpha = one_pole_alpha(pad_cutoff, dt);
        self.pad_lp_l += pad_alpha * (pad_l - self.pad_lp_l);
        self.pad_lp_r += pad_alpha * (pad_r - self.pad_lp_r);
        let pad_gain = 0.22 * tension;

        (
            stem1_l + pulse + self.pad_lp_l * pad_gain,
            stem1_r + pulse + self.pad_lp_r * pad_gain,
        )
    }
}

#[inline]
fn next_bipolar(rng: &mut SeededRng) -> f32 {
    rng.next_f32() * 2.0 - 1.0
}

#[inline]
fn advance_phase(phase: f32, freq_hz: f32, dt: f32) -> f32 {
    let next = phase + freq_hz * dt;
    next - next.floor()
}

#[inline]
fn one_pole_alpha(cutoff_hz: f32, dt: f32) -> f32 {
    (1.0 - (-TAU * cutoff_hz * dt).exp()).clamp(0.0, 1.0)
}

fn step_voice(v: &mut SynthVoice, noise: f32, dt: f32) -> f32 {
    let t = v.elapsed_sec;
    let norm = (t / v.duration_sec).clamp(0.0, 1.0);

    match v.kind {
        ProceduralSfxKind::LightSlash => {
            let env = smooth_attack_decay(norm, 0.12) * (-norm * 3.5).exp();
            let cutoff = 2600.0 - 1800.0 * norm;
            let lp_alpha = one_pole_alpha(cutoff, dt);
            let hp = noise - v.prev_noise;
            v.prev_noise = noise;
            v.filter_lp += lp_alpha * (hp - v.filter_lp);
            v.phase_a = advance_phase(v.phase_a, 920.0 - 640.0 * norm, dt);
            let edge = (v.phase_a * TAU).sin() * 0.22;
            (v.filter_lp * 0.85 + edge) * env * 0.55
        }
        ProceduralSfxKind::HeavySwing => {
            let env = smooth_attack_decay(norm, 0.18) * (-norm * 2.6).exp();
            let cutoff = 1100.0 - 780.0 * norm;
            let lp_alpha = one_pole_alpha(cutoff, dt);
            v.filter_lp += lp_alpha * (noise - v.filter_lp);
            v.phase_a = advance_phase(v.phase_a, 185.0 - 125.0 * norm, dt);
            let body = (v.phase_a * TAU).sin() * 0.45;
            (v.filter_lp * 0.7 + body) * env * 0.65
        }
        ProceduralSfxKind::ShieldBlock => {
            let env = (-t * 22.0).exp();
            let noise_env = (-t * 58.0).exp();
            v.phase_a = advance_phase(v.phase_a, 290.0, dt);
            v.phase_b = advance_phase(v.phase_b, 712.0, dt);
            let metallic = (v.phase_a * TAU + (v.phase_b * TAU).sin() * 1.4).sin();
            let lp_alpha = one_pole_alpha(1800.0, dt);
            v.filter_lp += lp_alpha * (noise - v.filter_lp);
            (metallic * 0.55 * env + v.filter_lp * 0.65 * noise_env) * 0.65
        }
        ProceduralSfxKind::ParryChime => {
            let env_hi = (-t * 6.5).exp();
            let env_lo = (-t * 3.8).exp();
            v.phase_a = advance_phase(v.phase_a, 1046.5, dt);
            v.phase_b = advance_phase(v.phase_b, 2093.0 * 1.003, dt);
            v.phase_c = advance_phase(v.phase_c, 3140.0 * 0.997, dt);
            let fm = (v.phase_b * TAU).sin() * 2.1 * env_hi;
            let bell = (v.phase_a * TAU + fm).sin() * 0.6 * env_lo
                + (v.phase_b * TAU).sin() * 0.25 * env_hi
                + (v.phase_c * TAU).sin() * 0.15 * env_hi;
            bell * 0.62
        }
        ProceduralSfxKind::HitImpact => {
            let env = (-t * 24.0).exp();
            let freq = 148.0 - 102.0 * (1.0 - (-t * 28.0).exp());
            v.phase_a = advance_phase(v.phase_a, freq, dt);
            let thud = (v.phase_a * TAU).sin() * 0.72 * env;
            let lp_alpha = one_pole_alpha(950.0, dt);
            v.filter_lp += lp_alpha * (noise - v.filter_lp);
            let crunch = v.filter_lp * 0.65 * (-t * 44.0).exp();
            (thud + crunch) * 0.72
        }
        ProceduralSfxKind::StaggerBoom => {
            let env = (-t * 4.2).exp();
            let sub_freq = 28.0 + 72.0 * (-t * 9.5).exp();
            v.phase_a = advance_phase(v.phase_a, sub_freq, dt);
            v.phase_b = advance_phase(v.phase_b, sub_freq * 2.0, dt);
            let sub = (v.phase_a * TAU).sin() * 0.78 + (v.phase_b * TAU).sin() * 0.18;
            let lp_alpha = one_pole_alpha(260.0, dt);
            v.filter_lp += lp_alpha * (noise - v.filter_lp);
            (sub * env + v.filter_lp * 0.55 * (-t * 8.0).exp()) * 0.8
        }
        ProceduralSfxKind::DodgeRustle => {
            let env = smooth_attack_decay(norm, 0.25) * (1.0 - norm);
            let hp = noise - v.prev_noise;
            v.prev_noise = noise;
            let lp_alpha = one_pole_alpha(2200.0, dt);
            v.filter_lp += lp_alpha * (hp - v.filter_lp);
            v.filter_lp * env * 0.42
        }
        ProceduralSfxKind::HealChime => {
            const NOTES: [f32; 4] = [587.33, 739.99, 880.0, 1174.66]; // D5 F#5 A5 D6
            let mut sum = 0.0_f32;
            for (i, freq) in NOTES.iter().enumerate() {
                let start = (i as f32) * 0.11;
                if t >= start {
                    let local_t = t - start;
                    let note_env = (1.0 - (-local_t * 60.0).exp()) * (-local_t * 4.4).exp();
                    let w = local_t * *freq * TAU;
                    sum += (w.sin() * 0.75 + (w * 2.0).sin() * 0.25) * note_env;
                }
            }
            sum * 0.34
        }
        ProceduralSfxKind::BeaconHum => {
            let env = smooth_attack_decay(norm, 0.30) * (1.0 - (norm - 0.65).max(0.0) / 0.35);
            let env = env.clamp(0.0, 1.0);
            v.phase_a = advance_phase(v.phase_a, 110.0, dt);
            v.phase_b = advance_phase(v.phase_b, 164.81, dt);
            v.phase_c = advance_phase(v.phase_c, 220.0 * 1.004, dt);
            let chord = (v.phase_a * TAU).sin() * 0.45
                + (v.phase_b * TAU).sin() * 0.30
                + (v.phase_c * TAU).sin() * 0.25;
            chord * env * 0.42
        }
        ProceduralSfxKind::Footstep => {
            let env = (-t * 46.0).exp();
            v.phase_a = advance_phase(v.phase_a, 96.0 - 44.0 * norm, dt);
            let lp_alpha = one_pole_alpha(520.0, dt);
            v.filter_lp += lp_alpha * (noise - v.filter_lp);
            ((v.phase_a * TAU).sin() * 0.4 + v.filter_lp * 0.75) * env * 0.45
        }
        ProceduralSfxKind::BossRoar => {
            let env = smooth_attack_decay(norm, 0.14) * (-norm * 2.1).exp();
            let base = 68.0 - 22.0 * norm;
            v.phase_a = advance_phase(v.phase_a, base, dt);
            v.phase_b = advance_phase(v.phase_b, base * 1.498, dt);
            let saw = v.phase_a * 2.0 - 1.0;
            let growl = (v.phase_b * TAU + saw * 1.8).sin();
            let lp_alpha = one_pole_alpha(480.0 + 360.0 * (1.0 - norm), dt);
            v.filter_lp += lp_alpha * (noise * 0.8 + growl * 0.65 - v.filter_lp);
            v.filter_hp += one_pole_alpha(40.0, dt) * (v.filter_lp - v.filter_hp);
            (v.filter_lp - v.filter_hp * 0.35) * env * 0.72
        }
        ProceduralSfxKind::FogTraverse => {
            let env = smooth_attack_decay(norm, 0.35) * (1.0 - norm * 0.85);
            v.phase_a = advance_phase(v.phase_a, 523.25 + 110.0 * norm, dt);
            v.phase_b = advance_phase(v.phase_b, 783.99 - 65.0 * norm, dt);
            let shimmer = ((v.phase_a * TAU).sin() + (v.phase_b * TAU).sin()) * 0.28;
            let lp_alpha = one_pole_alpha(900.0 + 1800.0 * norm, dt);
            let hp = noise - v.prev_noise;
            v.prev_noise = noise;
            v.filter_lp += lp_alpha * (hp - v.filter_lp);
            (shimmer + v.filter_lp * 0.38) * env * 0.45
        }
    }
}

#[inline]
fn smooth_attack_decay(norm: f32, attack_frac: f32) -> f32 {
    if norm < attack_frac && attack_frac > 0.0 {
        let u = norm / attack_frac;
        u * u * (3.0 - 2.0 * u)
    } else {
        1.0
    }
}
