//! A production-history gate is part of the brewing order. Price the
//! remaining bottles of the earlier recipe and the chosen task together.
//! Only the measuring profile gets provisional history. Both paid batches
//! have their own real stopping condition and share one inventory.
use super::*;
use std::sync::Arc;

pub(crate) const STAT: &str = "MelvorBase:HerbloreItemGained";

#[derive(Default)]
pub(in crate::mastery) struct Stage {
    pub(in crate::mastery) rates: Vec<ActivityRate>,
    gates: BTreeMap<String, (String, u64)>,
}

impl Stage {
    pub(in crate::mastery) fn new(
        c: &GameCatalog,
        p: &PlayerProfile,
        measure: impl FnOnce(&PlayerProfile) -> Result<Arc<Vec<ActivityRate>>, SimError>,
    ) -> Result<Self, SimError> {
        let mut preview = p.clone();
        let mut gates = BTreeMap::new();
        for recipe in c.herblore_recipes.values() {
            let requirements = c.effective_herblore_recipe_requirements(recipe);
            let mut missing = requirements.iter().enumerate().filter(|(_, r)| {
                !evaluate_requirements(std::slice::from_ref(*r), p, c).is_unlocked()
            });
            let Some((i, req)) = missing.next() else {
                continue;
            };
            let RequirementKind::ItemStatistic {
                statistic_id,
                item_id,
                value,
            } = &req.kind
            else {
                continue;
            };
            if statistic_id != STAT
                || req.is_or
                || requirements.get(i + 1).is_some_and(|r| r.is_or)
                || missing.next().is_some()
                || !value.is_finite()
                || *value <= 0.
            {
                continue;
            }
            let total = value.ceil() as u64;
            let progress = preview.item_statistic(STAT, item_id);
            preview.set_item_statistic(STAT, item_id, progress.max(total as f64));
            gates.insert(recipe.id.clone(), (item_id.clone(), total));
        }
        if gates.is_empty() {
            return Ok(Self::default());
        }
        let rates = measure(&preview)?
            .iter()
            .filter(|a| gates.contains_key(&a.target_id))
            .cloned()
            .collect();
        Ok(Self { rates, gates })
    }

    pub(in crate::mastery) fn quote(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        task: &MasteryGuildTask,
        need: f64,
        rates: &[ActivityRate],
        prices: &mut supplies::Estimator<'_>,
    ) -> Option<Result<Quote, String>> {
        if self.rates.is_empty() {
            return None;
        }
        let goal = task.goal.as_ref()?;
        if !matches!(
            goal_type(goal),
            "MelvorBase:HerbloreBrewPotionGroup" | "MelvorBase:HerbloreBrewPotionCategory"
        ) || rates
            .iter()
            .any(|a| task_rate(catalog, task, a, need).is_some())
        {
            return None;
        }
        let target = goal_f64(goal, "MaxProgress")?.ceil() as u64;
        let mut best: Option<Quote> = None;
        let mut reason = None;
        for next in &self.rates {
            let Some(rate) = task_rate(catalog, task, next, need) else {
                continue;
            };
            let (item, total) = &self.gates[&next.target_id];
            let gap = *total as f64 - profile.item_statistic(STAT, item);
            if gap <= 0. {
                continue;
            }
            for base in rates {
                let Some(&output) = base.items_per_hr.get(item) else {
                    continue;
                };
                let r = base.payouts.item_rate(item, gap, output);
                if r <= 0. || !r.is_finite() {
                    continue;
                }
                let first = leg(
                    base,
                    gap / r,
                    StopCondition::TargetItemQty {
                        item_id: item.clone(),
                        quantity: *total,
                    },
                    format!("Brew {} to unlock {}", base.display_name, next.display_name),
                )?;
                let second = leg(
                    next,
                    need / rate,
                    StopCondition::MasteryTasks(BTreeMap::from([(task.id.clone(), target)])),
                    format!("Brew {} for the guild", next.display_name),
                )?;
                let cost = |q: &Quote| q.bill.active_hours + q.bill.hours;
                if best
                    .as_ref()
                    .is_some_and(|b| cost(b) <= first.hours + second.hours)
                {
                    continue;
                }
                let priced = prices
                    .quote(&base.inputs, first.hours)
                    .and_then(|paid| prices.quote_order(&next.inputs, second.hours, paid));
                match priced {
                    Some(mut bill) => {
                        bill.actions = first.laps.saturating_add(second.laps) as f64;
                        bill.active_hours = first.hours + second.hours;
                        let xp_rate = (first.hours * base.xp_per_hr
                            + second.hours * next.xp_per_hr)
                            / bill.active_hours;
                        let label = format!("{} → {}", first.label, second.label);
                        bill.training = Some(Arc::new(Work {
                            legs: vec![first, second],
                            ..Work::default()
                        }));
                        let q = Quote {
                            label,
                            bill,
                            xp_rate,
                        };
                        if best.as_ref().is_none_or(|b| cost(&q) < cost(b)) {
                            best = Some(q);
                        }
                    }
                    None => {
                        // Keep the missing ingredient visible to access planning.
                        let first = prices.shortfall(&[(base, r)], gap);
                        let second = prices.shortfall(&[(next, rate)], need);
                        reason = Some(if second.is_empty() { first } else { second });
                    }
                }
            }
        }
        best.map(Ok).or_else(|| reason.map(Err))
    }
}

fn leg(a: &ActivityRate, hours: f64, stop: StopCondition, label: String) -> Option<Leg> {
    let ChainTarget::SkillAction(target @ SkillActionTarget::Herblore { .. }) = &a.target else {
        return None;
    };
    Some(Leg {
        target: target.clone(),
        stop,
        setup: a.action_setup.clone(),
        label,
        hours,
        laps: (a.actions_per_hr * hours - 1e-9).ceil() as u64,
        journal_xp: 0.,
        knowledge: 0.,
        gains: Default::default(),
        minor: vec![],
        major: vec![],
    })
}
