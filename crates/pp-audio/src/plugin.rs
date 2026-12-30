//! Dynamic OS shared-library loader for foreign C-ABI `pp-audio` plug-ins.
//!
//! All `unsafe` FFI code inside `pp-audio` is strictly isolated in this module
//! behind the opt-in `c-abi-plugin` Cargo feature; default builds keep
//! `#![forbid(unsafe_code)]`.

#![expect(
    unsafe_code,
    reason = "dynamic OS shared-library loading and foreign C-ABI vtable dispatch"
)]

use std::path::Path;

use pp_base::{EngineError, EngineResult, SlotMap, Vec3};

use crate::abi::{AudioBackendKind, AudioCAbiVTable, AudioStatus, AudioVoiceParamsC};
use crate::backend::{
    AudioBackend, DEFAULT_STEM_FADE_RATE, MusicStemState, SoundHandle, SoundPlayDesc, VoiceState,
};
use crate::mixer::{AudioBus, AudioMixer, validate_gain};
use crate::spatial::{
    AudioListener, ReverbSample, ReverbZone, SpatialGains, compute_spatial_gains, sample_reverb_mix,
};

/// Default exported C entry point symbol resolved inside audio plug-in libraries.
pub const AUDIO_PLUGIN_CREATE_SYMBOL: &str = "playpilot_audio_create_vtable";

/// C entry point signature exported by dynamic `pp-audio` plug-in libraries.
pub type AudioPluginCreateFn =
    unsafe extern "C" fn(out_vtable: *mut AudioCAbiVTable) -> AudioStatus;

#[cfg(windows)]
mod os_lib {
    use std::ffi::{CString, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use pp_base::{EngineError, EngineResult};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const i8) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
    }

    pub struct SharedLibrary {
        handle: *mut c_void,
    }

    // SAFETY: An OS module handle obtained from `LoadLibraryW` can be moved across threads
    // and freed from whichever thread drops the owning `SharedLibrary`.
    unsafe impl Send for SharedLibrary {}

    impl SharedLibrary {
        pub fn open(path: &Path) -> EngineResult<Self> {
            let wide: Vec<u16> = path
                .as_os_str()
                .encode_wide()
                .chain(core::iter::once(0))
                .collect();
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 path string.
            let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
            if handle.is_null() {
                return Err(EngineError::Io(format!(
                    "failed to load audio plugin library '{}'",
                    path.display()
                )));
            }
            Ok(Self { handle })
        }

        pub fn symbol(&self, name: &str) -> EngineResult<*mut c_void> {
            let cname = CString::new(name).map_err(|_| {
                EngineError::InvalidArgument(format!("invalid symbol name '{name}'"))
            })?;
            // SAFETY: `self.handle` is a live module handle and `cname` is NUL-terminated ASCII.
            let sym = unsafe { GetProcAddress(self.handle, cname.as_ptr()) };
            if sym.is_null() {
                return Err(EngineError::NotFound(format!(
                    "missing symbol '{name}' in audio plugin library"
                )));
            }
            Ok(sym)
        }
    }

    impl Drop for SharedLibrary {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` is owned exclusively by this `SharedLibrary` instance.
                unsafe {
                    let _ = FreeLibrary(self.handle);
                }
                self.handle = core::ptr::null_mut();
            }
        }
    }
}

#[cfg(unix)]
mod os_lib {
    use std::ffi::{CString, c_char, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use pp_base::{EngineError, EngineResult};

    const RTLD_NOW: i32 = 2;
    #[cfg(target_os = "macos")]
    const RTLD_LOCAL: i32 = 0x4;
    #[cfg(not(target_os = "macos"))]
    const RTLD_LOCAL: i32 = 0x0;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: i32) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> i32;
    }

    pub struct SharedLibrary {
        handle: *mut c_void,
    }

    // SAFETY: POSIX `dlopen` handles may be transferred across threads and released on drop.
    unsafe impl Send for SharedLibrary {}

    impl SharedLibrary {
        pub fn open(path: &Path) -> EngineResult<Self> {
            let cpath = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
                EngineError::InvalidArgument(format!(
                    "audio plugin path '{}' contains NUL",
                    path.display()
                ))
            })?;
            // SAFETY: `cpath` is a valid NUL-terminated filesystem path.
            let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
            if handle.is_null() {
                return Err(EngineError::Io(format!(
                    "failed to load audio plugin library '{}'",
                    path.display()
                )));
            }
            Ok(Self { handle })
        }

        pub fn symbol(&self, name: &str) -> EngineResult<*mut c_void> {
            let cname = CString::new(name).map_err(|_| {
                EngineError::InvalidArgument(format!("invalid symbol name '{name}'"))
            })?;
            // SAFETY: `self.handle` is a live `dlopen` handle and `cname` is NUL-terminated.
            let sym = unsafe { dlsym(self.handle, cname.as_ptr()) };
            if sym.is_null() {
                return Err(EngineError::NotFound(format!(
                    "missing symbol '{name}' in audio plugin library"
                )));
            }
            Ok(sym)
        }
    }

    impl Drop for SharedLibrary {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                // SAFETY: `self.handle` is owned exclusively by this `SharedLibrary` instance.
                unsafe {
                    let _ = dlclose(self.handle);
                }
                self.handle = core::ptr::null_mut();
            }
        }
    }
}

struct PluginVoiceRecord {
    foreign_handle: u64,
    state: VoiceState,
}

/// Live foreign audio DSP backend loaded dynamically from an OS shared library
/// (`.dll` / `.so` / `.dylib`) conforming to [`AudioCAbiVTable`].
pub struct CAbiAudioPlugin {
    vtable: AudioCAbiVTable,
    mixer: AudioMixer,
    voices: SlotMap<PluginVoiceRecord>,
    listener: AudioListener,
    reverb_zones: Vec<ReverbZone>,
    current_stems: MusicStemState,
    target_stems: MusicStemState,
    shut_down: bool,
    // Declared last so `destroy_backend` executes strictly before unloading the OS module.
    _library: os_lib::SharedLibrary,
}

// SAFETY: `AudioBackend` mutations require `&mut self`, and `CAbiAudioPlugin` owns both
// its foreign `user_data` backend pointer and OS shared-library handle exclusively.
unsafe impl Send for CAbiAudioPlugin {}

impl CAbiAudioPlugin {
    /// Loads an audio plug-in library and resolves [`AUDIO_PLUGIN_CREATE_SYMBOL`].
    pub fn load(path: impl AsRef<Path>) -> EngineResult<Self> {
        Self::load_with_symbol(path, AUDIO_PLUGIN_CREATE_SYMBOL)
    }

    /// Loads an audio plug-in library and resolves a custom C entry point `symbol`.
    pub fn load_with_symbol(path: impl AsRef<Path>, symbol: &str) -> EngineResult<Self> {
        let library = os_lib::SharedLibrary::open(path.as_ref())?;
        let sym = library.symbol(symbol)?;
        // SAFETY: The caller specifies a plug-in exporting `AudioPluginCreateFn`.
        let create_fn: AudioPluginCreateFn = unsafe { core::mem::transmute(sym) };

        let mut vtable = AudioCAbiVTable::empty();
        // SAFETY: `vtable` is a valid, properly aligned writable `AudioCAbiVTable`.
        let status = unsafe { create_fn(&mut vtable) };
        status.into_result("create audio plugin vtable")?;
        if let Err(err) = vtable.validate() {
            if let Some(destroy) = vtable.destroy_backend {
                // SAFETY: The plug-in initialized `vtable.user_data` before returning `Ok`.
                unsafe {
                    destroy(vtable.user_data);
                }
            }
            return Err(err);
        }

        Ok(Self {
            vtable,
            mixer: AudioMixer::new(),
            voices: SlotMap::new(),
            listener: AudioListener::default(),
            reverb_zones: Vec::new(),
            current_stems: MusicStemState::default(),
            target_stems: MusicStemState::default(),
            shut_down: false,
            _library: library,
        })
    }

    /// Returns a read-only view of the validated [`AudioCAbiVTable`].
    #[inline]
    pub const fn vtable(&self) -> &AudioCAbiVTable {
        &self.vtable
    }

    /// Returns [`AudioBackendKind::Plugin`].
    #[inline]
    pub const fn backend_kind(&self) -> AudioBackendKind {
        AudioBackendKind::Plugin
    }

    /// Queries the foreign backend's live active voice counter.
    pub fn foreign_active_voice_count(&self) -> u32 {
        if let Some(f) = self.vtable.active_voice_count {
            // SAFETY: `self.vtable` is validated and `user_data` is live.
            unsafe { f(self.vtable.user_data) }
        } else {
            0
        }
    }

    /// Synchronizes all bus gains and mute flags from [`AudioMixer`] into the foreign plug-in.
    fn sync_bus_gains(&mut self) -> EngineResult<()> {
        let Some(f) = self.vtable.set_bus_gain else {
            return Err(EngineError::Internal("missing set_bus_gain hook".into()));
        };
        for bus in AudioBus::ALL {
            let state = self.mixer.bus_state(bus);
            // SAFETY: `self.vtable` is validated and owns `user_data`.
            let status = unsafe {
                f(
                    self.vtable.user_data,
                    bus.index() as u32,
                    state.volume,
                    u8::from(state.muted),
                )
            };
            status.into_result("set_bus_gain")?;
        }
        Ok(())
    }

    /// Renders interleaved stereo `f32` PCM frames through the foreign DSP plug-in.
    pub fn mix_interleaved(&mut self, out_pcm: &mut [f32]) -> EngineResult<()> {
        if out_pcm.is_empty() || !out_pcm.len().is_multiple_of(2) {
            return Err(EngineError::InvalidArgument(
                "out_pcm must have a non-zero even sample count".to_owned(),
            ));
        }
        self.sync_bus_gains()?;
        let Some(f) = self.vtable.mix_interleaved else {
            return Err(EngineError::Internal("missing mix_interleaved hook".into()));
        };
        let frame_count = u32::try_from(out_pcm.len() / 2).map_err(|_| {
            EngineError::InvalidArgument("out_pcm frame count overflows u32".into())
        })?;
        // SAFETY: `out_pcm` holds `frame_count * 2` writable `f32` samples for this call.
        let status = unsafe { f(self.vtable.user_data, out_pcm.as_mut_ptr(), frame_count) };
        status.into_result("mix_interleaved")
    }

    fn stop_foreign(&mut self, foreign_handle: u64) -> EngineResult<()> {
        let Some(f) = self.vtable.stop_sound else {
            return Err(EngineError::Internal("missing stop_sound hook".into()));
        };
        // SAFETY: `self.vtable` is validated and owns `user_data`.
        let status = unsafe { f(self.vtable.user_data, foreign_handle) };
        status.into_result("stop_sound")
    }
}

impl Drop for CAbiAudioPlugin {
    fn drop(&mut self) {
        if let Some(destroy) = self.vtable.destroy_backend {
            // SAFETY: `self._library` is declared after `vtable` and stays loaded during drop.
            unsafe {
                destroy(self.vtable.user_data);
            }
            self.vtable.user_data = core::ptr::null_mut();
        }
    }
}

impl AudioBackend for CAbiAudioPlugin {
    fn play(&mut self, desc: &SoundPlayDesc) -> EngineResult<SoundHandle> {
        if self.shut_down {
            return Err(EngineError::Internal("audio backend is shut down".into()));
        }
        desc.validate()?;
        let (spatial_gains, reverb) = match &desc.spatial {
            Some(s) => (
                compute_spatial_gains(&self.listener, s.position, &s.params),
                sample_reverb_mix(s.position, &self.reverb_zones),
            ),
            None => (
                SpatialGains {
                    left: 1.0,
                    right: 1.0,
                    distance_gain: 1.0,
                },
                ReverbSample::default(),
            ),
        };
        let pan = (spatial_gains.right - spatial_gains.left).clamp(-1.0, 1.0);
        let params = AudioVoiceParamsC {
            gain: desc.gain * spatial_gains.distance_gain,
            pan,
            pitch: 1.0,
            reverb_send: reverb.wet_mix.clamp(0.0, 1.0),
            bus_index: desc.bus.index() as u32,
            looping: u8::from(desc.looping),
            reserved: [0; 3],
        };
        params.validate()?;

        let Some(f) = self.vtable.play_sound else {
            return Err(EngineError::Internal("missing play_sound hook".into()));
        };
        let mut foreign_handle = 0u64;
        // SAFETY: `params` and `foreign_handle` are valid for this synchronous call.
        let status = unsafe {
            f(
                self.vtable.user_data,
                desc.asset_id,
                &params,
                &mut foreign_handle,
            )
        };
        status.into_result("play_sound")?;

        let bus_gain = self.mixer.effective_gain(desc.bus);
        let state = VoiceState {
            asset_id: desc.asset_id,
            bus: desc.bus,
            gain: desc.gain,
            looping: desc.looping,
            duration_sec: desc.duration_sec,
            elapsed_sec: 0.0,
            paused: false,
            spatial: desc.spatial,
            spatial_gains,
            effective_left_gain: desc.gain * spatial_gains.left * bus_gain,
            effective_right_gain: desc.gain * spatial_gains.right * bus_gain,
            reverb,
        };
        let handle = match self.voices.insert(PluginVoiceRecord {
            foreign_handle,
            state,
        }) {
            Ok(h) => h,
            Err(err) => {
                let _ = self.stop_foreign(foreign_handle);
                return Err(err);
            }
        };
        Ok(pp_base::Handle::new(handle.index(), handle.generation()))
    }

    fn stop(&mut self, handle: SoundHandle) -> EngineResult<()> {
        let key = pp_base::Handle::new(handle.index(), handle.generation());
        let Some(rec) = self.voices.remove(key) else {
            return Err(EngineError::NotFound(
                "audio voice handle is invalid or already stopped".to_owned(),
            ));
        };
        self.stop_foreign(rec.foreign_handle)
    }

    fn stop_all(&mut self) {
        let keys: Vec<_> = self.voices.iter().map(|(h, _)| h).collect();
        for key in keys {
            if let Some(rec) = self.voices.remove(key) {
                let _ = self.stop_foreign(rec.foreign_handle);
            }
        }
    }

    fn set_paused(&mut self, handle: SoundHandle, paused: bool) -> EngineResult<()> {
        let key = pp_base::Handle::new(handle.index(), handle.generation());
        let Some(rec) = self.voices.get_mut(key) else {
            return Err(EngineError::NotFound(
                "audio voice handle is invalid".to_owned(),
            ));
        };
        rec.state.paused = paused;
        Ok(())
    }

    fn set_voice_gain(&mut self, handle: SoundHandle, gain: f32) -> EngineResult<()> {
        validate_gain(gain, "voice gain")?;
        let key = pp_base::Handle::new(handle.index(), handle.generation());
        let Some(rec) = self.voices.get_mut(key) else {
            return Err(EngineError::NotFound(
                "audio voice handle is invalid".to_owned(),
            ));
        };
        rec.state.gain = gain;
        Ok(())
    }

    fn set_voice_position(&mut self, handle: SoundHandle, position: Vec3) -> EngineResult<()> {
        if !position.is_finite() {
            return Err(EngineError::InvalidArgument(
                "voice position must be finite".to_owned(),
            ));
        }
        let key = pp_base::Handle::new(handle.index(), handle.generation());
        let Some(rec) = self.voices.get_mut(key) else {
            return Err(EngineError::NotFound(
                "audio voice handle is invalid".to_owned(),
            ));
        };
        let Some(spatial) = rec.state.spatial.as_mut() else {
            return Err(EngineError::InvalidArgument(
                "cannot move a non-spatial 2D voice".to_owned(),
            ));
        };
        spatial.position = position;
        rec.state.spatial_gains = compute_spatial_gains(&self.listener, position, &spatial.params);
        rec.state.reverb = sample_reverb_mix(position, &self.reverb_zones);
        Ok(())
    }

    fn set_listener(&mut self, listener: AudioListener) {
        self.listener = listener;
        let pos = [
            listener.position.x,
            listener.position.y,
            listener.position.z,
        ];
        let fwd = [listener.forward.x, listener.forward.y, listener.forward.z];
        let up = [listener.up.x, listener.up.y, listener.up.z];
        if let Some(f) = self.vtable.set_listener {
            // SAFETY: `self.vtable` is validated and arrays remain live for the call.
            let _ = unsafe { f(self.vtable.user_data, &pos, &fwd, &up) };
        }
    }

    fn set_reverb_zones(&mut self, zones: Vec<ReverbZone>) -> EngineResult<()> {
        for zone in &zones {
            zone.validate()?;
        }
        self.reverb_zones = zones;
        Ok(())
    }

    fn set_music_tension(&mut self, tension: f32) -> EngineResult<()> {
        if !tension.is_finite() {
            return Err(EngineError::InvalidArgument(
                "music tension must be finite".to_owned(),
            ));
        }
        self.target_stems = MusicStemState::from_tension(tension);
        Ok(())
    }

    fn music_stems(&self) -> MusicStemState {
        self.current_stems
    }

    fn mixer(&self) -> &AudioMixer {
        &self.mixer
    }

    fn mixer_mut(&mut self) -> &mut AudioMixer {
        &mut self.mixer
    }

    fn tick(&mut self, dt_sec: f32) -> EngineResult<()> {
        if !dt_sec.is_finite() || dt_sec < 0.0 {
            return Err(EngineError::InvalidArgument(format!(
                "audio tick dt_sec must be finite and >= 0, got {dt_sec}"
            )));
        }
        self.sync_bus_gains()?;
        self.current_stems
            .move_towards(self.target_stems, dt_sec, DEFAULT_STEM_FADE_RATE);

        let mut expired = Vec::new();
        for (key, rec) in self.voices.iter_mut() {
            if !rec.state.paused {
                rec.state.elapsed_sec += dt_sec;
            }
            if let Some(spatial) = &rec.state.spatial {
                rec.state.spatial_gains =
                    compute_spatial_gains(&self.listener, spatial.position, &spatial.params);
                rec.state.reverb = sample_reverb_mix(spatial.position, &self.reverb_zones);
            }
            let bus_gain = self.mixer.effective_gain(rec.state.bus);
            rec.state.effective_left_gain =
                rec.state.gain * rec.state.spatial_gains.left * bus_gain;
            rec.state.effective_right_gain =
                rec.state.gain * rec.state.spatial_gains.right * bus_gain;

            if !rec.state.looping
                && let Some(dur) = rec.state.duration_sec
                && rec.state.elapsed_sec >= dur
            {
                expired.push(key);
            }
        }
        for key in expired {
            if let Some(rec) = self.voices.remove(key) {
                let _ = self.stop_foreign(rec.foreign_handle);
            }
        }
        Ok(())
    }

    fn active_voice_count(&self) -> usize {
        self.voices.len()
    }

    fn is_playing(&self, handle: SoundHandle) -> bool {
        let key = pp_base::Handle::new(handle.index(), handle.generation());
        self.voices.get(key).is_some()
    }

    fn shutdown(&mut self) {
        self.stop_all();
        self.shut_down = true;
    }
}
