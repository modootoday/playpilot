#![cfg(not(feature = "luau"))]

use pp_base::{DVec3, EngineError, WorldTransform};
use pp_ecs::{LocalTransform, World};
use pp_script::{BudgetKind, LuauRuntime, ScriptBudget, ScriptHealth, ScriptId, ScriptValue};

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
