//! Multi-Seed Fastest Acquisition Planner & Exact Minimum-Time Covering LP Solver.
//!
//! Given any user-selected subset of Farming seeds (with per-seed target quantities), computes
//! exact 1:1 analytical expected drop rates across every source in `MelvorBase.json` — including
//! Woodcutting (direct tree seeds + Bird Nests / Eagle Nests), Thieving (direct drops + Herb Seed
//! Packs, respecting stealth/min-success filters), Combat Enemies, Dungeons (Harvest Farm Chest),
//! Hunting (direct drops + Survey Findings / Eagle Nests), other skills, and optional Shop
//! purchases — and solves the exact minimum-time multi-seed covering Linear Program via Dual
//! Simplex so overlapping drop tables are bundled for the provably fastest combined schedule.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{
    Requirement, RequirementKind, evaluate_requirements_with_lookup,
};
use mi2_data::{DropPool, GameCatalog};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::chain::ChainTarget;
use crate::combat::{CombatTarget, MicroBracketCache, build_encounter_summary};
use crate::mastery::{compute_analytical_combat_drops, compute_analytical_skill_rates};
use crate::runner::{SimError, SimJobToken};
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
};
use crate::thieving_advisor::{ThievingSafetyAdvisory, evaluate_thieving_advisory};

fn default_true() -> bool {
    true
}

fn short_id(id: &str) -> &str {
    id.rsplit(':').next().unwrap_or(id)
}

fn is_gp_currency(cid: &str) -> bool {
    cid == "MelvorBase:GP" || cid == "MelvorBase:GoldPieces"
}

fn extract_farming_level(reqs: &[Requirement]) -> u32 {
    let mut best = 1;
    for r in reqs {
        if let RequirementKind::Level { skill_id, level } = &r.kind
            && skill_id == "MelvorBase:Farming"
        {
            best = best.max(*level);
        }
    }
    best
}

// ==================== Public Request & Report DTOs ====================

/// Catalog metadata + player bank stock for a plantable Farming seed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedCatalogEntry {
    pub item_id: String,
    pub display_name: String,
    pub icon: String,
    pub category_id: String,
    pub category_name: String,
    pub farming_level: u32,
    pub crop_name: String,
    pub seeds_per_plant: u32,
    pub bank_quantity: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shop_gp_per_seed: Option<f64>,
}

/// One requested seed & quantity inside [`SeedFinderRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedTargetQty {
    pub item_id: String,
    pub quantity: u64,
}

/// Request payload for [`plan_seed_finder`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedFinderRequest {
    pub profile: PlayerProfile,
    pub targets: Vec<SeedTargetQty>,
    /// Subtract seeds already in the player's bank from requested quantities.
    #[serde(default = "default_true")]
    pub use_bank_stock: bool,
    /// Allow instant GP shop purchases (e.g. Apple Tree Seed, Sunflower Bundle, Herb Seed Packs).
    #[serde(default)]
    pub allow_shop_purchases: bool,
    /// Include locked activities/areas in the candidate pool (preview what-if).
    #[serde(default)]
    pub include_locked: bool,
    /// Minimum Thieving success chance filter (`0.0` = disabled, e.g. `0.85` = >=85%).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_thieving_success_chance: Option<f64>,
}

/// Expected yield of a single requested seed from a scheduled activity step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedYieldDetail {
    pub item_id: String,
    pub display_name: String,
    pub icon: String,
    pub rate_per_hr: f64,
    pub expected_quantity: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_container: Option<String>,
}

/// One step in the optimal combined multi-seed acquisition plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedPlanStep {
    pub activity_id: String,
    pub activity_name: String,
    pub skill_id: String,
    pub skill_name: String,
    pub icon: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<ChainTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combat_target: Option<CombatTarget>,
    pub hours: f64,
    #[serde(default)]
    pub is_shop_purchase: bool,
    #[serde(default)]
    pub shop_gp_cost: f64,
    #[serde(default)]
    pub shop_purchases_count: u64,
    pub is_unlocked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thieving_advisory: Option<ThievingSafetyAdvisory>,
    pub yields: Vec<SeedYieldDetail>,
}

/// Per-seed progress & best single-source breakdown inside [`SeedFinderReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedGoalSummary {
    pub item_id: String,
    pub display_name: String,
    pub icon: String,
    pub requested_quantity: u64,
    pub bank_quantity: u64,
    pub needed_quantity: u64,
    pub expected_obtained: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_single_source_name: Option<String>,
    pub best_single_source_rate_per_hr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_single_source_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unobtainable_reason: Option<String>,
}

/// Complete multi-seed fastest acquisition schedule & source comparison.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeedFinderReport {
    pub total_hours: f64,
    pub naive_separate_hours: f64,
    pub hours_saved_by_bundling: f64,
    pub total_shop_gp_cost: f64,
    pub steps: Vec<SeedPlanStep>,
    pub seed_summaries: Vec<SeedGoalSummary>,
    pub alternative_sources: Vec<SeedPlanStep>,
}

// ==================== Openable Container EV Expansion ====================

fn expand_openable_items_rec(
    catalog: &GameCatalog,
    item_id: &str,
    depth: u32,
    visiting: &mut HashSet<String>,
) -> HashMap<String, f64> {
    let mut out: HashMap<String, f64> = HashMap::new();
    if depth > 4 || !visiting.insert(item_id.to_string()) {
        return out;
    }
    let Some(item) = catalog.items.get(item_id) else {
        visiting.remove(item_id);
        return out;
    };
    let Some(op) = &item.capabilities.openable else {
        visiting.remove(item_id);
        return out;
    };

    for fixed in &op.always_drops {
        let q = fixed.quantity.max(0) as f64;
        if q <= 0.0 {
            continue;
        }
        *out.entry(fixed.item_id.clone()).or_insert(0.0) += q;
        let nested = expand_openable_items_rec(catalog, &fixed.item_id, depth + 1, visiting);
        for (nid, nq) in nested {
            *out.entry(nid).or_insert(0.0) += q * nq;
        }
    }

    let total_w: f64 = op.drop_table.iter().map(|r| r.weight.max(0.0)).sum();
    if total_w > 0.0 {
        for row in &op.drop_table {
            let w = row.weight.max(0.0);
            if w <= 0.0 {
                continue;
            }
            let prob = w / total_w;
            let avg_q = 0.5 * ((row.min_quantity.max(0) + row.max_quantity.max(0)) as f64);
            let ev = prob * avg_q;
            if ev <= 0.0 {
                continue;
            }
            *out.entry(row.item_id.clone()).or_insert(0.0) += ev;
            let nested = expand_openable_items_rec(catalog, &row.item_id, depth + 1, visiting);
            for (nid, nq) in nested {
                *out.entry(nid).or_insert(0.0) += ev * nq;
            }
        }
    }

    visiting.remove(item_id);
    out
}

fn build_openable_seed_ev_map(
    catalog: &GameCatalog,
    target_set: &HashSet<String>,
) -> HashMap<String, (String, HashMap<String, f64>)> {
    let mut map = HashMap::new();
    for (iid, item) in &catalog.items {
        if item.capabilities.openable.is_none() {
            continue;
        }
        let mut visiting = HashSet::new();
        let expanded = expand_openable_items_rec(catalog, iid, 0, &mut visiting);
        let mut filtered = HashMap::new();
        for (sid, ev) in expanded {
            if target_set.contains(&sid) && ev > 0.0 {
                filtered.insert(sid, ev);
            }
        }
        if !filtered.is_empty() {
            map.insert(iid.clone(), (item.display_name.clone(), filtered));
        }
    }
    map
}

fn drop_pool_expected_items(pool: &DropPool) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    for fi in &pool.fixed_items {
        let avg_q = 0.5 * ((fi.min_quantity.max(0) + fi.max_quantity.max(0)) as f64);
        if avg_q > 0.0 {
            *out.entry(fi.item_id.clone()).or_insert(0.0) += avg_q;
        }
    }
    for table in &pool.item_tables {
        let tc = table.chance.clamp(0.0, 1.0);
        if tc <= 0.0 || table.table.is_empty() {
            continue;
        }
        let total_w: f64 = table.table.iter().map(|r| r.weight.max(0.0)).sum();
        if total_w <= 0.0 {
            continue;
        }
        for row in &table.table {
            let w = row.weight.max(0.0);
            if w <= 0.0 {
                continue;
            }
            let avg_q = 0.5 * ((row.min_quantity.max(0) + row.max_quantity.max(0)) as f64);
            let ev = tc * (w / total_w) * avg_q;
            if ev > 0.0 {
                *out.entry(row.item_id.clone()).or_insert(0.0) += ev;
            }
        }
    }
    out
}

/// Lists all plantable Farming seeds in the live catalog (excluding CompostBin crop inputs),
/// enriched with player bank stock and cheapest GP shop cost if buyable.
pub fn list_farming_seeds(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> Vec<SeedCatalogEntry> {
    // Precompute cheapest GP cost per seed from GP-only shop purchases (including openable packs)
    let mut seed_item_ids: HashSet<String> = HashSet::new();
    for r in catalog.farming_recipes.values() {
        if r.category == "MelvorBase:CompostBins" {
            continue;
        }
        for ing in &r.ingredients.items {
            if ing.quantity > 0 && catalog.items.contains_key(&ing.item_id) {
                seed_item_ids.insert(ing.item_id.clone());
            }
        }
    }

    let openable_map = build_openable_seed_ev_map(catalog, &seed_item_ids);
    let mut cheapest_shop_gp: HashMap<String, f64> = HashMap::new();
    for sp in catalog.shop_purchases.values() {
        if !sp.costs.items.is_empty() {
            continue;
        }
        let mut gp_cost = 0.0;
        let mut only_gp = true;
        for c in &sp.costs.currencies {
            if is_gp_currency(&c.currency_id) {
                gp_cost += c.quantity.max(0) as f64;
            } else if c.quantity > 0 {
                only_gp = false;
                break;
            }
        }
        if !only_gp || gp_cost <= 0.0 {
            continue;
        }
        for it in &sp.provides.items {
            let q = it.quantity.max(0) as f64;
            if q <= 0.0 {
                continue;
            }
            if seed_item_ids.contains(&it.item_id) {
                let per_seed = gp_cost / q;
                cheapest_shop_gp
                    .entry(it.item_id.clone())
                    .and_modify(|cur| *cur = cur.min(per_seed))
                    .or_insert(per_seed);
            }
            if let Some((_, evs)) = openable_map.get(&it.item_id) {
                for (sid, ev) in evs {
                    if *ev > 0.0 {
                        let per_seed = gp_cost / (q * *ev);
                        cheapest_shop_gp
                            .entry(sid.clone())
                            .and_modify(|cur| *cur = cur.min(per_seed))
                            .or_insert(per_seed);
                    }
                }
            }
        }
    }

    let mut by_seed: BTreeMap<String, SeedCatalogEntry> = BTreeMap::new();
    for r in catalog.farming_recipes.values() {
        if r.category == "MelvorBase:CompostBins" {
            continue;
        }
        let lvl = extract_farming_level(&r.requirements);
        let cat_name = catalog
            .farming_categories
            .get(&r.category)
            .map_or_else(|| short_id(&r.category).to_string(), |c| c.display_name.clone());
        for ing in &r.ingredients.items {
            if ing.quantity <= 0 {
                continue;
            }
            let Some(item) = catalog.items.get(&ing.item_id) else {
                continue;
            };
            let entry = SeedCatalogEntry {
                item_id: item.id.clone(),
                display_name: item.display_name.clone(),
                icon: item.icon.clone(),
                category_id: r.category.clone(),
                category_name: cat_name.clone(),
                farming_level: lvl,
                crop_name: r.display_name.clone(),
                seeds_per_plant: ing.quantity.max(1) as u32,
                bank_quantity: profile.owned_pool.bank_quantity(&item.id),
                shop_gp_per_seed: cheapest_shop_gp.get(&item.id).copied(),
            };
            by_seed
                .entry(item.id.clone())
                .and_modify(|cur| {
                    if entry.farming_level < cur.farming_level {
                        *cur = entry.clone();
                    }
                })
                .or_insert(entry);
        }
    }

    let mut list: Vec<SeedCatalogEntry> = by_seed.into_values().collect();
    list.sort_by(|a, b| {
        a.category_name
            .cmp(&b.category_name)
            .then_with(|| a.farming_level.cmp(&b.farming_level))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    list
}

// ==================== Internal Candidate Representation ====================

#[derive(Debug, Clone)]
struct SeedSourceCandidate {
    activity_id: String,
    activity_name: String,
    skill_id: String,
    skill_name: String,
    icon: String,
    target: Option<ChainTarget>,
    combat_target: Option<CombatTarget>,
    is_unlocked: bool,
    lock_reason: Option<String>,
    is_lethal: bool,
    safety_warning: Option<String>,
    thieving_advisory: Option<ThievingSafetyAdvisory>,
    /// `seed_id -> (rate_per_hr, optional via_container label)`
    seed_rates: HashMap<String, (f64, Option<String>)>,
}

fn project_items_to_seeds(
    items_per_hr: &HashMap<String, f64>,
    target_set: &HashSet<String>,
    openable_map: &HashMap<String, (String, HashMap<String, f64>)>,
) -> HashMap<String, (f64, Option<String>)> {
    let mut seed_rates: HashMap<String, (f64, Option<String>)> = HashMap::new();
    for (iid, &rate) in items_per_hr {
        if rate <= 1e-9 || !rate.is_finite() {
            continue;
        }
        if target_set.contains(iid) {
            seed_rates
                .entry(iid.clone())
                .and_modify(|(r, via)| {
                    *r += rate;
                    *via = None; // Direct drop takes precedence over container label
                })
                .or_insert((rate, None));
        }
        if let Some((container_name, evs)) = openable_map.get(iid) {
            for (sid, &ev) in evs {
                let srate = rate * ev;
                if srate <= 1e-9 || !srate.is_finite() {
                    continue;
                }
                seed_rates
                    .entry(sid.clone())
                    .and_modify(|(r, _)| *r += srate)
                    .or_insert((srate, Some(container_name.clone())));
            }
        }
    }
    seed_rates
}

fn evaluate_skill_candidate(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    sa: &SkillActionTarget,
    preview_locked: bool,
    target_set: &HashSet<String>,
    openable_map: &HashMap<String, (String, HashMap<String, f64>)>,
) -> HashMap<String, (f64, Option<String>)> {
    let skill_id = sa.skill_id();
    let loadout = profile.loadout_for_skill(skill_id);
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(0.5),
        progression_mode: ProgressionMode::FrozenSnapshot,
        max_duration_hours: 1.0,
        enforce_ingredient_stock: false,
        ignore_unlock_requirements: preview_locked,
        stop_on_death: false,
        time_weather: Some(profile.time_weather.clone()),
        ..SkillSimConfig::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x5EED_F1AD_0001_u64);
    let res = simulate_skill_trial(catalog, profile, &loadout, sa, &cfg, &mut rng);
    // Analytical rates can exist even when the trial rejected the target at entry.
    if res.elapsed_hours <= 0.0 {
        return HashMap::new();
    }
    let h = res.elapsed_hours;
    let (items_per_hr, _, _, _) =
        compute_analytical_skill_rates(catalog, profile, &loadout, sa, &res, h, 1.0);
    project_items_to_seeds(&items_per_hr, target_set, openable_map)
}

fn skill_display_name(catalog: &GameCatalog, skill_id: &str) -> String {
    catalog
        .skills
        .get(skill_id)
        .map_or_else(|| short_id(skill_id).to_string(), |s| s.display_name.clone())
}

// ==================== Exact Minimum-Time Covering LP Solver (Dual Simplex) ====================

/// Solves:
///   Primal: minimize sum_j t_j  s.t.  sum_j rates[j][i] * t_j >= needed[i]  (i = 0..m), t_j >= 0
/// via Dual Simplex:
///   Dual:   maximize sum_i needed[i] * y_i  s.t.  sum_i rates[j][i] * y_i <= 1 (j = 0..n), y_i >= 0
///
/// Returns optimal hours `t[0..n]` for each candidate activity.
fn solve_min_time_covering_lp(needed: &[f64], rates: &[Vec<f64>]) -> Vec<f64> {
    let m = needed.len();
    let n = rates.len();
    if m == 0 || n == 0 {
        return vec![0.0; n];
    }

    // Standard form Dual tableau:
    //   n constraint rows (one per activity j), 1 objective row at index n
    //   m decision vars y_0..y_{m-1}, n slack vars s_0..s_{n-1}, 1 RHS column at index m+n
    let cols = m + n + 1;
    let rhs_col = m + n;
    let mut tab = vec![vec![0.0_f64; cols]; n + 1];

    for j in 0..n {
        for i in 0..m {
            tab[j][i] = rates[j][i].max(0.0);
        }
        tab[j][m + j] = 1.0;
        tab[j][rhs_col] = 1.0;
    }
    for i in 0..m {
        tab[n][i] = -needed[i].max(0.0);
    }

    const EPS: f64 = 1e-11;
    const MAX_PIVOTS: usize = 2000;

    for _ in 0..MAX_PIVOTS {
        // Bland's rule: first column with strictly negative reduced cost enters basis
        let Some(col) = tab[n][..m + n].iter().position(|&cost| cost < -EPS) else {
            break; // Optimal!
        };

        // Minimum ratio test (Bland's tie-break: smallest row index)
        let mut leave_row: Option<usize> = None;
        let mut min_ratio = f64::INFINITY;
        for (r, row) in tab.iter().enumerate().take(n) {
            let a = row[col];
            if a > EPS {
                let ratio = row[rhs_col] / a;
                if ratio < min_ratio - EPS {
                    min_ratio = ratio;
                    leave_row = Some(r);
                }
            }
        }
        let Some(piv_row) = leave_row else {
            break; // Unbounded dual -> primal infeasible (handled cleanly below)
        };

        // Pivot on (piv_row, col)
        let piv_val = tab[piv_row][col];
        for v in &mut tab[piv_row] {
            *v /= piv_val;
        }
        let piv_snapshot = tab[piv_row].clone();
        for (r, row) in tab.iter_mut().enumerate() {
            if r == piv_row {
                continue;
            }
            let factor = row[col];
            if factor.abs() <= 1e-15 {
                continue;
            }
            for (c, val) in row.iter_mut().enumerate() {
                *val -= factor * piv_snapshot[c];
            }
            row[col] = 0.0;
        }
    }

    // By strong LP duality, the primal optimal hours t_j are the final objective-row
    // coefficients of the dual slack variables s_j (columns m .. m+n).
    let mut hours = vec![0.0_f64; n];
    for j in 0..n {
        let h = tab[n][m + j];
        if h.is_finite() && h > 1e-8 {
            hours[j] = h;
        }
    }

    // Numerical feasibility guard: ensure every coverable seed meets >= needed[i]
    let mut scale = 1.0_f64;
    for i in 0..m {
        if needed[i] <= 0.0 {
            continue;
        }
        let produced: f64 = (0..n).map(|j| rates[j][i] * hours[j]).sum();
        if produced > 1e-9 && produced < needed[i] {
            scale = scale.max(needed[i] / produced);
        }
    }
    if scale > 1.0 && scale.is_finite() {
        for h in &mut hours {
            *h *= scale;
        }
    }

    hours
}

// ==================== Main Seed Finder Planner ====================

pub fn plan_seed_finder(
    catalog: &GameCatalog,
    req: &SeedFinderRequest,
    _cache: Option<&MicroBracketCache>,
    token: &SimJobToken,
) -> Result<SeedFinderReport, SimError> {
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    // Deduplicate & aggregate requested seed targets in deterministic order
    let mut requested_order: Vec<String> = Vec::new();
    let mut requested_qty: HashMap<String, u64> = HashMap::new();
    for t in &req.targets {
        if t.quantity == 0 || !catalog.items.contains_key(&t.item_id) {
            continue;
        }
        if !requested_qty.contains_key(&t.item_id) {
            requested_order.push(t.item_id.clone());
        }
        *requested_qty.entry(t.item_id.clone()).or_insert(0) += t.quantity;
    }

    if requested_order.is_empty() {
        return Ok(SeedFinderReport {
            total_hours: 0.0,
            naive_separate_hours: 0.0,
            hours_saved_by_bundling: 0.0,
            total_shop_gp_cost: 0.0,
            steps: Vec::new(),
            seed_summaries: Vec::new(),
            alternative_sources: Vec::new(),
        });
    }

    let profile = &req.profile;
    let lookup = catalog.acquisition_index.lookup();
    let min_thiev_thresh = req.min_thieving_success_chance.unwrap_or(0.0).clamp(0.0, 1.0);

    // Compute remaining needed quantity per seed (optionally subtracting current bank stock)
    let mut needed_qty: HashMap<String, u64> = HashMap::new();
    for sid in &requested_order {
        let req_q = requested_qty[sid];
        let bank_q = profile.owned_pool.bank_quantity(sid);
        let need = if req.use_bank_stock {
            req_q.saturating_sub(bank_q)
        } else {
            req_q
        };
        needed_qty.insert(sid.clone(), need);
    }

    let target_set: HashSet<String> = requested_order.iter().cloned().collect();
    let openable_map = build_openable_seed_ev_map(catalog, &target_set);
    let mut relevant_items: HashSet<String> = target_set.clone();
    relevant_items.extend(openable_map.keys().cloned());

    // 1. Optional instant GP Shop Purchases (if user enabled allow_shop_purchases)
    let mut shop_steps: Vec<SeedPlanStep> = Vec::new();
    let mut total_shop_gp_cost = 0.0_f64;
    let mut remaining_needed = needed_qty.clone();

    if req.allow_shop_purchases {
        for sid in &requested_order {
            let need = remaining_needed.get(sid).copied().unwrap_or(0);
            if need == 0 {
                continue;
            }
            // Find cheapest GP-only shop purchase directly yielding this seed (or pack containing it)
            let mut best_shop: Option<(f64, &mi2_data::ShopPurchase, f64, Option<String>)> = None;
            for sp in catalog.shop_purchases.values() {
                if !sp.costs.items.is_empty() {
                    continue;
                }
                let mut gp_cost = 0.0;
                let mut only_gp = true;
                for c in &sp.costs.currencies {
                    if is_gp_currency(&c.currency_id) {
                        gp_cost += c.quantity.max(0) as f64;
                    } else if c.quantity > 0 {
                        only_gp = false;
                        break;
                    }
                }
                if !only_gp || gp_cost <= 0.0 {
                    continue;
                }
                let req_status =
                    evaluate_requirements_with_lookup(&sp.requirements, profile, lookup);
                if !req.include_locked && !req_status.is_unlocked() {
                    continue;
                }
                // Check buy limit if finite (> 0)
                let bought = profile.shop_purchases.get(&sp.id).copied().unwrap_or(0) as i64;
                if sp.default_buy_limit > 0 && bought >= sp.default_buy_limit {
                    continue;
                }
                let mut ev_per_buy = 0.0_f64;
                let mut via: Option<String> = None;
                for it in &sp.provides.items {
                    let q = it.quantity.max(0) as f64;
                    if q <= 0.0 {
                        continue;
                    }
                    if it.item_id == *sid {
                        ev_per_buy += q;
                    } else if let Some((cname, evs)) = openable_map.get(&it.item_id)
                        && let Some(&ev) = evs.get(sid)
                    {
                        ev_per_buy += q * ev;
                        via = Some(cname.clone());
                    }
                }
                if ev_per_buy <= 1e-9 {
                    continue;
                }
                let cost_per_seed = gp_cost / ev_per_buy;
                if best_shop
                    .as_ref()
                    .is_none_or(|(best_c, _, _, _)| cost_per_seed < *best_c)
                {
                    best_shop = Some((cost_per_seed, sp, ev_per_buy, via));
                }
            }

            if let Some((_, sp, ev_per_buy, via)) = best_shop {
                let mut buys_needed = (need as f64 / ev_per_buy).ceil().max(1.0) as u64;
                let bought = profile.shop_purchases.get(&sp.id).copied().unwrap_or(0) as u64;
                if sp.default_buy_limit > 0 {
                    let avail = (sp.default_buy_limit as u64).saturating_sub(bought);
                    buys_needed = buys_needed.min(avail);
                }
                if buys_needed > 0 {
                    let gp_each: f64 = sp
                        .costs
                        .currencies
                        .iter()
                        .filter(|c| is_gp_currency(&c.currency_id))
                        .map(|c| c.quantity.max(0) as f64)
                        .sum();
                    let step_gp = gp_each * (buys_needed as f64);
                    total_shop_gp_cost += step_gp;

                    // Compute yields across ALL requested seeds (e.g. Herb Seed Pack yields multiple!)
                    let mut yields = Vec::new();
                    for rsid in &requested_order {
                        let mut per_buy = 0.0;
                        let mut rvia = via.clone();
                        for it in &sp.provides.items {
                            let q = it.quantity.max(0) as f64;
                            if it.item_id == *rsid {
                                per_buy += q;
                                rvia = None;
                            } else if let Some((cname, evs)) = openable_map.get(&it.item_id)
                                && let Some(&ev) = evs.get(rsid)
                            {
                                per_buy += q * ev;
                                rvia = Some(cname.clone());
                            }
                        }
                        if per_buy > 1e-9 {
                            let obtained = per_buy * (buys_needed as f64);
                            if let Some(rem) = remaining_needed.get_mut(rsid) {
                                *rem = rem.saturating_sub(obtained.floor() as u64);
                            }
                            let item = catalog.items.get(rsid);
                            yields.push(SeedYieldDetail {
                                item_id: rsid.clone(),
                                display_name: item
                                    .map_or_else(|| short_id(rsid).to_string(), |i| i.display_name.clone()),
                                icon: item.map_or_default(|i| i.icon.clone()),
                                rate_per_hr: 0.0,
                                expected_quantity: obtained,
                                via_container: rvia,
                            });
                        }
                    }

                    let req_status =
                        evaluate_requirements_with_lookup(&sp.requirements, profile, lookup);
                    shop_steps.push(SeedPlanStep {
                        activity_id: format!("shop:{}", sp.id),
                        activity_name: format!("Buy {}× {}", buys_needed, sp.display_name),
                        skill_id: "MelvorBase:Shop".to_string(),
                        skill_name: "Shop".to_string(),
                        icon: sp.icon.clone(),
                        target: None,
                        combat_target: None,
                        hours: 0.0,
                        is_shop_purchase: true,
                        shop_gp_cost: step_gp,
                        shop_purchases_count: buys_needed,
                        is_unlocked: req_status.is_unlocked(),
                        lock_reason: if req_status.is_unlocked() {
                            None
                        } else {
                            Some("Shop requirements not met".to_string())
                        },
                        safety_warning: None,
                        thieving_advisory: None,
                        yields,
                    });
                }
            }
        }
    }

    // 2. Discover candidate farming/combat/skilling activities that can yield ANY item in `relevant_items`
    enum RawCand {
        Skill {
            sa: SkillActionTarget,
            id: String,
            name: String,
            skill_id: String,
            icon: String,
            reqs: Vec<Requirement>,
        },
        Enemy {
            enemy_id: String,
            area_id: String,
            name: String,
            icon: String,
            reqs: Vec<Requirement>,
        },
        Dungeon {
            dungeon_id: String,
            name: String,
            icon: String,
            reqs: Vec<Requirement>,
        },
    }

    let mut raw_cands: Vec<RawCand> = Vec::new();
    let bird_nest_relevant = relevant_items.contains("MelvorBase:BirdNest")
        || relevant_items.contains("MelvorBase:EagleNest");

    // 2a. Woodcutting (direct tree seeds + Bird Nest / Eagle Nest!)
    for r in catalog.woodcutting_recipes.values() {
        let relevant = bird_nest_relevant
            || relevant_items.contains(&r.product.item_id)
            || r.random_products_per_hit
                .iter()
                .chain(r.random_products_per_cut.iter())
                .any(|p| relevant_items.contains(&p.item_id));
        if !relevant {
            continue;
        }
        raw_cands.push(RawCand::Skill {
            sa: SkillActionTarget::Woodcutting {
                recipe_id: r.id.clone(),
            },
            id: format!("wc:{}", r.id),
            name: r.display_name.clone(),
            skill_id: "MelvorBase:Woodcutting".to_string(),
            icon: r.icon.clone(),
            reqs: catalog.effective_woodcutting_recipe_requirements(r),
        });
    }

    // 2b. Thieving
    for r in catalog.thieving_recipes.values() {
        let relevant = r
            .common_drop_table
            .iter()
            .chain(r.rare_drop_table.iter())
            .chain(r.completion_drop_table.iter())
            .any(|d| relevant_items.contains(&d.item_id));
        if !relevant {
            continue;
        }
        raw_cands.push(RawCand::Skill {
            sa: SkillActionTarget::Thieving {
                recipe_id: r.id.clone(),
            },
            id: format!("thiev:{}", r.id),
            name: r.display_name.clone(),
            skill_id: "MelvorBase:Thieving".to_string(),
            icon: r.icon.clone(),
            reqs: catalog.effective_thieving_recipe_requirements(r),
        });
    }

    // 2c. Hunting (direct drops + SurveyFindings / EagleNest)
    let survey_relevant = relevant_items.contains("MelvorBase:SmallSurveyFindings")
        || relevant_items.contains("MelvorBase:MediumSurveyFindings")
        || relevant_items.contains("MelvorBase:LargeSurveyFindings")
        || relevant_items.contains("MelvorBase:EagleNest");
    for a in catalog.hunting_animals.values() {
        let relevant = survey_relevant
            || a.products
                .iter()
                .chain(a.surveying_products.iter())
                .any(|p| relevant_items.contains(&p.item_id));
        if !relevant {
            continue;
        }
        raw_cands.push(RawCand::Skill {
            sa: SkillActionTarget::Hunting {
                animal_id: a.id.clone(),
            },
            id: format!("hunt:{}", a.id),
            name: a.display_name.clone(),
            skill_id: "MelvorBase:Hunting".to_string(),
            icon: a.icon.clone(),
            reqs: catalog.effective_hunting_animal_requirements(a),
        });
    }

    // 2d. Fishing & Mining (in case any fish spot / rock drops a seed or seed container)
    for r in catalog.fishing_recipes.values() {
        let relevant = r
            .random_products
            .iter()
            .any(|p| relevant_items.contains(&p.item_id))
            || r.special_products
                .iter()
                .any(|p| relevant_items.contains(&p.item_id))
            || r.junk_item
                .as_ref()
                .is_some_and(|j| relevant_items.contains(j));
        if !relevant {
            continue;
        }
        raw_cands.push(RawCand::Skill {
            sa: SkillActionTarget::Fishing {
                recipe_id: r.id.clone(),
                priority_product_id: None,
            },
            id: format!("fish:{}", r.id),
            name: r.display_name.clone(),
            skill_id: "MelvorBase:Fishing".to_string(),
            icon: r.icon.clone(),
            reqs: catalog.effective_fishing_recipe_requirements(r),
        });
    }
    for r in catalog.mining_recipes.values() {
        let relevant = relevant_items.contains(&r.product.item_id)
            || r.random_products_per_hit
                .iter()
                .any(|p| relevant_items.contains(&p.item_id));
        if !relevant {
            continue;
        }
        raw_cands.push(RawCand::Skill {
            sa: SkillActionTarget::Mining {
                recipe_id: r.id.clone(),
            },
            id: format!("mine:{}", r.id),
            name: r.display_name.clone(),
            skill_id: "MelvorBase:Mining".to_string(),
            icon: r.icon.clone(),
            reqs: catalog.effective_mining_recipe_requirements(r),
        });
    }

    // 2e. Combat Enemies (deduped by enemy_id x area_id)
    let mut seen_enemy_area: HashSet<(String, String)> = HashSet::new();
    for area in catalog.combat_areas.values() {
        let area_reqs = catalog.effective_combat_area_requirements(area);
        for eid in &area.enemies {
            let Some(e) = catalog.enemies.get(eid) else {
                continue;
            };
            let relevant = e
                .drops
                .fixed_items
                .iter()
                .any(|d| relevant_items.contains(&d.item_id))
                || e.drops
                    .item_tables
                    .iter()
                    .any(|t| t.table.iter().any(|d| relevant_items.contains(&d.item_id)));
            if !relevant || !seen_enemy_area.insert((e.id.clone(), area.id.clone())) {
                continue;
            }
            let mut combined = area_reqs.clone();
            combined.extend(catalog.effective_enemy_requirements(e));
            raw_cands.push(RawCand::Enemy {
                enemy_id: e.id.clone(),
                area_id: area.id.clone(),
                name: format!("{} ({})", e.display_name, area.display_name),
                icon: e.icon.clone(),
                reqs: combined,
            });
        }
    }

    // 2f. Dungeons (e.g. Harvest Farm -> Harvest Farm Chest!)
    for d in catalog.dungeons.values() {
        let relevant = d
            .rewards
            .fixed_items
            .iter()
            .any(|i| relevant_items.contains(&i.item_id))
            || d.rewards
                .item_tables
                .iter()
                .any(|t| t.table.iter().any(|i| relevant_items.contains(&i.item_id)));
        if !relevant {
            continue;
        }
        raw_cands.push(RawCand::Dungeon {
            dungeon_id: d.id.clone(),
            name: d.display_name.clone(),
            icon: d.icon.clone(),
            reqs: catalog.effective_dungeon_requirements(d),
        });
    }

    // 3. Evaluate all candidate activities in parallel across CPU cores
    let combat_loadout = profile.loadout_for_skill("MelvorBase:Combat");
    let thiev_loadout = profile.loadout_for_skill("MelvorBase:Thieving");

    let evaluated: Vec<SeedSourceCandidate> = raw_cands
        .par_iter()
        .filter_map(|cand| {
            if token.is_cancelled() {
                return None;
            }
            match cand {
                RawCand::Skill {
                    sa,
                    id,
                    name,
                    skill_id,
                    icon,
                    reqs,
                } => {
                    let status = evaluate_requirements_with_lookup(reqs, profile, lookup);
                    let is_unlocked = status.is_unlocked();
                    if !req.include_locked && !is_unlocked {
                        return None;
                    }
                    let lock_reason = match status {
                        mi2_data::requirements::RequirementStatus::Unlocked => None,
                        mi2_data::requirements::RequirementStatus::Locked(reasons) => {
                            reasons.first().map(|u| u.description.clone())
                        }
                    };
                    let mut thieving_advisory = None;
                    if let SkillActionTarget::Thieving { recipe_id } = sa
                        && let Some(tr) = catalog.thieving_recipes.get(recipe_id)
                    {
                        let adv = evaluate_thieving_advisory(
                            catalog,
                            profile,
                            &thiev_loadout,
                            tr,
                            min_thiev_thresh,
                        );
                        if min_thiev_thresh > 0.0 && !adv.meets_threshold {
                            return None;
                        }
                        thieving_advisory = Some(adv);
                    }
                    let seed_rates = evaluate_skill_candidate(
                        catalog,
                        profile,
                        sa,
                        req.include_locked && !is_unlocked,
                        &target_set,
                        &openable_map,
                    );
                    if seed_rates.is_empty() {
                        return None;
                    }
                    let is_lethal = thieving_advisory
                        .as_ref()
                        .is_some_and(|a| a.lethal_oneshot_warning);
                    let safety_warning = if is_lethal {
                        Some("Thieving stun damage exceeds Auto-Eat safe threshold".to_string())
                    } else {
                        None
                    };
                    Some(SeedSourceCandidate {
                        activity_id: id.clone(),
                        activity_name: name.clone(),
                        skill_id: skill_id.clone(),
                        skill_name: skill_display_name(catalog, skill_id),
                        icon: icon.clone(),
                        target: Some(ChainTarget::SkillAction(sa.clone())),
                        combat_target: None,
                        is_unlocked,
                        lock_reason,
                        is_lethal,
                        safety_warning,
                        thieving_advisory,
                        seed_rates,
                    })
                }
                RawCand::Enemy {
                    enemy_id,
                    area_id,
                    name,
                    icon,
                    reqs,
                } => {
                    let status = evaluate_requirements_with_lookup(reqs, profile, lookup);
                    let is_unlocked = status.is_unlocked();
                    if !req.include_locked && !is_unlocked {
                        return None;
                    }
                    let lock_reason = match status {
                        mi2_data::requirements::RequirementStatus::Unlocked => None,
                        mi2_data::requirements::RequirementStatus::Locked(reasons) => {
                            reasons.first().map(|u| u.description.clone())
                        }
                    };
                    let sum = build_encounter_summary(
                        catalog,
                        profile,
                        &combat_loadout,
                        enemy_id,
                        Some(area_id.as_str()),
                        false,
                    )?;
                    let avg_hit =
                        0.5 * (sum.player_snapshot.min_hit + sum.player_effective_max_hit) as f64;
                    let crit_mult = 1.0
                        + sum.player_snapshot.crit_chance.clamp(0.0, 1.0)
                            * (sum.player_snapshot.crit_multiplier - 1.0).max(0.0);
                    let p_int_s = (sum.player_snapshot.attack_interval_ms / 1000.0).max(0.2);
                    let p_dps =
                        (sum.player_hit_chance.clamp(0.0, 1.0) * avg_hit * crit_mult) / p_int_s;
                    if p_dps <= 1e-6 {
                        return None;
                    }
                    let ehp =
                        (sum.enemy_snapshot.max_hitpoints + sum.enemy_snapshot.max_ward).max(1)
                            as f64;
                    let kill_s = (ehp / p_dps) + (sum.spawn_interval_ms / 1000.0).max(0.0);
                    let kph = 3600.0 / kill_s.max(0.2);
                    let items_per_hr = compute_analytical_combat_drops(
                        catalog,
                        profile,
                        &combat_loadout,
                        enemy_id,
                        area_id,
                        kph,
                    );
                    let seed_rates = project_items_to_seeds(&items_per_hr, &target_set, &openable_map);
                    if seed_rates.is_empty() {
                        return None;
                    }
                    let ct = CombatTarget::EnemyInArea {
                        enemy_id: enemy_id.clone(),
                        area_id: area_id.clone(),
                    };
                    Some(SeedSourceCandidate {
                        activity_id: format!("combat:{enemy_id}:{area_id}"),
                        activity_name: name.clone(),
                        skill_id: "MelvorBase:Combat".to_string(),
                        skill_name: "Combat".to_string(),
                        icon: icon.clone(),
                        target: Some(ChainTarget::Combat(ct.clone())),
                        combat_target: Some(ct),
                        is_unlocked,
                        lock_reason,
                        is_lethal: sum.lethal_oneshot_warning,
                        safety_warning: if sum.lethal_oneshot_warning {
                            Some(format!(
                                "Lethal one-shot risk ({} max hit vs {:.0} HP Auto-Eat)",
                                sum.enemy_worst_case_hit, sum.auto_eat_safe_max_hit
                            ))
                        } else {
                            None
                        },
                        thieving_advisory: None,
                        seed_rates,
                    })
                }
                RawCand::Dungeon {
                    dungeon_id,
                    name,
                    icon,
                    reqs,
                } => {
                    let status = evaluate_requirements_with_lookup(reqs, profile, lookup);
                    let is_unlocked = status.is_unlocked();
                    if !req.include_locked && !is_unlocked {
                        return None;
                    }
                    let lock_reason = match status {
                        mi2_data::requirements::RequirementStatus::Unlocked => None,
                        mi2_data::requirements::RequirementStatus::Locked(reasons) => {
                            reasons.first().map(|u| u.description.clone())
                        }
                    };
                    let dungeon = catalog.dungeons.get(dungeon_id)?;
                    let mut total_clear_s = 0.0_f64;
                    let mut any_lethal = false;
                    let mut worst_hit = 0_i64;
                    let mut worst_ae = 0.0_f64;
                    for wave in &dungeon.waves {
                        let total_weight: f64 = wave
                            .enemies
                            .iter()
                            .map(|we| we.weight.max(0.0))
                            .sum();
                        let uniform = total_weight <= 0.0;
                        let denom = if uniform {
                            wave.enemies.len().max(1) as f64
                        } else {
                            total_weight
                        };
                        let mut wave_avg_kill_s = 0.0_f64;
                        let mut any_valid = false;
                        for we in &wave.enemies {
                            let Some(sum) = build_encounter_summary(
                                catalog,
                                profile,
                                &combat_loadout,
                                &we.enemy_id,
                                Some(dungeon_id.as_str()),
                                false,
                            ) else {
                                continue;
                            };
                            let avg_hit =
                                0.5 * (sum.player_snapshot.min_hit + sum.player_effective_max_hit) as f64;
                            let crit_mult = 1.0
                                + sum.player_snapshot.crit_chance.clamp(0.0, 1.0)
                                    * (sum.player_snapshot.crit_multiplier - 1.0).max(0.0);
                            let p_int_s = (sum.player_snapshot.attack_interval_ms / 1000.0).max(0.2);
                            let p_dps =
                                (sum.player_hit_chance.clamp(0.0, 1.0) * avg_hit * crit_mult) / p_int_s;
                            if p_dps <= 1e-6 {
                                return None;
                            }
                            let ehp =
                                (sum.enemy_snapshot.max_hitpoints + sum.enemy_snapshot.max_ward).max(1)
                                    as f64;
                            let kill_s = (ehp / p_dps) + (sum.spawn_interval_ms / 1000.0).max(0.0);
                            let w = if uniform { 1.0 } else { we.weight.max(0.0) } / denom;
                            wave_avg_kill_s += kill_s * w;
                            any_valid = true;
                            if sum.lethal_oneshot_warning {
                                any_lethal = true;
                                if sum.enemy_worst_case_hit > worst_hit {
                                    worst_hit = sum.enemy_worst_case_hit;
                                    worst_ae = sum.auto_eat_safe_max_hit;
                                }
                            }
                        }
                        if !any_valid {
                            return None;
                        }
                        total_clear_s += wave_avg_kill_s * (wave.count.max(1) as f64);
                    }
                    if total_clear_s <= 0.2 {
                        return None;
                    }
                    let clears_per_hr = 3600.0 / total_clear_s;
                    let mut items_per_hr = drop_pool_expected_items(&dungeon.rewards);
                    for rate in items_per_hr.values_mut() {
                        *rate *= clears_per_hr;
                    }
                    let seed_rates = project_items_to_seeds(&items_per_hr, &target_set, &openable_map);
                    if seed_rates.is_empty() {
                        return None;
                    }
                    let ct = CombatTarget::Dungeon(dungeon_id.clone());
                    Some(SeedSourceCandidate {
                        activity_id: format!("dungeon:{dungeon_id}"),
                        activity_name: name.clone(),
                        skill_id: "MelvorBase:Combat".to_string(),
                        skill_name: "Dungeon".to_string(),
                        icon: icon.clone(),
                        target: Some(ChainTarget::Combat(ct.clone())),
                        combat_target: Some(ct),
                        is_unlocked,
                        lock_reason,
                        is_lethal: any_lethal,
                        safety_warning: if any_lethal {
                            Some(format!(
                                "Lethal dungeon boss/wave ({worst_hit} max hit vs {worst_ae:.0} HP Auto-Eat)"
                            ))
                        } else {
                            None
                        },
                        thieving_advisory: None,
                        seed_rates,
                    })
                }
            }
        })
        .collect();

    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    // Prefer safe candidates; only fall back to lethal candidates for seeds with NO safe source.
    let mut safe_covered_seeds: BTreeSet<String> = BTreeSet::new();
    for c in &evaluated {
        if !c.is_lethal {
            for sid in c.seed_rates.keys() {
                safe_covered_seeds.insert(sid.clone());
            }
        }
    }

    let solver_candidates: Vec<&SeedSourceCandidate> = evaluated
        .iter()
        .filter(|c| {
            !c.is_lethal
                || c.seed_rates
                    .keys()
                    .any(|sid| !safe_covered_seeds.contains(sid))
        })
        .collect();

    // 4. Identify which remaining-needed seeds are actually coverable by solver_candidates
    let coverable_seeds: Vec<String> = requested_order
        .iter()
        .filter(|sid| {
            remaining_needed.get(*sid).copied().unwrap_or(0) > 0
                && solver_candidates
                    .iter()
                    .any(|c| c.seed_rates.get(*sid).is_some_and(|(r, _)| *r > 1e-9))
        })
        .cloned()
        .collect();

    let needed_vec: Vec<f64> = coverable_seeds
        .iter()
        .map(|sid| remaining_needed[sid] as f64)
        .collect();

    let rate_matrix: Vec<Vec<f64>> = solver_candidates
        .iter()
        .map(|c| {
            coverable_seeds
                .iter()
                .map(|sid| c.seed_rates.get(sid).map_or(0.0, |(r, _)| *r))
                .collect()
        })
        .collect();

    // Solve exact global minimum-time covering LP!
    let optimal_hours = solve_min_time_covering_lp(&needed_vec, &rate_matrix);

    // Build final steps (Shop purchases first, then farming/combat steps sorted by hours descending)
    let mut steps: Vec<SeedPlanStep> = shop_steps;
    let mut total_hours = 0.0_f64;
    let mut obtained_by_seed: HashMap<String, f64> = HashMap::new();
    for st in &steps {
        for y in &st.yields {
            *obtained_by_seed.entry(y.item_id.clone()).or_insert(0.0) += y.expected_quantity;
        }
    }

    let mut active_steps: Vec<SeedPlanStep> = Vec::new();
    for (idx, &hours) in optimal_hours.iter().enumerate() {
        if hours <= 1e-6 {
            continue;
        }
        let cand = solver_candidates[idx];
        total_hours += hours;

        let mut yields: Vec<SeedYieldDetail> = Vec::new();
        for sid in &requested_order {
            if let Some(&(rate, ref via)) = cand.seed_rates.get(sid)
                && rate > 1e-9
            {
                let qty = rate * hours;
                *obtained_by_seed.entry(sid.clone()).or_insert(0.0) += qty;
                let item = catalog.items.get(sid);
                yields.push(SeedYieldDetail {
                    item_id: sid.clone(),
                    display_name: item
                        .map_or_else(|| short_id(sid).to_string(), |i| i.display_name.clone()),
                    icon: item.map_or_default(|i| i.icon.clone()),
                    rate_per_hr: rate,
                    expected_quantity: qty,
                    via_container: via.clone(),
                });
            }
        }
        yields.sort_by(|a, b| {
            b.expected_quantity
                .partial_cmp(&a.expected_quantity)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        active_steps.push(SeedPlanStep {
            activity_id: cand.activity_id.clone(),
            activity_name: cand.activity_name.clone(),
            skill_id: cand.skill_id.clone(),
            skill_name: cand.skill_name.clone(),
            icon: cand.icon.clone(),
            target: cand.target.clone(),
            combat_target: cand.combat_target.clone(),
            hours,
            is_shop_purchase: false,
            shop_gp_cost: 0.0,
            shop_purchases_count: 0,
            is_unlocked: cand.is_unlocked,
            lock_reason: cand.lock_reason.clone(),
            safety_warning: cand.safety_warning.clone(),
            thieving_advisory: cand.thieving_advisory.clone(),
            yields,
        });
    }
    active_steps.sort_by(|a, b| {
        b.hours
            .partial_cmp(&a.hours)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    steps.extend(active_steps);

    // 5. Build per-seed goal summaries & compute naive separate farming hours
    let mut naive_separate_hours = 0.0_f64;
    let mut seed_summaries: Vec<SeedGoalSummary> = Vec::with_capacity(requested_order.len());
    for sid in &requested_order {
        let req_q = requested_qty[sid];
        let bank_q = profile.owned_pool.bank_quantity(sid);
        let need_q = needed_qty[sid];
        let rem_after_shop = remaining_needed.get(sid).copied().unwrap_or(0);
        let item = catalog.items.get(sid);

        let mut best_single: Option<(&SeedSourceCandidate, f64)> = None;
        for cand in &solver_candidates {
            if let Some(&(rate, _)) = cand.seed_rates.get(sid)
                && rate > 1e-9
                && best_single.is_none_or(|(_, br)| rate > br)
            {
                best_single = Some((cand, rate));
            }
        }

        let (best_name, best_rate, best_hrs) = if let Some((cand, rate)) = best_single {
            let h = if rem_after_shop > 0 {
                rem_after_shop as f64 / rate
            } else {
                0.0
            };
            naive_separate_hours += h;
            (Some(cand.activity_name.clone()), rate, Some(h))
        } else {
            (None, 0.0, None)
        };

        let obtained = obtained_by_seed.get(sid).copied().unwrap_or(0.0);
        let unobtainable_reason = if need_q > 0 && obtained <= 1e-6 {
            Some(if min_thiev_thresh > 0.0 && !req.include_locked {
                "No currently unlocked source meets your Thieving min-success filter — try enabling 'Include Locked Sources' or lowering the Thieving filter.".to_string()
            } else if !req.include_locked {
                "No currently unlocked source drops this seed — enable 'Include Locked Sources' to preview future sources.".to_string()
            } else {
                "No active drop source found in catalog for this seed.".to_string()
            })
        } else {
            None
        };

        seed_summaries.push(SeedGoalSummary {
            item_id: sid.clone(),
            display_name: item
                .map_or_else(|| short_id(sid).to_string(), |i| i.display_name.clone()),
            icon: item.map_or_default(|i| i.icon.clone()),
            requested_quantity: req_q,
            bank_quantity: bank_q,
            needed_quantity: need_q,
            expected_obtained: obtained,
            best_single_source_name: best_name,
            best_single_source_rate_per_hr: best_rate,
            best_single_source_hours: best_hrs,
            unobtainable_reason,
        });
    }

    // 6. Top alternative candidate sources for comparison
    let mut ranked_alts: Vec<(f64, &SeedSourceCandidate)> = solver_candidates
        .iter()
        .map(|&c| {
            // Score by fraction of remaining seed demand satisfied per hour
            let score: f64 = requested_order
                .iter()
                .map(|sid| {
                    let need = needed_qty[sid].max(1) as f64;
                    c.seed_rates.get(sid).map_or(0.0, |(r, _)| r / need)
                })
                .sum();
            (score, c)
        })
        .collect();
    ranked_alts.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.activity_name.cmp(&b.1.activity_name))
    });

    let alternative_sources: Vec<SeedPlanStep> = ranked_alts
        .into_iter()
        .take(12)
        .map(|(_, cand)| {
            let mut yields: Vec<SeedYieldDetail> = requested_order
                .iter()
                .filter_map(|sid| {
                    let (rate, via) = cand.seed_rates.get(sid)?;
                    if *rate <= 1e-9 {
                        return None;
                    }
                    let item = catalog.items.get(sid);
                    Some(SeedYieldDetail {
                        item_id: sid.clone(),
                        display_name: item
                            .map_or_else(|| short_id(sid).to_string(), |i| i.display_name.clone()),
                        icon: item.map_or_default(|i| i.icon.clone()),
                        rate_per_hr: *rate,
                        expected_quantity: *rate, // per 1 hour reference
                        via_container: via.clone(),
                    })
                })
                .collect();
            yields.sort_by(|a, b| {
                b.rate_per_hr
                    .partial_cmp(&a.rate_per_hr)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            SeedPlanStep {
                activity_id: cand.activity_id.clone(),
                activity_name: cand.activity_name.clone(),
                skill_id: cand.skill_id.clone(),
                skill_name: cand.skill_name.clone(),
                icon: cand.icon.clone(),
                target: cand.target.clone(),
                combat_target: cand.combat_target.clone(),
                hours: 1.0,
                is_shop_purchase: false,
                shop_gp_cost: 0.0,
                shop_purchases_count: 0,
                is_unlocked: cand.is_unlocked,
                lock_reason: cand.lock_reason.clone(),
                safety_warning: cand.safety_warning.clone(),
                thieving_advisory: cand.thieving_advisory.clone(),
                yields,
            }
        })
        .collect();

    let hours_saved_by_bundling = (naive_separate_hours - total_hours).max(0.0);

    Ok(SeedFinderReport {
        total_hours,
        naive_separate_hours,
        hours_saved_by_bundling,
        total_shop_gp_cost,
        steps,
        seed_summaries,
        alternative_sources,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_simplex_finds_exact_minimum_time_multi_seed_cover() {
        // Need 100 Seed A and 100 Seed B:
        //  Activity 0 (Joint): 100 A/hr, 80 B/hr
        //  Activity 1 (Only A): 120 A/hr, 0 B/hr
        //  Activity 2 (Only B): 0 A/hr, 100 B/hr
        // Naive separate: 100/120 + 100/100 = 1.8333h
        // Optimal joint:
        //   1.0h of Activity 0 -> 100 A, 80 B, plus 0.2h of Activity 2 -> 20 B => 1.20h total!
        //   (Or 1.25h of Activity 0 alone -> 125 A, 100 B => 1.25h, slightly slower than 1.20h!)
        let needed = vec![100.0, 100.0];
        let rates = vec![
            vec![100.0, 80.0],
            vec![120.0, 0.0],
            vec![0.0, 100.0],
        ];
        let hours = solve_min_time_covering_lp(&needed, &rates);
        let total: f64 = hours.iter().sum();
        assert!(
            (total - 1.2).abs() < 1e-6,
            "Expected exact optimal 1.2h (1.0h joint + 0.2h B-only), got {total} ({hours:?})"
        );
        assert!((hours[0] - 1.0).abs() < 1e-6);
        assert!(hours[1].abs() < 1e-6);
        assert!((hours[2] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn dual_simplex_picks_single_joint_activity_when_strictly_dominant() {
        // Need 50 A, 50 B, 50 C:
        //  Activity 0 (Bird Nest): 100 A/hr, 100 B/hr, 100 C/hr -> 0.5h total!
        //  Activity 1..3 (Single): 120/hr each -> naive 1.25h total!
        let needed = vec![50.0, 50.0, 50.0];
        let rates = vec![
            vec![100.0, 100.0, 100.0],
            vec![120.0, 0.0, 0.0],
            vec![0.0, 120.0, 0.0],
            vec![0.0, 0.0, 120.0],
        ];
        let hours = solve_min_time_covering_lp(&needed, &rates);
        let total: f64 = hours.iter().sum();
        assert!(
            (total - 0.5).abs() < 1e-6,
            "Expected 0.5h joint Bird Nest, got {total} ({hours:?})"
        );
    }

    #[test]
    fn live_catalog_seed_finder_lists_all_seeds_and_bundles_multi_seed_request() {
        let Some(home) = std::env::var_os("HOME") else { return };
        let cache_path = std::path::PathBuf::from(home)
            .join(".cache/melvor-idle-2-calc/MelvorBase.json");
        if !cache_path.exists() {
            return;
        }
        let raw_json = std::fs::read_to_string(&cache_path).expect("read cached MelvorBase.json");
        let catalog = mi2_data::load_catalog_from_str(
            &raw_json,
            "MelvorBase",
            std::collections::HashMap::new(),
        )
        .expect("parse MelvorBase.json");

        let mut profile = PlayerProfile::default();
        for sid in catalog.skills.keys() {
            profile.set_skill_level(sid, 99);
        }
        profile
            .owned_pool
            .bank_quantities
            .insert("MelvorBase:PotatoSeed".to_string(), 15);

        let seeds = list_farming_seeds(&catalog, &profile);
        assert!(
            seeds.len() >= 40,
            "Expected >= 40 plantable seeds in MelvorBase, got {}",
            seeds.len()
        );
        // Ensure bank quantity was populated on PotatoSeed
        let potato = seeds
            .iter()
            .find(|s| s.item_id == "MelvorBase:PotatoSeed")
            .expect("PotatoSeed in catalog");
        assert_eq!(potato.bank_quantity, 15);

        let req = SeedFinderRequest {
            profile,
            targets: vec![
                SeedTargetQty {
                    item_id: "MelvorBase:PotatoSeed".to_string(),
                    quantity: 50,
                },
                SeedTargetQty {
                    item_id: "MelvorBase:OnionSeed".to_string(),
                    quantity: 50,
                },
                SeedTargetQty {
                    item_id: "MelvorBase:OakTreeSeed".to_string(),
                    quantity: 25,
                },
                SeedTargetQty {
                    item_id: "MelvorBase:SourweedHerbSeed".to_string(),
                    quantity: 20,
                },
            ],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked: true,
            min_thieving_success_chance: None,
        };
        let token = SimJobToken::new();
        let report = plan_seed_finder(&catalog, &req, None, &token).expect("plan_seed_finder ok");

        assert!(report.total_hours > 0.0, "total_hours should be > 0");
        assert!(
            report.total_hours <= report.naive_separate_hours + 1e-6,
            "LP optimal {:.4}h should not exceed naive separate {:.4}h",
            report.total_hours,
            report.naive_separate_hours
        );
        assert!(
            report.hours_saved_by_bundling > 0.0,
            "Expected bundling to save time across overlapping seeds, saved={:.4}h (steps: {:?})",
            report.hours_saved_by_bundling,
            report
                .steps
                .iter()
                .map(|s| (&s.activity_name, s.hours))
                .collect::<Vec<_>>()
        );
        assert_eq!(report.seed_summaries.len(), 4);
        for s in &report.seed_summaries {
            if s.item_id == "MelvorBase:PotatoSeed" {
                assert_eq!(s.requested_quantity, 50);
                assert_eq!(s.bank_quantity, 15);
                assert_eq!(s.needed_quantity, 35);
            }
            assert!(
                s.expected_obtained + 1e-3 >= s.needed_quantity as f64,
                "Seed {} expected_obtained {:.3} < needed {}",
                s.item_id,
                s.expected_obtained,
                s.needed_quantity
            );
        }
    }
}
