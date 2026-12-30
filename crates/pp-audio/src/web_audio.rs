//! Browser Web Audio output backend powered by [`ProceduralSynth`].
//!
//! Uses scheduled stereo `AudioBufferSourceNode` lookahead chunks so it runs on
//! `wasm32-unknown-unknown` with zero `unsafe`, zero external JS worklet files,
//! and no COOP/COEP cross-origin isolation requirements.

use wasm_bindgen::JsValue;
use web_sys::AudioContext;

use crate::synth::{DEFAULT_SAMPLE_RATE, ProceduralSfxKind, ProceduralSynth};

const LOOKAHEAD_SEC: f64 = 0.12;
const CHUNK_FRAMES: usize = 1024;
const MAX_CHUNKS_PER_PUMP: usize = 8;

/// Live Web Audio backend driving a pure-Rust [`ProceduralSynth`].
///
/// Construction is lazy and safe before any user gesture. Call [`Self::unlock`]
/// (or [`Self::unlock_and_pump`]) from a pointer/keyboard handler to create and
/// resume the browser [`AudioContext`], then call [`Self::pump`] once per frame
/// to keep the stereo lookahead queue fed.
pub struct WebAudioBackend {
    synth: ProceduralSynth,
    ctx: Option<AudioContext>,
    next_start_time: f64,
    active: bool,
    device_name: String,
    scratch_interleaved: Vec<f32>,
    scratch_left: Vec<f32>,
    scratch_right: Vec<f32>,
}

impl Default for WebAudioBackend {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl WebAudioBackend {
    /// Creates a dormant backend ready to be unlocked on the first user gesture.
    pub fn new() -> Self {
        Self {
            synth: ProceduralSynth::new(DEFAULT_SAMPLE_RATE),
            ctx: None,
            next_start_time: 0.0,
            active: false,
            device_name: "WebAudio (pending user gesture)".to_owned(),
            scratch_interleaved: vec![0.0_f32; CHUNK_FRAMES * 2],
            scratch_left: vec![0.0_f32; CHUNK_FRAMES],
            scratch_right: vec![0.0_f32; CHUNK_FRAMES],
        }
    }

    /// Lazily creates the [`AudioContext`] if needed and requests `resume()`.
    ///
    /// Safe to call repeatedly and never fails or panics when autoplay policies
    /// keep the context suspended prior to a user gesture.
    pub fn unlock(&mut self) {
        if self.ctx.is_none()
            && let Ok(ctx) = AudioContext::new()
        {
            let ctx_sr = ctx.sample_rate();
            if ctx_sr.is_finite() && ctx_sr > 0.0 && (ctx_sr - self.synth.sample_rate()).abs() > 1.0
            {
                let tension = self.synth.tension();
                let master_volume = self.synth.master_volume();
                let muted = self.synth.is_muted();
                let mut rebuilt = ProceduralSynth::new(ctx_sr);
                rebuilt.set_tension(tension);
                rebuilt.set_master_volume(master_volume);
                rebuilt.set_muted(muted);
                self.synth = rebuilt;
            }
            self.device_name = format!("WebAudio ({ctx_sr:.0} Hz)");
            self.next_start_time = ctx.current_time();
            self.ctx = Some(ctx);
        }

        if let Some(ctx) = &self.ctx {
            let _ = ctx.resume();
            self.active = is_context_running(ctx);
        }
    }

    /// Convenience helper calling [`Self::unlock`] followed by [`Self::pump`].
    pub fn unlock_and_pump(&mut self) {
        self.unlock();
        self.pump();
    }

    /// Schedules stereo PCM lookahead chunks up to ~120 ms ahead of playback time.
    pub fn pump(&mut self) {
        let Some(ctx) = self.ctx.clone() else {
            self.active = false;
            return;
        };

        self.active = is_context_running(&ctx);
        if !self.active {
            return;
        }

        let now = ctx.current_time();
        let sample_rate = ctx.sample_rate();
        if !now.is_finite() || !sample_rate.is_finite() || sample_rate <= 0.0 {
            return;
        }

        let chunk_duration = (CHUNK_FRAMES as f64) / f64::from(sample_rate);
        if self.next_start_time < now {
            self.next_start_time = now + 0.01;
        }

        let destination = ctx.destination();
        let mut scheduled = 0usize;
        while self.next_start_time < now + LOOKAHEAD_SEC && scheduled < MAX_CHUNKS_PER_PUMP {
            self.synth
                .render_interleaved_stereo(&mut self.scratch_interleaved);
            for (idx, frame) in self
                .scratch_interleaved
                .as_chunks::<2>()
                .0
                .iter()
                .enumerate()
            {
                if let Some(left) = self.scratch_left.get_mut(idx) {
                    *left = frame[0];
                }
                if let Some(right) = self.scratch_right.get_mut(idx) {
                    *right = frame[1];
                }
            }

            let Ok(buffer) = ctx.create_buffer(2, CHUNK_FRAMES as u32, sample_rate) else {
                break;
            };
            if buffer.copy_to_channel(&self.scratch_left, 0).is_err()
                || buffer.copy_to_channel(&self.scratch_right, 1).is_err()
            {
                break;
            }

            let Ok(source) = ctx.create_buffer_source() else {
                break;
            };
            source.set_buffer(Some(&buffer));
            if source.connect_with_audio_node(&destination).is_err() {
                break;
            }
            if source.start_with_when(self.next_start_time).is_err() {
                break;
            }

            self.next_start_time += chunk_duration;
            scheduled += 1;
        }
    }

    /// Triggers a procedural sound effect on the synthesizer.
    pub fn trigger_sfx(&mut self, kind: ProceduralSfxKind, gain: f32, pan: f32) {
        self.synth.trigger_sfx(kind, gain, pan);
    }

    /// Triggers a spatially attenuated and panned procedural sound effect.
    pub fn trigger_spatial_sfx(
        &mut self,
        kind: ProceduralSfxKind,
        listener: &crate::spatial::AudioListener,
        source_pos: pp_base::Vec3,
        params: &crate::spatial::SpatialParams,
        base_gain: f32,
    ) -> bool {
        self.synth
            .trigger_spatial_sfx(kind, listener, source_pos, params, base_gain)
    }

    /// Sets the ambient/tension intensity in `[0.0, 1.0]`.
    pub fn set_tension(&mut self, tension: f32) {
        self.synth.set_tension(tension);
    }

    /// Sets the master output volume multiplier.
    pub fn set_master_volume(&mut self, vol: f32) {
        self.synth.set_master_volume(vol);
    }

    /// Mutes or unmutes audio output.
    pub fn set_muted(&mut self, muted: bool) {
        self.synth.set_muted(muted);
    }

    /// Returns `true` when the browser `AudioContext` is running.
    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Returns a human-readable descriptor for the backend state.
    #[inline]
    pub fn device_name(&self) -> &str {
        &self.device_name
    }
}

fn is_context_running(ctx: &AudioContext) -> bool {
    js_sys::Reflect::get(ctx.as_ref(), &JsValue::from_str("state"))
        .ok()
        .and_then(|value| value.as_string())
        .is_some_and(|state| state == "running")
}
