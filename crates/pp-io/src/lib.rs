//! Input action mapping, device glyphs, haptics, and platform HAL seams for
//! the PlayPilot engine.

#![cfg_attr(not(feature = "c-abi-plugin"), forbid(unsafe_code))]

pub mod abi;
pub mod action_map;
pub mod haptics;
pub mod platform;
#[cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
pub mod plugin;
#[cfg(feature = "windowed")]
pub mod window_input;

pub use abi::{PLATFORM_C_ABI_VERSION, PlatformCAbiStatus, PlatformCAbiVTable};
pub use action_map::{
    ACTION_MAP_SCHEMA_VERSION, ActionConflict, ActionMap, CoyoteTimer, InputBinding, InputBuffer,
    InputDeviceKind, InputFrameState, LogicalAction,
};
pub use haptics::{
    HapticMixer, HapticSink, MAX_CONCURRENT_HAPTIC_PULSES, NullHapticSink, RumbleCommand,
    RumblePreset,
};
pub use platform::{
    DisplayMode, HeadlessPlatformHal, PlatformBackendKind, PlatformHal, PlatformStatus, WindowDesc,
};
#[cfg(all(feature = "c-abi-plugin", not(target_arch = "wasm32")))]
pub use plugin::{CAbiPlatformPlugin, PLATFORM_PLUGIN_CREATE_SYMBOL, PlatformPluginCreateFn};
#[cfg(feature = "windowed")]
pub use window_input::{WindowInputState, key_code_to_name, mouse_button_to_name};
