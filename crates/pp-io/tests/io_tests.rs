use std::mem::{align_of, size_of};

use pp_base::{EngineError, EngineResult, Vec2};
use pp_io::{
    ACTION_MAP_SCHEMA_VERSION, ActionMap, CoyoteTimer, DisplayMode, HapticMixer, HapticSink,
    HeadlessPlatformHal, InputBinding, InputBuffer, InputDeviceKind, InputFrameState,
    LogicalAction, MAX_CONCURRENT_HAPTIC_PULSES, NullHapticSink, PlatformBackendKind, PlatformHal,
    PlatformStatus, RumbleCommand, RumblePreset, WindowDesc,
};

#[test]
fn defaults_are_conflict_free_and_support_input_edges() -> EngineResult<()> {
    let map = ActionMap::defaults();
    assert!(map.find_conflicts().is_empty());

    let mut state = InputFrameState::new();
    let space = InputBinding::key("space")?;

    state.begin_frame();
    state.set_down(space.clone(), true)?;
    assert!(map.is_down(&LogicalAction::Jump, &state));
    assert!(map.just_pressed(&LogicalAction::Jump, &state));
    assert!(!map.just_released(&LogicalAction::Jump, &state));

    state.begin_frame();
    assert!(map.is_down(&LogicalAction::Jump, &state));
    assert!(!map.just_pressed(&LogicalAction::Jump, &state));

    state.set_down(space, false)?;
    assert!(!map.is_down(&LogicalAction::Jump, &state));
    assert!(map.just_released(&LogicalAction::Jump, &state));

    state.set_down(InputBinding::key("w")?, true)?;
    state.set_down(InputBinding::key("d")?, true)?;
    let move_vec = map.move_vector(&state);
    assert!((move_vec.length() - 1.0).abs() < 1e-5);
    assert!(move_vec.x > 0.0 && move_vec.y > 0.0);

    state.set_move_axis(Vec2::new(f32::NAN, 1.0));
    assert_eq!(state.move_axis(), Vec2::ZERO);
    Ok(())
}

#[test]
fn rebind_conflict_detection_and_reset_defaults() -> EngineResult<()> {
    let mut map = ActionMap::defaults();
    let e_key = InputBinding::key("e")?;
    let r_key = InputBinding::key("r")?;
    let f_key = InputBinding::key("f")?;

    map.rebind(&LogicalAction::Heal, &r_key, e_key.clone())?;
    let conflicts = map.find_conflicts();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].binding, e_key);
    assert_eq!(
        conflicts[0].actions,
        vec![LogicalAction::Interact, LogicalAction::Heal]
    );

    map.rebind(&LogicalAction::Heal, &e_key, f_key.clone())?;
    assert!(map.find_conflicts().is_empty());
    assert_eq!(
        map.glyph_for(&LogicalAction::Heal, InputDeviceKind::Keyboard)
            .as_deref(),
        Some("F")
    );

    let missing = map.rebind(&LogicalAction::Heal, &r_key, InputBinding::key("g")?);
    assert!(matches!(missing, Err(EngineError::NotFound(_))));

    map.reset_defaults();
    assert!(map.find_conflicts().is_empty());
    assert_eq!(
        map.glyph_for(&LogicalAction::Heal, InputDeviceKind::Keyboard)
            .as_deref(),
        Some("R")
    );
    Ok(())
}

#[test]
fn action_map_json_round_trip_and_validation() -> EngineResult<()> {
    let mut map = ActionMap::defaults();
    let custom = LogicalAction::custom("photo_mode")?;
    map.bind(custom.clone(), InputBinding::key("p")?)?;
    map.bind(custom.clone(), InputBinding::GamepadButton(16))?;

    let json = map.to_json()?;
    assert!(json.contains(&format!("\"schema_version\": {ACTION_MAP_SCHEMA_VERSION}")));

    let restored = ActionMap::from_json(&json)?;
    assert_eq!(restored, map);
    assert_eq!(
        restored
            .glyph_for(&custom, InputDeviceKind::SteamDeck)
            .as_deref(),
        Some("L4")
    );

    let bad_version = json.replace(
        &format!("\"schema_version\": {ACTION_MAP_SCHEMA_VERSION}"),
        "\"schema_version\": 99",
    );
    assert!(matches!(
        ActionMap::from_json(&bad_version),
        Err(EngineError::CorruptData(_))
    ));
    assert!(matches!(
        ActionMap::from_json("not json"),
        Err(EngineError::CorruptData(_))
    ));
    assert!(matches!(
        LogicalAction::custom("   "),
        Err(EngineError::InvalidArgument(_))
    ));
    Ok(())
}

#[test]
fn device_glyph_resolver_covers_all_device_families() -> EngineResult<()> {
    let map = ActionMap::defaults();

    assert_eq!(
        map.glyph_for(&LogicalAction::Jump, InputDeviceKind::Keyboard)
            .as_deref(),
        Some("Space")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::Jump, InputDeviceKind::Xbox)
            .as_deref(),
        Some("A")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::Jump, InputDeviceKind::PlayStation)
            .as_deref(),
        Some("Cross")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::Jump, InputDeviceKind::SteamDeck)
            .as_deref(),
        Some("A")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::AttackLight, InputDeviceKind::Keyboard)
            .as_deref(),
        Some("LMB")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::AttackLight, InputDeviceKind::PlayStation)
            .as_deref(),
        Some("R1")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::AttackLight, InputDeviceKind::Xbox)
            .as_deref(),
        Some("RB")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::Dodge, InputDeviceKind::PlayStation)
            .as_deref(),
        Some("Circle")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::MoveUp, InputDeviceKind::Xbox),
        None
    );
    Ok(())
}

#[test]
fn input_buffer_and_coyote_timer_expiry() -> EngineResult<()> {
    assert!(matches!(
        InputBuffer::new(0.0),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        CoyoteTimer::new(-0.1),
        Err(EngineError::InvalidArgument(_))
    ));

    let mut buffer = InputBuffer::new(0.12)?;
    buffer.push(LogicalAction::Jump);
    buffer.push(LogicalAction::Parry);
    assert_eq!(buffer.len(), 2);

    buffer.tick(0.05);
    assert!(buffer.is_buffered(&LogicalAction::Jump));
    assert!(buffer.consume(&LogicalAction::Jump));
    assert!(!buffer.consume(&LogicalAction::Jump));

    buffer.tick(0.08);
    assert!(!buffer.is_buffered(&LogicalAction::Parry));
    assert!(buffer.is_empty());

    let mut coyote = CoyoteTimer::new(0.15)?;
    assert!(!coyote.can_jump());
    coyote.update(true, 0.016);
    assert!(coyote.can_jump());

    coyote.update(false, 0.10);
    assert!(coyote.can_jump());
    assert!(coyote.consume());
    assert!(!coyote.can_jump());

    coyote.update(true, 0.016);
    coyote.update(false, 0.20);
    assert!(!coyote.can_jump());
    Ok(())
}

#[test]
fn null_haptic_sink_records_presets_and_validates_commands() -> EngineResult<()> {
    let mut sink = NullHapticSink::new();
    for preset in RumblePreset::all() {
        sink.trigger_preset(*preset)?;
    }
    assert_eq!(sink.commands().len(), RumblePreset::all().len());
    assert_eq!(
        sink.active_command(),
        Some(RumblePreset::Parry.to_command())
    );

    sink.tick(0.15);
    assert_eq!(sink.active_command(), None);

    sink.trigger_preset(RumblePreset::BossRoar)?;
    assert!(sink.active_command().is_some());
    sink.stop_all();
    assert_eq!(sink.active_command(), None);
    assert_eq!(sink.stop_count(), 1);

    sink.set_enabled(false);
    sink.trigger_preset(RumblePreset::Heavy)?;
    assert_eq!(sink.commands().len(), RumblePreset::all().len() + 1);

    assert!(matches!(
        RumbleCommand::new(1.5, 0.0, 0.1),
        Err(EngineError::InvalidArgument(_))
    ));
    assert!(matches!(
        RumbleCommand::new(0.5, 0.5, -0.1),
        Err(EngineError::InvalidArgument(_))
    ));
    assert_eq!(sink.drain_commands().len(), RumblePreset::all().len() + 1);
    assert!(sink.commands().is_empty());
    Ok(())
}

#[test]
fn headless_platform_hal_achievements_stats_cloud_presence_and_overlay() -> EngineResult<()> {
    let mut hal = HeadlessPlatformHal::with_cloud_quota(16);
    assert_eq!(hal.backend_kind(), PlatformBackendKind::Headless);
    assert!(hal.status().is_initialized());
    assert!(hal.status().is_cloud_enabled());
    assert!(hal.status().is_online());
    assert!(!hal.is_overlay_active());

    assert!(hal.unlock_achievement("first_boss")?);
    assert!(!hal.unlock_achievement("first_boss")?);
    assert!(hal.is_achievement_unlocked("first_boss"));
    assert_eq!(hal.unlocked_achievements(), vec!["first_boss".to_owned()]);

    hal.set_stat_i64("parries", 3)?;
    assert_eq!(hal.add_stat_i64("parries", 4)?, 7);
    assert_eq!(hal.get_stat_i64("parries"), Some(7));
    hal.set_stat_f64("best_time", 42.5)?;
    assert_eq!(hal.get_stat_f64("best_time"), Some(42.5));
    assert!(matches!(
        hal.set_stat_f64("best_time", f64::INFINITY),
        Err(EngineError::InvalidArgument(_))
    ));

    hal.write_cloud_save("slot_0", b"12345678")?;
    assert!(hal.cloud_save_exists("slot_0"));
    assert_eq!(hal.read_cloud_save("slot_0")?, b"12345678");
    assert_eq!(hal.list_cloud_saves(), vec!["slot_0".to_owned()]);

    hal.write_cloud_save("slot_0", b"1234567890123456")?;
    assert_eq!(hal.cloud_bytes_used(), 16);
    assert!(matches!(
        hal.write_cloud_save("slot_1", b"x"),
        Err(EngineError::OutOfCapacity(_))
    ));
    for unsafe_slot in [
        "../escape",
        ".",
        "..",
        "slot_0.sav",
        "C:escape",
        "slot:stream",
        "dir/slot",
        "dir\\slot",
    ] {
        assert!(
            matches!(
                hal.write_cloud_save(unsafe_slot, b"x"),
                Err(EngineError::InvalidArgument(_))
            ),
            "expected slot '{unsafe_slot}' to be rejected"
        );
    }
    assert!(hal.delete_cloud_save("slot_0")?);
    assert!(!hal.delete_cloud_save("slot_0")?);
    assert_eq!(hal.cloud_bytes_used(), 0);

    hal.set_rich_presence("status", "Fighting Iron Warden")?;
    assert_eq!(
        hal.get_rich_presence("status"),
        Some("Fighting Iron Warden")
    );
    hal.clear_rich_presence();
    assert_eq!(hal.get_rich_presence("status"), None);

    hal.set_overlay_active(true);
    assert!(hal.is_overlay_active());
    assert!(hal.status().is_overlay_active());
    Ok(())
}

#[test]
fn c_abi_window_and_status_layouts_are_stable() -> EngineResult<()> {
    assert_eq!(size_of::<PlatformBackendKind>(), 4);
    assert_eq!(size_of::<DisplayMode>(), 4);
    assert_eq!(size_of::<WindowDesc>(), 24);
    assert_eq!(align_of::<WindowDesc>(), 4);
    assert_eq!(size_of::<PlatformStatus>(), 20);
    assert_eq!(align_of::<PlatformStatus>(), 4);

    let desc = WindowDesc::default();
    desc.validate()?;
    assert!(desc.is_vsync_enabled());
    assert!(desc.is_resizable());

    let bad = WindowDesc {
        width: 0,
        ..WindowDesc::default()
    };
    assert!(matches!(
        bad.validate(),
        Err(EngineError::InvalidArgument(_))
    ));
    Ok(())
}

#[test]
fn rebind_swap_and_exclusive_keep_bindings_conflict_free() -> EngineResult<()> {
    let mut map = ActionMap::defaults();
    let e_key = InputBinding::key("e")?;
    let r_key = InputBinding::key("r")?;

    let swapped = map.rebind_swap(&LogicalAction::Heal, &r_key, e_key.clone())?;
    assert_eq!(swapped, vec![LogicalAction::Interact]);
    assert!(map.find_conflicts().is_empty());
    assert_eq!(
        map.glyph_for(&LogicalAction::Heal, InputDeviceKind::Keyboard)
            .as_deref(),
        Some("E")
    );
    assert_eq!(
        map.glyph_for(&LogicalAction::Interact, InputDeviceKind::Keyboard)
            .as_deref(),
        Some("R")
    );

    let q_key = InputBinding::key("q")?;
    let displaced = map.rebind_exclusive(&LogicalAction::Heal, &e_key, q_key.clone())?;
    assert_eq!(displaced, vec![LogicalAction::Parry]);
    assert!(map.find_conflicts().is_empty());
    assert!(!map.bindings_for(&LogicalAction::Parry).contains(&q_key));
    Ok(())
}

#[test]
fn haptic_mixer_blends_overlaps_scales_and_bounds_capacity() -> EngineResult<()> {
    let mut mixer = HapticMixer::new();
    mixer.set_master_intensity(0.5)?;
    assert!(mixer.set_master_intensity(1.2).is_err());

    mixer.enqueue(RumbleCommand::new(0.2, 0.8, 0.10)?)?;
    mixer.enqueue(RumbleCommand::new(0.6, 0.4, 0.30)?)?;
    assert_eq!(mixer.active_pulse_count(), 2);
    let (low, high) = mixer.current_output();
    assert!((low - 0.3).abs() < 1e-5);
    assert!((high - 0.4).abs() < 1e-5);

    mixer.tick(0.15);
    assert_eq!(mixer.active_pulse_count(), 1);
    let (low2, high2) = mixer.current_output();
    assert!((low2 - 0.3).abs() < 1e-5);
    assert!((high2 - 0.2).abs() < 1e-5);

    for i in 0..(MAX_CONCURRENT_HAPTIC_PULSES + 5) {
        mixer.enqueue(RumbleCommand::new(0.5, 0.5, 0.05 + (i as f32) * 0.01)?)?;
    }
    assert_eq!(mixer.active_pulse_count(), MAX_CONCURRENT_HAPTIC_PULSES);

    mixer.stop_all();
    assert_eq!(mixer.active_pulse_count(), 0);
    assert_eq!(mixer.current_output(), (0.0, 0.0));
    Ok(())
}
