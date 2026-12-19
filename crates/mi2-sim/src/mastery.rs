use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::raw::RawTypedData;
use mi2_data::requirements::{
    RequirementKind, evaluate_requirements, evaluate_requirements_with_lookup, parse_requirements,
};
use mi2_data::{GameCatalog, MasteryGuildBonus, MasteryGuildTask};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chain::{
    CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator, aggregate_chain_trials,
    resolve_dag_plan, simulate_chain_trial,
};
use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache, build_encounter_summary,
    simulate_combat_trial_with_config,
};
use crate::passive::{
    PassiveDemand, PassiveTarget, partition_passive_slots, simulate_passive_trial,
};
use crate::runner::{SimError, SimJobToken};
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopCondition,
    simulate_skill_trial, standard_level_from_xp, standard_xp_for_level,
};
use crate::stats::{
    ModifierContext, TICK_INTERVAL_MS, aggregate_stats, combine_group_a, combine_group_b,
    combine_group_c, ms_to_ticks, ticks_to_ms,
};
use crate::thieving_advisor::{ThievingSafetyAdvisory, evaluate_thieving_advisory};

/// Request for [`plan_mastery_rush`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRushRequest {
    pub profile: PlayerProfile,
    /// Canonical skill entity ID (e.g. `"MelvorBase:Woodcutting"`).
    pub skill_id: String,
    /// Optional explicit Mastery Guild Rank ID to target; defaults to the next unreached rank.
    #[serde(default)]
    pub target_rank_id: Option<String>,
    /// Whether upstream ingredients draw from bank stock before gathering/crafting from scratch.
    #[serde(default = "default_true")]
    pub use_bank_stock: bool,
    /// Include locked tasks in `all_tasks` (never selected into `recommended_steps`).
    #[serde(default)]
    pub include_locked: bool,
    /// Optional minimum Thieving success chance filter (`0.0..=1.0`, e.g. `0.85` for 85%).
    #[serde(default)]
    pub min_thieving_success_chance: Option<f64>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MasteryTaskStatus {
    Ready,
    Locked,
    ManualOrRng,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRankSummary {
    pub id: String,
    pub display_name: String,
    pub point_percent_required: f64,
    pub required_points: i64,
    pub unlocked: bool,
    pub reward_summaries: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRushTaskRow {
    pub task_id: String,
    pub category_id: String,
    pub category_name: String,
    pub points: i64,
    pub title: String,
    pub detail: String,
    pub current_progress: f64,
    pub target_progress: f64,
    pub remaining_progress: f64,
    pub status: MasteryTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_chain_root_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_activity_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_activity_icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_activity_target: Option<ChainTarget>,
    /// Recommended Priority Fish display name when Fishing Priority is unlocked for this spot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority_fish_name: Option<String>,
    /// Rate of progress per wall-clock hour for this task (e.g. trees/hr, items/hr, kills/hr).
    pub progress_per_hour: f64,
    /// Total estimated hours from current progress to complete this task standalone.
    pub estimated_hours: f64,
    /// Incremental hours added when part of a linked milestone chain in `recommended_steps`.
    pub incremental_hours: f64,
    pub points_per_hour: f64,
    pub hours_per_point: f64,
    pub includes_upstream_crafting: bool,
    pub upstream_time_share: f64,
    pub in_recommended_plan: bool,
    /// Cumulative hours/points along `recommended_steps`.
    pub cumulative_hours: f64,
    pub cumulative_points: i64,
    /// When `Some(lvl)`, this task was locked at starting level and unlocks mid-plan upon reaching `lvl`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unlocked_at_level: Option<u32>,
    /// Projected skill level after finishing this step (when leveling occurs during the plan).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_after_step: Option<u32>,
    /// Estimated skill XP gained during this step's incremental duration.
    #[serde(default)]
    pub xp_gained_during_step: f64,
    /// Thieving success %, food/Auto-Eat safety, stealth deficit & gear/potion/food advisory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thieving_advisory: Option<ThievingSafetyAdvisory>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRushReport {
    pub skill_id: String,
    pub skill_name: String,
    pub total_points: i64,
    pub earned_points: i64,
    pub earned_percent: f64,
    pub completed_task_count: usize,
    pub total_task_count: usize,
    pub has_saved_task_progress: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_rank: Option<MasteryRankSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_rank: Option<MasteryRankSummary>,
    pub all_ranks: Vec<MasteryRankSummary>,
    pub points_needed: i64,
    pub can_reach_target: bool,
    pub total_rush_hours: f64,
    pub rush_points_gained: i64,
    #[serde(default)]
    pub starting_skill_level: u32,
    #[serde(default)]
    pub projected_skill_level: u32,
    #[serde(default)]
    pub mid_plan_unlocks_count: usize,
    pub recommended_steps: Vec<MasteryRushTaskRow>,
    pub all_tasks: Vec<MasteryRushTaskRow>,
}

// ==================== Precomputed Activity Rates ====================

#[derive(Debug, Clone)]
struct ActivityRate {
    target: ChainTarget,
    target_id: String,
    display_name: String,
    priority_fish_name: Option<String>,
    icon: String,
    category: Option<String>,
    subcategory: Option<String>,
    goal_categories: Vec<String>,
    potion_group: Option<String>,
    potency_id: Option<String>,
    location_id: Option<String>,
    thieving_target_type: Option<String>,
    enemy_combat_level: u32,
    is_safe_combat: bool,
    actions_per_hr: f64,
    outputs_per_hr: f64,
    steps_per_hr: f64,
    xp_per_hr: f64,
    value_per_hr: f64,
    preservation_per_hr: f64,
    woodcutting_damage_per_hr: f64,
    instant_or_skip_per_hr: f64,
    items_per_hr: HashMap<String, f64>,
    damage_per_hr: f64,
    evades_per_hr: f64,
    max_single_hit: f64,
    kill_time_ms: f64,
    prayer_spent_per_hr: f64,
    auto_eat_heal_per_hr: f64,
    lifesteal_per_hr: f64,
    astrology_knowledge_per_hr: f64,
    astrology_events_per_hr: HashMap<String, f64>,
    agility_technique_xp_per_hr: HashMap<String, f64>,
    upstream_time_share: f64,
    thieving_advisory: Option<ThievingSafetyAdvisory>,
}

fn short_id(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}

fn format_rate(rate: f64) -> String {
    if !rate.is_finite() || rate <= 0.0 {
        return "0".to_string();
    }
    if rate >= 100.0 {
        format!("{rate:.0}")
    } else if rate >= 10.0 {
        format!("{rate:.1}")
    } else if rate >= 0.1 {
        format!("{rate:.2}")
    } else if rate >= 0.01 {
        format!("{rate:.3}")
    } else {
        format!("{rate:.4}")
    }
}

/// Builds a `ModifierContext` identical to `SimRuntime::base_modifier_context` for analytical
/// expected drop-rate evaluation.
fn analytical_base_ctx(profile: &PlayerProfile, skill_id: &str) -> ModifierContext {
    let mut ctx = ModifierContext::for_skill(skill_id);
    ctx.time_weather = Some(profile.time_weather.clone());
    ctx.require_consumable_stock = true;
    ctx
}

/// Exact expected quantity of a single `WeightedItemDrop` roll under Thieving `fortune` &
/// `doubling_chance`, matching `skills/thieving.rs::roll_thieving_table` 1:1.
fn thieving_expected_drop_qty(min_q: i64, max_q: i64, fortune: f64, doubling_chance: f64) -> f64 {
    let lo = min_q.min(max_q);
    let hi = max_q.max(lo);
    let mult = 1.0 + fortune / 100.0;
    let count = (hi - lo + 1) as f64;
    let avg_post_fortune = if hi - lo <= 64 {
        let mut sum = 0.0;
        for q in lo..=hi {
            let raw = q.max(1) as f64;
            sum += (raw * mult).floor().max(0.0);
        }
        sum / count
    } else {
        let mid = 0.5 * ((lo.max(1) + hi.max(1)) as f64);
        (mid * mult).floor().max(0.0)
    };
    avg_post_fortune * (1.0 + doubling_chance.clamp(0.0, 1.0))
}

fn add_thieving_table_expected(
    table: &[mi2_data::WeightedItemDrop],
    rolls_per_hr: f64,
    fortune: f64,
    doubling_chance: f64,
    items_per_hr: &mut HashMap<String, f64>,
) {
    if table.is_empty() || rolls_per_hr <= 0.0 {
        return;
    }
    let total_w: f64 = table.iter().map(|d| d.weight.max(0.0)).sum();
    if total_w <= 0.0 {
        return;
    }
    for d in table {
        let w = d.weight.max(0.0);
        if w <= 0.0 {
            continue;
        }
        let expected_qty =
            thieving_expected_drop_qty(d.min_quantity, d.max_quantity, fortune, doubling_chance);
        let rate = rolls_per_hr * (w / total_w) * expected_qty;
        if rate > 0.0 {
            *items_per_hr.entry(d.item_id.clone()).or_insert(0.0) += rate;
        }
    }
}

/// Exact expected stages needed to complete a `max_stages`-stage Thieving target with
/// `skip_stage_chance`, matching `skills/thieving.rs`.
fn expected_thieving_stages_per_completion(max_stages: i64, skip_stage_chance: f64) -> f64 {
    let n = max_stages.max(1) as usize;
    if n == 1 {
        return 1.0;
    }
    let skip = skip_stage_chance.clamp(0.0, 1.0);
    let mut dp = vec![0.0_f64; n + 3];
    for s in (1..=n).rev() {
        dp[s] = 1.0 + (1.0 - skip) * dp[s + 1] + skip * dp[s + 2];
    }
    dp[1].max(1.0)
}

/// Exact expected item quantity for a Hunting primary product under `stat_pct = 0.5 * (size + weight)`
/// where `size, weight ~ Uniform(0.5 + lvl_bonus, 1.3 + lvl_bonus)` (triangular distribution),
/// matching `skills/hunting.rs` lines 616-632 1:1.
fn hunting_expected_primary_qty(
    base_qty: u64,
    lvl_bonus: f64,
    doubling_chance: f64,
    rare_species_prob: f64,
) -> f64 {
    let d = doubling_chance.clamp(0.0, 1.0);
    let r = rare_species_prob.clamp(0.0, 1.0);
    const N: usize = 20;
    let a = 0.5 + lvl_bonus;
    let width = 0.8_f64;
    let half = 0.4_f64;
    let dx = width / (N as f64);
    let mut sum_qty = 0.0;
    let mut sum_w = 0.0;
    for i in 0..N {
        let u = (i as f64 + 0.5) * dx;
        let s = a + u;
        let pdf = if u <= half {
            u / (half * half)
        } else {
            (width - u) / (half * half)
        };
        let w = pdf * dx;
        let q_base = ((base_qty as f64) * s).max(1.0);
        let e_q = (1.0 - d) * (1.0 - r) * q_base.floor().max(1.0)
            + d * (1.0 - r) * (q_base * 2.0).floor().max(1.0)
            + (1.0 - d) * r * (q_base * 2.0).floor().max(1.0)
            + d * r * (q_base * 4.0).floor().max(1.0);
        sum_qty += w * e_q;
        sum_w += w;
    }
    if sum_w > 0.0 {
        sum_qty / sum_w
    } else {
        base_qty.max(1) as f64
    }
}

#[allow(clippy::too_many_arguments)]
fn accumulate_astrology_event_analytical(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    event_doubling: &HashMap<String, f64>,
    event_id: &str,
    rate_per_hr: f64,
    events_per_hr: &mut HashMap<String, f64>,
    items_per_hr: &mut HashMap<String, f64>,
    depth: u8,
) {
    if depth >= 8 || rate_per_hr <= 0.0 {
        return;
    }
    if let Some(ev) = catalog.astrology_observation_events.get(event_id) {
        if !ev.requirements.is_empty()
            && !evaluate_requirements(&ev.requirements, profile, catalog).is_unlocked()
        {
            return;
        }
        *events_per_hr.entry(ev.id.clone()).or_insert(0.0) += rate_per_hr;
        return;
    }
    if let Some(ev) = catalog.astrology_item_events.get(event_id) {
        if !ev.requirements.is_empty()
            && !evaluate_requirements(&ev.requirements, profile, catalog).is_unlocked()
        {
            return;
        }
        *events_per_hr.entry(ev.id.clone()).or_insert(0.0) += rate_per_hr;
        let astro_lvl = f64::from(profile.skill_level("MelvorBase:Astrology").max(1));
        let max_bonus = (astro_lvl * ev.level_scaling_quantity).trunc().max(0.0);
        let avg_qty = ((ev.base_quantity as f64) + 0.5 * max_bonus).max(1.0);
        let child_double = event_doubling
            .get(&ev.id)
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        *items_per_hr.entry(ev.item_id.clone()).or_insert(0.0) +=
            rate_per_hr * avg_qty * (1.0 + child_double);
        return;
    }
    if let Some(ev) = catalog.astrology_bonuses_events.get(event_id) {
        if !ev.requirements.is_empty()
            && !evaluate_requirements(&ev.requirements, profile, catalog).is_unlocked()
        {
            return;
        }
        *events_per_hr.entry(ev.id.clone()).or_insert(0.0) += rate_per_hr;
        return;
    }
    if let Some(ev) = catalog.astrology_table_events.get(event_id) {
        if !ev.requirements.is_empty()
            && !evaluate_requirements(&ev.requirements, profile, catalog).is_unlocked()
        {
            return;
        }
        let total_w: f64 = ev.events.iter().map(|c| c.weight.max(0.0)).sum();
        if total_w <= 0.0 {
            return;
        }
        for child in &ev.events {
            let w = child.weight.max(0.0);
            if w > 0.0 {
                accumulate_astrology_event_analytical(
                    catalog,
                    profile,
                    event_doubling,
                    &child.event_id,
                    rate_per_hr * (w / total_w),
                    events_per_hr,
                    items_per_hr,
                    depth + 1,
                );
            }
        }
    }
}

/// Computes exact 1:1 analytical expected `(items_per_hr, astrology_events_per_hr,
/// instant_or_skip_per_hr, woodcutting_damage_per_hr)` directly from `MelvorBase.json` drop tables
/// and `aggregate_stats`, eliminating 1-hour Monte Carlo integer quantization for rare drops
/// (e.g., Thieving Lemon `1/8,696`, Woodcutting tree seeds, Fishing specials, Mining geodes,
/// Hunting rare species drops, Firemaking/Astrology rare events).
pub(crate) fn compute_analytical_skill_rates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
    h: f64,
    time_scale: f64,
) -> (HashMap<String, f64>, HashMap<String, f64>, f64, f64) {
    let mut items_per_hr: HashMap<String, f64> = HashMap::new();
    let mut astrology_events_per_hr: HashMap<String, f64> = HashMap::new();
    let mut instant_or_skip_per_hr = 0.0_f64;
    let woodcutting_damage_per_hr = (res.woodcutting_damage_dealt as f64 / h) * time_scale;
    let actions_hr = (res.actions_completed as f64 / h) * time_scale;
    let steps_hr = (res.sub_actions_performed as f64 / h) * time_scale;

    match sa {
        SkillActionTarget::Thieving { recipe_id } => {
            if let Some(recipe) = catalog.thieving_recipes.get(recipe_id) {
                let eval_thieving = |r: &mi2_data::ThievingRecipe| {
                    let mut ctx = analytical_base_ctx(profile, "MelvorBase:Thieving")
                        .with_recipe(&r.id)
                        .with_category(&r.category)
                        .with_location(&r.category);
                    ctx.recipe_type = r.recipe_type.clone();
                    let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                    let flat_int =
                        stats.component_value("MelvorBase:ThievingAction", "FlatInterval");
                    let pct_int =
                        stats.component_value("MelvorBase:ThievingAction", "PercentInterval");
                    let interval_ms = combine_group_a(r.base_interval, flat_int, pct_int)
                        .floor()
                        .max(TICK_INTERVAL_MS);
                    let flat_stun =
                        stats.component_value("MelvorBase:ThievingAction", "FlatStunInterval");
                    let pct_stun =
                        stats.component_value("MelvorBase:ThievingAction", "PercentStunInterval");
                    let stun_ms = combine_group_a(2000.0, flat_stun, pct_stun)
                        .floor()
                        .max(TICK_INTERVAL_MS);
                    let thieving_lvl = f64::from(profile.skill_level("MelvorBase:Thieving").max(1));
                    let flat_stealth =
                        stats.component_value("MelvorBase:ThievingAction", "FlatStealth");
                    let pct_stealth =
                        stats.component_value("MelvorBase:ThievingAction", "PercentStealth");
                    let stealth = combine_group_a(thieving_lvl, flat_stealth, pct_stealth)
                        .floor()
                        .max(0.0);
                    let flat_perc =
                        stats.component_value("MelvorBase:ThievingAction", "FlatPerception");
                    let pct_perc =
                        stats.component_value("MelvorBase:ThievingAction", "PercentPerception");
                    let perception = combine_group_a(r.perception, flat_perc, pct_perc)
                        .floor()
                        .max(0.0);
                    let success_chance = ((100.0 + stealth) / (100.0 + perception)).clamp(0.0, 1.0);
                    let flat_stages =
                        stats.component_value("MelvorBase:ThievingAction", "FlatStages");
                    let max_stages = (r.stages + flat_stages.trunc() as i64).max(1);
                    let common_chance = (r.base_common_loot_chance
                        * (1.0
                            + stats.component_value(
                                "MelvorBase:ThievingAction",
                                "PercentCommonLootChance",
                            )))
                    .clamp(0.0, 1.0);
                    let rare_chance = (r.base_rare_loot_chance
                        * (1.0
                            + stats.component_value(
                                "MelvorBase:ThievingAction",
                                "PercentRareLootChance",
                            )))
                    .clamp(0.0, 1.0);
                    let flat_fortune =
                        stats.component_value("MelvorBase:ThievingAction", "FlatFortune");
                    let flat_fortune_under = stats
                        .component_value("MelvorBase:ThievingAction", "FlatFortuneUnderSuccess");
                    let fortune = flat_fortune
                        + if success_chance < 1.0 {
                            flat_fortune_under
                        } else {
                            0.0
                        };
                    let doubling = stats
                        .component_value("MelvorBase:ThievingAction", "DoublingChance")
                        .clamp(0.0, 1.0);
                    let skip_stage = stats
                        .component_value("MelvorBase:ThievingAction", "SkipStageChance")
                        .clamp(0.0, 1.0);
                    let stun_avoid = stats
                        .component_value("MelvorBase:ThievingAction", "StunAvoidanceChance")
                        .clamp(0.0, 1.0);
                    let same_area = stats
                        .component_value("MelvorBase:ThievingAction", "SameAreaPickpocketChance")
                        .clamp(0.0, 1.0);
                    (
                        ticks_to_ms(ms_to_ticks(interval_ms)),
                        ticks_to_ms(ms_to_ticks(stun_ms)),
                        success_chance,
                        max_stages,
                        common_chance,
                        rare_chance,
                        fortune,
                        doubling,
                        skip_stage,
                        stun_avoid,
                        same_area,
                    )
                };

                let (
                    int_ms,
                    stun_ms,
                    succ_c,
                    max_stages,
                    common_c,
                    rare_c,
                    fortune,
                    doubling,
                    skip_stage,
                    stun_avoid,
                    same_area,
                ) = eval_thieving(recipe);

                let attempts_hr = if res.deaths > 0 {
                    steps_hr
                } else {
                    let expected_attempt_ms =
                        int_ms + (1.0 - succ_c) * (1.0 - stun_avoid) * stun_ms;
                    (3_600_000.0 / expected_attempt_ms.max(TICK_INTERVAL_MS)) * time_scale
                };
                let succ_hr = attempts_hr * succ_c;
                let comp_hr =
                    succ_hr / expected_thieving_stages_per_completion(max_stages, skip_stage);

                add_thieving_table_expected(
                    &recipe.common_drop_table,
                    succ_hr * common_c,
                    fortune,
                    doubling,
                    &mut items_per_hr,
                );
                add_thieving_table_expected(
                    &recipe.rare_drop_table,
                    succ_hr * rare_c,
                    fortune,
                    doubling,
                    &mut items_per_hr,
                );
                add_thieving_table_expected(
                    &recipe.completion_drop_table,
                    comp_hr,
                    fortune,
                    doubling,
                    &mut items_per_hr,
                );

                if same_area > 0.0 && succ_hr > 0.0 {
                    for other in catalog.thieving_recipes.values() {
                        if other.id == recipe.id
                            || other.category != recipe.category
                            || other.recipe_type != recipe.recipe_type
                        {
                            continue;
                        }
                        if !evaluate_requirements(&other.requirements, profile, catalog)
                            .is_unlocked()
                            || !evaluate_requirements(&other.display_requirements, profile, catalog)
                                .is_unlocked()
                        {
                            continue;
                        }
                        let (_, _, o_succ, _, o_common, o_rare, o_fort, o_dbl, _, _, _) =
                            eval_thieving(other);
                        let extra_succ_hr = succ_hr * same_area * o_succ;
                        add_thieving_table_expected(
                            &other.common_drop_table,
                            extra_succ_hr * o_common,
                            o_fort,
                            o_dbl,
                            &mut items_per_hr,
                        );
                        add_thieving_table_expected(
                            &other.rare_drop_table,
                            extra_succ_hr * o_rare,
                            o_fort,
                            o_dbl,
                            &mut items_per_hr,
                        );
                    }
                }
            }
        }
        SkillActionTarget::Woodcutting { recipe_id } => {
            if let Some(recipe) = catalog.woodcutting_recipes.get(recipe_id) {
                let mut ctx =
                    analytical_base_ctx(profile, "MelvorBase:Woodcutting").with_recipe(&recipe.id);
                if let Some(cat) = &recipe.category {
                    ctx = ctx.with_category(cat);
                }
                ctx.subcategory_id = recipe.subcategory.clone();
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                let flat_hp =
                    stats.component_value("MelvorBase:WoodcuttingAction", "FlatMaxHealth");
                let pct_hp =
                    stats.component_value("MelvorBase:WoodcuttingAction", "PercentMaxHealth");
                let max_health = combine_group_a(recipe.base_max_health as f64, flat_hp, pct_hp)
                    .ceil()
                    .max(1.0) as i64;
                let flat_qty =
                    stats.component_value("MelvorBase:WoodcuttingAction", "FlatProductQuantity");
                let product_qty = (recipe.product.quantity + flat_qty.trunc() as i64).max(1) as f64;
                let doubling = stats
                    .component_value("MelvorBase:WoodcuttingAction", "DoublingChance")
                    .clamp(0.0, 1.0);
                let instant_cut = stats
                    .component_value("MelvorBase:WoodcuttingAction", "InstantCutChance")
                    .clamp(0.0, 1.0);

                *items_per_hr
                    .entry(recipe.product.item_id.clone())
                    .or_insert(0.0) += actions_hr * product_qty * (1.0 + doubling);

                for entry in &recipe.random_products_per_hit {
                    let item_stats = aggregate_stats(
                        catalog,
                        profile,
                        loadout,
                        &ctx.clone().with_item(&entry.item_id),
                    );
                    let flat_c = item_stats
                        .component_value("MelvorBase:WoodcuttingAction", "FlatOnHitItemChance");
                    let pct_c = item_stats
                        .component_value("MelvorBase:WoodcuttingAction", "PercentOnHitItemChance");
                    let flat_q = item_stats
                        .component_value("MelvorBase:WoodcuttingAction", "FlatOnHitItemQuantity");
                    let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
                    let qty = (entry.quantity + flat_q.trunc() as i64).max(0) as f64;
                    if chance > 0.0 && qty > 0.0 {
                        *items_per_hr.entry(entry.item_id.clone()).or_insert(0.0) +=
                            steps_hr * chance * qty * (1.0 + doubling);
                    }
                }

                for entry in &recipe.random_products_per_cut {
                    let item_stats = aggregate_stats(
                        catalog,
                        profile,
                        loadout,
                        &ctx.clone().with_item(&entry.item_id),
                    );
                    let flat_c = item_stats
                        .component_value("MelvorBase:WoodcuttingAction", "FlatOnCutItemChance");
                    let pct_c = item_stats
                        .component_value("MelvorBase:WoodcuttingAction", "PercentOnCutItemChance");
                    let flat_q = item_stats
                        .component_value("MelvorBase:WoodcuttingAction", "FlatOnCutItemQuantity");
                    let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
                    let qty = (entry.quantity + flat_q.trunc() as i64).max(0) as f64;
                    if chance > 0.0 && qty > 0.0 {
                        *items_per_hr.entry(entry.item_id.clone()).or_insert(0.0) +=
                            actions_hr * chance * qty * (1.0 + doubling);
                    }
                }

                let eligible_hits_hr = if max_health <= 1 {
                    0.0
                } else {
                    (steps_hr - actions_hr).max(steps_hr * 0.5)
                };
                instant_or_skip_per_hr = eligible_hits_hr * instant_cut;
            }
        }
        SkillActionTarget::Mining { recipe_id } => {
            if let Some(recipe) = catalog.mining_recipes.get(recipe_id) {
                let mut ctx =
                    analytical_base_ctx(profile, "MelvorBase:Mining").with_recipe(&recipe.id);
                if let Some(cat) = &recipe.category {
                    ctx = ctx.with_category(cat);
                }
                ctx.subcategory_id = recipe.subcategory.clone();
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);

                let flat_qty =
                    stats.component_value("MelvorBase:MiningAction", "FlatProductQuantity");
                let product_qty = (recipe.product.quantity + flat_qty.trunc() as i64).max(1) as f64;
                let pct_break = stats
                    .component_value("MelvorBase:MiningAction", "PercentIncreaseRockBreakChance");
                let rock_break_chance =
                    (recipe.base_product_chance * (1.0 + pct_break)).clamp(0.0, 1.0);
                let doubling = stats
                    .component_value("MelvorBase:MiningAction", "DoublingChance")
                    .clamp(0.0, 1.0);
                let stone_chance = stats
                    .component_value("MelvorBase:MiningAction", "StoneItemChance")
                    .clamp(0.0, 1.0);
                let essence_chance = stats
                    .component_value("MelvorBase:MiningAction", "EssenceItemChance")
                    .clamp(0.0, 1.0);
                let add_qty_chance = stats
                    .component_value("MelvorBase:MiningAction", "AdditionalProductQuantityChance")
                    .clamp(0.0, 1.0);
                let shatter_chance = stats
                    .component_value("MelvorBase:MiningAction", "ShatterChance")
                    .clamp(0.0, 1.0);
                let bar_chance = stats
                    .component_value("MelvorBase:MiningAction", "BarItemChance")
                    .clamp(0.0, 1.0);

                let expected_ore_per_break = (product_qty + add_qty_chance)
                    * (1.0 + doubling)
                    * (1.0 + 2.0 * shatter_chance);
                *items_per_hr
                    .entry(recipe.product.item_id.clone())
                    .or_insert(0.0) += actions_hr * expected_ore_per_break;

                for entry in &recipe.random_products_per_hit {
                    let item_stats = aggregate_stats(
                        catalog,
                        profile,
                        loadout,
                        &ctx.clone().with_item(&entry.item_id),
                    );
                    let flat_c = item_stats
                        .component_value("MelvorBase:MiningAction", "FlatOnHitItemChance");
                    let pct_c = item_stats
                        .component_value("MelvorBase:MiningAction", "PercentOnHitItemChance");
                    let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
                    let qty = entry.quantity.max(1) as f64;
                    if chance > 0.0 {
                        *items_per_hr.entry(entry.item_id.clone()).or_insert(0.0) +=
                            steps_hr * chance * qty * (1.0 + doubling);
                    }
                }

                let mut stone_items = catalog.mining_stone_items.clone();
                if let Some(s) = &recipe.stone_item
                    && !stone_items.contains(s)
                {
                    stone_items.push(s.clone());
                }
                if stone_chance > 0.0 {
                    for s in stone_items {
                        *items_per_hr.entry(s).or_insert(0.0) +=
                            steps_hr * stone_chance * (1.0 + doubling);
                    }
                }

                let mut essence_items = catalog.mining_essence_items.clone();
                if let Some(e) = &recipe.essence_item
                    && !essence_items.contains(e)
                {
                    essence_items.push(e.clone());
                }
                if essence_chance > 0.0 {
                    for e in essence_items {
                        *items_per_hr.entry(e).or_insert(0.0) +=
                            steps_hr * essence_chance * (1.0 + doubling);
                    }
                }

                if let Some(bar_id) = &recipe.bar_item
                    && bar_chance > 0.0
                {
                    *items_per_hr.entry(bar_id.clone()).or_insert(0.0) +=
                        actions_hr * bar_chance * (1.0 + doubling);
                }

                instant_or_skip_per_hr = steps_hr * rock_break_chance;
            }
        }
        SkillActionTarget::Fishing {
            recipe_id,
            priority_product_id,
        } => {
            if let Some(recipe) = catalog.fishing_recipes.get(recipe_id) {
                let mut ctx = analytical_base_ctx(profile, "MelvorBase:Fishing")
                    .with_recipe(&recipe.id)
                    .with_location(&recipe.location);
                ctx.subcategory_id = recipe.subcategory.clone();
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);

                let flat_fish = stats.component_value("MelvorBase:FishingAction", "FlatFishChance");
                let inc_fish =
                    stats.component_value("MelvorBase:FishingAction", "IncreasedFishChance");
                let fish_chance =
                    combine_group_a(recipe.fish_chance, flat_fish, inc_fish).clamp(0.0, 1.0);
                let junk_reroll = stats
                    .component_value("MelvorBase:FishingAction", "JunkRerollChance")
                    .clamp(0.0, 1.0);
                let junk_to_gp = stats.component_value("MelvorBase:FishingAction", "JunkToGP");
                let doubling = stats
                    .component_value("MelvorBase:FishingAction", "DoublingChance")
                    .clamp(0.0, 1.0);
                let second_special = stats
                    .component_value("MelvorBase:FishingAction", "SecondSpecialItemChance")
                    .clamp(0.0, 1.0);

                let priority_unlocked = priority_product_id.is_some()
                    && catalog
                        .fishing_locations
                        .get(&recipe.location)
                        .is_none_or(|loc| {
                            loc.priority_requirements.is_empty()
                                || evaluate_requirements(
                                    &loc.priority_requirements,
                                    profile,
                                    catalog,
                                )
                                .is_unlocked()
                        });
                let active_priority = if priority_unlocked {
                    priority_product_id.as_deref()
                } else {
                    None
                };

                let total_w: f64 = recipe
                    .random_products
                    .iter()
                    .map(|p| p.weight.max(0.0))
                    .sum();
                if total_w > 0.0 {
                    let priority_w: f64 = active_priority.map_or(0.0, |pid| {
                        recipe
                            .random_products
                            .iter()
                            .filter(|p| p.item_id == pid)
                            .map(|p| p.weight.max(0.0))
                            .sum()
                    });
                    let p_priority_hit = fish_chance * (priority_w / total_w);
                    let p_normal_fish =
                        (1.0 - p_priority_hit) * (fish_chance + (1.0 - fish_chance) * junk_reroll);
                    let p_junk = (1.0 - p_priority_hit) * (1.0 - fish_chance) * (1.0 - junk_reroll);

                    for prod in &recipe.random_products {
                        let w = prod.weight.max(0.0);
                        if w <= 0.0 {
                            continue;
                        }
                        let avg_qty = 0.5
                            * ((prod.min_quantity.max(1) + prod.max_quantity.max(1)) as f64)
                            * (1.0 + doubling);
                        let p_prio_this = if active_priority == Some(prod.item_id.as_str()) {
                            fish_chance * (w / total_w)
                        } else {
                            0.0
                        };
                        let prob = p_prio_this + p_normal_fish * (w / total_w);
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) +=
                            actions_hr * prob * avg_qty;
                    }

                    if junk_to_gp <= 0.0
                        && let Some(junk_id) = &recipe.junk_item
                    {
                        *items_per_hr.entry(junk_id.clone()).or_insert(0.0) +=
                            actions_hr * p_junk * (1.0 + doubling);
                    }
                }

                let mut specials: Vec<(String, f64, f64)> = recipe
                    .special_products
                    .iter()
                    .map(|sp| {
                        let item_stats = aggregate_stats(
                            catalog,
                            profile,
                            loadout,
                            &ctx.clone().with_item(&sp.item_id),
                        );
                        let flat_c = item_stats.component_value(
                            "MelvorBase:FishingAction",
                            "FlatSpecialProductChance",
                        );
                        let inc_c = item_stats.component_value(
                            "MelvorBase:FishingAction",
                            "IncreasedSpecialProductChance",
                        );
                        let flat_q = item_stats.component_value(
                            "MelvorBase:FishingAction",
                            "FlatSpecialProductQuantity",
                        );
                        let chance = combine_group_c(sp.chance, flat_c, inc_c).clamp(0.0, 1.0);
                        let qty = (sp.quantity + flat_q.trunc() as i64).max(1) as f64;
                        (sp.item_id.clone(), chance, qty)
                    })
                    .collect();
                specials.sort_by(|a, b| a.1.total_cmp(&b.1));

                let mut surv = 1.0_f64;
                let mut pass1: Vec<(String, f64, f64)> = Vec::with_capacity(specials.len());
                for (iid, ch, qty) in specials {
                    let p_hit = surv * ch;
                    surv *= 1.0 - ch;
                    pass1.push((iid, p_hit, qty));
                }
                let p_any1 = 1.0 - surv;
                let second_pass_mult = 1.0 + p_any1 * second_special;
                for (iid, p_hit, qty) in pass1 {
                    let rate = actions_hr * p_hit * second_pass_mult * qty * (1.0 + doubling);
                    if rate > 0.0 {
                        *items_per_hr.entry(iid).or_insert(0.0) += rate;
                    }
                }
            }
        }
        SkillActionTarget::Hunting { animal_id } => {
            if actions_hr > 0.0
                && let Some(animal) = catalog.hunting_animals.get(animal_id)
            {
                let mut ctx = analytical_base_ctx(profile, "MelvorBase:Hunting")
                    .with_hunting_animal(&animal.id)
                    .with_location(&animal.location);
                ctx.hunting_tool_id = animal.tool.clone();
                ctx.hunting_trap_type = animal.trap_type.clone();
                ctx.hunting_bait_active = animal.preferred_bait.as_deref().is_some_and(|pref| {
                    loadout
                        .bait
                        .as_ref()
                        .is_some_and(|b| b.enabled && b.item_id == pref)
                });
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                let flat_prod =
                    stats.component_value("MelvorBase:HuntingAction", "FlatProductQuantity");
                let pct_prod =
                    stats.component_value("MelvorBase:HuntingAction", "PercentProductQuantity");
                let track_succ = combine_group_c(
                    animal.base_track_success_chance,
                    stats.component_value("MelvorBase:HuntingAction", "FlatTrackingSuccessChance"),
                    stats.component_value(
                        "MelvorBase:HuntingAction",
                        "IncreasedTrackingSuccessChance",
                    ),
                )
                .clamp(0.0, 1.0);
                let rare_chance = combine_group_c(
                    animal.base_rare_species_chance,
                    stats.component_value("MelvorBase:HuntingAction", "FlatRareSpeciesChance"),
                    stats.component_value("MelvorBase:HuntingAction", "IncreasedRareSpeciesChance"),
                )
                .clamp(0.0, 1.0);
                let doubling = stats
                    .component_value("MelvorBase:HuntingAction", "DoublingChance")
                    .clamp(0.0, 1.0);

                let eligible_species: Vec<&mi2_data::WeightedSpeciesRef> = animal
                    .rare_species
                    .iter()
                    .filter(|r| {
                        catalog
                            .hunting_animal_species
                            .get(&r.species_id)
                            .is_some_and(|sp| {
                                sp.requirements.is_empty()
                                    || evaluate_requirements(&sp.requirements, profile, catalog)
                                        .is_unlocked()
                            })
                    })
                    .collect();
                let total_sp_w: f64 = eligible_species.iter().map(|r| r.weight.max(0.0)).sum();
                let p_any_rare = if total_sp_w > 0.0 { rare_chance } else { 0.0 };

                let eff_journal_lvl = profile
                    .hunting_journal
                    .get(&animal.id)
                    .map_or(1, |j| j.journal_level.max(1));
                let lvl_bonus = f64::from(eff_journal_lvl) / 100.0;

                for p in &animal.products {
                    let base_q = combine_group_a(p.quantity as f64, flat_prod, pct_prod)
                        .trunc()
                        .max(1.0) as u64;
                    let eq = hunting_expected_primary_qty(base_q, lvl_bonus, doubling, p_any_rare);
                    let rate = actions_hr * p.chance.clamp(0.0, 1.0) * eq;
                    if rate > 0.0 {
                        *items_per_hr.entry(p.item_id.clone()).or_insert(0.0) += rate;
                    }
                }

                if p_any_rare > 0.0 && total_sp_w > 0.0 {
                    for sp_ref in &eligible_species {
                        let sp_prob = p_any_rare * (sp_ref.weight.max(0.0) / total_sp_w);
                        if let Some(species) =
                            catalog.hunting_animal_species.get(&sp_ref.species_id)
                        {
                            for extra in &species.extra_products {
                                let rate = actions_hr
                                    * sp_prob
                                    * extra.chance.clamp(0.0, 1.0)
                                    * (extra.quantity.max(1) as f64)
                                    * (1.0 + doubling);
                                if rate > 0.0 {
                                    *items_per_hr.entry(extra.item_id.clone()).or_insert(0.0) +=
                                        rate;
                                }
                            }
                        }
                    }
                }

                if !animal.surveying_products.is_empty() {
                    let p_none_one_survey: f64 = animal
                        .surveying_products
                        .iter()
                        .map(|sp| 1.0 - sp.chance.clamp(0.0, 1.0))
                        .product();
                    let r = (1.0 - track_succ) * p_none_one_survey;
                    let expected_allowed_surveys = 1.0 + r + r * r;
                    for sp in &animal.surveying_products {
                        let qty = combine_group_a(sp.quantity as f64, flat_prod, pct_prod)
                            .trunc()
                            .max(1.0);
                        let rate = actions_hr
                            * expected_allowed_surveys
                            * sp.chance.clamp(0.0, 1.0)
                            * qty
                            * (1.0 + doubling);
                        if rate > 0.0 {
                            *items_per_hr.entry(sp.item_id.clone()).or_insert(0.0) += rate;
                        }
                    }
                }
            }
        }
        SkillActionTarget::Firemaking { recipe_id } => {
            if let Some(recipe) = catalog.firemaking_recipes.get(recipe_id) {
                let mut ctx =
                    analytical_base_ctx(profile, "MelvorBase:Firemaking").with_recipe(&recipe.id);
                if let Some(cat) = &recipe.category {
                    ctx = ctx.with_category(cat);
                }
                ctx.subcategory_id = recipe.subcategory.clone();
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                let flat_int = stats.component_value("MelvorBase:FiremakingAction", "FlatInterval");
                let pct_int =
                    stats.component_value("MelvorBase:FiremakingAction", "PercentInterval");
                let interval_ms = combine_group_a(recipe.base_interval, flat_int, pct_int)
                    .floor()
                    .max(TICK_INTERVAL_MS);
                let wait_time_ms = ticks_to_ms(ms_to_ticks(interval_ms));
                let doubling = stats
                    .component_value("MelvorBase:FiremakingAction", "DoublingChance")
                    .clamp(0.0, 1.0);

                for prod in &recipe.products {
                    let item_stats = aggregate_stats(
                        catalog,
                        profile,
                        loadout,
                        &ctx.clone().with_item(&prod.item_id),
                    );
                    let flat_c = item_stats
                        .component_value("MelvorBase:FiremakingAction", "FlatProductChance");
                    let inc_c = item_stats
                        .component_value("MelvorBase:FiremakingAction", "IncreasedProductChance");
                    let flat_q = item_stats
                        .component_value("MelvorBase:FiremakingAction", "FlatProductQuantity");
                    let chance = combine_group_c(prod.chance, flat_c, inc_c).clamp(0.0, 1.0);
                    let qty = (prod.quantity + flat_q.trunc() as i64).max(1) as f64;
                    if chance > 0.0 {
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) +=
                            actions_hr * chance * qty * (1.0 + doubling);
                    }
                }

                for ev in catalog.firemaking_events.values() {
                    if ev.category.is_some() && ev.category != recipe.category {
                        continue;
                    }
                    if !ev.requirements.is_empty()
                        && !evaluate_requirements(&ev.requirements, profile, catalog).is_unlocked()
                    {
                        continue;
                    }
                    if let Some(reward) = &ev.reward {
                        let qty = ((reward.quantity as f64) * (wait_time_ms / 1000.0))
                            .trunc()
                            .max(1.0);
                        let rate = actions_hr * ev.chance.clamp(0.0, 1.0) * qty;
                        if rate > 0.0 {
                            *items_per_hr.entry(reward.item_id.clone()).or_insert(0.0) += rate;
                        }
                    }
                }
            }
        }
        SkillActionTarget::Artisan {
            skill_id,
            recipe_id,
            ..
        } => {
            if let Some(recipe) = catalog.artisan_recipes.get(recipe_id) {
                let mut ctx = analytical_base_ctx(profile, skill_id).with_recipe(&recipe.id);
                if let Some(cat) = &recipe.category {
                    ctx = ctx.with_category(cat);
                }
                ctx.subcategory_id = recipe.subcategory.clone();
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                let doubling = stats
                    .component_value("MelvorBase:ArtisanAction", "DoublingChance")
                    .clamp(0.0, 1.0);
                let skip_step = stats
                    .component_value("MelvorBase:ArtisanAction", "SkipStepChance")
                    .clamp(0.0, 1.0);

                for prod in &recipe.products {
                    let item_stats = aggregate_stats(
                        catalog,
                        profile,
                        loadout,
                        &ctx.clone().with_item(&prod.item_id),
                    );
                    let flat_q = item_stats
                        .component_value("MelvorBase:ArtisanAction", "FlatProductQuantity");
                    let pct_q = item_stats
                        .component_value("MelvorBase:ArtisanAction", "PercentProductQuantity");
                    let qty = combine_group_a(prod.quantity as f64, flat_q, pct_q)
                        .trunc()
                        .max(1.0);
                    let rate = actions_hr * prod.chance.clamp(0.0, 1.0) * qty * (1.0 + doubling);
                    if rate > 0.0 {
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) += rate;
                    }
                }

                instant_or_skip_per_hr = if recipe.steps > 1 {
                    (steps_hr - actions_hr).max(0.0) * skip_step
                } else {
                    0.0
                };
            }
        }
        SkillActionTarget::Cooking { recipe_id } => {
            if let Some(recipe) = catalog.cooking_recipes.get(recipe_id) {
                let mut ctx =
                    analytical_base_ctx(profile, "MelvorBase:Cooking").with_recipe(&recipe.id);
                if let Some(cat) = &recipe.category {
                    ctx = ctx.with_category(cat);
                }
                ctx.subcategory_id = recipe.subcategory.clone();
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                let doubling = stats
                    .component_value("MelvorBase:CookingAction", "DoublingChance")
                    .clamp(0.0, 1.0);
                for prod in &recipe.products {
                    let item_stats = aggregate_stats(
                        catalog,
                        profile,
                        loadout,
                        &ctx.clone().with_item(&prod.item_id),
                    );
                    let flat_q = item_stats
                        .component_value("MelvorBase:CookingAction", "FlatProductQuantity");
                    let pct_q = item_stats
                        .component_value("MelvorBase:CookingAction", "PercentProductQuantity");
                    let qty = combine_group_a(prod.quantity as f64, flat_q, pct_q)
                        .trunc()
                        .max(1.0);
                    let rate = actions_hr * prod.chance.clamp(0.0, 1.0) * qty * (1.0 + doubling);
                    if rate > 0.0 {
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) += rate;
                    }
                }
            }
        }
        SkillActionTarget::Herblore { recipe_id } => {
            if let Some(recipe) = catalog.herblore_recipes.get(recipe_id) {
                let mut ctx =
                    analytical_base_ctx(profile, "MelvorBase:Herblore").with_recipe(&recipe.id);
                if let Some(cat) = &recipe.category {
                    ctx = ctx.with_category(cat);
                }
                ctx.subcategory_id = recipe.subcategory.clone();
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                let flat_q =
                    stats.component_value("MelvorBase:HerbloreAction", "FlatProductQuantity");
                let pct_q =
                    stats.component_value("MelvorBase:HerbloreAction", "PercentProductQuantity");
                let doubling = stats
                    .component_value("MelvorBase:HerbloreAction", "DoublingChance")
                    .clamp(0.0, 1.0);
                for prod in &recipe.products {
                    let qty = combine_group_a(prod.quantity as f64, flat_q, pct_q)
                        .trunc()
                        .max(1.0);
                    let rate = actions_hr * prod.chance.clamp(0.0, 1.0) * qty * (1.0 + doubling);
                    if rate > 0.0 {
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) += rate;
                    }
                }
            }
        }
        SkillActionTarget::Astrology { constellation_id } => {
            if let Some(constellation) = catalog.astrology_constellations.get(constellation_id) {
                let mut ctx = analytical_base_ctx(profile, "MelvorBase:Astrology")
                    .with_recipe(&constellation.id);
                ctx.astrology_constellation_id = Some(constellation.id.clone());

                let mut all_event_ids: Vec<String> = Vec::new();
                for ev_id in catalog
                    .astrology_global_events
                    .iter()
                    .chain(constellation.events.iter())
                {
                    if !all_event_ids.contains(ev_id) {
                        all_event_ids.push(ev_id.clone());
                    }
                }

                let mut event_chances: Vec<(String, f64)> = Vec::with_capacity(all_event_ids.len());
                let mut event_doubling: HashMap<String, f64> = HashMap::new();
                for ev_id in &all_event_ids {
                    let base_chance = catalog
                        .astrology_observation_events
                        .get(ev_id)
                        .map(|e| e.chance)
                        .or_else(|| catalog.astrology_table_events.get(ev_id).map(|e| e.chance))
                        .or_else(|| catalog.astrology_item_events.get(ev_id).map(|e| e.chance))
                        .or_else(|| {
                            catalog
                                .astrology_bonuses_events
                                .get(ev_id)
                                .map(|e| e.chance)
                        });
                    let Some(base_c) = base_chance else {
                        continue;
                    };
                    let mut ev_ctx = ctx.clone();
                    ev_ctx.astrology_event_id = Some(ev_id.clone());
                    let ev_stats = aggregate_stats(catalog, profile, loadout, &ev_ctx);
                    let flat_c =
                        ev_stats.component_value("MelvorBase:AstrologyAction", "FlatEventChance");
                    let pct_c = ev_stats
                        .component_value("MelvorBase:AstrologyAction", "PercentEventChance");
                    let chance = combine_group_b(base_c, flat_c, pct_c).clamp(0.0, 1.0);
                    let dbl = ev_stats
                        .component_value("MelvorBase:AstrologyAction", "ItemDoublingChance")
                        .clamp(0.0, 1.0);
                    event_doubling.insert(ev_id.clone(), dbl);
                    event_chances.push((ev_id.clone(), chance));
                }

                for (ev_id, chance) in event_chances {
                    accumulate_astrology_event_analytical(
                        catalog,
                        profile,
                        &event_doubling,
                        &ev_id,
                        actions_hr * chance,
                        &mut astrology_events_per_hr,
                        &mut items_per_hr,
                        0,
                    );
                }
            }
        }
        SkillActionTarget::Agility { course_id, path_id } => {
            if let (Some(course), Some(path)) = (
                catalog.agility_courses.get(course_id),
                catalog.agility_course_paths.get(path_id),
            ) {
                let mut ctx = analytical_base_ctx(profile, "MelvorBase:Agility")
                    .with_recipe(&course.id)
                    .with_location(&course.location);
                ctx.agility_path_id = Some(path.id.clone());
                let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                let pct_reward_qty =
                    stats.component_value("MelvorBase:Agility", "PercentCompletionRewardQuantity");
                let doubling = stats
                    .component_value("MelvorBase:Agility", "DoublingChance")
                    .clamp(0.0, 1.0);

                if let Some(cr) = &course.completion_rewards {
                    for iq in &cr.items {
                        let qty = ((iq.quantity as f64) * (1.0 + pct_reward_qty))
                            .trunc()
                            .max(1.0);
                        *items_per_hr.entry(iq.item_id.clone()).or_insert(0.0) += actions_hr * qty;
                    }
                }

                let n_obs = path.obstacles.len();
                if n_obs > 0 && !path.random_obstacle_products.is_empty() {
                    let obs_weight = 1.0 / (n_obs as f64);
                    for oid in &path.obstacles {
                        let Some(obs) = catalog.agility_obstacles.get(oid) else {
                            continue;
                        };
                        let mut obs_ctx = ctx.clone().with_agility_obstacle(&obs.id);
                        obs_ctx.agility_technique_id = obs.technique.clone();
                        let obs_stats = aggregate_stats(catalog, profile, loadout, &obs_ctx);
                        let inc_rew_c = obs_stats
                            .component_value("MelvorBase:Agility", "IncreasedObstacleRewardChance");
                        let flat_rew_c = obs_stats
                            .component_value("MelvorBase:Agility", "FlatObstacleRewardChance");
                        let pct_rew_q = obs_stats
                            .component_value("MelvorBase:Agility", "PercentObstacleRewardQuantity");
                        let flat_rew_q = obs_stats
                            .component_value("MelvorBase:Agility", "FlatObstacleRewardQuantity");
                        let mut rewards: Vec<(String, f64, f64)> = path
                            .random_obstacle_products
                            .iter()
                            .map(|r| {
                                (
                                    r.item_id.clone(),
                                    combine_group_a(r.chance, flat_rew_c, inc_rew_c)
                                        .clamp(0.0, 1.0),
                                    combine_group_a(r.quantity as f64, flat_rew_q, pct_rew_q)
                                        .trunc()
                                        .max(1.0),
                                )
                            })
                            .collect();
                        rewards.sort_by(|a, b| a.1.total_cmp(&b.1));
                        let mut prev_acc = 0.0_f64;
                        let mut last_picked: Option<(String, f64)> = None;
                        for (iid, ch, qty) in rewards {
                            let acc = (prev_acc + ch).min(1.0);
                            if acc > prev_acc {
                                last_picked = Some((iid, qty));
                            }
                            prev_acc = acc;
                        }
                        if let Some((last_id, last_qty)) = last_picked {
                            let total_p = prev_acc.clamp(0.0, 1.0);
                            *items_per_hr.entry(last_id).or_insert(0.0) +=
                                actions_hr * obs_weight * total_p * last_qty * (1.0 + doubling);
                        }
                    }
                }

                if actions_hr > 0.0 && !course.timed_completion_rewards.is_empty() {
                    let avg_lap_ms = 3_600_000.0 / (actions_hr / time_scale.max(1e-9)).max(1e-9);
                    let mut tiers = course.timed_completion_rewards.clone();
                    tiers.sort_by(|a, b| a.time_in_ms.total_cmp(&b.time_in_ms));
                    for tier in &tiers {
                        if avg_lap_ms <= tier.time_in_ms {
                            for item in &tier.items {
                                let rate = actions_hr
                                    * tier.chance.clamp(0.0, 1.0)
                                    * (item.quantity.max(1) as f64);
                                if rate > 0.0 {
                                    *items_per_hr.entry(item.item_id.clone()).or_insert(0.0) +=
                                        rate;
                                }
                            }
                            break;
                        }
                    }
                }
            }
        }
    }

    for (iid, &q) in res
        .items_produced
        .iter()
        .chain(res.byproducts_produced.iter())
    {
        if q > 0 && !items_per_hr.contains_key(iid) {
            items_per_hr.insert(iid.clone(), (q as f64 / h) * time_scale);
        }
    }

    (
        items_per_hr,
        astrology_events_per_hr,
        instant_or_skip_per_hr,
        woodcutting_damage_per_hr,
    )
}

/// Computes exact 1:1 analytical expected `items_per_hr` for a Combat enemy in an area,
/// matching `combat/tick.rs::roll_drop_pool` (including `ItemDoublingChance` &
/// `BuriableDoublingChance`).
pub(crate) fn compute_analytical_combat_drops(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: &str,
    kph: f64,
) -> HashMap<String, f64> {
    let mut items_per_hr: HashMap<String, f64> = HashMap::new();
    if kph <= 0.0 || catalog.dungeons.contains_key(area_id) {
        return items_per_hr;
    }
    let Some(enemy) = catalog.enemies.get(enemy_id) else {
        return items_per_hr;
    };
    let mut ctx = analytical_base_ctx(profile, "MelvorBase:Combat").with_combat_area(area_id);
    ctx.enemy_id = Some(enemy.id.clone());
    let stats = aggregate_stats(catalog, profile, loadout, &ctx);
    let item_double = stats
        .component_value("MelvorBase:CombatLoot", "ItemDoublingChance")
        .clamp(0.0, 1.0);
    let buriable_double = stats
        .component_value("MelvorBase:CombatLoot", "BuriableDoublingChance")
        .clamp(0.0, 1.0);

    let mult_for = |iid: &str| -> f64 {
        let buriable = catalog
            .items
            .get(iid)
            .is_some_and(|i| i.capabilities.bury.is_some());
        (1.0 + item_double) * if buriable { 1.0 + buriable_double } else { 1.0 }
    };

    for fi in &enemy.drops.fixed_items {
        let avg_q = 0.5 * ((fi.min_quantity.max(0) + fi.max_quantity.max(0)) as f64);
        let rate = kph * avg_q * mult_for(&fi.item_id);
        if rate > 0.0 {
            *items_per_hr.entry(fi.item_id.clone()).or_insert(0.0) += rate;
        }
    }
    for table in &enemy.drops.item_tables {
        let tc = table.chance.clamp(0.0, 1.0);
        if table.table.is_empty() || tc <= 0.0 {
            continue;
        }
        let total_w: f64 = table.table.iter().map(|r| r.weight.max(0.0)).sum();
        if total_w <= 0.0 {
            continue;
        }
        for row in &table.table {
            let w = row.weight.max(0.0);
            if w <= 0.0 {
                continue;
            }
            let avg_q = 0.5 * ((row.min_quantity.max(0) + row.max_quantity.max(0)) as f64);
            let rate = kph * tc * (w / total_w) * avg_q * mult_for(&row.item_id);
            if rate > 0.0 {
                *items_per_hr.entry(row.item_id.clone()).or_insert(0.0) += rate;
            }
        }
    }
    items_per_hr
}

fn format_bonus_rewards(catalog: &GameCatalog, bonus: &MasteryGuildBonus) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(desc) = bonus.custom_description.as_deref()
        && !desc.trim().is_empty()
    {
        out.push(desc.trim().to_string());
    }
    if let Some(mods) = &bonus.rewards.bonuses {
        for m in &mods.component {
            let sign = if m.value >= 0.0 { "+" } else { "" };
            let sname = m.stat.name.as_str();
            let pct_or_flat = if sname.starts_with("Percent")
                || sname.contains("Chance")
                || sname.contains("Preservation")
                || sname.contains("Doubling")
                || sname.contains("Multiplier")
            {
                format!("{sign}{:.1}%", m.value * 100.0)
            } else {
                format!("{sign}{:.0}", m.value)
            };
            let clean_stat = sname
                .trim_start_matches("Percent")
                .trim_start_matches("Flat");
            out.push(format!("{pct_or_flat} {clean_stat}"));
        }
        for g in &mods.global {
            let sign = if g.value >= 0.0 { "+" } else { "" };
            out.push(format!(
                "{sign}{:.1}% {}",
                g.value * 100.0,
                short_id(&g.stat_group)
            ));
        }
    }
    for it in &bonus.rewards.items {
        let name = catalog.items.get(&it.item_id).map_or_else(
            || short_id(&it.item_id).to_string(),
            |i| i.display_name.clone(),
        );
        out.push(format!("{}× {name}", it.quantity));
    }
    for cur in &bonus.rewards.currencies {
        let name = catalog.currencies.get(&cur.currency_id).map_or_else(
            || short_id(&cur.currency_id).to_string(),
            |c| c.display_name.clone(),
        );
        out.push(format!("{} {name}", cur.quantity));
    }
    if out.is_empty() {
        out.push(bonus.display_name.clone());
    }
    out
}

fn goal_max_progress(goal: &serde_json::Value) -> Option<f64> {
    goal.get("Data")
        .and_then(|d| d.get("MaxProgress"))
        .and_then(serde_json::Value::as_f64)
}

fn goal_type(goal: &serde_json::Value) -> &str {
    goal.get("Type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
}

fn goal_str<'a>(goal: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    goal.get("Data")
        .and_then(|d| d.get(key))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
}

fn goal_f64(goal: &serde_json::Value, key: &str) -> Option<f64> {
    goal.get("Data")
        .and_then(|d| d.get(key))
        .and_then(serde_json::Value::as_f64)
}

fn goal_bool(goal: &serde_json::Value, key: &str) -> bool {
    goal.get("Data")
        .and_then(|d| d.get(key))
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn category_name(catalog: &GameCatalog, id: &str) -> String {
    if let Some(c) = catalog.recipe_categories.get(id) {
        return c.display_name.clone();
    }
    if let Some(c) = catalog.woodcutting_recipe_categories.get(id) {
        return c.display_name.clone();
    }
    if let Some(c) = catalog.mining_recipe_categories.get(id) {
        return c.display_name.clone();
    }
    short_id(id).to_string()
}

fn subcategory_name(catalog: &GameCatalog, id: &str) -> String {
    if let Some(s) = catalog.recipe_subcategories.get(id) {
        return s.display_name.clone();
    }
    short_id(id).to_string()
}

fn format_cat_subcat(
    catalog: &GameCatalog,
    cat: Option<&str>,
    sub: Option<&str>,
) -> Option<String> {
    match (cat, sub) {
        (Some(c), Some(s)) => Some(format!(
            "{} · {}",
            category_name(catalog, c),
            subcategory_name(catalog, s)
        )),
        (Some(c), None) => Some(category_name(catalog, c)),
        (None, Some(s)) => Some(subcategory_name(catalog, s)),
        (None, None) => None,
    }
}

fn item_name(catalog: &GameCatalog, id: &str) -> String {
    catalog
        .items
        .get(id)
        .map_or_else(|| short_id(id).to_string(), |i| i.display_name.clone())
}

fn recipe_or_entity_name(catalog: &GameCatalog, id: &str) -> String {
    if let Some(r) = catalog.woodcutting_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.mining_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.fishing_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.artisan_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.cooking_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.herblore_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(r) = catalog.firemaking_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(a) = catalog.hunting_animals.get(id) {
        return a.display_name.clone();
    }
    if let Some(e) = catalog.enemies.get(id) {
        return e.display_name.clone();
    }
    if let Some(c) = catalog.agility_courses.get(id) {
        return c.display_name.clone();
    }
    if let Some(r) = catalog.farming_recipes.get(id) {
        return r.display_name.clone();
    }
    if let Some(a) = catalog.ranching_animals.get(id) {
        return a.display_name.clone();
    }
    if let Some(c) = catalog.astrology_constellations.get(id) {
        return c.display_name.clone();
    }
    if let Some(m) = catalog.slayer_masters.get(id) {
        return m.display_name.clone();
    }
    if let Some(i) = catalog.items.get(id) {
        return i.display_name.clone();
    }
    short_id(id).to_string()
}

/// Evaluates a `ConditionGoal` directly against `profile` to obtain `(current, target, completed, title)`.
fn evaluate_condition_goal_progress(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    raw_cond: &serde_json::Value,
) -> (f64, f64, bool, String) {
    let ctype = raw_cond
        .get("Type")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let data = raw_cond.get("Data");
    let d_str = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(serde_json::Value::as_str)
    };
    let d_f64 = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(serde_json::Value::as_f64)
    };

    // Exact requirement evaluation for `completed`
    let lookup = catalog.acquisition_index.lookup();
    let req_met = serde_json::from_value::<RawTypedData>(raw_cond.clone())
        .ok()
        .is_some_and(|typed| {
            let mut scratch = Vec::new();
            let reqs = parse_requirements(&[typed], "MasteryRush.ConditionGoal", &mut scratch);
            evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked()
        });

    match ctype {
        "MelvorBase:ItemStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let item = d_str("Item").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .item_statistics
                .get(stat)
                .and_then(|m| m.get(item))
                .copied()
                .unwrap_or(0.0);
            let title = format!("Obtain {} {}", target as u64, item_name(catalog, item));
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:Level" => {
            let skill_id = data
                .and_then(|d| d.get("Component"))
                .and_then(|c| c.get("Entity"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let target_lvl = d_f64("Level").unwrap_or(1.0).max(1.0) as u32;
            let cur_lvl = profile.skill_level(skill_id);
            let sname = catalog.skills.get(skill_id).map_or_else(
                || short_id(skill_id).to_string(),
                |s| s.display_name.clone(),
            );
            let title = format!("Reach {sname} Level {target_lvl}");
            (
                (cur_lvl as f64).min(target_lvl as f64),
                target_lvl as f64,
                req_met || cur_lvl >= target_lvl,
                title,
            )
        }
        "MelvorBase:AgilityCourseStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let course = d_str("Course").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .agility_course_statistics
                .get(stat)
                .and_then(|m| m.get(course))
                .copied()
                .unwrap_or(0.0);
            let title = format!(
                "Complete {} laps of {}",
                target as u64,
                recipe_or_entity_name(catalog, course)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:AgilityTechniqueLevel" => {
            let tech = d_str("Technique").unwrap_or("");
            let target = d_f64("Level").unwrap_or(1.0).max(1.0);
            let cur = profile
                .agility_techniques
                .get(tech)
                .map_or(1.0, |p| p.level as f64);
            let tname = catalog
                .agility_techniques
                .get(tech)
                .map_or_else(|| short_id(tech).to_string(), |t| t.display_name.clone());
            let title = format!("Reach {tname} Technique Lv {}", target as u32);
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:SlayerMasterStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let master = d_str("Master").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .slayer_master_statistics
                .get(stat)
                .and_then(|m| m.get(master))
                .copied()
                .unwrap_or(0.0);
            let title = format!(
                "Complete {} {} Slayer tasks",
                target as u64,
                recipe_or_entity_name(catalog, master)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:RanchingAnimalStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let animal = d_str("Animal").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .ranching_animal_statistics
                .get(stat)
                .and_then(|m| m.get(animal))
                .copied()
                .unwrap_or(0.0);
            let title = format!(
                "{} ({} {})",
                short_id(stat),
                target as u64,
                recipe_or_entity_name(catalog, animal)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:AstrologyEventStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let ev = d_str("Event").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile
                .astrology_event_statistics
                .get(stat)
                .and_then(|m| m.get(ev))
                .copied()
                .unwrap_or(0.0);
            let title = format!("Observe {} ({}×)", short_id(ev), target as u64);
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:AstrologyMinorNodeUnlockCount" => {
            let cid = d_str("Constellation").unwrap_or("");
            let target = d_f64("Count").unwrap_or(1.0).max(1.0);
            let cur = profile
                .astrology_constellations
                .get(cid)
                .map_or(0.0, |c| c.unlocked_minor_nodes.len() as f64);
            let title = format!(
                "Unlock {} minor nodes in {}",
                target as u64,
                recipe_or_entity_name(catalog, cid)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:AstrologyMajorNodeUnlockCount" => {
            let cid = d_str("Constellation").unwrap_or("");
            let target = d_f64("Count").unwrap_or(1.0).max(1.0);
            let cur = profile
                .astrology_constellations
                .get(cid)
                .map_or(0.0, |c| c.unlocked_major_nodes.len() as f64);
            let title = format!(
                "Unlock {} major nodes in {}",
                target as u64,
                recipe_or_entity_name(catalog, cid)
            );
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:PetUnlocked" => {
            let pet = d_str("Pet").unwrap_or("");
            let pname = catalog
                .pets
                .get(pet)
                .map_or_else(|| short_id(pet).to_string(), |p| p.display_name.clone());
            let title = format!("Unlock Pet: {pname}");
            (if req_met { 1.0 } else { 0.0 }, 1.0, req_met, title)
        }
        "MelvorBase:ValueStatistic" => {
            let stat = d_str("Statistic").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let cur = profile.simple_statistics.get(stat).copied().unwrap_or(0.0);
            let title = format!("{}: {}", short_id(stat), target as u64);
            (cur.min(target), target, req_met || cur >= target, title)
        }
        _ => {
            let target = d_f64("Count")
                .or_else(|| d_f64("Value"))
                .unwrap_or(1.0)
                .max(1.0);
            let title = format!("{} ({})", short_id(ctype), target as u64);
            (if req_met { target } else { 0.0 }, target, req_met, title)
        }
    }
}

fn describe_active_goal(catalog: &GameCatalog, goal: &serde_json::Value) -> String {
    let gt = goal_type(goal);
    let max_p = goal_max_progress(goal).unwrap_or(1.0).round() as u64;
    match gt {
        "MelvorBase:WoodcuttingCutTree" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any tree".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Cut {max_p} {r}")
        }
        "MelvorBase:WoodcuttingDamageTree" => format!("Deal {max_p} Woodcutting tree damage"),
        "MelvorBase:WoodcuttingInstantCut" => format!("Trigger {max_p} Instant Tree Cuts"),
        "MelvorBase:MiningMineRock" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any rock".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Mine {max_p} {r}")
        }
        "MelvorBase:MiningEarlyBreak" => format!("Trigger {max_p} Early Rock Breaks"),
        "MelvorBase:FishingFishRecipe" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any fishing spot".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Fish {max_p}× at {r}")
        }
        "MelvorBase:FiremakingBurnRecipe" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any logs".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Burn {max_p} {r}")
        }
        "MelvorBase:CookRecipe" => {
            let r = goal_str(goal, "Recipe")
                .map(|id| recipe_or_entity_name(catalog, id))
                .or_else(|| {
                    format_cat_subcat(
                        catalog,
                        goal_str(goal, "Category"),
                        goal_str(goal, "Subcategory"),
                    )
                })
                .unwrap_or_else(|| "any food".to_string());
            format!("Cook {max_p} {r}")
        }
        "MelvorBase:ArtisanCreateRecipe" => {
            let r = goal_str(goal, "Recipe")
                .map(|id| recipe_or_entity_name(catalog, id))
                .or_else(|| {
                    format_cat_subcat(
                        catalog,
                        goal_str(goal, "Category"),
                        goal_str(goal, "Subcategory"),
                    )
                })
                .unwrap_or_else(|| "any recipe".to_string());
            format!("Craft {max_p} {r}")
        }
        "MelvorBase:ArtisanCompleteStep" => {
            let r = goal_str(goal, "Recipe")
                .map(|id| recipe_or_entity_name(catalog, id))
                .or_else(|| {
                    format_cat_subcat(
                        catalog,
                        goal_str(goal, "Category"),
                        goal_str(goal, "Subcategory"),
                    )
                })
                .unwrap_or_else(|| "crafting".to_string());
            format!("Complete {max_p} steps ({r})")
        }
        "MelvorBase:ArtisanCreateRecipeGoalCategory" => {
            let gc = goal_str(goal, "GoalCategory").map_or("recipes", short_id);
            format!("Craft {max_p} {gc}")
        }
        "MelvorBase:ArtisanSkipStep" => format!("Skip {max_p} crafting steps"),
        "MelvorBase:ArtisanPreserveItem"
        | "MelvorBase:PreserveHerbloreItem"
        | "MelvorBase:PreserveCookingItem" => {
            let it = goal_str(goal, "Item")
                .map_or_else(|| "any ingredient".to_string(), |id| item_name(catalog, id));
            format!("Preserve {max_p} {it}")
        }
        "MelvorBase:HerbloreBrewPotionGroup" => {
            let grp = goal_str(goal, "PotionGroup").map_or_else(
                || "potions".to_string(),
                |id| {
                    catalog
                        .herblore_potion_groups
                        .get(id)
                        .map_or_else(|| short_id(id).to_string(), |g| g.display_name.clone())
                },
            );
            let pot = goal_str(goal, "Potency")
                .map(|id| {
                    catalog
                        .herblore_potion_potencies
                        .get(id)
                        .map_or_else(|| short_id(id).to_string(), |p| p.display_name.clone())
                })
                .unwrap_or_default();
            if pot.is_empty() {
                format!("Brew {max_p} {grp}")
            } else {
                format!("Brew {max_p} {grp} ({pot})")
            }
        }
        "MelvorBase:HerbloreBrewPotionCategory" => {
            let cat = goal_str(goal, "Category")
                .map_or_else(|| "potions".to_string(), |id| category_name(catalog, id));
            let pot = goal_str(goal, "Potency")
                .map(|id| {
                    catalog
                        .herblore_potion_potencies
                        .get(id)
                        .map_or_else(|| short_id(id).to_string(), |p| p.display_name.clone())
                })
                .unwrap_or_default();
            if pot.is_empty() {
                format!("Brew {max_p} {cat}")
            } else {
                format!("Brew {max_p} {cat} ({pot})")
            }
        }
        "MelvorBase:HuntingTrapAnimal" => {
            let a = goal_str(goal, "Animal").map_or_else(
                || "any animal".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Trap {max_p} {a}")
        }
        "MelvorBase:HuntingTrapAnimalLocation" => {
            let loc = goal_str(goal, "Location").map_or("any location", short_id);
            format!("Trap {max_p} animals in {loc}")
        }
        "MelvorBase:ThievingPickpocketTargetType" => {
            let loc = goal_str(goal, "Location")
                .map(short_id)
                .unwrap_or("any location");
            let tt = goal_str(goal, "TargetType")
                .map(short_id)
                .unwrap_or("targets");
            format!("Pickpocket {max_p} {tt} ({loc})")
        }
        "MelvorBase:FarmingHarvestRecipe" => {
            let r = goal_str(goal, "Recipe").map_or_else(
                || "any crop".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            format!("Harvest {max_p} {r}")
        }
        "MelvorBase:RanchingPetAnimal" => format!("Pet {max_p} Ranching animals"),
        "MelvorBase:ActionGainItemValue" => format!("Gain {max_p} GP worth of items"),
        "MelvorBase:CombatKillEnemy" => {
            let e = goal_str(goal, "Enemy")
                .map(|id| recipe_or_entity_name(catalog, id))
                .unwrap_or_else(|| {
                    if let Some(min_lv) = extract_min_enemy_combat_level(goal) {
                        format!("Lv {min_lv}+ enemies")
                    } else {
                        "enemies".to_string()
                    }
                });
            format!("Kill {max_p} {e}")
        }
        "MelvorBase:CombatDamageEnemy" => format!("Deal {max_p} Combat damage"),
        "MelvorBase:CombatEvadeAttacks" => format!("Evade {max_p} enemy attacks"),
        "MelvorBase:CombatSingleHitDamage" => {
            let min_d = goal_f64(goal, "MinDamage").unwrap_or(0.0).round() as u64;
            format!("Land {max_p} hits of {min_d}+ damage")
        }
        "MelvorBase:CombatKillEnemyTime" => {
            let e = goal_str(goal, "Enemy").map_or_else(
                || "boss".to_string(),
                |id| recipe_or_entity_name(catalog, id),
            );
            let sec = goal_f64(goal, "TimeMS").unwrap_or(0.0) / 1000.0;
            format!("Kill {e} in under {sec:.0}s")
        }
        "MelvorBase:SpendPrayerCurrency" => format!("Spend {max_p} Prayer Points"),
        "MelvorBase:CombatHealFromAutoEat" => format!("Heal {max_p} HP via Auto-Eat"),
        "MelvorBase:CombatStealHitpoints" => format!("Heal {max_p} HP via Lifesteal"),
        "MelvorBase:CombatDamageDealtByEffect" => format!("Deal {max_p} status-effect damage"),
        "MelvorBase:CombatApplyEffect" => format!("Apply {max_p} combat status effects"),
        "MelvorBase:CombatDamageNegatedByWard" => format!("Block {max_p} damage with Ward"),
        _ => format!("{} ({max_p})", short_id(gt)),
    }
}

fn extract_min_enemy_combat_level(goal: &serde_json::Value) -> Option<u32> {
    let conds = goal.get("Data")?.get("Conditions")?.as_array()?;
    for c in conds {
        if c.get("Type").and_then(serde_json::Value::as_str)
            == Some("MelvorBase:EnemyCombatLevelCondition")
            && let Some(lv) = c
                .get("Data")
                .and_then(|d| d.get("MinCombatLevel"))
                .and_then(serde_json::Value::as_u64)
        {
            return Some(lv as u32);
        }
    }
    None
}

fn estimate_enemy_combat_level(e: &mi2_data::Enemy) -> u32 {
    let atk = e.levels.get("MelvorBase:Attack").copied().unwrap_or(1) as f64;
    let str_l = e.levels.get("MelvorBase:Strength").copied().unwrap_or(1) as f64;
    let def = e.levels.get("MelvorBase:Defence").copied().unwrap_or(1) as f64;
    let hp = e.levels.get("MelvorBase:Hitpoints").copied().unwrap_or(10) as f64;
    let rng = e.levels.get("MelvorBase:Ranged").copied().unwrap_or(1) as f64;
    let mag = e.levels.get("MelvorBase:Magic").copied().unwrap_or(1) as f64;
    let base = 0.25 * (def + hp);
    let melee = 0.325 * (atk + str_l);
    let ranged = 0.325 * (rng * 1.5);
    let magic = 0.325 * (mag * 1.5);
    (base + melee.max(ranged).max(magic)).floor().max(1.0) as u32
}

/// Precomputes real simulated rates (honoring player stats, gear, potions, Astrology, Mastery,
/// and upstream gathering/crafting time under `use_bank_stock`) for all unlocked activities in
/// `skill_id`, in parallel across all CPU cores.
fn precompute_skill_activity_rates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    use_bank_stock: bool,
    min_thieving_success_chance: f64,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<Vec<ActivityRate>, SimError> {
    let lookup = catalog.acquisition_index.lookup();

    // Collect unlocked candidate specs for this skill
    struct CandSpec {
        target: ChainTarget,
        target_id: String,
        display_name: String,
        priority_fish_name: Option<String>,
        icon: String,
        category: Option<String>,
        subcategory: Option<String>,
        goal_categories: Vec<String>,
        potion_group: Option<String>,
        potency_id: Option<String>,
        location_id: Option<String>,
        thieving_target_type: Option<String>,
        enemy_combat_level: u32,
        needs_chain_eval: bool,
    }

    let mut specs: Vec<CandSpec> = Vec::new();
    let is_combat_skill = catalog.skills.get(skill_id).is_some_and(|s| s.is_combat)
        || skill_id == "MelvorBase:Combat";

    if skill_id == "MelvorBase:Woodcutting" {
        for r in catalog.woodcutting_recipes.values() {
            let reqs = catalog.effective_woodcutting_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Mining" {
        for r in catalog.mining_recipes.values() {
            let reqs = catalog.effective_mining_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Mining {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Fishing" {
        for r in catalog.fishing_recipes.values() {
            let reqs = catalog.effective_fishing_recipe_requirements(r);
            if !evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                continue;
            }
            let priority_unlocked = catalog
                .fishing_locations
                .get(&r.location)
                .is_none_or(|loc| {
                    loc.priority_requirements.is_empty()
                        || evaluate_requirements_with_lookup(
                            &loc.priority_requirements,
                            profile,
                            lookup,
                        )
                        .is_unlocked()
                });
            if priority_unlocked && !r.random_products.is_empty() {
                let mut seen_fish: BTreeSet<&str> = BTreeSet::new();
                for prod in &r.random_products {
                    if !seen_fish.insert(prod.item_id.as_str()) {
                        continue;
                    }
                    let fish_name = item_name(catalog, &prod.item_id);
                    specs.push(CandSpec {
                        target: ChainTarget::SkillAction(SkillActionTarget::Fishing {
                            recipe_id: r.id.clone(),
                            priority_product_id: Some(prod.item_id.clone()),
                        }),
                        target_id: r.id.clone(),
                        display_name: r.display_name.clone(),
                        priority_fish_name: Some(fish_name),
                        icon: r.icon.clone(),
                        category: Some(r.location.clone()),
                        subcategory: r.subcategory.clone(),
                        goal_categories: Vec::new(),
                        potion_group: None,
                        potency_id: None,
                        location_id: None,
                        thieving_target_type: None,
                        enemy_combat_level: 0,
                        needs_chain_eval: false,
                    });
                }
            } else {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Fishing {
                        recipe_id: r.id.clone(),
                        priority_product_id: None,
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: Some(r.location.clone()),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Cooking" {
        for r in catalog.cooking_recipes.values() {
            let reqs = catalog.effective_cooking_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Cooking {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: true,
                });
            }
        }
    } else if skill_id == "MelvorBase:Herblore" {
        for r in catalog.herblore_recipes.values() {
            let reqs = catalog.effective_herblore_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: r.potion_group.clone(),
                    potency_id: r.potency.clone(),
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: true,
                });
            }
        }
    } else if skill_id == "MelvorBase:Firemaking" {
        for r in catalog.firemaking_recipes.values() {
            let reqs = catalog.effective_firemaking_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Firemaking {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: true,
                });
            }
        }
    } else if skill_id == "MelvorBase:Hunting" {
        for a in catalog.hunting_animals.values() {
            let reqs = catalog.effective_hunting_animal_requirements(a);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Hunting {
                        animal_id: a.id.clone(),
                    }),
                    target_id: a.id.clone(),
                    display_name: a.display_name.clone(),
                    priority_fish_name: None,
                    icon: a.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: Some(a.location.clone()),
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Agility" {
        for c in catalog.agility_courses.values() {
            if evaluate_requirements_with_lookup(&c.requirements, profile, lookup).is_unlocked()
                && let Some(path_id) = c.paths.first()
            {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                        course_id: c.id.clone(),
                        path_id: path_id.clone(),
                    }),
                    target_id: c.id.clone(),
                    display_name: c.display_name.clone(),
                    priority_fish_name: None,
                    icon: c.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Thieving" {
        for r in catalog.thieving_recipes.values() {
            let reqs = catalog.effective_thieving_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Thieving {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: Some(r.category.clone()),
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: Some(r.category.clone()),
                    thieving_target_type: r.recipe_type.clone(),
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Astrology" {
        for c in catalog.astrology_constellations.values() {
            if evaluate_requirements_with_lookup(&c.requirements, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Astrology {
                        constellation_id: c.id.clone(),
                    }),
                    target_id: c.id.clone(),
                    display_name: c.display_name.clone(),
                    priority_fish_name: None,
                    icon: c.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Farming" {
        for r in catalog.farming_recipes.values() {
            let reqs = catalog.effective_farming_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::Passive(PassiveTarget::Farming {
                        recipe_id: r.id.clone(),
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: Some(r.category.clone()),
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Ranching" {
        for a in catalog.ranching_animals.values() {
            let reqs = catalog.effective_ranching_animal_requirements(a);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::Passive(PassiveTarget::Ranching {
                        animal_id: a.id.clone(),
                        target_item_id: None,
                    }),
                    target_id: a.id.clone(),
                    display_name: a.display_name.clone(),
                    priority_fish_name: None,
                    icon: a.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if skill_id == "MelvorBase:Slayer" {
        for m in catalog.slayer_masters.values() {
            if evaluate_requirements_with_lookup(&m.unlock_requirements, profile, lookup)
                .is_unlocked()
            {
                specs.push(CandSpec {
                    target: ChainTarget::Combat(CombatTarget::SlayerMaster(m.id.clone())),
                    target_id: m.id.clone(),
                    display_name: m.display_name.clone(),
                    priority_fish_name: None,
                    icon: m.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: false,
                });
            }
        }
    } else if is_combat_skill {
        let mut seen_enemies: BTreeSet<String> = BTreeSet::new();
        for area in catalog.combat_areas.values() {
            if !evaluate_requirements_with_lookup(&area.unlock_requirements, profile, lookup)
                .is_unlocked()
            {
                continue;
            }
            for eid in &area.enemies {
                if !seen_enemies.insert(eid.clone()) {
                    continue;
                }
                let Some(enemy) = catalog.enemies.get(eid) else {
                    continue;
                };
                if !evaluate_requirements_with_lookup(&enemy.requirements, profile, lookup)
                    .is_unlocked()
                {
                    continue;
                }
                specs.push(CandSpec {
                    target: ChainTarget::Combat(CombatTarget::EnemyInArea {
                        enemy_id: eid.clone(),
                        area_id: area.id.clone(),
                    }),
                    target_id: eid.clone(),
                    display_name: enemy.display_name.clone(),
                    priority_fish_name: None,
                    icon: enemy.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: Some(area.id.clone()),
                    thieving_target_type: None,
                    enemy_combat_level: estimate_enemy_combat_level(enemy),
                    needs_chain_eval: false,
                });
            }
        }
    } else {
        // Multi-step Artisan skills (Smithing, Fletching, Crafting, Runecrafting, Beastcrafting)
        for r in catalog.artisan_recipes.values() {
            if r.skill_id != skill_id {
                continue;
            }
            let reqs = catalog.effective_artisan_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
                        skill_id: r.skill_id.clone(),
                        recipe_id: r.id.clone(),
                        alternative_reward_mode_id: None,
                    }),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    priority_fish_name: None,
                    icon: r.icon.clone(),
                    category: r.category.clone(),
                    subcategory: r.subcategory.clone(),
                    goal_categories: r.goal_categories.clone(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                    enemy_combat_level: 0,
                    needs_chain_eval: true,
                });
            }
        }
    }

    let results: Result<Vec<Option<ActivityRate>>, SimError> = specs
        .par_iter()
        .map(|spec| {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            // Common random numbers per `target_id` so Fishing priority fish variants at the same
            // spot experience identical catch intervals and tie-break cleanly on GP/hr!
            let mut h: u64 = 0x51A7_E910_9E37_79B9;
            for b in spec.target_id.as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(0x1000_0000_01B3);
            }
            let seed = h;
            match &spec.target {
                ChainTarget::SkillAction(sa) => {
                    let loadout = profile.loadout_for_skill(sa.skill_id());
                    let sim_cfg = SkillSimConfig {
                        stop_condition: StopCondition::DurationHours(1.0),
                        progression_mode: ProgressionMode::FrozenSnapshot,
                        max_duration_hours: 2.0,
                        enforce_ingredient_stock: false,
                        stop_on_death: true,
                        time_weather: Some(profile.time_weather.clone()),
                        ..SkillSimConfig::default()
                    };
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let res =
                        simulate_skill_trial(catalog, profile, &loadout, sa, &sim_cfg, &mut rng);
                    let h = res.elapsed_hours.max(1e-6);

                    // If crafting recipe needs upstream ingredients, evaluate chain time multiplier
                    // so No-Bank (or bank-depleted) crafting honestly includes gathering/sub-crafting time!
                    let mut time_scale = 1.0_f64;
                    let mut upstream_share = 0.0_f64;
                    if spec.needs_chain_eval {
                        let req = ChainRequest {
                            target: spec.target.clone(),
                            mode: CalcMode::SteadyState,
                            objective: ObjectiveMetric::FastestTime,
                            denominator: RateDenominator::ActiveTime,
                            progression_mode: Some(ProgressionMode::FrozenSnapshot),
                            profile: profile.clone(),
                            node_overrides: BTreeMap::new(),
                            keep_byproducts: BTreeSet::new(),
                            preview_locked: false,
                            steady_state_hours: 2.0,
                            stage1_trials: 4,
                            stage2_trials: 4,
                            use_bank_for_submaterials: use_bank_stock,
                            self_supply_quantity: false,
                            displace_global_buffs: Some(false),
                            afk_schedule: None,
                            time_weather: Some(profile.time_weather.clone()),
                            seed,
                            target_skill_id: Some(skill_id.to_string()),
                        };
                        if let Ok(plan) = resolve_dag_plan(catalog, &req, cache) {
                            let sample =
                                simulate_chain_trial(catalog, &req, &plan, cache, seed, false);
                            let rep = aggregate_chain_trials(catalog, &req, &plan, &[sample], 1);
                            let total_h = rep.active_hours.max(1e-9);
                            let root_h = rep.root.active_hours.max(1e-9);
                            if total_h > root_h * 1.01 {
                                time_scale = root_h / total_h;
                                upstream_share = ((total_h - root_h) / total_h).clamp(0.0, 0.99);
                            }
                        }
                    }

                    let (
                        items_per_hr,
                        analytical_astrology_events,
                        instant_or_skip_per_hr,
                        woodcutting_damage_per_hr,
                    ) = compute_analytical_skill_rates(
                        catalog, profile, &loadout, sa, &res, h, time_scale,
                    );
                    let mut value_per_hr = 0.0;
                    for (iid, &rate) in &items_per_hr {
                        let sell = catalog
                            .items
                            .get(iid)
                            .map_or(0.0, |i| i.sells_for.quantity.max(0) as f64);
                        value_per_hr += rate * sell;
                    }
                    let xp_per_hr = (res
                        .xp_gained
                        .get(skill_id)
                        .copied()
                        .unwrap_or_else(|| res.xp_gained.values().sum())
                        / h)
                        * time_scale;
                    let actions_per_hr = (res.actions_completed as f64 / h) * time_scale;
                    let outputs_per_hr = ((res.items_produced.values().sum::<u64>() as f64 / h)
                        * time_scale)
                        .max(actions_per_hr);
                    let steps_per_hr = (res.sub_actions_performed as f64 / h) * time_scale;
                    let preservation_per_hr = (res.preservation_procs as f64 / h) * time_scale;
                    let astrology_knowledge_per_hr =
                        (res.astrology_knowledge_gained.values().sum::<f64>() / h) * time_scale;
                    let astrology_events_per_hr = if !analytical_astrology_events.is_empty() {
                        analytical_astrology_events
                    } else {
                        res.astrology_events_triggered
                            .iter()
                            .map(|(k, &v)| (k.clone(), (v as f64 / h) * time_scale))
                            .collect()
                    };
                    let agility_technique_xp_per_hr: HashMap<String, f64> = res
                        .agility_technique_xp_gained
                        .iter()
                        .map(|(k, &v)| (k.clone(), (v / h) * time_scale))
                        .collect();
                    let thieving_advisory = match sa {
                        SkillActionTarget::Thieving { recipe_id } => {
                            catalog.thieving_recipes.get(recipe_id).map(|r| {
                                evaluate_thieving_advisory(
                                    catalog,
                                    profile,
                                    &loadout,
                                    r,
                                    min_thieving_success_chance,
                                )
                            })
                        }
                        _ => None,
                    };

                    Ok(Some(ActivityRate {
                        target: spec.target.clone(),
                        target_id: spec.target_id.clone(),
                        display_name: spec.display_name.clone(),
                        priority_fish_name: spec.priority_fish_name.clone(),
                        icon: spec.icon.clone(),
                        category: spec.category.clone(),
                        subcategory: spec.subcategory.clone(),
                        goal_categories: spec.goal_categories.clone(),
                        potion_group: spec.potion_group.clone(),
                        potency_id: spec.potency_id.clone(),
                        location_id: spec.location_id.clone(),
                        thieving_target_type: spec.thieving_target_type.clone(),
                        enemy_combat_level: 0,
                        is_safe_combat: true,
                        actions_per_hr,
                        outputs_per_hr,
                        steps_per_hr,
                        xp_per_hr,
                        value_per_hr,
                        preservation_per_hr,
                        woodcutting_damage_per_hr,
                        instant_or_skip_per_hr,
                        items_per_hr,
                        damage_per_hr: 0.0,
                        evades_per_hr: 0.0,
                        max_single_hit: 0.0,
                        kill_time_ms: 0.0,
                        prayer_spent_per_hr: 0.0,
                        auto_eat_heal_per_hr: 0.0,
                        lifesteal_per_hr: 0.0,
                        astrology_knowledge_per_hr,
                        astrology_events_per_hr,
                        agility_technique_xp_per_hr,
                        upstream_time_share: upstream_share,
                        thieving_advisory,
                    }))
                }
                ChainTarget::Passive(pt) => {
                    let demand = PassiveDemand {
                        demand_id: "mastery_rush".to_string(),
                        target: pt.clone(),
                        target_quantity: 20,
                        duration_hours_cap: Some(24.0),
                        ..PassiveDemand::farming("", 20)
                    };
                    let displace = profile.farming.displace_global_buffs
                        || profile.ranching.displace_global_buffs;
                    let plan = partition_passive_slots(
                        catalog,
                        profile,
                        &[demand],
                        &profile.afk_schedule,
                        displace,
                    );
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let res = simulate_passive_trial(catalog, profile, &plan, &mut rng);
                    let h = res.passive_wall_hours.max(1e-6);
                    let mut items_per_hr: HashMap<String, f64> = HashMap::new();
                    let mut value_per_hr = 0.0;
                    for (iid, &q) in res.products.iter().chain(res.byproducts.iter()) {
                        let rate = q as f64 / h;
                        *items_per_hr.entry(iid.clone()).or_insert(0.0) += rate;
                        let sell = catalog
                            .items
                            .get(iid)
                            .map_or(0.0, |i| i.sells_for.quantity.max(0) as f64);
                        value_per_hr += rate * sell;
                    }
                    let harvests = res.harvests_completed.values().copied().sum::<u64>() as f64;
                    let xp_per_hr = res.xp_by_skill.values().sum::<f64>() / h;
                    Ok(Some(ActivityRate {
                        target: spec.target.clone(),
                        target_id: spec.target_id.clone(),
                        display_name: spec.display_name.clone(),
                        priority_fish_name: spec.priority_fish_name.clone(),
                        icon: spec.icon.clone(),
                        category: spec.category.clone(),
                        subcategory: None,
                        goal_categories: Vec::new(),
                        potion_group: None,
                        potency_id: None,
                        location_id: None,
                        thieving_target_type: None,
                        enemy_combat_level: 0,
                        is_safe_combat: true,
                        actions_per_hr: harvests / h,
                        outputs_per_hr: (res.products.values().sum::<u64>() as f64 / h)
                            .max(harvests / h),
                        steps_per_hr: harvests / h,
                        xp_per_hr,
                        value_per_hr,
                        preservation_per_hr: 0.0,
                        woodcutting_damage_per_hr: 0.0,
                        instant_or_skip_per_hr: 0.0,
                        items_per_hr,
                        damage_per_hr: 0.0,
                        evades_per_hr: 0.0,
                        max_single_hit: 0.0,
                        kill_time_ms: 0.0,
                        prayer_spent_per_hr: 0.0,
                        auto_eat_heal_per_hr: 0.0,
                        lifesteal_per_hr: 0.0,
                        astrology_knowledge_per_hr: 0.0,
                        astrology_events_per_hr: HashMap::new(),
                        agility_technique_xp_per_hr: HashMap::new(),
                        upstream_time_share: 0.0,
                        thieving_advisory: None,
                    }))
                }
                ChainTarget::Combat(ct) => {
                    let loadout = profile.loadout_for_skill("MelvorBase:Combat");
                    let cfg = CombatSimConfig {
                        progression_mode: ProgressionMode::FrozenSnapshot,
                        stop_on_death: true,
                        max_duration_hours: 1.0,
                        time_weather: Some(profile.time_weather.clone()),
                        populate_bracket_cache: false,
                        ..CombatSimConfig::default()
                    };
                    match ct {
                        CombatTarget::EnemyInArea { enemy_id, area_id } => {
                            let Some(sum) = build_encounter_summary(
                                catalog,
                                profile,
                                &loadout,
                                enemy_id,
                                Some(area_id),
                                false,
                            ) else {
                                return Ok(None);
                            };
                            let avg_hit = 0.5
                                * (sum.player_snapshot.min_hit + sum.player_effective_max_hit)
                                    as f64;
                            let crit_mult = 1.0
                                + sum.player_snapshot.crit_chance.clamp(0.0, 1.0)
                                    * (sum.player_snapshot.crit_multiplier - 1.0).max(0.0);
                            let p_int_s =
                                (sum.player_snapshot.attack_interval_ms / 1000.0).max(0.2);
                            let p_dps =
                                (sum.player_hit_chance.clamp(0.0, 1.0) * avg_hit * crit_mult)
                                    / p_int_s;
                            if p_dps <= 1e-6 {
                                return Ok(None);
                            }
                            let enemy_ehp = (sum.enemy_snapshot.max_hitpoints
                                + sum.enemy_snapshot.max_ward)
                                .max(1) as f64;
                            let fight_s = enemy_ehp / p_dps;
                            let spawn_s = (sum.spawn_interval_ms / 1000.0).max(0.0);
                            let total_s = (fight_s + spawn_s).max(0.1);
                            let kph = 3600.0 / total_s;
                            let active_ratio = fight_s / total_s;
                            let e_int_s = (sum.enemy_snapshot.attack_interval_ms / 1000.0).max(0.2);
                            let enemy_attacks_hr = (3600.0 * active_ratio) / e_int_s;
                            let evades_per_hr =
                                enemy_attacks_hr * (1.0 - sum.enemy_hit_chance.clamp(0.0, 1.0));
                            let e_avg_hit = 0.5
                                * (sum.enemy_snapshot.min_hit + sum.enemy_effective_max_hit) as f64;
                            let dmg_taken_hr =
                                enemy_attacks_hr * sum.enemy_hit_chance.clamp(0.0, 1.0) * e_avg_hit;
                            let lifesteal_per_hr =
                                (kph * enemy_ehp) * sum.player_snapshot.lifesteal.max(0.0);
                            let xp_per_hr = kph * enemy_ehp * 0.4;
                            let prayer_cost_per_attack: f64 = loadout
                                .prayers
                                .values()
                                .filter_map(|pid| catalog.prayers.get(pid))
                                .map(|p| p.cost.quantity.max(0) as f64)
                                .sum();
                            let player_attacks_hr = (3600.0 * active_ratio) / p_int_s;
                            let items_per_hr = compute_analytical_combat_drops(
                                catalog, profile, &loadout, enemy_id, area_id, kph,
                            );
                            let value_per_hr: f64 = items_per_hr
                                .iter()
                                .map(|(iid, &rate)| {
                                    let sell = catalog
                                        .items
                                        .get(iid)
                                        .map_or(0.0, |i| i.sells_for.quantity.max(0) as f64);
                                    rate * sell
                                })
                                .sum();

                            Ok(Some(ActivityRate {
                                target: spec.target.clone(),
                                target_id: spec.target_id.clone(),
                                display_name: spec.display_name.clone(),
                                priority_fish_name: spec.priority_fish_name.clone(),
                                icon: spec.icon.clone(),
                                category: None,
                                subcategory: None,
                                goal_categories: Vec::new(),
                                potion_group: None,
                                potency_id: None,
                                location_id: spec.location_id.clone(),
                                thieving_target_type: None,
                                enemy_combat_level: spec.enemy_combat_level,
                                is_safe_combat: !sum.lethal_oneshot_warning,
                                actions_per_hr: kph,
                                outputs_per_hr: kph,
                                steps_per_hr: player_attacks_hr,
                                xp_per_hr,
                                value_per_hr,
                                preservation_per_hr: 0.0,
                                woodcutting_damage_per_hr: 0.0,
                                instant_or_skip_per_hr: 0.0,
                                items_per_hr,
                                damage_per_hr: kph * enemy_ehp,
                                evades_per_hr,
                                max_single_hit: (sum.player_effective_max_hit as f64)
                                    * sum.player_snapshot.crit_multiplier.max(1.0),
                                kill_time_ms: fight_s * 1000.0,
                                prayer_spent_per_hr: player_attacks_hr * prayer_cost_per_attack,
                                auto_eat_heal_per_hr: dmg_taken_hr,
                                lifesteal_per_hr,
                                astrology_knowledge_per_hr: 0.0,
                                astrology_events_per_hr: HashMap::new(),
                                agility_technique_xp_per_hr: HashMap::new(),
                                upstream_time_share: 0.0,
                                thieving_advisory: None,
                            }))
                        }
                        CombatTarget::SlayerMaster(_) => {
                            let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                            let res = simulate_combat_trial_with_config(
                                catalog,
                                profile,
                                &loadout,
                                ct,
                                CombatStopCondition::DurationHours(0.5),
                                cache,
                                &cfg,
                                &mut rng,
                            );
                            let h = res.elapsed_hours.max(1e-6);
                            let xp_per_hr = res.xp_gained.values().sum::<f64>() / h;
                            Ok(Some(ActivityRate {
                                target: spec.target.clone(),
                                target_id: spec.target_id.clone(),
                                display_name: spec.display_name.clone(),
                                priority_fish_name: spec.priority_fish_name.clone(),
                                icon: spec.icon.clone(),
                                category: None,
                                subcategory: None,
                                goal_categories: Vec::new(),
                                potion_group: None,
                                potency_id: None,
                                location_id: None,
                                thieving_target_type: None,
                                enemy_combat_level: 0,
                                is_safe_combat: !res.lethal_oneshot_warning && res.deaths == 0,
                                actions_per_hr: (res.kills_per_hr / 25.0).max(0.01),
                                outputs_per_hr: (res.kills_per_hr / 25.0).max(0.01),
                                steps_per_hr: res.kills_per_hr,
                                xp_per_hr,
                                value_per_hr: 0.0,
                                preservation_per_hr: 0.0,
                                woodcutting_damage_per_hr: 0.0,
                                instant_or_skip_per_hr: 0.0,
                                items_per_hr: HashMap::new(),
                                damage_per_hr: 0.0,
                                evades_per_hr: 0.0,
                                max_single_hit: 0.0,
                                kill_time_ms: 0.0,
                                prayer_spent_per_hr: 0.0,
                                auto_eat_heal_per_hr: 0.0,
                                lifesteal_per_hr: 0.0,
                                astrology_knowledge_per_hr: 0.0,
                                astrology_events_per_hr: HashMap::new(),
                                agility_technique_xp_per_hr: HashMap::new(),
                                upstream_time_share: 0.0,
                                thieving_advisory: None,
                            }))
                        }
                        _ => Ok(None),
                    }
                }
                _ => Ok(None),
            }
        })
        .collect();

    Ok(results?.into_iter().flatten().collect())
}

/// Evaluates the fastest unlocked activity in `rates` that advances `task` and returns
/// `(rate_per_hour, best_activity_ref, status, lock_reason, detail)`.
fn match_task_to_best_activity<'a>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    task: &MasteryGuildTask,
    remaining_progress: f64,
    rates: &'a [ActivityRate],
) -> (
    f64,
    Option<&'a ActivityRate>,
    MasteryTaskStatus,
    Option<String>,
    String,
) {
    let pick_fastest = |iter: Vec<(&'a ActivityRate, f64)>| -> Option<(&'a ActivityRate, f64)> {
        let mut best: Option<(&'a ActivityRate, f64)> = None;
        for (cand, rate) in iter.into_iter().filter(|(_, r)| r.is_finite() && *r > 1e-6) {
            best = match best {
                None => Some((cand, rate)),
                Some((cur, cur_rate)) => {
                    let rel_diff = (rate - cur_rate).abs() / cur_rate.max(rate).max(1e-9);
                    let better = if rel_diff <= 0.005 {
                        // Effectively tied on task completion speed (e.g. two Priority Fish at the
                        // same Fishing spot for a spot-action task): prefer highest GP/hr fish!
                        cand.value_per_hr
                            .total_cmp(&cur.value_per_hr)
                            .then_with(|| rate.total_cmp(&cur_rate))
                            .then_with(|| cand.display_name.cmp(&cur.display_name))
                            .is_gt()
                    } else {
                        rate > cur_rate
                    };
                    if better {
                        Some((cand, rate))
                    } else {
                        Some((cur, cur_rate))
                    }
                }
            };
        }
        best
    };

    let format_activity_label = |act: &ActivityRate| -> String {
        match act.priority_fish_name.as_deref() {
            Some(fish) => format!("{} · Priority: {fish}", act.display_name),
            None => act.display_name.clone(),
        }
    };

    if task.has_trigger_goal && task.goal.is_none() && task.condition_goal.is_none() {
        return (
            0.0,
            None,
            MasteryTaskStatus::ManualOrRng,
            None,
            "Special trigger milestone (manual / one-time event)".to_string(),
        );
    }

    // 1. Active `Goal`-based task
    if let Some(goal) = &task.goal {
        let gt = goal_type(goal);
        let recipe_filter = goal_str(goal, "Recipe");
        let cat_filter = goal_str(goal, "Category");
        let subcat_filter = goal_str(goal, "Subcategory");
        let goal_cat_filter = goal_str(goal, "GoalCategory");
        let animal_filter = goal_str(goal, "Animal");
        let loc_filter = goal_str(goal, "Location");
        let target_type_filter = goal_str(goal, "TargetType");
        let potion_group_filter = goal_str(goal, "PotionGroup");
        let potency_filter = goal_str(goal, "Potency");
        let enemy_filter = goal_str(goal, "Enemy");
        let item_filter = goal_str(goal, "Item");
        let min_enemy_lv = extract_min_enemy_combat_level(goal);

        let matches_filters = |a: &ActivityRate| -> bool {
            if let Some(rf) = recipe_filter
                && a.target_id != rf
            {
                return false;
            }
            if let Some(af) = animal_filter
                && a.target_id != af
            {
                return false;
            }
            if let Some(ef) = enemy_filter
                && a.target_id != ef
            {
                return false;
            }
            if let Some(cf) = cat_filter
                && a.category.as_deref() != Some(cf)
            {
                return false;
            }
            if let Some(scf) = subcat_filter
                && a.subcategory.as_deref() != Some(scf)
            {
                return false;
            }
            if let Some(gcf) = goal_cat_filter
                && !a.goal_categories.iter().any(|g| g == gcf)
            {
                return false;
            }
            if let Some(lf) = loc_filter
                && a.location_id.as_deref() != Some(lf)
            {
                return false;
            }
            if let Some(ttf) = target_type_filter
                && a.thieving_target_type.as_deref() != Some(ttf)
            {
                return false;
            }
            if let Some(pgf) = potion_group_filter
                && a.potion_group.as_deref() != Some(pgf)
            {
                return false;
            }
            if let Some(pf) = potency_filter
                && a.potency_id.as_deref() != Some(pf)
            {
                return false;
            }
            if let Some(min_lv) = min_enemy_lv
                && a.enemy_combat_level < min_lv
            {
                return false;
            }
            true
        };

        let use_output_qty = goal_bool(goal, "UseOutputQuantity");
        let scored_all: Vec<(&ActivityRate, f64)> = rates
            .iter()
            .filter(|a| matches_filters(a))
            .filter_map(|a| {
                let r = match gt {
                    "MelvorBase:WoodcuttingCutTree"
                    | "MelvorBase:MiningMineRock"
                    | "MelvorBase:FishingFishRecipe"
                    | "MelvorBase:FiremakingBurnRecipe"
                    | "MelvorBase:CookRecipe"
                    | "MelvorBase:ArtisanCreateRecipe"
                    | "MelvorBase:ArtisanCreateRecipeGoalCategory"
                    | "MelvorBase:HerbloreBrewPotionGroup"
                    | "MelvorBase:HerbloreBrewPotionCategory"
                    | "MelvorBase:HuntingTrapAnimal"
                    | "MelvorBase:HuntingTrapAnimalLocation"
                    | "MelvorBase:ThievingPickpocketTargetType"
                    | "MelvorBase:FarmingHarvestRecipe" => {
                        if use_output_qty {
                            a.outputs_per_hr
                        } else {
                            a.actions_per_hr
                        }
                    }
                    "MelvorBase:ArtisanCompleteStep" => a.steps_per_hr.max(a.actions_per_hr),
                    "MelvorBase:WoodcuttingDamageTree" => a.woodcutting_damage_per_hr,
                    "MelvorBase:WoodcuttingInstantCut"
                    | "MelvorBase:MiningEarlyBreak"
                    | "MelvorBase:ArtisanSkipStep" => a.instant_or_skip_per_hr,
                    "MelvorBase:ActionGainItemValue" => a.value_per_hr,
                    "MelvorBase:ArtisanPreserveItem"
                    | "MelvorBase:PreserveHerbloreItem"
                    | "MelvorBase:PreserveCookingItem" => {
                        if let Some(iid) = item_filter {
                            // Prefer recipes that actually consume `iid`
                            let uses_item =
                                catalog.artisan_recipes.get(&a.target_id).is_some_and(|r| {
                                    r.ingredients.items.iter().any(|iq| iq.item_id == iid)
                                }) || catalog.herblore_recipes.get(&a.target_id).is_some_and(|r| {
                                    r.ingredients.items.iter().any(|iq| iq.item_id == iid)
                                }) || catalog.cooking_recipes.get(&a.target_id).is_some_and(|r| {
                                    r.ingredients.items.iter().any(|iq| iq.item_id == iid)
                                });
                            if uses_item {
                                a.preservation_per_hr
                            } else {
                                0.0
                            }
                        } else {
                            a.preservation_per_hr
                        }
                    }
                    "MelvorBase:CombatKillEnemy" => {
                        if a.is_safe_combat {
                            a.actions_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatDamageEnemy" => {
                        if a.is_safe_combat {
                            a.damage_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatEvadeAttacks" => {
                        if a.is_safe_combat {
                            a.evades_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatSingleHitDamage" => {
                        let min_d = goal_f64(goal, "MinDamage").unwrap_or(1.0);
                        if a.is_safe_combat && a.max_single_hit >= min_d {
                            let frac = ((a.max_single_hit - min_d) / a.max_single_hit.max(1.0))
                                .clamp(0.15, 0.9);
                            a.steps_per_hr * frac
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatKillEnemyTime" => {
                        let limit_ms = goal_f64(goal, "TimeMS").unwrap_or(0.0);
                        if a.is_safe_combat && a.kill_time_ms > 0.0 && a.kill_time_ms <= limit_ms {
                            a.actions_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:SpendPrayerCurrency" => {
                        if a.is_safe_combat {
                            a.prayer_spent_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatHealFromAutoEat" => {
                        if a.is_safe_combat {
                            a.auto_eat_heal_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:CombatStealHitpoints" => {
                        if a.is_safe_combat {
                            a.lifesteal_per_hr
                        } else {
                            0.0
                        }
                    }
                    "MelvorBase:RanchingPetAnimal" => return None,
                    _ => return None,
                };
                (r > 1e-6).then_some((a, r))
            })
            .collect();

        let scored_ok: Vec<(&ActivityRate, f64)> = scored_all
            .iter()
            .copied()
            .filter(|(a, _)| {
                a.thieving_advisory
                    .as_ref()
                    .is_none_or(|adv| adv.meets_threshold)
            })
            .collect();

        if let Some((best, rate)) = pick_fastest(scored_ok) {
            let detail = format!("{} ({:.0}/hr)", format_activity_label(best), rate);
            return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
        }

        // If an unlocked Thieving activity matches this task but falls below the user's
        // `min_thieving_success_chance` threshold, return it with its full stealth advisory!
        if let Some((best_below, _)) = pick_fastest(scored_all)
            && let Some(adv) = best_below.thieving_advisory.as_ref()
            && !adv.meets_threshold
        {
            let reason = format!(
                "{} is {:.0}% success (< {:.0}% min) — need +{} Stealth (equip gear/potions/food or level Thieving)",
                best_below.display_name,
                adv.success_chance * 100.0,
                adv.min_success_threshold * 100.0,
                adv.stealth_needed_for_threshold
            );
            return (
                0.0,
                Some(best_below),
                MasteryTaskStatus::Locked,
                Some(reason.clone()),
                reason,
            );
        }

        // Not matched by any unlocked activity: classify as Locked vs ManualOrRng
        let target_label = recipe_filter
            .or(animal_filter)
            .or(enemy_filter)
            .map(|id| recipe_or_entity_name(catalog, id))
            .or_else(|| potion_group_filter.map(|s| short_id(s).to_string()))
            .or_else(|| cat_filter.map(|s| short_id(s).to_string()));
        if matches!(
            gt,
            "MelvorBase:RanchingPetAnimal"
                | "MelvorBase:CombatDamageDealtByEffect"
                | "MelvorBase:CombatApplyEffect"
                | "MelvorBase:CombatDamageNegatedByWard"
        ) {
            return (
                0.0,
                None,
                MasteryTaskStatus::ManualOrRng,
                None,
                "Requires specific build / manual interaction".to_string(),
            );
        }
        let reason = match target_label {
            Some(lbl) => format!("{lbl} is not yet unlocked (or unsafe in current gear)"),
            None => "Requires higher skill level, gear, or unlock".to_string(),
        };
        return (
            0.0,
            None,
            MasteryTaskStatus::Locked,
            Some(reason.clone()),
            reason,
        );
    }

    // 2. `ConditionGoal`-based task
    if let Some(cond) = &task.condition_goal {
        let ctype = cond
            .get("Type")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let data = cond.get("Data");
        let d_str = |k: &str| {
            data.and_then(|d| d.get(k))
                .and_then(serde_json::Value::as_str)
        };
        let d_f64 = |k: &str| {
            data.and_then(|d| d.get(k))
                .and_then(serde_json::Value::as_f64)
        };

        match ctype {
            "MelvorBase:ItemStatistic" => {
                if let Some(iid) = d_str("Item") {
                    let scored_all: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.is_safe_combat)
                        .filter_map(|a| {
                            a.items_per_hr
                                .get(iid)
                                .copied()
                                .filter(|&r| r > 1e-6)
                                .map(|r| (a, r))
                        })
                        .collect();
                    let scored_ok: Vec<(&ActivityRate, f64)> = scored_all
                        .iter()
                        .copied()
                        .filter(|(a, _)| {
                            a.thieving_advisory
                                .as_ref()
                                .is_none_or(|adv| adv.meets_threshold)
                        })
                        .collect();
                    if let Some((best, rate)) = pick_fastest(scored_ok) {
                        let detail = format!(
                            "{} ({} {}/hr)",
                            format_activity_label(best),
                            format_rate(rate),
                            item_name(catalog, iid)
                        );
                        return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    if let Some((best_below, _)) = pick_fastest(scored_all)
                        && let Some(adv) = best_below.thieving_advisory.as_ref()
                        && !adv.meets_threshold
                    {
                        let reason = format!(
                            "{} drops {} at {:.0}% success (< {:.0}% min) — need +{} Stealth",
                            best_below.display_name,
                            item_name(catalog, iid),
                            adv.success_chance * 100.0,
                            adv.min_success_threshold * 100.0,
                            adv.stealth_needed_for_threshold
                        );
                        return (
                            0.0,
                            Some(best_below),
                            MasteryTaskStatus::Locked,
                            Some(reason.clone()),
                            reason,
                        );
                    }
                    let reason = format!(
                        "No currently unlocked {} source drops {}",
                        short_id(skill_id),
                        item_name(catalog, iid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            "MelvorBase:Level" => {
                let target_lvl = d_f64("Level").unwrap_or(1.0) as u32;
                let cur_xp = profile
                    .skills
                    .get(skill_id)
                    .map_or(0.0, |p| p.xp.max(standard_xp_for_level(p.level)));
                let target_xp = standard_xp_for_level(target_lvl);
                let rem_xp = (target_xp - cur_xp).max(1.0);
                let scored: Vec<(&ActivityRate, f64)> = rates
                    .iter()
                    .filter(|a| a.xp_per_hr > 1e-6 && a.is_safe_combat)
                    .map(|a| (a, a.xp_per_hr))
                    .collect();
                if let Some((best, xp_hr)) = pick_fastest(scored) {
                    let hours = rem_xp / xp_hr;
                    let prog_per_hr = remaining_progress / hours.max(1e-6);
                    let detail = format!("{} ({:.0} XP/hr)", best.display_name, xp_hr);
                    return (
                        prog_per_hr,
                        Some(best),
                        MasteryTaskStatus::Ready,
                        None,
                        detail,
                    );
                }
            }
            "MelvorBase:AgilityCourseStatistic" => {
                if let Some(cid) = d_str("Course") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.target_id == cid && a.actions_per_hr > 1e-6)
                        .map(|a| (a, a.actions_per_hr))
                        .collect();
                    if let Some((best, laps_hr)) = pick_fastest(scored) {
                        let detail = format!("{} ({:.1} laps/hr)", best.display_name, laps_hr);
                        return (laps_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "{} is not yet unlocked",
                        recipe_or_entity_name(catalog, cid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            "MelvorBase:AgilityTechniqueLevel" => {
                if let Some(tid) = d_str("Technique") {
                    let target_lv = d_f64("Level").unwrap_or(1.0) as u32;
                    let cur_xp = profile.agility_techniques.get(tid).map_or(0.0, |p| p.xp);
                    // Approximate technique XP needed using standard scaling if above current
                    let rem_xp = (standard_xp_for_level(target_lv) * 0.25 - cur_xp).max(50.0);
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter_map(|a| {
                            a.agility_technique_xp_per_hr
                                .get(tid)
                                .copied()
                                .filter(|&r| r > 1e-6)
                                .map(|r| (a, r))
                        })
                        .collect();
                    if let Some((best, txp_hr)) = pick_fastest(scored) {
                        let hours = rem_xp / txp_hr;
                        let prog_per_hr = remaining_progress / hours.max(1e-6);
                        let detail = format!("{} ({:.0} Tech XP/hr)", best.display_name, txp_hr);
                        return (
                            prog_per_hr,
                            Some(best),
                            MasteryTaskStatus::Ready,
                            None,
                            detail,
                        );
                    }
                }
            }
            "MelvorBase:SlayerMasterStatistic" => {
                if let Some(mid) = d_str("Master") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| {
                            a.target_id == mid && a.actions_per_hr > 1e-6 && a.is_safe_combat
                        })
                        .map(|a| (a, a.actions_per_hr))
                        .collect();
                    if let Some((best, tasks_hr)) = pick_fastest(scored) {
                        let detail = format!("{} ({:.2} tasks/hr)", best.display_name, tasks_hr);
                        return (tasks_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "{} is not yet unlocked",
                        recipe_or_entity_name(catalog, mid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            "MelvorBase:AstrologyEventStatistic" => {
                if let Some(ev) = d_str("Event") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter_map(|a| {
                            a.astrology_events_per_hr
                                .get(ev)
                                .copied()
                                .filter(|&r| r > 1e-6)
                                .map(|r| (a, r))
                        })
                        .collect();
                    if let Some((best, ev_hr)) = pick_fastest(scored) {
                        let detail =
                            format!("{} ({} events/hr)", best.display_name, format_rate(ev_hr));
                        return (ev_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                }
            }
            "MelvorBase:AstrologyMinorNodeUnlockCount"
            | "MelvorBase:AstrologyMajorNodeUnlockCount" => {
                if let Some(cid) = d_str("Constellation") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.target_id == cid && a.astrology_knowledge_per_hr > 1e-6)
                        .map(|a| (a, a.astrology_knowledge_per_hr))
                        .collect();
                    if let Some((best, k_hr)) = pick_fastest(scored) {
                        // ~250 knowledge per minor node, ~1000 per major node
                        let k_per_node = if ctype.contains("Major") {
                            1000.0
                        } else {
                            250.0
                        };
                        let nodes_hr = k_hr / k_per_node;
                        let detail = format!("{} ({:.0} Knowledge/hr)", best.display_name, k_hr);
                        return (nodes_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "{} is not yet unlocked",
                        recipe_or_entity_name(catalog, cid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            "MelvorBase:RanchingAnimalStatistic" => {
                if let Some(aid) = d_str("Animal") {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.target_id == aid)
                        .map(|a| (a, a.actions_per_hr.max(1.0)))
                        .collect();
                    if let Some((best, rate)) = pick_fastest(scored) {
                        let detail = format!("Raise {}", best.display_name);
                        return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
                    }
                    let reason = format!(
                        "{} is not yet unlocked",
                        recipe_or_entity_name(catalog, aid)
                    );
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
                }
            }
            _ => {}
        }
    }

    (
        0.0,
        None,
        MasteryTaskStatus::ManualOrRng,
        None,
        "RNG / collection / manual milestone".to_string(),
    )
}

/// Finds the lowest skill level strictly above `current_level` that unlocks a new recipe/spot/course
/// in `skill_id`, used by the dynamic level-progression Mastery Rush solver.
fn find_next_skill_unlock_level(
    catalog: &GameCatalog,
    skill_id: &str,
    current_level: u32,
) -> Option<u32> {
    let mut best: Option<u32> = None;
    let mut consider = |reqs: &[mi2_data::requirements::Requirement]| {
        for r in reqs {
            if let RequirementKind::Level {
                skill_id: sid,
                level,
            } = &r.kind
                && sid == skill_id
                && *level > current_level
                && *level <= 120
            {
                best = Some(best.map_or(*level, |b| b.min(*level)));
            }
        }
    };

    match skill_id {
        "MelvorBase:Woodcutting" => {
            for r in catalog.woodcutting_recipes.values() {
                consider(&catalog.effective_woodcutting_recipe_requirements(r));
            }
        }
        "MelvorBase:Mining" => {
            for r in catalog.mining_recipes.values() {
                consider(&catalog.effective_mining_recipe_requirements(r));
            }
        }
        "MelvorBase:Fishing" => {
            for r in catalog.fishing_recipes.values() {
                consider(&catalog.effective_fishing_recipe_requirements(r));
            }
        }
        "MelvorBase:Cooking" => {
            for r in catalog.cooking_recipes.values() {
                consider(&catalog.effective_cooking_recipe_requirements(r));
            }
        }
        "MelvorBase:Herblore" => {
            for r in catalog.herblore_recipes.values() {
                consider(&catalog.effective_herblore_recipe_requirements(r));
            }
        }
        "MelvorBase:Firemaking" => {
            for r in catalog.firemaking_recipes.values() {
                consider(&catalog.effective_firemaking_recipe_requirements(r));
            }
        }
        "MelvorBase:Hunting" => {
            for a in catalog.hunting_animals.values() {
                consider(&catalog.effective_hunting_animal_requirements(a));
            }
        }
        "MelvorBase:Agility" => {
            for c in catalog.agility_courses.values() {
                consider(&c.requirements);
            }
        }
        "MelvorBase:Thieving" => {
            for r in catalog.thieving_recipes.values() {
                consider(&catalog.effective_thieving_recipe_requirements(r));
            }
        }
        "MelvorBase:Astrology" => {
            for c in catalog.astrology_constellations.values() {
                consider(&c.requirements);
            }
        }
        "MelvorBase:Farming" => {
            for r in catalog.farming_recipes.values() {
                consider(&catalog.effective_farming_recipe_requirements(r));
            }
        }
        "MelvorBase:Ranching" => {
            for a in catalog.ranching_animals.values() {
                consider(&a.requirements);
            }
        }
        _ => {
            for r in catalog.artisan_recipes.values() {
                if r.skill_id == skill_id {
                    consider(&catalog.effective_artisan_recipe_requirements(r));
                }
            }
        }
    }
    best
}

/// Solves the exact fastest combination of unlocked Mastery Guild tasks (respecting shared
/// same-spot progress and dynamic level-ups that unlock new tasks mid-path) to earn at least
/// `points_needed`.
pub fn plan_mastery_rush(
    catalog: &GameCatalog,
    req: &MasteryRushRequest,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<MasteryRushReport, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    let skill_id = req.skill_id.as_str();
    let skill_name = catalog.skills.get(skill_id).map_or_else(
        || short_id(skill_id).to_string(),
        |s| s.display_name.clone(),
    );

    let tasks: Vec<&MasteryGuildTask> = catalog
        .mastery_guild_tasks
        .values()
        .filter(|t| t.skill_id.as_deref() == Some(skill_id))
        .collect();
    let task_by_id: HashMap<&str, &MasteryGuildTask> =
        tasks.iter().map(|t| (t.id.as_str(), *t)).collect();

    let saved_for_skill = req.profile.mastery_guild_task_progress.get(skill_id);
    let has_saved_task_progress = saved_for_skill.is_some_and(|m| !m.is_empty());

    // 1. Reconstruct exact per-task `(progress, max_progress, completed)` mirroring `derive_mastery_guild_unlocks`
    let mut goal_prog: HashMap<&str, (f64, f64, bool)> = HashMap::with_capacity(tasks.len());
    for task in &tasks {
        let saved = saved_for_skill.and_then(|m| m.get(&task.id));
        if let Some(goal) = &task.goal {
            let max_p = goal_max_progress(goal).unwrap_or(1.0).max(1.0);
            let mut cur = saved.map_or(0.0, |s| s.progress);
            let mut comp = saved.is_some_and(|s| s.completed);
            if comp {
                cur = cur.max(max_p);
            }
            if cur >= max_p {
                comp = true;
            }
            goal_prog.insert(task.id.as_str(), (cur, max_p, comp));
        } else if let Some(cond) = &task.condition_goal {
            let (cur, max_p, cond_ok, _) =
                evaluate_condition_goal_progress(catalog, &req.profile, cond);
            let comp = cond_ok || saved.is_some_and(|s| s.completed);
            goal_prog.insert(
                task.id.as_str(),
                (if comp { max_p } else { cur }, max_p, comp),
            );
        } else {
            let comp = saved.is_some_and(|s| s.completed || s.trigger_met);
            goal_prog.insert(task.id.as_str(), (if comp { 1.0 } else { 0.0 }, 1.0, comp));
        }
    }

    // Propagate `LinkedTask` chains to fixed point
    let max_passes = tasks.len().max(1);
    for _ in 0..max_passes {
        let mut changed = false;
        for task in &tasks {
            let Some(linked_id) = task.linked_task.as_deref() else {
                continue;
            };
            if task.goal.is_none() {
                continue;
            }
            let Some(&(l_prog, l_max, l_comp)) = goal_prog.get(linked_id) else {
                continue;
            };
            let eff = if l_comp { l_prog.max(l_max) } else { l_prog };
            if let Some((prog, max_p, comp)) = goal_prog.get_mut(task.id.as_str())
                && eff > *prog
            {
                *prog = eff;
                if *prog >= *max_p {
                    *comp = true;
                }
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    // Tally points & rank thresholds
    let mut total_points: i64 = 0;
    let mut earned_points: i64 = 0;
    let mut completed_task_count = 0usize;
    for task in &tasks {
        let pts = catalog
            .mastery_guild_categories
            .get(&task.category)
            .map_or(1, |c| c.base_points);
        total_points += pts;
        let is_comp = goal_prog.get(task.id.as_str()).is_some_and(|&(_, _, c)| c);
        if is_comp {
            earned_points += pts;
            completed_task_count += 1;
        }
    }

    // Build sorted ranks + their associated MasteryGuildBonus rewards
    let mut raw_ranks: Vec<&mi2_data::MasteryGuildRank> = catalog
        .mastery_guild_ranks
        .values()
        .filter(|r| r.skill_id.as_deref() == Some(skill_id))
        .collect();
    raw_ranks.sort_by(|a, b| {
        a.point_percent_required
            .total_cmp(&b.point_percent_required)
            .then_with(|| a.id.cmp(&b.id))
    });

    // If profile has unlocked ranks recorded (e.g. from older save before per-task progress was stored),
    // ensure `earned_points` reflects at least the highest unlocked rank floor!
    if !has_saved_task_progress
        && let Some(unlocked_set) = req.profile.mastery_guild_ranks.get(skill_id)
    {
        for r in &raw_ranks {
            if unlocked_set.contains(&r.id) {
                let req_pts = ((total_points as f64) * r.point_percent_required).ceil() as i64;
                earned_points = earned_points.max(req_pts);
            }
        }
    }

    let all_ranks: Vec<MasteryRankSummary> = raw_ranks
        .iter()
        .map(|r| {
            let req_pts = ((total_points as f64) * r.point_percent_required).ceil() as i64;
            let unlocked =
                earned_points >= req_pts || req.profile.has_mastery_guild_rank(skill_id, &r.id);
            let mut reward_summaries: Vec<String> = Vec::new();
            for b in catalog.mastery_guild_bonuses.values() {
                let matches_rank = b.requirements.iter().any(|req_item| {
                    matches!(
                        &req_item.kind,
                        RequirementKind::MasteryGuildRank {
                            skill_id: bs,
                            rank_id: br
                        } if bs == skill_id && br == &r.id
                    )
                });
                if matches_rank {
                    reward_summaries.extend(format_bonus_rewards(catalog, b));
                }
            }
            MasteryRankSummary {
                id: r.id.clone(),
                display_name: r.display_name.clone(),
                point_percent_required: r.point_percent_required,
                required_points: req_pts,
                unlocked,
                reward_summaries,
            }
        })
        .collect();

    let current_rank = all_ranks.iter().rev().find(|r| r.unlocked).cloned();
    let target_rank = req
        .target_rank_id
        .as_deref()
        .and_then(|tid| all_ranks.iter().find(|r| r.id == tid).cloned())
        .or_else(|| all_ranks.iter().find(|r| !r.unlocked).cloned())
        .or_else(|| all_ranks.last().cloned());

    let points_needed = target_rank
        .as_ref()
        .map_or(0, |tr| (tr.required_points - earned_points).max(0));

    // 2. Precompute real 1:1 activity rates for all unlocked activities in this skill
    let min_thieving_success = req
        .min_thieving_success_chance
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let rates = precompute_skill_activity_rates(
        catalog,
        &req.profile,
        skill_id,
        req.use_bank_stock,
        min_thieving_success,
        cache,
        token,
    )?;

    // Helper: resolve root task ID of any `LinkedTask` chain (with cycle guard)
    let resolve_chain_root = |start_id: &str| -> String {
        let mut cur = start_id;
        let mut visited: BTreeSet<&str> = BTreeSet::new();
        visited.insert(cur);
        while let Some(t) = task_by_id.get(cur) {
            if let Some(prev) = t.linked_task.as_deref()
                && task_by_id.contains_key(prev)
                && visited.insert(prev)
            {
                cur = prev;
            } else {
                break;
            }
        }
        cur.to_string()
    };

    // Helper: score every incomplete (not yet committed) task at `eval_profile` using `eval_rates`.
    // Returns `(rows, xp_per_hr_per_row)`.
    let score_tasks_at_state = |eval_profile: &PlayerProfile,
                                eval_rates: &[ActivityRate],
                                cur_goal_prog: &HashMap<&str, (f64, f64, bool)>,
                                done_ids: &HashSet<String>,
                                include_locked_rows: bool|
     -> (Vec<MasteryRushTaskRow>, Vec<f64>) {
        let mut out_rows: Vec<MasteryRushTaskRow> = Vec::new();
        let mut out_xp: Vec<f64> = Vec::new();
        for task in &tasks {
            if done_ids.contains(&task.id) {
                continue;
            }
            let (cur_prog, max_prog, is_comp) = if let Some(cond) = &task.condition_goal {
                let (c, m, ok, _) = evaluate_condition_goal_progress(catalog, eval_profile, cond);
                let prev_entry = cur_goal_prog.get(task.id.as_str()).copied();
                let prev_prog = prev_entry.map_or(0.0, |(p, _, _)| p);
                let prev_comp = prev_entry.is_some_and(|(_, _, pc)| pc);
                let eff_prog = c.max(prev_prog).min(m);
                let comp = ok || prev_comp || eff_prog >= m;
                (if comp { m } else { eff_prog }, m, comp)
            } else {
                cur_goal_prog
                    .get(task.id.as_str())
                    .copied()
                    .unwrap_or((0.0, 1.0, false))
            };
            if is_comp {
                continue;
            }
            let remaining = (max_prog - cur_prog).max(0.0);
            let cat = catalog.mastery_guild_categories.get(&task.category);
            let cat_name = cat.map_or_else(
                || short_id(&task.category).to_string(),
                |c| c.display_name.clone(),
            );
            let points = cat.map_or(1, |c| c.base_points);

            let title = if let Some(goal) = &task.goal {
                describe_active_goal(catalog, goal)
            } else if let Some(cond) = &task.condition_goal {
                evaluate_condition_goal_progress(catalog, eval_profile, cond).3
            } else if let Some(desc) = task.custom_description.as_deref().filter(|d| {
                !d.trim().is_empty() && !d.contains("custom description for a custom task")
            }) {
                desc.trim().to_string()
            } else {
                short_id(&task.id).to_string()
            };

            let (rate_hr, best_act, status, lock_reason, detail) = match_task_to_best_activity(
                catalog,
                eval_profile,
                skill_id,
                task,
                remaining,
                eval_rates,
            );

            if status == MasteryTaskStatus::Locked && !include_locked_rows {
                continue;
            }

            let estimated_hours = if status == MasteryTaskStatus::Ready && rate_hr > 1e-6 {
                remaining / rate_hr
            } else {
                f64::INFINITY
            };
            let points_per_hour = if estimated_hours.is_finite() && estimated_hours > 1e-9 {
                points as f64 / estimated_hours
            } else {
                0.0
            };
            let hours_per_point = if estimated_hours.is_finite() && points > 0 {
                estimated_hours / points as f64
            } else {
                f64::INFINITY
            };

            let chain_root = if task.linked_task.is_some()
                || tasks
                    .iter()
                    .any(|other| other.linked_task.as_deref() == Some(task.id.as_str()))
            {
                Some(resolve_chain_root(&task.id))
            } else {
                None
            };

            out_xp.push(best_act.map_or(0.0, |a| a.xp_per_hr));
            out_rows.push(MasteryRushTaskRow {
                task_id: task.id.clone(),
                category_id: task.category.clone(),
                category_name: cat_name,
                points,
                title,
                detail,
                current_progress: cur_prog,
                target_progress: max_prog,
                remaining_progress: remaining,
                status,
                lock_reason,
                linked_chain_root_id: chain_root,
                best_activity_name: best_act.map(|a| a.display_name.clone()),
                best_activity_icon: best_act.map(|a| a.icon.clone()),
                best_activity_target: best_act.map(|a| a.target.clone()),
                priority_fish_name: best_act.and_then(|a| a.priority_fish_name.clone()),
                progress_per_hour: rate_hr,
                estimated_hours: if estimated_hours.is_finite() {
                    estimated_hours
                } else {
                    -1.0
                },
                incremental_hours: if estimated_hours.is_finite() {
                    estimated_hours
                } else {
                    -1.0
                },
                points_per_hour,
                hours_per_point: if hours_per_point.is_finite() {
                    hours_per_point
                } else {
                    -1.0
                },
                includes_upstream_crafting: best_act.is_some_and(|a| a.upstream_time_share > 0.01),
                upstream_time_share: best_act.map_or(0.0, |a| a.upstream_time_share),
                in_recommended_plan: false,
                cumulative_hours: 0.0,
                cumulative_points: 0,
                unlocked_at_level: None,
                level_after_step: None,
                xp_gained_during_step: 0.0,
                thieving_advisory: best_act.and_then(|a| a.thieving_advisory.clone()),
            });
        }
        (out_rows, out_xp)
    };

    // Helper: run exact Multiple-Choice DP Knapsack over Same-Spot Simultaneous Activity Groups
    // to minimize total hours needed to reach `need_pts`.
    type SpotGroupSteps = (f64, Vec<(usize, f64)>);
    let solve_spot_dp = |stage_rows: &[MasteryRushTaskRow],
                         need_pts: i64|
     -> (bool, Vec<SpotGroupSteps>) {
        if need_pts <= 0 {
            return (true, Vec::new());
        }
        let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (idx, r) in stage_rows.iter().enumerate() {
            if r.status != MasteryTaskStatus::Ready || r.estimated_hours < 0.0 {
                continue;
            }
            let gk = match r.best_activity_target.as_ref() {
                Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
                    recipe_id, ..
                })) => format!("act:Fishing:{recipe_id}"),
                Some(other) => serde_json::to_string(other)
                    .map(|k| format!("act:{k}"))
                    .unwrap_or_else(|_| r.task_id.clone()),
                None => r
                    .linked_chain_root_id
                    .clone()
                    .unwrap_or_else(|| r.task_id.clone()),
            };
            groups.entry(gk).or_default().push(idx);
        }

        let mut chain_options: Vec<Vec<(usize, f64, Vec<usize>)>> =
            Vec::with_capacity(groups.len());
        for (_, mut member_indices) in groups {
            member_indices.sort_by(|&a, &b| {
                stage_rows[a]
                    .estimated_hours
                    .total_cmp(&stage_rows[b].estimated_hours)
                    .then_with(|| stage_rows[a].task_id.cmp(&stage_rows[b].task_id))
            });
            let mut opts: Vec<(usize, f64, Vec<usize>)> = Vec::with_capacity(member_indices.len());
            let mut cum_pts = 0usize;
            let mut included = Vec::new();
            for ridx in member_indices {
                cum_pts += stage_rows[ridx].points.max(0) as usize;
                included.push(ridx);
                opts.push((cum_pts, stage_rows[ridx].estimated_hours, included.clone()));
            }
            chain_options.push(opts);
        }

        let need = need_pts as usize;
        let mut dp = vec![f64::INFINITY; need + 1];
        dp[0] = 0.0;
        let mut parent: Vec<Vec<Option<(usize, usize)>>> =
            vec![vec![None; need + 1]; chain_options.len()];

        for (g_idx, opts) in chain_options.iter().enumerate() {
            let prev_dp = dp.clone();
            for (p, &base_hrs) in prev_dp.iter().enumerate().take(need + 1) {
                if !base_hrs.is_finite() {
                    continue;
                }
                for (opt_idx, &(opt_pts, opt_hrs, _)) in opts.iter().enumerate() {
                    let next_p = (p + opt_pts).min(need);
                    let cand_hrs = base_hrs + opt_hrs;
                    if cand_hrs + 1e-9 < dp[next_p] {
                        dp[next_p] = cand_hrs;
                        parent[g_idx][next_p] = Some((p, opt_idx));
                    }
                }
            }
        }

        let reachable = dp[need].is_finite();
        let target_p = if reachable {
            need
        } else {
            (0..=need).rev().find(|&p| dp[p].is_finite()).unwrap_or(0)
        };

        let mut chosen_groups: Vec<(f64, Vec<(usize, f64)>)> = Vec::new();
        let mut cur_p = target_p;
        for g_idx in (0..chain_options.len()).rev() {
            if let Some((prev_p, opt_idx)) = parent[g_idx][cur_p] {
                let indices = &chain_options[g_idx][opt_idx].2;
                let mut prev_h = 0.0_f64;
                let mut group_steps: Vec<(usize, f64)> = Vec::with_capacity(indices.len());
                for &ridx in indices {
                    let h = stage_rows[ridx].estimated_hours.max(prev_h);
                    let inc = (h - prev_h).max(0.0);
                    prev_h = h;
                    group_steps.push((ridx, inc));
                }
                chosen_groups.push((prev_h, group_steps));
                cur_p = prev_p;
            }
        }

        // Sort spot bundles quickest-stop-first so you finish each spot cleanly without backtracking
        chosen_groups.sort_by(|a, b| {
            a.0.total_cmp(&b.0).then_with(|| {
                let ak =
                    a.1.first()
                        .map_or("", |(i, _)| stage_rows[*i].task_id.as_str());
                let bk =
                    b.1.first()
                        .map_or("", |(i, _)| stage_rows[*i].task_id.as_str());
                ak.cmp(bk)
            })
        });

        (reachable, chosen_groups)
    };

    // 3. Initial scoring at starting level (for `all_tasks` baseline + initially-ready tracking)
    let starting_skill_level = req.profile.skills.get(skill_id).map_or(1, |s| s.level);
    let starting_skill_xp = req
        .profile
        .skills
        .get(skill_id)
        .map_or(0.0, |s| s.xp.max(standard_xp_for_level(s.level)));

    let empty_done: HashSet<String> = HashSet::new();
    let (mut rows, initial_xp_rates) = score_tasks_at_state(
        &req.profile,
        &rates,
        &goal_prog,
        &empty_done,
        req.include_locked,
    );
    let initially_ready_ids: HashSet<String> = rows
        .iter()
        .filter(|r| r.status == MasteryTaskStatus::Ready)
        .map(|r| r.task_id.clone())
        .collect();

    // 4. Dynamic Level-Aware Multi-Stage Mastery Rush Solver:
    //    As each spot bundle is completed, simulate the exact XP & skill level gained during that
    //    step. Whenever leveling up unlocks new spots/recipes, unlocks new Mastery tasks, or
    //    passively completes a `Level` Mastery task, immediately credit any bonus Level tasks and
    //    re-solve the DP from the new higher level so faster newly-unlocked tasks jump into the
    //    optimal path automatically!
    let mut recommended_steps: Vec<MasteryRushTaskRow> = Vec::new();
    let mut total_rush_hours = 0.0_f64;
    let mut rush_points_gained: i64 = 0;
    let mut can_reach_target = points_needed == 0;
    let mut projected_skill_level = starting_skill_level;
    let mut mid_plan_unlocks_count = 0usize;

    if points_needed > 0 {
        let mut working_profile = req.profile.clone();
        let mut working_goal_prog = goal_prog.clone();
        let mut working_xp = starting_skill_xp;
        let mut working_level = starting_skill_level;
        let mut working_rates = rates;
        let mut working_activity_count = working_rates.len();
        let mut completed_in_plan: HashSet<String> = HashSet::new();
        let mut unlocked_at_level_map: HashMap<String, u32> = HashMap::new();
        let mut remaining_need = points_needed;
        let mut cum_h = 0.0_f64;
        let mut cum_pts: i64 = 0;

        for stage in 0..16 {
            if remaining_need <= 0 || token.is_cancelled() {
                break;
            }

            // On stages > 0 (after a level-up), auto-credit any `Level` ConditionGoal tasks
            // that were just satisfied passively by leveling up (0.0h bonus points!).
            if stage > 0 {
                for task in &tasks {
                    if remaining_need <= 0 || completed_in_plan.contains(&task.id) {
                        continue;
                    }
                    if goal_prog.get(task.id.as_str()).is_some_and(|&(_, _, c)| c) {
                        continue;
                    }
                    if let Some(cond) = &task.condition_goal
                        && cond.get("Type").and_then(serde_json::Value::as_str)
                            == Some("MelvorBase:Level")
                    {
                        let (_, max_p, ok, title) =
                            evaluate_condition_goal_progress(catalog, &working_profile, cond);
                        if ok {
                            let cat = catalog.mastery_guild_categories.get(&task.category);
                            let cat_name = cat.map_or_else(
                                || short_id(&task.category).to_string(),
                                |c| c.display_name.clone(),
                            );
                            let pts = cat.map_or(1, |c| c.base_points);
                            cum_pts += pts;
                            remaining_need = (remaining_need - pts).max(0);
                            completed_in_plan.insert(task.id.clone());
                            recommended_steps.push(MasteryRushTaskRow {
                                task_id: task.id.clone(),
                                category_id: task.category.clone(),
                                category_name: cat_name,
                                points: pts,
                                title,
                                detail: format!(
                                    "Reached Lv {working_level} passively while training"
                                ),
                                current_progress: max_p,
                                target_progress: max_p,
                                remaining_progress: 0.0,
                                status: MasteryTaskStatus::Ready,
                                lock_reason: None,
                                linked_chain_root_id: None,
                                best_activity_name: Some(format!("Level {working_level} Bonus")),
                                best_activity_icon: None,
                                best_activity_target: None,
                                priority_fish_name: None,
                                progress_per_hour: 0.0,
                                estimated_hours: 0.0,
                                incremental_hours: 0.0,
                                points_per_hour: 0.0,
                                hours_per_point: 0.0,
                                includes_upstream_crafting: false,
                                upstream_time_share: 0.0,
                                in_recommended_plan: true,
                                cumulative_hours: cum_h,
                                cumulative_points: cum_pts,
                                unlocked_at_level: Some(working_level),
                                level_after_step: Some(working_level),
                                xp_gained_during_step: 0.0,
                                thieving_advisory: None,
                            });
                        }
                    }
                }
                if remaining_need <= 0 {
                    can_reach_target = true;
                    break;
                }
            }

            let (mut stage_rows, stage_xp_rates) = if stage == 0 {
                (rows.clone(), initial_xp_rates.clone())
            } else {
                score_tasks_at_state(
                    &working_profile,
                    &working_rates,
                    &working_goal_prog,
                    &completed_in_plan,
                    true,
                )
            };

            if stage > 0 {
                for r in &stage_rows {
                    if r.status == MasteryTaskStatus::Ready
                        && !initially_ready_ids.contains(&r.task_id)
                    {
                        unlocked_at_level_map
                            .entry(r.task_id.clone())
                            .or_insert(working_level);
                    }
                }
            }

            let (stage_reachable, chosen_groups) = solve_spot_dp(&stage_rows, remaining_need);
            if chosen_groups.is_empty() {
                break;
            }

            let mut replanned = false;
            for (_bundle_h, group_steps) in chosen_groups {
                // Align Fishing Priority Fish inside this spot bundle
                let specific_fish_override: Option<(String, String)> =
                    group_steps.iter().find_map(|(ridx, _)| {
                        let row = &stage_rows[*ridx];
                        if row.title.starts_with("Obtain ")
                            && let Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
                                priority_product_id: Some(pid),
                                ..
                            })) = &row.best_activity_target
                            && let Some(fname) = &row.priority_fish_name
                            && row.title.contains(fname.as_str())
                        {
                            Some((pid.clone(), fname.clone()))
                        } else {
                            None
                        }
                    });

                let spot_xp_per_hr = group_steps
                    .iter()
                    .map(|(ridx, _)| stage_xp_rates[*ridx])
                    .fold(0.0_f64, f64::max);

                for (ridx, inc_h) in &group_steps {
                    let ridx = *ridx;
                    let inc_h = *inc_h;
                    if let Some((ref pid, ref fname)) = specific_fish_override
                        && !stage_rows[ridx].title.starts_with("Obtain ")
                    {
                        let mut updated = false;
                        if let Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
                            priority_product_id,
                            ..
                        })) = stage_rows[ridx].best_activity_target.as_mut()
                        {
                            *priority_product_id = Some(pid.clone());
                            updated = true;
                        }
                        if updated {
                            let old_name = stage_rows[ridx].priority_fish_name.clone();
                            stage_rows[ridx].priority_fish_name = Some(fname.clone());
                            if let Some(old) = old_name
                                && old != *fname
                            {
                                stage_rows[ridx].detail = stage_rows[ridx].detail.replace(
                                    &format!("Priority: {old}"),
                                    &format!("Priority: {fname}"),
                                );
                            }
                        }
                    }

                    let prev_step_lvl = working_level;
                    let step_xp_gain = if skill_id != "MelvorBase:Combat" && spot_xp_per_hr > 0.0 {
                        inc_h * spot_xp_per_hr
                    } else {
                        0.0
                    };
                    if step_xp_gain > 0.0 {
                        working_xp += step_xp_gain;
                        working_level = standard_level_from_xp(working_xp, 120).max(working_level);
                        if let Some(sp) = working_profile.skills.get_mut(skill_id) {
                            sp.xp = working_xp;
                            sp.level = working_level;
                        }
                    }

                    cum_h += inc_h;
                    cum_pts += stage_rows[ridx].points;
                    remaining_need = (remaining_need - stage_rows[ridx].points).max(0);
                    completed_in_plan.insert(stage_rows[ridx].task_id.clone());

                    // Carry forward simultaneous progress earned during `inc_h` onto all other
                    // incomplete tasks sharing this same activity/spot so pausing a bundle on a
                    // level-up NEVER double-counts progress!
                    if inc_h > 0.0
                        && let Some(ref committed_tgt) = stage_rows[ridx].best_activity_target
                    {
                        let same_spot = |other: &Option<ChainTarget>| -> bool {
                            match (committed_tgt, other.as_ref()) {
                                (
                                    ChainTarget::SkillAction(SkillActionTarget::Fishing {
                                        recipe_id: a,
                                        ..
                                    }),
                                    Some(ChainTarget::SkillAction(SkillActionTarget::Fishing {
                                        recipe_id: b,
                                        ..
                                    })),
                                ) => a == b,
                                (a, Some(b)) => a == b,
                                _ => false,
                            }
                        };
                        for other_row in &stage_rows {
                            if completed_in_plan.contains(&other_row.task_id)
                                || other_row.progress_per_hour <= 1e-6
                            {
                                continue;
                            }
                            if same_spot(&other_row.best_activity_target)
                                && let Some((prog, max_p, _)) =
                                    working_goal_prog.get_mut(other_row.task_id.as_str())
                            {
                                *prog = (*prog + inc_h * other_row.progress_per_hour).min(*max_p);
                            }
                        }
                    }

                    let mut step_row = stage_rows[ridx].clone();
                    step_row.in_recommended_plan = true;
                    step_row.incremental_hours = inc_h;
                    step_row.cumulative_hours = cum_h;
                    step_row.cumulative_points = cum_pts;
                    step_row.unlocked_at_level =
                        unlocked_at_level_map.get(&step_row.task_id).copied();
                    step_row.xp_gained_during_step = step_xp_gain;
                    step_row.level_after_step = Some(working_level);
                    if step_row.unlocked_at_level.is_some() {
                        mid_plan_unlocks_count += 1;
                    }
                    recommended_steps.push(step_row);

                    if remaining_need <= 0 {
                        can_reach_target = true;
                        break;
                    }

                    // Did leveling up on this task unlock new spots/recipes or Level tasks?
                    // Check immediately so we don't spend hours on slower tasks when a brand-new
                    // Novice/Easy spot just became unlocked!
                    if working_level > prev_step_lvl {
                        let prev_eligible_count = working_rates
                            .iter()
                            .filter(|a| {
                                a.thieving_advisory
                                    .as_ref()
                                    .is_none_or(|adv| adv.meets_threshold)
                            })
                            .count();
                        let next_rates = precompute_skill_activity_rates(
                            catalog,
                            &working_profile,
                            skill_id,
                            req.use_bank_stock,
                            min_thieving_success,
                            cache,
                            token,
                        )?;
                        let next_eligible_count = next_rates
                            .iter()
                            .filter(|a| {
                                a.thieving_advisory
                                    .as_ref()
                                    .is_none_or(|adv| adv.meets_threshold)
                            })
                            .count();
                        let unlocked_new_activity = next_rates.len() > working_activity_count
                            || next_eligible_count > prev_eligible_count;
                        let unlocked_level_task = tasks.iter().any(|t| {
                            !completed_in_plan.contains(&t.id)
                                && !goal_prog.get(t.id.as_str()).is_some_and(|&(_, _, c)| c)
                                && t.condition_goal.as_ref().is_some_and(|c| {
                                    c.get("Type").and_then(serde_json::Value::as_str)
                                        == Some("MelvorBase:Level")
                                        && evaluate_condition_goal_progress(
                                            catalog,
                                            &working_profile,
                                            c,
                                        )
                                        .2
                                })
                        });
                        working_activity_count = next_rates.len();
                        working_rates = next_rates;
                        if unlocked_new_activity || unlocked_level_task {
                            replanned = true;
                            break;
                        }
                    }
                }

                if remaining_need <= 0 || replanned {
                    break;
                }
            }

            if remaining_need <= 0 {
                can_reach_target = true;
                break;
            }
            if !replanned {
                // If we still need more points and exhausted currently unlocked tasks, check if
                // training the fastest XP/hr activity to the next skill-unlock level opens new
                // Mastery tasks!
                let next_unlock_lvl =
                    find_next_skill_unlock_level(catalog, skill_id, working_level);
                let best_xp_act = working_rates
                    .iter()
                    .filter(|a| {
                        a.xp_per_hr > 1e-6
                            && a.is_safe_combat
                            && a.thieving_advisory
                                .as_ref()
                                .is_none_or(|adv| adv.meets_threshold)
                    })
                    .max_by(|a, b| a.xp_per_hr.total_cmp(&b.xp_per_hr));
                if let (Some(target_lvl), Some(xp_act)) = (next_unlock_lvl, best_xp_act)
                    && skill_id != "MelvorBase:Combat"
                {
                    let target_xp = standard_xp_for_level(target_lvl);
                    let xp_needed = (target_xp - working_xp).max(0.0);
                    let bridge_h = xp_needed / xp_act.xp_per_hr;
                    if bridge_h.is_finite() && bridge_h > 0.0 && bridge_h <= 200.0 {
                        cum_h += bridge_h;
                        working_xp = target_xp;
                        working_level = target_lvl;
                        if let Some(sp) = working_profile.skills.get_mut(skill_id) {
                            sp.xp = working_xp;
                            sp.level = working_level;
                        }
                        recommended_steps.push(MasteryRushTaskRow {
                            task_id: format!("level_bridge:{skill_id}:{target_lvl}"),
                            category_id: "LevelBridge".to_string(),
                            category_name: "Level Up".to_string(),
                            points: 0,
                            title: format!(
                                "Train to {skill_name} Lv {target_lvl} (unlocks new tasks)"
                            ),
                            detail: format!(
                                "{} ({:.0} XP/hr)",
                                xp_act.display_name, xp_act.xp_per_hr
                            ),
                            current_progress: f64::from(working_level.saturating_sub(1)),
                            target_progress: f64::from(target_lvl),
                            remaining_progress: 1.0,
                            status: MasteryTaskStatus::Ready,
                            lock_reason: None,
                            linked_chain_root_id: None,
                            best_activity_name: Some(xp_act.display_name.clone()),
                            best_activity_icon: Some(xp_act.icon.clone()),
                            best_activity_target: Some(xp_act.target.clone()),
                            priority_fish_name: xp_act.priority_fish_name.clone(),
                            progress_per_hour: xp_act.xp_per_hr,
                            estimated_hours: bridge_h,
                            incremental_hours: bridge_h,
                            points_per_hour: 0.0,
                            hours_per_point: -1.0,
                            includes_upstream_crafting: xp_act.upstream_time_share > 0.01,
                            upstream_time_share: xp_act.upstream_time_share,
                            in_recommended_plan: true,
                            cumulative_hours: cum_h,
                            cumulative_points: cum_pts,
                            unlocked_at_level: None,
                            level_after_step: Some(target_lvl),
                            xp_gained_during_step: xp_needed,
                            thieving_advisory: xp_act.thieving_advisory.clone(),
                        });
                        working_rates = precompute_skill_activity_rates(
                            catalog,
                            &working_profile,
                            skill_id,
                            req.use_bank_stock,
                            min_thieving_success,
                            cache,
                            token,
                        )?;
                        working_activity_count = working_rates.len();
                        continue;
                    }
                }
                can_reach_target = stage_reachable && remaining_need <= 0;
                break;
            }
        }

        projected_skill_level = working_level;
        total_rush_hours = cum_h;
        rush_points_gained = cum_pts;

        // Sync recommended-plan flags & mid-plan unlock metadata back onto `rows` (`all_tasks`)
        let step_by_id: HashMap<&str, &MasteryRushTaskRow> = recommended_steps
            .iter()
            .map(|s| (s.task_id.as_str(), s))
            .collect();
        for r in &mut rows {
            if let Some(step) = step_by_id.get(r.task_id.as_str()) {
                r.in_recommended_plan = true;
                r.incremental_hours = step.incremental_hours;
                r.cumulative_hours = step.cumulative_hours;
                r.cumulative_points = step.cumulative_points;
                r.unlocked_at_level = step.unlocked_at_level;
                r.level_after_step = step.level_after_step;
                r.xp_gained_during_step = step.xp_gained_during_step;
                if r.status == MasteryTaskStatus::Locked && step.unlocked_at_level.is_some() {
                    r.status = MasteryTaskStatus::Ready;
                    r.estimated_hours = step.estimated_hours;
                    r.points_per_hour = step.points_per_hour;
                    r.hours_per_point = step.hours_per_point;
                    r.detail = step.detail.clone();
                    r.best_activity_name = step.best_activity_name.clone();
                    r.best_activity_icon = step.best_activity_icon.clone();
                    r.best_activity_target = step.best_activity_target.clone();
                    r.priority_fish_name = step.priority_fish_name.clone();
                }
            }
        }
    }

    // Sort `all_tasks`: Ready first (fastest ETA -> highest pts/hr), then ManualOrRng, then Locked
    rows.sort_by(|a, b| {
        let rank_status = |s: MasteryTaskStatus| match s {
            MasteryTaskStatus::Ready => 0,
            MasteryTaskStatus::ManualOrRng => 1,
            MasteryTaskStatus::Locked => 2,
        };
        rank_status(a.status)
            .cmp(&rank_status(b.status))
            .then_with(|| {
                let ah = if a.estimated_hours >= 0.0 {
                    a.estimated_hours
                } else {
                    f64::INFINITY
                };
                let bh = if b.estimated_hours >= 0.0 {
                    b.estimated_hours
                } else {
                    f64::INFINITY
                };
                ah.total_cmp(&bh)
            })
            .then_with(|| b.points.cmp(&a.points))
            .then_with(|| a.task_id.cmp(&b.task_id))
    });

    let earned_percent = if total_points > 0 {
        (earned_points as f64 / total_points as f64) * 100.0
    } else {
        100.0
    };

    Ok(MasteryRushReport {
        skill_id: skill_id.to_string(),
        skill_name,
        total_points,
        earned_points,
        earned_percent,
        completed_task_count,
        total_task_count: tasks.len(),
        has_saved_task_progress,
        current_rank,
        target_rank,
        all_ranks,
        points_needed,
        can_reach_target,
        total_rush_hours,
        rush_points_gained,
        starting_skill_level,
        projected_skill_level,
        mid_plan_unlocks_count,
        recommended_steps,
        all_tasks: rows,
    })
}
