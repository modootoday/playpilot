#![cfg(not(feature = "luau"))]

use pp_base::{DVec3, EngineError, WorldTransform};
use pp_ecs::{LocalTransform, World};
use pp_script::{BudgetKind, LuauRuntime, ScriptBudget, ScriptHealth, ScriptId, ScriptValue};

const BOSS_AI_V1: &str = r#"--!strict
-- PlayPilot Souls Sandbox Boss AI (v1: Measured Guardian)

local REVISION: number = 1
local PHASE_TWO_THRESHOLD: number = 0.50

local phase: number = 1
local last_event: string = "none"
local hold_ticks: number = 0
local last_intent: string = "idle"
local elapsed_ticks: number = 0

local function format_state(intent: string, delay: number, react: string): string
	return string.format(
		"rev=%d;style=measured;phase=%d;intent=%s;hold_ticks=%d;react=%s",
		REVISION,
		phase,
		intent,
		delay,
		react
	)
end

local function select_attack(distance: number, current_phase: number): (string, number)
	if distance <= 3.2 then
		if current_phase == 2 then
			return "delayed_double_cleave", 30
		end
		return "delayed_cleave", 36
	elseif distance <= 7.5 then
		if current_phase == 2 then
			return "sweeping_thrust", 24
		end
		return "stepping_slash", 28
	else
		return "closing_leap", 18
	end
end

local function decide(distance: number, hp_ratio: number, event_name: string?): string
	if hp_ratio <= PHASE_TWO_THRESHOLD and phase < 2 then
		phase = 2
		host.emit_event("boss_phase_change", 2)
		host.log("info", "boss entered phase 2")
	end

	if event_name == "heal" then
		last_event = "heal"
		hold_ticks = if phase == 2 then 14 else 18
		last_intent = "punish_lunge"
		host.emit_event("boss_react", "heal_punish")
		return format_state(last_intent, hold_ticks, "heal_punish")
	elseif event_name == "roll" then
		last_event = "roll"
		hold_ticks = if phase == 2 then 26 else 32
		last_intent = "roll_catch_hold"
		host.emit_event("boss_react", "roll_catch")
		return format_state(last_intent, hold_ticks, "roll_catch")
	end

	local intent, delay = select_attack(distance, phase)
	last_intent = intent
	hold_ticks = delay
	return format_state(intent, delay, last_event)
end

local function on_event(event_name: string, distance: number): string
	last_event = event_name
	if event_name == "heal" then
		hold_ticks = 16
		last_intent = "punish_lunge"
		return format_state(last_intent, hold_ticks, "heal_punish")
	elseif event_name == "roll" then
		hold_ticks = 30
		last_intent = "roll_catch_hold"
		return format_state(last_intent, hold_ticks, "roll_catch")
	end
	local intent, delay = select_attack(distance, phase)
	last_intent = intent
	hold_ticks = delay
	return format_state(intent, delay, event_name)
end

local function on_tick(dt: number): string
	if dt > 0 then
		elapsed_ticks += 1
	end
	if hold_ticks > 0 then
		hold_ticks -= 1
	end
	return format_state(last_intent, hold_ticks, last_event)
end

local function get_state(): string
	return format_state(last_intent, hold_ticks, last_event)
end

return {
	decide = decide,
	on_event = on_event,
	on_tick = on_tick,
	get_state = get_state,
}
"#;

const BOSS_AI_V2: &str = r#"--!strict
-- PlayPilot Souls Sandbox Boss AI (v2: Aggressive Warden)

local REVISION: number = 2
local phase: number = 2
local last_event: string = "none"
local hold_ticks: number = 0
local last_intent: string = "relentless_flurry"

local function format_state(intent: string, delay: number, react: string): string
	return string.format(
		"rev=%d;style=aggressive;phase=%d;intent=%s;hold_ticks=%d;react=%s",
		REVISION,
		phase,
		intent,
		delay,
		react
	)
end

local function decide(distance: number, hp_ratio: number, event_name: string?): string
	if hp_ratio <= 0.50 then
		phase = 2
	end
	if event_name == "heal" then
		last_event = "heal"
		hold_ticks = 8
		last_intent = "sprint_impale"
		host.emit_event("boss_react", "aggressive_heal_punish")
		return format_state(last_intent, hold_ticks, "heal_punish")
	elseif event_name == "roll" then
		last_event = "roll"
		hold_ticks = 14
		last_intent = "delayed_spin_catch"
		host.emit_event("boss_react", "aggressive_roll_catch")
		return format_state(last_intent, hold_ticks, "roll_catch")
	end
	if distance <= 3.5 then
		last_intent = "relentless_flurry"
		hold_ticks = 12
	else
		last_intent = "gap_close_slam"
		hold_ticks = 10
	end
	return format_state(last_intent, hold_ticks, last_event)
end

local function on_event(event_name: string, _distance: number): string
	last_event = event_name
	hold_ticks = 10
	last_intent = "aggressive_counter"
	return format_state(last_intent, hold_ticks, event_name)
end

local function on_tick(_dt: number): string
	if hold_ticks > 0 then
		hold_ticks -= 1
	end
	return format_state(last_intent, hold_ticks, last_event)
end

local function get_state(): string
	return format_state(last_intent, hold_ticks, last_event)
end

return {
	decide = decide,
	on_event = on_event,
	on_tick = on_tick,
	get_state = get_state,
}
"#;

#[test]
fn load_decide_event_tick_and_get_state_v1() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let id = ScriptId::new("boss_ai");
    vm.load_script(id.clone(), BOSS_AI_V1)
        .expect("v1 boss AI should load");
    assert_eq!(vm.script_count(), 1);
    assert_eq!(vm.health(&id), Some(&ScriptHealth::Active));
    assert!(vm.used_memory_bytes() > 0);

    let initial = vm
        .call_hook(&id, "get_state", &[], BudgetKind::Event)
        .expect("get_state should succeed");
    assert_eq!(
        initial.as_str(),
        Some("rev=1;style=measured;phase=1;intent=idle;hold_ticks=0;react=none")
    );

    let p1 = vm
        .call_hook(
            &id,
            "decide",
            &[ScriptValue::Float(2.5), ScriptValue::Float(0.9)],
            BudgetKind::Event,
        )
        .expect("decide should succeed");
    assert_eq!(
        p1.as_str(),
        Some("rev=1;style=measured;phase=1;intent=delayed_cleave;hold_ticks=36;react=none")
    );

    let ticked = vm.tick_all(0.016);
    assert_eq!(ticked, 1);
    let after_tick = vm
        .call_hook(&id, "get_state", &[], BudgetKind::Event)
        .expect("get_state after tick");
    assert_eq!(
        after_tick.as_str(),
        Some("rev=1;style=measured;phase=1;intent=delayed_cleave;hold_ticks=35;react=none")
    );

    let p2_heal = vm
        .call_hook(
            &id,
            "decide",
            &[
                ScriptValue::Float(4.0),
                ScriptValue::Float(0.45),
                ScriptValue::Str("heal".to_owned()),
            ],
            BudgetKind::Event,
        )
        .expect("phase 2 heal punish");
    assert_eq!(
        p2_heal.as_str(),
        Some("rev=1;style=measured;phase=2;intent=punish_lunge;hold_ticks=14;react=heal_punish")
    );

    let events = vm.drain_events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].name, "boss_phase_change");
    assert_eq!(events[0].payload, ScriptValue::Int(2));
    assert_eq!(events[1].name, "boss_react");
    assert_eq!(events[1].payload.as_str(), Some("heal_punish"));

    let logs = vm.drain_logs();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].message, "boss entered phase 2");

    let on_ev = vm
        .call_hook(
            &id,
            "on_event",
            &[ScriptValue::Str("roll".to_owned()), ScriptValue::Float(3.0)],
            BudgetKind::Event,
        )
        .expect("on_event roll");
    assert_eq!(
        on_ev.as_str(),
        Some("rev=1;style=measured;phase=2;intent=roll_catch_hold;hold_ticks=30;react=roll_catch")
    );
}

#[test]
fn hot_reload_v1_to_v2_and_reject_invalid_syntax() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let id = ScriptId::new("boss_ai");
    vm.load_script(id.clone(), BOSS_AI_V1)
        .expect("v1 should load");

    // Empty source, explicit syntax error marker, and unmatched syntax must preserve v1.
    for bad in [
        "   ",
        "-- syntax error\nlocal x = 1",
        "function on_tick( end",
    ] {
        let err = vm
            .reload_script(&id, bad)
            .expect_err("invalid source must fail reload");
        assert!(matches!(err, EngineError::InvalidArgument(_)));
    }

    let still_v1 = vm
        .call_hook(&id, "get_state", &[], BudgetKind::Event)
        .expect("v1 must remain intact");
    assert!(
        still_v1
            .as_str()
            .is_some_and(|s| s.starts_with("rev=1;style=measured;"))
    );

    vm.reload_script(&id, BOSS_AI_V2)
        .expect("v2 reload should succeed");
    let v2 = vm
        .call_hook(
            &id,
            "decide",
            &[ScriptValue::Float(2.0), ScriptValue::Float(0.8)],
            BudgetKind::Event,
        )
        .expect("v2 decide should succeed");
    assert_eq!(
        v2.as_str(),
        Some("rev=2;style=aggressive;phase=2;intent=relentless_flurry;hold_ticks=12;react=none")
    );

    let v2_heal = vm
        .call_hook(
            &id,
            "decide",
            &[
                ScriptValue::Float(6.0),
                ScriptValue::Float(0.3),
                ScriptValue::Str("heal".to_owned()),
            ],
            BudgetKind::Event,
        )
        .expect("v2 heal punish");
    assert_eq!(
        v2_heal.as_str(),
        Some("rev=2;style=aggressive;phase=2;intent=sprint_impale;hold_ticks=8;react=heal_punish")
    );
    let events = vm.drain_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload.as_str(), Some("aggressive_heal_punish"));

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
    vm.load_script(good.clone(), BOSS_AI_V1)
        .expect("steady script should load");

    // Missing hook returns NotFound without incrementing error count.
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
