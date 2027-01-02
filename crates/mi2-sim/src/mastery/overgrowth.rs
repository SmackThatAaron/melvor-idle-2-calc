//! Finite Bush Overgrowth for the rate preview. Funded routes replay actual
//! hit rolls and cut counts with the skill simulator instead.
use super::*;

#[derive(Debug, Clone, Default)]
pub(super) struct Projection {
    gained_per_hour: Vec<(String, String, f64)>,
    charged_hours: f64,
    pub(super) extra: BTreeMap<String, f64>,
    pub(super) charged_payouts: Option<Box<payout::Payouts>>,
}

impl Projection {
    pub(super) fn from_probe(
        profile: &PlayerProfile,
        target: &SkillActionTarget,
        outcome: &SkillTrialOutcome,
        hours: f64,
    ) -> Option<Box<Self>> {
        let final_stacks = outcome.final_overgrowth.as_ref()?;
        let before = &profile.woodcutting_overgrowth;
        let recipe = target.target_id();
        let covered = before
            .get(recipe)
            .and_then(|m| m.values().max())
            .copied()
            .unwrap_or(0);
        let mut gained_per_hour = vec![];
        for (receiver, effects) in final_stacks {
            for (effect, left) in effects {
                let prior = before
                    .get(receiver)
                    .and_then(|m| m.get(effect))
                    .copied()
                    .unwrap_or(0);
                if *left > prior {
                    gained_per_hour.push((
                        receiver.clone(),
                        effect.clone(),
                        f64::from(left - prior) / hours,
                    ));
                }
            }
        }
        if covered == 0 && gained_per_hour.is_empty() {
            return None;
        }
        Some(Box::new(Self {
            gained_per_hour,
            charged_hours: f64::from(covered) * hours / outcome.actions_completed.max(1) as f64,
            ..Self::default()
        }))
    }
}

pub(super) fn advance(
    profile: &mut PlayerProfile,
    activity: &ActivityRate,
    hours: f64,
    actions: f64,
) -> bool {
    let Some(projection) = &activity.payouts.overgrowth else {
        return false;
    };
    let stacks = &mut profile.woodcutting_overgrowth;
    let mut changed = false;
    if let Some(effects) = stacks.get_mut(&activity.target_id) {
        let cuts = (actions - 1e-8).ceil() as u32;
        effects.retain(|_, n| {
            *n = n.saturating_sub(cuts);
            *n > 0
        });
        if effects.is_empty() {
            stacks.remove(&activity.target_id);
        }
        changed |= cuts > 0;
    }
    for (recipe, effect, rate) in &projection.gained_per_hour {
        let added = (rate * hours).round() as u32;
        if added > 0 {
            let n = stacks
                .entry(recipe.clone())
                .or_default()
                .entry(effect.clone())
                .or_default();
            *n = n.saturating_add(added);
            changed = true;
        }
    }
    changed
}

// A direct stop supplies the remaining quantity. Incidental progress instead
// supplies a known duration. Both may span the end of the charged prefix.
pub(super) fn rate(
    catalog: &GameCatalog,
    activity: &ActivityRate,
    goal: &serde_json::Value,
    base: f64,
    remaining: f64,
    duration: f64,
) -> f64 {
    let Some(p) = &activity.payouts.overgrowth else {
        return base;
    };
    if p.charged_hours <= 0. {
        return base;
    }
    let item = goal_str(goal, "Item");
    let extra = match goal_type(goal) {
        "MelvorBase:ItemStatistic" => item.and_then(|id| p.extra.get(id)).copied().unwrap_or(0.),
        "MelvorBase:ActionGainItemValue" => {
            let currency = goal_str(goal, "Currency");
            p.extra
                .iter()
                .filter(|(id, _)| item.is_none_or(|i| i == *id))
                .filter_map(|(id, rate)| catalog.items.get(id).map(|item| (&item.sells_for, rate)))
                .filter(|(price, _)| currency.is_none_or(|c| c == price.currency_id))
                .map(|(price, rate)| price.quantity.max(0) as f64 * rate)
                .sum()
        }
        _ => return base,
    };
    if extra <= 0. {
        return base;
    }
    if duration > 0. {
        return base + extra * p.charged_hours.min(duration) / duration;
    }
    if remaining <= 0. {
        return base;
    }
    let charged = base + extra;
    let left = remaining - p.charged_hours * charged;
    if left <= 0. {
        charged
    } else if base > 0. {
        remaining / (p.charged_hours + left / base)
    } else {
        0.
    }
}

/// Integrates the 1-drop miss probability across the overgrowth-charged prefix and
/// uncharged tail of a single activity window.
pub(super) fn miss_probability_for_payouts(
    base_payouts: &payout::Payouts,
    per_hour: f64,
    id: &str,
    base_rate: f64,
    active_hours: f64,
    actions: f64,
) -> Option<f64> {
    let Some(p) = base_payouts.overgrowth.as_deref() else {
        return base_payouts.miss_probability(id, base_rate, per_hour, actions);
    };
    let extra = p.extra.get(id).copied().unwrap_or(0.0);
    if p.charged_hours <= 0.0 || extra <= 0.0 || active_hours <= 0.0 || actions <= 0.0 {
        return base_payouts.miss_probability(id, base_rate, per_hour, actions);
    }
    let charged_h = p.charged_hours.min(active_hours);
    let charged_actions = actions * (charged_h / active_hours);
    let rest_actions = actions - charged_actions;
    let charged_rate = base_rate + extra;
    let miss_charged = if charged_actions > 0.0 {
        if let Some(cp) = p.charged_payouts.as_deref()
            && let Some(m) = cp.miss_probability(id, charged_rate, per_hour, charged_actions)
        {
            m
        } else if base_rate > 0.0 {
            base_payouts.miss_probability_scaled(
                id,
                base_rate,
                charged_rate,
                per_hour,
                charged_actions,
            )?
        } else {
            (-extra * charged_h).exp().clamp(0.0, 1.0)
        }
    } else {
        1.0
    };
    let miss_rest = if rest_actions > 0.0 && base_rate > 0.0 {
        base_payouts.miss_probability(id, base_rate, per_hour, rest_actions)?
    } else {
        1.0
    };
    Some((miss_charged * miss_rest).clamp(0.0, 1.0))
}
