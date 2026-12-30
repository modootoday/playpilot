//! C-ABI layout and vtable conformance tests for `pp-audio`.

#![forbid(unsafe_code)]

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};

use pp_audio::{
    AUDIO_C_ABI_VERSION, AudioBackendKind, AudioCAbiVTable, AudioStatus, AudioVoiceParamsC,
};
use pp_base::{EngineError, EngineResult};

fn assert_no_implicit_padding(type_name: &str, total_size: usize, fields: &[(usize, usize)]) {
    let mut cursor = 0usize;
    for &(offset, field_size) in fields {
        assert_eq!(
            offset, cursor,
            "{type_name} has implicit padding before offset {offset} (expected {cursor})"
        );
        cursor += field_size;
    }
    assert_eq!(
        cursor, total_size,
        "{type_name} has trailing implicit padding (fields end at {cursor}, size is {total_size})"
    );
}

extern "C" fn stub_destroy(_user_data: *mut c_void) {}
extern "C" fn stub_play(
    _user_data: *mut c_void,
    _sound_id: u64,
    _params: *const AudioVoiceParamsC,
    _out_handle: *mut u64,
) -> AudioStatus {
    AudioStatus::Ok
}
extern "C" fn stub_stop(_user_data: *mut c_void, _handle: u64) -> AudioStatus {
    AudioStatus::Ok
}
extern "C" fn stub_set_listener(
    _user_data: *mut c_void,
    _pos: *const [f32; 3],
    _forward: *const [f32; 3],
    _up: *const [f32; 3],
) -> AudioStatus {
    AudioStatus::Ok
}
extern "C" fn stub_set_bus_gain(
    _user_data: *mut c_void,
    _bus_index: u32,
    _gain: f32,
    _muted: u8,
) -> AudioStatus {
    AudioStatus::Ok
}
extern "C" fn stub_mix(
    _user_data: *mut c_void,
    _out_pcm: *mut f32,
    _frame_count: u32,
) -> AudioStatus {
    AudioStatus::Ok
}
extern "C" fn stub_voice_count(_user_data: *const c_void) -> u32 {
    0
}

#[test]
fn audio_c_abi_layouts_have_zero_implicit_padding() {
    assert_eq!(size_of::<AudioBackendKind>(), 4);
    assert_eq!(size_of::<AudioStatus>(), 4);
    assert_no_implicit_padding(
        "AudioVoiceParamsC",
        size_of::<AudioVoiceParamsC>(),
        &[
            (offset_of!(AudioVoiceParamsC, gain), size_of::<f32>()),
            (offset_of!(AudioVoiceParamsC, pan), size_of::<f32>()),
            (offset_of!(AudioVoiceParamsC, pitch), size_of::<f32>()),
            (offset_of!(AudioVoiceParamsC, reverb_send), size_of::<f32>()),
            (offset_of!(AudioVoiceParamsC, bus_index), size_of::<u32>()),
            (offset_of!(AudioVoiceParamsC, looping), size_of::<u8>()),
            (
                offset_of!(AudioVoiceParamsC, reserved),
                size_of::<[u8; 3]>(),
            ),
        ],
    );

    let ptr_size = size_of::<usize>();
    assert_eq!(align_of::<AudioCAbiVTable>(), ptr_size.max(4));
    assert_no_implicit_padding(
        "AudioCAbiVTable",
        size_of::<AudioCAbiVTable>(),
        &[
            (offset_of!(AudioCAbiVTable, abi_version), size_of::<u32>()),
            (offset_of!(AudioCAbiVTable, struct_size), size_of::<u32>()),
            (offset_of!(AudioCAbiVTable, user_data), ptr_size),
            (offset_of!(AudioCAbiVTable, destroy_backend), ptr_size),
            (offset_of!(AudioCAbiVTable, play_sound), ptr_size),
            (offset_of!(AudioCAbiVTable, stop_sound), ptr_size),
            (offset_of!(AudioCAbiVTable, set_listener), ptr_size),
            (offset_of!(AudioCAbiVTable, set_bus_gain), ptr_size),
            (offset_of!(AudioCAbiVTable, mix_interleaved), ptr_size),
            (offset_of!(AudioCAbiVTable, active_voice_count), ptr_size),
        ],
    );
}

#[test]
fn audio_vtable_and_voice_params_validate() -> EngineResult<()> {
    let mut table = AudioCAbiVTable::empty();
    assert!(table.is_header_valid());
    assert!(!table.is_complete());
    assert!(table.validate().is_err());

    table.destroy_backend = Some(stub_destroy);
    table.play_sound = Some(stub_play);
    table.stop_sound = Some(stub_stop);
    table.set_listener = Some(stub_set_listener);
    table.set_bus_gain = Some(stub_set_bus_gain);
    table.mix_interleaved = Some(stub_mix);
    table.active_voice_count = Some(stub_voice_count);

    assert!(table.is_complete());
    table.validate()?;

    let mut bad = table;
    bad.abi_version = AUDIO_C_ABI_VERSION + 1;
    assert!(bad.validate().is_err());

    let mut params = AudioVoiceParamsC::default();
    params.validate()?;
    params.pan = 2.0;
    assert!(matches!(
        params.validate(),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(AudioStatus::Ok.is_ok());
    assert!(matches!(
        AudioStatus::DeviceUnavailable.into_result("no device"),
        Err(EngineError::Io(_))
    ));
    Ok(())
}
