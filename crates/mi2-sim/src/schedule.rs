use std::collections::{BTreeMap, BTreeSet};

use mi2_data::GameCatalog;
use mi2_data::acquisition::SourceKind;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chain::{
    ChainRequest, ChainTarget, ObjectiveMetric, ResolvedDagPlan, compute_distribution_summary,
    is_deplete_consumable_on_loadout, is_gp_currency, item_opportunity_value_gp,
    item_sell_price_gp, resolve_dag_plan, source_direct_costs, source_kind_to_combat_target,
    source_kind_to_passive_target, source_kind_to_skill_target,
};
use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, MicroBracketCache,
    simulate_combat_trial_with_config,
};
use crate::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial};
use crate::runner::{SimError, SimJobToken};
use crate::skills::{
    ProgressionMode, SkillSimConfig, StopCondition, StopReason, simulate_skill_trial,
};

// ==================== Public DTOs (Tauri v2 IPC Ready) ====================

/// A single active step eligible for placement into an AFK schedule block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleStepCandidate {
    pub node_path_key: String,
    pub item_id: String,
    pub activity_label: String,
    pub target: ChainTarget,
    pub loadout: SkillLoadout,
    /// True if this step consumes finite crafting inputs or finite `Deplete` consumables that can
    /// exhaust mid-block.
    pub is_input_bounded: bool,
}

/// P90 stock & consumable safety requirement for one item in one AFK schedule block.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockStockRequirement {
    pub item_id: String,
    pub display_name: String,
    pub kind: String,
    pub mean_needed: f64,
    pub p90_needed: f64,
    pub available_at_block_start: f64,
    pub p90_shortfall: f64,
    pub has_p90_shortfall: bool,
}

/// Simulated execution result for one check-in block in an AFK schedule cycle.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SessionBlockAssignment {
    pub block_index: usize,
    pub block_hours: f64,
    pub effective_cap_hours: f64,
    pub node_path_key: String,
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    pub activity_label: String,
    pub is_input_bounded: bool,
    pub active_hours_used: f64,
    pub idle_waste_hours: f64,
    pub offline_cap_waste_hours: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_reason: Option<String>,
    pub items_produced: BTreeMap<String, f64>,
    pub xp_by_skill: BTreeMap<String, f64>,
    pub net_gp: f64,
    pub death_probability: f64,
    pub stock_requirements: Vec<BlockStockRequirement>,
    pub warnings: Vec<String>,
}

/// Full evaluation summary of one candidate AFK block assignment plan.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AfkScheduleEvaluation {
    pub blocks: Vec<SessionBlockAssignment>,
    pub cycle_hours: f64,
    pub total_active_hours: f64,
    pub total_idle_waste_hours: f64,
    pub idle_waste_fraction: f64,
    pub true_target_xp_per_day: f64,
    pub true_total_xp_per_day: f64,
    pub true_net_gp_per_day: f64,
    pub xp_by_skill_per_day: BTreeMap<String, f64>,
    pub passive_wall_hours_aligned: f64,
    pub p90_shortfall_warnings: Vec<String>,
    pub max_death_probability: f64,
}

/// Complete AFK Schedule optimization report returned by [`crate::runner::SimRunner::optimize_afk_schedule`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AfkScheduleReport {
    pub schedule: AfkSchedule,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_cap_hours: Option<f64>,
    pub cycle_hours: f64,
    pub blocks: Vec<SessionBlockAssignment>,
    pub total_active_hours: f64,
    pub total_idle_waste_hours: f64,
    pub idle_waste_fraction: f64,
    pub true_xp_per_day: f64,
    pub true_total_xp_per_day: f64,
    pub true_net_gp_per_day: f64,
    pub xp_by_skill_per_day: BTreeMap<String, f64>,
    pub passive_wall_hours_aligned: f64,
    pub p90_shortfall_warnings: Vec<String>,
    pub max_death_probability: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_evaluation: Option<AfkScheduleEvaluation>,
    pub idle_waste_saved_hours: f64,
    pub xp_per_day_gain: f64,
    pub net_gp_per_day_gain: f64,
}

// ==================== Helpers ====================

pub(crate) fn effective_offline_cap_hours(
    schedule: &AfkSchedule,
    profile: &PlayerProfile,
) -> Option<f64> {
    let sched_cap = match schedule {
        AfkSchedule::SingleWindow {
            offline_cap_hours, ..
        } => *offline_cap_hours,
        AfkSchedule::Continuous | AfkSchedule::Repeating(_) => None,
    };
    sched_cap
        .or(profile.offline_cap_hours)
        .filter(|c| c.is_finite() && *c > 0.0)
}

fn schedule_blocks(schedule: &AfkSchedule) -> Result<Vec<f64>, SimError> {
    schedule
        .validate()
        .map_err(|e| SimError::InvalidSchedule(e.to_string()))?;
    let blocks = match schedule {
        AfkSchedule::Continuous => vec![24.0],
        AfkSchedule::SingleWindow { hours, .. } => vec![*hours],
        AfkSchedule::Repeating(b) => b.clone(),
    };
    Ok(blocks)
}

fn step_skill_id(step: &ScheduleStepCandidate) -> Option<String> {
    match &step.target {
        ChainTarget::SkillAction(st) => Some(st.skill_id().to_string()),
        ChainTarget::Passive(pt) => Some(pt.skill_id().to_string()),
        ChainTarget::Combat(CombatTarget::SlayerMaster(_)) => Some("MelvorBase:Slayer".to_string()),
        ChainTarget::Combat(_) => Some("MelvorBase:Combat".to_string()),
        _ => None,
    }
}

fn item_display_name(catalog: &GameCatalog, item_id: &str) -> String {
    catalog
        .items
        .get(item_id)
        .map_or_else(|| item_id.to_string(), |i| i.display_name.clone())
}

fn make_infinite_consumables_loadout(loadout: &SkillLoadout) -> SkillLoadout {
    let mut lo = loadout.clone();
    for slot in [
        &mut lo.food,
        &mut lo.potion,
        &mut lo.bait,
        &mut lo.trap,
        &mut lo.ammo,
    ]
    .into_iter()
    .flatten()
    {
        slot.depletion_mode = DepletionMode::Infinite;
        slot.quantity_override = None;
    }
    for cfg in lo.extra_consumables.values_mut() {
        cfg.depletion_mode = DepletionMode::Infinite;
        cfg.quantity_override = None;
    }
    lo.rune_depletion_mode = DepletionMode::Infinite;
    lo.prayer_depletion_mode = DepletionMode::Infinite;
    lo
}

fn consumable_kind_label(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    item_id: &str,
) -> &'static str {
    if loadout.food.as_ref().is_some_and(|c| c.item_id == item_id) {
        return "Food";
    }
    if loadout
        .potion
        .as_ref()
        .is_some_and(|c| c.item_id == item_id)
    {
        return "Potion";
    }
    if loadout.ammo.as_ref().is_some_and(|c| c.item_id == item_id) {
        return "Ammo";
    }
    if loadout.bait.as_ref().is_some_and(|c| c.item_id == item_id) {
        return "Bait";
    }
    if loadout.trap.as_ref().is_some_and(|c| c.item_id == item_id) {
        return "Trap";
    }
    let is_rune = loadout
        .magic_spell
        .as_deref()
        .and_then(|sid| catalog.magic_spells.get(sid))
        .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == item_id))
        || loadout
            .magic_imbuement
            .as_deref()
            .and_then(|iid| catalog.imbuements.get(iid))
            .is_some_and(|im| im.rune_costs.iter().any(|rc| rc.item_id == item_id));
    if is_rune {
        return "Rune";
    }
    "Consumable"
}

fn is_step_deplete_item(catalog: &GameCatalog, loadout: &SkillLoadout, item_id: &str) -> bool {
    is_deplete_consumable_on_loadout(catalog, loadout, item_id)
}

fn target_can_take_damage(target: &ChainTarget) -> bool {
    match target {
        ChainTarget::Combat(_) => true,
        ChainTarget::SkillAction(st) => {
            matches!(st.skill_id(), "MelvorBase:Thieving" | "MelvorBase:Agility")
        }
        _ => false,
    }
}

fn is_halting_deplete_consumable(
    catalog: &GameCatalog,
    target: &ChainTarget,
    loadout: &SkillLoadout,
    item_id: &str,
) -> bool {
    if target_can_take_damage(target)
        && loadout.food.as_ref().is_some_and(|c| {
            c.enabled && c.item_id == item_id && c.depletion_mode == DepletionMode::Deplete
        })
    {
        return true;
    }
    if matches!(target, ChainTarget::Combat(_))
        && loadout.ammo.as_ref().is_some_and(|c| {
            c.enabled && c.item_id == item_id && c.depletion_mode == DepletionMode::Deplete
        })
    {
        return true;
    }
    if matches!(target, ChainTarget::SkillAction(st) if st.skill_id() == "MelvorBase:Hunting")
        && loadout.trap.as_ref().is_some_and(|c| {
            c.enabled && c.item_id == item_id && c.depletion_mode == DepletionMode::Deplete
        })
    {
        return true;
    }
    if loadout.rune_depletion_mode == DepletionMode::Deplete
        && loadout
            .magic_spell
            .as_deref()
            .and_then(|sid| catalog.magic_spells.get(sid))
            .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == item_id))
    {
        return true;
    }
    false
}

/// Returns `true` if any active `DepletionMode::Deplete` consumable on `loadout` (including
/// optional buff consumables like potions/bait that let the activity continue unbuffed after
/// exhausting) ran out or started empty during Pass A, meaning Pass B MUST run to compute the
/// true full-block P90 requirement and shortfall warning.
fn any_deplete_consumable_exhausted(
    catalog: &GameCatalog,
    target: &ChainTarget,
    loadout: &SkillLoadout,
    inv: &BTreeMap<String, u64>,
    consumed_all: &BTreeMap<String, u64>,
    food_exhausted: bool,
) -> bool {
    if food_exhausted {
        return true;
    }
    let check_slot = |slot: &ConsumableSlotConfig, is_food: bool| -> bool {
        if !slot.enabled || slot.depletion_mode != DepletionMode::Deplete {
            return false;
        }
        let start_stock = slot
            .quantity_override
            .unwrap_or_else(|| inv.get(&slot.item_id).copied().unwrap_or(0));
        let used = consumed_all.get(&slot.item_id).copied().unwrap_or(0);
        if used > 0 && used >= start_stock {
            return true;
        }
        if start_stock == 0 && (!is_food || target_can_take_damage(target)) {
            return true;
        }
        false
    };
    if let Some(f) = &loadout.food
        && check_slot(f, true)
    {
        return true;
    }
    for slot in [&loadout.potion, &loadout.bait, &loadout.trap, &loadout.ammo]
        .into_iter()
        .flatten()
    {
        if check_slot(slot, false) {
            return true;
        }
    }
    for cfg in loadout.extra_consumables.values() {
        if check_slot(cfg, false) {
            return true;
        }
    }
    if loadout.rune_depletion_mode == DepletionMode::Deplete {
        if let Some(sp) = loadout
            .magic_spell
            .as_deref()
            .and_then(|sid| catalog.magic_spells.get(sid))
        {
            for rc in &sp.rune_costs {
                let start_stock = inv.get(&rc.item_id).copied().unwrap_or(0);
                let used = consumed_all.get(&rc.item_id).copied().unwrap_or(0);
                if start_stock == 0 || used >= start_stock {
                    return true;
                }
            }
        }
        if let Some(im) = loadout
            .magic_imbuement
            .as_deref()
            .and_then(|iid| catalog.imbuements.get(iid))
        {
            for rc in &im.rune_costs {
                let start_stock = inv.get(&rc.item_id).copied().unwrap_or(0);
                let used = consumed_all.get(&rc.item_id).copied().unwrap_or(0);
                if start_stock == 0 || used >= start_stock {
                    return true;
                }
            }
        }
    }
    for item_id in loadout.toolbelt.values().chain(loadout.equipment.values()) {
        if is_step_deplete_item(catalog, loadout, item_id) {
            let start_stock = inv.get(item_id).copied().unwrap_or(0);
            let used = consumed_all.get(item_id).copied().unwrap_or(0);
            if start_stock == 0 || used >= start_stock {
                return true;
            }
        }
    }
    for (cid, &used) in consumed_all {
        if used > 0 && is_step_deplete_item(catalog, loadout, cid) {
            let start_stock = inv.get(cid).copied().unwrap_or(0);
            if used >= start_stock {
                return true;
            }
        }
    }
    false
}

/// Evaluates an explicit sequence of [`ScheduleStepCandidate`] assignments across `schedule`
/// chronologically (carrying produced items forward to subsequent blocks, deducting consumed
/// inputs/consumables, measuring exact idle-waste hours, and computing P90 safety stock
/// requirements & shortfall warnings per block).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_afk_schedule_plan(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    schedule: &AfkSchedule,
    assignments: &[ScheduleStepCandidate],
    target_skill_id: Option<&str>,
    trials: usize,
    seed: u64,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<AfkScheduleEvaluation, SimError> {
    let block_durations = schedule_blocks(schedule)?;
    if assignments.len() != block_durations.len() {
        return Err(SimError::InvalidSchedule(format!(
            "expected {} block assignments for schedule, got {}",
            block_durations.len(),
            assignments.len()
        )));
    }
    let offline_cap = effective_offline_cap_hours(schedule, profile);
    let trials = trials.clamp(4, 256);

    // Initialize shared chronological stock ledger from profile's owned_pool
    let mut inv: BTreeMap<String, u64> = profile.owned_pool.bank_quantities.clone();
    for (k, &v) in &profile.owned_pool.consumable_quantities {
        inv.insert(k.clone(), v);
    }

    let mut block_reports = Vec::with_capacity(block_durations.len());
    let mut all_warnings = Vec::new();
    let mut total_active = 0.0;
    let mut total_idle = 0.0;
    let mut total_net_gp = 0.0;
    let mut xp_by_skill_cycle: BTreeMap<String, f64> = BTreeMap::new();
    let mut max_death_prob = 0.0_f64;

    for (block_idx, (&block_h, step)) in block_durations.iter().zip(assignments.iter()).enumerate()
    {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let effective_cap = offline_cap.map_or(block_h, |cap| block_h.min(cap));
        let offline_cap_waste = (block_h - effective_cap).max(0.0);

        let (blk, produced_delta, consumed_delta) = simulate_single_block(
            catalog,
            profile,
            &inv,
            block_idx,
            block_h,
            effective_cap,
            offline_cap_waste,
            step,
            &BTreeSet::new(),
            trials,
            seed.wrapping_add((block_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            cache,
        );

        // Advance chronological inventory ledger for next check-in block
        for (item_id, consumed_qty) in consumed_delta {
            if let Some(cur) = inv.get_mut(&item_id) {
                *cur = cur.saturating_sub(consumed_qty);
                if *cur == 0 {
                    inv.remove(&item_id);
                }
            }
        }
        for (item_id, prod_qty) in produced_delta {
            if prod_qty > 0 {
                *inv.entry(item_id).or_insert(0) += prod_qty;
            }
        }

        total_active += blk.active_hours_used;
        total_idle += blk.idle_waste_hours;
        total_net_gp += blk.net_gp;
        max_death_prob = max_death_prob.max(blk.death_probability);
        for (sid, &xp) in &blk.xp_by_skill {
            *xp_by_skill_cycle.entry(sid.clone()).or_insert(0.0) += xp;
        }
        all_warnings.extend(blk.warnings.iter().cloned());
        block_reports.push(blk);
    }

    let cycle_hours: f64 = block_durations.iter().sum();
    let day_scale = if cycle_hours > 1e-9 {
        24.0 / cycle_hours
    } else {
        1.0
    };
    let total_xp_cycle: f64 = xp_by_skill_cycle.values().sum();
    let target_xp_cycle = target_skill_id
        .and_then(|sid| xp_by_skill_cycle.get(sid).copied())
        .unwrap_or(total_xp_cycle);

    let xp_by_skill_per_day = xp_by_skill_cycle
        .into_iter()
        .map(|(k, v)| (k, v * day_scale))
        .collect();

    Ok(AfkScheduleEvaluation {
        blocks: block_reports,
        cycle_hours,
        total_active_hours: total_active,
        total_idle_waste_hours: total_idle,
        idle_waste_fraction: if cycle_hours > 1e-9 {
            (total_idle / cycle_hours).clamp(0.0, 1.0)
        } else {
            0.0
        },
        true_target_xp_per_day: target_xp_cycle * day_scale,
        true_total_xp_per_day: total_xp_cycle * day_scale,
        true_net_gp_per_day: total_net_gp * day_scale,
        xp_by_skill_per_day,
        passive_wall_hours_aligned: 0.0,
        p90_shortfall_warnings: all_warnings,
        max_death_probability: max_death_prob,
    })
}

/// Evaluates one block with actual finite inventory (`Pass A`) AND unbounded full-block P90 demand
/// probe (`Pass B`), returning `(SessionBlockAssignment, mean_produced_rounded, mean_consumed_rounded)`.
#[allow(clippy::too_many_arguments)]
fn simulate_single_block(
    catalog: &GameCatalog,
    base_profile: &PlayerProfile,
    inv: &BTreeMap<String, u64>,
    block_index: usize,
    block_hours: f64,
    effective_cap: f64,
    offline_cap_waste: f64,
    step: &ScheduleStepCandidate,
    auto_buy_shop_items: &BTreeSet<String>,
    trials: usize,
    seed: u64,
    cache: Option<&MicroBracketCache>,
) -> (
    SessionBlockAssignment,
    BTreeMap<String, u64>,
    BTreeMap<String, u64>,
) {
    let mut block_profile = base_profile.clone();
    block_profile.owned_pool.bank_quantities = inv.clone();
    block_profile.owned_pool.consumable_quantities = inv.clone();
    // Auto-buy shop-sourced ingredients (e.g. Smelting Flux / Vials) so crafting doesn't falsely stall on shop stock
    for sid in auto_buy_shop_items {
        block_profile
            .owned_pool
            .bank_quantities
            .entry(sid.clone())
            .or_insert(10_000_000);
    }

    let n = trials.max(1) as f64;
    let mut active_sum = 0.0;
    let mut net_gp_sum = 0.0;
    let mut deaths = 0usize;
    let mut prod_sums: BTreeMap<String, f64> = BTreeMap::new();
    let mut cons_ing_sums: BTreeMap<String, f64> = BTreeMap::new();
    let mut cons_deplete_sums: BTreeMap<String, f64> = BTreeMap::new();
    let mut xp_sums: BTreeMap<String, f64> = BTreeMap::new();
    let mut stall_reason_counts: BTreeMap<String, usize> = BTreeMap::new();

    // Unbounded P90 consumption samples per item for full `effective_cap`
    let mut p90_ing_samples: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut p90_cons_samples: BTreeMap<String, Vec<f64>> = BTreeMap::new();

    let inf_loadout = make_infinite_consumables_loadout(&step.loadout);

    match &step.target {
        ChainTarget::SkillAction(st) => {
            let cfg_bounded = SkillSimConfig {
                stop_condition: StopCondition::DurationHours(effective_cap),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: effective_cap + 0.5,
                enforce_ingredient_stock: step.is_input_bounded,
                stop_on_death: true,
                time_weather: Some(base_profile.time_weather.clone()),
                ..SkillSimConfig::default()
            };
            let cfg_unbounded = SkillSimConfig {
                stop_condition: StopCondition::DurationHours(effective_cap),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: effective_cap + 0.5,
                enforce_ingredient_stock: false,
                stop_on_death: false,
                time_weather: Some(base_profile.time_weather.clone()),
                ..SkillSimConfig::default()
            };

            let trial_results: Vec<_> = (0..trials)
                .into_par_iter()
                .map(|t| {
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                        seed.wrapping_add((t as u64).wrapping_mul(0xD1B5_4A32_D192_ED03)),
                    );
                    let res = simulate_skill_trial(
                        catalog,
                        &block_profile,
                        &step.loadout,
                        st,
                        &cfg_bounded,
                        &mut rng,
                    );
                    // Reuse Pass A for P90 ONLY when it ran the full block cleanly without stalling
                    // AND without exhausting any active `Deplete` consumable (including optional
                    // buffs like potions/bait that allow the activity to continue unbuffed!).
                    let mut pass_a_cons = res.consumables_consumed.clone();
                    if res.food_consumed > 0
                        && let Some(f) = &step.loadout.food
                    {
                        pass_a_cons
                            .entry(f.item_id.clone())
                            .or_insert(res.food_consumed);
                    }
                    let depleted_any = any_deplete_consumable_exhausted(
                        catalog,
                        &step.target,
                        &step.loadout,
                        inv,
                        &pass_a_cons,
                        false,
                    );
                    let ran_full = res.elapsed_hours >= effective_cap - 1e-4
                        && res.deaths == 0
                        && matches!(res.stop_reason, StopReason::DurationReached)
                        && !depleted_any;
                    let res_u = if ran_full {
                        None
                    } else {
                        let mut rng_u = Xoshiro256PlusPlus::seed_from_u64(seed.wrapping_add(
                            (t as u64).wrapping_mul(0xD1B5_4A32_D192_ED03) ^ 0x5555_AAAA,
                        ));
                        Some(simulate_skill_trial(
                            catalog,
                            base_profile,
                            &inf_loadout,
                            st,
                            &cfg_unbounded,
                            &mut rng_u,
                        ))
                    };
                    (res, res_u)
                })
                .collect();

            for (res, res_u_opt) in trial_results {
                active_sum += res.elapsed_hours.min(effective_cap);
                if res.deaths > 0 {
                    deaths += 1;
                }
                match res.stop_reason {
                    StopReason::IngredientsDepleted | StopReason::MissingRequiredInput => {
                        *stall_reason_counts
                            .entry("Inputs exhausted mid-block".to_string())
                            .or_insert(0) += 1;
                    }
                    StopReason::RequiredConsumableDepleted => {
                        *stall_reason_counts
                            .entry("Required consumable exhausted mid-block".to_string())
                            .or_insert(0) += 1;
                    }
                    StopReason::PlayerDied => {
                        *stall_reason_counts
                            .entry("Player died mid-block (Auto-Eat / food exhausted)".to_string())
                            .or_insert(0) += 1;
                    }
                    _ => {}
                }

                // Value-added telescoping net GP for this block:
                // produced_sell_gp + direct_gp_gained - direct_gp_spent - ingredients_opportunity_gp - consumables_gp
                let mut blk_gp = 0.0;
                for (iid, &q) in res
                    .items_produced
                    .iter()
                    .chain(res.byproducts_produced.iter())
                {
                    *prod_sums.entry(iid.clone()).or_insert(0.0) += q as f64;
                    blk_gp += q as f64 * item_sell_price_gp(catalog, iid);
                }
                for (cid, &q) in &res.currency_gained {
                    if is_gp_currency(cid) {
                        blk_gp += q as f64;
                    }
                }
                for (cid, &q) in &res.currency_spent {
                    if is_gp_currency(cid) {
                        blk_gp -= q as f64;
                    }
                }
                for (iid, &q) in &res.ingredients_consumed {
                    if !auto_buy_shop_items.contains(iid) {
                        *cons_ing_sums.entry(iid.clone()).or_insert(0.0) += q as f64;
                    }
                    blk_gp -= q as f64 * item_opportunity_value_gp(catalog, iid);
                }
                let mut cons_all = res.consumables_consumed.clone();
                if res.food_consumed > 0
                    && let Some(f) = &step.loadout.food
                {
                    cons_all
                        .entry(f.item_id.clone())
                        .or_insert(res.food_consumed);
                }
                for (cid, q) in cons_all {
                    if is_step_deplete_item(catalog, &step.loadout, &cid) {
                        *cons_deplete_sums.entry(cid.clone()).or_insert(0.0) += q as f64;
                    }
                    blk_gp -= q as f64 * item_opportunity_value_gp(catalog, &cid);
                }
                net_gp_sum += blk_gp;

                for (sid, &xp) in &res.xp_gained {
                    *xp_sums.entry(sid.clone()).or_insert(0.0) += xp;
                }

                // Pass B: Unbounded P90 requirement probe (or reused Pass A when full block ran cleanly)
                let res_u = res_u_opt.as_ref().unwrap_or(&res);
                for (iid, &q) in &res_u.ingredients_consumed {
                    if !auto_buy_shop_items.contains(iid) {
                        p90_ing_samples
                            .entry(iid.clone())
                            .or_default()
                            .push(q as f64);
                    }
                }
                let mut u_cons = res_u.consumables_consumed.clone();
                if res_u.food_consumed > 0
                    && let Some(f) = &step.loadout.food
                {
                    u_cons
                        .entry(f.item_id.clone())
                        .or_insert(res_u.food_consumed);
                }
                for (cid, q) in u_cons {
                    p90_cons_samples.entry(cid).or_default().push(q as f64);
                }
            }
        }
        ChainTarget::Combat(ct) => {
            let cfg_bounded = CombatSimConfig {
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: true,
                max_duration_hours: effective_cap + 0.5,
                time_weather: Some(base_profile.time_weather.clone()),
                ..CombatSimConfig::default()
            };
            let cfg_unbounded = CombatSimConfig {
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: false,
                max_duration_hours: effective_cap + 0.5,
                time_weather: Some(base_profile.time_weather.clone()),
                ..CombatSimConfig::default()
            };

            let combat_results: Vec<_> = (0..trials)
                .into_par_iter()
                .map(|t| {
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                        seed.wrapping_add((t as u64).wrapping_mul(0xD1B5_4A32_D192_ED03)),
                    );
                    let res = simulate_combat_trial_with_config(
                        catalog,
                        &block_profile,
                        &step.loadout,
                        ct,
                        CombatStopCondition::DurationHours(effective_cap),
                        cache,
                        &cfg_bounded,
                        &mut rng,
                    );
                    let mut pass_a_cons = res.consumables_consumed.clone();
                    if res.food_consumed > 0
                        && let Some(f) = &step.loadout.food
                    {
                        *pass_a_cons.entry(f.item_id.clone()).or_insert(0) += res.food_consumed;
                    }
                    if res.ammo_consumed > 0
                        && let Some(a) = &step.loadout.ammo
                    {
                        *pass_a_cons.entry(a.item_id.clone()).or_insert(0) += res.ammo_consumed;
                    }
                    for (rid, &q) in &res.runes_consumed {
                        *pass_a_cons.entry(rid.clone()).or_insert(0) += q;
                    }
                    let depleted_any = any_deplete_consumable_exhausted(
                        catalog,
                        &step.target,
                        &step.loadout,
                        inv,
                        &pass_a_cons,
                        res.food_exhausted,
                    );
                    let ran_full = res.elapsed_hours >= effective_cap - 1e-4
                        && res.deaths == 0
                        && matches!(res.stop_reason, CombatStopReason::DurationReached)
                        && !depleted_any;
                    let res_u = if ran_full {
                        None
                    } else {
                        let mut rng_u = Xoshiro256PlusPlus::seed_from_u64(seed.wrapping_add(
                            (t as u64).wrapping_mul(0xD1B5_4A32_D192_ED03) ^ 0x5555_AAAA,
                        ));
                        Some(simulate_combat_trial_with_config(
                            catalog,
                            base_profile,
                            &inf_loadout,
                            ct,
                            CombatStopCondition::DurationHours(effective_cap),
                            cache,
                            &cfg_unbounded,
                            &mut rng_u,
                        ))
                    };
                    (res, res_u)
                })
                .collect();

            for (res, res_u_opt) in combat_results {
                active_sum += res.elapsed_hours.min(effective_cap);
                if res.deaths > 0 {
                    deaths += 1;
                }
                match res.stop_reason {
                    CombatStopReason::PlayerDied => {
                        let msg = if res.food_exhaustion_deaths > 0 || res.food_exhausted {
                            "Food exhausted mid-block (player died)".to_string()
                        } else {
                            "Player died mid-block".to_string()
                        };
                        *stall_reason_counts.entry(msg).or_insert(0) += 1;
                    }
                    CombatStopReason::CannotAttackDepleted => {
                        *stall_reason_counts
                            .entry("Ammo or runes exhausted mid-block".to_string())
                            .or_insert(0) += 1;
                    }
                    _ => {}
                }

                let mut blk_gp = 0.0;
                for (iid, &q) in &res.items_looted {
                    *prod_sums.entry(iid.clone()).or_insert(0.0) += q as f64;
                    blk_gp += q as f64 * item_sell_price_gp(catalog, iid);
                }
                for (cid, &q) in &res.currency_looted {
                    if is_gp_currency(cid) {
                        blk_gp += q as f64;
                    }
                }
                let mut cons_all = res.consumables_consumed.clone();
                if res.food_consumed > 0
                    && let Some(f) = &step.loadout.food
                {
                    *cons_all.entry(f.item_id.clone()).or_insert(0) += res.food_consumed;
                }
                if res.ammo_consumed > 0
                    && let Some(a) = &step.loadout.ammo
                {
                    *cons_all.entry(a.item_id.clone()).or_insert(0) += res.ammo_consumed;
                }
                for (rid, &q) in &res.runes_consumed {
                    *cons_all.entry(rid.clone()).or_insert(0) += q;
                }
                for (cid, q) in cons_all {
                    if is_step_deplete_item(catalog, &step.loadout, &cid) {
                        *cons_deplete_sums.entry(cid.clone()).or_insert(0.0) += q as f64;
                    }
                    blk_gp -= q as f64 * item_opportunity_value_gp(catalog, &cid);
                }
                net_gp_sum += blk_gp;

                for (sid, &xp) in &res.xp_gained {
                    *xp_sums.entry(sid.clone()).or_insert(0.0) += xp;
                }

                let res_u = res_u_opt.as_ref().unwrap_or(&res);
                let mut u_cons = res_u.consumables_consumed.clone();
                if res_u.food_consumed > 0
                    && let Some(f) = &step.loadout.food
                {
                    *u_cons.entry(f.item_id.clone()).or_insert(0) += res_u.food_consumed;
                }
                if res_u.ammo_consumed > 0
                    && let Some(a) = &step.loadout.ammo
                {
                    *u_cons.entry(a.item_id.clone()).or_insert(0) += res_u.ammo_consumed;
                }
                for (rid, &q) in &res_u.runes_consumed {
                    *u_cons.entry(rid.clone()).or_insert(0) += q;
                }
                for (cid, q) in u_cons {
                    p90_cons_samples.entry(cid).or_default().push(q as f64);
                }
            }
        }
        _ => {}
    }

    let mean_active = (active_sum / n).clamp(0.0, effective_cap);
    let idle_waste = (block_hours - mean_active).max(0.0);
    let death_prob = deaths as f64 / n;

    let mut stall_reason = stall_reason_counts
        .into_iter()
        .max_by_key(|(_, cnt)| *cnt)
        .map(|(msg, _)| msg);
    if stall_reason.is_none() && offline_cap_waste > 1e-6 {
        stall_reason = Some(format!(
            "Offline progress cap reached after {:.2}h",
            effective_cap
        ));
    }

    let mut stock_requirements = Vec::new();
    let mut warnings = Vec::new();

    for (iid, vals) in p90_ing_samples {
        let dist = compute_distribution_summary(&vals);
        let avail = inv.get(&iid).copied().unwrap_or(0) as f64;
        let shortfall = (dist.p90 - avail).max(0.0);
        let has_shortfall = shortfall > 1e-6;
        let name = item_display_name(catalog, &iid);
        if has_shortfall {
            warnings.push(format!(
                "Block {} ({:.1}h) `{}`: input `{}` P90 requirement is {:.0}, only {:.0} available (shortfall {:.0})",
                block_index + 1,
                block_hours,
                step.activity_label,
                name,
                dist.p90,
                avail,
                shortfall
            ));
        }
        stock_requirements.push(BlockStockRequirement {
            item_id: iid,
            display_name: name,
            kind: "Input".to_string(),
            mean_needed: dist.mean,
            p90_needed: dist.p90,
            available_at_block_start: avail,
            p90_shortfall: shortfall,
            has_p90_shortfall: has_shortfall,
        });
    }

    for (cid, vals) in p90_cons_samples {
        let dist = compute_distribution_summary(&vals);
        let avail = inv.get(&cid).copied().unwrap_or(0) as f64;
        let is_deplete = is_step_deplete_item(catalog, &step.loadout, &cid);
        let shortfall = if is_deplete {
            (dist.p90 - avail).max(0.0)
        } else {
            0.0
        };
        let has_shortfall = is_deplete && shortfall > 1e-6;
        let kind = consumable_kind_label(catalog, &step.loadout, &cid).to_string();
        let name = item_display_name(catalog, &cid);
        if has_shortfall {
            warnings.push(format!(
                "Block {} ({:.1}h) `{}`: {} `{}` P90 requirement is {:.0}, only {:.0} available (shortfall {:.0})",
                block_index + 1,
                block_hours,
                step.activity_label,
                kind,
                name,
                dist.p90,
                avail,
                shortfall
            ));
        }
        stock_requirements.push(BlockStockRequirement {
            item_id: cid,
            display_name: name,
            kind,
            mean_needed: dist.mean,
            p90_needed: dist.p90,
            available_at_block_start: avail,
            p90_shortfall: shortfall,
            has_p90_shortfall: has_shortfall,
        });
    }

    if death_prob > 0.0 {
        warnings.push(format!(
            "Block {} ({:.1}h) `{}`: {:.1}% death risk",
            block_index + 1,
            block_hours,
            step.activity_label,
            death_prob * 100.0
        ));
    }

    let items_produced: BTreeMap<String, f64> =
        prod_sums.iter().map(|(k, &v)| (k.clone(), v / n)).collect();
    let xp_by_skill: BTreeMap<String, f64> =
        xp_sums.iter().map(|(k, &v)| (k.clone(), v / n)).collect();

    let mut prod_delta = BTreeMap::new();
    for (k, &v) in &items_produced {
        prod_delta.insert(k.clone(), v.round() as u64);
    }
    let mut cons_delta: BTreeMap<String, u64> = BTreeMap::new();
    for (k, &v) in &cons_ing_sums {
        *cons_delta.entry(k.clone()).or_insert(0) += (v / n).round() as u64;
    }
    for (k, &v) in &cons_deplete_sums {
        *cons_delta.entry(k.clone()).or_insert(0) += (v / n).round() as u64;
    }

    let assignment = SessionBlockAssignment {
        block_index,
        block_hours,
        effective_cap_hours: effective_cap,
        node_path_key: step.node_path_key.clone(),
        item_id: step.item_id.clone(),
        skill_id: step_skill_id(step),
        activity_label: step.activity_label.clone(),
        is_input_bounded: step.is_input_bounded,
        active_hours_used: mean_active,
        idle_waste_hours: idle_waste,
        offline_cap_waste_hours: offline_cap_waste,
        stall_reason,
        items_produced,
        xp_by_skill,
        net_gp: net_gp_sum / n,
        death_probability: death_prob,
        stock_requirements,
        warnings,
    };

    (assignment, prod_delta, cons_delta)
}

/// Extracts active step candidates (topologically upstream -> downstream) and auto-buy shop item IDs
/// from a resolved supply-chain DAG.
pub(crate) fn extract_schedule_candidates(
    catalog: &GameCatalog,
    plan: &ResolvedDagPlan,
    max_block_hours: f64,
) -> (Vec<ScheduleStepCandidate>, BTreeSet<String>) {
    let mut shop_items = BTreeSet::new();
    for node in &plan.nodes {
        if matches!(node.source_kind, SourceKind::ShopPurchase { .. }) {
            shop_items.insert(node.item_id.clone());
        }
    }

    let mut post_order = Vec::new();
    fn dfs_post(plan: &ResolvedDagPlan, idx: usize, out: &mut Vec<usize>) {
        for &c in &plan.nodes[idx].children {
            dfs_post(plan, c, out);
        }
        out.push(idx);
    }
    dfs_post(plan, plan.root_idx, &mut post_order);

    let mut seen_keys = BTreeSet::new();
    let mut candidates = Vec::new();

    for idx in post_order {
        let node = &plan.nodes[idx];
        let target = if let Some(st) =
            source_kind_to_skill_target(catalog, &node.source_kind, Some(&node.item_id))
        {
            ChainTarget::SkillAction(st)
        } else if let Some(ct) =
            source_kind_to_combat_target(catalog, &plan.active_working_profile, &node.source_kind)
        {
            ChainTarget::Combat(ct)
        } else {
            continue;
        };

        let dedup_key = format!("{}::{}", node.source_id, node.item_id);
        if !seen_keys.insert(dedup_key) {
            continue;
        }

        // Determine whether this step is input/consumable-bounded:
        // - Has non-shop recipe ingredients, OR
        // - Has finite `Deplete` food/ammo/trap/bait/runes that can run out within `max_block_hours`.
        let costs = source_direct_costs(catalog, &node.source_kind);
        let has_non_shop_ingredient = costs
            .items
            .iter()
            .any(|i| i.quantity > 0 && !shop_items.contains(&i.item_id));
        let food_bounded = target_can_take_damage(&target)
            && node
                .loadout
                .food
                .as_ref()
                .is_some_and(|c| c.enabled && c.depletion_mode == DepletionMode::Deplete);
        let ammo_bounded = matches!(&target, ChainTarget::Combat(_))
            && node
                .loadout
                .ammo
                .as_ref()
                .is_some_and(|c| c.enabled && c.depletion_mode == DepletionMode::Deplete);
        let rune_bounded = node.loadout.magic_spell.is_some()
            && node.loadout.rune_depletion_mode == DepletionMode::Deplete;
        let trap_bounded = matches!(&target, ChainTarget::SkillAction(st) if st.skill_id() == "MelvorBase:Hunting")
            && node
                .loadout
                .trap
                .as_ref()
                .is_some_and(|c| c.enabled && c.depletion_mode == DepletionMode::Deplete);
        let has_deplete_required_consumable =
            food_bounded || ammo_bounded || rune_bounded || trap_bounded;
        let is_bounded =
            has_non_shop_ingredient || (has_deplete_required_consumable && max_block_hours > 0.0);

        candidates.push(ScheduleStepCandidate {
            node_path_key: node.node_path_key.clone(),
            item_id: node.item_id.clone(),
            activity_label: node.source_label.clone(),
            target,
            loadout: node.loadout.clone(),
            is_input_bounded: is_bounded,
        });
    }

    (candidates, shop_items)
}

/// Fast analytical per-hour profile of one [`ScheduleStepCandidate`] used by the block-packing
/// search to score hundreds of candidate schedules in sub-millisecond time before running full
/// stochastic multi-trial P90 evaluation on the winner & baseline.
#[derive(Debug, Clone)]
struct FastStepProfile {
    produced_per_hr: BTreeMap<String, f64>,
    consumed_ing_per_hr: BTreeMap<String, f64>,
    consumed_deplete_per_hr: BTreeMap<String, f64>,
    xp_per_hr: BTreeMap<String, f64>,
    net_gp_per_hr: f64,
    death_prob_per_hr: f64,
}

fn profile_step_fast(
    catalog: &GameCatalog,
    base_profile: &PlayerProfile,
    step: &ScheduleStepCandidate,
    shop_items: &BTreeSet<String>,
    cache: Option<&MicroBracketCache>,
) -> FastStepProfile {
    let inf_lo = make_infinite_consumables_loadout(&step.loadout);
    let mut fp = FastStepProfile {
        produced_per_hr: BTreeMap::new(),
        consumed_ing_per_hr: BTreeMap::new(),
        consumed_deplete_per_hr: BTreeMap::new(),
        xp_per_hr: BTreeMap::new(),
        net_gp_per_hr: 0.0,
        death_prob_per_hr: 0.0,
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(0xAF4C_0001);
    match &step.target {
        ChainTarget::SkillAction(st) => {
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::DurationHours(1.0),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: 1.5,
                enforce_ingredient_stock: false,
                stop_on_death: false,
                time_weather: Some(base_profile.time_weather.clone()),
                ..SkillSimConfig::default()
            };
            let res = simulate_skill_trial(catalog, base_profile, &inf_lo, st, &cfg, &mut rng);
            let h = res.elapsed_hours.max(1e-6);
            let mut gp = 0.0;
            for (iid, &q) in res
                .items_produced
                .iter()
                .chain(res.byproducts_produced.iter())
            {
                *fp.produced_per_hr.entry(iid.clone()).or_insert(0.0) += q as f64 / h;
                gp += (q as f64 * item_sell_price_gp(catalog, iid)) / h;
            }
            for (cid, &q) in &res.currency_gained {
                if is_gp_currency(cid) {
                    gp += q as f64 / h;
                }
            }
            for (cid, &q) in &res.currency_spent {
                if is_gp_currency(cid) {
                    gp -= q as f64 / h;
                }
            }
            for (iid, &q) in &res.ingredients_consumed {
                if !shop_items.contains(iid) {
                    *fp.consumed_ing_per_hr.entry(iid.clone()).or_insert(0.0) += q as f64 / h;
                }
                gp -= (q as f64 * item_opportunity_value_gp(catalog, iid)) / h;
            }
            let mut cons_all = res.consumables_consumed.clone();
            if res.food_consumed > 0
                && let Some(f) = &step.loadout.food
            {
                cons_all
                    .entry(f.item_id.clone())
                    .or_insert(res.food_consumed);
            }
            for (cid, q) in cons_all {
                if is_step_deplete_item(catalog, &step.loadout, &cid) {
                    *fp.consumed_deplete_per_hr.entry(cid.clone()).or_insert(0.0) += q as f64 / h;
                }
                gp -= (q as f64 * item_opportunity_value_gp(catalog, &cid)) / h;
            }
            for (sid, &xp) in &res.xp_gained {
                fp.xp_per_hr.insert(sid.clone(), xp / h);
            }
            fp.net_gp_per_hr = gp;
            fp.death_prob_per_hr = if res.deaths > 0 { 1.0 } else { 0.0 };
        }
        ChainTarget::Combat(ct) => {
            let cfg = CombatSimConfig {
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: true,
                max_duration_hours: 1.5,
                time_weather: Some(base_profile.time_weather.clone()),
                ..CombatSimConfig::default()
            };
            let res = simulate_combat_trial_with_config(
                catalog,
                base_profile,
                &inf_lo,
                ct,
                CombatStopCondition::DurationHours(1.0),
                cache,
                &cfg,
                &mut rng,
            );
            let h = res.elapsed_hours.max(1e-6);
            let mut gp = 0.0;
            for (iid, &q) in &res.items_looted {
                *fp.produced_per_hr.entry(iid.clone()).or_insert(0.0) += q as f64 / h;
                gp += (q as f64 * item_sell_price_gp(catalog, iid)) / h;
            }
            for (cid, &q) in &res.currency_looted {
                if is_gp_currency(cid) {
                    gp += q as f64 / h;
                }
            }
            let mut cons_all = res.consumables_consumed.clone();
            if res.food_consumed > 0
                && let Some(f) = &step.loadout.food
            {
                *cons_all.entry(f.item_id.clone()).or_insert(0) += res.food_consumed;
            }
            if res.ammo_consumed > 0
                && let Some(a) = &step.loadout.ammo
            {
                *cons_all.entry(a.item_id.clone()).or_insert(0) += res.ammo_consumed;
            }
            for (rid, &q) in &res.runes_consumed {
                *cons_all.entry(rid.clone()).or_insert(0) += q;
            }
            for (cid, q) in cons_all {
                if is_step_deplete_item(catalog, &step.loadout, &cid) {
                    *fp.consumed_deplete_per_hr.entry(cid.clone()).or_insert(0.0) += q as f64 / h;
                }
                gp -= (q as f64 * item_opportunity_value_gp(catalog, &cid)) / h;
            }
            for (sid, &xp) in &res.xp_gained {
                fp.xp_per_hr.insert(sid.clone(), xp / h);
            }
            fp.net_gp_per_hr = gp;
            fp.death_prob_per_hr = res.death_probability;
        }
        _ => {}
    }
    fp
}

#[derive(Debug, Clone)]
struct FastPlanScore {
    idle_waste: f64,
    target_xp_day: f64,
    total_xp_day: f64,
    net_gp_day: f64,
    has_root_active: bool,
    has_bounded_in_longest: bool,
    max_death: f64,
    p90_shortfall_count: usize,
}

#[allow(clippy::too_many_arguments)]
fn fast_evaluate_assignment(
    catalog: &GameCatalog,
    blocks: &[f64],
    offline_cap: Option<f64>,
    candidates: &[ScheduleStepCandidate],
    profiles: &[FastStepProfile],
    init_inv: &BTreeMap<String, f64>,
    assignment: &[usize],
    root_step_idx: usize,
    target_skill_id: Option<&str>,
) -> FastPlanScore {
    let mut inv = init_inv.clone();
    let max_blk = blocks.iter().copied().fold(0.0_f64, f64::max);
    let mut idle_waste = 0.0;
    let mut target_xp_cycle = 0.0;
    let mut total_xp_cycle = 0.0;
    let mut net_gp_cycle = 0.0;
    let mut has_root_active = false;
    let mut has_bounded_in_longest = false;
    let mut max_death = 0.0_f64;
    let mut p90_shortfall_count = 0usize;

    for (&blk_h, &step_idx) in blocks.iter().zip(assignment.iter()) {
        let cap_h = offline_cap.map_or(blk_h, |c| blk_h.min(c));
        let step = &candidates[step_idx];
        let fp = &profiles[step_idx];

        let mut max_run = cap_h;
        if step.is_input_bounded {
            for (iid, &rate) in &fp.consumed_ing_per_hr {
                if rate > 1e-9 {
                    let avail = inv.get(iid).copied().unwrap_or(0.0);
                    let run_h = avail / rate;
                    if run_h < cap_h * 1.05 {
                        p90_shortfall_count += 1;
                    }
                    max_run = max_run.min(run_h);
                }
            }
        }
        for (cid, &rate) in &fp.consumed_deplete_per_hr {
            if rate > 1e-9 {
                let avail = inv.get(cid).copied().unwrap_or(0.0);
                let run_h = avail / rate;
                if run_h < cap_h * 1.08 {
                    p90_shortfall_count += 1;
                }
                if is_halting_deplete_consumable(catalog, &step.target, &step.loadout, cid) {
                    max_run = max_run.min(run_h);
                }
            }
        }
        let active = max_run.clamp(0.0, cap_h);
        if (blk_h - max_blk).abs() <= 1e-6 && step.is_input_bounded {
            has_bounded_in_longest = true;
        }
        if step_idx == root_step_idx && active > 1e-3 {
            has_root_active = true;
        }
        idle_waste += (blk_h - active).max(0.0);
        max_death = max_death.max(fp.death_prob_per_hr);

        // Deduct consumed and credit produced
        for (iid, &rate) in &fp.consumed_ing_per_hr {
            if let Some(v) = inv.get_mut(iid) {
                *v = (*v - rate * active).max(0.0);
            }
        }
        for (cid, &rate) in &fp.consumed_deplete_per_hr {
            if let Some(v) = inv.get_mut(cid) {
                *v = (*v - rate * active).max(0.0);
            }
        }
        for (iid, &rate) in &fp.produced_per_hr {
            *inv.entry(iid.clone()).or_insert(0.0) += rate * active;
        }

        let tot_xp_h: f64 = fp.xp_per_hr.values().sum();
        let tgt_xp_h = target_skill_id
            .and_then(|sid| fp.xp_per_hr.get(sid).copied())
            .unwrap_or(tot_xp_h);
        total_xp_cycle += tot_xp_h * active;
        target_xp_cycle += tgt_xp_h * active;
        net_gp_cycle += fp.net_gp_per_hr * active;
    }

    let cycle: f64 = blocks.iter().sum();
    let day_scale = if cycle > 1e-9 { 24.0 / cycle } else { 1.0 };

    FastPlanScore {
        idle_waste,
        target_xp_day: target_xp_cycle * day_scale,
        total_xp_day: total_xp_cycle * day_scale,
        net_gp_day: net_gp_cycle * day_scale,
        has_root_active,
        has_bounded_in_longest,
        max_death,
        p90_shortfall_count,
    }
}

fn score_fast_plan(s: &FastPlanScore, objective: ObjectiveMetric, multi_step: bool) -> f64 {
    let mut val = 0.0;
    // Strongly favor safe plans
    if s.max_death == 0.0 {
        val += 1e12;
    } else {
        val -= s.max_death * 1e12;
    }
    // In a multi-step chain, strongly prefer schedules that actually execute the root target step
    if multi_step && s.has_root_active {
        val += 1e10;
    }
    // Strongly penalize idle waste & P90 shortfalls
    val -= s.idle_waste * 1e8;
    val -= (s.p90_shortfall_count as f64) * 5e7;
    if !s.has_bounded_in_longest {
        val += 1e7;
    }
    // Break ties by the active objective metric (daily XP / GP)
    val += match objective {
        ObjectiveMetric::TrueNetGpPerHr => s.net_gp_day + s.total_xp_day * 0.01,
        ObjectiveMetric::EffectiveTargetXpPerHr => s.target_xp_day + s.net_gp_day * 0.01,
        ObjectiveMetric::TotalXpPerHr => s.total_xp_day + s.net_gp_day * 0.01,
        ObjectiveMetric::FastestTime | ObjectiveMetric::BestAfkSchedule => {
            s.net_gp_day + s.total_xp_day + s.target_xp_day
        }
    };
    val
}

/// Auto-balances a supply-chain [`ChainRequest`] across an [`AfkSchedule`] (e.g., `24h` or
/// `[6h, 6h, 12h]`), placing long/self-sufficient steps into long blocks and input-bounded crafting
/// steps into shorter blocks after upstream replenishment, while aligning non-automated
/// Farming/Ranching harvests to check-in boundaries.
pub(crate) fn optimize_afk_schedule_for_chain(
    catalog: &GameCatalog,
    req: &ChainRequest,
    schedule: &AfkSchedule,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<AfkScheduleReport, SimError> {
    let blocks = schedule_blocks(schedule)?;
    let cycle_hours: f64 = blocks.iter().sum();
    let offline_cap = effective_offline_cap_hours(schedule, &req.profile);
    let max_block = blocks.iter().copied().fold(0.0_f64, f64::max);

    let mut sched_req = req.clone();
    sched_req.afk_schedule = Some(schedule.clone());
    let plan = resolve_dag_plan(catalog, &sched_req, cache).map_err(SimError::InvalidTarget)?;

    // Evaluate check-in-aligned passive wall hours for any Farming/Ranching nodes in the chain
    let mut passive_demands = Vec::new();
    for node in &plan.nodes {
        if let Some(pt) = source_kind_to_passive_target(&node.source_kind, Some(&node.item_id)) {
            let mut d = PassiveDemand {
                demand_id: node.node_path_key.clone(),
                target: pt,
                target_quantity: 10,
                ..PassiveDemand::farming("", 10)
            };
            if let Some(ov) = &node.override_cfg {
                d.slot_override = ov.passive_slots;
                d.compost_override = ov.compost_override.clone();
                d.water_override = ov.water_override;
                d.automated_override = ov.automated_override;
            }
            d.loadout_override = Some(node.loadout.clone());
            passive_demands.push(d);
        }
    }
    let passive_wall_hours_aligned = if !passive_demands.is_empty() {
        let pplan = partition_passive_slots(
            catalog,
            &req.profile,
            &passive_demands,
            schedule,
            req.effective_displace_global_buffs(),
        );
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(req.seed ^ 0xFA12_9901);
        simulate_passive_trial(catalog, &req.profile, &pplan, &mut rng).passive_wall_hours
    } else {
        0.0
    };

    let (candidates, shop_items) = extract_schedule_candidates(catalog, &plan, max_block);
    if candidates.is_empty() {
        // Purely passive / shop / bank chain
        return Ok(AfkScheduleReport {
            schedule: schedule.clone(),
            offline_cap_hours: offline_cap,
            cycle_hours,
            passive_wall_hours_aligned,
            ..AfkScheduleReport::default()
        });
    }

    let root_step_idx = candidates.len() - 1;
    let fast_profiles: Vec<FastStepProfile> = candidates
        .iter()
        .map(|c| profile_step_fast(catalog, &plan.active_working_profile, c, &shop_items, cache))
        .collect();

    let mut init_inv: BTreeMap<String, f64> = BTreeMap::new();
    for (k, &v) in &plan.active_working_profile.owned_pool.bank_quantities {
        init_inv.insert(k.clone(), v as f64);
    }
    for (k, &v) in &plan.active_working_profile.owned_pool.consumable_quantities {
        init_inv.insert(k.clone(), v as f64);
    }

    // Naive unbalanced baseline: starts with the root target immediately and places it into the
    // longest block too (without packing unlimited upstream gathering into the longest block).
    let naive_indices: Vec<usize> = if candidates.len() == 1 {
        vec![0; blocks.len()]
    } else {
        let longest_idx = blocks
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map_or(blocks.len() - 1, |(i, _)| i);
        let mut v = vec![0usize; blocks.len()];
        for (i, slot) in v.iter_mut().enumerate() {
            if i == longest_idx || i == 0 {
                *slot = root_step_idx;
            } else {
                *slot = (i - 1) % (candidates.len() - 1);
            }
        }
        v
    };

    // Search for the optimal block assignment!
    let multi_step = candidates.len() >= 2;
    let mut best_indices = naive_indices.clone();
    let mut best_score = f64::NEG_INFINITY;

    let m = candidates.len();
    let k = blocks.len();
    let total_combos = m.saturating_pow(k as u32);

    if total_combos <= 1_024 {
        // Exact exhaustive enumeration over all `m^k` assignments (sub-millisecond via FastStepProfile!)
        let mut cur = vec![0usize; k];
        for combo in 0..total_combos {
            if combo % 64 == 0 && token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let mut rem = combo;
            for slot in cur.iter_mut().take(k) {
                *slot = rem % m;
                rem /= m;
            }
            let eval = fast_evaluate_assignment(
                catalog,
                &blocks,
                offline_cap,
                &candidates,
                &fast_profiles,
                &init_inv,
                &cur,
                root_step_idx,
                plan.target_skill_id.as_deref(),
            );
            let sc = score_fast_plan(&eval, req.objective, multi_step);
            if sc > best_score {
                best_score = sc;
                best_indices = cur.clone();
            }
        }
    } else {
        // Heuristic greedy seed (unbounded -> longest blocks, bounded -> shorter blocks after upstream) + 2-opt local search
        let unbounded_idx = candidates
            .iter()
            .position(|c| !c.is_input_bounded)
            .unwrap_or(0);
        let mut cur = vec![unbounded_idx; k];
        // Place root step in the shortest block after index 0 (or shortest block overall)
        let shortest_after_zero = blocks
            .iter()
            .enumerate()
            .skip(usize::from(k > 1))
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map_or(0, |(i, _)| i);
        cur[shortest_after_zero] = root_step_idx;
        best_indices = cur.clone();
        best_score = score_fast_plan(
            &fast_evaluate_assignment(
                catalog,
                &blocks,
                offline_cap,
                &candidates,
                &fast_profiles,
                &init_inv,
                &cur,
                root_step_idx,
                plan.target_skill_id.as_deref(),
            ),
            req.objective,
            multi_step,
        );

        for _pass in 0..3 {
            let mut improved = false;
            for pos in 0..k {
                for cand_i in 0..m {
                    if cur[pos] == cand_i {
                        continue;
                    }
                    let old = cur[pos];
                    cur[pos] = cand_i;
                    let sc = score_fast_plan(
                        &fast_evaluate_assignment(
                            catalog,
                            &blocks,
                            offline_cap,
                            &candidates,
                            &fast_profiles,
                            &init_inv,
                            &cur,
                            root_step_idx,
                            plan.target_skill_id.as_deref(),
                        ),
                        req.objective,
                        multi_step,
                    );
                    if sc > best_score + 1e-6 {
                        best_score = sc;
                        best_indices = cur.clone();
                        improved = true;
                    } else {
                        cur[pos] = old;
                    }
                }
            }
            if !improved {
                break;
            }
        }
    }

    // Run full stochastic P90 evaluation on BOTH the winning auto-balanced schedule and the naive baseline
    let trials = req.stage1_trials.clamp(8, 24);

    let eval_plan_with_shop =
        |indices: &[usize], seed_offset: u64| -> Result<AfkScheduleEvaluation, SimError> {
            let mut inv: BTreeMap<String, u64> = plan
                .active_working_profile
                .owned_pool
                .bank_quantities
                .clone();
            for (k, &v) in &plan.active_working_profile.owned_pool.consumable_quantities {
                inv.insert(k.clone(), v);
            }

            let mut block_reports = Vec::with_capacity(blocks.len());
            let mut all_warnings = Vec::new();
            let mut total_active = 0.0;
            let mut total_idle = 0.0;
            let mut total_net_gp = 0.0;
            let mut xp_by_skill_cycle: BTreeMap<String, f64> = BTreeMap::new();
            let mut max_death_prob = 0.0_f64;

            for (b_idx, (&blk_h, &step_idx)) in blocks.iter().zip(indices.iter()).enumerate() {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let effective_cap = offline_cap.map_or(blk_h, |c| blk_h.min(c));
                let offline_cap_waste = (blk_h - effective_cap).max(0.0);
                let (blk, prod_delta, cons_delta) = simulate_single_block(
                    catalog,
                    &plan.active_working_profile,
                    &inv,
                    b_idx,
                    blk_h,
                    effective_cap,
                    offline_cap_waste,
                    &candidates[step_idx],
                    &shop_items,
                    trials,
                    req.seed
                        .wrapping_add(seed_offset)
                        .wrapping_add((b_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                    cache,
                );
                for (item_id, consumed_qty) in cons_delta {
                    if let Some(cur) = inv.get_mut(&item_id) {
                        *cur = cur.saturating_sub(consumed_qty);
                        if *cur == 0 {
                            inv.remove(&item_id);
                        }
                    }
                }
                for (item_id, prod_qty) in prod_delta {
                    if prod_qty > 0 {
                        *inv.entry(item_id).or_insert(0) += prod_qty;
                    }
                }
                total_active += blk.active_hours_used;
                total_idle += blk.idle_waste_hours;
                total_net_gp += blk.net_gp;
                max_death_prob = max_death_prob.max(blk.death_probability);
                for (sid, &xp) in &blk.xp_by_skill {
                    *xp_by_skill_cycle.entry(sid.clone()).or_insert(0.0) += xp;
                }
                all_warnings.extend(blk.warnings.iter().cloned());
                block_reports.push(blk);
            }

            let day_scale = if cycle_hours > 1e-9 {
                24.0 / cycle_hours
            } else {
                1.0
            };
            let total_xp_cycle: f64 = xp_by_skill_cycle.values().sum();
            let target_xp_cycle = plan
                .target_skill_id
                .as_deref()
                .and_then(|sid| xp_by_skill_cycle.get(sid).copied())
                .unwrap_or(total_xp_cycle);

            Ok(AfkScheduleEvaluation {
                blocks: block_reports,
                cycle_hours,
                total_active_hours: total_active,
                total_idle_waste_hours: total_idle,
                idle_waste_fraction: if cycle_hours > 1e-9 {
                    (total_idle / cycle_hours).clamp(0.0, 1.0)
                } else {
                    0.0
                },
                true_target_xp_per_day: target_xp_cycle * day_scale,
                true_total_xp_per_day: total_xp_cycle * day_scale,
                true_net_gp_per_day: total_net_gp * day_scale,
                xp_by_skill_per_day: xp_by_skill_cycle
                    .into_iter()
                    .map(|(k, v)| (k, v * day_scale))
                    .collect(),
                passive_wall_hours_aligned,
                p90_shortfall_warnings: all_warnings,
                max_death_probability: max_death_prob,
            })
        };

    let best_eval = eval_plan_with_shop(&best_indices, 0)?;
    let baseline_eval = eval_plan_with_shop(&naive_indices, 0)?;

    let idle_waste_saved_hours =
        (baseline_eval.total_idle_waste_hours - best_eval.total_idle_waste_hours).max(0.0);
    let xp_per_day_gain = best_eval.true_total_xp_per_day - baseline_eval.true_total_xp_per_day;
    let net_gp_per_day_gain = best_eval.true_net_gp_per_day - baseline_eval.true_net_gp_per_day;

    Ok(AfkScheduleReport {
        schedule: schedule.clone(),
        offline_cap_hours: offline_cap,
        cycle_hours: best_eval.cycle_hours,
        blocks: best_eval.blocks,
        total_active_hours: best_eval.total_active_hours,
        total_idle_waste_hours: best_eval.total_idle_waste_hours,
        idle_waste_fraction: best_eval.idle_waste_fraction,
        true_xp_per_day: best_eval.true_target_xp_per_day,
        true_total_xp_per_day: best_eval.true_total_xp_per_day,
        true_net_gp_per_day: best_eval.true_net_gp_per_day,
        xp_by_skill_per_day: best_eval.xp_by_skill_per_day,
        passive_wall_hours_aligned,
        p90_shortfall_warnings: best_eval.p90_shortfall_warnings,
        max_death_probability: best_eval.max_death_probability,
        baseline_evaluation: Some(baseline_eval),
        idle_waste_saved_hours,
        xp_per_day_gain,
        net_gp_per_day_gain,
    })
}
