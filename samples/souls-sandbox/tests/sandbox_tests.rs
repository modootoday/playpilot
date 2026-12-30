//! Integration tests for PlayPilot's 14-crate + `pp-cook` Souls vertical slice.

#![forbid(unsafe_code)]

use pp_base::EngineResult;
use pp_editor::StudioPlaytestReport;
use souls_sandbox_core::{
    SANDBOX_TICK_COUNT, run_headless_sandbox, run_playtest_telemetry_harness,
};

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

#[test]
fn playtest_telemetry_harness_returns_valid_json_diagnostics() -> EngineResult<()> {
    let report = run_playtest_telemetry_harness()?;
    assert!(report.passed);
    assert_eq!(report.state_digest, 0x8d7b_c50f_71b5_858c);
    assert_eq!(report.balance.entity_count, 4);
    assert_eq!(report.balance.script_count, 1);
    assert_eq!(report.balance.enabled_script_count, 1);
    assert!(report.balance.parries >= 1);
    assert!(report.balance.stance_breaks >= 1);
    assert!(report.balance.guard_counters >= 1);
    assert!(report.balance.ripostes >= 1);
    assert!(report.balance.roll_evades >= 1);
    assert!(report.balance.swept_hits >= 1);
    assert!(report.balance.hot_reload_verified);
    assert_eq!(report.collision.rhi_leaks, 0);
    assert!(report.perf.within_budget);

    let json = report.to_json()?;
    let decoded = StudioPlaytestReport::from_json(&json)?;
    assert_eq!(decoded.schema_version, report.schema_version);
    assert_eq!(decoded.passed, report.passed);
    assert_eq!(decoded.state_digest, report.state_digest);
    assert_eq!(decoded.balance, report.balance);
    assert_eq!(
        decoded.collision.overlap_pairs,
        report.collision.overlap_pairs
    );
    assert_eq!(
        decoded.collision.out_of_bounds_entities,
        report.collision.out_of_bounds_entities
    );
    assert_eq!(decoded.collision.rhi_leaks, report.collision.rhi_leaks);
    assert_eq!(decoded.perf.ticks_executed, report.perf.ticks_executed);
    assert_eq!(decoded.perf.budget_fps, report.perf.budget_fps);
    assert_eq!(decoded.perf.within_budget, report.perf.within_budget);

    let assert_approx = |left: f64, right: f64, label: &str| {
        let tol = 1e-6 * right.abs().max(1.0);
        assert!(
            (left - right).abs() <= tol,
            "{label} mismatch: left={left} right={right} tol={tol}"
        );
    };
    assert_approx(
        decoded.collision.max_penetration,
        report.collision.max_penetration,
        "collision.max_penetration",
    );
    assert_approx(
        decoded.perf.avg_tick_us,
        report.perf.avg_tick_us,
        "perf.avg_tick_us",
    );
    assert_approx(
        decoded.perf.p95_tick_us,
        report.perf.p95_tick_us,
        "perf.p95_tick_us",
    );
    assert_approx(
        decoded.perf.max_tick_us,
        report.perf.max_tick_us,
        "perf.max_tick_us",
    );
    assert_approx(
        decoded.perf.estimated_fps,
        report.perf.estimated_fps,
        "perf.estimated_fps",
    );
    Ok(())
}
