use super::*;
use crate::mastery::{passive_goal_increments, replay_passive_batch};
use crate::passive::{
    PassiveDemand, PassiveGoal, PassiveSlotRef, PassiveTrialOutcome, training_slots,
};
use crate::skills::standard_xp_for_level;
use rand_xoshiro::rand_core::SeedableRng as _;

const ALIVE: &str = "MelvorBase:RanchingAnimalTimeSpentAliveStatistic";

fn goal<'a>(catalog: &'a GameCatalog, row: &MasteryRushTaskRow) -> Option<&'a serde_json::Value> {
    let task = catalog.mastery_guild_tasks.get(&row.task_id);
    task.and_then(|task| {
        task.goal
            .as_ref()
            .or(task.condition_goal.as_ref())
            .or_else(|| catalog.mastery_guild_triggers.get(&task.id))
    })
}

fn remaining(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    row: &MasteryRushTaskRow,
) -> Result<f64> {
    let Some(ChainTarget::Passive(target)) = &row.best_activity_target else {
        return Err(invalid("Missing passive guild activity"));
    };
    let goal = goal(catalog, row);
    let kind = goal.and_then(|g| g["Type"].as_str());
    Ok(match kind {
        _ if row.category_id == "LevelBridge" || kind == Some("MelvorBase:Level") => {
            let level = profile.skill_level(skill);
            let xp = profile.skills.get(skill).map_or(0., |s| s.xp);
            standard_xp_for_level(row.target_progress as u32) - xp.max(standard_xp_for_level(level))
        }
        Some("MelvorBase:ItemStatistic") => {
            let data = &goal.unwrap()["Data"];
            let item = data["Item"]
                .as_str()
                .ok_or_else(|| invalid("Missing guild item"))?;
            let stat = data["Statistic"]
                .as_str()
                .ok_or_else(|| invalid("Missing guild statistic"))?;
            row.target_progress - profile.item_statistic(stat, item)
        }
        Some("MelvorBase:RanchingAnimalStatistic")
            if goal.is_some_and(|g| {
                g["Data"]["Statistic"] == ALIVE && g["Data"]["Animal"] == target.target_id()
            }) =>
        {
            let cur = profile.ranching_animal_statistic(ALIVE, target.target_id());
            if cur >= row.target_progress {
                0.
            } else {
                (row.target_progress - cur).max(1.0 / 60.0)
            }
        }
        Some("MelvorBase:RanchingSameAnimalCount") => {
            if achieved(catalog, profile, skill, &row.task_id, row.target_progress) {
                return Ok(0.);
            }
            goal.and_then(|g| g["Data"]["MinimumCount"].as_f64())
                .ok_or_else(|| invalid("Missing animal count"))?
        }
        Some(
            "MelvorBase:FarmingHarvestRecipe"
            | "MelvorBase:ActionGainItemValue"
            | "MelvorBase:RanchingPetAnimal",
        ) => {
            let saved = profile
                .mastery_guild_task_progress
                .get(skill)
                .and_then(|s| s.get(&row.task_id));
            if saved.is_some_and(|s| s.completed) {
                return Ok(0.);
            }
            row.target_progress - saved.map_or(0., |s| s.progress)
        }
        _ => return Err(invalid(format!("Unsupported passive goal {}", row.title))),
    })
}

/// Use the same goal and event stop as a standalone guild batch. The rush
/// estimate is an average and cannot determine the time of a real harvest.
#[allow(clippy::too_many_arguments)]
pub(in crate::planner) fn overlap_trial(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &mut crate::passive::SlotPartitionPlan,
    row: &MasteryRushTaskRow,
    seed: u64,
    token: &SimJobToken,
    start: f64,
    wall: f64,
) -> Option<PassiveTrialOutcome> {
    let demand = &mut plan.allocations.first_mut()?.demand;
    let needed = remaining(catalog, profile, demand.target.skill_id(), row).ok()?;
    if needed <= 0. {
        return None;
    }
    demand.use_treats = row.supply_bill.supplied_treats.is_some();
    demand.supplied_treats = row.supply_bill.supplied_treats.clone();
    replay_passive_batch(
        catalog,
        profile,
        plan,
        goal(catalog, row),
        needed,
        seed,
        token,
        start,
        None,
        Some(wall),
    )
}

// Each Rush stage quotes only the residual work left by the preceding
// stage. Restore the live gap when deciding which stop to try first. The
// actual event counters decide whether another batch is needed.
fn order_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill: &str,
    row: &MasteryRushTaskRow,
) -> Result<f64> {
    let left = remaining(catalog, profile, skill, row)?.max(0.);
    if left <= 1e-9 {
        return Ok(0.);
    }
    if row.category_id == "LevelBridge"
        || goal(catalog, row).is_some_and(|g| g["Type"] == "MelvorBase:Level")
    {
        return Ok(row.supply_bill.active_hours);
    }
    Ok(row.supply_bill.active_hours * left / row.remaining_progress.max(1e-9))
}

// The rank may advance while an enclosure is already running. Keeping those
// animals and the same settings changes nothing until their next real event.
fn continues(
    path: &Path,
    row: &MasteryRushTaskRow,
    slots: &[crate::passive::PassiveSlotDetail],
) -> bool {
    let Some(ChainTarget::Passive(target)) = &row.best_activity_target else {
        return false;
    };
    !slots.is_empty()
        && slots.iter().all(|s| match &s.slot {
            PassiveSlotRef::RanchingEnclosure {
                land_id,
                enclosure_id,
                ..
            } => path
                .ledger
                .ranching
                .continues(land_id, target.target_id(), enclosure_id),
            _ => false,
        })
        && path.ledger.steps.iter().rev().any(|s| {
            s.step.activity_id == target.target_id()
                && (s.finish_hours - path.cost()).abs() <= 1e-9
                && s.step.setup_key == treat_key(row)
        })
}

fn treat_key(row: &MasteryRushTaskRow) -> String {
    let treats = match &row.supply_bill.supplied_treats {
        None => String::new(),
        Some(ids) if ids.is_empty() => "banked-treats".into(),
        Some(ids) => format!("replenish-treats:{ids:?}"),
    };
    match &row.supply_bill.setup {
        None => treats,
        Some(lo) => format!("{treats}:potion:{:?}", lo.potion),
    }
}

type Work<'a> = (usize, &'a MasteryRushTaskRow);

struct Harvest<'a> {
    row: &'a MasteryRushTaskRow,
    result: PassiveTrialOutcome,
    slots_override: Option<BTreeSet<String>>,
    wall_hours_override: Option<f64>,
    settle_component: bool,
}

impl Context<'_> {
    // Gathering feed can move the start to another window or advance a
    // task. Requote all jobs from the same checkpoint and random streams.
    fn prepare_passive<'a>(
        &self,
        p: &mut Path,
        t: &Task,
        rows: &[Work<'a>],
        seed: u64,
    ) -> Result<(Vec<Harvest<'a>>, bool)> {
        let catalog = self.catalog();
        let skill = &t.skill;
        let mut prepared = None;
        let mut order = Stock::new();
        for _ in 0..8 {
            self.check()?;
            let candidate = prepared.as_ref().unwrap_or(p);
            let profile = &candidate.ledger.profile;
            let mut jobs = vec![];
            let mut continuing = true;
            for &(index, row) in rows {
                let needed = remaining(catalog, profile, skill, row)?;
                if needed <= 1e-9 {
                    continue;
                }
                if let Some(level) = row.unlocked_at_level
                    && profile.skill_level(skill) < level
                {
                    return Err(invalid(format!("{} requires level {level}", row.title)));
                }
                let Some(ChainTarget::Passive(target)) = &row.best_activity_target else {
                    return Err(invalid("Missing passive guild activity"));
                };
                let demand = PassiveDemand {
                    demand_id: row.task_id.clone(),
                    loadout_override: row.supply_bill.setup.clone(),
                    target: target.clone(),
                    use_treats: row.supply_bill.supplied_treats.is_some(),
                    supplied_treats: row.supply_bill.supplied_treats.clone(),
                    ..PassiveDemand::farming("", 1)
                };
                let mut plan = training_slots(catalog, profile, demand);
                plan.ranching = candidate.ledger.ranching.clone();
                if let Some(alloc) = plan.allocations.first_mut() {
                    alloc.assigned_slots.retain(|s| match &s.slot {
                        PassiveSlotRef::RanchingEnclosure { land_id, .. } => candidate
                            .ledger
                            .ranching
                            .can_stock(profile, land_id, target.target_id()),
                        _ => true,
                    });
                    continuing &= continues(candidate, row, &alloc.assigned_slots);
                }
                jobs.push((index, row, plan, needed));
            }
            let start = if continuing {
                candidate.cost()
            } else {
                candidate.ready()
            };
            let mut quoted = Vec::with_capacity(jobs.len());
            let mut needs = Stock::new();
            // Parallel pens share one bank. Reserve each finite treat as
            // it is spent, even when the next pen has the same preference.
            let mut available = std::borrow::Cow::Borrowed(profile);
            let mut bank_only = Stock::new();
            for (index, row, mut plan, needed) in jobs {
                // A herd can reach an age and collect its drops in the
                // same uninterrupted run while other pens are working.
                let mut items = Stock::new();
                let mut minutes = 0;
                if goal(catalog, row).is_some_and(|g| {
                    matches!(
                        g["Type"].as_str(),
                        Some("MelvorBase:ItemStatistic" | "MelvorBase:RanchingAnimalStatistic")
                    )
                }) && skill == "MelvorBase:Ranching"
                {
                    for other in &t.rows {
                        if other.best_activity_target != row.best_activity_target
                            || other.supply_bill.supplied_treats != row.supply_bill.supplied_treats
                            || other
                                .unlocked_at_level
                                .is_some_and(|level| profile.skill_level(skill) < level)
                        {
                            continue;
                        }
                        let Some(g) = goal(catalog, other) else {
                            continue;
                        };
                        let left = remaining(catalog, profile, skill, other)?;
                        if left <= 1e-9 {
                            continue;
                        }
                        if g["Type"] == "MelvorBase:RanchingAnimalStatistic" {
                            let stat = g["Data"]["Statistic"].as_str().unwrap_or(ALIVE);
                            let animal = g["Data"]["Animal"]
                                .as_str()
                                .unwrap_or(plan.allocations[0].demand.target.target_id());
                            let cur = profile.ranching_animal_statistic(stat, animal);
                            let mins = crate::passive::ranching_animal_minutes_needed(
                                cur,
                                other.target_progress,
                            );
                            minutes = minutes.max(mins.max(1));
                        } else if g["Type"] == "MelvorBase:ItemStatistic"
                            && let Some(id) = g["Data"]["Item"].as_str()
                        {
                            let n = items.entry(id.to_owned()).or_default();
                            *n = (*n).max(((left - 1e-9).ceil() as u64).max(1));
                        }
                    }
                }
                let combined = (!items.is_empty() && (minutes > 0 || items.len() > 1)).then_some(
                    PassiveGoal::Ranching {
                        minutes,
                        items: &items,
                    },
                );
                let result = replay_passive_batch(
                    catalog,
                    &available,
                    &mut plan,
                    goal(catalog, row),
                    needed,
                    seed.wrapping_add(index as u64),
                    self.token,
                    start,
                    combined,
                    None,
                );
                self.check()?;
                let res = result
                    .ok_or_else(|| invalid(format!("{} has no feasible harvest", row.title)))?;
                if let Some(supplied) = &row.supply_bill.supplied_treats
                    && let Some(animal) = catalog
                        .ranching_animals
                        .get(plan.allocations[0].demand.target.target_id())
                {
                    for treat in &animal.treats {
                        let id = &treat.item_id;
                        if supplied.contains(id)
                            || animal
                                .eats
                                .iter()
                                .chain(&animal.purchase_costs.items)
                                .any(|i| &i.item_id == id)
                        {
                            continue;
                        }
                        if let Some(&spent) = res.ingredients_consumed.get(id) {
                            let cur = available
                                .owned_pool
                                .consumable_quantities
                                .get(id)
                                .copied()
                                .unwrap_or_else(|| available.owned_pool.bank_quantity(id));
                            let left = cur.saturating_sub(spent);
                            let pool = &mut available.to_mut().owned_pool;
                            pool.set_bank_quantity(id, left);
                            if pool.consumable_quantities.contains_key(id) {
                                pool.set_consumable_quantity(id, left);
                            }
                            *bank_only.entry(id.clone()).or_default() += spent;
                        }
                    }
                }
                let effective_potion = row.supply_bill.setup.as_ref().map_or_else(
                    || profile.loadout_for_skill(skill).potion,
                    |lo| lo.potion.clone(),
                );
                if let Some(potion) = effective_potion.as_ref().filter(|p| {
                    p.enabled && p.depletion_mode == mi2_data::profile::DepletionMode::Deplete
                }) && let Some(&spent) = res.consumables_consumed.get(&potion.item_id)
                    && spent > 0
                {
                    let id = &potion.item_id;
                    let cur = available
                        .owned_pool
                        .consumable_quantities
                        .get(id)
                        .copied()
                        .unwrap_or_else(|| available.owned_pool.bank_quantity(id));
                    let left = cur.saturating_sub(spent);
                    let pool = &mut available.to_mut().owned_pool;
                    pool.set_bank_quantity(id, left);
                    if pool.consumable_quantities.contains_key(id) {
                        pool.set_consumable_quantity(id, left);
                    }
                    *bank_only.entry(id.clone()).or_default() += spent;
                }
                quoted.push((row, plan, res, needed));
            }
            let mut batches = Vec::with_capacity(quoted.len());
            if skill == "MelvorBase:Ranching" && quoted.len() > 1 {
                // Parallel Ranching pens share one component-wide Product/Food/Maint/Treat loop
                // and background unassigned enclosures. Simulate all disjoint allocations together
                // in a single unified trial so products, inputs, XP, and background pens are
                // settled exactly once, and extend any job's horizon if the unified stochastic
                // stream fell short of its goal compared to its independent quote.
                let mut used_lands = BTreeSet::new();
                let mut per_job_slots = Vec::with_capacity(quoted.len());
                let mut per_job_walls = Vec::with_capacity(quoted.len());
                let mut combined_plan = quoted[0].1.clone();
                combined_plan.allocations.clear();
                combined_plan.displaced_ranching_lands.clear();
                combined_plan.ranching = candidate.ledger.ranching.clone();
                for (row, plan, res, _) in &quoted {
                    let Some(mut alloc) = plan.allocations.first().cloned() else {
                        return Err(invalid(format!(
                            "{} has no enclosure allocation",
                            row.title
                        )));
                    };
                    let slots: BTreeSet<String> = alloc
                        .assigned_slots
                        .iter()
                        .filter_map(|s| match &s.slot {
                            PassiveSlotRef::RanchingEnclosure { land_id, .. } => {
                                Some(format!("ranch_land:{land_id}"))
                            }
                            _ => None,
                        })
                        .collect();
                    if slots.is_empty() || slots.iter().any(|l| !used_lands.insert(l.clone())) {
                        return Err(invalid(format!("{} requires separate enclosures", t.label)));
                    }
                    alloc.demand.target_quantity = 0;
                    alloc.demand.duration_hours_cap = Some(res.passive_wall_hours.max(1e-9));
                    combined_plan.allocations.push(alloc);
                    combined_plan
                        .displaced_ranching_lands
                        .extend(plan.displaced_ranching_lands.iter().cloned());
                    per_job_slots.push(slots);
                    per_job_walls.push(res.passive_wall_hours.max(1e-9));
                }
                let unified_shortfall = |row: &MasteryRushTaskRow,
                                         needed: f64,
                                         res: &PassiveTrialOutcome|
                 -> Option<(f64, f64)> {
                    let g = goal(catalog, row);
                    let kind = g.and_then(|v| v["Type"].as_str());
                    let achieved = match kind {
                        _ if row.category_id == "LevelBridge"
                            || kind == Some("MelvorBase:Level") =>
                        {
                            res.xp_by_skill.get(skill).copied().unwrap_or(0.0)
                        }
                        Some("MelvorBase:ItemStatistic") => {
                            let item = g?["Data"]["Item"].as_str()?;
                            (res.products.get(item).copied().unwrap_or(0)
                                + res.byproducts.get(item).copied().unwrap_or(0))
                                as f64
                        }
                        Some("MelvorBase:RanchingAnimalStatistic") => {
                            let animal = g?["Data"]["Animal"].as_str()?;
                            let stat = g?["Data"]["Statistic"].as_str()?;
                            let cur = profile.ranching_animal_statistic(stat, animal);
                            let added_mins = res
                                .ranching_animal_minutes_alive
                                .get(animal)
                                .copied()
                                .unwrap_or(0);
                            let after =
                                crate::passive::add_ranching_animal_minutes_hours(cur, added_mins);
                            let deficit = if after >= row.target_progress {
                                0.0
                            } else {
                                (row.target_progress - after).max(1.0 / 60.0)
                            };
                            return Some(((after - cur).max(0.0), deficit));
                        }
                        Some("MelvorBase:RanchingSameAnimalCount") => {
                            let animal = g?["Data"]["Animal"].as_str()?;
                            res.ranching_pen_peaks.get(animal).copied().unwrap_or(0) as f64
                        }
                        Some("MelvorBase:RanchingPetAnimal") => {
                            if g?["Data"]["Animal"].as_str().is_some() {
                                let Some(ChainTarget::Passive(target)) = &row.best_activity_target
                                else {
                                    return None;
                                };
                                res.replay_progress(target, &row.task_id, &BTreeSet::new())
                                    .ranching_pets as f64
                            } else {
                                res.ranching_pets as f64
                            }
                        }
                        Some("MelvorBase:ActionGainItemValue") => {
                            let data = &g?["Data"];
                            res.item_value(
                                catalog,
                                data["Item"].as_str(),
                                data["Currency"].as_str(),
                            ) as f64
                        }
                        _ => return None,
                    };
                    Some((achieved, (needed - achieved).max(0.0)))
                };
                // Find the exact earliest completion time of each parallel job on the unified
                // stochastic stream (`seed`): first ensure a joint upper bound `hi` satisfies every
                // job, then iteratively binary-search the earliest prefix time `T*` where the next
                // unsolved job(s) finish, locking their caps chronologically. This avoids both
                // under-running (when an independent seed doubled) and over-running (when the
                // unified seed doubled earlier than an independent seed).
                let mut hi = per_job_walls.iter().copied().fold(0.0_f64, f64::max);
                let mut feasible_at_hi = false;
                for _attempt in 0..16 {
                    for alloc in &mut combined_plan.allocations {
                        alloc.demand.duration_hours_cap = Some(hi);
                    }
                    let res = crate::passive::simulate_passive_goal_at(
                        catalog,
                        profile,
                        &combined_plan,
                        &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(seed),
                        self.token,
                        None,
                        start,
                    )
                    .ok_or_else(|| {
                        invalid(format!("{} has no feasible parallel harvest", t.label))
                    })?;
                    self.check()?;
                    let mut next_hi = hi;
                    for (row, _, _, needed) in &quoted {
                        if let Some((achieved, deficit)) = unified_shortfall(row, *needed, &res)
                            && deficit > 1e-9
                        {
                            let step = if achieved > 1e-9 {
                                (hi * (deficit / achieved)).max(1.0 / 60.0)
                            } else {
                                1.0
                            };
                            let min_step = if goal(catalog, row).is_some_and(|g| {
                                g["Type"] == "MelvorBase:ItemStatistic"
                                    || g["Type"] == "MelvorBase:ActionGainItemValue"
                            }) {
                                1.0
                            } else {
                                1.0 / 60.0
                            };
                            next_hi = next_hi.max(hi + step.max(min_step));
                        }
                    }
                    if next_hi <= hi + 1e-9 {
                        feasible_at_hi = true;
                        break;
                    }
                    hi = next_hi;
                }
                if !feasible_at_hi {
                    return Err(invalid(format!(
                        "{} fell short under unified parallel replay",
                        t.label
                    )));
                }
                let mut solved_caps: Vec<Option<f64>> = quoted
                    .iter()
                    .enumerate()
                    .map(|(idx, (row, _, res, needed))| {
                        unified_shortfall(row, *needed, res)
                            .is_none()
                            .then_some(per_job_walls[idx])
                    })
                    .collect();
                const TICKS_PER_HOUR: f64 = 216_000.0;
                let to_hours = |ticks: u64| -> f64 { (ticks as f64 / TICKS_PER_HOUR).max(1e-9) };
                let mut prev_tick: u64 = 0;
                let mut eval_at =
                    |probe_t: f64, solved: &[Option<f64>]| -> Result<Option<PassiveTrialOutcome>> {
                        for (idx, alloc) in combined_plan.allocations.iter_mut().enumerate() {
                            alloc.demand.duration_hours_cap =
                                Some(solved[idx].unwrap_or(probe_t).max(1e-9));
                        }
                        let res = crate::passive::simulate_passive_goal_at(
                            catalog,
                            profile,
                            &combined_plan,
                            &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(seed),
                            self.token,
                            None,
                            start,
                        );
                        self.check()?;
                        Ok(res)
                    };
                while solved_caps.iter().any(Option::is_none) {
                    let any_unsolved_done = |res: &PassiveTrialOutcome, solved: &[Option<f64>]| {
                        quoted.iter().enumerate().any(|(idx, (row, _, _, needed))| {
                            solved[idx].is_none()
                                && unified_shortfall(row, *needed, res)
                                    .is_some_and(|(_, deficit)| deficit <= 1e-9)
                        })
                    };
                    // Locking an earlier job's cap can alter subsequent pen behavior (e.g.
                    // stopping manual restocking on a finished pen), so re-verify `hi` under the
                    // current `solved_caps` and extend if needed.
                    let mut hi_ok = false;
                    for _attempt in 0..16 {
                        let hi_t =
                            to_hours((hi.clamp(0.0, 1e9) * TICKS_PER_HOUR).ceil().max(1.0) as u64);
                        if let Some(res) = eval_at(hi_t, &solved_caps)? {
                            if any_unsolved_done(&res, &solved_caps) {
                                hi_ok = true;
                                break;
                            }
                            let mut next_hi = hi;
                            for (idx, (row, _, _, needed)) in quoted.iter().enumerate() {
                                if solved_caps[idx].is_some() {
                                    continue;
                                }
                                if let Some((achieved, deficit)) =
                                    unified_shortfall(row, *needed, &res)
                                    && deficit > 1e-9
                                {
                                    let step = if achieved > 1e-9 {
                                        (hi * (deficit / achieved)).max(1.0 / 60.0)
                                    } else {
                                        1.0
                                    };
                                    let min_step = if goal(catalog, row).is_some_and(|g| {
                                        g["Type"] == "MelvorBase:ItemStatistic"
                                            || g["Type"] == "MelvorBase:ActionGainItemValue"
                                    }) {
                                        1.0
                                    } else {
                                        1.0 / 60.0
                                    };
                                    next_hi = next_hi.max(hi + step.max(min_step));
                                }
                            }
                            if next_hi <= hi + 1e-9 {
                                break;
                            }
                            hi = next_hi;
                        } else {
                            break;
                        }
                    }
                    if !hi_ok {
                        return Err(invalid(format!(
                            "{} fell short under unified parallel replay",
                            t.label
                        )));
                    }
                    // Search on exact integer game ticks (216,000 ticks/hr = 60 ticks/s) and
                    // retain the earliest qualifying tick without upward minute snapping, so a
                    // goal finishing at 59m59s never pulls in an unearned 60m00s product/XP tick.
                    let hi_tick =
                        ((hi.clamp(0.0, 1e9) * TICKS_PER_HOUR).ceil() as u64).max(prev_tick.max(1));
                    let chosen_tick = if let Some(res) = eval_at(to_hours(prev_tick), &solved_caps)?
                        && any_unsolved_done(&res, &solved_caps)
                    {
                        prev_tick
                    } else {
                        let mut lo_tick = prev_tick;
                        let mut bound_hi_tick = hi_tick;
                        while lo_tick + 1 < bound_hi_tick {
                            let mid_tick = lo_tick + (bound_hi_tick - lo_tick) / 2;
                            if let Some(res) = eval_at(to_hours(mid_tick), &solved_caps)?
                                && any_unsolved_done(&res, &solved_caps)
                            {
                                bound_hi_tick = mid_tick;
                            } else {
                                lo_tick = mid_tick;
                            }
                        }
                        bound_hi_tick
                    };
                    let chosen_t = to_hours(chosen_tick);
                    let res = eval_at(chosen_t, &solved_caps)?.ok_or_else(|| {
                        invalid(format!("{} has no feasible parallel harvest", t.label))
                    })?;
                    let mut newly_solved = false;
                    for (idx, (row, _, _, needed)) in quoted.iter().enumerate() {
                        if solved_caps[idx].is_none()
                            && unified_shortfall(row, *needed, &res)
                                .is_some_and(|(_, deficit)| deficit <= 1e-9)
                        {
                            solved_caps[idx] = Some(chosen_t);
                            per_job_walls[idx] = chosen_t;
                            newly_solved = true;
                        }
                    }
                    if !newly_solved {
                        return Err(invalid(format!(
                            "{} fell short under unified parallel replay",
                            t.label
                        )));
                    }
                    prev_tick = chosen_tick;
                }
                for (idx, alloc) in combined_plan.allocations.iter_mut().enumerate() {
                    alloc.demand.duration_hours_cap =
                        Some(solved_caps[idx].unwrap_or(hi).max(1e-9));
                }
                let combined_res = crate::passive::simulate_passive_goal_at(
                    catalog,
                    profile,
                    &combined_plan,
                    &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(seed),
                    self.token,
                    None,
                    start,
                )
                .ok_or_else(|| invalid(format!("{} has no feasible parallel harvest", t.label)))?;
                self.check()?;
                for costs in [
                    &combined_res.ingredients_consumed,
                    &combined_res.automation_items_consumed,
                    &combined_res.compost_consumed,
                    &combined_res.consumables_consumed,
                    &combined_res.currencies_consumed,
                ] {
                    for (id, &n) in costs {
                        let count = needs.entry(id.clone()).or_default();
                        *count = count.saturating_add(n);
                    }
                }
                // Recompute bank_only from the unified `combined_res` rather than
                // the discarded independent per-job quotes so neither underflow nor
                // spurious procurement of bank-only treats/Deplete potions can occur.
                bank_only.clear();
                let mut required_feed_or_cost: BTreeSet<&str> = BTreeSet::new();
                let mut supplied_treats: BTreeSet<&str> = BTreeSet::new();
                let mut non_supplied_treats: BTreeSet<&str> = BTreeSet::new();
                for (row, plan, _, _) in &quoted {
                    if let Some(animal) = catalog
                        .ranching_animals
                        .get(plan.allocations[0].demand.target.target_id())
                    {
                        for item in animal.eats.iter().chain(&animal.purchase_costs.items) {
                            required_feed_or_cost.insert(item.item_id.as_str());
                        }
                        if let Some(supplied) = &row.supply_bill.supplied_treats {
                            for id in supplied {
                                supplied_treats.insert(id.as_str());
                            }
                            for treat in &animal.treats {
                                if !supplied.contains(&treat.item_id) {
                                    non_supplied_treats.insert(treat.item_id.as_str());
                                }
                            }
                        }
                    }
                    let effective_potion = row.supply_bill.setup.as_ref().map_or_else(
                        || profile.loadout_for_skill(skill).potion,
                        |lo| lo.potion.clone(),
                    );
                    if let Some(potion) = effective_potion.as_ref().filter(|p| {
                        p.enabled && p.depletion_mode == mi2_data::profile::DepletionMode::Deplete
                    }) {
                        let spent = combined_res
                            .consumables_consumed
                            .get(&potion.item_id)
                            .copied()
                            .unwrap_or(0);
                        bank_only.insert(potion.item_id.clone(), spent);
                    }
                }
                for id in non_supplied_treats {
                    if !supplied_treats.contains(id)
                        && !required_feed_or_cost.contains(id)
                        && let Some(&spent) = combined_res.ingredients_consumed.get(id)
                        && spent > 0
                    {
                        bank_only.insert(id.to_owned(), spent);
                    }
                }
                // Attach the unified component-wide settlement to the longest-finishing job so
                // inputs, outputs, XP, animal minutes, and successor state apply once at the
                // component's final boundary while every job retains its own slot reservation.
                let demand_walls = combined_res.demand_wall_hours.clone();
                let settle_idx = quoted
                    .iter()
                    .enumerate()
                    .max_by(|(ia, (ra, _, _, _)), (ib, (rb, _, _, _))| {
                        let wa = demand_walls
                            .get(&ra.task_id)
                            .copied()
                            .unwrap_or(per_job_walls[*ia]);
                        let wb = demand_walls
                            .get(&rb.task_id)
                            .copied()
                            .unwrap_or(per_job_walls[*ib]);
                        wa.total_cmp(&wb).then_with(|| ia.cmp(ib))
                    })
                    .map_or(0, |(idx, _)| idx);
                let mut unified = Some(combined_res);
                for (i, ((row, _, _, _), (slots, wall))) in quoted
                    .into_iter()
                    .zip(per_job_slots.into_iter().zip(per_job_walls))
                    .enumerate()
                {
                    let actual_wall = demand_walls.get(&row.task_id).copied().unwrap_or(wall);
                    if i == settle_idx {
                        let res = unified.take().unwrap();
                        batches.push(Harvest {
                            row,
                            result: res,
                            slots_override: Some(slots),
                            wall_hours_override: Some(actual_wall),
                            settle_component: true,
                        });
                    } else {
                        batches.push(Harvest {
                            row,
                            result: PassiveTrialOutcome::default(),
                            slots_override: Some(slots),
                            wall_hours_override: Some(actual_wall),
                            settle_component: false,
                        });
                    }
                }
            } else {
                for (row, _, res, _) in quoted {
                    for costs in [
                        &res.ingredients_consumed,
                        &res.automation_items_consumed,
                        &res.compost_consumed,
                        &res.consumables_consumed,
                        &res.currencies_consumed,
                    ] {
                        for (id, &n) in costs {
                            let count = needs.entry(id.clone()).or_default();
                            *count = count.saturating_add(n);
                        }
                    }
                    batches.push(Harvest {
                        row,
                        result: res,
                        slots_override: None,
                        wall_hours_override: None,
                        settle_component: true,
                    });
                }
            }
            // A preserved activation still requires one available bottle for SelfSustain potions.
            for batch in &batches {
                let active_potion = batch.row.supply_bill.setup.as_ref().map_or_else(
                    || profile.loadout_for_skill(skill).potion,
                    |lo| lo.potion.clone(),
                );
                if let Some(potion) = active_potion.as_ref().filter(|p| {
                    p.enabled && p.depletion_mode == mi2_data::profile::DepletionMode::SelfSustain
                }) {
                    let n = needs.entry(potion.item_id.clone()).or_default();
                    *n = (*n).max(1);
                }
            }
            if needs.iter().all(|(id, &n)| self.balance(profile, id) >= n) {
                if let Some(path) = prepared {
                    *p = path;
                }
                return Ok((batches, continuing));
            }
            for (id, n) in needs {
                // A byproduct from an earlier preparation pass may be
                // used, but must never become a new procurement target.
                let finite = bank_only.get(&id).copied().unwrap_or(0).min(n);
                let n = n
                    .saturating_sub(finite)
                    .saturating_add(finite.min(self.balance(&p.ledger.profile, &id)));
                let held = order.entry(id).or_default();
                *held = (*held).max(n);
            }
            let mut next = p.clone();
            self.procure(&mut next, &order, seed.wrapping_add(rows[0].0 as u64))?;
            prepared = Some(next);
        }
        Err(invalid(format!(
            "{} needs a larger supply order after each check-in",
            rows[0].1.title
        )))
    }

    fn harvest(&self, p: &mut Path, t: &Task, rows: &[Work<'_>], seed: u64) -> Result<()> {
        let catalog = self.catalog();
        let (batches, continuing) = self.prepare_passive(p, t, rows, seed)?;
        if batches.is_empty() {
            return Ok(());
        }
        let mut steps = Vec::new();
        let mut rewards = Vec::new();
        let mut labels = Vec::new();
        let grouped = t.rows.iter().any(|r| r.supply_bill.parallel_pen);
        let unified_ranch = batches.len() > 1 && batches.iter().any(|h| !h.settle_component);
        let settled_ingredients: BTreeMap<String, u64> = if unified_ranch {
            batches
                .iter()
                .find(|h| h.settle_component)
                .map(|h| h.result.ingredients_consumed.clone())
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        let unified_increments: BTreeMap<String, u64> = if unified_ranch {
            let mut merged = BTreeMap::new();
            if let Some(settled) = batches.iter().find(|h| h.settle_component) {
                let mut pets_by_animal: BTreeMap<&str, u64> = BTreeMap::new();
                for h in &batches {
                    if let Some(ChainTarget::Passive(target)) = &h.row.best_activity_target {
                        let demand_pets = settled
                            .result
                            .replay_progress(target, &h.row.task_id, &BTreeSet::new())
                            .ranching_pets;
                        *pets_by_animal.entry(target.target_id()).or_default() += demand_pets;
                    }
                }
                for h in &batches {
                    if let Some(ChainTarget::Passive(target)) = &h.row.best_activity_target {
                        for (tid, n) in passive_goal_increments(
                            catalog,
                            &t.skill,
                            target.target_id(),
                            &settled.result,
                        ) {
                            let n = if let Some(g) = catalog
                                .mastery_guild_tasks
                                .get(&tid)
                                .and_then(|task| task.goal.as_ref())
                                && g["Type"] == "MelvorBase:RanchingPetAnimal"
                                && let Some(animal) = g["Data"]["Animal"].as_str()
                            {
                                pets_by_animal.get(animal).copied().unwrap_or(0)
                            } else {
                                n
                            };
                            if n > 0 {
                                let cur = merged.entry(tid).or_insert(0);
                                *cur = (*cur).max(n);
                            }
                        }
                    }
                }
            }
            merged
        } else {
            BTreeMap::new()
        };
        for Harvest {
            row,
            mut result,
            slots_override,
            wall_hours_override,
            settle_component,
        } in batches
        {
            let Some(ChainTarget::Passive(target)) = &row.best_activity_target else {
                return Err(invalid("Missing passive guild activity"));
            };
            let increments = if unified_ranch {
                if settle_component {
                    unified_increments.clone()
                } else {
                    BTreeMap::new()
                }
            } else {
                passive_goal_increments(catalog, &t.skill, target.target_id(), &result)
            };
            let pet_goal =
                goal(catalog, row).is_some_and(|g| g["Type"] == "MelvorBase:RanchingPetAnimal");
            if pet_goal {
                p.warnings.push("Ranching assumes normal petting when animals request it at check-ins. Manual Pet All may be faster.".into());
            }
            let label = if grouped {
                format!(
                    "{} · {}",
                    row.best_activity_name
                        .as_deref()
                        .unwrap_or(target.target_id()),
                    row.title
                )
            } else {
                match (
                    t.rows.first().and_then(|r| r.best_activity_name.as_deref()),
                    row.best_activity_name.as_deref(),
                ) {
                    (Some(first), Some(chosen)) if first != chosen => {
                        t.label.replacen(first, chosen, 1)
                    }
                    _ => t.label.clone(),
                }
            };
            let check_ing = if unified_ranch {
                &settled_ingredients
            } else {
                &result.ingredients_consumed
            };
            let label = if let Some(animal) = catalog.ranching_animals.get(target.target_id())
                && row.supply_bill.supplied_treats.is_some()
                && !animal
                    .treats
                    .iter()
                    .any(|t| check_ing.contains_key(&t.item_id))
            {
                label.replace("(with treats)", "(no treats)")
            } else {
                label
            };
            labels.push(label.clone());
            let wall_hours = wall_hours_override.unwrap_or(result.passive_wall_hours);
            let mut step = TimedStep {
                activity_id: target.target_id().into(),
                skill_id: t.skill.clone(),
                setup_key: treat_key(row),
                label,
                passive_hours: wall_hours,
                actions: if !settle_component {
                    0
                } else if pet_goal {
                    result.ranching_pets
                } else {
                    result.harvests_completed.values().sum()
                },
                outputs: std::mem::take(&mut result.products),
                inputs: std::mem::take(&mut result.ingredients_consumed),
                currencies_spent: std::mem::take(&mut result.currencies_consumed),
                xp_by_skill: std::mem::take(&mut result.xp_by_skill),
                complete: true,
                ..Default::default()
            };
            for (id, n) in std::mem::take(&mut result.byproducts) {
                *step.outputs.entry(id).or_default() += n;
            }
            for costs in [
                &result.automation_items_consumed,
                &result.compost_consumed,
                &result.consumables_consumed,
            ] {
                for (id, &n) in costs {
                    *step.inputs.entry(id.clone()).or_default() += n;
                }
            }
            let slots = slots_override.unwrap_or_else(|| {
                result
                    .successor_ranching
                    .occupied()
                    .map(|id| format!("ranch_land:{id}"))
                    .collect()
            });
            steps.push((step, slots));
            if settle_component {
                rewards.push((result, increments));
            }
        }
        let start = p.ledger.steps.len();
        if !p.ledger.apply_passives(catalog, steps, continuing)? {
            return Err(invalid(format!(
                "{} requires separate supplies or enclosures",
                t.label
            )));
        }
        // Credit by finish time so the global minute clock follows the last
        // event. No earlier sibling's products can fund a simultaneous launch.
        rewards.sort_by(|a, b| a.0.passive_wall_hours.total_cmp(&b.0.passive_wall_hours));
        for (mut res, increments) in rewards {
            ledger::credit_tasks(catalog, &mut p.ledger.profile, &increments);
            p.warnings.append(&mut res.warnings);
            p.ledger.credit_passive(catalog, res);
        }
        let label = if labels.len() > 1 {
            format!("Run together · {}", labels.join(" + "))
        } else {
            labels.remove(0)
        };
        for step in &mut p.ledger.steps[start..] {
            // Parallel pens can serve different tasks in the same batch.
            let goals = if grouped {
                let Some((_, row)) = rows.iter().find(|(_, row)| matches!(
                    &row.best_activity_target,
                    Some(ChainTarget::Passive(target)) if target.target_id() == step.step.activity_id
                )) else { continue };
                std::slice::from_ref(*row)
            } else {
                &t.rows
            };
            step.mastery = super::step_goals(&t.skill, goals);
        }
        p.phase(start, "Execute", label);
        Ok(())
    }

    pub(super) fn passive_task(&self, p: &mut Path, t: &Task, seed: u64) -> Result<()> {
        if !t.rows.iter().any(|row| {
            row.supply_bill
                .supplied_treats
                .as_ref()
                .is_some_and(|ids| !ids.is_empty())
        }) {
            return self.run_passive_task(p, t, seed);
        }
        // A fast quote can still lose a check-in after procurement. Compare
        // the full scheduled task from the same checkpoint before committing.
        let mut bank = t.clone();
        for row in &mut bank.rows {
            if let Some(ids) = &mut row.supply_bill.supplied_treats {
                ids.clear();
            }
        }
        let mut baseline = p.clone();
        let ready = self.run_passive_task(&mut baseline, &bank, seed);
        self.check()?;
        let mut funded = p.clone();
        let result = self.run_passive_task(&mut funded, t, seed);
        self.check()?;
        if ready.is_ok() && (result.is_err() || baseline.cost() <= funded.cost()) {
            *p = baseline;
        } else {
            result?;
            *p = funded;
        }
        Ok(())
    }

    fn run_passive_task(&self, p: &mut Path, t: &Task, seed: u64) -> Result<()> {
        let catalog = self.catalog();
        let level = p.ledger.profile.skill_level(&t.skill);
        let mut rows = t
            .rows
            .iter()
            .map(|r| {
                let locked = r.unlocked_at_level.is_some_and(|required| level < required);
                let hours = order_hours(catalog, &p.ledger.profile, &t.skill, r)?;
                Ok((locked, hours, r))
            })
            .collect::<Result<Vec<_>>>()?;
        rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.total_cmp(&a.1)));
        // Unrestricted pet counts accrue on all the herds. Recompute any
        // residual after the species-specific runs instead of starting an
        // additional multi-day order for pets earned during those runs.
        let generic = |row: &MasteryRushTaskRow| {
            goal(catalog, row).is_some_and(|g| {
                g["Type"] == "MelvorBase:RanchingPetAnimal"
                    && g["Data"]["Animal"].as_str().is_none()
            })
        };
        let parallel = t.rows.iter().any(|r| r.supply_bill.parallel_pen);
        if parallel {
            rows.sort_by_key(|(_, _, r)| generic(r));
        }
        let mut pending = rows
            .into_iter()
            .map(|(_, _, r)| r)
            .enumerate()
            .collect::<Vec<_>>();
        while !pending.is_empty() {
            let mut batch = vec![];
            let mut selected = BTreeSet::new();
            let mut next = vec![];
            for pair @ (_, row) in pending {
                if remaining(catalog, &p.ledger.profile, &t.skill, row)? <= 1e-9 {
                    continue;
                }
                let Some(ChainTarget::Passive(target)) = &row.best_activity_target else {
                    return Err(invalid("Missing passive guild activity"));
                };
                if (batch.is_empty() || (parallel && !generic(row)))
                    && selected.insert(target.target_id())
                {
                    batch.push(pair);
                } else {
                    next.push(pair);
                }
            }
            pending = next;
            if batch.is_empty() {
                break;
            }
            if batch.len() > 1 {
                let mut preview = p.clone();
                match self.harvest(&mut preview, t, &batch, seed) {
                    Ok(()) => {
                        *p = preview;
                        continue;
                    }
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => {
                        p.warnings.push("The pens could not be funded or started together. This replay uses separate batches.".into());
                    }
                }
            }
            for work in batch {
                self.harvest(p, t, &[work], seed)?;
            }
        }
        Ok(())
    }
}
