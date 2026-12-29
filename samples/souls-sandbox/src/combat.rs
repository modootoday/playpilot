//! Deterministic 60 Hz Souls combat state machine, stamina/poise/stance economy,
//! dodge i-frames, parry windows, guard-counters, ripostes, and swept blade queries.

use pp_base::{DVec3, EngineResult, SeededRng};
use pp_physics::{BodyHandle, PhysicsBackend, SweepHit, SweptWeaponQuery};

/// Equipment load weight bracket controlling roll i-frames and stamina recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EquipLoadTier {
    /// Under 30% equip load: longest i-frames and fastest stamina regen.
    Light,
    /// 30% to 70% equip load: balanced roll and stamina regen.
    Medium,
    /// 70% to 100% equip load: heavy roll with shorter i-frames.
    Heavy,
    /// Over 100% equip load: slow recovery and minimal dodge window.
    Overloaded,
}

impl EquipLoadTier {
    /// Classifies an equipment load ratio (`current / max`).
    pub fn from_ratio(ratio: f32) -> Self {
        if !ratio.is_finite() || ratio < 0.30 {
            Self::Light
        } else if ratio < 0.70 {
            Self::Medium
        } else if ratio <= 1.0 {
            Self::Heavy
        } else {
            Self::Overloaded
        }
    }

    /// Number of invulnerability ticks at the start of a dodge roll (at 60 Hz).
    pub const fn roll_iframes(self) -> u32 {
        match self {
            Self::Light => 14,
            Self::Medium => 12,
            Self::Heavy => 9,
            Self::Overloaded => 4,
        }
    }

    /// Total duration of a dodge roll in 60 Hz ticks.
    pub const fn roll_duration_ticks(self) -> u32 {
        match self {
            Self::Light => 22,
            Self::Medium => 26,
            Self::Heavy => 34,
            Self::Overloaded => 44,
        }
    }

    /// Stamina regeneration multiplier applied when idle or moving normally.
    pub const fn stamina_regen_multiplier(self) -> f32 {
        match self {
            Self::Light => 1.25,
            Self::Medium => 1.0,
            Self::Heavy => 0.80,
            Self::Overloaded => 0.50,
        }
    }
}

/// Frame-exact definition for a melee attack move at 60 Hz.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttackMoveDef {
    pub name: &'static str,
    pub startup_ticks: u32,
    pub active_ticks: u32,
    pub recovery_ticks: u32,
    pub stamina_cost: f32,
    pub base_damage: f32,
    pub poise_damage: f32,
    pub stance_damage: f32,
    pub parryable: bool,
}

impl AttackMoveDef {
    /// Total duration of the attack in 60 Hz ticks.
    #[inline]
    pub const fn total_ticks(self) -> u32 {
        self.startup_ticks
            .saturating_add(self.active_ticks)
            .saturating_add(self.recovery_ticks)
    }

    /// Returns `true` when `tick` falls inside the active hit window.
    #[inline]
    pub const fn is_active_at(self, tick: u32) -> bool {
        tick >= self.startup_ticks && tick < self.startup_ticks.saturating_add(self.active_ticks)
    }

    /// Standard fast slash attack.
    pub const LIGHT_SLASH: Self = Self {
        name: "light_slash",
        startup_ticks: 6,
        active_ticks: 5,
        recovery_ticks: 10,
        stamina_cost: 16.0,
        base_damage: 110.0,
        poise_damage: 28.0,
        stance_damage: 24.0,
        parryable: true,
    };

    /// Heavy charged strike with high stance damage.
    pub const HEAVY_CLEAVE: Self = Self {
        name: "heavy_cleave",
        startup_ticks: 16,
        active_ticks: 6,
        recovery_ticks: 18,
        stamina_cost: 28.0,
        base_damage: 210.0,
        poise_damage: 55.0,
        stance_damage: 45.0,
        parryable: true,
    };

    /// Fast counter-slash executed immediately after blocking an attack.
    pub const GUARD_COUNTER: Self = Self {
        name: "guard_counter",
        startup_ticks: 7,
        active_ticks: 5,
        recovery_ticks: 12,
        stamina_cost: 20.0,
        base_damage: 185.0,
        poise_damage: 48.0,
        stance_damage: 50.0,
        parryable: false,
    };
}

/// Active combat state of a fighter entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombatAction {
    Idle,
    LightAttack,
    HeavyAttack,
    GuardCounter,
    DodgeRoll,
    Parry,
    Guard,
    Riposte,
    Staggered,
    StanceBroken,
}

/// Result produced when an incoming attack resolves against a defender.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CombatHitOutcome {
    /// Attack passed harmlessly through dodge roll i-frames.
    EvadedByIFrames,
    /// Attack was deflected inside the parry window, breaking attacker stance.
    Parried { stance_break: bool },
    /// Attack was absorbed by a raised guard.
    Guarded {
        chip_damage: f32,
        guard_broken: bool,
    },
    /// Attack landed cleanly, dealing HP/poise/stance damage.
    Hit {
        damage: f32,
        staggered: bool,
        stance_broken: bool,
    },
    /// Critical riposte landed on a stance-broken target.
    Riposte { damage: f32 },
}

/// Complete 60 Hz Souls combat state for one character or boss.
#[derive(Debug, Clone)]
pub struct FighterState {
    pub hp: f32,
    pub max_hp: f32,
    pub stamina: f32,
    pub max_stamina: f32,
    pub poise: f32,
    pub max_poise: f32,
    pub stance: f32,
    pub max_stance: f32,
    pub equip_load: EquipLoadTier,
    pub action: CombatAction,
    pub action_tick: u32,
    pub action_duration: u32,
    pub regen_delay_ticks: u32,
    pub stance_regen_delay_ticks: u32,
    pub guard_counter_window_ticks: u32,
    pub parry_window_start: u32,
    pub parry_window_end: u32,
    pub active_move: Option<AttackMoveDef>,
    pub parry_success_count: u32,
    pub stance_break_count: u32,
    pub guard_counter_count: u32,
    pub riposte_count: u32,
    pub roll_evade_count: u32,
    pub hits_landed: u32,
    pub total_damage_dealt: f32,
}

impl FighterState {
    /// Creates a new fighter at full health, stamina, poise, and stance.
    pub fn new(
        max_hp: f32,
        max_stamina: f32,
        max_poise: f32,
        max_stance: f32,
        equip_load: EquipLoadTier,
    ) -> Self {
        Self {
            hp: max_hp,
            max_hp,
            stamina: max_stamina,
            max_stamina,
            poise: max_poise,
            max_poise,
            stance: max_stance,
            max_stance,
            equip_load,
            action: CombatAction::Idle,
            action_tick: 0,
            action_duration: 0,
            regen_delay_ticks: 0,
            stance_regen_delay_ticks: 0,
            guard_counter_window_ticks: 0,
            parry_window_start: 2,
            parry_window_end: 10,
            active_move: None,
            parry_success_count: 0,
            stance_break_count: 0,
            guard_counter_count: 0,
            riposte_count: 0,
            roll_evade_count: 0,
            hits_landed: 0,
            total_damage_dealt: 0.0,
        }
    }

    /// Returns normalized HP in `[0.0, 1.0]`.
    #[inline]
    pub fn hp_ratio(&self) -> f32 {
        if self.max_hp <= 0.0 {
            0.0
        } else {
            (self.hp / self.max_hp).clamp(0.0, 1.0)
        }
    }

    /// Returns `true` when the fighter is currently inside dodge-roll i-frames.
    #[inline]
    pub fn is_invulnerable(&self) -> bool {
        self.action == CombatAction::DodgeRoll && self.action_tick < self.equip_load.roll_iframes()
    }

    /// Returns `true` when the fighter's active parry window is open.
    #[inline]
    pub fn is_parry_active(&self) -> bool {
        self.action == CombatAction::Parry
            && self.action_tick >= self.parry_window_start
            && self.action_tick < self.parry_window_end
    }

    /// Returns `true` when the fighter is open to a critical riposte.
    #[inline]
    pub fn is_stance_broken(&self) -> bool {
        self.action == CombatAction::StanceBroken
    }

    /// Starts a dodge roll if enough stamina is available.
    pub fn start_roll(&mut self) -> bool {
        if self.action == CombatAction::StanceBroken || self.stamina < 18.0 {
            return false;
        }
        self.spend_stamina(18.0);
        self.action = CombatAction::DodgeRoll;
        self.action_tick = 0;
        self.action_duration = self.equip_load.roll_duration_ticks();
        self.active_move = None;
        true
    }

    /// Starts a timed parry deflection action.
    pub fn start_parry(&mut self) -> bool {
        if self.action == CombatAction::StanceBroken || self.stamina < 12.0 {
            return false;
        }
        self.spend_stamina(12.0);
        self.action = CombatAction::Parry;
        self.action_tick = 0;
        self.action_duration = 18;
        self.active_move = None;
        true
    }

    /// Raises or holds the guard stance.
    pub fn start_guard(&mut self) {
        if self.action == CombatAction::StanceBroken || self.action == CombatAction::Staggered {
            return;
        }
        self.action = CombatAction::Guard;
        self.action_tick = 0;
        self.action_duration = 45;
        self.active_move = None;
    }

    /// Starts an attack move if stamina allows.
    pub fn start_attack(&mut self, move_def: AttackMoveDef, action: CombatAction) -> bool {
        if self.action == CombatAction::StanceBroken || self.stamina < move_def.stamina_cost {
            return false;
        }
        self.spend_stamina(move_def.stamina_cost);
        self.action = action;
        self.action_tick = 0;
        self.action_duration = move_def.total_ticks();
        self.active_move = Some(move_def);
        if action == CombatAction::GuardCounter {
            self.guard_counter_count = self.guard_counter_count.saturating_add(1);
            self.guard_counter_window_ticks = 0;
        }
        true
    }

    /// Starts a guard counter if the post-block counter window is still open.
    pub fn try_guard_counter(&mut self) -> bool {
        if self.guard_counter_window_ticks == 0 {
            return false;
        }
        self.start_attack(AttackMoveDef::GUARD_COUNTER, CombatAction::GuardCounter)
    }

    /// Executes a critical riposte against a stance-broken target.
    pub fn perform_riposte(
        &mut self,
        defender: &mut Self,
        rng: &mut SeededRng,
    ) -> Option<CombatHitOutcome> {
        if !defender.is_stance_broken() || self.stamina < 20.0 {
            return None;
        }
        self.spend_stamina(20.0);
        self.action = CombatAction::Riposte;
        self.action_tick = 0;
        self.action_duration = 28;
        self.active_move = None;

        let variance = 0.96 + rng.next_f32() * 0.08;
        let damage = 420.0 * variance;
        defender.hp = (defender.hp - damage).max(0.0);
        defender.stance = defender.max_stance;
        defender.poise = defender.max_poise;
        defender.action = CombatAction::Idle;
        defender.action_tick = 0;
        defender.action_duration = 0;

        self.riposte_count = self.riposte_count.saturating_add(1);
        self.hits_landed = self.hits_landed.saturating_add(1);
        self.total_damage_dealt += damage;
        Some(CombatHitOutcome::Riposte { damage })
    }

    /// Resolves an incoming attack from `attacker` against `self`.
    pub fn resolve_incoming_hit(
        &mut self,
        attacker: &mut Self,
        move_def: AttackMoveDef,
        rng: &mut SeededRng,
    ) -> CombatHitOutcome {
        if self.is_invulnerable() {
            self.roll_evade_count = self.roll_evade_count.saturating_add(1);
            return CombatHitOutcome::EvadedByIFrames;
        }

        if move_def.parryable && self.is_parry_active() {
            self.parry_success_count = self.parry_success_count.saturating_add(1);
            attacker.force_stance_break();
            return CombatHitOutcome::Parried { stance_break: true };
        }

        if self.action == CombatAction::Guard {
            let stamina_block_cost = move_def.stamina_cost * 0.65;
            let guard_broken = self.stamina < stamina_block_cost;
            self.stamina = (self.stamina - stamina_block_cost).max(0.0);
            self.regen_delay_ticks = 30;
            let chip_damage = if guard_broken {
                move_def.base_damage * 0.45
            } else {
                move_def.base_damage * 0.08
            };
            self.hp = (self.hp - chip_damage).max(0.0);
            if guard_broken {
                self.force_stance_break();
            } else {
                self.guard_counter_window_ticks = 30;
            }
            attacker.total_damage_dealt += chip_damage;
            return CombatHitOutcome::Guarded {
                chip_damage,
                guard_broken,
            };
        }

        let variance = 0.95 + rng.next_f32() * 0.10;
        let damage = move_def.base_damage * variance;
        self.hp = (self.hp - damage).max(0.0);
        self.poise = (self.poise - move_def.poise_damage).max(0.0);
        self.stance = (self.stance - move_def.stance_damage).max(0.0);
        self.stance_regen_delay_ticks = 180;

        let mut stance_broken = false;
        let mut staggered = false;
        if self.stance <= 0.0 && self.action != CombatAction::StanceBroken {
            self.force_stance_break();
            stance_broken = true;
        } else if self.poise <= 0.0 && self.action != CombatAction::StanceBroken {
            self.action = CombatAction::Staggered;
            self.action_tick = 0;
            self.action_duration = 20;
            self.poise = self.max_poise;
            staggered = true;
        }

        attacker.hits_landed = attacker.hits_landed.saturating_add(1);
        attacker.total_damage_dealt += damage;
        CombatHitOutcome::Hit {
            damage,
            staggered,
            stance_broken,
        }
    }

    /// Forces the fighter into the stance-broken state open to riposte.
    pub fn force_stance_break(&mut self) {
        self.stance = 0.0;
        self.action = CombatAction::StanceBroken;
        self.action_tick = 0;
        self.action_duration = 120;
        self.active_move = None;
        self.stance_break_count = self.stance_break_count.saturating_add(1);
    }

    /// Restores full combat vitals when resting at a Site of Grace.
    pub fn restore_at_grace(&mut self) {
        self.hp = self.max_hp;
        self.stamina = self.max_stamina;
        self.poise = self.max_poise;
        self.stance = self.max_stance;
        self.action = CombatAction::Idle;
        self.action_tick = 0;
        self.action_duration = 0;
        self.active_move = None;
        self.guard_counter_window_ticks = 0;
    }

    /// Advances the combat state machine by one fixed 60 Hz tick.
    pub fn tick(&mut self, dt_sec: f32) {
        if self.guard_counter_window_ticks > 0 {
            self.guard_counter_window_ticks -= 1;
        }

        if self.action != CombatAction::Idle {
            self.action_tick = self.action_tick.saturating_add(1);
            if self.action_tick >= self.action_duration {
                if self.action == CombatAction::StanceBroken {
                    self.stance = self.max_stance;
                }
                self.action = CombatAction::Idle;
                self.action_tick = 0;
                self.action_duration = 0;
                self.active_move = None;
            }
        }

        if self.regen_delay_ticks > 0 {
            self.regen_delay_ticks -= 1;
        } else {
            let base_regen = if self.action == CombatAction::Guard {
                12.0
            } else {
                38.0
            };
            let regen = base_regen * self.equip_load.stamina_regen_multiplier() * dt_sec;
            self.stamina = (self.stamina + regen).min(self.max_stamina);
        }

        if self.stance_regen_delay_ticks > 0 {
            self.stance_regen_delay_ticks -= 1;
        } else if self.action != CombatAction::StanceBroken {
            self.stance = (self.stance + 16.0 * dt_sec).min(self.max_stance);
        }
    }

    fn spend_stamina(&mut self, cost: f32) {
        self.stamina = (self.stamina - cost).max(0.0);
        self.regen_delay_ticks = 22;
    }
}

/// Sweeps a melee blade arc through `pp-physics` with hit-once deduplication.
pub fn resolve_weapon_arc(
    query: &mut SweptWeaponQuery,
    physics: &dyn PhysicsBackend,
    prev_base: DVec3,
    prev_tip: DVec3,
    curr_base: DVec3,
    curr_tip: DVec3,
    ignore_body: Option<BodyHandle>,
) -> EngineResult<Vec<SweepHit>> {
    query.sweep_blade_arc(
        physics,
        prev_base,
        prev_tip,
        curr_base,
        curr_tip,
        ignore_body,
    )
}
