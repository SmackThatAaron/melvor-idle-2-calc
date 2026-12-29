//! One schedule evaluation owns its wallet, reserved stock and shop counts.
//! A candidate and its baseline always start from independent copies.
use super::*;

/// A separate, finite-stock experiment, before any of this block's purchases.
/// Hours include the time until the next check-in when prep ends offline.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockSupplyPlan {
    pub mean: ScheduleStock,
    pub recommended: ScheduleStock,
    pub available: ScheduleStock,
    /// Actual bank starts after orders, separate from the prepared holdout.
    #[serde(default)]
    pub stocked_starts: usize,
    #[serde(default)]
    pub replay_trials: usize,
    pub covered: usize,
    pub trials: usize,
    pub meets_target: bool,
    pub lethal_hit: bool,
    pub deaths: usize,
    #[serde(default)]
    pub calibration_deaths: usize,
    /// Currency payments and bank withdrawals in the separate preparation quote.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub prep_spent: ScheduleStock,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_spent: ScheduleStock,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_prep_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prep_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_prep_hours: Option<f64>,
    pub warnings: Vec<String>,
}

impl BlockSupplyPlan {
    pub(super) fn check_starts(&mut self, catalog: &GameCatalog, ledgers: &Ledgers) {
        if self.trials == 0 || self.recommended.is_empty() {
            return;
        }
        self.replay_trials = ledgers.lane.len();
        let ready: Vec<_> = ledgers
            .states
            .iter()
            .map(|state| {
                self.recommended.iter().all(|(id, &n)| {
                    let have = if id == PRAYER_POINTS_CURRENCY
                        || is_gp_currency(id)
                        || catalog.currencies.contains_key(id)
                        || state.profile.owned_pool.currencies.contains_key(id)
                    {
                        state.available_currency(id)
                    } else {
                        state.inventory.get(id).copied().unwrap_or_default()
                    };
                    have >= n
                })
            })
            .collect();
        self.stocked_starts = ledgers.lane.iter().filter(|&&i| ready[i]).count();
    }
}

#[derive(Clone)]
pub(super) struct CycleState {
    pub profile: PlayerProfile,
    pub inventory: ScheduleStock,
    /// Ordinary (non-quantity) equipment lost on an unprotected death with no spare
    /// replacement in `inventory`. Stripped from subsequent block loadouts until a
    /// replacement copy is produced/acquired.
    pub lost_equipment: BTreeSet<String>,
    pub orders: Vec<ShopOrder>,
    pub trade_value: f64,
    pub passive: production::Production,
}

impl CycleState {
    pub fn new(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        steps: &[ScheduleStepCandidate],
        preview_locked: bool,
    ) -> Self {
        let mut inventory = (*profile.owned_pool.bank_quantities).clone();
        inventory.extend(
            profile
                .owned_pool
                .consumable_quantities
                .iter()
                .map(|(k, &v)| (k.clone(), v)),
        );
        let mut profile = profile.clone();
        for step in steps {
            for kit in fight::enemy_kits(catalog, &profile, &step.target, preview_locked) {
                apply_loadout_inventory_overrides(&mut inventory, kit);
            }
        }
        seed_inventory_from_loadout_overrides(&mut inventory, steps);
        for kit in profile.slayer_preferences.enemy_loadouts.values_mut() {
            clear_loadout_quantity_overrides(kit);
        }
        Self {
            profile,
            inventory,
            lost_equipment: BTreeSet::new(),
            orders: Vec::new(),
            trade_value: 0.,
            passive: Default::default(),
        }
    }

    pub fn sync_balances(&mut self) {
        let pool = &mut self.profile.owned_pool;
        let shared = mi2_data::profile::Shared::new(self.inventory.clone());
        pool.bank_quantities = shared.clone();
        pool.consumable_quantities = shared;
    }

    pub fn available_currency(&self, id: &str) -> u64 {
        self.profile.owned_pool.currency(id).max(0) as u64
    }

    pub fn spend(&mut self, costs: &ScheduleStock) {
        for (id, n) in costs {
            let left = self.available_currency(id).saturating_sub(*n);
            self.profile.owned_pool.set_currency(id, left as i64);
        }
    }
}

/// One draw owns its actual integer balances. Identical histories share a
/// state until a random drop, charge or preservation outcome splits them.
#[derive(Clone)]
pub(super) struct Ledgers {
    pub states: Vec<CycleState>,
    pub lane: Vec<usize>,
}

impl Ledgers {
    pub fn new(start: CycleState, trials: usize) -> Self {
        Self {
            states: vec![start],
            lane: vec![0; trials.max(1)],
        }
    }
    pub fn trial(&self, t: usize) -> &CycleState {
        &self.states[self.lane[t]]
    }
    pub fn mean_trade_value(&self) -> f64 {
        self.lane
            .iter()
            .map(|&i| self.states[i].trade_value)
            .sum::<f64>()
            / self.lane.len() as f64
    }
    pub fn advance(&mut self, changes: Vec<BalanceChange>) {
        debug_assert_eq!(self.lane.len(), changes.len());
        let mut first = vec![Vec::<usize>::new(); self.states.len()];
        for (t, change) in changes.iter().enumerate() {
            let parent = self.lane[t];
            let group = &mut first[parent];
            if let Some(&other) = group.iter().find(|&&other| changes[other] == *change) {
                self.lane[t] = self.lane[other];
                continue;
            }
            if !group.is_empty() {
                self.lane[t] = self.states.len();
                self.states.push(self.states[parent].clone());
            }
            group.push(t);
        }
        // Do this after forking so a child never inherits its sibling's work.
        for t in first.into_iter().flatten() {
            changes[t].apply(&mut self.states[self.lane[t]]);
        }
    }
    pub fn orders(mut self) -> Vec<ShopOrder> {
        // A concrete receipt must come from a single possible sequence.
        self.states.swap_remove(0).orders
    }
}

#[derive(Default, Clone, PartialEq)]
pub(super) struct BalanceChange {
    pub final_hp: Option<f64>,
    pub final_hunting_survey_blocked: Option<bool>,
    pub bonuses: Vec<crate::skills::BonusUpdate>,
    pub slayer_task: Option<crate::combat::SlayerTaskUpdate>,
    items: BTreeMap<String, i128>,
    currencies: BTreeMap<String, i128>,
    lost_equipment: BTreeMap<String, u64>,
}
impl BalanceChange {
    pub fn produce(&mut self, id: &str, n: u64) {
        *self.items.entry(id.into()).or_default() += i128::from(n);
    }
    pub fn use_item(&mut self, id: &str, n: u64) {
        *self.items.entry(id.into()).or_default() -= i128::from(n);
    }
    pub fn lose_equipment(&mut self, id: &str, n: u64) {
        *self.lost_equipment.entry(id.into()).or_default() += n;
    }
    pub fn earn(&mut self, id: &str, n: u64) {
        *self.currencies.entry(id.into()).or_default() += i128::from(n);
    }
    pub fn charge(&mut self, id: &str, n: u64) {
        *self.currencies.entry(id.into()).or_default() -= i128::from(n);
    }
    fn apply(&self, state: &mut CycleState) {
        if let Some(hp) = self.final_hp {
            state.profile.current_hp = Some(hp);
        }
        if let Some(blocked) = self.final_hunting_survey_blocked {
            state.profile.hunting_survey_blocked = blocked;
        }
        for bonus in &self.bonuses {
            bonus.apply(&mut state.profile);
        }
        if let Some(task) = &self.slayer_task {
            task.apply(&mut state.profile);
        }
        for (id, delta) in &self.items {
            let n = i128::from(state.inventory.get(id).copied().unwrap_or(0)) + delta;
            if n <= 0 {
                state.inventory.remove(id);
            } else {
                state
                    .inventory
                    .insert(id.clone(), n.min(i128::from(u64::MAX)) as u64);
            }
        }
        for (id, &lost_qty) in &self.lost_equipment {
            if lost_qty == 0 {
                continue;
            }
            let spares = state.inventory.get(id).copied().unwrap_or(0);
            if spares >= lost_qty {
                let rem = spares - lost_qty;
                if rem == 0 {
                    state.inventory.remove(id);
                } else {
                    state.inventory.insert(id.clone(), rem);
                }
            } else {
                state.inventory.remove(id);
                state.lost_equipment.insert(id.clone());
            }
        }
        // If a previously lost equipment item is newly acquired in a later block,
        // consume 1 copy from inventory to re-equip it.
        for (id, delta) in &self.items {
            if *delta > 0
                && !self.lost_equipment.contains_key(id)
                && state.lost_equipment.contains(id)
                && let Some(&have) = state.inventory.get(id)
                && have >= 1
            {
                if have == 1 {
                    state.inventory.remove(id);
                } else {
                    state.inventory.insert(id.clone(), have - 1);
                }
                state.lost_equipment.remove(id);
            }
        }
        for (id, delta) in &self.currencies {
            let n = i128::from(state.available_currency(id)) + delta;
            state
                .profile
                .owned_pool
                .set_currency(id, n.clamp(0, i128::from(i64::MAX)) as i64);
        }
    }
}

/// Keep all simultaneous demands under the same trial index, including zeros.
#[derive(Default)]
pub(super) struct DemandRows {
    pub rows: Vec<ScheduleStock>,
    ingredients: BTreeSet<String>,
    currencies: BTreeSet<String>,
    fee_currencies: BTreeSet<String>,
    runes: BTreeSet<String>,
    // Required at action start but still in stock after the last action.
    remaining: BTreeMap<String, u128>,
}

impl DemandRows {
    pub fn skill(
        &mut self,
        catalog: &GameCatalog,
        out: &crate::skills::SkillTrialOutcome,
        setup: &SkillLoadout,
    ) {
        use crate::stock::{add, skill_consumables, skill_costs};
        let mut costs = skill_costs(out);
        for (id, &peak) in &out.preserved_cost_peaks {
            let paid = out
                .ingredients_consumed
                .get(id)
                .or_else(|| out.currency_spent.get(id))
                .copied()
                .unwrap_or(0);
            *self.remaining.entry(id.clone()).or_default() += u128::from(peak.saturating_sub(paid));
        }
        let consumables = skill_consumables(out, setup);
        for (id, &peak) in &consumables {
            let paid = out.consumables_consumed.get(id).copied().unwrap_or(0);
            *self.remaining.entry(id.clone()).or_default() += u128::from(peak.saturating_sub(paid));
        }
        self.ingredients.extend(costs.keys().cloned());
        self.currencies.extend(out.currency_spent.keys().cloned());
        self.currencies.extend(
            out.preserved_cost_peaks
                .keys()
                .filter(|id| is_gp_currency(id) || catalog.currencies.contains_key(*id))
                .cloned(),
        );
        add(&mut costs, &consumables);
        self.rows.push(costs);
    }

    pub fn combat(
        &mut self,
        mut paid: ScheduleStock,
        held: ScheduleStock,
        fee_deficits: ScheduleStock,
        runes: BTreeSet<String>,
    ) {
        self.runes.extend(runes);
        for (id, n) in held {
            *self.remaining.entry(id.clone()).or_default() += u128::from(n);
            let cost = paid.entry(id).or_default();
            *cost = cost.saturating_add(n);
        }
        for (id, n) in fee_deficits {
            if n > 0 {
                self.currencies.insert(id.clone());
                self.fee_currencies.insert(id.clone());
                let cost = paid.entry(id).or_default();
                *cost = cost.saturating_add(n);
            }
        }
        self.rows.push(paid);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn describe(
        &self,
        catalog: &GameCatalog,
        ledgers: &Ledgers,
        setup: &SkillLoadout,
        step: &ScheduleStepCandidate,
        block: usize,
        hours: f64,
        preview_locked: bool,
    ) -> (Vec<BlockStockRequirement>, Vec<String>) {
        let mut requirements = Vec::new();
        let mut warnings = Vec::new();
        let ids: BTreeSet<_> = self.rows.iter().flat_map(|r| r.keys()).collect();
        for id in ids {
            let quantities: Vec<_> = self
                .rows
                .iter()
                .map(|r| r.get(id).copied().unwrap_or(0) as f64)
                .collect();
            let dist = compute_distribution_summary(&quantities);
            let surplus =
                self.remaining.get(id).copied().unwrap_or(0) as f64 / self.rows.len() as f64;
            let currency = self.currencies.contains(id);
            let ingredient = self.ingredients.contains(id);
            let prof = &ledgers.states[0].profile;
            let kit_uses_rune = |kit: &SkillLoadout| -> bool {
                crate::combat::resolved_loadout_spell_id(catalog, Some(prof), kit, preview_locked)
                    .as_deref()
                    .and_then(|sid| catalog.magic_spells.get(sid))
                    .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == *id))
                    || kit
                        .magic_imbuement
                        .as_deref()
                        .and_then(|iid| catalog.imbuements.get(iid))
                        .is_some_and(|im| im.rune_costs.iter().any(|rc| rc.item_id == *id))
            };
            let known_rune = self.runes.contains(id)
                || kit_uses_rune(setup)
                || fight::enemy_kits(catalog, prof, &step.target, preview_locked)
                    .any(kit_uses_rune);
            let is_finite_on = |kit: &SkillLoadout| -> bool {
                let mut norm = kit.clone();
                normalize_self_sustain_to_deplete(&mut norm);
                is_step_deplete_item_with_unlocks(catalog, Some(prof), &norm, id, preview_locked)
                    || (known_rune
                        && norm.rune_depletion_mode == DepletionMode::Deplete
                        && kit_uses_rune(&norm))
            };
            let kit = fight::enemy_kits(catalog, prof, &step.target, preview_locked)
                .find(|kit| is_finite_on(kit))
                .unwrap_or(setup);
            let finite = ingredient || self.fee_currencies.contains(id) || is_finite_on(kit);
            let kind_kit = if is_finite_on(kit) {
                kit
            } else {
                fight::enemy_kits(catalog, prof, &step.target, preview_locked)
                    .find(|k| {
                        k.food.as_ref().is_some_and(|c| c.item_id == *id)
                            || k.potion.as_ref().is_some_and(|c| c.item_id == *id)
                            || k.bait.as_ref().is_some_and(|c| c.item_id == *id)
                            || k.trap.as_ref().is_some_and(|c| c.item_id == *id)
                            || resolved_ammo_item_id(catalog, k).as_deref() == Some(id.as_str())
                            || kit_uses_rune(k)
                    })
                    .unwrap_or(setup)
            };
            let mut available = 0.;
            // Demand and available stock belong to the same draw. Taking
            // the difference of their separate percentiles loses that link.
            let gaps: Vec<_> = quantities
                .iter()
                .enumerate()
                .map(|(t, required)| {
                    let state = ledgers.trial(t);
                    let held = if currency || id == PRAYER_POINTS_CURRENCY {
                        state.available_currency(id)
                    } else {
                        state.inventory.get(id).copied().unwrap_or(0)
                    } as f64;
                    available += held;
                    (required - held).max(0.)
                })
                .collect();
            available /= quantities.len() as f64;
            let shortfall = if finite {
                compute_distribution_summary(&gaps).p90
            } else {
                0.
            };
            let kind = if currency {
                "Currency"
            } else if ingredient {
                "Input"
            } else {
                consumable_kind_label(
                    catalog,
                    Some(prof),
                    kind_kit,
                    id,
                    known_rune,
                    preview_locked,
                )
            };
            let name = item_display_name(catalog, id);
            if shortfall > 1e-6 {
                warnings.push(format!(
                    "Block {} ({hours:.1}h) {} needs {:.0} {name} at P90. {available:.2} available on average, {:.0} short.",
                    block + 1, step.activity_label, dist.p90.ceil(), shortfall.ceil(),
                ));
            }
            requirements.push(BlockStockRequirement {
                item_id: id.clone(),
                display_name: name,
                kind: kind.into(),
                assumed_supply: !finite,
                mean_consumed: (dist.mean - surplus).max(0.),
                mean_needed: dist.mean,
                p90_needed: dist.p90,
                available_at_block_start: available,
                p90_shortfall: shortfall,
                has_p90_shortfall: shortfall > 1e-6,
            });
        }
        (requirements, warnings)
    }
}
