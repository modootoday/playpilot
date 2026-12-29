#![cfg(feature = "windowed")]

use pp_io::{
    ActionMap, InputBinding, InputDeviceKind, LogicalAction, WindowInputState, key_code_to_name,
    mouse_button_to_name,
};
use winit::event::MouseButton;
use winit::keyboard::KeyCode;

#[test]
fn maps_letters_digits_modifiers_arrows_and_function_keys() {
    assert_eq!(key_code_to_name(KeyCode::KeyW), Some("W"));
    assert_eq!(key_code_to_name(KeyCode::KeyA), Some("A"));
    assert_eq!(key_code_to_name(KeyCode::KeyS), Some("S"));
    assert_eq!(key_code_to_name(KeyCode::KeyD), Some("D"));
    assert_eq!(key_code_to_name(KeyCode::KeyZ), Some("Z"));
    assert_eq!(key_code_to_name(KeyCode::Digit0), Some("0"));
    assert_eq!(key_code_to_name(KeyCode::Digit9), Some("9"));
    assert_eq!(key_code_to_name(KeyCode::Space), Some("SPACE"));
    assert_eq!(key_code_to_name(KeyCode::ShiftLeft), Some("LSHIFT"));
    assert_eq!(key_code_to_name(KeyCode::ShiftRight), Some("RSHIFT"));
    assert_eq!(key_code_to_name(KeyCode::ControlLeft), Some("LCTRL"));
    assert_eq!(key_code_to_name(KeyCode::ControlRight), Some("RCTRL"));
    assert_eq!(key_code_to_name(KeyCode::AltLeft), Some("LALT"));
    assert_eq!(key_code_to_name(KeyCode::AltRight), Some("RALT"));
    assert_eq!(key_code_to_name(KeyCode::Tab), Some("TAB"));
    assert_eq!(key_code_to_name(KeyCode::Escape), Some("ESCAPE"));
    assert_eq!(key_code_to_name(KeyCode::Enter), Some("ENTER"));
    assert_eq!(key_code_to_name(KeyCode::Backspace), Some("BACKSPACE"));
    assert_eq!(key_code_to_name(KeyCode::ArrowUp), Some("UP"));
    assert_eq!(key_code_to_name(KeyCode::ArrowDown), Some("DOWN"));
    assert_eq!(key_code_to_name(KeyCode::ArrowLeft), Some("LEFT"));
    assert_eq!(key_code_to_name(KeyCode::ArrowRight), Some("RIGHT"));
    assert_eq!(key_code_to_name(KeyCode::F1), Some("F1"));
    assert_eq!(key_code_to_name(KeyCode::F12), Some("F12"));
    assert_eq!(key_code_to_name(KeyCode::CapsLock), None);
}

#[test]
fn maps_mouse_buttons_consistently() {
    assert_eq!(mouse_button_to_name(MouseButton::Left), Some("MouseLeft"));
    assert_eq!(mouse_button_to_name(MouseButton::Right), Some("MouseRight"));
    assert_eq!(
        mouse_button_to_name(MouseButton::Middle),
        Some("MouseMiddle")
    );
    assert_eq!(mouse_button_to_name(MouseButton::Back), Some("MouseBack"));
    assert_eq!(
        mouse_button_to_name(MouseButton::Forward),
        Some("MouseForward")
    );
    assert_eq!(mouse_button_to_name(MouseButton::Other(7)), None);
}

#[test]
fn accumulates_and_drains_mouse_and_scroll_deltas() {
    let mut input = WindowInputState::new();
    input.on_mouse_motion(1.5, -2.25);
    input.on_mouse_motion(0.5, 4.25);
    input.on_mouse_motion(f64::NAN, f64::INFINITY);
    input.on_scroll(1.0);
    input.on_scroll(-0.25);
    input.on_scroll(f32::NAN);

    let delta = input.take_mouse_delta();
    assert!((delta[0] - 2.0).abs() < 1e-6);
    assert!((delta[1] - 2.0).abs() < 1e-6);
    assert_eq!(input.take_mouse_delta(), [0.0, 0.0]);

    let scroll = input.take_scroll_delta();
    assert!((scroll - 0.75).abs() < 1e-6);
    assert_eq!(input.take_scroll_delta(), 0.0);
}

#[test]
fn sample_frame_integrates_with_default_action_map() {
    let map = ActionMap::defaults();
    let mut input = WindowInputState::new();
    input.cursor_grabbed = true;

    input.on_key_event(KeyCode::KeyW, true);
    input.on_key_event(KeyCode::KeyD, true);
    input.on_key_event(KeyCode::ShiftLeft, true);
    input.on_key_event(KeyCode::Space, true);
    input.on_key_event(KeyCode::KeyE, true);
    input.on_key_event(KeyCode::KeyR, true);
    input.on_key_event(KeyCode::ArrowUp, true);
    input.on_key_event(KeyCode::Backspace, true);
    input.on_mouse_button(MouseButton::Left, true);
    input.on_mouse_button(MouseButton::Right, true);
    input.on_mouse_button(MouseButton::Middle, true);

    assert!(input.is_key_down("W"));
    assert!(input.is_key_down("LSHIFT"));
    assert!(input.is_key_down("MouseLeft"));

    let frame = input.sample_frame(&map);
    assert_eq!(frame.active_device(), InputDeviceKind::Keyboard);
    assert!(map.is_down(&LogicalAction::MoveUp, &frame));
    assert!(map.is_down(&LogicalAction::MoveRight, &frame));
    assert!(map.is_down(&LogicalAction::Dodge, &frame));
    assert!(map.is_down(&LogicalAction::Jump, &frame));
    assert!(map.is_down(&LogicalAction::Interact, &frame));
    assert!(map.is_down(&LogicalAction::Heal, &frame));
    assert!(map.is_down(&LogicalAction::MenuUp, &frame));
    assert!(map.is_down(&LogicalAction::Cancel, &frame));
    assert!(map.is_down(&LogicalAction::AttackLight, &frame));
    assert!(map.is_down(&LogicalAction::AttackHeavy, &frame));
    assert!(map.is_down(&LogicalAction::LockOn, &frame));
    assert!(frame.is_binding_down(&InputBinding::MouseButton(0)));

    let move_vec = map.move_vector(&frame);
    let expected_len = move_vec.length();
    assert!((expected_len - 1.0).abs() < 1e-5);
    assert!(move_vec.x > 0.0 && move_vec.y > 0.0);

    input.on_key_event(KeyCode::KeyW, false);
    input.on_mouse_button(MouseButton::Left, false);
    let after_release = input.sample_frame(&map);
    assert!(!map.is_down(&LogicalAction::MoveUp, &after_release));
    assert!(!map.is_down(&LogicalAction::AttackLight, &after_release));
    assert!(map.is_down(&LogicalAction::MoveRight, &after_release));

    input.clear();
    assert!(!input.is_key_down("D"));
    assert_eq!(input.take_mouse_delta(), [0.0, 0.0]);
    assert_eq!(input.take_scroll_delta(), 0.0);
    assert!(input.cursor_grabbed);
}

#[test]
fn default_action_map_keys_round_trip_through_key_code_names() {
    let map = ActionMap::defaults();
    let expected_codes = [
        KeyCode::KeyW,
        KeyCode::KeyS,
        KeyCode::KeyA,
        KeyCode::KeyD,
        KeyCode::KeyQ,
        KeyCode::KeyE,
        KeyCode::KeyR,
        KeyCode::Space,
        KeyCode::ShiftLeft,
        KeyCode::Escape,
        KeyCode::Enter,
        KeyCode::Backspace,
        KeyCode::ArrowUp,
        KeyCode::ArrowDown,
        KeyCode::ArrowLeft,
        KeyCode::ArrowRight,
    ];

    let mapped_names: Vec<&'static str> = expected_codes
        .into_iter()
        .filter_map(key_code_to_name)
        .collect();
    assert_eq!(mapped_names.len(), expected_codes.len());

    let mut input = WindowInputState::new();
    for code in expected_codes {
        input.on_key_event(code, true);
    }
    let frame = input.sample_frame(&map);
    for action in map.actions() {
        for binding in map.bindings_for(action) {
            if let InputBinding::Key(key_name) = binding {
                assert!(
                    frame.is_binding_down(&InputBinding::Key(key_name.clone())),
                    "expected default key '{key_name}' for action '{}' to be mapped",
                    action.as_str()
                );
            }
        }
    }
}
