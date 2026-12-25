//! A kill deposits food into the same inventory that Auto-Eat reads.
//! Resolve an encounter's costs against *previous* drops first, then make
//! its rewards available. Inventory users need the remaining debits and
//! credits, while combat telemetry reports the gross amounts.
use super::tick::{CombatSessionState, EncounterSample};
use super::{CombatTrialOutcome, SlayerTaskOutcome};
use mi2_data::GameCatalog;
use mi2_data::profile::DepletionMode;
use std::collections::BTreeMap;

type Items = BTreeMap<String, u64>;

fn spend(items: &mut Items, id: &str, qty: u64) {
    if let Some(n) = items.get_mut(id) {
        *n = n.saturating_sub(qty);
        if *n == 0 {
            items.remove(id);
        }
    }
}

pub(super) fn settle_costs(
    session: &mut CombatSessionState,
    sample: &mut EncounterSample,
    prior: &mut Items,
    reused: &mut Items,
) -> bool {
    let selected = session.base_loadout.food.as_ref().filter(|f| f.enabled);
    let emptied = selected.is_some_and(|f| {
        f.depletion_mode == DepletionMode::Deplete && session.auto_eat.food_remaining == 0
    });
    if let Some(food) = selected {
        let id = &food.item_id;
        if let Some(&available) = prior.get(id) {
            // The peak is measured before preservation. Only actual
            // inventory debits remove a serving from the loot balance.
            sample.food_required = sample.food_required.saturating_sub(available);
            spend(&mut sample.required_items, id, available);
            let used = sample.food_consumed.min(available);
            if used > 0 {
                *reused.entry(id.clone()).or_default() += used;
                spend(prior, id, used);
                spend(&mut sample.items_consumed, id, used);
                sample.food_consumed -= used;
            }
        }
    }
    emptied
}

/// Zero-clone variant returning `(emptied, eff_food_required, eff_food_consumed, avail_deduct, used_deduct)`.
pub(super) fn settle_costs_borrowed(
    session: &CombatSessionState,
    sample: &EncounterSample,
    prior: &mut Items,
    reused: &mut Items,
) -> (bool, u64, u64, u64, u64) {
    let selected = session.base_loadout.food.as_ref().filter(|f| f.enabled);
    let emptied = selected.is_some_and(|f| {
        f.depletion_mode == DepletionMode::Deplete && session.auto_eat.food_remaining == 0
    });
    if let Some(food) = selected {
        let id = &food.item_id;
        if let Some(&available) = prior.get(id) {
            let eff_req = sample.food_required.saturating_sub(available);
            let used = sample.food_consumed.min(available);
            if used > 0 {
                if let Some(entry) = reused.get_mut(id.as_str()) {
                    *entry += used;
                } else {
                    reused.insert(id.clone(), used);
                }
                spend(prior, id, used);
            }
            return (
                emptied,
                eff_req,
                sample.food_consumed - used,
                available,
                used,
            );
        }
    }
    (emptied, sample.food_required, sample.food_consumed, 0, 0)
}

pub(super) fn deposit_loot(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    sample: &EncounterSample,
) {
    deposit_loot_items(catalog, session, &sample.items_looted);
}

pub(super) fn deposit_loot_items(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    items_looted: &Items,
) {
    // Each direct or resampled encounter deposits its own rolled loot.
    // Dungeon rewards enter once, after the last wave. Slayer may later
    // switch to a different food that has already dropped.
    for (id, &qty) in items_looted {
        if qty == 0 {
            continue;
        }
        // Any item looted during the trial must never have its stock overwritten
        // by a late per-enemy `quantity_override` on a subsequent Slayer kit switch.
        if !session.initialized_override_items.contains(id) {
            session.initialized_override_items.insert(id.clone());
        }
        if !catalog
            .items
            .get(id)
            .is_some_and(|i| i.capabilities.food.is_some())
        {
            continue;
        }
        let current = session
            .base_loadout
            .food
            .as_ref()
            .filter(|f| f.enabled && f.item_id == *id);
        let active = current.is_some_and(|f| f.depletion_mode == DepletionMode::Deplete);
        let total = session.stock_of(id).saturating_add(qty);
        session.sync_pool_stock(id, total);
        if active {
            session.auto_eat.food_remaining = total;
            if !session.mask.food_active {
                session.mask.food_active = true;
                session.invalidate_loadout_snapshots();
            }
        }
    }
}

pub(super) fn settle(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    sample: &mut EncounterSample,
    prior: &mut Items,
    reused: &mut Items,
) -> bool {
    let emptied = settle_costs(session, sample, prior, reused);
    deposit_loot(catalog, session, sample);
    emptied
}

fn restore(reused: &Items, looted: &mut Items, consumed: &mut u64) {
    for (id, &qty) in reused {
        *looted.entry(id.clone()).or_default() += qty;
        *consumed += qty;
    }
}

impl CombatTrialOutcome {
    pub(super) fn restore_food_totals(&mut self) {
        restore(
            &self.food_from_loot,
            &mut self.items_looted,
            &mut self.food_consumed,
        );
        for (id, qty) in &self.food_from_loot {
            *self.food_consumed_by_item.entry(id.clone()).or_default() += qty;
        }
    }

    pub(crate) fn starting_food_spent(&self) -> u64 {
        self.food_consumed
            .saturating_sub(self.food_from_loot.values().sum())
    }

    pub(crate) fn gross_food_consumed(&self) -> u64 {
        self.food_consumed.saturating_add(self.reused_food_consumed)
    }

    /// Resolve per-item charges using tracked food/ammo identities when present
    /// (preserving per-enemy Slayer overrides and weapon-as-ammunition items),
    /// falling back to the loadout only when item identities are absent.
    pub(crate) fn charges(
        &self,
        catalog: &GameCatalog,
        loadout: &mi2_data::profile::SkillLoadout,
    ) -> Items {
        let mut costs = self.consumables_consumed.clone();
        for (id, &qty) in &self.runes_consumed {
            *costs.entry(id.clone()).or_default() += qty;
        }
        let fallback_ammo = (self.ammo_consumed_by_item.is_empty() && self.ammo_consumed > 0)
            .then(|| super::resolved_loadout_ammo_id(catalog, loadout))
            .flatten();
        for (items, total, fallback) in [
            (
                &self.food_consumed_by_item,
                self.food_consumed,
                loadout.food.as_ref().map(|f| f.item_id.as_str()),
            ),
            (
                &self.ammo_consumed_by_item,
                self.ammo_consumed,
                fallback_ammo.as_deref(),
            ),
        ] {
            if items.is_empty()
                && total > 0
                && let Some(id) = fallback
            {
                *costs.entry(id.to_owned()).or_default() += total;
            }
            for (id, &qty) in items {
                *costs.entry(id.clone()).or_default() += qty;
            }
        }
        costs
    }

    /// Cancel both sides of an internal transfer before settling an order.
    pub(crate) fn into_inventory(mut self) -> Self {
        for (id, qty) in std::mem::take(&mut self.food_from_loot) {
            spend(&mut self.items_looted, &id, qty);
            spend(&mut self.food_consumed_by_item, &id, qty);
            self.food_consumed = self.food_consumed.saturating_sub(qty);
            self.reused_food_consumed = self.reused_food_consumed.saturating_add(qty);
        }
        self
    }
}

impl SlayerTaskOutcome {
    pub(super) fn restore_food_totals(&mut self) {
        restore(
            &self.food_from_loot,
            &mut self.items_looted,
            &mut self.food_consumed,
        );
        for (id, qty) in &self.food_from_loot {
            *self.food_consumed_by_item.entry(id.clone()).or_default() += qty;
        }
    }

    pub(crate) fn gross_food_consumed(&self) -> u64 {
        self.food_consumed.saturating_add(self.reused_food_consumed)
    }

    /// A master can switch loadouts between enemies. Use each item's
    /// actual price. The fallback is only for totals without item IDs.
    pub(crate) fn charges(&self, food: Option<&str>, ammo: Option<&str>) -> Items {
        let mut costs = self.consumables_consumed.clone();
        for (id, &qty) in &self.runes_consumed {
            *costs.entry(id.clone()).or_default() += qty;
        }
        for (items, total, fallback) in [
            (&self.food_consumed_by_item, self.food_consumed, food),
            (&self.ammo_consumed_by_item, self.ammo_consumed, ammo),
        ] {
            if items.is_empty()
                && total > 0
                && let Some(id) = fallback
            {
                *costs.entry(id.to_owned()).or_default() += total;
            }
            for (id, &qty) in items {
                *costs.entry(id.clone()).or_default() += qty;
            }
        }
        costs
    }

    pub(crate) fn into_inventory(mut self) -> Self {
        for (id, qty) in std::mem::take(&mut self.food_from_loot) {
            spend(&mut self.items_looted, &id, qty);
            spend(&mut self.food_consumed_by_item, &id, qty);
            self.food_consumed = self.food_consumed.saturating_sub(qty);
            self.reused_food_consumed = self.reused_food_consumed.saturating_add(qty);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::profile::{ConsumableSlotConfig, PlayerProfile, SkillLoadout};
    use mi2_data::{
        ComponentModifier, FoodCapability, Item, ItemCapabilities, ModifierBundle, StatKey,
    };

    #[test]
    fn slayer_projection_preserves_per_item_food_ammo_and_gross_telemetry() {
        let catalog = GameCatalog::default();
        let sl = SlayerTaskOutcome {
            master_id: "test:Master".into(),
            food_consumed: 4,
            food_consumed_by_item: BTreeMap::from([("food:A".into(), 1), ("food:B".into(), 3)]),
            ammo_consumed: 2,
            ammo_consumed_by_item: BTreeMap::from([("ammo:B".into(), 2)]),
            items_looted: BTreeMap::from([("food:B".into(), 5)]),
            food_from_loot: BTreeMap::from([("food:B".into(), 2)]),
            ..Default::default()
        };
        let proj = super::super::project_slayer_outcome(sl);
        assert_eq!(proj.food_consumed_by_item["food:A"], 1);
        assert_eq!(proj.food_consumed_by_item["food:B"], 3);
        assert_eq!(proj.ammo_consumed_by_item["ammo:B"], 2);
        let inv = proj.into_inventory();
        assert_eq!(inv.reused_food_consumed, 2);
        assert_eq!(inv.gross_food_consumed(), 4);
        assert_eq!(inv.food_consumed, 2);
        assert_eq!(inv.items_looted["food:B"], 3);
        let kit = SkillLoadout {
            food: Some(ConsumableSlotConfig::new("food:A", DepletionMode::Deplete)),
            ..Default::default()
        };
        let charges = inv.charges(&catalog, &kit);
        assert_eq!(charges.get("food:A").copied(), Some(1));
        assert_eq!(charges.get("food:B").copied(), Some(1));
        assert_eq!(charges.get("ammo:B").copied(), Some(2));
        // Even with default food unset, food:B is still charged.
        assert_eq!(
            inv.charges(&catalog, &SkillLoadout::default())
                .get("food:B")
                .copied(),
            Some(1)
        );
    }

    #[test]
    fn slayer_food_reward_requirement_respects_prior_food_drops() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "food:B".into(),
            Item {
                id: "food:B".into(),
                display_name: "Food B".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 50,
                },
                capabilities: ItemCapabilities {
                    food: Some(FoodCapability {
                        base_healing: 50,
                        bonuses_component: None,
                        bonuses: Some(ModifierBundle {
                            global: Vec::new(),
                            component: vec![
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:SlayerTasks".into(),
                                        name: "PercentRerollCost".into(),
                                    },
                                    value: -10.0,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:SlayerTasks".into(),
                                        name: "PercentRewardCurrency".into(),
                                    },
                                    value: 10.0,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                            ],
                            ..Default::default()
                        }),
                    }),
                    ..Default::default()
                },
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        catalog.enemies.insert(
            "enemy:Test".into(),
            mi2_data::Enemy {
                id: "enemy:Test".into(),
                display_name: "Test Enemy".into(),
                icon: String::new(),
                levels: BTreeMap::new(),
                stats: mi2_data::CombatStatsBlock::default(),
                damage_type: None,
                element: None,
                stances: Vec::new(),
                drops: mi2_data::DropPool::default(),
                attacks: Vec::new(),
                passives: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                ignore_completion: false,
            },
        );
        let profile = PlayerProfile::default();
        let default_kit = SkillLoadout {
            food: Some(ConsumableSlotConfig::new("food:B", DepletionMode::Deplete)),
            ..Default::default()
        };
        let cfg = super::super::CombatSimConfig::default();
        let empty = BTreeMap::new();
        let prior_loot = BTreeMap::from([("food:B".into(), 5u64)]);

        // Master stats: zero prior loot requires 1, positive prior loot requires 0.
        let mut req_items = BTreeMap::new();
        let mut req_food = BTreeMap::new();
        let mut req_prayer = 0;
        super::super::tick::record_slayer_master_stat_requirements(
            &catalog,
            &profile,
            &default_kit,
            &cfg,
            &mut req_items,
            &mut req_prayer,
            &empty,
            0,
            &mut req_food,
            &empty,
            &empty,
        );
        assert_eq!(req_items.get("food:B").copied().unwrap_or(0), 1);
        assert_eq!(req_food.get("food:B").copied().unwrap_or(0), 1);

        let mut req_items = BTreeMap::new();
        let mut req_food = BTreeMap::new();
        let mut req_prayer = 0;
        super::super::tick::record_slayer_master_stat_requirements(
            &catalog,
            &profile,
            &default_kit,
            &cfg,
            &mut req_items,
            &mut req_prayer,
            &empty,
            0,
            &mut req_food,
            &empty,
            &prior_loot,
        );
        assert_eq!(req_items.get("food:B").copied().unwrap_or(0), 0);
        assert_eq!(req_food.get("food:B").copied().unwrap_or(0), 0);

        // Kill-reward stats: zero prior loot requires 1, positive prior loot requires 0.
        let mut session = CombatSessionState::new(&catalog, &profile, &default_kit, 100, &cfg);
        let enemy = &catalog.enemies["enemy:Test"];
        let snap =
            session.get_or_build_snapshot(&catalog, enemy, "MelvorBase:Stab", None, false, &cfg);
        let mut req_items = BTreeMap::new();
        let mut req_food = BTreeMap::new();
        let mut req_prayer = 0;
        super::super::tick::record_slayer_kill_reward_requirements(
            &snap,
            &mut req_items,
            &mut req_prayer,
            &empty,
            0,
            &mut req_food,
            &empty,
            &empty,
        );
        assert_eq!(req_items.get("food:B").copied().unwrap_or(0), 1);
        assert_eq!(req_food.get("food:B").copied().unwrap_or(0), 1);

        let mut req_items = BTreeMap::new();
        let mut req_food = BTreeMap::new();
        let mut req_prayer = 0;
        super::super::tick::record_slayer_kill_reward_requirements(
            &snap,
            &mut req_items,
            &mut req_prayer,
            &empty,
            0,
            &mut req_food,
            &empty,
            &prior_loot,
        );
        assert_eq!(req_items.get("food:B").copied().unwrap_or(0), 0);
        assert_eq!(req_food.get("food:B").copied().unwrap_or(0), 0);
    }

    #[test]
    fn charges_falls_back_to_loadout_food_and_ammo_when_per_item_maps_empty() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "ammo:FallbackArrow".into(),
            Item {
                id: "ammo:FallbackArrow".into(),
                display_name: "Fallback Arrow".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        let outcome = super::super::CombatTrialOutcome {
            food_consumed: 7,
            ammo_consumed: 11,
            ..Default::default()
        };
        let loadout = SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "food:Fallback",
                DepletionMode::Deplete,
            )),
            ammo: Some(ConsumableSlotConfig::new(
                "ammo:FallbackArrow",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        let charges = outcome.charges(&catalog, &loadout);
        assert_eq!(charges.get("food:Fallback").copied(), Some(7));
        assert_eq!(charges.get("ammo:FallbackArrow").copied(), Some(11));
    }
}
