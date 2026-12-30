#![cfg(not(feature = "luau"))]

use pp_base::{DVec3, EngineError, Vec3, WorldTransform};
use pp_ecs::{LocalTransform, World};
use pp_script::{
    BudgetKind, LuauRuntime, ScriptBudget, ScriptCameraState, ScriptHealth, ScriptId,
    ScriptRaycastHandler, ScriptValue,
};

const SAMPLE_SCRIPT_V1: &str = r#"--!strict
-- Generic PlayPilot test script (revision 1)

local REVISION: number = 1
local counter: number = 0

local function on_tick(dt: number): string
	if dt > 0 then
		counter += 1
	end
	return "ok"
end

local function on_event(_name: string): string
	return "event_ok"
end

local function get_state(): string
	return "ready"
end

return {
	on_tick = on_tick,
	on_event = on_event,
	get_state = get_state,
}
"#;

const SAMPLE_SCRIPT_V2: &str = r#"--!strict
-- Generic PlayPilot test script (revision 2)

local REVISION: number = 2

local function on_tick(_dt: number): string
	return "tick_v2"
end

local function get_state(): string
	return "updated"
end

return {
	on_tick = on_tick,
	get_state = get_state,
}
"#;

#[test]
fn load_call_tick_and_generic_state_reporting() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let id = ScriptId::new("actor_brain");
    vm.load_script(id.clone(), SAMPLE_SCRIPT_V1)
        .expect("v1 script should load");
    assert_eq!(vm.script_count(), 1);
    assert_eq!(vm.health(&id), Some(&ScriptHealth::Active));
    assert!(vm.used_memory_bytes() > 0);

    let initial = vm
        .call_hook(&id, "get_state", &[], BudgetKind::Event)
        .expect("get_state should succeed");
    assert!(
        initial
            .as_str()
            .is_some_and(|s| s.contains("script=actor_brain;rev=1;hook=get_state;ticks=0;"))
    );

    assert_eq!(vm.tick_all(0.016), 1);
    let after_tick = vm
        .call_hook(&id, "get_state", &[], BudgetKind::Event)
        .expect("get_state after tick");
    assert!(
        after_tick
            .as_str()
            .is_some_and(|s| s.contains("rev=1;hook=get_state;ticks=1;"))
    );

    let ev = vm
        .call_hook(
            &id,
            "on_event",
            &[ScriptValue::Str("ping".to_owned())],
            BudgetKind::Event,
        )
        .expect("on_event should succeed");
    assert!(ev.as_str().is_some_and(|s| s.contains("hook=on_event;")));
}

#[test]
fn hot_reload_replaces_revision_and_preserves_prior_on_syntax_error() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let id = ScriptId::new("actor_brain");
    vm.load_script(id.clone(), SAMPLE_SCRIPT_V1)
        .expect("v1 should load");

    for bad in [
        "   ",
        "function on_tick( end",
        "local s = \"unterminated",
        "local t = { 1, 2",
    ] {
        let err = vm
            .reload_script(&id, bad)
            .expect_err("invalid source must fail reload");
        assert!(matches!(err, EngineError::InvalidArgument(_)));
    }

    let still_v1 = vm
        .call_hook(&id, "get_state", &[], BudgetKind::Event)
        .expect("v1 must remain intact");
    assert!(still_v1.as_str().is_some_and(|s| s.contains("rev=1;")));

    vm.reload_script(&id, SAMPLE_SCRIPT_V2)
        .expect("v2 reload should succeed");
    let v2 = vm
        .call_hook(&id, "get_state", &[], BudgetKind::Event)
        .expect("v2 get_state should succeed");
    assert!(v2.as_str().is_some_and(|s| s.contains("rev=2;")));

    assert!(vm.unload_script(&id));
    assert_eq!(vm.script_count(), 0);
}

#[test]
fn quarantine_after_max_consecutive_errors_and_missing_hook_is_non_fatal() {
    let budget = ScriptBudget {
        max_consecutive_errors: 3,
        ..ScriptBudget::default()
    };
    let mut vm = LuauRuntime::new(budget).expect("runtime should initialize");
    let bad = ScriptId::new("faulty");
    let good = ScriptId::new("steady");

    vm.load_script(
        bad.clone(),
        r#"
        function on_tick(_dt: number)
            error("boom")
        end
        "#,
    )
    .expect("faulty script should load");
    vm.load_script(good.clone(), SAMPLE_SCRIPT_V1)
        .expect("steady script should load");

    let missing = vm
        .call_hook(&bad, "nonexistent", &[], BudgetKind::Event)
        .expect_err("missing hook should return NotFound");
    assert!(matches!(missing, EngineError::NotFound(_)));
    assert_eq!(vm.health(&bad), Some(&ScriptHealth::Active));

    assert_eq!(vm.tick_all(0.016), 1);
    assert_eq!(vm.health(&bad), Some(&ScriptHealth::Active));
    assert_eq!(vm.tick_all(0.016), 1);
    assert_eq!(vm.health(&bad), Some(&ScriptHealth::Active));
    assert_eq!(vm.tick_all(0.016), 1);
    assert!(matches!(
        vm.health(&bad),
        Some(ScriptHealth::Quarantined { errors: 3, .. })
    ));

    let logs = vm.drain_logs();
    assert_eq!(logs.len(), 3);
    assert_eq!(logs[0].message, "boom");

    let blocked = vm
        .call_hook(
            &bad,
            "on_tick",
            &[ScriptValue::Float(0.016)],
            BudgetKind::Tick,
        )
        .expect_err("quarantined script must reject hook calls");
    assert!(matches!(blocked, EngineError::BudgetExceeded(_)));
}

#[test]
fn world_sync_and_gc_and_command_drain_work() {
    let mut world = World::new();
    let entity = world.spawn().expect("spawn");
    world
        .insert(
            entity,
            LocalTransform::new(WorldTransform::from_position(DVec3::new(1.0, 2.0, 3.0))),
        )
        .expect("insert transform");

    let vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    vm.sync_from_world(&world);
    vm.sync_entity_transform(
        entity,
        WorldTransform::from_position(DVec3::new(4.0, 5.0, 6.0)),
    );
    assert!(vm.drain_commands().is_empty());
    assert_eq!(vm.apply_commands_to_world(&mut world).expect("apply"), 0);
    vm.collect_garbage().expect("gc noop");
}

#[test]
fn wasm_vm_api_parity_stats_flags_camera_and_reload_recovery() {
    let budget = ScriptBudget {
        max_consecutive_errors: 3,
        memory_limit_bytes: 1536,
        ..ScriptBudget::default()
    };
    let mut vm = LuauRuntime::new(budget).expect("runtime should initialize");
    let id = ScriptId::new("parity");

    // Source exceeding memory cap is rejected cleanly.
    let huge = format!("local x = \"{}\"", "a".repeat(2048));
    assert!(matches!(
        vm.load_script(id.clone(), &huge),
        Err(EngineError::BudgetExceeded(_))
    ));

    vm.load_script(
        id.clone(),
        r#"
        function on_tick(_dt: number)
            error("fault")
        end
        "#,
    )
    .expect("load faulty");
    assert_eq!(vm.script_ids(), vec![id.clone()]);
    for _ in 0..3 {
        let _ = vm.tick_all(0.016);
    }
    let stats_q = vm.script_stats(&id).expect("stats");
    assert!(stats_q.health.is_quarantined());
    assert_eq!(stats_q.total_calls, 3);
    assert_eq!(stats_q.total_errors, 3);

    vm.reload_script(&id, SAMPLE_SCRIPT_V2)
        .expect("reload recovers script");
    let stats_r = vm.script_stats(&id).expect("stats after reload");
    assert!(stats_r.health.is_active());
    assert_eq!(stats_r.reloads, 1);

    vm.set_raycast_handler(Some(ScriptRaycastHandler::new(|_, _, _| None)));
    vm.set_world_flag("boss_defeated", true).expect("set flag");
    assert!(vm.get_world_flag("boss_defeated"));
    assert!(vm.drain_flag_mutations().is_empty());
    assert!(vm.drain_anim_triggers().is_empty());
    assert!(vm.drain_audio_cues().is_empty());

    let cam = ScriptCameraState {
        position: DVec3::new(1.0, 2.0, 3.0),
        forward: Vec3::NEG_Z,
        fov_deg: 70.0,
    };
    vm.set_camera_state(cam);
    assert_eq!(vm.camera_state(), cam);
    assert!(vm.drain_camera_commands().is_empty());
}

#[test]
fn wasm_vm_accepts_luau_if_expressions_and_boss_ai_script() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let boss_id = ScriptId::new("scripts/boss_ai.luau");
    let boss_src = include_str!("../../../samples/souls-sandbox/scripts/boss_ai.luau");

    vm.load_script(boss_id.clone(), boss_src)
        .expect("live boss_ai.luau with if-expressions must load cleanly in wasm_vm");
    let decision = vm
        .call_hook(
            &boss_id,
            "decide",
            &[
                ScriptValue::Float(4.5),
                ScriptValue::Float(0.8),
                ScriptValue::Str("heal".to_owned()),
            ],
            BudgetKind::Event,
        )
        .expect("decide hook should be callable in wasm_vm");
    assert_ne!(decision, ScriptValue::Nil);

    let expr_id = ScriptId::new("if_expr");
    let expr_src = r#"
        local function pick(flag: boolean): number
            local a = if flag then 1 else 2
            local b = math.max(if flag then 3 else 4, a)
            return if b > 2 then b else a
        end
    "#;
    vm.load_script(expr_id.clone(), expr_src)
        .expect("if-expressions in assignment, call arg, and return must load");
    vm.reload_script(&expr_id, expr_src)
        .expect("reload of if-expression script must succeed");

    let missing_end = "if x then\n    return 1\n";
    assert!(matches!(
        vm.reload_script(&expr_id, missing_end),
        Err(EngineError::InvalidArgument(_))
    ));
}

#[test]
fn wasm_vm_accepts_headless_ci_budget_profile() {
    let budget = ScriptBudget::headless_ci();
    assert_eq!(budget.tick_budget_ms, 50.0);
    assert_eq!(budget.event_budget_ms, 100.0);
    assert_eq!(budget.init_budget_ms, 250.0);

    let vm = LuauRuntime::new(budget.clone()).expect("wasm_vm should accept headless_ci budget");
    assert_eq!(vm.budget(), &budget);
}
