//! Integration tests for PlayPilot's 14-crate + `pp-cook` Souls vertical slice.

#![forbid(unsafe_code)]

use pp_base::EngineResult;
use souls_sandbox_core::{SANDBOX_TICK_COUNT, run_headless_sandbox};

#[test]
fn sandbox_is_bit_deterministic_across_two_runs() -> EngineResult<()> {
    let run_a = run_headless_sandbox()?;
    let run_b = run_headless_sandbox()?;
    assert_eq!(run_a.ticks_executed, SANDBOX_TICK_COUNT);
    assert_eq!(run_a.state_digest, run_b.state_digest);
    assert_eq!(run_a, run_b);
    Ok(())
}

#[test]
fn cooked_pak_roundtrip_and_zero_rhi_leaks() -> EngineResult<()> {
    let report = run_headless_sandbox()?;
    assert!(report.pak_entries >= 4);
    assert_ne!(report.pak_checksum, 0);
    assert!(report.heightfield_verified);
    assert_eq!(report.render_frames, 3);
    assert!(report.render_passes >= 9);
    assert_eq!(report.rhi_leaks, 0);
    Ok(())
}

#[test]
fn luau_hot_reload_swaps_behavior_and_reaches_phase_two() -> EngineResult<()> {
    let report = run_headless_sandbox()?;
    assert!(report.script_phase_two_seen);
    assert!(report.hot_reload_verified);
    assert!(report.hot_reload_ok >= 2);
    assert!(report.final_boss_intent.contains("rev=2"));
    Ok(())
}

#[test]
fn combat_loop_exercises_dodge_parry_guard_counter_and_riposte() -> EngineResult<()> {
    let report = run_headless_sandbox()?;
    assert!(report.roll_evades >= 1);
    assert!(report.parry_count >= 1);
    assert!(report.stance_breaks >= 1);
    assert!(report.guard_counters >= 1);
    assert!(report.ripostes >= 1);
    assert!(report.swept_hits >= 1);
    assert!(report.camera_giant_framing);
    assert!(report.camera_lock_switches >= 1);
    Ok(())
}

#[test]
fn world_persistence_grace_save_origin_terrain_and_bloodstain() -> EngineResult<()> {
    let report = run_headless_sandbox()?;
    assert!(report.jobs_completed == 4);
    assert!(report.ecs_entities >= 4);
    assert!(report.active_chunks >= 1);
    assert!(report.foliage_instances > 0);
    assert!(report.floating_origin_rebased);
    assert!(report.terrain_sculpt_undone);
    assert!(report.grace_rested_count >= 1);
    assert!(report.permanent_flag_preserved);
    assert!(report.fog_gate_cleared);
    assert!(report.save_roundtrip_ok);
    assert_ne!(report.save_checksum, 0);
    assert!(report.bloodstain_frames > 0);
    assert!(report.bloodstain_replayed);
    assert!(!report.floor_message.is_empty());
    assert!(report.nav_agents == 2);
    assert!(report.anim_events_fired >= 1);
    Ok(())
}
