#![cfg(feature = "luau")]

use pp_base::{DVec3, EngineError, Vec3, WorldTransform};
use pp_ecs::{LocalTransform, World};
use pp_script::{
    BudgetKind, CameraCommand, LuauRuntime, PLAYPILOT_HOST_TYPES_LUAU, ScriptBudget,
    ScriptCameraState, ScriptHealth, ScriptId, ScriptLogLevel, ScriptRaycastHandler,
    ScriptRaycastHit, ScriptValue,
};

#[test]
fn typed_luau_script_executes_hook_and_tick() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let id = ScriptId::new("typed_math");

    vm.load_script(
        id.clone(),
        r#"
        local total: number = 0

        local function on_tick(dt: number): number
            local step: number = dt * 2.0
            total += step
            return total
        end

        return { on_tick = on_tick }
        "#,
    )
    .expect("typed Luau script should load");

    let first = vm
        .call_hook(
            &id,
            "on_tick",
            &[ScriptValue::Float(0.25)],
            BudgetKind::Tick,
        )
        .expect("on_tick should succeed");
    assert_eq!(first.as_float(), Some(0.5));

    let ticked = vm.tick_all(0.5);
    assert_eq!(ticked, 1);

    let third = vm
        .call_hook(&id, "on_tick", &[ScriptValue::Float(0.5)], BudgetKind::Tick)
        .expect("on_tick should accumulate");
    assert_eq!(third.as_float(), Some(2.5));
    assert_eq!(vm.health(&id), Some(&ScriptHealth::Active));
}

#[test]
fn sandbox_denies_unsafe_globals_and_os_execute() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let id = ScriptId::new("sandbox_probe");

    vm.load_script(
        id.clone(),
        r#"
        function check(): string
            local leaks = {}
            if io ~= nil then table.insert(leaks, "io") end
            if debug ~= nil then table.insert(leaks, "debug") end
            if package ~= nil then table.insert(leaks, "package") end
            if require ~= nil then table.insert(leaks, "require") end
            if dofile ~= nil then table.insert(leaks, "dofile") end
            if loadfile ~= nil then table.insert(leaks, "loadfile") end
            if collectgarbage ~= nil then table.insert(leaks, "collectgarbage") end
            if load ~= nil then table.insert(leaks, "load") end
            if loadstring ~= nil then table.insert(leaks, "loadstring") end
            if os ~= nil and os.execute ~= nil then table.insert(leaks, "os.execute") end
            if os ~= nil and os.exit ~= nil then table.insert(leaks, "os.exit") end
            if os ~= nil and os.remove ~= nil then table.insert(leaks, "os.remove") end
            if os ~= nil and os.getenv ~= nil then table.insert(leaks, "os.getenv") end
            if _G.io ~= nil then table.insert(leaks, "_G.io") end
            if _G.debug ~= nil then table.insert(leaks, "_G.debug") end
            return table.concat(leaks, ",")
        end

        function try_exec(): boolean
            local ok = pcall(function()
                os.execute("echo nope")
            end)
            return ok
        end

        function try_mutate_os(): boolean
            local ok = pcall(function()
                os.execute = function() return 0 end
            end)
            return ok
        end
        "#,
    )
    .expect("sandbox probe should load");

    let leaks = vm
        .call_hook(&id, "check", &[], BudgetKind::Event)
        .expect("check should run");
    assert_eq!(leaks.as_str(), Some(""));

    let exec_ok = vm
        .call_hook(&id, "try_exec", &[], BudgetKind::Event)
        .expect("try_exec should return false");
    assert_eq!(exec_ok.as_bool(), Some(false));

    let mutate_ok = vm
        .call_hook(&id, "try_mutate_os", &[], BudgetKind::Event)
        .expect("try_mutate_os should return false");
    assert_eq!(mutate_ok.as_bool(), Some(false));
}

#[test]
fn sandbox_protects_global_metatable_and_isolates_siblings() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let attacker = ScriptId::new("attacker");
    let sibling = ScriptId::new("sibling");

    vm.load_script(
        attacker.clone(),
        r#"
        function attack(): string
            local mt = getmetatable(_G)
            if type(mt) == "table" then
                return "metatable-exposed"
            end
            local set_ok = pcall(function()
                setmetatable(_G, {})
            end)
            if set_ok then
                return "setmetatable-allowed"
            end
            local mutate_math_ok = pcall(function()
                math.abs = function(_x) return 0 end
            end)
            if mutate_math_ok then
                return "math-mutated"
            end
            _G.only_in_attacker = 999
            return "blocked"
        end
        "#,
    )
    .expect("attacker should load");

    vm.load_script(
        sibling.clone(),
        r#"
        function verify_clean(): boolean
            return _G.only_in_attacker == nil and math.abs(-7) == 7 and poison == nil
        end
        "#,
    )
    .expect("sibling should load");

    let attack_res = vm
        .call_hook(&attacker, "attack", &[], BudgetKind::Event)
        .expect("attack probe should complete");
    assert_eq!(attack_res.as_str(), Some("blocked"));

    let sibling_clean = vm
        .call_hook(&sibling, "verify_clean", &[], BudgetKind::Event)
        .expect("sibling verify should complete");
    assert_eq!(sibling_clean.as_bool(), Some(true));
}

#[test]
fn module_exports_index_metamethod_cannot_bypass_budget_in_resolve_hook() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let id = ScriptId::new("evil_exports");

    vm.load_script(
        id.clone(),
        r#"
        return setmetatable({}, {
            __index = function(_self, _key)
                while true do
                end
            end
        })
        "#,
    )
    .expect("script with hostile __index should load");

    let err = vm
        .call_hook(
            &id,
            "on_tick",
            &[ScriptValue::Float(0.016)],
            BudgetKind::Tick,
        )
        .expect_err("raw_get must not trigger __index or hang");
    assert!(
        matches!(err, EngineError::NotFound(_)),
        "expected NotFound, got {err:?}"
    );
    assert_eq!(vm.tick_all(0.016), 0);
}

#[test]
fn infinite_loop_aborts_with_budget_exceeded() {
    let budget = ScriptBudget {
        tick_budget_ms: 5.0,
        event_budget_ms: 5.0,
        init_budget_ms: 50.0,
        memory_limit_bytes: 4 * 1024 * 1024,
        max_consecutive_errors: 3,
    };
    let mut vm = LuauRuntime::new(budget).expect("runtime should initialize");
    let id = ScriptId::new("runaway");

    vm.load_script(
        id.clone(),
        r#"
        function spin()
            while true do
            end
        end

        function spin_pcall()
            pcall(function()
                while true do
                end
            end)
        end
        "#,
    )
    .expect("script should load");

    let err = vm
        .call_hook(&id, "spin", &[], BudgetKind::Tick)
        .expect_err("infinite loop must abort");
    assert!(
        matches!(err, EngineError::BudgetExceeded(_)),
        "expected BudgetExceeded, got {err:?}"
    );

    let err_pcall = vm
        .call_hook(&id, "spin_pcall", &[], BudgetKind::Tick)
        .expect_err("pcall-wrapped infinite loop must still abort with BudgetExceeded");
    assert!(
        matches!(err_pcall, EngineError::BudgetExceeded(_)),
        "expected BudgetExceeded, got {err_pcall:?}"
    );
}

#[test]
fn memory_limit_aborts_allocation_and_host_survives() {
    let budget = ScriptBudget {
        tick_budget_ms: 50.0,
        event_budget_ms: 50.0,
        init_budget_ms: 50.0,
        memory_limit_bytes: 1024 * 1024,
        max_consecutive_errors: 3,
    };
    let mut vm = LuauRuntime::new(budget).expect("runtime should initialize");
    let hungry = ScriptId::new("hungry");
    let healthy = ScriptId::new("healthy");

    vm.load_script(
        hungry.clone(),
        r#"
        function blow_up()
            local data = {}
            local chunk = string.rep("A", 4096)
            for i = 1, 2000 do
                data[i] = chunk .. tostring(i)
            end
            return #data
        end
        "#,
    )
    .expect("hungry script should load");

    vm.load_script(
        healthy.clone(),
        r#"
        function ping(): string
            return "ok"
        end
        "#,
    )
    .expect("healthy script should load");

    let err = vm
        .call_hook(&hungry, "blow_up", &[], BudgetKind::Event)
        .expect_err("huge allocation must fail cleanly");
    assert!(
        matches!(err, EngineError::BudgetExceeded(_)),
        "expected BudgetExceeded, got {err:?}"
    );

    let ping = vm
        .call_hook(&healthy, "ping", &[], BudgetKind::Event)
        .expect("sibling script must keep working after OOM abort");
    assert_eq!(ping.as_str(), Some("ok"));
    assert!(vm.used_memory_bytes() <= 1024 * 1024);
}

#[test]
fn script_is_quarantined_after_three_consecutive_errors_while_sibling_runs() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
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

    vm.load_script(
        good.clone(),
        r#"
        local count = 0
        function on_tick(_dt: number)
            count += 1
            host.emit_event("tick", count)
        end
        "#,
    )
    .expect("steady script should load");

    // First two ticks fail on `faulty` but do not quarantine it yet.
    assert_eq!(vm.tick_all(0.016), 1);
    assert_eq!(vm.health(&bad), Some(&ScriptHealth::Active));
    assert_eq!(vm.tick_all(0.016), 1);
    assert_eq!(vm.health(&bad), Some(&ScriptHealth::Active));

    // Third consecutive failure quarantines `faulty`.
    assert_eq!(vm.tick_all(0.016), 1);
    match vm.health(&bad) {
        Some(ScriptHealth::Quarantined { errors, last_error }) => {
            assert_eq!(*errors, 3);
            assert!(last_error.contains("boom"));
        }
        other => panic!("expected quarantined state, got {other:?}"),
    }

    // Fourth tick skips `faulty` while `steady` continues executing every tick.
    assert_eq!(vm.tick_all(0.016), 1);
    let events = vm.drain_events();
    assert_eq!(events.len(), 4);
    assert_eq!(events[3].source, good);
    assert_eq!(events[3].name, "tick");
    assert_eq!(events[3].payload.as_float(), Some(4.0));
}

#[test]
fn hot_reload_swaps_behavior_and_recovers_quarantined_script() {
    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    let id = ScriptId::new("reloadable");

    vm.load_script(
        id.clone(),
        r#"
        function on_tick(_dt: number): string
            error("broken v1")
        end
        "#,
    )
    .expect("v1 should load");

    for _ in 0..3 {
        assert_eq!(vm.tick_all(0.016), 0);
    }
    assert!(matches!(
        vm.health(&id),
        Some(ScriptHealth::Quarantined { errors: 3, .. })
    ));

    // Failed reload leaves existing script state untouched.
    let syntax_err = vm
        .reload_script(&id, "function on_tick( end")
        .expect_err("invalid reload syntax must fail");
    assert!(matches!(syntax_err, EngineError::InvalidArgument(_)));
    assert!(matches!(
        vm.health(&id),
        Some(ScriptHealth::Quarantined { errors: 3, .. })
    ));

    // Clean reload recovers the script and replaces behavior.
    vm.reload_script(
        &id,
        r#"
        function on_tick(dt: number): number
            return dt * 10.0
        end
        "#,
    )
    .expect("valid v2 reload should succeed");

    assert_eq!(vm.health(&id), Some(&ScriptHealth::Active));
    let value = vm
        .call_hook(&id, "on_tick", &[ScriptValue::Float(0.5)], BudgetKind::Tick)
        .expect("reloaded script should execute");
    assert_eq!(value.as_float(), Some(5.0));
}

#[test]
fn event_log_and_ecs_transform_bridge_round_trip() {
    let mut world = World::new();
    let entity = world.spawn().expect("spawn should succeed");
    world
        .insert(
            entity,
            LocalTransform::new(WorldTransform::from_position(DVec3::new(10.0, 2.0, -3.0))),
        )
        .expect("insert LocalTransform should succeed");

    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    vm.sync_from_world(&world);

    let id = ScriptId::new("mover");
    vm.load_script(
        id.clone(),
        r#"
        function move_entity(index: number, gen: number, dx: number)
            local tx = host.get_entity_transform(index, gen)
            assert(tx ~= nil, "missing transform snapshot")
            host.log("info", "moving entity")
            host.translate_entity(index, gen, dx, 0.0, 5.0)
            host.emit_event("entity_moved", tx.px + dx)
        end
        "#,
    )
    .expect("mover script should load");

    let _ = vm
        .call_hook(
            &id,
            "move_entity",
            &[
                ScriptValue::Int(i64::from(entity.index())),
                ScriptValue::Int(i64::from(entity.generation())),
                ScriptValue::Float(4.5),
            ],
            BudgetKind::Event,
        )
        .expect("move_entity should succeed");

    let applied = vm
        .apply_commands_to_world(&mut world)
        .expect("apply_commands_to_world should succeed");
    assert_eq!(applied, 1);

    let updated = world
        .get::<LocalTransform>(entity)
        .expect("entity should retain LocalTransform");
    assert_eq!(updated.0.position, DVec3::new(14.5, 2.0, 2.0));

    let events = vm.drain_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].source, id);
    assert_eq!(events[0].name, "entity_moved");
    assert_eq!(events[0].payload.as_float(), Some(14.5));

    let logs = vm.drain_logs();
    assert_eq!(logs.len(), 1);
    assert_eq!(logs[0].source, id);
    assert_eq!(logs[0].level, ScriptLogLevel::Info);
    assert_eq!(logs[0].message, "moving entity");
}

#[test]
fn full_gameplay_host_bindings_and_stats_round_trip() {
    assert!(PLAYPILOT_HOST_TYPES_LUAU.contains("export type PlayPilotHost"));
    assert!(PLAYPILOT_HOST_TYPES_LUAU.contains("raycast:"));

    let mut world = World::new();
    let hero = world.spawn().expect("spawn hero");
    world
        .insert(
            hero,
            LocalTransform::new(WorldTransform::from_position(DVec3::new(0.0, 1.0, 0.0))),
        )
        .expect("insert hero transform");

    let mut vm = LuauRuntime::with_default_budget().expect("runtime should initialize");
    vm.sync_from_world(&world);
    vm.set_world_flag("gate_open", false).expect("set flag");
    vm.set_camera_state(ScriptCameraState {
        position: DVec3::new(0.0, 2.5, 6.0),
        forward: Vec3::NEG_Z,
        fov_deg: 65.0,
    });
    vm.set_raycast_handler(Some(ScriptRaycastHandler::new(|origin, dir, max_dist| {
        if dir.z < -0.5 && max_dist >= 5.0 {
            Some(ScriptRaycastHit {
                hit_entity_raw: 42,
                distance: 4.0,
                point: origin + dir.as_dvec3() * 4.0,
                normal: Vec3::Z,
            })
        } else {
            None
        }
    })));

    let id = ScriptId::new("gameplay_driver");
    vm.load_script(
        id.clone(),
        r#"--!strict
        function run(idx: number, gen: number): number
            assert(host.entity_exists(idx, gen), "hero must exist")
            assert(not host.get_flag("gate_open"), "gate starts closed")
            host.set_flag("gate_open", true)
            host.spawn_entity("spark", 3.0, 1.0, -2.0)
            host.trigger_anim(idx, gen, "slash_light", 0.1)
            host.play_audio("ui_click", 0.7, 1.0)
            host.play_audio_3d("parry_ring", 1.0, 1.5, -2.0, 0.9, 1.05)

            local cam = host.get_camera()
            assert(cam.fov_deg == 65.0, "camera fov mismatch")
            host.camera_shake(0.35, 0.25)
            host.camera_set_fov(72.0)
            host.camera_focus(0.0, 1.5, -4.0, 0.4)

            local hit = host.raycast(0.0, 1.0, 0.0, 0.0, 0.0, -2.0, 10.0)
            assert(hit ~= nil and hit.entity_raw == 42, "raycast should hit")
            local miss = host.raycast(0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 10.0)
            assert(miss == nil, "raycast should miss")
            return hit.distance
        end

        function remove_hero(idx: number, gen: number)
            host.despawn_entity(idx, gen)
        end

        function bad_fov(): boolean
            return pcall(function() host.camera_set_fov(500.0) end)
        end

        function bad_ray(): boolean
            return pcall(function() host.raycast(0/0, 0, 0, 0, 0, -1, 5) end)
        end
        "#,
    )
    .expect("script should load");

    let dist = vm
        .call_hook(
            &id,
            "run",
            &[
                ScriptValue::Int(i64::from(hero.index())),
                ScriptValue::Int(i64::from(hero.generation())),
            ],
            BudgetKind::Event,
        )
        .expect("run should succeed");
    assert_eq!(dist.as_float(), Some(4.0));
    assert!(vm.get_world_flag("gate_open"));
    assert_eq!(
        vm.drain_flag_mutations(),
        vec![("gate_open".to_owned(), true)]
    );
    assert_eq!(vm.drain_anim_triggers().len(), 1);
    let cues = vm.drain_audio_cues();
    assert_eq!(cues.len(), 2);
    assert!(cues[0].position.is_none());
    assert_eq!(cues[1].position, Some(DVec3::new(1.0, 1.5, -2.0)));

    let cam_cmds = vm.drain_camera_commands();
    assert_eq!(cam_cmds.len(), 3);
    assert!(
        matches!(cam_cmds[1], CameraCommand::SetFov { fov_deg } if (fov_deg - 72.0).abs() < 1e-4)
    );

    assert_eq!(
        vm.call_hook(&id, "bad_fov", &[], BudgetKind::Event)
            .expect("bad_fov")
            .as_bool(),
        Some(false)
    );
    assert_eq!(
        vm.call_hook(&id, "bad_ray", &[], BudgetKind::Event)
            .expect("bad_ray")
            .as_bool(),
        Some(false)
    );

    // Apply Spawn command -> world now has 2 entities.
    assert_eq!(
        vm.apply_commands_to_world(&mut world).expect("apply spawn"),
        1
    );
    assert_eq!(world.len(), 2);

    // Apply Despawn command -> hero removed, world back to 1 entity.
    let _ = vm
        .call_hook(
            &id,
            "remove_hero",
            &[
                ScriptValue::Int(i64::from(hero.index())),
                ScriptValue::Int(i64::from(hero.generation())),
            ],
            BudgetKind::Event,
        )
        .expect("remove_hero");
    assert_eq!(
        vm.apply_commands_to_world(&mut world)
            .expect("apply despawn"),
        1
    );
    assert!(!world.is_alive(hero));
    assert_eq!(world.len(), 1);

    assert_eq!(vm.script_ids(), vec![id.clone()]);
    let stats = vm.script_stats(&id).expect("stats");
    assert_eq!(stats.health, ScriptHealth::Active);
    assert_eq!(stats.total_calls, 4);
    assert_eq!(stats.total_errors, 0);
    assert_eq!(stats.reloads, 0);

    vm.reload_script(&id, "function ok(): number return 1 end")
        .expect("reload");
    assert_eq!(vm.script_stats(&id).expect("stats after reload").reloads, 1);
}

#[test]
fn headless_ci_profile_is_valid_and_still_aborts_infinite_loops() {
    let default_budget = ScriptBudget::default();
    assert_eq!(default_budget.tick_budget_ms, 2.0);
    assert_eq!(default_budget.event_budget_ms, 10.0);
    assert_eq!(default_budget.init_budget_ms, 50.0);

    let ci_budget = ScriptBudget::headless_ci();
    ci_budget
        .validate()
        .expect("headless_ci budget must validate");
    assert_eq!(ci_budget.tick_budget_ms, 50.0);
    assert_eq!(ci_budget.event_budget_ms, 100.0);
    assert_eq!(ci_budget.init_budget_ms, 250.0);
    assert_eq!(
        ci_budget.memory_limit_bytes,
        default_budget.memory_limit_bytes
    );
    assert_eq!(
        ci_budget.max_consecutive_errors,
        default_budget.max_consecutive_errors
    );

    let mut vm = LuauRuntime::new(ci_budget).expect("runtime should initialize");
    let id = ScriptId::new("runaway_ci");
    vm.load_script(
        id.clone(),
        r#"
        function spin()
            while true do
            end
        end
        "#,
    )
    .expect("script should load");

    let err = vm
        .call_hook(&id, "spin", &[], BudgetKind::Tick)
        .expect_err("infinite loop must still abort under headless_ci budget");
    assert!(
        matches!(err, EngineError::BudgetExceeded(_)),
        "expected BudgetExceeded, got {err:?}"
    );
}
