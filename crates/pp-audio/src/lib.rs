//! Multi-bus spatial DSP audio mixer, reverb zones, tension-reactive music
//! stems, and headless verification backend for the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod backend;
pub mod mixer;
pub mod spatial;

pub use backend::{
    AudioBackend, MusicStemState, NullAudioBackend, SoundHandle, SoundPlayDesc, SpatialSourceDesc,
    VoiceState,
};
pub use mixer::{AudioBus, AudioMixer, BusState, MixerSnapshot, SoftLimiter};
pub use spatial::{
    AudioListener, ReverbSample, ReverbZone, SpatialGains, SpatialParams, compute_spatial_gains,
    sample_reverb_mix,
};
