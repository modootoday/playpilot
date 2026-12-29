--!strict
-- PlayPilot Souls Sandbox Boss AI (v1: Measured Guardian)
-- Gradual-typed, deterministic, hot-reloadable Luau encounter brain.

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
