use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::evaluate_requirements;
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::skills::{
    SimRuntime, SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopCondition, StopReason,
    TriggerEvent, next_double, next_double_range, next_inclusive_i64, roll_chance,
};
use crate::stats::{
    AggregatedStats, TICK_INTERVAL_MS, combine_group_a, combine_group_c, ms_to_ticks,
};

// ==================== Woodcutting (docs/formula-spec.md §5.2) ====================

mod rolls;
pub(crate) use rolls::WoodRolls;

struct WoodcuttingDropSpec {
    item_id: String,
    chance: f64,
    quantity: u64,
}

struct WoodcuttingCache {
    stats: AggregatedStats,
    interval_ticks: u64,
    max_health: i64,
    product_qty: u64,
    doubling_chance: f64,
    instant_cut_chance: f64,
    weak_spot_chance: f64,
    double_damage_chance: f64,
    xp_per_cut: f64,
    on_hit_items: Vec<WoodcuttingDropSpec>,
    on_cut_items: Vec<WoodcuttingDropSpec>,
    overgrowth_chances: Vec<(String, f64, Vec<String>)>,
}

impl WoodcuttingCache {
    #[inline]
    fn award_cut(
        &self,
        rt: &mut SimRuntime<'_>,
        product: &str,
        buffer: Option<&mut u64>,
        rng: &mut Xoshiro256PlusPlus,
    ) {
        rt.actions_completed += 1;
        rt.successful_actions += 1;
        for drop in &self.on_cut_items {
            if drop.quantity > 0 && roll_chance(rng, drop.chance) {
                let mut qty = drop.quantity;
                if roll_chance(rng, self.doubling_chance) {
                    qty *= 2;
                    rt.doubling_procs += 1;
                }
                rt.record_byproduct(&drop.item_id, qty, rng);
            }
        }
        let mut qty = self.product_qty;
        if roll_chance(rng, self.doubling_chance) {
            qty *= 2;
            rt.doubling_procs += 1;
        }
        if let Some(buffer) = buffer {
            *buffer += qty;
        } else {
            rt.record_primary_item(product, qty, rng);
        }
        rt.add_active_skill_xp(self.xp_per_cut, rng);
    }

    /// With fixed one-point damage and no hit effects, the only intervening
    /// events are a timeout, cancellation or the requested drop. Still roll
    /// every hit, and settle the entire cut if its last hit fulfills the order.
    fn plain_trees(
        &self,
        rt: &mut SimRuntime<'_>,
        hit: &WoodcuttingDropSpec,
        product: &str,
        mut buffer: Option<&mut u64>,
        rng: &mut Xoshiro256PlusPlus,
    ) {
        if let Some(logs) = buffer.as_deref_mut()
            && self.on_cut_items.is_empty()
            && hit.quantity > 0
            && hit.chance > 0.
            && hit.chance < 1.
            && let StopCondition::TargetItemQty { item_id, quantity } = &rt.cfg.stop_condition
            && item_id == &hit.item_id
            && quantity.checked_add(hit.quantity - 1).is_some()
        {
            self.roll_hit_order(rt, hit, *quantity, logs, rng);
            return;
        }
        loop {
            for hp in (1..=self.max_health).rev() {
                if !rt.advance_ticks(self.interval_ticks) {
                    return;
                }
                rt.sub_actions_performed += 1;
                rt.woodcutting_damage_dealt += 1;
                if hit.quantity > 0 && roll_chance(rng, hit.chance) {
                    rt.record_byproduct(&hit.item_id, hit.quantity, rng);
                    if hp > 1 && rt.should_stop_now() {
                        return;
                    }
                }
            }
            self.award_cut(rt, product, buffer.as_deref_mut(), rng);
            // The next level may unlock a modifier. Rebuild and recheck
            // the fast path before the very next hit.
            if rt.is_stats_dirty() || rt.should_stop_now() {
                return;
            }
        }
    }

    /// When no other event uses the RNG, the next drop can be several
    /// hundred hits away. Group the accounting, never the random draws.
    fn roll_hit_order(
        &self,
        rt: &mut SimRuntime<'_>,
        hit: &WoodcuttingDropSpec,
        target: u64,
        logs: &mut u64,
        rng: &mut Xoshiro256PlusPlus,
    ) {
        let hp = self.max_health as u64;
        let interval = self.interval_ticks.max(1);
        let mut partial = 0;
        // advance_ticks handles the first hit, including a partial final
        // interval. Never consume a hit beyond its next cancellation poll.
        loop {
            let block = 64 - (rt.advance_calls & 63);
            if !rt.advance_ticks(interval) {
                return;
            }
            let mut count =
                1 + ((rt.effective_limit_ticks - rt.elapsed_ticks) / interval).min(block - 1);
            // The last cut in a block may unlock new stats, but an earlier
            // cut must not. Preserve the exact per-cut addition order.
            if rt.cfg.progression_mode == super::ProgressionMode::Dynamic
                && rt.active_skill_level < rt.cfg.skill_level_cap
            {
                let mut xp = rt.active_skill_xp;
                for cut in 1..=(partial + count) / hp {
                    xp += self.xp_per_cut;
                    if xp >= rt.active_skill_next_xp {
                        count = cut * hp - partial;
                        break;
                    }
                }
            }
            let needed = target - rt.stop_target_produced;
            let mut gained = 0;
            for n in 0..count {
                if next_double(rng) <= hit.chance {
                    gained += hit.quantity;
                    if gained >= needed {
                        count = n + 1;
                        break;
                    }
                }
            }
            if rt.cfg.cancel_token.is_some() {
                rt.advance_calls = rt.advance_calls.wrapping_add(count - 1);
            }
            rt.elapsed_ticks += (count - 1) * interval;
            rt.sub_actions_performed += count;
            rt.woodcutting_damage_dealt += count;
            if gained > 0 {
                rt.record_byproduct(&hit.item_id, gained, rng);
            }
            let cuts = (partial + count) / hp;
            partial = (partial + count) % hp;
            rt.actions_completed += cuts;
            rt.successful_actions += cuts;
            *logs += cuts * self.product_qty;
            for _ in 0..cuts {
                rt.add_active_skill_xp(self.xp_per_cut, rng);
            }
            if rt.is_stats_dirty() || rt.should_stop_now() {
                return;
            }
        }
    }
}

fn build_woodcutting_cache(
    rt: &mut SimRuntime<'_>,
    recipe: &mi2_data::WoodcuttingRecipe,
    active_overgrowth: &mi2_data::profile::OvergrowthStacks,
) -> WoodcuttingCache {
    let mut ctx = rt.base_modifier_context().with_recipe(&recipe.id);
    if let Some(cat) = &recipe.category {
        ctx = ctx.with_category(cat);
    }
    ctx.subcategory_id = recipe.subcategory.clone();
    ctx.active_overgrowth_effects = active_overgrowth
        .get(&recipe.id)
        .into_iter()
        .flatten()
        .filter(|&(_, &stacks)| stacks > 0)
        .map(|(id, _)| id.clone())
        .collect();

    let stats = rt.aggregate(&ctx);
    let flat_int = stats.component_value("MelvorBase:WoodcuttingAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:WoodcuttingAction", "PercentInterval");
    let interval_ms = combine_group_a(recipe.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);

    let flat_hp = stats.component_value("MelvorBase:WoodcuttingAction", "FlatMaxHealth");
    let pct_hp = stats.component_value("MelvorBase:WoodcuttingAction", "PercentMaxHealth");
    let max_health = combine_group_a(recipe.base_max_health as f64, flat_hp, pct_hp)
        .ceil()
        .max(1.0) as i64;

    let flat_qty = stats.component_value("MelvorBase:WoodcuttingAction", "FlatProductQuantity");
    let product_qty = (recipe.product.quantity + flat_qty.trunc() as i64).max(1) as u64;

    let mut on_hit_items = Vec::with_capacity(recipe.random_products_per_hit.len());
    for entry in &recipe.random_products_per_hit {
        let item_ctx = ctx.clone().with_item(&entry.item_id);
        let [flat_c, pct_c, flat_q] = rt.components(
            &item_ctx,
            "MelvorBase:WoodcuttingAction",
            [
                "FlatOnHitItemChance",
                "PercentOnHitItemChance",
                "FlatOnHitItemQuantity",
            ],
        );
        let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
        let quantity = (entry.quantity + flat_q.trunc() as i64).max(0) as u64;
        on_hit_items.push(WoodcuttingDropSpec {
            item_id: entry.item_id.clone(),
            chance,
            quantity,
        });
    }

    let mut on_cut_items = Vec::with_capacity(recipe.random_products_per_cut.len());
    for entry in &recipe.random_products_per_cut {
        let item_ctx = ctx.clone().with_item(&entry.item_id);
        let [flat_c, pct_c, flat_q] = rt.components(
            &item_ctx,
            "MelvorBase:WoodcuttingAction",
            [
                "FlatOnCutItemChance",
                "PercentOnCutItemChance",
                "FlatOnCutItemQuantity",
            ],
        );
        let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
        let quantity = (entry.quantity + flat_q.trunc() as i64).max(0) as u64;
        on_cut_items.push(WoodcuttingDropSpec {
            item_id: entry.item_id.clone(),
            chance,
            quantity,
        });
    }

    let mut overgrowth_chances = Vec::new();
    for eff in rt.catalog.overgrowth_effects.values() {
        let mut eff_ctx = ctx.clone();
        eff_ctx.effect = Some(eff.id.clone());
        let [app_chance] = rt.components(
            &eff_ctx,
            "MelvorBase:WoodcuttingAction",
            ["ApplicationChance"],
        );
        if app_chance > 0.0 {
            // The source category gates the roll. AppliesToCategory describes
            // receivers. Rebuild this list at level changes, never per hit.
            let receivers = rt
                .catalog
                .woodcutting_recipes
                .values()
                .filter(|other| {
                    other.category.as_ref() == Some(&eff.applies_to_category)
                        && rt.entry_unlocked_slice(
                            &rt.catalog.effective_woodcutting_recipe_requirements(other),
                        )
                })
                .map(|r| r.id.clone())
                .collect();
            overgrowth_chances.push((eff.id.clone(), app_chance, receivers));
        }
    }

    let xp_per_cut = stats.compute_xp_to_add(recipe.base_experience).final_value;
    let doubling_chance = stats.component_value("MelvorBase:WoodcuttingAction", "DoublingChance");
    let instant_cut_chance =
        stats.component_value("MelvorBase:WoodcuttingAction", "InstantCutChance");
    let weak_spot_chance = stats.component_value("MelvorBase:WoodcuttingAction", "WeakSpotChance");
    let double_damage_chance =
        stats.component_value("MelvorBase:WoodcuttingAction", "DoubleDamageChance");

    WoodcuttingCache {
        stats,
        interval_ticks: ms_to_ticks(interval_ms),
        max_health,
        product_qty,
        doubling_chance,
        instant_cut_chance,
        weak_spot_chance,
        double_damage_chance,
        xp_per_cut,
        on_hit_items,
        on_cut_items,
        overgrowth_chances,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_woodcutting(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    recipe_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, shared);
    let Some(recipe) = catalog.woodcutting_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_woodcutting_recipe_requirements(recipe);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);

    let mut active_overgrowth = profile.woodcutting_overgrowth.clone();
    let mut cache = match shared {
        Some(s) => s.get_or_init(|| build_woodcutting_cache(&mut rt, recipe, &active_overgrowth)),
        None => std::sync::Arc::new(build_woodcutting_cache(&mut rt, recipe, &active_overgrowth)),
    };
    rt.clear_stats_dirty();

    rt.check_output_bound(
        1 + recipe.random_products_per_hit.len() + recipe.random_products_per_cut.len(),
    );
    let fast_primary = rt.capacity.is_none()
        && !rt.has_triggers()
        && !rt.needs_live_totals()
        && rt.stop_target_item.as_deref() != Some(recipe.product.item_id.as_str());
    let mut buffered_primary = 0u64;
    let mut tree_hp = cache.max_health;
    let mut need_reset = false;

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            if buffered_primary > 0 {
                super::accumulate(
                    &mut rt.items_produced,
                    &recipe.product.item_id,
                    buffered_primary,
                );
                buffered_primary = 0;
            }
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            let old_max = cache.max_health;
            cache =
                std::sync::Arc::new(build_woodcutting_cache(&mut rt, recipe, &active_overgrowth));
            rt.clear_stats_dirty();
            if !need_reset && cache.max_health != old_max {
                tree_hp = tree_hp.min(cache.max_health).max(1);
            }
        }
        if need_reset {
            tree_hp = cache.max_health;
            need_reset = false;
        }

        if matches!(cfg.stop_condition, StopCondition::TargetItemQty { .. })
            && tree_hp == cache.max_health
            && rt.capacity.is_none()
            && !rt.has_triggers()
            && access.is_empty()
            && rt.active_rare_bonus_event.is_none()
            && cache.instant_cut_chance == 0.
            && cache.weak_spot_chance == 0.
            && cache.double_damage_chance == 0.
            && cache.doubling_chance == 0.
            && cache.overgrowth_chances.is_empty()
            && !active_overgrowth.contains_key(recipe_id)
            && let [hit] = cache.on_hit_items.as_slice()
        {
            if fast_primary
                && let Some(rolls) = shared.and_then(|s| s.wood_rolls.as_deref())
                && rolls.apply(&cache, hit, &mut rt, &mut buffered_primary, rng)
            {
                need_reset = true;
                continue;
            }
            cache.plain_trees(
                &mut rt,
                hit,
                &recipe.product.item_id,
                fast_primary.then_some(&mut buffered_primary),
                rng,
            );
            need_reset = true;
            continue;
        }

        if !rt.advance_ticks_for_action(cache.interval_ticks) {
            break;
        }
        if rt.is_stats_dirty() {
            cache =
                std::sync::Arc::new(build_woodcutting_cache(&mut rt, recipe, &active_overgrowth));
            rt.clear_stats_dirty();
        }
        rt.sub_actions_performed += 1;

        // Per-hit random items
        for drop in &cache.on_hit_items {
            if drop.quantity > 0 && roll_chance(rng, drop.chance) {
                let mut qty = drop.quantity;
                if roll_chance(rng, cache.doubling_chance) {
                    qty *= 2;
                    rt.doubling_procs += 1;
                }
                rt.record_byproduct(&drop.item_id, qty, rng);
            }
        }

        // Damage to tree health (`docs/formula-spec.md` §5.2)
        let mut dmg = 1_i64;
        let mut is_instant = false;
        let mut is_double_damage = false;
        if tree_hp > 1 {
            if roll_chance(rng, cache.instant_cut_chance) {
                dmg = tree_hp;
                is_instant = true;
            } else {
                if roll_chance(rng, cache.weak_spot_chance) {
                    dmg = 3 + ((0.1 * (cache.max_health as f64)).trunc() as i64);
                }
                if roll_chance(rng, cache.double_damage_chance) {
                    dmg *= 2;
                    is_double_damage = true;
                    rt.woodcutting_double_damage_procs += 1;
                }
            }
        }
        rt.woodcutting_damage_dealt += dmg.max(0) as u64;
        tree_hp = (tree_hp - dmg).max(0);

        // One shared hit roll adds duration to every currently unlocked receiver.
        for (effect, chance, receivers) in &cache.overgrowth_chances {
            if roll_chance(rng, *chance) {
                for id in receivers {
                    if let Some(effects) = active_overgrowth.get_mut(id.as_str()) {
                        if let Some(stacks) = effects.get_mut(effect.as_str()) {
                            if id == recipe_id && *stacks == 0 {
                                rt.mark_stats_dirty();
                            }
                            *stacks = stacks.saturating_add(1);
                        } else {
                            if id == recipe_id {
                                rt.mark_stats_dirty();
                            }
                            effects.insert(effect.clone(), 1);
                        }
                    } else {
                        if id == recipe_id {
                            rt.mark_stats_dirty();
                        }
                        let mut m = std::collections::BTreeMap::new();
                        m.insert(effect.clone(), 1);
                        active_overgrowth.insert(id.clone(), m);
                    }
                }
            }
        }

        // `TreeDamaged` + `EventBus.ActionPerformed` (`IsSubAction: false`) fire on every hit
        access.snapshot_before(&rt);
        if rt.has_triggers() {
            rt.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:WoodcuttingDamageTree",
                    global_action_sub: Some(false),
                    recipe_id: Some(&recipe.id),
                    category_id: recipe.category.as_deref(),
                    subcategory_id: recipe.subcategory.as_deref(),
                    damage: Some(dmg),
                    double_damage: Some(is_double_damage),
                    ..Default::default()
                },
                rng,
            );
        }
        access.record_after(&mut rt);

        let cut = tree_hp == 0;
        if cut {
            if is_instant {
                rt.woodcutting_instant_cuts += 1;
            }
            cache.award_cut(
                &mut rt,
                &recipe.product.item_id,
                fast_primary.then_some(&mut buffered_primary),
                rng,
            );

            if let Some(effects) = active_overgrowth.get_mut(recipe_id) {
                effects.retain(|_, stacks| {
                    *stacks = stacks.saturating_sub(1);
                    if *stacks == 0 {
                        rt.mark_stats_dirty();
                    }
                    *stacks > 0
                });
                if effects.is_empty() {
                    active_overgrowth.remove(recipe_id);
                }
            }

            access.snapshot_before(&rt);
            if rt.has_triggers() {
                rt.emit_trigger(
                    &TriggerEvent {
                        kind: "MelvorBase:WoodcuttingCutTree",
                        recipe_id: Some(&recipe.id),
                        category_id: recipe.category.as_deref(),
                        subcategory_id: recipe.subcategory.as_deref(),
                        damage: Some(dmg),
                        double_damage: Some(is_double_damage),
                        instant: Some(is_instant),
                        ..Default::default()
                    },
                    rng,
                );
            }
            access.record_after(&mut rt);

            // Defer tree_hp reset until after top-of-loop `is_stats_dirty()` rebuild
            need_reset = true;
        }
        rt.flush_deferred_rare_tick();
    }

    if buffered_primary > 0 {
        super::accumulate(
            &mut rt.items_produced,
            &recipe.product.item_id,
            buffered_primary,
        );
    }
    if rt.is_stats_dirty() {
        cache = std::sync::Arc::new(build_woodcutting_cache(&mut rt, recipe, &active_overgrowth));
    }
    let final_stats = match std::sync::Arc::try_unwrap(cache) {
        Ok(c) => c.stats,
        Err(c) => c.stats.clone(),
    };
    let mut out = rt.finish(final_stats);
    out.final_overgrowth = Some(active_overgrowth);
    out
}

// ==================== Mining (docs/formula-spec.md §5.3) ====================

struct MiningDropSpec {
    item_id: String,
    chance: f64,
    quantity: u64,
}

struct MiningCache {
    stats: AggregatedStats,
    interval_ticks: u64,
    product_qty: u64,
    min_prospecting: f64,
    rock_break_chance: f64,
    doubling_chance: f64,
    additional_qty_chance: f64,
    shatter_chance: f64,
    bar_chance: f64,
    xp_per_break: f64,
    on_hit_items: Vec<MiningDropSpec>,
}

fn build_mining_cache(rt: &SimRuntime<'_>, recipe: &mi2_data::MiningRecipe) -> MiningCache {
    let mut ctx = rt.base_modifier_context().with_recipe(&recipe.id);
    if let Some(cat) = &recipe.category {
        ctx = ctx.with_category(cat);
    }
    ctx.subcategory_id = recipe.subcategory.clone();

    let stats = rt.aggregate(&ctx);
    let flat_int = stats.component_value("MelvorBase:MiningAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:MiningAction", "PercentInterval");
    let interval_ms = combine_group_a(recipe.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);

    let flat_qty = stats.component_value("MelvorBase:MiningAction", "FlatProductQuantity");
    let product_qty = (recipe.product.quantity + flat_qty.trunc() as i64).max(1) as u64;

    let min_prospecting = stats
        .component_value("MelvorBase:MiningAction", "FlatMinimumProspecting")
        .max(0.0);
    let pct_break =
        stats.component_value("MelvorBase:MiningAction", "PercentIncreaseRockBreakChance");
    let rock_break_chance = (recipe.base_product_chance * (1.0 + pct_break)).clamp(0.0, 1.0);

    let mut on_hit_items = Vec::with_capacity(recipe.random_products_per_hit.len());
    for entry in &recipe.random_products_per_hit {
        let item_ctx = ctx.clone().with_item(&entry.item_id);
        let [flat_c, pct_c] = rt.components(
            &item_ctx,
            "MelvorBase:MiningAction",
            ["FlatOnHitItemChance", "PercentOnHitItemChance"],
        );
        let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
        // A nonpositive or nonfinite probability does not consume RNG.
        if chance.is_finite() && chance > 0.0 {
            on_hit_items.push(MiningDropSpec {
                item_id: entry.item_id.clone(),
                chance,
                quantity: entry.quantity.max(1) as u64,
            });
        }
    }

    let xp_per_break = stats.compute_xp_to_add(recipe.base_experience).final_value;
    let doubling_chance = stats.component_value("MelvorBase:MiningAction", "DoublingChance");
    let stone_chance = stats.component_value("MelvorBase:MiningAction", "StoneItemChance");
    let essence_chance = stats.component_value("MelvorBase:MiningAction", "EssenceItemChance");
    // The roll order is recipe drops, then stones, then essences.
    for (items, extra, chance) in [
        (
            &rt.catalog.mining_stone_items,
            &recipe.stone_item,
            stone_chance,
        ),
        (
            &rt.catalog.mining_essence_items,
            &recipe.essence_item,
            essence_chance,
        ),
    ] {
        if chance.is_finite() && chance > 0.0 {
            let extra = extra.as_ref().filter(|id| !items.contains(id));
            on_hit_items.extend(items.iter().chain(extra).map(|id| MiningDropSpec {
                item_id: id.clone(),
                chance,
                quantity: 1,
            }));
        }
    }
    let additional_qty_chance =
        stats.component_value("MelvorBase:MiningAction", "AdditionalProductQuantityChance");
    let shatter_chance = stats.component_value("MelvorBase:MiningAction", "ShatterChance");
    let bar_chance = stats.component_value("MelvorBase:MiningAction", "BarItemChance");

    MiningCache {
        stats,
        interval_ticks: ms_to_ticks(interval_ms),
        product_qty,
        min_prospecting,
        rock_break_chance,
        doubling_chance,
        additional_qty_chance,
        shatter_chance,
        bar_chance,
        xp_per_break,
        on_hit_items,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_mining(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    recipe_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, shared);
    let Some(recipe) = catalog.mining_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_mining_recipe_requirements(recipe);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);

    let mut cache = match shared {
        Some(s) => s.get_or_init(|| build_mining_cache(&rt, recipe)),
        None => std::sync::Arc::new(build_mining_cache(&rt, recipe)),
    };
    rt.clear_stats_dirty();
    let mut progress = cache.min_prospecting;
    rt.check_output_bound(
        1 + usize::from(recipe.bar_item.is_some())
            + recipe.random_products_per_hit.len()
            + catalog.mining_stone_items.len()
            + usize::from(
                recipe
                    .stone_item
                    .as_ref()
                    .is_some_and(|id| !catalog.mining_stone_items.contains(id)),
            )
            + catalog.mining_essence_items.len()
            + usize::from(
                recipe
                    .essence_item
                    .as_ref()
                    .is_some_and(|id| !catalog.mining_essence_items.contains(id)),
            ),
    );
    let primary = &recipe.product.item_id;
    // Use a scalar goal check when this item can only come from rock breaks.
    // Check the potential sources even if their current chance is zero, since
    // a level-up or a charge expiring can change the next hit's stats.
    let primary_goal = match &cfg.stop_condition {
        StopCondition::TargetItemQty { item_id, quantity }
            if rt.capacity.is_none()
                && item_id == primary
                && !recipe
                    .random_products_per_hit
                    .iter()
                    .any(|drop| &drop.item_id == primary)
                && recipe.bar_item.as_ref() != Some(primary)
                && recipe.stone_item.as_ref() != Some(primary)
                && recipe.essence_item.as_ref() != Some(primary)
                && !catalog.mining_stone_items.contains(primary)
                && !catalog.mining_essence_items.contains(primary) =>
        {
            Some(*quantity)
        }
        _ => None,
    };
    let mut primary_produced = 0;
    let fast_primary = rt.capacity.is_none()
        && !rt.has_triggers()
        && !rt.needs_live_totals()
        && (primary_goal.is_some() || rt.stop_target_item.as_deref() != Some(primary.as_str()));
    let mut buffered_primary = 0u64;
    let mut hit_event = TriggerEvent {
        kind: "MelvorBase:MiningMineRock",
        global_action_sub: Some(false),
        recipe_id: Some(&recipe.id),
        category_id: recipe.category.as_deref(),
        subcategory_id: recipe.subcategory.as_deref(),
        ..Default::default()
    };

    // Per DLL `TickTimer.Tick()` + `MiningActionComponent`:
    // `ActionTimer` has `AutoRestart = true` and only updates `WaitTime` in `SelectRock`
    // and at the end of `ActionTimerFiredHandler` (AFTER `TickTimer.Start()` already armed the
    // next countdown from the previous `WaitTime`), while `RareEvents.Tick()` runs AFTER
    // `Action.Tick()`. Separate `timer_wait_ticks` (`_waitTicks`) from
    // `scheduled_interval_ticks` (`_ticksLeft`) to match every boundary to the single tick.
    let mut timer_wait_ticks = cache.interval_ticks;
    let mut scheduled_interval_ticks = timer_wait_ticks;

    while match primary_goal {
        Some(goal) if primary_produced < goal => rt.stop_reason.is_none(),
        Some(_) => {
            rt.stop_target_produced = primary_produced;
            !rt.should_stop_now()
        }
        None => !rt.should_stop_now(),
    } {
        if rt.is_stats_dirty() {
            if buffered_primary > 0 {
                super::accumulate(&mut rt.items_produced, primary, buffered_primary);
                if rt.stop_target_item.as_deref() == Some(primary.as_str()) {
                    rt.stop_target_produced += buffered_primary;
                }
                buffered_primary = 0;
            }
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            cache = std::sync::Arc::new(build_mining_cache(&rt, recipe));
            rt.clear_stats_dirty();
            if progress < cache.min_prospecting {
                progress = cache.min_prospecting;
            }
        }

        if !rt.advance_ticks_for_action(scheduled_interval_ticks) {
            break;
        }
        // `TickTimer.Tick()` auto-restarts `_ticksLeft = _waitTicks` BEFORE `Fired` runs.
        scheduled_interval_ticks = timer_wait_ticks;
        // If a timer-based rare bonus event expired strictly BEFORE the completion tick,
        // rebuild `cache` so this hit's drops/XP/interval reflect post-expiry stats.
        if rt.is_stats_dirty() {
            cache = std::sync::Arc::new(build_mining_cache(&rt, recipe));
            rt.clear_stats_dirty();
            if progress < cache.min_prospecting {
                progress = cache.min_prospecting;
            }
        }
        rt.sub_actions_performed += 1;

        // 1. Per-hit drops, stone drops, essence drops
        for drop in &cache.on_hit_items {
            if roll_chance(rng, drop.chance) {
                let mut qty = drop.quantity;
                if roll_chance(rng, cache.doubling_chance) {
                    qty *= 2;
                    rt.doubling_procs += 1;
                }
                rt.record_byproduct(&drop.item_id, qty, rng);
            }
        }

        // 2. Rock break check with prospecting pity-progress (`docs/formula-spec.md` §5.3)
        let (broke, was_early) = if roll_chance(rng, cache.rock_break_chance) {
            progress = cache.min_prospecting;
            (true, true)
        } else {
            progress += cache.rock_break_chance;
            if progress >= 0.9999 {
                progress = cache.min_prospecting;
                (true, false)
            } else {
                (false, false)
            }
        };

        // 3. On rock break
        if broke {
            rt.actions_completed += 1;
            rt.successful_actions += 1;
            if was_early {
                rt.mining_early_breaks += 1;
            }
            let mut qty = cache.product_qty;
            if roll_chance(rng, cache.additional_qty_chance) {
                qty += 1;
            }
            if roll_chance(rng, cache.doubling_chance) {
                qty *= 2;
                rt.doubling_procs += 1;
            }
            let mut xp_mult = 1.0;
            if roll_chance(rng, cache.shatter_chance) {
                qty *= 3;
                xp_mult = 2.0;
            }
            if fast_primary {
                buffered_primary += qty;
            } else {
                rt.record_primary_item(primary, qty, rng);
            }
            primary_produced += qty;
            rt.add_active_skill_xp(cache.xp_per_break * xp_mult, rng);

            if let Some(bar_id) = &recipe.bar_item
                && roll_chance(rng, cache.bar_chance)
            {
                let bar_qty = if roll_chance(rng, cache.doubling_chance) {
                    rt.doubling_procs += 1;
                    2
                } else {
                    1
                };
                rt.record_byproduct(bar_id, bar_qty, rng);
            }
        }

        access.snapshot_before(&rt);
        if rt.has_triggers() {
            hit_event.was_broken = Some(broke);
            hit_event.was_early = Some(was_early);
            rt.emit_trigger(&hit_event, rng);
        }
        access.record_after(&mut rt);

        // End of `ActionTimerFiredHandler`: update `ActionTimer.WaitTime` from current stats
        // BEFORE `RareEvents.Tick()` runs on the completion tick.
        if rt.is_stats_dirty() {
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                rt.flush_deferred_rare_tick();
                break;
            }
            cache = std::sync::Arc::new(build_mining_cache(&rt, recipe));
            rt.clear_stats_dirty();
            if progress < cache.min_prospecting {
                progress = cache.min_prospecting;
            }
        }
        timer_wait_ticks = cache.interval_ticks;
        rt.flush_deferred_rare_tick();
    }

    if buffered_primary > 0 {
        super::accumulate(&mut rt.items_produced, primary, buffered_primary);
        if rt.stop_target_item.as_deref() == Some(primary.as_str()) {
            rt.stop_target_produced += buffered_primary;
        }
    }
    if rt.is_stats_dirty() {
        cache = std::sync::Arc::new(build_mining_cache(&rt, recipe));
    }
    let final_stats = match std::sync::Arc::try_unwrap(cache) {
        Ok(c) => c.stats,
        Err(c) => c.stats.clone(),
    };
    rt.finish(final_stats)
}

// ==================== Fishing (docs/formula-spec.md §5.4) ====================

struct FishingSpecialSpec {
    item_id: String,
    chance: f64,
    quantity: u64,
}

struct FishingCache {
    stats: AggregatedStats,
    min_interval_ms: f64,
    max_interval_ms: f64,
    fish_chance: f64,
    junk_reroll_chance: f64,
    junk_to_gp: f64,
    doubling_chance: f64,
    second_special_chance: f64,
    bait_preservation_chance: f64,
    xp_per_catch: f64,
    special_items: Vec<FishingSpecialSpec>,
}

/// Computes `FishingActionStats.ModifyInterval`.
pub fn compute_fishing_interval_ms(base_ms: f64, flat_ms: f64, pct_ms: f64) -> f64 {
    combine_group_a(base_ms, flat_ms, pct_ms)
        .floor()
        .max(TICK_INTERVAL_MS)
}

fn build_fishing_cache(rt: &SimRuntime<'_>, recipe: &mi2_data::FishingRecipe) -> FishingCache {
    let mut ctx = rt
        .base_modifier_context()
        .with_recipe(&recipe.id)
        .with_location(&recipe.location);
    ctx.subcategory_id = recipe.subcategory.clone();

    let stats = rt.aggregate(&ctx);

    let flat_min = stats.component_value("MelvorBase:FishingAction", "FlatMinInterval");
    let pct_min = stats.component_value("MelvorBase:FishingAction", "PercentMinInterval");
    let flat_max = stats.component_value("MelvorBase:FishingAction", "FlatMaxInterval");
    let pct_max = stats.component_value("MelvorBase:FishingAction", "PercentMaxInterval");

    let min_interval_ms = compute_fishing_interval_ms(recipe.base_min_interval, flat_min, pct_min);
    let max_interval_ms = compute_fishing_interval_ms(recipe.base_max_interval, flat_max, pct_max)
        .max(min_interval_ms);

    let flat_fish = stats.component_value("MelvorBase:FishingAction", "FlatFishChance");
    let inc_fish = stats.component_value("MelvorBase:FishingAction", "IncreasedFishChance");
    let fish_chance = combine_group_a(recipe.fish_chance, flat_fish, inc_fish).clamp(0.0, 1.0);

    let mut special_items = Vec::with_capacity(recipe.special_products.len());
    for sp in &recipe.special_products {
        let item_ctx = ctx.clone().with_item(&sp.item_id);
        let [flat_c, inc_c, flat_q] = rt.components(
            &item_ctx,
            "MelvorBase:FishingAction",
            [
                "FlatSpecialProductChance",
                "IncreasedSpecialProductChance",
                "FlatSpecialProductQuantity",
            ],
        );
        let chance = combine_group_c(sp.chance, flat_c, inc_c);
        let quantity = (sp.quantity + flat_q.trunc() as i64).max(1) as u64;
        special_items.push(FishingSpecialSpec {
            item_id: sp.item_id.clone(),
            chance,
            quantity,
        });
    }
    special_items.sort_by(|a, b| a.chance.total_cmp(&b.chance));

    let bait_preservation_chance = rt
        .working_loadout
        .bait
        .as_ref()
        .filter(|b| b.enabled)
        .map_or(0.0, |b| {
            let bait_ctx = ctx.clone().with_item(&b.item_id);
            rt.components(&bait_ctx, "MelvorBase:FishingBait", ["PreservationChance"])[0]
        });

    let xp_per_catch = stats.compute_xp_to_add(recipe.base_experience).final_value;
    let junk_reroll_chance = stats.component_value("MelvorBase:FishingAction", "JunkRerollChance");
    let junk_to_gp = stats.component_value("MelvorBase:FishingAction", "JunkToGP");
    let doubling_chance = stats.component_value("MelvorBase:FishingAction", "DoublingChance");
    let second_special_chance =
        stats.component_value("MelvorBase:FishingAction", "SecondSpecialItemChance");

    FishingCache {
        stats,
        min_interval_ms,
        max_interval_ms,
        fish_chance,
        junk_reroll_chance,
        junk_to_gp,
        doubling_chance,
        second_special_chance,
        bait_preservation_chance,
        xp_per_catch,
        special_items,
    }
}

fn roll_special_item_pass(
    special_items: &[FishingSpecialSpec],
    doubling_chance: f64,
    rt: &mut SimRuntime<'_>,
    rng: &mut Xoshiro256PlusPlus,
) -> bool {
    for sp in special_items {
        if next_double(rng) <= sp.chance {
            let mut qty = sp.quantity;
            if roll_chance(rng, doubling_chance) {
                qty *= 2;
                rt.doubling_procs += 1;
            }
            rt.record_byproduct(&sp.item_id, qty, rng);
            return true;
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_fishing(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    recipe_id: &str,
    priority_product_id: Option<&str>,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, shared);
    let Some(recipe) = catalog.fishing_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_fishing_recipe_requirements(recipe);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);

    let is_priority_unlocked = |rt: &SimRuntime<'_>| -> bool {
        if priority_product_id.is_none() {
            return false;
        }
        if cfg.ignore_unlock_requirements {
            return true;
        }
        let Some(loc) = catalog.fishing_locations.get(&recipe.location) else {
            return true;
        };
        loc.priority_requirements.is_empty()
            || evaluate_requirements(&loc.priority_requirements, &rt.working_profile, catalog)
                .is_unlocked()
    };

    let mut cache = match shared {
        Some(s) => s.get_or_init(|| build_fishing_cache(&rt, recipe)),
        None => std::sync::Arc::new(build_fishing_cache(&rt, recipe)),
    };
    let mut priority_unlocked = is_priority_unlocked(&rt);
    rt.clear_stats_dirty();

    rt.check_output_bound(1 + recipe.random_products.len() + recipe.special_products.len());
    let fast_fish = rt.capacity.is_none()
        && !rt.has_triggers()
        && !rt.needs_live_totals()
        && rt.stop_target_item.is_none();
    let mut buffered_fish = if fast_fish {
        vec![0u64; recipe.random_products.len()]
    } else {
        Vec::new()
    };
    let flush_fish = |rt: &mut SimRuntime<'_>, buf: &mut [u64]| {
        for (idx, qty) in buf.iter_mut().enumerate() {
            if *qty > 0 {
                super::accumulate(
                    &mut rt.items_produced,
                    &recipe.random_products[idx].item_id,
                    *qty,
                );
                *qty = 0;
            }
        }
    };
    let pick_fish_idx = |rng: &mut Xoshiro256PlusPlus| -> Option<usize> {
        let mut total = 0.0_f64;
        let mut last = None;
        for (idx, p) in recipe.random_products.iter().enumerate() {
            if p.weight.is_finite() && p.weight > 0.0 {
                total += p.weight;
                last = Some(idx);
            }
        }
        if total <= 0.0 {
            return None;
        }
        let roll = next_double(rng) * total;
        let mut acc = 0.0;
        for (idx, p) in recipe.random_products.iter().enumerate() {
            if p.weight.is_finite() && p.weight > 0.0 {
                acc += p.weight;
                if roll <= acc {
                    return Some(idx);
                }
            }
        }
        last
    };

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            if fast_fish {
                flush_fish(&mut rt, &mut buffered_fish);
            }
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            cache = std::sync::Arc::new(build_fishing_cache(&rt, recipe));
            priority_unlocked = is_priority_unlocked(&rt);
            rt.clear_stats_dirty();
        }

        let interval_ms = next_double_range(rng, cache.min_interval_ms, cache.max_interval_ms);
        if !rt.advance_ticks_for_action(ms_to_ticks(interval_ms)) {
            break;
        }
        // The cast length was fixed at start. Rewards read live stats when
        // the action fires, before the final tick of the rare-event timer.
        if rt.is_stats_dirty() {
            if fast_fish {
                flush_fish(&mut rt, &mut buffered_fish);
            }
            cache = std::sync::Arc::new(build_fishing_cache(&rt, recipe));
            priority_unlocked = is_priority_unlocked(&rt);
            rt.clear_stats_dirty();
        }
        rt.sub_actions_performed += 1;
        rt.actions_completed += 1;

        let mut obtained_item_id: Option<&str> = None;
        let mut caught_junk = false;

        // 1. Optional priority product roll (gated by `location.priority_requirements`)
        let mut caught_priority = false;
        if priority_unlocked
            && let Some(priority_id) = priority_product_id
            && roll_chance(rng, cache.fish_chance)
            && let Some(idx) = pick_fish_idx(rng)
            && recipe.random_products[idx].item_id == priority_id
        {
            let prod = &recipe.random_products[idx];
            let mut qty =
                next_inclusive_i64(rng, prod.min_quantity, prod.max_quantity).max(1) as u64;
            if roll_chance(rng, cache.doubling_chance) {
                qty *= 2;
                rt.doubling_procs += 1;
            }
            if fast_fish {
                buffered_fish[idx] += qty;
            } else {
                rt.record_primary_item(&prod.item_id, qty, rng);
            }
            obtained_item_id = Some(prod.item_id.as_str());
            caught_priority = true;
        }

        // 2. Normal catch or Junk (`docs/formula-spec.md` §5.4)
        if !caught_priority {
            let is_junk =
                !roll_chance(rng, cache.fish_chance) && !roll_chance(rng, cache.junk_reroll_chance);
            if is_junk {
                caught_junk = true;
                if let Some(junk_id) = &recipe.junk_item {
                    obtained_item_id = Some(junk_id.as_str());
                    let qty = 1_u64
                        + if roll_chance(rng, cache.doubling_chance) {
                            rt.doubling_procs += 1;
                            1
                        } else {
                            0
                        };
                    if cache.junk_to_gp > 0.0
                        && let Some(item) = catalog.items.get(junk_id)
                    {
                        let gain = ((item.sells_for.quantity.max(0) as f64)
                            * (qty as f64)
                            * cache.junk_to_gp)
                            .trunc()
                            .max(0.0) as u64;
                        rt.record_currency_gained(&item.sells_for.currency_id, gain, rng);
                    } else {
                        rt.record_byproduct(junk_id, qty, rng);
                    }
                }
            } else if let Some(idx) = pick_fish_idx(rng) {
                let prod = &recipe.random_products[idx];
                let mut qty =
                    next_inclusive_i64(rng, prod.min_quantity, prod.max_quantity).max(1) as u64;
                if roll_chance(rng, cache.doubling_chance) {
                    qty *= 2;
                    rt.doubling_procs += 1;
                }
                if fast_fish {
                    buffered_fish[idx] += qty;
                } else {
                    rt.record_primary_item(&prod.item_id, qty, rng);
                }
                obtained_item_id = Some(prod.item_id.as_str());
            }
        }

        // RecipeFished reports the primary item even if junk was converted to GP.
        if obtained_item_id.is_some() && obtained_item_id != recipe.junk_item.as_deref() {
            rt.successful_actions += 1;
        }

        // 3. Special items pass (+ optional second pass)
        if roll_special_item_pass(&cache.special_items, cache.doubling_chance, &mut rt, rng)
            && roll_chance(rng, cache.second_special_chance)
        {
            roll_special_item_pass(&cache.special_items, cache.doubling_chance, &mut rt, rng);
        }

        // 4. XP always awarded per catch (even on junk)
        rt.add_active_skill_xp(cache.xp_per_catch, rng);

        // 5. FishingBait consumption (`FishingBaitComponent`): optional buff, drops off cleanly on 0 stock
        if let Some(bait_id) = rt
            .working_loadout
            .bait
            .as_ref()
            .filter(|b| b.enabled)
            .map(|b| b.item_id.as_str())
        {
            if roll_chance(rng, cache.bait_preservation_chance) {
                let bid = bait_id.to_owned();
                rt.record_preserved_consumable(&bid);
            } else {
                let bid = bait_id.to_owned();
                rt.record_consumable(&bid, 1);
                if let Some(rem) = rt.bait_stock.as_mut() {
                    *rem = rem.saturating_sub(1);
                    if *rem == 0 {
                        if let Some(b) = rt.working_loadout.bait.as_mut() {
                            b.enabled = false;
                            b.quantity_override = Some(0);
                        }
                        rt.mark_stats_dirty();
                    }
                }
            }
        }

        access.snapshot_before(&rt);
        if rt.has_triggers() {
            rt.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:FishingFishRecipe",
                    global_action_sub: Some(false),
                    recipe_id: Some(&recipe.id),
                    location_id: Some(&recipe.location),
                    subcategory_id: recipe.subcategory.as_deref(),
                    product_id: obtained_item_id,
                    is_junk: Some(caught_junk),
                    ..Default::default()
                },
                rng,
            );
        }
        access.record_after(&mut rt);
        rt.flush_deferred_rare_tick();
    }

    if fast_fish {
        flush_fish(&mut rt, &mut buffered_fish);
    }
    if rt.is_stats_dirty() {
        cache = std::sync::Arc::new(build_fishing_cache(&rt, recipe));
    }
    let final_stats = match std::sync::Arc::try_unwrap(cache) {
        Ok(c) => c.stats,
        Err(c) => c.stats.clone(),
    };
    rt.finish(final_stats)
}

#[cfg(test)]
pub(crate) use woodcutting_tests::forest;

#[cfg(test)]
mod woodcutting_tests {
    use super::*;
    use crate::runner::SimJobToken;
    use crate::skills::ProgressionMode;
    use mi2_data::{ChanceItemQty, ItemQty, WoodcuttingRecipe};
    use rand_core::SeedableRng;

    pub(crate) fn forest(hp: i64, chance: f64, with_seed: bool, reference: bool) -> GameCatalog {
        let drop = |id: &str, chance| ChanceItemQty {
            item_id: id.into(),
            quantity: 1,
            chance,
            is_collectable: false,
        };
        let mut hits = vec![drop("Nest", chance)];
        if reference {
            // A second, impossible drop forces the ordinary per-hit path
            // without consuming a random draw or changing the inventory.
            hits.push(drop("Never", 0.));
        }
        let mut catalog = GameCatalog::default();
        catalog.woodcutting_recipes.insert(
            "Tree".into(),
            WoodcuttingRecipe {
                id: "Tree".into(),
                display_name: "Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 3.1,
                base_interval: 1000.,
                product: ItemQty {
                    item_id: "Log".into(),
                    quantity: 1,
                },
                base_max_health: hp,
                random_products_per_hit: hits,
                random_products_per_cut: with_seed
                    .then(|| drop("Seed", 0.12))
                    .into_iter()
                    .collect(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog
    }

    #[test]
    fn hit_orders_preserve_the_next_cancellation_poll_after_an_unlock() {
        let mut catalog = forest(3, 1.0_f64.next_down(), false, false);
        let tree = catalog.woodcutting_recipes.get_mut("Tree").unwrap();
        tree.random_products_per_hit[0].quantity = 2;
        let profile = PlayerProfile::default();
        let loadout = SkillLoadout::default();
        let target = SkillActionTarget::Woodcutting {
            recipe_id: "Tree".into(),
        };
        let token = SimJobToken::new();
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::TargetItemQty {
                item_id: "Nest".into(),
                quantity: 95,
            },
            cancel_token: Some(token.clone()),
            ..Default::default()
        };
        let mut rt = SimRuntime::new(&catalog, &profile, &loadout, &target, &cfg);
        let cache = build_woodcutting_cache(
            &mut rt,
            &catalog.woodcutting_recipes["Tree"],
            &profile.woodcutting_overgrowth,
        );
        rt.clear_stats_dirty();
        // The first 17 calls used the previous stats. Cancellation arrives
        // after that poll, so the next poll precedes hit 48 of this block.
        rt.advance_calls = 17;
        token.cancel();
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
        let mut expected = rng.clone();
        for _ in 0..47 {
            next_double(&mut expected);
        }
        let mut logs = 0;
        cache.plain_trees(
            &mut rt,
            &cache.on_hit_items[0],
            "Log",
            Some(&mut logs),
            &mut rng,
        );
        assert_eq!(rt.stop_reason, Some(StopReason::Cancelled));
        assert_eq!(rt.sub_actions_performed, 47);
        assert_eq!(rt.elapsed_ticks, 47 * cache.interval_ticks);
        assert_eq!(rt.stop_target_produced, 94);
        assert_eq!(logs, 15);
        assert_eq!(rng, expected);
    }

    #[test]
    fn plain_trees_match_per_hit_rolls_and_stop_boundaries() {
        let target = SkillActionTarget::Woodcutting {
            recipe_id: "Tree".into(),
        };
        // The largest NextDouble still succeeds on the inclusive boundary,
        // but unlike a 100% drop it consumes one RNG draw on every hit.
        let always_rolled = 1.0_f64.next_down();
        for (hp, chance, with_seed) in [
            (3, 0.0025, false),
            (4, 0.25, true),
            (5, 1., true),
            (1, always_rolled, false),
            (65, always_rolled, false),
        ] {
            let fast = forest(hp, chance, with_seed, false);
            let reference = forest(hp, chance, with_seed, true);
            for seed in 0..12 {
                for (id, quantity, seconds) in [
                    ("Nest", 1, 3600.),
                    ("Nest", hp as u64, 3600.),
                    ("Nest", 50, 86_400.),
                    ("Nest", 64, 64.0),
                    ("Nest", 65, 64.5),
                    ("Nest", 66, 65.0),
                    ("Seed", 21, 1200.),
                    ("Log", 75, 3600.),
                    ("Log", 100, 64.5),
                ] {
                    let token = SimJobToken::new();
                    if seed == 0 {
                        token.cancel();
                    }
                    let cfg = SkillSimConfig {
                        stop_condition: StopCondition::TargetItemQty {
                            item_id: id.into(),
                            quantity,
                        },
                        cancel_token: (seed % 3 != 1).then_some(token),
                        max_duration_hours: seconds / 3600.,
                        progression_mode: if seed % 2 == 0 {
                            ProgressionMode::Dynamic
                        } else {
                            ProgressionMode::FrozenSnapshot
                        },
                        ..Default::default()
                    };
                    let run = |catalog| {
                        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                        let out = simulate_woodcutting(
                            catalog,
                            &PlayerProfile::default(),
                            &SkillLoadout::default(),
                            &target,
                            "Tree",
                            &cfg,
                            &mut rng,
                            None,
                        );
                        (out, rng)
                    };
                    let actual = run(&fast);
                    assert_eq!(
                        actual,
                        run(&reference),
                        "{hp} HP, {id} × {quantity}, seed {seed}"
                    );
                    if seed == 0 {
                        assert_eq!(actual.0.stop_reason, StopReason::Cancelled);
                    } else if chance >= always_rolled && id == "Nest" && quantity <= seconds as u64
                    {
                        assert_eq!(actual.0.sub_actions_performed, quantity);
                        assert_eq!(actual.0.actions_completed, quantity / hp as u64);
                    }
                }
            }
        }
    }
}
