//! Event-driven consumables are selected once at the start of each trial.
//! Keep the original dispatch order. A trigger can roll several times, and
//! depleting one slot can change preservation on the next slot in the event.
use super::*;

// Parse ordinary action listeners once per trial. In particular, a tool
// can listen for several recipe categories. Preserve all matching rules
// (even duplicates) and their original order for the chance rolls.
struct ActionRule<'a> {
    kind: &'a str,
    entity: Option<&'a str>,
    recipe: Option<&'a str>,
    category: Option<&'a str>,
    subcategory: Option<&'a str>,
    steps: Option<i64>,
    successful_only: bool,
    failed_only: bool,
    chance: Option<f64>,
}

impl<'a> ActionRule<'a> {
    fn parse(rule: &'a TypedData) -> Option<Self> {
        let data = rule.data.as_object()?;
        if data.iter().any(|(k, v)| {
            !v.is_null()
                && !matches!(
                    k.as_str(),
                    "Chance"
                        | "Component"
                        | "MinRecipeSteps"
                        | "Recipe"
                        | "Category"
                        | "Subcategory"
                        | "MustBeSuccessful"
                        | "SuccessfulActionOnly"
                        | "FailedActionOnly"
                )
        }) {
            return None;
        }
        let kind = short_kind(&rule.kind);
        let entity = data
            .get("Component")
            .and_then(|v| v.get("Entity"))
            .and_then(|v| v.as_str());
        // These triggers have their own entity, sub-action or XP semantics.
        if matches!(
            kind,
            "ChancePerExperience" | "GlobalActionPerformed" | "GlobalActionPerformedTrigger"
        ) || matches!(entity, Some("MelvorBase:EventBus" | "MelvorBase:Bank"))
        {
            return None;
        }
        let text = |key: &str| data.get(key).and_then(|v| v.as_str());
        let flag = |key: &str| data.get(key).and_then(|v| v.as_bool()) == Some(true);
        Some(Self {
            kind,
            entity,
            recipe: text("Recipe"),
            category: text("Category"),
            subcategory: text("Subcategory"),
            steps: data.get("MinRecipeSteps").and_then(|v| v.as_i64()),
            successful_only: flag("MustBeSuccessful") || flag("SuccessfulActionOnly"),
            failed_only: flag("FailedActionOnly"),
            chance: data.get("Chance").and_then(|v| v.as_f64()),
        })
    }

    fn matches(
        &self,
        kind: &str,
        ev: &TriggerEvent<'_>,
        source: &str,
        rng: &mut Xoshiro256PlusPlus,
    ) -> bool {
        self.kind == kind
            && self.entity.is_none_or(|v| v == source)
            && self.recipe.is_none_or(|v| Some(v) == ev.recipe_id)
            && self.category.is_none_or(|v| Some(v) == ev.category_id)
            && self
                .subcategory
                .is_none_or(|v| Some(v) == ev.subcategory_id)
            && self
                .steps
                .is_none_or(|min| ev.recipe_steps.is_some_and(|n| n >= min))
            && (!self.successful_only || ev.was_successful == Some(true))
            && (!self.failed_only || ev.was_successful == Some(false))
            && self.chance.is_none_or(|p| roll_chance(rng, p))
    }
}

enum Dispatch<'a> {
    MainAction,
    Single(ActionRule<'a>),
    Multiple(Box<[ActionRule<'a>]>),
    Detailed {
        rules: &'a [TypedData],
        event_kind: Option<&'a str>,
    },
}

fn short_kind(kind: &str) -> &str {
    kind.rsplit_once(':').map_or(kind, |(_, short)| short)
}

impl<'a> Dispatch<'a> {
    fn new(rules: &'a [TypedData]) -> Self {
        match rules {
            [] => Self::MainAction,
            [one] => ActionRule::parse(one)
                .map(Self::Single)
                .unwrap_or_else(|| Self::detailed(rules)),
            _ => rules
                .iter()
                .map(ActionRule::parse)
                .collect::<Option<Box<[_]>>>()
                .map(Self::Multiple)
                .unwrap_or_else(|| Self::detailed(rules)),
        }
    }

    fn detailed(rules: &'a [TypedData]) -> Self {
        let required_kind = |rule: &'a TypedData| match short_kind(&rule.kind) {
            // Global listeners depend on the sub-action flag, regardless of kind.
            "GlobalActionPerformed" | "GlobalActionPerformedTrigger" => None,
            "ChancePerExperience" => Some("GainExperience"),
            kind => Some(kind),
        };
        let event_kind = rules.first().and_then(required_kind).filter(|kind| {
            rules[1..]
                .iter()
                .all(|rule| required_kind(rule) == Some(*kind))
        });
        Self::Detailed { rules, event_kind }
    }

    fn hits(
        &self,
        kind: &str,
        ev: &TriggerEvent<'_>,
        source: &str,
        rng: &mut Xoshiro256PlusPlus,
    ) -> usize {
        match self {
            Self::MainAction => usize::from(ev.global_action_sub == Some(false)),
            Self::Single(rule) => usize::from(rule.matches(kind, ev, source, rng)),
            Self::Multiple(rules) => rules
                .iter()
                .filter(|rule| rule.matches(kind, ev, source, rng))
                .count(),
            Self::Detailed { rules, event_kind } if event_kind.is_none_or(|key| key == kind) => {
                rules
                    .iter()
                    .filter(|rule| trigger_matches(rule, ev, source, rng))
                    .count()
            }
            Self::Detailed { .. } => 0,
        }
    }
}

enum Slot {
    Potion,
    Extra(String),
    Toolbelt(String),
}

pub(super) struct Consumer<'a> {
    slot: Slot,
    item: String,
    dispatch: Dispatch<'a>,
    remaining: Option<u64>,
    // Tracked minimum stack size for multi-unit ToolbeltItemEquipped gates
    // (default 1 = only transition at depletion).
    min_required: u64,
    // An unlimited probe must keep the bonus live on later actions even
    // if the chance-based trigger never fires again.
    last_payment: Option<u64>,
}

pub(super) fn prepare<'a>(
    catalog: &'a GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
    finite: bool,
    ignore_unlock_requirements: bool,
) -> Vec<Consumer<'a>> {
    let slot_unlocked = |slot_id: &str| -> bool {
        if ignore_unlock_requirements || catalog.toolbelt_slots.is_empty() {
            return true;
        }
        let Some(slot_def) = catalog.toolbelt_slots.get(slot_id) else {
            return false;
        };
        slot_def.unlock_requirements.is_empty()
            || mi2_data::requirements::evaluate_requirements(
                &slot_def.unlock_requirements,
                profile,
                catalog,
            )
            .is_unlocked()
    };
    let potion_slot_unlocked = |item_id: &str| -> bool {
        if ignore_unlock_requirements || catalog.toolbelt_slots.is_empty() {
            return true;
        }
        let Some(tb) = catalog
            .items
            .get(item_id)
            .and_then(|item| item.capabilities.toolbelt.as_ref())
        else {
            return true;
        };
        let matching: Vec<_> = catalog
            .toolbelt_slots
            .iter()
            .filter(|(slot_id, slot_def)| {
                *slot_id == &tb.fits_in_slot || slot_def.fits_type == tb.fits_in_slot
            })
            .map(|(_, slot_def)| slot_def)
            .collect();
        matching.is_empty()
            || matching.iter().any(|slot_def| {
                slot_def.unlock_requirements.is_empty()
                    || mi2_data::requirements::evaluate_requirements(
                        &slot_def.unlock_requirements,
                        profile,
                        catalog,
                    )
                    .is_unlocked()
            })
    };
    let rules = |id: &str| {
        catalog
            .items
            .get(id)
            .and_then(|item| item.capabilities.toolbelt.as_ref())
            .map_or(&[][..], |tb| tb.consumes_on.as_slice())
    };
    let mut consumers = vec![];
    let mut seen_items: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (slot, cfg) in loadout.potion.iter_mut().map(|p| (Slot::Potion, p)).chain(
        loadout
            .extra_consumables
            .iter_mut()
            .map(|(id, c)| (Slot::Extra(id.clone()), c)),
    ) {
        let unlocked = match &slot {
            Slot::Potion => potion_slot_unlocked(&cfg.item_id),
            Slot::Extra(id) => !catalog.toolbelt_slots.contains_key(id) || slot_unlocked(id),
            Slot::Toolbelt(id) => slot_unlocked(id),
        };
        if !unlocked {
            cfg.enabled = false;
            continue;
        }
        let remaining = resolve_consumable_initial_stock(cfg, profile);
        if remaining == Some(0) {
            cfg.enabled = false;
            cfg.quantity_override = Some(0);
        } else if seen_items.contains(&cfg.item_id) {
            // Shadowed duplicate (e.g., item in both `potion` and `extra_consumables`, or two
            // `extra_consumables` keys): disable so stats never resurrect a depleted buff.
            cfg.enabled = false;
            cfg.quantity_override = Some(0);
        } else {
            // For items present in `catalog.items` placed in `extra_consumables`, only create a
            // skill-action `Consumer` when they have a `toolbelt` capability with non-empty
            // `consumes_on` rules (mirroring the `loadout.toolbelt` pass below). Keep
            // `Dispatch::MainAction` fallback for explicit `Slot::Potion` entries and for
            // catalog-absent synthetic test fixtures.
            let item_rules = match &slot {
                Slot::Potion => rules(&cfg.item_id),
                Slot::Extra(_) | Slot::Toolbelt(_) => match catalog.items.get(&cfg.item_id) {
                    Some(item) => {
                        let Some(tb) = item.capabilities.toolbelt.as_ref() else {
                            continue;
                        };
                        if tb.consumes_on.is_empty() {
                            continue;
                        }
                        tb.consumes_on.as_slice()
                    }
                    None => &[][..],
                },
            };
            seen_items.insert(cfg.item_id.clone());
            consumers.push(Consumer {
                slot,
                item: cfg.item_id.clone(),
                dispatch: Dispatch::new(item_rules),
                remaining,
                min_required: 1,
                last_payment: None,
            });
        }
    }

    // A potion or extra can also be represented in the toolbelt. Charge
    // that item through its configured slot only. A static tool has no rules.
    loadout.toolbelt.retain(|slot, item| {
        if loadout.potion.as_ref().is_some_and(|p| p.item_id == *item)
            || loadout.extra_consumables.contains_key(slot)
            || loadout
                .extra_consumables
                .values()
                .any(|c| c.item_id == *item)
        {
            return true;
        }
        if !slot_unlocked(slot) {
            return false;
        }
        let rules = rules(item);
        if rules.is_empty() {
            return true;
        }
        let remaining = finite.then(|| profile.owned_pool.consumable_quantity(item));
        if remaining == Some(0) {
            return false;
        }
        if !seen_items.insert(item.clone()) {
            return false;
        }
        consumers.push(Consumer {
            slot: Slot::Toolbelt(slot.clone()),
            item: item.clone(),
            dispatch: Dispatch::new(rules),
            remaining,
            min_required: 1,
            last_payment: None,
        });
        true
    });
    consumers
}

impl SimRuntime<'_> {
    pub(super) fn has_finite_consumers(&self) -> bool {
        self.consumers.iter().any(|c| c.remaining.is_some())
    }

    pub(super) fn has_active_consumer(&self, item_id: &str) -> bool {
        self.consumers.iter().any(|c| c.item == item_id)
    }

    pub(super) fn consumer_meets_min(&self, item_id: &str, min_qty: u64) -> bool {
        self.consumers
            .iter()
            .any(|c| c.item == item_id && c.remaining.is_none_or(|rem| rem >= min_qty))
    }

    pub(super) fn set_consumable_min_required(&mut self, item_id: &str, min_qty: u64) {
        let min_qty = min_qty.max(1);
        for consumer in &mut self.consumers {
            if consumer.item == item_id {
                consumer.min_required = consumer.min_required.max(min_qty);
            }
        }
    }

    pub(super) fn record_required_consumable_peak(
        &mut self,
        item_id: &str,
        consumed_before: u64,
        min_qty: u64,
    ) {
        let peak = consumed_before.saturating_add(min_qty.max(1));
        if let Some(previous) = self.preserved_consumable_peaks.get_mut(item_id) {
            *previous = (*previous).max(peak);
        } else {
            self.preserved_consumable_peaks
                .insert(item_id.to_owned(), peak);
        }
    }

    #[inline]
    pub fn emit_trigger(&mut self, ev: &TriggerEvent<'_>, rng: &mut Xoshiro256PlusPlus) {
        if !self.has_triggers() {
            return;
        }
        self.emit_trigger_slow(ev, rng);
    }

    #[cold]
    fn emit_trigger_slow(&mut self, ev: &TriggerEvent<'_>, rng: &mut Xoshiro256PlusPlus) {
        if !self.consumers.is_empty() {
            let kind = short_kind(ev.kind);
            // Move the vector, including its capacity, to permit updates to
            // the rest of the runtime without copying slot or item names.
            let mut active = std::mem::take(&mut self.consumers);
            active.retain_mut(|consumer| {
                let hits =
                    consumer
                        .dispatch
                        .hits(kind, ev, ev.entity.unwrap_or(&self.skill_id), rng);
                let payment_expired = consumer
                    .last_payment
                    .is_some_and(|tick| self.elapsed_ticks > tick);
                if hits == 0 && !payment_expired {
                    return true;
                }
                // A later charge already entails another unit. Otherwise
                // preserve the minimum stock for this later action.
                if hits == 0 || consumer.min_required > 1 {
                    let consumed_before = self
                        .consumables_consumed
                        .get(&consumer.item)
                        .copied()
                        .unwrap_or(0);
                    self.record_required_consumable_peak(
                        &consumer.item,
                        consumed_before,
                        consumer.min_required,
                    );
                }
                if payment_expired {
                    consumer.last_payment = None;
                }
                for _ in 0..hits {
                    let chance = self.toolbelt_preservation_chance(&consumer.item);
                    if roll_chance(rng, chance) {
                        self.record_preserved_consumable(&consumer.item);
                        continue;
                    }
                    self.record_consumable(&consumer.item, 1);
                    if consumer.remaining.is_none() {
                        consumer.last_payment = Some(self.elapsed_ticks);
                    }
                    if let Some(n) = &mut consumer.remaining {
                        *n -= 1;
                        let crossed = *n == 0 || *n < consumer.min_required;
                        if crossed || consumer.min_required > 1 {
                            let loadout = &mut self.working_loadout;
                            if let Some(p) = loadout
                                .potion
                                .as_mut()
                                .filter(|p| p.item_id == consumer.item)
                            {
                                p.quantity_override = Some(*n);
                                if *n == 0 {
                                    p.enabled = false;
                                }
                            }
                            for c in loadout
                                .extra_consumables
                                .values_mut()
                                .filter(|c| c.item_id == consumer.item)
                            {
                                c.quantity_override = Some(*n);
                                if *n == 0 {
                                    c.enabled = false;
                                }
                            }
                            if *n == 0 {
                                loadout.toolbelt.retain(|_, id| id != &consumer.item);
                            }
                            if let Slot::Toolbelt(id) = &consumer.slot
                                && *n == 0
                            {
                                loadout.toolbelt.remove(id);
                            }
                            if crossed {
                                self.mark_stats_dirty();
                                if *n == 0 {
                                    return false;
                                }
                            }
                        }
                    }
                }
                true
            });
            self.consumers = active;
        }

        // Bonus events can activate mid-trial. Consult the current event.
        if let Some(active) = self.active_astrology_bonus_event.as_mut()
            && active.is_activated
            && active.charges_left > 0
            && let Some(definition) = self.catalog.astrology_bonuses_events.get(&active.event_id)
        {
            let entity = ev.entity.unwrap_or(&self.skill_id);
            let hits = definition
                .consumes_on
                .iter()
                .filter(|rule| trigger_matches(rule, ev, entity, rng))
                .count() as i64;
            active.charges_left = (active.charges_left - hits).max(0);
            if active.charges_left == 0 {
                self.active_astrology_bonus_event = None;
                self.astrology_bonus_slot_occupied = false;
                self.mark_stats_dirty();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::profile::ConsumableSlotConfig;
    use mi2_data::{CurrencyQty, Item, ItemCapabilities, ToolbeltCapability};
    use rand_core::SeedableRng;

    fn tool(id: &str, chances: &[f64]) -> Item {
        Item {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            display_name_plural: None,
            description: None,
            bank_tags: vec![],
            sells_for: CurrencyQty {
                currency_id: "Gold".into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: id.into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: chances
                        .iter()
                        .map(|chance| TypedData {
                            kind: "MelvorBase:ChancePerExperience".into(),
                            data: serde_json::json!({"ScaleFactor": 1. / chance}),
                        })
                        .collect(),
                }),
                ..Default::default()
            },
            ignore_completion: false,
        }
    }

    #[test]
    fn prepared_rules_and_interpreted_rules_have_identical_rolls() {
        use serde_json::json;
        for (kind, data) in [
            (
                "GainExperience",
                json!({"Chance":0.8,"Component":{"Entity":"Smithing"},"MaxQuantity":null}),
            ),
            (
                "ArtisanPerformStep",
                json!({"Chance":0.4,"MinRecipeSteps":2,"Recipe":null}),
            ),
            (
                "GainExperience",
                json!({"Component":{"Entity":"MelvorBase:EventBus"},"MinQuantity":1}),
            ),
            (
                "ActionGainItem",
                json!({"Component":{"Entity":"MelvorBase:Bank"},"Chance":0.5}),
            ),
            ("GlobalActionPerformedTrigger", json!({"IsSubAction":true})),
            (
                "ChancePerExperience",
                json!({"ScaleFactor":7,"Chance":0.75}),
            ),
            ("ArtisanPerformStep", json!({"Recipe":"Test","Chance":0.25})),
        ] {
            let raw = [TypedData {
                kind: format!("MelvorBase:{kind}"),
                data,
            }];
            let listener = Dispatch::new(&raw);
            for seed in 0..32 {
                let mut a = Xoshiro256PlusPlus::seed_from_u64(seed);
                let mut b = a.clone();
                for kind in [
                    "MelvorBase:GainExperience",
                    "Alt:ArtisanPerformStep",
                    "ActionGainItem",
                ] {
                    for source in ["Mining", "Smithing"] {
                        for steps in [None, Some(1), Some(2), Some(3)] {
                            let ev = TriggerEvent {
                                kind,
                                recipe_steps: steps,
                                recipe_id: Some("Test"),
                                global_action_sub: Some(steps != Some(2)),
                                xp_amount: Some(1.5),
                                ..Default::default()
                            };
                            let expected = trigger_matches(&raw[0], &ev, source, &mut a);
                            assert_eq!(
                                listener.hits(short_kind(ev.kind), &ev, source, &mut b),
                                usize::from(expected)
                            );
                            assert_eq!(a.clone().next_u64(), b.clone().next_u64());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn category_lists_keep_duplicate_payments_filters_and_random_draws() {
        use serde_json::json;
        let make = |data| TypedData {
            kind: "MelvorBase:CookRecipe".into(),
            data,
        };
        let mut rules = vec![
            make(json!({"Component":{"Entity":"Cooking"},"Category":"Basic","Chance":0.4})),
            make(json!({"Category":"Advanced","Chance":0.8,"MustBeSuccessful":true})),
            make(json!({"Category":"Basic","Chance":0.3})),
            make(
                json!({"Recipe":"Bread","Subcategory":"Bake","SuccessfulActionOnly":true,"Chance":0.2}),
            ),
            make(json!({"MinRecipeSteps":2,"FailedActionOnly":true,"Chance":0.5})),
        ];
        for detailed in [false, true] {
            if detailed {
                // One unsupported filter sends the entire set to the interpreter.
                rules.insert(2, make(json!({"Item":"Food","Chance":0.9})));
            }
            let dispatch = Dispatch::new(&rules);
            assert_eq!(matches!(dispatch, Dispatch::Detailed { .. }), detailed);
            for seed in 0..16 {
                let mut a = Xoshiro256PlusPlus::seed_from_u64(seed);
                let mut b = a.clone();
                for kind in ["Other:CookRecipe", "CookRecipe", "GainExperience"] {
                    for entity in ["Cooking", "Other"] {
                        for category_id in [None, Some("Basic"), Some("Advanced")] {
                            for was_successful in [None, Some(false), Some(true)] {
                                for subcategory_id in [None, Some("Bake"), Some("Other")] {
                                    let ev = TriggerEvent {
                                        kind,
                                        category_id,
                                        subcategory_id,
                                        was_successful,
                                        recipe_id: Some("Bread"),
                                        recipe_steps: Some(2),
                                        item_id: Some("Food"),
                                        ..Default::default()
                                    };
                                    let expected = rules
                                        .iter()
                                        .filter(|rule| trigger_matches(rule, &ev, entity, &mut a))
                                        .count();
                                    assert_eq!(
                                        dispatch.hits(short_kind(ev.kind), &ev, entity, &mut b),
                                        expected
                                    );
                                    assert_eq!(a.clone().next_u64(), b.clone().next_u64());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn detailed_kind_filter_preserves_special_and_unknown_listeners() {
        use serde_json::json;
        let rule = |kind: &str, data| TypedData {
            kind: kind.into(),
            data,
        };
        let xp = || {
            rule(
                "Mod:ChancePerExperience",
                json!({"ScaleFactor": 4, "Chance": 0.6}),
            )
        };
        let unknown = || rule("Mod:Custom", json!({"UnknownField": 1, "Chance": 0.5}));
        let global = || {
            rule(
                "Mod:GlobalActionPerformed",
                json!({"IsSubAction": false, "Chance": 0.8}),
            )
        };
        let gain = || {
            rule(
                "Mod:GainExperience",
                json!({"MinQuantity": 0.5, "Chance": 0.7}),
            )
        };
        for rules in [
            vec![],
            vec![xp(), gain(), xp()],
            vec![unknown(), unknown()],
            vec![unknown(), xp(), global(), unknown()],
            vec![global()],
        ] {
            let dispatch = Dispatch::new(&rules);
            for seed in 0..32 {
                let mut original = Xoshiro256PlusPlus::seed_from_u64(seed);
                let mut prepared = original.clone();
                for kind in ["", "Custom", "Other:GainExperience", "Other:Other:Custom"] {
                    for global_action_sub in [None, Some(false), Some(true)] {
                        for xp_amount in [None, Some(0.0), Some(1.0), Some(5.0)] {
                            let ev = TriggerEvent {
                                kind,
                                global_action_sub,
                                xp_amount,
                                ..Default::default()
                            };
                            let expected = if rules.is_empty() {
                                usize::from(global_action_sub == Some(false))
                            } else {
                                rules
                                    .iter()
                                    .filter(|rule| {
                                        trigger_matches(rule, &ev, "Mining", &mut original)
                                    })
                                    .count()
                            };
                            assert_eq!(
                                dispatch.hits(short_kind(kind), &ev, "Mining", &mut prepared),
                                expected
                            );
                            assert_eq!(prepared.clone().next_u64(), original.clone().next_u64());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn optional_bonus_needs_a_live_charge_after_the_last_random_payment() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert("potion".into(), tool("potion", &[1.]));
        let profile = PlayerProfile::default();
        let target = SkillActionTarget::Mining {
            recipe_id: "Mine".into(),
        };
        let cfg = SkillSimConfig::default();
        let kit = SkillLoadout {
            potion: Some(ConsumableSlotConfig::new("potion", DepletionMode::Infinite)),
            ..Default::default()
        };
        let mut rt = SimRuntime::new(&catalog, &profile, &kit, &target, &cfg);
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(10);
        let other = TriggerEvent {
            kind: "MelvorBase:ActionGainItem",
            ..Default::default()
        };
        rt.elapsed_ticks = 10;
        rt.emit_trigger(
            &TriggerEvent {
                kind: "MelvorBase:GainExperience",
                xp_amount: Some(1.),
                ..Default::default()
            },
            &mut rng,
        );
        rt.emit_trigger(&other, &mut rng);
        assert_eq!(rt.consumables_consumed["potion"], 1);
        assert!(
            rt.preserved_consumable_peaks.is_empty(),
            "same action can use its last charge"
        );
        for tick in [20, 30, 40] {
            rt.elapsed_ticks = tick;
            rt.emit_trigger(&other, &mut rng);
        }
        assert_eq!(rt.consumables_consumed["potion"], 1);
        assert_eq!(rt.preserved_consumable_peaks["potion"], 2);
        assert_eq!(rt.preservation_procs, 0);
    }

    #[test]
    fn simultaneous_triggers_do_not_roll_again_after_depletion_or_for_duplicate_slots() {
        let mut catalog = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        let mut kit = SkillLoadout {
            potion: Some(ConsumableSlotConfig::new("potion", DepletionMode::Deplete)),
            ..Default::default()
        };
        let rules = [
            ("potion", &[0.5, 0.25][..], 1u64),
            ("extra", &[0.125][..], 3),
            ("tool", &[0.75, 0.5][..], 4),
        ];
        for (id, chances, n) in rules {
            catalog.items.insert(id.into(), tool(id, chances));
            profile.owned_pool.set_bank_quantity(id, n);
            kit.toolbelt.insert(id.into(), id.into());
        }
        kit.extra_consumables.insert(
            "extra".into(),
            ConsumableSlotConfig::new("extra", DepletionMode::Deplete),
        );
        let target = SkillActionTarget::Mining {
            recipe_id: "Mine".into(),
        };
        profile.set_skill_level(target.skill_id(), 1);
        let cfg = SkillSimConfig {
            enforce_ingredient_stock: true,
            ..Default::default()
        };
        for seed in 0..96 {
            let mut rt = SimRuntime::new(&catalog, &profile, &kit, &target, &cfg);
            let mut expected = Xoshiro256PlusPlus::seed_from_u64(seed);
            let mut rng = expected.clone();
            let mut remaining = rules.map(|(_, _, n)| n);
            for _ in 0..8 {
                // All trigger rolls for a live slot occur before consumption,
                // even when only its final charge remains.
                for (i, (_, chances, _)) in rules.iter().enumerate() {
                    if remaining[i] == 0 {
                        continue;
                    }
                    let hits = chances
                        .iter()
                        .filter(|p| roll_chance(&mut expected, **p))
                        .count() as u64;
                    remaining[i] = remaining[i].saturating_sub(hits);
                }
                rt.emit_trigger(
                    &TriggerEvent {
                        kind: "MelvorBase:GainExperience",
                        xp_amount: Some(1.),
                        ..Default::default()
                    },
                    &mut rng,
                );
                for (i, (id, _, initial)) in rules.iter().enumerate() {
                    assert_eq!(
                        rt.consumables_consumed.get(*id).copied().unwrap_or(0),
                        initial - remaining[i]
                    );
                }
                assert_eq!(
                    rt.working_loadout.potion.as_ref().unwrap().enabled,
                    remaining[0] != 0
                );
                assert_eq!(
                    rt.working_loadout.extra_consumables["extra"].enabled,
                    remaining[1] != 0
                );
                assert_eq!(
                    rt.working_loadout.toolbelt.contains_key("tool"),
                    remaining[2] != 0
                );
                assert_eq!(
                    rng.clone().next_u64(),
                    expected.clone().next_u64(),
                    "seed {seed}"
                );
            }
        }
        assert!(kit.potion.unwrap().enabled);
        assert_eq!(profile.owned_pool.bank_quantity("tool"), 4);
    }

    #[test]
    fn sparse_payments_keep_zero_and_never_reopen_the_starting_balance() {
        let mut p = PlayerProfile::default();
        let catalog = GameCatalog::default();
        let target = SkillActionTarget::Mining {
            recipe_id: "Mine".into(),
        };
        p.set_skill_level(target.skill_id(), 1);
        p.owned_pool.set_bank_quantity("ore", 2);
        p.owned_pool.set_currency("coins", 4);
        let cfg = SkillSimConfig {
            enforce_ingredient_stock: true,
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        };
        let mut rt = SimRuntime::new(&catalog, &p, &SkillLoadout::default(), &target, &cfg);
        assert!(matches!(rt.working_profile, std::borrow::Cow::Borrowed(_)));
        let items = vec![("ore".into(), 1)];
        let currencies = vec![("coins".into(), 2)];
        for _ in 0..2 {
            assert!(rt.can_afford_costs(&items, &currencies));
            rt.pay_costs(&items, &currencies);
        }
        assert!(!rt.can_afford_costs(&items, &[]));
        assert!(!rt.can_afford_costs(&[], &currencies));
        assert_eq!(p.owned_pool.bank_quantity("ore"), 2);
        assert_eq!(p.owned_pool.currency("coins"), 4);
    }

    #[test]
    fn multi_unit_min_required_updates_quantity_override_and_peaks_on_crossing() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert("pick".into(), tool("pick", &[1.]));
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_consumable_quantity("pick", 5);
        let target = SkillActionTarget::Thieving {
            recipe_id: "Vault".into(),
        };
        let cfg = SkillSimConfig {
            enforce_ingredient_stock: true,
            ..Default::default()
        };
        let mut kit = SkillLoadout::default();
        kit.extra_consumables.insert(
            "slot".into(),
            ConsumableSlotConfig::new("pick", DepletionMode::Deplete),
        );
        let mut rt = SimRuntime::new(&catalog, &profile, &kit, &target, &cfg);
        rt.set_consumable_min_required("pick", 3);
        rt.clear_stats_dirty();
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let ev = TriggerEvent {
            kind: "MelvorBase:GainExperience",
            xp_amount: Some(1.),
            ..Default::default()
        };

        // 5 -> 4: still >= 3
        rt.emit_trigger(&ev, &mut rng);
        assert_eq!(
            rt.working_loadout.extra_consumables["slot"].quantity_override,
            Some(4)
        );
        assert!(rt.working_loadout.extra_consumables["slot"].enabled);
        assert!(!rt.is_stats_dirty());
        assert_eq!(rt.preserved_consumable_peaks["pick"], 3);

        // 4 -> 3: still >= 3
        rt.emit_trigger(&ev, &mut rng);
        assert_eq!(
            rt.working_loadout.extra_consumables["slot"].quantity_override,
            Some(3)
        );
        assert!(!rt.is_stats_dirty());
        assert_eq!(rt.preserved_consumable_peaks["pick"], 4);

        // 3 -> 2: crosses min - 1, must update quantity_override AND mark stats dirty
        rt.emit_trigger(&ev, &mut rng);
        assert_eq!(
            rt.working_loadout.extra_consumables["slot"].quantity_override,
            Some(2)
        );
        assert!(rt.working_loadout.extra_consumables["slot"].enabled);
        assert!(rt.is_stats_dirty());
        assert_eq!(rt.preserved_consumable_peaks["pick"], 5);

        // Unlimited probe with min_required > 1: spend 1 then later non-charging action needs 1 + 3 = 4
        let inf_kit = SkillLoadout {
            extra_consumables: [(
                "slot".into(),
                ConsumableSlotConfig::new("pick", DepletionMode::Infinite),
            )]
            .into(),
            ..Default::default()
        };
        let mut inf_rt = SimRuntime::new(&catalog, &profile, &inf_kit, &target, &cfg);
        inf_rt.set_consumable_min_required("pick", 3);
        inf_rt.elapsed_ticks = 10;
        inf_rt.emit_trigger(&ev, &mut rng);
        assert_eq!(inf_rt.consumables_consumed["pick"], 1);
        assert_eq!(inf_rt.preserved_consumable_peaks["pick"], 3);
        inf_rt.elapsed_ticks = 20;
        inf_rt.emit_trigger(
            &TriggerEvent {
                kind: "MelvorBase:ActionGainItem",
                ..Default::default()
            },
            &mut rng,
        );
        assert_eq!(inf_rt.consumables_consumed["pick"], 1);
        assert_eq!(inf_rt.preserved_consumable_peaks["pick"], 4);
    }
}
