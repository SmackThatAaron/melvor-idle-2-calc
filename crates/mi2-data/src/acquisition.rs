use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::profile::PlayerProfile;
use crate::requirements::{
    Requirement, RequirementKind, RequirementLookup, RequirementStatus, UnmetRequirement,
    append_condition_group, evaluate_requirements_with_lookup, partition_condition_group,
    requirements_met_with_lookup,
};
use crate::{ArtisanRecipe, AstralOfferingsReward, GameCatalog};

fn reward_mode_category_allowed(
    category: Option<&str>,
    allowed: &[String],
    disallowed: &[String],
) -> bool {
    if !allowed.is_empty() && !category.is_some_and(|c| allowed.iter().any(|a| a == c)) {
        return false;
    }
    if !disallowed.is_empty() && category.is_some_and(|c| disallowed.iter().any(|d| d == c)) {
        return false;
    }
    true
}

fn artisan_recipe_skill_level(recipe: &ArtisanRecipe) -> u32 {
    recipe
        .requirements
        .iter()
        .find_map(|req| match &req.kind {
            RequirementKind::Level { skill_id, level } if skill_id == &recipe.skill_id => {
                Some(*level)
            }
            _ => None,
        })
        .unwrap_or(1)
}

fn artisan_recipe_extra_requirements(catalog: &GameCatalog, r: &ArtisanRecipe) -> Vec<Requirement> {
    let mut reqs = Vec::new();
    append_condition_group(&mut reqs, &r.requirements);
    append_condition_group(&mut reqs, &r.display_requirements);
    if let Some(cat_id) = &r.category
        && let Some(cat) = catalog.recipe_categories.get(cat_id)
    {
        append_condition_group(&mut reqs, &cat.requirements);
        append_condition_group(&mut reqs, &cat.display_requirements);
    }
    if let Some(sub_id) = &r.subcategory
        && let Some(sub) = catalog.recipe_subcategories.get(sub_id)
    {
        append_condition_group(&mut reqs, &sub.requirements);
        append_condition_group(&mut reqs, &sub.display_requirements);
    }
    reqs
}

fn is_trivial_level1_reqs(reqs: &[Requirement]) -> bool {
    reqs.iter()
        .all(|r| !r.is_or && matches!(&r.kind, RequirementKind::Level { level, .. } if *level <= 1))
}

fn simplify_reward_mode_recipe_groups(
    skill_id: &str,
    groups: Vec<(String, Vec<Requirement>)>,
) -> (Vec<Requirement>, Vec<(String, Vec<Requirement>)>) {
    if groups.iter().any(|(_, reqs)| is_trivial_level1_reqs(reqs)) {
        return (Vec::new(), Vec::new());
    }

    let mut deduped: Vec<(String, Vec<Requirement>)> = Vec::new();
    for (label, reqs) in groups {
        if !deduped.iter().any(|(_, existing)| existing == &reqs) {
            deduped.push((label, reqs));
        }
    }

    let min_pure_level = deduped
        .iter()
        .filter_map(|(_, reqs)| match reqs.as_slice() {
            [
                Requirement {
                    is_or: false,
                    kind: RequirementKind::Level { skill_id: s, level },
                },
            ] if s == skill_id => Some(*level),
            _ => None,
        })
        .min();

    let mut pruned = Vec::with_capacity(deduped.len());
    for (label, reqs) in deduped {
        if let Some(min_lvl) = min_pure_level {
            let is_min_pure = matches!(
                reqs.as_slice(),
                [Requirement {
                    is_or: false,
                    kind: RequirementKind::Level { skill_id: s, level },
                }] if s == skill_id && *level == min_lvl
            );
            if !is_min_pure {
                let (and_entries, _) = partition_condition_group(&reqs);
                let dominated = and_entries.iter().any(|r| {
                    matches!(
                        &r.kind,
                        RequirementKind::Level { skill_id: s, level }
                            if s == skill_id && *level >= min_lvl
                    )
                });
                if dominated {
                    continue;
                }
            }
        }
        pruned.push((label, reqs));
    }

    if pruned.len() == 1 {
        let (_, only_reqs) = pruned.remove(0);
        (only_reqs, Vec::new())
    } else {
        (Vec::new(), pruned)
    }
}

fn sanitize_chance(c: f64) -> f64 {
    if c.is_finite() {
        c.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn sanitize_weight(w: f64) -> f64 {
    if w.is_finite() && w > 0.0 { w } else { 0.0 }
}

fn avg_item_qty(min_qty: i64, max_qty: i64) -> f64 {
    0.5 * (min_qty.max(0) as f64 + max_qty.max(0) as f64)
}

/// Expected quantity rolled by `AstrologyActionComponent.GrantRandomItems`:
/// `qty = (base_quantity + Uniform(0..=trunc(astro_lvl * level_scaling_quantity).max(0))).max(1)`.
fn expected_astrology_event_qty(
    base_quantity: i64,
    level_scaling_quantity: f64,
    astrology_level: u32,
) -> f64 {
    let astro_lvl = f64::from(astrology_level.max(1));
    let max_bonus = if level_scaling_quantity.is_finite() {
        (astro_lvl * level_scaling_quantity).trunc().max(0.0)
    } else {
        0.0
    };
    let max_bonus_i64 = max_bonus.min(i64::MAX as f64) as i64;
    let min_q = base_quantity;
    let hi = base_quantity.saturating_add(max_bonus_i64).max(min_q);
    let count = (hi as i128 - min_q as i128 + 1) as f64;
    let first = min_q.max(2);
    let n = (hi as i128 - first as i128 + 1).max(0) as f64;
    1.0 + n * (first as f64 + hi as f64 - 2.0) / (2.0 * count)
}

fn merge_expected_qty(existing: Option<f64>, incoming: Option<f64>) -> Option<f64> {
    match (existing, incoming) {
        (Some(a), Some(b)) => Some(a + b),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

/// Exact base expected hits per rock break under Mining prospecting pity-progress:
/// `E[H] = sum_{k=0}^{ceil(0.9999 / p) - 1} (1 - p)^k`.
fn expected_mining_hits_per_break(base_product_chance: f64) -> f64 {
    if !base_product_chance.is_finite() || base_product_chance <= 0.0 {
        return 1.0;
    }
    let p = base_product_chance.min(1.0);
    if p >= 1.0 {
        return 1.0;
    }
    let n = (0.9999 / p).ceil().max(1.0) as u64;
    let q = 1.0 - p;
    if n > 10_000 {
        let pow = q.powf(n as f64);
        return (1.0 - pow) / p;
    }
    let mut sum = 0.0;
    let mut term = 1.0;
    for _ in 0..n {
        sum += term;
        term *= q;
    }
    sum
}

/// Discriminant identifying how an item or currency can be obtained.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceKind {
    Gathering {
        skill_id: String,
        recipe_id: String,
    },
    Recipe {
        skill_id: String,
        recipe_id: String,
    },
    Passive {
        skill_id: String,
        recipe_id: String,
    },
    CombatDrop {
        enemy_id: String,
        area_ids: Vec<String>,
    },
    DungeonReward {
        dungeon_id: String,
    },
    CombatAreaReward {
        area_id: String,
    },
    Openable {
        container_item_id: String,
    },
    ShopPurchase {
        purchase_id: String,
    },
    AgilityReward {
        course_id: String,
        path_id: Option<String>,
    },
    QuestReward {
        quest_id: String,
    },
    MasteryGuildReward {
        skill_id: String,
        bonus_id: String,
    },
    SlayerMaster {
        master_id: String,
    },
    BuryItem {
        item_id: String,
    },
    /// A finite GP plan may sell a separate, newly harvested batch.
    SellItem {
        item_id: String,
        harvest_source_id: String,
    },
    RewardMode {
        skill_id: String,
        reward_mode_id: String,
    },
    UseBankStock,
}

/// A live acquisition option returned by [`AcquisitionIndex`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateSource {
    /// Stable canonical identifier usable as a value in `PlayerProfile.preferred_sources`.
    pub source_id: String,
    pub kind: SourceKind,
    pub label: String,
    pub skill_id: Option<String>,
    pub expected_quantity_per_action: Option<f64>,
    pub status: RequirementStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IndexedSource {
    source_id: String,
    kind: SourceKind,
    label: String,
    skill_id: Option<String>,
    expected_quantity_per_action: Option<f64>,
    /// Static AND/OR requirements that must be satisfied directly.
    requirements: Vec<Requirement>,
    /// Alternative unlock requirement lists (at least ONE must be unlocked — e.g. any live
    /// CombatArea or Dungeon hosting an enemy). Empty means no additional gate.
    any_of_requirement_groups: Vec<(String, Vec<Requirement>)>,
    /// Finite `ShopPurchase.default_buy_limit` when `> 0`; `None` for unlimited/non-shop sources.
    #[serde(default)]
    buy_limit: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AstrologyYieldScaling {
    base_quantity: i64,
    level_scaling_quantity: f64,
    effective_chance: f64,
}

/// Pre-computed acquisition DAG index built strictly from a Tier-1-filtered [`GameCatalog`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AcquisitionIndex {
    live_items: BTreeSet<String>,
    live_currencies: BTreeSet<String>,
    item_sources: BTreeMap<String, Vec<IndexedSource>>,
    currency_sources: BTreeMap<String, Vec<IndexedSource>>,
    /// Profile-dependent yield scaling parameters for `AstrologyItemEvent` sources, keyed by `source_id`.
    #[serde(default)]
    astrology_yields: BTreeMap<String, AstrologyYieldScaling>,
    lookup: RequirementLookup,
    /// Shared by the encounter sampler and desktop prewarm keys.
    #[serde(default)]
    pub statistic_inputs: Option<crate::statistic_inputs::StatisticInputs>,
}

impl AcquisitionIndex {
    /// Builds the complete acquisition index strictly from the post-Tier-1 live registries in `catalog`.
    pub fn build(catalog: &GameCatalog) -> Self {
        let lookup = RequirementLookup::from_catalog(catalog);
        let live_items: BTreeSet<String> = catalog.items.keys().cloned().collect();
        let live_currencies: BTreeSet<String> = catalog.currencies.keys().cloned().collect();

        let mut item_sources: BTreeMap<String, Vec<IndexedSource>> = BTreeMap::new();
        let mut currency_sources: BTreeMap<String, Vec<IndexedSource>> = BTreeMap::new();
        let mut astrology_yields: BTreeMap<String, AstrologyYieldScaling> = BTreeMap::new();

        let mut push_item = |item_id: &str, src: IndexedSource| {
            if !live_items.contains(item_id) {
                return;
            }
            let entry = item_sources.entry(item_id.to_string()).or_default();
            if let Some(existing) = entry.iter_mut().find(|s| s.source_id == src.source_id) {
                existing.expected_quantity_per_action = merge_expected_qty(
                    existing.expected_quantity_per_action,
                    src.expected_quantity_per_action,
                );
            } else {
                entry.push(src);
            }
        };

        let mut push_currency = |currency_id: &str, src: IndexedSource| {
            if !live_currencies.contains(currency_id) {
                return;
            }
            let entry = currency_sources.entry(currency_id.to_string()).or_default();
            if let Some(existing) = entry.iter_mut().find(|s| s.source_id == src.source_id) {
                existing.expected_quantity_per_action = merge_expected_qty(
                    existing.expected_quantity_per_action,
                    src.expected_quantity_per_action,
                );
            } else {
                entry.push(src);
            }
        };

        // 1. Woodcutting
        for (id, r) in &catalog.woodcutting_recipes {
            let reqs = catalog.effective_woodcutting_recipe_requirements(r);
            let make_src = |qty: f64| IndexedSource {
                source_id: format!("gather:MelvorBase:Woodcutting:{id}"),
                kind: SourceKind::Gathering {
                    skill_id: "MelvorBase:Woodcutting".to_string(),
                    recipe_id: id.clone(),
                },
                label: format!("Woodcutting: {}", r.display_name),
                skill_id: Some("MelvorBase:Woodcutting".to_string()),
                expected_quantity_per_action: Some(qty),
                requirements: reqs.clone(),
                any_of_requirement_groups: Vec::new(),
                buy_limit: None,
            };
            push_item(&r.product.item_id, make_src(r.product.quantity as f64));
            let base_hits = r.base_max_health.max(1) as f64;
            for extra in &r.random_products_per_hit {
                push_item(
                    &extra.item_id,
                    make_src(extra.quantity as f64 * sanitize_chance(extra.chance) * base_hits),
                );
            }
            for extra in &r.random_products_per_cut {
                push_item(
                    &extra.item_id,
                    make_src(extra.quantity as f64 * sanitize_chance(extra.chance)),
                );
            }
        }

        // 2. Mining
        for (id, r) in &catalog.mining_recipes {
            let reqs = catalog.effective_mining_recipe_requirements(r);
            let make_src = |qty: Option<f64>| IndexedSource {
                source_id: format!("gather:MelvorBase:Mining:{id}"),
                kind: SourceKind::Gathering {
                    skill_id: "MelvorBase:Mining".to_string(),
                    recipe_id: id.clone(),
                },
                label: format!("Mining: {}", r.display_name),
                skill_id: Some("MelvorBase:Mining".to_string()),
                expected_quantity_per_action: qty,
                requirements: reqs.clone(),
                any_of_requirement_groups: Vec::new(),
                buy_limit: None,
            };
            push_item(
                &r.product.item_id,
                make_src(Some(r.product.quantity as f64)),
            );
            let expected_hits = expected_mining_hits_per_break(r.base_product_chance);
            for extra in &r.random_products_per_hit {
                push_item(
                    &extra.item_id,
                    make_src(Some(
                        extra.quantity as f64 * sanitize_chance(extra.chance) * expected_hits,
                    )),
                );
            }
            if let Some(bar) = &r.bar_item {
                push_item(bar, make_src(None));
            }
            if let Some(stone) = &r.stone_item {
                push_item(stone, make_src(None));
            }
            if let Some(ess) = &r.essence_item {
                push_item(ess, make_src(None));
            }
            for item_id in catalog
                .mining_stone_items
                .iter()
                .chain(&catalog.mining_essence_items)
            {
                push_item(item_id, make_src(None));
            }
        }
        // 3. Fishing
        for (id, r) in &catalog.fishing_recipes {
            let reqs = catalog.effective_fishing_recipe_requirements(r);
            let fish_chance = sanitize_chance(r.fish_chance);
            let total_weight: f64 = r
                .random_products
                .iter()
                .map(|p| sanitize_weight(p.weight))
                .sum();
            let make_src = |qty: Option<f64>| IndexedSource {
                source_id: format!("gather:MelvorBase:Fishing:{id}"),
                kind: SourceKind::Gathering {
                    skill_id: "MelvorBase:Fishing".to_string(),
                    recipe_id: id.clone(),
                },
                label: format!("Fishing: {}", r.display_name),
                skill_id: Some("MelvorBase:Fishing".to_string()),
                expected_quantity_per_action: qty,
                requirements: reqs.clone(),
                any_of_requirement_groups: Vec::new(),
                buy_limit: None,
            };
            for prod in &r.random_products {
                let p_drop = if total_weight > 0.0 {
                    fish_chance * (sanitize_weight(prod.weight) / total_weight)
                } else {
                    0.0
                };
                if p_drop <= 0.0 {
                    continue;
                }
                let avg_qty = avg_item_qty(prod.min_quantity, prod.max_quantity);
                push_item(&prod.item_id, make_src(Some(p_drop * avg_qty)));
            }
            for sp in &r.special_products {
                push_item(
                    &sp.item_id,
                    make_src(Some(sp.quantity as f64 * sanitize_chance(sp.chance))),
                );
            }
            // Guaranteed fish spots still name a junk item in the catalog.
            // The game's fish and reroll bonuses can only shrink this chance.
            if let Some(junk) = &r.junk_item
                && fish_chance < 1.0
            {
                push_item(junk, make_src(Some(1.0 - fish_chance)));
            }
        }

        // 4. Artisan (Smithing, Fletching, Crafting, Runecrafting, Beastcrafting)
        for (id, r) in &catalog.artisan_recipes {
            let reqs = catalog.effective_artisan_recipe_requirements(r);
            let skill_label = lookup
                .display_names
                .get(&r.skill_id)
                .map(String::as_str)
                .unwrap_or(&r.skill_id);
            for prod in r.possible_products() {
                push_item(
                    &prod.item_id,
                    IndexedSource {
                        source_id: format!("recipe:{}:{id}", r.skill_id),
                        kind: SourceKind::Recipe {
                            skill_id: r.skill_id.clone(),
                            recipe_id: id.clone(),
                        },
                        label: format!("{skill_label}: {}", r.display_name),
                        skill_id: Some(r.skill_id.clone()),
                        expected_quantity_per_action: Some(
                            prod.quantity as f64 * sanitize_chance(prod.chance),
                        ),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
        }

        // 5. Cooking
        for (id, r) in &catalog.cooking_recipes {
            let reqs = catalog.effective_cooking_recipe_requirements(r);
            for prod in &r.products {
                push_item(
                    &prod.item_id,
                    IndexedSource {
                        source_id: format!("recipe:MelvorBase:Cooking:{id}"),
                        kind: SourceKind::Recipe {
                            skill_id: "MelvorBase:Cooking".to_string(),
                            recipe_id: id.clone(),
                        },
                        label: format!("Cooking: {}", r.display_name),
                        skill_id: Some("MelvorBase:Cooking".to_string()),
                        expected_quantity_per_action: Some(
                            prod.quantity as f64 * sanitize_chance(prod.chance),
                        ),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
        }

        // 6. Herblore
        for (id, r) in &catalog.herblore_recipes {
            let reqs = catalog.effective_herblore_recipe_requirements(r);
            for prod in &r.products {
                push_item(
                    &prod.item_id,
                    IndexedSource {
                        source_id: format!("recipe:MelvorBase:Herblore:{id}"),
                        kind: SourceKind::Recipe {
                            skill_id: "MelvorBase:Herblore".to_string(),
                            recipe_id: id.clone(),
                        },
                        label: format!("Herblore: {}", r.display_name),
                        skill_id: Some("MelvorBase:Herblore".to_string()),
                        expected_quantity_per_action: Some(
                            prod.quantity as f64 * sanitize_chance(prod.chance),
                        ),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
        }

        // 7. Firemaking & Firemaking Events (attached to compatible live FiremakingRecipes)
        for (id, r) in &catalog.firemaking_recipes {
            let reqs = catalog.effective_firemaking_recipe_requirements(r);
            for prod in &r.products {
                push_item(
                    &prod.item_id,
                    IndexedSource {
                        source_id: format!("recipe:MelvorBase:Firemaking:{id}"),
                        kind: SourceKind::Recipe {
                            skill_id: "MelvorBase:Firemaking".to_string(),
                            recipe_id: id.clone(),
                        },
                        label: format!("Firemaking: {}", r.display_name),
                        skill_id: Some("MelvorBase:Firemaking".to_string()),
                        expected_quantity_per_action: Some(
                            prod.quantity as f64 * sanitize_chance(prod.chance),
                        ),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
            if let Some(curr) = &r.currency_reward {
                push_currency(
                    &curr.currency_id,
                    IndexedSource {
                        source_id: format!("recipe:MelvorBase:Firemaking:{id}"),
                        kind: SourceKind::Recipe {
                            skill_id: "MelvorBase:Firemaking".to_string(),
                            recipe_id: id.clone(),
                        },
                        label: format!("Firemaking: {}", r.display_name),
                        skill_id: Some("MelvorBase:Firemaking".to_string()),
                        expected_quantity_per_action: Some(curr.quantity as f64),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
            for (ev_id, ev) in &catalog.firemaking_events {
                let Some(reward) = &ev.reward else {
                    continue;
                };
                if ev.category.is_some() && ev.category != r.category {
                    continue;
                }
                let scaled_qty = ((reward.quantity as f64) * (r.base_interval / 1000.0))
                    .trunc()
                    .max(1.0);
                let expected = scaled_qty * sanitize_chance(ev.chance);
                if ev.requirements.is_empty() {
                    push_item(
                        &reward.item_id,
                        IndexedSource {
                            source_id: format!("recipe:MelvorBase:Firemaking:{id}"),
                            kind: SourceKind::Recipe {
                                skill_id: "MelvorBase:Firemaking".to_string(),
                                recipe_id: id.clone(),
                            },
                            label: format!("Firemaking: {}", r.display_name),
                            skill_id: Some("MelvorBase:Firemaking".to_string()),
                            expected_quantity_per_action: Some(expected),
                            requirements: reqs.clone(),
                            any_of_requirement_groups: Vec::new(),
                            buy_limit: None,
                        },
                    );
                } else {
                    let mut ev_reqs = reqs.clone();
                    append_condition_group(&mut ev_reqs, &ev.requirements);
                    push_item(
                        &reward.item_id,
                        IndexedSource {
                            source_id: format!("recipe:MelvorBase:Firemaking:{id}:event:{ev_id}"),
                            kind: SourceKind::Recipe {
                                skill_id: "MelvorBase:Firemaking".to_string(),
                                recipe_id: id.clone(),
                            },
                            label: format!("Firemaking: {} ({})", r.display_name, ev.display_name),
                            skill_id: Some("MelvorBase:Firemaking".to_string()),
                            expected_quantity_per_action: Some(expected),
                            requirements: ev_reqs,
                            any_of_requirement_groups: Vec::new(),
                            buy_limit: None,
                        },
                    );
                }
            }
        }

        // 8. Alternative Reward Modes (SacrificialAnvil, AstralOfferings)
        let has_smithing_recipes = catalog
            .artisan_recipes
            .values()
            .any(|r| r.skill_id == "MelvorBase:Smithing");
        for (id, rm) in &catalog.sacrificial_anvil_reward_modes {
            let mut base_reqs = catalog.skill_requirements("MelvorBase:Smithing");
            append_condition_group(&mut base_reqs, &rm.unlock_requirements);
            let mut any_of = Vec::new();
            if has_smithing_recipes {
                let compat: Vec<(String, Vec<Requirement>)> = catalog
                    .artisan_recipes
                    .values()
                    .filter(|r| {
                        r.skill_id == "MelvorBase:Smithing"
                            && reward_mode_category_allowed(
                                r.category.as_deref(),
                                &rm.allowed_categories,
                                &rm.disallowed_categories,
                            )
                    })
                    .map(|r| {
                        (
                            r.display_name.clone(),
                            artisan_recipe_extra_requirements(catalog, r),
                        )
                    })
                    .collect();
                if compat.is_empty() {
                    continue;
                }
                let (folded, remaining) =
                    simplify_reward_mode_recipe_groups("MelvorBase:Smithing", compat);
                append_condition_group(&mut base_reqs, &folded);
                any_of = remaining;
            }
            let total_w: f64 = rm
                .collectables
                .iter()
                .map(|c| sanitize_weight(c.weight))
                .sum();
            let bonus_xp_w = sanitize_weight(rm.bonus_xp_weight);
            let bonus_sale_w = sanitize_weight(rm.bonus_sale_value_weight);
            let collectable_w = sanitize_weight(rm.collectable_weight);
            let total_mode_w = bonus_xp_w + bonus_sale_w + collectable_w;
            let coll_prob = if total_mode_w > 0.0 {
                collectable_w / total_mode_w
            } else {
                0.0
            };
            for c in &rm.collectables {
                let p = if total_w > 0.0 {
                    coll_prob * (sanitize_weight(c.weight) / total_w)
                } else {
                    0.0
                };
                if p <= 0.0 {
                    continue;
                }
                let avg = avg_item_qty(c.min_quantity, c.max_quantity);
                push_item(
                    &c.item_id,
                    IndexedSource {
                        source_id: format!("reward_mode:MelvorBase:Smithing:{id}"),
                        kind: SourceKind::RewardMode {
                            skill_id: "MelvorBase:Smithing".to_string(),
                            reward_mode_id: id.clone(),
                        },
                        label: format!("Reward Mode: {}", rm.display_name),
                        skill_id: Some("MelvorBase:Smithing".to_string()),
                        expected_quantity_per_action: Some(p * avg),
                        requirements: base_reqs.clone(),
                        any_of_requirement_groups: any_of.clone(),
                        buy_limit: None,
                    },
                );
            }
        }
        let has_beastcrafting_recipes = catalog
            .artisan_recipes
            .values()
            .any(|r| r.skill_id == "MelvorBase:Beastcrafting");
        for (id, rm) in &catalog.astral_offerings_reward_modes {
            let mut rows_by_item: BTreeMap<&str, Vec<&AstralOfferingsReward>> = BTreeMap::new();
            for r in &rm.rewards {
                rows_by_item.entry(r.item_id.as_str()).or_default().push(r);
            }
            for (item_id, rows) in rows_by_item {
                let mut reqs = catalog.skill_requirements("MelvorBase:Beastcrafting");
                append_condition_group(&mut reqs, &rm.unlock_requirements);
                let mut any_of = Vec::new();
                if has_beastcrafting_recipes {
                    let compat: Vec<(String, Vec<Requirement>)> = catalog
                        .artisan_recipes
                        .values()
                        .filter(|r| {
                            if r.skill_id != "MelvorBase:Beastcrafting"
                                || !reward_mode_category_allowed(
                                    r.category.as_deref(),
                                    &rm.allowed_categories,
                                    &rm.disallowed_categories,
                                )
                            {
                                return false;
                            }
                            let lvl = artisan_recipe_skill_level(r);
                            rows.iter()
                                .any(|row| (row.min_level..=row.max_level).contains(&lvl))
                        })
                        .map(|r| {
                            (
                                r.display_name.clone(),
                                artisan_recipe_extra_requirements(catalog, r),
                            )
                        })
                        .collect();
                    if compat.is_empty() {
                        continue;
                    }
                    let (folded, remaining) =
                        simplify_reward_mode_recipe_groups("MelvorBase:Beastcrafting", compat);
                    append_condition_group(&mut reqs, &folded);
                    any_of = remaining;
                } else if let Some(min_level) = rows.iter().map(|r| r.min_level).min()
                    && min_level > 1
                {
                    append_condition_group(
                        &mut reqs,
                        &[Requirement {
                            is_or: false,
                            kind: RequirementKind::Level {
                                skill_id: "MelvorBase:Beastcrafting".to_string(),
                                level: min_level,
                            },
                        }],
                    );
                }
                let expected_qty = rows
                    .iter()
                    .map(|r| r.quantity.max(0) as f64)
                    .reduce(f64::max)
                    .unwrap_or(0.0);
                push_item(
                    item_id,
                    IndexedSource {
                        source_id: format!("reward_mode:MelvorBase:Beastcrafting:{id}"),
                        kind: SourceKind::RewardMode {
                            skill_id: "MelvorBase:Beastcrafting".to_string(),
                            reward_mode_id: id.clone(),
                        },
                        label: format!("Reward Mode: {}", rm.display_name),
                        skill_id: Some("MelvorBase:Beastcrafting".to_string()),
                        expected_quantity_per_action: Some(expected_qty),
                        requirements: reqs,
                        any_of_requirement_groups: any_of,
                        buy_limit: None,
                    },
                );
            }
        }

        // 9. Hunting
        for (id, a) in &catalog.hunting_animals {
            let reqs = catalog.effective_hunting_animal_requirements(a);
            let make_src = |qty: f64| IndexedSource {
                source_id: format!("gather:MelvorBase:Hunting:{id}"),
                kind: SourceKind::Gathering {
                    skill_id: "MelvorBase:Hunting".to_string(),
                    recipe_id: id.clone(),
                },
                label: format!("Hunting: {}", a.display_name),
                skill_id: Some("MelvorBase:Hunting".to_string()),
                expected_quantity_per_action: Some(qty),
                requirements: reqs.clone(),
                any_of_requirement_groups: Vec::new(),
                buy_limit: None,
            };
            for p in a.products.iter().chain(a.surveying_products.iter()) {
                push_item(
                    &p.item_id,
                    make_src(p.quantity as f64 * sanitize_chance(p.chance)),
                );
            }
            let total_sp_w: f64 = a
                .rare_species
                .iter()
                .map(|s| sanitize_weight(s.weight))
                .sum();
            let base_rare_chance = sanitize_chance(a.base_rare_species_chance);
            for sp_ref in &a.rare_species {
                if let Some(sp) = catalog.hunting_animal_species.get(&sp_ref.species_id) {
                    let sp_prob = if total_sp_w > 0.0 {
                        base_rare_chance * (sanitize_weight(sp_ref.weight) / total_sp_w)
                    } else {
                        0.0
                    };
                    if sp_prob <= 0.0 {
                        continue;
                    }
                    if sp.requirements.is_empty() {
                        for ep in &sp.extra_products {
                            push_item(
                                &ep.item_id,
                                make_src(sp_prob * sanitize_chance(ep.chance) * ep.quantity as f64),
                            );
                        }
                    } else {
                        // Preserve the existing species-specific source ID for pins.
                        // ActiveHuntingAnimal rolls the full table; only the
                        // animal and location gate this gathering source.
                        for ep in &sp.extra_products {
                            push_item(
                                &ep.item_id,
                                IndexedSource {
                                    source_id: format!("gather:MelvorBase:Hunting:{id}:{}", sp.id),
                                    kind: SourceKind::Gathering {
                                        skill_id: "MelvorBase:Hunting".to_string(),
                                        recipe_id: id.clone(),
                                    },
                                    label: format!(
                                        "Hunting: {} ({})",
                                        a.display_name, sp.display_name
                                    ),
                                    skill_id: Some("MelvorBase:Hunting".to_string()),
                                    expected_quantity_per_action: Some(
                                        sp_prob * sanitize_chance(ep.chance) * ep.quantity as f64,
                                    ),
                                    requirements: reqs.clone(),
                                    any_of_requirement_groups: Vec::new(),
                                    buy_limit: None,
                                },
                            );
                        }
                    }
                }
            }
        }

        // 10. Agility
        for (id, c) in &catalog.agility_courses {
            let reqs = catalog.effective_agility_course_requirements(c);
            if let Some(rewards) = &c.completion_rewards {
                for item in &rewards.items {
                    push_item(
                        &item.item_id,
                        IndexedSource {
                            source_id: format!("agility:{id}"),
                            kind: SourceKind::AgilityReward {
                                course_id: id.clone(),
                                path_id: None,
                            },
                            label: format!("Agility Course: {}", c.display_name),
                            skill_id: Some("MelvorBase:Agility".to_string()),
                            expected_quantity_per_action: Some(item.quantity as f64),
                            requirements: reqs.clone(),
                            any_of_requirement_groups: Vec::new(),
                            buy_limit: None,
                        },
                    );
                }
                for curr in &rewards.currencies {
                    push_currency(
                        &curr.currency_id,
                        IndexedSource {
                            source_id: format!("agility:{id}"),
                            kind: SourceKind::AgilityReward {
                                course_id: id.clone(),
                                path_id: None,
                            },
                            label: format!("Agility Course: {}", c.display_name),
                            skill_id: Some("MelvorBase:Agility".to_string()),
                            expected_quantity_per_action: Some(curr.quantity as f64),
                            requirements: reqs.clone(),
                            any_of_requirement_groups: Vec::new(),
                            buy_limit: None,
                        },
                    );
                }
            }
            // Timed completion brackets are mutually exclusive (only the single fastest qualifying
            // tier triggers per completion per `docs/formula-spec.md` §6.2), so aggregate across
            // tiers via `max` rather than summing.
            let mut timed_max_by_item: BTreeMap<String, f64> = BTreeMap::new();
            for timed in &c.timed_completion_rewards {
                let mut tier_sum: BTreeMap<&str, f64> = BTreeMap::new();
                for item in &timed.items {
                    *tier_sum.entry(item.item_id.as_str()).or_insert(0.0) +=
                        item.quantity as f64 * sanitize_chance(timed.chance);
                }
                for (item_id, expected) in tier_sum {
                    timed_max_by_item
                        .entry(item_id.to_string())
                        .and_modify(|cur| *cur = cur.max(expected))
                        .or_insert(expected);
                }
            }
            for (item_id, expected) in timed_max_by_item {
                push_item(
                    &item_id,
                    IndexedSource {
                        source_id: format!("agility:{id}:timed"),
                        kind: SourceKind::AgilityReward {
                            course_id: id.clone(),
                            path_id: None,
                        },
                        label: format!("Agility Timed Reward: {}", c.display_name),
                        skill_id: Some("MelvorBase:Agility".to_string()),
                        expected_quantity_per_action: Some(expected),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
            for path_id in &c.paths {
                if let Some(path) = catalog.agility_course_paths.get(path_id) {
                    for prod in &path.random_obstacle_products {
                        push_item(
                            &prod.item_id,
                            IndexedSource {
                                source_id: format!("agility:{id}:{path_id}"),
                                kind: SourceKind::AgilityReward {
                                    course_id: id.clone(),
                                    path_id: Some(path_id.clone()),
                                },
                                label: format!(
                                    "Agility: {} ({})",
                                    c.display_name, path.display_name
                                ),
                                skill_id: Some("MelvorBase:Agility".to_string()),
                                expected_quantity_per_action: Some(
                                    prod.quantity as f64 * sanitize_chance(prod.chance),
                                ),
                                requirements: reqs.clone(),
                                any_of_requirement_groups: Vec::new(),
                                buy_limit: None,
                            },
                        );
                    }
                }
            }
        }

        // 11. Thieving
        for (id, r) in &catalog.thieving_recipes {
            let reqs = catalog.effective_thieving_recipe_requirements(r);
            let make_src = |qty: Option<f64>| IndexedSource {
                source_id: format!("gather:MelvorBase:Thieving:{id}"),
                kind: SourceKind::Gathering {
                    skill_id: "MelvorBase:Thieving".to_string(),
                    recipe_id: id.clone(),
                },
                label: format!("Thieving: {}", r.display_name),
                skill_id: Some("MelvorBase:Thieving".to_string()),
                expected_quantity_per_action: qty,
                requirements: reqs.clone(),
                any_of_requirement_groups: Vec::new(),
                buy_limit: None,
            };
            let add_weighted_table =
                |table: &[crate::WeightedItemDrop],
                 table_chance: f64,
                 push: &mut dyn FnMut(&str, IndexedSource)| {
                    let total_w: f64 = table.iter().map(|d| sanitize_weight(d.weight)).sum();
                    for row in table {
                        let p = if total_w > 0.0 {
                            table_chance * (sanitize_weight(row.weight) / total_w)
                        } else {
                            0.0
                        };
                        if p <= 0.0 {
                            continue;
                        }
                        let avg = avg_item_qty(row.min_quantity, row.max_quantity);
                        push(&row.item_id, make_src(Some(p * avg)));
                    }
                };
            let stages = r.stages.max(1) as f64;
            add_weighted_table(
                &r.common_drop_table,
                sanitize_chance(r.base_common_loot_chance) * stages,
                &mut push_item,
            );
            add_weighted_table(
                &r.rare_drop_table,
                sanitize_chance(r.base_rare_loot_chance) * stages,
                &mut push_item,
            );
            add_weighted_table(&r.completion_drop_table, 1.0, &mut push_item);
            if let Some(curr) = &r.currency_reward {
                let avg = avg_item_qty(curr.min_quantity, curr.max_quantity);
                push_currency(
                    &curr.currency_id,
                    make_src(Some(
                        sanitize_chance(r.base_currency_loot_chance) * avg * stages,
                    )),
                );
            }
        }

        // 12. Astrology Item Events (propagating AstrologyTableEvent chance * weight/total and table.requirements)
        const MAX_ASTRO_EVENT_DEPTH: usize = 32;
        const MAX_ASTRO_ROUTES_PER_ROOT: usize = 256;
        const MAX_ASTRO_VISITS_PER_ROOT: usize = 4_096;

        struct AstroEventRoute {
            constellation_id: Option<String>,
            trigger_chance: f64,
            table_reqs: Vec<Requirement>,
        }
        struct AstroTraversalBudget {
            visits: usize,
            routes_emitted: usize,
        }
        #[allow(clippy::too_many_arguments)]
        fn collect_astro_item_routes(
            catalog: &GameCatalog,
            event_id: &str,
            constellation_id: Option<&str>,
            inherited_chance: Option<f64>,
            table_reqs: &[Requirement],
            depth: usize,
            budget: &mut AstroTraversalBudget,
            visited: &mut BTreeSet<String>,
            out: &mut HashMap<String, Vec<AstroEventRoute>>,
        ) {
            if depth > MAX_ASTRO_EVENT_DEPTH
                || budget.visits >= MAX_ASTRO_VISITS_PER_ROOT
                || budget.routes_emitted >= MAX_ASTRO_ROUTES_PER_ROOT
            {
                return;
            }
            budget.visits += 1;
            if !visited.insert(event_id.to_string()) {
                return;
            }
            if let Some(ev) = catalog.astrology_item_events.get(event_id)
                && budget.routes_emitted < MAX_ASTRO_ROUTES_PER_ROOT
            {
                let trigger_chance = sanitize_chance(inherited_chance.unwrap_or(ev.chance));
                out.entry(event_id.to_string())
                    .or_default()
                    .push(AstroEventRoute {
                        constellation_id: constellation_id.map(ToOwned::to_owned),
                        trigger_chance,
                        table_reqs: table_reqs.to_vec(),
                    });
                budget.routes_emitted += 1;
            }
            if depth < MAX_ASTRO_EVENT_DEPTH
                && budget.visits < MAX_ASTRO_VISITS_PER_ROOT
                && budget.routes_emitted < MAX_ASTRO_ROUTES_PER_ROOT
                && let Some(table) = catalog.astrology_table_events.get(event_id)
            {
                let total_w: f64 = table.events.iter().map(|r| sanitize_weight(r.weight)).sum();
                if total_w > 0.0 {
                    let base_chance = sanitize_chance(inherited_chance.unwrap_or(table.chance));
                    let mut next_reqs = table_reqs.to_vec();
                    append_condition_group(&mut next_reqs, &table.requirements);
                    for row in &table.events {
                        if budget.visits >= MAX_ASTRO_VISITS_PER_ROOT
                            || budget.routes_emitted >= MAX_ASTRO_ROUTES_PER_ROOT
                        {
                            break;
                        }
                        let row_w = sanitize_weight(row.weight);
                        if row_w <= 0.0 {
                            continue;
                        }
                        let child_chance = base_chance * (row_w / total_w);
                        collect_astro_item_routes(
                            catalog,
                            &row.event_id,
                            constellation_id,
                            Some(child_chance),
                            &next_reqs,
                            depth + 1,
                            budget,
                            visited,
                            out,
                        );
                    }
                }
            }
            visited.remove(event_id);
        }

        let mut astro_routes: HashMap<String, Vec<AstroEventRoute>> = HashMap::new();
        let all_constellation_ids: Vec<String> =
            catalog.astrology_constellations.keys().cloned().collect();
        for global_ev in &catalog.astrology_global_events {
            if all_constellation_ids.is_empty() {
                let mut visited = BTreeSet::new();
                let mut budget = AstroTraversalBudget {
                    visits: 0,
                    routes_emitted: 0,
                };
                collect_astro_item_routes(
                    catalog,
                    global_ev,
                    None,
                    None,
                    &[],
                    0,
                    &mut budget,
                    &mut visited,
                    &mut astro_routes,
                );
            } else {
                for cid in &all_constellation_ids {
                    let mut visited = BTreeSet::new();
                    let mut budget = AstroTraversalBudget {
                        visits: 0,
                        routes_emitted: 0,
                    };
                    collect_astro_item_routes(
                        catalog,
                        global_ev,
                        Some(cid),
                        None,
                        &[],
                        0,
                        &mut budget,
                        &mut visited,
                        &mut astro_routes,
                    );
                }
            }
        }
        for (cid, c) in &catalog.astrology_constellations {
            for ev_id in &c.events {
                let mut visited = BTreeSet::new();
                let mut budget = AstroTraversalBudget {
                    visits: 0,
                    routes_emitted: 0,
                };
                collect_astro_item_routes(
                    catalog,
                    ev_id,
                    Some(cid),
                    None,
                    &[],
                    0,
                    &mut budget,
                    &mut visited,
                    &mut astro_routes,
                );
            }
        }
        for (ev_id, ev) in &catalog.astrology_item_events {
            let mut any_of = Vec::new();
            let mut folded_table_reqs = Vec::new();
            let mut best_chance: Option<f64> = None;
            let mut has_constellation_group = false;
            let mut has_unconditional_route = false;

            if let Some(routes) = astro_routes.get(ev_id) {
                // Aggregate total trigger chance per constellation across routes, and collect
                // unlock groups `(label, constellation_reqs + table_reqs)`.
                let mut per_constellation_chance: HashMap<Option<String>, f64> = HashMap::new();
                for route in routes {
                    *per_constellation_chance
                        .entry(route.constellation_id.clone())
                        .or_insert(0.0) += route.trigger_chance;

                    if let Some(cid) = &route.constellation_id {
                        if let Some(c) = catalog.astrology_constellations.get(cid) {
                            let mut group_reqs =
                                catalog.effective_astrology_constellation_requirements(c);
                            append_condition_group(&mut group_reqs, &route.table_reqs);
                            any_of.push((c.display_name.clone(), group_reqs));
                            has_constellation_group = true;
                        }
                    } else if route.table_reqs.is_empty() {
                        has_unconditional_route = true;
                    } else {
                        any_of.push((ev.display_name.clone(), route.table_reqs.clone()));
                    }
                }
                if has_unconditional_route {
                    any_of.clear();
                    has_constellation_group = false;
                } else if any_of.len() == 1
                    && routes.len() == 1
                    && routes[0].constellation_id.is_none()
                {
                    let (_, tbl_reqs) = any_of.remove(0);
                    append_condition_group(&mut folded_table_reqs, &tbl_reqs);
                }
                best_chance = per_constellation_chance
                    .values()
                    .copied()
                    .map(sanitize_chance)
                    .reduce(f64::max);
            }

            let mut direct_reqs = if has_constellation_group {
                Vec::new()
            } else {
                catalog.skill_requirements("MelvorBase:Astrology")
            };
            append_condition_group(&mut direct_reqs, &ev.requirements);
            append_condition_group(&mut direct_reqs, &folded_table_reqs);

            let effective_chance = best_chance.unwrap_or_else(|| sanitize_chance(ev.chance));
            let baseline_qty =
                expected_astrology_event_qty(ev.base_quantity, ev.level_scaling_quantity, 1);
            let source_id = format!("gather:MelvorBase:Astrology:{ev_id}");
            astrology_yields.insert(
                source_id.clone(),
                AstrologyYieldScaling {
                    base_quantity: ev.base_quantity,
                    level_scaling_quantity: ev.level_scaling_quantity,
                    effective_chance,
                },
            );
            push_item(
                &ev.item_id,
                IndexedSource {
                    source_id,
                    kind: SourceKind::Gathering {
                        skill_id: "MelvorBase:Astrology".to_string(),
                        recipe_id: ev_id.clone(),
                    },
                    label: format!("Astrology Event: {}", ev.display_name),
                    skill_id: Some("MelvorBase:Astrology".to_string()),
                    expected_quantity_per_action: Some(baseline_qty * effective_chance),
                    requirements: direct_reqs,
                    any_of_requirement_groups: any_of,
                    buy_limit: None,
                },
            );
        }

        // 13. Farming & Grain Mill
        for (id, r) in &catalog.farming_recipes {
            // Exclude BonusesWhenGrown-only crops (e.g., flowers with placeholder NormalLog qty=0).
            if r.product.quantity <= 0 {
                continue;
            }
            let reqs = catalog.effective_farming_recipe_requirements(r);
            push_item(
                &r.product.item_id,
                IndexedSource {
                    source_id: format!("passive:MelvorBase:Farming:{id}"),
                    kind: SourceKind::Passive {
                        skill_id: "MelvorBase:Farming".to_string(),
                        recipe_id: id.clone(),
                    },
                    label: format!("Farming: {}", r.display_name),
                    skill_id: Some("MelvorBase:Farming".to_string()),
                    expected_quantity_per_action: Some(r.product.quantity as f64),
                    requirements: reqs,
                    any_of_requirement_groups: Vec::new(),
                    buy_limit: None,
                },
            );
        }
        let grain_mill_groups: Vec<(String, Vec<Requirement>)> = catalog
            .grain_mills
            .values()
            .map(|m| (m.display_name.clone(), m.requirements.clone()))
            .collect();
        for (id, r) in &catalog.grain_mill_recipes {
            let reqs = catalog.effective_grain_mill_recipe_requirements(r);
            push_item(
                &r.product.item_id,
                IndexedSource {
                    source_id: format!("recipe:MelvorBase:Farming:GrainMill:{id}"),
                    kind: SourceKind::Recipe {
                        skill_id: "MelvorBase:Farming".to_string(),
                        recipe_id: id.clone(),
                    },
                    label: format!("Grain Mill: {}", r.display_name),
                    skill_id: Some("MelvorBase:Farming".to_string()),
                    expected_quantity_per_action: Some(r.product.quantity as f64),
                    requirements: reqs,
                    any_of_requirement_groups: grain_mill_groups.clone(),
                    buy_limit: None,
                },
            );
        }

        // 14. Ranching (gated on animal effective requirements + any live base Tier-I enclosure)
        for (id, a) in &catalog.ranching_animals {
            let reqs = catalog.effective_ranching_animal_requirements(a);
            let base_enclosure_groups =
                catalog.ranching_animal_base_enclosure_requirement_groups(id);
            for p in &a.products {
                push_item(
                    &p.item_id,
                    IndexedSource {
                        source_id: format!("passive:MelvorBase:Ranching:{id}"),
                        kind: SourceKind::Passive {
                            skill_id: "MelvorBase:Ranching".to_string(),
                            recipe_id: id.clone(),
                        },
                        label: format!("Ranching: {}", a.display_name),
                        skill_id: Some("MelvorBase:Ranching".to_string()),
                        expected_quantity_per_action: Some(p.quantity as f64),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: base_enclosure_groups.clone(),
                        buy_limit: None,
                    },
                );
            }
        }

        // 15. Combat Enemies, Combat Areas, Dungeons
        let mut enemy_areas: HashMap<String, Vec<(String, String, Vec<Requirement>)>> =
            HashMap::new();
        for (area_id, area) in &catalog.combat_areas {
            let area_reqs = catalog.effective_combat_area_requirements(area);
            for enemy_id in &area.enemies {
                enemy_areas.entry(enemy_id.clone()).or_default().push((
                    area_id.clone(),
                    area.display_name.clone(),
                    area_reqs.clone(),
                ));
            }
            if let Some(rewards) = &area.rewards {
                for fi in &rewards.fixed_items {
                    let avg = avg_item_qty(fi.min_quantity, fi.max_quantity);
                    push_item(
                        &fi.item_id,
                        IndexedSource {
                            source_id: format!("combat_area:{area_id}"),
                            kind: SourceKind::CombatAreaReward {
                                area_id: area_id.clone(),
                            },
                            label: format!("Combat Area: {}", area.display_name),
                            skill_id: Some("MelvorBase:Combat".to_string()),
                            expected_quantity_per_action: Some(avg),
                            requirements: area_reqs.clone(),
                            any_of_requirement_groups: Vec::new(),
                            buy_limit: None,
                        },
                    );
                }
                for tb in &rewards.item_tables {
                    let total_w: f64 = tb.table.iter().map(|r| sanitize_weight(r.weight)).sum();
                    let table_chance = sanitize_chance(tb.chance);
                    for row in &tb.table {
                        let p = if total_w > 0.0 {
                            table_chance * (sanitize_weight(row.weight) / total_w)
                        } else {
                            0.0
                        };
                        if p <= 0.0 {
                            continue;
                        }
                        let avg = avg_item_qty(row.min_quantity, row.max_quantity);
                        push_item(
                            &row.item_id,
                            IndexedSource {
                                source_id: format!("combat_area:{area_id}"),
                                kind: SourceKind::CombatAreaReward {
                                    area_id: area_id.clone(),
                                },
                                label: format!("Combat Area: {}", area.display_name),
                                skill_id: Some("MelvorBase:Combat".to_string()),
                                expected_quantity_per_action: Some(p * avg),
                                requirements: area_reqs.clone(),
                                any_of_requirement_groups: Vec::new(),
                                buy_limit: None,
                            },
                        );
                    }
                }
                for fc in &rewards.fixed_currencies {
                    let avg = avg_item_qty(fc.min_quantity, fc.max_quantity);
                    push_currency(
                        &fc.currency_id,
                        IndexedSource {
                            source_id: format!("combat_area:{area_id}"),
                            kind: SourceKind::CombatAreaReward {
                                area_id: area_id.clone(),
                            },
                            label: format!("Combat Area: {}", area.display_name),
                            skill_id: Some("MelvorBase:Combat".to_string()),
                            expected_quantity_per_action: Some(avg),
                            requirements: area_reqs.clone(),
                            any_of_requirement_groups: Vec::new(),
                            buy_limit: None,
                        },
                    );
                }
            }
        }
        for (dungeon_id, dungeon) in &catalog.dungeons {
            let dungeon_reqs = catalog.effective_dungeon_requirements(dungeon);
            let mut seen_in_dungeon = BTreeSet::new();
            for wave in &dungeon.waves {
                for entry in &wave.enemies {
                    if seen_in_dungeon.insert(entry.enemy_id.clone()) {
                        enemy_areas
                            .entry(entry.enemy_id.clone())
                            .or_default()
                            .push((
                                dungeon_id.clone(),
                                dungeon.display_name.clone(),
                                dungeon_reqs.clone(),
                            ));
                    }
                }
            }
            for fi in &dungeon.rewards.fixed_items {
                let avg = avg_item_qty(fi.min_quantity, fi.max_quantity);
                push_item(
                    &fi.item_id,
                    IndexedSource {
                        source_id: format!("dungeon:{dungeon_id}"),
                        kind: SourceKind::DungeonReward {
                            dungeon_id: dungeon_id.clone(),
                        },
                        label: format!("Dungeon: {}", dungeon.display_name),
                        skill_id: Some("MelvorBase:Combat".to_string()),
                        expected_quantity_per_action: Some(avg),
                        requirements: dungeon_reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
            for tb in &dungeon.rewards.item_tables {
                let total_w: f64 = tb.table.iter().map(|r| sanitize_weight(r.weight)).sum();
                let table_chance = sanitize_chance(tb.chance);
                for row in &tb.table {
                    let p = if total_w > 0.0 {
                        table_chance * (sanitize_weight(row.weight) / total_w)
                    } else {
                        0.0
                    };
                    if p <= 0.0 {
                        continue;
                    }
                    let avg = avg_item_qty(row.min_quantity, row.max_quantity);
                    push_item(
                        &row.item_id,
                        IndexedSource {
                            source_id: format!("dungeon:{dungeon_id}"),
                            kind: SourceKind::DungeonReward {
                                dungeon_id: dungeon_id.clone(),
                            },
                            label: format!("Dungeon: {}", dungeon.display_name),
                            skill_id: Some("MelvorBase:Combat".to_string()),
                            expected_quantity_per_action: Some(p * avg),
                            requirements: dungeon_reqs.clone(),
                            any_of_requirement_groups: Vec::new(),
                            buy_limit: None,
                        },
                    );
                }
            }
            for fc in &dungeon.rewards.fixed_currencies {
                let avg = avg_item_qty(fc.min_quantity, fc.max_quantity);
                push_currency(
                    &fc.currency_id,
                    IndexedSource {
                        source_id: format!("dungeon:{dungeon_id}"),
                        kind: SourceKind::DungeonReward {
                            dungeon_id: dungeon_id.clone(),
                        },
                        label: format!("Dungeon: {}", dungeon.display_name),
                        skill_id: Some("MelvorBase:Combat".to_string()),
                        expected_quantity_per_action: Some(avg),
                        requirements: dungeon_reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
        }
        for (enemy_id, enemy) in &catalog.enemies {
            let enemy_reqs = catalog.effective_enemy_requirements(enemy);
            let hosting = enemy_areas.get(enemy_id).cloned().unwrap_or_default();
            let area_ids: Vec<String> = hosting.iter().map(|(id, _, _)| id.clone()).collect();
            let any_of: Vec<(String, Vec<Requirement>)> = hosting
                .into_iter()
                .map(|(_, label, reqs)| (label, reqs))
                .collect();

            let make_src = |qty: f64| IndexedSource {
                source_id: format!("enemy:{enemy_id}"),
                kind: SourceKind::CombatDrop {
                    enemy_id: enemy_id.clone(),
                    area_ids: area_ids.clone(),
                },
                label: format!("Combat Drop: {}", enemy.display_name),
                skill_id: Some("MelvorBase:Combat".to_string()),
                expected_quantity_per_action: Some(qty),
                requirements: enemy_reqs.clone(),
                any_of_requirement_groups: any_of.clone(),
                buy_limit: None,
            };
            for fi in &enemy.drops.fixed_items {
                let avg = avg_item_qty(fi.min_quantity, fi.max_quantity);
                push_item(&fi.item_id, make_src(avg));
            }
            for tb in &enemy.drops.item_tables {
                let total_w: f64 = tb.table.iter().map(|r| sanitize_weight(r.weight)).sum();
                let table_chance = sanitize_chance(tb.chance);
                for row in &tb.table {
                    let p = if total_w > 0.0 {
                        table_chance * (sanitize_weight(row.weight) / total_w)
                    } else {
                        0.0
                    };
                    if p <= 0.0 {
                        continue;
                    }
                    let avg = avg_item_qty(row.min_quantity, row.max_quantity);
                    push_item(&row.item_id, make_src(p * avg));
                }
            }
            for fc in &enemy.drops.fixed_currencies {
                let avg = avg_item_qty(fc.min_quantity, fc.max_quantity);
                push_currency(&fc.currency_id, make_src(avg));
            }
        }

        // 16. Shop Purchases
        for (id, shop) in &catalog.shop_purchases {
            let reqs = catalog.effective_shop_purchase_requirements(shop);
            let buy_limit = (shop.default_buy_limit > 0).then_some(shop.default_buy_limit as u64);
            for item in &shop.provides.items {
                push_item(
                    &item.item_id,
                    IndexedSource {
                        source_id: format!("shop:{id}"),
                        kind: SourceKind::ShopPurchase {
                            purchase_id: id.clone(),
                        },
                        label: format!("Shop: {}", shop.display_name),
                        skill_id: None,
                        expected_quantity_per_action: Some(item.quantity as f64),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit,
                    },
                );
            }
            for curr in &shop.provides.currencies {
                push_currency(
                    &curr.currency_id,
                    IndexedSource {
                        source_id: format!("shop:{id}"),
                        kind: SourceKind::ShopPurchase {
                            purchase_id: id.clone(),
                        },
                        label: format!("Shop: {}", shop.display_name),
                        skill_id: None,
                        expected_quantity_per_action: Some(curr.quantity as f64),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit,
                    },
                );
            }
        }

        // 17. Item Upgrades
        for (id, up) in &catalog.item_upgrades {
            let reqs = catalog.effective_item_upgrade_requirements(up);
            let label = catalog
                .items
                .get(&up.upgraded_item)
                .map_or(id.as_str(), |it| it.display_name.as_str());
            push_item(
                &up.upgraded_item,
                IndexedSource {
                    source_id: format!("upgrade:{id}"),
                    kind: SourceKind::Recipe {
                        skill_id: "MelvorBase:ItemUpgrade".to_string(),
                        recipe_id: id.clone(),
                    },
                    label: format!("Item Upgrade: {label}"),
                    skill_id: None,
                    expected_quantity_per_action: Some(up.quantity_per_upgrade as f64),
                    requirements: reqs,
                    any_of_requirement_groups: Vec::new(),
                    buy_limit: None,
                },
            );
        }

        // 18. Openables & Bury items
        for (item_id, item) in &catalog.items {
            if let Some(openable) = &item.capabilities.openable {
                let make_src = |qty: f64| IndexedSource {
                    source_id: format!("openable:{item_id}"),
                    kind: SourceKind::Openable {
                        container_item_id: item_id.clone(),
                    },
                    label: format!("Open: {}", item.display_name),
                    skill_id: None,
                    expected_quantity_per_action: Some(qty),
                    requirements: openable.requirements.clone(),
                    any_of_requirement_groups: Vec::new(),
                    buy_limit: None,
                };
                for always in &openable.always_drops {
                    push_item(&always.item_id, make_src(always.quantity as f64));
                }
                let total_w: f64 = openable
                    .drop_table
                    .iter()
                    .map(|d| sanitize_weight(d.weight))
                    .sum();
                for row in &openable.drop_table {
                    let p = if total_w > 0.0 {
                        sanitize_weight(row.weight) / total_w
                    } else {
                        0.0
                    };
                    if p <= 0.0 {
                        continue;
                    }
                    let avg = avg_item_qty(row.min_quantity, row.max_quantity);
                    push_item(&row.item_id, make_src(p * avg));
                }
            }
            if let Some(bury) = &item.capabilities.bury {
                push_currency(
                    &bury.currency_gain.currency_id,
                    IndexedSource {
                        source_id: format!("bury:{item_id}"),
                        kind: SourceKind::BuryItem {
                            item_id: item_id.clone(),
                        },
                        label: format!("Bury: {}", item.display_name),
                        skill_id: Some("MelvorBase:Prayer".to_string()),
                        expected_quantity_per_action: Some(bury.currency_gain.quantity as f64),
                        requirements: Vec::new(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
        }

        // 19. Quests
        for (id, q) in &catalog.quests {
            let mut q_reqs = Vec::new();
            append_condition_group(&mut q_reqs, &q.requirements);
            append_condition_group(&mut q_reqs, &q.display_requirements);
            for item in &q.rewards.items {
                push_item(
                    &item.item_id,
                    IndexedSource {
                        source_id: format!("quest:{id}"),
                        kind: SourceKind::QuestReward {
                            quest_id: id.clone(),
                        },
                        label: format!("Quest Reward: {}", q.display_name),
                        skill_id: None,
                        expected_quantity_per_action: Some(item.quantity as f64),
                        requirements: q_reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
            for curr in &q.rewards.currencies {
                push_currency(
                    &curr.currency_id,
                    IndexedSource {
                        source_id: format!("quest:{id}"),
                        kind: SourceKind::QuestReward {
                            quest_id: id.clone(),
                        },
                        label: format!("Quest Reward: {}", q.display_name),
                        skill_id: None,
                        expected_quantity_per_action: Some(curr.quantity as f64),
                        requirements: q_reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
        }

        // 20. Mastery Guild Bonuses
        for (id, b) in &catalog.mastery_guild_bonuses {
            let skill_id = b
                .skill_id
                .clone()
                .unwrap_or_else(|| "MelvorBase:MasteryGuild".to_string());
            for item in &b.rewards.items {
                push_item(
                    &item.item_id,
                    IndexedSource {
                        source_id: format!("mastery_guild:{id}"),
                        kind: SourceKind::MasteryGuildReward {
                            skill_id: skill_id.clone(),
                            bonus_id: id.clone(),
                        },
                        label: format!("Mastery Guild: {}", b.display_name),
                        skill_id: Some(skill_id.clone()),
                        expected_quantity_per_action: Some(item.quantity as f64),
                        requirements: b.requirements.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
            for curr in &b.rewards.currencies {
                push_currency(
                    &curr.currency_id,
                    IndexedSource {
                        source_id: format!("mastery_guild:{id}"),
                        kind: SourceKind::MasteryGuildReward {
                            skill_id: skill_id.clone(),
                            bonus_id: id.clone(),
                        },
                        label: format!("Mastery Guild: {}", b.display_name),
                        skill_id: Some(skill_id.clone()),
                        expected_quantity_per_action: Some(curr.quantity as f64),
                        requirements: b.requirements.clone(),
                        any_of_requirement_groups: Vec::new(),
                        buy_limit: None,
                    },
                );
            }
        }

        // 21. Slayer Masters (Slayer Coins)
        for (id, master) in &catalog.slayer_masters {
            push_currency(
                &master.reward_currency,
                IndexedSource {
                    source_id: format!("slayer:{id}"),
                    kind: SourceKind::SlayerMaster {
                        master_id: id.clone(),
                    },
                    label: format!("Slayer Master: {}", master.display_name),
                    skill_id: Some("MelvorBase:Slayer".to_string()),
                    expected_quantity_per_action: None,
                    requirements: catalog.effective_slayer_master_requirements(master),
                    any_of_requirement_groups: Vec::new(),
                    buy_limit: None,
                },
            );
        }

        Self {
            live_items,
            live_currencies,
            item_sources,
            currency_sources,
            astrology_yields,
            lookup,
            statistic_inputs: crate::statistic_inputs::collect(catalog),
        }
    }

    /// Returns the cached [`RequirementLookup`] built once alongside this index.
    pub fn lookup(&self) -> &RequirementLookup {
        &self.lookup
    }

    /// Returns all valid acquisition sources for `item_id` (plus `UseBankStock` for live items).
    ///
    /// - Tier-1 stripped or nonexistent items ALWAYS return an empty `Vec`, even when `preview_locked = true`.
    /// - When `preview_locked = false`, only `Unlocked` Tier-2 sources are returned.
    /// - When `preview_locked = true`, locked Tier-2 sources are also returned with
    ///   `status: RequirementStatus::Locked(unmet)` for UI badging.
    pub fn sources_for_item(
        &self,
        item_id: &str,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<CandidateSource> {
        if !self.live_items.contains(item_id) {
            return Vec::new();
        }

        let mut results = Vec::new();
        if let Some(indexed) = self.item_sources.get(item_id) {
            results.extend(
                indexed
                    .iter()
                    .filter_map(|src| self.candidate(src, profile, preview_locked)),
            );
        }

        results.push(CandidateSource {
            source_id: "bank_stock".to_string(),
            kind: SourceKind::UseBankStock,
            label: "Use Bank Stock".to_string(),
            skill_id: None,
            expected_quantity_per_action: Some(1.0),
            status: RequirementStatus::Unlocked,
        });

        results
    }

    /// Like `sources_for_item(..., true)` but retain the concrete prerequisites
    /// of each possible location. The UI's single "AreaUnlock" explanation is
    /// deliberately opaque. A planner needs one AND group per alternative so it
    /// can fund a mill or permit, then recheck the original source.
    pub fn planning_sources_for_item(
        &self,
        item_id: &str,
        profile: &PlayerProfile,
    ) -> Vec<CandidateSource> {
        let mut sources = self.sources_for_item(item_id, profile, true);
        let Some(index) = self.item_sources.get(item_id) else {
            return sources;
        };
        let mut alternatives = Vec::new();
        for (candidate, source) in sources.iter_mut().zip(index) {
            if !candidate
                .status
                .unmet()
                .iter()
                .any(|u| u.kind == "AreaUnlock")
            {
                continue;
            }
            let direct = candidate
                .status
                .unmet()
                .iter()
                .filter(|u| u.kind != "AreaUnlock")
                .cloned()
                .collect::<Vec<_>>();
            let mut seen_statuses: Vec<RequirementStatus> = Vec::new();
            for (i, (_, requirements)) in source.any_of_requirement_groups.iter().enumerate() {
                let mut unmet = direct.clone();
                let area = evaluate_requirements_with_lookup(requirements, profile, &self.lookup);
                for missing in area.unmet() {
                    if !unmet.contains(missing) {
                        unmet.push(missing.clone());
                    }
                }
                let status = RequirementStatus::Locked(unmet);
                if i == 0 {
                    candidate.status = status.clone();
                    seen_statuses.push(status);
                } else if !seen_statuses.contains(&status) {
                    seen_statuses.push(status.clone());
                    alternatives.push(CandidateSource {
                        status,
                        ..candidate.clone()
                    });
                }
            }
        }
        sources.extend(alternatives);
        sources
    }

    /// Returns all valid acquisition sources for `currency_id` (e.g. `MelvorBase:SlayerCoins`,
    /// `MelvorBase:PrayerPoints`, `MelvorBase:GoldPieces`).
    pub fn sources_for_currency(
        &self,
        currency_id: &str,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<CandidateSource> {
        if !self.live_currencies.contains(currency_id) {
            return Vec::new();
        }

        let mut results = Vec::new();
        if let Some(indexed) = self.currency_sources.get(currency_id) {
            results.extend(
                indexed
                    .iter()
                    .filter_map(|src| self.candidate(src, profile, preview_locked)),
            );
        }
        results
    }

    fn candidate(
        &self,
        src: &IndexedSource,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Option<CandidateSource> {
        let status = self.evaluate_source(src, profile, preview_locked)?;
        let expected_quantity_per_action = if src.skill_id.as_deref()
            == Some("MelvorBase:Astrology")
            && let Some(scaling) = self.astrology_yields.get(&src.source_id)
        {
            Some(
                expected_astrology_event_qty(
                    scaling.base_quantity,
                    scaling.level_scaling_quantity,
                    profile.skill_level("MelvorBase:Astrology"),
                ) * scaling.effective_chance,
            )
        } else {
            src.expected_quantity_per_action
        };
        Some(CandidateSource {
            source_id: src.source_id.clone(),
            kind: src.kind.clone(),
            label: src.label.clone(),
            skill_id: src.skill_id.clone(),
            expected_quantity_per_action,
            status,
        })
    }

    fn evaluate_source(
        &self,
        src: &IndexedSource,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Option<RequirementStatus> {
        // Quest access permits starting the work. Only the game's completed,
        // unclaimed state permits collecting its bundle. Requirements used
        // to start the quest no longer apply once its steps are finished.
        if let SourceKind::QuestReward { quest_id } = &src.kind {
            let claimed = profile.has_completed_quest(quest_id);
            if !claimed && profile.claimable_quests.contains(quest_id) {
                return Some(RequirementStatus::Unlocked);
            }
            return preview_locked.then(|| {
                RequirementStatus::Locked(vec![UnmetRequirement {
                    kind: "QuestReward".into(),
                    description: if claimed {
                        "Quest reward already claimed".into()
                    } else {
                        "Finish all quest steps to claim this reward".into()
                    },
                    target_id: Some(quest_id.clone()),
                    required: None,
                    current: None,
                }])
            });
        }
        if let SourceKind::MasteryGuildReward { bonus_id, .. } = &src.kind
            && profile.mastery_guild_bonuses.contains(bonus_id)
        {
            return preview_locked.then(|| {
                RequirementStatus::Locked(vec![UnmetRequirement {
                    kind: "MasteryGuildReward".into(),
                    description: "Mastery reward already received".into(),
                    target_id: Some(bonus_id.clone()),
                    required: None,
                    current: None,
                }])
            });
        }
        if let SourceKind::ShopPurchase { purchase_id } = &src.kind
            && let Some(limit) = src.buy_limit
        {
            let bought = u64::from(profile.shop_purchase_count(purchase_id));
            if bought >= limit {
                return preview_locked.then(|| {
                    RequirementStatus::Locked(vec![UnmetRequirement {
                        kind: "ShopBuyLimit".into(),
                        description: format!(
                            "Shop buy limit reached for {} ({bought}/{limit})",
                            self.lookup.label(purchase_id)
                        ),
                        target_id: Some(purchase_id.clone()),
                        required: Some(limit as f64),
                        current: Some(bought as f64),
                    }])
                });
            }
        }
        // A filtered query never displays reasons for unavailable sources.
        // Check only as far as needed, retaining the diagnostic path for
        // previews and prerequisite planning.
        if !preview_locked {
            let met =
                |reqs: &[Requirement]| requirements_met_with_lookup(reqs, profile, &self.lookup);
            return (met(&src.requirements)
                && (src.any_of_requirement_groups.is_empty()
                    || src
                        .any_of_requirement_groups
                        .iter()
                        .any(|(_, reqs)| met(reqs))))
            .then_some(RequirementStatus::Unlocked);
        }

        let mut unmet = Vec::new();
        if let RequirementStatus::Locked(mut direct_unmet) =
            evaluate_requirements_with_lookup(&src.requirements, profile, &self.lookup)
        {
            unmet.append(&mut direct_unmet);
        }

        if !src.any_of_requirement_groups.is_empty() {
            let mut any_unlocked = false;
            let mut area_descriptions = Vec::new();
            for (area_label, area_reqs) in &src.any_of_requirement_groups {
                match evaluate_requirements_with_lookup(area_reqs, profile, &self.lookup) {
                    RequirementStatus::Unlocked => {
                        any_unlocked = true;
                        break;
                    }
                    RequirementStatus::Locked(area_unmet) => {
                        let details = area_unmet
                            .iter()
                            .map(|u| u.description.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        area_descriptions.push(format!("{area_label} ({details})"));
                    }
                }
            }
            if !any_unlocked {
                unmet.push(UnmetRequirement {
                    kind: "AreaUnlock".to_string(),
                    description: format!("Unlock access to: {}", area_descriptions.join(" OR ")),
                    target_id: None,
                    required: None,
                    current: None,
                });
            }
        }

        if unmet.is_empty() {
            Some(RequirementStatus::Unlocked)
        } else {
            Some(RequirementStatus::Locked(unmet))
        }
    }
}
