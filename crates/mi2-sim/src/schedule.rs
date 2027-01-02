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
    CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, ResolvedDagPlan,
    compute_distribution_summary, is_gp_currency, item_drop_value_gp, item_opportunity_value_gp,
    resolve_dag_plan_with_probes, source_direct_costs, source_kind_to_combat_target,
    source_kind_to_passive_target, source_kind_to_skill_target,
};
use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, MicroBracketCache,
    simulate_combat_trial_with_config,
};
use crate::passive::{
    PassiveDemand, PassiveScheduleTimeline, partition_supply_slots, simulate_passive_trial_until,
};
use crate::runner::{SimError, SimJobToken, SimRunner};
use crate::skills::{
    ProgressionMode, SkillSimConfig, SkillTrials, StopCondition, StopReason, simulate_skill_trial,
};

pub(crate) mod fight;
mod production;
mod scoring;
mod shop;
mod stock;
use production::ProductionRun;
pub(crate) use scoring::{AFK_STALL_FRACTION, afk_utility};
use shop::Offers;
pub use shop::ShopOrder;
pub use stock::BlockSupplyPlan;
use stock::{BalanceChange, CycleState, DemandRows, Ledgers};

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
    /// When true the execution model supplies this slot externally.
    #[serde(default)]
    pub assumed_supply: bool,
    /// Average quantity paid over a full block, including zero-consumption trials.
    #[serde(default)]
    pub mean_consumed: f64,
    /// Average starting requirement, including preserved inputs.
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
    /// Average number of finished actions, kills or dungeon clears.
    #[serde(default)]
    pub completed_actions: f64,
    /// A lethal hit is possible even when no sampled trial died.
    #[serde(default)]
    pub lethal_hit: bool,
    pub idle_waste_hours: f64,
    pub offline_cap_waste_hours: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stall_reason: Option<String>,
    pub items_produced: BTreeMap<String, f64>,
    pub xp_by_skill: BTreeMap<String, f64>,
    pub net_gp: f64,
    pub death_probability: f64,
    pub stock_requirements: Vec<BlockStockRequirement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplies: Option<BlockSupplyPlan>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shop_orders: Vec<ShopOrder>,
    pub max_death_probability: f64,
}

const PRAYER_POINTS_CURRENCY: &str = "MelvorBase:PrayerPoints";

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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shop_orders: Vec<ShopOrder>,
    pub max_death_probability: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_evaluation: Option<AfkScheduleEvaluation>,
    pub idle_waste_saved_hours: f64,
    pub xp_per_day_gain: f64,
    #[serde(default)]
    pub total_xp_per_day_gain: f64,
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
        AfkSchedule::Continuous => return None,
        AfkSchedule::Repeating(_) => None,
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
    if let Some(item) = catalog.items.get(item_id) {
        return item.display_name.clone();
    }
    if let Some(curr) = catalog.currencies.get(item_id) {
        return curr.display_name.clone();
    }
    item_id.to_string()
}

fn resolve_target_skill_xp(
    catalog: &GameCatalog,
    xp_map: &BTreeMap<String, f64>,
    target_skill_id: Option<&str>,
    total_xp: f64,
) -> f64 {
    match target_skill_id {
        Some("MelvorBase:Combat") => xp_map
            .iter()
            .filter(|(k, _)| catalog.skills.get(*k).is_some_and(|s| s.is_combat))
            .map(|(_, &v)| v)
            .sum(),
        Some(sid) => xp_map.get(sid).copied().unwrap_or(0.0),
        None => total_xp,
    }
}

fn resolved_ammo_item_id(catalog: &GameCatalog, loadout: &SkillLoadout) -> Option<String> {
    crate::combat::resolved_loadout_ammo_id(catalog, loadout)
}

fn is_ammo_deplete(catalog: &GameCatalog, loadout: &SkillLoadout, ammo_id: &str) -> bool {
    crate::combat::resolved_loadout_ammo_depletes(catalog, loadout, ammo_id)
}

fn seed_inventory_from_loadout_overrides(
    inv: &mut BTreeMap<String, u64>,
    steps: &[ScheduleStepCandidate],
) {
    for step in steps {
        apply_loadout_inventory_overrides(inv, &step.loadout);
    }
}

fn apply_loadout_inventory_overrides(inv: &mut BTreeMap<String, u64>, loadout: &SkillLoadout) {
    for slot in [
        &loadout.food,
        &loadout.potion,
        &loadout.bait,
        &loadout.trap,
        &loadout.ammo,
    ]
    .into_iter()
    .flatten()
    .chain(loadout.extra_consumables.values())
    {
        if slot.enabled
            && slot.depletion_mode == DepletionMode::Deplete
            && let Some(qty) = slot.quantity_override
        {
            if qty == 0 {
                inv.remove(&slot.item_id);
            } else {
                inv.insert(slot.item_id.clone(), qty);
            }
        }
    }
}

fn clear_loadout_quantity_overrides(loadout: &mut SkillLoadout) {
    for slot in [
        &mut loadout.food,
        &mut loadout.potion,
        &mut loadout.bait,
        &mut loadout.trap,
        &mut loadout.ammo,
    ]
    .into_iter()
    .flatten()
    {
        slot.quantity_override = None;
    }
    for cfg in loadout.extra_consumables.values_mut() {
        cfg.quantity_override = None;
    }
}

pub(super) fn normalize_self_sustain_to_deplete(loadout: &mut SkillLoadout) {
    for slot in [
        &mut loadout.food,
        &mut loadout.potion,
        &mut loadout.bait,
        &mut loadout.trap,
        &mut loadout.ammo,
    ]
    .into_iter()
    .flatten()
    .chain(loadout.extra_consumables.values_mut())
    {
        if slot.depletion_mode == DepletionMode::SelfSustain {
            slot.depletion_mode = DepletionMode::Deplete;
        }
    }
    if loadout.rune_depletion_mode == DepletionMode::SelfSustain {
        loadout.rune_depletion_mode = DepletionMode::Deplete;
    }
    if loadout.prayer_depletion_mode == DepletionMode::SelfSustain {
        loadout.prayer_depletion_mode = DepletionMode::Deplete;
    }
}

fn normalize_profile_self_sustain_to_deplete(profile: &mut PlayerProfile) {
    for lo in profile.skill_loadouts.values_mut() {
        normalize_self_sustain_to_deplete(lo);
    }
    for lo in profile.slayer_preferences.enemy_loadouts.values_mut() {
        normalize_self_sustain_to_deplete(lo);
    }
}

pub(crate) fn make_infinite_consumables_loadout(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
) -> SkillLoadout {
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
    if let Some(ammo_id) = resolved_ammo_item_id(catalog, &lo)
        && lo.ammo.as_ref().map(|a| a.item_id.as_str()) != Some(ammo_id.as_str())
    {
        lo.ammo = Some(ConsumableSlotConfig::new(ammo_id, DepletionMode::Infinite));
    }
    let already_tracked = |lo: &SkillLoadout, slot_id: &str, item_id: &str| -> bool {
        lo.potion.as_ref().is_some_and(|p| p.item_id == item_id)
            || lo.ammo.as_ref().is_some_and(|a| a.item_id == item_id)
            || lo.food.as_ref().is_some_and(|f| f.item_id == item_id)
            || lo.bait.as_ref().is_some_and(|b| b.item_id == item_id)
            || lo.trap.as_ref().is_some_and(|t| t.item_id == item_id)
            || lo.extra_consumables.contains_key(slot_id)
            || lo.extra_consumables.values().any(|c| c.item_id == item_id)
    };
    let toolbelt_entries: Vec<(String, String)> = lo
        .toolbelt
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (slot_id, item_id) in toolbelt_entries {
        if already_tracked(&lo, &slot_id, &item_id) {
            continue;
        }
        if catalog
            .items
            .get(&item_id)
            .and_then(|it| it.capabilities.toolbelt.as_ref())
            .is_some_and(|tb| !tb.consumes_on.is_empty())
        {
            lo.extra_consumables.insert(
                slot_id,
                ConsumableSlotConfig::new(item_id, DepletionMode::Infinite),
            );
        }
    }
    let equip_entries: Vec<(String, String)> = lo
        .equipment
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (slot_id, item_id) in equip_entries {
        if already_tracked(&lo, &slot_id, &item_id) {
            continue;
        }
        if catalog
            .items
            .get(&item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_some_and(|eq| !eq.consumes_on.is_empty())
        {
            lo.extra_consumables.insert(
                slot_id,
                ConsumableSlotConfig::new(item_id, DepletionMode::Infinite),
            );
        }
    }
    lo.rune_depletion_mode = DepletionMode::Infinite;
    lo.prayer_depletion_mode = DepletionMode::Infinite;
    lo
}

fn consumable_kind_label(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    item_id: &str,
    known_rune: bool,
    ignore_unlock_requirements: bool,
    is_combat: bool,
) -> &'static str {
    if item_id == PRAYER_POINTS_CURRENCY {
        return "Prayer";
    }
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
    if is_combat && resolved_ammo_item_id(catalog, loadout).as_deref() == Some(item_id) {
        return "Ammo";
    }
    if loadout.bait.as_ref().is_some_and(|c| c.item_id == item_id) {
        return "Bait";
    }
    if loadout.trap.as_ref().is_some_and(|c| c.item_id == item_id) {
        return "Trap";
    }
    let is_rune = known_rune
        || (is_combat
            && (crate::combat::resolved_loadout_spell_id(
                catalog,
                profile,
                loadout,
                ignore_unlock_requirements,
            )
            .as_deref()
            .and_then(|sid| catalog.magic_spells.get(sid))
            .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == item_id))
                || loadout
                    .magic_imbuement
                    .as_deref()
                    .and_then(|iid| catalog.imbuements.get(iid))
                    .is_some_and(|im| im.rune_costs.iter().any(|rc| rc.item_id == item_id))));
    if is_rune {
        return "Rune";
    }
    if let Some(it) = catalog.items.get(item_id) {
        if it.capabilities.food.is_some() {
            return "Food";
        }
        if it
            .capabilities
            .equipment
            .as_ref()
            .is_some_and(|eq| eq.ammo_type.is_some())
        {
            return "Ammo";
        }
    }
    "Consumable"
}

fn is_step_deplete_item(catalog: &GameCatalog, loadout: &SkillLoadout, item_id: &str) -> bool {
    is_step_deplete_item_with_unlocks(catalog, None, loadout, item_id, true)
}

fn is_step_deplete_item_for_profile(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    item_id: &str,
) -> bool {
    is_step_deplete_item_with_unlocks(catalog, profile, loadout, item_id, profile.is_none())
}

fn is_step_deplete_item_with_unlocks(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    item_id: &str,
    ignore_unlock_requirements: bool,
) -> bool {
    if item_id == PRAYER_POINTS_CURRENCY {
        return loadout.prayer_depletion_mode == DepletionMode::Deplete
            && !loadout.prayers.is_empty();
    }
    if resolved_ammo_item_id(catalog, loadout).as_deref() == Some(item_id)
        && is_ammo_deplete(catalog, loadout, item_id)
    {
        return true;
    }
    crate::chain::is_deplete_consumable_on_loadout_with_unlocks(
        catalog,
        profile,
        loadout,
        item_id,
        ignore_unlock_requirements,
    )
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
    profile: Option<&PlayerProfile>,
    target: &ChainTarget,
    loadout: &SkillLoadout,
    item_id: &str,
    ignore_unlock_requirements: bool,
) -> bool {
    let mut norm = loadout.clone();
    normalize_self_sustain_to_deplete(&mut norm);
    let loadout = &norm;
    if target_can_take_damage(target)
        && loadout.food.as_ref().is_some_and(|c| {
            c.enabled && c.item_id == item_id && c.depletion_mode == DepletionMode::Deplete
        })
    {
        return true;
    }
    if matches!(target, ChainTarget::Combat(_))
        && resolved_ammo_item_id(catalog, loadout).as_deref() == Some(item_id)
        && is_ammo_deplete(catalog, loadout, item_id)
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
    if matches!(target, ChainTarget::Combat(_))
        && loadout.rune_depletion_mode == DepletionMode::Deplete
        && crate::combat::resolved_loadout_spell_id(
            catalog,
            profile,
            loadout,
            ignore_unlock_requirements,
        )
        .as_deref()
        .and_then(|sid| catalog.magic_spells.get(sid))
        .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == item_id))
    {
        return true;
    }
    false
}

/// Returns `true` if any active `DepletionMode::Deplete` consumable on `loadout` (including
/// optional buff consumables like potions/bait/prayers that let the activity continue unbuffed
/// after exhausting) ran out or started empty during Pass A, meaning Pass B MUST run to compute
/// the true full-block P90 requirement and shortfall warning.
#[allow(clippy::too_many_arguments)]
fn any_deplete_consumable_exhausted(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    target: &ChainTarget,
    loadout: &SkillLoadout,
    inv: &BTreeMap<String, u64>,
    prayer_points: u64,
    consumed_all: &BTreeMap<String, u64>,
    ignore_unlock_requirements: bool,
    prayer_points_consumed: u64,
    food_exhausted: bool,
) -> bool {
    if food_exhausted {
        return true;
    }
    if matches!(target, ChainTarget::Combat(_))
        && loadout.prayer_depletion_mode == DepletionMode::Deplete
        && !loadout.prayers.is_empty()
        && (prayer_points == 0 || prayer_points_consumed >= prayer_points)
    {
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
    if matches!(target, ChainTarget::Combat(_))
        && let Some(ammo_id) = resolved_ammo_item_id(catalog, loadout)
        && is_ammo_deplete(catalog, loadout, &ammo_id)
    {
        let start_stock = inv.get(&ammo_id).copied().unwrap_or(0);
        let used = consumed_all.get(&ammo_id).copied().unwrap_or(0);
        if start_stock == 0 || (used > 0 && used >= start_stock) {
            return true;
        }
    }
    for cfg in loadout.extra_consumables.values() {
        if check_slot(cfg, false) {
            return true;
        }
    }
    if matches!(target, ChainTarget::Combat(_))
        && loadout.rune_depletion_mode == DepletionMode::Deplete
    {
        if let Some(sp) = crate::combat::resolved_loadout_spell_id(
            catalog,
            profile,
            loadout,
            ignore_unlock_requirements,
        )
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
        if is_step_deplete_item_with_unlocks(
            catalog,
            profile,
            loadout,
            item_id,
            ignore_unlock_requirements,
        ) {
            let start_stock = inv.get(item_id).copied().unwrap_or(0);
            let used = consumed_all.get(item_id).copied().unwrap_or(0);
            if start_stock == 0 || used >= start_stock {
                return true;
            }
        }
    }
    for (cid, &used) in consumed_all {
        if used > 0
            && is_step_deplete_item_with_unlocks(
                catalog,
                profile,
                loadout,
                cid,
                ignore_unlock_requirements,
            )
        {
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

    let mut effective_profile = profile.clone();
    effective_profile.afk_schedule = schedule.clone();
    let mut state = Ledgers::new(
        CycleState::new(catalog, &effective_profile, assignments, false),
        trials,
    );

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

        let blk = simulate_single_block(
            catalog,
            &mut state,
            block_idx,
            block_h,
            effective_cap,
            offline_cap_waste,
            step,
            &Offers::default(),
            None,
            false,
            block_idx + 1 < assignments.len(),
            seed.wrapping_add((block_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            cache,
            token,
        )?;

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
    let target_xp_cycle =
        resolve_target_skill_xp(catalog, &xp_by_skill_cycle, target_skill_id, total_xp_cycle);

    let xp_by_skill_per_day = xp_by_skill_cycle
        .into_iter()
        .map(|(k, v)| (k, v * day_scale))
        .collect();

    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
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
        shop_orders: state.orders(),
        max_death_probability: max_death_prob,
    })
}

/// Reserve each full tested order before the cycle, independently of actual
/// play. Never count future drops or unused safety margins as funding.
pub(crate) struct Preparation {
    pub bank: PlayerProfile,
    pub incomplete: bool,
}

/// Measure actual work on finite balances, then advance only this cycle's ledger.
fn strip_lost_equipment<'a>(
    loadout: &'a SkillLoadout,
    lost: &BTreeSet<String>,
) -> std::borrow::Cow<'a, SkillLoadout> {
    if lost.is_empty()
        || !loadout
            .equipment
            .values()
            .any(|item_id| lost.contains(item_id))
    {
        return std::borrow::Cow::Borrowed(loadout);
    }
    let mut out = loadout.clone();
    out.equipment.retain(|_, item_id| !lost.contains(item_id));
    std::borrow::Cow::Owned(out)
}

fn strip_lost_equipment_from_profile<'a>(
    profile: &'a PlayerProfile,
    lost: &BTreeSet<String>,
) -> std::borrow::Cow<'a, PlayerProfile> {
    if lost.is_empty() {
        return std::borrow::Cow::Borrowed(profile);
    }
    let mut out = profile.clone();
    for lo in out
        .skill_loadouts
        .values_mut()
        .chain(out.slayer_preferences.enemy_loadouts.values_mut())
    {
        lo.equipment.retain(|_, item_id| !lost.contains(item_id));
    }
    std::borrow::Cow::Owned(out)
}

#[allow(clippy::too_many_arguments)]
fn simulate_single_block(
    catalog: &GameCatalog,
    ledgers: &mut Ledgers,
    block_index: usize,
    block_hours: f64,
    effective_cap: f64,
    offline_cap_waste: f64,
    step: &ScheduleStepCandidate,
    offers: &Offers<'_>,
    validate: Option<(&SimRunner, &mut Preparation)>,
    preview_locked: bool,
    carry_forward: bool,
    seed: u64,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<SessionBlockAssignment, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
    // Clear explicit `quantity_override` on block loadouts (seeded into `inv` at block 0) so
    // finite consumables carry over cleanly across multi-block schedules instead of resetting!
    let mut block_loadout = step.loadout.clone();
    clear_loadout_quantity_overrides(&mut block_loadout);

    let trial_count = ledgers.lane.len();
    let n = trial_count as f64;
    let mut active_sum = 0.0;
    let mut net_gp_sum = 0.0;
    let mut deaths = 0usize;
    let mut lethal_hit = false;
    let mut inherent_lethal_hit = false;
    let mut food_depleted_lethal_hit = false;
    let mut food_depleted_after_use = false;
    let mut completed = 0.;
    let mut prod_sums: BTreeMap<String, f64> = BTreeMap::new();
    let mut changes = vec![BalanceChange::default(); trial_count];
    let mut xp_sums: BTreeMap<String, f64> = BTreeMap::new();
    let mut stall_reason_counts: BTreeMap<String, usize> = BTreeMap::new();

    let mut demand = DemandRows::default();

    let inf_loadout = make_infinite_consumables_loadout(catalog, &block_loadout);
    for state in &mut ledgers.states {
        state.sync_balances();
    }
    let state = &ledgers.states[0];
    // A full forecast can be expensive. Only run it on schedules opened
    // by the player, never inside the assignment search or a Rankings sweep.
    let mut supplies = if let Some((runner, prep)) = validate {
        // Access gates depend on the configured modes. Only the independent
        // demand probe may promote the consumables it needs.
        let check_loadout = strip_lost_equipment(&block_loadout, &state.lost_equipment);
        let check_profile =
            strip_lost_equipment_from_profile(&state.profile, &state.lost_equipment);
        crate::planner::check_block(
            runner,
            check_profile.as_ref(),
            prep,
            step,
            check_loadout.as_ref(),
            effective_cap,
            seed ^ 0xB1CE_6A7E,
            token,
        )?
    } else {
        None
    };
    // After `check_block` preserves `SelfSustain` full-window checks, replay finite debits,
    // shop auto-buys, and P90 shortfall tracking identically to `Deplete`.
    normalize_self_sustain_to_deplete(&mut block_loadout);
    if offers.supplies(&step.node_path_key) {
        // A funded, checked order takes precedence over one independent
        // projection. Failed full orders fall back to an affordable prefix.
        let checked = supplies.as_ref().filter(|s| s.meets_target);
        match &step.target {
            ChainTarget::SkillAction(target) => {
                let cfg = SkillSimConfig {
                    stop_condition: StopCondition::DurationHours(effective_cap),
                    progression_mode: ProgressionMode::FrozenSnapshot,
                    max_duration_hours: effective_cap + 0.5,
                    enforce_ingredient_stock: false,
                    ignore_unlock_requirements: preview_locked,
                    time_weather: Some(state.profile.time_weather.clone()),
                    cancel_token: Some(token.clone()),
                    ..Default::default()
                };
                for state in &mut ledgers.states {
                    if checked.is_some_and(|stock| {
                        offers.try_buy_exact(catalog, state, &stock.recommended)
                    }) {
                        state.sync_balances();
                        continue;
                    }
                    let state_lost = state.lost_equipment.clone();
                    let state_block_lo = strip_lost_equipment(&block_loadout, &state_lost);
                    let state_inf_lo = strip_lost_equipment(&inf_loadout, &state_lost);
                    offers.buy_for_actions(catalog, state, |profile, limit| {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        let mut settings = cfg.clone();
                        if let Some(actions) = limit {
                            settings.stop_condition = StopCondition::Actions(actions);
                        }
                        let eff_profile = strip_lost_equipment_from_profile(profile, &state_lost);
                        let probe = simulate_skill_trial(
                            catalog,
                            eff_profile.as_ref(),
                            state_inf_lo.as_ref(),
                            target,
                            &settings,
                            &mut Xoshiro256PlusPlus::seed_from_u64(seed ^ 0xB01D_5A1E),
                        );
                        if probe.stop_reason == StopReason::Cancelled {
                            return Err(SimError::Cancelled);
                        }
                        let mut inputs = crate::stock::skill_costs(&probe);
                        for (id, qty) in
                            crate::stock::skill_consumables(&probe, state_block_lo.as_ref())
                        {
                            if is_step_deplete_item_with_unlocks(
                                catalog,
                                Some(eff_profile.as_ref()),
                                state_block_lo.as_ref(),
                                &id,
                                preview_locked,
                            ) && offers.provides(&id)
                            {
                                *inputs.entry(id).or_default() += qty;
                            }
                        }
                        Ok((probe.actions_completed, inputs))
                    })?;
                    state.sync_balances();
                }
            }
            ChainTarget::Combat(ct) => {
                let cfg = CombatSimConfig {
                    cancel_token: Some(token.clone()),
                    progression_mode: ProgressionMode::FrozenSnapshot,
                    stop_on_death: false,
                    max_duration_hours: effective_cap + 0.5,
                    time_weather: Some(state.profile.time_weather.clone()),
                    ignore_unlock_requirements: preview_locked,
                    collect_stat_provenance: false,
                    ..CombatSimConfig::default()
                };
                for state in &mut ledgers.states {
                    if checked.is_some_and(|stock| {
                        offers.try_buy_exact(catalog, state, &stock.recommended)
                    }) {
                        state.sync_balances();
                        continue;
                    }
                    let state_lost = state.lost_equipment.clone();
                    let state_block_lo = strip_lost_equipment(&block_loadout, &state_lost);
                    let state_inf_lo = strip_lost_equipment(&inf_loadout, &state_lost);
                    offers.buy_for_actions(catalog, state, |profile, limit| {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        let mut probe_rng = Xoshiro256PlusPlus::seed_from_u64(seed ^ 0xB01D_5A1E);
                        let stripped_prof = strip_lost_equipment_from_profile(profile, &state_lost);
                        let (done, need) = if let Some(actions) = limit {
                            let stop = match ct {
                                CombatTarget::Dungeon(_) => {
                                    CombatStopCondition::DungeonClears(actions)
                                }
                                _ => CombatStopCondition::Kills(actions),
                            };
                            let mut probe_prof = stripped_prof.as_ref().clone();
                            if matches!(ct, CombatTarget::SlayerMaster(_)) {
                                for kit in probe_prof.slayer_preferences.enemy_loadouts.values_mut()
                                {
                                    *kit = make_infinite_consumables_loadout(catalog, kit);
                                }
                            }
                            let res = crate::combat::simulate_combat_trial_with_config(
                                catalog,
                                &probe_prof,
                                state_inf_lo.as_ref(),
                                ct,
                                stop,
                                cache,
                                &cfg,
                                &mut probe_rng,
                            )
                            .into_inventory();
                            if res.stop_reason == CombatStopReason::Cancelled {
                                return Err(SimError::Cancelled);
                            }
                            let mut need = if !res.food_consumed_by_item.is_empty() {
                                res.food_consumed_by_item.clone()
                            } else if res.food_consumed > 0
                                && let Some(f) = &state_inf_lo.food
                            {
                                ScheduleStock::from([(f.item_id.clone(), res.food_consumed)])
                            } else {
                                ScheduleStock::new()
                            };
                            if !res.ammo_consumed_by_item.is_empty() {
                                crate::stock::add(&mut need, &res.ammo_consumed_by_item);
                            } else if res.ammo_consumed > 0
                                && let Some(ammo) =
                                    resolved_ammo_item_id(catalog, state_inf_lo.as_ref())
                            {
                                *need.entry(ammo).or_default() += res.ammo_consumed;
                            }
                            crate::stock::add(&mut need, &res.runes_consumed);
                            crate::stock::add(&mut need, &res.consumables_consumed);
                            if res.prayer_points_consumed > 0 {
                                *need.entry(PRAYER_POINTS_CURRENCY.into()).or_default() +=
                                    res.prayer_points_consumed;
                            }
                            for (id, &peak) in &res.required_items {
                                let e = need.entry(id.clone()).or_default();
                                *e = (*e).max(peak);
                            }
                            if !res.food_required_by_item.is_empty() {
                                for (id, &peak) in &res.food_required_by_item {
                                    let e = need.entry(id.clone()).or_default();
                                    *e = (*e).max(peak);
                                }
                            } else if res.food_required > 0
                                && let Some(f) = state_inf_lo.food.as_ref().filter(|f| f.enabled)
                            {
                                let e = need.entry(f.item_id.clone()).or_default();
                                *e = (*e).max(res.food_required);
                            }
                            if res.required_prayer_points > 0 {
                                let e = need.entry(PRAYER_POINTS_CURRENCY.into()).or_default();
                                *e = (*e).max(res.required_prayer_points);
                            }
                            let done = match ct {
                                CombatTarget::Dungeon(_) => res.dungeon_clears,
                                _ => res.kills,
                            };
                            (done, need)
                        } else {
                            let draw = fight::Draw::run(
                                catalog,
                                stripped_prof.as_ref(),
                                state_inf_lo.as_ref(),
                                ct,
                                effective_cap,
                                cache,
                                &cfg,
                                &mut probe_rng,
                                true,
                            );
                            if draw.result.stop_reason == CombatStopReason::Cancelled {
                                return Err(SimError::Cancelled);
                            }
                            let done = match ct {
                                CombatTarget::Dungeon(_) => draw.result.dungeon_clears,
                                _ => draw.result.kills,
                            };
                            let mut need = draw.paid.clone();
                            if draw.result.prayer_points_consumed > 0 {
                                *need.entry(PRAYER_POINTS_CURRENCY.into()).or_default() +=
                                    draw.result.prayer_points_consumed;
                            }
                            for (id, held_extra) in draw.held_stock() {
                                *need.entry(id).or_default() += held_extra;
                            }
                            (done, need)
                        };
                        let mut inputs = ScheduleStock::new();
                        for (id, qty) in need {
                            if qty == 0 {
                                continue;
                            }
                            let finite = if id == PRAYER_POINTS_CURRENCY {
                                state_block_lo.prayer_depletion_mode == DepletionMode::Deplete
                                    || fight::enemy_kits(
                                        catalog,
                                        stripped_prof.as_ref(),
                                        &step.target,
                                        preview_locked,
                                    )
                                    .any(|kit| kit.prayer_depletion_mode != DepletionMode::Infinite)
                            } else {
                                is_step_deplete_item_with_unlocks(
                                    catalog,
                                    Some(stripped_prof.as_ref()),
                                    state_block_lo.as_ref(),
                                    &id,
                                    preview_locked,
                                ) || fight::enemy_kits(
                                    catalog,
                                    stripped_prof.as_ref(),
                                    &step.target,
                                    preview_locked,
                                )
                                .any(|kit| {
                                    let mut kn = kit.clone();
                                    normalize_self_sustain_to_deplete(&mut kn);
                                    is_step_deplete_item_with_unlocks(
                                        catalog,
                                        Some(stripped_prof.as_ref()),
                                        &kn,
                                        &id,
                                        preview_locked,
                                    )
                                })
                            };
                            if !finite {
                                continue;
                            }
                            let keep = offers.provides(&id)
                                || is_halting_deplete_consumable(
                                    catalog,
                                    Some(profile),
                                    &step.target,
                                    &block_loadout,
                                    &id,
                                    preview_locked,
                                )
                                || fight::enemy_kits(
                                    catalog,
                                    profile,
                                    &step.target,
                                    preview_locked,
                                )
                                .any(|kit| {
                                    is_halting_deplete_consumable(
                                        catalog,
                                        Some(profile),
                                        &step.target,
                                        kit,
                                        &id,
                                        preview_locked,
                                    )
                                });
                            if keep {
                                *inputs.entry(id).or_default() += qty;
                            }
                        }
                        Ok((done, inputs))
                    })?;
                    state.sync_balances();
                }
            }
            _ => {}
        }
    }
    if let Some(order) = &mut supplies {
        order.check_starts(catalog, ledgers);
    }
    let block_profile = &ledgers.states[0].profile;

    let full_threshold = (effective_cap - 1e-4).max(effective_cap * 0.999);

    match &step.target {
        ChainTarget::SkillAction(st) => {
            let cfg_bounded = SkillSimConfig {
                stop_condition: StopCondition::DurationHours(effective_cap),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: effective_cap + 0.5,
                enforce_ingredient_stock: step.is_input_bounded,
                stop_on_death: true,
                time_weather: Some(block_profile.time_weather.clone()),
                ignore_unlock_requirements: preview_locked,
                cancel_token: Some(token.clone()),
                ..SkillSimConfig::default()
            };
            let cfg_unbounded = SkillSimConfig {
                stop_condition: StopCondition::DurationHours(effective_cap),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: effective_cap + 0.5,
                enforce_ingredient_stock: false,
                stop_on_death: false,
                time_weather: Some(block_profile.time_weather.clone()),
                ignore_unlock_requirements: preview_locked,
                cancel_token: Some(token.clone()),
                ..SkillSimConfig::default()
            };

            let eff_profiles: Vec<_> = ledgers
                .states
                .iter()
                .map(|state| {
                    strip_lost_equipment_from_profile(&state.profile, &state.lost_equipment)
                })
                .collect();
            let groups: Vec<_> = ledgers
                .states
                .iter()
                .zip(&eff_profiles)
                .map(|(state, eff_profile)| {
                    let eff_block_lo =
                        strip_lost_equipment(&block_loadout, &state.lost_equipment).into_owned();
                    let eff_inf_lo =
                        strip_lost_equipment(&inf_loadout, &state.lost_equipment).into_owned();
                    (
                        SkillTrials::new(
                            catalog,
                            eff_profile.as_ref(),
                            eff_block_lo,
                            st,
                            cfg_bounded.clone(),
                        ),
                        SkillTrials::new(
                            catalog,
                            eff_profile.as_ref(),
                            eff_inf_lo,
                            st,
                            cfg_unbounded.clone(),
                        ),
                    )
                })
                .collect();
            let trial_results: Vec<_> = (0..trial_count)
                .into_par_iter()
                .map(|t| {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let trial_seed =
                        seed.wrapping_add((t as u64).wrapping_mul(0xD1B5_4A32_D192_ED03));
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(trial_seed);
                    let state = ledgers.trial(t);
                    let inv = &state.inventory;
                    let prayer_points = state.available_currency(PRAYER_POINTS_CURRENCY);
                    let (bounded, unbounded) = &groups[ledgers.lane[t]];
                    let res = bounded.run(&mut rng);
                    // Reuse Pass A for P90 ONLY when it ran the full block cleanly without stalling
                    // AND without exhausting any active `Deplete` consumable (including optional
                    // buffs like potions/bait that allow the activity to continue unbuffed!).
                    let mut pass_a_cons = res.consumables_consumed.clone();
                    if res.food_consumed > 0
                        && let Some(f) = &block_loadout.food
                    {
                        pass_a_cons
                            .entry(f.item_id.clone())
                            .or_insert(res.food_consumed);
                    }
                    let depleted_any = any_deplete_consumable_exhausted(
                        catalog,
                        Some(&ledgers.states[0].profile),
                        &step.target,
                        &block_loadout,
                        inv,
                        prayer_points,
                        &pass_a_cons,
                        preview_locked,
                        0,
                        false,
                    );
                    let short_heal = block_loadout.food.as_ref().is_some_and(|f| {
                        f.enabled
                            && f.depletion_mode == DepletionMode::Deplete
                            && res.food_required > inv.get(&f.item_id).copied().unwrap_or(0)
                    });
                    let ran_full = !short_heal
                        && res.elapsed_hours > 0.0
                        && res.elapsed_hours >= full_threshold
                        && res.deaths == 0
                        && matches!(res.stop_reason, StopReason::DurationReached)
                        && !depleted_any;
                    let res_u = if ran_full {
                        None
                    } else {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        // Replay the same draw. Rerolling only depleted trials replaces the expensive tail.
                        let mut rng_u = Xoshiro256PlusPlus::seed_from_u64(trial_seed);
                        Some(unbounded.run(&mut rng_u))
                    };
                    Ok((res, res_u))
                })
                .collect::<Result<Vec<_>, SimError>>()?;

            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            for (trial, ((res, res_u_opt), change)) in
                trial_results.into_iter().zip(&mut changes).enumerate()
            {
                change.final_hp = res.final_hp;
                change.final_hunting_survey_blocked = res.final_hunting_survey_blocked;
                change.bonuses =
                    crate::skills::events::after_skill(&ledgers.trial(trial).profile, &res);
                completed += res.actions_completed as f64;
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
                    StopReason::BankFull => {
                        *stall_reason_counts
                            .entry("Bank full mid-block".to_string())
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
                    change.produce(iid, q);
                    *prod_sums.entry(iid.clone()).or_insert(0.0) += q as f64;
                    blk_gp += q as f64 * item_drop_value_gp(catalog, iid).0;
                }
                for (cid, &q) in &res.currency_gained {
                    if is_gp_currency(cid) {
                        blk_gp += q as f64;
                    }
                    change.earn(cid, q);
                }
                for (cid, &q) in &res.currency_spent {
                    if is_gp_currency(cid) {
                        blk_gp -= q as f64;
                    }
                    change.charge(cid, q);
                }
                for (iid, &q) in &res.ingredients_consumed {
                    change.use_item(iid, q);
                    blk_gp -= q as f64 * item_opportunity_value_gp(catalog, iid);
                }
                let mut cons_all = res.consumables_consumed.clone();
                if res.food_consumed > 0
                    && let Some(f) = &block_loadout.food
                {
                    cons_all
                        .entry(f.item_id.clone())
                        .or_insert(res.food_consumed);
                }
                for (cid, q) in cons_all {
                    if is_step_deplete_item(catalog, &block_loadout, &cid) {
                        change.use_item(&cid, q);
                    }
                    blk_gp -= q as f64 * item_opportunity_value_gp(catalog, &cid);
                }
                net_gp_sum += blk_gp;

                for (sid, &xp) in &res.xp_gained {
                    *xp_sums.entry(sid.clone()).or_insert(0.0) += xp;
                }

                // Pass B: Unbounded P90 requirement probe (or reused Pass A when full block ran cleanly)
                let res_u = res_u_opt.as_ref().unwrap_or(&res);
                demand.skill(catalog, res_u, &block_loadout);
            }
        }
        ChainTarget::Combat(ct) => {
            let cfg_bounded = CombatSimConfig {
                cancel_token: Some(token.clone()),
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: true,
                max_duration_hours: effective_cap + 0.5,
                time_weather: Some(block_profile.time_weather.clone()),
                ignore_unlock_requirements: preview_locked,
                collect_stat_provenance: false,
                ..CombatSimConfig::default()
            };
            let cfg_unbounded = CombatSimConfig {
                cancel_token: Some(token.clone()),
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: false,
                max_duration_hours: effective_cap + 0.5,
                time_weather: Some(block_profile.time_weather.clone()),
                ignore_unlock_requirements: preview_locked,
                collect_stat_provenance: false,
                ..CombatSimConfig::default()
            };

            let combat_results: Vec<_> = (0..trial_count)
                .into_par_iter()
                .map(|t| {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let trial_seed =
                        seed.wrapping_add((t as u64).wrapping_mul(0xD1B5_4A32_D192_ED03));
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(trial_seed);
                    let state = ledgers.trial(t);
                    let inv = &state.inventory;
                    let prayer_points = state.available_currency(PRAYER_POINTS_CURRENCY);
                    let block_profile_owned;
                    let block_profile = if matches!(ct, CombatTarget::SlayerMaster(_))
                        || !state.lost_equipment.is_empty()
                    {
                        let mut p = state.profile.clone();
                        if matches!(ct, CombatTarget::SlayerMaster(_)) {
                            normalize_profile_self_sustain_to_deplete(&mut p);
                        }
                        if !state.lost_equipment.is_empty() {
                            for lo in p
                                .skill_loadouts
                                .values_mut()
                                .chain(p.slayer_preferences.enemy_loadouts.values_mut())
                            {
                                lo.equipment
                                    .retain(|_, item_id| !state.lost_equipment.contains(item_id));
                            }
                        }
                        block_profile_owned = p;
                        &block_profile_owned
                    } else {
                        &state.profile
                    };
                    let trial_loadout = strip_lost_equipment(&block_loadout, &state.lost_equipment);
                    let trial_inf_loadout =
                        strip_lost_equipment(&inf_loadout, &state.lost_equipment);
                    let draw = fight::Draw::run(
                        catalog,
                        block_profile,
                        trial_loadout.as_ref(),
                        ct,
                        effective_cap,
                        cache,
                        &cfg_bounded,
                        &mut rng,
                        false,
                    );
                    let res = &draw.result;
                    if res.stop_reason == CombatStopReason::Cancelled || token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let depleted_any = any_deplete_consumable_exhausted(
                        catalog,
                        Some(&ledgers.states[0].profile),
                        &step.target,
                        trial_loadout.as_ref(),
                        inv,
                        prayer_points,
                        &draw.paid,
                        preview_locked,
                        res.prayer_points_consumed,
                        res.food_exhausted,
                    );
                    let short_heal = trial_loadout.food.as_ref().is_some_and(|f| {
                        f.enabled
                            && f.depletion_mode == DepletionMode::Deplete
                            && res.food_required > inv.get(&f.item_id).copied().unwrap_or(0)
                    });
                    let short_stock = res.required_items.iter().any(|(id, &peak)| {
                        peak > inv.get(id).copied().unwrap_or_default()
                            && is_step_deplete_item_with_unlocks(
                                catalog,
                                Some(&ledgers.states[0].profile),
                                trial_loadout.as_ref(),
                                id,
                                preview_locked,
                            )
                    }) || (res.required_prayer_points > prayer_points
                        && trial_loadout.prayer_depletion_mode == DepletionMode::Deplete);
                    // Per-enemy kits can run dry independently of the default kit.
                    let ran_full = !matches!(ct, CombatTarget::SlayerMaster(_))
                        && !short_stock
                        && !short_heal
                        && res.elapsed_hours > 0.0
                        && res.elapsed_hours >= full_threshold
                        && res.deaths == 0
                        && matches!(res.stop_reason, CombatStopReason::DurationReached)
                        && !depleted_any;
                    let res_u = if ran_full {
                        None
                    } else {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        // Replay the same draw. Rerolling only depleted trials replaces the expensive tail.
                        let mut rng_u = Xoshiro256PlusPlus::seed_from_u64(trial_seed);
                        let res_u_draw = fight::Draw::run(
                            catalog,
                            block_profile,
                            trial_inf_loadout.as_ref(),
                            ct,
                            effective_cap,
                            cache,
                            &cfg_unbounded,
                            &mut rng_u,
                            true,
                        );
                        if res_u_draw.result.stop_reason == CombatStopReason::Cancelled
                            || token.is_cancelled()
                        {
                            return Err(SimError::Cancelled);
                        }
                        Some(res_u_draw)
                    };
                    Ok((draw, res_u))
                })
                .collect::<Result<Vec<_>, SimError>>()?;
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }

            for ((draw, res_u_opt), change) in combat_results.into_iter().zip(&mut changes) {
                let res = &draw.result;
                change.final_hp = res.final_hp;
                change.bonuses.clone_from(&res.bonus_updates);
                change.slayer_task.clone_from(&res.slayer_task_update);
                let trial_inherent_lethal = res.inherent_lethal_oneshot_warning
                    || res_u_opt
                        .as_ref()
                        .is_some_and(|u| u.result.inherent_lethal_oneshot_warning);
                inherent_lethal_hit |= trial_inherent_lethal;
                if res.lethal_oneshot_warning && !trial_inherent_lethal {
                    food_depleted_lethal_hit = true;
                    if res.food_consumed > 0 {
                        food_depleted_after_use = true;
                    }
                }
                lethal_hit |= res.lethal_oneshot_warning || trial_inherent_lethal;
                completed += match ct {
                    CombatTarget::Dungeon(_) => res.dungeon_clears,
                    _ => res.kills,
                } as f64;
                active_sum += res.elapsed_hours.min(effective_cap);
                if res.deaths > 0 {
                    deaths += 1;
                }
                match res.stop_reason {
                    CombatStopReason::PlayerDied => {
                        let msg = if res.food_exhaustion_deaths > 0 {
                            "Food exhausted mid-block (player died)".to_string()
                        } else if res.lethal_oneshot_deaths > 0 {
                            "Player died mid-block".to_string()
                        } else if res.food_exhausted {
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
                    change.produce(iid, q);
                    *prod_sums.entry(iid.clone()).or_insert(0.0) += q as f64;
                    blk_gp += q as f64 * item_drop_value_gp(catalog, iid).0;
                }
                for (cid, &q) in &res.currency_looted {
                    if is_gp_currency(cid) {
                        blk_gp += q as f64;
                    }
                    change.earn(cid, q);
                }
                for (id, &q) in &draw.fees {
                    change.charge(id, q);
                    if is_gp_currency(id) {
                        blk_gp -= q as f64;
                    }
                }
                for (id, &q) in &draw.debits {
                    if id == PRAYER_POINTS_CURRENCY {
                        change.charge(id, q);
                    } else {
                        change.use_item(id, q);
                    }
                }
                for (id, &q) in &res.items_lost_on_death {
                    if q > 0 {
                        let is_qty_equip = catalog
                            .items
                            .get(id)
                            .and_then(|it| it.capabilities.equipment.as_ref())
                            .is_some_and(|eq| eq.can_equip_quantity);
                        if is_qty_equip {
                            change.use_item(id, q);
                        } else {
                            change.lose_equipment(id, q);
                        }
                        blk_gp -= q as f64 * item_opportunity_value_gp(catalog, id);
                    }
                }
                for (id, &q) in &draw.paid {
                    blk_gp -= q as f64 * item_opportunity_value_gp(catalog, id);
                }
                net_gp_sum += blk_gp;

                for (sid, &xp) in &res.xp_gained {
                    *xp_sums.entry(sid.clone()).or_insert(0.0) += xp;
                }

                res_u_opt.unwrap_or(draw).record_demand(&mut demand);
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

    let (stock_requirements, mut warnings) = demand.describe(
        catalog,
        ledgers,
        &block_loadout,
        step,
        block_index,
        block_hours,
        preview_locked,
    );

    if inherent_lethal_hit {
        warnings.push(format!(
            "Block {} ({block_hours:.1}h) {} can take a lethal hit with the current setup. Check damage reduction, style and Auto-Eat coverage.",
            block_index + 1, step.activity_label
        ));
    } else if food_depleted_lethal_hit {
        let reason = if food_depleted_after_use {
            "once food runs out and its defensive bonuses expire"
        } else {
            "without food because its defensive bonuses are inactive"
        };
        warnings.push(format!(
            "Block {} ({block_hours:.1}h) {} can take a lethal hit {reason}. Bring sufficient food for the full block.",
            block_index + 1, step.activity_label
        ));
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

    if carry_forward {
        ledgers.advance(changes);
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
        completed_actions: completed / n,
        lethal_hit,
        idle_waste_hours: idle_waste,
        offline_cap_waste_hours: offline_cap_waste,
        stall_reason,
        items_produced,
        xp_by_skill,
        net_gp: net_gp_sum / n,
        death_probability: death_prob,
        stock_requirements,
        supplies,
        warnings,
    };

    Ok(assignment)
}

/// Extracts active step candidates (topologically upstream -> downstream), the explicit
/// candidate index corresponding to `plan.root_idx` (if active), and auto-buy shop item IDs
/// from a resolved supply-chain DAG.
pub(crate) fn extract_schedule_candidates(
    catalog: &GameCatalog,
    plan: &ResolvedDagPlan,
    max_block_hours: f64,
    preview_locked: bool,
) -> (Vec<ScheduleStepCandidate>, Option<usize>, BTreeSet<String>) {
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

    type ScheduleDedupKey = (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        SkillLoadout,
        usize,
    );
    let mut seen_keys: Vec<ScheduleDedupKey> = Vec::new();
    let mut candidates = Vec::new();
    let mut root_step_idx: Option<usize> = None;

    for idx in post_order {
        let node = &plan.nodes[idx];
        let target = if let Some(st) = source_kind_to_skill_target(
            catalog,
            &node.source_kind,
            node.fishing_priority_product_id.as_deref(),
            node.artisan_reward_mode_id.as_deref(),
        ) {
            ChainTarget::SkillAction(st)
        } else if let Some(ct) =
            source_kind_to_combat_target(catalog, &plan.active_working_profile, &node.source_kind)
        {
            ChainTarget::Combat(ct)
        } else {
            continue;
        };

        if let Some(&(_, _, _, _, _, _, existing_idx)) = seen_keys.iter().find(
            |(path_key, source_id, item_id, fish_prio, artisan_mode, loadout, _)| {
                path_key == &node.node_path_key
                    && source_id == &node.source_id
                    && item_id == &node.item_id
                    && fish_prio == &node.fishing_priority_product_id
                    && artisan_mode == &node.artisan_reward_mode_id
                    && loadout == &node.loadout
            },
        ) {
            if idx == plan.root_idx {
                root_step_idx = Some(existing_idx);
            }
            continue;
        }
        let cand_idx = candidates.len();
        seen_keys.push((
            node.node_path_key.clone(),
            node.source_id.clone(),
            node.item_id.clone(),
            node.fishing_priority_product_id.clone(),
            node.artisan_reward_mode_id.clone(),
            node.loadout.clone(),
            cand_idx,
        ));
        if idx == plan.root_idx {
            root_step_idx = Some(cand_idx);
        }

        // Determine whether this step is input/consumable-bounded:
        // - Has recipe inputs, including shop ingredients that must be paid for, OR
        // - Has finite `Deplete` food/ammo/trap/runes that can run out within `max_block_hours`.
        let costs = source_direct_costs(catalog, &node.source_kind);
        let has_ingredient = costs.items.iter().any(|i| i.quantity > 0);
        let mut norm_lo = node.loadout.clone();
        normalize_self_sustain_to_deplete(&mut norm_lo);
        let food_bounded = target_can_take_damage(&target)
            && norm_lo
                .food
                .as_ref()
                .is_some_and(|c| c.enabled && c.depletion_mode == DepletionMode::Deplete);
        let ammo_bounded = matches!(&target, ChainTarget::Combat(_))
            && resolved_ammo_item_id(catalog, &norm_lo)
                .is_some_and(|aid| is_ammo_deplete(catalog, &norm_lo, &aid));
        let rune_bounded = matches!(&target, ChainTarget::Combat(_))
            && norm_lo.rune_depletion_mode == DepletionMode::Deplete
            && crate::combat::resolved_loadout_spell_id(
                catalog,
                Some(&plan.active_working_profile),
                &norm_lo,
                preview_locked,
            )
            .as_deref()
            .and_then(|sid| catalog.magic_spells.get(sid))
            .is_some_and(|sp| !sp.rune_costs.is_empty());
        let trap_bounded = matches!(&target, ChainTarget::SkillAction(st) if st.skill_id() == "MelvorBase:Hunting")
            && norm_lo
                .trap
                .as_ref()
                .is_some_and(|c| c.enabled && c.depletion_mode == DepletionMode::Deplete);
        let has_deplete_required_consumable =
            food_bounded || ammo_bounded || rune_bounded || trap_bounded;
        let is_bounded = has_ingredient
            || costs.currencies.iter().any(|c| c.quantity > 0)
            || (has_deplete_required_consumable && max_block_hours > 0.0);

        candidates.push(ScheduleStepCandidate {
            node_path_key: node.node_path_key.clone(),
            item_id: node.item_id.clone(),
            activity_label: node.source_label.clone(),
            target,
            loadout: node.loadout.clone(),
            is_input_bounded: is_bounded,
        });
    }

    (candidates, root_step_idx, shop_items)
}

/// Fast analytical per-hour profile of one [`ScheduleStepCandidate`] used by the block-packing
/// search to score hundreds of candidate schedules in sub-millisecond time before running full
/// stochastic multi-trial P90 evaluation on the winner & baseline.
#[derive(Debug, Clone, Default)]
struct FastStepProfile {
    craft: Option<(f64, ScheduleStock)>,
    produced_per_hr: BTreeMap<String, f64>,
    consumed_ing_per_hr: BTreeMap<String, f64>,
    start_reserve: ScheduleStock,
    upstream_rates: Option<BTreeMap<String, f64>>,
    consumed_deplete_per_hr: BTreeMap<String, f64>,
    prayer_points_consumed_per_hr: f64,
    xp_per_hr: BTreeMap<String, f64>,
    completed_actions_per_hr: f64,
    net_gp_per_hr: f64,
    death_prob_per_hr: f64,
}

#[derive(Clone, Copy)]
struct StepProbeOptions {
    measure_craft: bool,
    preview_locked: bool,
    max_probe_hours: f64,
}

fn profile_step_fast(
    catalog: &GameCatalog,
    base_profile: &PlayerProfile,
    step: &ScheduleStepCandidate,
    shop_items: &BTreeSet<String>,
    options: StepProbeOptions,
    cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<FastStepProfile, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
    let preview_locked = options.preview_locked;
    let inf_lo = make_infinite_consumables_loadout(catalog, &step.loadout);

    let currency_key =
        |id: &String| shop::gp_key(&base_profile.owned_pool.currencies, id).to_owned();
    let mut fp = FastStepProfile::default();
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
                ignore_unlock_requirements: preview_locked,
                cancel_token: Some(token.clone()),
                ..SkillSimConfig::default()
            };
            let mut res = simulate_skill_trial(catalog, base_profile, &inf_lo, st, &cfg, &mut rng);
            if res.stop_reason == StopReason::Cancelled {
                return Err(SimError::Cancelled);
            }
            // Slow actions lose rate accuracy or complete zero times in a 1h sample.
            // Re-probe an exact whole-action count so rates stay tick-aligned.
            if res.stop_reason == StopReason::DurationReached && res.actions_completed < 12 {
                let mut exact_rng = Xoshiro256PlusPlus::seed_from_u64(0xAF4C_0001);
                let exact = simulate_skill_trial(
                    catalog,
                    base_profile,
                    &inf_lo,
                    st,
                    &SkillSimConfig {
                        stop_condition: StopCondition::Actions(res.actions_completed.max(1)),
                        max_duration_hours: options.max_probe_hours.max(1.5),
                        ..cfg.clone()
                    },
                    &mut exact_rng,
                );
                if exact.stop_reason == StopReason::Cancelled {
                    return Err(SimError::Cancelled);
                }
                if exact.actions_completed > 0 && exact.elapsed_hours > 0. {
                    res = exact;
                }
            }
            let h = res.elapsed_hours.max(1e-6);
            let mut gp = 0.0;
            for (iid, &q) in res
                .items_produced
                .iter()
                .chain(res.byproducts_produced.iter())
            {
                *fp.produced_per_hr.entry(iid.clone()).or_insert(0.0) += q as f64 / h;
                gp += (q as f64 * item_drop_value_gp(catalog, iid).0) / h;
            }
            for (cid, &q) in &res.currency_gained {
                *fp.produced_per_hr.entry(currency_key(cid)).or_default() += q as f64 / h;
                if is_gp_currency(cid) {
                    gp += q as f64 / h;
                }
            }
            for (cid, &q) in &res.currency_spent {
                *fp.consumed_ing_per_hr.entry(currency_key(cid)).or_default() += q as f64 / h;
                if is_gp_currency(cid) {
                    gp -= q as f64 / h;
                }
            }
            for (id, &peak) in &res.preserved_cost_peaks {
                let paid = res
                    .ingredients_consumed
                    .get(id)
                    .or_else(|| res.currency_spent.get(id))
                    .copied()
                    .unwrap_or(0);
                if peak > paid {
                    fp.start_reserve.insert(currency_key(id), peak - paid);
                }
            }
            for (iid, &q) in &res.ingredients_consumed {
                *fp.consumed_ing_per_hr.entry(iid.clone()).or_insert(0.0) += q as f64 / h;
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
            let mut norm_lo = step.loadout.clone();
            normalize_self_sustain_to_deplete(&mut norm_lo);
            for (cid, q) in cons_all {
                if is_step_deplete_item_with_unlocks(
                    catalog,
                    Some(base_profile),
                    &norm_lo,
                    &cid,
                    preview_locked,
                ) {
                    *fp.consumed_deplete_per_hr.entry(cid.clone()).or_insert(0.0) += q as f64 / h;
                }
                gp -= (q as f64 * item_opportunity_value_gp(catalog, &cid)) / h;
            }
            for (sid, &xp) in &res.xp_gained {
                fp.xp_per_hr.insert(sid.clone(), xp / h);
            }
            // A duration sample includes any unfinished final action. Probe one
            // complete craft to get the tick-rounded interval and unit costs.
            if options.measure_craft
                && matches!(
                    st,
                    crate::skills::SkillActionTarget::Artisan { .. }
                        | crate::skills::SkillActionTarget::Cooking { .. }
                        | crate::skills::SkillActionTarget::Herblore { .. }
                        | crate::skills::SkillActionTarget::Firemaking { .. }
                )
                && (!fp.consumed_ing_per_hr.is_empty() || !fp.start_reserve.is_empty())
            {
                let one = simulate_skill_trial(
                    catalog,
                    base_profile,
                    &inf_lo,
                    st,
                    &SkillSimConfig {
                        stop_condition: StopCondition::Actions(1),
                        max_duration_hours: options.max_probe_hours.max(1.5),
                        ..cfg
                    },
                    &mut rng,
                );
                if one.stop_reason == StopReason::Cancelled {
                    return Err(SimError::Cancelled);
                }
                if one.actions_completed == 1 && one.elapsed_hours > 0. {
                    let mut costs = crate::stock::skill_costs(&one);
                    costs.retain(|id, q| !shop_items.contains(id) && *q > 0);
                    if !costs.is_empty() {
                        fp.craft = Some((one.elapsed_hours, costs));
                    }
                }
            }
            fp.completed_actions_per_hr = res.actions_completed as f64 / h;
            fp.net_gp_per_hr = gp;
            fp.death_prob_per_hr = if res.deaths > 0 { 1.0 } else { 0.0 };
        }
        ChainTarget::Combat(ct) => {
            let cfg = CombatSimConfig {
                cancel_token: Some(token.clone()),
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: true,
                max_duration_hours: 1.5,
                fresh_slayer_tasks: true,
                time_weather: Some(base_profile.time_weather.clone()),
                ignore_unlock_requirements: preview_locked,
                collect_stat_provenance: false,
                ..CombatSimConfig::default()
            };
            let draw = fight::Draw::run(
                catalog,
                base_profile,
                &inf_lo,
                ct,
                1.0,
                cache,
                &cfg,
                &mut rng,
                true,
            );
            let res = &draw.result;
            if res.stop_reason == CombatStopReason::Cancelled || token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let h = res.elapsed_hours.max(1e-6);
            let mut gp = 0.0;
            for (iid, &q) in &res.items_looted {
                *fp.produced_per_hr.entry(iid.clone()).or_insert(0.0) += q as f64 / h;
                gp += (q as f64 * item_drop_value_gp(catalog, iid).0) / h;
            }
            for (cid, &q) in &res.currency_looted {
                *fp.produced_per_hr.entry(currency_key(cid)).or_default() += q as f64 / h;
                if is_gp_currency(cid) {
                    gp += q as f64 / h;
                }
            }
            for (id, &q) in &draw.fees {
                *fp.consumed_deplete_per_hr
                    .entry(currency_key(id))
                    .or_default() += q as f64 / h;
                if is_gp_currency(id) {
                    gp -= q as f64 / h;
                }
            }
            let mut norm_lo = step.loadout.clone();
            normalize_self_sustain_to_deplete(&mut norm_lo);
            let norm_enemy_kits: Vec<SkillLoadout> =
                fight::enemy_kits(catalog, base_profile, &step.target, preview_locked)
                    .map(|kit| {
                        let mut kn = kit.clone();
                        normalize_self_sustain_to_deplete(&mut kn);
                        kn
                    })
                    .collect();
            let finite = |id: &str| {
                is_step_deplete_item_with_unlocks(
                    catalog,
                    Some(base_profile),
                    &norm_lo,
                    id,
                    preview_locked,
                ) || norm_enemy_kits.iter().any(|kn| {
                    is_step_deplete_item_with_unlocks(
                        catalog,
                        Some(base_profile),
                        kn,
                        id,
                        preview_locked,
                    )
                })
            };
            if res.prayer_points_consumed > 0 && finite(PRAYER_POINTS_CURRENCY) {
                fp.prayer_points_consumed_per_hr += res.prayer_points_consumed as f64 / h;
            }
            for (cid, q) in draw.paid {
                if finite(&cid) {
                    *fp.consumed_deplete_per_hr.entry(cid.clone()).or_insert(0.0) += q as f64 / h;
                }
                gp -= (q as f64 * item_opportunity_value_gp(catalog, &cid)) / h;
            }
            for (sid, &xp) in &res.xp_gained {
                fp.xp_per_hr.insert(sid.clone(), xp / h);
            }
            fp.completed_actions_per_hr = match ct {
                CombatTarget::Dungeon(_) => res.dungeon_clears as f64 / h,
                _ => res.kills as f64 / h,
            };
            fp.net_gp_per_hr = gp;
            fp.death_prob_per_hr = res.death_probability;
        }
        _ => {}
    }
    Ok(fp)
}

#[derive(Debug, Clone)]
struct FastPlanScore {
    idle_waste: f64,
    unproductive_waste: f64,
    target_xp_day: f64,
    total_xp_day: f64,
    net_gp_day: f64,
    root_target_xp_day: f64,
    root_actions: f64,
    root_quantity: f64,
    root_active_hours: f64,
    root_cap_hours: f64,
    cycle: f64,
    switches: usize,
    has_bounded_in_longest: bool,
    max_death: f64,
    p90_shortfall_count: usize,
}

struct FastStart<'a> {
    stock: BTreeMap<String, f64>,
    profile: &'a PlayerProfile,
    offers: &'a Offers<'a>,
}

impl<'a> FastStart<'a> {
    fn new(state: &'a CycleState, offers: &'a Offers<'a>) -> Self {
        let mut stock = BTreeMap::new();
        stock.extend(
            state
                .inventory
                .iter()
                .map(|(id, &q)| (id.clone(), q as f64)),
        );
        stock.extend(
            state
                .profile
                .owned_pool
                .currencies
                .iter()
                .map(|(id, &q)| (id.clone(), q.max(0) as f64)),
        );
        Self {
            stock,
            profile: &state.profile,
            offers,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fast_evaluate_assignment(
    catalog: &GameCatalog,
    blocks: &[f64],
    offline_cap: Option<f64>,
    candidates: &[ScheduleStepCandidate],
    profiles: &[FastStepProfile],
    start: &FastStart<'_>,
    passive_after_block: &[BTreeMap<String, u64>],
    assignment: &[usize],
    root_step_idx: usize,
    target_skill_id: Option<&str>,
    preview_locked: bool,
) -> FastPlanScore {
    let mut inv = start.stock.clone();
    let mut orders = ScheduleStock::new();
    let max_blk = blocks.iter().copied().fold(0.0_f64, f64::max);
    let mut idle_waste = 0.0;
    let mut unproductive_waste = 0.0;
    let mut target_xp_cycle = 0.0;
    let mut total_xp_cycle = 0.0;
    let mut net_gp_cycle = 0.0;
    let mut root_target_xp_cycle = 0.0;
    let mut root_actions = 0.;
    let mut root_quantity = 0.;
    let mut root_active_hours = 0.;
    let mut root_cap_hours = 0.;
    let mut has_bounded_in_longest = false;
    let mut max_death = 0.0_f64;
    let mut p90_shortfall_count = 0usize;

    for (b_idx, (&blk_h, &step_idx)) in blocks.iter().zip(assignment.iter()).enumerate() {
        let cap_h = offline_cap.map_or(blk_h, |c| blk_h.min(c));
        let step = &candidates[step_idx];
        let fp = &profiles[step_idx];

        let mut stock_run_h = f64::INFINITY;
        if start.offers.supplies(&step.node_path_key) && fp.completed_actions_per_hr > 0. {
            let actions = (cap_h * fp.completed_actions_per_hr + 1e-8).floor() as u64;
            if actions > 0 {
                let mut needs = fp.start_reserve.clone();
                for (id, rate) in fp.consumed_ing_per_hr.iter().chain(
                    fp.consumed_deplete_per_hr
                        .iter()
                        .filter(|(id, _)| start.offers.provides(id)),
                ) {
                    *needs.entry(id.clone()).or_default() +=
                        (rate * actions as f64 / fp.completed_actions_per_hr - 1e-8).ceil() as u64;
                }
                net_gp_cycle += start.offers.project(
                    catalog,
                    start.profile,
                    &mut inv,
                    &mut orders,
                    &needs,
                    actions,
                );
            }
        }
        if step.is_input_bounded {
            if fp
                .start_reserve
                .iter()
                .any(|(id, n)| inv.get(id).copied().unwrap_or(0.) + 1e-9 < *n as f64)
            {
                stock_run_h = 0.;
                p90_shortfall_count += 1;
            }
            for (iid, &rate) in &fp.consumed_ing_per_hr {
                if rate > 1e-9 {
                    let avail = inv.get(iid).copied().unwrap_or(0.0);
                    let reserve = fp.start_reserve.get(iid).copied().unwrap_or(0) as f64;
                    let run_h = avail / rate;
                    if (avail - reserve).max(0.) / rate < cap_h * 1.05 {
                        p90_shortfall_count += 1;
                    }
                    stock_run_h = stock_run_h.min(run_h);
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
                if is_halting_deplete_consumable(
                    catalog,
                    Some(start.profile),
                    &step.target,
                    &step.loadout,
                    cid,
                    preview_locked,
                ) {
                    stock_run_h = stock_run_h.min(run_h);
                }
            }
        }
        if fp.prayer_points_consumed_per_hr > 1e-9 {
            let run_h = inv.get(PRAYER_POINTS_CURRENCY).copied().unwrap_or(0.)
                / fp.prayer_points_consumed_per_hr;
            if run_h < cap_h * 1.08 {
                p90_shortfall_count += 1;
            }
        }
        // Discrete skill actions only yield items, XP and GP on completed actions.
        // Do not credit interrupted slow swings or partial unfunded batches.
        let is_discrete_skill = matches!(step.target, ChainTarget::SkillAction(_))
            && fp.completed_actions_per_hr > 1e-9;
        let (active, done_h, finished, block_unproductive) = if is_discrete_skill {
            let rate = fp.completed_actions_per_hr;
            let finished = (cap_h.min(stock_run_h).max(0.0) * rate + 1e-9).floor();
            let done_h = finished / rate;
            let can_start_next =
                !stock_run_h.is_finite() || stock_run_h * rate + 1e-9 >= finished + 1.0;
            let active = if can_start_next {
                cap_h
            } else {
                done_h.min(cap_h)
            };
            let unproductive = if finished < 1.0 { active } else { 0.0 };
            (active, done_h, finished, unproductive)
        } else {
            let active = cap_h.min(stock_run_h).clamp(0.0, cap_h);
            let finished = (active * fp.completed_actions_per_hr + 1e-9).floor();
            let unproductive = if !matches!(step.target, ChainTarget::Combat(_))
                && fp.completed_actions_per_hr <= 1e-9
                && fp.xp_per_hr.values().sum::<f64>() <= 0.0
                && fp.produced_per_hr.is_empty()
            {
                active
            } else {
                0.0
            };
            (active, active, finished, unproductive)
        };
        if (blk_h - max_blk).abs() <= 1e-6 && step.is_input_bounded {
            has_bounded_in_longest = true;
        }
        if step_idx == root_step_idx {
            root_actions += finished;
            if finished > 0. {
                root_quantity += finished
                    * fp.produced_per_hr.get(&step.item_id).copied().unwrap_or(0.)
                    / fp.completed_actions_per_hr;
            }
            if block_unproductive < active - 1e-9
                || (matches!(step.target, ChainTarget::Combat(_)) && active > 1e-9)
            {
                root_active_hours += active;
            }
            root_cap_hours += cap_h;
        }
        idle_waste += (blk_h - active).max(0.0);
        unproductive_waste += block_unproductive;
        if active > 1e-9 {
            max_death = max_death.max(fp.death_prob_per_hr);
        }

        // Net inventory update: (cur + prod - cons).max(0) to avoid phantom stock!
        let mut net_keys: BTreeSet<&String> = BTreeSet::new();
        net_keys.extend(fp.produced_per_hr.keys());
        net_keys.extend(fp.consumed_ing_per_hr.keys());
        net_keys.extend(fp.consumed_deplete_per_hr.keys());
        for iid in net_keys {
            let cur = inv.get(iid).copied().unwrap_or(0.0);
            let prod = fp.produced_per_hr.get(iid).copied().unwrap_or(0.0) * done_h;
            let cons = (fp.consumed_ing_per_hr.get(iid).copied().unwrap_or(0.0)
                + fp.consumed_deplete_per_hr.get(iid).copied().unwrap_or(0.0))
                * done_h;
            let next = (cur + prod - cons).max(0.0);
            if next <= 1e-9 {
                inv.remove(iid);
            } else {
                inv.insert(iid.clone(), next);
            }
        }
        if fp.prayer_points_consumed_per_hr > 0. {
            let balance = inv.entry(PRAYER_POINTS_CURRENCY.into()).or_default();
            *balance = (*balance - fp.prayer_points_consumed_per_hr * done_h).max(0.);
        }

        // Credit check-in-aligned passive harvests arriving at the end of this block
        if let Some(passive_credit) = passive_after_block.get(b_idx) {
            for (iid, &qty) in passive_credit {
                if qty > 0 {
                    *inv.entry(iid.clone()).or_insert(0.0) += qty as f64;
                }
            }
        }

        let tot_xp_h: f64 = fp.xp_per_hr.values().sum();
        let tgt_xp_h = resolve_target_skill_xp(catalog, &fp.xp_per_hr, target_skill_id, tot_xp_h);
        total_xp_cycle += tot_xp_h * done_h;
        target_xp_cycle += tgt_xp_h * done_h;
        if step_idx == root_step_idx {
            root_target_xp_cycle += tgt_xp_h * done_h;
        }
        net_gp_cycle += fp.net_gp_per_hr * done_h;
    }

    let cycle: f64 = blocks.iter().sum();
    let day_scale = if cycle > 1e-9 { 24.0 / cycle } else { 1.0 };

    FastPlanScore {
        idle_waste,
        unproductive_waste,
        target_xp_day: target_xp_cycle * day_scale,
        total_xp_day: total_xp_cycle * day_scale,
        net_gp_day: net_gp_cycle * day_scale,
        root_target_xp_day: root_target_xp_cycle * day_scale,
        root_actions,
        root_quantity,
        root_active_hours,
        root_cap_hours,
        cycle,
        switches: assignment.windows(2).filter(|w| w[0] != w[1]).count(),
        has_bounded_in_longest,
        max_death,
        p90_shortfall_count,
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct FastPlanRank {
    objective: scoring::Rank,
    fewer_stock_warnings: std::cmp::Reverse<usize>,
    unbounded_longest: bool,
}

fn score_fast_plan(s: &FastPlanScore, req: &ChainRequest, passive_root: bool) -> FastPlanRank {
    // Compare the requested daily objective directly. Stock cushions are
    // tie-breaks, never a reason to discard a more productive assignment.
    let objective = scoring::Metrics {
        xp: s.target_xp_day,
        total: s.total_xp_day,
        gp: s.net_gp_day,
        waste: ((s.idle_waste + s.unproductive_waste) / s.cycle.max(1e-9)).clamp(0., 1.),
        death: s.max_death,
        lethal: false,
        root_xp: s.root_target_xp_day,
        actions: s.root_actions * 24. / s.cycle.max(1e-9),
        quantity: s.root_quantity * 24. / s.cycle.max(1e-9),
        switches: s.switches,
        passive: passive_root,
        meaningful: !passive_root
            && scoring::is_meaningful(s.root_active_hours, s.root_cap_hours, s.cycle),
    }
    .rank(req);
    FastPlanRank {
        objective,
        fewer_stock_warnings: std::cmp::Reverse(s.p90_shortfall_count),
        unbounded_longest: !s.has_bounded_in_longest,
    }
}

/// Computes a bank-aware proportional 24-hour block split `(blocks, step_indices)` for
/// `AfkSchedule::Continuous` across a multi-step supply chain (upstream gatherers first, root
/// target last) so continuous play uses funded stock first and respects missing supplies.
#[allow(clippy::too_many_arguments)]
fn compute_continuous_balanced_blocks(
    catalog: &GameCatalog,
    candidates: &[ScheduleStepCandidate],
    fast_profiles: &[FastStepProfile],
    start: &FastStart<'_>,
    passive_supplied: &BTreeSet<String>,
    root_step_idx: usize,
    total_hours: f64,
    preview_locked: bool,
) -> Option<(Vec<f64>, Vec<usize>)> {
    if candidates.len() < 2 || root_step_idx >= candidates.len() || total_hours <= 1e-6 {
        return None;
    }
    let find_producer = |i: usize, iid: &str| {
        (0..i).rev().find(|&u| {
            fast_profiles[u]
                .produced_per_hr
                .get(iid)
                .copied()
                .unwrap_or(0.0)
                > 1e-9
        })
    };
    let required_hours = |root_h: f64| -> Option<Vec<f64>> {
        let mut step_hours = vec![0.0_f64; candidates.len()];
        step_hours[root_step_idx] = root_h;
        let mut avail = start.stock.clone();

        for i in (0..candidates.len()).rev() {
            let h_i = step_hours[i];
            if h_i <= 1e-9 {
                continue;
            }
            let step = &candidates[i];
            let fp = &fast_profiles[i];
            let shop_supplied = start.offers.supplies(&step.node_path_key);
            for (id, &n) in &fp.start_reserve {
                let held = avail.get(id).copied().unwrap_or(0.0);
                if held + 1e-9 < n as f64
                    && find_producer(i, id).is_none()
                    && !passive_supplied.contains(id)
                    && !(shop_supplied && start.offers.provides(id))
                {
                    return None;
                }
            }
            let halting_direct = fp
                .consumed_ing_per_hr
                .iter()
                .map(|(id, &r)| (id.as_str(), r * h_i))
                .chain(
                    fp.consumed_deplete_per_hr
                        .iter()
                        .filter(|(id, _)| {
                            is_halting_deplete_consumable(
                                catalog,
                                Some(start.profile),
                                &step.target,
                                &step.loadout,
                                id,
                                preview_locked,
                            )
                        })
                        .map(|(id, &r)| (id.as_str(), r * h_i)),
                );
            let optional_direct = fp
                .consumed_deplete_per_hr
                .iter()
                .filter(|(id, _)| {
                    !is_halting_deplete_consumable(
                        catalog,
                        Some(start.profile),
                        &step.target,
                        &step.loadout,
                        id,
                        preview_locked,
                    )
                })
                .map(|(id, &r)| (id.as_str(), r * h_i));
            let currencies = &start.profile.owned_pool.currencies;
            let expand = |items: Vec<(&str, f64)>, inv: &mut BTreeMap<String, f64>| {
                if shop_supplied {
                    start.offers.upstream_amounts(items, Some(inv), currencies)
                } else {
                    let mut out = BTreeMap::new();
                    for (id, qty) in items {
                        if qty > 1e-9 {
                            let key = shop::gp_key(currencies, id);
                            *out.entry(key.to_owned()).or_default() += qty;
                        }
                    }
                    out
                }
            };
            let halting_reqs = expand(halting_direct.collect(), &mut avail);
            let optional_reqs = expand(optional_direct.collect(), &mut avail);
            for (is_halting, reqs) in [(true, halting_reqs), (false, optional_reqs)] {
                for (iid, needed) in reqs {
                    if needed <= 1e-9 {
                        continue;
                    }
                    let held = avail.entry(iid.clone()).or_default();
                    let used = needed.min(*held);
                    *held -= used;
                    let shortfall = needed - used;
                    if shortfall <= 1e-9 {
                        continue;
                    }
                    if let Some(u) = find_producer(i, &iid) {
                        let prod_rate = fast_profiles[u].produced_per_hr[&iid];
                        step_hours[u] += shortfall / prod_rate;
                    } else if is_halting && !passive_supplied.contains(&iid) {
                        return None;
                    }
                }
            }
        }
        Some(step_hours)
    };

    // Confirm an upstream chain exists at all before balancing against bank stock.
    let mut lo = 0.0_f64;
    let mut hi = total_hours;
    let mut feasible = false;
    let mut lo_hours = None;
    for _ in 0..36 {
        let mid = 0.5 * (lo + hi);
        if let Some(hours) = required_hours(mid)
            && hours.iter().sum::<f64>() <= total_hours + 1e-9
        {
            lo = mid;
            lo_hours = Some(hours);
            feasible = true;
        } else {
            hi = mid;
        }
    }
    if !feasible || lo <= 1e-6 {
        return None;
    }
    let mut step_hours = lo_hours?;
    let used_sum: f64 = step_hours.iter().sum();
    if !used_sum.is_finite() || used_sum <= 1e-9 {
        return None;
    }
    let slack = (total_hours - used_sum).max(0.0);
    if slack > 1e-6 {
        // An unproducible external supply capped root time; put spare time into
        // an unbounded upstream step so the cycle does not stall.
        let filler = (0..candidates.len())
            .find(|&i| i != root_step_idx && !candidates[i].is_input_bounded && step_hours[i] > 0.0)
            .or_else(|| {
                (0..candidates.len())
                    .find(|&i| i != root_step_idx && !candidates[i].is_input_bounded)
            });
        if let Some(idx) = filler {
            step_hours[idx] += slack;
        }
    }

    let mut raw_blocks: Vec<(usize, f64)> = step_hours
        .iter()
        .enumerate()
        .filter_map(|(idx, &h)| (h > 1e-6).then_some((idx, h)))
        .collect();
    if raw_blocks.len() < 2 || !raw_blocks.iter().any(|(idx, _)| *idx == root_step_idx) {
        return None;
    }

    let kept_sum: f64 = raw_blocks.iter().map(|(_, h)| *h).sum();
    if kept_sum <= 1e-9 {
        return None;
    }
    if (kept_sum - total_hours).abs() > 1e-6 {
        let scale = total_hours / kept_sum;
        for (_, h) in &mut raw_blocks {
            *h *= scale;
        }
    }
    let blocks = raw_blocks.iter().map(|(_, h)| *h).collect();
    let indices = raw_blocks.iter().map(|(i, _)| *i).collect();
    Some((blocks, indices))
}

/// Auto-balances a supply-chain [`ChainRequest`] across an [`AfkSchedule`] (e.g., `24h` or
/// `[6h, 6h, 12h]`), placing long/self-sufficient steps into long blocks and input-bounded crafting
/// steps into shorter blocks after upstream replenishment, while aligning non-automated
/// Farming/Ranching harvests to check-in boundaries.
pub(crate) fn optimize_afk_schedule_for_chain(
    runner: &SimRunner,
    req: &ChainRequest,
    schedule: &AfkSchedule,
    token: &SimJobToken,
) -> Result<AfkScheduleReport, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    let mut sched_req = req.clone();
    sched_req.afk_schedule = Some(schedule.clone());
    let sanitized: Option<PlayerProfile> = sched_req
        .no_bank_consumables
        .then(|| crate::chain::sanitize_profile_for_no_bank(runner.catalog(), &sched_req.profile));
    let checkout_profile = sanitized.as_ref().unwrap_or(&sched_req.profile);
    let probes = runner
        .cache()
        .prices
        .checkout_ref(runner.catalog(), checkout_profile, token);
    let plan = resolve_dag_plan_with_probes(
        runner.catalog(),
        &sched_req,
        Some(runner.cache()),
        Some(&probes),
    )
    .map_err(SimError::InvalidTarget)?;
    optimize_afk_schedule_for_plan(runner, &sched_req, &plan, schedule, true, token)
}

type ScheduleStock = BTreeMap<String, u64>;

/// Keep exact timestamps for ordinary schedules. Bound stochastic replays for
/// unusually dense streams by releasing batches on their last actual delivery.
fn continuous_passive_credits(
    arrivals: &[(f64, String, u64)],
    profiles: &[FastStepProfile],
) -> Vec<(f64, ScheduleStock)> {
    let mut credits = Vec::new();
    let mut by_item = BTreeMap::<_, Vec<_>>::new();
    for (time, id, qty) in arrivals {
        if profiles.iter().any(|p| p.uses(id)) {
            by_item.entry(id).or_default().push((*time, *qty));
        }
    }
    for (id, events) in by_item {
        let batch = events.len().div_ceil(512);
        for group in events[..1].chunks(1).chain(events[1..].chunks(batch)) {
            let qty = group.iter().fold(0u64, |sum, e| sum.saturating_add(e.1));
            credits.push((
                group.last().unwrap().0,
                ScheduleStock::from([(id.clone(), qty)]),
            ));
        }
    }
    credits.sort_by(|a, b| a.0.total_cmp(&b.0));
    credits
}

impl FastStepProfile {
    fn uses(&self, id: &str) -> bool {
        self.consumed_ing_per_hr.contains_key(id)
            || self.consumed_deplete_per_hr.contains_key(id)
            || self.start_reserve.contains_key(id)
            || self
                .upstream_rates
                .as_ref()
                .is_some_and(|r| r.contains_key(id))
    }
}

/// Evaluates and auto-balances an already-resolved [`ResolvedDagPlan`] across an [`AfkSchedule`]
/// without repeating DAG resolution (reused by `SimRunner::evaluate_ranking_candidate`).
pub(crate) fn optimize_afk_schedule_for_plan(
    runner: &SimRunner,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    schedule: &AfkSchedule,
    validate_supplies: bool,
    token: &SimJobToken,
) -> Result<AfkScheduleReport, SimError> {
    let catalog = runner.catalog().as_ref();
    let cache = Some(runner.cache().as_ref());
    let validate =
        (validate_supplies && !schedule.is_continuous() && !req.preview_locked).then_some(runner);
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
    let root = &plan.nodes[plan.root_idx];
    if !req.preview_locked && !root.requirement_status.is_unlocked() {
        return Err(SimError::InvalidTarget(format!(
            "{} is locked for the current profile",
            root.display_name
        )));
    }

    let mut blocks = schedule_blocks(schedule)?;
    let mut cycle_hours: f64 = blocks.iter().sum();
    let offline_cap = effective_offline_cap_hours(schedule, &req.profile);
    let max_block = blocks.iter().copied().fold(0.0_f64, f64::max);

    let (candidates, explicit_root_idx, shop_items) =
        extract_schedule_candidates(catalog, plan, max_block, req.preview_locked);
    let offers = Offers::new(catalog, plan, req);
    let trials = req.stage1_trials.clamp(8, 24);
    let mut base = CycleState::new(
        catalog,
        &plan.active_working_profile,
        &candidates,
        req.preview_locked,
    );
    base.profile.afk_schedule = schedule.clone();
    if candidates.is_empty() {
        let run = ProductionRun {
            catalog,
            req,
            plan,
            schedule,
            offers: &offers,
            profiles: &[],
        };
        let state = run.prepare(base, cycle_hours, trials, token)?;
        let mut xp = BTreeMap::new();
        let (passive_wall_hours_aligned, gp) = state.production_totals(&mut xp);
        let scale = 24. / cycle_hours;
        for amount in xp.values_mut() {
            *amount *= scale;
        }
        let total = xp.values().sum();
        return Ok(AfkScheduleReport {
            schedule: schedule.clone(),
            offline_cap_hours: offline_cap,
            cycle_hours,
            passive_wall_hours_aligned,
            true_total_xp_per_day: total,
            true_xp_per_day: resolve_target_skill_xp(
                catalog,
                &xp,
                plan.target_skill_id.as_deref(),
                total,
            ),
            xp_by_skill_per_day: xp,
            true_net_gp_per_day: (gp + state.mean_trade_value()) * scale,
            shop_orders: state.orders(),
            ..AfkScheduleReport::default()
        });
    }

    let root_step_idx = explicit_root_idx.unwrap_or_else(|| candidates.len() - 1);
    let passive_root =
        source_kind_to_passive_target(&root.source_kind, Some(&root.item_id)).is_some();
    let probe = StepProbeOptions {
        preview_locked: req.preview_locked,
        measure_craft: schedule.is_continuous()
            && plan.nodes.iter().any(|node| {
                source_kind_to_passive_target(&node.source_kind, Some(&node.item_id)).is_some()
            }),
        max_probe_hours: max_block.clamp(24.0, 48.0),
    };
    let fast_profiles: Vec<FastStepProfile> = candidates
        .par_iter()
        .map(|c| {
            let mut profile = profile_step_fast(
                catalog,
                &plan.active_working_profile,
                c,
                &shop_items,
                probe,
                cache,
                token,
            )?;
            if offers.supplies(&c.node_path_key) {
                profile.upstream_rates =
                    Some(offers.upstream_rates(
                        &profile,
                        &plan.active_working_profile.owned_pool.currencies,
                    ));
            }
            Ok(profile)
        })
        .collect::<Result<Vec<_>, SimError>>()?;

    // For a single-window check-in (e.g., "once a day = 24h") on a multi-step supply chain where
    // the root target stalls without upstream replenishment, expand to a 2-window alternating
    // cycle (`[hours, hours]`) so Window 1 gathers/smelts and Window 2 crafts the target instead
    // of locking 100% of the day into an upstream step with 0 target-skill XP/day.
    if matches!(schedule, AfkSchedule::SingleWindow { .. })
        && blocks.len() == 1
        && (candidates.len() >= 2 || passive_root)
    {
        let single_root_eval = fast_evaluate_assignment(
            catalog,
            &blocks,
            offline_cap,
            &candidates,
            &fast_profiles,
            &FastStart::new(&base, &offers),
            &[],
            &[root_step_idx],
            root_step_idx,
            plan.target_skill_id.as_deref(),
            req.preview_locked,
        );
        let needs_delivery = passive_root
            && source_direct_costs(catalog, &root.source_kind)
                .items
                .iter()
                .any(|item| {
                    base.inventory.get(&item.item_id).copied().unwrap_or(0)
                        < item.quantity.max(0) as u64
                        && fast_profiles
                            .iter()
                            .any(|p| p.produced_per_hr.contains_key(&item.item_id))
                });
        let cap_waste = offline_cap.map_or(0.0, |c| (blocks[0] - c).max(0.0));
        if single_root_eval.idle_waste > cap_waste + 1e-3 || needs_delivery {
            let win_h = blocks[0];
            blocks = vec![win_h, win_h];
            cycle_hours = blocks.iter().sum();
        }
    }

    // Reserve finite passive inputs against the same initial stock the active
    // blocks use, and grant the products only after simulated harvest.
    let run = ProductionRun {
        catalog,
        req,
        plan,
        schedule,
        offers: &offers,
        profiles: &fast_profiles,
    };
    let draws = run.prepare(base, cycle_hours, trials, token)?;
    let initial = &draws.states[0];
    let passive_arrivals = &initial.passive.deliveries;
    // A passive step breaks the direct producer/consumer link used by
    // fast scoring. Try a bulk handoff when a single idle allocation can
    // be started by an upstream active assignment.
    let mut passive_nodes = plan.nodes.iter().filter_map(|node| {
        source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
            .map(|target| (node, target))
    });
    let prep = passive_nodes.next().and_then(|(node, target)| {
        if passive_nodes.next().is_some()
            || !passive_arrivals.is_empty()
            || !(passive_root || fast_profiles[root_step_idx].uses(&node.item_id))
            || matches!(target, crate::passive::PassiveTarget::Ranching { .. })
        {
            return None;
        }
        let costs = source_direct_costs(catalog, &node.source_kind);
        (0..root_step_idx + usize::from(passive_root)).find(|&idx| {
            costs.items.iter().any(|cost| {
                initial.inventory.get(&cost.item_id).copied().unwrap_or(0)
                    < cost.quantity.max(0) as u64
                    && fast_profiles[idx]
                        .produced_per_hr
                        .contains_key(&cost.item_id)
            })
        })
    });
    let mut passive_after_block = vec![BTreeMap::<String, u64>::new(); blocks.len()];
    let mut passive_supplied = BTreeSet::<String>::new();
    let mut start = FastStart::new(initial, &offers);
    let block_end_times: Vec<_> = blocks
        .iter()
        .scan(0.0, |end, &hours| {
            *end += hours;
            Some(*end)
        })
        .collect();
    for (time, batch) in passive_arrivals.iter() {
        passive_supplied.extend(batch.keys().cloned());
        if *time <= 1e-8 {
            for (iid, &qty) in batch {
                if qty > 0 {
                    *start.stock.entry(iid.clone()).or_default() += qty as f64;
                }
            }
            continue;
        }
        let idx = block_end_times.partition_point(|end| *end < *time - 1e-8);
        if let Some(credits) = passive_after_block.get_mut(idx) {
            crate::stock::add(credits, batch);
        }
    }

    // Naive unbalanced baseline: starts with the root target immediately and places it into the
    // longest block too (without packing unlimited upstream gathering into the longest block).
    let non_root_indices: Vec<usize> = (0..candidates.len())
        .filter(|&i| i != root_step_idx)
        .collect();
    let naive_indices: Vec<usize> = if non_root_indices.is_empty() {
        vec![root_step_idx; blocks.len()]
    } else {
        let longest_idx = blocks
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map_or(blocks.len() - 1, |(i, _)| i);
        let mut v = vec![non_root_indices[0]; blocks.len()];
        for (i, slot) in v.iter_mut().enumerate() {
            if i == longest_idx || i == 0 {
                *slot = root_step_idx;
            } else {
                *slot = non_root_indices[(i - 1) % non_root_indices.len()];
            }
        }
        v
    };

    // Search for the optimal block assignment!
    let multi_step = candidates.len() >= 2;
    let best_blocks = blocks.clone();
    let mut best_indices = naive_indices.clone();

    let m = candidates.len();
    let k = blocks.len();
    let total_combos = m.saturating_pow(k as u32);
    let between_blocks_passive = if schedule.is_continuous() {
        &[][..]
    } else {
        passive_after_block.as_slice()
    };

    // In Continuous mode with a multi-step supply chain, also evaluate a bank-aware proportional
    // split alongside the single-activity search so funded stock and missing supplies both compete.
    let continuous_split = if schedule.is_continuous() && multi_step {
        compute_continuous_balanced_blocks(
            catalog,
            &candidates,
            &fast_profiles,
            &start,
            &passive_supplied,
            root_step_idx,
            cycle_hours,
            req.preview_locked,
        )
    } else {
        None
    };

    if total_combos <= 1_024 {
        // Exact exhaustive enumeration over all `m^k` assignments (sub-millisecond via FastStepProfile!)
        let mut cur = vec![0usize; k];
        let mut best_score = None;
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
                &start,
                between_blocks_passive,
                &cur,
                root_step_idx,
                plan.target_skill_id.as_deref(),
                req.preview_locked,
            );
            let sc = score_fast_plan(&eval, req, passive_root);
            if best_score.as_ref().is_none_or(|best| sc > *best) {
                best_score = Some(sc);
                best_indices.clone_from(&cur);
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
        let mut best_score = score_fast_plan(
            &fast_evaluate_assignment(
                catalog,
                &blocks,
                offline_cap,
                &candidates,
                &fast_profiles,
                &start,
                between_blocks_passive,
                &cur,
                root_step_idx,
                plan.target_skill_id.as_deref(),
                req.preview_locked,
            ),
            req,
            passive_root,
        );

        for _pass in 0..3 {
            let mut improved = false;
            for pos in 0..k {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                for cand_i in 0..m {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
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
                            &start,
                            between_blocks_passive,
                            &cur,
                            root_step_idx,
                            plan.target_skill_id.as_deref(),
                            req.preview_locked,
                        ),
                        req,
                        passive_root,
                    );
                    if sc > best_score {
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

    let eval_plan_with_shop = |eval_blocks: &[f64],
                               indices: &[usize],
                               seed_offset: u64|
     -> Result<AfkScheduleEvaluation, SimError> {
        let eval_cycle_hours: f64 = eval_blocks.iter().sum();
        let mut state = draws.clone();
        let mut block_reports = Vec::with_capacity(eval_blocks.len());
        let mut all_warnings = Vec::new();
        let mut total_active = 0.0;
        let mut total_idle = 0.0;
        let mut total_net_gp = 0.0;
        let mut xp_by_skill_cycle: BTreeMap<String, f64> = BTreeMap::new();
        let mut max_death_prob = 0.0_f64;

        let mut clock = 0.;
        state.release(0.);
        let mut preparation = validate.map(|_| {
            state.states[0].sync_balances();
            Preparation {
                bank: state.states[0].profile.clone(),
                incomplete: false,
            }
        });
        let mut pending_prep = prep;
        for (&hours, &step_idx) in eval_blocks.iter().zip(indices) {
            let end = clock + hours;
            while clock < end - 1e-9 {
                let boundary = if schedule.is_continuous() {
                    state.boundary(clock, end, &fast_profiles[step_idx])
                } else {
                    end
                };
                let blk_h = boundary - clock;
                clock = boundary;
                let b_idx = block_reports.len();
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                if blk_h <= 1e-8 {
                    state.release(clock);
                    continue;
                }
                let effective_cap = offline_cap.map_or(blk_h, |c| blk_h.min(c));
                let offline_cap_waste = (blk_h - effective_cap).max(0.0);
                let blk = simulate_single_block(
                    catalog,
                    &mut state,
                    b_idx,
                    blk_h,
                    effective_cap,
                    offline_cap_waste,
                    &candidates[step_idx],
                    &offers,
                    validate.zip(preparation.as_mut()),
                    req.preview_locked,
                    clock < eval_cycle_hours - 1e-9,
                    req.seed
                        .wrapping_add(seed_offset)
                        .wrapping_add((b_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                    cache,
                    token,
                )?;
                state.release(clock);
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
            if pending_prep == Some(step_idx)
                && end < eval_cycle_hours - 1e-9
                && run.handoff(&mut state, end, eval_cycle_hours)
            {
                pending_prep = None;
            }
        }

        let (passive_wall_hours_aligned, passive_gp) =
            state.production_totals(&mut xp_by_skill_cycle);
        total_net_gp += passive_gp;
        let day_scale = if eval_cycle_hours > 1e-9 {
            24.0 / eval_cycle_hours
        } else {
            1.0
        };
        let total_xp_cycle: f64 = xp_by_skill_cycle.values().sum();
        let target_xp_cycle = resolve_target_skill_xp(
            catalog,
            &xp_by_skill_cycle,
            plan.target_skill_id.as_deref(),
            total_xp_cycle,
        );

        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        Ok(AfkScheduleEvaluation {
            blocks: block_reports,
            cycle_hours: eval_cycle_hours,
            total_active_hours: total_active,
            total_idle_waste_hours: total_idle,
            idle_waste_fraction: if eval_cycle_hours > 1e-9 {
                (total_idle / eval_cycle_hours).clamp(0.0, 1.0)
            } else {
                0.0
            },
            true_target_xp_per_day: target_xp_cycle * day_scale,
            true_total_xp_per_day: total_xp_cycle * day_scale,
            true_net_gp_per_day: (total_net_gp + state.mean_trade_value()) * day_scale,
            xp_by_skill_per_day: xp_by_skill_cycle
                .into_iter()
                .map(|(k, v)| (k, v * day_scale))
                .collect(),
            passive_wall_hours_aligned,
            p90_shortfall_warnings: all_warnings,
            shop_orders: state.orders(),
            max_death_probability: max_death_prob,
        })
    };

    let mut initial_plans: Vec<(&[f64], &[usize])> = vec![(&blocks, &naive_indices)];
    let has_best = best_blocks != blocks || best_indices != naive_indices;
    if has_best {
        initial_plans.push((&best_blocks, &best_indices));
    }
    if let Some((ref cont_blocks, ref cont_indices)) = continuous_split {
        initial_plans.push((cont_blocks, cont_indices));
    }
    let initial_evals: Vec<AfkScheduleEvaluation> = initial_plans
        .par_iter()
        .map(|(eb, idx)| eval_plan_with_shop(eb, idx, 0))
        .collect::<Result<Vec<_>, SimError>>()?;
    let mut eval_iter = initial_evals.into_iter();
    let baseline_eval = eval_iter.next().unwrap();
    let rank = |eval: &AfkScheduleEvaluation| {
        scoring::rank(
            eval,
            req,
            explicit_root_idx.map(|i| &candidates[i]),
            catalog,
            plan.target_skill_id.as_deref(),
        )
    };
    let mut best_eval = baseline_eval.clone();
    for candidate in eval_iter {
        if rank(&candidate) > rank(&best_eval) {
            best_eval = candidate;
        }
    }
    if let Some(upstream) = prep {
        // Keep one assignment per offline window. Middle windows allow
        // passive processing and manual collection before crafting.
        let mut handoffs = Vec::new();
        if schedule.is_continuous() {
            handoffs.push((vec![cycle_hours / 2.; 2], vec![upstream, root_step_idx]));
            let up_rate = fast_profiles[upstream].completed_actions_per_hr;
            if up_rate > 1e-9 {
                let first_unit = 1.0 / up_rate;
                if first_unit > cycle_hours / 2.0 + 1e-6 && first_unit < cycle_hours - 1e-3 {
                    handoffs.push((
                        vec![first_unit, cycle_hours - first_unit],
                        vec![upstream, root_step_idx],
                    ));
                }
            }
        } else if blocks.len() >= 3 {
            let max_prep = blocks.len().min(8);
            for prep_len in 2..max_prep {
                let mut indices = vec![root_step_idx; blocks.len()];
                indices[..prep_len].fill(upstream);
                handoffs.push((blocks.clone(), indices));
            }
            if max_prep < blocks.len() {
                let mut indices = vec![upstream; blocks.len()];
                *indices.last_mut().unwrap() = root_step_idx;
                handoffs.push((blocks.clone(), indices));
            }
        }
        let handoff_evals: Vec<AfkScheduleEvaluation> = handoffs
            .par_iter()
            .map(|(hours, indices)| eval_plan_with_shop(hours, indices, 0))
            .collect::<Result<Vec<_>, SimError>>()?;
        for candidate in handoff_evals {
            if rank(&candidate) > rank(&best_eval) {
                best_eval = candidate;
            }
        }
    }
    let idle_waste_saved_hours =
        baseline_eval.total_idle_waste_hours - best_eval.total_idle_waste_hours;
    let xp_per_day_gain = best_eval.true_target_xp_per_day - baseline_eval.true_target_xp_per_day;
    let total_xp_per_day_gain =
        best_eval.true_total_xp_per_day - baseline_eval.true_total_xp_per_day;
    let net_gp_per_day_gain = best_eval.true_net_gp_per_day - baseline_eval.true_net_gp_per_day;

    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }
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
        passive_wall_hours_aligned: best_eval.passive_wall_hours_aligned,
        p90_shortfall_warnings: best_eval.p90_shortfall_warnings,
        shop_orders: best_eval.shop_orders,
        max_death_probability: best_eval.max_death_probability,
        baseline_evaluation: Some(baseline_eval),
        idle_waste_saved_hours,
        xp_per_day_gain,
        total_xp_per_day_gain,
        net_gp_per_day_gain,
    })
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    #[test]
    fn dense_streams_keep_first_timestamp_and_never_borrow_stock() {
        let mut craft = FastStepProfile::default();
        craft.consumed_ing_per_hr.insert("Flour".into(), 1.);
        let events: Vec<_> = (1..=10_000)
            .map(|i| (i as f64, "Flour".into(), 1))
            .collect();
        let credits = continuous_passive_credits(&events, &[craft]);
        assert!(credits.len() <= 513);
        assert_eq!(credits[0].0, 1.);
        let mut total = 0;
        for (time, qty) in credits {
            total += qty["Flour"];
            assert_eq!(total, time as u64);
        }
        assert_eq!(total, 10_000);
    }

    #[test]
    fn unrelated_arrivals_do_not_restart_work_and_reach_the_next_assignment_once() {
        let mut craft = FastStepProfile::default();
        craft.consumed_ing_per_hr.insert("Flour".into(), 2.0);
        let arrivals =
            [0.25, 0.75, 1.5].map(|hour| (hour, ScheduleStock::from([("Flour".into(), 1)])));
        let mut state = Ledgers::new(
            CycleState::new(
                &GameCatalog::default(),
                &PlayerProfile::default(),
                &[],
                false,
            ),
            1,
        );
        state.states[0].passive.deliveries = arrivals.into();
        let time = state.boundary(0., 1., &FastStepProfile::default());
        assert_eq!(time, 1.);
        state.release(time);
        assert_eq!(state.states[0].inventory["Flour"], 2);
        let time = state.boundary(time, 2., &craft);
        assert_eq!(time, 1.5);
        state.release(time);
        state.release(2.);
        assert_eq!(state.states[0].inventory["Flour"], 3);
    }
}

#[cfg(test)]
mod wave3b_unit_tests {
    use super::*;
    use mi2_data::{
        Currency, CurrencyQty, Item, ItemCapabilities, ItemQty, Skill, WoodcuttingRecipe,
    };

    fn mini_wc_catalog() -> GameCatalog {
        let mut c = GameCatalog::default();
        c.skills.insert(
            "MelvorBase:Woodcutting".into(),
            Skill {
                id: "MelvorBase:Woodcutting".into(),
                display_name: "Woodcutting".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        c.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "Gold Pieces".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        c.items.insert(
            "i:OakLog".into(),
            Item {
                id: "i:OakLog".into(),
                display_name: "Oak Log".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 5,
                },
                capabilities: ItemCapabilities::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        c.woodcutting_recipes.insert(
            "wc:Oak".into(),
            WoodcuttingRecipe {
                id: "wc:Oak".into(),
                display_name: "Oak".into(),
                icon: String::new(),
                category: Some("MelvorBase:Trees".into()),
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2000.0,
                product: ItemQty {
                    item_id: "i:OakLog".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
        c
    }

    #[test]
    fn chain10_extract_schedule_candidates_keeps_distinct_paths_and_modes() {
        let catalog = mini_wc_catalog();
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Woodcutting", 10);
        let req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "i:OakLog".into(),
            },
        );
        let mut plan =
            crate::chain::resolve_dag_plan(&catalog, &req, None).expect("resolve oak plan");
        let root_idx = plan.root_idx;
        let mut distinct = plan.nodes[root_idx].clone();
        distinct.idx = plan.nodes.len();
        distinct.parent_idx = Some(root_idx);
        distinct.node_path_key = "alt/path".into();
        distinct.artisan_reward_mode_id = Some("mode:Alt".into());
        distinct.children.clear();
        let mut duplicate = distinct.clone();
        duplicate.idx = plan.nodes.len() + 1;
        let d_idx = distinct.idx;
        let dup_idx = duplicate.idx;
        plan.nodes.push(distinct);
        plan.nodes.push(duplicate);
        plan.nodes[root_idx].children.push(d_idx);
        plan.nodes[root_idx].children.push(dup_idx);

        let (cands, root_cand_idx, _) = extract_schedule_candidates(&catalog, &plan, 24.0, false);
        assert_eq!(
            cands.len(),
            2,
            "distinct node_path_key/mode must not collapse, while identical duplicate must collapse: {cands:?}"
        );
        assert!(root_cand_idx.is_some());
    }

    #[test]
    fn sch6_continuous_balanced_blocks_preserves_short_sub_3min_step() {
        let catalog = mini_wc_catalog();
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Woodcutting", 10);
        let req = ChainRequest::new(
            profile.clone(),
            ChainTarget::Item {
                item_id: "i:OakLog".into(),
            },
        );
        let plan = crate::chain::resolve_dag_plan(&catalog, &req, None).expect("resolve oak plan");
        let offers = Offers::new(&catalog, &plan, &req);
        let state = CycleState::new(&catalog, &profile, &[], false);
        let start = FastStart::new(&state, &offers);
        let candidates = vec![
            ScheduleStepCandidate {
                node_path_key: "producer".into(),
                item_id: "i:OakLog".into(),
                activity_label: "Producer".into(),
                target: ChainTarget::Item {
                    item_id: "i:OakLog".into(),
                },
                loadout: SkillLoadout::default(),
                is_input_bounded: false,
            },
            ScheduleStepCandidate {
                node_path_key: "consumer".into(),
                item_id: "i:OakLog".into(),
                activity_label: "Consumer".into(),
                target: ChainTarget::Item {
                    item_id: "i:OakLog".into(),
                },
                loadout: SkillLoadout::default(),
                is_input_bounded: true,
            },
        ];
        let mut prod = FastStepProfile::default();
        prod.produced_per_hr.insert("i:OakLog".into(), 100.0);
        let mut cons = FastStepProfile::default();
        cons.consumed_ing_per_hr.insert("i:OakLog".into(), 1.0);
        let fast_profiles = vec![prod, cons];

        let (blocks, indices) = compute_continuous_balanced_blocks(
            &catalog,
            &candidates,
            &fast_profiles,
            &start,
            &BTreeSet::new(),
            1,
            1.0,
            false,
        )
        .expect("sub-0.05h upstream producer must be retained");
        assert_eq!(indices, vec![0, 1]);
        assert!(
            blocks[0] > 1e-6 && blocks[0] < 0.05,
            "expected short <0.05h producer block (~0.0099h), got {:?}",
            blocks
        );
    }
}
