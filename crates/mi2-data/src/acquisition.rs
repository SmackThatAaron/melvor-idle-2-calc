use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::GameCatalog;
use crate::profile::PlayerProfile;
use crate::requirements::{
    Requirement, RequirementKind, RequirementLookup, RequirementStatus, UnmetRequirement,
    append_condition_group, evaluate_requirements_with_lookup,
};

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
}

/// Pre-computed acquisition DAG index built strictly from a Tier-1-filtered [`GameCatalog`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AcquisitionIndex {
    live_items: BTreeSet<String>,
    live_currencies: BTreeSet<String>,
    item_sources: BTreeMap<String, Vec<IndexedSource>>,
    currency_sources: BTreeMap<String, Vec<IndexedSource>>,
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
            };
            push_item(&r.product.item_id, make_src(r.product.quantity as f64));
            let base_hits = r.base_max_health.max(1) as f64;
            for extra in &r.random_products_per_hit {
                push_item(
                    &extra.item_id,
                    make_src(extra.quantity as f64 * extra.chance * base_hits),
                );
            }
            for extra in &r.random_products_per_cut {
                push_item(
                    &extra.item_id,
                    make_src(extra.quantity as f64 * extra.chance),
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
            };
            push_item(
                &r.product.item_id,
                make_src(Some(r.product.quantity as f64)),
            );
            let expected_hits = expected_mining_hits_per_break(r.base_product_chance);
            for extra in &r.random_products_per_hit {
                push_item(
                    &extra.item_id,
                    make_src(Some(extra.quantity as f64 * extra.chance * expected_hits)),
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
            let total_weight: f64 = r.random_products.iter().map(|p| p.weight).sum();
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
            };
            for prod in &r.random_products {
                let p_drop = if total_weight > 0.0 {
                    r.fish_chance * (prod.weight / total_weight)
                } else {
                    0.0
                };
                let avg_qty = 0.5 * (prod.min_quantity + prod.max_quantity) as f64;
                push_item(&prod.item_id, make_src(Some(p_drop * avg_qty)));
            }
            for sp in &r.special_products {
                push_item(&sp.item_id, make_src(Some(sp.quantity as f64 * sp.chance)));
            }
            // Guaranteed fish spots still name a junk item in the catalog.
            // The game's fish and reroll bonuses can only shrink this chance.
            if let Some(junk) = &r.junk_item
                && r.fish_chance < 1.0
            {
                push_item(junk, make_src(Some(1.0 - r.fish_chance)));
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
                        expected_quantity_per_action: Some(prod.quantity as f64 * prod.chance),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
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
                        expected_quantity_per_action: Some(prod.quantity as f64 * prod.chance),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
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
                        expected_quantity_per_action: Some(prod.quantity as f64 * prod.chance),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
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
                        expected_quantity_per_action: Some(prod.quantity as f64 * prod.chance),
                        requirements: reqs.clone(),
                        any_of_requirement_groups: Vec::new(),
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
                let expected = scaled_qty * ev.chance;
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
                        },
                    );
                }
            }
        }

        // 8. Alternative Reward Modes (SacrificialAnvil, AstralOfferings)
        for (id, rm) in &catalog.sacrificial_anvil_reward_modes {
            let total_w: f64 = rm.collectables.iter().map(|c| c.weight).sum();
            let total_mode_w =
                rm.bonus_xp_weight + rm.bonus_sale_value_weight + rm.collectable_weight;
            let coll_prob = if total_mode_w > 0.0 {
                rm.collectable_weight / total_mode_w
            } else {
                0.0
            };
            for c in &rm.collectables {
                let p = if total_w > 0.0 {
                    coll_prob * (c.weight / total_w)
                } else {
                    0.0
                };
                let avg = 0.5 * (c.min_quantity + c.max_quantity) as f64;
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
                        requirements: rm.unlock_requirements.clone(),
                        any_of_requirement_groups: Vec::new(),
                    },
                );
            }
        }
        for (id, rm) in &catalog.astral_offerings_reward_modes {
            for r in &rm.rewards {
                let mut reqs = Vec::new();
                append_condition_group(&mut reqs, &rm.unlock_requirements);
                if r.min_level > 1 {
                    append_condition_group(
                        &mut reqs,
                        &[Requirement {
                            is_or: false,
                            kind: RequirementKind::Level {
                                skill_id: "MelvorBase:Beastcrafting".to_string(),
                                level: r.min_level,
                            },
                        }],
                    );
                }
                push_item(
                    &r.item_id,
                    IndexedSource {
                        source_id: format!("reward_mode:MelvorBase:Beastcrafting:{id}"),
                        kind: SourceKind::RewardMode {
                            skill_id: "MelvorBase:Beastcrafting".to_string(),
                            reward_mode_id: id.clone(),
                        },
                        label: format!("Reward Mode: {}", rm.display_name),
                        skill_id: Some("MelvorBase:Beastcrafting".to_string()),
                        expected_quantity_per_action: Some(r.quantity as f64),
                        requirements: reqs,
                        any_of_requirement_groups: Vec::new(),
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
            };
            for p in a.products.iter().chain(a.surveying_products.iter()) {
                push_item(&p.item_id, make_src(p.quantity as f64 * p.chance));
            }
            let total_sp_w: f64 = a.rare_species.iter().map(|s| s.weight).sum();
            for sp_ref in &a.rare_species {
                if let Some(sp) = catalog.hunting_animal_species.get(&sp_ref.species_id) {
                    let sp_prob = if total_sp_w > 0.0 {
                        a.base_rare_species_chance * (sp_ref.weight / total_sp_w)
                    } else {
                        0.0
                    };
                    if sp.requirements.is_empty() {
                        for ep in &sp.extra_products {
                            push_item(
                                &ep.item_id,
                                make_src(sp_prob * ep.chance * ep.quantity as f64),
                            );
                        }
                    } else {
                        let mut sp_reqs = reqs.clone();
                        append_condition_group(&mut sp_reqs, &sp.requirements);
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
                                        sp_prob * ep.chance * ep.quantity as f64,
                                    ),
                                    requirements: sp_reqs.clone(),
                                    any_of_requirement_groups: Vec::new(),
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
                        item.quantity as f64 * timed.chance;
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
                                    prod.quantity as f64 * prod.chance,
                                ),
                                requirements: reqs.clone(),
                                any_of_requirement_groups: Vec::new(),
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
            };
            let add_weighted_table =
                |table: &[crate::WeightedItemDrop],
                 table_chance: f64,
                 push: &mut dyn FnMut(&str, IndexedSource)| {
                    let total_w: f64 = table.iter().map(|d| d.weight).sum();
                    for row in table {
                        let p = if total_w > 0.0 {
                            table_chance * (row.weight / total_w)
                        } else {
                            0.0
                        };
                        let avg = 0.5 * (row.min_quantity + row.max_quantity) as f64;
                        push(&row.item_id, make_src(Some(p * avg)));
                    }
                };
            let stages = r.stages.max(1) as f64;
            add_weighted_table(
                &r.common_drop_table,
                r.base_common_loot_chance * stages,
                &mut push_item,
            );
            add_weighted_table(
                &r.rare_drop_table,
                r.base_rare_loot_chance * stages,
                &mut push_item,
            );
            add_weighted_table(&r.completion_drop_table, 1.0, &mut push_item);
            if let Some(curr) = &r.currency_reward {
                let avg = 0.5 * (curr.min_quantity + curr.max_quantity) as f64;
                push_currency(
                    &curr.currency_id,
                    make_src(Some(r.base_currency_loot_chance * avg * stages)),
                );
            }
        }

        // 12. Astrology Item Events (propagating AstrologyTableEvent chance * weight/total and table.requirements)
        struct AstroEventRoute {
            constellation_id: Option<String>,
            trigger_chance: f64,
            table_reqs: Vec<Requirement>,
        }
        fn collect_astro_item_routes(
            catalog: &GameCatalog,
            event_id: &str,
            constellation_id: Option<&str>,
            inherited_chance: Option<f64>,
            table_reqs: &[Requirement],
            visited: &mut BTreeSet<String>,
            out: &mut HashMap<String, Vec<AstroEventRoute>>,
        ) {
            if !visited.insert(event_id.to_string()) {
                return;
            }
            if let Some(ev) = catalog.astrology_item_events.get(event_id) {
                let trigger_chance = inherited_chance.unwrap_or(ev.chance);
                out.entry(event_id.to_string())
                    .or_default()
                    .push(AstroEventRoute {
                        constellation_id: constellation_id.map(ToOwned::to_owned),
                        trigger_chance,
                        table_reqs: table_reqs.to_vec(),
                    });
            }
            if let Some(table) = catalog.astrology_table_events.get(event_id) {
                let total_w: f64 = table.events.iter().map(|r| r.weight).sum();
                if total_w > 0.0 {
                    let base_chance = inherited_chance.unwrap_or(table.chance);
                    let mut next_reqs = table_reqs.to_vec();
                    append_condition_group(&mut next_reqs, &table.requirements);
                    for row in &table.events {
                        let child_chance = base_chance * (row.weight / total_w);
                        collect_astro_item_routes(
                            catalog,
                            &row.event_id,
                            constellation_id,
                            Some(child_chance),
                            &next_reqs,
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
                collect_astro_item_routes(
                    catalog,
                    global_ev,
                    None,
                    None,
                    &[],
                    &mut visited,
                    &mut astro_routes,
                );
            } else {
                for cid in &all_constellation_ids {
                    let mut visited = BTreeSet::new();
                    collect_astro_item_routes(
                        catalog,
                        global_ev,
                        Some(cid),
                        None,
                        &[],
                        &mut visited,
                        &mut astro_routes,
                    );
                }
            }
        }
        for (cid, c) in &catalog.astrology_constellations {
            for ev_id in &c.events {
                let mut visited = BTreeSet::new();
                collect_astro_item_routes(
                    catalog,
                    ev_id,
                    Some(cid),
                    None,
                    &[],
                    &mut visited,
                    &mut astro_routes,
                );
            }
        }
        for (ev_id, ev) in &catalog.astrology_item_events {
            let mut any_of = Vec::new();
            let mut direct_reqs = ev.requirements.clone();
            let mut best_chance: Option<f64> = None;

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
                        }
                    } else if !route.table_reqs.is_empty() {
                        any_of.push((ev.display_name.clone(), route.table_reqs.clone()));
                    }
                }
                if any_of.len() == 1 && routes.len() == 1 && routes[0].constellation_id.is_none() {
                    let (_, tbl_reqs) = any_of.remove(0);
                    append_condition_group(&mut direct_reqs, &tbl_reqs);
                }
                best_chance = per_constellation_chance.values().copied().reduce(f64::max);
            }

            let effective_chance = best_chance.unwrap_or(ev.chance);
            push_item(
                &ev.item_id,
                IndexedSource {
                    source_id: format!("gather:MelvorBase:Astrology:{ev_id}"),
                    kind: SourceKind::Gathering {
                        skill_id: "MelvorBase:Astrology".to_string(),
                        recipe_id: ev_id.clone(),
                    },
                    label: format!("Astrology Event: {}", ev.display_name),
                    skill_id: Some("MelvorBase:Astrology".to_string()),
                    expected_quantity_per_action: Some(ev.base_quantity as f64 * effective_chance),
                    requirements: direct_reqs,
                    any_of_requirement_groups: any_of,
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
                    let avg = 0.5 * (fi.min_quantity + fi.max_quantity) as f64;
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
                        },
                    );
                }
                for tb in &rewards.item_tables {
                    let total_w: f64 = tb.table.iter().map(|r| r.weight).sum();
                    for row in &tb.table {
                        let p = if total_w > 0.0 {
                            tb.chance * (row.weight / total_w)
                        } else {
                            0.0
                        };
                        let avg = 0.5 * (row.min_quantity + row.max_quantity) as f64;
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
                            },
                        );
                    }
                }
                for fc in &rewards.fixed_currencies {
                    let avg = 0.5 * (fc.min_quantity + fc.max_quantity) as f64;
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
                let avg = 0.5 * (fi.min_quantity + fi.max_quantity) as f64;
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
                    },
                );
            }
            for tb in &dungeon.rewards.item_tables {
                let total_w: f64 = tb.table.iter().map(|r| r.weight).sum();
                for row in &tb.table {
                    let p = if total_w > 0.0 {
                        tb.chance * (row.weight / total_w)
                    } else {
                        0.0
                    };
                    let avg = 0.5 * (row.min_quantity + row.max_quantity) as f64;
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
                        },
                    );
                }
            }
            for fc in &dungeon.rewards.fixed_currencies {
                let avg = 0.5 * (fc.min_quantity + fc.max_quantity) as f64;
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
            };
            for fi in &enemy.drops.fixed_items {
                let avg = 0.5 * (fi.min_quantity + fi.max_quantity) as f64;
                push_item(&fi.item_id, make_src(avg));
            }
            for tb in &enemy.drops.item_tables {
                let total_w: f64 = tb.table.iter().map(|r| r.weight).sum();
                for row in &tb.table {
                    let p = if total_w > 0.0 {
                        tb.chance * (row.weight / total_w)
                    } else {
                        0.0
                    };
                    let avg = 0.5 * (row.min_quantity + row.max_quantity) as f64;
                    push_item(&row.item_id, make_src(p * avg));
                }
            }
            for fc in &enemy.drops.fixed_currencies {
                let avg = 0.5 * (fc.min_quantity + fc.max_quantity) as f64;
                push_currency(&fc.currency_id, make_src(avg));
            }
        }

        // 16. Shop Purchases
        for (id, shop) in &catalog.shop_purchases {
            let reqs = catalog.effective_shop_purchase_requirements(shop);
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
                };
                for always in &openable.always_drops {
                    push_item(&always.item_id, make_src(always.quantity as f64));
                }
                let total_w: f64 = openable.drop_table.iter().map(|d| d.weight).sum();
                for row in &openable.drop_table {
                    let p = if total_w > 0.0 {
                        row.weight / total_w
                    } else {
                        0.0
                    };
                    let avg = 0.5 * (row.min_quantity + row.max_quantity) as f64;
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
                    requirements: master.unlock_requirements.clone(),
                    any_of_requirement_groups: Vec::new(),
                },
            );
        }

        Self {
            live_items,
            live_currencies,
            item_sources,
            currency_sources,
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
            for src in indexed {
                let status = self.evaluate_source(src, profile);
                if preview_locked || status.is_unlocked() {
                    results.push(CandidateSource {
                        source_id: src.source_id.clone(),
                        kind: src.kind.clone(),
                        label: src.label.clone(),
                        skill_id: src.skill_id.clone(),
                        expected_quantity_per_action: src.expected_quantity_per_action,
                        status,
                    });
                }
            }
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
            for src in indexed {
                let status = self.evaluate_source(src, profile);
                if preview_locked || status.is_unlocked() {
                    results.push(CandidateSource {
                        source_id: src.source_id.clone(),
                        kind: src.kind.clone(),
                        label: src.label.clone(),
                        skill_id: src.skill_id.clone(),
                        expected_quantity_per_action: src.expected_quantity_per_action,
                        status,
                    });
                }
            }
        }
        results
    }

    fn evaluate_source(&self, src: &IndexedSource, profile: &PlayerProfile) -> RequirementStatus {
        // Quest access permits starting the work. Only the game's completed,
        // unclaimed state permits collecting its bundle. Requirements used
        // to start the quest no longer apply once its steps are finished.
        if let SourceKind::QuestReward { quest_id } = &src.kind {
            let claimed = profile.has_completed_quest(quest_id);
            if !claimed && profile.claimable_quests.contains(quest_id) {
                return RequirementStatus::Unlocked;
            }
            return RequirementStatus::Locked(vec![UnmetRequirement {
                kind: "QuestReward".into(),
                description: if claimed {
                    "Quest reward already claimed".into()
                } else {
                    "Finish all quest steps to claim this reward".into()
                },
                target_id: Some(quest_id.clone()),
                required: None,
                current: None,
            }]);
        }
        if let SourceKind::MasteryGuildReward { bonus_id, .. } = &src.kind
            && profile.mastery_guild_bonuses.contains(bonus_id)
        {
            return RequirementStatus::Locked(vec![UnmetRequirement {
                kind: "MasteryGuildReward".into(),
                description: "Mastery reward already received".into(),
                target_id: Some(bonus_id.clone()),
                required: None,
                current: None,
            }]);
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
            RequirementStatus::Unlocked
        } else {
            RequirementStatus::Locked(unmet)
        }
    }
}
