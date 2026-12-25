//! Concurrent Passive Lane engine (Farming, Ranching, Grain Mill) with
//! proactive active-lane supply lookahead.
//!
//! Runs in lockstep with the Active Lane clock:
//! - Preserves existing planted plots and housed animals from the imported `.sav`.
//! - Projects seed, compost, grain, feed, and treat consumption over each
//!   upcoming active window so the Active Lane proactively replenishes passive
//!   inputs before plots/enclosures can starve.
//! - Credits real simulated harvests, byproducts, and Farming/Ranching XP into
//!   the shared `Ledger` bank so downstream Herblore/Cooking/Crafting phases
//!   consume genuine harvested stock.

use std::collections::BTreeMap;

use mi2_data::GameCatalog;
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::evaluate_requirements;
use rand_xoshiro::Xoshiro256PlusPlus;

use super::PassiveDirective;
use super::lp::LpSolution;
use super::matrix::{
    ActivityKind, ActivityMatrix, ColumnAction, PassiveLane, PassiveSlotBucket,
    count_passive_bucket_slots, passive_target_bucket,
};
use crate::passive::{
    PassiveDemand, PassiveTarget, RanchContinuation, simulate_passive_goal_at, training_slots,
};
use crate::planner::ledger::Ledger;
use crate::runner::SimJobToken;
use crate::skills::{standard_level_from_xp, standard_xp_for_level};

const ALIVE: &str = "MelvorBase:RanchingAnimalTimeSpentAliveStatistic";

/// Verify BOTH parent-skill unlock requirements (`Farming` / `Ranching`) AND the full
/// effective recipe/animal requirements (`effective_farming_recipe_requirements`,
/// `effective_ranching_animal_requirements`, `effective_grain_mill_recipe_requirements`)
/// against the live `profile` so Stage 3 never executes a quest-, shop-, category-, or
/// cross-skill-locked passive target!
pub(crate) fn passive_target_unlocked(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &PassiveTarget,
) -> bool {
    let parent_sid = match target {
        PassiveTarget::Farming { .. } | PassiveTarget::GrainMill { .. } => "MelvorBase:Farming",
        PassiveTarget::Ranching { .. } => "MelvorBase:Ranching",
    };
    if let Some(sk) = catalog.skills.get(parent_sid)
        && !evaluate_requirements(&sk.requirements, profile, catalog).is_unlocked()
    {
        return false;
    }
    match target {
        PassiveTarget::Farming { recipe_id } => {
            catalog.farming_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_farming_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        PassiveTarget::Ranching { animal_id, .. } => {
            catalog.ranching_animals.get(animal_id).is_some_and(|a| {
                evaluate_requirements(
                    &catalog.effective_ranching_animal_requirements(a),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
        PassiveTarget::GrainMill { recipe_id } => {
            catalog.grain_mill_recipes.get(recipe_id).is_some_and(|r| {
                evaluate_requirements(
                    &catalog.effective_grain_mill_recipe_requirements(r),
                    profile,
                    catalog,
                )
                .is_unlocked()
            })
        }
    }
}

#[derive(Clone, Debug)]
struct LaneAssignment {
    bucket: PassiveSlotBucket,
    skill_id: String,
    min_level_required: u32,
    activity_id: String,
    label: String,
    target: PassiveTarget,
    remaining_slot_hours: f64,
    /// Accumulated wall-clock hours waiting for a full growth/product cycle (F5: no free sub-unit XP).
    pending_wall_hours: f64,
    inputs_per_slot_hr: BTreeMap<String, f64>,
}

#[derive(Clone, Debug)]
struct PassiveTemplate {
    min_level_required: u32,
    activity_id: String,
    label: String,
    target: PassiveTarget,
    xp_per_slot_hr: f64,
    inputs_per_slot_hr: BTreeMap<String, f64>,
}

#[derive(Debug)]
enum PassiveChunkOutcome {
    Completed(PassiveDirective),
    SubCycleWait,
    StarvedOrBlocked,
}

/// Stateful concurrent passive simulator running alongside the Active Lane.
#[derive(Clone, Debug, Default)]
pub struct PassiveLaneEngine {
    assignments: Vec<LaneAssignment>,
    /// Target skill levels so Farming / Ranching keep leveling seamlessly across epochs
    /// instead of sitting idle whenever an LP epoch finishes or awaits a higher level.
    target_levels: BTreeMap<String, u32>,
    /// All probed passive columns per concrete slot bucket sorted by descending XP/slot-hr,
    /// used to bridge level gaps or continue training targeted passive skills to target level.
    templates: BTreeMap<PassiveSlotBucket, Vec<PassiveTemplate>>,
    /// Accumulated wall-clock hours per concrete slot bucket for continuous fallback training.
    fallback_pending_wall_h: BTreeMap<PassiveSlotBucket, f64>,
    /// Stateful Ranching continuation carried across passive chunks & Farming harvests.
    pub(crate) ranching: RanchContinuation,
    /// Cumulative items harvested by the passive lane (tracked as newly produced).
    pub harvested_items: BTreeMap<String, u64>,
    /// Cumulative supplies consumed by the passive lane.
    pub consumed_supplies: BTreeMap<String, u64>,
}

impl PassiveLaneEngine {
    fn lane_skill_id(lane: PassiveLane) -> &'static str {
        match lane {
            PassiveLane::Farming => "MelvorBase:Farming",
            PassiveLane::Ranching => "MelvorBase:Ranching",
            PassiveLane::GrainMill => "MelvorBase:Farming",
        }
    }

    fn fallback_bucket(lane: PassiveLane) -> PassiveSlotBucket {
        match lane {
            PassiveLane::Farming => PassiveSlotBucket::FarmingCategory(String::new()),
            PassiveLane::Ranching => PassiveSlotBucket::RanchingFamily(String::new()),
            PassiveLane::GrainMill => PassiveSlotBucket::GrainMill,
        }
    }

    /// Initialize from the LP's passive column allocations and full passive catalog templates.
    pub fn from_lp(catalog: &GameCatalog, matrix: &ActivityMatrix, sol: &LpSolution) -> Self {
        let mut assignments = Vec::new();
        for &(col_idx, slot_hours) in &sol.column_allocations {
            if slot_hours <= 1e-4 {
                continue;
            }
            let col = &matrix.columns[col_idx];
            if let (ActivityKind::Passive(lane), ColumnAction::Passive { target, .. }) =
                (col.kind, &col.action)
            {
                let bucket = col
                    .passive_bucket
                    .clone()
                    .or_else(|| passive_target_bucket(catalog, target))
                    .unwrap_or_else(|| Self::fallback_bucket(lane));
                assignments.push(LaneAssignment {
                    bucket,
                    skill_id: target.skill_id().to_string(),
                    min_level_required: col.min_level_required,
                    activity_id: col.id.clone(),
                    label: col.label.clone(),
                    target: target.clone(),
                    remaining_slot_hours: slot_hours,
                    pending_wall_hours: 0.0,
                    inputs_per_slot_hr: col.inputs_per_unit.clone(),
                });
            }
        }
        // Sort assignments by min_level_required ascending so lower-epoch passive crops/animals
        // execute first and unlock higher-epoch assignments!
        assignments.sort_by(|a, b| {
            a.min_level_required
                .cmp(&b.min_level_required)
                .then_with(|| a.activity_id.cmp(&b.activity_id))
        });

        // Build per-bucket deduplicated templates from all probed passive columns in `matrix`
        // (merging multi-epoch duplicates of the same crop/animal so top-N replenishment and
        // live XP/hr selection consider every unique unlocked crop/animal rather than repeating
        // one species across 6 epochs!).
        let mut dedup: BTreeMap<(PassiveSlotBucket, String), PassiveTemplate> = BTreeMap::new();
        for col in &matrix.columns {
            if let (ActivityKind::Passive(lane), ColumnAction::Passive { target, .. }) =
                (col.kind, &col.action)
            {
                let sid = target.skill_id().to_string();
                let xp = col.xp_per_unit.get(&sid).copied().unwrap_or(0.0);
                if xp <= 0.0 {
                    continue;
                }
                let bucket = col
                    .passive_bucket
                    .clone()
                    .or_else(|| passive_target_bucket(catalog, target))
                    .unwrap_or_else(|| Self::fallback_bucket(lane));
                let key = (bucket, target.target_id().to_string());
                dedup
                    .entry(key)
                    .and_modify(|e| {
                        e.min_level_required = e.min_level_required.min(col.min_level_required);
                        if xp > e.xp_per_slot_hr {
                            e.xp_per_slot_hr = xp;
                            e.activity_id = col.id.clone();
                            e.label = col.label.clone();
                            e.target = target.clone();
                        }
                        for (iid, &rate) in &col.inputs_per_unit {
                            if rate > 0.0 {
                                let ent = e.inputs_per_slot_hr.entry(iid.clone()).or_default();
                                *ent = ent.max(rate);
                            }
                        }
                    })
                    .or_insert_with(|| PassiveTemplate {
                        min_level_required: col.min_level_required,
                        activity_id: col.id.clone(),
                        label: col.label.clone(),
                        target: target.clone(),
                        xp_per_slot_hr: xp,
                        inputs_per_slot_hr: col.inputs_per_unit.clone(),
                    });
            }
        }
        let mut templates: BTreeMap<PassiveSlotBucket, Vec<PassiveTemplate>> = BTreeMap::new();
        for ((bucket, _), tpl) in dedup {
            templates.entry(bucket).or_default().push(tpl);
        }
        for list in templates.values_mut() {
            list.sort_by(|a, b| {
                b.xp_per_slot_hr
                    .total_cmp(&a.xp_per_slot_hr)
                    .then_with(|| a.min_level_required.cmp(&b.min_level_required))
            });
        }

        Self {
            assignments,
            target_levels: matrix.target_levels.clone(),
            templates,
            fallback_pending_wall_h: BTreeMap::new(),
            ranching: RanchContinuation::default(),
            harvested_items: BTreeMap::new(),
            consumed_supplies: BTreeMap::new(),
        }
    }

    /// True if `bucket` needs continuous leveling because its skill is below target level OR
    /// has a pending LP assignment waiting on a higher level requirement.
    fn bucket_needs_leveling(&self, profile: &PlayerProfile, bucket: &PassiveSlotBucket) -> bool {
        let lane = bucket.lane();
        if lane == PassiveLane::GrainMill {
            return false;
        }
        let sid = Self::lane_skill_id(lane);
        let cur = profile.skill_level(sid);
        if self.target_levels.get(sid).is_some_and(|&tgt| cur < tgt) {
            return true;
        }
        self.assignments.iter().any(|a| {
            a.bucket == *bucket && a.remaining_slot_hours > 1e-3 && a.min_level_required > cur
        })
    }

    /// Pick the highest-XP currently unlocked passive template for `bucket` on `profile`.
    /// Prefers a template whose required inputs are currently stocked in bank, falling back
    /// to the highest-XP unlocked template so `required_replenishments` can source its inputs.
    fn pick_best_unlocked_template_for_bucket(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        bucket: &PassiveSlotBucket,
        prefer_stocked: bool,
    ) -> Option<&PassiveTemplate> {
        let sid = Self::lane_skill_id(bucket.lane());
        let cur_lvl = profile.skill_level(sid);
        let list = self.templates.get(bucket)?;
        let is_eligible = |tpl: &&PassiveTemplate| -> bool {
            if tpl.min_level_required > cur_lvl
                || !passive_target_unlocked(catalog, profile, &tpl.target)
            {
                return false;
            }
            let demand = PassiveDemand {
                target: tpl.target.clone(),
                duration_hours_cap: Some(4.0),
                assume_infinite_inputs: false,
                ..PassiveDemand::farming("", 0)
            };
            let plan = training_slots(catalog, profile, demand);
            plan.allocations
                .first()
                .is_some_and(|al| !al.assigned_slots.is_empty())
        };
        let best_obtainable = list.iter().find(|tpl| {
            is_eligible(tpl)
                && tpl.inputs_per_slot_hr.iter().all(|(iid, &rate)| {
                    rate <= 0.0
                        || profile.owned_pool.bank_quantity(iid) > 0
                        || catalog
                            .acquisition_index
                            .sources_for_item(iid, profile, false)
                            .iter()
                            .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                })
        });
        if prefer_stocked {
            let min_xp = best_obtainable.map_or(0.0, |b| b.xp_per_slot_hr * 0.70);
            let stocked = list.iter().find(|tpl| {
                tpl.xp_per_slot_hr >= min_xp
                    && is_eligible(tpl)
                    && tpl.inputs_per_slot_hr.iter().all(|(iid, &rate)| {
                        rate <= 0.0
                            || profile.owned_pool.bank_quantity(iid) > 0
                            || profile.owned_pool.consumable_quantity(iid) > 0
                    })
            });
            if stocked.is_some() {
                return stocked;
            }
        }
        best_obtainable
    }

    #[allow(dead_code)]
    pub fn has_pending_work(&self) -> bool {
        self.assignments
            .iter()
            .any(|a| a.remaining_slot_hours > 1e-3)
    }

    /// Project supplies needed by concurrent passive lanes over the next `window_hours`
    /// (with a 15% safety buffer) partitioned per concrete slot bucket and return any
    /// shortfall relative to current bank stock.
    pub fn required_replenishments(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        window_hours: f64,
    ) -> BTreeMap<String, u64> {
        if window_hours <= 1e-6 {
            return BTreeMap::new();
        }
        let bucket_slots = count_passive_bucket_slots(catalog, profile);
        let mut projected_need: BTreeMap<String, f64> = BTreeMap::new();

        for (bucket, &slots) in &bucket_slots {
            if slots <= 0.0 {
                continue;
            }
            let mut budget_slot_h = slots * window_hours;
            for a in self.assignments.iter().filter(|a| {
                a.bucket == *bucket
                    && a.remaining_slot_hours > 1e-3
                    && profile.skill_level(&a.skill_id) >= a.min_level_required
                    && passive_target_unlocked(catalog, profile, &a.target)
            }) {
                if budget_slot_h <= 1e-6 {
                    break;
                }
                let run_h = a.remaining_slot_hours.min(budget_slot_h);
                budget_slot_h -= run_h;
                for (iid, &rate) in &a.inputs_per_slot_hr {
                    if rate > 0.0 {
                        *projected_need.entry(iid.clone()).or_default() += rate * run_h * 1.15;
                    }
                }
            }
            // If the bucket still has budget and needs leveling (e.g. Farming/Ranching below 99
            // or bridging to a higher-level LP crop/animal), project supplies for the best
            // unlocked continuous-leveling template in this bucket so it never starves!
            if budget_slot_h > 1e-4
                && self.bucket_needs_leveling(profile, bucket)
                && let Some(tpl) =
                    self.pick_best_unlocked_template_for_bucket(catalog, profile, bucket, false)
            {
                for (iid, &rate) in &tpl.inputs_per_slot_hr {
                    if rate > 0.0 {
                        *projected_need.entry(iid.clone()).or_default() +=
                            rate * budget_slot_h * 1.15;
                    }
                }
            }
        }

        let mut shortfall = BTreeMap::new();
        for (iid, need) in projected_need {
            let want = need.ceil() as u64;
            let have = profile
                .owned_pool
                .bank_quantity(&iid)
                .max(profile.owned_pool.consumable_quantity(&iid));
            if want > have {
                shortfall.insert(iid, want - have);
            }
        }
        shortfall
    }

    fn has_stocked_inputs(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        target: &PassiveTarget,
        plan: &crate::passive::SlotPartitionPlan,
    ) -> bool {
        let can_afford_bundle = |costs: &mi2_data::CostBundle| -> bool {
            costs.items.iter().all(|iq| {
                iq.quantity <= 0
                    || profile
                        .owned_pool
                        .bank_quantity(&iq.item_id)
                        .max(profile.owned_pool.consumable_quantity(&iq.item_id))
                        >= iq.quantity as u64
            }) && costs.currencies.iter().all(|cq| {
                cq.quantity <= 0
                    || profile.owned_pool.currency(&cq.currency_id).max(0) as u64
                        >= cq.quantity as u64
            })
        };
        let slots = plan
            .allocations
            .first()
            .map(|a| a.assigned_slots.as_slice())
            .unwrap_or(&[]);
        match target {
            PassiveTarget::Farming { recipe_id } => {
                let Some(recipe) = catalog.farming_recipes.get(recipe_id) else {
                    return false;
                };
                let already_planted = slots.iter().any(|s| {
                    matches!(
                        &s.slot,
                        crate::passive::PassiveSlotRef::FarmingPlot { plot_id, .. }
                            if profile.farming.plot_assignments.get(plot_id).is_some_and(|a| {
                                a.recipe_id.as_deref() == Some(recipe_id.as_str())
                                    && a.crop.is_some()
                            })
                    )
                });
                already_planted || can_afford_bundle(&recipe.ingredients)
            }
            PassiveTarget::GrainMill { recipe_id } => catalog
                .grain_mill_recipes
                .get(recipe_id)
                .is_some_and(|r| can_afford_bundle(&r.ingredients)),
            PassiveTarget::Ranching { animal_id, .. } => {
                let Some(animal) = catalog.ranching_animals.get(animal_id) else {
                    return false;
                };
                if slots.is_empty() {
                    return false;
                }
                slots.iter().any(|s| {
                    let crate::passive::PassiveSlotRef::RanchingEnclosure {
                        land_id,
                        enclosure_id,
                        animal_limit,
                    } = &s.slot
                    else {
                        return false;
                    };
                    if crate::passive::ranching_has_housed_fed_animal(
                        &self.ranching,
                        profile,
                        land_id,
                        enclosure_id,
                        animal_id,
                    ) {
                        return true;
                    }
                    let crate::passive::RanchingEffectiveCosts {
                        eats_costs,
                        purchase_item_costs: buy_items,
                        purchase_currency_costs: buy_currs,
                    } = crate::passive::ranching_effective_costs(
                        catalog,
                        profile,
                        animal,
                        land_id,
                        *animal_limit,
                        &plan.displaced_farming_plots,
                        &plan.displaced_ranching_lands,
                    );
                    let already_housed = self.ranching.continues(land_id, animal_id, enclosure_id)
                        || (!self.ranching.occupied().any(|l| l == land_id)
                            && profile.ranching.enclosures.get(land_id).is_some_and(|e| {
                                e.enclosure_id == *enclosure_id
                                    && e.animals
                                        .iter()
                                        .any(|a| a.animal_id == *animal_id && a.count > 0)
                            }));
                    let has_qty = |item_id: &str, qty: u64| {
                        qty == 0
                            || profile
                                .owned_pool
                                .bank_quantity(item_id)
                                .max(profile.owned_pool.consumable_quantity(item_id))
                                >= qty
                    };
                    let can_buy = buy_items.iter().all(|(iid, q)| has_qty(iid, *q))
                        && buy_currs.iter().all(|(cid, q)| {
                            *q == 0 || profile.owned_pool.currency(cid).max(0) as u64 >= *q
                        });
                    let has_feed = eats_costs.iter().all(|(iid, q)| has_qty(iid, *q));
                    (already_housed || can_buy) && has_feed
                })
            }
        }
    }

    /// Execute one real passive simulation step on `Ledger` and return a tri-state
    /// [`PassiveChunkOutcome`] distinguishing completed harvests, genuine sub-cycle waits,
    /// and starved/blocked windows.
    #[allow(clippy::too_many_arguments)]
    fn run_passive_chunk(
        &mut self,
        catalog: &GameCatalog,
        ledger: &mut Ledger,
        lane: PassiveLane,
        target: &PassiveTarget,
        activity_id: &str,
        label: &str,
        from_hours: f64,
        total_wall_h: f64,
        rng: &mut Xoshiro256PlusPlus,
        token: &SimJobToken,
    ) -> PassiveChunkOutcome {
        if token.is_cancelled() || !passive_target_unlocked(catalog, &ledger.profile, target) {
            return PassiveChunkOutcome::StarvedOrBlocked;
        }
        let demand = PassiveDemand {
            target: target.clone(),
            duration_hours_cap: Some(total_wall_h),
            assume_infinite_inputs: false,
            ..PassiveDemand::farming("", 0)
        };
        let mut plan = training_slots(catalog, &ledger.profile, demand);
        plan.ranching = self.ranching.clone();
        let actual_slots = plan
            .allocations
            .first()
            .map_or(0, |al| al.assigned_slots.len());
        if actual_slots == 0 {
            return PassiveChunkOutcome::StarvedOrBlocked;
        }
        let inputs_stocked = self.has_stocked_inputs(catalog, &ledger.profile, target, &plan);
        let Some(t) = simulate_passive_goal_at(
            catalog,
            &ledger.profile,
            &plan,
            rng,
            token,
            None,
            from_hours,
        ) else {
            return PassiveChunkOutcome::StarvedOrBlocked;
        };
        if t.xp_by_skill.is_empty() && t.products.is_empty() && t.byproducts.is_empty() {
            let starved_or_blocked = token.is_cancelled()
                || !inputs_stocked
                || t.passive_wall_hours <= 1e-9
                || t.warnings.iter().any(|w| {
                    w.contains("halted:")
                        || w.contains("insufficient")
                        || w.contains("0 harvestable")
                });
            return if starved_or_blocked {
                PassiveChunkOutcome::StarvedOrBlocked
            } else {
                PassiveChunkOutcome::SubCycleWait
            };
        }

        // Compute mastery task increments & pen updates before decomposing `t`.
        let increments = crate::mastery::passive_goal_increments(
            catalog,
            target.skill_id(),
            target.target_id(),
            &t,
        );
        crate::mastery::register_pen_updates(catalog, &mut ledger.profile, &t);
        crate::planner::ledger::credit_tasks(catalog, &mut ledger.profile, &increments);
        for (animal, minutes) in &t.ranching_animal_minutes_alive {
            *ledger
                .profile
                .ranching_animal_statistics
                .entry(ALIVE.into())
                .or_default()
                .entry(animal.clone())
                .or_default() += *minutes as f64 / 60.0;
        }

        let mut consumed: BTreeMap<String, u64> = BTreeMap::new();
        for (iid, &q) in t
            .ingredients_consumed
            .iter()
            .chain(&t.automation_items_consumed)
            .chain(&t.compost_consumed)
            .chain(&t.consumables_consumed)
        {
            if q > 0 {
                *consumed.entry(iid.clone()).or_default() += q;
            }
        }
        let mut produced: BTreeMap<String, u64> = BTreeMap::new();
        for (iid, &q) in t.products.iter().chain(&t.byproducts) {
            if q > 0 {
                *produced.entry(iid.clone()).or_default() += q;
            }
        }
        let xp_map = t.xp_by_skill;
        let successor_plots = t.successor_plots;
        let successor_ranching = t.successor_ranching;
        let passive_wall_hours = t.passive_wall_hours;

        // Debit real consumed currencies (F5: Ranching auto-buy / automation GP fees).
        for (cid, &qty) in &t.currencies_consumed {
            if qty > 0 {
                let have = ledger.profile.owned_pool.currency(cid).max(0) as u64;
                ledger
                    .profile
                    .owned_pool
                    .set_currency(cid, have.saturating_sub(qty) as i64);
            }
        }
        if t.direct_gp_cost > 0
            && !t
                .currencies_consumed
                .keys()
                .any(|k| crate::chain::is_gp_currency(k))
        {
            let have = ledger
                .profile
                .owned_pool
                .currency("MelvorBase:GoldPieces")
                .max(0) as u64;
            ledger.profile.owned_pool.set_currency(
                "MelvorBase:GoldPieces",
                have.saturating_sub(t.direct_gp_cost) as i64,
            );
        }

        // Apply exact debits & credits to ledger profile.
        let mut actual_consumed = BTreeMap::new();
        for (iid, qty) in consumed {
            let have_b = ledger.profile.owned_pool.bank_quantity(&iid);
            let have_c = ledger.profile.owned_pool.consumable_quantity(&iid);
            let take = qty.min(have_b.max(have_c));
            if take > 0 {
                ledger
                    .profile
                    .owned_pool
                    .set_bank_quantity(&iid, have_b.saturating_sub(take));
                ledger
                    .profile
                    .owned_pool
                    .set_consumable_quantity(&iid, have_c.saturating_sub(take));
                *self.consumed_supplies.entry(iid.clone()).or_default() += take;
                actual_consumed.insert(iid, take);
            }
        }
        let gained_stat = format!("{}ItemGained", target.skill_id());
        let mut actual_produced = BTreeMap::new();
        for (iid, qty) in produced {
            if qty > 0 {
                let cur_b = ledger.profile.owned_pool.bank_quantity(&iid);
                let next_b = cur_b.saturating_add(qty);
                ledger.profile.owned_pool.set_bank_quantity(&iid, next_b);
                if ledger
                    .profile
                    .owned_pool
                    .consumable_quantities
                    .contains_key(&iid)
                {
                    let cur_c = ledger.profile.owned_pool.consumable_quantity(&iid);
                    ledger
                        .profile
                        .owned_pool
                        .set_consumable_quantity(&iid, cur_c.saturating_add(qty).max(next_b));
                }
                let prev_gained = ledger.profile.item_statistic(&gained_stat, &iid);
                ledger
                    .profile
                    .set_item_statistic(&gained_stat, &iid, prev_gained + qty as f64);
                let prev_found = ledger
                    .profile
                    .item_statistic("MelvorBase:BankItemFound", &iid);
                ledger.profile.set_item_statistic(
                    "MelvorBase:BankItemFound",
                    &iid,
                    prev_found + qty as f64,
                );
                ledger.profile.discovered_items.insert(iid.clone());
                *self.harvested_items.entry(iid.clone()).or_default() += qty;
                actual_produced.insert(iid, qty);
            }
        }
        let mut total_xp = 0.0;
        for (sid, gain) in xp_map {
            if gain > 0.0 {
                let cur_xp = ledger
                    .profile
                    .skills
                    .get(&sid)
                    .map_or(0.0, |s| s.xp.max(standard_xp_for_level(s.level)));
                let new_xp = cur_xp + gain;
                let new_lvl =
                    standard_level_from_xp(new_xp, mi2_data::requirements::MAX_LIVE_SKILL_LEVEL);
                ledger.profile.set_skill_progress(&sid, new_lvl, new_xp);
                total_xp += gain;
            }
        }

        // Persist successor plots and Ranching continuation onto the live profile.
        ledger
            .profile
            .farming
            .plot_assignments
            .extend(successor_plots);
        self.ranching.apply(successor_ranching, &mut ledger.profile);

        let actual_wall_h = passive_wall_hours.min(total_wall_h);
        let dir = PassiveDirective {
            lane: lane.as_str().into(),
            activity_id: activity_id.to_string(),
            label: label.to_string(),
            slots: actual_slots,
            duration_hours: actual_wall_h,
            supplies_needed: actual_consumed,
            expected_outputs: actual_produced,
            expected_xp: total_xp,
            note: format!(
                "Active concurrently in {} ({actual_slots} slot{})",
                lane.as_str(),
                if actual_slots == 1 { "" } else { "s" }
            ),
        };
        PassiveChunkOutcome::Completed(dir)
    }

    /// Advance all concurrent passive buckets across `[from_hours, to_hours]` on the
    /// live `Ledger`, debiting actual consumed supplies and crediting real harvests & XP.
    pub fn advance_window(
        &mut self,
        catalog: &GameCatalog,
        ledger: &mut Ledger,
        from_hours: f64,
        to_hours: f64,
        rng: &mut Xoshiro256PlusPlus,
        token: &SimJobToken,
    ) -> Vec<PassiveDirective> {
        let elapsed = (to_hours - from_hours).max(0.0);
        if elapsed <= 1e-6 {
            return Vec::new();
        }
        let bucket_slots = count_passive_bucket_slots(catalog, &ledger.profile);
        let mut directives = Vec::new();

        for (bucket, slots) in bucket_slots {
            if slots <= 0.0 || token.is_cancelled() {
                continue;
            }
            let lane = bucket.lane();
            let mut bucket_budget_slot_h = slots * elapsed;

            // 1. Run all currently-unlocked LP assignments belonging to this bucket.
            let assign_count = self.assignments.len();
            for idx in 0..assign_count {
                if bucket_budget_slot_h <= 1e-6 || token.is_cancelled() {
                    break;
                }
                if self.assignments[idx].bucket != bucket
                    || self.assignments[idx].remaining_slot_hours <= 1e-3
                {
                    continue;
                }
                // Strictly gate on current skill level AND full effective requirements
                // (F5: never run quest-, shop-, category-, or level-locked crops/animals!).
                if ledger.profile.skill_level(&self.assignments[idx].skill_id)
                    < self.assignments[idx].min_level_required
                    || !passive_target_unlocked(
                        catalog,
                        &ledger.profile,
                        &self.assignments[idx].target,
                    )
                {
                    continue;
                }
                let slot_h = self.assignments[idx]
                    .remaining_slot_hours
                    .min(bucket_budget_slot_h);
                let wall_h = slot_h / slots;
                if wall_h <= 1e-5 {
                    continue;
                }

                let total_wall_h = self.assignments[idx].pending_wall_hours + wall_h;
                let target = self.assignments[idx].target.clone();
                let activity_id = self.assignments[idx].activity_id.clone();
                let label = self.assignments[idx].label.clone();

                match self.run_passive_chunk(
                    catalog,
                    ledger,
                    lane,
                    &target,
                    &activity_id,
                    &label,
                    from_hours,
                    total_wall_h,
                    rng,
                    token,
                ) {
                    PassiveChunkOutcome::Completed(dir) => {
                        self.assignments[idx].pending_wall_hours = 0.0;
                        let actual_slot_h = dir.duration_hours * (dir.slots as f64);
                        self.assignments[idx].remaining_slot_hours =
                            (self.assignments[idx].remaining_slot_hours - actual_slot_h).max(0.0);
                        bucket_budget_slot_h = (bucket_budget_slot_h - slot_h).max(0.0);
                        directives.push(dir);
                    }
                    PassiveChunkOutcome::SubCycleWait => {
                        // Window shorter than 1 growth/product cycle with stocked inputs:
                        // carry time forward cleanly and reserve bucket slot-hours.
                        self.assignments[idx].pending_wall_hours = total_wall_h;
                        bucket_budget_slot_h = (bucket_budget_slot_h - slot_h).max(0.0);
                    }
                    PassiveChunkOutcome::StarvedOrBlocked => {
                        // Missing supplies, locked, zero slots, or cancelled: never bank
                        // starved time into a later window after inputs arrive.
                        self.assignments[idx].pending_wall_hours = 0.0;
                    }
                }
            }

            // 2. Continuous leveling sustain per concrete bucket: if this bucket still has unused
            // slot-hours AND either its target skill is below target level OR a higher-level LP
            // assignment in this bucket is waiting on a level-up, keep training the best
            // currently-unlocked crop/animal for THIS bucket!
            if bucket_budget_slot_h > 1e-4
                && !token.is_cancelled()
                && self.bucket_needs_leveling(&ledger.profile, &bucket)
                && let Some(tpl) = self
                    .pick_best_unlocked_template_for_bucket(catalog, &ledger.profile, &bucket, true)
                    .cloned()
            {
                let wall_h = bucket_budget_slot_h / slots;
                let prev_pending = self
                    .fallback_pending_wall_h
                    .get(&bucket)
                    .copied()
                    .unwrap_or(0.0);
                let total_wall_h = prev_pending + wall_h;
                match self.run_passive_chunk(
                    catalog,
                    ledger,
                    lane,
                    &tpl.target,
                    &tpl.activity_id,
                    &tpl.label,
                    from_hours,
                    total_wall_h,
                    rng,
                    token,
                ) {
                    PassiveChunkOutcome::Completed(dir) => {
                        self.fallback_pending_wall_h.insert(bucket.clone(), 0.0);
                        directives.push(dir);
                    }
                    PassiveChunkOutcome::SubCycleWait => {
                        self.fallback_pending_wall_h
                            .insert(bucket.clone(), total_wall_h);
                    }
                    PassiveChunkOutcome::StarvedOrBlocked => {
                        self.fallback_pending_wall_h.insert(bucket.clone(), 0.0);
                    }
                }
            }
        }

        directives
    }

    /// Project supplies needed for Phase C passive finishing for a SPECIFIC lane (`Farming` or
    /// `Ranching`), dry-probing across ALL owned plots/enclosures (`assume_infinite_inputs: true`)
    /// partitioned by concrete category/enclosure bucket so every usable bucket's supplies are
    /// discovered and ordered by **highest live XP/hr first**!
    pub fn required_replenishments_for_lane(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        lane: PassiveLane,
        window_hours: f64,
        token: &SimJobToken,
    ) -> Vec<(String, u64)> {
        use rand_core::SeedableRng;
        if window_hours <= 1e-6 || token.is_cancelled() {
            return Vec::new();
        }
        let sid = Self::lane_skill_id(lane);
        let target_lvl = self.target_levels.get(sid).copied().unwrap_or(0);
        if target_lvl == 0 || profile.skill_level(sid) >= target_lvl {
            return Vec::new();
        }
        let bucket_slots = count_passive_bucket_slots(catalog, profile);
        let usable_buckets: Vec<PassiveSlotBucket> = bucket_slots
            .into_iter()
            .filter(|(b, s)| b.lane() == lane && *s > 0.0)
            .map(|(b, _)| b)
            .collect();
        if usable_buckets.is_empty() {
            return Vec::new();
        }
        let cur_lvl = profile.skill_level(sid);
        let mut probed_templates: Vec<(f64, BTreeMap<String, f64>)> = Vec::new();
        let mut probe_rng = Xoshiro256PlusPlus::seed_from_u64(0x9E37_79B9_7F4A_7C15);
        for bucket in &usable_buckets {
            let Some(list) = self.templates.get(bucket) else {
                continue;
            };
            for tpl in list
                .iter()
                .filter(|t| {
                    t.min_level_required <= cur_lvl
                        && passive_target_unlocked(catalog, profile, &t.target)
                })
                .take(8)
            {
                if token.is_cancelled() {
                    break;
                }
                let demand = PassiveDemand {
                    target: tpl.target.clone(),
                    duration_hours_cap: Some(24.0),
                    assume_infinite_inputs: true,
                    ..PassiveDemand::farming("", 0)
                };
                let mut plan = training_slots(catalog, profile, demand);
                plan.ranching = self.ranching.clone();
                if plan
                    .allocations
                    .first()
                    .is_none_or(|al| al.assigned_slots.is_empty())
                {
                    continue;
                }
                let Some(t) = simulate_passive_goal_at(
                    catalog,
                    profile,
                    &plan,
                    &mut probe_rng,
                    token,
                    None,
                    0.0,
                ) else {
                    continue;
                };
                let wh = t.passive_wall_hours.max(1e-6);
                let xp_rate = t.xp_by_skill.get(sid).copied().unwrap_or(0.0) / wh;
                if xp_rate <= 0.0 {
                    continue;
                }
                let mut needs: BTreeMap<String, f64> = BTreeMap::new();
                for (iid, &q) in t
                    .ingredients_consumed
                    .iter()
                    .chain(&t.automation_items_consumed)
                    .chain(&t.compost_consumed)
                    .chain(&t.consumables_consumed)
                {
                    if q > 0 {
                        let scaled = ((q as f64 / wh) * window_hours * 1.15).min(2_000.0);
                        *needs.entry(iid.clone()).or_default() += scaled;
                    }
                }
                let obtainable = needs.keys().all(|iid| {
                    profile.owned_pool.bank_quantity(iid) > 0
                        || catalog
                            .acquisition_index
                            .sources_for_item(iid, profile, false)
                            .iter()
                            .any(|s| s.kind != mi2_data::acquisition::SourceKind::UseBankStock)
                });
                if obtainable {
                    probed_templates.push((xp_rate, needs));
                }
            }
        }
        probed_templates.sort_by(|a, b| b.0.total_cmp(&a.0));

        let mut order: Vec<String> = Vec::new();
        let mut projected_need: BTreeMap<String, f64> = BTreeMap::new();
        for (_, needs) in probed_templates.into_iter().take(6) {
            for (iid, need) in needs {
                if !projected_need.contains_key(&iid) {
                    order.push(iid.clone());
                }
                let entry = projected_need.entry(iid).or_default();
                *entry = entry.max(need);
            }
        }

        let mut shortfall = Vec::new();
        for iid in order {
            let need = projected_need.get(&iid).copied().unwrap_or(0.0);
            let want = need.ceil() as u64;
            let have = profile
                .owned_pool
                .bank_quantity(&iid)
                .max(profile.owned_pool.consumable_quantity(&iid));
            if want > have {
                shortfall.push((iid, want - have));
            }
        }
        shortfall
    }

    /// Advance unfinished targeted passive lanes (`Farming`, `Ranching`) per concrete
    /// category/enclosure bucket using ONLY their highest-XP unlocked obtainable crop/animal
    /// (used after active steps finish so low-XP product assignments like Lv 1 Chicken never
    /// block Ranching/Farming from reaching 99!).
    pub fn finish_passive_chunk(
        &mut self,
        catalog: &GameCatalog,
        ledger: &mut Ledger,
        from_hours: f64,
        chunk_hours: f64,
        rng: &mut Xoshiro256PlusPlus,
        token: &SimJobToken,
    ) -> Vec<PassiveDirective> {
        if chunk_hours <= 1e-6 {
            return Vec::new();
        }
        let bucket_slots = count_passive_bucket_slots(catalog, &ledger.profile);
        let mut directives = Vec::new();

        for (bucket, slots) in bucket_slots {
            if token.is_cancelled() || slots <= 0.0 {
                continue;
            }
            let lane = bucket.lane();
            if !matches!(lane, PassiveLane::Farming | PassiveLane::Ranching) {
                continue;
            }
            let sid = Self::lane_skill_id(lane);
            let target_lvl = self.target_levels.get(sid).copied().unwrap_or(0);
            if target_lvl == 0 || ledger.profile.skill_level(sid) >= target_lvl {
                continue;
            }
            let cur_lvl = ledger.profile.skill_level(sid);
            let Some(list) = self.templates.get(&bucket).cloned() else {
                continue;
            };
            let prev_pending = self
                .fallback_pending_wall_h
                .get(&bucket)
                .copied()
                .unwrap_or(0.0);
            let total_wall_h = prev_pending + chunk_hours;
            let mut best_idx: Option<(usize, f64)> = None;
            let mut checked = 0usize;
            for (idx, tpl) in list.iter().enumerate() {
                if tpl.min_level_required > cur_lvl
                    || !passive_target_unlocked(catalog, &ledger.profile, &tpl.target)
                {
                    continue;
                }
                checked += 1;
                if checked > 16 {
                    break;
                }
                let demand = PassiveDemand {
                    target: tpl.target.clone(),
                    duration_hours_cap: Some(total_wall_h.clamp(4.0, 24.0)),
                    assume_infinite_inputs: false,
                    ..PassiveDemand::farming("", 0)
                };
                let mut plan = training_slots(catalog, &ledger.profile, demand);
                plan.ranching = self.ranching.clone();
                if plan
                    .allocations
                    .first()
                    .is_none_or(|al| al.assigned_slots.is_empty())
                {
                    continue;
                }
                let mut probe_rng = rng.clone();
                if let Some(t) = simulate_passive_goal_at(
                    catalog,
                    &ledger.profile,
                    &plan,
                    &mut probe_rng,
                    token,
                    None,
                    from_hours,
                ) {
                    let xp = t.xp_by_skill.get(sid).copied().unwrap_or(0.0);
                    let wh = t.passive_wall_hours.max(1e-6);
                    let rate = xp / wh;
                    if rate > 0.0 && best_idx.is_none_or(|(_, best_r)| rate > best_r) {
                        best_idx = Some((idx, rate));
                    }
                }
            }
            let mut ran = false;
            let mut sub_cycle_wait = false;
            if let Some((win_idx, _)) = best_idx {
                let tpl = &list[win_idx];
                match self.run_passive_chunk(
                    catalog,
                    ledger,
                    lane,
                    &tpl.target,
                    &tpl.activity_id,
                    &tpl.label,
                    from_hours,
                    total_wall_h,
                    rng,
                    token,
                ) {
                    PassiveChunkOutcome::Completed(dir) => {
                        self.fallback_pending_wall_h.insert(bucket.clone(), 0.0);
                        directives.push(dir);
                        ran = true;
                    }
                    PassiveChunkOutcome::SubCycleWait => {
                        sub_cycle_wait = true;
                    }
                    PassiveChunkOutcome::StarvedOrBlocked => {}
                }
            }
            if !ran {
                for tpl in &list {
                    if tpl.min_level_required > cur_lvl
                        || !passive_target_unlocked(catalog, &ledger.profile, &tpl.target)
                    {
                        continue;
                    }
                    match self.run_passive_chunk(
                        catalog,
                        ledger,
                        lane,
                        &tpl.target,
                        &tpl.activity_id,
                        &tpl.label,
                        from_hours,
                        total_wall_h,
                        rng,
                        token,
                    ) {
                        PassiveChunkOutcome::Completed(dir) => {
                            self.fallback_pending_wall_h.insert(bucket.clone(), 0.0);
                            directives.push(dir);
                            ran = true;
                            break;
                        }
                        PassiveChunkOutcome::SubCycleWait => {
                            sub_cycle_wait = true;
                        }
                        PassiveChunkOutcome::StarvedOrBlocked => {}
                    }
                }
            }
            if !ran {
                self.fallback_pending_wall_h.insert(
                    bucket.clone(),
                    if sub_cycle_wait { total_wall_h } else { 0.0 },
                );
            }
        }
        directives
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{
        CostBundle, CurrencyQty, FarmingCategory, FarmingPlot, FarmingRecipe, Item,
        ItemCapabilities, ItemQty, Skill,
    };
    use rand_core::SeedableRng;

    fn test_farming_catalog() -> (GameCatalog, PlayerProfile) {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Farming".into(),
            Skill {
                id: "MelvorBase:Farming".into(),
                display_name: "Farming".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        for (id, name) in [("test:Seed", "Seed"), ("test:Crop", "Crop")] {
            catalog.items.insert(
                id.into(),
                Item {
                    id: id.into(),
                    display_name: name.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    },
                    capabilities: ItemCapabilities::default(),
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
        }
        catalog.farming_categories.insert(
            "test:Cat".into(),
            FarmingCategory {
                id: "test:Cat".into(),
                display_name: "Cat".into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: false,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_plots.insert(
            "test:Plot1".into(),
            FarmingPlot {
                id: "test:Plot1".into(),
                display_name: "Plot 1".into(),
                category: "test:Cat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        // 1-hour growth cycle (`3_600_000` ms) costing 1 seed.
        catalog.farming_recipes.insert(
            "test:Crop".into(),
            FarmingRecipe {
                id: "test:Crop".into(),
                display_name: "Crop".into(),
                icon: String::new(),
                category: "test:Cat".into(),
                base_experience: 100.0,
                base_interval: 3_600_000.0,
                product: ItemQty {
                    item_id: "test:Crop".into(),
                    quantity: 2,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:Seed".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Farming", 1);
        profile.farming.unlocked_plots.insert("test:Plot1".into());
        (catalog, profile)
    }

    #[test]
    fn passive_lane_never_banks_starved_time_and_accumulates_stocked_sub_cycle_waits() {
        let (catalog, profile) = test_farming_catalog();
        let bucket = PassiveSlotBucket::FarmingCategory("test:Cat".into());
        let target = PassiveTarget::Farming {
            recipe_id: "test:Crop".into(),
        };
        let make_engine = || PassiveLaneEngine {
            assignments: vec![LaneAssignment {
                bucket: bucket.clone(),
                skill_id: "MelvorBase:Farming".into(),
                min_level_required: 1,
                activity_id: "passive:test:Crop".into(),
                label: "Crop".into(),
                target: target.clone(),
                remaining_slot_hours: 100.0,
                pending_wall_hours: 0.0,
                inputs_per_slot_hr: BTreeMap::new(),
            }],
            ..PassiveLaneEngine::default()
        };
        let token = SimJobToken::new();

        // 1. Starved for 40h with 0 seeds -> StarvedOrBlocked, pending_wall_hours MUST remain 0.0.
        let mut starved_engine = make_engine();
        let mut starved_ledger =
            Ledger::new(profile.clone(), mi2_data::profile::AfkSchedule::default());
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let d_starved = starved_engine.advance_window(
            &catalog,
            &mut starved_ledger,
            0.0,
            40.0,
            &mut rng,
            &token,
        );
        assert!(d_starved.is_empty(), "0 seeds must not harvest");
        assert_eq!(
            starved_engine.assignments[0].pending_wall_hours, 0.0,
            "starved 40h window must NOT be banked into pending_wall_hours"
        );
        // Once seeds arrive for a 0.25h step, 40h must NOT replay instantaneously!
        starved_ledger
            .profile
            .owned_pool
            .set_bank_quantity("test:Seed", 50);
        let d_after = starved_engine.advance_window(
            &catalog,
            &mut starved_ledger,
            40.0,
            40.25,
            &mut rng,
            &token,
        );
        assert!(
            d_after.is_empty(),
            "0.25h step after starvation must not replay 40 banked hours: {d_after:?}"
        );
        assert_eq!(
            starved_ledger.profile.owned_pool.bank_quantity("test:Crop"),
            0,
            "no crops should harvest in 0.25h of a 1h cycle"
        );

        // 2. Stocked sub-cycle waits accumulate across short steps until completing a 1h cycle.
        let mut stocked_engine = make_engine();
        let mut stocked_ledger = Ledger::new(profile, mi2_data::profile::AfkSchedule::default());
        stocked_ledger
            .profile
            .owned_pool
            .set_bank_quantity("test:Seed", 5);
        let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(42);
        let d1 = stocked_engine.advance_window(
            &catalog,
            &mut stocked_ledger,
            0.0,
            0.6,
            &mut rng2,
            &token,
        );
        assert!(d1.is_empty(), "0.6h is shorter than 1h growth cycle");
        assert!(
            (stocked_engine.assignments[0].pending_wall_hours - 0.6).abs() < 1e-6,
            "stocked sub-cycle wait should bank 0.6h, got {}",
            stocked_engine.assignments[0].pending_wall_hours
        );
        let d2 = stocked_engine.advance_window(
            &catalog,
            &mut stocked_ledger,
            0.6,
            1.2,
            &mut rng2,
            &token,
        );
        assert_eq!(
            d2.len(),
            1,
            "cumulative 1.2h across stocked sub-cycle waits must complete 1 harvest"
        );
        assert_eq!(stocked_engine.assignments[0].pending_wall_hours, 0.0);
        assert!(stocked_ledger.profile.owned_pool.bank_quantity("test:Crop") >= 2);
    }

    #[test]
    fn ranching_has_stocked_inputs_honors_base_eats_purchase_discounts_and_live_hunger() {
        use mi2_data::profile::{
            ConsumableSlotConfig, DepletionMode, RanchingAnimalSlot, RanchingAnimalSnapshot,
            RanchingEnclosureAssignment, RanchingLandSnapshot, RanchingSnapshot, SkillLoadout,
        };
        use mi2_data::{
            ComponentModifier, ModifierBundle, RanchingAnimal, RanchingEnclosure, RanchingLand,
            StatKey, ToolbeltCapability, ToolbeltSlot, TypedData,
        };
        use serde_json::json;

        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            mi2_data::Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "GP".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog.skills.insert(
            "MelvorBase:Ranching".into(),
            Skill {
                id: "MelvorBase:Ranching".into(),
                display_name: "Ranching".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        for id in ["test:Leaf", "test:Honey", "test:Honeycomb"] {
            catalog.items.insert(
                id.into(),
                Item {
                    id: id.into(),
                    display_name: id.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    },
                    capabilities: ItemCapabilities::default(),
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
        }
        catalog.toolbelt_slots.insert(
            "test:RanchUtil".into(),
            ToolbeltSlot {
                id: "test:RanchUtil".into(),
                display_name: "Ranch Util".into(),
                skill_id: Some("MelvorBase:Ranching".into()),
                fits_type: "test:RanchUtil".into(),
                unlock_requirements: vec![],
            },
        );
        catalog
            .items
            .get_mut("test:Honeycomb")
            .unwrap()
            .capabilities
            .toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "test:RanchUtil".into(),
            requirements: vec![],
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:RanchingAction".into(),
                            name: "PercentEatsQuantity".into(),
                        },
                        value: -0.10,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" },
                            "Animal": null,
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:RanchingAction".into(),
                            name: "PercentIngredientCost".into(),
                        },
                        value: -0.50,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" },
                            "Animal": null,
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                ],
                combat_effect: vec![],
            }),
            can_equip_quantity: true,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:RanchingAnimalFed".into(),
                data: json!({ "Chance": 1.0 }),
            }],
        });
        catalog.ranching_lands.insert(
            "test:Meadow".into(),
            RanchingLand {
                id: "test:Meadow".into(),
                display_name: "Meadow".into(),
                icon: String::new(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_enclosures.insert(
            "test:Hive".into(),
            RanchingEnclosure {
                id: "test:Hive".into(),
                display_name: "Hive".into(),
                icon: String::new(),
                category: None,
                animals: vec!["test:Bee".into()],
                animal_limit: 1,
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_animals.insert(
            "test:Bee".into(),
            RanchingAnimal {
                id: "test:Bee".into(),
                display_name: "Bee".into(),
                display_name_plural: None,
                icon: String::new(),
                category: None,
                base_experience: 10.0,
                purchase_costs: CostBundle {
                    items: vec![],
                    currencies: vec![mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 10,
                    }],
                },
                base_variant_interval: 0.0,
                lifespan_interval: 36_000_000.0,
                product_interval: 3_600_000.0,
                base_variant: None,
                variants: vec![],
                products: vec![ItemQty {
                    item_id: "test:Honey".into(),
                    quantity: 1,
                }],
                eats: vec![ItemQty {
                    item_id: "test:Leaf".into(),
                    quantity: 2,
                }],
                treats: vec![],
                requires_pets: false,
                pack_satisfaction_bonuses: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );

        let target = PassiveTarget::Ranching {
            animal_id: "test:Bee".into(),
            target_item_id: Some("test:Honey".into()),
        };
        let base_profile = || {
            let mut p = PlayerProfile::default();
            p.set_skill_level("MelvorBase:Ranching", 10);
            p.ranching.unlocked_lands.insert("test:Meadow".into());
            p.ranching.enclosures.insert(
                "test:Meadow".into(),
                RanchingEnclosureAssignment {
                    enclosure_id: "test:Hive".into(),
                    auto_buy_animals: std::collections::BTreeSet::from(["test:Bee".into()]),
                    ..Default::default()
                },
            );
            p
        };
        let engine = PassiveLaneEngine::default();
        let make_plan = |p: &PlayerProfile| {
            training_slots(
                &catalog,
                p,
                PassiveDemand {
                    target: target.clone(),
                    duration_hours_cap: Some(0.5),
                    assume_infinite_inputs: false,
                    ..PassiveDemand::farming("", 0)
                },
            )
        };

        // (a) Per DLL UpdateHunger(), -10% PercentEatsQuantity does NOT lower base Recipe.Eats = 2,
        // so 1 Leaf + 10 GP with Honeycomb is NOT considered stocked.
        let with_honeycomb = |leaves: u64, gp: i64| {
            let mut p = base_profile();
            p.owned_pool.set_bank_quantity("test:Leaf", leaves);
            p.owned_pool.set_currency("MelvorBase:GoldPieces", gp);
            p.owned_pool.set_bank_quantity("test:Honeycomb", 1);
            p.skill_loadouts.insert(
                "MelvorBase:Ranching".into(),
                SkillLoadout {
                    toolbelt: BTreeMap::from([("test:RanchUtil".into(), "test:Honeycomb".into())]),
                    extra_consumables: BTreeMap::from([(
                        "test:RanchUtil".into(),
                        ConsumableSlotConfig::new("test:Honeycomb", DepletionMode::SelfSustain),
                    )]),
                    ..Default::default()
                },
            );
            p
        };
        let short_feed_profile = with_honeycomb(1, 10);
        let short_feed_plan = make_plan(&short_feed_profile);
        assert!(
            !engine.has_stocked_inputs(&catalog, &short_feed_profile, &target, &short_feed_plan),
            "PercentEatsQuantity must NOT lower base Recipe.Eats = 2 per DLL UpdateHunger()"
        );

        // (b) -50% PercentIngredientCost discounts purchase_costs from 10 -> 5 GP, so 2 Leaves + 5 GP
        // IS stocked with Honeycomb, and NOT stocked without Honeycomb.
        let discounted_profile = with_honeycomb(2, 5);
        let discounted_plan = make_plan(&discounted_profile);
        assert!(
            engine.has_stocked_inputs(&catalog, &discounted_profile, &target, &discounted_plan),
            "2 Leaves + 5 GP with -50% PercentIngredientCost (10 -> 5 GP) must be stocked"
        );
        let mut no_mod_profile = base_profile();
        no_mod_profile.owned_pool.set_bank_quantity("test:Leaf", 2);
        no_mod_profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", 5);
        let no_mod_plan = make_plan(&no_mod_profile);
        assert!(
            !engine.has_stocked_inputs(&catalog, &no_mod_profile, &target, &no_mod_plan),
            "2 Leaves + 5 GP without PercentIngredientCost modifier must NOT satisfy 10 GP cost"
        );

        // (b) Already-housed animal with hunger > 0.0 and 0 feed returns true; hunger == 0.0 returns false.
        let make_housed_profile = |hunger: f64| {
            let mut p = base_profile();
            p.ranching
                .enclosures
                .get_mut("test:Meadow")
                .unwrap()
                .animals = vec![RanchingAnimalSlot {
                animal_id: "test:Bee".into(),
                variant_id: None,
                count: 1,
            }];
            p.ranching.snapshot = Some(RanchingSnapshot {
                lands: BTreeMap::from([(
                    "test:Meadow".into(),
                    RanchingLandSnapshot {
                        enclosure_id: "test:Hive".into(),
                        maintenance: 1.0,
                        custom_ticks: None,
                        animals: vec![RanchingAnimalSnapshot {
                            animal_id: "test:Bee".into(),
                            hunger,
                            lifespan_ticks: 600.0,
                            ..Default::default()
                        }],
                    },
                )]),
                ..Default::default()
            });
            p
        };
        let fed_profile = make_housed_profile(0.5);
        assert!(
            engine.has_stocked_inputs(&catalog, &fed_profile, &target, &make_plan(&fed_profile)),
            "R1-B-6: already-housed animal with hunger > 0.0 and 0 feed must advance sub-cycle windows"
        );
        let starving_profile = make_housed_profile(0.0);
        assert!(
            !engine.has_stocked_inputs(
                &catalog,
                &starving_profile,
                &target,
                &make_plan(&starving_profile)
            ),
            "R1-B-6: already-housed animal with hunger == 0.0 and 0 feed must report unstocked"
        );
    }
}
