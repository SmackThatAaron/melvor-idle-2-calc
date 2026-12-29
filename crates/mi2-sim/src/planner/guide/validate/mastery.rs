//! Compare funded training and mastery orders on common pilot seeds. The chosen order is
//! fixed before the independent validation replays, including for rank-only guides.
use super::*;
use mi2_data::acquisition::SourceKind;

#[derive(Clone, Default)]
pub(super) struct Policy {
    pub(super) order: Vec<String>,
    pub(super) overlap: bool,
    pub(super) deep: bool,
    pub(super) skip_rank_setup: bool,
    pub(super) ingredient_policy: crate::planner::mastery::IngredientPolicy,
    pub(super) pilot_cap: Option<f64>,
    pub(super) guild: crate::mastery::projections::Projections,
}

pub(super) fn passive(sid: &str) -> bool {
    matches!(sid, "MelvorBase:Farming" | "MelvorBase:Ranching")
}

fn bucket(catalog: &GameCatalog, sid: &str) -> u8 {
    if passive(sid) {
        2
    } else if catalog.skills.get(sid).is_some_and(|s| s.is_combat) {
        1
    } else {
        0
    }
}

/// Derive dependencies from live products and recipe inputs. These are hints
/// only. Alternate sources, bank stock, incidental tasks and cycles can make
/// an apparently useful producer more expensive to run first.
fn producers_first(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    baseline: &[String],
) -> Vec<String> {
    let mut pending = baseline.to_vec();
    let mut deps = BTreeMap::<String, BTreeSet<String>>::new();
    let mut add = |consumer: &str, costs: &mi2_data::CostBundle| {
        if !pending.iter().any(|sid| sid == consumer) {
            return;
        }
        for ingredient in &costs.items {
            if ingredient.quantity <= 0 {
                continue;
            }
            for source in
                catalog
                    .acquisition_index
                    .sources_for_item(&ingredient.item_id, profile, true)
            {
                if let SourceKind::Gathering { skill_id, .. }
                | SourceKind::Recipe { skill_id, .. }
                | SourceKind::Passive { skill_id, .. } = source.kind
                    && skill_id != consumer
                    && pending.contains(&skill_id)
                    && profile.owned_pool.consumable_quantity(&ingredient.item_id)
                        < ingredient.quantity as u64
                {
                    deps.entry(consumer.to_string())
                        .or_default()
                        .insert(skill_id);
                }
            }
        }
    };
    for r in catalog.cooking_recipes.values() {
        add("MelvorBase:Cooking", &r.ingredients);
    }
    for r in catalog.artisan_recipes.values() {
        add(&r.skill_id, &r.ingredients);
    }
    for r in catalog.firemaking_recipes.values() {
        add("MelvorBase:Firemaking", &r.ingredients);
    }
    for r in catalog.herblore_recipes.values() {
        add("MelvorBase:Herblore", &r.ingredients);
    }
    // Unmet, mandatory navigation gates have priority over recipe hints.
    // In particular a Farming harvest can itself be required for Herblore.
    let mut gates = BTreeMap::<String, BTreeSet<String>>::new();
    for sid in baseline {
        let Some(skill) = catalog.skills.get(sid) else {
            continue;
        };
        let (required, _) = mi2_data::requirements::partition_condition_group(&skill.requirements);
        for req in required {
            use mi2_data::requirements::RequirementKind as R;
            if evaluate_requirements(std::slice::from_ref(req), profile, catalog).is_unlocked() {
                continue;
            }
            let producer = match &req.kind {
                R::Level { skill_id, .. } | R::MasteryGuildRank { skill_id, .. } => {
                    Some(skill_id.as_str())
                }
                R::ItemStatistic { statistic_id, .. } => statistic_id.strip_suffix("ItemGained"),
                R::FarmingRecipeStatistic { .. } => Some("MelvorBase:Farming"),
                R::HuntingAnimalStatistic { .. } => Some("MelvorBase:Hunting"),
                R::EnemyStatistic { .. } => Some("MelvorBase:Combat"),
                _ => None,
            };
            if let Some(producer) = producer
                && producer != sid
                && baseline.iter().any(|s| s == producer)
            {
                gates
                    .entry(sid.clone())
                    .or_default()
                    .insert(producer.to_string());
            }
        }
    }
    let mut result = Vec::new();
    while !pending.is_empty() {
        let i = pending
            .iter()
            .enumerate()
            .min_by_key(|(i, sid)| {
                let remaining = deps
                    .get(*sid)
                    .map_or(0, |d| d.iter().filter(|s| pending.contains(s)).count());
                let required = gates
                    .get(*sid)
                    .map_or(0, |d| d.iter().filter(|s| pending.contains(s)).count());
                (required, remaining, bucket(catalog, sid), *i)
            })
            .unwrap()
            .0;
        result.push(pending.remove(i));
    }
    result
}

/// Small active-only guides can overproduce high-tier supplies when the
/// LP's continuous batches are rounded into real actions. Challenge them
/// with the normal level search using the same starting stock and gates.
pub(super) fn direct_candidate(
    runner: &SimRunner,
    profile: &PlayerProfile,
    campaign: &CampaignState,
    excluded: &BTreeSet<String>,
    ranks: &BTreeMap<String, String>,
    token: &SimJobToken,
) -> Result<Option<CampaignState>, SimError> {
    let targets = &campaign.matrix.target_levels;
    let catalog = runner.catalog();
    if targets.is_empty() {
        return Ok(None);
    }
    if targets.len() + ranks.len() > 4 {
        return Ok(None);
    }
    // Let finite, target-stopped fights compete against the LP's duration
    // orders, which can otherwise buy supplies for several nominal epochs.
    if targets.keys().any(|id| bucket(catalog, id) == 1) {
        let mut direct = campaign.clone();
        direct.lp = Default::default();
        direct.overlay = Default::default();
        direct.unlocks.clear();
        direct.applied_ids.clear();
        return Ok(Some(direct));
    }

    let req = crate::planner::PlannerRequest {
        profile: opening_profile(catalog, profile, campaign.matrix.use_bank_stock, excluded),
        goal: crate::planner::Goal::Guide {
            targets: targets.clone(),
            mastery_targets: ranks.clone(),
            max_all_masteries: false,
            allow_sell_surplus: campaign.matrix.allow_sell_surplus,
            use_bank_stock: campaign.matrix.use_bank_stock,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        deep: false,
        excluded_skills: excluded.clone(),
    };
    let ctx = crate::planner::Context {
        runner,
        req: &req,
        token,
        plans: Plans::for_guide(&req.goal, token, excluded),
    };
    let candidate = (|| {
        let start = super::super::access::replay(&ctx, &campaign.access, crate::planner::SEED)?;
        let order = producers_first(
            catalog,
            &start.ledger.profile,
            &targets.keys().cloned().collect::<Vec<_>>(),
        );
        let goals = order
            .into_iter()
            .map(|id| {
                let level = targets[&id];
                (id, level)
            })
            .collect::<Vec<_>>();
        crate::planner::search::direct_levels(&ctx, &start, &goals)
    })();
    let mut planned = match candidate {
        Ok(p) if p.ops.len() > campaign.access.len() => p,
        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
        _ => return Ok(None),
    };
    let training = planned.ops.split_off(campaign.access.len());
    let mut direct = campaign.clone();
    direct.profile = req.profile;
    direct.access = planned.ops;
    direct.training = training;
    direct.lp = Default::default();
    direct.overlay = Default::default();
    direct.unlocks.clear();
    direct.applied_ids.clear();
    direct.matrix.columns.clear();
    Ok(Some(direct))
}

#[derive(Default)]
struct Score {
    goals: usize,
    failures: usize,
    hours: BTreeMap<u64, f64>,
    switches: u64,
}

impl Score {
    fn beats(&self, other: &Self) -> bool {
        let completed = self.hours.len();
        if (completed, self.goals) != (other.hours.len(), other.goals) {
            return (completed, self.goals) > (other.hours.len(), other.goals);
        }
        if completed == 0 {
            return false;
        }
        let hours = self.hours.values().sum::<f64>();
        let prior = other.hours.values().sum::<f64>();
        // For statistically close pilots, save a switch within the planner's
        // 5% band. Compare paired draws only. Two runs that missed different
        // seeds do not provide paired measurements even at equal coverage.
        if completed > 1
            && self.switches != other.switches
            && self.hours.keys().eq(other.hours.keys())
        {
            let n = completed as f64;
            let mean = (hours - prior) / n;
            let se = (self
                .hours
                .values()
                .zip(other.hours.values())
                .map(|(a, b)| (a - b - mean).powi(2))
                .sum::<f64>()
                / (n * (n - 1.)))
                .sqrt();
            // Two-sided 95% Student's t multipliers for 1..4 degrees of
            // freedom. At most five independent pilots are evaluated here.
            let t = match completed {
                2 => 12.706,
                3 => 4.303,
                4 => 3.182,
                5 => 2.776,
                _ => 1.96,
            };
            if mean.abs() <= (t * se).min(0.05 * hours.min(prior) / n) + 1e-9 {
                return self.switches < other.switches;
            }
        }
        hours + 1e-8 < prior
    }
}

/// Tie-break against the fastest option with equal completion, never
/// against a succession of progressively slower switch-saving options.
fn winner(scores: &[Score]) -> usize {
    let anchor = (0..scores.len())
        .min_by(|&a, &b| {
            let key = |s: &Score| (std::cmp::Reverse((s.hours.len(), s.goals)), s.failures);
            key(&scores[a]).cmp(&key(&scores[b])).then_with(|| {
                scores[a]
                    .hours
                    .values()
                    .sum::<f64>()
                    .total_cmp(&scores[b].hours.values().sum::<f64>())
            })
        })
        .expect("at least the baseline policy");
    (0..scores.len())
        .filter(|&i| {
            scores[i].failures == scores[anchor].failures && scores[i].beats(&scores[anchor])
        })
        .min_by_key(|&i| scores[i].switches)
        .unwrap_or(anchor)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn choose<'a>(
    runner: &SimRunner,
    profile: &PlayerProfile,
    campaign: &'a CampaignState,
    alternatives: &'a [CampaignState],
    excluded: &BTreeSet<String>,
    targets: &BTreeMap<String, String>,
    token: &SimJobToken,
    deep: bool,
    progress: impl Fn(usize, usize) + Sync,
) -> Result<(&'a CampaignState, Policy), SimError> {
    let catalog = runner.catalog();
    let mut order: Vec<_> = targets
        .keys()
        .filter(|s| !upgrades::excludes_training(catalog, excluded, s))
        .cloned()
        .collect();
    order.sort_by_key(|s| bucket(catalog, s));
    let mut orders = vec![order];
    if orders[0].len() > 1 {
        let other = producers_first(catalog, profile, &orders[0]);
        if orders[0] != other {
            orders.push(other);
        }
    }
    let overlap = orders[0].iter().any(|s| passive(s))
        && (orders[0].iter().any(|s| !passive(s)) || !campaign.matrix.target_levels.is_empty());
    let mut cases = Vec::new();
    let guild = crate::mastery::projections::Projections::default();
    let size = targets.len() + campaign.matrix.target_levels.len();
    for candidate in std::iter::once(campaign).chain(alternatives) {
        // An affordable level upgrade need not make later rank purchases
        // worthwhile. Compare both policies on exactly the same pilot seeds.
        let compare_rank_setup = !targets.is_empty()
            && candidate.setup_budget.active()
            && (candidate.matrix.target_levels.is_empty() || size <= 4);
        for order in &orders {
            for parallel in [false, true].into_iter().take(if overlap { 2 } else { 1 }) {
                for skip_rank_setup in
                    [false, true]
                        .into_iter()
                        .take(if compare_rank_setup { 2 } else { 1 })
                {
                    cases.push((
                        candidate,
                        Policy {
                            order: order.clone(),
                            overlap: parallel,
                            deep,
                            skip_rank_setup,
                            ingredient_policy: Default::default(),
                            pilot_cap: None,
                            guild: guild.clone(),
                        },
                    ));
                }
            }
        }
    }
    if cases.len() == 1 {
        return Ok(cases.remove(0));
    }
    // Quick setup comparisons use one common seed for each policy,
    // independent of the final replay. Keep the paired switch test for
    // ordering choices and all deep searches.
    let pilots = if !deep
        && targets.len() == 1
        && campaign.matrix.target_levels.is_empty()
        && cases.len() == 2
    {
        1
    } else if size <= 2 && targets.len() >= 2 {
        5
    } else if size <= 4 {
        3
    } else {
        1
    };
    // A recipe relationship in the catalog need not appear on the funded
    // route. Only challenge a checkpoint actually reached by a setup pilot.
    use crate::planner::mastery::IngredientPolicy;
    let checkpoint = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if size == 1
        && cases.len() == 2
        && campaign.matrix.target_levels.is_empty()
        && cases[1].1.skip_rank_setup
    {
        cases[0].1.ingredient_policy = IngredientPolicy::Observe(checkpoint.clone());
    }
    let total = cases.len() * pilots;
    progress(0, total);
    let done = std::sync::atomic::AtomicUsize::new(0);
    let measure = |(plan, policy): &(&CampaignState, Policy),
                   total: usize|
     -> Result<Score, SimError> {
        // Rank-only alternatives can each involve a long, mostly serial
        // paid path. Share the bounded Rayon pool across seeds as well as
        // alternatives and reduce the small score records in seed order.
        let trials = (1..=pilots)
            .into_par_iter()
            .map(|i| {
                let seed = VALIDATE_SEED.wrapping_sub(997 * i as u64);
                let outcome = run_campaign_trial(
                    runner, profile, plan, excluded, targets, policy, seed, false, token,
                );
                progress(
                    done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1,
                    total,
                );
                let t = match outcome {
                    Ok(t) => t,
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => return Ok(None),
                };
                let goals = targets
                    .iter()
                    .filter(|(sid, rid)| {
                        t.final_mastery_ranks
                            .get(*sid)
                            .is_some_and(|rs| rs.contains(rid))
                    })
                    .count()
                    + plan
                        .matrix
                        .target_levels
                        .iter()
                        .filter(|(sid, lvl)| t.final_levels.get(*sid).is_some_and(|v| v >= *lvl))
                        .count();
                Ok(Some((
                    goals,
                    t.completed
                        .then_some((seed, t.total_hours, t.manual_switches)),
                )))
            })
            .collect::<Result<Vec<_>, SimError>>()?;
        let mut score = Score {
            failures: trials.iter().filter(|x| x.is_none()).count(),
            ..Score::default()
        };
        for (goals, finished) in trials.into_iter().flatten() {
            score.goals += goals;
            if let Some((seed, hours, switches)) = finished {
                score.hours.insert(seed, hours);
                score.switches += switches;
            }
        }
        Ok(score)
    };
    // On a single paired combat pilot there is no statistical switch
    // tie-break. Once setup has finished, its paid time is an upper
    // bound for the plain route. Never apply this to a holdout.
    let mut scores: Vec<_> = if pilots == 1
        && cases.len() == 2
        && !deep
        && size == 1
        && targets
            .keys()
            .any(|id| catalog.skills.get(id).is_some_and(|s| s.is_combat))
    {
        let first = measure(&cases[0], total)?;
        let mut challenger = cases[1].clone();
        challenger.1.pilot_cap = first
            .hours
            .values()
            .copied()
            .next()
            .filter(|h| h.is_finite());
        vec![first, measure(&challenger, total)?]
    } else {
        cases
            .par_iter()
            .map(|case| measure(case, total))
            .collect::<Result<_, SimError>>()?
    };
    cases[0].1.ingredient_policy = IngredientPolicy::Direct;
    if checkpoint.load(std::sync::atomic::Ordering::Relaxed) {
        let mut challenger = cases[0].clone();
        challenger.1.ingredient_policy = IngredientPolicy::Reprice;
        progress(total, total + pilots);
        scores.push(measure(&challenger, total + pilots)?);
        cases.push(challenger);
    }
    let best = winner(&scores);
    Ok(cases.swap_remove(best))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::guide::game;

    #[test]
    fn switch_tolerance_does_not_compound_across_policies() {
        let score = |hours: [f64; 3], switches| Score {
            goals: 3,
            failures: 0,
            hours: hours
                .into_iter()
                .enumerate()
                .map(|(i, h)| (i as u64, h))
                .collect(),
            switches,
        };
        let scores = [
            score([100.; 3], 9),
            score([100., 104., 108.], 6),
            score([108.; 3], 3),
        ];
        assert_eq!(winner(&scores), 1);
        assert_eq!(
            winner(&[
                Score {
                    failures: 3,
                    ..Default::default()
                },
                Score::default()
            ]),
            1
        );
    }

    #[test]
    fn switch_savings_require_matched_pilots_and_a_small_uncertain_time_gap() {
        let score = |hours: [(u64, f64); 3], switches| Score {
            goals: 3,
            failures: 0,
            hours: hours.into(),
            switches,
        };
        let baseline = score([(1, 1.), (2, 1.), (3, 1.)], 6);
        assert!(score([(1, 1.06), (2, 0.99), (3, 1.01)], 3).beats(&baseline));
        assert!(!score([(1, 1.06), (2, 0.99), (4, 1.01)], 3).beats(&baseline));
        assert!(!score([(1, 1.01), (2, 1.01), (3, 1.01)], 3).beats(&baseline));
        assert!(!score([(1, 1.20), (2, 0.99), (3, 1.01)], 3).beats(&baseline));
    }

    #[test]
    fn funded_mastery_order_compares_fishing_before_cooking_with_the_same_seed() {
        let Some(catalog) = game::real_catalog() else {
            return;
        };
        // Isolate two live objectives and shorten the cooking order. Both
        // skills are already leveled. There are no LP activities or bank inputs.
        let mut catalog = catalog.clone();
        catalog.mastery_guild_tasks.retain(|id, _| {
            matches!(
                id.as_str(),
                "MelvorBase:FishingTask7" | "MelvorBase:CookingTask8"
            )
        });
        catalog
            .mastery_guild_tasks
            .get_mut("MelvorBase:CookingTask8")
            .unwrap()
            .goal
            .as_mut()
            .unwrap()["Data"]["MaxProgress"] = serde_json::json!(50);
        let fish = "MelvorBase:Fishing".to_string();
        let cook = "MelvorBase:Cooking".to_string();
        let mut profile = PlayerProfile::default();
        for sid in [&fish, &cook] {
            profile.set_skill_progress(sid, 20, crate::skills::standard_xp_for_level(20));
        }
        profile.set_skill_level("MelvorBase:Woodcutting", 2);
        let targets = BTreeMap::from([
            (fish.clone(), "MelvorBase:ApprenticeAngler".to_string()),
            (cook.clone(), "MelvorBase:ApprenticeChef".to_string()),
        ]);
        let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
        let mut campaign = CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: profile.clone(),
            matrix: Default::default(),
            overlay: Default::default(),
            lp: Default::default(),
            unlocks: vec![],
            applied_ids: Default::default(),
        };
        campaign.matrix.use_bank_stock = true;
        let token = SimJobToken::new();
        let (_, selected) = choose(
            &runner,
            &profile,
            &campaign,
            &[],
            &BTreeSet::new(),
            &targets,
            &token,
            false,
            |_, _| {},
        )
        .unwrap();
        let trial = |policy: &Policy| {
            run_campaign_trial(
                &runner,
                &profile,
                &campaign,
                &BTreeSet::new(),
                &targets,
                policy,
                VALIDATE_SEED,
                false,
                &token,
            )
            .unwrap()
        };
        let old = trial(&Policy {
            order: vec![cook.clone(), fish.clone()],
            overlap: false,
            ..Default::default()
        });
        let best = trial(&selected);
        assert!(best.completed, "{:?}", best.warnings);
        assert_eq!(selected.order, vec![fish, cook]);
        // Incidental Fishing progress also counts for Cooking-first. Either
        // order can win an individual draw, but the combined job saves a switch.
        assert!(old.completed);
        assert!(best.manual_switches < old.manual_switches);
        assert!(best.total_hours <= old.total_hours * 1.05);
    }
}
