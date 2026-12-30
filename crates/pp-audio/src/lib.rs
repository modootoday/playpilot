//! Multi-bus spatial DSP audio mixer, reverb zones, tension-reactive music
//! stems, and headless verification backend for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod abi;
pub mod backend;
#[cfg(feature = "native-audio")]
pub mod cpal_backend;
pub mod mixer;
pub mod spatial;
pub mod synth;
#[cfg(all(target_arch = "wasm32", feature = "web-audio"))]
pub mod web_audio;

pub use abi::{
    AUDIO_C_ABI_VERSION, AudioBackendKind, AudioCAbiVTable, AudioStatus, AudioVoiceParamsC,
};
pub use backend::{
    AudioBackend, MusicStemState, NullAudioBackend, SoundHandle, SoundPlayDesc, SpatialSourceDesc,
    VoiceState,
};
#[cfg(feature = "native-audio")]
pub use cpal_backend::CpalAudioBackend;
pub use mixer::{AudioBus, AudioMixer, BusState, MixerSnapshot, SoftLimiter};
pub use spatial::{
    AudioListener, AudioOcclusionParams, ReverbSample, ReverbZone, SPEED_OF_SOUND_MPS,
    SpatialDspState, SpatialGains, SpatialParams, compute_doppler_ratio, compute_spatial_gains,
    sample_reverb_mix,
};
pub use synth::{
    DEFAULT_SAMPLE_RATE, DEFAULT_SYNTH_SEED, MAX_SYNTH_VOICES, ProceduralSfxKind, ProceduralSynth,
};
#[cfg(all(target_arch = "wasm32", feature = "web-audio"))]
pub use web_audio::WebAudioBackend;
