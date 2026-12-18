use std::collections::BTreeMap;

use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::evaluate_requirements;
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::skills::{
    SimRuntime, SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopReason, TriggerEvent,
    next_double, next_double_range, next_inclusive_i64, roll_chance, roll_weighted,
};
use crate::stats::{
    AggregatedStats, TICK_INTERVAL_MS, combine_group_a, combine_group_c, ms_to_ticks,
};

// ==================== Woodcutting (docs/formula-spec.md §5.2) ====================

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
    overgrowth_chances: Vec<(String, f64)>,
}

fn build_woodcutting_cache(
    rt: &SimRuntime<'_>,
    recipe: &mi2_data::WoodcuttingRecipe,
    active_overgrowth: &BTreeMap<String, u32>,
) -> WoodcuttingCache {
    let mut ctx = rt.base_modifier_context().with_recipe(&recipe.id);
    if let Some(cat) = &recipe.category {
        ctx = ctx.with_category(cat);
    }
    ctx.subcategory_id = recipe.subcategory.clone();
    ctx.active_overgrowth_effects = active_overgrowth
        .iter()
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
        let item_stats = rt.aggregate(&item_ctx);
        let flat_c =
            item_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnHitItemChance");
        let pct_c =
            item_stats.component_value("MelvorBase:WoodcuttingAction", "PercentOnHitItemChance");
        let flat_q =
            item_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnHitItemQuantity");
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
        let item_stats = rt.aggregate(&item_ctx);
        let flat_c =
            item_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnCutItemChance");
        let pct_c =
            item_stats.component_value("MelvorBase:WoodcuttingAction", "PercentOnCutItemChance");
        let flat_q =
            item_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnCutItemQuantity");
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
        let cat_matches = !eff.applies_to_category.is_empty()
            && recipe.category.as_deref() == Some(eff.applies_to_category.as_str());
        if !cat_matches {
            continue;
        }
        let mut eff_ctx = ctx.clone();
        eff_ctx.effect = Some(eff.id.clone());
        let eff_stats = rt.aggregate(&eff_ctx);
        let app_chance =
            eff_stats.component_value("MelvorBase:WoodcuttingAction", "ApplicationChance");
        if app_chance > 0.0 {
            overgrowth_chances.push((eff.id.clone(), app_chance));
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

pub(crate) fn simulate_woodcutting(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    recipe_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::new(catalog, profile, loadout, target, cfg);
    let Some(recipe) = catalog.woodcutting_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

    let mut active_overgrowth: BTreeMap<String, u32> = BTreeMap::new();
    let mut cache = build_woodcutting_cache(&rt, recipe, &active_overgrowth);
    rt.clear_stats_dirty();

    let mut tree_hp = cache.max_health;
    let mut need_reset = false;

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            let old_max = cache.max_health;
            cache = build_woodcutting_cache(&rt, recipe, &active_overgrowth);
            rt.clear_stats_dirty();
            if !need_reset && cache.max_health != old_max {
                tree_hp = tree_hp.min(cache.max_health).max(1);
            }
        }
        if need_reset {
            tree_hp = cache.max_health;
            need_reset = false;
        }

        if !rt.advance_ticks(cache.interval_ticks) {
            break;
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

        // Overgrowth effects roll on hit (skip non-matching categories)
        for (eff_id, app_chance) in &cache.overgrowth_chances {
            let cat_ok = catalog.overgrowth_effects.get(eff_id).is_some_and(|eff| {
                !eff.applies_to_category.is_empty()
                    && recipe.category.as_deref() == Some(eff.applies_to_category.as_str())
            });
            if !cat_ok {
                continue;
            }
            if roll_chance(rng, *app_chance) {
                let entry = active_overgrowth.entry(eff_id.clone()).or_insert(0);
                if *entry == 0 {
                    rt.mark_stats_dirty();
                }
                *entry += 1;
            }
        }

        // `TreeDamaged` + `EventBus.ActionPerformed` (`IsSubAction: false`) fire on every hit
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

        let cut = tree_hp == 0;
        if cut {
            rt.actions_completed += 1;
            rt.successful_actions += 1;
            if is_instant {
                rt.woodcutting_instant_cuts += 1;
            }

            for drop in &cache.on_cut_items {
                if drop.quantity > 0 && roll_chance(rng, drop.chance) {
                    let mut qty = drop.quantity;
                    if roll_chance(rng, cache.doubling_chance) {
                        qty *= 2;
                        rt.doubling_procs += 1;
                    }
                    rt.record_byproduct(&drop.item_id, qty, rng);
                }
            }

            let mut qty = cache.product_qty;
            if roll_chance(rng, cache.doubling_chance) {
                qty *= 2;
                rt.doubling_procs += 1;
            }
            rt.record_primary_item(&recipe.product.item_id, qty, rng);
            rt.add_skill_xp("MelvorBase:Woodcutting", cache.xp_per_cut, rng);

            // Decrement overgrowth stacks on cut (`WoodcuttingTree.OnCut`)
            let mut expired = Vec::new();
            for (eff_id, stacks) in &mut active_overgrowth {
                *stacks = stacks.saturating_sub(1);
                if *stacks == 0 {
                    expired.push(eff_id.clone());
                }
            }
            if !expired.is_empty() {
                for id in expired {
                    active_overgrowth.remove(&id);
                }
                rt.mark_stats_dirty();
            }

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

            // Defer tree_hp reset until after top-of-loop `is_stats_dirty()` rebuild
            need_reset = true;
        }
    }

    if rt.is_stats_dirty() {
        cache = build_woodcutting_cache(&rt, recipe, &active_overgrowth);
    }
    rt.finish(cache.stats)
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
    stone_chance: f64,
    essence_chance: f64,
    additional_qty_chance: f64,
    shatter_chance: f64,
    bar_chance: f64,
    xp_per_break: f64,
    on_hit_items: Vec<MiningDropSpec>,
    stone_items: Vec<String>,
    essence_items: Vec<String>,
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
        let item_stats = rt.aggregate(&item_ctx);
        let flat_c = item_stats.component_value("MelvorBase:MiningAction", "FlatOnHitItemChance");
        let pct_c = item_stats.component_value("MelvorBase:MiningAction", "PercentOnHitItemChance");
        let chance = ((entry.chance + flat_c) * (1.0 + pct_c)).clamp(0.0, 1.0);
        on_hit_items.push(MiningDropSpec {
            item_id: entry.item_id.clone(),
            chance,
            quantity: entry.quantity.max(1) as u64,
        });
    }

    let mut stone_items = rt.catalog.mining_stone_items.clone();
    if let Some(s) = &recipe.stone_item
        && !stone_items.contains(s)
    {
        stone_items.push(s.clone());
    }
    let mut essence_items = rt.catalog.mining_essence_items.clone();
    if let Some(e) = &recipe.essence_item
        && !essence_items.contains(e)
    {
        essence_items.push(e.clone());
    }

    let xp_per_break = stats.compute_xp_to_add(recipe.base_experience).final_value;
    let doubling_chance = stats.component_value("MelvorBase:MiningAction", "DoublingChance");
    let stone_chance = stats.component_value("MelvorBase:MiningAction", "StoneItemChance");
    let essence_chance = stats.component_value("MelvorBase:MiningAction", "EssenceItemChance");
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
        stone_chance,
        essence_chance,
        additional_qty_chance,
        shatter_chance,
        bar_chance,
        xp_per_break,
        on_hit_items,
        stone_items,
        essence_items,
    }
}

pub(crate) fn simulate_mining(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    recipe_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::new(catalog, profile, loadout, target, cfg);
    let Some(recipe) = catalog.mining_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

    let mut cache = build_mining_cache(&rt, recipe);
    rt.clear_stats_dirty();
    let mut progress = cache.min_prospecting;

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            cache = build_mining_cache(&rt, recipe);
            rt.clear_stats_dirty();
            if progress < cache.min_prospecting {
                progress = cache.min_prospecting;
            }
        }

        if !rt.advance_ticks(cache.interval_ticks) {
            break;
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
        for stone in &cache.stone_items {
            if roll_chance(rng, cache.stone_chance) {
                let qty = if roll_chance(rng, cache.doubling_chance) {
                    rt.doubling_procs += 1;
                    2
                } else {
                    1
                };
                rt.record_byproduct(stone, qty, rng);
            }
        }
        for essence in &cache.essence_items {
            if roll_chance(rng, cache.essence_chance) {
                let qty = if roll_chance(rng, cache.doubling_chance) {
                    rt.doubling_procs += 1;
                    2
                } else {
                    1
                };
                rt.record_byproduct(essence, qty, rng);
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
            rt.record_primary_item(&recipe.product.item_id, qty, rng);
            rt.add_skill_xp("MelvorBase:Mining", cache.xp_per_break * xp_mult, rng);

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

        rt.emit_trigger(
            &TriggerEvent {
                kind: "MelvorBase:MiningMineRock",
                global_action_sub: Some(false),
                recipe_id: Some(&recipe.id),
                category_id: recipe.category.as_deref(),
                subcategory_id: recipe.subcategory.as_deref(),
                was_broken: Some(broke),
                was_early: Some(was_early),
                ..Default::default()
            },
            rng,
        );
    }

    if rt.is_stats_dirty() {
        cache = build_mining_cache(&rt, recipe);
    }
    rt.finish(cache.stats)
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

    let min_interval_ms = combine_group_a(recipe.base_min_interval, flat_min, pct_min)
        .floor()
        .max(TICK_INTERVAL_MS);
    let max_interval_ms = combine_group_a(recipe.base_max_interval, flat_max, pct_max)
        .floor()
        .max(min_interval_ms);

    let flat_fish = stats.component_value("MelvorBase:FishingAction", "FlatFishChance");
    let inc_fish = stats.component_value("MelvorBase:FishingAction", "IncreasedFishChance");
    let fish_chance = combine_group_a(recipe.fish_chance, flat_fish, inc_fish).clamp(0.0, 1.0);

    let mut special_items = Vec::with_capacity(recipe.special_products.len());
    for sp in &recipe.special_products {
        let item_ctx = ctx.clone().with_item(&sp.item_id);
        let item_stats = rt.aggregate(&item_ctx);
        let flat_c =
            item_stats.component_value("MelvorBase:FishingAction", "FlatSpecialProductChance");
        let inc_c =
            item_stats.component_value("MelvorBase:FishingAction", "IncreasedSpecialProductChance");
        let flat_q =
            item_stats.component_value("MelvorBase:FishingAction", "FlatSpecialProductQuantity");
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
            rt.aggregate(&bait_ctx)
                .component_value("MelvorBase:FishingBait", "PreservationChance")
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
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::new(catalog, profile, loadout, target, cfg);
    let Some(recipe) = catalog.fishing_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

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

    let mut cache = build_fishing_cache(&rt, recipe);
    let mut priority_unlocked = is_priority_unlocked(&rt);
    rt.clear_stats_dirty();

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            cache = build_fishing_cache(&rt, recipe);
            priority_unlocked = is_priority_unlocked(&rt);
            rt.clear_stats_dirty();
        }

        let interval_ms = next_double_range(rng, cache.min_interval_ms, cache.max_interval_ms);
        if !rt.advance_ticks(ms_to_ticks(interval_ms)) {
            break;
        }
        rt.sub_actions_performed += 1;
        rt.actions_completed += 1;
        rt.successful_actions += 1;

        let mut obtained_item_id: Option<String> = None;
        let mut caught_junk = false;

        // 1. Optional priority product roll (gated by `location.priority_requirements`)
        let mut caught_priority = false;
        if priority_unlocked
            && let Some(priority_id) = priority_product_id
            && roll_chance(rng, cache.fish_chance)
            && let Some(prod) = roll_weighted(rng, &recipe.random_products, |p| p.weight)
            && prod.item_id == priority_id
        {
            let mut qty =
                next_inclusive_i64(rng, prod.min_quantity, prod.max_quantity).max(1) as u64;
            if roll_chance(rng, cache.doubling_chance) {
                qty *= 2;
                rt.doubling_procs += 1;
            }
            rt.record_primary_item(&prod.item_id, qty, rng);
            obtained_item_id = Some(prod.item_id.clone());
            caught_priority = true;
        }

        // 2. Normal catch or Junk (`docs/formula-spec.md` §5.4)
        if !caught_priority {
            let is_junk =
                !roll_chance(rng, cache.fish_chance) && !roll_chance(rng, cache.junk_reroll_chance);
            if is_junk {
                caught_junk = true;
                if let Some(junk_id) = &recipe.junk_item {
                    obtained_item_id = Some(junk_id.clone());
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
            } else if let Some(prod) = roll_weighted(rng, &recipe.random_products, |p| p.weight) {
                let mut qty =
                    next_inclusive_i64(rng, prod.min_quantity, prod.max_quantity).max(1) as u64;
                if roll_chance(rng, cache.doubling_chance) {
                    qty *= 2;
                    rt.doubling_procs += 1;
                }
                rt.record_primary_item(&prod.item_id, qty, rng);
                obtained_item_id = Some(prod.item_id.clone());
            }
        }

        // 3. Special items pass (+ optional second pass)
        if roll_special_item_pass(&cache.special_items, cache.doubling_chance, &mut rt, rng)
            && roll_chance(rng, cache.second_special_chance)
        {
            roll_special_item_pass(&cache.special_items, cache.doubling_chance, &mut rt, rng);
        }

        // 4. XP always awarded per catch (even on junk)
        rt.add_skill_xp("MelvorBase:Fishing", cache.xp_per_catch, rng);

        // 5. FishingBait consumption (`FishingBaitComponent`): optional buff, drops off cleanly on 0 stock
        let active_bait_id = rt
            .working_loadout
            .bait
            .as_ref()
            .filter(|b| b.enabled)
            .map(|b| b.item_id.clone());
        if let Some(bait_id) = active_bait_id {
            if roll_chance(rng, cache.bait_preservation_chance) {
                rt.preservation_procs += 1;
            } else {
                rt.record_consumable(&bait_id, 1);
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

        rt.emit_trigger(
            &TriggerEvent {
                kind: "MelvorBase:FishingFishRecipe",
                global_action_sub: Some(false),
                recipe_id: Some(&recipe.id),
                location_id: Some(&recipe.location),
                subcategory_id: recipe.subcategory.as_deref(),
                product_id: obtained_item_id.as_deref(),
                is_junk: Some(caught_junk),
                ..Default::default()
            },
            rng,
        );
    }

    if rt.is_stats_dirty() {
        cache = build_fishing_cache(&rt, recipe);
    }
    rt.finish(cache.stats)
}
