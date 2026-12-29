//! Input action mapping, device glyphs, haptics, and platform HAL seams for
//! the PlayPilot engine.

#![forbid(unsafe_code)]

pub mod action_map;
pub mod haptics;
pub mod platform;
#[cfg(feature = "windowed")]
pub mod window_input;

pub use action_map::{
    ACTION_MAP_SCHEMA_VERSION, ActionConflict, ActionMap, CoyoteTimer, InputBinding, InputBuffer,
    InputDeviceKind, InputFrameState, LogicalAction,
};
pub use haptics::{HapticSink, NullHapticSink, RumbleCommand, RumblePreset};
pub use platform::{
    DisplayMode, HeadlessPlatformHal, PlatformBackendKind, PlatformHal, PlatformStatus, WindowDesc,
};
#[cfg(feature = "windowed")]
pub use window_input::{WindowInputState, key_code_to_name, mouse_button_to_name};
