//! Pure-Rust multi-commodity two-lane flow Linear Program (`microlp`) for
//! cross-skill leveling guides.
//!
//! Solves globally and simultaneously for:
//! - Active lane hours across all skill epochs and Pareto loadout variants
//!   (e.g., Essence Pickaxe mining ores/coal -> Mining XP + Smithing ores + Runecrafting essence)
//! - Concurrent passive lane slot-hours (Farming, Ranching, Grain Mill) whose
//!   inputs (seeds, compost, feed, grain, treats) are hard-supplied by the active lane or bank
//! - Material conservation across all items & currencies, with a strict
//!   no-bank-liquidation guard (`sold[i] <= newly_produced[i]`)
//! - Exact cumulative level-epoch XP gating so higher-level recipes cannot be
//!   used to earn lower-level XP
//! - Dual shadow prices (`hours / unit`) for every item, currency, and skill XP
//!   to screen Shop, Mastery Guild, Astrology, Quest, Gear, and Ranching unlocks in ms.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use microlp::{ComparisonOp, Constraint, OptimizationDirection, Problem, Variable};

use super::matrix::{ActivityKind, ActivityMatrix, PassiveLane, PassiveSlotBucket};

const GOLD: &str = "MelvorBase:GoldPieces";
const LP_TIME_LIMIT_SECS: u64 = 15;
const EPS: f64 = 1e-7;

/// Optional overrides applied to a baseline LP solve (e.g., when evaluating
/// candidate unlock bundles or fixed prerequisite costs).
#[derive(Clone, Debug, Default)]
pub struct LpOverlay {
    /// Additional one-time item costs (e.g., shop/enclosure/craft costs) that
    /// must be paid out of bank + production.
    pub extra_item_costs: BTreeMap<String, f64>,
    /// Additional one-time currency costs (GP, Slayer Coins, etc.).
    pub extra_currency_costs: BTreeMap<String, f64>,
    /// Extra skill target levels forced by unlock prerequisites.
    pub extra_skill_targets: BTreeMap<String, u32>,
    /// Unlocked passive slot deltas (e.g. +1 Farming plot, +1 Ranching enclosure).
    pub extra_passive_slots: BTreeMap<PassiveLane, f64>,
    /// Unlocked passive slot deltas per concrete Farming category / Ranching family / Grain Mill.
    pub extra_passive_bucket_slots: BTreeMap<PassiveSlotBucket, f64>,
    /// Column indices enabled by this unlock bundle (columns with `requires_unlock_id.is_some()`
    /// are excluded unless their unlock ID is in `enabled_unlocks`).
    pub enabled_unlocks: BTreeSet<String>,
    /// Additional activity-hours tie-break penalty (used for Fewer-Switches branch).
    pub active_hour_penalty: f64,
    /// Optional fixed setup wall-clock hours added to total objective for ranking.
    pub fixed_setup_hours: f64,
}

/// Complete solution + dual shadow prices from one LP solve.
#[derive(Clone, Debug, Default)]
pub struct LpSolution {
    /// Total makespan wall-clock hours (`T_total` + `fixed_setup_hours`).
    pub total_hours: f64,
    /// Sum of active-lane hours across all chosen active activities.
    pub active_hours: f64,
    /// Slot-hours utilized in each concurrent passive lane.
    pub passive_slot_hours: BTreeMap<PassiveLane, f64>,
    /// Nonzero activity allocations: `(column_index, quantity_hours_or_execs)`.
    pub column_allocations: Vec<(usize, f64)>,
    /// Newly produced surplus items sold for GP (`item_id -> units`).
    pub surplus_sales: BTreeMap<String, f64>,
    /// Total expected XP earned per skill across all chosen columns.
    pub total_xp_by_skill: BTreeMap<String, f64>,
    /// Total newly produced items per item_id (excluding starting bank).
    pub produced_items: BTreeMap<String, f64>,
    /// Total consumed items per item_id.
    pub consumed_items: BTreeMap<String, f64>,
    /// Shadow prices (`hours saved per +1 unit of item`).
    pub item_shadow_hours: BTreeMap<String, f64>,
    /// Shadow prices (`hours saved per +1 unit of currency`).
    pub currency_shadow_hours: BTreeMap<String, f64>,
    /// Shadow prices (`hours saved per +1 XP of skill`, Epoch-0 suffix sum).
    pub skill_xp_shadow_hours: BTreeMap<String, f64>,
    /// Per-epoch suffix dual sums (`skill_epoch_xp_shadow_hours[sid][k] = sum_{e >= k} (dual_e / scale_e)`).
    pub skill_epoch_xp_shadow_hours: BTreeMap<String, Vec<f64>>,
    /// True if artificial slack had to be used (diagnostic fallback).
    pub had_deficit: bool,
    /// Human-readable deficit diagnostics when `had_deficit == true`.
    pub deficits: Vec<String>,
}

impl LpSolution {
    /// Marginal value (`hours / XP`) of XP earned in `sid` by a column at `epoch_idx`.
    /// Primary-skill columns use `[epoch_idx]`; incidental cross-skill XP uses `[0]`.
    pub fn xp_shadow_for_column(
        &self,
        sid: &str,
        col_primary_skill: Option<&str>,
        epoch_idx: usize,
    ) -> f64 {
        if let Some(epochs) = self.skill_epoch_xp_shadow_hours.get(sid)
            && !epochs.is_empty()
        {
            if col_primary_skill == Some(sid) {
                return epochs
                    .get(epoch_idx)
                    .or_else(|| epochs.last())
                    .copied()
                    .unwrap_or(0.0);
            }
            return epochs[0];
        }
        self.skill_xp_shadow_hours.get(sid).copied().unwrap_or(0.0)
    }

    /// Marginal cost (`hours / XP`) of extending `target_levels[sid]` above its current target.
    pub fn xp_shadow_for_target_extension(&self, sid: &str) -> Option<f64> {
        self.skill_epoch_xp_shadow_hours
            .get(sid)
            .and_then(|v| v.last().copied())
            .or_else(|| self.skill_xp_shadow_hours.get(sid).copied())
    }
}

/// Solve the joint multi-commodity flow LP on `matrix` with `overlay`.
pub fn solve_macro_lp(
    matrix: &ActivityMatrix,
    overlay: &LpOverlay,
    allow_slack_fallback: bool,
) -> Result<LpSolution, String> {
    match solve_internal(matrix, overlay, false) {
        Ok(sol) => Ok(sol),
        Err(err) if allow_slack_fallback => solve_internal(matrix, overlay, true)
            .map_err(|e2| format!("Strict LP failed ({err}); diagnostic fallback failed ({e2})")),
        Err(err) => Err(err),
    }
}

fn clamp_scale(v: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 {
        1.0
    } else {
        v.clamp(1.0, 1e6)
    }
}

fn solve_internal(
    matrix: &ActivityMatrix,
    overlay: &LpOverlay,
    with_slack: bool,
) -> Result<LpSolution, String> {
    let mut problem = Problem::new(OptimizationDirection::Minimize);
    problem.set_time_limit(Duration::from_secs(LP_TIME_LIMIT_SECS));

    // Active column mask: include base columns + columns unlocked by `overlay.enabled_unlocks`.
    let active_cols: Vec<usize> = matrix
        .columns
        .iter()
        .enumerate()
        .filter(|(_, col)| {
            col.requires_unlock_id
                .as_ref()
                .is_none_or(|id| overlay.enabled_unlocks.contains(id))
        })
        .map(|(idx, _)| idx)
        .collect();

    if active_cols.is_empty() && !matrix.target_levels.is_empty() {
        return Err("No eligible activities found for the selected skills".into());
    }

    // 1. Decision variables
    let t_total = problem.add_var(1.0, (0.0, 1e7));

    let mut col_vars: Vec<(usize, Variable, f64)> = Vec::with_capacity(active_cols.len());
    let active_tie = 1e-5 + overlay.active_hour_penalty.max(0.0);
    for &col_idx in &active_cols {
        let col = &matrix.columns[col_idx];
        let (obj, scale, upper) = match col.kind {
            ActivityKind::Active => (active_tie, 1.0, 1e6),
            ActivityKind::Passive(_) => (1e-6, 1.0, 1e6),
            ActivityKind::Instant => {
                // Scale instant conversions (shop buys / openables / bury bones) so
                // their coefficients stay near O(1).
                let s = clamp_scale(col.instant_unit_scale);
                (1e-7, s, 1e6)
            }
        };
        let var = problem.add_var(obj, (0.0, upper));
        col_vars.push((col_idx, var, scale));
    }

    // Collect all relevant items & currencies referenced by active columns, bank, or overlay.
    let mut item_ids: BTreeSet<String> = BTreeSet::new();
    let mut currency_ids: BTreeSet<String> = BTreeSet::new();
    let mut item_max_coeff: BTreeMap<String, f64> = BTreeMap::new();
    let mut curr_max_coeff: BTreeMap<String, f64> = BTreeMap::new();

    for &(col_idx, _, scale) in &col_vars {
        let col = &matrix.columns[col_idx];
        for (id, &rate) in col.outputs_per_unit.iter().chain(&col.inputs_per_unit) {
            if rate > 0.0 {
                item_ids.insert(id.clone());
                let entry = item_max_coeff.entry(id.clone()).or_default();
                *entry = entry.max(rate * scale);
            }
        }
        for (id, &rate) in &col.currency_net_per_unit {
            if rate.abs() > 0.0 {
                currency_ids.insert(id.clone());
                let entry = curr_max_coeff.entry(id.clone()).or_default();
                *entry = entry.max(rate.abs() * scale);
            }
        }
    }
    for (id, &cost) in &overlay.extra_item_costs {
        if cost > 0.0 {
            item_ids.insert(id.clone());
            let entry = item_max_coeff.entry(id.clone()).or_default();
            *entry = entry.max(cost);
        }
    }
    let mut extra_currency_costs: BTreeMap<&str, f64> = BTreeMap::new();
    for (id, &cost) in &overlay.extra_currency_costs {
        if cost > 0.0 {
            let key = if crate::chain::is_gp_currency(id) {
                GOLD
            } else {
                id.as_str()
            };
            *extra_currency_costs.entry(key).or_default() += cost;
        }
    }
    for (&id, &cost) in &extra_currency_costs {
        currency_ids.insert(id.to_string());
        let entry = curr_max_coeff.entry(id.to_string()).or_default();
        *entry = entry.max(cost);
    }
    if matrix.allow_sell_surplus {
        currency_ids.insert(GOLD.into());
    }

    // Per-item & per-currency normalization scales (keeps matrix condition number <= 1e5).
    let item_scales: BTreeMap<String, f64> = item_ids
        .iter()
        .map(|id| {
            let bank = if matrix.use_bank_stock {
                matrix.starting_bank.get(id).copied().unwrap_or(0.0)
            } else {
                0.0
            };
            let max_c = item_max_coeff
                .get(id)
                .copied()
                .unwrap_or(1.0)
                .max(bank / 100.0);
            (id.clone(), clamp_scale((max_c / 10.0).max(1.0)))
        })
        .collect();
    let curr_scales: BTreeMap<String, f64> = currency_ids
        .iter()
        .map(|id| {
            let bank = matrix
                .starting_currencies
                .get(id)
                .copied()
                .unwrap_or(0.0)
                .max(0.0);
            let max_c = curr_max_coeff
                .get(id)
                .copied()
                .unwrap_or(1.0)
                .max(bank / 100.0);
            (id.clone(), clamp_scale((max_c / 10.0).max(1.0)))
        })
        .collect();

    // Surplus sale variables (only newly produced items, never starting bank).
    // Balance `sell_scale` when `(price * item_scale) / gold_scale` is extreme so both the
    // item conservation coefficient (`sell_scale / item_scale`) and the GP constraint
    // coefficient (`price * sell_scale / gold_scale`) stay well-conditioned in `[1e-6, 1e6]`.
    let gold_scale = curr_scales.get(GOLD).copied().unwrap_or(1.0);
    let mut sell_vars: BTreeMap<String, (Variable, f64, f64, f64)> = BTreeMap::new();
    if matrix.allow_sell_surplus {
        for id in &item_ids {
            let price = matrix.item_sell_prices_gp.get(id).copied().unwrap_or(0.0);
            if price.is_finite() && price > 0.0 {
                let item_scale = item_scales[id];
                let raw_ratio = (price * item_scale) / gold_scale;
                if !raw_ratio.is_finite() || raw_ratio <= 0.0 {
                    continue;
                }
                let sell_scale = if !(1e-4..=1e4).contains(&raw_ratio) {
                    item_scale / raw_ratio.sqrt()
                } else {
                    item_scale
                };
                if !sell_scale.is_finite() || sell_scale <= 0.0 {
                    continue;
                }
                // Keep `item_coeff` well-conditioned above solver pivot tolerances
                // and derive `gp_coeff` from it so `gp_coeff / item_coeff == raw_ratio`
                // (preserving the exact `price` GP/item exchange rate even when
                // `raw_ratio` lies outside `[1e-12, 1e12]`).
                let item_coeff = (sell_scale / item_scale).clamp(1e-6, 1e6);
                let gp_coeff = item_coeff * raw_ratio;
                if !gp_coeff.is_finite() || gp_coeff <= 0.0 {
                    continue;
                }
                let effective_scale = item_coeff * item_scale;
                let obj = (1e-6 * item_coeff).clamp(1e-9, 1e-5);
                let upper = (1e6 / item_coeff).clamp(1e6, 1e12);
                let var = problem.add_var(obj, (0.0, upper));
                sell_vars.insert(id.clone(), (var, effective_scale, item_coeff, gp_coeff));
            }
        }
    }

    // Optional slack variables (only populated when `with_slack == true`).
    // Penalty `1e8` guarantees the LP NEVER prefers an artificial deficit over any
    // legal training or item-acquisition path!
    let mut slack_records: Vec<(Variable, String, f64)> = Vec::new();
    let mut add_slack = |prob: &mut Problem, label: String, scale: f64| -> Option<Variable> {
        if with_slack {
            let v = prob.add_var(1e8, (0.0, 1e6));
            slack_records.push((v, label, scale));
            Some(v)
        } else {
            None
        }
    };

    // 2. Active-lane wall-clock constraint:
    //    sum_{active k} h_k - eta_afk * T_total <= 0
    {
        let eta = matrix.active_schedule_efficiency.clamp(0.05, 1.0);
        let mut expr: Vec<(Variable, f64)> = Vec::new();
        for &(col_idx, var, scale) in &col_vars {
            if matches!(matrix.columns[col_idx].kind, ActivityKind::Active) {
                expr.push((var, scale));
            }
        }
        expr.push((t_total, -eta));
        problem.add_constraint(&expr, ComparisonOp::Le, 0.0);
    }

    // 3. Concurrent passive-lane slot capacity constraints partitioned by concrete
    //    Farming category, compatible Ranching enclosure family, and Grain Mill unlock:
    //    sum_{k in bucket} h_k - slots_bucket * T_total <= 0
    let mut passive_buckets: BTreeSet<PassiveSlotBucket> = BTreeSet::new();
    for &(col_idx, _, _) in &col_vars {
        if let Some(bucket) = &matrix.columns[col_idx].passive_bucket {
            passive_buckets.insert(bucket.clone());
        }
    }
    for bucket in passive_buckets {
        let base_slots = matrix
            .passive_bucket_slots
            .get(&bucket)
            .copied()
            .unwrap_or(0.0);
        let extra = overlay
            .extra_passive_bucket_slots
            .get(&bucket)
            .copied()
            .unwrap_or(0.0);
        let total_slots = (base_slots + extra).max(0.0);
        let mut expr: Vec<(Variable, f64)> = Vec::new();
        for &(col_idx, var, scale) in &col_vars {
            if matrix.columns[col_idx].passive_bucket.as_ref() == Some(&bucket) {
                expr.push((var, scale));
            }
        }
        if !expr.is_empty() {
            if total_slots > 0.0 {
                expr.push((t_total, -total_slots));
                problem.add_constraint(&expr, ComparisonOp::Le, 0.0);
            } else {
                // Zero unlocked slots in this category/family -> forbid usage unless unlocked.
                problem.add_constraint(&expr, ComparisonOp::Le, 0.0);
            }
        }
    }
    // Fallback for synthetic passive columns without an explicit `passive_bucket`.
    for lane in [
        PassiveLane::Farming,
        PassiveLane::Ranching,
        PassiveLane::GrainMill,
    ] {
        let mut expr: Vec<(Variable, f64)> = Vec::new();
        for &(col_idx, var, scale) in &col_vars {
            if matrix.columns[col_idx].kind == ActivityKind::Passive(lane)
                && matrix.columns[col_idx].passive_bucket.is_none()
            {
                expr.push((var, scale));
            }
        }
        if !expr.is_empty() {
            let base_slots = matrix.passive_lane_slots.get(&lane).copied().unwrap_or(0.0);
            let extra = overlay
                .extra_passive_slots
                .get(&lane)
                .copied()
                .unwrap_or(0.0);
            let total_slots = (base_slots + extra).max(0.0);
            if total_slots > 0.0 {
                expr.push((t_total, -total_slots));
                problem.add_constraint(&expr, ComparisonOp::Le, 0.0);
            } else {
                problem.add_constraint(&expr, ComparisonOp::Le, 0.0);
            }
        }
    }

    // 4. Cumulative epoch XP constraints per skill.
    let mut effective_targets = matrix.target_levels.clone();
    for (skill, &lvl) in &overlay.extra_skill_targets {
        let entry = effective_targets.entry(skill.clone()).or_default();
        *entry = (*entry).max(lvl);
    }

    let mut xp_constraints: BTreeMap<String, Vec<(usize, Constraint, f64)>> = BTreeMap::new();
    for (skill_id, &target_lvl) in &effective_targets {
        let start_xp = matrix.starting_xp.get(skill_id).copied().unwrap_or(0.0);
        let target_xp = crate::skills::standard_xp_for_level(target_lvl);
        if target_xp <= start_xp + 1e-6 {
            continue;
        }
        let total_needed = target_xp - start_xp;
        let Some(epochs) = matrix.skill_epochs.get(skill_id).filter(|e| !e.is_empty()) else {
            let scale = total_needed.max(1.0);
            if let Some(sv) = add_slack(
                &mut problem,
                format!("Missing epoch schedule for {skill_id} (target Lv {target_lvl})"),
                scale,
            ) {
                let c = problem.add_constraint([(sv, 1.0)], ComparisonOp::Ge, 1.0);
                xp_constraints
                    .entry(skill_id.clone())
                    .or_default()
                    .push((0, c, scale));
                continue;
            }
            return Err(format!(
                "Missing epoch schedule for targeted skill {skill_id} (target Lv {target_lvl})"
            ));
        };
        // Build cumulative thresholds: every intermediate epoch boundary below target_lvl,
        // plus the exact final target_xp (even if extra_skill_targets exceeds the last epoch).
        let mut thresholds: Vec<(usize, f64)> = Vec::new();
        for (e_idx, ep) in epochs.iter().enumerate() {
            if ep.end_level < target_lvl && ep.end_xp > start_xp + 1e-6 {
                thresholds.push((e_idx, ep.end_xp - start_xp));
            } else if ep.start_level < target_lvl && ep.end_level >= target_lvl {
                thresholds.push((e_idx, total_needed));
                break;
            }
        }
        if thresholds
            .last()
            .is_none_or(|&(_, cum)| cum + 1e-6 < total_needed)
        {
            thresholds.push((epochs.len() - 1, total_needed));
        }

        for (max_epoch_idx, cum_xp_needed) in thresholds {
            if cum_xp_needed <= 1e-6 {
                continue;
            }
            let scale = cum_xp_needed.max(1.0);
            let mut expr: Vec<(Variable, f64)> = Vec::new();
            for &(col_idx, var, col_scale) in &col_vars {
                let col = &matrix.columns[col_idx];
                let Some(&xp_rate) = col.xp_per_unit.get(skill_id) else {
                    continue;
                };
                if xp_rate <= 0.0 {
                    continue;
                }
                // Activities belonging to this skill can only contribute to cumulative
                // thresholds at or above their own epoch index (exact level gating!).
                // Incidental XP from *other* skills counts toward all thresholds.
                let allowed = if col.primary_skill_id.as_deref() == Some(skill_id.as_str()) {
                    col.epoch_idx <= max_epoch_idx
                } else {
                    true
                };
                if allowed {
                    expr.push((var, (xp_rate * col_scale) / scale));
                }
            }
            if let Some(sv) = add_slack(
                &mut problem,
                format!("Missing XP path for {skill_id} (threshold +{cum_xp_needed:.0} XP)"),
                scale,
            ) {
                expr.push((sv, 1.0));
            }
            if expr.is_empty() {
                return Err(format!(
                    "No eligible training activity can advance {skill_id} to level {target_lvl}"
                ));
            }
            let c = problem.add_constraint(&expr, ComparisonOp::Ge, 1.0);
            xp_constraints
                .entry(skill_id.clone())
                .or_default()
                .push((max_epoch_idx, c, scale));
        }
    }

    // 5. Material conservation & no-bank-liquidation constraints (O(nnz) inverted assembly,
    // preserving exact `col_vars` term ordering and `item_ids` / `currency_ids` constraint order).
    let mut item_net_terms: BTreeMap<&str, Vec<(Variable, f64)>> = BTreeMap::new();
    let mut item_prod_terms: BTreeMap<&str, Vec<(Variable, f64)>> = BTreeMap::new();
    let mut curr_net_terms: BTreeMap<&str, Vec<(Variable, f64)>> = BTreeMap::new();
    for &(col_idx, var, col_scale) in &col_vars {
        let col = &matrix.columns[col_idx];
        for (id, &out_r) in &col.outputs_per_unit {
            if let Some(&scale) = item_scales.get(id) {
                let in_r = col.inputs_per_unit.get(id).copied().unwrap_or(0.0);
                let net = (out_r - in_r) * col_scale / scale;
                if net.abs() > 1e-12 {
                    item_net_terms
                        .entry(id.as_str())
                        .or_default()
                        .push((var, net));
                }
                if out_r > in_r {
                    item_prod_terms
                        .entry(id.as_str())
                        .or_default()
                        .push((var, (out_r - in_r) * col_scale / scale));
                }
            }
        }
        for (id, &in_r) in &col.inputs_per_unit {
            if !col.outputs_per_unit.contains_key(id)
                && let Some(&scale) = item_scales.get(id)
            {
                let net = (0.0 - in_r) * col_scale / scale;
                if net.abs() > 1e-12 {
                    item_net_terms
                        .entry(id.as_str())
                        .or_default()
                        .push((var, net));
                }
            }
        }
        for (id, &net) in &col.currency_net_per_unit {
            if net.abs() > 1e-12
                && let Some(&scale) = curr_scales.get(id)
            {
                curr_net_terms
                    .entry(id.as_str())
                    .or_default()
                    .push((var, (net * col_scale) / scale));
            }
        }
    }

    let mut item_constraints: BTreeMap<String, (Constraint, f64)> = BTreeMap::new();
    for id in &item_ids {
        let scale = item_scales[id];
        let bank = if matrix.use_bank_stock {
            matrix.starting_bank.get(id).copied().unwrap_or(0.0)
        } else {
            0.0
        };
        let fixed_cost = overlay.extra_item_costs.get(id).copied().unwrap_or(0.0);

        let mut net_expr: Vec<(Variable, f64)> =
            item_net_terms.remove(id.as_str()).unwrap_or_default();
        let mut prod_expr: Vec<(Variable, f64)> =
            item_prod_terms.remove(id.as_str()).unwrap_or_default();
        if let Some(&(sell_var, _, item_coeff, _)) = sell_vars.get(id) {
            net_expr.push((sell_var, -item_coeff));
            // No-bank-liquidation guard: sold_i <= newly_produced_i
            prod_expr.push((sell_var, -item_coeff));
            problem.add_constraint(&prod_expr, ComparisonOp::Ge, 0.0);
        }
        let rhs = (fixed_cost - bank) / scale;
        if let Some(sv) = add_slack(&mut problem, format!("Missing supply for {id}"), scale) {
            net_expr.push((sv, 1.0));
        }
        if !net_expr.is_empty() || rhs > EPS {
            let c = problem.add_constraint(&net_expr, ComparisonOp::Ge, rhs);
            item_constraints.insert(id.clone(), (c, scale));
        }
    }

    // 6. Currency solvency constraints.
    let mut curr_constraints: BTreeMap<String, (Constraint, f64)> = BTreeMap::new();
    for id in &currency_ids {
        let scale = curr_scales[id];
        let bank = matrix.starting_currencies.get(id).copied().unwrap_or(0.0);
        let fixed_cost = extra_currency_costs
            .get(id.as_str())
            .copied()
            .unwrap_or(0.0);
        let mut expr: Vec<(Variable, f64)> = curr_net_terms.remove(id.as_str()).unwrap_or_default();
        if id == GOLD && matrix.allow_sell_surplus {
            for &(sell_var, _, _, gp_coeff) in sell_vars.values() {
                expr.push((sell_var, gp_coeff));
            }
        }
        let rhs = (fixed_cost - bank) / scale;
        if let Some(sv) = add_slack(&mut problem, format!("Missing currency {id}"), scale) {
            expr.push((sv, 1.0));
        }
        if !expr.is_empty() || rhs > EPS {
            let c = problem.add_constraint(&expr, ComparisonOp::Ge, rhs);
            curr_constraints.insert(id.clone(), (c, scale));
        }
    }

    // 7. Solve & extract primal + duals.
    let outcome = problem
        .solve()
        .map_err(|e| format!("LP solve error: {e:?}"))?;
    let sol = outcome
        .into_solution()
        .map_err(|e| format!("LP did not converge to a solution: {e:?}"))?;

    let mut out = LpSolution {
        total_hours: sol.var_value(t_total).max(0.0) + overlay.fixed_setup_hours,
        ..Default::default()
    };

    for &(col_idx, var, scale) in &col_vars {
        let val = sol.var_value(var) * scale;
        if val <= 1e-7 {
            continue;
        }
        out.column_allocations.push((col_idx, val));
        let col = &matrix.columns[col_idx];
        match col.kind {
            ActivityKind::Active => out.active_hours += val,
            ActivityKind::Passive(lane) => {
                *out.passive_slot_hours.entry(lane).or_default() += val;
            }
            ActivityKind::Instant => {}
        }
        for (sid, &rate) in &col.xp_per_unit {
            if rate > 0.0 {
                *out.total_xp_by_skill.entry(sid.clone()).or_default() += rate * val;
            }
        }
        for (iid, &rate) in &col.outputs_per_unit {
            if rate > 0.0 {
                *out.produced_items.entry(iid.clone()).or_default() += rate * val;
            }
        }
        for (iid, &rate) in &col.inputs_per_unit {
            if rate > 0.0 {
                *out.consumed_items.entry(iid.clone()).or_default() += rate * val;
            }
        }
    }

    for (item_id, &(sell_var, scale, _, _)) in &sell_vars {
        let units = sol.var_value(sell_var) * scale;
        if units > 1e-4 {
            out.surplus_sales.insert(item_id.clone(), units);
        }
    }

    for (sv, label, scale) in slack_records {
        let v = sol.var_value(sv) * scale;
        if v > 1e-4 {
            out.had_deficit = true;
            out.deficits.push(format!("{label} (short by {v:.1})"));
        }
    }

    // Extract dual shadow prices (`hours / unit`).
    for (id, (c, scale)) in item_constraints {
        if let Some(d) = sol.dual(c) {
            let shadow = d.abs() / scale;
            if shadow > 1e-12 && shadow.is_finite() {
                out.item_shadow_hours.insert(id, shadow);
            }
        }
    }
    for (id, (c, scale)) in curr_constraints {
        if let Some(d) = sol.dual(c) {
            let shadow = d.abs() / scale;
            if shadow > 1e-12 && shadow.is_finite() {
                out.currency_shadow_hours.insert(id, shadow);
            }
        }
    }
    for (sid, cs) in xp_constraints {
        let max_idx_seen = cs.iter().map(|&(e, _, _)| e).max().unwrap_or(0);
        let num_epochs = matrix
            .skill_epochs
            .get(&sid)
            .map_or(1, |v| v.len().max(1))
            .max(max_idx_seen + 1);
        let mut suffix = vec![0.0_f64; num_epochs];
        for (max_epoch_idx, c, scale) in cs {
            if let Some(d) = sol.dual(c) {
                let s = d.abs() / scale;
                if s.is_finite() && s > 0.0 {
                    let hi = max_epoch_idx.min(num_epochs - 1);
                    for slot in suffix.iter_mut().take(hi + 1) {
                        *slot += s;
                    }
                }
            }
        }
        if suffix[0] > 1e-15 {
            out.skill_xp_shadow_hours.insert(sid.clone(), suffix[0]);
            out.skill_epoch_xp_shadow_hours.insert(sid, suffix);
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::guide::matrix::{ActivityColumn, EpochSpec};

    /// Core synergy test: Mining ores w/ Essence Pickaxe produces Coal + Ore + Rune Essence
    /// simultaneously, beating standalone Rune Essence mining + plain ore mining!
    #[test]
    fn lp_discovers_essence_pickaxe_multi_skill_synergy() {
        let mut matrix = ActivityMatrix {
            active_schedule_efficiency: 1.0,
            use_bank_stock: true,
            allow_sell_surplus: true,
            ..Default::default()
        };
        matrix.target_levels.insert("Mining".into(), 50);
        matrix.target_levels.insert("Smithing".into(), 50);
        matrix.target_levels.insert("Runecrafting".into(), 50);

        let xp_50 = crate::skills::standard_xp_for_level(50);
        for s in ["Mining", "Smithing", "Runecrafting"] {
            matrix.starting_xp.insert(s.into(), 0.0);
            matrix.skill_epochs.insert(
                s.into(),
                vec![EpochSpec {
                    skill_id: s.into(),
                    idx: 0,
                    start_level: 1,
                    end_level: 50,
                    start_xp: 0.0,
                    end_xp: xp_50,
                    delta_xp: xp_50,
                }],
            );
        }

        // Col 0: Standalone Rune Essence mining (fast essence, low mining XP)
        matrix.columns.push(ActivityColumn {
            id: "mine_essence".into(),
            label: "Mine Rune Essence".into(),
            primary_skill_id: Some("Mining".into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([("Mining".into(), 5_000.0)]),
            outputs_per_unit: BTreeMap::from([("RuneEssence".into(), 1_000.0)]),
            ..Default::default()
        });
        // Col 1: Plain Coal/Ore mining (no Essence Pickaxe): faster raw Mining XP, 0 essence
        matrix.columns.push(ActivityColumn {
            id: "mine_coal_plain".into(),
            label: "Mine Coal (Plain)".into(),
            primary_skill_id: Some("Mining".into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([("Mining".into(), 20_000.0)]),
            outputs_per_unit: BTreeMap::from([("Coal".into(), 600.0)]),
            ..Default::default()
        });
        // Col 2: Coal mining WITH Essence Pickaxe: slightly slower Mining XP (18k vs 20k),
        // produces Coal (580/hr) AND Rune Essence (500/hr) simultaneously!
        matrix.columns.push(ActivityColumn {
            id: "mine_coal_essence_pick".into(),
            label: "Mine Coal (Essence Pickaxe)".into(),
            primary_skill_id: Some("Mining".into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([("Mining".into(), 18_000.0)]),
            outputs_per_unit: BTreeMap::from([
                ("Coal".into(), 580.0),
                ("RuneEssence".into(), 500.0),
            ]),
            ..Default::default()
        });
        // Col 3: Smithing using Coal (1000 Coal/hr -> binding coal bottleneck!)
        matrix.columns.push(ActivityColumn {
            id: "smith_bars".into(),
            label: "Smith Bars".into(),
            primary_skill_id: Some("Smithing".into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([("Smithing".into(), 25_000.0)]),
            inputs_per_unit: BTreeMap::from([("Coal".into(), 1_000.0)]),
            ..Default::default()
        });
        // Col 4: Runecrafting using Rune Essence
        matrix.columns.push(ActivityColumn {
            id: "craft_runes".into(),
            label: "Craft Runes".into(),
            primary_skill_id: Some("Runecrafting".into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([("Runecrafting".into(), 30_000.0)]),
            inputs_per_unit: BTreeMap::from([("RuneEssence".into(), 400.0)]),
            ..Default::default()
        });

        let sol = solve_macro_lp(&matrix, &LpOverlay::default(), false).expect("LP solves");
        assert!(!sol.had_deficit);
        let pick_hours = sol
            .column_allocations
            .iter()
            .find(|(idx, _)| *idx == 2)
            .map(|(_, h)| *h)
            .unwrap_or(0.0);
        let standalone_ess_hours = sol
            .column_allocations
            .iter()
            .find(|(idx, _)| *idx == 0)
            .map(|(_, h)| *h)
            .unwrap_or(0.0);
        // Essence Pickaxe dominates standalone Rune Essence mining!
        assert!(
            pick_hours > 1.0,
            "Expected Essence Pickaxe column to be chosen, got {pick_hours}"
        );
        assert!(
            standalone_ess_hours < 1e-4,
            "Expected zero standalone Rune Essence mining, got {standalone_ess_hours}"
        );
        // Shadow prices should be strictly positive for constrained resources/XP.
        assert!(
            sol.skill_xp_shadow_hours
                .get("Smithing")
                .copied()
                .unwrap_or(0.0)
                > 0.0
        );
        assert!(sol.item_shadow_hours.get("Coal").copied().unwrap_or(0.0) > 0.0);
    }

    /// Verify strict no-bank-liquidation guard: starting bank items can NEVER be sold for GP!
    #[test]
    fn lp_never_liquidates_starting_bank_stock() {
        let mut matrix = ActivityMatrix {
            active_schedule_efficiency: 1.0,
            use_bank_stock: true,
            allow_sell_surplus: true,
            ..Default::default()
        };
        matrix.starting_bank.insert("RareRelic".into(), 100.0);
        matrix
            .item_sell_prices_gp
            .insert("RareRelic".into(), 10_000.0);
        matrix.target_levels.insert("Crafting".into(), 10);
        let xp_10 = crate::skills::standard_xp_for_level(10);
        matrix.starting_xp.insert("Crafting".into(), 0.0);
        matrix.skill_epochs.insert(
            "Crafting".into(),
            vec![EpochSpec {
                skill_id: "Crafting".into(),
                idx: 0,
                start_level: 1,
                end_level: 10,
                start_xp: 0.0,
                end_xp: xp_10,
                delta_xp: xp_10,
            }],
        );
        // Crafting needs GP (1000 GP/hr)
        matrix.columns.push(ActivityColumn {
            id: "craft_gp".into(),
            label: "Craft with GP".into(),
            primary_skill_id: Some("Crafting".into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([("Crafting".into(), 2_000.0)]),
            currency_net_per_unit: BTreeMap::from([(GOLD.into(), -1_000.0)]),
            ..Default::default()
        });
        // Explicit GP source (Thieving)
        matrix.columns.push(ActivityColumn {
            id: "thieve_gp".into(),
            label: "Thieve GP".into(),
            primary_skill_id: Some("Thieving".into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            currency_net_per_unit: BTreeMap::from([(GOLD.into(), 500.0)]),
            ..Default::default()
        });

        let sol = solve_macro_lp(&matrix, &LpOverlay::default(), false).expect("LP solves");
        assert!(
            !sol.surplus_sales.contains_key("RareRelic"),
            "Must NEVER sell existing bank RareRelic! Got {:?}",
            sol.surplus_sales
        );
        let thieve_hours = sol
            .column_allocations
            .iter()
            .find(|(idx, _)| *idx == 1)
            .map(|(_, h)| *h)
            .unwrap_or(0.0);
        assert!(
            thieve_hours > 0.5,
            "Must earn GP via Thieving instead of selling bank"
        );
    }

    /// Verify concurrent passive lane requires active-lane seed supply & runs in parallel!
    #[test]
    fn lp_supplies_passive_lane_concurrently_without_stalling() {
        let mut matrix = ActivityMatrix {
            active_schedule_efficiency: 1.0,
            use_bank_stock: true,
            ..Default::default()
        };
        matrix.passive_lane_slots.insert(PassiveLane::Farming, 4.0);
        matrix.target_levels.insert("Farming".into(), 30);
        matrix.target_levels.insert("Woodcutting".into(), 30);
        let xp_30 = crate::skills::standard_xp_for_level(30);
        for s in ["Farming", "Woodcutting"] {
            matrix.starting_xp.insert(s.into(), 0.0);
            matrix.skill_epochs.insert(
                s.into(),
                vec![EpochSpec {
                    skill_id: s.into(),
                    idx: 0,
                    start_level: 1,
                    end_level: 30,
                    start_xp: 0.0,
                    end_xp: xp_30,
                    delta_xp: xp_30,
                }],
            );
        }
        // Active Woodcutting produces Woodcutting XP + Bird Nests / Seeds
        matrix.columns.push(ActivityColumn {
            id: "wc_oak".into(),
            label: "Oak Tree".into(),
            primary_skill_id: Some("Woodcutting".into()),
            epoch_idx: 0,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([("Woodcutting".into(), 5_000.0)]),
            outputs_per_unit: BTreeMap::from([("Seed".into(), 40.0)]),
            ..Default::default()
        });
        // Passive Farming consumes Seeds and runs concurrently on 4 plots!
        matrix.columns.push(ActivityColumn {
            id: "farm_crop".into(),
            label: "Grow Crop".into(),
            primary_skill_id: Some("Farming".into()),
            epoch_idx: 0,
            kind: ActivityKind::Passive(PassiveLane::Farming),
            xp_per_unit: BTreeMap::from([("Farming".into(), 2_000.0)]),
            inputs_per_unit: BTreeMap::from([("Seed".into(), 5.0)]),
            ..Default::default()
        });

        let sol = solve_macro_lp(&matrix, &LpOverlay::default(), false).expect("LP solves");
        // Woodcutting alone takes xp_30 / 5000 = ~2.67h.
        // Farming needs xp_30 / 2000 = ~6.68 plot-hours -> across 4 plots = ~1.67h wall-clock!
        // Because Farming runs CONCURRENTLY with Woodcutting, total_hours == Woodcutting hours!
        let wc_only_hours = xp_30 / 5_000.0;
        assert!(
            (sol.total_hours - wc_only_hours).abs() < 0.05,
            "Expected concurrent wall-clock {:.2}h, got {:.2}h",
            wc_only_hours,
            sol.total_hours
        );
        // Active Woodcutting produced enough seeds to cover Farming consumption.
        let seeds_prod = sol.produced_items.get("Seed").copied().unwrap_or(0.0);
        let seeds_cons = sol.consumed_items.get("Seed").copied().unwrap_or(0.0);
        assert!(seeds_prod + 1e-4 >= seeds_cons && seeds_cons > 1.0);
    }

    #[test]
    fn lp_never_liquidates_starting_bank_via_gross_pass_through_column() {
        let mut matrix = ActivityMatrix {
            active_schedule_efficiency: 1.0,
            allow_sell_surplus: true,
            use_bank_stock: true,
            ..Default::default()
        };
        matrix.starting_bank.insert("ItemX".into(), 10.0);
        matrix.item_sell_prices_gp.insert("ItemX".into(), 100.0);
        // Pass-through column consumes 10 ItemX and outputs 10 ItemX (net 0 newly produced).
        matrix.columns.push(ActivityColumn {
            id: "passthrough".into(),
            label: "Pass-through".into(),
            kind: ActivityKind::Active,
            inputs_per_unit: BTreeMap::from([("ItemX".into(), 10.0)]),
            outputs_per_unit: BTreeMap::from([("ItemX".into(), 10.0)]),
            ..Default::default()
        });
        // Real GP earning column so strict solve succeeds only by actually earning GP.
        matrix.columns.push(ActivityColumn {
            id: "earn_gp".into(),
            label: "Earn GP".into(),
            kind: ActivityKind::Active,
            currency_net_per_unit: BTreeMap::from([(GOLD.into(), 100.0)]),
            ..Default::default()
        });
        let overlay = LpOverlay {
            extra_currency_costs: BTreeMap::from([(GOLD.into(), 1_000.0)]),
            ..Default::default()
        };
        let sol = solve_macro_lp(&matrix, &overlay, false).expect("LP solves");
        assert!(
            sol.surplus_sales.get("ItemX").copied().unwrap_or(0.0) <= 1e-6,
            "Zero-net pass-through column must not authorize selling starting-bank ItemX: {:?}",
            sol.surplus_sales
        );
        let earn_h = sol
            .column_allocations
            .iter()
            .find(|(idx, _)| *idx == 1)
            .map(|(_, h)| *h)
            .unwrap_or(0.0);
        assert!(
            (earn_h - 10.0).abs() < 1e-3,
            "Must earn 1000 GP honestly (10h), got {earn_h}h"
        );
    }

    #[test]
    fn lp_canonicalizes_legacy_gp_currency_alias_in_overlay() {
        let mut matrix = ActivityMatrix {
            active_schedule_efficiency: 1.0,
            use_bank_stock: true,
            ..Default::default()
        };
        matrix.starting_currencies.insert(GOLD.into(), 500.0);
        let overlay = LpOverlay {
            extra_currency_costs: BTreeMap::from([("MelvorBase:GP".into(), 500.0)]),
            ..Default::default()
        };
        let sol = solve_macro_lp(&matrix, &overlay, false)
            .expect("legacy MelvorBase:GP alias must match starting GoldPieces bank");
        assert!(!sol.had_deficit);
        assert!(sol.total_hours <= 1e-6);
    }
}
