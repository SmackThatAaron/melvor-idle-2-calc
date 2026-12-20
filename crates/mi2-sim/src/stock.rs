//! Whole action costs and joint supply sizing shared by the planner and AFK timeline.
use std::collections::BTreeMap;

use crate::skills::SkillTrialOutcome;
use mi2_data::profile::SkillLoadout;

pub(crate) type Stock = BTreeMap<String, u64>;

pub(crate) fn add(a: &mut Stock, b: &Stock) {
    for (k, v) in b {
        *a.entry(k.clone()).or_default() += v;
    }
}

/// Preservation still requires the full input before that action. Only the
/// paid quantity is debited from a following block's starting inventory.
pub(crate) fn skill_costs(out: &SkillTrialOutcome) -> Stock {
    let mut costs = out.ingredients_consumed.clone();
    add(&mut costs, &out.currency_spent);
    include_peaks(&mut costs, &out.preserved_cost_peaks);
    costs
}

pub(crate) fn skill_consumables(out: &SkillTrialOutcome, setup: &SkillLoadout) -> Stock {
    let mut charges = out.consumables_consumed.clone();
    if out.food_consumed > 0
        && let Some(food) = &setup.food
    {
        charges
            .entry(food.item_id.clone())
            .or_insert(out.food_consumed);
    }
    if out.food_required > 0
        && let Some(food) = &setup.food
    {
        let need = charges.entry(food.item_id.clone()).or_default();
        *need = (*need).max(out.food_required);
    }
    include_peaks(&mut charges, &out.preserved_consumable_peaks);
    charges
}

fn include_peaks(stock: &mut Stock, peaks: &Stock) {
    for (id, &peak) in peaks {
        let n = stock.entry(id.clone()).or_default();
        *n = (*n).max(peak);
    }
}

pub(crate) fn covers(stock: &Stock, need: &Stock) -> bool {
    need.iter()
        .all(|(k, v)| stock.get(k).copied().unwrap_or(0) >= *v)
}
pub(crate) fn proposal(rows: &[Stock], goal: usize) -> (Stock, Stock) {
    let mut mean = Stock::new();
    for r in rows {
        add(&mut mean, r);
    }
    for v in mean.values_mut() {
        *v = v.div_ceil(rows.len().max(1) as u64);
    }
    let mut stock = mean.clone();
    // Expand toward a real missed sample, minimizing added normalized demand
    // per extra block covered. Joint tails stay paired.
    loop {
        let misses: Vec<_> = rows.iter().filter(|v| !covers(&stock, v)).collect();
        if rows.len() - misses.len() >= goal {
            break;
        }
        let Some((next, _)) = misses
            .iter()
            .map(|row| {
                let mut next = stock.clone();
                let mut cost = 0.;
                for (id, &n) in row.iter() {
                    let value = next.entry(id.clone()).or_default();
                    cost += n.saturating_sub(*value) as f64 / mean[id].max(1) as f64;
                    *value = (*value).max(n);
                }
                let extra = misses.iter().filter(|r| covers(&next, r)).count();
                (next, cost / extra.max(1) as f64)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
        else {
            break;
        };
        stock = next;
    }
    (mean, stock)
}

#[test]
fn skill_food_required_includes_paid_items_once() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};

    let setup = SkillLoadout {
        food: Some(ConsumableSlotConfig::new("food", DepletionMode::Deplete)),
        ..Default::default()
    };
    for paid in [0, 5, 9] {
        let out = SkillTrialOutcome {
            food_consumed: paid,
            food_required: 9,
            consumables_consumed: Stock::from([("food".into(), paid)]),
            ..Default::default()
        };
        assert_eq!(skill_consumables(&out, &setup)["food"], 9);
    }
}
