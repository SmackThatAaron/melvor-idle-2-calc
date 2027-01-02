//! Optional plots have to be bought before a navigation gate consumes the
//! Farming XP. Price both routes with paid supplies and whole harvests.
use super::{BTreeMap, SimError, UnlockMilestone};
use crate::planner::{Context, Op, Path, SEED, search, upgrades};
use mi2_data::requirements::{RequirementKind, evaluate_requirements, partition_condition_group};

const FARMING: &str = "MelvorBase:Farming";

#[derive(Clone, Copy, Debug, Default)]
pub(in crate::planner) struct SetupBudget {
    pub count: usize,
    pub hours: f64,
}

impl SetupBudget {
    pub fn active(self) -> bool {
        self.count > 0 && self.hours > 0.
    }
    pub fn allows(self, hours: f64) -> bool {
        self.count > 0 && hours.is_finite() && hours >= 0. && hours <= self.hours + 1e-9
    }

    pub fn charge(&mut self, m: &UnlockMilestone) {
        if m.budget_exempt {
            return;
        }
        self.count = self.count.saturating_sub(1);
        self.hours = (self.hours - m.setup_hours).max(0.);
    }

    pub fn after(mut self, phases: &[super::GuidePhase]) -> Self {
        for m in super::setup_milestones(phases) {
            self.charge(m);
        }
        self
    }
}

#[derive(Default)]
pub(in crate::planner) struct RankPurchases {
    pub deep: bool,
    pub ingredient_policy: crate::planner::mastery::IngredientPolicy,
    pub pilot_cap: Option<f64>,
    pub remaining: SetupBudget,
    pub guild: crate::mastery::projections::Projections,
    pub milestones: Vec<UnlockMilestone>,
}

pub(in crate::planner) fn budget_screen(
    ctx: &Context<'_>,
    path: &Path,
    buyer: &Path,
    limit: f64,
) -> Result<bool, SimError> {
    // A borderline pilot often understates the acquisition time of a
    // random GP order. Screen the proposed purchase on independent draws.
    let cost = buyer.current_setup_hours() - path.current_setup_hours();
    if cost <= 0. || buyer.current_setup_hours() < 0.8 * limit {
        return Ok(true);
    }
    let ops = &buyer.ops[path.ops.len()..];
    for trial in 1..=6 {
        match search::run_ops(ctx, path, ops, SEED.wrapping_add(0x706c6f74 + trial * 1151)) {
            Ok(p) if p.current_setup_hours() <= limit + 1e-9 => {}
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            _ => return Ok(false),
        }
    }
    Ok(true)
}

// Reconsider expansion at each real milestone. A level-ten herb plot is
// often unaffordable at the start and cheap once the first harvest pays out.
// This estimate only chooses a candidate. The complete funded route must
// beat the no-upgrade route on independent trials.
pub(in crate::planner) fn plot_cost(plot: &mi2_data::FarmingPlot) -> (usize, u128, &String) {
    (
        plot.costs.items.len(),
        plot.costs
            .currencies
            .iter()
            .map(|c| c.quantity.max(0) as u128)
            .sum(),
        &plot.id,
    )
}

pub(in crate::planner) fn plot_affordable_now(
    profile: &mi2_data::profile::PlayerProfile,
    plot: &mi2_data::FarmingPlot,
) -> bool {
    plot.costs.items.iter().all(|iq| {
        iq.quantity <= 0
            || profile.owned_pool.consumable_quantity(&iq.item_id) >= iq.quantity as u64
    }) && plot
        .costs
        .currencies
        .iter()
        .all(|cq| cq.quantity <= 0 || profile.owned_pool.currency(&cq.currency_id) >= cq.quantity)
}

// Discrete harvest-wave saving from moving `slots` -> `slots + 1` plots.
// A single wave (`hours <= cycle`) takes at least one cycle regardless of
// plot count, so additional plots save 0h.
fn plot_saving(hours: f64, cycle: f64, overlap: f64, quoted: usize, slots: usize) -> f64 {
    if quoted == 0
        || slots < quoted
        || !hours.is_finite()
        || hours <= 0.
        || !cycle.is_finite()
        || cycle <= 0.
    {
        return 0.;
    }
    let waves = ((hours / cycle) - 1e-6).ceil().max(1.);
    if waves <= 1. {
        return 0.;
    }
    let saving_for = |harvests: f64| {
        let before = ((harvests / slots as f64).ceil() * cycle).max(overlap);
        let after = ((harvests / (slots as f64 + 1.)).ceil() * cycle).max(overlap);
        (before - after).max(0.)
    };
    let hi = waves * quoted as f64;
    if quoted == 1 {
        saving_for(hi)
    } else {
        let lo = (waves - 1.) * quoted as f64 + 1.;
        saving_for(hi).max(saving_for(lo))
    }
}

/// Select the Farming recipe producing `item_id` deterministically by unlocked status,
/// highest effective yield rate (`product.quantity / cycle_hours`), and lexicographical ID.
pub(crate) fn best_farming_recipe_for_product<'a>(
    catalog: &'a mi2_data::GameCatalog,
    profile: &mi2_data::profile::PlayerProfile,
    item_id: &str,
    quoted_hours: f64,
) -> Option<&'a mi2_data::FarmingRecipe> {
    let score = |r: &mi2_data::FarmingRecipe| -> (bool, f64) {
        let unlocked = evaluate_requirements(
            &catalog.effective_farming_recipe_requirements(r),
            profile,
            catalog,
        )
        .is_unlocked();
        let cycle = crate::passive::farming_cycle_hours(catalog, profile, r, quoted_hours)
            .max(1e-6);
        let yield_per_hr = (r.product.quantity.max(0) as f64) / cycle;
        (unlocked, yield_per_hr)
    };
    catalog
        .farming_recipes
        .values()
        .filter(|r| r.product.item_id == item_id)
        .max_by(|a, b| {
            let (ua, ra) = score(a);
            let (ub, rb) = score(b);
            ua.cmp(&ub)
                .then_with(|| ra.total_cmp(&rb))
                .then_with(|| b.id.cmp(&a.id))
        })
}

/// Identify cheapest unlockable Farming plots whose category has positive
/// discrete wave savings across the remaining bundles. Final acceptance still
/// runs a full `plan_mastery` replan so overlap, check-ins, and setup costs
/// compete fairly against tools and supplier training.
pub(in crate::planner) fn rank_plot_candidates(
    ctx: &Context<'_>,
    path: &Path,
    quote_start: usize,
    rows: &[crate::mastery::MasteryRushTaskRow],
) -> Vec<String> {
    use crate::{chain::ChainTarget, passive::PassiveTarget};
    let budget = path.rank_budget;
    if !budget.active()
        || path.upgrade_count() >= budget.count
        || path.current_setup_hours() >= budget.hours
        || upgrades::excludes_training(ctx.catalog(), &ctx.req.excluded_skills, FARMING)
    {
        return Vec::new();
    }
    let catalog = ctx.catalog();
    let profile = &path.ledger.profile;
    // Aggregate per bundle first so linked rows recombine their split
    // prep hours and overlapped_hours (e.g. when a banked sibling exhausts
    // mid-bundle), then sum savings across distinct sequential bundles.
    let mut demand = BTreeMap::<&str, Vec<(&mi2_data::FarmingRecipe, f64, f64)>>::new();
    let mut start = 0;
    while start < rows.len() {
        let end = crate::planner::mastery::bundle_end(catalog, rows, start);
        let bundle = &rows[start..end];
        let mut direct = BTreeMap::<&str, f64>::new();
        let mut prep = BTreeMap::<&str, f64>::new();
        let mut overlaps = BTreeMap::<&str, f64>::new();
        for row in bundle {
            if let Some(ChainTarget::Passive(PassiveTarget::Farming { recipe_id })) =
                &row.best_activity_target
                && row.supply_bill.active_hours > 0.
                && row.supply_bill.active_hours.is_finite()
                && catalog.farming_recipes.contains_key(recipe_id)
            {
                *direct.entry(recipe_id.as_str()).or_default() += row.supply_bill.active_hours;
            }
            for (item_id, hours) in &row.supply_bill.overlapped_hours {
                if *hours > 0. && hours.is_finite() {
                    *overlaps.entry(item_id.as_str()).or_default() += *hours;
                }
            }
            for step in &row.prep_steps {
                if !step.is_passive || step.hours <= 0. || !step.hours.is_finite() {
                    continue;
                }
                if let Some(recipe) =
                    best_farming_recipe_for_product(catalog, profile, &step.item_id, step.hours)
                {
                    *prep.entry(recipe.id.as_str()).or_default() += step.hours;
                }
            }
        }
        for (recipe_id, hours) in direct {
            if let Some(recipe) = catalog.farming_recipes.get(recipe_id) {
                demand
                    .entry(&recipe.category)
                    .or_default()
                    .push((recipe, hours, 0.));
            }
        }
        for (recipe_id, hours) in prep {
            if let Some(recipe) = catalog.farming_recipes.get(recipe_id) {
                let overlap = overlaps
                    .get(recipe.product.item_id.as_str())
                    .copied()
                    .unwrap_or_default();
                demand
                    .entry(&recipe.category)
                    .or_default()
                    .push((recipe, hours, overlap));
            }
        }
        start = end;
    }
    let mut ranked = Vec::new();
    for (category, windows) in demand {
        let plots = catalog
            .farming_plots
            .values()
            .filter(|p| p.category == category);
        let slots = plots
            .clone()
            .filter(|p| {
                profile.is_farming_plot_unlocked(&p.id)
                    && (profile.farming.displace_global_buffs
                        || crate::passive::detect_farming_plot_global_buff(catalog, profile, &p.id)
                            .is_none())
            })
            .count();
        let purchased = path.ops[quote_start..]
            .iter()
            .filter(|op| {
                matches!(op,Op::ExtraPlot{id,..}
            if catalog.farming_plots.get(id).is_some_and(|p|p.category==category))
            })
            .count();
        let quoted = slots.saturating_sub(purchased);
        let saved_hours: f64 = windows
            .into_iter()
            .filter(|(_, hours, _)| *hours > 0. && hours.is_finite())
            .map(|(recipe, hours, overlap)| {
                let cycle = crate::passive::farming_cycle_hours(catalog, profile, recipe, hours);
                plot_saving(hours, cycle, overlap, quoted, slots)
            })
            .sum();
        if saved_hours <= 0.05 {
            continue;
        }
        let Some(plot) = plots
            .filter(|p| {
                !profile.is_farming_plot_unlocked(&p.id)
                    && !path.upgrades.contains(&format!("farming_plot:{}", p.id))
                    && evaluate_requirements(
                        &catalog.effective_farming_plot_requirements(p),
                        profile,
                        catalog,
                    )
                    .is_unlocked()
                    && p.category != "MelvorBase:Distillery"
            })
            .min_by_key(|p| plot_cost(p))
        else {
            continue;
        };
        ranked.push((saved_hours, plot.id.clone()));
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, id)| id).collect()
}

pub(super) fn fund_plots(
    ctx: &Context<'_>,
    targets: &BTreeMap<String, u32>,
) -> Result<Path, SimError> {
    let initial = Path::new(ctx.req);
    let catalog = ctx.catalog();
    if ctx.req.max_upgrades == 0
        || ctx.req.setup_hours <= 0.
        || upgrades::excludes_training(catalog, &ctx.req.excluded_skills, FARMING)
    {
        return Ok(initial);
    }
    let mut goal = targets.get(FARMING).copied().unwrap_or(1);
    for skill in targets.keys().filter_map(|s| catalog.skills.get(s)) {
        let (required, _) = partition_condition_group(&skill.requirements);
        for r in required {
            if let RequirementKind::Level { skill_id, level } = &r.kind
                && skill_id == FARMING
            {
                goal = goal.max(*level);
            }
        }
    }
    let current = initial.ledger.profile.skill_level(FARMING);
    if current >= goal {
        return Ok(initial);
    }
    // A short lookahead avoids committing to a particular crop for all 99 levels.
    let horizon = [(FARMING.to_string(), goal.min(current + 9))];
    let mut path = match ctx.open_training(&initial, FARMING) {
        Ok(p) => p,
        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
        Err(_) => return Ok(initial),
    };
    let mut baseline = match search::direct_levels(ctx, &path, &horizon) {
        Ok(p) => p.cost(),
        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
        Err(_) => return Ok(initial),
    };
    for _ in 0..ctx.req.max_upgrades.min(3) {
        ctx.check()?;
        let profile = &path.ledger.profile;
        // The lowest-priced equivalent slot in each usable category dominates.
        let mut choices = BTreeMap::new();
        for plot in catalog.farming_plots.values() {
            if plot.category == "MelvorBase:Distillery"
                || profile.is_farming_plot_unlocked(&plot.id)
                || !evaluate_requirements(
                    &catalog.effective_farming_plot_requirements(plot),
                    profile,
                    catalog,
                )
                .is_unlocked()
                || !catalog.farming_recipes.values().any(|r| {
                    r.category == plot.category
                        && evaluate_requirements(
                            &catalog.effective_farming_recipe_requirements(r),
                            profile,
                            catalog,
                        )
                        .is_unlocked()
                })
            {
                continue;
            }
            let key = plot_cost(plot);
            let slot = choices.entry(&plot.category).or_insert(key);
            *slot = (*slot).min(key);
        }
        let mut best = None;
        for (_, _, id) in choices.into_values() {
            let op = Op::ExtraPlot {
                id: id.clone(),
                setup_limit: ctx.req.setup_hours,
                saved_hours: 0.,
            };
            let mut candidate = match search::run_ops(ctx, &path, &[op], SEED) {
                Ok(p) => p,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => continue,
            };
            if !budget_screen(ctx, &initial, &candidate, ctx.req.setup_hours)? {
                continue;
            }
            let time = match search::direct_levels(ctx, &candidate, &horizon) {
                Ok(p) => p.cost(),
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => continue,
            };
            let net = baseline - time;
            if net > 0.05 && best.as_ref().is_none_or(|(_, t)| time < *t) {
                let setup = candidate.setup_hours - path.setup_hours;
                if let Some(Op::ExtraPlot { saved_hours, .. }) = candidate.ops.last_mut() {
                    *saved_hours = net + setup;
                }
                best = Some((candidate, time));
            }
        }
        let Some((better, time)) = best else { break };
        path = better;
        baseline = time;
    }
    if path.upgrade_count() == 0 {
        Ok(initial)
    } else {
        Ok(path)
    }
}

pub(in crate::planner) fn milestones(path: &Path) -> Vec<UnlockMilestone> {
    path.ops
        .iter()
        .zip(&path.op_step_starts)
        .enumerate()
        .filter_map(|(index, (op, &start))| {
            let end = path
                .op_step_starts
                .get(index + 1)
                .copied()
                .unwrap_or(path.ledger.steps.len());
            let steps = path.ledger.steps.get(start..end)?;
            let setup_hours = crate::planner::setup_span(steps);
            if let Op::RankSetup(detour) = op {
                let mut milestone = detour.summary.clone();
                milestone.setup_hours = setup_hours;
                milestone.net_hours = milestone.saved_hours - setup_hours;
                return Some(milestone);
            }
            let Op::ExtraPlot {
                id, saved_hours, ..
            } = op
            else {
                return None;
            };
            let key = format!("farming_plot:{id}");
            let purchase = steps.iter().find(|s| s.step.activity_id == key)?;
            Some(UnlockMilestone {
                id: key,
                label: purchase.step.label.clone(),
                kind: "Farming".into(),
                budget_exempt: false,
                affected_skills: vec![FARMING.into()],
                setup_hours,
                saved_hours: *saved_hours,
                net_hours: *saved_hours - setup_hours,
                prereq_levels: BTreeMap::new(),
                check_items: vec![],
            })
        })
        .collect()
}

fn independent(ctx: &Context<'_>, op: &Op) -> bool {
    match op {
        Op::Gate {
            skill,
            required: true,
            ..
        } => {
            skill != FARMING
                && skill != "MelvorBase:Ranching"
                && ctx
                    .catalog()
                    .skills
                    .get(skill)
                    .is_some_and(|s| !s.is_combat)
        }
        Op::Plot(_) => true,
        _ => false,
    }
}

pub(super) fn has_window(ctx: &Context<'_>, ops: &[Op]) -> bool {
    ops.windows(2).any(|pair| {
        matches!(&pair[0],Op::Gate{skill,required:true,..} if skill==FARMING)
            && independent(ctx, &pair[1])
    })
}

/// While a crop is growing, try the following independent prerequisites on
/// the actual planting snapshot. Never spend the future harvest or its XP.
pub(super) fn replay(ctx: &Context<'_>, ops: &[Op], seed: u64) -> Result<Path, SimError> {
    let mut path = Path::new(ctx.req);
    if !has_window(ctx, ops) {
        return search::run_ops(ctx, &path, ops, seed);
    }
    let mut index = 0;
    while index < ops.len() {
        if has_window(ctx, &ops[index..ops.len().min(index + 2)]) {
            path.ledger.record_planting();
        }
        path = search::run_ops(ctx, &path, &ops[index..=index], seed)?;
        index += 1;
        let Some((opening, pending)) = path.ledger.take_planting() else {
            continue;
        };
        let ready = path.ledger.elapsed_hours;
        let mut working = path.clone();
        working.ledger = opening;
        let mut end = index;
        while end < ops.len() && independent(ctx, &ops[end]) {
            if let Op::Gate { skill, .. } = &ops[end]
                && crate::mastery::locked_skill(ctx.catalog(), &working.ledger.profile, skill)
                    .is_some()
            {
                break;
            }
            let first = working.ledger.steps.len();
            let next = match search::run_ops(ctx, &working, &ops[end..=end], seed) {
                Ok(p) => p,
                Err(SimError::InvalidTarget(_)) => break,
                Err(e) => return Err(e),
            };
            if next.ledger.elapsed_hours > ready + 1e-9
                || next.ledger.steps[first..].iter().any(|s| {
                    s.step.passive_hours > 0.
                        || s.step.skill_id == FARMING
                            && !s.step.activity_id.starts_with("farming_plot:")
                })
            {
                break;
            }
            working = next;
            end += 1;
        }
        if end > index && working.ledger.finish_planting(ctx.catalog(), pending)? {
            path = working;
            index = end;
        }
    }
    Ok(path)
}

pub(super) fn harvests(steps: &[super::PlanStep]) -> impl Iterator<Item = super::PassiveDirective> {
    steps.iter().enumerate().filter_map(|(i, s)| {
        let t = &s.step;
        if t.passive_hours <= 0. {
            return None;
        }
        let lane = match t.skill_id.as_str() {
            FARMING => "Farming",
            "MelvorBase:Ranching" => "Ranching",
            _ => return None,
        };
        Some(super::PassiveDirective {
            lane: lane.into(),
            activity_id: t.activity_id.clone(),
            label: t.label.clone(),
            slots: s.passive_slots.max(1),
            start_hours: s.start_hours,
            duration_hours: t.passive_hours,
            supplies_needed: t.inputs.clone(),
            expected_outputs: t.outputs.clone(),
            expected_xp: t.xp_by_skill.get(&t.skill_id).copied().unwrap_or_default(),
            note: format!("Start at step {} once the supplies are ready.", i + 1),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consecutive_plots_share_the_original_harvest_forecast() {
        let savings = (1..=3)
            .map(|n| plot_saving(120., 1., 0., 1, n))
            .sum::<f64>();
        assert_eq!(savings, 90.);
        // Single-harvest waves cannot be parallelized across extra plots.
        assert_eq!(plot_saving(8., 8., 0., 1, 1), 0.);
        assert_eq!(plot_saving(8., 8., 0., 2, 2), 0.);
        // Two 8h harvests save 8h going 1->2, then 0h going 2->3.
        assert_eq!(plot_saving(16., 8., 0., 1, 1), 8.);
        assert_eq!(plot_saving(16., 8., 0., 1, 2), 0.);
        // Two waves on 2 plots (3 or 4 harvests) can still save a wave on 3 plots.
        assert_eq!(plot_saving(16., 8., 0., 2, 2), 8.);
        assert_eq!(plot_saving(10., 1., 10., 1, 1), 0.);
        assert_eq!(plot_saving(10., 1., 8., 1, 1), 2.);
        assert_eq!(plot_saving(10., 1., 8., 1, 2), 0.);
        assert_eq!(plot_saving(100., 1., 0., 0, 0), 0.);
    }

    #[test]
    fn mid_bundle_overlapped_hours_do_not_fabricate_plot_savings() {
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let mut profile = mi2_data::profile::PlayerProfile::default();
        profile.set_skill_progress(FARMING, 80, crate::skills::standard_xp_for_level(80));
        profile.set_item_statistic(
            "MelvorBase:WoodcuttingItemGained",
            "MelvorBase:BirdNest",
            1.,
        );
        profile.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 3.);
        profile
            .farming
            .unlocked_plots
            .insert("MelvorBase:Allotment1".into());
        profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", 100_000);
        let req = crate::planner::PlannerRequest {
            profile: profile.clone(),
            goal: crate::planner::Goal::Mastery {
                skill_id: "MelvorBase:Cooking".into(),
                rank_id: None,
                min_thieving_success_chance: None,
            },
            max_upgrades: 2,
            setup_hours: 4.,
            deep: false,
            excluded_skills: Default::default(),
        };
        let runner = crate::runner::SimRunner::new(c.clone().into(), profile);
        let token = crate::runner::SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: crate::planner::ledger::Plans::for_goal(&req.goal),
        };
        let mut path = Path::new(&req);
        path.rank_budget = SetupBudget {
            count: 2,
            hours: 4.,
        };
        let target =
            crate::chain::ChainTarget::SkillAction(crate::skills::SkillActionTarget::Cooking {
                recipe_id: "MelvorBase:Shrimp".into(),
            });
        let make_row = |task_id: &str, prep_hours: f64, overlap: f64| {
            let mut bill = crate::mastery::supplies::Bill::default();
            if overlap > 0. {
                bill.overlapped_hours
                    .insert("MelvorBase:Cabbage".into(), overlap);
            }
            let prep_steps = if prep_hours > 0. {
                vec![crate::mastery::MasteryPrepStep {
                    item_id: "MelvorBase:Cabbage".into(),
                    item_name: "Cabbage".into(),
                    icon: String::new(),
                    source_label: "Cabbage".into(),
                    skill_id: Some(FARMING.into()),
                    skill_name: Some("Farming".into()),
                    kind: "Farming".into(),
                    qty_needed: 100,
                    qty_from_bank: 0,
                    qty_to_produce: 100,
                    hours: prep_hours,
                    is_passive: true,
                    gp_cost: 0.,
                    depth: 1,
                    parent_item_id: None,
                    parent_item_name: None,
                    target: None,
                }]
            } else {
                Vec::new()
            };
            crate::mastery::MasteryRushTaskRow {
                task_id: task_id.into(),
                category_id: "MelvorBase:Novice".into(),
                category_name: "Novice".into(),
                points: 1,
                title: task_id.into(),
                detail: String::new(),
                current_progress: 0.,
                target_progress: 10.,
                remaining_progress: 10.,
                status: crate::mastery::MasteryTaskStatus::Ready,
                lock_reason: None,
                linked_chain_root_id: None,
                best_activity_name: Some("Cook Shrimp".into()),
                best_activity_icon: None,
                best_activity_target: Some(target.clone()),
                priority_fish_name: None,
                progress_per_hour: 100.,
                estimated_hours: prep_hours,
                incremental_hours: prep_hours,
                points_per_hour: 1.,
                hours_per_point: 1.,
                supply_bill: bill,
                includes_upstream_crafting: prep_hours > 0.,
                upstream_time_share: 1.,
                active_hours: 0.,
                prep_hours,
                bank_inputs: Vec::new(),
                carryover_inputs: Vec::new(),
                prep_steps,
                base_detail: String::new(),
                in_recommended_plan: true,
                cumulative_hours: prep_hours,
                cumulative_points: 1,
                unlocked_at_level: None,
                level_after_step: None,
                xp_gained_during_step: 0.,
                thieving_advisory: None,
            }
        };
        // Linked bundle split by subtract_breakdown: Row 0 carries 16h Cabbage
        // prep with 0 overlap, Row 1 carries the 16h sibling overlap once banked
        // stock ran out. Recombining the bundle leaves 0h net plot saving.
        let overlapped_bundle = vec![
            make_row("test:Row1", 16., 0.),
            make_row("test:Row2", 0., 16.),
        ];
        assert!(rank_plot_candidates(&ctx, &path, 0, &overlapped_bundle).is_empty());

        // Without overlap, the same 2-wave (16h) Cabbage prep proposes Allotment2.
        let unoverlapped = vec![make_row("test:Row1", 16., 0.)];
        assert_eq!(
            rank_plot_candidates(&ctx, &path, 0, &unoverlapped),
            vec!["MelvorBase:Allotment2".to_string()]
        );

        // Single-wave (8h) Cabbage prep never proposes Allotment2.
        let single_wave = vec![make_row("test:Row1", 8., 0.)];
        assert!(rank_plot_candidates(&ctx, &path, 0, &single_wave).is_empty());
    }
}
