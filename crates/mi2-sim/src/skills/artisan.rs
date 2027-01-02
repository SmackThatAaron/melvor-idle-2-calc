use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::{RequirementKind, evaluate_requirements};
use rand_xoshiro::Xoshiro256PlusPlus;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::skills::{
    SimRuntime, SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopReason, TriggerEvent,
    accumulate, next_double, next_inclusive_i64, roll_chance, roll_weighted,
};

#[derive(Default)]
struct CostBuffer {
    paid: u64,
    preserved: u64,
    peak_at_paid: Option<u64>,
    payable: Option<u64>,
}

impl CostBuffer {
    fn can_buffer(rt: &SimRuntime<'_>) -> bool {
        !rt.needs_live_totals()
            && (!rt.enforce_ingredients
                || (rt.capacity.is_none()
                    && !rt.has_triggers()
                    && rt.active_rare_bonus_event.is_none()))
    }

    /// A constant recipe has a fixed number of affordable payments. A
    /// preserved craft still needs the full bundle but uses no payment.
    /// Recompute on the next step after flushing for a modifier change.
    #[inline]
    fn can_start(
        &mut self,
        rt: &SimRuntime<'_>,
        buffered: bool,
        items: &[(String, u64)],
        currencies: &[(String, u64)],
    ) -> bool {
        if !rt.enforce_ingredients {
            return true;
        }
        if !buffered {
            return rt.can_afford_costs(items, currencies);
        }
        let payable = self.payable.get_or_insert_with(|| {
            // compute_modified_costs merges repeated IDs and clamps each cost to at least one.
            items
                .iter()
                .map(|(id, qty)| rt.item_balance(id) / qty)
                .chain(
                    currencies
                        .iter()
                        .map(|(id, qty)| rt.currency_balance(id) / qty),
                )
                .min()
                .unwrap_or(u64::MAX)
        });
        self.paid < *payable
    }

    #[inline]
    fn record_peak(&mut self) {
        self.peak_at_paid = Some(self.paid);
    }

    #[inline]
    fn record_preserved(&mut self) {
        self.preserved += 1;
        self.peak_at_paid = Some(self.paid);
    }

    #[inline]
    fn record_paid(&mut self) {
        self.paid += 1;
    }

    fn flush(
        &mut self,
        rt: &mut SimRuntime<'_>,
        item_costs: &[(String, u64)],
        currency_costs: &[(String, u64)],
    ) {
        if self.paid == 0 && self.preserved == 0 && self.peak_at_paid.is_none() {
            self.payable = None;
            return;
        }
        rt.flush_cost_buffer(
            item_costs,
            currency_costs,
            self.paid,
            self.preserved,
            self.peak_at_paid,
        );
        *self = Self::default();
    }
}

fn compute_stop_mask(products: &[ArtisanProductSpec], stop_item: Option<&str>) -> Option<u64> {
    if products.len() > 64 {
        return None;
    }
    let mut mask = 0u64;
    if let Some(target) = stop_item {
        for (idx, prod) in products.iter().enumerate() {
            if prod.item_id == target {
                mask |= 1u64 << idx;
            }
        }
    }
    Some(mask)
}

fn flush_buffered_products(
    buf: &mut [u64],
    products: &[ArtisanProductSpec],
    dst: &mut BTreeMap<String, u64>,
) {
    for (qty, prod) in buf.iter_mut().zip(products) {
        if *qty > 0 {
            accumulate(dst, &prod.item_id, *qty);
            *qty = 0;
        }
    }
}
use crate::stats::{
    AggregatedStats, TICK_INTERVAL_MS, combine_group_a, combine_group_b, combine_group_c,
    ms_to_ticks, ticks_to_ms,
};

// ==================== Multi-Step Artisan Skills (docs/formula-spec.md §5.1) ====================

#[cfg_attr(feature = "verify-stat-selection", derive(PartialEq))]
struct ArtisanProductSpec {
    item_id: String,
    chance: f64,
    quantity: u64,
}

struct ArtisanCache {
    stats: AggregatedStats,
    interval_ticks: u64,
    steps: i64,
    item_costs: Vec<(String, u64)>,
    currency_costs: Vec<(String, u64)>,
    products: Vec<ArtisanProductSpec>,
    skip_step_chance: f64,
    preservation_chance: f64,
    doubling_chance: f64,
    xp_per_craft: f64,
}

impl ArtisanCache {
    /// Settle whole crafts only while their costs, work and rewards are
    /// constant. The normal step loop handles partial crafts and deadlines.
    fn fixed_batch(
        &self,
        rt: &mut SimRuntime<'_>,
        costs: &mut CostBuffer,
        output: &mut u64,
        tracks_output: bool,
        nominal_steps: u64,
        rng: &mut Xoshiro256PlusPlus,
    ) -> bool {
        use super::{Counter, ProgressionMode, StopCondition};
        let product = &self.products[0];
        let steps = self.steps as u64;
        let mut count = u64::MAX;
        if let Some(affordable) = costs.payable {
            count = count.min(affordable - costs.paid);
        }
        let quantity = product.quantity;
        let tracked = if tracks_output { quantity } else { 0 };
        match &rt.cfg.stop_condition {
            StopCondition::DurationHours(_) | StopCondition::UntilRequiredDepleted => {}
            StopCondition::TargetLevel { .. }
                if rt.cfg.progression_mode == ProgressionMode::Dynamic => {}
            StopCondition::Actions(n) => count = count.min(n - rt.actions_completed),
            StopCondition::TargetItemQty { quantity, .. } if tracked > 0 => {
                count = count.min((quantity - rt.stop_target_produced).div_ceil(tracked));
            }
            StopCondition::MasteryTasks(_) => {
                let Some(goals) = &rt.counter_goals else {
                    return false;
                };
                for &(counter, n) in goals {
                    let gain = match counter {
                        Counter::Actions | Counter::Successes => 1,
                        Counter::Steps => nominal_steps,
                        Counter::TargetQuantity => tracked,
                        _ => return false,
                    };
                    let left = n.saturating_sub(counter.read(rt));
                    if left > 0 && gain > 0 {
                        count = count.min(left.div_ceil(gain));
                    }
                }
            }
            _ => return false,
        }
        let count = rt.complete_fixed_actions(count, steps, self.interval_ticks, self.xp_per_craft);
        if count == 0 {
            return rt.stop_reason.is_some();
        }
        rt.completed_artisan_steps += count * nominal_steps;
        if steps > 1 {
            // The penultimate step required the last bundle before payment.
            costs.peak_at_paid = Some(costs.paid + count - 1);
        }
        costs.paid += count;
        *output += count * quantity;
        rt.stop_target_produced += count * tracked;
        for _ in 0..count {
            // Artisan products consume a draw even at 100% chance.
            let _ = next_double(rng);
        }
        true
    }
}

fn build_artisan_cache(rt: &SimRuntime<'_>, recipe: &mi2_data::ArtisanRecipe) -> ArtisanCache {
    let mut ctx = rt.base_modifier_context().with_recipe(&recipe.id);
    if let Some(cat) = &recipe.category {
        ctx = ctx.with_category(cat);
    }
    ctx.subcategory_id = recipe.subcategory.clone();

    let stats = rt.aggregate(&ctx);
    // Group B: Percent BEFORE Flat (`ArtisanActionStats.Interval`)
    let flat_int = stats.component_value("MelvorBase:ArtisanAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:ArtisanAction", "PercentInterval");
    let interval_ms = combine_group_b(recipe.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);

    let flat_steps = stats.component_value("MelvorBase:ArtisanAction", "FlatSteps");
    let steps = ((recipe.steps as f64) + flat_steps).max(1.0).trunc() as i64;

    let pct_cost = stats.component_value("MelvorBase:ArtisanAction", "PercentIngredientCost");
    let (item_costs, currency_costs) =
        SimRuntime::compute_modified_costs(&recipe.ingredients, pct_cost);

    // Group A: Flat BEFORE Percent (`ArtisanActionStats.Products`), queried per product `Item`
    let mut products: Vec<ArtisanProductSpec> = recipe
        .products
        .iter()
        .map(|p| {
            let item_ctx = ctx.clone().with_item(&p.item_id);
            let [flat_prod, pct_prod] = rt.components(
                &item_ctx,
                "MelvorBase:ArtisanAction",
                ["FlatProductQuantity", "PercentProductQuantity"],
            );
            let qty = combine_group_a(p.quantity as f64, flat_prod, pct_prod)
                .trunc()
                .max(1.0) as u64;
            ArtisanProductSpec {
                item_id: p.item_id.clone(),
                chance: p.chance,
                quantity: qty,
            }
        })
        .collect();
    products.sort_by(|a, b| a.chance.total_cmp(&b.chance));

    let skip_step_chance = stats.component_value("MelvorBase:ArtisanAction", "SkipStepChance");
    let preservation_chance =
        stats.component_value("MelvorBase:ArtisanAction", "PreservationChance");
    let doubling_chance = stats.component_value("MelvorBase:ArtisanAction", "DoublingChance");
    let xp_per_craft = stats.compute_xp_to_add(recipe.base_experience).final_value;

    ArtisanCache {
        stats,
        interval_ticks: ms_to_ticks(interval_ms),
        steps,
        item_costs,
        currency_costs,
        products,
        skip_step_chance,
        preservation_chance,
        doubling_chance,
        xp_per_craft,
    }
}

#[test]
fn fixed_crafts_match_each_step_and_consume_the_same_draws() {
    use super::{ProgressionMode, StopCondition};
    use crate::runner::SimJobToken;
    use mi2_data::{ArtisanRecipe, ChanceItemQty, CostBundle, ItemQty, MasteryGuildTask};
    use rand_core::SeedableRng;

    let target = SkillActionTarget::Artisan {
        skill_id: "MelvorBase:Crafting".into(),
        recipe_id: "thread".into(),
        alternative_reward_mode_id: None,
    };
    let mut c = GameCatalog::default();
    for (id, kind) in [
        ("steps", "ArtisanCompleteStep"),
        ("items", "ActionGainItem"),
    ] {
        c.mastery_guild_tasks.insert(id.into(), MasteryGuildTask {
            id: id.into(), skill_id: Some("MelvorBase:Crafting".into()), category: "test".into(),
            custom_description: None, condition_goal: None, has_trigger_goal: false, linked_task: None,
            goal: Some(serde_json::json!({
                "Type": format!("MelvorBase:{kind}"), "Data": {"Item": "thread", "MaxProgress": 200}
            })),
        });
    }
    for steps in [1, 3, 8, 67] {
        c.artisan_recipes.insert(
            "thread".into(),
            ArtisanRecipe {
                id: "thread".into(),
                skill_id: "MelvorBase:Crafting".into(),
                display_name: "Thread".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 7.3,
                base_interval: 1000.,
                steps,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "flax".into(),
                        quantity: 2,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "thread".into(),
                    quantity: 3,
                    chance: 1.,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        // Even the greatest possible NextDouble is <= this probability.
        // This forces ordinary stepping with the very same stream of rewards.
        let mut reference = c.clone();
        reference
            .artisan_recipes
            .get_mut("thread")
            .unwrap()
            .products[0]
            .chance = 1.0_f64.next_down();
        for seed in 0..6 {
            let mut p = PlayerProfile::default();
            p.owned_pool
                .set_bank_quantity("flax", if seed == 2 { 43 } else { 501 });
            for stop in [
                StopCondition::DurationHours(64.5 / 3600.),
                StopCondition::Actions(65),
                StopCondition::UntilRequiredDepleted,
                StopCondition::TargetItemQty {
                    item_id: "thread".into(),
                    quantity: 193,
                },
                StopCondition::TargetLevel {
                    skill_id: None,
                    target_level: 6,
                },
                StopCondition::MasteryTasks(BTreeMap::from([
                    ("steps".into(), 148),
                    ("items".into(), 193),
                ])),
            ] {
                let token = SimJobToken::new();
                if seed == 0 {
                    token.cancel();
                }
                let cfg = SkillSimConfig {
                    stop_condition: stop,
                    cancel_token: (seed % 3 != 1).then_some(token),
                    max_duration_hours: 1100.5 / 3600.,
                    progression_mode: if seed % 2 == 0 {
                        ProgressionMode::FrozenSnapshot
                    } else {
                        ProgressionMode::Dynamic
                    },
                    enforce_ingredient_stock: seed != 4,
                    ..Default::default()
                };
                let run = |catalog| {
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let out = simulate_artisan(
                        catalog,
                        &p,
                        &SkillLoadout::default(),
                        &target,
                        "MelvorBase:Crafting",
                        "thread",
                        None,
                        &cfg,
                        &mut rng,
                        None,
                    );
                    (out, rng)
                };
                let actual = run(&c);
                assert_eq!(
                    actual,
                    run(&reference),
                    "{steps} steps, seed {seed}, {:?}",
                    cfg.stop_condition
                );
                if seed == 0 {
                    assert_eq!(actual.0.stop_reason, StopReason::Cancelled);
                } else if steps == 1
                    && seed == 1
                    && matches!(cfg.stop_condition, StopCondition::MasteryTasks(_))
                {
                    assert_eq!(actual.0.actions_completed, 148);
                }
            }
        }
    }
}

pub(crate) fn category_allowed(
    category: Option<&str>,
    allowed: &[String],
    disallowed: &[String],
) -> bool {
    if !allowed.is_empty() {
        let Some(cat) = category else {
            return false;
        };
        if !allowed.iter().any(|a| a == cat) {
            return false;
        }
    }
    if let Some(cat) = category
        && disallowed.iter().any(|d| d == cat)
    {
        return false;
    }
    true
}

fn apply_sacrificial_anvil_rewards(
    mode: &mi2_data::SacrificialAnvilRewardMode,
    recipe: &mi2_data::ArtisanRecipe,
    cache: &ArtisanCache,
    rt: &mut SimRuntime<'_>,
    rng: &mut Xoshiro256PlusPlus,
) {
    let mut xp_mult = 1.0;
    let mut sale_mult = 1.0;
    let total_w =
        (mode.bonus_xp_weight + mode.bonus_sale_value_weight + mode.collectable_weight).max(0.0);

    for i in 0..recipe.steps.max(1) {
        if total_w <= 0.0 {
            break;
        }
        let r = next_double(rng) * total_w;
        if r < mode.bonus_xp_weight {
            if i <= 0 {
                xp_mult = mode.bonus_xp_multiplier;
            }
        } else if r < mode.bonus_xp_weight + mode.bonus_sale_value_weight {
            if i <= 0 {
                sale_mult = mode.bonus_sale_value_multiplier;
            }
        } else if let Some(drop) = roll_weighted(rng, &mode.collectables, |c| c.weight) {
            let qty = next_inclusive_i64(rng, drop.min_quantity, drop.max_quantity).max(1) as u64;
            rt.record_byproduct(&drop.item_id, qty, rng);
        }
    }

    for prod in &cache.products {
        if roll_chance(rng, prod.chance) {
            let mut qty = prod.quantity;
            if roll_chance(rng, cache.doubling_chance) {
                qty *= 2;
                rt.doubling_procs += 1;
            }
            if let Some(item) = rt.catalog.items.get(&prod.item_id) {
                let gain = ((qty as f64) * (item.sells_for.quantity.max(0) as f64) * sale_mult)
                    .trunc()
                    .max(0.0) as u64;
                rt.record_currency_gained(&item.sells_for.currency_id, gain, rng);
            }
        }
    }

    rt.add_active_skill_xp(cache.xp_per_craft * xp_mult, rng);
}

fn apply_astral_offerings_rewards(
    mode: &mi2_data::AstralOfferingsRewardMode,
    recipe: &mi2_data::ArtisanRecipe,
    cache: &ArtisanCache,
    rt: &mut SimRuntime<'_>,
    rng: &mut Xoshiro256PlusPlus,
) {
    let req_level = reward_recipe_level(recipe);

    for reward in &mode.rewards {
        if req_level >= reward.min_level && req_level <= reward.max_level {
            rt.record_byproduct(&reward.item_id, reward.quantity.max(1) as u64, rng);
        }
    }
    rt.add_active_skill_xp(cache.xp_per_craft, rng);
}

pub(crate) fn reward_recipe_level(recipe: &mi2_data::ArtisanRecipe) -> u32 {
    recipe
        .requirements
        .iter()
        .find_map(|r| match &r.kind {
            RequirementKind::Level { skill_id, level } if skill_id == &recipe.skill_id => {
                Some(*level)
            }
            _ => None,
        })
        .unwrap_or(0)
}

pub(crate) fn astral_offering_chance(steps: i64) -> f64 {
    1.0 - 0.99_f64.powi(steps.max(1) as i32)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_artisan(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    skill_id: &str,
    recipe_id: &str,
    alternative_reward_mode_id: Option<&str>,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, shared);
    let Some(recipe) = catalog.artisan_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_artisan_recipe_requirements(recipe);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);
    if !recipe.skill_id.is_empty() && recipe.skill_id != skill_id {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }

    let sacrificial_mode = alternative_reward_mode_id
        .filter(|_| skill_id == "MelvorBase:Smithing")
        .and_then(|id| catalog.sacrificial_anvil_reward_modes.get(id))
        .filter(|m| {
            category_allowed(
                recipe.category.as_deref(),
                &m.allowed_categories,
                &m.disallowed_categories,
            ) && (cfg.ignore_unlock_requirements
                || m.unlock_requirements.is_empty()
                || evaluate_requirements(&m.unlock_requirements, &rt.working_profile, catalog)
                    .is_unlocked())
        });
    let astral_mode = alternative_reward_mode_id
        .filter(|_| skill_id == "MelvorBase:Beastcrafting")
        .and_then(|id| catalog.astral_offerings_reward_modes.get(id))
        .filter(|m| {
            category_allowed(
                recipe.category.as_deref(),
                &m.allowed_categories,
                &m.disallowed_categories,
            ) && (cfg.ignore_unlock_requirements
                || m.unlock_requirements.is_empty()
                || evaluate_requirements(&m.unlock_requirements, &rt.working_profile, catalog)
                    .is_unlocked())
        });

    if alternative_reward_mode_id.is_some() && sacrificial_mode.is_none() && astral_mode.is_none() {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }

    let mut cache = match shared {
        Some(s) => s.get_or_init(|| build_artisan_cache(&rt, recipe)),
        None => std::sync::Arc::new(build_artisan_cache(&rt, recipe)),
    };
    rt.clear_stats_dirty();
    if alternative_reward_mode_id.is_none() {
        rt.check_output_bound(cache.products.len());
    }
    let fast_costs = CostBuffer::can_buffer(&rt);
    let mut stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
    let mut fast_products = rt.capacity.is_none()
        && !rt.has_triggers()
        && !rt.needs_live_totals()
        && stop_mask.is_some();
    let mut cost_buf = CostBuffer::default();
    let mut buffered_products = vec![
        0u64;
        if fast_products {
            cache.products.len()
        } else {
            0
        }
    ];
    let mut health = cache.steps;
    let mut need_reset = false;
    let mut check_access_before_next_step = false;
    // A craft can gain extra units from its setup or from a lucky roll.
    // Only the former can fund a sibling in a projected order. Count spans
    // of identical rewards so this adds no work to the per-step loop.
    let mut guaranteed = BTreeMap::new();
    let mut settled = 0;
    let mut settle_yields = |cache: &ArtisanCache, completed: u64| {
        if alternative_reward_mode_id.is_some()
            || !matches!(
                cfg.stop_condition,
                super::StopCondition::TargetItemQty { .. }
            )
            || completed <= settled
        {
            return;
        }
        // Products roll with <= against the top 53 bits of the stream.
        let max_roll = 1.0_f64.next_down();
        let double = cache.doubling_chance.is_finite() && cache.doubling_chance >= max_roll;
        let units = (completed - settled).saturating_mul(1 + u64::from(double));
        for product in cache.products.iter().filter(|p| p.chance >= max_roll) {
            let n = guaranteed.entry(product.item_id.clone()).or_insert(0u64);
            *n = n.saturating_add(units.saturating_mul(product.quantity));
        }
        settled = completed;
    };

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            settle_yields(&cache, rt.actions_completed);
            cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
            if !buffered_products.is_empty() {
                flush_buffered_products(
                    &mut buffered_products,
                    &cache.products,
                    &mut rt.items_produced,
                );
            }
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            check_access_before_next_step = false;
            let old_steps = cache.steps;
            cache = std::sync::Arc::new(build_artisan_cache(&rt, recipe));
            rt.clear_stats_dirty();
            stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
            fast_products = rt.capacity.is_none()
                && !rt.has_triggers()
                && !rt.needs_live_totals()
                && stop_mask.is_some();
            buffered_products.resize(
                if fast_products {
                    cache.products.len()
                } else {
                    0
                },
                0,
            );
            if !need_reset && cache.steps != old_steps {
                health = health.min(cache.steps).max(1);
            }
        } else if check_access_before_next_step {
            check_access_before_next_step = false;
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
        }
        if need_reset {
            health = cache.steps;
            need_reset = false;
        }

        if !cost_buf.can_start(&rt, fast_costs, &cache.item_costs, &cache.currency_costs) {
            rt.stop_reason = Some(StopReason::IngredientsDepleted);
            break;
        }

        if fast_costs
            && fast_products
            && health == cache.steps
            && rt.active_rare_bonus_event.is_none()
            && alternative_reward_mode_id.is_none()
            && cache.skip_step_chance == 0.
            && cache.preservation_chance == 0.
            && cache.doubling_chance == 0.
            && matches!(cache.products.as_slice(), [p] if p.chance >= 1.)
            && cache.fixed_batch(
                &mut rt,
                &mut cost_buf,
                &mut buffered_products[0],
                stop_mask == Some(1),
                recipe.steps.max(0) as u64,
                rng,
            )
        {
            need_reset = true;
            continue;
        }

        if !rt.advance_ticks_for_action(cache.interval_ticks) {
            break;
        }
        // Flush buffered costs/products and rebuild stats immediately if a timed rare bonus
        // event expired during this step's interval, before rolling skip-step or rewards.
        if rt.is_stats_dirty() {
            settle_yields(&cache, rt.actions_completed);
            cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
            if !buffered_products.is_empty() {
                flush_buffered_products(
                    &mut buffered_products,
                    &cache.products,
                    &mut rt.items_produced,
                );
            }
            let old_steps = cache.steps;
            cache = std::sync::Arc::new(build_artisan_cache(&rt, recipe));
            rt.clear_stats_dirty();
            stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
            fast_products = rt.capacity.is_none()
                && !rt.has_triggers()
                && !rt.needs_live_totals()
                && stop_mask.is_some();
            buffered_products.resize(
                if fast_products {
                    cache.products.len()
                } else {
                    0
                },
                0,
            );
            if cache.steps != old_steps {
                health = health.min(cache.steps).max(1);
            }
        }
        rt.sub_actions_performed += 1;

        let skipped_step = health > 1 && roll_chance(rng, cache.skip_step_chance);
        let dmg = if skipped_step {
            rt.artisan_steps_skipped += 1;
            2
        } else {
            1
        };
        health = (health - dmg).max(0);

        // `ArtisanPerformStep` + `EventBus.ActionPerformed` (`IsSubAction: false`) fire on every step
        access.snapshot_before(&rt);
        if rt.has_triggers() {
            rt.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:ArtisanPerformStep",
                    global_action_sub: Some(false),
                    recipe_id: Some(&recipe.id),
                    category_id: recipe.category.as_deref(),
                    subcategory_id: recipe.subcategory.as_deref(),
                    recipe_steps: Some(cache.steps),
                    ..Default::default()
                },
                rng,
            );
        }
        access.record_after(&mut rt);
        if skipped_step {
            access.snapshot_before(&rt);
            if rt.has_triggers() {
                rt.emit_trigger(
                    &TriggerEvent {
                        kind: "MelvorBase:ArtisanSkipStep",
                        recipe_id: Some(&recipe.id),
                        category_id: recipe.category.as_deref(),
                        subcategory_id: recipe.subcategory.as_deref(),
                        recipe_steps: Some(cache.steps),
                        ..Default::default()
                    },
                    rng,
                );
            }
            access.record_after(&mut rt);
        }

        if health > 0 {
            // A guild or time stop can end here. The full modified cost
            // had to be present, even though no payment or preserve rolled.
            if fast_costs {
                cost_buf.record_peak();
            } else {
                rt.record_cost_peaks(&cache.item_costs, &cache.currency_costs);
            }
        } else {
            need_reset = true;
            rt.actions_completed += 1;
            rt.successful_actions += 1;

            // Per DLL `ArtisanActionComponent.ActionTimerFiredHandler`: `StepPerformed` fires and
            // synchronously unequips depleted toolbelt consumables BEFORE preservation, doubling,
            // primary product, and XP stats are read, while retaining the step's original cost
            // transaction.
            let step_cost_cache = if rt.is_stats_dirty() {
                // This step has already advanced the counter. Its rewards
                // use the new setup, while its costs use the previous one.
                settle_yields(&cache, rt.actions_completed - 1);
                cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
                if !buffered_products.is_empty() {
                    flush_buffered_products(
                        &mut buffered_products,
                        &cache.products,
                        &mut rt.items_produced,
                    );
                }
                let prev = std::sync::Arc::clone(&cache);
                cache = std::sync::Arc::new(build_artisan_cache(&rt, recipe));
                rt.clear_stats_dirty();
                check_access_before_next_step = true;
                stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
                fast_products = rt.capacity.is_none()
                    && !rt.has_triggers()
                    && !rt.needs_live_totals()
                    && stop_mask.is_some();
                buffered_products.resize(
                    if fast_products {
                        cache.products.len()
                    } else {
                        0
                    },
                    0,
                );
                Some(prev)
            } else {
                None
            };
            let cost_src = step_cost_cache.as_deref().unwrap_or(cache.as_ref());

            if roll_chance(rng, cache.preservation_chance) {
                rt.preservation_procs += 1;
                if fast_costs && step_cost_cache.is_none() {
                    cost_buf.record_preserved();
                } else {
                    rt.record_preserved_costs(&cost_src.item_costs, &cost_src.currency_costs);
                }
            } else if fast_costs && step_cost_cache.is_none() {
                cost_buf.record_paid();
            } else {
                rt.pay_costs(&cost_src.item_costs, &cost_src.currency_costs);
            }

            // RecipeCreated grants nominal steps once, including any skipped steps.
            rt.completed_artisan_steps += recipe.steps.max(0) as u64;
            let sacrificed = if let Some(mode) = sacrificial_mode {
                apply_sacrificial_anvil_rewards(mode, recipe, &cache, &mut rt, rng);
                true
            } else if let Some(mode) = astral_mode
                && roll_chance(rng, astral_offering_chance(recipe.steps))
            {
                apply_astral_offerings_rewards(mode, recipe, &cache, &mut rt, rng);
                true
            } else {
                if fast_products {
                    let mask = stop_mask.unwrap_or(0);
                    for (idx, prod) in cache.products.iter().enumerate() {
                        if next_double(rng) <= prod.chance {
                            let mut qty = prod.quantity;
                            if roll_chance(rng, cache.doubling_chance) {
                                qty *= 2;
                                rt.doubling_procs += 1;
                            }
                            if qty > 0 {
                                buffered_products[idx] += qty;
                                if (mask & (1u64 << idx)) != 0 {
                                    rt.stop_target_produced += qty;
                                }
                            }
                        }
                    }
                } else {
                    for prod in &cache.products {
                        if next_double(rng) <= prod.chance {
                            let mut qty = prod.quantity;
                            if roll_chance(rng, cache.doubling_chance) {
                                qty *= 2;
                                rt.doubling_procs += 1;
                            }
                            rt.record_primary_item(&prod.item_id, qty, rng);
                        }
                    }
                }
                rt.add_active_skill_xp(cache.xp_per_craft, rng);
                false
            };
            // The alternate payout emits a custom ItemAdded with the first modified
            // product. Sale multipliers and doubled wallet payouts don't change it.
            if sacrificed
                && let Some(first) = recipe.products.first()
                && let Some(product) = cache.products.iter().find(|p| p.item_id == first.item_id)
            {
                *rt.sacrificed_products
                    .entry(product.item_id.clone())
                    .or_default() += product.quantity;
            }

            access.snapshot_before(&rt);
            if rt.has_triggers() {
                rt.emit_trigger(
                    &TriggerEvent {
                        kind: "MelvorBase:ArtisanCreateRecipe",
                        recipe_id: Some(&recipe.id),
                        category_id: recipe.category.as_deref(),
                        subcategory_id: recipe.subcategory.as_deref(),
                        was_successful: Some(true),
                        ..Default::default()
                    },
                    rng,
                );
            }
            access.record_after(&mut rt);
        }
        rt.flush_deferred_rare_tick();
    }

    cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
    if !buffered_products.is_empty() {
        flush_buffered_products(
            &mut buffered_products,
            &cache.products,
            &mut rt.items_produced,
        );
    }

    settle_yields(&cache, rt.actions_completed);
    if rt.is_stats_dirty() {
        cache = std::sync::Arc::new(build_artisan_cache(&rt, recipe));
    }
    let final_stats = match std::sync::Arc::try_unwrap(cache) {
        Ok(c) => c.stats,
        Err(c) => c.stats.clone(),
    };
    let mut result = rt.finish(final_stats);
    result.guaranteed_artisan_products = guaranteed;
    result
}

// ==================== Cooking (docs/formula-spec.md §5.5) ====================

#[cfg_attr(feature = "verify-stat-selection", derive(PartialEq))]
struct CookingCache {
    stats: AggregatedStats,
    interval_ticks: u64,
    success_chance: f64,
    item_costs: Vec<(String, u64)>,
    currency_costs: Vec<(String, u64)>,
    products: Vec<ArtisanProductSpec>,
    preservation_chance: f64,
    preservation_on_fail_chance: f64,
    doubling_chance: f64,
    xp_per_success: f64,
}

/// Computes `CookingActionStats.GetProficiency`.
pub fn compute_cooking_proficiency(level: u32, flat: f64) -> f64 {
    (f64::from(level) + flat).max(0.0)
}

/// Computes `CookingActionStats.GetSuccessChance`.
pub fn compute_cooking_success_chance(proficiency: f64, difficulty: f64) -> f64 {
    ((69.0 + proficiency) / (69.0 + difficulty)).clamp(0.0, 1.0)
}

fn build_cooking_cache(rt: &SimRuntime<'_>, recipe: &mi2_data::CookingRecipe) -> CookingCache {
    let mut ctx = rt.base_modifier_context().with_recipe(&recipe.id);
    if let Some(cat) = &recipe.category {
        ctx = ctx.with_category(cat);
    }
    ctx.subcategory_id = recipe.subcategory.clone();

    let stats = rt.aggregate(&ctx);
    // Group B: Percent BEFORE Flat (`CookingActionStats.Interval`)
    let flat_int = stats.component_value("MelvorBase:CookingAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:CookingAction", "PercentInterval");
    let interval_ms = combine_group_b(recipe.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);

    let cooking_level = rt.working_profile.skill_level("MelvorBase:Cooking").max(1);
    let flat_prof = stats.component_value("MelvorBase:CookingAction", "FlatProficiency");
    let flat_diff = stats.component_value("MelvorBase:CookingAction", "FlatDifficulty");
    let proficiency = compute_cooking_proficiency(cooking_level, flat_prof);
    let difficulty = (recipe.difficulty + flat_diff).max(0.0);
    let success_chance = compute_cooking_success_chance(proficiency, difficulty);

    let pct_cost = stats.component_value("MelvorBase:CookingAction", "PercentIngredientCost");
    let (item_costs, currency_costs) =
        SimRuntime::compute_modified_costs(&recipe.ingredients, pct_cost);

    let mut products: Vec<ArtisanProductSpec> = recipe
        .products
        .iter()
        .map(|p| {
            let item_ctx = ctx.clone().with_item(&p.item_id);
            let [flat_prod, pct_prod] = rt.components(
                &item_ctx,
                "MelvorBase:CookingAction",
                ["FlatProductQuantity", "PercentProductQuantity"],
            );
            let qty = combine_group_a(p.quantity as f64, flat_prod, pct_prod)
                .max(1.0)
                .trunc() as u64;
            ArtisanProductSpec {
                item_id: p.item_id.clone(),
                chance: p.chance,
                quantity: qty,
            }
        })
        .collect();
    products.sort_by(|a, b| a.chance.total_cmp(&b.chance));

    let preservation_chance =
        stats.component_value("MelvorBase:CookingAction", "PreservationChance");
    let preservation_on_fail_chance =
        stats.component_value("MelvorBase:CookingAction", "PreservationChanceOnFail");
    let doubling_chance = stats.component_value("MelvorBase:CookingAction", "DoublingChance");
    let xp_per_success = stats.compute_xp_to_add(recipe.base_experience).final_value;

    CookingCache {
        stats,
        interval_ticks: ms_to_ticks(interval_ms),
        success_chance,
        item_costs,
        currency_costs,
        products,
        preservation_chance,
        preservation_on_fail_chance,
        doubling_chance,
        xp_per_success,
    }
}

/// Local to a single stock trial, for repeated sizes of its root recipe.
/// Each probe starts with the same profile, credited inputs and settings.
/// Only the requested batch size changes. Levels, gear and active events
/// can diverge during a run. No actions, costs or random draws are cached.
#[derive(Default)]
pub(crate) struct CookingReplay(Vec<CookingRow>);

struct CookingRow {
    level: u32,
    setup: SkillLoadout,
    astrology: Option<String>,
    rare: Option<String>,
    rates: Rc<CookingCache>,
}

impl CookingReplay {
    fn get(&mut self, rt: &SimRuntime<'_>, recipe: &mi2_data::CookingRecipe) -> Rc<CookingCache> {
        let level = rt.working_profile.skill_level("MelvorBase:Cooking");
        let (astrology, rare) = rt.active_bonus_ids();
        if let Some(row) = self.0.iter().find(|r| {
            r.level == level
                && r.setup == rt.working_loadout
                && r.astrology.as_deref() == astrology
                && r.rare.as_deref() == rare
        }) {
            #[cfg(feature = "verify-stat-selection")]
            assert!(
                *row.rates == build_cooking_cache(rt, recipe),
                "Cooking replay changed stats"
            );
            return Rc::clone(&row.rates);
        }
        let rates = Rc::new(build_cooking_cache(rt, recipe));
        if self.0.len() < 128 {
            self.0.push(CookingRow {
                level,
                setup: rt.working_loadout.clone(),
                astrology: astrology.map(str::to_owned),
                rare: rare.map(str::to_owned),
                rates: Rc::clone(&rates),
            });
        }
        rates
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_cooking(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    recipe_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    mut replay: Option<&mut CookingReplay>,
    shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, shared);
    let Some(recipe) = catalog.cooking_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_cooking_recipe_requirements(recipe);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);

    enum CookingCacheRef {
        Shared(std::sync::Arc<CookingCache>),
        Replay(Rc<CookingCache>),
    }
    impl std::ops::Deref for CookingCacheRef {
        type Target = CookingCache;
        fn deref(&self) -> &Self::Target {
            match self {
                Self::Shared(c) => c,
                Self::Replay(c) => c,
            }
        }
    }
    let mut rates = |rt: &SimRuntime<'_>| match replay.as_deref_mut() {
        Some(rows) => CookingCacheRef::Replay(rows.get(rt, recipe)),
        None => CookingCacheRef::Shared(std::sync::Arc::new(build_cooking_cache(rt, recipe))),
    };
    let mut cache = match shared {
        Some(s) => CookingCacheRef::Shared(s.get_or_init(|| build_cooking_cache(&rt, recipe))),
        None => rates(&rt),
    };
    rt.clear_stats_dirty();
    rt.check_output_bound(cache.products.len());
    let fast_costs = CostBuffer::can_buffer(&rt);
    let mut stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
    let mut fast_products = rt.capacity.is_none()
        && !rt.has_triggers()
        && !rt.needs_live_totals()
        && stop_mask.is_some();
    let mut cost_buf = CostBuffer::default();
    let mut buffered_products = vec![
        0u64;
        if fast_products {
            cache.products.len()
        } else {
            0
        }
    ];

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
            if !buffered_products.is_empty() {
                flush_buffered_products(
                    &mut buffered_products,
                    &cache.products,
                    &mut rt.items_produced,
                );
            }
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            cache = rates(&rt);
            rt.clear_stats_dirty();
            stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
            fast_products = rt.capacity.is_none()
                && !rt.has_triggers()
                && !rt.needs_live_totals()
                && stop_mask.is_some();
            buffered_products.resize(
                if fast_products {
                    cache.products.len()
                } else {
                    0
                },
                0,
            );
        }

        if !cost_buf.can_start(&rt, fast_costs, &cache.item_costs, &cache.currency_costs) {
            rt.stop_reason = Some(StopReason::IngredientsDepleted);
            break;
        }

        if !rt.advance_ticks_for_action(cache.interval_ticks) {
            break;
        }
        // Flush buffered costs/products before replacing cache in case a rare bonus event
        // modified ingredient costs or products before expiring mid-action.
        if rt.is_stats_dirty() {
            cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
            if !buffered_products.is_empty() {
                flush_buffered_products(
                    &mut buffered_products,
                    &cache.products,
                    &mut rt.items_produced,
                );
            }
            cache = rates(&rt);
            rt.clear_stats_dirty();
            stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
            fast_products = rt.capacity.is_none()
                && !rt.has_triggers()
                && !rt.needs_live_totals()
                && stop_mask.is_some();
            buffered_products.resize(
                if fast_products {
                    cache.products.len()
                } else {
                    0
                },
                0,
            );
        }
        rt.sub_actions_performed += 1;
        rt.actions_completed += 1;

        let success = roll_chance(rng, cache.success_chance);
        let preserved = roll_chance(rng, cache.preservation_chance)
            || (!success && roll_chance(rng, cache.preservation_on_fail_chance));
        if preserved {
            rt.preservation_procs += 1;
            if fast_costs {
                cost_buf.record_preserved();
            } else {
                rt.record_preserved_costs(&cache.item_costs, &cache.currency_costs);
            }
        } else if fast_costs {
            cost_buf.record_paid();
        } else {
            rt.pay_costs(&cache.item_costs, &cache.currency_costs);
        }

        if success {
            rt.successful_actions += 1;
            // Cumulative roll breaking on first match (`CookingActionComponent.AddPrimaryProductReward`)
            let r = next_double(rng);
            let mut acc = 0.0;
            if fast_products {
                let mask = stop_mask.unwrap_or(0);
                for (idx, prod) in cache.products.iter().enumerate() {
                    acc += prod.chance;
                    if r <= acc {
                        let mut qty = prod.quantity;
                        if roll_chance(rng, cache.doubling_chance) {
                            qty *= 2;
                            rt.doubling_procs += 1;
                        }
                        if qty > 0 {
                            buffered_products[idx] += qty;
                            if (mask & (1u64 << idx)) != 0 {
                                rt.stop_target_produced += qty;
                            }
                        }
                        break;
                    }
                }
            } else {
                for prod in &cache.products {
                    acc += prod.chance;
                    if r <= acc {
                        let mut qty = prod.quantity;
                        if roll_chance(rng, cache.doubling_chance) {
                            qty *= 2;
                            rt.doubling_procs += 1;
                        }
                        rt.record_primary_item(&prod.item_id, qty, rng);
                        break;
                    }
                }
            }
            rt.add_active_skill_xp(cache.xp_per_success, rng);
        } else {
            rt.failures += 1;
        }

        access.snapshot_before(&rt);
        if rt.has_triggers() {
            rt.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:CookRecipe",
                    global_action_sub: Some(false),
                    recipe_id: Some(&recipe.id),
                    category_id: recipe.category.as_deref(),
                    subcategory_id: recipe.subcategory.as_deref(),
                    was_successful: Some(success),
                    ..Default::default()
                },
                rng,
            );
        }
        access.record_after(&mut rt);
        rt.flush_deferred_rare_tick();
    }

    cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
    if !buffered_products.is_empty() {
        flush_buffered_products(
            &mut buffered_products,
            &cache.products,
            &mut rt.items_produced,
        );
    }

    if rt.is_stats_dirty() {
        cache = rates(&rt);
    }
    let stats = match cache {
        CookingCacheRef::Shared(c) => match std::sync::Arc::try_unwrap(c) {
            Ok(last) => last.stats,
            Err(saved) => saved.stats.clone(),
        },
        CookingCacheRef::Replay(c) => match Rc::try_unwrap(c) {
            Ok(last) => last.stats,
            Err(saved) => saved.stats.clone(),
        },
    };
    rt.finish(stats)
}

// ==================== Herblore (docs/formula-spec.md §5.6) ====================

const HERBLORE_MAX_BOTTLED_COUNT: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HerblorePhase {
    Preparing,
    Heating,
    Stirring,
    Bottling,
}

struct HerbloreCache {
    stats: AggregatedStats,
    preparing_ticks: u64,
    heating_ticks: u64,
    stirring_ticks: u64,
    bottling_ticks: u64,
    item_costs: Vec<(String, u64)>,
    currency_costs: Vec<(String, u64)>,
    products: Vec<ArtisanProductSpec>,
    preservation_chance: f64,
    doubling_chance: f64,
    xp_per_bottle: f64,
}

/// Computes `HerbloreActionStats.GetInterval` (1 prepare + 1 heat + 1 stir + 10 bottles).
/// Production Herblore simulates these exact `1 + 1 + 1 + HERBLORE_MAX_BOTTLED_COUNT` stages.
pub fn compute_herblore_total_interval_ms(
    prep_ms: f64,
    heat_ms: f64,
    stir_ms: f64,
    bottle_ms: f64,
) -> f64 {
    prep_ms + heat_ms + stir_ms + bottle_ms * (HERBLORE_MAX_BOTTLED_COUNT as f64)
}

fn build_herblore_cache(rt: &SimRuntime<'_>, recipe: &mi2_data::HerbloreRecipe) -> HerbloreCache {
    let mut ctx = rt.base_modifier_context().with_recipe(&recipe.id);
    if let Some(cat) = &recipe.category {
        ctx = ctx.with_category(cat);
    }
    ctx.subcategory_id = recipe.subcategory.clone();

    let stats = rt.aggregate(&ctx);

    // Group B: Percent BEFORE Flat for all 4 Herblore stages (`HerbloreActionStats`)
    let prep_ms = combine_group_b(
        recipe.base_preparing_interval,
        stats.component_value("MelvorBase:HerbloreAction", "FlatPreparingInterval"),
        stats.component_value("MelvorBase:HerbloreAction", "PercentPreparingInterval"),
    )
    .floor()
    .max(TICK_INTERVAL_MS);
    let heat_ms = combine_group_b(
        recipe.base_heating_interval,
        stats.component_value("MelvorBase:HerbloreAction", "FlatHeatingInterval"),
        stats.component_value("MelvorBase:HerbloreAction", "PercentHeatingInterval"),
    )
    .floor()
    .max(TICK_INTERVAL_MS);
    let stir_ms = combine_group_b(
        recipe.base_stirring_interval,
        stats.component_value("MelvorBase:HerbloreAction", "FlatStirringInterval"),
        stats.component_value("MelvorBase:HerbloreAction", "PercentStirringInterval"),
    )
    .floor()
    .max(TICK_INTERVAL_MS);
    let bottle_ms = combine_group_b(
        recipe.base_bottling_interval,
        stats.component_value("MelvorBase:HerbloreAction", "FlatBottlingInterval"),
        stats.component_value("MelvorBase:HerbloreAction", "PercentBottlingInterval"),
    )
    .floor()
    .max(TICK_INTERVAL_MS);

    let pct_cost = stats.component_value("MelvorBase:HerbloreAction", "PercentIngredientCost");
    let (item_costs, currency_costs) =
        SimRuntime::compute_modified_costs(&recipe.ingredients, pct_cost);

    let mut products: Vec<ArtisanProductSpec> = recipe
        .products
        .iter()
        .map(|p| {
            let item_ctx = ctx.clone().with_item(&p.item_id);
            let [flat_prod, pct_prod] = rt.components(
                &item_ctx,
                "MelvorBase:HerbloreAction",
                ["FlatProductQuantity", "PercentProductQuantity"],
            );
            let qty = combine_group_a(p.quantity as f64, flat_prod, pct_prod)
                .max(1.0)
                .trunc() as u64;
            ArtisanProductSpec {
                item_id: p.item_id.clone(),
                chance: p.chance,
                quantity: qty,
            }
        })
        .collect();
    products.sort_by(|a, b| a.chance.total_cmp(&b.chance));

    let preservation_chance =
        stats.component_value("MelvorBase:HerbloreAction", "PreservationChance");
    let doubling_chance = stats.component_value("MelvorBase:HerbloreAction", "DoublingChance");
    let xp_per_bottle = stats.compute_xp_to_add(recipe.base_experience).final_value;

    HerbloreCache {
        stats,
        preparing_ticks: ms_to_ticks(prep_ms),
        heating_ticks: ms_to_ticks(heat_ms),
        stirring_ticks: ms_to_ticks(stir_ms),
        bottling_ticks: ms_to_ticks(bottle_ms),
        item_costs,
        currency_costs,
        products,
        preservation_chance,
        doubling_chance,
        xp_per_bottle,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_herblore(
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
    let Some(recipe) = catalog.herblore_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_herblore_recipe_requirements(recipe);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);

    let mut cache = match shared {
        Some(s) => s.get_or_init(|| build_herblore_cache(&rt, recipe)),
        None => std::sync::Arc::new(build_herblore_cache(&rt, recipe)),
    };
    rt.clear_stats_dirty();
    rt.check_output_bound(cache.products.len());
    let fast_costs = CostBuffer::can_buffer(&rt);
    let mut stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
    let mut fast_products = rt.capacity.is_none()
        && !rt.has_triggers()
        && !rt.needs_live_totals()
        && stop_mask.is_some();
    let mut cost_buf = CostBuffer::default();
    let mut buffered_products = vec![
        0u64;
        if fast_products {
            cache.products.len()
        } else {
            0
        }
    ];

    let mut phase = HerblorePhase::Preparing;
    let mut bottles_remaining = HERBLORE_MAX_BOTTLED_COUNT;

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
            if !buffered_products.is_empty() {
                flush_buffered_products(
                    &mut buffered_products,
                    &cache.products,
                    &mut rt.items_produced,
                );
            }
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            cache = std::sync::Arc::new(build_herblore_cache(&rt, recipe));
            rt.clear_stats_dirty();
            stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
            fast_products = rt.capacity.is_none()
                && !rt.has_triggers()
                && !rt.needs_live_totals()
                && stop_mask.is_some();
            buffered_products.resize(
                if fast_products {
                    cache.products.len()
                } else {
                    0
                },
                0,
            );
        }

        if !cost_buf.can_start(&rt, fast_costs, &cache.item_costs, &cache.currency_costs) {
            rt.stop_reason = Some(StopReason::IngredientsDepleted);
            break;
        }

        let step_ticks = match phase {
            HerblorePhase::Preparing => cache.preparing_ticks,
            HerblorePhase::Heating => cache.heating_ticks,
            HerblorePhase::Stirring => cache.stirring_ticks,
            HerblorePhase::Bottling => cache.bottling_ticks,
        };

        if !rt.advance_ticks_for_action(step_ticks) {
            break;
        }
        // Flush buffered costs/products before replacing cache in case a rare bonus event
        // modified ingredient costs or products before expiring mid-action.
        if rt.is_stats_dirty() {
            cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
            if !buffered_products.is_empty() {
                flush_buffered_products(
                    &mut buffered_products,
                    &cache.products,
                    &mut rt.items_produced,
                );
            }
            cache = std::sync::Arc::new(build_herblore_cache(&rt, recipe));
            rt.clear_stats_dirty();
            stop_mask = compute_stop_mask(&cache.products, rt.stop_target_item.as_deref());
            fast_products = rt.capacity.is_none()
                && !rt.has_triggers()
                && !rt.needs_live_totals()
                && stop_mask.is_some();
            buffered_products.resize(
                if fast_products {
                    cache.products.len()
                } else {
                    0
                },
                0,
            );
        }
        rt.sub_actions_performed += 1;

        match phase {
            HerblorePhase::Preparing => {
                if fast_costs {
                    cost_buf.record_peak();
                } else {
                    rt.record_cost_peaks(&cache.item_costs, &cache.currency_costs);
                }
                access.snapshot_before(&rt);
                if rt.has_triggers() {
                    rt.emit_trigger(
                        &TriggerEvent {
                            kind: "MelvorBase:GlobalActionPerformed",
                            global_action_sub: Some(true),
                            recipe_id: Some(&recipe.id),
                            category_id: recipe.category.as_deref(),
                            subcategory_id: recipe.subcategory.as_deref(),
                            ..Default::default()
                        },
                        rng,
                    );
                }
                access.record_after(&mut rt);
                phase = HerblorePhase::Heating;
            }
            HerblorePhase::Heating => {
                if fast_costs {
                    cost_buf.record_peak();
                } else {
                    rt.record_cost_peaks(&cache.item_costs, &cache.currency_costs);
                }
                access.snapshot_before(&rt);
                if rt.has_triggers() {
                    rt.emit_trigger(
                        &TriggerEvent {
                            kind: "MelvorBase:GlobalActionPerformed",
                            global_action_sub: Some(true),
                            recipe_id: Some(&recipe.id),
                            category_id: recipe.category.as_deref(),
                            subcategory_id: recipe.subcategory.as_deref(),
                            ..Default::default()
                        },
                        rng,
                    );
                }
                access.record_after(&mut rt);
                phase = HerblorePhase::Stirring;
            }
            HerblorePhase::Stirring => {
                if fast_costs {
                    cost_buf.record_peak();
                } else {
                    rt.record_cost_peaks(&cache.item_costs, &cache.currency_costs);
                }
                access.snapshot_before(&rt);
                if rt.has_triggers() {
                    rt.emit_trigger(
                        &TriggerEvent {
                            kind: "MelvorBase:GlobalActionPerformed",
                            global_action_sub: Some(true),
                            recipe_id: Some(&recipe.id),
                            category_id: recipe.category.as_deref(),
                            subcategory_id: recipe.subcategory.as_deref(),
                            ..Default::default()
                        },
                        rng,
                    );
                }
                access.record_after(&mut rt);
                phase = HerblorePhase::Bottling;
                bottles_remaining = HERBLORE_MAX_BOTTLED_COUNT;
            }
            HerblorePhase::Bottling => {
                rt.actions_completed += 1;
                rt.successful_actions += 1;
                if roll_chance(rng, cache.preservation_chance) {
                    rt.preservation_procs += 1;
                    if fast_costs {
                        cost_buf.record_preserved();
                    } else {
                        rt.record_preserved_costs(&cache.item_costs, &cache.currency_costs);
                    }
                } else if fast_costs {
                    cost_buf.record_paid();
                } else {
                    rt.pay_costs(&cache.item_costs, &cache.currency_costs);
                }

                // Cumulative roll breaking on first match (`HerbloreActionComponent.AddPrimaryProductReward`)
                let r = next_double(rng);
                let mut acc = 0.0;
                if fast_products {
                    let mask = stop_mask.unwrap_or(0);
                    for (idx, prod) in cache.products.iter().enumerate() {
                        acc += prod.chance;
                        if r <= acc {
                            let mut qty = prod.quantity;
                            if roll_chance(rng, cache.doubling_chance) {
                                qty *= 2;
                                rt.doubling_procs += 1;
                            }
                            if qty > 0 {
                                buffered_products[idx] += qty;
                                if (mask & (1u64 << idx)) != 0 {
                                    rt.stop_target_produced += qty;
                                }
                            }
                            break;
                        }
                    }
                } else {
                    for prod in &cache.products {
                        acc += prod.chance;
                        if r <= acc {
                            let mut qty = prod.quantity;
                            if roll_chance(rng, cache.doubling_chance) {
                                qty *= 2;
                                rt.doubling_procs += 1;
                            }
                            rt.record_primary_item(&prod.item_id, qty, rng);
                            break;
                        }
                    }
                }
                rt.add_active_skill_xp(cache.xp_per_bottle, rng);
                access.snapshot_before(&rt);
                if rt.has_triggers() {
                    rt.emit_trigger(
                        &TriggerEvent {
                            kind: "MelvorBase:GlobalActionPerformed",
                            global_action_sub: Some(false),
                            recipe_id: Some(&recipe.id),
                            category_id: recipe.category.as_deref(),
                            subcategory_id: recipe.subcategory.as_deref(),
                            ..Default::default()
                        },
                        rng,
                    );
                }
                access.record_after(&mut rt);

                bottles_remaining = bottles_remaining.saturating_sub(1);
                if bottles_remaining == 0 {
                    bottles_remaining = HERBLORE_MAX_BOTTLED_COUNT;
                    phase = HerblorePhase::Preparing;
                }
            }
        }
        rt.flush_deferred_rare_tick();
    }

    cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
    if !buffered_products.is_empty() {
        flush_buffered_products(
            &mut buffered_products,
            &cache.products,
            &mut rt.items_produced,
        );
    }

    if rt.is_stats_dirty() {
        cache = std::sync::Arc::new(build_herblore_cache(&rt, recipe));
    }
    let final_stats = match std::sync::Arc::try_unwrap(cache) {
        Ok(c) => c.stats,
        Err(c) => c.stats.clone(),
    };
    rt.finish(final_stats)
}

// ==================== Firemaking (docs/formula-spec.md §5.7, ZERO Bonfires) ====================

struct FiremakingEventSpec {
    chance: f64,
    reward_item_id: String,
    reward_quantity: i64,
}

struct FiremakingCache {
    stats: AggregatedStats,
    interval_ticks: u64,
    wait_time_ms: f64,
    item_costs: Vec<(String, u64)>,
    currency_costs: Vec<(String, u64)>,
    product_chances: Vec<ArtisanProductSpec>,
    currency_reward: Option<(String, u64)>,
    preservation_chance: f64,
    doubling_chance: f64,
    xp_per_burn: f64,
    events: Vec<FiremakingEventSpec>,
}

fn build_firemaking_cache(
    rt: &SimRuntime<'_>,
    recipe: &mi2_data::FiremakingRecipe,
) -> FiremakingCache {
    // Note: Firemaking Bonfires are permanently disabled in Tier-1 (`docs/formula-spec.md` §8)
    // and are never queried or applied here or in `aggregate_stats`.
    let mut ctx = rt.base_modifier_context().with_recipe(&recipe.id);
    if let Some(cat) = &recipe.category {
        ctx = ctx.with_category(cat);
    }
    ctx.subcategory_id = recipe.subcategory.clone();

    let stats = rt.aggregate(&ctx);

    // Group A: Flat BEFORE Percent (`FiremakingActionStats.Interval`)
    let flat_int = stats.component_value("MelvorBase:FiremakingAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:FiremakingAction", "PercentInterval");
    let interval_ms = combine_group_a(recipe.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);
    let interval_ticks = ms_to_ticks(interval_ms);

    let pct_cost = stats.component_value("MelvorBase:FiremakingAction", "PercentIngredientCost");
    let (item_costs, currency_costs) =
        SimRuntime::compute_modified_costs(&recipe.ingredients, pct_cost);

    // Group C per-item product chances (`Ash`, `Charcoal`, etc.)
    let mut product_chances = Vec::with_capacity(recipe.products.len());
    for prod in &recipe.products {
        let item_ctx = ctx.clone().with_item(&prod.item_id);
        let [flat_c, inc_c, flat_q] = rt.components(
            &item_ctx,
            "MelvorBase:FiremakingAction",
            [
                "FlatProductChance",
                "IncreasedProductChance",
                "FlatProductQuantity",
            ],
        );
        let chance = combine_group_c(prod.chance, flat_c, inc_c);
        let qty = (prod.quantity + flat_q.trunc() as i64).max(1) as u64;
        product_chances.push(ArtisanProductSpec {
            item_id: prod.item_id.clone(),
            chance,
            quantity: qty,
        });
    }

    // Group B currency reward (`base * (1 + pct) + flat`)
    let currency_reward = recipe.currency_reward.as_ref().map(|cr| {
        let mut curr_ctx = ctx.clone();
        curr_ctx.currency_id = Some(cr.currency_id.clone());
        let [flat_c, pct_c] = rt.components(
            &curr_ctx,
            "MelvorBase:FiremakingAction",
            ["FlatCurrencyReward", "PercentCurrencyReward"],
        );
        let amt = combine_group_b(cr.quantity as f64, flat_c, pct_c)
            .trunc()
            .max(1.0) as u64;
        (cr.currency_id.clone(), amt)
    });

    let preservation_chance =
        stats.component_value("MelvorBase:FiremakingAction", "PreservationChance");
    let doubling_chance = stats.component_value("MelvorBase:FiremakingAction", "DoublingChance");
    let xp_per_burn = stats.compute_xp_to_add(recipe.base_experience).final_value;

    let events = rt
        .catalog
        .firemaking_events
        .values()
        .filter_map(|ev| {
            let reward = ev.reward.as_ref()?;
            if ev.category.is_some() && ev.category != recipe.category {
                return None;
            }
            let req_ok = rt.cfg.ignore_unlock_requirements
                || ev.requirements.is_empty()
                || evaluate_requirements(&ev.requirements, &rt.working_profile, rt.catalog)
                    .is_unlocked();
            req_ok.then(|| FiremakingEventSpec {
                chance: ev.chance,
                reward_item_id: reward.item_id.clone(),
                reward_quantity: reward.quantity,
            })
        })
        .collect();

    FiremakingCache {
        stats,
        interval_ticks,
        wait_time_ms: ticks_to_ms(interval_ticks),
        item_costs,
        currency_costs,
        product_chances,
        currency_reward,
        preservation_chance,
        doubling_chance,
        xp_per_burn,
        events,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_firemaking(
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
    let Some(recipe) = catalog.firemaking_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_firemaking_recipe_requirements(recipe);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);

    let mut cache = match shared {
        Some(s) => s.get_or_init(|| build_firemaking_cache(&rt, recipe)),
        None => std::sync::Arc::new(build_firemaking_cache(&rt, recipe)),
    };
    rt.clear_stats_dirty();
    rt.check_output_bound(cache.product_chances.len() + catalog.firemaking_events.len());
    let fast_costs = CostBuffer::can_buffer(&rt);
    let mut stop_mask = compute_stop_mask(&cache.product_chances, rt.stop_target_item.as_deref());
    let mut fast_products = rt.capacity.is_none()
        && !rt.has_triggers()
        && !rt.needs_live_totals()
        && stop_mask.is_some();
    let mut cost_buf = CostBuffer::default();
    let mut buffered_products = vec![
        0u64;
        if fast_products {
            cache.product_chances.len()
        } else {
            0
        }
    ];

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
            if !buffered_products.is_empty() {
                flush_buffered_products(
                    &mut buffered_products,
                    &cache.product_chances,
                    &mut rt.byproducts_produced,
                );
            }
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            cache = std::sync::Arc::new(build_firemaking_cache(&rt, recipe));
            rt.clear_stats_dirty();
            stop_mask = compute_stop_mask(&cache.product_chances, rt.stop_target_item.as_deref());
            fast_products = rt.capacity.is_none()
                && !rt.has_triggers()
                && !rt.needs_live_totals()
                && stop_mask.is_some();
            buffered_products.resize(
                if fast_products {
                    cache.product_chances.len()
                } else {
                    0
                },
                0,
            );
        }

        if !cost_buf.can_start(&rt, fast_costs, &cache.item_costs, &cache.currency_costs) {
            rt.stop_reason = Some(StopReason::IngredientsDepleted);
            break;
        }

        let burn_wait_ms = cache.wait_time_ms;
        if !rt.advance_ticks_for_action(cache.interval_ticks) {
            break;
        }
        // Flush buffered costs/products before replacing cache in case a rare bonus event
        // modified ingredient costs or products before expiring mid-action.
        if rt.is_stats_dirty() {
            cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
            if !buffered_products.is_empty() {
                flush_buffered_products(
                    &mut buffered_products,
                    &cache.product_chances,
                    &mut rt.byproducts_produced,
                );
            }
            cache = std::sync::Arc::new(build_firemaking_cache(&rt, recipe));
            rt.clear_stats_dirty();
            stop_mask = compute_stop_mask(&cache.product_chances, rt.stop_target_item.as_deref());
            fast_products = rt.capacity.is_none()
                && !rt.has_triggers()
                && !rt.needs_live_totals()
                && stop_mask.is_some();
            buffered_products.resize(
                if fast_products {
                    cache.product_chances.len()
                } else {
                    0
                },
                0,
            );
        }
        rt.sub_actions_performed += 1;
        rt.actions_completed += 1;
        rt.successful_actions += 1;

        if roll_chance(rng, cache.preservation_chance) {
            rt.preservation_procs += 1;
            if fast_costs {
                cost_buf.record_preserved();
            } else {
                rt.record_preserved_costs(&cache.item_costs, &cache.currency_costs);
            }
        } else if fast_costs {
            cost_buf.record_paid();
        } else {
            rt.pay_costs(&cache.item_costs, &cache.currency_costs);
        }

        // Ash / Charcoal byproducts
        if fast_products {
            let mask = stop_mask.unwrap_or(0);
            for (idx, prod) in cache.product_chances.iter().enumerate() {
                if roll_chance(rng, prod.chance) {
                    let mut qty = prod.quantity;
                    if roll_chance(rng, cache.doubling_chance) {
                        qty *= 2;
                        rt.doubling_procs += 1;
                    }
                    if qty > 0 {
                        buffered_products[idx] += qty;
                        if (mask & (1u64 << idx)) != 0 {
                            rt.stop_target_produced += qty;
                        }
                    }
                }
            }
        } else {
            for prod in &cache.product_chances {
                if roll_chance(rng, prod.chance) {
                    let mut qty = prod.quantity;
                    if roll_chance(rng, cache.doubling_chance) {
                        qty *= 2;
                        rt.doubling_procs += 1;
                    }
                    rt.record_byproduct(&prod.item_id, qty, rng);
                }
            }
        }

        // Direct currency reward (also doubled on DoublingChance per `FiremakingActionComponent`)
        if let Some((curr_id, base_amt)) = &cache.currency_reward {
            let mut amt = *base_amt;
            if roll_chance(rng, cache.doubling_chance) {
                amt *= 2;
                rt.doubling_procs += 1;
            }
            rt.record_currency_gained(curr_id, amt, rng);
        }

        rt.add_active_skill_xp(cache.xp_per_burn, rng);

        // Firemaking events (`docs/formula-spec.md` §5.7)
        if rt.is_stats_dirty() {
            for ev in rt.catalog.firemaking_events.values() {
                let Some(reward) = ev.reward.as_ref() else {
                    continue;
                };
                if ev.category.is_some() && ev.category != recipe.category {
                    continue;
                }
                let req_ok = rt.cfg.ignore_unlock_requirements
                    || ev.requirements.is_empty()
                    || evaluate_requirements(&ev.requirements, &rt.working_profile, rt.catalog)
                        .is_unlocked();
                if req_ok && roll_chance(rng, ev.chance) {
                    let qty = ((reward.quantity as f64) * (burn_wait_ms / 1000.0))
                        .trunc()
                        .max(1.0) as u64;
                    rt.record_byproduct(&reward.item_id, qty, rng);
                }
            }
        } else {
            for ev in &cache.events {
                if roll_chance(rng, ev.chance) {
                    let qty = ((ev.reward_quantity as f64) * (burn_wait_ms / 1000.0))
                        .trunc()
                        .max(1.0) as u64;
                    rt.record_byproduct(&ev.reward_item_id, qty, rng);
                }
            }
        }

        access.snapshot_before(&rt);
        if rt.has_triggers() {
            rt.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:FiremakingBurnRecipe",
                    global_action_sub: Some(false),
                    recipe_id: Some(&recipe.id),
                    category_id: recipe.category.as_deref(),
                    subcategory_id: recipe.subcategory.as_deref(),
                    was_successful: Some(true),
                    ..Default::default()
                },
                rng,
            );
        }
        access.record_after(&mut rt);
        rt.flush_deferred_rare_tick();
    }

    cost_buf.flush(&mut rt, &cache.item_costs, &cache.currency_costs);
    if !buffered_products.is_empty() {
        flush_buffered_products(
            &mut buffered_products,
            &cache.product_chances,
            &mut rt.byproducts_produced,
        );
    }

    if rt.is_stats_dirty() {
        cache = std::sync::Arc::new(build_firemaking_cache(&rt, recipe));
    }
    let final_stats = match std::sync::Arc::try_unwrap(cache) {
        Ok(c) => c.stats,
        Err(c) => c.stats.clone(),
    };
    rt.finish(final_stats)
}
