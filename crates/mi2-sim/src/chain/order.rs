//! Sampling for frozen provisional guild prices and stock lifetime estimates. Keep quantities
//! in the stock ledger in real units, including sub-recipes, shop lots, and
//! currency exchanges. A large *activity* can be sampled after bank/side
//! credits and before expanding its inputs. A paid route never uses this path.
use super::{
    DepletionMode, GameCatalog, ResolvedDagNode, ResolvedDagPlan, SourceKind, TrialStockLedger,
    combat_charges, is_deplete_consumable_on_loadout, skill_charges,
};
use crate::{
    combat::CombatTrialOutcome,
    skills::{SkillTrialOutcome, StopReason},
};
use mi2_data::profile::SkillLoadout;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug)]
pub(crate) struct OrderProbe {
    pub units: u64,
    pub requested: u64,
    /// A stock lifetime is shown as a usable window. A short run cannot
    /// establish survival after HP or consumables run low.
    pub check_survival: bool,
}

pub(super) fn needs_survival_check(catalog: &GameCatalog, node: &ResolvedDagNode) -> bool {
    // Failed thefts at zero-damage targets only cost time. No amount of
    // repetition can turn them into a death, even when equipment expires.
    super::can_take_damage(&node.source_kind)
        && !matches!(&node.source_kind, SourceKind::Gathering { recipe_id, .. }
            if catalog.thieving_recipes.get(recipe_id).is_some_and(|r| r.damage <= 0))
}

impl ResolvedDagPlan {
    pub(super) fn probe_units(
        &self,
        catalog: &GameCatalog,
        node: &ResolvedDagNode,
        needed: u64,
    ) -> u64 {
        let Some(probe) = self.order_probe else {
            return needed;
        };
        if probe.check_survival && needs_survival_check(catalog, node) {
            return needed;
        }
        // A rare loot target may cost hundreds of fights per sample. Carry
        // the original pilot's time budget down the branch. A regular
        // recipe is cheap enough to sample 64 units even on a costly path.
        let cap = if matches!(node.source_kind, SourceKind::Recipe { .. }) {
            64
        } else {
            (needed as u128 * probe.units as u128)
                .div_ceil(probe.requested as u128)
                .clamp(1, 128) as u64
        };
        needed.min(cap)
    }
}

/// An observed batch can overshoot the sampling target. Round the required
/// number of crafts, not the price of the entire subtree.
struct Scale {
    total: u64,
    sampled: u64,
}

impl Scale {
    fn for_output(needed: u64, probe: u64, made: u64, actions: u64) -> Option<Self> {
        if needed <= probe || made < probe || made >= needed || actions == 0 {
            return None;
        }
        let total = (needed as u128 * actions as u128)
            .div_ceil(made as u128)
            .min(u64::MAX as u128) as u64;
        Some(Self {
            total,
            sampled: actions,
        })
    }

    fn count(&self, n: u64) -> u64 {
        (n as u128 * self.total as u128)
            .div_ceil(self.sampled as u128)
            .min(u64::MAX as u128) as u64
    }

    fn lots(&self, quantities: &mut BTreeMap<String, u64>) {
        for n in quantities.values_mut() {
            *n = self.count(*n);
        }
    }

    fn peaks(&self, peaks: &mut BTreeMap<String, u64>, spent: impl Fn(&str) -> u64) {
        // A preserved final set needs to be available once, even when
        // every action in the sample was preserved.
        for (id, peak) in peaks {
            let paid = spent(id);
            *peak = self.count(paid).saturating_add(peak.saturating_sub(paid));
        }
    }

    fn restrict(&mut self, available: u64, spent: u64, peak: u64) {
        if spent == 0 {
            return;
        }
        let free = available.saturating_sub(peak.saturating_sub(spent));
        if self.count(spent) > free {
            // Repeat only complete observed batches. The last, partly
            // stocked batch must simulate the transition to unboosted work.
            // The first sample already happened and must never be erased.
            self.total = self.sampled.saturating_mul((free / spent).max(1));
        }
    }

    fn experience(&self, xp: &mut BTreeMap<String, f64>) {
        let ratio = self.total as f64 / self.sampled as f64;
        for gain in xp.values_mut() {
            *gain *= ratio;
        }
    }

    fn skill(self, result: &mut SkillTrialOutcome) {
        self.experience(&mut result.xp_gained);
        self.experience(&mut result.hunting_journal_xp_gained);
        self.experience(&mut result.agility_technique_xp_gained);
        result.elapsed_hours *= self.total as f64 / self.sampled as f64;
        result.actions_completed = self.count(result.actions_completed);
        result.sub_actions_performed = self.count(result.sub_actions_performed);
        result.food_consumed = self.count(result.food_consumed);
        result.auto_eat_triggers = self.count(result.auto_eat_triggers);
        self.peaks(&mut result.preserved_cost_peaks, |id| {
            result
                .ingredients_consumed
                .get(id)
                .or_else(|| result.currency_spent.get(id))
                .copied()
                .unwrap_or(0)
        });
        self.peaks(&mut result.preserved_consumable_peaks, |id| {
            result.consumables_consumed.get(id).copied().unwrap_or(0)
        });
        self.lots(&mut result.ingredients_consumed);
        self.lots(&mut result.consumables_consumed);
        self.lots(&mut result.currency_spent);
        self.lots(&mut result.currency_gained);
        self.lots(&mut result.items_produced);
        self.lots(&mut result.byproducts_produced);
    }

    fn combat(self, result: &mut CombatTrialOutcome) {
        self.experience(&mut result.xp_gained);
        result.elapsed_hours *= self.total as f64 / self.sampled as f64;
        result.kills = self.count(result.kills);
        result.dungeon_clears = self.count(result.dungeon_clears);
        let prayer_paid = if matches!(result.target, crate::combat::CombatTarget::SlayerMaster(_)) {
            result.finite_prayer_points_consumed
        } else {
            result.prayer_points_consumed
        };
        let food_paid = result.food_consumed;
        self.peaks(&mut result.required_items, |id| {
            result
                .finite_item_debits
                .get(id)
                .or_else(|| result.runes_consumed.get(id))
                .or_else(|| result.consumables_consumed.get(id))
                .or_else(|| result.food_consumed_by_item.get(id))
                .or_else(|| result.ammo_consumed_by_item.get(id))
                .copied()
                .unwrap_or(0)
        });
        result.required_prayer_points = self
            .count(prayer_paid)
            .saturating_add(result.required_prayer_points.saturating_sub(prayer_paid));
        result.food_required = self
            .count(food_paid)
            .saturating_add(result.food_required.saturating_sub(food_paid));
        result.player_attacks_performed = self.count(result.player_attacks_performed);
        result.auto_eat_triggers = self.count(result.auto_eat_triggers);
        result.food_consumed = self.count(result.food_consumed);
        result.reused_food_consumed = self.count(result.reused_food_consumed);
        result.ammo_consumed = self.count(result.ammo_consumed);
        result.prayer_points_consumed = self.count(result.prayer_points_consumed);
        self.lots(&mut result.food_consumed_by_item);
        self.lots(&mut result.ammo_consumed_by_item);
        self.lots(&mut result.finite_item_debits);
        result.finite_prayer_points_consumed = self.count(result.finite_prayer_points_consumed);
        if !result.food_consumed_by_item.is_empty() {
            result.food_consumed = result.food_consumed_by_item.values().sum();
        }
        if !result.ammo_consumed_by_item.is_empty() {
            result.ammo_consumed = result.ammo_consumed_by_item.values().sum();
        }
        self.lots(&mut result.runes_consumed);
        self.lots(&mut result.consumables_consumed);
        self.lots(&mut result.items_looted);
        self.lots(&mut result.currency_looted);
    }
}

/// Only constrain charges the player actually has to carry. Supplies that
/// have their own procurement nodes can be acquired for the full order.
pub(super) struct Projection<'a> {
    pub catalog: &'a GameCatalog,
    pub node: &'a ResolvedDagNode,
    pub ledger: &'a TrialStockLedger,
}

fn deplete_qty_override(kit: &SkillLoadout, id: &str) -> Option<u64> {
    [&kit.food, &kit.potion, &kit.bait, &kit.trap, &kit.ammo]
        .into_iter()
        .flatten()
        .chain(kit.extra_consumables.values())
        .find(|c| c.item_id == id && c.enabled && c.depletion_mode == DepletionMode::Deplete)
        .and_then(|c| c.quantity_override)
}

impl Projection<'_> {
    /// Use this batch's remaining charges. The next batch reads updated
    /// balances after the simulator records what the current one spent.
    fn limit(&self, scale: &mut Scale, kit: &SkillLoadout, id: &str, spent: u64, peak: u64) {
        if self.node.self_sustain_items.contains(id) || spent == 0 {
            return;
        }
        if id == "MelvorBase:PrayerPoints" {
            if kit.prayer_depletion_mode == DepletionMode::Deplete {
                scale.restrict(self.ledger.available_currency(id), spent, peak);
            }
        } else if super::is_deplete_consumable_on_loadout_for_profile(
            self.catalog,
            Some(&self.ledger.active),
            kit,
            id,
        ) {
            let available =
                deplete_qty_override(kit, id).unwrap_or_else(|| self.ledger.available_item(id));
            scale.restrict(available, spent, peak);
        }
    }

    fn combat(
        &self,
        mut scale: Scale,
        result: &mut CombatTrialOutcome,
        kit: &SkillLoadout,
    ) -> bool {
        let total = scale.total;
        let is_slayer = matches!(result.target, crate::combat::CombatTarget::SlayerMaster(_));
        for (id, spent) in combat_charges(self.catalog, kit, result) {
            let peak = result.required_items.get(&id).copied().unwrap_or(0).max(
                if kit.food.as_ref().is_some_and(|f| f.item_id == id) {
                    result.food_required
                } else {
                    0
                },
            );
            if is_slayer {
                if let Some(&finite) = result.finite_item_debits.get(&id) {
                    self.limit(&mut scale, kit, &id, finite, peak);
                }
            } else {
                self.limit(&mut scale, kit, &id, spent, peak);
            }
        }
        let prayer_spent = if is_slayer {
            result.finite_prayer_points_consumed
        } else {
            result.prayer_points_consumed
        };
        self.limit(
            &mut scale,
            kit,
            "MelvorBase:PrayerPoints",
            prayer_spent,
            result.required_prayer_points,
        );
        let split = scale.total < total;
        scale.combat(result);
        split
    }

    /// A hunt is limited by placements that use a trap, including failed
    /// catches. Scaling by pelts would count a lucky multi-drop as extra work.
    pub(super) fn project_traps(
        &self,
        result: &mut SkillTrialOutcome,
        needed: u64,
        sampled: u64,
        batch_kit: &mut SkillLoadout,
    ) -> bool {
        let Some(trap) = &self.node.loadout.trap else {
            return false;
        };
        if sampled == 0 || result.consumables_consumed.get(&trap.item_id) != Some(&sampled) {
            return false;
        }
        self.scale_skill_batch(
            Scale {
                total: needed,
                sampled,
            },
            result,
            batch_kit,
            Some(&trap.item_id),
        )
    }

    /// Limit a sample to the charges left in this batch. The actual next
    /// simulation handles the partial final stack and the change of stats.
    /// Keep the remaining quantities in this kit. Reloading a configured
    /// override from the original loadout would silently refill the stack.
    fn scale_skill_batch(
        &self,
        mut scale: Scale,
        result: &mut SkillTrialOutcome,
        batch_kit: &mut SkillLoadout,
        paid_trap: Option<&str>,
    ) -> bool {
        let needed = scale.total;
        let charges = skill_charges(batch_kit, result);
        for (id, &spent) in &charges {
            if Some(id.as_str()) == paid_trap
                || !is_deplete_consumable_on_loadout(self.catalog, batch_kit, id)
            {
                continue;
            }
            let available = deplete_qty_override(batch_kit, id)
                .unwrap_or_else(|| self.ledger.available_item(id));
            let peak = result
                .preserved_consumable_peaks
                .get(id)
                .copied()
                .unwrap_or(0);
            scale.restrict(available, spent, peak);
        }
        let split = scale.total < needed;
        if split {
            for slot in [
                &mut batch_kit.food,
                &mut batch_kit.potion,
                &mut batch_kit.bait,
                &mut batch_kit.trap,
                &mut batch_kit.ammo,
            ]
            .into_iter()
            .flatten()
            .chain(batch_kit.extra_consumables.values_mut())
            {
                if slot.enabled
                    && slot.depletion_mode == DepletionMode::Deplete
                    && let Some(balance) = slot.quantity_override.as_mut()
                    && let Some(&spent) = charges.get(&slot.item_id)
                {
                    *balance = balance.saturating_sub(scale.count(spent));
                }
            }
        }
        scale.skill(result);
        split
    }

    pub(super) fn project_skill(
        &self,
        result: &mut SkillTrialOutcome,
        needed: u64,
        probe: u64,
        batch_kit: &mut SkillLoadout,
    ) -> bool {
        if result.stop_reason != StopReason::TargetItemReached
            || !(result.elapsed_hours > 0.0 && result.elapsed_hours.is_finite())
        {
            return false;
        }
        let made = result.total_produced(&self.node.item_id);
        let units = if result.actions_completed > 0 {
            result.actions_completed
        } else {
            result.sub_actions_performed.saturating_sub(result.failures)
        };
        Scale::for_output(needed, probe, made, units)
            .is_some_and(|scale| self.scale_skill_batch(scale, result, batch_kit, None))
    }

    pub(super) fn project_loot(
        &self,
        result: &mut CombatTrialOutcome,
        needed: u64,
        probe: u64,
        kit: &SkillLoadout,
    ) -> bool {
        let made = result
            .items_looted
            .get(&self.node.item_id)
            .copied()
            .unwrap_or(0);
        let actions = if result.dungeon_clears > 0 {
            result.dungeon_clears
        } else {
            result.kills
        };
        Scale::for_output(needed, probe, made, actions)
            .is_some_and(|scale| self.combat(scale, result, kit))
    }

    // Currency orders request another batch if the proceeds fall short.
    pub(super) fn project_skill_income(
        &self,
        result: &mut SkillTrialOutcome,
        total: u64,
        sampled: u64,
        kit: &SkillLoadout,
    ) {
        if total > sampled
            && result.actions_completed == sampled
            && result.elapsed_hours > 0.0
            && result.elapsed_hours.is_finite()
        {
            let mut scale = Scale { total, sampled };
            for (id, spent) in skill_charges(kit, result) {
                let peak = result
                    .preserved_consumable_peaks
                    .get(&id)
                    .copied()
                    .unwrap_or(0);
                self.limit(&mut scale, kit, &id, spent, peak);
            }
            scale.skill(result);
        }
    }

    pub(super) fn project_combat_income(
        &self,
        result: &mut CombatTrialOutcome,
        total: u64,
        sampled: u64,
        done: u64,
        kit: &SkillLoadout,
    ) {
        if total > sampled && done == sampled {
            self.combat(Scale { total, sampled }, result, kit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_stack_limits_the_sample_and_keeps_a_preserved_last_charge() {
        let mut scale = Scale::for_output(177, 5, 5, 5).unwrap();
        scale.restrict(120, 5, 0);
        assert_eq!(scale.total, 120);
        scale.restrict(10, 2, 3);
        assert_eq!(scale.total, 20);
        scale.restrict(1, 0, 1);
        let mut sample = SkillTrialOutcome {
            elapsed_hours: 1.,
            actions_completed: 5,
            consumables_consumed: BTreeMap::from([("potion".into(), 2)]),
            preserved_consumable_peaks: BTreeMap::from([("potion".into(), 3)]),
            currency_spent: BTreeMap::from([("GP".into(), 30)]),
            preserved_cost_peaks: BTreeMap::from([("GP".into(), 40)]),
            ..Default::default()
        };
        scale.skill(&mut sample);
        assert_eq!(sample.elapsed_hours, 4.);
        assert_eq!(sample.consumables_consumed["potion"], 8);
        assert_eq!(sample.preserved_consumable_peaks["potion"], 9);
        assert_eq!(sample.currency_spent["GP"], 120);
        assert_eq!(sample.preserved_cost_peaks["GP"], 130);
    }

    #[test]
    fn an_exhausted_sample_is_recorded_once_and_a_partial_final_lot_is_allowed() {
        let mut scale = Scale::for_output(57, 10, 10, 10).unwrap();
        scale.restrict(12, 2, 0);
        assert_eq!(scale.total, 57);
        scale.restrict(9, 9, 0);
        assert_eq!(scale.total, 10);
    }

    fn test_thieving_node(
        item_id: &str,
        loadout: SkillLoadout,
        self_sustain_items: std::collections::BTreeSet<String>,
    ) -> ResolvedDagNode {
        ResolvedDagNode {
            idx: 0,
            parent_idx: None,
            node_path: vec![item_id.into()],
            node_path_key: item_id.into(),
            item_id: item_id.into(),
            is_currency: false,
            display_name: item_id.into(),
            is_self_sustain_consumable: false,
            source_id: "gather:MelvorBase:Thieving:MelvorBase:LockedThugChest".into(),
            source_kind: SourceKind::Gathering {
                skill_id: "MelvorBase:Thieving".into(),
                recipe_id: "MelvorBase:LockedThugChest".into(),
            },
            reported_source_kind: None,
            source_label: "Locked Thug Chest".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            selection_reason: super::super::SourceSelectionReason::AutoOptimized,
            cycle_detected: false,
            cycle_note: None,
            requirement_status: mi2_data::requirements::RequirementStatus::Unlocked,
            loadout,
            auto_hunt: false,
            override_cfg: None,
            use_bank_first: true,
            self_sustain_items,
            shared_stock_items: Vec::new(),
            children: Vec::new(),
            child_for_item: BTreeMap::new(),
            child_for_consumable: BTreeMap::new(),
            potential_byproducts: std::collections::BTreeSet::new(),
            is_leaf_farm_node: true,
            shares_finite_stock_with_descendant: false,
            can_produce_target: true,
            fishing_priority_product_id: None,
            artisan_reward_mode_id: None,
        }
    }

    fn lockpick_catalog() -> GameCatalog {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "MelvorBase:Lockpick".into(),
            mi2_data::Item {
                id: "MelvorBase:Lockpick".into(),
                display_name: "Lockpick".into(),
                icon: String::new(),
                display_name_plural: None,
                description: None,
                bank_tags: vec![],
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: mi2_data::ItemCapabilities {
                    toolbelt: Some(mi2_data::ToolbeltCapability {
                        fits_in_slot: "MelvorBase:ThievingTool".into(),
                        requirements: vec![],
                        bonuses: None,
                        can_equip_quantity: true,
                        consumes_on: vec![mi2_data::TypedData {
                            kind: "MelvorBase:ThievingActionPerformed".into(),
                            data: serde_json::json!({}),
                        }],
                    }),
                    ..Default::default()
                },
                ignore_completion: false,
            },
        );
        catalog
    }

    #[test]
    fn thieving_stage_loot_scales_before_full_completion_without_zero_time_or_refill() {
        let catalog = lockpick_catalog();
        let mut profile = mi2_data::profile::PlayerProfile::default();
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Lockpick", 2);
        let ledger = TrialStockLedger::from_profile(&profile);

        // 1. SelfSustain stage loot with actions_completed == 0 scales proportionally
        //    by successful stages without fabricating actions_completed.
        let mut ss_kit = SkillLoadout::default();
        ss_kit.extra_consumables.insert(
            "MelvorBase:ThievingTool".into(),
            mi2_data::profile::ConsumableSlotConfig::new(
                "MelvorBase:Lockpick",
                DepletionMode::SelfSustain,
            ),
        );
        let ss_node = test_thieving_node(
            "MelvorBase:CommonLoot",
            ss_kit,
            ["MelvorBase:Lockpick".to_string()].into(),
        );
        let mut stage_sample = SkillTrialOutcome {
            stop_reason: StopReason::TargetItemReached,
            elapsed_hours: 4.0 / 3600.0,
            actions_completed: 0,
            sub_actions_performed: 2,
            failures: 1,
            items_produced: BTreeMap::from([("MelvorBase:CommonLoot".into(), 1)]),
            consumables_consumed: BTreeMap::from([("MelvorBase:Lockpick".into(), 2)]),
            preserved_consumable_peaks: BTreeMap::from([("MelvorBase:Lockpick".into(), 4)]),
            ..Default::default()
        };
        let split = Projection {
            catalog: &catalog,
            node: &ss_node,
            ledger: &ledger,
        }
        .project_skill(&mut stage_sample, 10, 1, &mut ss_node.loadout.clone());
        assert!(!split);
        assert_eq!(stage_sample.actions_completed, 0);
        assert_eq!(stage_sample.sub_actions_performed, 20);
        assert_eq!(stage_sample.items_produced["MelvorBase:CommonLoot"], 10);
        assert_eq!(stage_sample.consumables_consumed["MelvorBase:Lockpick"], 20);
        assert_eq!(
            stage_sample.preserved_consumable_peaks["MelvorBase:Lockpick"],
            22
        );
        assert!((stage_sample.elapsed_hours - 40.0 / 3600.0).abs() < 1e-12);

        // 2. Zero-time, zero-successful-stage, or depleted samples must NEVER scale.
        for mut invalid in [
            SkillTrialOutcome {
                stop_reason: StopReason::TargetItemReached,
                elapsed_hours: 0.0,
                sub_actions_performed: 1,
                items_produced: BTreeMap::from([("MelvorBase:CommonLoot".into(), 1)]),
                ..Default::default()
            },
            SkillTrialOutcome {
                stop_reason: StopReason::TargetItemReached,
                elapsed_hours: 1.0 / 3600.0,
                sub_actions_performed: 2,
                failures: 2,
                items_produced: BTreeMap::from([("MelvorBase:CommonLoot".into(), 1)]),
                ..Default::default()
            },
            SkillTrialOutcome {
                stop_reason: StopReason::RequiredConsumableDepleted,
                elapsed_hours: 1.0 / 3600.0,
                sub_actions_performed: 1,
                items_produced: BTreeMap::from([("MelvorBase:CommonLoot".into(), 1)]),
                ..Default::default()
            },
        ] {
            let split = Projection {
                catalog: &catalog,
                node: &ss_node,
                ledger: &ledger,
            }
            .project_skill(&mut invalid, 10, 1, &mut ss_node.loadout.clone());
            assert!(!split);
            assert_eq!(invalid.items_produced["MelvorBase:CommonLoot"], 1);
        }

        // 3. Explicit overrides and bare tools both carry their depleted
        //    balance into the next batch, which can run without the boost.
        let mut override_cfg = mi2_data::profile::ConsumableSlotConfig::new(
            "MelvorBase:Lockpick",
            DepletionMode::Deplete,
        );
        override_cfg.quantity_override = Some(2);
        let mut override_kit = SkillLoadout::default();
        override_kit
            .extra_consumables
            .insert("MelvorBase:ThievingTool".into(), override_cfg);
        let mut bare_kit = SkillLoadout::default();
        bare_kit.toolbelt.insert(
            "MelvorBase:ThievingTool".into(),
            "MelvorBase:Lockpick".into(),
        );
        for kit in [override_kit, bare_kit] {
            let node = test_thieving_node("MelvorBase:CommonLoot", kit, Default::default());
            let mut res = SkillTrialOutcome {
                stop_reason: StopReason::TargetItemReached,
                elapsed_hours: 1.0 / 3600.0,
                actions_completed: 0,
                sub_actions_performed: 1,
                items_produced: BTreeMap::from([("MelvorBase:CommonLoot".into(), 1)]),
                consumables_consumed: BTreeMap::from([("MelvorBase:Lockpick".into(), 1)]),
                ..Default::default()
            };
            let mut batch = super::super::prepare_sim_loadout(&catalog, &node, &ledger, None);
            let split = Projection {
                catalog: &catalog,
                node: &node,
                ledger: &ledger,
            }
            .project_skill(&mut res, 10, 1, &mut batch);
            assert!(split);
            assert_eq!(deplete_qty_override(&batch, "MelvorBase:Lockpick"), Some(0));
            assert_eq!(res.items_produced["MelvorBase:CommonLoot"], 2);
            assert_eq!(res.consumables_consumed["MelvorBase:Lockpick"], 2);
        }
    }
}
