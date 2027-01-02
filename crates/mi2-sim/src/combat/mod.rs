mod batch;
pub mod cache;
pub mod dungeon;
pub mod effects;
mod food;
mod guild;
pub mod slayer;
pub mod tick;

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout, TimeWeatherConfig};
use rand_xoshiro::Xoshiro256PlusPlus;
use serde::{Deserialize, Serialize};

pub(crate) use batch::CombatBatch;
pub use cache::{CombatLevelBracket, MicroBracketCache, MicroBracketEntry, MicroBracketKey};
pub use slayer::{
    compute_slayer_base_xp_per_kill, compute_slayer_coins_per_kill, compute_slayer_max_task_length,
    compute_slayer_min_task_length,
};
pub use tick::{
    build_encounter_summary, compute_accuracy_rating, compute_attack_interval_ms,
    compute_combat_level, compute_crit_chance, compute_crit_multiplier, compute_darkness_penalty,
    compute_enemy_combat_level, compute_evasion_rating, compute_final_max_hit, compute_hit_chance,
    compute_magic_base_max_hit, compute_min_hit, compute_modified_combat_level,
    compute_prayer_base_xp, compute_resistance, compute_spawn_interval_ms,
    compute_strength_base_max_hit, modify_accuracy_rating, modify_evasion_rating,
    modify_power_rating, modify_protection_rating, modify_spawn_interval_ms,
};
pub(crate) use tick::{
    build_worst_snapshot_and_summary_with_cfg, profile_with_combat_loadout,
    resolved_loadout_ammo_depletes, resolved_loadout_ammo_id, resolved_loadout_spell_id,
};

use cache::{apply_bootstrapped_sample_to_session, can_safely_bootstrap_next};
use slayer::run_slayer_master_trial;
use tick::{
    ActiveConsumableMask, CombatSessionState, FightStaticSnapshot,
    apply_initial_imbuement_requirement, build_fight_snapshot, check_stop_condition,
    finalize_combat_outcome, find_enemy_area, invalid_outcome, merge_sample_into_outcome_borrowed,
    merge_sample_into_outcome_with_budget, run_enemy_encounter,
};

use crate::skills::{LevelMilestone, ProgressionMode};
use crate::stats::{AggregatedStats, TICKS_PER_SECOND};

const DEFAULT_MAX_DURATION_HOURS: f64 = 10_000.0;
const MAX_FINITE_DURATION_HOURS: f64 = 1e9;
const DEFAULT_SKILL_LEVEL_CAP: u32 = mi2_data::requirements::MAX_LIVE_SKILL_LEVEL;

pub(crate) fn sanitize_max_duration_hours(hours: f64) -> f64 {
    if hours.is_finite() {
        hours.clamp(0.01, MAX_FINITE_DURATION_HOURS)
    } else {
        DEFAULT_MAX_DURATION_HOURS
    }
}

pub(crate) fn duration_hours_to_ticks(hours: f64) -> u64 {
    let safe_hours = if hours.is_finite() {
        hours.clamp(0.0, MAX_FINITE_DURATION_HOURS)
    } else {
        0.0
    };
    (safe_hours * TICKS_PER_SECOND * 3600.0).round() as u64
}

fn default_max_duration_hours() -> f64 {
    DEFAULT_MAX_DURATION_HOURS
}

fn default_skill_level_cap() -> u32 {
    DEFAULT_SKILL_LEVEL_CAP
}

fn default_true() -> bool {
    true
}

// ==================== Public API Types ====================

/// Combat simulation target (`Enemy`, `EnemyInArea`, `Dungeon`, or `SlayerMaster`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CombatTarget {
    /// Fight a single enemy by ID (auto-resolves its containing `CombatArea` if any).
    Enemy(String),
    /// Fight a single enemy explicitly inside `area_id`.
    EnemyInArea { enemy_id: String, area_id: String },
    /// Run sequential waves of a `Dungeon` by ID (with `Darkness`, passives, and completion chests).
    Dungeon(String),
    /// Run a `SlayerMaster` task loop by master ID.
    SlayerMaster(String),
}

impl Default for CombatTarget {
    fn default() -> Self {
        Self::Enemy(String::new())
    }
}

/// Termination criterion for [`simulate_combat_trial`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CombatStopCondition {
    DurationHours(f64),
    Kills(u64),
    DungeonClears(u64),
    TargetItemQty {
        item_id: String,
        quantity: u64,
    },
    TargetCurrencyQty {
        currency_id: String,
        quantity: u64,
    },
    /// All required increments must be earned by qualifying events.
    MasteryTasks(Vec<(String, u64)>),
    TargetLevel {
        skill_id: String,
        target_level: u32,
    },
}

/// Termination criterion for [`simulate_slayer_master_trial`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SlayerStopCondition {
    DurationHours(f64),
    Tasks(u64),
    Kills(u64),
    TargetItemQty {
        item_id: String,
        quantity: u64,
    },
    TargetCurrencyQty {
        currency_id: String,
        quantity: u64,
    },
    /// All required increments must be earned by qualifying events.
    MasteryTasks(Vec<(String, u64)>),
    TargetSlayerCoins(u64),
    TargetSlayerLevel(u32),
    TargetSkillLevel {
        skill_id: String,
        target_level: u32,
    },
}

/// Reason a combat or Slayer trial terminated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CombatStopReason {
    #[default]
    DurationReached,
    KillsReached,
    DungeonClearsReached,
    TasksReached,
    TargetItemReached,
    TargetCoinsReached,
    MasteryReached,
    TargetLevelReached,
    PlayerDied,
    CannotAttackDepleted,
    NoAvailableEnemies,
    Cancelled,
    InvalidTarget,
    MaxDurationSafetyCap,
}

/// Extended configuration for [`simulate_combat_trial_with_config`] and
/// [`simulate_slayer_master_trial_with_config`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatSimConfig {
    /// Population rate probes must not repeatedly start with a nearly
    /// finished imported assignment or change the carried assignment.
    #[serde(skip)]
    pub fresh_slayer_tasks: bool,
    /// Request the visible assignment (including any paid reroll/extension)
    /// before pricing supplies. Internal only, never a combat result.
    #[serde(skip)]
    pub request_slayer_assignment: bool,
    /// Restricts rate probes to the guild being scored.
    #[serde(skip)]
    pub mastery_skill_id: Option<String>,
    /// Committed fights share qualifying events across guilds. Ordinary probes
    /// can still use the bracket cache when they have no mastery targets.
    #[serde(skip)]
    pub observe_all_combat_guilds: bool,
    /// Local job control only. Never serialize a job or include it in outcome keys.
    #[serde(skip)]
    pub cancel_token: Option<crate::runner::SimJobToken>,
    /// When `true` (finite AFK blocks), respect `SlayerMasterPreferences.auto_slayer`:
    /// after completing a task with Auto Slayer off, assign the next task but remain
    /// fighting the current enemy until a manual check-in occurs.
    #[serde(skip)]
    pub enforce_auto_slayer: bool,
    #[serde(default)]
    pub progression_mode: ProgressionMode,
    #[serde(default = "default_true")]
    pub stop_on_death: bool,
    #[serde(default = "default_max_duration_hours")]
    pub max_duration_hours: f64,
    #[serde(default)]
    pub fighting_slayer_task: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_master_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_weather: Option<TimeWeatherConfig>,
    #[serde(default = "default_skill_level_cap")]
    pub skill_level_cap: u32,
    #[serde(default)]
    pub ignore_unlock_requirements: bool,
    /// When `false`, [`MicroBracketCache`] still serves existing hits in O(1) but skips running a
    /// full 64-encounter `populate_bracket` warmup on a miss (ideal for short DAG candidate probes).
    #[serde(default = "default_true")]
    pub populate_bracket_cache: bool,
    /// When `false`, skips collecting `ModifierContribution` provenance in `final_stats`.
    #[serde(default = "default_true")]
    pub collect_stat_provenance: bool,
}

impl CombatSimConfig {
    #[inline]
    pub(crate) fn cancelled(&self) -> bool {
        self.cancel_token.as_ref().is_some_and(|t| t.is_cancelled())
    }
}

impl Default for CombatSimConfig {
    fn default() -> Self {
        Self {
            cancel_token: None,
            enforce_auto_slayer: false,
            progression_mode: ProgressionMode::Dynamic,
            stop_on_death: true,
            max_duration_hours: DEFAULT_MAX_DURATION_HOURS,
            fighting_slayer_task: false,
            slayer_master_id: None,
            time_weather: None,
            skill_level_cap: DEFAULT_SKILL_LEVEL_CAP,
            ignore_unlock_requirements: false,
            populate_bracket_cache: true,
            collect_stat_provenance: true,
            mastery_skill_id: None,
            observe_all_combat_guilds: false,
            fresh_slayer_tasks: false,
            request_slayer_assignment: false,
        }
    }
}

/// Analytical snapshot of one combatant's derived Melvor Idle 2 combat stats.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatCharacterSnapshot {
    pub combat_style: String,
    pub attack_stance: String,
    pub element: String,
    pub damage_type: String,
    pub combat_level: u32,
    pub max_hitpoints: i64,
    pub max_ward: i64,
    pub base_max_ward: i64,
    pub armour: i64,
    pub base_armour: i64,
    pub attack_interval_ms: f64,
    pub attack_interval_ticks: u64,
    pub base_max_hit: i64,
    pub max_hit: i64,
    pub min_hit: i64,
    pub accuracy_rating: i64,
    pub evasion_ratings: BTreeMap<String, i64>,
    pub power_ratings: BTreeMap<String, i64>,
    pub protection_ratings: BTreeMap<String, i64>,
    pub lifesteal: f64,
    pub crit_chance: f64,
    pub crit_multiplier: f64,
    pub percent_damage_dealt: f64,
    pub percent_damage_taken: f64,
    pub attack_damage_negation_chance: f64,
    pub double_ward_damage_chance: f64,
    pub percent_attack_reflect: f64,
    pub darkness_penalty: i64,
}

/// Complete analytical matchup summary for one Player vs. Enemy encounter.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatEncounterSummary {
    pub target_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area_id: Option<String>,
    pub player_snapshot: CombatCharacterSnapshot,
    pub enemy_snapshot: CombatCharacterSnapshot,
    pub player_hit_chance: f64,
    pub enemy_hit_chance: f64,
    pub player_resistance: f64,
    pub enemy_resistance: f64,
    pub player_effective_max_hit: i64,
    pub enemy_effective_max_hit: i64,
    pub enemy_worst_case_hit: i64,
    pub auto_eat_threshold_hp: f64,
    pub auto_eat_safe_max_hit: f64,
    pub lethal_oneshot_warning: bool,
    pub spawn_interval_ms: f64,
    pub spawn_interval_ticks: u64,
    pub combat_triangle_bonus_active: bool,
    pub elemental_bonus_active: bool,
    pub active_passives: Vec<String>,
    pub active_area_effect_magnitude: i32,
    /// `true` when `MelvorBase:CombatAction::NoDeathPenalty > 0.0` (e.g. Protect Item prayer).
    #[serde(default)]
    pub no_death_penalty: bool,
}

/// Canonical scaled effective min hit given a character's base `(min_hit, max_hit)` and
/// resistance-adjusted `effective_max_hit`.
#[inline]
pub fn scaled_effective_min_hit(min_hit: i64, max_hit: i64, effective_max_hit: i64) -> f64 {
    if effective_max_hit <= 0 || max_hit <= 0 {
        0.0
    } else {
        ((min_hit.max(0) as f64) * (effective_max_hit as f64) / (max_hit as f64))
            .min(effective_max_hit as f64)
    }
}

/// Shared analytical combat encounter pacing & Ward-adjusted EHP metrics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnalyticalEncounterEstimate {
    pub effective_min_hit: f64,
    pub avg_hit: f64,
    pub crit_mult: f64,
    pub attack_interval_s: f64,
    pub raw_dps: f64,
    pub ward_ehp: f64,
    pub enemy_ehp: f64,
    pub effective_dps: f64,
    pub fight_seconds: f64,
    pub spawn_seconds: f64,
    pub kill_seconds: f64,
}

/// Computes canonical analytical DPS, Ward EHP, and kill time from a [`CombatEncounterSummary`].
pub fn analytical_encounter_estimate(sum: &CombatEncounterSummary) -> AnalyticalEncounterEstimate {
    let eff_min = scaled_effective_min_hit(
        sum.player_snapshot.min_hit,
        sum.player_snapshot.max_hit,
        sum.player_effective_max_hit,
    );
    let eff_max = sum.player_effective_max_hit.max(0) as f64;
    let avg_hit = 0.5 * (eff_min + eff_max);
    let crit_mult = 1.0
        + sum.player_snapshot.crit_chance.clamp(0.0, 1.0)
            * (sum.player_snapshot.crit_multiplier - 1.0).max(0.0);
    let attack_interval_s = (sum.player_snapshot.attack_interval_ms / 1000.0).max(0.2);
    let raw_dps = if sum.player_effective_max_hit <= 0 || sum.player_hit_chance <= 0.0 {
        0.0
    } else {
        (sum.player_hit_chance.clamp(0.0, 1.0) * avg_hit * crit_mult) / attack_interval_s
    };
    let enemy_hp = sum.enemy_snapshot.max_hitpoints.max(1) as f64;
    let ward_ehp = if sum.enemy_snapshot.max_ward > 0 {
        0.5 * (sum.enemy_snapshot.max_ward as f64 + 1.0) * avg_hit * crit_mult
    } else {
        0.0
    };
    let enemy_ehp = (enemy_hp + ward_ehp).max(1.0);
    let effective_dps = if raw_dps > 0.0 {
        raw_dps * (enemy_hp / enemy_ehp)
    } else {
        0.0
    };
    let fight_seconds = if raw_dps > 1e-6 {
        enemy_ehp / raw_dps
    } else {
        f64::INFINITY
    };
    let spawn_seconds = (sum.spawn_interval_ms / 1000.0).max(0.0);
    let kill_seconds = if fight_seconds.is_finite() {
        fight_seconds + spawn_seconds
    } else {
        f64::INFINITY
    };
    AnalyticalEncounterEstimate {
        effective_min_hit: eff_min,
        avg_hit,
        crit_mult,
        attack_interval_s,
        raw_dps,
        ward_ehp,
        enemy_ehp,
        effective_dps,
        fight_seconds,
        spawn_seconds,
        kill_seconds,
    }
}

/// Returns `true` if `loadout`'s equipped weapon either requires no ammo or resolves to a
/// compatible ammo item (including self-ammo thrown weapons).
pub fn loadout_has_compatible_ammo(catalog: &GameCatalog, loadout: &SkillLoadout) -> bool {
    let Some(wid) = loadout.equipment.get("MelvorBase:Weapon") else {
        return true;
    };
    let Some(req_ammo) = catalog
        .items
        .get(wid)
        .and_then(|it| it.capabilities.weapon.as_ref())
        .and_then(|wp| wp.required_ammo_type.as_deref())
    else {
        return true;
    };
    resolved_loadout_ammo_id(catalog, loadout)
        .as_deref()
        .and_then(|aid| catalog.items.get(aid))
        .and_then(|ait| ait.capabilities.equipment.as_ref())
        .and_then(|aeq| aeq.ammo_type.as_deref())
        == Some(req_ammo)
}

/// A completed block can end mid-assignment or on a freshly assigned
/// enemy. Only a master with an empty pool clears the assignment.
/// A rate probe has no update at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlayerTaskUpdate {
    pub master_id: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_assignment: bool,
    pub enemy_id: Option<String>,
    pub length: u32,
    pub progress: u32,
    pub extended: bool,
}

impl SlayerTaskUpdate {
    pub fn apply(&self, profile: &mut PlayerProfile) {
        let master = profile
            .slayer_preferences
            .masters
            .entry(self.master_id.clone())
            .or_default();
        master.current_task_enemy.clone_from(&self.enemy_id);
        master.current_task_length = self.length;
        master.current_task_progress = self.progress;
        master.resume_current_task = self.enemy_id.is_some();
        master.pending_assignment = master.resume_current_task && self.pending_assignment;
        if self.extended {
            profile
                .slayer_current_task_extended
                .insert(self.master_id.clone());
        } else {
            profile.slayer_current_task_extended.remove(&self.master_id);
        }
    }
}

/// Lifetime unlocks distinguish enemy kills, assignments and full clears.
/// A projected Slayer trial uses the clears field for completed assignments.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CombatCompletion {
    Health(f64),
    Bonus(crate::skills::BonusUpdate),
    Assignment(SlayerTaskUpdate),
    Kills(String, u64),
    Dungeon(String, u64),
    Master(String, u64),
    EnemyTasks(String, u64),
}

fn slayer_completions(
    master: &str,
    completed: u64,
    per_enemy: &BTreeMap<String, SlayerEnemyBreakdown>,
) -> Vec<CombatCompletion> {
    let mut events = Vec::new();
    if completed > 0 {
        events.push(CombatCompletion::Master(master.into(), completed));
    }
    for (id, entry) in per_enemy {
        if entry.kills > 0 {
            events.push(CombatCompletion::Kills(id.clone(), entry.kills));
        }
        if entry.tasks_completed > 0 {
            events.push(CombatCompletion::EnemyTasks(
                id.clone(),
                entry.tasks_completed,
            ));
        }
    }
    events
}

impl SlayerTaskOutcome {
    pub(crate) fn completions(&self) -> Vec<CombatCompletion> {
        let mut events = slayer_completions(&self.master_id, self.tasks_completed, &self.per_enemy);
        events.extend(self.final_hp.map(CombatCompletion::Health));
        events.extend(
            self.bonus_updates
                .iter()
                .cloned()
                .map(CombatCompletion::Bonus),
        );
        events.extend(
            self.slayer_task_update
                .iter()
                .cloned()
                .map(CombatCompletion::Assignment),
        );
        events
    }
}

impl CombatTrialOutcome {
    pub(crate) fn completions(&self) -> Vec<CombatCompletion> {
        let mut events = self.kill_events();
        events.extend(self.final_hp.map(CombatCompletion::Health));
        events.extend(
            self.bonus_updates
                .iter()
                .cloned()
                .map(CombatCompletion::Bonus),
        );
        if !self.slayer_task_updates.is_empty() {
            events.extend(
                self.slayer_task_updates
                    .values()
                    .cloned()
                    .map(CombatCompletion::Assignment),
            );
        } else {
            events.extend(
                self.slayer_task_update
                    .iter()
                    .cloned()
                    .map(CombatCompletion::Assignment),
            );
        }
        events
    }
    fn kill_events(&self) -> Vec<CombatCompletion> {
        match &self.target {
            CombatTarget::Enemy(id) | CombatTarget::EnemyInArea { enemy_id: id, .. } => {
                if self.kills == 0 {
                    return Vec::new();
                }
                let mut events = vec![CombatCompletion::Kills(id.clone(), self.kills)];
                if let Some(next) = &self.slayer_task_update
                    && let Some(entry) = self.slayer_per_enemy.get(id)
                    && entry.tasks_completed > 0
                {
                    events.push(CombatCompletion::Master(
                        next.master_id.clone(),
                        entry.tasks_completed,
                    ));
                    events.push(CombatCompletion::EnemyTasks(
                        id.clone(),
                        entry.tasks_completed,
                    ));
                }
                events
            }
            CombatTarget::Dungeon(id) => {
                let mut events: Vec<_> = self
                    .dungeon_enemy_kills
                    .iter()
                    .map(|(id, &n)| CombatCompletion::Kills(id.clone(), n))
                    .collect();
                if self.dungeon_clears > 0 {
                    events.push(CombatCompletion::Dungeon(id.clone(), self.dungeon_clears));
                }
                for (master_id, &n) in &self.slayer_master_tasks_completed {
                    if n > 0 {
                        events.push(CombatCompletion::Master(master_id.clone(), n));
                    }
                }
                for (enemy_id, entry) in &self.slayer_per_enemy {
                    if entry.tasks_completed > 0 {
                        events.push(CombatCompletion::EnemyTasks(
                            enemy_id.clone(),
                            entry.tasks_completed,
                        ));
                    }
                }
                events
            }
            CombatTarget::SlayerMaster(id) => {
                slayer_completions(id, self.dungeon_clears, &self.slayer_per_enemy)
            }
        }
    }
}

/// Complete outcome of a single Combat or Dungeon simulation trial.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatTrialOutcome {
    pub target: CombatTarget,
    pub stop_reason: CombatStopReason,
    #[serde(skip)]
    pub final_hp: Option<f64>,
    #[serde(skip)]
    pub mastery_increments: BTreeMap<String, u64>,
    #[serde(skip)]
    pub bonus_updates: Vec<crate::skills::BonusUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_task_update: Option<SlayerTaskUpdate>,
    /// Per-master Slayer task updates (preserves every active master updated across multi-master
    /// Dungeon waves without overwriting earlier masters).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub slayer_task_updates: BTreeMap<String, SlayerTaskUpdate>,
    pub elapsed_ticks: u64,
    pub elapsed_hours: f64,
    pub kills: u64,
    pub dungeon_clears: u64,
    pub encounters_attempted: u64,
    pub kills_per_hr: f64,
    pub dungeon_clears_per_hr: f64,
    pub deaths: u64,
    pub death_probability: f64,
    pub lethal_oneshot_warning: bool,
    /// `true` when lethal one-shot risk exists even with any configured finite food stocked
    /// (excludes unprotected exposure caused solely by food depletion removing food bonuses).
    #[serde(skip)]
    pub inherent_lethal_oneshot_warning: bool,
    pub lethal_oneshot_deaths: u64,
    pub food_exhaustion_deaths: u64,
    pub food_exhausted: bool,
    pub auto_eat_triggers: u64,
    pub auto_eat_triggers_per_hr: f64,
    pub food_eaten: u64,
    pub food_consumed: u64,
    /// Gross loot eaten after an earlier reward. Included in both
    /// `items_looted` and `food_consumed`, never a second bank debit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub food_from_loot: BTreeMap<String, u64>,
    /// Internal loot servings cancelled out by `into_inventory()`.
    #[serde(skip)]
    pub reused_food_consumed: u64,
    /// Gross looted runes later cast during the same trial. Included in both
    /// `items_looted` and `runes_consumed`, never a second bank debit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runes_from_loot: BTreeMap<String, u64>,
    /// Internal looted runes cancelled out by `into_inventory()`.
    #[serde(skip)]
    pub reused_runes_consumed: BTreeMap<String, u64>,
    /// Items lost on unprotected deaths (`NoDeathPenalty == false`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub items_lost_on_death: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub food_consumed_by_item: BTreeMap<String, u64>,
    #[serde(skip)]
    pub food_required_by_item: BTreeMap<String, u64>,
    #[serde(skip)]
    pub slayer_fought_enemies: BTreeSet<String>,
    /// Keep the precise identities behind aggregate kills for funded replays.
    #[serde(skip)]
    pub dungeon_enemy_kills: BTreeMap<String, u64>,
    #[serde(skip)]
    pub slayer_per_enemy: BTreeMap<String, SlayerEnemyBreakdown>,
    #[serde(skip)]
    pub slayer_master_tasks_completed: BTreeMap<String, u64>,
    /// Slayer master extension + reroll fees debited during the run, keyed by reward currency ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub slayer_fees: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ammo_consumed_by_item: BTreeMap<String, u64>,
    /// Exact external `Deplete`-mode debits accrued during Slayer (and projected combat)
    /// runs so mixed `Deplete`/`Infinite` kits never over- or under-debit stock ledgers.
    #[serde(skip)]
    pub finite_item_debits: BTreeMap<String, u64>,
    #[serde(skip)]
    pub finite_prayer_points_consumed: u64,
    /// Peak starting stock needed to fund each Auto-Eat batch before preservation.
    #[serde(default)]
    pub food_required: u64,
    pub food_per_hr: f64,
    pub prayer_points_consumed: u64,
    /// Peak starting prayer points needed across payment attempts (before preservation)
    /// and active-prayer retention events.
    #[serde(default)]
    pub required_prayer_points: u64,
    pub prayer_points_per_hr: f64,
    pub runes_consumed: BTreeMap<String, u64>,
    pub runes_per_hr: BTreeMap<String, f64>,
    pub total_runes_per_hr: f64,
    pub ammo_consumed: u64,
    pub ammo_per_hr: f64,
    pub consumables_consumed: BTreeMap<String, u64>,
    /// Peak starting stock needed per item ID (food, ammo, runes, potions, toolbelt,
    /// consuming equipment) across payment attempts (before preservation) and active-slot retention.
    #[serde(default)]
    pub required_items: BTreeMap<String, u64>,
    pub items_looted: BTreeMap<String, u64>,
    pub currency_looted: BTreeMap<String, u64>,
    pub xp_gained: BTreeMap<String, f64>,
    pub xp_per_hr: BTreeMap<String, f64>,
    pub final_skill_levels: BTreeMap<String, u32>,
    pub milestones: Vec<LevelMilestone>,
    pub player_attacks_performed: u64,
    pub player_hits_landed: u64,
    pub player_crits: u64,
    pub enemy_attacks_performed: u64,
    pub enemy_hits_landed: u64,
    pub total_damage_dealt_to_enemy: u64,
    pub total_damage_taken_by_player: u64,
    pub total_lifesteal_healed: u64,
    pub total_effect_healing: u64,
    pub total_reflect_damage: u64,
    pub effects_applied: BTreeMap<String, u64>,
    pub used_cache: bool,
    pub cache_bootstrapped_encounters: u64,
    pub direct_simulated_encounters: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encounter_summary: Option<CombatEncounterSummary>,
    #[serde(skip)]
    pub pre_depletion_auto_eat: Option<crate::stats::AutoEatConfig>,
    pub final_stats: AggregatedStats,
}

/// Per-enemy breakdown inside [`SlayerTaskOutcome`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SlayerEnemyBreakdown {
    pub enemy_id: String,
    pub area_id: String,
    pub tasks_assigned: u64,
    pub tasks_completed: u64,
    pub tasks_skipped: u64,
    pub tasks_extended: u64,
    pub kills: u64,
    pub elapsed_hours: f64,
    pub slayer_xp: f64,
    pub slayer_coins_gross: u64,
    pub deaths: u64,
}

/// Complete outcome of a Slayer Master task-loop meta-simulation trial.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SlayerTaskOutcome {
    /// First sampled dangerous assignment, retained only for a guild draw.
    #[serde(skip)]
    pub mastery_risk: Option<CombatEncounterSummary>,
    pub master_id: String,
    pub stop_reason: CombatStopReason,
    #[serde(skip)]
    pub final_hp: Option<f64>,
    #[serde(skip)]
    pub mastery_increments: BTreeMap<String, u64>,
    #[serde(skip)]
    pub bonus_updates: Vec<crate::skills::BonusUpdate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_task_update: Option<SlayerTaskUpdate>,
    pub elapsed_ticks: u64,
    pub elapsed_hours: f64,
    pub tasks_assigned: u64,
    pub tasks_completed: u64,
    pub tasks_skipped: u64,
    pub tasks_extended: u64,
    #[serde(default)]
    pub encounters_attempted: u64,
    pub total_kills: u64,
    #[serde(default)]
    pub effects_applied: BTreeMap<String, u64>,
    #[serde(skip)]
    pub player_attacks_performed: u64,
    pub kills_per_hr: f64,
    pub slayer_xp_gained: f64,
    pub slayer_xp_per_hr: f64,
    pub slayer_coins_gross: u64,
    pub slayer_coins_spent_rerolls: u64,
    pub slayer_coins_spent_extensions: u64,
    pub slayer_coins_net: i64,
    pub slayer_coins_per_hr: f64,
    pub final_slayer_coins: i64,
    pub xp_gained: BTreeMap<String, f64>,
    pub final_skill_levels: BTreeMap<String, u32>,
    pub items_looted: BTreeMap<String, u64>,
    pub currency_looted: BTreeMap<String, u64>,
    pub auto_eat_triggers: u64,
    pub auto_eat_triggers_per_hr: f64,
    pub food_eaten: u64,
    pub food_consumed: u64,
    /// Gross loot eaten after an earlier reward. Included in both
    /// `items_looted` and `food_consumed`, never a second bank debit.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub food_from_loot: BTreeMap<String, u64>,
    /// Internal loot servings cancelled out by `into_inventory()`.
    #[serde(skip)]
    pub reused_food_consumed: u64,
    /// Gross looted runes later cast during the same trial.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runes_from_loot: BTreeMap<String, u64>,
    /// Internal looted runes cancelled out by `into_inventory()`.
    #[serde(skip)]
    pub reused_runes_consumed: BTreeMap<String, u64>,
    /// Items lost on unprotected deaths (`NoDeathPenalty == false`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub items_lost_on_death: BTreeMap<String, u64>,
    /// Peak starting stock needed to fund each Auto-Eat batch before preservation.
    #[serde(default)]
    pub food_required: u64,
    pub food_per_hr: f64,
    pub prayer_points_consumed: u64,
    /// Peak starting prayer points needed across all Slayer encounters and switches
    /// under one shared prayer-point budget.
    #[serde(default)]
    pub required_prayer_points: u64,
    pub prayer_points_per_hr: f64,
    pub runes_consumed: BTreeMap<String, u64>,
    pub ammo_consumed: u64,
    pub consumables_consumed: BTreeMap<String, u64>,
    /// Peak starting stock needed per item ID across all Slayer encounters and switches
    /// under one shared item budget.
    #[serde(default)]
    pub required_items: BTreeMap<String, u64>,
    pub deaths: u64,
    #[serde(default)]
    pub food_exhaustion_deaths: u64,
    #[serde(default)]
    pub food_exhausted: bool,
    #[serde(default)]
    pub food_consumed_by_item: BTreeMap<String, u64>,
    #[serde(default)]
    pub food_required_by_item: BTreeMap<String, u64>,
    #[serde(default)]
    pub ammo_consumed_by_item: BTreeMap<String, u64>,
    #[serde(skip)]
    pub finite_item_debits: BTreeMap<String, u64>,
    #[serde(skip)]
    pub finite_prayer_points_consumed: u64,
    pub death_probability: f64,
    pub lethal_oneshot_warning: bool,
    #[serde(skip)]
    pub inherent_lethal_oneshot_warning: bool,
    #[serde(default)]
    pub lethal_oneshot_deaths: u64,
    pub per_enemy: BTreeMap<String, SlayerEnemyBreakdown>,
    pub blocked_enemies_effective: BTreeSet<String>,
    pub available_pool: Vec<String>,
    /// Effective post-modifier Slayer Master block cost (`SlayerTasksStats.BlockCost`, honors `PercentBlockCost`).
    #[serde(default)]
    pub effective_block_cost: u64,
    /// Effective post-modifier Slayer Master reroll cost (`SlayerTasksStats.RerollCost`).
    #[serde(default)]
    pub effective_reroll_cost: u64,
    /// Effective post-modifier Slayer Master extension cost (`SlayerTasksStats.ExtensionCost`).
    #[serde(default)]
    pub effective_extension_cost: u64,
    /// Effective post-modifier minimum task length (`SlayerTasksStats.MinTaskLength`).
    #[serde(default)]
    pub min_task_length: u32,
    /// Effective post-modifier maximum task length (`SlayerTasksStats.MaxTaskLength`).
    #[serde(default)]
    pub max_task_length: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reward_currency: String,
    pub milestones: Vec<LevelMilestone>,
    pub used_cache: bool,
}

// ==================== Public Simulation Entry Points ====================

/// Simulates a full tick-by-tick Combat, Dungeon, or Slayer Master trial using Melvor Idle 2's
/// 60 Hz tick engine, synchronous `AutoEatState`, and optional [`MicroBracketCache`] acceleration.
pub fn simulate_combat_trial(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &CombatTarget,
    duration_or_kills: CombatStopCondition,
    cache: Option<&MicroBracketCache>,
    rng: &mut Xoshiro256PlusPlus,
) -> CombatTrialOutcome {
    let cfg = CombatSimConfig::default();
    simulate_combat_trial_with_config(
        catalog,
        profile,
        loadout,
        target,
        duration_or_kills,
        cache,
        &cfg,
        rng,
    )
}

/// Extended entry point accepting [`CombatSimConfig`] (`ProgressionMode`, `stop_on_death`,
/// `fighting_slayer_task`, `time_weather`, etc.).
#[allow(clippy::too_many_arguments)]
pub fn simulate_combat_trial_with_config(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &CombatTarget,
    duration_or_kills: CombatStopCondition,
    cache: Option<&MicroBracketCache>,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> CombatTrialOutcome {
    simulate_from_start(
        catalog,
        profile,
        loadout,
        target,
        duration_or_kills,
        cache,
        cfg,
        rng,
        None,
    )
}

type Opening = BTreeMap<tick::SnapshotCacheKey, FightStaticSnapshot>;

fn initial_session(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    cfg: &CombatSimConfig,
) -> CombatSessionState {
    let init_hp = i64::from(profile.skill_level("MelvorBase:Hitpoints")) * 10;
    CombatSessionState::new(catalog, profile, loadout, init_hp.max(10), cfg)
}

#[allow(clippy::too_many_arguments)]
fn simulate_from_start(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &CombatTarget,
    duration_or_kills: CombatStopCondition,
    cache: Option<&MicroBracketCache>,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    opening: Option<&Opening>,
) -> CombatTrialOutcome {
    // Dispatch SlayerMaster target through the Slayer meta-simulator and project into CombatTrialOutcome
    if let CombatTarget::SlayerMaster(master_id) = target {
        return simulate_slayer_via_combat_target(
            catalog,
            profile,
            loadout,
            master_id,
            duration_or_kills,
            cache,
            cfg,
            rng,
        );
    }

    let max_ticks_cap =
        (sanitize_max_duration_hours(cfg.max_duration_hours) * TICKS_PER_SECOND * 3600.0).round()
            as u64;
    let duration_target_ticks = match &duration_or_kills {
        CombatStopCondition::DurationHours(h) => Some(duration_hours_to_ticks(*h)),
        _ => None,
    };

    let mut out = CombatTrialOutcome {
        target: target.clone(),
        ..CombatTrialOutcome::default()
    };

    let mut session = initial_session(catalog, profile, loadout, cfg);
    if let Some(opening) = opening {
        session.snapshot_cache.clone_from(opening);
    }
    if let CombatStopCondition::TargetLevel {
        skill_id,
        target_level,
    } = &duration_or_kills
        && !session.set_level_goal(skill_id, *target_level, cfg)
    {
        return invalid_outcome(target);
    }
    let goals = match &duration_or_kills {
        CombatStopCondition::MasteryTasks(goals) => Some(goals.as_slice()),
        _ => None,
    };
    let Ok(tracker) = guild::Tracker::new(
        catalog,
        cfg.mastery_skill_id.as_deref(),
        goals,
        cfg.observe_all_combat_guilds,
    ) else {
        return invalid_outcome(target);
    };
    session.guild = tracker;
    let mut last_snap: Option<FightStaticSnapshot> = None;
    let mut last_snap_mask: Option<ActiveConsumableMask> = None;
    let mut consumed_by_item: BTreeMap<String, u64> = BTreeMap::new();

    let mut scratch_loot_items: BTreeMap<String, u64> = BTreeMap::new();
    let mut scratch_loot_currency: BTreeMap<String, u64> = BTreeMap::new();
    let reusable_runes = food::ReusableRunes::new(catalog);

    match target {
        CombatTarget::Enemy(enemy_id) | CombatTarget::EnemyInArea { enemy_id, .. } => {
            let Some(enemy) = catalog.enemies.get(enemy_id) else {
                return invalid_outcome(target);
            };
            let area_id: Option<String> = match target {
                CombatTarget::EnemyInArea { area_id, .. } => Some(area_id.clone()),
                _ => find_enemy_area(catalog, enemy_id).map(String::from),
            };

            let mut assignment = slayer::MatchingTask::find(catalog, profile, enemy_id, cfg);
            if let CombatStopCondition::TargetLevel { skill_id, .. } = &duration_or_kills
                && !session.level_goal_reached
                && !session.can_train(catalog, enemy, area_id.as_deref(), false, cfg, skill_id)
            {
                return invalid_outcome(target);
            }

            loop {
                if cfg.cancelled() {
                    out.stop_reason = CombatStopReason::Cancelled;
                    break;
                }
                if let Some(reason) =
                    check_stop_condition(&duration_or_kills, &out, &session, max_ticks_cap)
                {
                    out.stop_reason = reason;
                    break;
                }

                let remaining_ticks = Some(
                    duration_target_ticks
                        .map_or(max_ticks_cap, |t| t.min(max_ticks_cap))
                        .saturating_sub(out.elapsed_ticks),
                );

                // A real assignment can change the reward and the modifiers
                // on the very next kill. Keep its short active prefix literal.
                let cfg = assignment
                    .as_ref()
                    .map_or(cfg, slayer::MatchingTask::config);
                let prior_kills = out.kills;
                let mut prior_loot: Option<BTreeMap<String, u64>> = None;
                let cache_eligible = assignment.is_none()
                    && session.guild.is_none()
                    && session.active_astrology_bonus_event.is_none()
                    && session.active_rare_bonus_event.is_none()
                    && session.player_effects.player.is_empty()
                    && session.mask.food_active;
                let (survived, stalled) = if cache_eligible
                    && let Some(c) = cache
                    && let Some(entry) = c.get_for_trial(
                        catalog,
                        &mut session,
                        enemy_id,
                        area_id.as_deref(),
                        false,
                        cfg,
                    )
                    && can_safely_bootstrap_next(catalog, &session, &entry)
                    && remaining_ticks
                        .is_none_or(|rem| rem > entry.max_sample_ticks.saturating_mul(2))
                    && let Some(drawn) = entry.draw_sample(rng)
                    && !cache::sample_crosses_level_boundary(&session, drawn, cfg)
                {
                    let (loot_items, loot_currency) = if drawn.roll_loot_into(
                        catalog,
                        &enemy.drops,
                        &mut session.bank,
                        &mut scratch_loot_items,
                        &mut scratch_loot_currency,
                        rng,
                    ) {
                        (&scratch_loot_items, &scratch_loot_currency)
                    } else {
                        (&drawn.items_looted, &drawn.currency_looted)
                    };
                    apply_initial_imbuement_requirement(
                        &mut session,
                        entry.snapshot.as_ref(),
                        &mut out.required_items,
                        &consumed_by_item,
                    );
                    apply_bootstrapped_sample_to_session(catalog, &mut session, drawn, &entry, cfg);
                    if let Some(entry_snap) = entry.snapshot.as_ref()
                        && last_snap.as_ref().is_none_or(|cur| {
                            !std::sync::Arc::ptr_eq(&cur.shared, &entry_snap.shared)
                        })
                    {
                        last_snap = Some(entry_snap.clone());
                        last_snap_mask = Some(session.mask.clone());
                    }
                    out.used_cache = true;
                    out.cache_bootstrapped_encounters += 1;
                    let (emptied, eff_req, eff_cons, avail, used) = food::settle_costs_borrowed(
                        &session,
                        drawn,
                        &mut out.items_looted,
                        &mut out.food_from_loot,
                    );
                    let rune_deducts = food::settle_rune_costs_borrowed(
                        catalog,
                        &reusable_runes,
                        drawn,
                        &mut out.items_looted,
                        &mut out.runes_from_loot,
                    );
                    food::deposit_loot_items(catalog, &reusable_runes, &mut session, loot_items);
                    out.food_exhausted |= emptied;
                    let food_deduct = if avail > 0 {
                        session
                            .base_loadout
                            .food
                            .as_ref()
                            .map(|f| (f.item_id.as_str(), avail, used))
                    } else {
                        None
                    };
                    if (eff_req > 0 || eff_cons > 0)
                        && let Some(food) = &session.base_loadout.food
                        && food.enabled
                    {
                        let prior = out
                            .food_consumed_by_item
                            .get(&food.item_id)
                            .copied()
                            .unwrap_or(0);
                        let peak = out
                            .food_required_by_item
                            .entry(food.item_id.clone())
                            .or_default();
                        *peak = (*peak).max(prior.saturating_add(eff_req));
                        if eff_cons > 0 {
                            out.food_consumed_by_item
                                .insert(food.item_id.clone(), prior + eff_cons);
                        }
                    }
                    if drawn.ammo_consumed > 0
                        && let Some(ammo_id) = last_snap
                            .as_ref()
                            .and_then(|s| s.player_ammo_item_id.as_deref())
                            .map(str::to_owned)
                            .or_else(|| resolved_loadout_ammo_id(catalog, &session.base_loadout))
                    {
                        *out.ammo_consumed_by_item.entry(ammo_id).or_default() +=
                            drawn.ammo_consumed;
                    }
                    merge_sample_into_outcome_borrowed(
                        &mut out,
                        drawn,
                        loot_items,
                        loot_currency,
                        eff_req,
                        eff_cons,
                        food_deduct,
                        &rune_deducts,
                        &mut consumed_by_item,
                    );
                    (drawn.survived, drawn.stalled_cannot_attack)
                } else {
                    let (mut sample, snap) = run_enemy_encounter(
                        catalog,
                        &mut session,
                        enemy,
                        area_id.as_deref(),
                        false,
                        true,
                        cfg,
                        remaining_ticks,
                        rng,
                    );
                    last_snap_mask = Some(snap.mask.clone());
                    if snap.mask.food_active {
                        out.pre_depletion_auto_eat = Some(snap.auto_eat_cfg.clone());
                    }
                    last_snap = Some(snap);
                    out.direct_simulated_encounters += 1;
                    out.food_exhausted |= food::settle(
                        catalog,
                        &reusable_runes,
                        &mut session,
                        &mut sample,
                        &mut out.items_looted,
                        &mut out.food_from_loot,
                        &mut out.runes_from_loot,
                    );
                    // Capture post-settle prior loot BEFORE adding this kill's new drops so
                    // food already eaten mid-fight cannot falsely offset kill-reward requirements.
                    if assignment.is_some() {
                        prior_loot = Some(out.items_looted.clone());
                    }
                    if (sample.food_required > 0 || sample.food_consumed > 0)
                        && let Some(food) = &session.base_loadout.food
                        && food.enabled
                    {
                        let prior = out
                            .food_consumed_by_item
                            .get(&food.item_id)
                            .copied()
                            .unwrap_or(0);
                        let peak = out
                            .food_required_by_item
                            .entry(food.item_id.clone())
                            .or_default();
                        *peak = (*peak).max(prior.saturating_add(sample.food_required));
                        if sample.food_consumed > 0 {
                            out.food_consumed_by_item
                                .insert(food.item_id.clone(), prior + sample.food_consumed);
                        }
                    }
                    if sample.ammo_consumed > 0
                        && let Some(ammo_id) = last_snap
                            .as_ref()
                            .and_then(|s| s.player_ammo_item_id.as_deref())
                            .map(str::to_owned)
                            .or_else(|| resolved_loadout_ammo_id(catalog, &session.base_loadout))
                    {
                        *out.ammo_consumed_by_item.entry(ammo_id).or_default() +=
                            sample.ammo_consumed;
                    }
                    merge_sample_into_outcome_with_budget(&mut out, &sample, &mut consumed_by_item);
                    (sample.survived, sample.stalled_cannot_attack)
                };

                if !survived && cfg.stop_on_death {
                    out.stop_reason = CombatStopReason::PlayerDied;
                    break;
                }
                if stalled {
                    out.stop_reason = CombatStopReason::CannotAttackDepleted;
                    break;
                }
                if out.kills > prior_kills
                    && let (Some(task), Some(snap), Some(loot)) =
                        (&mut assignment, last_snap.as_ref(), prior_loot)
                {
                    let prayer_consumed = out.prayer_points_consumed;
                    let food_consumed_by_item = out.food_consumed_by_item.clone();
                    if !task.credit(
                        catalog,
                        &mut session,
                        enemy,
                        area_id.as_deref().unwrap_or_default(),
                        snap,
                        &mut out,
                        &consumed_by_item,
                        prayer_consumed,
                        &food_consumed_by_item,
                        &loot,
                        rng,
                    ) {
                        assignment = None;
                    }
                }
            }
        }
        CombatTarget::Dungeon(dungeon_id) => {
            let Some(dungeon) = catalog.dungeons.get(dungeon_id) else {
                return invalid_outcome(target);
            };
            let enemies_per_clear: u64 = dungeon.waves.iter().map(|w| u64::from(w.count)).sum();
            if enemies_per_clear == 0
                || dungeon
                    .waves
                    .iter()
                    .filter(|wave| wave.count > 0)
                    .any(|wave| {
                        wave.enemies.is_empty()
                            || wave
                                .enemies
                                .iter()
                                .any(|enemy| !catalog.enemies.contains_key(&enemy.enemy_id))
                    })
            {
                return invalid_outcome(target);
            }

            if let CombatStopCondition::TargetLevel { skill_id, .. } = &duration_or_kills
                && !session.level_goal_reached
                && !dungeon
                    .waves
                    .iter()
                    .filter(|w| w.count > 0)
                    .flat_map(|w| &w.enemies)
                    .any(|e| {
                        session.can_train(
                            catalog,
                            &catalog.enemies[&e.enemy_id],
                            Some(dungeon_id),
                            true,
                            cfg,
                            skill_id,
                        )
                    })
            {
                return invalid_outcome(target);
            }

            let mut dungeon_tasks = slayer::MatchingTask::find_all(catalog, profile, cfg);
            loop {
                if cfg.cancelled() {
                    out.stop_reason = CombatStopReason::Cancelled;
                    break;
                }
                if let Some(reason) =
                    check_stop_condition(&duration_or_kills, &out, &session, max_ticks_cap)
                {
                    out.stop_reason = reason;
                    break;
                }

                let remaining_ticks = Some(
                    duration_target_ticks
                        .map_or(max_ticks_cap, |t| t.min(max_ticks_cap))
                        .saturating_sub(out.elapsed_ticks),
                );
                let max_kills_rem = match &duration_or_kills {
                    CombatStopCondition::Kills(k) => Some(k.saturating_sub(out.kills)),
                    _ => None,
                };
                let full_clear_needed = max_kills_rem.is_none_or(|kr| kr >= enemies_per_clear);
                let has_matching_task = dungeon_tasks.iter().any(|t| {
                    dungeon
                        .waves
                        .iter()
                        .filter(|w| w.count > 0)
                        .flat_map(|w| &w.enemies)
                        .any(|e| t.matches_enemy(&e.enemy_id))
                });

                let cache_eligible = !has_matching_task
                    && session.guild.is_none()
                    && session.active_astrology_bonus_event.is_none()
                    && session.active_rare_bonus_event.is_none()
                    && session.player_effects.player.is_empty()
                    && session.mask.food_active;
                let (survived, stalled) = if full_clear_needed
                    && cache_eligible
                    && let Some(c) = cache
                    && let Some(entry) = c.get_for_trial(
                        catalog,
                        &mut session,
                        dungeon_id,
                        Some(dungeon_id),
                        true,
                        cfg,
                    )
                    && can_safely_bootstrap_next(catalog, &session, &entry)
                    && remaining_ticks
                        .is_none_or(|rem| rem > entry.max_sample_ticks.saturating_mul(2))
                    && let Some(drawn) = entry.draw_sample(rng)
                    && !cache::sample_crosses_level_boundary(&session, drawn, cfg)
                {
                    let (loot_items, loot_currency) = if drawn.roll_loot_into(
                        catalog,
                        &dungeon.rewards,
                        &mut session.bank,
                        &mut scratch_loot_items,
                        &mut scratch_loot_currency,
                        rng,
                    ) {
                        (&scratch_loot_items, &scratch_loot_currency)
                    } else {
                        (&drawn.items_looted, &drawn.currency_looted)
                    };
                    apply_initial_imbuement_requirement(
                        &mut session,
                        entry.snapshot.as_ref(),
                        &mut out.required_items,
                        &consumed_by_item,
                    );
                    apply_bootstrapped_sample_to_session(catalog, &mut session, drawn, &entry, cfg);
                    if let Some(entry_snap) = entry.snapshot.as_ref()
                        && last_snap.as_ref().is_none_or(|cur| {
                            !std::sync::Arc::ptr_eq(&cur.shared, &entry_snap.shared)
                        })
                    {
                        last_snap = Some(entry_snap.clone());
                        last_snap_mask = Some(session.mask.clone());
                    }
                    out.used_cache = true;
                    out.cache_bootstrapped_encounters += 1;
                    let (emptied, eff_req, eff_cons, avail, used) = food::settle_costs_borrowed(
                        &session,
                        drawn,
                        &mut out.items_looted,
                        &mut out.food_from_loot,
                    );
                    let rune_deducts = food::settle_rune_costs_borrowed(
                        catalog,
                        &reusable_runes,
                        drawn,
                        &mut out.items_looted,
                        &mut out.runes_from_loot,
                    );
                    food::deposit_loot_items(catalog, &reusable_runes, &mut session, loot_items);
                    out.food_exhausted |= emptied;
                    let food_deduct = if avail > 0 {
                        session
                            .base_loadout
                            .food
                            .as_ref()
                            .map(|f| (f.item_id.as_str(), avail, used))
                    } else {
                        None
                    };
                    if (eff_req > 0 || eff_cons > 0)
                        && let Some(food) = &session.base_loadout.food
                        && food.enabled
                    {
                        let prior = out
                            .food_consumed_by_item
                            .get(&food.item_id)
                            .copied()
                            .unwrap_or(0);
                        let peak = out
                            .food_required_by_item
                            .entry(food.item_id.clone())
                            .or_default();
                        *peak = (*peak).max(prior.saturating_add(eff_req));
                        if eff_cons > 0 {
                            out.food_consumed_by_item
                                .insert(food.item_id.clone(), prior + eff_cons);
                        }
                    }
                    if drawn.ammo_consumed > 0
                        && let Some(ammo_id) = last_snap
                            .as_ref()
                            .and_then(|s| s.player_ammo_item_id.as_deref())
                            .map(str::to_owned)
                            .or_else(|| resolved_loadout_ammo_id(catalog, &session.base_loadout))
                    {
                        *out.ammo_consumed_by_item.entry(ammo_id).or_default() +=
                            drawn.ammo_consumed;
                    }
                    merge_sample_into_outcome_borrowed(
                        &mut out,
                        drawn,
                        loot_items,
                        loot_currency,
                        eff_req,
                        eff_cons,
                        food_deduct,
                        &rune_deducts,
                        &mut consumed_by_item,
                    );
                    (drawn.survived, drawn.stalled_cannot_attack)
                } else {
                    let prior_loot = has_matching_task.then(|| out.items_looted.clone());
                    let stop_currency = match &duration_or_kills {
                        CombatStopCondition::TargetCurrencyQty {
                            currency_id,
                            quantity,
                        } => Some((currency_id.as_str(), *quantity)),
                        _ => None,
                    };
                    let (mut sample, snap) = dungeon::run_dungeon_clear_with_tasks(
                        catalog,
                        &mut session,
                        dungeon,
                        cfg,
                        remaining_ticks,
                        max_kills_rem,
                        stop_currency,
                        &mut dungeon_tasks,
                        &mut out,
                        &consumed_by_item,
                        prior_loot.as_ref(),
                        rng,
                    );
                    if let Some(s_snap) = snap {
                        last_snap_mask = Some(s_snap.mask.clone());
                        if s_snap.mask.food_active {
                            out.pre_depletion_auto_eat = Some(s_snap.auto_eat_cfg.clone());
                        }
                        last_snap = Some(s_snap);
                    }
                    out.direct_simulated_encounters += 1;
                    out.food_exhausted |= food::settle(
                        catalog,
                        &reusable_runes,
                        &mut session,
                        &mut sample,
                        &mut out.items_looted,
                        &mut out.food_from_loot,
                        &mut out.runes_from_loot,
                    );
                    if (sample.food_required > 0 || sample.food_consumed > 0)
                        && let Some(food) = &session.base_loadout.food
                        && food.enabled
                    {
                        let prior = out
                            .food_consumed_by_item
                            .get(&food.item_id)
                            .copied()
                            .unwrap_or(0);
                        let peak = out
                            .food_required_by_item
                            .entry(food.item_id.clone())
                            .or_default();
                        *peak = (*peak).max(prior.saturating_add(sample.food_required));
                        if sample.food_consumed > 0 {
                            out.food_consumed_by_item
                                .insert(food.item_id.clone(), prior + sample.food_consumed);
                        }
                    }
                    if sample.ammo_consumed > 0
                        && let Some(ammo_id) = last_snap
                            .as_ref()
                            .and_then(|s| s.player_ammo_item_id.as_deref())
                            .map(str::to_owned)
                            .or_else(|| resolved_loadout_ammo_id(catalog, &session.base_loadout))
                    {
                        *out.ammo_consumed_by_item.entry(ammo_id).or_default() +=
                            sample.ammo_consumed;
                    }
                    merge_sample_into_outcome_with_budget(&mut out, &sample, &mut consumed_by_item);
                    (sample.survived, sample.stalled_cannot_attack)
                };

                if !survived && cfg.stop_on_death {
                    out.stop_reason = CombatStopReason::PlayerDied;
                    break;
                }
                if stalled {
                    out.stop_reason = CombatStopReason::CannotAttackDepleted;
                    break;
                }
            }
        }
        CombatTarget::SlayerMaster(_) => unreachable!(),
    }

    if out.pre_depletion_auto_eat.is_none()
        && let Some(snap) = last_snap.as_ref()
    {
        out.pre_depletion_auto_eat = Some(snap.auto_eat_cfg.clone());
    }
    // A window can end on the tick a finite supply (e.g. food or prayer) depletes or a
    // combat skill levels up on the final kill, before the next snapshot rebuild. Refresh
    // final_stats / encounter_summary for post-trial state without letting this post-stop
    // snapshot raise a false lethal_oneshot_warning.
    if let Some(snap) = last_snap.as_mut()
        && (last_snap_mask.as_ref() != Some(&session.mask)
            || !out.items_lost_on_death.is_empty()
            || (cfg.collect_stat_provenance && !snap.shared.has_stat_provenance)
            || snap_levels_differ(&session.profile, &snap.player_base_levels))
        && let Some(enemy) = catalog.enemies.get(&snap.enemy_id)
    {
        session.flush_profile_stocks();
        *snap = build_fight_snapshot(
            catalog,
            &session.profile,
            &session.base_loadout,
            &session.mask,
            enemy,
            &snap.enemy_stance,
            snap.area_id.as_deref(),
            snap.is_dungeon,
            cfg,
        );
    }
    let by_item_food_required: u64 = out.food_required_by_item.values().copied().sum();
    out.food_required = out.food_required.max(by_item_food_required);
    out.restore_food_totals();
    finalize_combat_outcome(&mut out, &session, last_snap.as_ref(), catalog);
    out.final_hp = session
        .hp_initialized
        .then_some(session.auto_eat.current_hp);
    out.bonus_updates = crate::skills::events::charges(
        profile,
        "MelvorBase:Combat",
        out.elapsed_ticks,
        session.active_astrology_bonus_event.as_ref(),
    );
    if let Some(mut tracker) = session.guild {
        if let Some(risk) = tracker.risk.take() {
            out.encounter_summary = Some(risk);
        }
        out.mastery_increments = tracker.finish();
    }
    out
}

fn snap_levels_differ(profile: &PlayerProfile, snap_base_levels: &BTreeMap<String, u32>) -> bool {
    let bracket = cache::CombatLevelBracket::from_profile(profile);
    let pairs = [
        ("MelvorBase:Attack", bracket.attack),
        ("MelvorBase:Strength", bracket.strength),
        ("MelvorBase:Defence", bracket.defence),
        ("MelvorBase:Hitpoints", bracket.hitpoints),
        ("MelvorBase:Ranged", bracket.ranged),
        ("MelvorBase:Magic", bracket.magic),
        ("MelvorBase:Prayer", bracket.prayer),
        ("MelvorBase:Slayer", bracket.slayer),
    ];
    pairs
        .into_iter()
        .any(|(skill_id, cur)| snap_base_levels.get(skill_id).copied().unwrap_or(1) != cur)
}

/// Simulates a full Slayer Master task loop (`SlayerMaster` uniform pool over non-blocked
/// unlocked enemies, `BaseTaskLength` range, skip/reroll & extension costs, per-monster
/// loadout lookup with fallback, Slayer XP/hr and Slayer Coins/hr).
pub fn simulate_slayer_master_trial(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master_id: &str,
    duration_or_coins: SlayerStopCondition,
    cache: Option<&MicroBracketCache>,
    rng: &mut Xoshiro256PlusPlus,
) -> SlayerTaskOutcome {
    let cfg = CombatSimConfig::default();
    run_slayer_master_trial(
        catalog,
        profile,
        master_id,
        duration_or_coins,
        cache,
        &cfg,
        rng,
    )
}

/// Extended Slayer Master entry point accepting [`CombatSimConfig`].
#[allow(clippy::too_many_arguments)]
pub fn simulate_slayer_master_trial_with_config(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master_id: &str,
    duration_or_coins: SlayerStopCondition,
    cache: Option<&MicroBracketCache>,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SlayerTaskOutcome {
    run_slayer_master_trial(
        catalog,
        profile,
        master_id,
        duration_or_coins,
        cache,
        cfg,
        rng,
    )
}

pub(crate) fn slayer_stop_condition(stop: &CombatStopCondition) -> SlayerStopCondition {
    match stop {
        CombatStopCondition::DurationHours(h) => SlayerStopCondition::DurationHours(*h),
        CombatStopCondition::Kills(k) => SlayerStopCondition::Kills(*k),
        CombatStopCondition::MasteryTasks(goals) => {
            SlayerStopCondition::MasteryTasks(goals.clone())
        }
        CombatStopCondition::DungeonClears(c) => SlayerStopCondition::Tasks(*c),
        CombatStopCondition::TargetItemQty { item_id, quantity } => {
            SlayerStopCondition::TargetItemQty {
                item_id: item_id.clone(),
                quantity: *quantity,
            }
        }
        CombatStopCondition::TargetCurrencyQty {
            currency_id,
            quantity,
        } => SlayerStopCondition::TargetCurrencyQty {
            currency_id: currency_id.clone(),
            quantity: *quantity,
        },
        CombatStopCondition::TargetLevel {
            skill_id,
            target_level,
        } => SlayerStopCondition::TargetSkillLevel {
            skill_id: skill_id.clone(),
            target_level: *target_level,
        },
    }
}

#[allow(clippy::too_many_arguments)]
fn simulate_slayer_via_combat_target(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    master_id: &str,
    stop: CombatStopCondition,
    cache: Option<&MicroBracketCache>,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> CombatTrialOutcome {
    // Always honor caller's explicit `loadout` as the default fallback combat loadout,
    // even when `profile.skill_loadouts` already contains `"MelvorBase:Combat"`.
    let slayer_stop = slayer_stop_condition(&stop);

    let sl = slayer::run_slayer_with_debits(
        catalog,
        profile,
        master_id,
        slayer_stop,
        cache,
        cfg,
        rng,
        None,
        Some(loadout),
    );

    project_slayer_outcome(sl)
}

pub(crate) fn project_slayer_outcome(sl: SlayerTaskOutcome) -> CombatTrialOutcome {
    let hrs = sl.elapsed_hours;
    let mut runes_per_hr = BTreeMap::new();
    let mut total_runes = 0u64;
    for (rid, &q) in &sl.runes_consumed {
        total_runes += q;
        if hrs > 0.0 {
            runes_per_hr.insert(rid.clone(), (q as f64) / hrs);
        }
    }
    let mut xp_per_hr = BTreeMap::new();
    if hrs > 0.0 {
        for (sid, &xp) in &sl.xp_gained {
            xp_per_hr.insert(sid.clone(), xp / hrs);
        }
    }

    let mut slayer_fees = BTreeMap::new();
    let total_slayer_fee = sl
        .slayer_coins_spent_rerolls
        .saturating_add(sl.slayer_coins_spent_extensions);
    if total_slayer_fee > 0 && !sl.reward_currency.is_empty() {
        slayer_fees.insert(sl.reward_currency, total_slayer_fee);
    }

    CombatTrialOutcome {
        target: CombatTarget::SlayerMaster(sl.master_id),
        stop_reason: sl.stop_reason,
        final_hp: sl.final_hp,
        mastery_increments: sl.mastery_increments,
        bonus_updates: sl.bonus_updates,
        slayer_task_update: sl.slayer_task_update,
        slayer_task_updates: BTreeMap::new(),
        elapsed_ticks: sl.elapsed_ticks,
        elapsed_hours: sl.elapsed_hours,
        kills: sl.total_kills,
        player_attacks_performed: sl.player_attacks_performed,
        dungeon_clears: sl.tasks_completed,
        encounters_attempted: sl.encounters_attempted,
        kills_per_hr: sl.kills_per_hr,
        dungeon_clears_per_hr: if hrs > 0.0 {
            (sl.tasks_completed as f64) / hrs
        } else {
            0.0
        },
        deaths: sl.deaths,
        food_exhaustion_deaths: sl.food_exhaustion_deaths,
        food_exhausted: sl.food_exhausted,
        lethal_oneshot_deaths: sl.lethal_oneshot_deaths,
        death_probability: sl.death_probability,
        lethal_oneshot_warning: sl.lethal_oneshot_warning,
        inherent_lethal_oneshot_warning: sl.inherent_lethal_oneshot_warning,
        encounter_summary: sl.mastery_risk,
        auto_eat_triggers: sl.auto_eat_triggers,
        auto_eat_triggers_per_hr: sl.auto_eat_triggers_per_hr,
        food_eaten: sl.food_eaten,
        food_consumed: sl.food_consumed,
        food_from_loot: sl.food_from_loot,
        reused_food_consumed: sl.reused_food_consumed,
        runes_from_loot: sl.runes_from_loot,
        reused_runes_consumed: sl.reused_runes_consumed,
        items_lost_on_death: sl.items_lost_on_death,
        food_consumed_by_item: sl.food_consumed_by_item,
        food_required_by_item: sl.food_required_by_item,
        slayer_fought_enemies: sl
            .per_enemy
            .iter()
            .filter(|(_, b)| b.kills > 0 || b.elapsed_hours > 0.0 || b.deaths > 0)
            .map(|(eid, _)| eid.clone())
            .collect(),
        slayer_per_enemy: sl.per_enemy,
        slayer_fees,
        food_required: sl.food_required,
        food_per_hr: sl.food_per_hr,
        prayer_points_consumed: sl.prayer_points_consumed,
        required_prayer_points: sl.required_prayer_points,
        prayer_points_per_hr: sl.prayer_points_per_hr,
        runes_consumed: sl.runes_consumed,
        runes_per_hr,
        total_runes_per_hr: if hrs > 0.0 {
            (total_runes as f64) / hrs
        } else {
            0.0
        },
        ammo_consumed: sl.ammo_consumed,
        ammo_consumed_by_item: sl.ammo_consumed_by_item,
        ammo_per_hr: if hrs > 0.0 {
            (sl.ammo_consumed as f64) / hrs
        } else {
            0.0
        },
        consumables_consumed: sl.consumables_consumed,
        finite_item_debits: sl.finite_item_debits,
        finite_prayer_points_consumed: sl.finite_prayer_points_consumed,
        required_items: sl.required_items,
        items_looted: sl.items_looted,
        effects_applied: sl.effects_applied,
        currency_looted: sl.currency_looted,
        xp_gained: sl.xp_gained,
        xp_per_hr,
        final_skill_levels: sl.final_skill_levels,
        milestones: sl.milestones,
        used_cache: sl.used_cache,
        ..CombatTrialOutcome::default()
    }
}

#[cfg(test)]
mod dungeon_completion_tests {
    use super::*;

    #[test]
    fn dungeon_completions_emit_slayer_master_and_enemy_task_events() {
        let mut out = CombatTrialOutcome {
            target: CombatTarget::Dungeon("MelvorBase:HobgolbinCamp".into()),
            dungeon_clears: 1,
            ..Default::default()
        };
        out.dungeon_enemy_kills
            .insert("MelvorBase:Golbin".into(), 2);
        out.slayer_master_tasks_completed
            .insert("MelvorBase:Kuren".into(), 1);
        out.slayer_per_enemy.insert(
            "MelvorBase:Golbin".into(),
            SlayerEnemyBreakdown {
                enemy_id: "MelvorBase:Golbin".into(),
                tasks_completed: 1,
                ..Default::default()
            },
        );
        let comps = out.completions();
        assert!(comps.contains(&CombatCompletion::Master("MelvorBase:Kuren".into(), 1)));
        assert!(comps.contains(&CombatCompletion::EnemyTasks("MelvorBase:Golbin".into(), 1)));
    }
}
