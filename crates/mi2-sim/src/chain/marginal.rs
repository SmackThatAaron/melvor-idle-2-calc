//! Reprice ingredient time at the hourly rate earned by the finished order.
//! The reference price is a selection input, never a source of GP or XP.
use super::*;

// Large multi-skill orders can require ten passes just to stop selecting
// ever longer routes for incidental loot. Most orders settle in one or two.
const MAX_PASSES: usize = 16;

#[derive(Default)]
struct Prices {
    tried: [f64; MAX_PASSES],
    count: usize,
    best: Option<(f64, f64)>,
}

impl Prices {
    // Passive overlap, discrete lots and shared inventory mean a higher
    // reference price need not give a better order. Keep the price that
    // selected the best feasible order, including when two routes alternate.
    fn record(&mut self, price: f64, score: f64, next: f64) -> bool {
        self.tried[self.count] = price;
        self.count += 1;
        if self.best.is_none_or(|(value, _)| score >= value) {
            self.best = Some((score, price));
        }
        self.count < MAX_PASSES
            && next.is_finite()
            && !self.tried[..self.count]
                .iter()
                .any(|x| (next - x).abs() <= 1e-3)
    }
}

impl DagOptimizer<'_> {
    pub(super) fn root_sale_value(&self, item: &str) -> f64 {
        if is_gp_currency(item) {
            return 1.;
        }
        if should_keep_root_item(self.req, item)
            || matches!(
                self.req.target,
                ChainTarget::Combat(_)
                    | ChainTarget::SkillAction(SkillActionTarget::Artisan {
                        alternative_reward_mode_id: Some(_),
                        ..
                    })
            )
        {
            return 0.;
        }
        item_drop_value_gp(self.catalog, item).0
    }

    fn set_price(&mut self, price: f64) {
        if self.time_price != price {
            self.time_price = price;
            self.clear_memo();
        }
    }

    pub(super) fn price_time(&mut self) -> Option<RootSourceResolution> {
        let req = self.req;
        if matches!(req.mode, CalcMode::MaxFromStock) {
            return None;
        }
        let mut prices = Prices::default();
        let mut last_root = None;
        while let Ok(mut resolved) = infer_root_source_and_item(self.catalog, req, self) {
            if self
                .probes
                .as_ref()
                .and_then(probes::Scope::token)
                .is_some_and(|t| t.is_cancelled())
            {
                break;
            }
            let item = &resolved.item;
            let unit = if let Some(estimate) = resolved.estimate.take() {
                estimate
            } else {
                let cfg = find_override(req, item, item);
                let (demand, uses_bank) =
                    root_node_finite_demand(req, item, resolved.currency, cfg);
                self.quantity_sensitive |= uses_bank;
                let (unit, _, _, _, sensitive) = self.evaluate_candidate_unit(
                    item,
                    &resolved.selection.0,
                    Some(item),
                    &mut vec![item.clone()],
                    &mut Vec::new(),
                    0,
                    true,
                    demand,
                    None,
                );
                self.quantity_sensitive |= sensitive;
                unit
            };
            if req.objective == ObjectiveMetric::FastestTime {
                if self.optimistic_hunts && (unit.unpriced_hunt || !unit.feasible()) {
                    self.optimistic_hunts = false;
                    self.clear_memo();
                    return None;
                }
                return Some(resolved);
            }
            let hours = denominator_hours(unit.active_hours, unit.passive_hours, req.denominator);
            let income = match req.objective {
                ObjectiveMetric::TotalXpPerHr => unit.total_xp,
                ObjectiveMetric::EffectiveTargetXpPerHr => unit.target_xp,
                ObjectiveMetric::BestAfkSchedule => {
                    unit.net_gp + self.root_sale_value(item) + 0.1 * unit.total_xp
                }
                _ => unit.net_gp + self.root_sale_value(item),
            };
            let score = self.score_unit(item, &unit, true);
            let next = if hours > 1e-6 {
                (income / hours).max(0.)
            } else {
                self.time_price
            };
            last_root = Some((self.time_price, resolved));
            if !prices.record(self.time_price, score, next) {
                break;
            }
            self.set_price(next);
        }
        if let Some((_, price)) = prices.best {
            self.set_price(price);
        }
        last_root
            .filter(|(p, _)| *p == self.time_price)
            .map(|(_, r)| r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cycle_keeps_the_price_that_selected_the_best_order() {
        let mut prices = Prices::default();
        assert!(prices.record(0., 80., 80.));
        assert!(prices.record(80., 130., 130.));
        assert!(!prices.record(130., 80., 80.));
        assert_eq!(prices.best, Some((130., 80.)));
    }
}
