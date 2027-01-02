use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::raw::RawTypedData;
use mi2_data::requirements::{
    MAX_LIVE_SKILL_LEVEL, RequirementKind, evaluate_requirements,
    evaluate_requirements_with_lookup, parse_requirements,
};
use mi2_data::{GameCatalog, MasteryGuildBonus, MasteryGuildTask};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chain::{
    CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator, probes::ProbeBook,
    simulate_chain_trial,
};
use crate::combat::{CombatSimConfig, CombatTarget, MicroBracketCache, build_encounter_summary};
use crate::passive::{
    PassiveDemand, PassiveSlotRef, PassiveTarget, PassiveTrialOutcome, SlotPartitionPlan,
    partition_passive_slots, passive_rate_horizon, simulate_passive_trial,
};
use crate::runner::{SimError, SimJobToken};
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopCondition,
    agility_technique_xp_for_level, simulate_skill_trial, standard_level_from_xp,
    standard_xp_for_level,
};
use crate::stats::{
    ModifierContext, TICK_INTERVAL_MS, aggregate_stats, combine_group_a, combine_group_b,
    combine_group_c, ms_to_ticks, ticks_to_ms,
};
use crate::thieving_advisor::{ThievingSafetyAdvisory, evaluate_thieving_advisory};

mod bridge;
mod finite_consumables;
mod gear;
mod hunts;
mod matchup;
mod overgrowth;
mod payout;
pub(crate) mod projections;
mod ranching;
pub(crate) mod supplies;
#[cfg(test)]
mod tests;
pub(crate) mod training;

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasteryBankInput {
    pub item_id: String,
    pub item_name: String,
    pub icon: String,
    pub qty_needed: u64,
    pub qty_from_bank: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasteryPrepStep {
    pub item_id: String,
    pub item_name: String,
    pub icon: String,
    pub source_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_name: Option<String>,
    /// `"cook"` | `"craft"` | `"gather"` | `"shop"` | `"passive"` | `"combat"` | `"bank"`
    pub kind: String,
    pub qty_needed: u64,
    pub qty_from_bank: u64,
    pub qty_to_produce: u64,
    pub hours: f64,
    pub is_passive: bool,
    pub gp_cost: f64,
    pub depth: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_item_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ChainTarget>,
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
    #[serde(skip)]
    pub(crate) supply_bill: supplies::Bill,
    pub includes_upstream_crafting: bool,
    pub upstream_time_share: f64,
    #[serde(default)]
    pub active_hours: f64,
    #[serde(default)]
    pub prep_hours: f64,
    #[serde(default)]
    pub bank_inputs: Vec<MasteryBankInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub carryover_inputs: Vec<MasteryBankInput>,
    #[serde(default)]
    pub prep_steps: Vec<MasteryPrepStep>,
    #[serde(skip)]
    pub(crate) base_detail: String,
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

/// An unearned condition, never a scheduled task or a projected bonus.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryPetTask {
    pub pet_id: String,
    pub pet_name: String,
    pub points: i64,
    pub required_for_target: bool,
    pub projected_xp: f64,
    /// Limit for many small independent XP gains. Absent when the installed
    /// trigger is conditional, unknown or tied to another skill.
    pub estimated_chance: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MasteryRushReport {
    /// Coherent input sets for blocked activities, for the goal planner only.
    #[serde(skip)]
    pub(crate) blocked_inputs: BTreeSet<Vec<String>>,
    /// Net starting bank and currency quantities spent by this rush, for the goal planner only.
    #[serde(skip)]
    pub(crate) starting_bank_spent: BTreeMap<String, u64>,
    pub skill_id: String,
    pub skill_name: String,
    pub total_points: i64,
    pub earned_points: i64,
    pub earned_percent: f64,
    pub completed_task_count: usize,
    pub total_task_count: usize,
    pub has_saved_task_progress: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_pets: Vec<MasteryPetTask>,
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

#[derive(Debug, Clone, Default)]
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
    combat_counters: BTreeMap<String, f64>,
    enemy_kills_per_hr: BTreeMap<String, f64>,
    other_xp_per_hr: BTreeMap<String, f64>,
    encounters: Vec<matchup::Encounter>,
    action_setup: Option<SkillLoadout>,
    inputs: supplies::Inputs,
    passive: Option<std::sync::Arc<(SlotPartitionPlan, u64)>>,
    passive_result: Option<std::sync::Arc<PassiveTrialOutcome>>,
    batch_hours: Option<f64>,
    preserved_per_hr: HashMap<String, f64>,
    ranching_stats_per_hr: HashMap<String, f64>,
    is_safe_combat: bool,
    actions_per_hr: f64,
    outputs_per_hr: f64,
    payouts: payout::Payouts,
    steps_per_hr: f64,
    xp_per_hr: f64,
    journal_xp_per_hr: f64,
    value_per_hr: f64,
    preservation_per_hr: f64,
    woodcutting_damage_per_hr: f64,
    instant_or_skip_per_hr: f64,
    // Ordered reductions keep prices identical across workers and processes.
    items_per_hr: BTreeMap<String, f64>,
    astrology_knowledge_per_hr: f64,
    astrology_events_per_hr: HashMap<String, f64>,
    agility_technique_xp_per_hr: HashMap<String, f64>,
    thieving_advisory: Option<ThievingSafetyAdvisory>,
}

impl ActivityRate {
    fn earns_item_statistic(&self, stat: &str) -> bool {
        let skill = match &self.target {
            ChainTarget::SkillAction(t) => t.skill_id(),
            ChainTarget::Passive(t) => t.skill_id(),
            ChainTarget::Combat(_) => "MelvorBase:Combat",
            _ => return false,
        };
        crate::skills::earns_item_statistic(stat, skill)
    }
}

pub(crate) fn support_checkpoint(skill: &str, level: u32) -> u32 {
    // Herblore action upgrades start at 15, with additional tiers at 40,
    // 70, 85 and 95. Potion unlocks also fall between ten-level bands.
    if matches!(skill, "MelvorBase:Herblore" | "MelvorBase:Cooking") {
        level / 5
    } else {
        level / 10
    }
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
    crate::stats::populate_profile_bonus_events(&mut ctx, profile, Some(skill_id));
    ctx
}

/// Mean of a clamped inclusive quantity roll. Only Thieving applies fortune.
fn expected_drop_qty(min_q: i64, max_q: i64, fortune: f64, doubling_chance: f64) -> f64 {
    let hi = max_q.max(min_q);
    let mult = 1.0 + fortune / 100.0;
    let count = (hi as i128 - min_q as i128 + 1) as f64;
    let avg_post_fortune = if fortune == 0.0 {
        // The inclusive roll is clamped after drawing, including zero-quantity entries.
        let first = min_q.max(2);
        let n = (hi as i128 - first as i128 + 1).max(0) as f64;
        1.0 + n * (first as f64 + hi as f64 - 2.0) / (2.0 * count)
    } else {
        (min_q..=hi)
            .map(|q| (q.max(1) as f64 * mult).floor().max(0.0))
            .sum::<f64>()
            / count
    };
    avg_post_fortune * (1.0 + doubling_chance.clamp(0.0, 1.0))
}

fn add_thieving_table_expected(
    table: &[mi2_data::WeightedItemDrop],
    opportunities_per_hr: f64,
    rolls_per_hr: f64,
    fortune: f64,
    doubling_chance: f64,
    items_per_hr: &mut HashMap<String, f64>,
    mut payouts: Option<&mut payout::Payouts>,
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
            expected_drop_qty(d.min_quantity, d.max_quantity, fortune, doubling_chance);
        let events = rolls_per_hr * (w / total_w);
        let rate = events * expected_qty;
        if let Some(p) = payouts.as_deref_mut() {
            p.add_roll(
                &d.item_id,
                opportunities_per_hr,
                events,
                [d.min_quantity, d.max_quantity],
                [doubling_chance, 0.],
                |q| (q.max(1) as f64 * (1. + fortune / 100.)).floor() as usize,
            );
        }
        if rate > 0.0 {
            *items_per_hr.entry(d.item_id.clone()).or_insert(0.0) += rate;
        }
    }
}

/// Sorted, first-match cumulative rolls used by Cooking and Herblore.
fn cumulative_products(
    products: &[mi2_data::ChanceItemQty],
) -> impl Iterator<Item = (&mi2_data::ChanceItemQty, f64)> {
    let mut sorted: Vec<_> = products.iter().collect();
    sorted.sort_by(|a, b| a.chance.total_cmp(&b.chance));
    let mut acc = 0.0_f64;
    sorted.into_iter().map(move |p| {
        let before = acc.clamp(0.0, 1.0);
        acc += p.chance;
        (p, acc.clamp(0.0, 1.0) - before)
    })
}

/// Integrate the triangular mean of the two independent journal stat rolls.
fn hunting_expected_primary_qty(
    base_qty: u64,
    lvl_bonus: f64,
    doubling_chance: f64,
    rare_species_prob: f64,
) -> f64 {
    let d = doubling_chance.clamp(0.0, 1.0);
    let r = rare_species_prob.clamp(0.0, 1.0);
    let expected = |mult: u64| {
        // floor(mult * max(1, base * stat)) has a guaranteed minimum of mult.
        // Sum survival probabilities at every remaining integer threshold.
        let scale = base_qty as f64 * mult as f64;
        let lo = 0.5 + lvl_bonus;
        let hi = lo + 0.8;
        let first = mult.max((scale * lo).floor() as u64);
        let mut mean = first as f64;
        for k in first + 1..=(scale * hi).floor() as u64 {
            let u = (k as f64 / scale - lo) / 0.8;
            mean += if u <= 0.5 {
                1.0 - 2.0 * u * u
            } else {
                2.0 * (1.0 - u).powi(2)
            };
        }
        mean
    };
    (1.0 - d) * (1.0 - r) * expected(1)
        + (d * (1.0 - r) + r * (1.0 - d)) * expected(2)
        + d * r * expected(4)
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
        let avg_qty = expected_drop_qty(
            ev.base_quantity,
            ev.base_quantity.saturating_add(max_bonus as i64),
            0.0,
            0.0,
        );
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

#[cfg(test)]
mod analytical_tests;

pub(crate) fn stable_analytical_probe(
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
) -> bool {
    !profile
        .woodcutting_overgrowth
        .get(sa.target_id())
        .is_some_and(|stacks| stacks.values().any(|&n| n > 0))
        && stable_bonuses(profile, loadout, sa, res)
}

fn bonus_event_expired(
    profile: &PlayerProfile,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
) -> bool {
    profile
        .active_astrology_bonus_event
        .as_ref()
        .is_some_and(|a| {
            a.is_activated && a.charges_left > 0 && res.final_active_astrology_bonus_event.is_none()
        })
        || profile
            .active_rare_bonus_events
            .get(sa.skill_id())
            .is_some_and(|a| {
                a.is_activated && a.charges_left > 0 && res.final_active_rare_bonus_event.is_none()
            })
}

fn stable_consumables_and_mode(
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
) -> bool {
    let depleted = loadout
        .bait
        .iter()
        .chain(&loadout.potion)
        .chain(&loadout.food)
        .chain(&loadout.trap)
        .chain(loadout.extra_consumables.values())
        .any(|slot| {
            let used = res
                .consumables_consumed
                .get(&slot.item_id)
                .copied()
                .unwrap_or_default();
            slot.enabled
                && slot.depletion_mode == mi2_data::profile::DepletionMode::Deplete
                && used > 0
                && used
                    >= slot
                        .quantity_override
                        .unwrap_or_else(|| profile.owned_pool.consumable_quantity(&slot.item_id))
        })
        || loadout.toolbelt.iter().any(|(slot_id, item_id)| {
            if loadout
                .potion
                .as_ref()
                .is_some_and(|p| p.item_id == *item_id)
                || loadout.extra_consumables.contains_key(slot_id)
                || loadout
                    .extra_consumables
                    .values()
                    .any(|c| c.item_id == *item_id)
            {
                return false;
            }
            let used = res
                .consumables_consumed
                .get(item_id)
                .copied()
                .unwrap_or_default();
            used > 0 && used >= profile.owned_pool.consumable_quantity(item_id)
        });
    let alternate = matches!(
        sa,
        SkillActionTarget::Artisan {
            alternative_reward_mode_id: Some(_),
            ..
        }
    );
    !(depleted || alternate)
}

fn stable_bonuses(
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
) -> bool {
    !bonus_event_expired(profile, sa, res) && stable_consumables_and_mode(profile, loadout, sa, res)
}

/// Expected loot conditional on simulated opportunities in a frozen snapshot.
/// Use elapsed hours for hourly rates or h = 1 for probe totals. Mixed bonus
/// states and alternate Artisan rewards use observed quantities instead.
pub(crate) fn compute_analytical_skill_rates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
    h: f64,
    time_scale: f64,
) -> (HashMap<String, f64>, HashMap<String, f64>, f64, f64) {
    analytical_rates(catalog, profile, loadout, sa, res, (h, time_scale), None)
}

fn analytical_rates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    sa: &SkillActionTarget,
    res: &SkillTrialOutcome,
    (h, time_scale): (f64, f64),
    mut payouts: Option<&mut payout::Payouts>,
) -> (HashMap<String, f64>, HashMap<String, f64>, f64, f64) {
    let loadout_cow = crate::skills::thieving::strip_zero_stock_bare_toolbelt_consumables(
        catalog, profile, loadout,
    );
    let loadout = loadout_cow.as_ref();
    let mut items_per_hr: HashMap<String, f64> = HashMap::new();
    let mut astrology_events_per_hr: HashMap<String, f64> = HashMap::new();
    let mut instant_or_skip_per_hr = 0.0_f64;
    let woodcutting_damage_per_hr = (res.woodcutting_damage_dealt as f64 / h) * time_scale;
    let actions_hr = (res.actions_completed as f64 / h) * time_scale;
    let steps_hr = (res.sub_actions_performed as f64 / h) * time_scale;

    let bare_tb_consumable_depleted = loadout.toolbelt.iter().any(|(slot_id, item_id)| {
        if loadout
            .potion
            .as_ref()
            .is_some_and(|p| p.item_id == *item_id)
            || loadout.extra_consumables.contains_key(slot_id)
            || loadout
                .extra_consumables
                .values()
                .any(|c| c.item_id == *item_id)
        {
            return false;
        }
        let is_consumable = catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.toolbelt.as_ref())
            .is_some_and(|tb| !tb.consumes_on.is_empty());
        if !is_consumable {
            return false;
        }
        let used = res
            .consumables_consumed
            .get(item_id)
            .copied()
            .unwrap_or_default();
        used > 0 && used >= profile.owned_pool.consumable_quantity(item_id)
    });

    let stable = if let Some(p) = payouts.as_deref_mut() {
        // The mastery scorer prices the charged prefix separately. Generic
        // callers have only a single rate and use observed mixed quantities.
        p.overgrowth = overgrowth::Projection::from_probe(profile, sa, res, h);
        stable_bonuses(profile, loadout, sa, res)
    } else {
        stable_analytical_probe(profile, loadout, sa, res)
    };
    let mut post_expiry_profile_owned: Option<PlayerProfile> = None;
    let only_bonus_expired_astrology = matches!(sa, SkillActionTarget::Astrology { .. })
        && !bare_tb_consumable_depleted
        && !stable
        && bonus_event_expired(profile, sa, res)
        && stable_consumables_and_mode(profile, loadout, sa, res);
    if only_bonus_expired_astrology {
        let mut p = profile.clone();
        p.active_astrology_bonus_event = res.final_active_astrology_bonus_event.clone();
        if let Some(ev) = res.final_active_rare_bonus_event.clone() {
            p.active_rare_bonus_events
                .insert(sa.skill_id().to_string(), ev);
        } else {
            p.active_rare_bonus_events.remove(sa.skill_id());
        }
        post_expiry_profile_owned = Some(p);
    }
    let profile = post_expiry_profile_owned.as_ref().unwrap_or(profile);
    if bare_tb_consumable_depleted || (!stable && !only_bonus_expired_astrology) {
        if let Some(p) = payouts {
            p.catches_per_hour = res.fishing_catches as f64 / h * time_scale;
            p.sacrificed_per_hour = res
                .sacrificed_products
                .iter()
                .map(|(id, n)| (id.clone(), *n as f64 / h * time_scale))
                .collect();
        }
        // No per-phase roll counts survive in SkillTrialOutcome.
        for (id, qty) in res.items_produced.iter().chain(&res.byproducts_produced) {
            *items_per_hr.entry(id.clone()).or_default() += *qty as f64 / h * time_scale;
        }
        for (id, count) in &res.astrology_events_triggered {
            astrology_events_per_hr.insert(id.clone(), *count as f64 / h * time_scale);
        }
        let procs =
            res.artisan_steps_skipped + res.woodcutting_instant_cuts + res.mining_early_breaks;
        return (
            items_per_hr,
            astrology_events_per_hr,
            procs as f64 / h * time_scale,
            woodcutting_damage_per_hr,
        );
    }
    match sa {
        SkillActionTarget::Thieving { recipe_id } => {
            if let Some(recipe) = catalog.thieving_recipes.get(recipe_id) {
                let eval_thieving = |r: &mi2_data::ThievingRecipe| {
                    let mut ctx = analytical_base_ctx(profile, "MelvorBase:Thieving")
                        .with_recipe(&r.id)
                        .with_category(&r.category)
                        .with_location(&r.category);
                    ctx.recipe_type = r.recipe_type.clone();
                    let stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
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
                    let same_area = stats
                        .component_value("MelvorBase:ThievingAction", "SameAreaPickpocketChance")
                        .clamp(0.0, 1.0);
                    (
                        success_chance,
                        common_chance,
                        rare_chance,
                        fortune,
                        doubling,
                        same_area,
                    )
                };
                let (_, common_c, rare_c, fortune, doubling, same_area) = eval_thieving(recipe);
                // Stuns consume time but are not attempts. Failures do not roll loot.
                // Stage skips and unfinished heists are already reflected in these counts.
                let succ_hr =
                    res.sub_actions_performed.saturating_sub(res.failures) as f64 / h * time_scale;
                let comp_hr = actions_hr;

                add_thieving_table_expected(
                    &recipe.common_drop_table,
                    succ_hr,
                    succ_hr * common_c,
                    fortune,
                    doubling,
                    &mut items_per_hr,
                    payouts.as_deref_mut(),
                );
                add_thieving_table_expected(
                    &recipe.rare_drop_table,
                    succ_hr,
                    succ_hr * rare_c,
                    fortune,
                    doubling,
                    &mut items_per_hr,
                    payouts.as_deref_mut(),
                );
                add_thieving_table_expected(
                    &recipe.completion_drop_table,
                    comp_hr,
                    comp_hr,
                    fortune,
                    doubling,
                    &mut items_per_hr,
                    payouts.as_deref_mut(),
                );

                if same_area > 0.0 && succ_hr > 0.0 {
                    let synced_profile: std::borrow::Cow<'_, PlayerProfile> =
                        if profile.skill_loadouts.get("MelvorBase:Thieving") == Some(loadout) {
                            std::borrow::Cow::Borrowed(profile)
                        } else {
                            let mut p = profile.clone();
                            p.skill_loadouts
                                .insert("MelvorBase:Thieving".into(), loadout.clone());
                            std::borrow::Cow::Owned(p)
                        };
                    let req_profile = synced_profile.as_ref();
                    for other in catalog.thieving_recipes.values() {
                        if other.id == recipe.id
                            || other.category != recipe.category
                            || other.recipe_type != recipe.recipe_type
                        {
                            continue;
                        }
                        if !evaluate_requirements(&other.requirements, req_profile, catalog)
                            .is_unlocked()
                            || !evaluate_requirements(
                                &other.access_requirements,
                                req_profile,
                                catalog,
                            )
                            .is_unlocked()
                            || !evaluate_requirements(
                                &other.display_requirements,
                                req_profile,
                                catalog,
                            )
                            .is_unlocked()
                        {
                            continue;
                        }
                        let (o_succ, o_common, o_rare, o_fort, o_dbl, _) = eval_thieving(other);
                        let extra_succ_hr = succ_hr * same_area * o_succ;
                        add_thieving_table_expected(
                            &other.common_drop_table,
                            succ_hr,
                            extra_succ_hr * o_common,
                            o_fort,
                            o_dbl,
                            &mut items_per_hr,
                            payouts.as_deref_mut(),
                        );
                        add_thieving_table_expected(
                            &other.rare_drop_table,
                            succ_hr,
                            extra_succ_hr * o_rare,
                            o_fort,
                            o_dbl,
                            &mut items_per_hr,
                            payouts.as_deref_mut(),
                        );
                    }
                }
            }
        }
        SkillActionTarget::Woodcutting { recipe_id } => {
            if let Some(recipe) = catalog.woodcutting_recipes.get(recipe_id) {
                let yields = |effects, mut payouts: Option<&mut payout::Payouts>| {
                    let mut items_per_hr = HashMap::new();
                    let mut ctx = analytical_base_ctx(profile, "MelvorBase:Woodcutting")
                        .with_recipe(&recipe.id);
                    if let Some(cat) = &recipe.category {
                        ctx = ctx.with_category(cat);
                    }
                    ctx.subcategory_id = recipe.subcategory.clone();
                    ctx.active_overgrowth_effects = effects;
                    let stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                    let flat_qty = stats
                        .component_value("MelvorBase:WoodcuttingAction", "FlatProductQuantity");
                    let product_qty =
                        (recipe.product.quantity + flat_qty.trunc() as i64).max(1) as f64;
                    let doubling = stats
                        .component_value("MelvorBase:WoodcuttingAction", "DoublingChance")
                        .clamp(0.0, 1.0);
                    if let Some(p) = payouts.as_deref_mut() {
                        p.add(&recipe.product.item_id, actions_hr, product_qty, doubling);
                    }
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
                        let pct_c = item_stats.component_value(
                            "MelvorBase:WoodcuttingAction",
                            "PercentOnHitItemChance",
                        );
                        let flat_q = item_stats.component_value(
                            "MelvorBase:WoodcuttingAction",
                            "FlatOnHitItemQuantity",
                        );
                        let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
                        let qty = (entry.quantity + flat_q.trunc() as i64).max(0) as f64;
                        if chance > 0.0 && qty > 0.0 {
                            if let Some(p) = payouts.as_deref_mut() {
                                p.add_at_rate(
                                    &entry.item_id,
                                    Some(steps_hr),
                                    steps_hr * chance,
                                    qty,
                                    doubling,
                                );
                            }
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
                        let pct_c = item_stats.component_value(
                            "MelvorBase:WoodcuttingAction",
                            "PercentOnCutItemChance",
                        );
                        let flat_q = item_stats.component_value(
                            "MelvorBase:WoodcuttingAction",
                            "FlatOnCutItemQuantity",
                        );
                        let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
                        let qty = (entry.quantity + flat_q.trunc() as i64).max(0) as f64;
                        if chance > 0.0 && qty > 0.0 {
                            if let Some(p) = payouts.as_deref_mut() {
                                p.add(&entry.item_id, actions_hr * chance, qty, doubling);
                            }
                            *items_per_hr.entry(entry.item_id.clone()).or_insert(0.0) +=
                                actions_hr * chance * qty * (1.0 + doubling);
                        }
                    }
                    items_per_hr
                };
                items_per_hr = yields(vec![], payouts.as_deref_mut());
                if let Some(projection) = payouts.as_mut().and_then(|p| p.overgrowth.as_mut())
                    && let Some(charges) = profile.woodcutting_overgrowth.get(recipe_id)
                {
                    let active = charges
                        .iter()
                        .filter(|(_, n)| **n > 0)
                        .map(|(id, _)| id.clone())
                        .collect();
                    let mut charged_payouts = payout::Payouts::default();
                    for (id, charged) in yields(active, Some(&mut charged_payouts)) {
                        let extra = charged - items_per_hr.get(&id).copied().unwrap_or_default();
                        if extra > 0. {
                            projection.extra.insert(id, extra);
                        }
                    }
                    if !projection.extra.is_empty() {
                        projection.charged_payouts = Some(Box::new(charged_payouts));
                    }
                }

                // Remaining HP before each hit determines eligibility.
                instant_or_skip_per_hr = res.woodcutting_instant_cuts as f64 / h * time_scale;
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
                let stats = crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);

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

                if add_qty_chance == 0.
                    && shatter_chance == 0.
                    && let Some(p) = payouts.as_deref_mut()
                {
                    p.add(&recipe.product.item_id, actions_hr, product_qty, doubling);
                }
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
                        if let Some(p) = payouts.as_deref_mut() {
                            p.add_at_rate(
                                &entry.item_id,
                                Some(steps_hr),
                                steps_hr * chance,
                                qty,
                                doubling,
                            );
                        }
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
                        if let Some(p) = payouts.as_deref_mut() {
                            p.add_at_rate(
                                &s,
                                Some(steps_hr),
                                steps_hr * stone_chance,
                                1.,
                                doubling,
                            );
                        }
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
                        if let Some(p) = payouts.as_deref_mut() {
                            p.add_at_rate(
                                &e,
                                Some(steps_hr),
                                steps_hr * essence_chance,
                                1.,
                                doubling,
                            );
                        }
                        *items_per_hr.entry(e).or_insert(0.0) +=
                            steps_hr * essence_chance * (1.0 + doubling);
                    }
                }

                if let Some(bar_id) = &recipe.bar_item
                    && bar_chance > 0.0
                {
                    if let Some(p) = payouts.as_deref_mut() {
                        p.add(bar_id, actions_hr * bar_chance, 1., doubling);
                    }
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
                let stats = crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);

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
                let mut priority_hit = 0.0;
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
                    priority_hit = p_priority_hit;

                    for prod in &recipe.random_products {
                        let w = prod.weight.max(0.0);
                        if w <= 0.0 {
                            continue;
                        }
                        let avg_qty =
                            expected_drop_qty(prod.min_quantity, prod.max_quantity, 0.0, doubling);
                        let p_prio_this = if active_priority == Some(prod.item_id.as_str()) {
                            fish_chance * (w / total_w)
                        } else {
                            0.0
                        };
                        let prob = p_prio_this + p_normal_fish * (w / total_w);
                        if let Some(p) = payouts.as_deref_mut() {
                            if recipe.junk_item.as_ref() != Some(&prod.item_id) {
                                p.catches_per_hour += actions_hr * prob;
                            }
                            p.add_roll(
                                &prod.item_id,
                                actions_hr,
                                actions_hr * prob,
                                [prod.min_quantity, prod.max_quantity],
                                [doubling, 0.],
                                |q| q.max(1) as usize,
                            );
                        }
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) +=
                            actions_hr * prob * avg_qty;
                    }
                }
                if let Some(junk_id) = &recipe.junk_item
                    && (junk_to_gp <= 0.0 || !catalog.items.contains_key(junk_id))
                {
                    if let Some(p) = payouts.as_deref_mut() {
                        let prob = (1. - priority_hit) * (1. - fish_chance) * (1. - junk_reroll);
                        p.add(junk_id, actions_hr * prob, 1., doubling);
                    }
                    *items_per_hr.entry(junk_id.clone()).or_insert(0.0) += actions_hr
                        * (1.0 - priority_hit)
                        * (1.0 - fish_chance)
                        * (1.0 - junk_reroll)
                        * (1.0 + doubling);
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
                    if second_pass_mult == 1.
                        && let Some(p) = payouts.as_deref_mut()
                    {
                        p.add(&iid, actions_hr * p_hit, qty, doubling);
                    }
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
                    loadout.bait.as_ref().is_some_and(|b| {
                        b.enabled
                            && b.item_id == pref
                            && (b.depletion_mode != mi2_data::profile::DepletionMode::Deplete
                                || b.quantity_override.unwrap_or_else(|| {
                                    profile.owned_pool.consumable_quantity(pref)
                                }) > 0)
                    })
                });
                let stats = crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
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
                    .filter(|r| catalog.hunting_animal_species.contains_key(&r.species_id))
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
                let stats = crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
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
                        if let Some(p) = payouts.as_deref_mut() {
                            p.add(&prod.item_id, actions_hr * chance, qty, doubling);
                        }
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
                        if let Some(p) = payouts.as_deref_mut() {
                            p.add(
                                &reward.item_id,
                                actions_hr * ev.chance.clamp(0., 1.),
                                qty,
                                0.,
                            );
                        }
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
                let stats = crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                let doubling = stats
                    .component_value("MelvorBase:ArtisanAction", "DoublingChance")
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
                    if let Some(p) = payouts.as_deref_mut() {
                        p.add(
                            &prod.item_id,
                            actions_hr * prod.chance.clamp(0.0, 1.0),
                            qty,
                            doubling,
                        );
                    }
                    let rate = actions_hr * prod.chance.clamp(0.0, 1.0) * qty * (1.0 + doubling);
                    if rate > 0.0 {
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) += rate;
                    }
                }

                if let Some(p) = payouts {
                    p.finish_products(actions_hr, true);
                }
                // A two-step skip can itself finish the craft.
                instant_or_skip_per_hr = res.artisan_steps_skipped as f64 / h * time_scale;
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
                let stats = crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                let doubling = stats
                    .component_value("MelvorBase:CookingAction", "DoublingChance")
                    .clamp(0.0, 1.0);
                let proficiency = (f64::from(profile.skill_level("MelvorBase:Cooking").max(1))
                    + stats.component_value("MelvorBase:CookingAction", "FlatProficiency"))
                .max(0.0);
                let difficulty = (recipe.difficulty
                    + stats.component_value("MelvorBase:CookingAction", "FlatDifficulty"))
                .max(0.0);
                let success = ((69.0 + proficiency) / (69.0 + difficulty)).clamp(0.0, 1.0);
                for (prod, probability) in cumulative_products(&recipe.products) {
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
                    if let Some(p) = payouts.as_deref_mut() {
                        p.add(
                            &prod.item_id,
                            actions_hr * success * probability,
                            qty,
                            doubling,
                        );
                    }
                    let rate = actions_hr * success * probability * qty * (1.0 + doubling);
                    if rate > 0.0 {
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) += rate;
                    }
                }
                if let Some(p) = payouts {
                    p.cooked_per_hour = Some(actions_hr * success);
                    p.finish_products(actions_hr, false);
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
                let stats = crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                let flat_q =
                    stats.component_value("MelvorBase:HerbloreAction", "FlatProductQuantity");
                let pct_q =
                    stats.component_value("MelvorBase:HerbloreAction", "PercentProductQuantity");
                let doubling = stats
                    .component_value("MelvorBase:HerbloreAction", "DoublingChance")
                    .clamp(0.0, 1.0);
                for (prod, probability) in cumulative_products(&recipe.products) {
                    let qty = combine_group_a(prod.quantity as f64, flat_q, pct_q)
                        .trunc()
                        .max(1.0);
                    if let Some(p) = payouts.as_deref_mut() {
                        p.add(&prod.item_id, actions_hr * probability, qty, doubling);
                    }
                    let rate = actions_hr * probability * qty * (1.0 + doubling);
                    if rate > 0.0 {
                        *items_per_hr.entry(prod.item_id.clone()).or_insert(0.0) += rate;
                    }
                }
                if let Some(p) = payouts {
                    p.finish_products(actions_hr, false);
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
                    let ev_stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ev_ctx);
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
                    .with_location(&course.location);
                ctx.agility_course_id = Some(course.id.clone());
                ctx.agility_path_id = Some(path.id.clone());
                let stats = crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                let pct_reward_qty =
                    stats.component_value("MelvorBase:Agility", "PercentRewardQuantity");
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

                let (timed_yields, obs_survival) = crate::skills::agility::expected_mastery_rewards(
                    catalog, profile, loadout, course, path,
                );
                let n_obs = path.obstacles.len();
                if n_obs > 0 && !path.random_obstacle_products.is_empty() {
                    let obs_weight = 1.0 / (n_obs as f64);
                    for (r_idx, oid) in path.obstacles.iter().enumerate() {
                        let Some(obs) = catalog.agility_obstacles.get(oid) else {
                            continue;
                        };
                        let survive_prob = obs_survival.get(r_idx).copied().unwrap_or(1.0);
                        let mut obs_ctx = ctx.clone().with_agility_obstacle(&obs.id);
                        obs_ctx.agility_technique_id = obs.technique.clone();
                        let obs_stats = crate::stats::aggregate_stats_numeric(
                            catalog, profile, loadout, &obs_ctx,
                        );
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
                        // roll_new_obstacle_reward breaks on the first matching cumulative slice.
                        let mut acc = 0.0_f64;
                        for (item_id, chance, qty) in rewards {
                            let next_acc = (acc + chance).min(1.0);
                            let slice = (next_acc - acc).max(0.0);
                            acc = next_acc;
                            if slice > 0.0 {
                                *items_per_hr.entry(item_id).or_insert(0.0) += actions_hr
                                    * obs_weight
                                    * survive_prob
                                    * slice
                                    * qty
                                    * (1.0 + doubling);
                            }
                        }
                    }
                }

                if actions_hr > 0.0 && !course.timed_completion_rewards.is_empty() {
                    for (item_id, maybe_yield) in timed_yields {
                        if let Some(y) = maybe_yield
                            && y > 0.0
                        {
                            *items_per_hr.entry(item_id).or_insert(0.0) += actions_hr * y;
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
            items_per_hr.insert(
                iid.clone(),
                (res.total_produced(iid) as f64 / h) * time_scale,
            );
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
    combat_drop_rates(catalog, profile, loadout, enemy_id, area_id, kph, None)
}

/// Expected whole encounters to fill a provisional supply order. Use the
/// first successful roll for a single rare item, including multi-item packs.
pub(crate) fn expected_drop_kills(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: &str,
    item: &str,
    qty: u64,
) -> Option<u64> {
    let mut payouts = payout::Payouts::default();
    let rates = combat_drop_rates(
        catalog,
        profile,
        loadout,
        enemy_id,
        area_id,
        1.,
        Some(&mut payouts),
    );
    let rate = payouts.item_rate(item, qty as f64, *rates.get(item)?);
    if !(rate.is_finite() && rate > 0.) {
        return None;
    }
    Some((qty as f64 / rate - 1e-9).ceil().max(1.) as u64)
}

fn combat_drop_rates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: &str,
    kph: f64,
    mut payouts: Option<&mut payout::Payouts>,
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
    let eff_loadout = crate::skills::thieving::strip_zero_stock_bare_toolbelt_consumables(
        catalog, profile, loadout,
    );
    let stats = crate::stats::aggregate_stats_numeric(catalog, profile, &eff_loadout, &ctx);
    let item_double = stats
        .component_value("MelvorBase:CombatLoot", "ItemDoublingChance")
        .clamp(0.0, 1.0);
    let buriable_double = stats
        .component_value("MelvorBase:CombatLoot", "BuriableDoublingChance")
        .clamp(0.0, 1.0);

    let mut add = |id: &str, lo: i64, hi: i64, events: f64| {
        let burial = if catalog
            .items
            .get(id)
            .is_some_and(|i| i.capabilities.bury.is_some())
        {
            buriable_double
        } else {
            0.
        };
        let avg = 0.5 * (lo.max(0) as f64 + hi.max(0) as f64);
        let rate = events * avg * (1. + item_double) * (1. + burial);
        if rate > 0. {
            *items_per_hr.entry(id.to_string()).or_default() += rate;
            if let Some(p) = payouts.as_deref_mut() {
                p.add_roll(id, kph, events, [lo, hi], [item_double, burial], |q| {
                    q.max(0) as usize
                });
            }
        }
    };
    for fi in &enemy.drops.fixed_items {
        add(&fi.item_id, fi.min_quantity, fi.max_quantity, kph);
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
            add(
                &row.item_id,
                row.min_quantity,
                row.max_quantity,
                kph * tc * (w / total_w),
            );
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

pub(crate) fn goal_max_progress(goal: &serde_json::Value) -> Option<f64> {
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
pub(crate) fn evaluate_condition_goal_progress(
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
            let cur = profile.item_statistic(stat, item);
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
        "MelvorBase:AgilityNumTechniquesLevel" => {
            let target = d_f64("NumTechniques").unwrap_or(1.).max(1.);
            let level = d_f64("Level").unwrap_or(1.) as u32;
            let current = catalog
                .agility_techniques
                .keys()
                .filter(|id| profile.agility_technique_level(id) >= level)
                .count() as f64;
            (
                current.min(target),
                target,
                req_met || current >= target,
                format!("Reach level {level} in {target:.0} techniques"),
            )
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
            let name = recipe_or_entity_name(catalog, animal);
            let title = if stat == "MelvorBase:RanchingAnimalTimeSpentAliveStatistic" {
                format!("Raise {name} for {target:.0} total animal-hours")
            } else {
                format!("{} ({target:.0} {name})", short_id(stat))
            };
            (cur.min(target), target, req_met || cur >= target, title)
        }
        "MelvorBase:HuntingUniqueRareSpeciesFound"
        | "MelvorBase:HuntingUniqueCollectablesFound" => {
            let target = d_f64("Count").unwrap_or(1.0).max(1.0);
            let (current, label) = if ctype == "MelvorBase:HuntingUniqueRareSpeciesFound" {
                (
                    profile.hunting_unique_rare_species_found,
                    "rare Hunting species",
                )
            } else {
                (
                    profile.hunting_unique_collectables_found,
                    "Hunting collectables",
                )
            };
            let current = f64::from(current);
            (
                current.min(target),
                target,
                req_met || current >= target,
                format!("Find {target:.0} unique {label}"),
            )
        }
        "MelvorBase:HuntingAnimalSpecies" => {
            let statistic = d_str("Statistic").unwrap_or(crate::skills::hunting::TRAPPED);
            let species = d_str("Species").unwrap_or("");
            let target = d_f64("Value").unwrap_or(1.0).max(1.0);
            let current = profile.hunting_species_statistic(statistic, species);
            let label = catalog
                .hunting_animal_species
                .get(species)
                .map_or(short_id(species), |species| species.display_name.as_str());
            (
                current.min(target),
                target,
                req_met || current >= target,
                format!("Trap {target:.0} {label}"),
            )
        }
        "MelvorBase:HuntingMaxLevelAnimals" => {
            let level = d_f64("Level").unwrap_or(5.0).max(1.0) as u32;
            let target = d_f64("Count").unwrap_or(1.0).max(1.0);
            let current = profile
                .hunting_journal
                .values()
                .filter(|entry| entry.journal_level >= level)
                .count() as f64;
            (
                current.min(target),
                target,
                req_met || current >= target,
                format!("Reach journal level {level} for {target:.0} animals"),
            )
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
            let cur = training::node_count(profile, stat);
            let title = match stat {
                "MelvorBase:AstrologyTotalMajorNodesUnlocked" => {
                    format!("Unlock {target:.0} major nodes in total")
                }
                "MelvorBase:AstrologyTotalMinorNodesUnlocked" => {
                    format!("Unlock {target:.0} minor nodes in total")
                }
                _ => format!("{}: {}", short_id(stat), target as u64),
            };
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
            let condition = if goal_bool(goal, "UsingBait") {
                " with preferred bait"
            } else if goal_bool(goal, "WithoutFail") {
                " on the first trap attempt"
            } else {
                ""
            };
            format!("Trap {max_p} {a}{condition}")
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
                .unwrap_or_else(|| "enemies".to_string());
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
            format!("Kill {e} in ≤{sec}s")
        }
        "MelvorBase:SpendPrayerCurrency" => format!("Spend {max_p} Prayer Points"),
        "MelvorBase:CombatHealFromAutoEat" => format!("Heal {max_p} HP via Auto-Eat"),
        "MelvorBase:CombatStealHitpoints" => format!("Heal {max_p} HP via Lifesteal"),
        "MelvorBase:CombatDamageDealtByEffect" => format!("Deal {max_p} status-effect damage"),
        "MelvorBase:CombatApplyEffect" => format!("Apply {max_p} combat status effects"),
        "MelvorBase:CombatDamageNegatedByWard" => format!("Have enemy Ward absorb {max_p} damage"),
        _ => format!("{} ({max_p})", short_id(gt)),
    }
}

/// Precomputes real simulated rates (honoring player stats, gear, potions, Astrology, Mastery,
/// and upstream gathering/crafting time under `use_bank_stock`) for all unlocked activities in
/// `skill_id`, in parallel across all CPU cores.
/// Navigation gates are separate from recipe and area requirements.
pub(crate) fn locked_skill(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
) -> Option<mi2_data::requirements::RequirementStatus> {
    let skill = catalog.skills.get(skill_id)?;
    let status = evaluate_requirements(&skill.requirements, profile, catalog);
    (!status.is_unlocked()).then_some(status)
}

#[allow(clippy::too_many_arguments)]
fn precompute_skill_activity_rates(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    min_thieving_success_chance: f64,
    excluded_skills: &BTreeSet<String>,
    cache: Option<&MicroBracketCache>,
    ranching: Option<&crate::passive::RanchContinuation>,
    token: &SimJobToken,
) -> Result<Vec<ActivityRate>, SimError> {
    let lookup = catalog.acquisition_index.lookup();

    if locked_skill(catalog, profile, skill_id).is_some() {
        return Ok(Vec::new());
    }

    // Collect unlocked candidate specs for this skill
    #[derive(Clone)]
    struct CandSpec {
        setup: Option<SkillLoadout>,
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
    }

    let mut specs: Vec<CandSpec> = Vec::new();
    let is_combat_skill = catalog.skills.get(skill_id).is_some_and(|s| s.is_combat)
        || skill_id == "MelvorBase:Combat";

    if skill_id == "MelvorBase:Woodcutting" {
        for r in catalog.woodcutting_recipes.values() {
            let reqs = catalog.effective_woodcutting_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Mining" {
        for r in catalog.mining_recipes.values() {
            let reqs = catalog.effective_mining_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    setup: None,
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
                        setup: None,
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
                    });
                }
            } else {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Cooking" {
        for r in catalog.cooking_recipes.values() {
            let reqs = catalog.effective_cooking_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Herblore" {
        for r in catalog.herblore_recipes.values() {
            let reqs = catalog.effective_herblore_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Firemaking" {
        for r in catalog.firemaking_recipes.values() {
            let reqs = catalog.effective_firemaking_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Hunting" {
        for a in catalog.hunting_animals.values() {
            let reqs = catalog.effective_hunting_animal_requirements(a);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                for (setup_name, setup) in supplies::hunting_setups(catalog, profile, a) {
                    specs.push(CandSpec {
                        setup: Some(setup),
                        target: ChainTarget::SkillAction(SkillActionTarget::Hunting {
                            animal_id: a.id.clone(),
                        }),
                        target_id: a.id.clone(),
                        display_name: format!("{} · {setup_name}", a.display_name),
                        priority_fish_name: None,
                        icon: a.icon.clone(),
                        category: None,
                        subcategory: None,
                        goal_categories: Vec::new(),
                        potion_group: None,
                        potency_id: None,
                        location_id: Some(a.location.clone()),
                        thieving_target_type: None,
                    });
                }
            }
        }
    } else if skill_id == "MelvorBase:Agility" {
        for c in catalog.agility_courses.values() {
            if !evaluate_requirements_with_lookup(
                &catalog.effective_agility_course_requirements(c),
                profile,
                lookup,
            )
            .is_unlocked()
            {
                continue;
            }
            for path_id in &c.paths {
                specs.push(CandSpec {
                    setup: None,
                    target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                        course_id: c.id.clone(),
                        path_id: path_id.clone(),
                    }),
                    target_id: c.id.clone(),
                    display_name: if c.paths.len() > 1 {
                        let name = catalog
                            .agility_course_paths
                            .get(path_id)
                            .map_or(short_id(path_id), |p| p.display_name.as_str());
                        format!("{} · {name}", c.display_name)
                    } else {
                        c.display_name.clone()
                    },
                    priority_fish_name: None,
                    icon: c.icon.clone(),
                    category: None,
                    subcategory: None,
                    goal_categories: Vec::new(),
                    potion_group: None,
                    potency_id: None,
                    location_id: None,
                    thieving_target_type: None,
                });
            }
        }
    } else if skill_id == "MelvorBase:Thieving" {
        for r in catalog.thieving_recipes.values() {
            if crate::chain::access::thieving_training_status(catalog, profile, &r.id).is_unlocked()
            {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Astrology" {
        for c in catalog.astrology_constellations.values() {
            if evaluate_requirements_with_lookup(
                &catalog.effective_astrology_constellation_requirements(c),
                profile,
                lookup,
            )
            .is_unlocked()
            {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Farming" {
        for r in catalog.farming_recipes.values() {
            let reqs = catalog.effective_farming_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Ranching" {
        for a in catalog.ranching_animals.values() {
            let reqs = catalog.effective_ranching_animal_requirements(a);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if skill_id == "MelvorBase:Slayer" {
        for m in catalog.slayer_masters.values() {
            if evaluate_requirements_with_lookup(
                &catalog.effective_slayer_master_requirements(m),
                profile,
                lookup,
            )
            .is_unlocked()
            {
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
    } else if is_combat_skill {
        for area in catalog.combat_areas.values() {
            if !evaluate_requirements_with_lookup(
                &catalog.effective_combat_area_requirements(area),
                profile,
                lookup,
            )
            .is_unlocked()
            {
                continue;
            }
            for eid in &area.enemies {
                let Some(enemy) = catalog.enemies.get(eid) else {
                    continue;
                };
                if !evaluate_requirements_with_lookup(
                    &catalog.effective_enemy_requirements(enemy),
                    profile,
                    lookup,
                )
                .is_unlocked()
                {
                    continue;
                }
                specs.push(CandSpec {
                    setup: None,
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
                });
            }
        }
        for dungeon in catalog.dungeons.values() {
            if !evaluate_requirements_with_lookup(
                &catalog.effective_dungeon_requirements(dungeon),
                profile,
                lookup,
            )
            .is_unlocked()
            {
                continue;
            }
            specs.push(CandSpec {
                setup: None,
                target: ChainTarget::Combat(CombatTarget::Dungeon(dungeon.id.clone())),
                target_id: dungeon.id.clone(),
                display_name: dungeon.display_name.clone(),
                priority_fish_name: None,
                icon: dungeon.icon.clone(),
                category: Some(dungeon.category.clone()),
                subcategory: None,
                goal_categories: Vec::new(),
                potion_group: None,
                potency_id: None,
                location_id: Some(dungeon.id.clone()),
                thieving_target_type: None,
            });
        }
    } else {
        // Multi-step Artisan skills (Smithing, Fletching, Crafting, Runecrafting, Beastcrafting)
        let mut modes = Vec::new();
        macro_rules! collect_modes {
            ($modes:expr) => {
                for mode in $modes.values() {
                    if evaluate_requirements_with_lookup(&mode.unlock_requirements, profile, lookup)
                        .is_unlocked()
                    {
                        modes.push((
                            &mode.id,
                            &mode.display_name,
                            &mode.allowed_categories,
                            &mode.disallowed_categories,
                        ));
                    }
                }
            };
        }
        match skill_id {
            "MelvorBase:Smithing" => collect_modes!(catalog.sacrificial_anvil_reward_modes),
            "MelvorBase:Beastcrafting" => collect_modes!(catalog.astral_offerings_reward_modes),
            _ => {}
        }
        for r in catalog.artisan_recipes.values() {
            if r.skill_id != skill_id {
                continue;
            }
            let reqs = catalog.effective_artisan_recipe_requirements(r);
            if evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked() {
                specs.push(CandSpec {
                    setup: None,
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
                });
                let default = specs.len() - 1;
                for &(id, name, allowed, denied) in &modes {
                    if crate::skills::artisan::category_allowed(
                        r.category.as_deref(),
                        allowed,
                        denied,
                    ) {
                        let mut alternate = specs[default].clone();
                        alternate.display_name = format!("{} · {name}", r.display_name);
                        if let ChainTarget::SkillAction(SkillActionTarget::Artisan {
                            alternative_reward_mode_id,
                            ..
                        }) = &mut alternate.target
                        {
                            *alternative_reward_mode_id = Some(id.clone());
                        }
                        specs.push(alternate);
                    }
                }
            }
        }
    }

    // Compute owned kits once per account state. Use identical target seeds
    // and keep the baseline first. A different stance is a different batch.
    if specs
        .iter()
        .any(|s| matches!(s.target, ChainTarget::Combat(_)))
    {
        let kits = gear::permitted_alternatives(catalog, profile, skill_id, excluded_skills);
        let baseline_count = specs.len();
        for (label, kit) in kits {
            for i in 0..baseline_count {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                if let ChainTarget::Combat(CombatTarget::EnemyInArea { enemy_id, .. }) =
                    &specs[i].target
                    && profile
                        .slayer_preferences
                        .enemy_loadouts
                        .contains_key(enemy_id)
                {
                    // Preserve explicit per-enemy instructions.
                    continue;
                }
                let mut spec = specs[i].clone();
                spec.display_name = format!("{} · {label}", spec.display_name);
                spec.setup = Some(kit.clone());
                specs.push(spec);
            }
        }
    }

    // Compare each unlocked brew against the same activity, seed and starting
    // inventory. SelfSustain records consumption without truncating the pilot
    // at the current bank count. The task estimator funds the actual batch.
    if !specs.is_empty() {
        let slot_skill = if matches!(specs[0].target, ChainTarget::Combat(_)) {
            "MelvorBase:Combat"
        } else {
            skill_id
        };
        use crate::planner::upgrades::{UpgradeSlot, gear_requirements_met};
        use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
        let mut potions = BTreeMap::new();
        for recipe in catalog.herblore_recipes.values() {
            for product in &recipe.products {
                let Some(item) = catalog.items.get(&product.item_id) else {
                    continue;
                };
                let Some(tool) = &item.capabilities.toolbelt else {
                    continue;
                };
                if !catalog.toolbelt_slots.iter().any(|(id, slot)| {
                    (slot.fits_type == tool.fits_in_slot || *id == tool.fits_in_slot)
                        && (id.contains("Potion") || slot.fits_type.contains("Potion"))
                        && gear_requirements_met(
                            catalog,
                            profile,
                            slot_skill,
                            item,
                            &UpgradeSlot::Potion(id.clone()),
                        )
                }) || profile.owned_pool.consumable_quantity(&item.id) == 0
                    && !evaluate_requirements_with_lookup(
                        &catalog.effective_herblore_recipe_requirements(recipe),
                        profile,
                        lookup,
                    )
                    .is_unlocked()
                {
                    continue;
                }
                potions.insert(&item.id, &item.display_name);
            }
        }
        let base = profile.loadout_for_skill(slot_skill);
        for i in 0..specs.len() {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            match &specs[i].target {
                ChainTarget::SkillAction(sa) if sa.skill_id() == skill_id => {}
                ChainTarget::Passive(_) => {}
                ChainTarget::Combat(CombatTarget::EnemyInArea { enemy_id, .. })
                    if profile
                        .slayer_preferences
                        .enemy_loadouts
                        .contains_key(enemy_id) =>
                {
                    continue;
                }
                ChainTarget::Combat(_) => {}
                _ => continue,
            }
            let mut plain = specs[i].setup.clone().unwrap_or_else(|| base.clone());
            let equipped = plain.potion.take();
            crate::optimizer::strip_toolbelt_potion_slots(catalog, &mut plain);
            if equipped.as_ref().is_some_and(|p| p.enabled) {
                let mut alt = specs[i].clone();
                alt.display_name.push_str(" · no potion");
                alt.setup = Some(plain.clone());
                specs.push(alt);
            }
            for (&id, name) in &potions {
                if let ChainTarget::Combat(target) = &specs[i].target
                    && !gear::potion_applies(catalog, &plain, target, id)
                {
                    continue;
                }
                if equipped.as_ref().is_some_and(|p| {
                    p.enabled && p.item_id == *id && p.depletion_mode != DepletionMode::Deplete
                }) {
                    continue;
                }
                let mut alt = specs[i].clone();
                let mut kit = plain.clone();
                kit.potion = Some(ConsumableSlotConfig::new(id, DepletionMode::SelfSustain));
                alt.display_name =
                    format!("{} · {name}", alt.display_name.replace(" · potion off", ""));
                alt.setup = Some(kit);
                specs.push(alt);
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
                    let hunting = matches!(sa, SkillActionTarget::Hunting { .. });
                    let raw_loadout = spec
                        .setup
                        .clone()
                        .unwrap_or_else(|| profile.loadout_for_skill(sa.skill_id()));
                    let mut loadout = raw_loadout.clone();
                    let hazardous = matches!(
                        sa,
                        SkillActionTarget::Agility { .. } | SkillActionTarget::Thieving { .. }
                    );
                    if hazardous && let Some(food) = &mut loadout.food {
                        food.depletion_mode = mi2_data::profile::DepletionMode::Infinite;
                        food.quantity_override = None;
                    }
                    let required_access = if matches!(sa, SkillActionTarget::Thieving { .. }) {
                        crate::chain::access::promote_skill_for_probe(
                            catalog,
                            profile,
                            &mut loadout,
                            sa,
                            false,
                        )
                    } else {
                        Vec::new()
                    };
                    let sim_cfg = SkillSimConfig {
                        cancel_token: Some(token.clone()),
                        stop_condition: if hunting {
                            StopCondition::Actions(256)
                        } else {
                            StopCondition::DurationHours(1.0)
                        },
                        progression_mode: ProgressionMode::FrozenSnapshot,
                        max_duration_hours: if hunting { 48.0 } else { 2.0 },
                        enforce_ingredient_stock: false,
                        stop_on_death: true,
                        time_weather: Some(profile.time_weather.clone()),
                        evaluate_mastery_hints: false,
                        collect_stat_provenance: false,
                        ..SkillSimConfig::default()
                    };
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let mut res =
                        simulate_skill_trial(catalog, profile, &loadout, sa, &sim_cfg, &mut rng);
                    if res.stop_reason == crate::skills::StopReason::Cancelled
                        || token.is_cancelled()
                    {
                        return Err(SimError::Cancelled);
                    }
                    let analytical_safe_for = |lo: &SkillLoadout, enforce_threshold: bool| match sa
                    {
                        SkillActionTarget::Thieving { recipe_id } => {
                            catalog.thieving_recipes.get(recipe_id).is_none_or(|r| {
                                let resupplied_adv = evaluate_thieving_advisory(
                                    catalog,
                                    profile,
                                    lo,
                                    r,
                                    min_thieving_success_chance,
                                );
                                !resupplied_adv.lethal_oneshot_warning
                                    && (!enforce_threshold || resupplied_adv.meets_threshold)
                            })
                        }
                        SkillActionTarget::Agility { course_id, path_id } => {
                            agility_course_is_oneshot_safe(catalog, profile, lo, course_id, path_id)
                        }
                        _ => true,
                    };
                    let finite_cons_proj = if !hunting {
                        finite_consumables::build_projection(
                            catalog,
                            profile,
                            &loadout,
                            sa,
                            skill_id,
                            &spec.target_id,
                            &res,
                            &sim_cfg,
                            seed,
                            hazardous,
                            &required_access,
                            analytical_safe_for,
                        )
                    } else {
                        None
                    };
                    let (replaced_charged, finite_cons_proj) = match finite_cons_proj {
                        Some((rep, proj)) => (rep, Some(proj)),
                        None => (None, None),
                    };
                    let mut rate_loadout_owned = None;
                    let mut rate_profile_owned = None;
                    if let Some((charged_res, charged_lo, charged_profile)) = replaced_charged {
                        res = charged_res;
                        rate_loadout_owned = Some(charged_lo);
                        rate_profile_owned = Some(charged_profile);
                    }
                    let h = res.elapsed_hours.max(1e-6);

                    let inputs = finite_consumables::build_trial_inputs(
                        catalog,
                        sa,
                        &res,
                        &loadout,
                        hunting,
                        hazardous,
                        &required_access,
                        h,
                    );
                    let mut payouts = payout::Payouts::default();
                    let (
                        items_per_hr,
                        analytical_astrology_events,
                        instant_or_skip_per_hr,
                        woodcutting_damage_per_hr,
                    ) = analytical_rates(
                        catalog,
                        rate_profile_owned.as_ref().unwrap_or(profile),
                        rate_loadout_owned.as_ref().unwrap_or(&loadout),
                        sa,
                        &res,
                        (h, 1.0),
                        Some(&mut payouts),
                    );
                    payouts.finite_consumables = finite_cons_proj;
                    if matches!(sa, SkillActionTarget::Cooking { .. }) {
                        payouts.cooked_per_hour.get_or_insert(
                            res.actions_completed.saturating_sub(res.failures) as f64 / h,
                        );
                    }
                    let items_per_hr: BTreeMap<_, _> = items_per_hr.into_iter().collect();
                    let mut value_per_hr = 0.0;
                    for (iid, &rate) in &items_per_hr {
                        let sell = catalog
                            .items
                            .get(iid)
                            .map_or(0.0, |i| i.sells_for.quantity.max(0) as f64);
                        value_per_hr += rate * sell;
                    }
                    let xp_per_hr = res.xp_gained.get(skill_id).copied().unwrap_or_default() / h;
                    let actions_per_hr = res.actions_completed as f64 / h;
                    let outputs_per_hr = res
                        .items_produced
                        .values()
                        .chain(res.sacrificed_products.values())
                        .sum::<u64>() as f64
                        / h;
                    let steps_per_hr = res.sub_actions_performed as f64 / h;
                    let preserved_per_hr: HashMap<_, _> = res
                        .preserved_items
                        .iter()
                        .map(|(id, &v)| (id.clone(), v as f64 / h))
                        .collect();
                    let preservation_per_hr = if preserved_per_hr.is_empty() {
                        res.preservation_procs as f64 / h
                    } else {
                        res.preserved_items.values().sum::<u64>() as f64 / h
                    };
                    let astrology_knowledge_per_hr =
                        res.astrology_knowledge_gained.values().sum::<f64>() / h;
                    let astrology_events_per_hr = if !analytical_astrology_events.is_empty() {
                        analytical_astrology_events
                    } else {
                        res.astrology_events_triggered
                            .iter()
                            .map(|(k, &v)| (k.clone(), v as f64 / h))
                            .collect()
                    };
                    let agility_technique_xp_per_hr: HashMap<String, f64> = res
                        .agility_technique_xp_gained
                        .iter()
                        .map(|(k, &v)| (k.clone(), v / h))
                        .collect();
                    let thieving_advisory = match sa {
                        SkillActionTarget::Thieving { recipe_id } => {
                            catalog.thieving_recipes.get(recipe_id).map(|r| {
                                evaluate_thieving_advisory(
                                    catalog,
                                    profile,
                                    &raw_loadout,
                                    r,
                                    min_thieving_success_chance,
                                )
                            })
                        }
                        _ => None,
                    };
                    let analytical_safe = match sa {
                        SkillActionTarget::Thieving { recipe_id } => {
                            catalog.thieving_recipes.get(recipe_id).is_none_or(|r| {
                                let resupplied_adv = evaluate_thieving_advisory(
                                    catalog,
                                    profile,
                                    &loadout,
                                    r,
                                    min_thieving_success_chance,
                                );
                                !resupplied_adv.lethal_oneshot_warning
                            })
                        }
                        SkillActionTarget::Agility { course_id, path_id } => {
                            agility_course_is_oneshot_safe(
                                catalog, profile, &loadout, course_id, path_id,
                            )
                        }
                        _ => true,
                    };
                    let is_safe_combat =
                        res.deaths == 0 && !res.lethal_oneshot_warning && analytical_safe;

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
                        combat_counters: BTreeMap::new(),
                        enemy_kills_per_hr: BTreeMap::new(),
                        other_xp_per_hr: BTreeMap::new(),
                        encounters: Vec::new(),
                        action_setup: spec.setup.clone(),
                        inputs,
                        passive: None,
                        passive_result: None,
                        batch_hours: None,
                        preserved_per_hr,
                        ranching_stats_per_hr: HashMap::new(),
                        is_safe_combat,
                        actions_per_hr,
                        outputs_per_hr,
                        payouts,
                        steps_per_hr,
                        xp_per_hr,
                        journal_xp_per_hr: res
                            .hunting_journal_xp_gained
                            .get(&spec.target_id)
                            .copied()
                            .unwrap_or_default()
                            / h,
                        value_per_hr,
                        preservation_per_hr,
                        woodcutting_damage_per_hr,
                        instant_or_skip_per_hr,
                        items_per_hr,
                        astrology_knowledge_per_hr,
                        astrology_events_per_hr,
                        agility_technique_xp_per_hr,
                        thieving_advisory,
                    }))
                }
                ChainTarget::Passive(pt) => {
                    let minimum_hours = 24.0;
                    let demand = PassiveDemand {
                        demand_id: "mastery_rush".to_string(),
                        loadout_override: spec.setup.clone(),
                        target: pt.clone(),
                        target_quantity: 0,
                        duration_hours_cap: Some(minimum_hours),
                        ..PassiveDemand::farming("", 0)
                    };
                    let mut plan = crate::passive::training_slots(catalog, profile, demand);
                    if let (Some(cont), PassiveTarget::Ranching { animal_id, .. }) = (ranching, pt)
                    {
                        plan.ranching = cont.clone();
                        if let Some(alloc) = plan.allocations.first_mut() {
                            alloc.assigned_slots.retain(|slot| {
                                let PassiveSlotRef::RanchingEnclosure { land_id, .. } = &slot.slot
                                else {
                                    return false;
                                };
                                plan.ranching.can_stock(profile, land_id, animal_id)
                            });
                        }
                    }
                    if let Some(allocation) = plan.allocations.first() {
                        let hours = passive_rate_horizon(
                            catalog,
                            profile,
                            &plan,
                            allocation,
                            minimum_hours,
                        );
                        plan.allocations[0].demand.duration_hours_cap = Some(hours);
                    }
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let res = simulate_passive_trial(catalog, profile, &plan, &mut rng);
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let h = res.passive_wall_hours.max(1e-6);
                    let own_ranch_products: Option<BTreeSet<&str>> = match pt {
                        PassiveTarget::Ranching { animal_id, .. } => catalog
                            .ranching_animals
                            .get(animal_id)
                            .map(|a| a.products.iter().map(|p| p.item_id.as_str()).collect()),
                        _ => None,
                    };
                    let mut items_per_hr: BTreeMap<String, f64> = BTreeMap::new();
                    let mut value_per_hr = 0.0;
                    for (iid, &q) in res.products.iter().chain(res.byproducts.iter()) {
                        if own_ranch_products
                            .as_ref()
                            .is_some_and(|own| !own.contains(iid.as_str()))
                        {
                            continue;
                        }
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
                    let mut ranching_stats_per_hr = HashMap::new();
                    if let Some(&minutes) = res.ranching_animal_minutes_alive.get(&spec.target_id) {
                        ranching_stats_per_hr.insert(
                            "MelvorBase:RanchingAnimalTimeSpentAliveStatistic".to_string(),
                            minutes as f64 / (60.0 * h),
                        );
                    }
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
                        combat_counters: BTreeMap::new(),
                        enemy_kills_per_hr: BTreeMap::new(),
                        other_xp_per_hr: BTreeMap::new(),
                        encounters: Vec::new(),
                        action_setup: spec.setup.clone(),
                        inputs: passive_inputs(&res, h, spec.setup.as_ref()),
                        passive: Some(std::sync::Arc::new((plan, seed))),
                        passive_result: None,
                        batch_hours: None,
                        preserved_per_hr: HashMap::new(),
                        ranching_stats_per_hr,
                        is_safe_combat: true,
                        actions_per_hr: harvests / h,
                        outputs_per_hr: (res.products.values().sum::<u64>() as f64 / h)
                            .max(harvests / h),
                        payouts: Default::default(),
                        steps_per_hr: harvests / h,
                        journal_xp_per_hr: 0.,
                        xp_per_hr,
                        value_per_hr,
                        preservation_per_hr: 0.0,
                        woodcutting_damage_per_hr: 0.0,
                        instant_or_skip_per_hr: 0.0,
                        items_per_hr,
                        astrology_knowledge_per_hr: 0.0,
                        astrology_events_per_hr: HashMap::new(),
                        agility_technique_xp_per_hr: HashMap::new(),
                        thieving_advisory: None,
                    }))
                }
                ChainTarget::Combat(ct) => {
                    let Some(mut rate) = matchup::measure(
                        catalog,
                        profile,
                        skill_id,
                        ct,
                        spec.setup.as_ref(),
                        seed,
                        cache,
                        token,
                    )?
                    else {
                        return Ok(None);
                    };
                    rate.inputs.require_potion(spec.setup.as_ref());
                    rate.action_setup = spec.setup.clone();
                    rate.target = spec.target.clone();
                    rate.target_id = spec.target_id.clone();
                    rate.display_name = spec.display_name.clone();
                    rate.icon = spec.icon.clone();
                    rate.location_id = spec.location_id.clone();
                    Ok(Some(rate))
                }
                _ => Ok(None),
            }
        })
        .collect();

    Ok(results?.into_iter().flatten().collect())
}

// Update only a selected batch. Competing quotes all start from the same
// enclosures, seed timers and bank. Repartition after each committed harvest.
fn agility_course_is_oneshot_safe(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    resupplied_loadout: &SkillLoadout,
    course_id: &str,
    path_id: &str,
) -> bool {
    let (Some(course), Some(path)) = (
        catalog.agility_courses.get(course_id),
        catalog.agility_course_paths.get(path_id),
    ) else {
        return true;
    };
    let eff_lo = crate::skills::thieving::strip_zero_stock_bare_toolbelt_consumables(
        catalog,
        profile,
        resupplied_loadout,
    );
    let mut hp_ctx = ModifierContext::for_combat();
    hp_ctx.time_weather = Some(profile.time_weather.clone());
    hp_ctx.require_consumable_stock = true;
    crate::stats::populate_profile_bonus_events(&mut hp_ctx, profile, Some("MelvorBase:Agility"));
    let max_hp = crate::stats::compute_player_max_hp(catalog, profile, &eff_lo, &hp_ctx);

    let mut path_ctx =
        analytical_base_ctx(profile, "MelvorBase:Agility").with_location(&course.location);
    path_ctx.agility_course_id = Some(course.id.clone());
    path_ctx.agility_path_id = Some(path.id.clone());

    for obs_id in &path.obstacles {
        let Some(obs) = catalog.agility_obstacles.get(obs_id) else {
            continue;
        };
        if profile.agility_shortcuts.contains(&obs.id) {
            continue;
        }
        let mut obs_ctx = path_ctx.clone().with_agility_obstacle(&obs.id);
        obs_ctx.agility_technique_id = obs.technique.clone();
        let obs_stats = crate::stats::aggregate_stats_numeric(catalog, profile, &eff_lo, &obs_ctx);

        let success_chance = if obs.is_trap {
            let flat_trap =
                obs_stats.component_value("MelvorBase:Agility", "FlatTrapSuccessChance");
            (0.80 + flat_trap).clamp(0.0, 0.95)
        } else if let Some(tech_id) = obs.technique.as_deref() {
            let flat_diff =
                obs_stats.component_value("MelvorBase:Agility", "FlatObstacleDifficulty");
            let eff_diff = (obs.difficulty + flat_diff).max(0.0);
            let tech_lvl = f64::from(profile.agility_technique_level(tech_id).max(1));
            let deficit = (eff_diff - tech_lvl + 1.0).max(0.0);
            if deficit > 0.0 {
                0.95_f64.powf(deficit / 2.0).clamp(0.0, 1.0)
            } else {
                1.0
            }
        } else {
            0.60
        };
        if success_chance >= 1.0 {
            continue;
        }
        let avoid_damage_chance =
            obs_stats.component_value("MelvorBase:Agility", "AvoidDamageChance");
        if avoid_damage_chance >= 1.0 {
            continue;
        }
        if obs.damage <= 0.0 {
            continue;
        }
        let pct_dmg = obs_stats.component_value("MelvorBase:Agility", "PercentDamageTaken");
        let max_damage = (obs.damage * (1.0 + pct_dmg)).floor().max(1.0);
        let ae_cfg = obs_stats.build_auto_eat_config(catalog, &eff_lo, max_hp);
        if max_damage > ae_cfg.safe_max_hit() {
            return false;
        }
    }
    true
}

fn project_passive(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    ranching: &mut crate::passive::RanchContinuation,
    skill: &str,
    target: &str,
    outcome: &PassiveTrialOutcome,
    progress: &mut HashMap<&str, (f64, f64, bool)>,
) {
    for (id, n) in passive_goal_increments(catalog, skill, target, outcome) {
        if let Some((cur, max, false)) = progress.get_mut(id.as_str()) {
            *cur = (*cur + n as f64).min(*max);
        }
    }
    let stat = format!("{skill}ItemGained");
    for (id, &n) in outcome.products.iter().chain(&outcome.byproducts) {
        for counter in [stat.as_str(), "MelvorBase:BankItemFound"] {
            profile.set_item_statistic(counter, id, profile.item_statistic(counter, id) + n as f64);
        }
        let pool = &mut profile.owned_pool;
        let bank_qty = pool.bank_quantity(id).saturating_add(n);
        if pool.consumable_quantities.contains_key(id) {
            let cons_qty = pool.consumable_quantity(id).saturating_add(n);
            pool.set_consumable_quantity(id, cons_qty);
        }
        pool.set_bank_quantity(id, bank_qty);
    }
    for (animal, minutes) in &outcome.ranching_animal_minutes_alive {
        let entry = profile
            .ranching_animal_statistics
            .entry("MelvorBase:RanchingAnimalTimeSpentAliveStatistic".into())
            .or_default()
            .entry(animal.clone())
            .or_default();
        *entry = crate::passive::add_ranching_animal_minutes_hours(*entry, *minutes);
    }
    register_pen_updates(catalog, profile, outcome);
    profile
        .farming
        .plot_assignments
        .extend(outcome.successor_plots.clone());
    ranching.apply(outcome.successor_ranching.clone(), profile);
}

pub(crate) fn register_pen_updates(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    out: &PassiveTrialOutcome,
) {
    if out.ranching_pen_peaks.is_empty() {
        return;
    }
    for (id, g) in &catalog.mastery_guild_triggers {
        if goal_type(g) != "MelvorBase:RanchingSameAnimalCount" || !goal_bool(g, "SameEnclosure") {
            continue;
        }
        let Some(&peak) =
            goal_str(g, "Animal").and_then(|animal| out.ranching_pen_peaks.get(animal))
        else {
            continue;
        };
        if peak as f64 >= goal_f64(g, "MinimumCount").unwrap_or(f64::INFINITY)
            && let Some(skill) = catalog
                .mastery_guild_tasks
                .get(id)
                .and_then(|task| task.skill_id.as_ref())
        {
            let e = profile
                .mastery_guild_task_progress
                .entry(skill.clone())
                .or_default()
                .entry(id.clone())
                .or_default();
            e.trigger_met = true;
            e.completed = true;
            e.progress = 1.;
        }
    }
}

fn passive_inputs(
    res: &PassiveTrialOutcome,
    hours: f64,
    setup: Option<&SkillLoadout>,
) -> supplies::Inputs {
    let mut inputs = supplies::Inputs::default();
    for costs in [
        &res.ingredients_consumed,
        &res.automation_items_consumed,
        &res.compost_consumed,
        &res.consumables_consumed,
        &res.currencies_consumed, // Includes direct_gp_cost.
    ] {
        for (id, &qty) in costs {
            *inputs.per_hour.entry(id.clone()).or_default() += qty as f64 / hours;
        }
    }
    inputs.require_potion(setup);
    inputs
}

fn ranching_treats(a: &ActivityRate) -> Option<&BTreeSet<String>> {
    let demand = &a.passive.as_deref()?.0.allocations.first()?.demand;
    demand
        .use_treats
        .then_some(demand.supplied_treats.as_ref()?)
}

fn pilot_rate_for_passive_goal(a: &ActivityRate, goal: Option<&serde_json::Value>) -> f64 {
    match goal.map_or("MelvorBase:Level", goal_type) {
        "MelvorBase:Level" => a.xp_per_hr,
        "MelvorBase:RanchingAnimalStatistic" => goal
            .and_then(|g| goal_str(g, "Statistic"))
            .and_then(|stat| a.ranching_stats_per_hr.get(stat).copied())
            .unwrap_or(0.0),
        "MelvorBase:ItemStatistic" => goal
            .and_then(|g| goal_str(g, "Item"))
            .and_then(|item| a.items_per_hr.get(item).copied())
            .unwrap_or(0.0),
        "MelvorBase:ActionGainItemValue" => a.value_per_hr,
        "MelvorBase:FarmingHarvestRecipe" => a.actions_per_hr,
        "MelvorBase:RanchingPetAnimal" => a
            .ranching_stats_per_hr
            .get("MelvorBase:RanchingPetAnimal")
            .copied()
            .unwrap_or(a.xp_per_hr),
        _ => a.xp_per_hr,
    }
}

/// Evaluates passive Farming/Ranching batches across all candidate activities and treat subsets
/// in descending pilot-rate order using exact branch-and-bound pruning: once an affordable
/// candidate finishes in `best_total_h` total hours (`active + supply`), any remaining candidate
/// whose passive wall time alone exceeds `best_total_h / 0.995` cannot beat it (even inside
/// Farming's 0.5% tie-break window), so its simulation caps cleanly at `best_total_h / 0.995 + 1e-3`.
#[allow(clippy::too_many_arguments)]
fn evaluate_passive_batches_bounded(
    catalog: &GameCatalog,
    ranching: &crate::passive::RanchContinuation,
    profile: &PlayerProfile,
    rates: &[ActivityRate],
    goal: Option<&serde_json::Value>,
    remaining: f64,
    token: &SimJobToken,
    elapsed_hours: f64,
    quote_limit: Option<f64>,
    max_total_hours: Option<f64>,
    prices: &mut supplies::Estimator<'_>,
) -> Vec<ActivityRate> {
    let is_ranching = rates.first().is_some_and(|a| {
        matches!(
            a.target,
            ChainTarget::Passive(PassiveTarget::Ranching { .. })
        )
    });
    let mut order: Vec<usize> = (0..rates.len()).collect();
    if is_ranching {
        order.sort_by(|&i, &j| {
            let ri = pilot_rate_for_passive_goal(&rates[i], goal);
            let rj = pilot_rate_for_passive_goal(&rates[j], goal);
            rj.total_cmp(&ri).then_with(|| i.cmp(&j))
        });
    }
    let mut best_total_h = max_total_hours.unwrap_or(f64::INFINITY);
    let cap_for = |best_h: f64| -> Option<f64> {
        // Ranching selects strictly minimum total hours (`rate.total_cmp`), so a small safety
        // margin above `best_total_h` is exact. Farming breaks ties across a pairwise 0.5%
        // GP/hr window that can chain across crops, so Farming only enforces the fixed outer
        // `max_total_hours` ceiling (never tightening dynamically across crops).
        let bound = best_h.is_finite().then_some(if is_ranching {
            best_h * (1.0 + 1e-6) + 1e-3
        } else {
            best_h / 0.995 + 1e-3
        });
        match (quote_limit, bound) {
            (Some(ql), Some(b)) => Some(ql.min(b)),
            (Some(ql), None) => Some(ql),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    };

    let mut out_indexed: Vec<(usize, ActivityRate)> = Vec::new();
    for idx in order {
        if token.is_cancelled() {
            break;
        }
        let a = &rates[idx];
        let animal = catalog.ranching_animals.get(&a.target_id).filter(|_| {
            matches!(
                a.target,
                ChainTarget::Passive(PassiveTarget::Ranching { .. })
            ) && !goal.is_some_and(|g| goal_type(g) == "MelvorBase:RanchingSameAnimalCount")
        });
        let enabled: BTreeSet<&String> = animal
            .into_iter()
            .flat_map(|animal| &animal.treats)
            .map(|t| &t.item_id)
            .filter(|id| !profile.ranching.blacklisted_treats.contains(*id))
            .collect();

        let baseline = passive_batch(
            catalog,
            ranching,
            profile,
            a,
            goal,
            remaining,
            token,
            (!enabled.is_empty()).then(BTreeSet::new),
            elapsed_hours,
            cap_for(best_total_h),
        );

        let mut subsets = vec![BTreeSet::new()];
        {
            let result = baseline.as_ref().and_then(|b| b.passive_result.as_ref());
            for id in enabled {
                if result.is_some_and(|r| !r.missed_treats.values().any(|ids| ids.contains(id))) {
                    continue;
                }
                for i in 0..subsets.len() {
                    let mut next = subsets[i].clone();
                    next.insert(id.clone());
                    subsets.push(next);
                }
            }
        }

        if let Some(b) = baseline {
            if is_ranching
                && let Some(h) = b.batch_hours
                && h <= best_total_h * (1.0 + 1e-6) + 1e-3
                && let Some(bill) = prices.quote_bounded(
                    &b.inputs,
                    h,
                    if best_total_h.is_finite() {
                        (best_total_h * (1.0 + 1e-6) + 1e-2 - h).max(0.0)
                    } else {
                        f64::INFINITY
                    },
                )
            {
                let total_h = h + bill.hours;
                if total_h < best_total_h {
                    best_total_h = total_h;
                }
            }
            out_indexed.push((idx, b));
        }

        if subsets.len() > 2 && best_total_h > 500.0 {
            let cap = cap_for(best_total_h);
            let sub_batches: Vec<Option<ActivityRate>> = subsets
                .into_par_iter()
                .skip(1)
                .map(|ids| {
                    if token.is_cancelled() {
                        return None;
                    }
                    passive_batch(
                        catalog,
                        ranching,
                        profile,
                        a,
                        goal,
                        remaining,
                        token,
                        Some(ids),
                        elapsed_hours,
                        cap,
                    )
                })
                .collect();
            for b in sub_batches.into_iter().flatten() {
                if is_ranching
                    && let Some(h) = b.batch_hours
                    && h <= best_total_h * (1.0 + 1e-6) + 1e-3
                    && let Some(bill) = prices.quote_bounded(
                        &b.inputs,
                        h,
                        if best_total_h.is_finite() {
                            (best_total_h * (1.0 + 1e-6) + 1e-2 - h).max(0.0)
                        } else {
                            f64::INFINITY
                        },
                    )
                {
                    let total_h = h + bill.hours;
                    if total_h < best_total_h {
                        best_total_h = total_h;
                    }
                }
                out_indexed.push((idx, b));
            }
        } else {
            for ids in subsets.into_iter().skip(1) {
                if token.is_cancelled() {
                    break;
                }
                if let Some(b) = passive_batch(
                    catalog,
                    ranching,
                    profile,
                    a,
                    goal,
                    remaining,
                    token,
                    Some(ids),
                    elapsed_hours,
                    cap_for(best_total_h),
                ) {
                    if is_ranching
                        && let Some(h) = b.batch_hours
                        && h <= best_total_h * (1.0 + 1e-6) + 1e-3
                        && let Some(bill) = prices.quote_bounded(
                            &b.inputs,
                            h,
                            if best_total_h.is_finite() {
                                (best_total_h * (1.0 + 1e-6) + 1e-2 - h).max(0.0)
                            } else {
                                f64::INFINITY
                            },
                        )
                    {
                        let total_h = h + bill.hours;
                        if total_h < best_total_h {
                            best_total_h = total_h;
                        }
                    }
                    out_indexed.push((idx, b));
                }
            }
        }
    }
    if is_ranching {
        // Restore original candidate order (stable sort preserves per-animal subset order)
        // so equal-rate / equal-treat ties select the exact same winner as unbounded evaluation.
        out_indexed.sort_by_key(|(idx, _)| *idx);
    }
    out_indexed.into_iter().map(|(_, b)| b).collect()
}

fn remaining_level_xp(profile: &PlayerProfile, skill: &str, level: u32) -> f64 {
    let current = profile
        .skills
        .get(skill)
        .map_or(0., |p| p.xp.max(standard_xp_for_level(p.level)));
    (standard_xp_for_level(level) - current).max(1.)
}

// Replay the same partition and rolls up to the requested milestone. A duration
// cap alone replants at the last harvest, charging for a crop we won't need.
// Search in primary product units (or minutes for animal time) because those
// are the passive engine's stop conditions. Yields can vary between harvests.
#[allow(clippy::too_many_arguments)]
fn passive_batch(
    catalog: &GameCatalog,
    ranching: &crate::passive::RanchContinuation,
    profile: &PlayerProfile,
    a: &ActivityRate,
    goal: Option<&serde_json::Value>,
    remaining: f64,
    token: &SimJobToken,
    supplied_treats: Option<BTreeSet<String>>,
    elapsed_hours: f64,
    quote_limit: Option<f64>,
) -> Option<ActivityRate> {
    let (pilot, seed) = a.passive.as_deref()?;
    let kind = goal.map_or("MelvorBase:Level", goal_type);
    let (needed, rate) = match kind {
        "MelvorBase:Level" => {
            let xp = if let Some(g) = goal {
                let skill = pilot.allocations.first()?.demand.target.skill_id();
                remaining_level_xp(profile, skill, goal_f64(g, "Level")? as u32)
            } else {
                remaining
            };
            (xp, a.xp_per_hr)
        }
        "MelvorBase:RanchingAnimalStatistic" => {
            let g = goal?;
            if goal_str(g, "Animal")? != a.target_id {
                return None;
            }
            (
                remaining,
                *a.ranching_stats_per_hr.get(goal_str(g, "Statistic")?)?,
            )
        }
        "MelvorBase:RanchingSameAnimalCount"
            if goal_str(goal?, "Animal")? == a.target_id && goal_bool(goal?, "SameEnclosure") =>
        {
            (goal_f64(goal?, "MinimumCount")?, 1.)
        }
        "MelvorBase:RanchingPetAnimal"
            if catalog.ranching_animals.get(&a.target_id)?.requires_pets
                && goal_str(goal?, "Variant").is_none()
                && goal_str(goal?, "Animal").is_none_or(|id| id == a.target_id) =>
        {
            (remaining, 1.)
        }
        "MelvorBase:ItemStatistic" => (remaining, *a.items_per_hr.get(goal_str(goal?, "Item")?)?),
        _ => (remaining, active_goal_rate(catalog, goal?, a, remaining)?),
    };
    if needed <= 0. || rate <= 0. {
        return None;
    }
    let mut plan = pilot.clone();
    plan.ranching = ranching.clone();
    let demand = &mut plan.allocations.first_mut()?.demand;
    demand.use_treats = supplied_treats.is_some();
    demand.supplied_treats = supplied_treats;
    let res = replay_passive_batch(
        catalog,
        profile,
        &mut plan,
        goal,
        needed,
        *seed,
        token,
        elapsed_hours,
        None,
        quote_limit,
    )?;
    let h = res.passive_wall_hours.max(1e-6);
    let mut batch = a.clone();
    if matches!(
        a.target,
        ChainTarget::Passive(PassiveTarget::Ranching { .. })
    ) {
        batch.passive = Some(std::sync::Arc::new((plan, *seed)));
        let used = catalog
            .ranching_animals
            .get(&a.target_id)
            .is_some_and(|animal| {
                animal
                    .treats
                    .iter()
                    .any(|t| res.ingredients_consumed.contains_key(&t.item_id))
            });
        batch.display_name.push_str(if used {
            " (with treats)"
        } else {
            " (no treats)"
        });
    }
    if res.ranching_pets > 0 {
        batch.ranching_stats_per_hr.insert(
            "MelvorBase:RanchingPetAnimal".into(),
            res.ranching_pets as f64 / h,
        );
    }
    batch.inputs = passive_inputs(&res, h, a.action_setup.as_ref());
    if matches!(
        a.target,
        ChainTarget::Passive(PassiveTarget::Ranching { .. })
    ) {
        batch.inputs.ranch_start = Some(elapsed_hours);
    }
    batch.actions_per_hr = res.harvests_completed.values().sum::<u64>() as f64 / h;
    batch.xp_per_hr = res.xp_by_skill.values().sum::<f64>() / h;
    batch.batch_hours = Some(h);
    batch.passive_result = Some(std::sync::Arc::new(res));
    Some(batch)
}

// These counters depend on the events of the chosen batch. Item statistics,
// animal minutes and pen updates are recorded separately on the profile.
// UI labels (for example "Sheep (no treats)") never identify an activity.
pub(crate) fn passive_goal_increments(
    catalog: &GameCatalog,
    skill: &str,
    target: &str,
    result: &PassiveTrialOutcome,
) -> BTreeMap<String, u64> {
    let mut increments = BTreeMap::new();
    for task in catalog
        .mastery_guild_tasks
        .values()
        .filter(|task| task.skill_id.as_deref() == Some(skill))
    {
        let Some(goal) = &task.goal else { continue };
        if goal_str(goal, "Category").is_some_and(|category| {
            !catalog
                .farming_recipes
                .get(target)
                .is_some_and(|r| r.category == category)
        }) || ["Recipe", "Animal"]
            .iter()
            .any(|key| goal_str(goal, key).is_some_and(|id| id != target))
        {
            continue;
        }
        let n = match goal_type(goal) {
            "MelvorBase:FarmingHarvestRecipe" => result.harvests_completed.values().sum(),
            "MelvorBase:RanchingPetAnimal" if goal_str(goal, "Variant").is_none() => {
                result.ranching_pets
            }
            "MelvorBase:ActionGainItemValue" => {
                result.item_value(catalog, goal_str(goal, "Item"), goal_str(goal, "Currency"))
            }
            _ => continue,
        };
        if n > 0 {
            increments.insert(task.id.clone(), n);
        }
    }
    increments
}

// Only the lands actually selected for this single demand lose their buffs.
fn retain_ranching_displacements(plan: &mut SlotPartitionPlan) {
    plan.displaced_ranching_lands.retain(|id| {
        plan.allocations[0].assigned_slots.iter().any(|s| {
            matches!(&s.slot, PassiveSlotRef::RanchingEnclosure { land_id, .. } if land_id == id)
        })
    });
    plan.displaced_global_bonuses
        .retain(|b| plan.displaced_ranching_lands.contains(&b.slot_id));
}

// Rush and the pinned planner use the same first qualifying event. A direct
// threshold avoids resampling the entire prefix at guessed order sizes.
#[allow(clippy::too_many_arguments)]
pub(crate) fn replay_passive_batch(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &mut SlotPartitionPlan,
    goal: Option<&serde_json::Value>,
    needed: f64,
    seed: u64,
    token: &SimJobToken,
    elapsed_hours: f64,
    combined: Option<crate::passive::PassiveGoal<'_>>,
    window_hours: Option<f64>,
) -> Option<PassiveTrialOutcome> {
    let kind = goal.map_or("MelvorBase:Level", goal_type);
    use crate::passive::PassiveGoal;
    let harvest = kind == "MelvorBase:FarmingHarvestRecipe";
    let target = plan.allocations.first()?.demand.target.clone();
    if let PassiveTarget::Ranching { animal_id, .. } = &target {
        let animal = catalog.ranching_animals.get(animal_id)?;
        let reqs = catalog.effective_ranching_animal_requirements(animal);
        if !evaluate_requirements(&reqs, profile, catalog).is_unlocked() {
            return None;
        }
        plan.allocations[0].assigned_slots.retain(|slot| {
            let PassiveSlotRef::RanchingEnclosure { land_id, .. } = &slot.slot else {
                return false;
            };
            plan.ranching.can_stock(profile, land_id, animal_id)
        });
    }
    if plan.allocations[0].assigned_slots.is_empty() {
        return None;
    }
    if kind == "MelvorBase:RanchingSameAnimalCount" {
        if !goal_bool(goal?, "SameEnclosure") || goal_str(goal?, "Animal")? != target.target_id() {
            return None;
        }
        // Select a single compatible pen. An existing stack by itself is not
        // an event. Buy only the missing animals, leaving other lands alone.
        let count = goal_f64(goal?, "MinimumCount")? as u32;
        let alloc = &mut plan.allocations[0];
        let (_, desired, mut slot) = alloc
            .assigned_slots
            .iter()
            .filter_map(|s| {
                let PassiveSlotRef::RanchingEnclosure {
                    land_id,
                    animal_limit,
                    ..
                } = &s.slot
                else {
                    return None;
                };
                let mut owned = 0u32;
                if let Some(pen) = profile.ranching.enclosures.get(land_id) {
                    for animal in &pen.animals {
                        if animal.animal_id == target.target_id() {
                            owned = owned.saturating_add(animal.count);
                        }
                    }
                }
                let desired = count.max(owned.saturating_add(1));
                (desired <= *animal_limit).then_some((desired - owned, desired, s.clone()))
            })
            .min_by_key(|(buy, desired, _)| (*buy, *desired))?;
        if let PassiveSlotRef::RanchingEnclosure { animal_limit, .. } = &mut slot.slot {
            *animal_limit = desired;
        }
        alloc.assigned_slots = vec![slot];
        alloc.demand.target_quantity = 0;
        alloc.demand.duration_hours_cap = Some(TICK_INTERVAL_MS / 3_600_000.);
        alloc.demand.use_treats = false;
        retain_ranching_displacements(plan);
        let out = crate::passive::simulate_passive_goal_at(
            catalog,
            profile,
            plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            token,
            None,
            elapsed_hours,
        )?;
        return out
            .ranching_pen_peaks
            .get(target.target_id())
            .is_some_and(|&n| n >= u64::from(count))
            .then_some(out);
    }
    if matches!(target, PassiveTarget::Ranching { .. }) {
        retain_ranching_displacements(plan);
    }
    if harvest && plan.allocations.first()?.assigned_slots.len() > needed.ceil() as usize {
        let demand = plan.allocations[0]
            .demand
            .clone()
            .with_slot_override(needed.ceil() as usize);
        *plan = partition_passive_slots(
            catalog,
            profile,
            &[demand],
            &plan.schedule,
            plan.displace_global_buffs,
        );
    }
    let count = (needed - 1e-9).ceil().max(1.) as u64;
    let stop = match kind {
        "MelvorBase:Level" => PassiveGoal::Experience(needed),
        "MelvorBase:FarmingHarvestRecipe" => PassiveGoal::Harvests(count),
        "MelvorBase:RanchingAnimalStatistic" => {
            let animal = goal_str(goal?, "Animal")?;
            let stat = goal_str(goal?, "Statistic")?;
            let cur = profile.ranching_animal_statistic(stat, animal);
            let target_val = goal_f64(goal?, "Value").unwrap_or(cur + needed);
            let mins = crate::passive::ranching_animal_minutes_needed(cur, target_val).max(1);
            PassiveGoal::AnimalMinutes(mins)
        }
        "MelvorBase:RanchingPetAnimal"
            if catalog
                .ranching_animals
                .get(target.target_id())?
                .requires_pets =>
        {
            PassiveGoal::Pets(count)
        }
        "MelvorBase:ItemStatistic" => PassiveGoal::Item(goal_str(goal?, "Item")?, count),
        "MelvorBase:ActionGainItemValue" => PassiveGoal::Value {
            item: goal_str(goal?, "Item"),
            currency: goal_str(goal?, "Currency"),
            required: count,
        },
        _ => return None,
    };
    let demand = &mut plan.allocations.first_mut()?.demand;
    // An overlapping guide batch must stop at the end of the real active
    // window, even if its next harvest or check-in falls outside that window.
    demand.duration_hours_cap = window_hours;
    demand.target_quantity = 0;
    crate::passive::simulate_passive_goal_at(
        catalog,
        profile,
        plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        token,
        Some(combined.unwrap_or(stop)),
        elapsed_hours,
    )
}

fn incidental_rate(
    catalog: &GameCatalog,
    task: &MasteryGuildTask,
    activity: &ActivityRate,
    remaining: f64,
) -> Option<f64> {
    let cond = task.condition_goal.as_ref();
    task_rate(catalog, task, activity, remaining).or_else(|| {
        let cond = cond?;
        if activity.passive.is_some() {
            return None;
        }
        match goal_type(cond) {
            "MelvorBase:ItemStatistic" => {
                if !activity.earns_item_statistic(goal_str(cond, "Statistic")?) {
                    return None;
                }
                activity.items_per_hr.get(goal_str(cond, "Item")?).copied()
            }
            "MelvorBase:AgilityCourseStatistic" => {
                let cid = goal_str(cond, "Course")?;
                (activity.target_id == cid
                    && activity.is_safe_combat
                    && activity.actions_per_hr > 1e-6)
                    .then_some(activity.actions_per_hr)
            }
            "MelvorBase:SlayerMasterStatistic" => {
                let mid = goal_str(cond, "Master")?;
                (activity.target_id == mid
                    && activity.is_safe_combat
                    && activity.actions_per_hr > 1e-6)
                    .then_some(activity.actions_per_hr)
            }
            "MelvorBase:AstrologyEventStatistic" => {
                let ev = goal_str(cond, "Event")?;
                activity
                    .astrology_events_per_hr
                    .get(ev)
                    .copied()
                    .filter(|&r| r > 1e-6)
            }
            _ => None,
        }
    })
}

type SpotGroupSteps = (f64, Vec<(usize, f64)>);

// A required kill or craft can also pay down a level goal. Level numbers
// are not linear. Use the remaining XP, including progress within a level.
fn shared_fraction(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    task: &MasteryGuildTask,
    activity: &ActivityRate,
    hours: f64,
    remaining: f64,
) -> f64 {
    if let Some(goal) = task.condition_goal.as_ref()
        && goal_type(goal) == "MelvorBase:Level"
        && let Some(skill) = task.skill_id.as_deref()
        && goal["Data"]["Component"]["Entity"] == skill
        && let Some(level) = goal_f64(goal, "Level")
    {
        return (activity.xp_per_hr * hours / remaining_level_xp(profile, skill, level as u32))
            .clamp(0., 1.);
    }
    let rate = incidental_rate(catalog, task, activity, remaining).unwrap_or(0.);
    if remaining <= 0. {
        return 0.;
    }
    (rate * hours / remaining).clamp(0., 1.)
}

// The independent prices used by the knapsack can put a short, redundant
// group first. A simultaneous group still needs its longest outstanding
// task. Shorter unrelated tasks do not erase a saving on that bottleneck.
// This only orders the work. Event credit and rescoring determine progress.
fn prioritize_shared_progress(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    tasks: &HashMap<&str, &MasteryGuildTask>,
    rows: &[MasteryRushTaskRow],
    rates: &[ActivityRate],
    groups: &mut [SpotGroupSteps],
) {
    if groups.len() < 2 {
        return;
    }
    let (mut best, mut saved) = (0, 0.);
    for (i, (_, steps)) in groups.iter().enumerate() {
        let Some(&(last, _)) = steps.last() else {
            continue;
        };
        let row = &rows[last];
        if row.supply_bill.training.is_some() {
            continue;
        }
        let Some(activity) = rates.iter().find(|a| {
            Some(&a.target) == row.best_activity_target.as_ref()
                && a.action_setup == row.supply_bill.setup
                && a.priority_fish_name == row.priority_fish_name
                && a.passive.is_none()
        }) else {
            continue;
        };
        let mut savings = 0.;
        for (j, (hours, other)) in groups.iter().enumerate() {
            if i == j {
                continue;
            }
            let mut left = 0.0_f64;
            for &(idx, _) in other {
                let target = &rows[idx];
                let covered = tasks
                    .get(target.task_id.as_str())
                    .filter(|_| target.supply_bill.training.is_none())
                    .map_or(0., |task| {
                        shared_fraction(
                            catalog,
                            profile,
                            task,
                            activity,
                            row.supply_bill.active_hours,
                            target.remaining_progress,
                        )
                    });
                left = left.max(target.estimated_hours * (1. - covered));
            }
            savings += (hours - left).max(0.);
        }
        if savings > saved + 1e-9 {
            best = i;
            saved = savings;
        }
    }
    groups[..=best].rotate_right(1);
}

// A wave can change stance, style and prayer availability within one
// activity. Count its qualifying events even when the activity ID is a dungeon.
fn task_rate(
    catalog: &GameCatalog,
    task: &MasteryGuildTask,
    activity: &ActivityRate,
    remaining: f64,
) -> Option<f64> {
    if !activity.is_safe_combat
        && matches!(
            activity.target,
            ChainTarget::SkillAction(
                SkillActionTarget::Agility { .. } | SkillActionTarget::Thieving { .. }
            )
        )
    {
        return None;
    }
    if matches!(activity.target, ChainTarget::Combat(_)) {
        return activity
            .combat_counters
            .get(&task.id)
            .copied()
            .filter(|r| activity.is_safe_combat && *r > 0. && r.is_finite());
    }
    active_goal_rate(catalog, task.goal.as_ref()?, activity, remaining)
}

/// Runtime activity rates and prospective unlocks must apply all of the
/// recipe filters together. Several tiers share the same subcategory.
fn matches_recipe_goal(
    goal: &serde_json::Value,
    id: &str,
    category: Option<&str>,
    subcategory: Option<&str>,
    goal_categories: &[String],
) -> bool {
    goal_str(goal, "Recipe").is_none_or(|s| s == id)
        && goal_str(goal, "Category").is_none_or(|s| Some(s) == category)
        && goal_str(goal, "Subcategory").is_none_or(|s| Some(s) == subcategory)
        && goal_str(goal, "GoalCategory").is_none_or(|s| goal_categories.iter().any(|c| s == c))
}

fn active_goal_rate(
    catalog: &GameCatalog,
    goal: &serde_json::Value,
    a: &ActivityRate,
    remaining: f64,
) -> Option<f64> {
    if !matches_recipe_goal(
        goal,
        &a.target_id,
        a.category.as_deref(),
        a.subcategory.as_deref(),
        &a.goal_categories,
    ) {
        return None;
    }
    if let Some(af) = goal_str(goal, "Animal")
        && a.target_id != af
    {
        return None;
    }
    if let Some(ef) = goal_str(goal, "Enemy")
        && a.target_id != ef
    {
        return None;
    }
    if let Some(lf) = goal_str(goal, "Location")
        && a.location_id.as_deref() != Some(lf)
    {
        return None;
    }
    if let Some(ttf) = goal_str(goal, "TargetType")
        && a.thieving_target_type.as_deref() != Some(ttf)
    {
        return None;
    }
    if let Some(pgf) = goal_str(goal, "PotionGroup")
        && a.potion_group.as_deref() != Some(pgf)
    {
        return None;
    }
    if let Some(pf) = goal_str(goal, "Potency")
        && a.potency_id.as_deref() != Some(pf)
    {
        return None;
    }
    let use_output_qty = goal_bool(goal, "UseOutputQuantity");
    let rate = match goal_type(goal) {
        "MelvorBase:WoodcuttingCutTree"
        | "MelvorBase:MiningMineRock"
        | "MelvorBase:FiremakingBurnRecipe"
        | "MelvorBase:ThievingPickpocketTargetType"
        | "MelvorBase:FarmingHarvestRecipe" => a.actions_per_hr,
        "MelvorBase:CookRecipe" if !use_output_qty => {
            a.payouts.cooked_per_hour.unwrap_or(a.actions_per_hr)
        }
        "MelvorBase:ArtisanCreateRecipe" if !use_output_qty => a.actions_per_hr,
        "MelvorBase:ArtisanCreateRecipeGoalCategory"
        | "MelvorBase:CookRecipe"
        | "MelvorBase:ArtisanCreateRecipe"
        | "MelvorBase:HerbloreBrewPotionGroup"
        | "MelvorBase:HerbloreBrewPotionCategory" => {
            a.payouts.output_rate(remaining, a.outputs_per_hr)
        }
        "MelvorBase:HuntingTrapAnimal" | "MelvorBase:HuntingTrapAnimalLocation" => {
            a.inputs.catches(goal, a.actions_per_hr)
        }
        "MelvorBase:FishingFishRecipe" => a.payouts.catches_per_hour,
        "MelvorBase:ArtisanCompleteStep" => {
            let steps = catalog.artisan_recipes.get(&a.target_id)?.steps.max(1) as f64;
            if remaining > 0. {
                // A partially filled last craft still costs a complete recipe.
                a.actions_per_hr * remaining / (remaining / steps).ceil()
            } else {
                a.actions_per_hr * steps
            }
        }
        "MelvorBase:WoodcuttingDamageTree" => a.woodcutting_damage_per_hr,
        "MelvorBase:WoodcuttingInstantCut"
        | "MelvorBase:MiningEarlyBreak"
        | "MelvorBase:ArtisanSkipStep" => a.instant_or_skip_per_hr,
        "MelvorBase:ActionGainItemValue" => {
            let currency = goal_str(goal, "Currency");
            let item_filter = goal_str(goal, "Item");
            let base = a
                .items_per_hr
                .iter()
                .chain(
                    a.payouts
                        .sacrificed_per_hour
                        .iter()
                        .map(|(id, rate)| (id, rate)),
                )
                .filter(|(id, _)| item_filter.is_none_or(|i| i == *id))
                .filter_map(|(id, rate)| catalog.items.get(id).map(|item| (&item.sells_for, rate)))
                .filter(|(price, _)| currency.is_none_or(|c| c == price.currency_id))
                .map(|(price, rate)| price.quantity.max(0) as f64 * rate)
                .sum();
            overgrowth::rate(catalog, a, goal, base, remaining, 0.)
        }
        "MelvorBase:ArtisanPreserveItem"
        | "MelvorBase:PreserveHerbloreItem"
        | "MelvorBase:PreserveCookingItem" => {
            if let Some(iid) = goal_str(goal, "Item") {
                a.preserved_per_hr.get(iid).copied().unwrap_or_default()
            } else {
                a.preservation_per_hr
            }
        }
        "MelvorBase:RanchingPetAnimal" => *a.ranching_stats_per_hr.get(goal_type(goal))?,
        _ => return None,
    };
    let rate = finite_consumables::rate(catalog, a, goal, rate, remaining, 0.0);
    (rate.is_finite() && rate > 1e-6).then_some(rate)
}

/// Evaluates the fastest unlocked activity in `rates` that advances `task` and returns
/// `(rate_per_hour, best_activity_ref, status, lock_reason, detail)`.
#[cfg(test)]
fn match_task_to_best_activity<'a>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    task: &MasteryGuildTask,
    remaining_progress: f64,
    rates: &'a [ActivityRate],
    prices: &mut supplies::Estimator<'_>,
) -> (
    f64,
    Option<&'a ActivityRate>,
    MasteryTaskStatus,
    Option<String>,
    String,
) {
    match_task_to_best_activity_with_ceiling(
        catalog,
        profile,
        skill_id,
        task,
        remaining_progress,
        rates,
        prices,
        f64::INFINITY,
        &mut None,
    )
}

struct ActivityQuote<'a> {
    activity: &'a ActivityRate,
    hours: f64,
    bill: Box<supplies::Bill>,
}

fn price_activity(
    prices: &mut supplies::Estimator<'_>,
    activity: &ActivityRate,
    active: f64,
    bound: f64,
) -> supplies::QuoteOutcome {
    if active > bound {
        return supplies::QuoteOutcome::BudgetExceeded;
    }
    let budget = (bound - active).max(0.);
    match finite_consumables::blended(activity, active) {
        finite_consumables::Query::Unreachable => supplies::QuoteOutcome::Impossible,
        finite_consumables::Query::Value(bl) => {
            prices.quote_bounded_outcome(&bl.inputs, active, budget)
        }
        finite_consumables::Query::NoProjection => {
            prices.quote_bounded_outcome(&activity.inputs, active, budget)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn match_task_to_best_activity_with_ceiling<'a>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    task: &MasteryGuildTask,
    remaining_progress: f64,
    rates: &'a [ActivityRate],
    prices: &mut supplies::Estimator<'_>,
    ceiling: f64,
    winning_quote: &mut Option<ActivityQuote<'a>>,
) -> (
    f64,
    Option<&'a ActivityRate>,
    MasteryTaskStatus,
    Option<String>,
    String,
) {
    if skill_id == "MelvorBase:Ranching"
        && let Some(goal) = task
            .goal
            .as_ref()
            .or(task.condition_goal.as_ref())
            .or_else(|| catalog.mastery_guild_triggers.get(&task.id))
        && let Some(animal) =
            goal_str(goal, "Animal").and_then(|id| catalog.ranching_animals.get(id))
    {
        let reqs = catalog.effective_ranching_animal_requirements(animal);
        let gates = evaluate_requirements(&reqs, profile, catalog);
        if !gates.is_unlocked() {
            let unmet = gates
                .unmet()
                .iter()
                .map(|g| g.description.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let reason = format!("{} requires {unmet}", animal.display_name);
            return (
                0.,
                None,
                MasteryTaskStatus::Locked,
                Some(reason.clone()),
                reason,
            );
        }
    }
    enum PickOutcome<'b> {
        Found(&'b ActivityRate, f64),
        PrunedByCeiling,
        Unavailable,
    }
    let mut pick_fastest = |mut iter: Vec<(&'a ActivityRate, f64)>| -> PickOutcome<'a> {
        let mut best: Option<(&'a ActivityRate, f64)> = None;
        let mut pruned_by_ceiling = false;
        for (a, raw) in &mut iter {
            if let Some(h) = a.batch_hours {
                *raw = remaining_progress / h;
            }
        }
        iter.sort_by(|a, b| b.1.total_cmp(&a.1));
        let valid: Vec<(&'a ActivityRate, f64)> = iter
            .into_iter()
            .filter(|(_, r)| r.is_finite() && *r > 1e-6)
            .collect();
        let n_valid = valid.len();
        let chain_bound = |base_h: f64, steps: usize| -> f64 {
            if !base_h.is_finite() {
                return f64::INFINITY;
            }
            if skill_id == "MelvorBase:Ranching" {
                base_h * (1.0 + 1e-6) + 1e-2
            } else if steps <= 1000 {
                base_h / 0.995_f64.powi(steps as i32) + 1e-2
            } else {
                f64::INFINITY
            }
        };
        let mut initial_bound_h = chain_bound(ceiling, n_valid.min(10));
        // Get an early upper bound. Fold this quote at its original
        // position so that consecutive GP tie-breaks keep their order.
        let mut seed = None;
        if n_valid > 2
            && remaining_progress > 0.0
            && (skill_id == "MelvorBase:Ranching" || n_valid <= 1000)
        {
            let is_direct_seed = |cand: &ActivityRate| {
                cand.inputs
                    .per_hour
                    .keys()
                    .all(|id| prices.seed_input(id).direct)
            };
            let is_passive_or_cooking_input = |id: &str| prices.seed_input(id).passive_or_cooking;
            let is_cheap_seed = |cand: &ActivityRate| -> bool {
                cand.inputs
                    .per_hour
                    .keys()
                    .all(|item_id| !is_passive_or_cooking_input(item_id))
            };
            let seed_opt = valid
                .iter()
                .find(|&&(c, _)| c.inputs.per_hour.is_empty())
                .or_else(|| valid.iter().find(|&&(c, _)| is_direct_seed(c)))
                .or_else(|| valid.iter().find(|&&(c, _)| is_cheap_seed(c)))
                .or_else(|| {
                    valid.iter().min_by(|&&(ca, ra), &&(cb, rb)| {
                        let ha = remaining_progress / ra;
                        let hb = remaining_progress / rb;
                        let pa: f64 = ca
                            .inputs
                            .per_hour
                            .iter()
                            .filter(|(id, _)| is_passive_or_cooking_input(id))
                            .map(|(_, r)| ha * r)
                            .sum();
                        let pb: f64 = cb
                            .inputs
                            .per_hour
                            .iter()
                            .filter(|(id, _)| is_passive_or_cooking_input(id))
                            .map(|(_, r)| hb * r)
                            .sum();
                        pa.total_cmp(&pb).then_with(|| ha.total_cmp(&hb))
                    })
                });
            if let Some(&(cand, raw)) = seed_opt {
                let active = remaining_progress / raw;
                if active <= initial_bound_h {
                    let outcome = price_activity(prices, cand, active, initial_bound_h);
                    if let supplies::QuoteOutcome::Found(bill) = &outcome {
                        initial_bound_h =
                            initial_bound_h.min(chain_bound(active + bill.hours, n_valid));
                    }
                    seed = Some((cand, raw, outcome));
                }
            }
        }
        let mut winning_raw = 0.0;
        let update_best = |best: &mut Option<(&'a ActivityRate, f64)>,
                           winning_raw: &mut f64,
                           cand: &'a ActivityRate,
                           raw: f64,
                           active: f64,
                           bill: &supplies::Bill| {
            let rate = if remaining_progress > 0.0 {
                remaining_progress / (active + bill.hours)
            } else {
                raw
            };
            *best = match *best {
                None => Some((cand, rate)),
                Some((cur, cur_rate)) => {
                    let rel_diff = (rate - cur_rate).abs() / cur_rate.max(rate).max(1e-9);
                    let effective_potion = |act: &ActivityRate| {
                        if let Some(lo) = act.action_setup.as_ref() {
                            lo.potion.as_ref().filter(|p| p.enabled).cloned()
                        } else if let ChainTarget::Combat(ct) = &act.target {
                            projections::combat_setup(profile, ct, None)
                                .potion
                                .filter(|p| p.enabled)
                        } else {
                            profile
                                .loadout_for_skill(skill_id)
                                .potion
                                .filter(|p| p.enabled)
                        }
                    };
                    let candidate_potion = effective_potion(cand);
                    let current_potion = effective_potion(cur);
                    // Spend no extra doses on a tie, even if the boosted method
                    // yields more GP or happens to be evaluated first.
                    let better = if candidate_potion != current_potion {
                        rate > cur_rate || (rate == cur_rate && candidate_potion.is_none())
                    } else if skill_id == "MelvorBase:Ranching" {
                        rate.total_cmp(&cur_rate)
                            .then_with(|| {
                                ranching_treats(cur)
                                    .map(BTreeSet::len)
                                    .cmp(&ranching_treats(cand).map(BTreeSet::len))
                            })
                            .is_gt()
                    } else if rel_diff <= 0.005 {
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
            if best.is_some_and(|(chosen, _)| std::ptr::eq(chosen, cand)) {
                *winning_raw = raw;
            }
        };
        // Once an incumbent `best` exists, element `offset` ahead of it can step
        // slower by at most `offset + 1` consecutive 0.5% GP/hr tie-breaks
        // (`1.005^(offset+1)`), regardless of `n_valid`. This stays strictly finite
        // and tight even when `n_valid > 1000` (e.g. Combat/Prayer with many kits).
        let bound_for_step = |best: Option<(&ActivityRate, f64)>, steps_ahead: usize| -> f64 {
            if let Some((_, cur_rate)) = best
                && remaining_progress > 0.0
            {
                let cur_h = remaining_progress / cur_rate;
                initial_bound_h.min(chain_bound(cur_h, steps_ahead))
            } else {
                initial_bound_h
            }
        };
        let mut pos = 0;
        'chunks: while pos < n_valid {
            if best.is_some_and(|(_, rate)| valid[pos].1 < rate * 0.995) {
                break;
            }
            // Land an incumbent before speculating on other candidates.
            // Thereafter each worker has a bound for its own tie-break step.
            let parallel = n_valid > 8 && best.is_some() && bound_for_step(best, 8).is_finite();
            let end = (pos + if parallel { 8 } else { 1 }).min(n_valid);
            let chunk = &valid[pos..end];
            let seed_slot = seed.as_ref().and_then(|&(act, raw, _)| {
                chunk
                    .iter()
                    .position(|&(a, r)| std::ptr::eq(a, act) && raw == r)
            });
            let evaluate = |local: &mut supplies::Estimator<'_>, offset: usize| {
                if seed_slot == Some(offset) {
                    return None;
                }
                let (cand, raw) = chunk[offset];
                Some(price_activity(
                    local,
                    cand,
                    remaining_progress / raw,
                    bound_for_step(best, offset + 1),
                ))
            };
            let quotes: Vec<_> = if chunk.len() == 1 {
                vec![evaluate(prices, 0)]
            } else {
                (0..chunk.len())
                    .into_par_iter()
                    .map_init(|| prices.fork_shared(), evaluate)
                    .collect()
            };
            for (&(cand, raw), quote) in chunk.iter().zip(quotes) {
                if best.is_some_and(|(_, rate)| raw < rate * 0.995) {
                    break 'chunks;
                }
                let active = remaining_progress / raw;
                let outcome = quote.unwrap_or_else(|| seed.take().expect("reserved seed quote").2);
                match outcome {
                    supplies::QuoteOutcome::Found(bill) if active <= bound_for_step(best, 1) => {
                        update_best(&mut best, &mut winning_raw, cand, raw, active, &bill);
                        if best.is_some_and(|(chosen, _)| std::ptr::eq(chosen, cand)) {
                            *winning_quote = Some(ActivityQuote {
                                activity: cand,
                                hours: active,
                                bill,
                            });
                        }
                    }
                    supplies::QuoteOutcome::Found(_) | supplies::QuoteOutcome::BudgetExceeded => {
                        pruned_by_ceiling |= ceiling.is_finite() && best.is_none();
                    }
                    supplies::QuoteOutcome::Impossible => {}
                }
            }
            pos = end;
        }
        match best {
            Some((act, _)) => PickOutcome::Found(act, winning_raw),
            None if pruned_by_ceiling => PickOutcome::PrunedByCeiling,
            None => PickOutcome::Unavailable,
        }
    };

    let format_activity_label = |act: &ActivityRate| -> String {
        match act.priority_fish_name.as_deref() {
            Some(fish) => format!("{} · Priority: {fish}", act.display_name),
            None => act.display_name.clone(),
        }
    };

    if let Some(trigger) = catalog.mastery_guild_triggers.get(&task.id)
        && goal_type(trigger) == "MelvorBase:RanchingSameAnimalCount"
        && goal_bool(trigger, "SameEnclosure")
    {
        let animal = goal_str(trigger, "Animal").unwrap_or_default();
        let count = goal_f64(trigger, "MinimumCount").unwrap_or(1.) as u64;
        match pick_fastest(
            rates
                .iter()
                .filter(|a| a.target_id == animal && a.passive_result.is_some())
                .map(|a| (a, 1.))
                .collect(),
        ) {
            PickOutcome::Found(a, rate) => {
                return (
                    rate,
                    Some(a),
                    MasteryTaskStatus::Ready,
                    None,
                    format!("Bring one {} enclosure to {count} animals", a.display_name),
                );
            }
            PickOutcome::PrunedByCeiling => {
                return (0.0, None, MasteryTaskStatus::Locked, None, String::new());
            }
            PickOutcome::Unavailable => {}
        }
        let reason = format!(
            "Need an eligible {} pen with room for {count} and an animal-count change",
            recipe_or_entity_name(catalog, animal)
        );
        return (
            0.,
            None,
            MasteryTaskStatus::Locked,
            Some(reason.clone()),
            reason,
        );
    }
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
        let animal_filter = goal_str(goal, "Animal");
        let potion_group_filter = goal_str(goal, "PotionGroup");
        let enemy_filter = goal_str(goal, "Enemy");

        let scored_all: Vec<(&ActivityRate, f64)> = rates
            .iter()
            .filter_map(|a| task_rate(catalog, task, a, remaining_progress).map(|rate| (a, rate)))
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

        match pick_fastest(scored_ok.clone()) {
            PickOutcome::Found(best, rate) => {
                let detail = if gt == "MelvorBase:RanchingPetAnimal" {
                    format!(
                        "Pet {} when due at check-ins, including new arrivals",
                        best.display_name
                    )
                } else if best.batch_hours.is_some() {
                    format!("{} ({}/hr)", format_activity_label(best), format_rate(rate))
                } else {
                    format!("{} ({:.0}/hr)", format_activity_label(best), rate)
                };
                return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
            }
            PickOutcome::PrunedByCeiling => {
                return (0.0, None, MasteryTaskStatus::Locked, None, String::new());
            }
            PickOutcome::Unavailable => {}
        }

        // If an unlocked Thieving activity matches this task but falls below the user's
        // `min_thieving_success_chance` threshold, return it with its full stealth advisory!
        if scored_all.len() > scored_ok.len()
            && let PickOutcome::Found(best_below, _) = pick_fastest(scored_all)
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

        if !scored_ok.is_empty() {
            let mut reason = prices.shortfall(&scored_ok, remaining_progress);
            if let Some(animal) = animal_filter.and_then(|id| catalog.hunting_animals.get(id))
                && animal.enable_trapless
            {
                let gates = evaluate_requirements_with_lookup(
                    &animal.trapless_requirements,
                    profile,
                    catalog.acquisition_index.lookup(),
                );
                if !gates.is_unlocked() {
                    let needed = gates
                        .unmet()
                        .iter()
                        .map(|g| g.description.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    reason.push_str(&format!(". Trapless requires {needed}"));
                }
            }
            return (
                0.,
                None,
                MasteryTaskStatus::Locked,
                Some(reason.clone()),
                reason,
            );
        }

        if gt.starts_with("MelvorBase:Combat") || gt == "MelvorBase:SpendPrayerCurrency" {
            let (status, reason) = matchup::explain(catalog, profile, goal, rates);
            return (0., None, status, Some(reason.clone()), reason);
        }

        // Not matched by any unlocked activity: classify as Locked vs ManualOrRng
        let target_label = recipe_filter
            .or(animal_filter)
            .or(enemy_filter)
            .map(|id| recipe_or_entity_name(catalog, id))
            .or_else(|| potion_group_filter.map(|s| short_id(s).to_string()))
            .or_else(|| cat_filter.map(|s| short_id(s).to_string()));
        if gt == "MelvorBase:RanchingPetAnimal" {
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
            "MelvorBase:PetUnlocked" => {
                if let Some(trigger) = d_str("Pet").and_then(|id| catalog.pet_xp_triggers.get(id))
                    && let Some(skill) = catalog.skills.get(&trigger.skill_id)
                {
                    let scale = trigger.scale_factor;
                    // With many small independent gains, the no-unlock chance
                    // approaches exp(-total_xp / scale).
                    let xp_50 = scale * std::f64::consts::LN_2;
                    let mut detail = format!(
                        "Each {} XP gain has a pet chance of gained XP ÷ {scale} (capped at 100%).",
                        skill.display_name
                    );
                    if xp_50 >= 1_000_000.0 {
                        detail.push_str(&format!(
                            " About {:.2} million XP for a 50% chance across many small gains.",
                            xp_50 / 1_000_000.0
                        ));
                    } else if xp_50 >= 1.0 {
                        detail.push_str(&format!(
                            " About {xp_50:.0} XP for a 50% chance across many small gains."
                        ));
                    }
                    return (0.0, None, MasteryTaskStatus::ManualOrRng, None, detail);
                }
            }
            "MelvorBase:ItemStatistic" => {
                if let (Some(iid), Some(stat)) = (d_str("Item"), d_str("Statistic")) {
                    let scored_all: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.is_safe_combat && a.earns_item_statistic(stat))
                        .filter_map(|a| {
                            a.items_per_hr
                                .get(iid)
                                .map(|&r| {
                                    let base = a.payouts.item_rate(iid, remaining_progress, r);
                                    let base = overgrowth::rate(
                                        catalog,
                                        a,
                                        cond,
                                        base,
                                        remaining_progress,
                                        0.,
                                    );
                                    finite_consumables::rate(
                                        catalog,
                                        a,
                                        cond,
                                        base,
                                        remaining_progress,
                                        0.,
                                    )
                                })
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
                    let scored_ok_len = scored_ok.len();
                    match pick_fastest(scored_ok) {
                        PickOutcome::Found(best, rate) => {
                            let detail = format!(
                                "{} ({} {}/hr)",
                                format_activity_label(best),
                                format_rate(rate),
                                item_name(catalog, iid)
                            );
                            return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
                        }
                        PickOutcome::PrunedByCeiling => {
                            return (0.0, None, MasteryTaskStatus::Locked, None, String::new());
                        }
                        PickOutcome::Unavailable => {}
                    }
                    if scored_all.len() > scored_ok_len
                        && let PickOutcome::Found(best_below, _) = pick_fastest(scored_all)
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
                let level_skill = data
                    .and_then(|d| d.get("Component"))
                    .and_then(|c| c.get("Entity"))
                    .and_then(serde_json::Value::as_str);
                if level_skill != Some(skill_id) {
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::ManualOrRng,
                        None,
                        "Requires training a different skill".to_string(),
                    );
                }
                let target_lvl = d_f64("Level").unwrap_or(1.0) as u32;
                let rem_xp = remaining_level_xp(profile, skill_id, target_lvl);
                let scored: Vec<(&ActivityRate, f64)> = rates
                    .iter()
                    .filter(|a| {
                        a.xp_per_hr > 1e-6
                            && a.is_safe_combat
                            && a.thieving_advisory
                                .as_ref()
                                .is_none_or(|adv| adv.meets_threshold)
                    })
                    .filter_map(|a| {
                        let hours = match finite_consumables::hours_for_xp(a, rem_xp) {
                            finite_consumables::Query::Unreachable => return None,
                            finite_consumables::Query::Value(h) => h,
                            finite_consumables::Query::NoProjection => rem_xp / a.xp_per_hr,
                        };
                        (hours > 1e-12 && hours.is_finite())
                            .then_some((a, remaining_progress / hours))
                    })
                    .collect();
                match pick_fastest(scored) {
                    PickOutcome::Found(best, prog_per_hr) => {
                        let eff_xp_hr = if remaining_progress > 0.0 {
                            rem_xp * prog_per_hr / remaining_progress
                        } else {
                            best.xp_per_hr
                        };
                        let detail = format!("{} ({:.0} XP/hr)", best.display_name, eff_xp_hr);
                        return (
                            prog_per_hr,
                            Some(best),
                            MasteryTaskStatus::Ready,
                            None,
                            detail,
                        );
                    }
                    PickOutcome::PrunedByCeiling => {
                        return (0.0, None, MasteryTaskStatus::Locked, None, String::new());
                    }
                    PickOutcome::Unavailable => {}
                }
            }
            "MelvorBase:AgilityCourseStatistic" => {
                if let Some(cid) = d_str("Course") {
                    let unlocked_any = rates
                        .iter()
                        .any(|a| a.target_id == cid && a.actions_per_hr > 1e-6);
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| {
                            a.target_id == cid && a.actions_per_hr > 1e-6 && a.is_safe_combat
                        })
                        .filter_map(|a| {
                            let laps_hr = match finite_consumables::hours_for_actions(
                                a,
                                remaining_progress,
                            ) {
                                finite_consumables::Query::Unreachable => return None,
                                finite_consumables::Query::Value(h) => {
                                    if h > 1e-12 && h.is_finite() {
                                        remaining_progress / h
                                    } else {
                                        return None;
                                    }
                                }
                                finite_consumables::Query::NoProjection => a.actions_per_hr,
                            };
                            Some((a, laps_hr))
                        })
                        .collect();
                    match pick_fastest(scored) {
                        PickOutcome::Found(best, laps_hr) => {
                            let detail = format!("{} ({:.1} laps/hr)", best.display_name, laps_hr);
                            return (laps_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                        }
                        PickOutcome::PrunedByCeiling => {
                            return (0.0, None, MasteryTaskStatus::Locked, None, String::new());
                        }
                        PickOutcome::Unavailable => {}
                    }
                    let reason = if unlocked_any {
                        format!(
                            "No safe Agility path for {} with current HP/food",
                            recipe_or_entity_name(catalog, cid)
                        )
                    } else {
                        format!(
                            "{} is not yet unlocked",
                            recipe_or_entity_name(catalog, cid)
                        )
                    };
                    return (
                        0.0,
                        None,
                        MasteryTaskStatus::Locked,
                        Some(reason.clone()),
                        reason,
                    );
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
                    match pick_fastest(scored) {
                        PickOutcome::Found(best, tasks_hr) => {
                            let detail =
                                format!("{} ({:.2} tasks/hr)", best.display_name, tasks_hr);
                            return (tasks_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                        }
                        PickOutcome::PrunedByCeiling => {
                            return (0.0, None, MasteryTaskStatus::Locked, None, String::new());
                        }
                        PickOutcome::Unavailable => {}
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
                            let ev_hr = match finite_consumables::hours_for_astrology_event(
                                a,
                                ev,
                                remaining_progress,
                            ) {
                                finite_consumables::Query::Unreachable => return None,
                                finite_consumables::Query::Value(h) => {
                                    if h > 1e-12 && h.is_finite() {
                                        remaining_progress / h
                                    } else {
                                        return None;
                                    }
                                }
                                finite_consumables::Query::NoProjection => {
                                    let base =
                                        a.astrology_events_per_hr.get(ev).copied().unwrap_or(0.0);
                                    if base <= 1e-6 {
                                        return None;
                                    }
                                    base
                                }
                            };
                            Some((a, ev_hr))
                        })
                        .collect();
                    match pick_fastest(scored) {
                        PickOutcome::Found(best, ev_hr) => {
                            let detail =
                                format!("{} ({} events/hr)", best.display_name, format_rate(ev_hr));
                            return (ev_hr, Some(best), MasteryTaskStatus::Ready, None, detail);
                        }
                        PickOutcome::PrunedByCeiling => {
                            return (0.0, None, MasteryTaskStatus::Locked, None, String::new());
                        }
                        PickOutcome::Unavailable => {}
                    }
                }
            }
            "MelvorBase:RanchingAnimalStatistic" => {
                if let Some(aid) = d_str("Animal")
                    && let Some(stat) = d_str("Statistic")
                {
                    let scored: Vec<(&ActivityRate, f64)> = rates
                        .iter()
                        .filter(|a| a.target_id == aid)
                        .filter_map(|a| a.ranching_stats_per_hr.get(stat).map(|&rate| (a, rate)))
                        .collect();
                    match pick_fastest(scored.clone()) {
                        PickOutcome::Found(best, rate) => {
                            let detail = format!(
                                "Raise {} ({rate:.2} animal-hours per hour)",
                                best.display_name
                            );
                            return (rate, Some(best), MasteryTaskStatus::Ready, None, detail);
                        }
                        PickOutcome::PrunedByCeiling => {
                            return (0.0, None, MasteryTaskStatus::Locked, None, String::new());
                        }
                        PickOutcome::Unavailable => {}
                    }
                    let reason = if scored.is_empty() {
                        format!(
                            "No available enclosure for {}",
                            recipe_or_entity_name(catalog, aid)
                        )
                    } else {
                        prices.shortfall(&scored, remaining_progress)
                    };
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

// Higher potion tiers check lifetime production, including brews spent
// since. This updates only the private forecast. Paid replay credits the
// actual number of products and checks the recipe again before training.
fn project_brews(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    activity: &ActivityRate,
    hours: f64,
) -> bool {
    project_brews_with_spent(catalog, profile, activity, hours, None)
}

fn project_brews_with_spent(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    activity: &ActivityRate,
    hours: f64,
    prior_spent: Option<&BTreeMap<String, f64>>,
) -> bool {
    const STAT: &str = "MelvorBase:HerbloreItemGained";
    if !matches!(
        activity.target,
        ChainTarget::SkillAction(SkillActionTarget::Herblore { .. })
    ) || hours <= 0.
    {
        return false;
    }
    let mut crossed = false;
    for (item, rate) in &activity.items_per_hr {
        let item_goal = serde_json::json!({
            "Type": "MelvorBase:ItemStatistic",
            "Data": { "Item": item },
        });
        let eff_rate = finite_consumables::rate_with_spent(
            catalog,
            activity,
            &item_goal,
            *rate,
            0.0,
            hours,
            prior_spent,
        );
        let gain = hours * eff_rate;
        if !gain.is_finite() || gain <= 0. {
            continue;
        }
        let before = profile.item_statistic(STAT, item);
        let mut after = before + gain;
        if (after.round() - after).abs() < 1e-9 {
            after = after.round();
        }
        profile.set_item_statistic(STAT, item, after);
        crossed |= catalog.herblore_recipes.values().any(|recipe| {
            catalog
                .effective_herblore_recipe_requirements(recipe)
                .iter()
                .any(|r| {
                    matches!(
                        &r.kind,
                        RequirementKind::ItemStatistic {
                            statistic_id,
                            item_id,
                            value,
                        } if statistic_id == STAT
                            && item_id == item
                            && before < *value
                            && after >= *value
                    )
                })
        });
    }
    crossed
}

#[allow(clippy::too_many_arguments)]
fn credit_incidental_task_progress(
    catalog: &GameCatalog,
    tasks: &[&mi2_data::MasteryGuildTask],
    completed_in_plan: &HashSet<String>,
    activity: &ActivityRate,
    active_hours: f64,
    actions: f64,
    working_goal_prog: &mut HashMap<&str, (f64, f64, bool)>,
    working_profile: &mut PlayerProfile,
    group_steps: Option<&[(usize, f64)]>,
    stage_rows: Option<&[MasteryRushTaskRow]>,
    record_agility_course_stat: bool,
    prior_spent: Option<&BTreeMap<String, f64>>,
) -> bool {
    let mut replanned = false;
    // Update cumulative activity statistics on `working_profile` unconditionally once per active
    // step so mid-plan requirement unlocks (e.g., `SlayerMasterTasksCompleted` gating dungeons)
    // still trigger even after all milestone tasks for that entity are complete.
    if active_hours > 0.0 && activity.is_safe_combat && activity.actions_per_hr > 1e-6 {
        match &activity.target {
            ChainTarget::SkillAction(SkillActionTarget::Agility { course_id, .. })
                if record_agility_course_stat =>
            {
                let laps = match finite_consumables::actions_in_hours_with_spent(
                    catalog,
                    activity,
                    active_hours,
                    prior_spent,
                ) {
                    finite_consumables::Query::Value(n) => n,
                    finite_consumables::Query::Unreachable => 0.0,
                    finite_consumables::Query::NoProjection => {
                        active_hours * activity.actions_per_hr
                    }
                };
                *working_profile
                    .agility_course_statistics
                    .entry("MelvorBase:AgilityCourseCompleted".to_string())
                    .or_default()
                    .entry(course_id.clone())
                    .or_default() += laps;
            }
            ChainTarget::Combat(CombatTarget::SlayerMaster(master_id)) => {
                *working_profile
                    .slayer_master_statistics
                    .entry("MelvorBase:SlayerMasterTasksCompleted".to_string())
                    .or_default()
                    .entry(master_id.clone())
                    .or_default() += active_hours * activity.actions_per_hr;
            }
            _ => {}
        }
    }
    if active_hours > 0.0 {
        match finite_consumables::astrology_events_in_hours_with_spent(
            catalog,
            activity,
            active_hours,
            prior_spent,
        ) {
            finite_consumables::Query::Value(events) => {
                for (ev, count) in events {
                    if count > 0.0 {
                        *working_profile
                            .astrology_event_statistics
                            .entry("MelvorBase:AstrologyTimesEventObserved".to_string())
                            .or_default()
                            .entry(ev)
                            .or_default() += count;
                    }
                }
            }
            finite_consumables::Query::Unreachable => {}
            finite_consumables::Query::NoProjection => {
                for (ev, &ev_hr) in &activity.astrology_events_per_hr {
                    if ev_hr > 1e-6 {
                        *working_profile
                            .astrology_event_statistics
                            .entry("MelvorBase:AstrologyTimesEventObserved".to_string())
                            .or_default()
                            .entry(ev.clone())
                            .or_default() += active_hours * ev_hr;
                    }
                }
            }
        }
    }

    for task in tasks {
        if completed_in_plan.contains(&task.id) {
            continue;
        }
        let cond = task.condition_goal.as_ref();
        let rate = incidental_rate(catalog, task, activity, 0.);
        let Some(rate) = rate else {
            continue;
        };
        let Some((progress, max_progress, false)) = working_goal_prog.get_mut(task.id.as_str())
        else {
            continue;
        };
        let previous = *progress;
        let base_rate = rate;
        let rate = task.goal.as_ref().or(cond).map_or(rate, |goal| {
            let r = overgrowth::rate(catalog, activity, goal, rate, 0., active_hours);
            finite_consumables::rate_with_spent(
                catalog,
                activity,
                goal,
                r,
                0.,
                active_hours,
                prior_spent,
            )
        });
        let gain = match task.goal.as_ref() {
            Some(goal)
                if matches!(
                    goal_type(goal),
                    "MelvorBase:HuntingTrapAnimal" | "MelvorBase:HuntingTrapAnimalLocation"
                ) && !goal_bool(goal, "WithoutFail")
                    // A fully baited hunt earns one qualifying catch per
                    // action. Retain fractional rates for mixed runs.
                    && (!goal_bool(goal, "UsingBait")
                        || activity.inputs.baited >= activity.actions_per_hr * (1. - 1e-12))
                    && goal_str(goal, "Species").is_none() =>
            {
                actions
            }
            _ => active_hours * rate,
        };
        // A mean of one rare item is not a guaranteed first discovery. Keep
        // the probability-weighted residual for a separately funded item stop.
        if *max_progress == 1.
            && let Some(cond) = cond.filter(|c| goal_type(c) == "MelvorBase:ItemStatistic")
            && let Some(id) = goal_str(cond, "Item")
            && let Some(miss) = if activity.payouts.finite_consumables.is_some() {
                finite_consumables::miss_probability_with_spent(
                    catalog,
                    activity,
                    id,
                    base_rate,
                    active_hours,
                    prior_spent,
                )
            } else if activity.payouts.overgrowth.is_some() {
                overgrowth::miss_probability_for_payouts(
                    &activity.payouts,
                    activity.actions_per_hr,
                    id,
                    base_rate,
                    active_hours,
                    actions,
                )
            } else {
                activity
                    .payouts
                    .miss_probability(id, rate, activity.actions_per_hr, actions)
            }
        {
            *progress = 1. - (1. - *progress) * miss;
        } else {
            let credited = *progress + gain;
            // Snap arithmetic on additive counters only. A residual miss
            // probability above is still a real discovery that must be paid.
            *progress = if credited + 1e-9 >= *max_progress {
                *max_progress
            } else {
                credited
            };
        }
        if let (Some(steps), Some(rows)) = (group_steps, stage_rows) {
            replanned |=
                *progress > previous && !steps.iter().any(|(idx, _)| rows[*idx].task_id == task.id);
        }
    }
    replanned
}

/// Finds the lowest skill level strictly above `current_level` that unlocks a new recipe/spot/course
/// in `skill_id`, used by the dynamic level-progression Mastery Rush solver.
pub(crate) fn find_next_skill_unlock_level(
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
                && *level <= MAX_LIVE_SKILL_LEVEL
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
                if a.enable_trapless {
                    consider(&a.trapless_requirements);
                }
            }
        }
        "MelvorBase:Agility" => {
            for c in catalog.agility_courses.values() {
                consider(&catalog.effective_agility_course_requirements(c));
            }
        }
        "MelvorBase:Thieving" => {
            for r in catalog.thieving_recipes.values() {
                consider(&catalog.effective_thieving_recipe_requirements(r));
            }
        }
        "MelvorBase:Astrology" => {
            for c in catalog.astrology_constellations.values() {
                consider(&catalog.effective_astrology_constellation_requirements(c));
            }
            for n in catalog.astrology_nodes.values() {
                consider(&n.unlock_requirements);
            }
        }
        "MelvorBase:Farming" => {
            for r in catalog.farming_recipes.values() {
                consider(&catalog.effective_farming_recipe_requirements(r));
            }
        }
        "MelvorBase:Ranching" => {
            for a in catalog.ranching_animals.values() {
                consider(&catalog.effective_ranching_animal_requirements(a));
            }
            for enc in catalog.ranching_enclosures.values() {
                consider(&enc.requirements);
            }
        }
        "MelvorBase:Slayer" => {
            for m in catalog.slayer_masters.values() {
                consider(&catalog.effective_slayer_master_requirements(m));
            }
            for a in catalog.combat_areas.values() {
                consider(&catalog.effective_combat_area_requirements(a));
            }
            for d in catalog.dungeons.values() {
                consider(&catalog.effective_dungeon_requirements(d));
            }
        }
        "MelvorBase:Prayer" => {
            for p in catalog.prayers.values() {
                consider(&p.unlock_requirements);
            }
            for s in catalog.prayer_slots.values() {
                consider(&s.unlock_requirements);
            }
        }
        "MelvorBase:Magic" => {
            for sp in catalog.magic_spells.values() {
                consider(&catalog.effective_magic_spell_requirements(sp));
            }
            for a in catalog.combat_areas.values() {
                consider(&catalog.effective_combat_area_requirements(a));
            }
            for d in catalog.dungeons.values() {
                consider(&catalog.effective_dungeon_requirements(d));
            }
        }
        _ if crate::stats::is_combat_skill(skill_id) => {
            for a in catalog.combat_areas.values() {
                consider(&catalog.effective_combat_area_requirements(a));
            }
            for d in catalog.dungeons.values() {
                consider(&catalog.effective_dungeon_requirements(d));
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

// Mirror the planner's intermediate rank grants on the private projection.
// A saved/initial rank never pays its one-time rewards again.
fn grant_projected_ranks(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    skill: &str,
    ranks: &[MasteryRankSummary],
    points: i64,
) -> bool {
    let mut changed = false;
    for rank in ranks {
        if rank.required_points > points || profile.has_mastery_guild_rank(skill, &rank.id) {
            continue;
        }
        profile.unlock_mastery_guild_rank(skill, &rank.id);
        changed = true;
        if rank.unlocked {
            continue;
        }
        for bonus in catalog.mastery_guild_bonuses.values() {
            if !bonus.requirements.iter().any(|r| {
                matches!(
                    &r.kind, RequirementKind::MasteryGuildRank { skill_id, rank_id }
                    if skill_id == skill && rank_id == &rank.id
                )
            }) || !evaluate_requirements(&bonus.requirements, profile, catalog).is_unlocked()
                || !profile.mastery_guild_bonuses.insert(bonus.id.clone())
            {
                continue;
            }
            let pool = &mut profile.owned_pool;
            for item in &bonus.rewards.items {
                let id = &item.item_id;
                let qty = item.quantity.max(0) as u64;
                if let Some(n) = pool.consumable_quantities.get_mut(id) {
                    *n = n.saturating_add(qty);
                }
                pool.set_bank_quantity(id, pool.bank_quantity(id).saturating_add(qty));
            }
            for c in &bonus.rewards.currencies {
                pool.set_currency(
                    &c.currency_id,
                    pool.currency(&c.currency_id).saturating_add(c.quantity),
                );
            }
        }
    }
    changed
}

/// Estimates a route to the requested rank. Each stage optimizes over its
/// current method choices and recomputes after relevant stock or level changes.
pub fn plan_mastery_rush(
    catalog: &GameCatalog,
    req: &MasteryRushRequest,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<MasteryRushReport, SimError> {
    plan_mastery_rush_with_progress(catalog, req, cache, token, &|_, _, _| {})
}

/// Same as [`plan_mastery_rush`], emitting `(done, total, phase)` progress updates.
pub fn plan_mastery_rush_with_progress(
    catalog: &GameCatalog,
    req: &MasteryRushRequest,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
    on_progress: &(dyn Fn(usize, usize, &str) + Sync),
) -> Result<MasteryRushReport, SimError> {
    let lease = cache.map(|c| c.prices.checkout_ref(catalog, &req.profile, token));
    let fresh;
    let probes: &ProbeBook = match &lease {
        Some(l) => l,
        None => {
            fresh = ProbeBook::for_job(token);
            &fresh
        }
    };
    plan_mastery_with_handoff_cost_and_progress(
        catalog,
        req,
        cache,
        token,
        0.,
        probes,
        &Default::default(),
        0.,
        None,
        on_progress,
    )
}

/// A positive cost proposes a different set of task groups for the planner.
/// Only selection changes. Reconstructed steps keep their actual durations.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_mastery_with_handoff_cost(
    catalog: &GameCatalog,
    req: &MasteryRushRequest,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
    handoff_cost: f64,
    probes: &ProbeBook,
    initial_ranch: &crate::passive::RanchContinuation,
    initial_hours: f64,
) -> Result<MasteryRushReport, SimError> {
    plan_mastery_with_handoff_cost_and_progress(
        catalog,
        req,
        cache,
        token,
        handoff_cost,
        probes,
        initial_ranch,
        initial_hours,
        None,
        &|_, _, _| {},
    )
}

/// Shared initial state for Mastery Rush and guide rank screening. No
/// activity probes are needed to reconstruct the character's earned points.
pub(crate) struct GuildProgress<'a> {
    pub(crate) tasks: Vec<&'a MasteryGuildTask>,
    goal_prog: HashMap<&'a str, (f64, f64, bool)>,
    pub(crate) total_points: i64,
    pub(crate) earned_points: i64,
    confirmed_points: i64,
    pub(crate) pending_pets: Vec<MasteryPetTask>,
    completed_task_count: usize,
    has_saved_task_progress: bool,
    pub(crate) raw_ranks: Vec<&'a mi2_data::MasteryGuildRank>,
}

pub(crate) fn rank_points(total: i64, rank: &mi2_data::MasteryGuildRank) -> i64 {
    (total as f64 * rank.point_percent_required).ceil() as i64
}

/// An imported or manually selected rank also covers earlier ranks of that guild.
/// Use the current catalog, including when constructing a guide before replay.
pub(crate) fn owns_rank(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    id: &str,
) -> bool {
    let Some(target) = catalog
        .mastery_guild_ranks
        .get(id)
        .filter(|r| r.skill_id.as_deref() == Some(skill))
    else {
        return false;
    };
    let threshold = target.point_percent_required;
    if !threshold.is_finite() || threshold < 0. {
        return false;
    }
    if threshold == 0. || profile.has_mastery_guild_rank(skill, id) {
        return true;
    }
    profile
        .mastery_guild_ranks
        .get(skill)
        .into_iter()
        .flatten()
        .filter_map(|key| catalog.mastery_guild_ranks.get(key))
        .any(|r| {
            r.skill_id.as_deref() == Some(skill)
                && r.point_percent_required.is_finite()
                && r.point_percent_required >= threshold
        })
}

pub(crate) fn guild_progress<'a>(
    catalog: &'a GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
) -> GuildProgress<'a> {
    let tasks: Vec<&MasteryGuildTask> = catalog
        .mastery_guild_tasks
        .values()
        .filter(|t| t.skill_id.as_deref() == Some(skill_id))
        .collect();
    let saved_for_skill = profile.mastery_guild_task_progress.get(skill_id);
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
            let (cur, max_p, cond_ok, _) = evaluate_condition_goal_progress(catalog, profile, cond);
            let comp = cond_ok || saved.is_some_and(|s| s.completed);
            goal_prog.insert(
                task.id.as_str(),
                (if comp { max_p } else { cur }, max_p, comp),
            );
        } else {
            let comp =
                saved.is_some_and(|s| s.completed || (task.has_trigger_goal && s.trigger_met));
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
    let mut pending_pets = Vec::new();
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
        } else if task.goal.is_none()
            && let Some(cond) = &task.condition_goal
            && cond["Type"] == "MelvorBase:PetUnlocked"
            && let Some(id) = cond["Data"]["Pet"].as_str()
        {
            pending_pets.push(MasteryPetTask {
                pet_id: id.to_owned(),
                pet_name: catalog
                    .pets
                    .get(id)
                    .map_or_else(|| short_id(id).to_owned(), |p| p.display_name.clone()),
                points: pts,
                required_for_target: false,
                projected_xp: 0.,
                estimated_chance: None,
            });
        }
    }
    let confirmed_points = earned_points;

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

    // A partial task map is not proof that earlier ranks were lost. Keep
    // confirmed_points separate so replay cannot spend the same points twice.
    if let Some(unlocked_set) = profile.mastery_guild_ranks.get(skill_id) {
        for r in &raw_ranks {
            if unlocked_set.contains(&r.id) && r.point_percent_required.is_finite() {
                let req_pts = rank_points(total_points, r);
                earned_points = earned_points.max(req_pts);
            }
        }
    }

    GuildProgress {
        pending_pets,
        confirmed_points,
        tasks,
        goal_prog,
        total_points,
        earned_points,
        completed_task_count,
        has_saved_task_progress,
        raw_ranks,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_mastery_with_handoff_cost_and_progress(
    catalog: &GameCatalog,
    req: &MasteryRushRequest,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
    handoff_cost: f64,
    probes: &ProbeBook,
    initial_ranch: &crate::passive::RanchContinuation,
    initial_hours: f64,
    quote_limit: Option<f64>,
    on_progress: &(dyn Fn(usize, usize, &str) + Sync),
) -> Result<MasteryRushReport, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    let report_key = projections::ReportKey::new(
        req,
        handoff_cost,
        probes,
        initial_ranch,
        initial_hours,
        quote_limit,
        &probes.guild.excluded,
    );
    probes.guild.get_or_compute_report(report_key, token, || {
        plan_mastery_with_handoff_cost_and_progress_uncached(
            catalog,
            req,
            cache,
            token,
            handoff_cost,
            probes,
            initial_ranch,
            initial_hours,
            quote_limit,
            on_progress,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn plan_mastery_with_handoff_cost_and_progress_uncached(
    catalog: &GameCatalog,
    req: &MasteryRushRequest,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
    handoff_cost: f64,
    probes: &ProbeBook,
    initial_ranch: &crate::passive::RanchContinuation,
    initial_hours: f64,
    quote_limit: Option<f64>,
    on_progress: &(dyn Fn(usize, usize, &str) + Sync),
) -> Result<MasteryRushReport, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    let skill_id = req.skill_id.as_str();
    let skill_name = catalog.skills.get(skill_id).map_or_else(
        || short_id(skill_id).to_string(),
        |s| s.display_name.clone(),
    );

    let GuildProgress {
        mut pending_pets,
        confirmed_points,
        tasks,
        goal_prog,
        total_points,
        earned_points,
        completed_task_count,
        has_saved_task_progress,
        raw_ranks,
    } = guild_progress(catalog, &req.profile, skill_id);
    let task_by_id: HashMap<&str, &MasteryGuildTask> =
        tasks.iter().map(|t| (t.id.as_str(), *t)).collect();

    let all_ranks: Vec<MasteryRankSummary> = raw_ranks
        .iter()
        .map(|r| {
            let req_pts = rank_points(total_points, r);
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
        .filter(|rank| !rank.unlocked)
        .map_or(0, |rank| (rank.required_points - earned_points).max(0));

    // 2. Precompute real 1:1 activity rates for all unlocked activities in this skill
    let min_thieving_success = req
        .min_thieving_success_chance
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let mut working_profile = req.profile.clone();
    if skill_id == "MelvorBase:Ranching" && !req.use_bank_stock {
        // Finite treats are read directly by the passive engine before
        // pricing. Do not turn ignored bank stock into a required order.
        for treat in catalog.ranching_animals.values().flat_map(|a| &a.treats) {
            working_profile
                .owned_pool
                .bank_quantities
                .remove(&treat.item_id);
            working_profile
                .owned_pool
                .consumable_quantities
                .remove(&treat.item_id);
        }
    }
    let mut ranching = initial_ranch.clone();
    grant_projected_ranks(
        catalog,
        &mut working_profile,
        skill_id,
        &all_ranks,
        earned_points,
    );
    on_progress(0, tasks.len(), "Computing activity rates…");
    let measure_with = |profile: &PlayerProfile,
                        ranch: &crate::passive::RanchContinuation|
     -> Result<_, SimError> {
        let mut rates = if skill_id == "MelvorBase:Ranching" && !ranch.is_empty() {
            std::sync::Arc::new(precompute_skill_activity_rates(
                catalog,
                profile,
                skill_id,
                min_thieving_success,
                &probes.excluded_skills,
                cache,
                Some(ranch),
                token,
            )?)
        } else {
            probes.guild.rates(
                catalog,
                profile,
                skill_id,
                min_thieving_success,
                &probes.excluded_skills,
                cache,
                token,
            )?
        };
        if !probes.excluded_skills.is_empty() {
            std::sync::Arc::make_mut(&mut rates)
                .retain(|r| projections::permitted(catalog, profile, &probes.excluded_skills, r));
        }
        Ok(rates)
    };
    let measure_stage = |profile: &PlayerProfile,
                         ranch: &crate::passive::RanchContinuation|
     -> Result<_, SimError> {
        let rates = measure_with(profile, ranch)?;
        let brews = if skill_id == "MelvorBase:Herblore" && !rates.is_empty() {
            training::brews::Stage::new(catalog, profile, |p| measure_with(p, ranch))?
        } else {
            Default::default()
        };
        Ok((rates, brews))
    };
    let (rates, mut brews) = measure_stage(&working_profile, &ranching)?;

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
    let linked_targets: rustc_hash::FxHashSet<&str> = tasks
        .iter()
        .filter_map(|other| other.linked_task.as_deref())
        .collect();
    // A failed ceiling can require an immediate unrestricted rescore. All
    // prices for that exact profile and reservation set still apply.
    let mut priced_profile: Option<PlayerProfile> = None;
    let mut orders = probes
        .guild
        .orders(catalog, &working_profile, req.use_bank_stock, probes);
    let mut stage_hunts = std::sync::Arc::new(hunts::StageBatches::default());
    let score_tasks_with_orders = |eval_profile: &PlayerProfile,
                                   ranching: &crate::passive::RanchContinuation,
                                   eval_rates: &[ActivityRate],
                                   brews: &training::brews::Stage,
                                   eval_orders: &std::sync::Arc<supplies::Orders>,
                                   eval_hunts: &std::sync::Arc<hunts::StageBatches>,
                                   cur_goal_prog: &HashMap<&str, (f64, f64, bool)>,
                                   done_ids: &HashSet<String>,
                                   include_locked_rows: bool,
                                   ceiling: f64,
                                   elapsed_hours: f64,
                                   emit_chunk_progress: bool|
     -> (
        Vec<MasteryRushTaskRow>,
        Vec<f64>,
        BTreeSet<Vec<String>>,
    ) {
        let access = locked_skill(catalog, eval_profile, skill_id).map(|status| {
            let unmet = status
                .unmet()
                .iter()
                .map(|r| r.description.as_str())
                .collect::<Vec<_>>();
            format!("{} requires {}", skill_name, unmet.join(", "))
        });
        let total_tasks = tasks.len();
        let active_tasks: Vec<(usize, &MasteryGuildTask)> = tasks
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, t)| !done_ids.contains(&t.id))
            .collect();
        let skipped = total_tasks.saturating_sub(active_tasks.len());
        let scored_count = std::sync::atomic::AtomicUsize::new(skipped);
        let score_chunk = |chunk: &[(usize, &MasteryGuildTask)]| {
            let mut out_items: Vec<(usize, MasteryRushTaskRow, f64)> = Vec::new();
            let mut hunts = hunts::Batches::with_shared(eval_profile, eval_hunts);
            let mut prices =
                supplies::Estimator::new(catalog, eval_profile, req.use_bank_stock, cache, token)
                    .with_probes(probes)
                    .with_orders(eval_orders);
            for &(orig_idx, task) in chunk {
                if token.is_cancelled() {
                    break;
                }
                let mut condition_title = None;
                let (cur_prog, max_prog, is_comp) = if let Some(cond) = &task.condition_goal {
                    let (c, m, ok, title) =
                        evaluate_condition_goal_progress(catalog, eval_profile, cond);
                    condition_title = Some(title);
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
                // Active time alone is a lower bound for these tasks. A bundle
                // takes at least as long as its slowest milestone. Never apply
                // this screen to an event-stopped hunt or passive batch.
                if ceiling.is_finite()
                    && task.goal.is_some()
                    && task.condition_goal.is_none()
                    && !task.has_trigger_goal
                    && eval_rates.iter().chain(&brews.rates).all(|act| {
                        !matches!(
                            act.target,
                            ChainTarget::Passive(_)
                                | ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
                        ) && task_rate(catalog, task, act, remaining)
                            .is_none_or(|rate| remaining / rate > ceiling + 1e-8)
                    })
                {
                    continue;
                }
                // Use the exact XP gap used by the level scorer. A level
                // difference alone would underestimate higher levels. A
                // passive batch can stop at a different time than its pilot.
                if ceiling.is_finite()
                    && !task.has_trigger_goal
                    && task.goal.is_none()
                    && let Some(level) = task
                        .condition_goal
                        .as_ref()
                        .filter(|g| {
                            goal_type(g) == "MelvorBase:Level"
                                && g["Data"]["Component"]["Entity"].as_str() == Some(skill_id)
                        })
                        .and_then(|g| goal_f64(g, "Level"))
                {
                    let xp = remaining_level_xp(eval_profile, skill_id, level as u32);
                    if eval_rates.iter().all(|a| {
                        a.passive.is_none()
                            && a.batch_hours.is_none()
                            && (a.xp_per_hr <= 1e-6 || xp / a.xp_per_hr > ceiling + 1e-8)
                    }) {
                        continue;
                    }
                }
                let cat = catalog.mastery_guild_categories.get(&task.category);
                let cat_name = cat.map_or_else(
                    || short_id(&task.category).to_string(),
                    |c| c.display_name.clone(),
                );
                let points = cat.map_or(1, |c| c.base_points);

                let title = if let Some(item) = catalog
                    .mastery_guild_triggers
                    .get(&task.id)
                    .and_then(|g| goal_str(g, "Item"))
                {
                    format!("Equip {}", item_name(catalog, item))
                } else if let Some(g) = catalog.mastery_guild_triggers.get(&task.id)
                    && goal_type(g) == "MelvorBase:RanchingSameAnimalCount"
                {
                    let scope = if goal_bool(g, "SameEnclosure") {
                        "in one enclosure"
                    } else {
                        "across enclosures"
                    };
                    format!(
                        "Keep {} {} {scope}",
                        goal_f64(g, "MinimumCount").unwrap_or(1.) as u64,
                        recipe_or_entity_name(catalog, goal_str(g, "Animal").unwrap_or_default())
                    )
                } else if let Some(goal) = &task.goal {
                    let title = describe_active_goal(catalog, goal);
                    let filters = matchup::describe(goal);
                    if filters.is_empty() {
                        title
                    } else {
                        format!("{title} · {filters}")
                    }
                } else if let Some(title) = condition_title {
                    title
                } else if let Some(desc) = task.custom_description.as_deref().filter(|d| {
                    !d.trim().is_empty() && !d.contains("custom description for a custom task")
                }) {
                    desc.trim().to_string()
                } else {
                    short_id(&task.id).to_string()
                };

                let batches;
                let eval_rates = if access.is_none()
                    && matches!(skill_id, "MelvorBase:Farming" | "MelvorBase:Ranching")
                {
                    let goal = task
                        .goal
                        .as_ref()
                        .or(task.condition_goal.as_ref())
                        .or_else(|| catalog.mastery_guild_triggers.get(&task.id));
                    batches = evaluate_passive_batches_bounded(
                        catalog,
                        ranching,
                        eval_profile,
                        eval_rates,
                        goal,
                        remaining,
                        token,
                        elapsed_hours,
                        quote_limit,
                        ceiling.is_finite().then_some(ceiling),
                        &mut prices,
                    );
                    batches.as_slice()
                } else {
                    eval_rates
                };
                let special = if let Some(reason) = &access {
                    Some(Err(reason.clone()))
                } else {
                    brews
                        .quote(
                            catalog,
                            eval_profile,
                            task,
                            remaining,
                            eval_rates,
                            &mut prices,
                        )
                        .or_else(|| {
                            training::quote(
                                catalog,
                                eval_profile,
                                task,
                                remaining,
                                eval_rates,
                                &mut prices,
                                token,
                            )
                        })
                };
                let mut winning_quote = None;
                let (raw_rate, mut best_act, mut status, mut lock_reason, mut detail) =
                    match &special {
                        Some(Ok(q)) => (0., None, MasteryTaskStatus::Ready, None, q.label.clone()),
                        Some(Err(reason)) => (
                            0.,
                            None,
                            MasteryTaskStatus::Locked,
                            Some(reason.clone()),
                            reason.clone(),
                        ),
                        None => match_task_to_best_activity_with_ceiling(
                            catalog,
                            eval_profile,
                            skill_id,
                            task,
                            remaining,
                            eval_rates,
                            &mut prices,
                            if include_locked_rows {
                                f64::INFINITY
                            } else {
                                ceiling
                            },
                            &mut winning_quote,
                        ),
                    };

                if status == MasteryTaskStatus::Locked && !include_locked_rows {
                    continue;
                }

                let mut active_hours = if status == MasteryTaskStatus::Ready && raw_rate > 0.0 {
                    remaining / raw_rate
                } else {
                    f64::INFINITY
                };
                let mut xp_rate = best_act.map_or(0., |a| a.xp_per_hr);
                let mut supply_bill = supplies::Bill::default();
                let mut training_label = None;
                if let Some(Ok(q)) = special {
                    training_label = Some(q.label);
                    active_hours = q.bill.active_hours;
                    xp_rate = q.xp_rate;
                    supply_bill = q.bill;
                }
                if let Some(mut act) = best_act.filter(|_| active_hours.is_finite()) {
                    let mut batch = task
                        .goal
                        .as_ref()
                        .and_then(|goal| hunts.measure(catalog, act, goal, remaining, token));
                    let (blended, unsafe_finite) = if batch.is_none() {
                        match finite_consumables::blended(act, active_hours) {
                            finite_consumables::Query::Value(bl) => (Some(bl), false),
                            finite_consumables::Query::Unreachable => (None, true),
                            finite_consumables::Query::NoProjection => (None, false),
                        }
                    } else {
                        (None, false)
                    };
                    let mut quote = if unsafe_finite {
                        None
                    } else if batch.is_none()
                        && let Some(q) = winning_quote
                        && std::ptr::eq(q.activity, act)
                        && q.hours == active_hours
                    {
                        // A measured hunt replaces its pilot. Other winners
                        // already paid this exact order during selection.
                        Some(*q.bill)
                    } else {
                        match (&batch, &blended) {
                            (Some(b), _) => prices.quote(&b.inputs, b.hours),
                            (None, Some(bl)) => prices.quote(&bl.inputs, active_hours),
                            (None, None) => prices.quote(&act.inputs, active_hours),
                        }
                    };
                    if quote.is_none()
                        && batch.is_some()
                        && let Some(goal) = task.goal.as_ref()
                        && let Some((alternative, measured, bill)) = hunts.fallback(
                            catalog,
                            eval_rates.iter().filter(|other| !std::ptr::eq(*other, act)),
                            goal,
                            remaining,
                            &mut prices,
                            token,
                        )
                    {
                        act = alternative;
                        best_act = Some(act);
                        batch = Some(measured);
                        quote = Some(bill);
                    }
                    if let Some(b) = &batch {
                        active_hours = b.hours;
                        xp_rate = b.xp / b.hours.max(1e-9);
                        detail = format!(
                            "{} ({:.1}/hr)",
                            act.display_name,
                            remaining / b.hours.max(1e-9)
                        );
                    } else if let Some(bl) = &blended {
                        xp_rate = bl.xp_per_hr;
                    }
                    if let Some(mut bill) = quote {
                        let journal = batch
                            .as_ref()
                            .map(|b| b.journal)
                            .or_else(|| {
                                blended
                                    .as_ref()
                                    .map(|bl| bl.journal_xp_per_hr * active_hours)
                            })
                            .unwrap_or(act.journal_xp_per_hr * active_hours);
                        if journal > 0. {
                            bill.journal = Some((act.target_id.clone(), journal));
                        }
                        bill.passive_result = act.passive_result.clone();
                        bill.supplied_treats = ranching_treats(act).cloned();
                        bill.active_hours = active_hours;
                        bill.setup = act.action_setup.clone();
                        bill.actions = match &batch {
                            Some(b) => b.catches,
                            None => match finite_consumables::actions_in_hours(act, active_hours) {
                                finite_consumables::Query::Value(n) => n,
                                finite_consumables::Query::Unreachable
                                | finite_consumables::Query::NoProjection => {
                                    act.actions_per_hr * active_hours
                                }
                            },
                        };
                        supply_bill = bill;
                    } else {
                        if !include_locked_rows {
                            continue;
                        }
                        status = MasteryTaskStatus::Locked;
                        active_hours = f64::INFINITY;
                        detail = format!("Insufficient supplies for {}", act.display_name);
                        lock_reason = Some(detail.clone());
                    }
                }
                let base_detail = detail.clone();
                supply_bill.annotate(&mut detail);
                let estimated_hours = active_hours + supply_bill.hours;
                let rate_hr = if estimated_hours > 0.0 {
                    remaining / estimated_hours
                } else {
                    0.0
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

                let chain_root =
                    if task.linked_task.is_some() || linked_targets.contains(task.id.as_str()) {
                        Some(resolve_chain_root(&task.id))
                    } else {
                        None
                    };

                out_items.push((
                    orig_idx,
                    MasteryRushTaskRow {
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
                        best_activity_name: training_label
                            .or_else(|| best_act.map(|a| a.display_name.clone())),
                        best_activity_icon: best_act.map(|a| a.icon.clone()),
                        best_activity_target: best_act.map(|a| a.target.clone()).or_else(|| {
                            let w = supply_bill.training.as_ref()?;
                            (w.legs.len() == 1)
                                .then(|| ChainTarget::SkillAction(w.legs[0].target.clone()))
                        }),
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
                        includes_upstream_crafting: supply_bill.hours > 0.0,
                        upstream_time_share: supply_bill.hours / estimated_hours.max(1e-12),
                        active_hours: if active_hours.is_finite() {
                            active_hours
                        } else {
                            0.0
                        },
                        prep_hours: supply_bill.hours,
                        bank_inputs: supply_bill.bank_inputs.clone(),
                        carryover_inputs: supply_bill.carryover_inputs.clone(),
                        prep_steps: supply_bill.prep_steps.clone(),
                        base_detail,
                        supply_bill,
                        in_recommended_plan: false,
                        cumulative_hours: 0.0,
                        cumulative_points: 0,
                        unlocked_at_level: None,
                        level_after_step: None,
                        xp_gained_during_step: 0.0,
                        thieving_advisory: best_act.and_then(|a| a.thieving_advisory.clone()),
                    },
                    xp_rate,
                ));
            }
            if emit_chunk_progress {
                let done = scored_count
                    .fetch_add(chunk.len(), std::sync::atomic::Ordering::Relaxed)
                    .saturating_add(chunk.len())
                    .min(total_tasks);
                on_progress(done, total_tasks, "Scoring mastery tasks…");
            }
            (out_items, prices.pilots.blocked_inputs)
        };
        let mut collected: Vec<(usize, MasteryRushTaskRow, f64)> =
            Vec::with_capacity(active_tasks.len());
        let chunk_size = 1;
        let chunks: Vec<_> = active_tasks
            .par_chunks(chunk_size)
            .map(score_chunk)
            .collect();
        let mut stage_blocked = BTreeSet::new();
        for (mut items, mut blocked) in chunks {
            collected.append(&mut items);
            stage_blocked.append(&mut blocked);
        }
        collected.sort_by_key(|(orig_idx, _, _)| *orig_idx);
        let mut out_rows = Vec::with_capacity(collected.len());
        let mut out_xp = Vec::with_capacity(collected.len());
        for (_, row, xp) in collected {
            out_rows.push(row);
            out_xp.push(xp);
        }
        (out_rows, out_xp, stage_blocked)
    };
    let mut score_tasks_at_state =
        |eval_profile: &PlayerProfile,
         ranching: &crate::passive::RanchContinuation,
         eval_rates: &[ActivityRate],
         brews: &training::brews::Stage,
         cur_goal_prog: &HashMap<&str, (f64, f64, bool)>,
         done_ids: &HashSet<String>,
         include_locked_rows: bool,
         ceiling: f64,
         elapsed_hours: f64,
         emit_chunk_progress: bool|
         -> (Vec<MasteryRushTaskRow>, Vec<f64>, BTreeSet<Vec<String>>) {
            // Only simultaneous alternatives are independent. Commit changes and
            // rebuild the order cache between stages. Indexed dispatch preserves task
            // order, including all ties in the route solver.
            if priced_profile.as_ref() != Some(eval_profile) {
                if priced_profile.is_some() {
                    orders = probes
                        .guild
                        .orders(catalog, eval_profile, req.use_bank_stock, probes);
                    stage_hunts = std::sync::Arc::new(hunts::StageBatches::default());
                }
                priced_profile = Some(eval_profile.clone());
            }
            score_tasks_with_orders(
                eval_profile,
                ranching,
                eval_rates,
                brews,
                &orders,
                &stage_hunts,
                cur_goal_prog,
                done_ids,
                include_locked_rows,
                ceiling,
                elapsed_hours,
                emit_chunk_progress,
            )
        };

    // Multiple-choice knapsack over compatible simultaneous activity groups
    // to minimize total hours needed to reach `need_pts`.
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
                _ if r.supply_bill.training.is_some() => r.task_id.clone(),
                // The first committed batch forces a replan from its real
                // counters. Treat choices affect its bill, not which
                // parallel goals can receive its events.
                Some(ChainTarget::Passive(target)) => format!(
                    "passive:{target:?}:{:?}",
                    r.supply_bill.setup.as_ref().map(|lo| &lo.potion)
                ),
                Some(other) => format!("{other:?}|{:?}", r.best_activity_name),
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
                    let cand_hrs = base_hrs + opt_hrs + handoff_cost;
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

        // For equal durations finish a catch before a dedicated journal leg.
        // The catch can complete both and unlock the next animal for free.
        let first_task = |group: &SpotGroupSteps| {
            group.1.first().map_or((false, ""), |(i, _)| {
                let row = &stage_rows[*i];
                (
                    skill_id == "MelvorBase:Hunting" && row.supply_bill.training.is_some(),
                    row.task_id.as_str(),
                )
            })
        };
        chosen_groups.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| first_task(a).cmp(&first_task(b)))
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
    let (mut rows, initial_xp_rates, mut blocked_inputs) = score_tasks_at_state(
        &working_profile,
        &ranching,
        &rates,
        &brews,
        &goal_prog,
        &empty_done,
        req.include_locked,
        f64::INFINITY,
        initial_hours,
        true,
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
    let mut starting_bank_spent: BTreeMap<String, u64> = BTreeMap::new();

    if points_needed > 0 {
        let starting_bank = if req.use_bank_stock {
            supplies::starting_bank_snapshot(catalog, &working_profile)
        } else {
            BTreeMap::new()
        };
        let mut remaining_starting_bank = starting_bank.clone();
        let mut working_goal_prog = goal_prog.clone();
        let mut working_xp = starting_skill_xp;
        let mut working_level = starting_skill_level;
        let mut working_rates = rates;
        let mut refresh_rates = false;
        let mut completed_in_plan: HashSet<String> = HashSet::new();
        let mut unlocked_at_level_map: HashMap<String, u32> = HashMap::new();
        // A rank-only import proves a minimum point total, but not which
        // tasks earned it. Match paid replay by proving each new threshold
        // with distinct tasks. Never add the same task to that floor twice.
        let floor_gap = earned_points - confirmed_points;
        let mut remaining_need = points_needed + floor_gap;
        let mut screen_hours = f64::INFINITY;
        let mut cum_h = 0.0_f64;
        let mut cum_pts: i64 = 0;

        // Every pass earns a task or advances to another skill level.
        for stage in 0..=tasks.len() + MAX_LIVE_SKILL_LEVEL as usize {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            if remaining_need <= 0 || quote_limit.is_some_and(|limit| cum_h > limit + 1e-8) {
                break;
            }

            // Credit thresholds crossed during another activity before scoring again.
            if stage > 0 {
                for task in &tasks {
                    if remaining_need <= 0 || completed_in_plan.contains(&task.id) {
                        continue;
                    }
                    if goal_prog.get(task.id.as_str()).is_some_and(|&(_, _, c)| c) {
                        continue;
                    }
                    {
                        let (_, max_p, ok, title) = if let Some(cond) = &task.condition_goal {
                            evaluate_condition_goal_progress(catalog, &working_profile, cond)
                        } else if let Some(goal) = &task.goal {
                            (
                                0.,
                                goal_max_progress(goal).unwrap_or(1.),
                                false,
                                describe_active_goal(catalog, goal),
                            )
                        } else {
                            let triggered = working_profile
                                .mastery_guild_task_progress
                                .get(skill_id)
                                .and_then(|m| m.get(&task.id))
                                .is_some_and(|p| p.trigger_met);
                            if !triggered {
                                continue;
                            }
                            let title = rows
                                .iter()
                                .find(|r| r.task_id == task.id)
                                .map_or_else(|| task.id.clone(), |r| r.title.clone());
                            (0., 1., true, title)
                        };
                        if ok
                            || working_goal_prog
                                .get(task.id.as_str())
                                .is_some_and(|(cur, max, _)| cur >= max)
                        {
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
                                detail: "Completed while training".into(),
                                current_progress: max_p,
                                target_progress: max_p,
                                remaining_progress: 0.0,
                                status: MasteryTaskStatus::Ready,
                                lock_reason: None,
                                linked_chain_root_id: None,
                                best_activity_name: Some("While training".into()),
                                best_activity_icon: None,
                                best_activity_target: None,
                                priority_fish_name: None,
                                progress_per_hour: 0.0,
                                estimated_hours: 0.0,
                                incremental_hours: 0.0,
                                points_per_hour: 0.0,
                                hours_per_point: 0.0,
                                supply_bill: Default::default(),
                                includes_upstream_crafting: false,
                                upstream_time_share: 0.0,
                                active_hours: 0.0,
                                prep_hours: 0.0,
                                bank_inputs: Vec::new(),
                                carryover_inputs: Vec::new(),
                                prep_steps: Vec::new(),
                                base_detail: "Completed while training".into(),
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

            if stage > 0 {
                on_progress(
                    tasks.len(),
                    tasks.len(),
                    &format!("Optimizing route (pass {})…", stage + 1),
                );
                refresh_rates |= grant_projected_ranks(
                    catalog,
                    &mut working_profile,
                    skill_id,
                    &all_ranks,
                    (confirmed_points + cum_pts).max(earned_points),
                );
            }
            if refresh_rates {
                (working_rates, brews) = measure_stage(&working_profile, &ranching)?;
                refresh_rates = false;
            }
            // A preceding solution is a search hint only. If the new state
            // cannot reach its goal within the proposed ceiling, retry with
            // every candidate before accepting a slower solution or failing.
            let mut rescored;
            let (stage_rows, stage_xp_rates, stage_reachable, chosen_groups) = if stage == 0 {
                let (reachable, groups) = solve_spot_dp(&rows, remaining_need);
                (&rows, &initial_xp_rates, reachable, groups)
            } else {
                let mut limit = screen_hours;
                loop {
                    let scored = score_tasks_at_state(
                        &working_profile,
                        &ranching,
                        &working_rates,
                        &brews,
                        &working_goal_prog,
                        &completed_in_plan,
                        true,
                        limit,
                        initial_hours + cum_h,
                        false,
                    );
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let (reachable, groups) = solve_spot_dp(&scored.0, remaining_need);
                    let hours = groups.iter().map(|(h, _)| h + handoff_cost).sum::<f64>();
                    if !limit.is_finite() || (reachable && hours <= limit) {
                        rescored = scored;
                        // Keep blocked inputs from unreachable projected stages
                        // (e.g. after a 0-point LevelBridge) and from stages
                        // still inside the starting support checkpoint band so
                        // unlock_guild_inputs and intra-band upgrades see them.
                        if !reachable
                            || support_checkpoint(skill_id, working_level)
                                == support_checkpoint(skill_id, starting_skill_level)
                        {
                            blocked_inputs.append(&mut rescored.2);
                        }
                        break (&rescored.0, &rescored.1, reachable, groups);
                    }
                    limit = f64::INFINITY;
                }
            };
            screen_hours = if stage_reachable && handoff_cost >= 0. {
                chosen_groups
                    .iter()
                    .map(|(h, _)| h + handoff_cost)
                    .sum::<f64>()
            } else {
                f64::INFINITY
            };

            if stage > 0 {
                for r in stage_rows {
                    if r.status == MasteryTaskStatus::Ready
                        && !initially_ready_ids.contains(&r.task_id)
                    {
                        unlocked_at_level_map
                            .entry(r.task_id.clone())
                            .or_insert(working_level);
                    }
                }
            }

            let mut chosen_groups = chosen_groups;
            prioritize_shared_progress(
                catalog,
                &working_profile,
                &task_by_id,
                stage_rows,
                &working_rates,
                &mut chosen_groups,
            );
            let mut early_level = None;
            let mut replanned = false;
            let mut remaining_group_hours = screen_hours;
            for (bundle_h, group_steps) in chosen_groups {
                // An earlier, short group may leave rates and stock unchanged.
                // Check each cumulative order against the still-unpaid suffix.
                if stage_reachable
                    && let Some(&(last, _)) = group_steps.last()
                    && let Some(ceiling) = bridge::production_ceiling(
                        &stage_rows[last],
                        stage_xp_rates[last],
                        working_xp,
                        working_level,
                    )
                {
                    let bridge_orders =
                        probes
                            .guild
                            .orders(catalog, &working_profile, req.use_bank_stock, probes);
                    let make_estimator = || {
                        supplies::Estimator::new(
                            catalog,
                            &working_profile,
                            req.use_bank_stock,
                            cache,
                            token,
                        )
                        .with_probes(probes)
                        .with_orders(&bridge_orders)
                    };
                    let price_tail = |recipes: &BTreeSet<String>,
                                      future: &PlayerProfile,
                                      progress: &HashMap<&str, (f64, f64, bool)>,
                                      completed: &HashSet<String>,
                                      need: i64,
                                      hours: f64,
                                      budget: f64|
                     -> Result<Option<f64>, SimError> {
                        let (rates, stage_brews) = measure_stage(future, &ranching)?;
                        if !bridge::can_try(catalog, future, recipes, &rates) {
                            return Ok(None);
                        }
                        let tail_orders =
                            probes
                                .guild
                                .orders(catalog, future, req.use_bank_stock, probes);
                        let tail_hunts = std::sync::Arc::new(hunts::StageBatches::default());
                        let scored = score_tasks_with_orders(
                            future,
                            &ranching,
                            &rates,
                            &stage_brews,
                            &tail_orders,
                            &tail_hunts,
                            progress,
                            completed,
                            false,
                            budget,
                            initial_hours + cum_h + hours,
                            false,
                        );
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        let (reachable, groups) = solve_spot_dp(&scored.0, need);
                        // Higher stats also speed up the original order. Only charge a
                        // separate level detour if the proposed route uses its unlock.
                        let changes_method = groups.iter().any(|(_, group)| {
                            group.iter().any(|(idx, _)| {
                                bridge::uses_recipe(
                                    scored.0[*idx].best_activity_target.as_ref(),
                                    recipes,
                                )
                            })
                        });
                        Ok((reachable && changes_method)
                            .then(|| groups.iter().map(|(h, _)| h + handoff_cost).sum()))
                    };
                    early_level = bridge::compare(
                        catalog,
                        &working_profile,
                        skill_id,
                        working_xp,
                        ceiling,
                        &tasks,
                        &working_goal_prog,
                        &completed_in_plan,
                        &working_rates,
                        &make_estimator,
                        remaining_need,
                        remaining_group_hours,
                        handoff_cost,
                        &price_tail,
                    )?;
                    if early_level.is_some() {
                        break;
                    }
                }
                remaining_group_hours -= bundle_h + handoff_cost;
                let mut previous_bill = supplies::Bill::default();
                let mut previous_active = 0.0_f64;
                let mut previous_passive_xp = 0.0_f64;
                for (ridx, inc_h) in &group_steps {
                    let ridx = *ridx;
                    let inc_h = *inc_h;
                    let current = &stage_rows[ridx];
                    let journal_level = |p: &PlayerProfile| {
                        current
                            .supply_bill
                            .journal
                            .as_ref()
                            .and_then(|(id, _)| p.hunting_journal.get(id))
                            .map_or(1, |j| j.journal_level)
                    };
                    let prev_journal_level = journal_level(&working_profile);
                    current
                        .supply_bill
                        .commit(catalog, &mut working_profile, &previous_bill);
                    refresh_rates |= current.supply_bill.project_suppliers(
                        &mut working_profile,
                        &previous_bill,
                        skill_id,
                    );
                    if let Some(work) = &current.supply_bill.training {
                        work.project(catalog, &mut working_profile)
                            .map_err(SimError::InvalidTarget)?;
                    }
                    if let (Some(outcome), Some(ChainTarget::Passive(target))) = (
                        &current.supply_bill.passive_result,
                        &current.best_activity_target,
                    ) {
                        project_passive(
                            catalog,
                            &mut working_profile,
                            &mut ranching,
                            skill_id,
                            target.target_id(),
                            outcome,
                            &mut working_goal_prog,
                        );
                    }
                    let mut incremental_bill = current.supply_bill.clone();
                    let had_previous = !previous_bill.needs.is_empty()
                        || !previous_bill.stock.is_empty()
                        || !previous_bill.bank_inputs.is_empty()
                        || !previous_bill.prep_steps.is_empty()
                        || previous_bill.hours > 0.0;
                    let mut stock_delta: BTreeMap<String, u64> = BTreeMap::new();
                    for (id, &qty) in &current.supply_bill.stock {
                        let d =
                            qty.saturating_sub(previous_bill.stock.get(id).copied().unwrap_or(0));
                        if d > 0 {
                            stock_delta.insert(id.clone(), d);
                        }
                    }
                    incremental_bill.pens = incremental_bill
                        .passive_result
                        .take()
                        .as_deref()
                        .and_then(ranching::Pens::from_result);
                    incremental_bill.needs.retain(|id, n| {
                        *n = n.saturating_sub(previous_bill.needs.get(id).copied().unwrap_or(0));
                        *n > 0
                    });
                    incremental_bill.actions =
                        (incremental_bill.actions - previous_bill.actions).max(0.);
                    incremental_bill.hours = (incremental_bill.hours - previous_bill.hours).max(0.);
                    incremental_bill.subtract_breakdown(&previous_bill);
                    let reconciled_carryover = incremental_bill.reconcile_starting_bank(
                        &req.profile.owned_pool.currencies,
                        &mut remaining_starting_bank,
                        &stock_delta,
                    );
                    if let Some((animal, xp)) = &mut incremental_bill.journal
                        && let Some((prev, prev_xp)) = &previous_bill.journal
                        && prev == animal
                    {
                        *xp = (*xp - prev_xp).max(0.);
                    }
                    previous_bill = current.supply_bill.clone();
                    let active_hours = current.estimated_hours - current.supply_bill.hours;
                    let active_inc = (active_hours - previous_active).max(0.0);
                    previous_active = active_hours;
                    let spot_xp_per_hr = stage_xp_rates[ridx];
                    let prev_step_lvl = working_level;
                    let step_xp_gain =
                        if matches!(current.best_activity_target, Some(ChainTarget::Passive(_))) {
                            // Parallel harvests can advance a linked milestone at the same wall time.
                            let total = active_hours * spot_xp_per_hr;
                            let gain = (total - previous_passive_xp).max(0.);
                            previous_passive_xp = total;
                            gain
                        } else if skill_id != "MelvorBase:Combat" && spot_xp_per_hr > 0.0 {
                            active_inc * spot_xp_per_hr
                        } else {
                            0.0
                        };
                    if step_xp_gain > 0.0 {
                        working_xp += step_xp_gain;
                        working_level = standard_level_from_xp(working_xp, MAX_LIVE_SKILL_LEVEL)
                            .max(working_level);
                        working_profile.set_skill_progress(skill_id, working_level, working_xp);
                    }

                    cum_h += inc_h;
                    cum_pts += stage_rows[ridx].points;
                    remaining_need = (remaining_need - stage_rows[ridx].points).max(0);
                    completed_in_plan.insert(stage_rows[ridx].task_id.clone());
                    if let Some((progress, max_progress, completed)) =
                        working_goal_prog.get_mut(current.task_id.as_str())
                    {
                        *progress = *max_progress;
                        *completed = true;
                    }

                    if let Some(work) = current.supply_bill.training.as_ref() {
                        if !work.hunting_increments.is_empty() {
                            // A journal leg can also make catches on several animals.
                            // Use the measured task counters once, across the whole leg.
                            for (id, amount) in &work.hunting_increments {
                                if let Some((progress, max, false)) =
                                    working_goal_prog.get_mut(id.as_str())
                                {
                                    *progress = (*progress + *amount as f64).min(*max);
                                }
                            }
                        } else if !work.legs.is_empty() {
                            // Preserve incidental task progress for multi-leg `training::quote`
                            // tasks (Astrology node-unlock, Agility technique, Hunting discovery).
                            let mut leg_spent: BTreeMap<String, f64> = BTreeMap::new();
                            for leg in &work.legs {
                                if leg.hours <= 0.0 {
                                    continue;
                                }
                                let leg_target = ChainTarget::SkillAction(leg.target.clone());
                                if let Some(activity) =
                                    working_rates.iter().chain(&brews.rates).find(|activity| {
                                        activity.target == leg_target
                                            && activity.action_setup == leg.setup
                                    })
                                {
                                    let spent_before_leg = leg_spent.clone();
                                    refresh_rates |= project_brews_with_spent(
                                        catalog,
                                        &mut working_profile,
                                        activity,
                                        leg.hours,
                                        Some(&spent_before_leg),
                                    );
                                    let (adv_changed, adv_debits) =
                                        finite_consumables::advance_with_spent(
                                            catalog,
                                            &mut working_profile,
                                            skill_id,
                                            activity,
                                            leg.hours,
                                            &mut leg_spent,
                                        );
                                    refresh_rates |= adv_changed;
                                    for (id, used) in adv_debits {
                                        if let Some(rem) = remaining_starting_bank.get_mut(&id) {
                                            *rem = rem.saturating_sub(used);
                                        }
                                    }
                                    let changed = credit_incidental_task_progress(
                                        catalog,
                                        &tasks,
                                        &completed_in_plan,
                                        activity,
                                        leg.hours,
                                        leg.laps as f64,
                                        &mut working_goal_prog,
                                        &mut working_profile,
                                        Some(&group_steps),
                                        Some(stage_rows),
                                        false,
                                        Some(&spent_before_leg),
                                    );
                                    replanned |= changed;
                                }
                            }
                        }
                    } else if current.supply_bill.passive_result.is_none()
                        && active_inc > 0.0
                        && let Some(activity) = working_rates.iter().find(|activity| {
                            Some(&activity.target) == current.best_activity_target.as_ref()
                                && activity.action_setup == current.supply_bill.setup
                                && Some(activity.display_name.as_str())
                                    == current.best_activity_name.as_deref()
                                && activity.priority_fish_name == current.priority_fish_name
                        })
                    {
                        let changed = credit_incidental_task_progress(
                            catalog,
                            &tasks,
                            &completed_in_plan,
                            activity,
                            active_inc,
                            incremental_bill.actions,
                            &mut working_goal_prog,
                            &mut working_profile,
                            Some(&group_steps),
                            Some(stage_rows),
                            true,
                            None,
                        );
                        replanned |= changed;
                        refresh_rates |=
                            project_brews(catalog, &mut working_profile, activity, active_inc);
                        refresh_rates |= projections::advance_combat(
                            catalog,
                            &mut working_profile,
                            activity,
                            active_inc,
                        );
                        refresh_rates |= overgrowth::advance(
                            &mut working_profile,
                            activity,
                            active_inc,
                            incremental_bill.actions,
                        );
                        let (adv_changed, adv_debits) = finite_consumables::advance(
                            &mut working_profile,
                            skill_id,
                            activity,
                            active_inc,
                        );
                        refresh_rates |= adv_changed;
                        for (id, used) in adv_debits {
                            if let Some(rem) = remaining_starting_bank.get_mut(&id) {
                                *rem = rem.saturating_sub(used);
                            }
                        }
                    }

                    let mut step_row = stage_rows[ridx].clone();
                    step_row.in_recommended_plan = true;
                    incremental_bill.active_hours = active_inc;
                    step_row.active_hours = active_inc;
                    step_row.prep_hours = incremental_bill.hours;
                    step_row.includes_upstream_crafting = incremental_bill.hours > 0.0;
                    step_row.upstream_time_share = if inc_h > 1e-12 {
                        (incremental_bill.hours / inc_h).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    if had_previous || reconciled_carryover {
                        incremental_bill.rebuild_detail_lines(catalog);
                        if !step_row.base_detail.is_empty() {
                            step_row.detail = step_row.base_detail.clone();
                            incremental_bill.annotate(&mut step_row.detail);
                        }
                    }
                    step_row.bank_inputs = incremental_bill.bank_inputs.clone();
                    step_row.carryover_inputs = incremental_bill.carryover_inputs.clone();
                    step_row.prep_steps = incremental_bill.prep_steps.clone();
                    incremental_bill.remember_supplier_levels(&working_profile, skill_id);
                    step_row.supply_bill = incremental_bill;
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

                    // A rate or provider can change even when the activity count stays flat.
                    // Rebuild once after incidental points and simultaneous unlocks settle.
                    // A supply purchase can unlock a method or change its bonuses
                    // before the next milestone in this same group.
                    refresh_rates |= current.supply_bill.passive_result.is_some()
                        || !current.supply_bill.supplier_charges.is_empty()
                        || current
                            .supply_bill
                            .training
                            .as_ref()
                            .is_some_and(|w| !w.legs.is_empty())
                        || !current.supply_bill.purchases.is_empty()
                        || working_level != prev_step_lvl
                        || journal_level(&working_profile) != prev_journal_level
                        || all_ranks.iter().any(|rank| {
                            rank.required_points <= confirmed_points + cum_pts
                                && !working_profile.has_mastery_guild_rank(skill_id, &rank.id)
                        });
                    if refresh_rates {
                        replanned = true;
                        break;
                    }
                }

                // Re-price the next batch after a finite stock withdrawal.
                replanned |= !previous_bill.stock.is_empty()
                    || !previous_bill.purchases.is_empty()
                    || !previous_bill.returned.is_empty();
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
                let next_unlock_lvl = early_level
                    .or_else(|| find_next_skill_unlock_level(catalog, skill_id, working_level));
                let mut prices = supplies::Estimator::new(
                    catalog,
                    &working_profile,
                    req.use_bank_stock,
                    cache,
                    token,
                )
                .with_probes(probes)
                .with_orders(&probes.guild.orders(
                    catalog,
                    &working_profile,
                    req.use_bank_stock,
                    probes,
                ));
                let xp_needed = next_unlock_lvl.map_or(0.0, |lvl| {
                    (standard_xp_for_level(lvl) - working_xp).max(0.0)
                });
                let bridge_batches;
                let bridge_rates: &[ActivityRate] =
                    if matches!(skill_id, "MelvorBase:Farming" | "MelvorBase:Ranching") {
                        bridge_batches = evaluate_passive_batches_bounded(
                            catalog,
                            &ranching,
                            &working_profile,
                            &working_rates,
                            None,
                            xp_needed,
                            token,
                            initial_hours + cum_h,
                            quote_limit,
                            Some(200.0),
                            &mut prices,
                        );
                        &bridge_batches
                    } else {
                        &working_rates
                    };
                let best_xp_act =
                    bridge::fastest(bridge_rates, &mut prices, xp_needed, f64::INFINITY);
                if let (Some(target_lvl), Some((xp_act, bridge_h, mut supply_bill))) =
                    (next_unlock_lvl, best_xp_act)
                    && skill_id != "MelvorBase:Combat"
                {
                    let target_xp = standard_xp_for_level(target_lvl);
                    let xp_needed = (target_xp - working_xp).max(0.0);
                    let from_level = working_level;
                    if bridge_h.is_finite() && bridge_h > 0.0 && bridge_h <= 200.0 {
                        supply_bill.active_hours = (bridge_h - supply_bill.hours).max(0.);
                        let bridge_blended =
                            match finite_consumables::blended(xp_act, supply_bill.active_hours) {
                                finite_consumables::Query::Value(bl) => Some(bl),
                                finite_consumables::Query::Unreachable
                                | finite_consumables::Query::NoProjection => None,
                            };
                        supply_bill.actions = match finite_consumables::actions_in_hours(
                            xp_act,
                            supply_bill.active_hours,
                        ) {
                            finite_consumables::Query::Value(n) => n,
                            finite_consumables::Query::Unreachable
                            | finite_consumables::Query::NoProjection => {
                                xp_act.actions_per_hr * supply_bill.active_hours
                            }
                        };
                        let bridge_xp_per_hr = bridge_blended
                            .as_ref()
                            .map_or(xp_act.xp_per_hr, |bl| bl.xp_per_hr);
                        let bridge_journal_xp_per_hr = bridge_blended
                            .as_ref()
                            .map_or(xp_act.journal_xp_per_hr, |bl| bl.journal_xp_per_hr);
                        let bridge_inputs = bridge_blended
                            .as_ref()
                            .map_or(&xp_act.inputs, |bl| &bl.inputs);
                        if let Some(step) = supply_bill.direct_ingredient(skill_id)
                            && let Some(&rate) = bridge_inputs.per_hour.get(&step.item_id)
                            && rate > 0.
                        {
                            supply_bill.bridge_xp_per_input = bridge_xp_per_hr / rate;
                        }
                        supply_bill.setup = xp_act.action_setup.clone();
                        if bridge_journal_xp_per_hr > 0. {
                            supply_bill.journal = Some((
                                xp_act.target_id.clone(),
                                bridge_journal_xp_per_hr * supply_bill.active_hours,
                            ));
                        }
                        supply_bill.commit(catalog, &mut working_profile, &Default::default());
                        supply_bill.project_suppliers(
                            &mut working_profile,
                            &Default::default(),
                            skill_id,
                        );
                        supply_bill.supplied_treats = ranching_treats(xp_act).cloned();
                        let mut bridge_consumable_debits: BTreeMap<String, u64> = BTreeMap::new();
                        if let Some(outcome) = &xp_act.passive_result {
                            project_passive(
                                catalog,
                                &mut working_profile,
                                &mut ranching,
                                skill_id,
                                &xp_act.target_id,
                                outcome,
                                &mut working_goal_prog,
                            );
                        } else if supply_bill.active_hours > 0.0 {
                            project_brews_with_spent(
                                catalog,
                                &mut working_profile,
                                xp_act,
                                supply_bill.active_hours,
                                None,
                            );
                            projections::advance_combat(
                                catalog,
                                &mut working_profile,
                                xp_act,
                                supply_bill.active_hours,
                            );
                            overgrowth::advance(
                                &mut working_profile,
                                xp_act,
                                supply_bill.active_hours,
                                supply_bill.actions,
                            );
                            (_, bridge_consumable_debits) = finite_consumables::advance(
                                &mut working_profile,
                                skill_id,
                                xp_act,
                                supply_bill.active_hours,
                            );
                            credit_incidental_task_progress(
                                catalog,
                                &tasks,
                                &completed_in_plan,
                                xp_act,
                                supply_bill.active_hours,
                                supply_bill.actions,
                                &mut working_goal_prog,
                                &mut working_profile,
                                None,
                                None,
                                true,
                                None,
                            );
                        }
                        let bridge_stock_delta = supply_bill.stock.clone();
                        if supply_bill.reconcile_starting_bank(
                            &req.profile.owned_pool.currencies,
                            &mut remaining_starting_bank,
                            &bridge_stock_delta,
                        ) {
                            supply_bill.rebuild_detail_lines(catalog);
                        }
                        for (id, used) in bridge_consumable_debits {
                            if let Some(rem) = remaining_starting_bank.get_mut(&id) {
                                *rem = rem.saturating_sub(used);
                            }
                        }
                        let base_detail =
                            format!("{} ({:.0} XP/hr)", xp_act.display_name, bridge_xp_per_hr);
                        let mut detail = base_detail.clone();
                        supply_bill.annotate(&mut detail);
                        cum_h += bridge_h;
                        let xp_gain = xp_act
                            .batch_hours
                            .map_or(xp_needed, |h| h * bridge_xp_per_hr);
                        working_xp = target_xp + (xp_gain - xp_needed).max(0.);
                        working_level = standard_level_from_xp(working_xp, MAX_LIVE_SKILL_LEVEL)
                            .max(target_lvl);
                        working_profile.set_skill_progress(skill_id, working_level, working_xp);
                        supply_bill.remember_supplier_levels(&working_profile, skill_id);
                        recommended_steps.push(MasteryRushTaskRow {
                            task_id: format!("level_bridge:{skill_id}:{target_lvl}"),
                            category_id: "LevelBridge".to_string(),
                            category_name: "Level Up".to_string(),
                            points: 0,
                            title: format!(
                                "Train to {skill_name} Lv {target_lvl} (unlocks new tasks)"
                            ),
                            detail,
                            current_progress: f64::from(from_level),
                            target_progress: f64::from(target_lvl),
                            remaining_progress: f64::from(target_lvl - from_level),
                            status: MasteryTaskStatus::Ready,
                            lock_reason: None,
                            linked_chain_root_id: None,
                            best_activity_name: Some(xp_act.display_name.clone()),
                            best_activity_icon: Some(xp_act.icon.clone()),
                            best_activity_target: Some(xp_act.target.clone()),
                            priority_fish_name: xp_act.priority_fish_name.clone(),
                            progress_per_hour: bridge_xp_per_hr,
                            estimated_hours: bridge_h,
                            incremental_hours: bridge_h,
                            points_per_hour: 0.0,
                            hours_per_point: -1.0,
                            includes_upstream_crafting: supply_bill.hours > 0.0,
                            upstream_time_share: supply_bill.hours / bridge_h,
                            active_hours: supply_bill.active_hours,
                            prep_hours: supply_bill.hours,
                            bank_inputs: supply_bill.bank_inputs.clone(),
                            carryover_inputs: supply_bill.carryover_inputs.clone(),
                            prep_steps: supply_bill.prep_steps.clone(),
                            base_detail,
                            supply_bill,
                            in_recommended_plan: true,
                            cumulative_hours: cum_h,
                            cumulative_points: cum_pts,
                            unlocked_at_level: None,
                            level_after_step: Some(working_level),
                            xp_gained_during_step: xp_gain,
                            thieving_advisory: xp_act.thieving_advisory.clone(),
                        });
                        refresh_rates = true;
                        continue;
                    }
                }
                can_reach_target = stage_reachable && remaining_need <= 0;
                break;
            }
        }

        projected_skill_level = working_level;
        total_rush_hours = if skill_id == "MelvorBase:Ranching" {
            ranching::schedule(
                catalog,
                &mut recommended_steps,
                &all_ranks,
                confirmed_points,
            )
        } else {
            cum_h
        };
        rush_points_gained = (cum_pts - floor_gap).max(0);
        if floor_gap > 0 {
            for row in &mut recommended_steps {
                row.cumulative_points = (row.cumulative_points - floor_gap).max(0);
            }
        }

        // Sync recommended-plan flags, sequential supply details, and timing back onto `rows` (`all_tasks`)
        let step_by_id: HashMap<&str, &MasteryRushTaskRow> = recommended_steps
            .iter()
            .map(|s| (s.task_id.as_str(), s))
            .collect();
        for r in &mut rows {
            if let Some(step) = step_by_id.get(r.task_id.as_str()) {
                r.in_recommended_plan = true;
                r.detail.clone_from(&step.detail);
                r.includes_upstream_crafting = step.includes_upstream_crafting;
                r.upstream_time_share = step.upstream_time_share;
                r.active_hours = step.active_hours;
                r.prep_hours = step.prep_hours;
                r.bank_inputs = step.bank_inputs.clone();
                r.carryover_inputs = step.carryover_inputs.clone();
                r.prep_steps = step.prep_steps.clone();
                r.incremental_hours = step.incremental_hours;
                r.cumulative_hours = step.cumulative_hours;
                r.cumulative_points = step.cumulative_points;
                r.unlocked_at_level = step.unlocked_at_level;
                r.level_after_step = step.level_after_step;
                r.xp_gained_during_step = step.xp_gained_during_step;
                r.progress_per_hour = step.progress_per_hour;
                r.thieving_advisory = step.thieving_advisory.clone();
                r.best_activity_name = step.best_activity_name.clone();
                r.best_activity_icon = step.best_activity_icon.clone();
                r.best_activity_target = step.best_activity_target.clone();
                r.priority_fish_name = step.priority_fish_name.clone();
                r.estimated_hours = step.incremental_hours;
                if step.incremental_hours > 0.0 && step.incremental_hours.is_finite() {
                    r.points_per_hour = r.points as f64 / step.incremental_hours;
                    r.hours_per_point = if r.points > 0 {
                        step.incremental_hours / r.points as f64
                    } else {
                        0.0
                    };
                } else {
                    r.points_per_hour = step.points_per_hour;
                    r.hours_per_point = step.hours_per_point;
                }
                if r.status == MasteryTaskStatus::Locked && step.unlocked_at_level.is_some() {
                    r.status = MasteryTaskStatus::Ready;
                    r.lock_reason = None;
                }
            }
        }
        if req.use_bank_stock {
            let final_bank = supplies::starting_bank_snapshot(catalog, &working_profile);
            for (id, &start_qty) in &starting_bank {
                let rem = final_bank.get(id).copied().unwrap_or(0);
                let spent = start_qty.saturating_sub(rem);
                if spent > 0 {
                    starting_bank_spent.insert(id.clone(), spent);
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

    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
    let projected_xp = recommended_steps
        .iter()
        .map(|step| step.xp_gained_during_step)
        .filter(|xp| xp.is_finite() && *xp > 0.)
        .sum::<f64>();
    for task in &mut pending_pets {
        task.required_for_target = target_rank.as_ref().is_some_and(|rank| {
            !rank.unlocked && rank.required_points > total_points - task.points
        });
        if let Some(trigger) = catalog.pet_xp_triggers.get(&task.pet_id)
            && trigger.skill_id == skill_id
            && trigger.scale_factor.is_finite()
            && trigger.scale_factor > 0.
            && projected_xp.is_finite()
            && projected_xp > 0.
        {
            task.projected_xp = projected_xp;
            task.estimated_chance = Some(-(-projected_xp / trigger.scale_factor).exp_m1());
        }
    }
    Ok(MasteryRushReport {
        pending_pets,
        blocked_inputs,
        starting_bank_spent,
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

#[cfg(test)]
mod audit_phase2_tests {
    use super::*;

    #[test]
    fn find_next_skill_unlock_level_covers_slayer_prayer_magic_and_enclosures() {
        let mut catalog = GameCatalog::default();
        let req_lvl = |sk: &str, level: u32| {
            vec![mi2_data::requirements::Requirement {
                is_or: false,
                kind: mi2_data::requirements::RequirementKind::Level {
                    skill_id: sk.into(),
                    level,
                },
            }]
        };
        let zero_curr = || mi2_data::CurrencyQty {
            currency_id: "MelvorBase:GP".into(),
            quantity: 0,
        };
        catalog.slayer_masters.insert(
            "sm:Allevia".into(),
            mi2_data::SlayerMaster {
                id: "sm:Allevia".into(),
                display_name: "Allevia".into(),
                icon: String::new(),
                areas: vec![],
                unlock_requirements: req_lvl("MelvorBase:Slayer", 10),
                base_task_length: 10,
                reroll_cost: zero_curr(),
                block_slots: vec![],
                block_cost: zero_curr(),
                reward_currency: String::new(),
            },
        );
        catalog.prayers.insert(
            "pr:1".into(),
            mi2_data::Prayer {
                id: "pr:1".into(),
                display_name: "P1".into(),
                icon: String::new(),
                fits_in_slot: String::new(),
                bonuses: None,
                cost: zero_curr(),
                consumes_on: None,
                unlock_requirements: req_lvl("MelvorBase:Prayer", 7),
            },
        );
        catalog.magic_spells.insert(
            "sp:1".into(),
            mi2_data::MagicSpell {
                id: "sp:1".into(),
                display_name: "S1".into(),
                icon: String::new(),
                book: String::new(),
                element: String::new(),
                stats: Default::default(),
                rune_costs: vec![],
                unlock_requirements: req_lvl("MelvorBase:Magic", 5),
                attack_override: None,
            },
        );
        catalog.ranching_enclosures.insert(
            "enc:1".into(),
            mi2_data::RanchingEnclosure {
                id: "enc:1".into(),
                display_name: "E1".into(),
                icon: String::new(),
                animals: vec![],
                animal_limit: 1,
                costs: Default::default(),
                upgrades_to: None,
                requirements: req_lvl("MelvorBase:Ranching", 8),
                display_requirements: vec![],
                category: None,
            },
        );
        assert_eq!(
            find_next_skill_unlock_level(&catalog, "MelvorBase:Slayer", 1),
            Some(10)
        );
        assert_eq!(
            find_next_skill_unlock_level(&catalog, "MelvorBase:Prayer", 1),
            Some(7)
        );
        assert_eq!(
            find_next_skill_unlock_level(&catalog, "MelvorBase:Magic", 1),
            Some(5)
        );
        assert_eq!(
            find_next_skill_unlock_level(&catalog, "MelvorBase:Ranching", 1),
            Some(8)
        );

        // MAST-5: Prayer slot unlock levels (e.g. CombatSlot2 at Lv 50) are included.
        catalog.prayer_slots.insert(
            "MelvorBase:CombatSlot2".into(),
            mi2_data::PrayerSlot {
                id: "MelvorBase:CombatSlot2".into(),
                fits_type: "MelvorBase:CombatPrayer".into(),
                unlock_requirements: req_lvl("MelvorBase:Prayer", 50),
            },
        );
        assert_eq!(
            find_next_skill_unlock_level(&catalog, "MelvorBase:Prayer", 7),
            Some(50)
        );

        // Cycle 2 P1 #1: SpellBook requirements are included for Magic unlock levels.
        catalog.spell_books.insert(
            "sb:Astral".into(),
            mi2_data::SpellBook {
                id: "sb:Astral".into(),
                display_name: "Astral".into(),
                icon: String::new(),
                requirements: req_lvl("MelvorBase:Magic", 65),
            },
        );
        catalog.magic_spells.insert(
            "sp:AstralBolt".into(),
            mi2_data::MagicSpell {
                id: "sp:AstralBolt".into(),
                display_name: "Astral Bolt".into(),
                icon: String::new(),
                book: "sb:Astral".into(),
                element: "MelvorBase:Air".into(),
                stats: mi2_data::CombatStatsBlock::default(),
                rune_costs: vec![],
                unlock_requirements: vec![],
                attack_override: None,
            },
        );
        assert_eq!(
            find_next_skill_unlock_level(&catalog, "MelvorBase:Magic", 10),
            Some(65)
        );
    }
}
