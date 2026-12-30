//! `#[repr(C)]` C-ABI descriptors, status codes, and vtable layout for swappable
//! audio backends (null, `cpal`, Web Audio, or native C/C++ middleware plugins).

use core::ffi::c_void;
use core::mem::size_of;

use pp_base::{EngineError, EngineResult};

/// Current C-ABI contract version for [`AudioCAbiVTable`].
pub const AUDIO_C_ABI_VERSION: u32 = 1;

/// Identifies the concrete audio backend powering playback or mixing.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum AudioBackendKind {
    /// Silent deterministic headless backend for testing and CI.
    #[default]
    Null = 0,
    /// Native desktop audio output stream via `cpal`.
    Cpal = 1,
    /// Browser Web Audio API lookahead scheduler backend.
    WebAudio = 2,
    /// External native C/C++ audio middleware plugin connected via C-ABI.
    Plugin = 3,
}

/// Status code returned across the C-ABI audio boundary.
#[repr(u32)]
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum AudioStatus {
    /// Operation completed successfully.
    #[default]
    Ok = 0,
    /// One or more descriptor fields or pointers were invalid.
    InvalidArgument = 1,
    /// Sound handle was invalid, stale, or already stopped.
    InvalidHandle = 2,
    /// Voice pool or internal table reached its capacity limit.
    OutOfCapacity = 3,
    /// Requested operation is not supported by the active backend.
    Unsupported = 4,
    /// Audio hardware device is unavailable or suspended.
    DeviceUnavailable = 5,
    /// Unexpected internal backend failure.
    InternalError = 6,
}

impl AudioStatus {
    /// Returns `true` when the status represents success.
    #[inline]
    pub const fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }

    /// Converts this status code into an [`EngineResult`].
    pub fn into_result(self, context: &str) -> EngineResult<()> {
        match self {
            Self::Ok => Ok(()),
            Self::InvalidArgument => Err(EngineError::InvalidArgument(context.to_owned())),
            Self::InvalidHandle => Err(EngineError::NotFound(context.to_owned())),
            Self::OutOfCapacity => Err(EngineError::OutOfCapacity(context.to_owned())),
            Self::Unsupported => Err(EngineError::InvalidArgument(format!(
                "unsupported: {context}"
            ))),
            Self::DeviceUnavailable => Err(EngineError::Io(context.to_owned())),
            Self::InternalError => Err(EngineError::Internal(context.to_owned())),
        }
    }
}

/// C-ABI voice playback parameter block with zero implicit padding.
#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct AudioVoiceParamsC {
    /// Linear gain multiplier (`>= 0.0`).
    pub gain: f32,
    /// Stereo pan in `[-1.0, 1.0]`.
    pub pan: f32,
    /// Pitch ratio (`> 0.0`, where `1.0` is nominal pitch).
    pub pitch: f32,
    /// Wet reverb send multiplier in `[0.0, 1.0]`.
    pub reverb_send: f32,
    /// Zero-based mixer bus index (`0..AudioBus::COUNT`).
    pub bus_index: u32,
    /// Looping flag (`0` = one-shot, `1` = looping).
    pub looping: u8,
    /// Explicit alignment padding; must be zero.
    pub reserved: [u8; 3],
}

impl Default for AudioVoiceParamsC {
    fn default() -> Self {
        Self {
            gain: 1.0,
            pan: 0.0,
            pitch: 1.0,
            reverb_send: 0.0,
            bus_index: 2,
            looping: 0,
            reserved: [0; 3],
        }
    }
}

impl AudioVoiceParamsC {
    /// Validates numeric ranges and C-ABI boolean/padding invariants.
    pub fn validate(&self) -> EngineResult<()> {
        if !self.gain.is_finite() || self.gain < 0.0 {
            return Err(EngineError::InvalidArgument(
                "audio voice gain must be finite and >= 0".to_owned(),
            ));
        }
        if !self.pan.is_finite() || !(-1.0..=1.0).contains(&self.pan) {
            return Err(EngineError::InvalidArgument(
                "audio voice pan must be finite and within [-1.0, 1.0]".to_owned(),
            ));
        }
        if !self.pitch.is_finite() || self.pitch <= 0.0 {
            return Err(EngineError::InvalidArgument(
                "audio voice pitch must be finite and > 0".to_owned(),
            ));
        }
        if !self.reverb_send.is_finite() || !(0.0..=1.0).contains(&self.reverb_send) {
            return Err(EngineError::InvalidArgument(
                "audio voice reverb_send must be finite and within [0.0, 1.0]".to_owned(),
            ));
        }
        if self.bus_index as usize >= crate::mixer::AudioBus::COUNT {
            return Err(EngineError::InvalidArgument(
                "audio voice bus_index out of range".to_owned(),
            ));
        }
        if self.looping > 1 {
            return Err(EngineError::InvalidArgument(
                "audio voice looping flag must be 0 or 1".to_owned(),
            ));
        }
        if self.reserved != [0; 3] {
            return Err(EngineError::InvalidArgument(
                "audio voice reserved padding must be zero".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Function-pointer table exposing a foreign C/C++ audio backend across the C-ABI seam.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct AudioCAbiVTable {
    /// Must equal [`AUDIO_C_ABI_VERSION`].
    pub abi_version: u32,
    /// Must equal `size_of::<AudioCAbiVTable>() as u32`.
    pub struct_size: u32,
    /// Opaque backend instance pointer passed as the first argument to every hook.
    pub user_data: *mut c_void,
    /// Releases the foreign backend instance.
    pub destroy_backend: Option<unsafe extern "C" fn(user_data: *mut c_void)>,
    /// Starts playback of a sound asset identified by `sound_id`.
    pub play_sound: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            sound_id: u64,
            params: *const AudioVoiceParamsC,
            out_handle: *mut u64,
        ) -> AudioStatus,
    >,
    /// Stops an active voice handle.
    pub stop_sound:
        Option<unsafe extern "C" fn(user_data: *mut c_void, handle: u64) -> AudioStatus>,
    /// Updates the 3D listener basis `[pos, forward, up]`.
    pub set_listener: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            pos: *const [f32; 3],
            forward: *const [f32; 3],
            up: *const [f32; 3],
        ) -> AudioStatus,
    >,
    /// Sets linear gain and mute flag (`0`/`1`) on a mixer bus index.
    pub set_bus_gain: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            bus_index: u32,
            gain: f32,
            muted: u8,
        ) -> AudioStatus,
    >,
    /// Renders `frame_count` interleaved stereo `f32` frames into `out_pcm`.
    pub mix_interleaved: Option<
        unsafe extern "C" fn(
            user_data: *mut c_void,
            out_pcm: *mut f32,
            frame_count: u32,
        ) -> AudioStatus,
    >,
    /// Returns the number of currently active voices.
    pub active_voice_count: Option<unsafe extern "C" fn(user_data: *const c_void) -> u32>,
}

impl AudioCAbiVTable {
    /// Returns an unpopulated vtable initialized with the current ABI version and struct size.
    pub const fn empty() -> Self {
        Self {
            abi_version: AUDIO_C_ABI_VERSION,
            struct_size: size_of::<Self>() as u32,
            user_data: core::ptr::null_mut(),
            destroy_backend: None,
            play_sound: None,
            stop_sound: None,
            set_listener: None,
            set_bus_gain: None,
            mix_interleaved: None,
            active_voice_count: None,
        }
    }

    /// Validates that the vtable header matches this crate's ABI version and struct size.
    #[inline]
    pub const fn is_header_valid(&self) -> bool {
        self.abi_version == AUDIO_C_ABI_VERSION && self.struct_size as usize == size_of::<Self>()
    }

    /// Returns `true` when the header is valid and all 7 callback slots are populated.
    #[inline]
    pub const fn is_complete(&self) -> bool {
        self.is_header_valid()
            && self.destroy_backend.is_some()
            && self.play_sound.is_some()
            && self.stop_sound.is_some()
            && self.set_listener.is_some()
            && self.set_bus_gain.is_some()
            && self.mix_interleaved.is_some()
            && self.active_voice_count.is_some()
    }

    /// Validates header version, struct size, and presence of every required callback slot.
    pub fn validate(&self) -> EngineResult<()> {
        if self.abi_version != AUDIO_C_ABI_VERSION {
            return Err(EngineError::InvalidArgument(format!(
                "audio C-ABI version mismatch: expected {AUDIO_C_ABI_VERSION}, got {}",
                self.abi_version
            )));
        }
        if self.struct_size as usize != size_of::<Self>() {
            return Err(EngineError::InvalidArgument(format!(
                "audio C-ABI struct size mismatch: expected {}, got {}",
                size_of::<Self>(),
                self.struct_size
            )));
        }
        let checks: [(&str, bool); 7] = [
            ("destroy_backend", self.destroy_backend.is_some()),
            ("play_sound", self.play_sound.is_some()),
            ("stop_sound", self.stop_sound.is_some()),
            ("set_listener", self.set_listener.is_some()),
            ("set_bus_gain", self.set_bus_gain.is_some()),
            ("mix_interleaved", self.mix_interleaved.is_some()),
            ("active_voice_count", self.active_voice_count.is_some()),
        ];
        for (name, present) in checks {
            if !present {
                return Err(EngineError::InvalidArgument(format!(
                    "audio C-ABI vtable missing required slot '{name}'"
                )));
            }
        }
        Ok(())
    }
}
