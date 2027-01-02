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
            let kit_uses_rune = |prof: &PlayerProfile, kit: &SkillLoadout| -> bool {
                matches!(&step.target, ChainTarget::Combat(_))
                    && (crate::combat::resolved_loadout_spell_id(
                        catalog,
                        Some(prof),
                        kit,
                        preview_locked,
                    )
                    .as_deref()
                    .and_then(|sid| catalog.magic_spells.get(sid))
                    .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == *id))
                        || kit
                            .magic_imbuement
                            .as_deref()
                            .and_then(|iid| catalog.imbuements.get(iid))
                            .is_some_and(|im| im.rune_costs.iter().any(|rc| rc.item_id == *id)))
            };
            let state_eval: Vec<(bool, bool)> = ledgers
                .states
                .iter()
                .map(|st| {
                    let prof = &st.profile;
                    let known_rune = self.runes.contains(id)
                        || kit_uses_rune(prof, setup)
                        || fight::enemy_kits(catalog, prof, &step.target, preview_locked)
                            .any(|k| kit_uses_rune(prof, k));
                    let is_finite_on = |kit: &SkillLoadout| -> bool {
                        let mut norm = kit.clone();
                        normalize_self_sustain_to_deplete(&mut norm);
                        is_step_deplete_item_with_unlocks(
                            catalog,
                            Some(prof),
                            &norm,
                            id,
                            preview_locked,
                        ) || (known_rune
                            && norm.rune_depletion_mode == DepletionMode::Deplete
                            && kit_uses_rune(prof, &norm))
                    };
                    let kit = fight::enemy_kits(catalog, prof, &step.target, preview_locked)
                        .find(|kit| is_finite_on(kit))
                        .unwrap_or(setup);
                    let finite =
                        ingredient || self.fee_currencies.contains(id) || is_finite_on(kit);
                    (known_rune, finite)
                })
                .collect();
            let mut any_known_rune = self.runes.contains(id);
            let mut any_finite = ingredient || self.fee_currencies.contains(id);
            let mut available = 0.;
            // Demand and available stock belong to the same draw. Taking
            // the difference of their separate percentiles loses that link.
            let gaps: Vec<_> = quantities
                .iter()
                .enumerate()
                .map(|(t, required)| {
                    let state_idx = ledgers.lane[t];
                    let state = &ledgers.states[state_idx];
                    let (lane_rune, lane_finite) = state_eval[state_idx];
                    any_known_rune |= lane_rune;
                    any_finite |= lane_finite;
                    let held = if currency || id == PRAYER_POINTS_CURRENCY {
                        state.available_currency(id)
                    } else {
                        state.inventory.get(id).copied().unwrap_or(0)
                    } as f64;
                    available += held;
                    if lane_finite {
                        (required - held).max(0.)
                    } else {
                        0.
                    }
                })
                .collect();
            available /= quantities.len() as f64;
            let shortfall = if any_finite {
                compute_distribution_summary(&gaps).p90
            } else {
                0.
            };
            let kind = if currency {
                "Currency"
            } else if ingredient {
                "Input"
            } else {
                let mut chosen: Option<(&PlayerProfile, &SkillLoadout)> = None;
                for &state_idx in &ledgers.lane {
                    let prof = &ledgers.states[state_idx].profile;
                    let (lane_rune, lane_finite) = state_eval[state_idx];
                    if lane_finite {
                        let kit = fight::enemy_kits(catalog, prof, &step.target, preview_locked)
                            .find(|kit| {
                                let mut norm = (*kit).clone();
                                normalize_self_sustain_to_deplete(&mut norm);
                                is_step_deplete_item_with_unlocks(
                                    catalog,
                                    Some(prof),
                                    &norm,
                                    id,
                                    preview_locked,
                                ) || (lane_rune
                                    && norm.rune_depletion_mode == DepletionMode::Deplete
                                    && kit_uses_rune(prof, &norm))
                            })
                            .unwrap_or(setup);
                        chosen = Some((prof, kit));
                        break;
                    }
                }
                let (kind_prof, kind_kit) = chosen.unwrap_or_else(|| {
                    for &state_idx in &ledgers.lane {
                        let prof = &ledgers.states[state_idx].profile;
                        if let Some(k) =
                            fight::enemy_kits(catalog, prof, &step.target, preview_locked).find(
                                |k| {
                                    k.food.as_ref().is_some_and(|c| c.item_id == *id)
                                        || k.potion.as_ref().is_some_and(|c| c.item_id == *id)
                                        || k.bait.as_ref().is_some_and(|c| c.item_id == *id)
                                        || k.trap.as_ref().is_some_and(|c| c.item_id == *id)
                                        || resolved_ammo_item_id(catalog, k).as_deref()
                                            == Some(id.as_str())
                                        || kit_uses_rune(prof, k)
                                },
                            )
                        {
                            return (prof, k);
                        }
                        if kit_uses_rune(prof, setup) {
                            return (prof, setup);
                        }
                    }
                    (&ledgers.states[0].profile, setup)
                });
                consumable_kind_label(
                    catalog,
                    Some(kind_prof),
                    kind_kit,
                    id,
                    any_known_rune,
                    preview_locked,
                    matches!(&step.target, ChainTarget::Combat(_)),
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
                assumed_supply: !any_finite,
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

#[cfg(test)]
mod wave4_lane_unlock_tests {
    use super::*;
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{
        AttackStance, CombatStatsBlock, EquipmentCapability, EquipmentSlot, Item,
        ItemCapabilities, ItemQty, MagicSpell, SpellBook, WeaponType,
    };

    #[test]
    fn demand_rows_describe_checks_spell_rune_unlocks_per_lane_profile() {
        let mut catalog = GameCatalog::default();
        catalog.equipment_slots.insert(
            "MelvorBase:Weapon".into(),
            EquipmentSlot {
                id: "MelvorBase:Weapon".into(),
                display_name: "Weapon".into(),
                fits_type: "MelvorBase:Weapon".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.weapon_types.insert(
            "MelvorBase:Wand".into(),
            WeaponType {
                id: "MelvorBase:Wand".into(),
                display_name: "Wand".into(),
                stances: vec!["MelvorBase:Magic".into()],
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Magic".into(),
            AttackStance {
                id: "MelvorBase:Magic".into(),
                display_name: "Magic".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Magic".into(),
                accuracy_stat: "MelvorBase:MagicAccuracy".into(),
                evasion_stat: "MelvorBase:MagicEvasion".into(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
        let mut wand = Item {
            id: "test:Wand".into(),
            display_name: "Wand".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 10,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec![],
                    can_equip_quantity: false,
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    requirements: vec![],
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(mi2_data::WeaponCapability {
                    weapon_type: "MelvorBase:Wand".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Air".into()],
                    required_ammo_type: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        };
        let rune = Item {
            id: "test:ChaosRune".into(),
            display_name: "Chaos Rune".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 5,
            },
            capabilities: ItemCapabilities::default(),
            bank_tags: vec![],
            ignore_completion: false,
        };
        wand.id = "test:Wand".into();
        catalog.items.insert(wand.id.clone(), wand);
        catalog.items.insert(rune.id.clone(), rune);
        catalog.spell_books.insert(
            "test:Book".into(),
            SpellBook {
                id: "test:Book".into(),
                display_name: "Book".into(),
                icon: String::new(),
                requirements: vec![],
            },
        );
        catalog.magic_spells.insert(
            "test:HighSpell".into(),
            MagicSpell {
                id: "test:HighSpell".into(),
                display_name: "High Spell".into(),
                icon: String::new(),
                book: "test:Book".into(),
                element: "MelvorBase:Air".into(),
                stats: CombatStatsBlock::default(),
                rune_costs: vec![ItemQty {
                    item_id: "test:ChaosRune".into(),
                    quantity: 2,
                }],
                unlock_requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: "MelvorBase:Magic".into(),
                        level: 50,
                    },
                }],
                attack_override: None,
            },
        );

        let mut setup = SkillLoadout::default();
        setup
            .equipment
            .insert("MelvorBase:Weapon".into(), "test:Wand".into());
        setup.attack_stance = Some("MelvorBase:Magic".into());
        setup.magic_spell = Some("test:HighSpell".into());
        setup.rune_depletion_mode = DepletionMode::Deplete;

        // Lane 0: Magic level 1 (spell locked). Lane 1: Magic level 50 (spell unlocked, 0 runes).
        let mut p_locked = PlayerProfile::default();
        p_locked.set_skill_level("MelvorBase:Magic", 1);
        let mut p_unlocked = PlayerProfile::default();
        p_unlocked.set_skill_level("MelvorBase:Magic", 50);

        let step = ScheduleStepCandidate {
            node_path_key: "combat:dummy".into(),
            item_id: "dummy".into(),
            activity_label: "Dummy".into(),
            target: ChainTarget::Combat(CombatTarget::Enemy("dummy".into())),
            loadout: setup.clone(),
            is_input_bounded: true,
        };
        let s0 = CycleState::new(&catalog, &p_locked, std::slice::from_ref(&step), false);
        let s1 = CycleState::new(&catalog, &p_unlocked, std::slice::from_ref(&step), false);
        let ledgers = Ledgers {
            states: vec![s0, s1],
            lane: vec![0, 1],
        };

        let mut rows = DemandRows::default();
        // Lane 0 didn't unlock the spell -> 0 rune demand; Lane 1 unlocked it -> 20 rune demand.
        rows.rows.push(BTreeMap::new());
        rows.rows
            .push(BTreeMap::from([("test:ChaosRune".to_string(), 20u64)]));

        let (reqs, _warnings) =
            rows.describe(&catalog, &ledgers, &setup, &step, 0, 1.0, false);
        let rune_req = reqs
            .iter()
            .find(|r| r.item_id == "test:ChaosRune")
            .expect("rune requirement row");
        assert!(
            !rune_req.assumed_supply,
            "lane 1 unlocked HighSpell so ChaosRune must be finite, not assumed_supply"
        );
        assert_eq!(rune_req.kind, "Rune");
        assert!(
            rune_req.p90_shortfall > 0.0,
            "lane 1 shortfall must be reported even when lane 0 has spell locked"
        );
    }
}
