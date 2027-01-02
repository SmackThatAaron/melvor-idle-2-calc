//! Rates for finite item goals. A final payout can overshoot the goal.
//! Keep the long-run rate for incidental progress and price the stopping
//! action separately for the activity actually chosen.
#[derive(Debug, Clone, Copy)]
struct Drop {
    /// None means one opportunity per whole action. Trees, rocks and
    /// multi-stage heists can instead roll once per hit or successful stage.
    trials_per_hour: Option<f64>,
    events_per_hour: f64,
    quantity: f64,
    double: f64,
}

impl Drop {
    fn rate(self) -> f64 {
        self.events_per_hour * self.quantity * (1. + self.double)
    }

    fn completion_rate(self, goal: f64) -> f64 {
        // Conditional on a successful roll, E[n] = 1 + (1-d)E[n-1] + d E[n-2],
        // with E[n <= 0] = 0. A miss costs time but advances no units.
        let n = (goal / self.quantity).ceil();
        let d = self.double;
        let hits = if d == 0. || n == 1. {
            n
        } else if d == 1. {
            (n / 2.).ceil()
        } else {
            let sign = if n % 2. == 0. { 1. } else { -1. };
            n / (1. + d) + d * (1. - sign * d.powf(n)) / (1. + d).powi(2)
        };
        goal * self.events_per_hour / hits
    }
}

#[derive(Debug, Clone)]
enum Products {
    Single(Drop),
    Multiple {
        actions_per_hour: f64,
        unit: f64,
        probabilities: Vec<f64>,
    },
}

#[derive(Debug, Clone)]
struct ItemRoll {
    id: String,
    trials_per_hour: f64,
    events: f64,
    probabilities: Vec<f64>,
}

impl ItemRoll {
    fn rate(&self) -> f64 {
        self.events
            * self
                .probabilities
                .iter()
                .enumerate()
                .map(|(n, p)| n as f64 * p)
                .sum::<f64>()
    }

    fn completion_rate(&self, goal: f64) -> f64 {
        let n = goal.ceil() as usize;
        let probabilities = &self.probabilities;
        let positive = probabilities[1..].iter().sum::<f64>();
        if n == 1 || positive <= 0.0 {
            return goal * self.events * positive;
        }
        // Any payout `>= n` finishes the goal in a single draw (absorbing bin).
        // Only strict sub-goal payouts `1..n` participate in DP transitions.
        let sub_end = n.min(probabilities.len());
        let nonzero: Vec<(usize, f64)> = probabilities[1..sub_end]
            .iter()
            .enumerate()
            .filter(|&(_, &p)| p > 0.0)
            .map(|(i, &p)| (i + 1, p))
            .collect();
        if nonzero.is_empty() {
            // Every positive payout reaches `goal` in one successful draw.
            return goal * self.events * positive;
        }
        // Use the O(k^3 log n) matrix solver for large goals with narrow payout
        // distributions instead of allocating and scanning giant DP tables.
        let work = n.saturating_mul(nonzero.len());
        if work > 32_768 && probabilities.len() <= 32 {
            return goal * self.events / expected_actions(n as u64, probabilities);
        }
        if work > 2_000_000 {
            return self.rate();
        }
        let mut draws = vec![0.; n + 1];
        let inv_pos = 1.0 / positive;
        for need in 1..=n {
            let mut more = 0.0;
            for &(quantity, p) in &nonzero {
                if quantity >= need {
                    break;
                }
                more += p * draws[need - quantity];
            }
            draws[need] = (1.0 + more) * inv_pos;
        }
        goal * self.events / draws[n]
    }
}

#[derive(Debug, Clone, Default)]
pub(super) struct Payouts {
    rolls: Vec<ItemRoll>,
    items: Vec<(String, Drop)>,
    products: Option<Products>,
    pub(super) cooked_per_hour: Option<f64>,
    pub(super) catches_per_hour: f64,
    pub(super) sacrificed_per_hour: Vec<(String, f64)>,
    pub(super) overgrowth: Option<Box<super::overgrowth::Projection>>,
    pub(super) finite_consumables: Option<Box<super::finite_consumables::Projection>>,
}

impl Payouts {
    pub(super) fn scale_rates(&mut self, scale: f64) {
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        for (_, drop) in &mut self.items {
            drop.events_per_hour *= scale;
            if let Some(t) = drop.trials_per_hour.as_mut() {
                *t *= scale;
            }
        }
        for roll in &mut self.rolls {
            roll.trials_per_hour *= scale;
            roll.events *= scale;
        }
        if let Some(c) = self.cooked_per_hour.as_mut() {
            *c *= scale;
        }
        self.catches_per_hour *= scale;
        for (_, v) in &mut self.sacrificed_per_hour {
            *v *= scale;
        }
        if let Some(og) = self.overgrowth.as_deref_mut() {
            for v in og.extra.values_mut() {
                *v *= scale;
            }
            if let Some(cp) = og.charged_payouts.as_deref_mut() {
                cp.scale_rates(scale);
            }
        }
    }

    pub(super) fn add(&mut self, id: &str, events_per_hour: f64, quantity: f64, double: f64) {
        self.add_at_rate(id, None, events_per_hour, quantity, double);
    }

    pub(super) fn add_at_rate(
        &mut self,
        id: &str,
        trials_per_hour: Option<f64>,
        events_per_hour: f64,
        quantity: f64,
        double: f64,
    ) {
        if events_per_hour > 0. && quantity > 0. {
            self.items.push((
                id.into(),
                Drop {
                    trials_per_hour,
                    events_per_hour,
                    quantity,
                    double,
                },
            ));
        }
    }

    /// First roll an inclusive quantity, then apply the activity's floor
    /// and up to two independent doublers (ordinary loot and burial items).
    pub(super) fn add_roll(
        &mut self,
        id: &str,
        trials_per_hour: f64,
        events: f64,
        [lo, hi]: [i64; 2],
        [a, b]: [f64; 2],
        quantity: impl Fn(i64) -> usize,
    ) {
        let hi = hi.max(lo);
        if events <= 0. || hi.saturating_sub(lo) > 1024 {
            return;
        }
        if lo == hi && b == 0. {
            self.add_at_rate(id, Some(trials_per_hour), events, quantity(lo) as f64, a);
            return;
        }
        let scale = 1. / (hi - lo + 1) as f64;
        let mut probabilities = vec![0.];
        for q in lo..=hi {
            let base = quantity(q);
            for (multiplier, chance) in [
                (1, (1. - a) * (1. - b)),
                (2, a * (1. - b) + b * (1. - a)),
                (4, a * b),
            ] {
                if chance <= 0. {
                    continue;
                }
                let amount = base.saturating_mul(multiplier);
                if amount > 4096 {
                    return;
                }
                if probabilities.len() <= amount {
                    probabilities.resize(amount + 1, 0.);
                }
                probabilities[amount] += chance * scale;
            }
        }
        if probabilities.len() > 1 {
            self.rolls.push(ItemRoll {
                id: id.into(),
                trials_per_hour,
                events,
                probabilities,
            });
        }
    }

    // For one qualifying drop, expected remaining work is the chance
    // of still needing the first hit. Multiplicity and doubling do not help.
    pub(super) fn miss_probability(
        &self,
        id: &str,
        steady: f64,
        per_hour: f64,
        actions: f64,
    ) -> Option<f64> {
        let (trials, hits, rate) =
            if let Some((_, drop)) = self.items.iter().find(|(item, _)| item == id) {
                (
                    drop.trials_per_hour.unwrap_or(per_hour),
                    drop.events_per_hour,
                    drop.rate(),
                )
            } else {
                let roll = self.rolls.iter().find(|r| r.id == id)?;
                // A quantity range can include zero even on a winning table roll.
                (
                    roll.trials_per_hour,
                    roll.events * (1. - roll.probabilities[0]),
                    roll.rate(),
                )
            };
        if per_hour <= 0. || actions <= 0. || trials <= 0. || (rate - steady).abs() > 1e-10 * steady
        {
            return None;
        }
        let opportunities = actions * trials / per_hour;
        Some((1. - hits / trials).clamp(0., 1.).powf(opportunities))
    }

    /// Computes miss probability when the item's effective hourly drop rate shifted from
    /// `base_steady` to `effective_steady` (e.g. due to finite bonuses or overgrowth in a
    /// synthetic projection without per-segment `Payouts`). Preserves the exact Bernoulli
    /// trial structure instead of falling back to linear additive completion.
    pub(super) fn miss_probability_scaled(
        &self,
        id: &str,
        base_steady: f64,
        effective_steady: f64,
        per_hour: f64,
        actions: f64,
    ) -> Option<f64> {
        let (trials, hits, rate) =
            if let Some((_, drop)) = self.items.iter().find(|(item, _)| item == id) {
                (
                    drop.trials_per_hour.unwrap_or(per_hour),
                    drop.events_per_hour,
                    drop.rate(),
                )
            } else {
                let roll = self.rolls.iter().find(|r| r.id == id)?;
                (
                    roll.trials_per_hour,
                    roll.events * (1. - roll.probabilities[0]),
                    roll.rate(),
                )
            };
        if per_hour <= 0.
            || actions <= 0.
            || trials <= 0.
            || base_steady <= 0.
            || effective_steady < 0.
            || (rate - base_steady).abs() > 1e-10 * base_steady
        {
            return None;
        }
        if effective_steady == 0. {
            return Some(1.0);
        }
        let scale = effective_steady / base_steady;
        let opportunities = actions * trials / per_hour;
        Some(
            (1. - (hits * scale) / trials)
                .clamp(0., 1.)
                .powf(opportunities),
        )
    }

    pub(super) fn item_rate(&self, id: &str, goal: f64, steady: f64) -> f64 {
        // Multiple sources for one item can be correlated (e.g. hit and
        // completion rewards). Only use a single roll when it explains all units.
        if goal > 0.
            && let Some((_, drop)) = self.items.iter().find(|(item, _)| item == id)
            && (drop.rate() - steady).abs() <= 1e-10 * steady
        {
            // A fraction of one unit represents the probability we still
            // need a first hit. Charge that fraction of a whole-hit stop.
            return drop.completion_rate(goal.max(1.));
        }
        if goal > 0.
            && steady > 0.
            && let Some(roll) = self.rolls.iter().find(|r| r.id == id)
            && (roll.rate() - steady).abs() <= 1e-10 * steady
        {
            return roll.completion_rate(goal.max(1.));
        }
        steady
    }

    // Artisan rolls each product independently. Cooking and Herblore stop
    // on their first matching product. Count multiple simultaneous products
    // in the same action and preserve the probability of getting none.
    pub(super) fn finish_products(&mut self, actions: f64, independent: bool) {
        if let [(_, drop)] = self.items.as_slice() {
            self.products = Some(Products::Single(*drop));
            return;
        }
        let Some((_, first)) = self.items.first() else {
            return;
        };
        let unit = self
            .items
            .iter()
            .fold(first.quantity as usize, |mut a, (_, drop)| {
                let mut b = drop.quantity as usize;
                while b != 0 {
                    (a, b) = (b, a % b);
                }
                a
            });
        if unit == 0 || actions <= 0. {
            return;
        }
        let mut probabilities = vec![1.];
        for (_, drop) in &self.items {
            let count = drop.quantity as usize / unit;
            let chance = (drop.events_per_hour / actions).clamp(0., 1.);
            let width = if drop.double > 0. {
                count.saturating_mul(2)
            } else {
                count
            };
            // Live rune packs need at most eight states. Avoid unbounded
            // expansion on modded recipes with wildly different batch sizes.
            let old = probabilities.len();
            let size = if independent {
                old.saturating_add(width)
            } else {
                old.max(width.saturating_add(1))
            };
            if size > 17 {
                return;
            }
            probabilities.resize(size, 0.);
            if independent {
                for i in (0..old).rev() {
                    let hit = probabilities[i] * chance;
                    probabilities[i] -= hit;
                    probabilities[i + count] += hit * (1. - drop.double);
                    if drop.double > 0. {
                        probabilities[i + count * 2] += hit * drop.double;
                    }
                }
            } else {
                let eff = chance.min(probabilities[0].max(0.0));
                probabilities[0] -= eff;
                probabilities[count] += eff * (1. - drop.double);
                if drop.double > 0. {
                    probabilities[count * 2] += eff * drop.double;
                }
            }
        }
        self.products = Some(Products::Multiple {
            actions_per_hour: actions,
            unit: unit as f64,
            probabilities,
        });
    }

    pub(super) fn output_rate(&self, goal: f64, steady: f64) -> f64 {
        match &self.products {
            Some(Products::Single(drop)) if goal > 0. => drop.completion_rate(goal),
            Some(Products::Single(drop)) => drop.rate(),
            Some(Products::Multiple {
                actions_per_hour,
                unit,
                probabilities,
            }) if goal > 0. => {
                let n = (goal / unit).ceil() as u64;
                goal * actions_per_hour / expected_actions(n, probabilities)
            }
            Some(Products::Multiple {
                actions_per_hour,
                unit,
                probabilities,
            }) => {
                actions_per_hour
                    * unit
                    * probabilities
                        .iter()
                        .enumerate()
                        .map(|(i, p)| i as f64 * p)
                        .sum::<f64>()
            }
            None => steady,
        }
    }
}

// Advance [E(n), E(n-1), ..., 1] by a power of the one-craft recurrence.
// Remove misses by conditioning on positive output. The constant term is
// the expected number of crafts until one positive payout. Logarithmic in
// the goal, even for the 4.5 million rune task.
fn expected_actions(mut n: u64, probabilities: &[f64]) -> f64 {
    let size = probabilities.len();
    let positive = probabilities[1..].iter().sum::<f64>();
    if positive <= 0. {
        return f64::INFINITY;
    }
    let mut matrix = vec![0.; size * size];
    for (i, p) in probabilities[1..].iter().enumerate() {
        matrix[i] = p / positive;
    }
    matrix[size - 1] = 1. / positive;
    for i in 1..size - 1 {
        matrix[i * size + i - 1] = 1.;
    }
    matrix[size * size - 1] = 1.;
    let mut state = vec![0.; size];
    state[size - 1] = 1.;
    while n > 0 {
        if n % 2 == 1 {
            state = matrix
                .chunks_exact(size)
                .map(|row| row.iter().zip(&state).map(|(a, b)| a * b).sum())
                .collect();
        }
        n >>= 1;
        if n == 0 {
            break;
        }
        let mut square = vec![0.; matrix.len()];
        for (i, row) in matrix.chunks_exact(size).enumerate() {
            for (&a, right) in row.iter().zip(matrix.chunks_exact(size)) {
                if a == 0. {
                    continue;
                }
                for (j, &b) in right.iter().enumerate() {
                    square[i * size + j] += a * b;
                }
            }
        }
        matrix = square;
    }
    state[0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_drop_residual_charges_only_on_missed_trials() {
        let mut payouts = Payouts::default();
        payouts.add("clam", 5., 1., 1.);
        let residual = payouts.miss_probability("clam", 10., 1000., 200.).unwrap();
        assert!((residual - 0.995_f64.powi(200)).abs() < 1e-12);
        assert_eq!(payouts.item_rate("clam", residual, 10.), 5.);
        assert_eq!(payouts.miss_probability("clam", 12., 1000., 200.), None);
    }

    #[test]
    fn first_drop_uses_hit_and_stage_opportunities_even_for_variable_packs() {
        let mut payouts = Payouts::default();
        payouts.add_at_rate("gem", Some(1000.), 100., 1., 0.);
        payouts.add_roll("pack", 1000., 100., [1, 3], [1., 0.], |q| q as usize);
        payouts.add_roll("empty", 1000., 200., [0, 1], [0., 0.], |q| q as usize);
        for (id, rate) in [("gem", 100.), ("pack", 400.), ("empty", 100.)] {
            let miss = payouts.miss_probability(id, rate, 100., 1.).unwrap();
            assert!((miss - 0.9_f64.powi(10)).abs() < 1e-12, "{id}: {miss}");
        }
    }

    #[test]
    fn doubled_rewards_count_whole_successes_and_misses() {
        for d in [0., 0.01, 0.5, 0.9999, 1.] {
            let drop = Drop {
                trials_per_hour: None,
                events_per_hour: 30.,
                quantity: 3.,
                double: d,
            };
            let mut expected = vec![0.];
            for n in 1usize..=100 {
                let actions = 1. + (1. - d) * expected[n - 1] + d * expected[n.saturating_sub(2)];
                expected.push(actions);
                for target in [n * 3 - 2, n * 3] {
                    let t = target as f64;
                    assert!((t / drop.completion_rate(t) * 30. - actions).abs() < 1e-10);
                }
            }
        }
    }

    #[test]
    fn independent_and_exclusive_payouts_have_different_stopping_times() {
        let mut rolls = Payouts::default();
        rolls.add("a", 30., 2., 0.);
        rolls.add("b", 30., 2., 0.);
        rolls.finish_products(60., true);
        assert_eq!(rolls.output_rate(0., 0.), 120.);
        assert_eq!(rolls.output_rate(1., 0.), 45.);
        assert_eq!(rolls.item_rate("a", 1., 60.), 30.);
        assert_eq!(rolls.item_rate("a", 1., 75.), 75.);
        rolls.finish_products(60., false);
        assert_eq!(rolls.output_rate(1., 0.), 60.);
        assert_eq!(rolls.output_rate(3., 0.), 90.);
    }

    #[test]
    fn variable_packs_charge_for_the_first_success_and_its_overshoot() {
        let mut rolls = Payouts::default();
        // 20 completion rolls per hour, one chance in 20. A successful
        // roll awards 2-4 units, so a one-unit gap still takes an hour.
        rolls.add_roll("fragment", 1., 1., [2, 4], [0., 0.], |x| x as usize);
        assert_eq!(rolls.item_rate("fragment", 1., 3.), 1.);
        assert_eq!(rolls.item_rate("fragment", 2., 3.), 2.);
        // One more drop is required only when the first pack is two.
        assert!((rolls.item_rate("fragment", 3., 3.) - 2.25).abs() < 1e-12);
        rolls.add_roll("bone", 10., 10., [0, 1], [0.5, 0.5], |x| x as usize);
        assert_eq!(rolls.item_rate("bone", 1., 11.25), 5.);
        assert_eq!(rolls.item_rate("bone", 0., 11.25), 11.25);
    }

    #[test]
    fn rune_pack_recurrence_matches_direct_calculation() {
        let mut rolls = Payouts::default();
        for id in ["a", "b", "c", "d"] {
            rolls.add(id, 0.5, 2., 0.);
        }
        rolls.finish_products(1., true);
        let mut direct = vec![0.];
        for n in 1usize..=200 {
            let mean = (16.
                + [4., 6., 4., 1.]
                    .iter()
                    .enumerate()
                    .map(|(i, p)| p * direct[n.saturating_sub(i + 1)])
                    .sum::<f64>())
                / 15.;
            direct.push(mean);
            let goal = (n * 2 - 1) as f64;
            assert!((goal / rolls.output_rate(goal, 0.) - mean).abs() < 1e-9);
        }
        let large = 4_500_000.;
        let actions = large / rolls.output_rate(large, 0.);
        assert!((1_125_000. ..1_125_001.).contains(&actions), "{actions}");
    }

    #[test]
    fn exclusive_finish_products_clamps_summed_chances_above_one() {
        let mut rolls = Payouts::default();
        // Sum of exclusive per-action chances = 0.7 + 0.6 = 1.3 > 1.0.
        rolls.add("a", 70., 1., 0.);
        rolls.add("b", 60., 1., 0.);
        rolls.finish_products(100., false);
        let Some(Products::Multiple {
            actions_per_hour,
            probabilities,
            ..
        }) = &rolls.products
        else {
            panic!("expected Multiple products");
        };
        assert!(
            probabilities[0] >= 0.0,
            "miss probability went negative: {probabilities:?}"
        );
        let total: f64 = probabilities.iter().sum();
        assert!(
            total <= 1.0 + 1e-12,
            "probability mass exceeded 1.0: {total} ({probabilities:?})"
        );
        let actions = expected_actions(1, probabilities);
        assert!(
            actions >= 1.0 - 1e-12 && actions.is_finite(),
            "expected_actions fell below 1.0: {actions}"
        );
        assert!(
            rolls.output_rate(1., 0.) <= *actions_per_hour + 1e-9,
            "output_rate exceeded 1 unit/action"
        );
    }

    #[test]
    fn absorbing_bin_above_goal_returns_exact_single_event_rate() {
        let mut rolls = Payouts::default();
        // Uniform payout 1001..=2000 at 1 event/hr for a 600-unit goal always finishes in
        // exactly 1 full event (1.0h -> effective completion rate 600.0/hr, NOT steady-state 1500.5/hr).
        rolls.add_roll("big_pack", 1., 1., [1001, 2000], [0., 0.], |x| x as usize);
        let rate = rolls.item_rate("big_pack", 600., 1500.5);
        assert!(
            (rate - 600.0).abs() < 1e-9,
            "Expected exact 1-event rate 600.0/hr for uniform 1001..=2000 with goal 600, got {rate}"
        );
    }
}
