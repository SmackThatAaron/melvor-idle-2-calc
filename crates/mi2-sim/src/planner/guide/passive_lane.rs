//! Concurrent Passive Lane engine (Farming, Ranching, Grain Mill) with
//! proactive active-lane supply lookahead.
//!
//! Runs in lockstep with the Active Lane clock:
//! - Preserves existing planted plots and housed animals from the imported `.sav`.
//! - Projects seed, compost, grain and mandatory feed consumption over each
//!   upcoming active window so the Active Lane proactively replenishes passive
//!   inputs before plots/enclosures can starve.
//! - Credits real simulated harvests, byproducts, and Farming/Ranching XP into
//!   the shared `Ledger` bank so downstream Herblore/Cooking/Crafting phases
//!   consume genuine harvested stock.

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::GameCatalog;
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::evaluate_requirements;
use rand_core::Rng;
use rand_xoshiro::Xoshiro256PlusPlus;

use super::PassiveDirective;
use super::lp::LpSolution;
use super::matrix::{
    ActivityKind, ActivityMatrix, ColumnAction, PassiveLane, PassiveSlotBucket,
    count_passive_bucket_slots, passive_target_bucket,
};
use crate::passive::{
    PassiveDemand, PassiveGoal, PassiveTarget, simulate_passive_window, training_slots,
};
use crate::planner::ledger::Ledger;
use crate::runner::SimJobToken;
use crate::skills::{standard_level_from_xp, standard_xp_for_level};

/// The quote and the paid crop use the same target and time horizon.
#[derive(Clone, Copy)]
pub(super) struct CropOrder<'a> {
    pub recipe: &'a mi2_data::FarmingRecipe,
    pub quantity: u64,
    pub hours: f64,
}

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

fn has_continuing_target(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    ranching: &crate::passive::RanchContinuation,
    target: &PassiveTarget,
) -> bool {
    let demand = PassiveDemand {
        target: target.clone(),
        ..PassiveDemand::farming("", 0)
    };
    let plan = training_slots(catalog, profile, demand);
    let slots = plan
        .allocations
        .first()
        .map(|a| a.assigned_slots.as_slice())
        .unwrap_or(&[]);
    match target {
        PassiveTarget::Farming { recipe_id } => slots.iter().any(|s| {
            matches!(
                &s.slot,
                crate::passive::PassiveSlotRef::FarmingPlot { plot_id, .. }
                    if profile.farming.plot_assignments.get(plot_id).is_some_and(|a| {
                        a.recipe_id.as_deref() == Some(recipe_id.as_str()) && a.crop.is_some()
                    })
            )
        }),
        PassiveTarget::Ranching { animal_id, .. } => slots.iter().any(|s| {
            let crate::passive::PassiveSlotRef::RanchingEnclosure {
                land_id,
                enclosure_id,
                ..
            } = &s.slot
            else {
                return false;
            };
            ranching.continues(land_id, animal_id, enclosure_id)
                || (!ranching.occupied().any(|l| l == land_id)
                    && profile.ranching.enclosures.get(land_id).is_some_and(|e| {
                        e.enclosure_id == *enclosure_id
                            && e.animals
                                .iter()
                                .any(|a| a.animal_id == *animal_id && a.count > 0)
                    }))
        }),
        PassiveTarget::GrainMill { recipe_id } => {
            profile.farming.grain_mill.as_ref().is_some_and(|m| {
                m.recipe_id.as_deref() == Some(recipe_id.as_str())
                    && m.ticks_left.is_some_and(|t| t > 0)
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
    /// Item-producing work can remain necessary after the XP goal is met.
    supplies_route: bool,
    /// Keep generating additional sale stock only until the last purchase.
    sale_only: bool,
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

/// Use launch-time stock, XP, saved crops and paid pen clocks even when
/// the active batch has already mutated the ledger at its finish time.
#[derive(Clone, Copy)]
struct LevelingWindow<'a> {
    profile: &'a PlayerProfile,
    ranching: &'a crate::passive::RanchContinuation,
    start: f64,
    hours: f64,
}

impl<'a> LevelingWindow<'a> {
    fn next(ledger: &'a Ledger, hours: f64) -> Self {
        Self {
            profile: &ledger.profile,
            ranching: &ledger.ranching,
            start: ledger.elapsed_hours,
            hours,
        }
    }
}

struct LevelingOrder {
    bucket: PassiveSlotBucket,
    template: PassiveTemplate,
    priority: (bool, f64),
    needs: BTreeMap<String, u64>,
    events: Vec<(f64, f64)>,
    goal: f64,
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
    /// Cumulative items harvested by the passive lane (tracked as newly produced).
    pub harvested_items: BTreeMap<String, u64>,
    /// Cumulative supplies consumed by the passive lane.
    pub consumed_supplies: BTreeMap<String, u64>,
    /// Exact Farming plot IDs written by the most recent `finish_passive_chunk` / `grow_item`
    /// call mapped to the timestamp through which their bonus timers are already aged.
    last_written_farming_plots: BTreeMap<String, f64>,
}

/// Supplies and unlocks available when a concurrent job could have started.
/// The closing bank includes work that had not happened at launch.
pub(super) struct PassiveWindow {
    pub(super) before: PlayerProfile,
    pub(super) first_step: usize,
    from_hours: f64,
}

impl PassiveWindow {
    pub(super) fn start(ledger: &Ledger) -> Self {
        Self {
            before: ledger.profile.clone(),
            first_step: ledger.steps.len(),
            from_hours: ledger.elapsed_hours,
        }
    }

    fn available(&self, ledger: &Ledger) -> Option<PlayerProfile> {
        let mut before = self.before.clone();
        for step in &ledger.steps[self.first_step..] {
            // Do not reuse a plot or pen occupied by paid sourcing in this block.
            if step.step.passive_hours > 0.
                || matches!(
                    step.step.skill_id.as_str(),
                    "MelvorBase:Farming" | "MelvorBase:Ranching"
                )
            {
                return None;
            }
            reserve_inputs(&mut before, &step.step.inputs, &step.step.currencies_spent);
        }
        Some(before)
    }
}

fn reserve_inputs(
    profile: &mut PlayerProfile,
    items: &BTreeMap<String, u64>,
    currencies: &BTreeMap<String, u64>,
) {
    let pool = &mut profile.owned_pool;
    for (id, &amount) in items {
        let bank = pool.bank_quantity(id);
        let usable = pool.consumable_quantity(id);
        pool.set_bank_quantity(id, bank.saturating_sub(amount));
        pool.set_consumable_quantity(id, usable.saturating_sub(amount));
    }
    for (id, &amount) in currencies {
        pool.set_currency(
            id,
            (pool.currency(id).max(0) as u64).saturating_sub(amount) as i64,
        );
    }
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
                    sale_only: col.outputs_per_unit.iter().any(|(id, &q)| {
                        q > 0. && sol.surplus_sales.get(id).copied().unwrap_or_default() > 0.
                    }) && !col.outputs_per_unit.iter().any(|(id, &q)| {
                        q > 0. && sol.consumed_items.get(id).copied().unwrap_or_default() > 0.
                    }),
                    supplies_route: !matrix.target_levels.contains_key(target.skill_id())
                        || col.outputs_per_unit.iter().any(|(id, &q)| {
                            q > 0.
                                && (sol.consumed_items.get(id).copied().unwrap_or_default() > 0.
                                    || sol.surplus_sales.get(id).copied().unwrap_or_default() > 0.)
                        }),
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
            harvested_items: BTreeMap::new(),
            consumed_supplies: BTreeMap::new(),
            last_written_farming_plots: BTreeMap::new(),
        }
    }

    pub(super) fn take_written_farming_plots(&mut self) -> BTreeMap<String, f64> {
        std::mem::take(&mut self.last_written_farming_plots)
    }

    /// Stop producing surplus once there is no purchase left to finance.
    /// Keep the same crop available for unfinished skill or ingredient goals.
    pub(super) fn retire_sales(&mut self) {
        for a in &mut self.assignments {
            if a.sale_only {
                a.supplies_route = false;
                if !self.target_levels.contains_key(&a.skill_id) {
                    a.remaining_slot_hours = 0.;
                }
            }
        }
    }

    fn remaining_xp(&self, profile: &PlayerProfile, sid: &str) -> Option<f64> {
        let goal = *self.target_levels.get(sid)?;
        let level = profile.skill_level(sid);
        let xp = profile
            .skills
            .get(sid)
            .map_or(0., |s| s.xp)
            .max(standard_xp_for_level(level));
        Some((standard_xp_for_level(goal) - xp).max(0.))
    }

    fn assignment_needed(&self, profile: &PlayerProfile, a: &LaneAssignment) -> bool {
        a.remaining_slot_hours > 1e-3
            && (a.supplies_route
                || self
                    .remaining_xp(profile, &a.skill_id)
                    .is_none_or(|xp| xp > 1e-9))
    }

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
            a.bucket == *bucket && self.assignment_needed(profile, a) && a.min_level_required > cur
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
        excluded_skills: &BTreeSet<String>,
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
                        || profile.owned_pool.consumable_quantity(iid) > 0
                        || catalog
                            .acquisition_index
                            .sources_for_item(iid, profile, false)
                            .iter()
                            .any(|s| {
                                s.kind != mi2_data::acquisition::SourceKind::UseBankStock
                                    && !crate::chain::probes::source_uses_excluded_skill(
                                        catalog,
                                        profile,
                                        excluded_skills,
                                        &s.source_id,
                                    )
                            })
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

    fn has_pending_work(&self, profile: &PlayerProfile) -> bool {
        self.assignments
            .iter()
            .any(|a| self.assignment_needed(profile, a))
            || self
                .templates
                .keys()
                .any(|bucket| self.bucket_needs_leveling(profile, bucket))
    }

    /// Pure XP work shares a finite goal across all categories. Retain
    /// LP order for lanes with outstanding deliveries or sale proceeds.
    fn leveling_lanes(&self, profile: &PlayerProfile) -> BTreeSet<PassiveLane> {
        [PassiveLane::Farming, PassiveLane::Ranching]
            .into_iter()
            .filter(|&lane| {
                self.remaining_xp(profile, Self::lane_skill_id(lane))
                    .is_some_and(|xp| xp > 1e-9)
                    && self.templates.keys().any(|bucket| bucket.lane() == lane)
                    && !self.assignments.iter().any(|a| {
                        a.bucket.lane() == lane
                            && a.supplies_route
                            && self.assignment_needed(profile, a)
                    })
            })
            .collect()
    }

    /// Price finite leveling orders and buffered LP deliveries against
    /// the same inventory, reserving their shared inputs only once.
    pub fn required_replenishments(
        &self,
        catalog: &GameCatalog,
        ledger: &Ledger,
        window_hours: f64,
        excluded_skills: &BTreeSet<String>,
        token: &SimJobToken,
    ) -> BTreeMap<String, u64> {
        let profile = &ledger.profile;
        if window_hours <= 1e-6 {
            return BTreeMap::new();
        }
        let bucket_slots = count_passive_bucket_slots(catalog, profile);
        let mut projected_need: BTreeMap<String, f64> = BTreeMap::new();
        let leveling = self.leveling_lanes(profile);
        for &lane in &leveling {
            let window = LevelingWindow::next(ledger, window_hours);
            for order in self.leveling_orders(
                catalog,
                window,
                lane,
                Some(&BTreeSet::new()),
                excluded_skills,
                token,
            ) {
                for (id, n) in order.needs {
                    *projected_need.entry(id).or_default() += n as f64;
                }
            }
        }

        for (bucket, &slots) in &bucket_slots {
            if slots <= 0.0 || leveling.contains(&bucket.lane()) {
                continue;
            }
            let mut budget_slot_h = slots * window_hours;
            for a in self.assignments.iter().filter(|a| {
                a.bucket == *bucket
                    && self.assignment_needed(profile, a)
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
                && let Some(tpl) = self.pick_best_unlocked_template_for_bucket(
                    catalog,
                    profile,
                    bucket,
                    false,
                    excluded_skills,
                )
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
                        &plan.ranching,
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
                    let already_housed = plan.ranching.continues(land_id, animal_id, enclosure_id)
                        || (!plan.ranching.occupied().any(|l| l == land_id)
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
        opening: &mut PlayerProfile,
        row: Option<&crate::mastery::MasteryRushTaskRow>,
        goal: Option<PassiveGoal<'_>>,
        lane: PassiveLane,
        target: &PassiveTarget,
        activity_id: &str,
        label: &str,
        from_hours: f64,
        total_wall_h: f64,
        rng: &mut Xoshiro256PlusPlus,
        token: &SimJobToken,
    ) -> PassiveChunkOutcome {
        let profile = &*opening;
        if token.is_cancelled() || !passive_target_unlocked(catalog, profile, target) {
            return PassiveChunkOutcome::StarvedOrBlocked;
        }
        let demand = PassiveDemand {
            target: target.clone(),
            duration_hours_cap: Some(total_wall_h),
            loadout_override: row.and_then(|r| r.supply_bill.setup.clone()),
            assume_infinite_inputs: false,
            ..PassiveDemand::farming("", 0)
        };
        let mut plan = training_slots(catalog, profile, demand);
        plan.ranching = ledger.ranching.clone();
        if plan
            .allocations
            .first()
            .is_none_or(|al| al.assigned_slots.is_empty())
        {
            return PassiveChunkOutcome::StarvedOrBlocked;
        }
        let result = match row {
            Some(row) => crate::planner::mastery::passive::overlap_trial(
                catalog,
                profile,
                &mut plan,
                row,
                rng.next_u64(),
                token,
                from_hours,
                total_wall_h,
            ),
            None => simulate_passive_window(catalog, profile, &plan, rng, token, goal, from_hours),
        };
        let Some(mut t) = result else {
            return PassiveChunkOutcome::StarvedOrBlocked;
        };
        if t.passive_wall_hours > total_wall_h + 1e-8 || token.is_cancelled() {
            return PassiveChunkOutcome::StarvedOrBlocked;
        }
        let actual_slots = plan.allocations[0].assigned_slots.len();
        if t.xp_by_skill.is_empty() && t.products.is_empty() && t.byproducts.is_empty() {
            // A paid plot or pen carries its exact timer across windows, even
            // before the first harvest. Banking the same wall time as well
            // would duplicate progress or lend it to a different recipe.
            let continuing = t.successor_plots.values().any(|a| a.crop.is_some())
                || t.successor_ranching.occupied().next().is_some();
            if !continuing || t.passive_wall_hours <= 1e-9 {
                return if lane == PassiveLane::GrainMill
                    && t.passive_wall_hours > 1e-9
                    && self.has_stocked_inputs(catalog, profile, target, &plan)
                    && !t
                        .warnings
                        .iter()
                        .any(|w| w.contains("halted:") || w.contains("insufficient"))
                {
                    PassiveChunkOutcome::SubCycleWait
                } else {
                    PassiveChunkOutcome::StarvedOrBlocked
                };
            }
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
        let mut currencies = t.currencies_consumed.clone();
        if t.direct_gp_cost > 0 && !currencies.keys().any(|k| crate::chain::is_gp_currency(k)) {
            currencies.insert("MelvorBase:GoldPieces".into(), t.direct_gp_cost);
        }
        crate::planner::ledger::resolve_currency_keys(profile, &mut currencies);
        // Check both sides before changing statistics or equipment. A later
        // GP reward must never mask an earlier debit from a sibling job.
        for pool in [&opening.owned_pool, &ledger.profile.owned_pool] {
            if row
                .and_then(|r| r.supply_bill.setup.as_ref())
                .and_then(|lo| lo.potion.as_ref())
                .is_some_and(|p| {
                    p.enabled
                        && p.depletion_mode == mi2_data::profile::DepletionMode::SelfSustain
                        && pool.consumable_quantity(&p.item_id) == 0
                })
            {
                return PassiveChunkOutcome::StarvedOrBlocked;
            }
            if currencies
                .iter()
                .any(|(id, &qty)| (pool.currency(id).max(0) as u64) < qty)
                || consumed.iter().any(|(id, &qty)| {
                    pool.bank_quantity(id).max(pool.consumable_quantity(id)) < qty
                })
            {
                return PassiveChunkOutcome::StarvedOrBlocked;
            }
        }
        reserve_inputs(opening, &consumed, &currencies);
        reserve_inputs(&mut ledger.profile, &consumed, &currencies);
        for (id, &qty) in &consumed {
            *self.consumed_supplies.entry(id.clone()).or_default() += qty;
        }

        // Compute mastery task increments & pen updates before decomposing `t`.
        let increments = crate::mastery::passive_goal_increments(
            catalog,
            target.skill_id(),
            target.target_id(),
            &t,
        );
        if let PassiveTarget::Farming { recipe_id } = target {
            crate::planner::ledger::credit_harvests(
                catalog,
                &mut ledger.profile,
                recipe_id,
                t.harvests_completed.values().sum(),
            );
        }
        crate::planner::ledger::credit_tasks(catalog, &mut ledger.profile, &increments);

        let mut produced: BTreeMap<String, u64> = BTreeMap::new();
        for (iid, &q) in t.products.iter().chain(&t.byproducts) {
            if q > 0 {
                *produced.entry(iid.clone()).or_default() += q;
            }
        }
        let xp_map = std::mem::take(&mut t.xp_by_skill);
        let passive_wall_hours = t.passive_wall_hours;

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
                // Only this bucket's earlier work is present at its next
                // launch. Later active XP is still reserved for the ledger.
                let prior = opening
                    .skills
                    .get(&sid)
                    .map_or(0., |s| s.xp)
                    .max(standard_xp_for_level(opening.skill_level(&sid)));
                let xp = prior + gain;
                opening.set_skill_progress(
                    &sid,
                    standard_level_from_xp(xp, mi2_data::requirements::MAX_LIVE_SKILL_LEVEL),
                    xp,
                );
                total_xp += gain;
            }
        }

        let new_plots: BTreeSet<String> = t.successor_plots.keys().cloned().collect();
        for plot_id in &new_plots {
            opening.farming.bonus_ticks_left.remove(plot_id);
        }
        opening
            .farming
            .bonus_ticks_left
            .extend(t.successor_bonus_ticks_left.clone());
        opening
            .farming
            .plot_assignments
            .extend(t.successor_plots.clone());
        ledger.credit_passive(catalog, t);

        let actual_wall_h = passive_wall_hours.min(total_wall_h);
        let finish = from_hours + actual_wall_h;
        if ledger.elapsed_hours > finish && !new_plots.is_empty() {
            // Age only the newly credited plot assignments across `[finish, ledger.elapsed_hours]`
            // without re-aging pre-existing plots that already aged to `ledger.elapsed_hours`
            // (leaving `opening` un-aged at `finish` for any subsequent chunk in this window).
            let mut other_plots = BTreeMap::new();
            for plot_id in ledger
                .profile
                .farming
                .plot_assignments
                .keys()
                .filter(|id| !new_plots.contains(*id))
                .cloned()
                .collect::<Vec<_>>()
            {
                if let Some(a) = ledger.profile.farming.plot_assignments.remove(&plot_id) {
                    other_plots.insert(plot_id, a);
                }
            }
            crate::passive::age_farming_bonuses(
                catalog,
                &mut ledger.profile,
                finish,
                ledger.elapsed_hours,
            );
            ledger.profile.farming.plot_assignments.extend(other_plots);
        }
        let aged_to = finish.max(ledger.elapsed_hours);
        for plot_id in new_plots {
            let entry = self
                .last_written_farming_plots
                .entry(plot_id)
                .or_insert(aged_to);
            *entry = entry.max(aged_to);
        }
        let dir = PassiveDirective {
            lane: lane.as_str().into(),
            activity_id: activity_id.to_string(),
            label: label.to_string(),
            slots: actual_slots,
            start_hours: from_hours,
            duration_hours: actual_wall_h,
            supplies_needed: consumed,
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

    /// Try one rush recommendation per independent plot or pen category. Simulate
    /// against the opening profile, reserving the entire active block first.
    /// Never feed a concurrent job items earned inside the same window.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn overlap_mastery(
        &mut self,
        runner: &crate::runner::SimRunner,
        ledger: &mut Ledger,
        window: &PassiveWindow,
        targets: &BTreeMap<String, String>,
        excluded_skills: &BTreeSet<String>,
        order: &[String],
        rng: &mut Xoshiro256PlusPlus,
        token: &SimJobToken,
    ) -> Result<Vec<PassiveDirective>, crate::runner::SimError> {
        use crate::mastery::{MasteryRushRequest, plan_mastery_with_handoff_cost};
        use crate::runner::SimError;
        let catalog = runner.catalog();
        let mut directives = Vec::new();
        if self.has_pending_work(&window.before) {
            return Ok(directives);
        }
        let Some(mut before) = window.available(ledger) else {
            return Ok(directives);
        };
        let from_hours =
            crate::passive::next_checkin_at_or_after(window.from_hours, &before.afk_schedule, 0.);
        let wall = ledger.elapsed_hours - from_hours;
        if wall <= 1e-6 {
            return Ok(directives);
        }
        let slots = count_passive_bucket_slots(catalog, &before);
        let mut used = BTreeSet::new();
        for sid in order
            .iter()
            .filter(|s| matches!(s.as_str(), "MelvorBase:Farming" | "MelvorBase:Ranching"))
        {
            if super::super::upgrades::excludes_training(catalog, excluded_skills, sid) {
                continue;
            }
            let Some(rid) = targets.get(sid) else {
                continue;
            };
            if crate::mastery::owns_rank(catalog, &before, sid, rid)
                || !slots
                    .iter()
                    .any(|(bucket, n)| *n > 0. && Self::lane_skill_id(bucket.lane()) == sid)
            {
                continue;
            }
            before.skills.clone_from(&window.before.skills);
            let lease = runner.cache().prices.checkout_ref(catalog, &before, token);
            let req = MasteryRushRequest {
                profile: before.clone(),
                skill_id: sid.clone(),
                target_rank_id: Some(rid.clone()),
                include_locked: false,
                use_bank_stock: true,
                min_thieving_success_chance: None,
            };
            let base_probes = lease.with_excluded_skills(excluded_skills.clone());
            let mastery_probes = crate::planner::mastery::mastery_probes_for_profile(
                catalog,
                &before,
                sid,
                &base_probes,
            );
            let mut plan = match plan_mastery_with_handoff_cost(
                catalog,
                &req,
                Some(runner.cache()),
                token,
                0.,
                mastery_probes.as_ref(),
                &ledger.ranching,
                from_hours,
            ) {
                Ok(report) => report,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => continue,
            };
            drop(mastery_probes);
            drop(base_probes);
            drop(lease);
            for row in &mut plan.recommended_steps {
                crate::planner::mastery::reconcile_row_potion(catalog, &before, sid, row);
            }
            let mut tried = std::collections::BTreeSet::new();
            // Concurrent plots of the same skill share one potion slot.
            let mut active_setup = None;
            for row in plan.recommended_steps {
                if active_setup
                    .as_ref()
                    .is_some_and(|setup| setup != &row.supply_bill.setup)
                {
                    continue;
                }
                let Some(crate::chain::ChainTarget::Passive(target)) = &row.best_activity_target
                else {
                    continue;
                };
                let Some(bucket) = passive_target_bucket(catalog, target) else {
                    continue;
                };
                if !tried.insert(target.target_id().to_owned())
                    || target.skill_id() != sid
                    || used.contains(&bucket)
                    || slots.get(&bucket).copied().unwrap_or(0.) <= 0.
                {
                    continue;
                }
                // Other categories can reserve inputs, but have not yet
                // earned their XP when this job starts.
                before.skills.clone_from(&window.before.skills);
                let label = row.best_activity_name.as_deref().unwrap_or(&row.title);
                if let PassiveChunkOutcome::Completed(dir) = self.run_passive_chunk(
                    catalog,
                    ledger,
                    &mut before,
                    Some(&row),
                    None,
                    bucket.lane(),
                    target,
                    target.target_id(),
                    label,
                    from_hours,
                    wall,
                    rng,
                    token,
                ) {
                    active_setup = Some(row.supply_bill.setup.clone());
                    used.insert(bucket);
                    directives.push(dir);
                }
            }
        }
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        Ok(directives)
    }

    /// Advance all concurrent passive buckets across `[from_hours, to_hours]` on the
    /// live `Ledger`, debiting actual consumed supplies and crediting real harvests & XP.
    pub(super) fn advance_window(
        &mut self,
        catalog: &GameCatalog,
        ledger: &mut Ledger,
        window: &PassiveWindow,
        rng: &mut Xoshiro256PlusPlus,
        token: &SimJobToken,
    ) -> Vec<PassiveDirective> {
        let from_hours = window.from_hours;
        let elapsed = (ledger.elapsed_hours - from_hours).max(0.0);
        if elapsed <= 1e-6 {
            return Vec::new();
        }
        let Some(mut before) = window.available(ledger) else {
            return Vec::new();
        };
        let bucket_slots = count_passive_bucket_slots(catalog, &before);
        let mut directives = Vec::new();
        let leveling = self.leveling_lanes(&before);
        let window_end = from_hours + elapsed;

        for (bucket, slots) in bucket_slots {
            if slots <= 0.0 || token.is_cancelled() || leveling.contains(&bucket.lane()) {
                continue;
            }
            let lane = bucket.lane();
            // Buckets run concurrently. Carry inventory reservations between
            // them, but an earlier loop's level gains are still in the future.
            before.skills.clone_from(&window.before.skills);
            let mut bucket_budget_slot_h = slots * elapsed;

            // 1. Run all currently-unlocked LP assignments belonging to this bucket.
            let assign_count = self.assignments.len();
            for idx in 0..assign_count {
                if bucket_budget_slot_h <= 1e-6 || token.is_cancelled() {
                    break;
                }
                if self.assignments[idx].bucket != bucket
                    || !self.assignment_needed(&ledger.profile, &self.assignments[idx])
                {
                    continue;
                }
                // Strictly gate on current skill level AND full effective requirements
                // (F5: never run quest-, shop-, category-, or level-locked crops/animals!).
                if before.skill_level(&self.assignments[idx].skill_id)
                    < self.assignments[idx].min_level_required
                    || !passive_target_unlocked(catalog, &before, &self.assignments[idx].target)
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

                let pending = self.assignments[idx].pending_wall_hours;
                let total_wall_h = pending + wall_h;
                let launch = from_hours + elapsed - bucket_budget_slot_h / slots;
                let target = self.assignments[idx].target.clone();
                let activity_id = self.assignments[idx].activity_id.clone();
                let label = self.assignments[idx].label.clone();
                let stop = if self.assignments[idx].supplies_route {
                    None
                } else {
                    self.remaining_xp(&ledger.profile, &self.assignments[idx].skill_id)
                        .map(PassiveGoal::Experience)
                };
                let raw_start = (launch - pending).max(0.);
                let (chunk_start, chunk_wall_h) =
                    if has_continuing_target(catalog, &before, &ledger.ranching, &target) {
                        (raw_start, total_wall_h)
                    } else {
                        let snapped = crate::passive::next_checkin_at_or_after(
                            raw_start,
                            &before.afk_schedule,
                            0.,
                        );
                        let shrunk = (window_end - snapped).max(0.0).min(total_wall_h);
                        if shrunk <= 1e-6 {
                            continue;
                        }
                        (snapped, shrunk)
                    };

                match self.run_passive_chunk(
                    catalog,
                    ledger,
                    &mut before,
                    None,
                    stop,
                    lane,
                    &target,
                    &activity_id,
                    &label,
                    chunk_start,
                    chunk_wall_h,
                    rng,
                    token,
                ) {
                    PassiveChunkOutcome::Completed(dir) => {
                        self.assignments[idx].pending_wall_hours = 0.0;
                        let actual_slot_h = dir.duration_hours * (dir.slots as f64);
                        self.assignments[idx].remaining_slot_hours =
                            (self.assignments[idx].remaining_slot_hours - actual_slot_h).max(0.0);
                        let consumed_wall = ((chunk_start + dir.duration_hours) - launch).max(0.0);
                        bucket_budget_slot_h =
                            (bucket_budget_slot_h - consumed_wall * slots).max(0.0);
                        directives.push(dir);
                    }
                    PassiveChunkOutcome::SubCycleWait => {
                        // Window shorter than 1 growth/product cycle with stocked inputs:
                        // carry time forward cleanly and reserve bucket slot-hours.
                        self.assignments[idx].pending_wall_hours = chunk_wall_h;
                        let consumed_wall = ((chunk_start + chunk_wall_h) - launch).max(wall_h);
                        bucket_budget_slot_h =
                            (bucket_budget_slot_h - consumed_wall * slots).max(0.0);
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
                    .pick_best_unlocked_template_for_bucket(
                        catalog,
                        &before,
                        &bucket,
                        true,
                        &BTreeSet::new(),
                    )
                    .cloned()
            {
                let wall_h = bucket_budget_slot_h / slots;
                let launch = from_hours + elapsed - wall_h;
                let (chunk_start, chunk_wall_h) =
                    if has_continuing_target(catalog, &before, &ledger.ranching, &tpl.target) {
                        (launch, wall_h)
                    } else {
                        let snapped = crate::passive::next_checkin_at_or_after(
                            launch,
                            &before.afk_schedule,
                            0.,
                        );
                        (snapped, (window_end - snapped).max(0.0))
                    };
                if chunk_wall_h > 1e-6 {
                    let stop = self
                        .remaining_xp(&ledger.profile, Self::lane_skill_id(lane))
                        .filter(|&xp| xp > 1e-9)
                        .map(PassiveGoal::Experience);
                    if let PassiveChunkOutcome::Completed(dir) = self.run_passive_chunk(
                        catalog,
                        ledger,
                        &mut before,
                        None,
                        stop,
                        lane,
                        &tpl.target,
                        &tpl.activity_id,
                        &tpl.label,
                        chunk_start,
                        chunk_wall_h,
                        rng,
                        token,
                    ) {
                        directives.push(dir);
                    }
                }
            }
        }

        if !leveling.is_empty() {
            before.skills.clone_from(&window.before.skills);
            directives.extend(self.run_leveling(
                catalog, ledger, before, leveling, from_hours, elapsed, rng, token,
            ));
        }
        directives
    }

    /// Choose one method per independent category. Supply quotes may price
    /// missing items. The paid run can only choose from stock at launch.
    fn leveling_orders(
        &self,
        catalog: &GameCatalog,
        window: LevelingWindow<'_>,
        lane: PassiveLane,
        failed: Option<&BTreeSet<String>>,
        excluded_skills: &BTreeSet<String>,
        token: &SimJobToken,
    ) -> Vec<LevelingOrder> {
        use rand_core::SeedableRng;
        let sid = Self::lane_skill_id(lane);
        let LevelingWindow {
            profile,
            ranching,
            start,
            hours: window_hours,
        } = window;
        let level = profile.skill_level(sid);
        let remaining = self.remaining_xp(profile, sid).unwrap_or_default();
        if remaining <= 1e-9 || window_hours <= 1e-6 || token.is_cancelled() {
            return Vec::new();
        }
        let stock = |id: &str| {
            profile
                .owned_pool
                .bank_quantity(id)
                .max(profile.owned_pool.consumable_quantity(id))
        };
        let capacities = count_passive_bucket_slots(catalog, profile);
        // Only independent categories racing to the same XP goal need a
        // timeline. A single family can span thousands of paid product ticks.
        let shares_goal = capacities
            .iter()
            .filter(|(bucket, slots)| {
                bucket.lane() == lane && **slots > 0. && self.templates.contains_key(*bucket)
            })
            .nth(1)
            .is_some();
        let quote = |tpl: &PassiveTemplate, gap: f64| {
            let (q_start, q_hours) =
                if has_continuing_target(catalog, profile, ranching, &tpl.target) {
                    (start, window_hours)
                } else {
                    let snapped =
                        crate::passive::next_checkin_at_or_after(start, &profile.afk_schedule, 0.);
                    let shrunk = (start + window_hours - snapped).max(0.0);
                    if shrunk <= 1e-6 {
                        return None;
                    }
                    (snapped, shrunk)
                };
            let demand = PassiveDemand {
                target: tpl.target.clone(),
                duration_hours_cap: Some(q_hours),
                assume_infinite_inputs: failed.is_some(),
                // Quote feed at full demand. A treat may run out without
                // invalidating the animal or forcing a new supply chain.
                supplied_treats: (failed.is_some() && lane == PassiveLane::Ranching)
                    .then(BTreeSet::new),
                ..PassiveDemand::farming("", 0)
            };
            let mut plan = training_slots(catalog, profile, demand);
            plan.ranching = ranching.clone();
            if plan.allocations.first()?.assigned_slots.is_empty() {
                return None;
            }
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x66696e697368);
            let t = simulate_passive_window(
                catalog,
                profile,
                &plan,
                &mut rng,
                token,
                Some(if shares_goal {
                    PassiveGoal::LevelingQuote(gap)
                } else {
                    PassiveGoal::Experience(gap)
                }),
                q_start,
            )?;
            let xp = t.xp_by_skill.get(sid).copied().unwrap_or_default();
            let continuing = t.successor_plots.values().any(|a| a.crop.is_some())
                || t.successor_ranching.occupied().next().is_some();
            if xp <= 0. && !continuing {
                return None;
            }
            let rate = xp / t.passive_wall_hours.max(1e-6);
            let mut needs = t.ingredients_consumed;
            for other in [
                &t.automation_items_consumed,
                &t.compost_consumed,
                &t.consumables_consumed,
            ] {
                crate::stock::add(&mut needs, other);
            }
            let stocked = needs.iter().all(|(id, &n)| stock(id) >= n);
            Some((
                (stocked, rate),
                needs,
                t.leveling_events.unwrap_or_default(),
            ))
        };
        let mut winners = Vec::new();
        for (bucket, slots) in capacities {
            if bucket.lane() != lane || slots <= 0. {
                continue;
            }
            let Some(list) = self.templates.get(&bucket) else {
                continue;
            };
            let mut best: Option<LevelingOrder> = None;
            for tpl in list
                .iter()
                .filter(|t| {
                    t.min_level_required <= level
                        && passive_target_unlocked(catalog, profile, &t.target)
                })
                .take(16)
            {
                if token.is_cancelled() {
                    return Vec::new();
                }
                let Some((priority, needs, events)) = quote(tpl, remaining) else {
                    continue;
                };
                if best.as_ref().is_some_and(|b| priority <= b.priority) {
                    continue;
                }
                if let Some(failed) = failed
                    && needs.iter().any(|(id, &n)| {
                        stock(id) < n
                            && (failed.contains(id)
                                || !catalog
                                    .acquisition_index
                                    .sources_for_item(id, profile, false)
                                    .iter()
                                    .any(|s| {
                                        s.kind != mi2_data::acquisition::SourceKind::UseBankStock
                                            && !crate::chain::probes::source_uses_excluded_skill(
                                                catalog,
                                                profile,
                                                excluded_skills,
                                                &s.source_id,
                                            )
                                    }))
                    })
                {
                    continue;
                }
                best = Some(LevelingOrder {
                    bucket: bucket.clone(),
                    template: tpl.clone(),
                    priority,
                    needs,
                    events,
                    goal: remaining,
                });
            }
            winners.extend(best);
        }
        winners.sort_by(|a, b| {
            b.priority
                .0
                .cmp(&a.priority.0)
                .then_with(|| b.priority.1.total_cmp(&a.priority.1))
        });
        // Order by real harvest times, including pending timers and manual
        // check-ins. A single late event must not beat two earlier ones.
        if winners.len() > 1 {
            let mut events: Vec<_> = winners
                .iter()
                .enumerate()
                .flat_map(|(i, w)| w.events.iter().map(move |&(time, xp)| (time, i, xp)))
                .collect();
            events.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut gap = remaining;
            let mut shares = vec![0.; winners.len()];
            for (_, i, xp) in events {
                shares[i] += xp.min(gap);
                gap -= xp;
                if gap <= 1e-9 {
                    break;
                }
            }
            if gap <= 1e-9 {
                for (w, share) in winners.iter_mut().zip(shares) {
                    w.goal = share;
                }
                winners.retain(|w| w.goal > 1e-9);
                if failed.is_some() {
                    for w in &mut winners {
                        if w.goal < remaining
                            && let Some((_, needs, _)) = quote(&w.template, w.goal)
                        {
                            w.needs = needs;
                        }
                    }
                }
            }
        }
        winners
    }

    fn any_continuing_for_leveling(&self, catalog: &GameCatalog, ledger: &Ledger) -> bool {
        [PassiveLane::Farming, PassiveLane::Ranching]
            .into_iter()
            .any(|lane| {
                let sid = Self::lane_skill_id(lane);
                if self.remaining_xp(&ledger.profile, sid).unwrap_or_default() <= 1e-9 {
                    return false;
                }
                let level = ledger.profile.skill_level(sid);
                self.templates.iter().any(|(bucket, list)| {
                    bucket.lane() == lane
                        && list.iter().any(|tpl| {
                            tpl.min_level_required <= level
                                && passive_target_unlocked(catalog, &ledger.profile, &tpl.target)
                                && has_continuing_target(
                                    catalog,
                                    &ledger.profile,
                                    &ledger.ranching,
                                    &tpl.target,
                                )
                        })
                })
            })
    }

    /// Replenish each input once, net of the inventory shared by all plots.
    #[allow(clippy::too_many_arguments)]
    pub fn required_replenishments_for_lane(
        &self,
        catalog: &GameCatalog,
        ledger: &Ledger,
        lane: PassiveLane,
        window_hours: f64,
        failed: &BTreeSet<String>,
        excluded_skills: &BTreeSet<String>,
        token: &SimJobToken,
    ) -> Vec<(String, u64)> {
        let window = if self.any_continuing_for_leveling(catalog, ledger) {
            LevelingWindow::next(ledger, window_hours)
        } else {
            LevelingWindow {
                profile: &ledger.profile,
                ranching: &ledger.ranching,
                start: crate::passive::next_checkin_at_or_after(
                    ledger.elapsed_hours,
                    &ledger.profile.afk_schedule,
                    0.,
                ),
                hours: window_hours,
            }
        };
        let orders =
            self.leveling_orders(catalog, window, lane, Some(failed), excluded_skills, token);
        let mut order = Vec::new();
        let mut total = BTreeMap::<String, u64>::new();
        for w in orders {
            for (id, &n) in &w.needs {
                if !total.contains_key(id) && n > 0 {
                    order.push(id.clone());
                }
            }
            crate::stock::add(&mut total, &w.needs);
        }
        let pool = &ledger.profile.owned_pool;
        order
            .into_iter()
            .filter_map(|id| {
                let stock = pool.bank_quantity(&id).max(pool.consumable_quantity(&id));
                let missing = total[&id].saturating_sub(stock);
                (missing > 0).then_some((id, missing))
            })
            .collect()
    }

    /// Dedicated support jobs reuse the same payment, progress and timer
    /// rules as a concurrent plot. Their duration is charged by the caller.
    pub(super) fn grow_item(
        &mut self,
        catalog: &GameCatalog,
        ledger: &mut Ledger,
        order: CropOrder<'_>,
        rng: &mut Xoshiro256PlusPlus,
        token: &SimJobToken,
    ) -> Option<PassiveDirective> {
        self.last_written_farming_plots.clear();
        let CropOrder {
            recipe,
            quantity,
            hours,
        } = order;
        let target = PassiveTarget::Farming {
            recipe_id: recipe.id.clone(),
        };
        let start_h = ledger.elapsed_hours;
        let launch = if has_continuing_target(catalog, &ledger.profile, &ledger.ranching, &target) {
            start_h
        } else {
            crate::passive::next_checkin_at_or_after(start_h, &ledger.profile.afk_schedule, 0.)
        };
        let saved_ledger = (launch > start_h).then(|| ledger.clone());
        if launch > start_h {
            ledger.advance_elapsed(catalog, launch);
        }
        let mut opening = ledger.profile.clone();
        let PassiveChunkOutcome::Completed(mut directive) = self.run_passive_chunk(
            catalog,
            ledger,
            &mut opening,
            None,
            Some(PassiveGoal::Item(&recipe.product.item_id, quantity)),
            PassiveLane::Farming,
            &target,
            &format!("farming:{}", recipe.id),
            &recipe.display_name,
            launch,
            hours,
            rng,
            token,
        ) else {
            if let Some(prev) = saved_ledger {
                *ledger = prev;
            }
            return None;
        };
        directive.note = format!("Dedicated Farming harvest for {}", recipe.display_name);
        Some(directive)
    }

    /// Quote fees with the real unlocked slots, finite inputs, and pending
    /// timers. Only the independent replay below may spend GP or earn progress.
    pub(super) fn fee_shortfall(
        &self,
        catalog: &GameCatalog,
        ledger: &Ledger,
        hours: f64,
        token: &SimJobToken,
    ) -> u64 {
        use rand_core::SeedableRng;
        const GOLD: &str = "MelvorBase:GoldPieces";
        let gold_key = crate::planner::ledger::currency_balance_key(&ledger.profile, GOLD);
        let wallet = ledger.profile.owned_pool.currency(gold_key).max(0);
        let mut quote = Ledger::new(ledger.profile.clone(), ledger.profile.afk_schedule.clone());
        quote.ranching = ledger.ranching.clone();
        quote.elapsed_hours = ledger.elapsed_hours;
        let budget = i64::MAX / 4;
        quote.profile.owned_pool.set_currency(gold_key, budget);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x66656573);
        self.clone().finish_passive_chunk(
            catalog,
            &mut quote,
            ledger.elapsed_hours,
            hours,
            &mut rng,
            token,
        );
        let paid = budget.saturating_sub(quote.profile.owned_pool.currency(gold_key));
        paid.saturating_sub(wallet).max(0) as u64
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
        self.last_written_farming_plots.clear();
        if chunk_hours <= 1e-6 {
            return Vec::new();
        }
        let lanes = [PassiveLane::Farming, PassiveLane::Ranching];
        let any_continuing = self.any_continuing_for_leveling(catalog, ledger);
        let (launch, saved_ledger) = if any_continuing {
            (from_hours, None)
        } else {
            let snapped = crate::passive::next_checkin_at_or_after(
                from_hours,
                &ledger.profile.afk_schedule,
                0.,
            );
            if snapped > from_hours {
                let saved = ledger.clone();
                if snapped > ledger.elapsed_hours {
                    ledger.advance_elapsed(catalog, snapped);
                }
                (snapped, Some(saved))
            } else {
                (from_hours, None)
            }
        };
        let dirs = self.run_leveling(
            catalog,
            ledger,
            ledger.profile.clone(),
            lanes,
            launch,
            chunk_hours,
            rng,
            token,
        );
        if dirs.is_empty()
            && let Some(prev) = saved_ledger
        {
            *ledger = prev;
        }
        dirs
    }

    #[allow(clippy::too_many_arguments)]
    fn run_leveling(
        &mut self,
        catalog: &GameCatalog,
        ledger: &mut Ledger,
        mut before: PlayerProfile,
        lanes: impl IntoIterator<Item = PassiveLane>,
        from_hours: f64,
        chunk_hours: f64,
        rng: &mut Xoshiro256PlusPlus,
        token: &SimJobToken,
    ) -> Vec<PassiveDirective> {
        let starting_skills = before.skills.clone();
        let mut directives = Vec::new();
        let window_end = from_hours + chunk_hours;
        let window = LevelingWindow {
            profile: &before,
            ranching: &ledger.ranching,
            start: from_hours,
            hours: chunk_hours,
        };
        let orders: Vec<_> = lanes
            .into_iter()
            .flat_map(|lane| {
                self.leveling_orders(catalog, window, lane, None, &BTreeSet::new(), token)
            })
            .collect();
        for order in orders {
            if token.is_cancelled() {
                break;
            }
            let bucket = order.bucket;
            let lane = bucket.lane();
            let sid = Self::lane_skill_id(lane);
            before.skills.clone_from(&starting_skills);
            let remaining = self
                .remaining_xp(&ledger.profile, sid)
                .unwrap_or_default()
                .min(order.goal);
            if remaining <= 1e-9 {
                continue;
            }
            // A previous bucket may have spent a shared input. Try another
            // unlocked template without changing the per-bucket XP stop.
            let alternatives = self.templates.get(&bucket).cloned().unwrap_or_default();
            for tpl in std::iter::once(&order.template).chain(
                alternatives
                    .iter()
                    .filter(|t| t.target != order.template.target),
            ) {
                if tpl.min_level_required > before.skill_level(sid)
                    || !passive_target_unlocked(catalog, &before, &tpl.target)
                {
                    continue;
                }
                let (launch, wall_h) =
                    if has_continuing_target(catalog, &before, &ledger.ranching, &tpl.target) {
                        (from_hours, chunk_hours)
                    } else {
                        let snapped = crate::passive::next_checkin_at_or_after(
                            from_hours,
                            &before.afk_schedule,
                            0.,
                        );
                        let shrunk = (window_end - snapped).max(0.0);
                        if shrunk <= 1e-6 {
                            continue;
                        }
                        (snapped, shrunk)
                    };
                if let PassiveChunkOutcome::Completed(dir) = self.run_passive_chunk(
                    catalog,
                    ledger,
                    &mut before,
                    None,
                    Some(PassiveGoal::Experience(remaining)),
                    lane,
                    &tpl.target,
                    &tpl.activity_id,
                    &tpl.label,
                    launch,
                    wall_h,
                    rng,
                    token,
                ) {
                    let mut used = dir.duration_hours * dir.slots as f64;
                    for a in self
                        .assignments
                        .iter_mut()
                        .filter(|a| a.bucket == bucket && a.target == tpl.target)
                    {
                        let done = used.min(a.remaining_slot_hours);
                        a.remaining_slot_hours -= done;
                        a.pending_wall_hours = 0.;
                        used -= done;
                        if used <= 1e-9 {
                            break;
                        }
                    }
                    directives.push(dir);
                    break;
                }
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

    #[test]
    fn ranching_prices_pen_upgrades_and_pays_only_owned_treats() {
        use super::super::{
            game,
            lp::solve_macro_lp,
            matrix::build_activity_matrix,
            unlocks::{UnlockEffect, discover_campaign_unlocks, screen_unlocks},
        };
        use crate::runner::SimRunner;
        use mi2_data::profile::RanchingEnclosureAssignment;

        let Some(catalog) = game::real_catalog() else {
            return;
        };
        let mut p = PlayerProfile::default();
        let sid = "MelvorBase:Ranching";
        let gold = "MelvorBase:GoldPieces";
        let land = "MelvorBase:Land1";
        let cow = "MelvorBase:Cow";
        p.set_skill_level(sid, 74);
        p.set_item_statistic(
            "MelvorBase:WoodcuttingItemGained",
            "MelvorBase:NormalLog",
            200.,
        );
        p.currency_statistics
            .entry("MelvorBase:BankCurrencyFromSale".into())
            .or_default()
            .insert(gold.into(), 20_000.);
        p.owned_pool.set_currency(gold, 1_000_000);
        p.ranching.unlocked_lands.insert(land.into());
        p.ranching.enclosures.insert(
            land.into(),
            RanchingEnclosureAssignment {
                enclosure_id: "MelvorBase:CowSheepEnclosureI".into(),
                auto_buy_animals: BTreeSet::from([cow.into()]),
                ..Default::default()
            },
        );
        p.owned_pool
            .set_bank_quantity("MelvorBase:NormalLog", 5_000);
        let token = SimJobToken::new();
        let runner = SimRunner::new(catalog.clone().into(), p.clone());
        let matrix = build_activity_matrix(
            &runner,
            &p,
            &BTreeMap::from([(sid.to_owned(), 75)]),
            &BTreeSet::new(),
            true,
            true,
            false,
            &token,
        )
        .unwrap();
        let animal = &catalog.ranching_animals[cow];
        assert!(animal.eats.is_empty() && !animal.treats.is_empty());
        let is_cow = |target: &PassiveTarget| matches!(target, PassiveTarget::Ranching { animal_id, .. } if animal_id == cow);
        let column = matrix
            .columns
            .iter()
            .find(|c| matches!(&c.action, ColumnAction::Passive {target, ..} if is_cow(target)))
            .unwrap();
        assert!(column.xp_per_unit[sid] > 0.);
        for treat in &animal.treats {
            assert!(!column.inputs_per_unit.contains_key(&treat.item_id));
        }
        let overlay = Default::default();
        let sol = solve_macro_lp(&matrix, &overlay, false).unwrap();
        assert!(sol.total_xp_by_skill[sid] > 0.);
        let candidates = discover_campaign_unlocks(
            &runner,
            &p,
            &matrix,
            &sol,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &token,
            |_| {},
        )
        .unwrap();
        let screened = screen_unlocks(catalog, &p, &matrix, &sol, &overlay, candidates, 20, &token);
        assert!(screened.iter().any(|u| {
            let UnlockEffect::Ranching(inv) = &u.unlock.effect else {
                return false;
            };
            inv.keeps_animals()
                && inv
                    .enclosure(catalog, &p)
                    .is_some_and(|enc| enc.animal_limit > 2)
        }));
        // A two-cow pen and a three-cow pen must not be priced as six cows.
        let mut mixed = p.clone();
        let second = "MelvorBase:Land2";
        mixed.ranching.unlocked_lands.insert(second.into());
        let mut pen = mixed.ranching.enclosures[land].clone();
        pen.enclosure_id = "MelvorBase:CowSheepEnclosureII".into();
        mixed.ranching.enclosures.insert(second.into(), pen);
        let mixed_matrix = build_activity_matrix(
            &runner,
            &mixed,
            &matrix.target_levels,
            &BTreeSet::new(),
            true,
            true,
            false,
            &token,
        )
        .unwrap();
        let mixed_cow = mixed_matrix
            .columns
            .iter()
            .find(|c| c.id == column.id)
            .unwrap();
        let relative_rate = mixed_cow.xp_per_unit[sid] / column.xp_per_unit[sid];
        assert!(
            (1.15..1.35).contains(&relative_rate),
            "per-pen XP ratio {relative_rate}"
        );

        let mut lane = PassiveLaneEngine::from_lp(catalog, &matrix, &sol);
        for list in lane.templates.values_mut() {
            list.retain(|t| is_cow(&t.target));
        }
        let treat = &animal.treats[0];
        p.owned_pool
            .set_bank_quantity(&treat.item_id, treat.quantity as u64);
        let mut ledger = Ledger::new(p.clone(), p.afk_schedule.clone());
        let orders = lane.leveling_orders(
            catalog,
            LevelingWindow::next(&ledger, 24.),
            PassiveLane::Ranching,
            Some(&BTreeSet::new()),
            &BTreeSet::new(),
            &token,
        );
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].needs[&treat.item_id], treat.quantity as u64);
        assert!(orders[0].events.is_empty());
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(1902);
        let dirs = lane.finish_passive_chunk(catalog, &mut ledger, 0., 24., &mut rng, &token);
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].expected_xp > 0.);
        assert_eq!(ledger.profile.owned_pool.bank_quantity(&treat.item_id), 0);
        assert!(ledger.profile.owned_pool.currency(gold) < 1_000_000);
    }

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
    fn dedicated_harvest_stops_at_first_item_and_xp_windows_carry_paid_crops() {
        let (catalog, mut profile) = test_farming_catalog();
        let recipe = &catalog.farming_recipes["test:Crop"];
        let token = SimJobToken::new();
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let mut lane = PassiveLaneEngine::default();
        profile.owned_pool.set_bank_quantity("test:Seed", 40);
        let mut ledger = Ledger::new(profile.clone(), Default::default());
        let dir = lane
            .grow_item(
                &catalog,
                &mut ledger,
                CropOrder {
                    recipe,
                    quantity: 1,
                    hours: 24.,
                },
                &mut rng,
                &token,
            )
            .unwrap();
        assert_eq!(dir.supplies_needed["test:Seed"], 1);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Seed"), 39);
        assert_eq!(dir.duration_hours, 1.);
        assert_eq!(dir.expected_outputs["test:Crop"], 2);

        profile.owned_pool.set_bank_quantity("test:Seed", 1);
        let mut ledger = Ledger::new(profile, Default::default());
        let target = PassiveTarget::Farming {
            recipe_id: recipe.id.clone(),
        };
        for half in 0..2 {
            let mut opening = ledger.profile.clone();
            let PassiveChunkOutcome::Completed(step) = lane.run_passive_chunk(
                &catalog,
                &mut ledger,
                &mut opening,
                None,
                Some(PassiveGoal::Experience(10_000.)),
                PassiveLane::Farming,
                &target,
                &recipe.id,
                &recipe.display_name,
                half as f64 / 2.,
                0.5,
                &mut rng,
                &token,
            ) else {
                panic!("lost half-cycle {half}")
            };
            assert_eq!(step.duration_hours, 0.5);
            assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Seed"), 0);
            assert_eq!(
                ledger.profile.owned_pool.bank_quantity("test:Crop"),
                2 * half
            );
            assert_eq!(step.expected_xp, 100. * half as f64);
        }
    }

    fn crop_lane(target: u32) -> PassiveLaneEngine {
        let bucket = PassiveSlotBucket::FarmingCategory("test:Cat".into());
        let crop = PassiveTemplate {
            min_level_required: 1,
            activity_id: "passive:test:Crop".into(),
            label: "Crop".into(),
            target: PassiveTarget::Farming {
                recipe_id: "test:Crop".into(),
            },
            xp_per_slot_hr: 100.,
            inputs_per_slot_hr: BTreeMap::from([("test:Seed".into(), 1.)]),
        };
        PassiveLaneEngine {
            assignments: vec![LaneAssignment {
                bucket: bucket.clone(),
                skill_id: "MelvorBase:Farming".into(),
                min_level_required: 1,
                label: crop.label.clone(),
                target: crop.target.clone(),
                activity_id: crop.activity_id.clone(),
                remaining_slot_hours: 1.,
                pending_wall_hours: 0.,
                supplies_route: false,
                sale_only: false,
                inputs_per_slot_hr: crop.inputs_per_slot_hr.clone(),
            }],
            templates: BTreeMap::from([(bucket, vec![crop])]),
            target_levels: BTreeMap::from([("MelvorBase:Farming".into(), target)]),
            ..Default::default()
        }
    }

    #[test]
    fn retiring_sales_preserves_xp_and_ingredient_demand() {
        let (_, profile) = test_farming_catalog();
        let mut lane = crop_lane(5);
        lane.assignments[0].sale_only = true;
        lane.assignments[0].supplies_route = true;
        lane.retire_sales();
        assert!(lane.assignment_needed(&profile, &lane.assignments[0]));
        lane.target_levels.clear();
        let mut ingredient = lane.assignments[0].clone();
        ingredient.sale_only = false;
        ingredient.supplies_route = true;
        lane.assignments.push(ingredient);
        lane.retire_sales();
        assert!(!lane.assignment_needed(&profile, &lane.assignments[0]));
        assert!(lane.assignment_needed(&profile, &lane.assignments[1]));
    }

    #[test]
    fn a_continuing_crop_can_only_be_harvested_once_in_a_shared_window() {
        let (catalog, mut profile) = test_farming_catalog();
        profile.owned_pool.set_bank_quantity("test:Seed", 1);
        let mut ledger = Ledger::new(profile, Default::default());
        let mut lane = crop_lane(5);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let token = SimJobToken::new();
        for until in [0.5, 3.] {
            let window = PassiveWindow::start(&ledger);
            ledger.elapsed_hours = until;
            lane.advance_window(&catalog, &mut ledger, &window, &mut rng, &token);
        }
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Seed"), 0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Crop"), 2);
        assert_eq!(ledger.profile.skills["MelvorBase:Farming"].xp, 100.);
        assert!(
            ledger.profile.farming.plot_assignments["test:Plot1"]
                .crop
                .is_none()
        );
    }

    #[test]
    fn an_active_window_uses_a_finite_seed_order_and_the_launch_inventory() {
        let (catalog, mut profile) = test_farming_catalog();
        profile.owned_pool.set_bank_quantity("test:Seed", 1);
        let mut ledger = Ledger::new(profile, Default::default());
        let mut lane = crop_lane(2);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let token = SimJobToken::new();
        assert!(
            lane.required_replenishments(&catalog, &ledger, 12., &BTreeSet::new(), &token)
                .is_empty()
        );
        let mut window = PassiveWindow::start(&ledger);
        // The active job might deliver seeds, but none exists at launch.
        window.before.owned_pool.set_bank_quantity("test:Seed", 0);
        ledger.elapsed_hours = 12.;
        assert!(
            lane.advance_window(&catalog, &mut ledger, &window, &mut rng, &token)
                .is_empty()
        );
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Seed"), 1);
        let window = PassiveWindow::start(&ledger);
        ledger.elapsed_hours = 24.;
        let dirs = lane.advance_window(&catalog, &mut ledger, &window, &mut rng, &token);
        assert_eq!(dirs.len(), 1);
        assert_eq!((dirs[0].start_hours, dirs[0].duration_hours), (12., 1.));
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Seed"), 0);
        assert!(!lane.has_pending_work(&ledger.profile));
        // A delivery is a distinct requirement even at the XP target.
        lane.assignments[0].remaining_slot_hours = 3.;
        lane.assignments[0].supplies_route = true;
        assert_eq!(
            lane.required_replenishments(&catalog, &ledger, 12., &BTreeSet::new(), &token)["test:Seed"],
            4
        );
    }

    #[test]
    fn a_finished_level_assignment_retires_before_a_later_active_window() {
        let (catalog, mut profile) = test_farming_catalog();
        profile.owned_pool.set_bank_quantity("test:Seed", 10);
        let mut ledger = Ledger::new(profile, Default::default());
        let mut lane = crop_lane(2);
        lane.assignments[0].remaining_slot_hours = 6.;
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let token = SimJobToken::new();
        let dirs = lane.finish_passive_chunk(&catalog, &mut ledger, 0., 3., &mut rng, &token);
        assert_eq!(dirs[0].duration_hours, 1.);
        assert_eq!(lane.assignments[0].remaining_slot_hours, 5.);
        assert!(!lane.has_pending_work(&ledger.profile));
        ledger.elapsed_hours = 1.;
        let window = PassiveWindow::start(&ledger);
        ledger.elapsed_hours = 3.;
        assert!(
            lane.advance_window(&catalog, &mut ledger, &window, &mut rng, &token)
                .is_empty()
        );
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Seed"), 9);
        // An LP ingredient demand still has work to do at this level.
        lane.assignments[0].supplies_route = true;
        assert!(lane.has_pending_work(&ledger.profile));
    }

    #[test]
    fn two_categories_share_one_xp_demand_and_one_seed_budget() {
        let (mut catalog, mut profile) = test_farming_catalog();
        let mut lane = crop_lane(2);
        let mut cat = catalog.farming_categories["test:Cat"].clone();
        cat.id = "test:Herbs".into();
        let mut plot = catalog.farming_plots["test:Plot1"].clone();
        plot.category = cat.id.clone();
        plot.id = "test:Plot2".into();
        profile.farming.unlocked_plots.insert(plot.id.clone());
        let mut herb = catalog.farming_recipes["test:Crop"].clone();
        herb.id = "test:Herb".into();
        herb.category = cat.id.clone();
        let mut tpl = lane.templates.values().next().unwrap()[0].clone();
        tpl.target = PassiveTarget::Farming {
            recipe_id: herb.id.clone(),
        };
        lane.templates.insert(
            PassiveSlotBucket::FarmingCategory(cat.id.clone()),
            vec![tpl],
        );
        catalog.farming_categories.insert(cat.id.clone(), cat);
        catalog.farming_plots.insert(plot.id.clone(), plot);
        catalog.farming_recipes.insert(herb.id.clone(), herb);
        profile.owned_pool.set_bank_quantity("test:Seed", 1);
        let ledger = Ledger::new(profile, Default::default());
        assert_eq!(
            count_passive_bucket_slots(&catalog, &ledger.profile)
                .keys()
                .filter(|b| b.lane() == PassiveLane::Farming)
                .count(),
            2
        );
        assert!(
            lane.required_replenishments_for_lane(
                &catalog,
                &ledger,
                PassiveLane::Farming,
                24.,
                &Default::default(),
                &Default::default(),
                &SimJobToken::new()
            )
            .is_empty()
        );
    }

    #[test]
    fn an_xp_stop_never_buys_a_full_day_or_funds_competing_crops() {
        let (catalog, mut profile) = test_farming_catalog();
        let template = PassiveTemplate {
            min_level_required: 1,
            activity_id: "passive:test:Crop".into(),
            label: "Crop".into(),
            target: PassiveTarget::Farming {
                recipe_id: "test:Crop".into(),
            },
            xp_per_slot_hr: 100.,
            inputs_per_slot_hr: BTreeMap::from([("test:Seed".into(), 1.)]),
        };
        let lane = PassiveLaneEngine {
            templates: BTreeMap::from([(
                PassiveSlotBucket::FarmingCategory("test:Cat".into()),
                vec![template.clone(), template],
            )]),
            target_levels: BTreeMap::from([("MelvorBase:Farming".into(), 2)]),
            ..Default::default()
        };
        profile.owned_pool.set_bank_quantity("test:Seed", 1);
        let ledger = Ledger::new(profile, Default::default());
        assert!(
            lane.required_replenishments_for_lane(
                &catalog,
                &ledger,
                PassiveLane::Farming,
                24.,
                &Default::default(),
                &Default::default(),
                &SimJobToken::new()
            )
            .is_empty()
        );
    }

    fn mastery_farm() -> (GameCatalog, PlayerProfile) {
        let (mut catalog, profile) = test_farming_catalog();
        let sid = "MelvorBase:Farming";
        let goal = serde_json::json!({
            "Type":"MelvorBase:FarmingHarvestRecipe",
            "Data":{"Recipe":"test:Crop","MaxProgress":1}
        });
        catalog.mastery_guild_tasks.insert(
            "harvest".into(),
            mi2_data::MasteryGuildTask {
                id: "harvest".into(),
                skill_id: Some(sid.into()),
                category: "novice".into(),
                custom_description: None,
                goal: Some(goal),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        catalog.mastery_guild_ranks.insert(
            "rank".into(),
            mi2_data::MasteryGuildRank {
                id: "rank".into(),
                skill_id: Some(sid.into()),
                display_name: "Farmer".into(),
                point_percent_required: 1.,
            },
        );
        (catalog, profile)
    }

    #[test]
    fn stocked_farm_finishes_inside_mining_without_extending_the_guide() {
        use crate::planner::{Goal, PlannerRequest, plan_route};
        let (mut catalog, mut profile) = mastery_farm();
        let sid = "MelvorBase:Mining";
        catalog.skills.insert(
            sid.into(),
            Skill {
                id: sid.into(),
                display_name: "Mining".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        catalog.mining_recipes.insert(
            "ore".into(),
            mi2_data::MiningRecipe {
                id: "ore".into(),
                display_name: "Ore".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 1.,
                base_interval: 2000.,
                base_product_chance: 1.,
                product: ItemQty {
                    item_id: "test:Crop".into(),
                    quantity: 1,
                },
                random_products_per_hit: vec![],
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut task = catalog.mastery_guild_tasks["harvest"].clone();
        task.id = "mine".into();
        task.skill_id = Some(sid.into());
        task.goal = Some(
            serde_json::json!({"Type":"MelvorBase:MiningMineRock","Data":{"Recipe":"ore","MaxProgress":3600}}),
        );
        catalog.mastery_guild_tasks.insert(task.id.clone(), task);
        catalog.mastery_guild_ranks.insert(
            "miner".into(),
            mi2_data::MasteryGuildRank {
                id: "miner".into(),
                skill_id: Some(sid.into()),
                display_name: "Miner".into(),
                point_percent_required: 1.,
            },
        );
        profile.owned_pool.set_bank_quantity("test:Seed", 1);
        let runner = crate::runner::SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let guide = |bank| {
            let req = PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Guide {
                    targets: BTreeMap::from([(sid.into(), 1)]),
                    mastery_targets: BTreeMap::from([
                        (sid.into(), "miner".into()),
                        ("MelvorBase:Farming".into(), "rank".into()),
                    ]),
                    max_all_masteries: false,
                    allow_sell_surplus: false,
                    use_bank_stock: bank,
                },
                max_upgrades: 0,
                setup_hours: 0.,
                excluded_skills: Default::default(),
                deep: false,
            };
            plan_route(&runner, &req, &SimJobToken::new())
                .unwrap()
                .guide
                .unwrap()
                .fastest
                .unwrap()
        };
        let best = guide(true);
        assert_eq!(best.route.completed, 1, "{:?}", best.route.warnings);
        assert_eq!(best.passive_summary.len(), 1);
        assert_eq!(best.passive_summary[0].supplies_needed["test:Seed"], 1);
        assert!((best.route.hours - 2.).abs() < 1e-6, "{}", best.route.hours);
        assert_eq!(best.what_to_do_next.unwrap().passive_directives.len(), 1);
        let empty = guide(false);
        assert_eq!(empty.route.completed, 0);
        assert!(empty.passive_summary.is_empty());
    }

    #[test]
    fn mastery_overlap_uses_only_stock_and_plots_available_at_launch() {
        let (catalog, profile) = mastery_farm();
        let sid = "MelvorBase:Farming";
        let runner = crate::runner::SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let targets = BTreeMap::from([(sid.to_string(), "rank".to_string())]);
        let run_excluding = |before: PlayerProfile, start: f64, excluded: &BTreeSet<String>| {
            let mut ledger = Ledger::new(profile.clone(), profile.afk_schedule.clone());
            ledger.elapsed_hours = 2.;
            // A seed in closing inventory cannot be used retroactively.
            ledger.profile.owned_pool.set_bank_quantity("test:Seed", 1);
            let dirs = PassiveLaneEngine::default()
                .overlap_mastery(
                    &runner,
                    &mut ledger,
                    &PassiveWindow {
                        before,
                        first_step: 0,
                        from_hours: start,
                    },
                    &targets,
                    excluded,
                    &[sid.into()],
                    &mut Xoshiro256PlusPlus::seed_from_u64(42),
                    &SimJobToken::new(),
                )
                .unwrap();
            (dirs, ledger)
        };
        let run = |before, start| run_excluding(before, start, &BTreeSet::new());
        assert!(run(profile.clone(), 0.).0.is_empty());
        let mut before = profile.clone();
        before.owned_pool.set_bank_quantity("test:Seed", 1);
        assert!(
            run_excluding(before.clone(), 0., &BTreeSet::from([sid.into()]))
                .0
                .is_empty()
        );
        let mut away = before.clone();
        away.afk_schedule = mi2_data::profile::AfkSchedule::Repeating(vec![3., 4.]);
        assert!(
            run(away, 0.25).0.is_empty(),
            "no check-in until after the active work"
        );
        let (dirs, ledger) = run(before.clone(), 0.);
        assert_eq!(dirs.len(), 1);
        assert!(dirs[0].duration_hours <= 2.);
        assert_eq!(ledger.elapsed_hours, 2.);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Seed"), 0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Crop"), 2);
        assert!(ledger.profile.mastery_guild_task_progress[sid]["harvest"].completed);
        assert_eq!(
            ledger
                .profile
                .farming_recipe_statistic("MelvorBase:FarmingRecipeHarvested", "test:Crop"),
            1.,
            "the harvest counts once, even when it produced two items"
        );
        let mut no_plot = before.clone();
        no_plot.farming.unlocked_plots.clear();
        assert!(run(no_plot, 0.).0.is_empty());
        reserve_inputs(
            &mut before,
            &BTreeMap::from([("test:Seed".into(), 1)]),
            &BTreeMap::new(),
        );
        assert!(run(before, 0.).0.is_empty());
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
                supplies_route: true,
                sale_only: false,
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
        let window = PassiveWindow::start(&starved_ledger);
        starved_ledger.elapsed_hours = 40.0;
        let d_starved =
            starved_engine.advance_window(&catalog, &mut starved_ledger, &window, &mut rng, &token);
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
        let window = PassiveWindow::start(&starved_ledger);
        starved_ledger.elapsed_hours = 40.25;
        let d_after =
            starved_engine.advance_window(&catalog, &mut starved_ledger, &window, &mut rng, &token);
        assert_eq!(d_after.len(), 1);
        assert_eq!(d_after[0].duration_hours, 0.25);
        assert!(d_after[0].expected_outputs.is_empty());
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
        let window = PassiveWindow::start(&stocked_ledger);
        stocked_ledger.elapsed_hours = 0.6;
        let d1 = stocked_engine.advance_window(
            &catalog,
            &mut stocked_ledger,
            &window,
            &mut rng2,
            &token,
        );
        assert_eq!(d1.len(), 1);
        assert_eq!(d1[0].expected_xp, 0.);
        assert_eq!(d1[0].supplies_needed["test:Seed"], 1);
        assert_eq!(
            stocked_ledger.profile.owned_pool.bank_quantity("test:Seed"),
            4
        );
        assert!(
            stocked_ledger.profile.farming.plot_assignments["test:Plot1"]
                .crop
                .is_some()
        );
        assert_eq!(stocked_engine.assignments[0].pending_wall_hours, 0.);
        let window = PassiveWindow::start(&stocked_ledger);
        stocked_ledger.elapsed_hours = 1.2;
        let d2 = stocked_engine.advance_window(
            &catalog,
            &mut stocked_ledger,
            &window,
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
                        breed_ticks: None,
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

    #[test]
    fn w5_empty_slot_launches_snap_to_afk_checkin_in_advance_window_grow_item_and_finish_chunk() {
        let (catalog, mut profile) = test_farming_catalog();
        // Check-ins at 0.0, 4.0, 8.0, ... (0.5h active, 3.5h AFK).
        let schedule = mi2_data::profile::AfkSchedule::Repeating(vec![0.5, 3.5]);
        profile.afk_schedule = schedule.clone();
        profile.owned_pool.set_bank_quantity("test:Seed", 50);

        let token = SimJobToken::new();
        let target = PassiveTarget::Farming {
            recipe_id: "test:Crop".into(),
        };
        let bucket = PassiveSlotBucket::FarmingCategory("test:Cat".into());
        let mut engine = PassiveLaneEngine::default();
        engine.target_levels.insert("MelvorBase:Farming".into(), 5);
        engine.templates.insert(
            bucket,
            vec![PassiveTemplate {
                min_level_required: 1,
                activity_id: "farming:test:Crop".into(),
                label: "Crop".into(),
                target: target.clone(),
                xp_per_slot_hr: 100.0,
                inputs_per_slot_hr: BTreeMap::from([("test:Seed".into(), 1.0)]),
            }],
        );

        // 1. advance_window across [1.0, 3.0] contains NO check-in -> empty plot must not plant.
        let mut ledger = Ledger::new(profile.clone(), schedule.clone());
        ledger.elapsed_hours = 1.0;
        let window_no_ci = PassiveWindow::start(&ledger);
        ledger.elapsed_hours = 3.0;
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(501);
        let dirs =
            engine
                .clone()
                .advance_window(&catalog, &mut ledger, &window_no_ci, &mut rng, &token);
        assert!(
            dirs.is_empty(),
            "empty plot must not plant off-check-in during AFK [1.0, 3.0]: {dirs:?}"
        );

        // 2. advance_window across [1.0, 6.0] crosses check-in at 4.0 -> snaps start_hours to 4.0.
        let mut ledger = Ledger::new(profile.clone(), schedule.clone());
        ledger.elapsed_hours = 1.0;
        let window_with_ci = PassiveWindow::start(&ledger);
        ledger.elapsed_hours = 6.0;
        let dirs =
            engine
                .clone()
                .advance_window(&catalog, &mut ledger, &window_with_ci, &mut rng, &token);
        assert!(!dirs.is_empty(), "expected harvest after check-in at 4.0");
        assert!(
            (dirs[0].start_hours - 4.0).abs() < 1e-6,
            "expected launch snapped to 4.0, got {}",
            dirs[0].start_hours
        );
        assert!(
            dirs[0].duration_hours <= 2.0 + 1e-6,
            "shrunk window must not exceed 6.0 - 4.0 = 2.0h, got {}",
            dirs[0].duration_hours
        );

        // 3. grow_item starting at t=1.0 on empty plot snaps to 4.0 and advances ledger.elapsed_hours.
        let mut ledger = Ledger::new(profile.clone(), schedule.clone());
        ledger.elapsed_hours = 1.0;
        let recipe = &catalog.farming_recipes["test:Crop"];
        let dir = engine
            .clone()
            .grow_item(
                &catalog,
                &mut ledger,
                CropOrder {
                    recipe,
                    quantity: 1,
                    hours: 10.0,
                },
                &mut rng,
                &token,
            )
            .expect("grow_item should complete after check-in");
        assert!(
            (dir.start_hours - 4.0).abs() < 1e-6,
            "grow_item empty-slot start must snap to 4.0, got {}",
            dir.start_hours
        );
        assert!(
            (ledger.elapsed_hours - 4.0).abs() < 1e-6,
            "grow_item must advance ledger.elapsed_hours across check-in wait to 4.0, got {}",
            ledger.elapsed_hours
        );

        // 4. finish_passive_chunk starting at t=1.0 on empty plot snaps to 4.0 and advances ledger.elapsed_hours.
        let mut ledger = Ledger::new(profile.clone(), schedule);
        ledger.elapsed_hours = 1.0;
        let dirs =
            engine
                .clone()
                .finish_passive_chunk(&catalog, &mut ledger, 1.0, 6.0, &mut rng, &token);
        assert!(!dirs.is_empty());
        assert!(
            (dirs[0].start_hours - 4.0).abs() < 1e-6,
            "finish_passive_chunk empty-slot start must snap to 4.0, got {}",
            dirs[0].start_hours
        );
        assert!(
            (ledger.elapsed_hours - 4.0).abs() < 1e-6,
            "finish_passive_chunk must advance ledger.elapsed_hours across check-in wait to 4.0, got {}",
            ledger.elapsed_hours
        );

        // 5. Continuing crop already planted in test:Plot1 at t=1.0 starts immediately without snapping to 4.0.
        let mut prof_cont = profile;
        prof_cont.farming.plot_assignments.insert(
            "test:Plot1".into(),
            mi2_data::profile::FarmingPlotAssignment {
                crop: Some(mi2_data::profile::FarmingCrop::Growing {
                    ticks_left: 216_000 / 2,
                }),
                recipe_id: Some("test:Crop".into()),
                is_growing: Some(true),
                ..Default::default()
            },
        );
        let mut ledger_cont = Ledger::new(
            prof_cont,
            mi2_data::profile::AfkSchedule::Repeating(vec![0.5, 3.5]),
        );
        ledger_cont.elapsed_hours = 1.0;
        let dirs_cont =
            engine.finish_passive_chunk(&catalog, &mut ledger_cont, 1.0, 6.0, &mut rng, &token);
        assert!(!dirs_cont.is_empty());
        assert!(
            (dirs_cont[0].start_hours - 1.0).abs() < 1e-6,
            "continuing crop must start at 1.0 without check-in snap, got {}",
            dirs_cont[0].start_hours
        );
    }

    #[test]
    fn w6_07_advance_window_releases_remaining_bucket_time_after_xp_capped_early_finish() {
        let (mut catalog, mut profile) = test_farming_catalog();
        // Add a second supply crop in the SAME farming bucket.
        for (id, name) in [("test:SeedB", "Seed B"), ("test:CropB", "Crop B")] {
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
        catalog.farming_recipes.insert(
            "test:CropB".into(),
            FarmingRecipe {
                id: "test:CropB".into(),
                display_name: "Crop B".into(),
                icon: String::new(),
                category: "test:Cat".into(),
                base_experience: 100.0,
                base_interval: 3_600_000.0, // 1.0h per harvest
                product: ItemQty {
                    item_id: "test:CropB".into(),
                    quantity: 2,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:SeedB".into(),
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
        // Set test:Crop to 1.0h per harvest and 100 XP so Lv 1 -> Lv 2 (83 XP) finishes in 1.0h!
        if let Some(r) = catalog.farming_recipes.get_mut("test:Crop") {
            r.base_interval = 3_600_000.0;
            r.base_experience = 100.0;
        }
        profile.afk_schedule = mi2_data::profile::AfkSchedule::Continuous;
        profile.set_skill_level("MelvorBase:Farming", 1);
        profile.owned_pool.set_bank_quantity("test:Seed", 50);
        profile.owned_pool.set_bank_quantity("test:SeedB", 50);

        let bucket = PassiveSlotBucket::FarmingCategory("test:Cat".into());
        let mut engine = PassiveLaneEngine::default();
        // Target Lv 2 = 83 XP -> Assignment 0 hits its XP cap after just 1.0h out of the 10.0h window!
        engine.target_levels.insert("MelvorBase:Farming".into(), 2);
        engine.assignments.push(LaneAssignment {
            bucket: bucket.clone(),
            skill_id: "MelvorBase:Farming".into(),
            min_level_required: 1,
            activity_id: "farming:test:Crop".into(),
            label: "Crop A (XP)".into(),
            target: PassiveTarget::Farming {
                recipe_id: "test:Crop".into(),
            },
            remaining_slot_hours: 10.0,
            supplies_route: false,
            sale_only: false,
            pending_wall_hours: 0.0,
            inputs_per_slot_hr: BTreeMap::from([("test:Seed".into(), 1.0)]),
        });
        engine.assignments.push(LaneAssignment {
            bucket,
            skill_id: "MelvorBase:Farming".into(),
            min_level_required: 1,
            activity_id: "farming:test:CropB".into(),
            label: "Crop B (Supply)".into(),
            target: PassiveTarget::Farming {
                recipe_id: "test:CropB".into(),
            },
            remaining_slot_hours: 8.0,
            supplies_route: true,
            sale_only: false,
            pending_wall_hours: 0.0,
            inputs_per_slot_hr: BTreeMap::from([("test:SeedB".into(), 1.0)]),
        });

        let mut ledger = Ledger::new(profile, mi2_data::profile::AfkSchedule::Continuous);
        let window = PassiveWindow::start(&ledger);
        ledger.elapsed_hours = 10.0;
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(607);
        let token = SimJobToken::new();

        let dirs = engine.advance_window(&catalog, &mut ledger, &window, &mut rng, &token);
        assert_eq!(
            dirs.len(),
            2,
            "both XP-capped assignment and subsequent supply assignment must run in the 10h window: {dirs:?}"
        );
        assert_eq!(dirs[0].activity_id, "farming:test:Crop");
        assert!(
            dirs[0].duration_hours <= 2.0,
            "XP-capped Crop A should finish early (~1h), got {}h",
            dirs[0].duration_hours
        );
        assert_eq!(dirs[1].activity_id, "farming:test:CropB");
        assert!(
            dirs[1].start_hours >= dirs[0].start_hours + dirs[0].duration_hours - 1e-6,
            "Crop B must start at or after Crop A finishes ({} vs {})",
            dirs[1].start_hours,
            dirs[0].start_hours + dirs[0].duration_hours
        );
        assert!(
            dirs[1]
                .expected_outputs
                .get("test:CropB")
                .copied()
                .unwrap_or(0)
                >= 10,
            "Crop B should utilize the remaining ~8h wall-time, got {:?}",
            dirs[1].expected_outputs
        );
    }

    #[test]
    fn w6_v2_02_run_passive_chunk_ages_early_finishing_flower_to_ledger_elapsed_hours() {
        let (mut catalog, mut profile) = test_farming_catalog();
        // Add a second independent category with an untouched active flower plot.
        catalog.farming_categories.insert(
            "test:UntouchedCat".into(),
            FarmingCategory {
                id: "test:UntouchedCat".into(),
                display_name: "Untouched".into(),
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
            "test:UntouchedPlot".into(),
            FarmingPlot {
                id: "test:UntouchedPlot".into(),
                display_name: "Untouched Plot".into(),
                category: "test:UntouchedCat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "test:UntouchedFlower".into(),
            FarmingRecipe {
                id: "test:UntouchedFlower".into(),
                display_name: "Untouched Flower".into(),
                icon: String::new(),
                category: "test:UntouchedCat".into(),
                base_experience: 10.0,
                base_interval: 3_600_000.0,
                product: ItemQty {
                    item_id: "test:Crop".into(),
                    quantity: 1,
                },
                ingredients: CostBundle::default(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 36_000_000.0,
                bonuses_when_grown: Some(mi2_data::ModifierBundle::default()),
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        // Make `test:Crop` a flower with 4h bonus duration. Two plots in `test:Cat`:
        // `test:Plot1` has pre-applied `test:FastCompost` (`FlatInterval = -1.8M ms` -> matures at 0.5h with 4h bonus),
        // `test:Plot2` has no compost (1.0h growth -> still growing at remaining_slot_hours-capped finish = 0.75h).
        catalog.items.insert(
            "test:FastCompost".into(),
            Item {
                id: "test:FastCompost".into(),
                display_name: "Fast Compost".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities {
                    compost: Some(mi2_data::CompostCapability {
                        compost_modifier_template: vec![mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:FarmingAction".into(),
                                name: "FlatInterval".into(),
                            },
                            value: -1_800_000.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        if let Some(cat) = catalog.farming_categories.get_mut("test:Cat") {
            cat.can_compost = true;
        }
        catalog.farming_plots.insert(
            "test:Plot2".into(),
            FarmingPlot {
                id: "test:Plot2".into(),
                display_name: "Plot 2".into(),
                category: "test:Cat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        if let Some(r) = catalog.farming_recipes.get_mut("test:Crop") {
            r.base_interval = 3_600_000.0;
            r.base_experience = 100.0;
            r.grown_interval = 14_400_000.0; // 4h bonus
            r.bonuses_when_grown = Some(mi2_data::ModifierBundle::default());
            r.can_compost = Some(true);
        }
        profile.afk_schedule = mi2_data::profile::AfkSchedule::Continuous;
        profile.set_skill_level("MelvorBase:Farming", 1);
        profile.owned_pool.set_bank_quantity("test:Seed", 20);
        for pid in ["test:Plot2", "test:UntouchedPlot"] {
            profile.farming.unlocked_plots.insert(pid.into());
            profile.unlocked_farming_plots.insert(pid.into());
        }
        profile.owned_pool.set_bank_quantity("test:FastCompost", 1);
        profile.farming.plot_assignments.insert(
            "test:Plot1".into(),
            mi2_data::profile::FarmingPlotAssignment {
                compost_item_id: Some("test:FastCompost".into()),
                ..Default::default()
            },
        );
        profile.farming.plot_assignments.insert(
            "test:UntouchedPlot".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("test:UntouchedFlower".into()),
                providing_bonuses: true,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        profile
            .farming
            .bonus_ticks_left
            .insert("test:UntouchedPlot".into(), 10 * 216_000);

        let make_engine = || {
            let bucket = PassiveSlotBucket::FarmingCategory("test:Cat".into());
            let mut engine = PassiveLaneEngine::default();
            // 2 slots * 0.75h = 1.5 slot-hours -> `remaining_slot_hours`-capped finish at t = 0.75h!
            engine.assignments.push(LaneAssignment {
                bucket,
                skill_id: "MelvorBase:Farming".into(),
                min_level_required: 1,
                activity_id: "passive:MelvorBase:Farming:e0:test:Crop".into(),
                label: "Flower".into(),
                target: PassiveTarget::Farming {
                    recipe_id: "test:Crop".into(),
                },
                remaining_slot_hours: 1.5,
                supplies_route: true,
                sale_only: false,
                pending_wall_hours: 0.0,
                inputs_per_slot_hr: BTreeMap::from([("test:Seed".into(), 1.0)]),
            });
            engine
        };

        // Case A: Window [0, 3]h -> Flower finishes at 0.75h (Plot1 matured at 0.5h -> 3.75h bonus at finish),
        // then ages across [0.75, 3.0] (2.25h) -> 1.5h bonus left!
        let mut ledger_partial =
            Ledger::new(profile.clone(), mi2_data::profile::AfkSchedule::Continuous);
        let window_partial = PassiveWindow::start(&ledger_partial);
        ledger_partial.advance_elapsed(&catalog, 3.0);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(602);
        let dirs_partial = make_engine().advance_window(
            &catalog,
            &mut ledger_partial,
            &window_partial,
            &mut rng,
            &SimJobToken::new(),
        );
        assert_eq!(dirs_partial.len(), 1);
        let finish_a = dirs_partial[0].start_hours + dirs_partial[0].duration_hours;
        assert!(
            (finish_a - 0.75).abs() < 1e-6,
            "expected remaining_slot_hours-capped finish at 0.75h, got {finish_a}h"
        );
        assert_eq!(
            ledger_partial
                .profile
                .farming
                .bonus_ticks_left
                .get("test:UntouchedPlot"),
            Some(&(7 * 216_000)),
            "untouched plot must stay aged once across [0, 3] (10h - 3h = 7h)"
        );
        let ticks_a = ledger_partial
            .profile
            .farming
            .bonus_ticks_left
            .get("test:Plot1")
            .copied()
            .expect("written flower should still have 1.5h bonus left at t=3");
        // Plot1 matured at 0.5h with 4.0h bonus (expires at 4.5h) -> at t=3.0h, 1.5h remains!
        let expected_a = (1.5_f64 * 216_000.0).round() as u32;
        assert!(
            ticks_a.abs_diff(expected_a) <= 2,
            "written flower bonus must age across [finish={finish_a}, 3.0]: got {ticks_a}, expected {expected_a}"
        );

        // Case B: Window [0, 6]h -> Plot1 matured at 0.5h (expires at 4.5h), ages across [0.75, 6.0] -> EXPIRED!
        let mut ledger_expired = Ledger::new(profile, mi2_data::profile::AfkSchedule::Continuous);
        let window_expired = PassiveWindow::start(&ledger_expired);
        ledger_expired.advance_elapsed(&catalog, 6.0);
        let dirs_expired = make_engine().advance_window(
            &catalog,
            &mut ledger_expired,
            &window_expired,
            &mut rng,
            &SimJobToken::new(),
        );
        assert_eq!(dirs_expired.len(), 1);
        assert_eq!(
            ledger_expired
                .profile
                .farming
                .bonus_ticks_left
                .get("test:UntouchedPlot"),
            Some(&(4 * 216_000)),
            "untouched plot must stay aged once across [0, 6] (10h - 6h = 4h)"
        );
        assert!(
            !ledger_expired
                .profile
                .farming
                .bonus_ticks_left
                .contains_key("test:Plot1"),
            "expired early-finishing flower must have 0 bonus ticks left at t=6, got {:?}",
            ledger_expired
                .profile
                .farming
                .bonus_ticks_left
                .get("test:Plot1")
        );
        assert!(
            !ledger_expired
                .profile
                .farming
                .plot_assignments
                .get("test:Plot1")
                .is_some_and(|a| a.providing_bonuses),
            "expired early-finishing flower must not still claim providing_bonuses=true"
        );
    }

    #[test]
    fn w6_v2_03_required_replenishments_snaps_to_checkin_when_no_continuing_target() {
        let (mut catalog, mut profile) = test_farming_catalog();
        // Make `test:Seed` obtainable via shop so `required_replenishments_for_lane` recognizes it.
        catalog.shop_purchases.insert(
            "shop:Seed".into(),
            mi2_data::ShopPurchase {
                id: "shop:Seed".into(),
                display_name: "Seed".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: mi2_data::ShopProvides {
                    items: vec![ItemQty {
                        item_id: "test:Seed".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
        // 1h growth cycle, 1 seed per harvest, 100 XP -> Lv 1 -> Lv 10 needs 1154 XP.
        if let Some(r) = catalog.farming_recipes.get_mut("test:Crop") {
            r.base_interval = 3_600_000.0;
            r.base_experience = 100.0;
            r.ingredients.items[0].quantity = 1;
        }
        // Check-ins every 24h (`SingleWindow { hours: 24.0 }`): check-ins at t=0, 24, 48, ...
        // Starting off-check-in at t = 0.5h (next check-in at t = 24.0h, 23.5h away):
        // Under the old un-snapped `LevelingWindow::next(&ledger, 24.0)`, shrunk horizon was only
        // `0.5 + 24.0 - 24.0 = 0.5h` (< 1.0h growth -> 0 harvests / 0 seeds!).
        let schedule = mi2_data::profile::AfkSchedule::SingleWindow {
            hours: 24.0,
            offline_cap_hours: None,
        };
        profile.afk_schedule = schedule.clone();
        profile.set_skill_level("MelvorBase:Farming", 1);
        profile.owned_pool.set_bank_quantity("test:Seed", 0);

        let bucket = PassiveSlotBucket::FarmingCategory("test:Cat".into());
        let mut engine = PassiveLaneEngine::default();
        engine.target_levels.insert("MelvorBase:Farming".into(), 10);
        engine.templates.insert(
            bucket,
            vec![PassiveTemplate {
                min_level_required: 1,
                activity_id: "passive:MelvorBase:Farming:e0:test:Crop".into(),
                label: "Crop".into(),
                target: PassiveTarget::Farming {
                    recipe_id: "test:Crop".into(),
                },
                xp_per_slot_hr: 100.0,
                inputs_per_slot_hr: BTreeMap::from([("test:Seed".into(), 1.0)]),
            }],
        );

        let mut ledger = Ledger::new(profile.clone(), schedule.clone());
        ledger.elapsed_hours = 0.5;
        let token = SimJobToken::new();
        let repl = engine.required_replenishments_for_lane(
            &catalog,
            &ledger,
            PassiveLane::Farming,
            24.0,
            &BTreeSet::new(),
            &BTreeSet::new(),
            &token,
        );
        let quoted_seeds = repl
            .iter()
            .find(|(id, _)| id == "test:Seed")
            .map(|(_, q)| *q)
            .unwrap_or(0);
        assert!(
            quoted_seeds >= 1,
            "off-check-in replenishment with no continuing crop must snap to next check-in (t=24) and quote full 24h window seeds, got {repl:?}"
        );

        // Supply the quoted seeds and verify `finish_passive_chunk` uses them without starving.
        ledger
            .profile
            .owned_pool
            .set_bank_quantity("test:Seed", quoted_seeds);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(603);
        let dirs =
            engine
                .clone()
                .finish_passive_chunk(&catalog, &mut ledger, 0.5, 24.0, &mut rng, &token);
        assert!(
            !dirs.is_empty(),
            "finish_passive_chunk must complete harvests with replenished seeds"
        );
        let used_seeds = dirs[0]
            .supplies_needed
            .get("test:Seed")
            .copied()
            .unwrap_or(0);
        assert_eq!(
            quoted_seeds, used_seeds,
            "replenishment quote ({quoted_seeds}) must match finish_passive_chunk snapped window demand ({used_seeds})"
        );
    }
}
