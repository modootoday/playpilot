//! Live desktop audio output backend powered by `cpal`.
//!
//! Compiled exclusively behind the `native-audio` Cargo feature. If no output
//! device is available or stream creation fails, [`CpalAudioBackend`] degrades
//! silently with [`CpalAudioBackend::is_active`] returning `false`.
//!
//! Note: `cpal::Stream` is not `Send` on all platforms, so keep
//! [`CpalAudioBackend`] on the thread that created it.

use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};

use crate::synth::{DEFAULT_SAMPLE_RATE, ProceduralSfxKind, ProceduralSynth};

const RENDER_CHUNK_FRAMES: usize = 256;

/// Live `cpal` output stream driving a shared [`ProceduralSynth`].
pub struct CpalAudioBackend {
    synth: Arc<Mutex<ProceduralSynth>>,
    _stream: Option<Stream>,
    device_name: String,
    active: bool,
}

impl Default for CpalAudioBackend {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl CpalAudioBackend {
    /// Opens the system default output device and starts rendering procedural audio.
    ///
    /// Never panics: if no output device is present or the stream cannot be built
    /// or started, returns an inactive backend with `is_active() == false`.
    pub fn new() -> Self {
        let fallback = |sample_rate: f32, device_name: String| Self {
            synth: Arc::new(Mutex::new(ProceduralSynth::new(sample_rate))),
            _stream: None,
            device_name,
            active: false,
        };

        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            return fallback(DEFAULT_SAMPLE_RATE, String::new());
        };
        let device_name = device
            .description()
            .map(|desc| desc.to_string())
            .unwrap_or_else(|_| device.to_string());

        let Ok(supported_config) = device.default_output_config() else {
            return fallback(DEFAULT_SAMPLE_RATE, device_name);
        };
        let sample_rate = supported_config.sample_rate() as f32;
        let sample_format = supported_config.sample_format();
        let config: StreamConfig = supported_config.into();
        let channels = usize::from(config.channels);
        if channels == 0 {
            return fallback(sample_rate, device_name);
        }

        let synth = Arc::new(Mutex::new(ProceduralSynth::new(sample_rate)));
        let callback_synth = Arc::clone(&synth);

        let stream_result = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], _| {
                    fill_interleaved(&callback_synth, data, channels, |s| s);
                },
                |_| {},
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    fill_interleaved(&callback_synth, data, channels, f32_to_i16);
                },
                |_| {},
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                config,
                move |data: &mut [u16], _| {
                    fill_interleaved(&callback_synth, data, channels, f32_to_u16);
                },
                |_| {},
                None,
            ),
            _ => {
                return fallback(sample_rate, device_name);
            }
        };

        let Ok(stream) = stream_result else {
            return fallback(sample_rate, device_name);
        };
        if stream.play().is_err() {
            return fallback(sample_rate, device_name);
        }

        Self {
            synth,
            _stream: Some(stream),
            device_name,
            active: true,
        }
    }

    /// Triggers a procedural sound effect on the synthesizer.
    pub fn trigger_sfx(&self, kind: ProceduralSfxKind, gain: f32, pan: f32) {
        let mut synth = self
            .synth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        synth.trigger_sfx(kind, gain, pan);
    }

    /// Sets the ambient/tension intensity in `[0.0, 1.0]`.
    pub fn set_tension(&self, tension: f32) {
        let mut synth = self
            .synth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        synth.set_tension(tension);
    }

    /// Sets the master output volume multiplier.
    pub fn set_master_volume(&self, vol: f32) {
        let mut synth = self
            .synth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        synth.set_master_volume(vol);
    }

    /// Mutes or unmutes audio output.
    pub fn set_muted(&self, muted: bool) {
        let mut synth = self
            .synth
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        synth.set_muted(muted);
    }

    /// Returns `true` when a live output stream is actively running.
    #[inline]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Returns the name/description of the opened output device, if any.
    #[inline]
    pub fn device_name(&self) -> &str {
        &self.device_name
    }
}

fn fill_interleaved<T: Copy + Default>(
    synth: &Arc<Mutex<ProceduralSynth>>,
    out: &mut [T],
    channels: usize,
    convert: impl Fn(f32) -> T,
) {
    let Ok(mut guard) = synth.try_lock() else {
        out.fill(convert(0.0));
        return;
    };

    let mut scratch = [0.0_f32; RENDER_CHUNK_FRAMES * 2];
    let mut frame_offset = 0usize;
    let total_frames = out.len() / channels;

    while frame_offset < total_frames {
        let frames = (total_frames - frame_offset).min(RENDER_CHUNK_FRAMES);
        let stereo_len = frames * 2;
        if let Some(stereo_slice) = scratch.get_mut(..stereo_len) {
            guard.render_interleaved_stereo(stereo_slice);
            for f in 0..frames {
                let left = stereo_slice.get(f * 2).copied().unwrap_or(0.0);
                let right = stereo_slice.get(f * 2 + 1).copied().unwrap_or(0.0);
                let base = (frame_offset + f) * channels;
                if channels == 1 {
                    if let Some(sample) = out.get_mut(base) {
                        *sample = convert(0.5 * (left + right));
                    }
                } else {
                    if let Some(sample_l) = out.get_mut(base) {
                        *sample_l = convert(left);
                    }
                    if let Some(sample_r) = out.get_mut(base + 1) {
                        *sample_r = convert(right);
                    }
                    for ch in 2..channels {
                        if let Some(extra) = out.get_mut(base + ch) {
                            *extra = convert(0.0);
                        }
                    }
                }
            }
        }
        frame_offset += frames;
    }

    let trailing = total_frames * channels;
    if let Some(rem) = out.get_mut(trailing..) {
        rem.fill(convert(0.0));
    }
}

#[inline]
fn f32_to_i16(sample: f32) -> i16 {
    let clamped = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    (clamped * f32::from(i16::MAX)) as i16
}

#[inline]
fn f32_to_u16(sample: f32) -> u16 {
    let clamped = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    ((clamped * 0.5 + 0.5) * f32::from(u16::MAX)) as u16
}
