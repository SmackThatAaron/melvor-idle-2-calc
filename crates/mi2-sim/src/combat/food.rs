//! A kill deposits food into the same inventory that Auto-Eat reads.
//! Resolve an encounter's costs against *previous* drops first, then make
//! its rewards available. Inventory users need the remaining debits and
//! credits, while combat telemetry reports the gross amounts.
use super::tick::{CombatSessionState, EncounterSample};
use super::{CombatTrialOutcome, SlayerTaskOutcome};
use mi2_data::profile::DepletionMode;
use mi2_data::{GameCatalog, Item};
use rustc_hash::FxHashSet;
use std::collections::BTreeMap;

type Items = BTreeMap<String, u64>;

#[derive(Clone, Copy)]
pub(super) enum LootKind {
    Food,
    Rune,
    Other,
}

/// Precomputed O(1) lookup for items referenced as spell or imbuement rune costs,
/// avoiding O(spells + imbuements) linear scans on every encounter loot drop and
/// required-item check.
pub(super) struct ReusableRunes<'a> {
    spell_or_imbuement_runes: FxHashSet<&'a str>,
}

impl<'a> ReusableRunes<'a> {
    pub(super) fn new(catalog: &'a GameCatalog) -> Self {
        let mut set = FxHashSet::default();
        for spell in catalog.magic_spells.values() {
            for iq in &spell.rune_costs {
                set.insert(iq.item_id.as_str());
            }
        }
        for imb in catalog.imbuements.values() {
            for iq in &imb.rune_costs {
                set.insert(iq.item_id.as_str());
            }
        }
        Self {
            spell_or_imbuement_runes: set,
        }
    }

    #[inline]
    fn is_reusable_with_item(&self, item: Option<&Item>, item_id: &str) -> bool {
        if self.spell_or_imbuement_runes.contains(item_id) {
            return true;
        }
        item.is_some_and(|i| i.bank_tags.iter().any(|t| t.bank_tag.contains("Rune")))
    }

    #[inline]
    fn is_reusable(&self, catalog: &GameCatalog, item_id: &str) -> bool {
        if self.spell_or_imbuement_runes.contains(item_id) {
            return true;
        }
        catalog
            .items
            .get(item_id)
            .is_some_and(|i| i.bank_tags.iter().any(|t| t.bank_tag.contains("Rune")))
    }
}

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

pub(super) fn settle_rune_costs(
    catalog: &GameCatalog,
    runes: &ReusableRunes<'_>,
    sample: &mut EncounterSample,
    prior: &mut Items,
    reused: &mut Items,
) {
    if prior.is_empty() {
        return;
    }
    // Offset `required_items` for every reusable rune present in `prior` before
    // debiting consumed quantities so preserved casts (0 consumed, >0 required)
    // do not overstate peak starting stock.
    let mut required_runes: Vec<(String, u64)> = Vec::new();
    for id in sample.required_items.keys() {
        if let Some(&avail) = prior.get(id.as_str()).filter(|&&a| a > 0)
            && runes.is_reusable(catalog, id)
        {
            required_runes.push((id.clone(), avail));
        }
    }
    for (id, available) in required_runes {
        spend(&mut sample.required_items, &id, available);
    }

    if sample.runes_consumed.is_empty() {
        return;
    }
    let mut depleted_keys = Vec::new();
    for (id, consumed) in &mut sample.runes_consumed {
        if *consumed == 0 {
            continue;
        }
        if let Some(&available) = prior.get(id.as_str()) {
            let used = (*consumed).min(available);
            if used > 0 {
                *reused.entry(id.clone()).or_default() += used;
                spend(prior, id, used);
                spend(&mut sample.items_consumed, id, used);
                *consumed -= used;
                if *consumed == 0 {
                    depleted_keys.push(id.clone());
                }
            }
        }
    }
    for id in depleted_keys {
        sample.runes_consumed.remove(&id);
    }
}

/// Zero-clone variant returning `(rune_id, avail_deduct, used_deduct)` entries for looted runes
/// reused during a cached encounter.
pub(super) fn settle_rune_costs_borrowed(
    catalog: &GameCatalog,
    runes: &ReusableRunes<'_>,
    sample: &EncounterSample,
    prior: &mut Items,
    reused: &mut Items,
) -> Vec<(String, u64, u64)> {
    if prior.is_empty() || (sample.runes_consumed.is_empty() && sample.required_items.is_empty()) {
        return Vec::new();
    }
    let mut deducts = Vec::new();
    let mut seen: Option<std::collections::BTreeSet<&str>> = None;
    for (id, &consumed) in &sample.runes_consumed {
        if let Some(&available) = prior.get(id.as_str()).filter(|&&a| a > 0) {
            seen.get_or_insert_with(Default::default)
                .insert(id.as_str());
            let used = consumed.min(available);
            if used > 0 {
                *reused.entry(id.clone()).or_default() += used;
                spend(prior, id, used);
            }
            deducts.push((id.clone(), available, used));
        }
    }
    for id in sample.required_items.keys() {
        if seen.as_ref().is_some_and(|s| s.contains(id.as_str())) {
            continue;
        }
        if let Some(&available) = prior.get(id.as_str()).filter(|&&a| a > 0)
            && runes.is_reusable(catalog, id)
        {
            let consumed = sample.runes_consumed.get(id).copied().unwrap_or(0);
            let used = consumed.min(available);
            if used > 0 {
                *reused.entry(id.clone()).or_default() += used;
                spend(prior, id, used);
            }
            deducts.push((id.clone(), available, used));
        }
    }
    deducts
}

pub(super) fn deposit_loot(
    catalog: &GameCatalog,
    runes: &ReusableRunes<'_>,
    session: &mut CombatSessionState,
    sample: &EncounterSample,
) {
    deposit_loot_items(catalog, runes, session, &sample.items_looted);
}

pub(super) fn deposit_loot_items(
    catalog: &GameCatalog,
    runes: &ReusableRunes<'_>,
    session: &mut CombatSessionState,
    items_looted: &Items,
) {
    // Each direct or resampled encounter deposits its own rolled loot.
    // Dungeon rewards enter once, after the last wave. Slayer may later
    // switch to a different food or spell loadout that uses items already dropped.
    for (id, &qty) in items_looted {
        if qty == 0 {
            continue;
        }
        // Only the catalog classification is invariant. Current food, stock and
        // Slayer loadouts are still resolved on every deposit. Register even
        // ordinary loot before a later per-enemy override can replace it.
        let kind = if let Some(&kind) = session.loot_kinds.get(id.as_str()) {
            kind
        } else {
            session.initialized_override_items.insert(id.clone());
            let item = catalog.items.get(id);
            let kind = if item.is_some_and(|i| i.capabilities.food.is_some()) {
                LootKind::Food
            } else if runes.is_reusable_with_item(item, id) {
                LootKind::Rune
            } else {
                LootKind::Other
            };
            session.loot_kinds.insert(id.clone(), kind);
            kind
        };
        if matches!(kind, LootKind::Food) {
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
            continue;
        }
        // Per DLL `CombatLootComponent.ProvideDrops` -> `Inventory.AddQuantity` +
        // `MagicSpellsComponent.TryConsumeAttackRuneCosts`: looted runes immediately fund
        // subsequent casts in the same combat session.
        if matches!(kind, LootKind::Rune) {
            let total = session.stock_of(id).saturating_add(qty);
            session.sync_pool_stock(id, total);
        }
    }
}

pub(super) fn settle(
    catalog: &GameCatalog,
    runes: &ReusableRunes<'_>,
    session: &mut CombatSessionState,
    sample: &mut EncounterSample,
    prior: &mut Items,
    reused_food: &mut Items,
    reused_runes: &mut Items,
) -> bool {
    let emptied = settle_costs(session, sample, prior, reused_food);
    settle_rune_costs(catalog, runes, sample, prior, reused_runes);
    deposit_loot(catalog, runes, session, sample);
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
        for (id, &qty) in &self.runes_from_loot {
            *self.items_looted.entry(id.clone()).or_default() += qty;
            *self.runes_consumed.entry(id.clone()).or_default() += qty;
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
        for (id, qty) in std::mem::take(&mut self.runes_from_loot) {
            spend(&mut self.items_looted, &id, qty);
            spend(&mut self.runes_consumed, &id, qty);
            *self.reused_runes_consumed.entry(id).or_default() += qty;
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
        for (id, &qty) in &self.runes_from_loot {
            *self.items_looted.entry(id.clone()).or_default() += qty;
            *self.runes_consumed.entry(id.clone()).or_default() += qty;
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
        for (id, qty) in std::mem::take(&mut self.runes_from_loot) {
            spend(&mut self.items_looted, &id, qty);
            spend(&mut self.runes_consumed, &id, qty);
            *self.reused_runes_consumed.entry(id).or_default() += qty;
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

    fn catalog_with_food() -> GameCatalog {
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
        catalog
    }

    #[test]
    fn repeated_food_loot_tracks_loadout_changes_and_blocks_late_overrides() {
        let catalog = catalog_with_food();
        let runes = ReusableRunes::new(&catalog);
        let mut session = CombatSessionState::new(
            &catalog,
            &PlayerProfile::default(),
            &SkillLoadout::default(),
            100,
            &Default::default(),
        );
        let drops = BTreeMap::from([("food:B".into(), 2u64)]);
        deposit_loot_items(&catalog, &runes, &mut session, &drops);
        assert_eq!(session.stock_of("food:B"), 2);
        assert!(!session.mask.food_active);

        // A new Slayer kit equips this food after the first drop.
        let mut slot = ConsumableSlotConfig::new("food:B", DepletionMode::Deplete);
        slot.quantity_override = Some(99);
        session.seed_override_stock_once(&slot);
        assert_eq!(session.stock_of("food:B"), 2);
        session.base_loadout.food = Some(slot);
        deposit_loot_items(&catalog, &runes, &mut session, &drops);
        assert_eq!(session.stock_of("food:B"), 4);
        assert_eq!(session.auto_eat.food_remaining, 4);
        assert!(session.mask.food_active);
    }

    #[test]
    fn slayer_food_reward_requirement_respects_prior_food_drops() {
        let mut catalog = catalog_with_food();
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

    #[test]
    fn preserved_rune_cast_after_loot_offsets_peak_required_items() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "MelvorBase:AirRune".into(),
            Item {
                id: "MelvorBase:AirRune".into(),
                display_name: "Air Rune".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities::default(),
                bank_tags: vec![mi2_data::ItemBankTag {
                    bank_tag: "MelvorBase:Rune".into(),
                    is_product: false,
                    is_ingredient: false,
                }],
                ignore_completion: false,
            },
        );
        let runes = ReusableRunes::new(&catalog);
        // Encounter 1 spent 2 AirRunes (prior consumed = 2) and looted 2 AirRunes (prior = 2).
        // Encounter 2 preserved the cast (runes_consumed empty, required_items = 2).
        let mut prior = BTreeMap::from([("MelvorBase:AirRune".to_string(), 2u64)]);
        let mut reused = BTreeMap::new();
        let mut sample = EncounterSample::default();
        sample.required_items.insert("MelvorBase:AirRune".into(), 2);
        settle_rune_costs(&catalog, &runes, &mut sample, &mut prior, &mut reused);
        assert_eq!(
            sample
                .required_items
                .get("MelvorBase:AirRune")
                .copied()
                .unwrap_or(0),
            0,
            "Preserved cast after looting 2 AirRunes must offset required_items to 0 (peak stays 2, not 4)"
        );
        assert_eq!(prior.get("MelvorBase:AirRune").copied(), Some(2));
        assert!(reused.is_empty());

        // Borrowed path must likewise emit an avail_deduct = 2, used_deduct = 0 entry.
        let mut prior_b = BTreeMap::from([("MelvorBase:AirRune".to_string(), 2u64)]);
        let mut reused_b = BTreeMap::new();
        let mut sample_b = EncounterSample::default();
        sample_b
            .required_items
            .insert("MelvorBase:AirRune".into(), 2);
        let deducts =
            settle_rune_costs_borrowed(&catalog, &runes, &sample_b, &mut prior_b, &mut reused_b);
        assert_eq!(deducts, vec![("MelvorBase:AirRune".to_string(), 2, 0)]);
    }

    #[test]
    fn reusable_runes_matches_spells_imbuements_tags_and_fast_path_settlement() {
        let mut catalog = GameCatalog::default();
        let mk_item = |id: &str, tags: Vec<&str>| Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities::default(),
            bank_tags: tags
                .into_iter()
                .map(|t| mi2_data::ItemBankTag {
                    bank_tag: t.into(),
                    is_product: false,
                    is_ingredient: false,
                })
                .collect(),
            ignore_completion: false,
        };
        catalog.items.insert(
            "test:TagRune".into(),
            mk_item("test:TagRune", vec!["MelvorBase:Rune"]),
        );
        catalog
            .items
            .insert("test:SpellRune".into(), mk_item("test:SpellRune", vec![]));
        catalog
            .items
            .insert("test:ImbueRune".into(), mk_item("test:ImbueRune", vec![]));
        catalog.items.insert(
            "test:PlainOre".into(),
            mk_item("test:PlainOre", vec!["MelvorBase:Ore"]),
        );
        catalog.magic_spells.insert(
            "test:Spell".into(),
            mi2_data::MagicSpell {
                id: "test:Spell".into(),
                display_name: "Spell".into(),
                icon: String::new(),
                book: "test:Book".into(),
                element: "MelvorBase:Air".into(),
                stats: mi2_data::CombatStatsBlock::default(),
                rune_costs: vec![mi2_data::ItemQty {
                    item_id: "test:SpellRune".into(),
                    quantity: 3,
                }],
                unlock_requirements: vec![],
                attack_override: None,
            },
        );
        catalog.imbuements.insert(
            "test:Imbue".into(),
            mi2_data::Imbuement {
                id: "test:Imbue".into(),
                display_name: "Imbue".into(),
                icon: String::new(),
                element: "MelvorBase:Air".into(),
                rune_costs: vec![mi2_data::ItemQty {
                    item_id: "test:ImbueRune".into(),
                    quantity: 2,
                }],
                unlock_requirements: vec![],
                bonuses: None,
            },
        );

        let runes = ReusableRunes::new(&catalog);
        assert!(runes.is_reusable(&catalog, "test:TagRune"));
        assert!(runes.is_reusable(&catalog, "test:SpellRune"));
        assert!(runes.is_reusable(&catalog, "test:ImbueRune"));
        assert!(!runes.is_reusable(&catalog, "test:PlainOre"));
        assert!(!runes.is_reusable(&catalog, "test:UnknownItem"));

        let mut session = CombatSessionState::new(
            &catalog,
            &PlayerProfile::default(),
            &SkillLoadout::default(),
            100,
            &Default::default(),
        );
        let drops = catalog.items.keys().map(|id| (id.clone(), 2u64)).collect();
        for expected in [2, 4] {
            deposit_loot_items(&catalog, &runes, &mut session, &drops);
            for id in ["test:SpellRune", "test:ImbueRune", "test:TagRune"] {
                assert_eq!(session.stock_of(id), expected);
            }
            assert_eq!(session.stock_of("test:PlainOre"), 0);
            assert!(session.initialized_override_items.contains("test:PlainOre"));
        }

        // Empty prior fast-path must leave sample untouched and return empty deducts.
        let mut prior = BTreeMap::new();
        let mut reused = BTreeMap::new();
        let mut sample = EncounterSample::default();
        sample.runes_consumed.insert("test:SpellRune".into(), 3);
        sample.required_items.insert("test:SpellRune".into(), 3);
        sample.required_items.insert("test:PlainOre".into(), 5);
        let before = sample.clone();
        settle_rune_costs(&catalog, &runes, &mut sample, &mut prior, &mut reused);
        assert_eq!(sample.runes_consumed, before.runes_consumed);
        assert_eq!(sample.required_items, before.required_items);
        assert!(reused.is_empty());

        let deducts =
            settle_rune_costs_borrowed(&catalog, &runes, &sample, &mut prior, &mut reused);
        assert!(deducts.is_empty());
        assert!(reused.is_empty());

        // Non-empty prior must settle spell/imbuement/tag runes and ignore non-runes.
        let mut prior_full = BTreeMap::from([
            ("test:SpellRune".to_string(), 2u64),
            ("test:PlainOre".to_string(), 10u64),
        ]);
        let mut reused_full = BTreeMap::new();
        let mut sample_full = before.clone();
        settle_rune_costs(
            &catalog,
            &runes,
            &mut sample_full,
            &mut prior_full,
            &mut reused_full,
        );
        assert_eq!(
            sample_full.runes_consumed.get("test:SpellRune").copied(),
            Some(1)
        );
        assert_eq!(
            sample_full.required_items.get("test:SpellRune").copied(),
            Some(1)
        );
        assert_eq!(
            sample_full.required_items.get("test:PlainOre").copied(),
            Some(5)
        );
        assert_eq!(reused_full.get("test:SpellRune").copied(), Some(2));
        assert_eq!(prior_full.get("test:SpellRune").copied().unwrap_or(0), 0);
        assert_eq!(prior_full.get("test:PlainOre").copied(), Some(10));
    }
}
