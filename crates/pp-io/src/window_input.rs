//! `winit` keyboard and mouse input adapter feeding [`ActionMap`] and
//! [`InputFrameState`].

use std::collections::BTreeSet;

use winit::event::MouseButton;
use winit::keyboard::KeyCode;

use crate::action_map::{ActionMap, InputBinding, InputDeviceKind, InputFrameState};

/// Maps a physical [`winit::keyboard::KeyCode`] to its canonical key name
/// matching [`ActionMap::defaults`] conventions.
///
/// Returns `None` for unmapped keys.
pub fn key_code_to_name(key: KeyCode) -> Option<&'static str> {
    match key {
        KeyCode::KeyA => Some("A"),
        KeyCode::KeyB => Some("B"),
        KeyCode::KeyC => Some("C"),
        KeyCode::KeyD => Some("D"),
        KeyCode::KeyE => Some("E"),
        KeyCode::KeyF => Some("F"),
        KeyCode::KeyG => Some("G"),
        KeyCode::KeyH => Some("H"),
        KeyCode::KeyI => Some("I"),
        KeyCode::KeyJ => Some("J"),
        KeyCode::KeyK => Some("K"),
        KeyCode::KeyL => Some("L"),
        KeyCode::KeyM => Some("M"),
        KeyCode::KeyN => Some("N"),
        KeyCode::KeyO => Some("O"),
        KeyCode::KeyP => Some("P"),
        KeyCode::KeyQ => Some("Q"),
        KeyCode::KeyR => Some("R"),
        KeyCode::KeyS => Some("S"),
        KeyCode::KeyT => Some("T"),
        KeyCode::KeyU => Some("U"),
        KeyCode::KeyV => Some("V"),
        KeyCode::KeyW => Some("W"),
        KeyCode::KeyX => Some("X"),
        KeyCode::KeyY => Some("Y"),
        KeyCode::KeyZ => Some("Z"),
        KeyCode::Digit0 => Some("0"),
        KeyCode::Digit1 => Some("1"),
        KeyCode::Digit2 => Some("2"),
        KeyCode::Digit3 => Some("3"),
        KeyCode::Digit4 => Some("4"),
        KeyCode::Digit5 => Some("5"),
        KeyCode::Digit6 => Some("6"),
        KeyCode::Digit7 => Some("7"),
        KeyCode::Digit8 => Some("8"),
        KeyCode::Digit9 => Some("9"),
        KeyCode::Space => Some("SPACE"),
        KeyCode::ShiftLeft => Some("LSHIFT"),
        KeyCode::ShiftRight => Some("RSHIFT"),
        KeyCode::ControlLeft => Some("LCTRL"),
        KeyCode::ControlRight => Some("RCTRL"),
        KeyCode::AltLeft => Some("LALT"),
        KeyCode::AltRight => Some("RALT"),
        KeyCode::Tab => Some("TAB"),
        KeyCode::Escape => Some("ESCAPE"),
        KeyCode::Enter => Some("ENTER"),
        KeyCode::Backspace => Some("BACKSPACE"),
        KeyCode::ArrowUp => Some("UP"),
        KeyCode::ArrowDown => Some("DOWN"),
        KeyCode::ArrowLeft => Some("LEFT"),
        KeyCode::ArrowRight => Some("RIGHT"),
        KeyCode::F1 => Some("F1"),
        KeyCode::F2 => Some("F2"),
        KeyCode::F3 => Some("F3"),
        KeyCode::F4 => Some("F4"),
        KeyCode::F5 => Some("F5"),
        KeyCode::F6 => Some("F6"),
        KeyCode::F7 => Some("F7"),
        KeyCode::F8 => Some("F8"),
        KeyCode::F9 => Some("F9"),
        KeyCode::F10 => Some("F10"),
        KeyCode::F11 => Some("F11"),
        KeyCode::F12 => Some("F12"),
        _ => None,
    }
}

/// Maps a [`winit::event::MouseButton`] to its canonical button label.
///
/// Returns `None` for unmapped button variants.
pub fn mouse_button_to_name(button: MouseButton) -> Option<&'static str> {
    match button {
        MouseButton::Left => Some("MouseLeft"),
        MouseButton::Right => Some("MouseRight"),
        MouseButton::Middle => Some("MouseMiddle"),
        MouseButton::Back => Some("MouseBack"),
        MouseButton::Forward => Some("MouseForward"),
        _ => None,
    }
}

fn mouse_name_to_index(name: &str) -> Option<u8> {
    match name {
        "MouseLeft" => Some(0),
        "MouseRight" => Some(1),
        "MouseMiddle" => Some(2),
        "MouseBack" => Some(3),
        "MouseForward" => Some(4),
        _ => None,
    }
}

/// Accumulates raw `winit` keyboard, mouse button, pointer motion, and scroll
/// events between simulation ticks.
#[derive(Debug, Clone, Default)]
pub struct WindowInputState {
    pressed: BTreeSet<String>,
    mouse_delta: [f32; 2],
    scroll_delta: f32,
    /// Whether the host window currently holds a pointer grab/lock.
    pub cursor_grabbed: bool,
}

impl WindowInputState {
    /// Creates an empty input accumulator with zero deltas and unlocked cursor.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a keyboard key press or release event.
    pub fn on_key_event(&mut self, key: KeyCode, pressed: bool) {
        let Some(name) = key_code_to_name(key) else {
            return;
        };
        if pressed {
            self.pressed.insert(name.to_owned());
        } else {
            self.pressed.remove(name);
        }
    }

    /// Records a mouse button press or release event.
    pub fn on_mouse_button(&mut self, button: MouseButton, pressed: bool) {
        let Some(name) = mouse_button_to_name(button) else {
            return;
        };
        if pressed {
            self.pressed.insert(name.to_owned());
        } else {
            self.pressed.remove(name);
        }
    }

    /// Accumulates relative pointer motion in logical or device pixels.
    /// Non-finite deltas are ignored.
    pub fn on_mouse_motion(&mut self, dx: f64, dy: f64) {
        if dx.is_finite() {
            self.mouse_delta[0] += dx as f32;
        }
        if dy.is_finite() {
            self.mouse_delta[1] += dy as f32;
        }
    }

    /// Accumulates vertical scroll wheel delta.
    /// Non-finite deltas are ignored.
    pub fn on_scroll(&mut self, dy: f32) {
        if dy.is_finite() {
            self.scroll_delta += dy;
        }
    }

    /// Returns and resets accumulated relative mouse motion since the last call.
    pub fn take_mouse_delta(&mut self) -> [f32; 2] {
        let delta = self.mouse_delta;
        self.mouse_delta = [0.0, 0.0];
        delta
    }

    /// Returns and resets accumulated vertical scroll delta since the last call.
    pub fn take_scroll_delta(&mut self) -> f32 {
        let delta = self.scroll_delta;
        self.scroll_delta = 0.0;
        delta
    }

    /// Returns `true` if the canonical key or mouse button name is currently held.
    pub fn is_key_down(&self, name: &str) -> bool {
        self.pressed.contains(name)
    }

    /// Builds an [`InputFrameState`] snapshot containing all currently pressed
    /// keyboard and mouse bindings.
    ///
    /// Analog `move_axis` is left at zero so [`ActionMap::move_vector`] derives
    /// digital movement cleanly from directional bindings without double-counting.
    pub fn sample_frame(&self, map: &ActionMap) -> InputFrameState {
        let _ = map;
        let mut frame = InputFrameState::new();
        frame.set_active_device(InputDeviceKind::Keyboard);

        for name in &self.pressed {
            let binding = if let Some(button_index) = mouse_name_to_index(name) {
                InputBinding::MouseButton(button_index)
            } else {
                InputBinding::Key(name.clone())
            };
            let _ = frame.set_down(binding, true);
        }

        frame
    }

    /// Clears all held keys/buttons and zeroes accumulated mouse/scroll deltas.
    pub fn clear(&mut self) {
        self.pressed.clear();
        self.mouse_delta = [0.0, 0.0];
        self.scroll_delta = 0.0;
    }
}
