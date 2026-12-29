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
use mi2_data::profile::{OvergrowthStacks, PlayerProfile, SkillLoadout};
use rand_xoshiro::Xoshiro256PlusPlus;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, Weak};

#[derive(Clone, Copy, Debug)]
pub(crate) struct OrderProbe {
    pub units: u64,
    pub requested: u64,
    /// A stock lifetime is shown as a usable window. A short run cannot
    /// establish survival after HP or consumables run low.
    pub check_survival: bool,
}

// Orders of different sizes often start with the same full batches of
// catches. Reuse only a deterministic trial, before projecting the tail,
// charging stock or crediting the journal. Those still depend on the order.
struct HuntBatch {
    catalog: Weak<()>,
    profile: PlayerProfile,
    overrides: BTreeMap<String, u64>,
    loadout: SkillLoadout,
    target: crate::skills::SkillActionTarget,
    config: crate::skills::SkillSimConfig,
    before: Xoshiro256PlusPlus,
    after: Xoshiro256PlusPlus,
    result: SkillTrialOutcome,
}

// Keep a bounded set for the whole search, including parallel scoring
// passes. A new journal or inventory snapshot must never alias an old one.
type HuntBucket = Mutex<VecDeque<Arc<HuntBatch>>>;
const HUNT_BUCKETS: usize = 64;
const HUNTS_PER_BUCKET: usize = 8;

#[derive(Default)]
pub(crate) struct HuntSamples(OnceLock<Box<[HuntBucket]>>);

impl std::fmt::Debug for HuntSamples {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HuntSamples")
    }
}

impl HuntSamples {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run(
        &self,
        catalog: &GameCatalog,
        ledger: &TrialStockLedger,
        loadout: &SkillLoadout,
        target: &crate::skills::SkillActionTarget,
        cfg: &crate::skills::SkillSimConfig,
        rng: &mut Xoshiro256PlusPlus,
        simulate: impl FnOnce(&mut Xoshiro256PlusPlus) -> SkillTrialOutcome,
    ) -> SkillTrialOutcome {
        use rand_core::Rng;
        use std::hash::{Hash, Hasher};

        let cancelled = || cfg.cancel_token.as_ref().is_some_and(|t| t.is_cancelled());
        if cancelled() {
            return simulate(rng);
        }
        // Probe a copy of the stream for the bucket. Full equality, including
        // the complete RNG state and fractional journal XP, decides a hit.
        let before = rng.clone();
        let mut hash = rustc_hash::FxHasher::default();
        before.clone().next_u64().hash(&mut hash);
        target.hash(&mut hash);
        ledger.stock_overrides.hash(&mut hash);
        super::probes::hash_profile_bucket(&ledger.active, &mut hash);
        let buckets = self
            .0
            .get_or_init(|| (0..HUNT_BUCKETS).map(|_| Mutex::default()).collect());
        let bucket = &buckets[hash.finish() as usize % HUNT_BUCKETS];
        let identity = catalog.identity.downgrade();
        if let Ok(mut rows) = bucket.lock()
            && let Some(index) = rows.iter().position(|r| {
                r.before == before
                    && Weak::ptr_eq(&r.catalog, &identity)
                    && r.target == *target
                    && r.config == *cfg
                    && r.loadout == *loadout
                    && r.overrides == ledger.stock_overrides
                    && r.profile == ledger.active
            })
        {
            let hit = rows.remove(index).unwrap();
            rows.push_front(Arc::clone(&hit));
            drop(rows);
            rng.clone_from(&hit.after);
            return hit.result.clone();
        }
        let result = simulate(rng);
        if result.stop_reason == StopReason::TargetItemReached && !cancelled() {
            let entry = Arc::new(HuntBatch {
                catalog: identity,
                profile: ledger.active.clone(),
                overrides: ledger.stock_overrides.clone(),
                loadout: loadout.clone(),
                target: target.clone(),
                config: cfg.clone(),
                before,
                after: rng.clone(),
                result: result.clone(),
            });
            if let Ok(mut rows) = bucket.lock() {
                if rows.len() == HUNTS_PER_BUCKET {
                    rows.pop_back();
                }
                rows.push_front(entry);
            }
        }
        result
    }
}

pub(super) fn needs_survival_check(catalog: &GameCatalog, node: &ResolvedDagNode) -> bool {
    // Failed thefts at zero-damage targets only cost time. No amount of
    // repetition can turn them into a death, even when equipment expires.
    super::can_take_damage(&node.source_kind)
        && !matches!(&node.source_kind, SourceKind::Gathering { recipe_id, .. }
            if catalog.thieving_recipes.get(recipe_id).is_some_and(|r| r.damage <= 0))
}

impl ResolvedDagNode {
    /// A short sample can see only the boosted rate. The skill and combat
    /// engines know when the last charge expires, including partial minutes.
    pub(crate) fn has_finite_event(&self, profile: &PlayerProfile) -> bool {
        if profile
            .active_astrology_bonus_event
            .as_ref()
            .is_some_and(|event| event.is_activated && event.charges_left > 0)
        {
            return true;
        }
        if profile.active_rare_bonus_events.is_empty() {
            return false;
        }
        let skill = match self.source_kind {
            SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::SlayerMaster { .. } => Some("MelvorBase:Combat"),
            _ => self.skill_id.as_deref(),
        };
        skill
            .and_then(|id| profile.active_rare_bonus_events.get(id))
            .is_some_and(|event| event.charges_left > 0)
    }
}

impl ResolvedDagPlan {
    pub(super) fn probes_drop(&self, node: &ResolvedDagNode) -> bool {
        self.order_probe.is_some_and(|p| !p.check_survival)
            && !self.observe_mastery
            && !node.is_combat_activity()
            && matches!(node.source_kind, SourceKind::CombatDrop { .. })
            && !node.has_finite_event(&self.active_working_profile)
    }

    /// A one-item rare roll can take thousands of kills. Only a frozen
    /// price may sample it. Stock windows and real progress use every event.
    pub(super) fn drop_probe(
        &self,
        catalog: &GameCatalog,
        node: &ResolvedDagNode,
        kit: &SkillLoadout,
        target: &crate::combat::CombatTarget,
        needed: u64,
    ) -> Option<(u64, u64)> {
        if !self.probes_drop(node) {
            return None;
        }
        let crate::combat::CombatTarget::EnemyInArea { enemy_id, area_id } = target else {
            return None;
        };
        let kills = crate::mastery::expected_drop_kills(
            catalog,
            &self.active_working_profile,
            kit,
            enemy_id,
            area_id,
            &node.item_id,
            needed,
        )?;
        (kills > 24).then_some((kills, 16))
    }

    /// Only a provisional order may use a stabilized hunting rate. A
    /// small stack of Feathers is a handful of catches, so sample by
    /// expected catches, not by the number of individual drops.
    pub(super) fn hunting_sample(
        &self,
        catalog: &GameCatalog,
        node: &ResolvedDagNode,
        animal_id: &str,
        ledger: &TrialStockLedger,
        needed: u64,
    ) -> Option<(u64, bool)> {
        if self.observe_mastery
            || self.order_probe.is_none_or(|p| p.check_survival)
            || self.hunt_sample.is_some()
        {
            return None;
        }
        let animal = catalog.hunting_animals.get(animal_id)?;
        if !animal.log_to_journal {
            return None;
        }
        let mean = animal
            .products
            .iter()
            .filter(|p| p.item_id == node.item_id)
            .map(|p| p.quantity.max(0) as f64 * p.chance.clamp(0., 1.))
            .sum::<f64>();
        if mean <= 0. {
            return None;
        }
        let growing = ledger
            .active
            .hunting_journal
            .get(animal_id)
            .is_none_or(|j| j.journal_level < crate::skills::HUNTING_JOURNAL_LEVEL_CAP);
        let units = (128. * mean).ceil().max(1.) as u64;
        Some((needed.min(units), growing))
    }

    pub(super) fn probe_units(
        &self,
        catalog: &GameCatalog,
        node: &ResolvedDagNode,
        needed: u64,
    ) -> u64 {
        let Some(probe) = self.order_probe else {
            return needed;
        };
        // A partial probe cannot project actual mastery events or finite
        // Overgrowth stacks. Use whole batches in stateful routes.
        if self.observe_mastery
            || node.has_finite_event(&self.active_working_profile)
            || (probe.check_survival && needs_survival_check(catalog, node))
        {
            return needed;
        }
        if node.skill_id.as_deref() == Some("MelvorBase:Woodcutting") {
            // Imported boosts and stock-lifetime quotes keep the exact cut history.
            // In provisional estimates, carry new stacks across tree/bush nodes and
            // split the forecast at depletion (see Scale::project_overgrowth).
            if probe.check_survival
                || self.nodes.iter().any(|n| {
                    n.skill_id.as_deref() == Some("MelvorBase:Woodcutting")
                        && !matches!(&n.source_kind, SourceKind::Gathering {recipe_id, ..}
                            if !self.active_working_profile.woodcutting_overgrowth.contains_key(recipe_id))
                })
            {
                return needed;
            }
            // A seed order can require tens of thousands of nests. Draw
            // enough whole drops to keep a single lucky nest from defining
            // the rate of a long order.
            return needed.min(128);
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

    /// Project only changes during this sample. A receiver can exhaust a
    /// previously generated stack halfway through the order. Restrict the
    /// entire batch first so drops, elapsed time and all effects stay in sync.
    fn project_overgrowth(&mut self, before: &OvergrowthStacks, after: &mut OvergrowthStacks) {
        for (recipe, effects) in before {
            for (effect, &start) in effects {
                let end = after
                    .get(recipe)
                    .and_then(|m| m.get(effect))
                    .copied()
                    .unwrap_or(0);
                let spent = u64::from(start.saturating_sub(end));
                self.restrict(u64::from(start), spent, spent);
            }
        }
        after.retain(|recipe, effects| {
            effects.retain(|effect, end| {
                let start = before
                    .get(recipe)
                    .and_then(|m| m.get(effect))
                    .copied()
                    .unwrap_or(0);
                let delta = self
                    .count(u64::from(start.abs_diff(*end)))
                    .min(u64::from(u32::MAX)) as u32;
                *end = if *end > start {
                    start.saturating_add(delta)
                } else {
                    start.saturating_sub(delta)
                };
                *end > 0
            });
            !effects.is_empty()
        });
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
        let food_paid = result.food_consumed;
        result.food_required = self
            .count(food_paid)
            .saturating_add(result.food_required.saturating_sub(food_paid));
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
        self.lots(&mut result.guaranteed_artisan_products);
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
        self.peaks(&mut result.food_required_by_item, |id| {
            result.food_consumed_by_item.get(id).copied().unwrap_or(0)
        });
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
        if !result.food_required_by_item.is_empty() {
            result.food_required = result.food_required_by_item.values().sum();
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
    fn limit(
        &self,
        scale: &mut Scale,
        kit: &SkillLoadout,
        id: &str,
        spent: u64,
        peak: u64,
        force_deplete: bool,
    ) {
        if self.node.self_sustain_items.contains(id) || spent == 0 {
            return;
        }
        if id == "MelvorBase:PrayerPoints" {
            if force_deplete || kit.prayer_depletion_mode == DepletionMode::Deplete {
                scale.restrict(self.ledger.available_currency(id), spent, peak);
            }
        } else if force_deplete
            || super::is_deplete_consumable_on_loadout_for_profile(
                self.catalog,
                Some(&self.ledger.active),
                kit,
                id,
            )
        {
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
            let food_peak = if !result.food_required_by_item.is_empty() {
                result.food_required_by_item.get(&id).copied().unwrap_or(0)
            } else if kit
                .food
                .as_ref()
                .is_some_and(|f| f.enabled && f.item_id == id)
            {
                result.food_required
            } else {
                0
            };
            let peak = result
                .required_items
                .get(&id)
                .copied()
                .unwrap_or(0)
                .max(food_peak);
            if is_slayer {
                if let Some(&finite) = result.finite_item_debits.get(&id) {
                    self.limit(&mut scale, kit, &id, finite, peak, true);
                }
            } else {
                self.limit(&mut scale, kit, &id, spent, peak, false);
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
            is_slayer,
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
            let mut peak = result
                .preserved_consumable_peaks
                .get(id)
                .copied()
                .unwrap_or(0);
            if batch_kit
                .food
                .as_ref()
                .is_some_and(|f| f.enabled && f.item_id == *id)
            {
                peak = peak.max(result.food_required);
            }
            // The final artisan step can consume its charge before rewards
            // are read. Hunting also removes the last bait before the trap
            // roll. Let the skill engine settle that attempt in real units,
            // even when the projected batch would use exactly the balance.
            let expires_before_reward = matches!(&self.node.source_kind,
                SourceKind::Recipe { recipe_id, .. } if self.catalog.artisan_recipes.contains_key(recipe_id))
                || batch_kit
                    .bait
                    .as_ref()
                    .is_some_and(|bait| bait.enabled && bait.item_id == *id);
            let available = available.saturating_sub(u64::from(expires_before_reward));
            scale.restrict(available, spent, peak);
        }
        if let Some(after) = result.final_overgrowth.as_mut() {
            scale.project_overgrowth(&self.ledger.active.woodcutting_overgrowth, after);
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

    pub(super) fn project_drop_order(
        &self,
        result: &mut CombatTrialOutcome,
        kit: &SkillLoadout,
        total: u64,
        sampled: u64,
        needed: u64,
    ) {
        // Discard random jackpots from the short sample. A death or a
        // shortage cannot be extrapolated into a successful order.
        result.items_looted.clear();
        if result.deaths > 0 || result.kills != sampled {
            return;
        }
        if !self.combat(Scale { total, sampled }, result, kit) {
            result
                .items_looted
                .insert(self.node.item_id.clone(), needed);
        }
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
                let mut peak = result
                    .preserved_consumable_peaks
                    .get(&id)
                    .copied()
                    .unwrap_or(0);
                if kit
                    .food
                    .as_ref()
                    .is_some_and(|f| f.enabled && f.item_id == id)
                {
                    peak = peak.max(result.food_required);
                }
                self.limit(&mut scale, kit, &id, spent, peak, false);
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
    fn hunt_batches_require_identical_state_and_advance_the_original_stream() {
        use crate::skills::{SkillActionTarget, SkillSimConfig, StopCondition};
        use rand_core::{Rng, SeedableRng};
        use std::cell::Cell;

        let catalog = GameCatalog::default();
        let cache = HuntSamples::default();
        let mut ledger = TrialStockLedger::from_profile(&PlayerProfile::default());
        ledger
            .active
            .hunting_journal
            .entry("cow".into())
            .or_default();
        let token = crate::runner::SimJobToken::new();
        let cfg = SkillSimConfig {
            cancel_token: Some(token.clone()),
            stop_condition: StopCondition::TargetItemQty {
                item_id: "hide".into(),
                quantity: 128,
            },
            ..Default::default()
        };
        let target = SkillActionTarget::Hunting {
            animal_id: "cow".into(),
        };
        let kit = SkillLoadout::default();
        let draws = Cell::new(0);
        let run = |c: &GameCatalog,
                   l: &TrialStockLedger,
                   k: &SkillLoadout,
                   config: &SkillSimConfig,
                   seed| {
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
            let outcome = cache.run(c, l, k, &target, config, &mut rng, |r| {
                draws.set(draws.get() + 1);
                SkillTrialOutcome {
                    stop_reason: if token.is_cancelled() {
                        StopReason::Cancelled
                    } else {
                        StopReason::TargetItemReached
                    },
                    actions_completed: r.next_u64() % 100,
                    elapsed_ticks: r.next_u64() % 1000,
                    ..Default::default()
                }
            });
            (outcome, rng)
        };
        let first = run(&catalog, &ledger, &kit, &cfg, 7);
        assert_eq!(first, run(&catalog, &ledger, &kit, &cfg, 7));
        assert_eq!(draws.get(), 1);
        run(&catalog, &ledger, &kit, &cfg, 8);
        run(&GameCatalog::default(), &ledger, &kit, &cfg, 7);
        let other_kit = SkillLoadout {
            trapless_enabled: true,
            ..kit.clone()
        };
        run(&catalog, &ledger, &other_kit, &cfg, 7);
        let shorter = SkillSimConfig {
            max_duration_hours: 0.01,
            ..cfg.clone()
        };
        run(&catalog, &ledger, &kit, &shorter, 7);
        ledger.stock_overrides.insert("bait".into(), 1);
        run(&catalog, &ledger, &kit, &cfg, 7);
        ledger.stock_overrides.clear();
        ledger
            .active
            .hunting_journal
            .get_mut("cow")
            .unwrap()
            .journal_xp = 0.5;
        run(&catalog, &ledger, &kit, &cfg, 7);
        assert_eq!(draws.get(), 7);
        token.cancel();
        assert_eq!(
            run(&catalog, &ledger, &kit, &cfg, 7).0.stop_reason,
            StopReason::Cancelled
        );
        assert_eq!(draws.get(), 8);
    }

    #[test]
    fn provisional_mixed_woodcutting_scales_only_net_stacks_and_splits_at_depletion() {
        let stacks = |n| {
            OvergrowthStacks::from([
                ("Bush".into(), BTreeMap::from([("Bonus".into(), n)])),
                ("Other".into(), BTreeMap::from([("Bonus".into(), 9)])),
            ])
        };
        let mut trees = Scale {
            total: 500,
            sampled: 100,
        };
        let mut generated = stacks(5);
        trees.project_overgrowth(&stacks(3), &mut generated);
        assert_eq!(generated, stacks(13));
        let mut bushes = Scale {
            total: 50,
            sampled: 5,
        };
        let mut remaining = stacks(8);
        bushes.project_overgrowth(&generated, &mut remaining);
        assert_eq!(bushes.total, 10);
        assert_eq!(remaining, stacks(3));
        let mut exhausted = remaining.clone();
        exhausted.remove("Bush");
        let mut next = Scale {
            total: 40,
            sampled: 5,
        };
        next.project_overgrowth(&remaining, &mut exhausted);
        assert_eq!(next.total, 5);
        assert!(!exhausted.contains_key("Bush"));
        assert_eq!(exhausted["Other"]["Bonus"], 9);
        next.total = 35;
        next.project_overgrowth(&exhausted.clone(), &mut exhausted);
        assert_eq!(next.total, 35);
    }

    #[test]
    fn seed_quotes_sample_trees_but_never_skip_finite_overgrowth_or_paid_cuts() {
        use crate::chain::{ChainRequest, ChainTarget, resolve_dag_plan};
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let item_id = "MelvorBase:NormalLog".to_string();
        let req = ChainRequest::new(Default::default(), ChainTarget::Item { item_id });
        let mut plan = resolve_dag_plan(c, &req, None).unwrap();
        let root = plan.root_idx;
        assert_eq!(plan.probe_units(c, &plan.nodes[root], 10000), 10000);
        plan.order_probe = Some(OrderProbe {
            units: 20,
            requested: 10000,
            check_survival: false,
        });
        assert_eq!(plan.probe_units(c, &plan.nodes[root], 10000), 128);
        plan.observe_mastery = true;
        assert_eq!(plan.probe_units(c, &plan.nodes[root], 10000), 10000);
        plan.observe_mastery = false;
        plan.order_probe.as_mut().unwrap().check_survival = true;
        assert_eq!(plan.probe_units(c, &plan.nodes[root], 10000), 10000);
        plan.order_probe.as_mut().unwrap().check_survival = false;
        let receiver = c
            .woodcutting_recipes
            .values()
            .find(|recipe| {
                c.overgrowth_effects
                    .values()
                    .any(|eff| recipe.category.as_ref() == Some(&eff.applies_to_category))
            })
            .unwrap();
        let mut bush = plan.nodes[root].clone();
        bush.source_kind = SourceKind::Gathering {
            recipe_id: receiver.id.clone(),
            skill_id: "MelvorBase:Woodcutting".into(),
        };
        plan.nodes.push(bush.clone());
        assert_eq!(plan.probe_units(c, &plan.nodes[root], 10000), 128);
        assert_eq!(plan.probe_units(c, &plan.nodes[1], 10000), 128);
        plan.nodes = vec![bush.clone()];
        assert_eq!(plan.probe_units(c, &plan.nodes[0], 10000), 128);
        bush.item_id = "MelvorBase:Stick".into();
        plan.nodes.push(bush);
        assert_eq!(plan.probe_units(c, &plan.nodes[1], 333_033_181), 128);
        plan.active_working_profile.woodcutting_overgrowth.insert(
            receiver.id.clone(),
            BTreeMap::from([("MelvorBase:BushOvergrowth".into(), 2)]),
        );
        assert_eq!(plan.probe_units(c, &plan.nodes[0], 10000), 10000);
    }

    #[test]
    fn a_frozen_drop_price_cannot_open_more_survey_findings_than_are_available() {
        use crate::chain::{
            CalcMode, ChainRequest, ChainTarget, resolve_dag_plan, simulate_chain_trial,
        };
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let item = "MelvorBase:RawBeef";
        let pack = "MelvorBase:SmallSurveyFindings";
        let mut req = ChainRequest::new(
            Default::default(),
            ChainTarget::Item {
                item_id: item.into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(10000);
        req.use_bank_for_submaterials = true;
        req.profile.owned_pool.set_bank_quantity(pack, 4);
        let mut plan = resolve_dag_plan(c, &req, None).unwrap();
        let root = plan.root_idx;
        let child = plan.nodes[root].child_for_item[pack];
        assert!(matches!(
            plan.nodes[child].source_kind,
            SourceKind::UseBankStock
        ));
        plan.order_probe = Some(OrderProbe {
            units: 1,
            requested: 10000,
            check_survival: false,
        });
        for n in [0, 4] {
            plan.active_working_profile
                .owned_pool
                .set_bank_quantity(pack, n);
            let sample = simulate_chain_trial(c, &req, &plan, None, 345, false);
            assert!(sample.incomplete);
            assert_eq!(sample.node_samples[root].actions_completed, n as f64);
            assert_eq!(sample.node_samples[child].qty_from_bank, n as f64);
        }
    }

    #[test]
    fn a_rare_drop_quote_prices_all_kills_without_granting_a_paid_drop() {
        use crate::chain::{ChainRequest, ChainTarget, resolve_dag_plan};
        use crate::combat::CombatTarget;
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let req = ChainRequest::new(
            Default::default(),
            ChainTarget::Item {
                item_id: "MelvorBase:NormalLog".into(),
            },
        );
        let mut plan = resolve_dag_plan(c, &req, None).unwrap();
        let area = "MelvorBase:SlimeForest".to_string();
        let enemy = "MelvorBase:RedSlime".to_string();
        let id = "MelvorBase:AmuletOfRanged";
        let target = CombatTarget::EnemyInArea {
            enemy_id: enemy.clone(),
            area_id: area.clone(),
        };
        let mut node = test_thieving_node(id, Default::default(), Default::default());
        node.source_kind = SourceKind::CombatDrop {
            enemy_id: enemy,
            area_ids: vec![area],
        };
        let kit = SkillLoadout::default();
        assert_eq!(plan.drop_probe(c, &node, &kit, &target, 1), None);
        plan.order_probe = Some(OrderProbe {
            units: 1,
            requested: 1,
            check_survival: false,
        });
        // Red Slime rolls a table 25% of the time. The amulet has weight 1 of 8.
        let (total, sampled) = plan.drop_probe(c, &node, &kit, &target, 1).unwrap();
        assert_eq!(total, 32);
        let ledger = TrialStockLedger::from_profile(&req.profile);
        let projection = Projection {
            catalog: c,
            node: &node,
            ledger: &ledger,
        };
        for deaths in [0, 1] {
            let mut result = CombatTrialOutcome {
                elapsed_hours: sampled as f64,
                kills: sampled,
                deaths,
                items_looted: BTreeMap::from([("test:Jackpot".into(), 2)]),
                ..Default::default()
            };
            projection.project_drop_order(&mut result, &kit, total, sampled, 1);
            assert_eq!(
                result.items_looted.get(id).copied().unwrap_or(0),
                1 - deaths
            );
            assert!(!result.items_looted.contains_key("test:Jackpot"));
            if deaths == 0 {
                assert_eq!(result.elapsed_hours, 32.);
            }
        }
        plan.order_probe.as_mut().unwrap().check_survival = true;
        assert_eq!(plan.drop_probe(c, &node, &kit, &target, 1), None);
        plan.order_probe.as_mut().unwrap().check_survival = false;
        plan.observe_mastery = true;
        assert_eq!(plan.drop_probe(c, &node, &kit, &target, 1), None);
    }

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
    fn a_projected_hunt_leaves_the_last_bait_for_the_actual_trap_roll() {
        let catalog = GameCatalog::default();
        let profile = mi2_data::profile::PlayerProfile::default();
        let ledger = TrialStockLedger::from_profile(&profile);
        for (available, projected) in [(10, 9), (11, 10)] {
            let mut bait =
                mi2_data::profile::ConsumableSlotConfig::new("bait", DepletionMode::Deplete);
            bait.quantity_override = Some(available);
            let mut kit = SkillLoadout {
                bait: Some(bait),
                ..Default::default()
            };
            let mut node = test_thieving_node("pelt", kit.clone(), Default::default());
            node.skill_id = Some("MelvorBase:Hunting".into());
            node.source_kind = SourceKind::Gathering {
                skill_id: "MelvorBase:Hunting".into(),
                recipe_id: "boar".into(),
            };
            let mut result = SkillTrialOutcome {
                stop_reason: StopReason::TargetItemReached,
                elapsed_hours: 1. / 3600.,
                actions_completed: 1,
                items_produced: BTreeMap::from([("pelt".into(), 1)]),
                consumables_consumed: BTreeMap::from([("bait".into(), 1)]),
                ..Default::default()
            };
            let split = Projection {
                catalog: &catalog,
                node: &node,
                ledger: &ledger,
            }
            .project_skill(&mut result, 10, 1, &mut kit);
            assert_eq!(split, available == 10);
            assert_eq!(result.actions_completed, projected);
            if split {
                assert_eq!(deplete_qty_override(&kit, "bait"), Some(1));
            }
        }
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

    #[test]
    fn combat_scale_and_projection_per_item_food_peak_and_slayer_debits() {
        let catalog = GameCatalog::default();

        // A. Scale::combat scales food_required_by_item using pre-scaled food_consumed_by_item
        //    and recomputes food_required as the sum of scaled per-item peaks (kills Mut-R6-P2-3a).
        let mut out_a = CombatTrialOutcome {
            elapsed_hours: 1.0,
            kills: 1,
            food_consumed: 3,
            food_required: 5,
            food_consumed_by_item: BTreeMap::from([("Shark".into(), 1), ("Shrimp".into(), 2)]),
            food_required_by_item: BTreeMap::from([("Shark".into(), 2), ("Shrimp".into(), 3)]),
            ..Default::default()
        };
        Scale {
            total: 4,
            sampled: 1,
        }
        .combat(&mut out_a);
        assert_eq!(out_a.food_required_by_item["Shark"], 5);
        assert_eq!(out_a.food_required_by_item["Shrimp"], 9);
        assert_eq!(out_a.food_consumed_by_item["Shark"], 4);
        assert_eq!(out_a.food_consumed_by_item["Shrimp"], 8);
        assert_eq!(out_a.food_required, 14);

        // B. Projection::combat for mixed-food SlayerMaster uses per-item food_required_by_item
        //    instead of cross-food food_required (kills Mut-R6-P2-3b).
        let mut prof_b = mi2_data::profile::PlayerProfile::default();
        prof_b.owned_pool.set_bank_quantity("Shark", 10);
        let ledger_b = TrialStockLedger::from_profile(&prof_b);
        let kit_b = SkillLoadout {
            food: Some(mi2_data::profile::ConsumableSlotConfig::new(
                "Shark",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        let node_b = test_thieving_node("Loot", kit_b.clone(), Default::default());
        let mut res_b = CombatTrialOutcome {
            target: crate::combat::CombatTarget::SlayerMaster("m:Kuren".into()),
            elapsed_hours: 1.0,
            kills: 1,
            food_consumed: 11,
            food_required: 11,
            food_consumed_by_item: BTreeMap::from([("Shark".into(), 1), ("Shrimp".into(), 10)]),
            food_required_by_item: BTreeMap::from([("Shark".into(), 1), ("Shrimp".into(), 10)]),
            finite_item_debits: BTreeMap::from([("Shark".into(), 1)]),
            ..Default::default()
        };
        let split_b = Projection {
            catalog: &catalog,
            node: &node_b,
            ledger: &ledger_b,
        }
        .combat(
            Scale {
                total: 5,
                sampled: 1,
            },
            &mut res_b,
            &kit_b,
        );
        assert!(
            !split_b,
            "mixed-food Slayer must not restrict Shark by Shrimp peak"
        );
        assert_eq!(res_b.kills, 5);

        // C. Disabled kit.food must not contribute food_required fallback to peak (kills Mut-R6-P2-3b).
        let mut prof_c = mi2_data::profile::PlayerProfile::default();
        prof_c.owned_pool.set_bank_quantity("Shark", 5);
        let ledger_c = TrialStockLedger::from_profile(&prof_c);
        let mut disabled_food =
            mi2_data::profile::ConsumableSlotConfig::new("Shark", DepletionMode::Deplete);
        disabled_food.enabled = false;
        let mut kit_c = SkillLoadout {
            food: Some(disabled_food),
            ..Default::default()
        };
        kit_c.extra_consumables.insert(
            "slot".into(),
            mi2_data::profile::ConsumableSlotConfig::new("Shark", DepletionMode::Deplete),
        );
        let node_c = test_thieving_node("Loot", kit_c.clone(), Default::default());
        let mut res_c = CombatTrialOutcome {
            target: crate::combat::CombatTarget::Enemy("e:Golbin".into()),
            elapsed_hours: 1.0,
            kills: 1,
            food_consumed: 0,
            food_required: 10,
            consumables_consumed: BTreeMap::from([("Shark".into(), 1)]),
            ..Default::default()
        };
        let split_c = Projection {
            catalog: &catalog,
            node: &node_c,
            ledger: &ledger_c,
        }
        .combat(
            Scale {
                total: 5,
                sampled: 1,
            },
            &mut res_c,
            &kit_c,
        );
        assert!(
            !split_c,
            "disabled kit.food must not over-restrict via food_required fallback"
        );
        assert_eq!(res_c.kills, 5);

        // D. Slayer enemy-override finite debits restrict scale even when default kit is Infinite (P3-1).
        let mut prof_d = mi2_data::profile::PlayerProfile::default();
        prof_d.owned_pool.set_bank_quantity("Pot", 5);
        let ledger_d = TrialStockLedger::from_profile(&prof_d);
        let kit_d = SkillLoadout {
            potion: Some(mi2_data::profile::ConsumableSlotConfig::new(
                "Pot",
                DepletionMode::Infinite,
            )),
            prayer_depletion_mode: DepletionMode::Infinite,
            ..Default::default()
        };
        let node_d = test_thieving_node("Loot", kit_d.clone(), Default::default());
        let mut res_d = CombatTrialOutcome {
            target: crate::combat::CombatTarget::SlayerMaster("m:Kuren".into()),
            elapsed_hours: 1.0,
            kills: 1,
            consumables_consumed: BTreeMap::from([("Pot".into(), 2)]),
            finite_item_debits: BTreeMap::from([("Pot".into(), 2)]),
            ..Default::default()
        };
        let split_d = Projection {
            catalog: &catalog,
            node: &node_d,
            ledger: &ledger_d,
        }
        .combat(
            Scale {
                total: 4,
                sampled: 1,
            },
            &mut res_d,
            &kit_d,
        );
        assert!(
            split_d,
            "Slayer finite_item_debits must restrict scale despite Infinite default kit"
        );
        assert_eq!(res_d.kills, 2);
    }
}
