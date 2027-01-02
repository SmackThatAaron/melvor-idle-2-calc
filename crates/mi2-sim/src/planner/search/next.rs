//! Rank a short, funded batch across skills. Prices from frozen probes only
//! shortlist methods. All progress shown to the player comes from replay.
use super::*;
use crate::passive::PassiveTarget;
use crate::runner::RankingCandidate;

mod payback;

type Amounts = BTreeMap<String, f64>;

fn xp(profile: &PlayerProfile, skill: &str) -> f64 {
    profile
        .skills
        .get(skill)
        .map_or(0., |s| s.xp.max(standard_xp_for_level(s.level)))
}

struct Probe {
    target: SkillActionTarget,
    setup: SkillLoadout,
    label: String,
    hours: f64,
    xp: f64,
    inputs: Amounts,
    outputs: Amounts,
}

fn probe(ctx: &Context<'_>, row: &RankingCandidate) -> Vec<Probe> {
    let ChainTarget::SkillAction(target) = &row.target else {
        return vec![];
    };
    let catalog = ctx.catalog();
    let profile = &ctx.req.profile;
    let skill = target.skill_id();
    let setups = if let SkillActionTarget::Hunting { animal_id } = target {
        let Some(animal) = catalog.hunting_animals.get(animal_id) else {
            return vec![];
        };
        hunting_setups(catalog, profile, animal)
    } else {
        vec![(String::new(), profile.loadout_for_skill(skill))]
    };
    let cfg = SkillSimConfig {
        cancel_token: Some(ctx.token.clone()),
        stop_condition: StopCondition::Actions(12),
        progression_mode: ProgressionMode::FrozenSnapshot,
        time_weather: Some(profile.time_weather.clone()),
        max_duration_hours: 1.,
        ..Default::default()
    };
    setups
        .into_iter()
        .filter_map(|(kit, setup)| {
            if ctx.token.is_cancelled() {
                return None;
            }
            if let SkillActionTarget::Thieving { recipe_id } = target
                && crate::thieving_advisor::evaluate_thieving_advisory(
                    catalog,
                    profile,
                    &setup,
                    catalog.thieving_recipes.get(recipe_id)?,
                    0.,
                )
                .lethal_oneshot_warning
            {
                return None;
            }
            let mut probe_setup = setup.clone();
            crate::chain::access::promote_skill_for_probe(
                catalog,
                profile,
                &mut probe_setup,
                target,
                false,
            );
            let out = simulate_skill_trial(
                catalog,
                profile,
                &probe_setup,
                target,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(SEED),
            );
            let n = out.actions_completed as f64;
            let earned = out.xp_gained.get(skill).copied().unwrap_or_default();
            if out.deaths > 0 || n == 0. || earned <= 0. || out.elapsed_hours <= 0. {
                return None;
            }
            let mut inputs = Amounts::new();
            for (id, q) in out
                .ingredients_consumed
                .iter()
                .chain(&out.currency_spent)
                .chain(&out.consumables_consumed)
            {
                *inputs.entry(id.clone()).or_default() += *q as f64 / n;
            }
            Some(Probe {
                target: target.clone(),
                setup,
                label: if kit.is_empty() {
                    row.display_name.clone()
                } else {
                    format!("{} · {kit}", row.display_name)
                },
                xp: earned / n,
                hours: out.elapsed_hours / n,
                inputs,
                outputs: out
                    .items_produced
                    .into_iter()
                    .filter(|(_, q)| *q > 0)
                    .map(|(id, q)| (id, q as f64 / n))
                    .collect(),
            })
        })
        .collect()
}

struct Price {
    hours: f64,
    skill: String,
    xp: f64,
}

// A few passes capture gathering -> refining -> finishing. No fractional
// production, assumed stock or rate-probe loot is committed to a real path.
fn prices(probes: &[Probe]) -> BTreeMap<String, Price> {
    let mut prices = BTreeMap::<String, Price>::new();
    for _ in 0..3 {
        'method: for p in probes {
            let mut hours = p.hours;
            let mut xp = p.xp;
            for (id, n) in &p.inputs {
                let Some(cost) = prices.get(id) else {
                    continue 'method;
                };
                hours += n * cost.hours;
                if cost.skill == p.target.skill_id() {
                    xp += n * cost.xp;
                }
            }
            for (id, n) in &p.outputs {
                if prices.get(id).is_none_or(|price| price.hours > hours / n) {
                    prices.insert(
                        id.clone(),
                        Price {
                            hours: hours / n,
                            skill: p.target.skill_id().into(),
                            xp: xp / n,
                        },
                    );
                }
            }
        }
    }
    prices
}

// Try what the bank covers and a longer batch with the shortfall supplied.
// An item without a rate can still fund as many actions as we have stock for.
fn batches(
    ctx: &Context<'_>,
    p: &Probe,
    prices: &BTreeMap<String, Price>,
    window: f64,
    stop_xp: f64,
) -> Vec<(u64, f64, bool)> {
    let mut limit = (window / p.hours)
        .floor()
        .max(1.)
        .min((stop_xp / p.xp).ceil()) as u64;
    let mut stocked = limit;
    let mut suppliers = vec![];
    for (id, &qty) in &p.inputs {
        let have = ctx.balance(&ctx.req.profile, id) as f64;
        let funded = (have / qty).floor() as u64;
        stocked = stocked.min(funded);
        if let Some(price) = prices.get(id) {
            suppliers.push((qty, have, price));
        } else {
            limit = limit.min(funded);
        }
    }
    let mut result = vec![];
    if stocked > 0 {
        result.push((stocked, p.xp / p.hours, false));
    }
    if limit <= stocked {
        return result;
    }
    let estimate = |n: u64| {
        let mut hours = p.hours * n as f64;
        let mut xp = p.xp * n as f64;
        for &(qty, have, price) in &suppliers {
            let missing = (n as f64 * qty - have).max(0.);
            hours += missing * price.hours;
            if price.skill == p.target.skill_id() {
                xp += missing * price.xp;
            }
        }
        (hours, xp)
    };
    // Stop at the first XP crossing or last whole action that fits the window.
    let mut lo = stocked + 1;
    while lo < limit {
        let mid = lo + (limit - lo) / 2;
        let (hours, xp) = estimate(mid);
        if hours > window || xp >= stop_xp {
            limit = mid;
        } else {
            lo = mid + 1;
        }
    }
    if estimate(lo).0 > window && lo > 1 {
        lo -= 1;
    }
    if lo > stocked {
        let (hours, xp) = estimate(lo);
        result.push((lo, xp / hours, true));
    }
    result
}

fn next_milestones(profile: &PlayerProfile, rows: &[RankingCandidate], gaps: &Amounts) -> Amounts {
    let continuous = profile.afk_schedule.is_continuous();
    let mut stops = gaps.clone();
    if continuous {
        for row in rows {
            if let Some(limit) = stops.get_mut(&row.skill_id)
                && let Some(level) = gate(&row.requirement_status, &row.skill_id)
            {
                let need = standard_xp_for_level(level.min(99)) - xp(profile, &row.skill_id);
                if need > 0. {
                    *limit = limit.min(need);
                }
            }
        }
    }
    stops
}

fn active_options(
    ctx: &Context<'_>,
    rows: &[RankingCandidate],
    gaps: &Amounts,
    stops: &Amounts,
    window: f64,
) -> Vec<Op> {
    let profile = &ctx.req.profile;
    let continuous = profile.afk_schedule.is_continuous();
    let probes: Vec<_> = rows
        .par_iter()
        .filter(|r| r.requirement_status.is_unlocked())
        .flat_map_iter(|r| probe(ctx, r))
        .collect();
    let prices = prices(&probes);
    let mut options: BTreeMap<_, Vec<(f64, Op)>> = BTreeMap::new();
    for p in probes {
        let skill = p.target.skill_id();
        let Some(&stop_xp) = stops.get(skill) else {
            continue;
        };
        let risky = matches!(
            p.target,
            SkillActionTarget::Thieving { .. }
                | SkillActionTarget::Agility { .. }
                | SkillActionTarget::Hunting { .. }
        );
        for (n, rate, needs_prep) in batches(ctx, &p, &prices, window, stop_xp) {
            // An unattended character can keep taking damage after reaching
            // the XP cap. Verify the whole window even for a tiny remaining gap.
            let fills_window = p.inputs.is_empty() && n as f64 * p.hours >= window - p.hours;
            let stop = if !continuous && (risky || fills_window) {
                StopCondition::DurationHours(window)
            } else if continuous
                && p.inputs.is_empty()
                && stop_xp == gaps[skill]
                && n as f64 * p.xp >= stop_xp
            {
                StopCondition::TargetLevel {
                    skill_id: Some(skill.into()),
                    target_level: 99,
                }
            } else {
                StopCondition::Actions(n)
            };
            let op = Op::Skill(Box::new(supplies::Batch {
                setup: p.setup.clone(),
                target: p.target.clone(),
                stop,
                label: p.label.clone(),
                buffer: None,
                item_statistic: None,
                mastery: None,
                guard_hours: Some(window * 2. + 0.1),
            }));
            // A handful of banked crafts must not screen out every chain
            // that also trains an unfinished supplier.
            options
                .entry((skill.to_owned(), needs_prep))
                .or_default()
                .push((rate, op));
            if !continuous && risky {
                break;
            }
        }
    }
    let mut result = vec![];
    for mut methods in options.into_values() {
        methods.sort_by(|a, b| b.0.total_cmp(&a.0));
        result.extend(
            methods
                .into_iter()
                .take(if ctx.req.deep { 4 } else { 2 })
                .map(|(_, op)| op),
        );
    }
    result
}

fn passive_options(ctx: &Context<'_>, rows: &[RankingCandidate], gaps: &Amounts) -> Vec<Op> {
    let c = ctx.catalog();
    let mut options: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for row in rows {
        let ChainTarget::Passive(t) = &row.target else {
            continue;
        };
        if !gaps.contains_key(t.skill_id()) || !row.requirement_status.is_unlocked() {
            continue;
        }
        let (xp, interval, costs) = match t {
            PassiveTarget::Farming { recipe_id } => {
                let r = &c.farming_recipes[recipe_id];
                (r.base_experience, r.base_interval, &r.ingredients)
            }
            PassiveTarget::GrainMill { recipe_id } => {
                let r = &c.grain_mill_recipes[recipe_id];
                (
                    r.base_experience,
                    crate::passive::BASE_GRAIN_MILL_INTERVAL_MS,
                    &r.ingredients,
                )
            }
            PassiveTarget::Ranching { animal_id, .. } => {
                let r = &c.ranching_animals[animal_id];
                (r.base_experience, r.product_interval, &r.purchase_costs)
            }
        };
        let stocked = costs.items.iter().all(|i| {
            ctx.req.profile.owned_pool.consumable_quantity(&i.item_id) >= i.quantity.max(0) as u64
        }) && costs.currencies.iter().all(|cur| {
            ctx.req.profile.owned_pool.currency(&cur.currency_id) >= cur.quantity.max(0)
        });
        options.entry(t.skill_id().into()).or_default().push((
            stocked,
            xp.min(gaps[t.skill_id()]) / interval.max(1.),
            row,
        ));
    }
    let mut result = vec![];
    for mut methods in options.into_values() {
        methods.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.total_cmp(&a.1)));
        for (_, _, row) in methods.into_iter().take(if ctx.req.deep { 3 } else { 1 }) {
            result.push(Op::Chain {
                label: row.display_name.clone(),
                target: row.target.clone(),
                mode: CalcMode::TargetQuantity(1),
                source: None,
                loadout: None,
            });
        }
    }
    result
}

// A short combat screen is never enough to recommend a fight. Put only
// independently supply-checked blocks on the same ledger as skilling.
fn fights(
    ctx: &Context<'_>,
    rows: &[RankingCandidate],
    gaps: &Amounts,
    s: &mut Search,
) -> Result<()> {
    let catalog = ctx.catalog();
    let profile = &ctx.req.profile;
    let mut skills: Vec<_> = gaps
        .iter()
        .filter(|(id, _)| catalog.skills[*id].is_combat)
        .collect();
    if skills.is_empty() {
        return Ok(());
    }
    skills.sort_by(|a, b| b.1.total_cmp(a.1));
    let mut candidates = vec![];
    if gaps.contains_key("MelvorBase:Slayer")
        && let Some(row) = rows
            .iter()
            .find(|r| r.skill_id == "MelvorBase:Slayer" && r.requirement_status.is_unlocked())
        && let ChainTarget::Combat(target) = &row.target
    {
        candidates.push((
            target.clone(),
            None,
            format!("Slayer · {}", row.display_name),
        ));
    }
    for (skill, _) in skills {
        ctx.check()?;
        if skill == "MelvorBase:Slayer" {
            continue;
        }
        let stance_skill = if skill == "MelvorBase:Prayer" {
            "MelvorBase:Hitpoints"
        } else {
            skill
        };
        if let Some(option) = upgrades::combat_training_options_with_token(
            catalog,
            profile,
            stance_skill,
            &ctx.req.excluded_skills,
            Some(ctx.token),
        )
        .into_iter()
        .next()
        {
            candidates.push((option.target, Some(option.loadout), option.label));
            break;
        }
    }
    if candidates.is_empty() {
        s.reject("No combat method found with the current equipment and supplies. Check your loadout in Combat Lab.");
    }
    for (target, loadout_override, label) in candidates {
        let cfg = combat::CombatBlockRequest {
            target: target.clone(),
            loadout_override,
            include_owned_alternatives: false,
            trials: if ctx.req.deep { 96 } else { 32 },
            seed: SEED,
            ..Default::default()
        };
        let plan = match combat::plan_combat_block(catalog, profile, &cfg, ctx.token) {
            Ok(plan) => plan,
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            Err(e) => {
                s.reject(message(e));
                continue;
            }
        };
        for mut c in plan.candidates {
            c.label = label.clone();
            if !c.feasible {
                s.reject(format!("{label} · {}", c.actionable_reasons.join(" ")));
                continue;
            }
            let evaluated = run_combat_order(
                ctx,
                &Path::new(ctx.req),
                &cfg,
                &mut c,
                plan.duration_hours,
                |_, _| None,
            );
            if let Some(path) = s.take(evaluated)? {
                s.candidates.push(path);
            }
        }
    }
    Ok(())
}

// Short bursts from the bank are only available up to the XP they actually
// funded. Candidates all start from the same root bank (and validated finalists
// re-record the same batch), so records represent mutually exclusive same-bank
// alternatives rather than disjoint additive supply pools; `hours_for` therefore
// integrates the fastest upper envelope up to `available` without double-counting
// duplicate or competing bank bursts.
#[derive(Default)]
pub(in crate::planner) struct Rates(BTreeMap<String, Vec<(f64, f64)>>);

impl Rates {
    pub(in crate::planner) fn record(&mut self, skill: &str, xp: f64, hours: f64) {
        if xp.is_finite() && hours.is_finite() && xp > 0. && hours > 0. {
            let rates = self.0.entry(skill.to_owned()).or_default();
            rates.push((xp / hours, xp));
            rates.sort_by(|a, b| b.0.total_cmp(&a.0));
        }
    }

    pub(in crate::planner) fn hours_for(&self, skill: &str, xp: f64) -> f64 {
        if !xp.is_finite() || xp <= 0. {
            return 0.;
        }
        let mut credited = 0.;
        let mut hours = 0.;
        for &(rate, available) in self.0.get(skill).into_iter().flatten() {
            let through = xp.min(available);
            if through > credited {
                hours += (through - credited) / rate;
                credited = through;
            }
            if credited >= xp {
                break;
            }
        }
        hours
    }
}

#[derive(Default)]
struct Progress {
    xp: Amounts,
    primary: Option<String>,
    training_xp: f64,
    hours: f64,
    occupied: f64,
    finished: bool,
    passive: bool,
}

impl Progress {
    fn measure(gaps: &Amounts, paths: &[Path]) -> Self {
        // Only a deliberate training method can establish an exchange rate.
        // Otherwise even 1 incidental XP, seen nowhere else, would earn the
        // entire duration of the batch again. A fight supplies one baseline.
        let primary = paths.first().and_then(|p| {
            let step = &p.ledger.steps.last()?.step;
            if step.skill_id == "MelvorBase:Combat" {
                step.xp_by_skill
                    .iter()
                    .filter(|(id, _)| gaps.contains_key(*id))
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .map(|(id, _)| id.clone())
            } else {
                Some(step.skill_id.clone())
            }
        });
        let mut progress = Progress {
            primary,
            finished: true,
            passive: paths
                .first()
                .and_then(|p| p.ledger.steps.last())
                .is_some_and(|s| s.step.passive_hours > 0.),
            ..Default::default()
        };
        for p in paths {
            let mut earned = Amounts::new();
            for step in &p.ledger.steps {
                for (id, gain) in &step.step.xp_by_skill {
                    if gaps.contains_key(id) && gain.is_finite() && *gain > 0. {
                        *earned.entry(id.clone()).or_default() += gain;
                    }
                }
            }
            let done = gaps
                .iter()
                .all(|(id, gap)| earned.get(id).is_some_and(|x| x >= gap));
            progress.finished &= done;
            for (id, gain) in earned {
                if progress.primary.as_ref() == Some(&id) {
                    progress.training_xp += gain;
                }
                *progress.xp.entry(id.clone()).or_default() += gain.min(gaps[&id]);
            }
            progress.hours += p.cost();
            progress.occupied += if done { p.cost() } else { p.ready() };
        }
        let n = paths.len() as f64;
        progress.hours /= n;
        progress.occupied /= n;
        progress.training_xp /= n;
        for (id, gain) in &mut progress.xp {
            *gain = (*gain / n).min(gaps[id]);
        }
        progress
    }

    fn update_rates(&self, best: &mut Rates) {
        if let Some(id) = &self.primary {
            best.record(id, self.training_xp, self.hours);
        }
    }

    // Convert unlike XP into equivalent hours at the best funded pace seen
    // for each skill. An ingredient and the XP spent making it are never both
    // assigned a separate bonus. Final idle time only matters if work remains.
    fn score(&self, best: &Rates) -> f64 {
        self.xp
            .iter()
            .map(|(id, gain)| best.hours_for(id, *gain))
            .sum::<f64>()
            / self.occupied
    }

    fn order(&self, other: &Self, best: &Rates, stops: &Amounts) -> std::cmp::Ordering {
        other.finished.cmp(&self.finished).then_with(|| {
            if self.finished {
                self.hours.total_cmp(&other.hours)
            } else if self.passive != other.passive {
                // A passive cycle runs alongside active training. It is a
                // standalone recommendation only when active work is blocked.
                self.passive.cmp(&other.passive)
            } else {
                // The best single-skill methods all score around one. Break
                // close ties on progress toward the next method gates or 99
                // so a few extra seconds cannot decide the entire route.
                let rank = |p: &Progress| (p.score(best) * 1000.).round();
                let milestones = |p: &Progress| {
                    p.xp.iter()
                        .map(|(id, gain)| (gain / stops[id]).min(1.))
                        .sum::<f64>()
                };
                rank(other)
                    .total_cmp(&rank(self))
                    .then_with(|| milestones(other).total_cmp(&milestones(self)))
            }
        })
    }
}

pub(super) fn recommend(ctx: &Context<'_>) -> Result<PlannerReport> {
    let catalog = ctx.catalog();
    let profile = &ctx.req.profile;
    if catalog.skills.is_empty() {
        return Err(invalid("Sync the game catalog to find a next step."));
    }
    let max_xp = standard_xp_for_level(99);
    let gaps: Amounts = catalog
        .skills
        .keys()
        .filter_map(|id| {
            let gap = max_xp - xp(profile, id);
            (gap > 0.).then(|| (id.clone(), gap))
        })
        .collect();
    let mut advice = NextAdvice {
        at_99: catalog.skills.len() - gaps.len(),
        total: catalog.skills.len(),
        ..Default::default()
    };
    let mut report = PlannerReport {
        deep: ctx.req.deep,
        next: None,
        guide: None,
        fastest: None,
        fewer_switches: None,
        alternatives: vec![],
        rejected: vec![],
        evaluated: 0,
        validated: 0,
        warnings: vec![],
        combat: vec![],
    };
    if gaps.is_empty() {
        report.next = Some(advice);
        return Ok(report);
    }
    let window = combat::block_hours(profile, None)?;
    let rows = ctx.training_candidates(profile, None, true);
    let stops = next_milestones(profile, &rows, &gaps);
    let mut options = active_options(ctx, &rows, &gaps, &stops, window);
    ctx.check()?;
    options.extend(passive_options(ctx, &rows, &gaps));
    let root = Path::new(ctx.req);
    let trials: Vec<_> = options
        .par_iter()
        .map(|op| run_ops(ctx, &root, std::slice::from_ref(op), SEED))
        .collect();
    let mut search = Search::default();
    for trial in trials {
        if let Some(p) = search.take(trial)? {
            search.candidates.push(p);
        }
    }
    if ctx.req.deep || search.candidates.is_empty() {
        fights(ctx, &rows, &gaps, &mut search)?;
    } else if gaps.keys().any(|id| catalog.skills[id].is_combat) {
        report
            .warnings
            .push("Combat is checked during the deeper search.".into());
    }
    ctx.check()?;
    let mut rates = Rates::default();
    let mut pilots = Vec::new();
    for p in std::mem::take(&mut search.candidates) {
        let progress = Progress::measure(&gaps, std::slice::from_ref(&p));
        if progress.xp.is_empty() || progress.hours <= 0. {
            continue;
        }
        progress.update_rates(&mut rates);
        pilots.push((p, progress));
    }
    pilots.sort_by(|(a, x), (b, y)| {
        x.order(y, &rates, &stops)
            .then_with(|| a.ledger.manual_switches.cmp(&b.ledger.manual_switches))
            .then_with(|| b.cost().total_cmp(&a.cost()))
    });
    let training = payback::training_methods(&pilots);
    let mut finalists = vec![];
    let limit = if ctx.req.deep { 6 } else { 3 };
    let mut pilot_iter = pilots.into_iter().take(limit * 3).collect::<Vec<_>>();
    let mut cursor = 0;
    while cursor < pilot_iter.len() && finalists.len() < limit {
        ctx.check()?;
        let need = limit - finalists.len();
        let end = (cursor + need).min(pilot_iter.len());
        let batch_slice = &pilot_iter[cursor..end];
        let batch_results: Vec<_> = batch_slice
            .par_iter()
            .map(|(p, _)| {
                let mut progress = Progress::default();
                let result = calibrate(ctx, p).and_then(|calibrated| {
                    validate_with(ctx, &calibrated, |paths| {
                        progress = Progress::measure(&gaps, paths)
                    })
                });
                (result, progress)
            })
            .collect();
        for (idx, (result, progress)) in batch_results.into_iter().enumerate() {
            match result {
                Ok(route) if !progress.xp.is_empty() && progress.hours > 0. => {
                    progress.update_rates(&mut rates);
                    finalists.push((
                        route,
                        progress,
                        std::mem::take(&mut pilot_iter[cursor + idx].0.ops),
                    ));
                }
                Ok(_) => (),
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(e) => search.reject(message(e)),
            }
        }
        cursor = end;
    }
    ctx.check()?;
    report.validated = finalists.len();
    let mut winner = finalists.into_iter().min_by(|(a, x, _), (b, y, _)| {
        x.order(y, &rates, &stops)
            .then_with(|| a.manual_switches.cmp(&b.manual_switches))
            .then_with(|| b.hours.total_cmp(&a.hours))
    });
    if ctx.req.deep
        && !training.is_empty()
        && let Some((route, progress, payback)) = payback::compare(
            ctx,
            &rows,
            &training,
            &gaps,
            &mut search,
            &mut advice,
            winner.as_ref(),
        )?
    {
        advice.upgrade = Some(payback);
        report.validated += 1;
        winner = Some((route, progress, vec![]));
    }
    report.evaluated = search.evaluated;
    if let Some((route, progress, ops)) = winner {
        advice.useful_xp = progress.xp;
        for op in ops {
            if let Op::Block { candidate, .. } = op {
                report.combat.push(*candidate);
            }
        }
        report.fastest = Some(route);
    } else {
        let missing = gaps
            .keys()
            .map(|id| catalog.skills[id].display_name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        search.rejected.insert(0, format!(
            "No batch passed the simulation for the remaining skills ({missing}). Check supplies, equipment and unlocks."
        ));
    }
    report.next = Some(advice);
    report.rejected = search.rejected;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_step_limits_a_banked_burst_to_its_funded_xp() {
        let mut rates = Rates::default();
        rates.record("Craft", 100., 1.);
        rates.record("Craft", 20., 0.1);
        rates.record("Craft", 20., 0.1);
        assert_eq!(rates.hours_for("Craft", 10.), 0.05);
        assert_eq!(rates.hours_for("Craft", 100.), 0.9);
        assert_eq!(rates.hours_for("Craft", 200.), 0.9);
        rates.record("Gather", 100., 1.);
        let active = Progress {
            xp: Amounts::from([("Gather".into(), 100.)]),
            occupied: 1.,
            ..Default::default()
        };
        let joint = Progress {
            xp: Amounts::from([("Gather".into(), 30.), ("Craft".into(), 100.)]),
            occupied: 1.,
            ..Default::default()
        };
        let stops = Amounts::from([("Gather".into(), 1000.), ("Craft".into(), 100.)]);
        assert!(joint.order(&active, &rates, &stops).is_lt());
        let passive = Progress {
            passive: true,
            ..joint
        };
        assert!(active.order(&passive, &rates, &stops).is_lt());
        let gate = Progress {
            xp: Amounts::from([("Craft".into(), 100.)]),
            occupied: 0.9,
            ..Default::default()
        };
        assert!(gate.order(&active, &rates, &stops).is_lt());
    }

    #[test]
    fn next_step_caps_before_averaging_and_only_prices_targeted_training() {
        let req = PlannerRequest {
            profile: PlayerProfile::default(),
            goal: Goal::Next {},
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: Default::default(),
            deep: true,
        };
        let sample = |gain| {
            let mut path = Path::new(&req);
            let step = TimedStep {
                active_hours: 1.,
                skill_id: "Main".into(),
                xp_by_skill: Amounts::from([("Main".into(), gain), ("Side".into(), 1.)]),
                complete: true,
                ..Default::default()
            };
            path.ledger
                .apply_timed(&GameCatalog::default(), step)
                .unwrap();
            path
        };
        let gaps = Amounts::from([("Main".into(), 100.), ("Side".into(), 50.)]);
        let measured = Progress::measure(&gaps, &[sample(150.), sample(50.)]);
        assert_eq!(measured.xp["Main"], 75.);
        assert_eq!(measured.xp["Side"], 1.);
        let mut rates = Rates::default();
        measured.update_rates(&mut rates);
        assert_eq!(measured.score(&rates), 0.75);
        rates.record("Side", 4., 1.);
        assert_eq!(measured.score(&rates), 1.);
    }
}
