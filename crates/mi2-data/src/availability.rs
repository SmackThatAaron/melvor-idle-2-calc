use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::raw::extract_entity_config_ids;
use crate::requirements::{RequirementKind, has_impossible_level};
use crate::{ArtisanRecipe, ChanceItemQty, DropPool, GameCatalog, ItemQty, WeightedItemDrop};

fn positive_f64(v: f64) -> bool {
    v.is_finite() && v > 0.0
}

fn chance_item_reachable(p: &ChanceItemQty) -> bool {
    positive_f64(p.chance) && p.quantity > 0
}

fn weighted_drop_reachable(d: &WeightedItemDrop) -> bool {
    positive_f64(d.weight) && d.min_quantity.max(d.max_quantity) > 0
}

fn item_qty_reachable(i: &ItemQty) -> bool {
    i.quantity > 0
}

fn reachable_drop_pool_items(pool: &DropPool) -> Vec<String> {
    let mut out: Vec<String> = pool
        .fixed_items
        .iter()
        .filter(|i| i.min_quantity.max(i.max_quantity) > 0)
        .map(|i| i.item_id.clone())
        .collect();
    for tb in &pool.item_tables {
        if !positive_f64(tb.chance) {
            continue;
        }
        out.extend(
            tb.table
                .iter()
                .filter(|d| weighted_drop_reachable(d))
                .map(|d| d.item_id.clone()),
        );
    }
    out
}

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

/// Explicitly hard-disabled IDs verified from `GamesByMalcs.Melvor2.dll` (`docs/formula-spec.md` §8).
pub const DISABLED_SHOP_PURCHASES: &[&str] = &["MelvorBase:UnlockBonfire"];
pub const DISABLED_EQUIPMENT_SLOTS: &[&str] = &["MelvorBase:RingSlot2"];
pub const DISABLED_PRAYER_SLOTS: &[&str] = &["MelvorBase:UniqueCombatSlot"];
pub const DISABLED_FARMING_CATEGORIES: &[&str] = &["MelvorBase:Distillery"];

/// Summary statistics recorded by the Tier-1 availability gate.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tier1FilterStats {
    pub raw_items: usize,
    pub live_items: usize,
    pub stripped_items: Vec<String>,
    pub reachability_iterations: usize,
    pub raw_bonfires: usize,
    pub live_bonfires: usize,
    pub raw_shop_purchases: usize,
    pub live_shop_purchases: usize,
    pub raw_enemies: usize,
    pub live_enemies: usize,
    pub raw_combat_areas: usize,
    pub live_combat_areas: usize,
    pub raw_dungeons: usize,
    pub live_dungeons: usize,
    pub raw_quests: usize,
    pub live_quests: usize,
    pub raw_pets: usize,
    pub live_pets: usize,
    pub raw_imbuements: usize,
    pub live_imbuements: usize,
    pub raw_artisan_recipes: usize,
    pub live_artisan_recipes: usize,
    pub raw_equipment_slots: usize,
    pub live_equipment_slots: usize,
    pub raw_prayer_slots: usize,
    pub live_prayer_slots: usize,
    pub raw_farming_categories: usize,
    pub live_farming_categories: usize,
}

/// Applies the strict Tier-1 Availability Gate in place on a normalized [`GameCatalog`].
///
/// Always hard-strips:
/// 1. All `FiremakingBonfire` entries and `ShopPurchase:UnlockBonfire`
/// 2. All DLL-verified disabled / impossible-level (`> 99`) features (`RingSlot2`, `UniqueCombatSlot`, `Distillery`, etc.)
/// 3. Objects unreferenced by live `EntityConfig` registries (and transitive closures)
/// 4. Items unreachable via fixed-point obtainability from live acquisition roots
///
/// Preserves live Early Access objects (e.g. `AutoEat2`, `AutoEat3`, `FishingRecipe`,
/// `AgilityObstacle`, `CombatArea`, `Dungeon`) even when their icon path is `missing_artwork.png`.
pub fn apply_tier1_availability_gate(
    catalog: &mut GameCatalog,
    entity_config: &HashMap<String, HashMap<String, serde_json::Value>>,
) {
    let mut stats = Tier1FilterStats {
        raw_items: catalog.items.len(),
        raw_bonfires: catalog.firemaking_bonfires.len(),
        raw_shop_purchases: catalog.shop_purchases.len(),
        raw_enemies: catalog.enemies.len(),
        raw_combat_areas: catalog.combat_areas.len(),
        raw_dungeons: catalog.dungeons.len(),
        raw_quests: catalog.quests.len(),
        raw_pets: catalog.pets.len(),
        raw_imbuements: catalog.imbuements.len(),
        raw_artisan_recipes: catalog.artisan_recipes.len(),
        raw_equipment_slots: catalog.equipment_slots.len(),
        raw_prayer_slots: catalog.prayer_slots.len(),
        raw_farming_categories: catalog.farming_categories.len(),
        ..Tier1FilterStats::default()
    };

    // 1. Always strip FiremakingBonfire completely (BonfireUnlocked is permanently false in v0.11.9).
    catalog.firemaking_bonfires.clear();
    stats.live_bonfires = 0;

    // Strip impossible-level (> 99) entries on skills, recipe categories/subcategories,
    // and item capabilities (Equipment, Toolbelt, Openable) unconditionally before reachability.
    // Record stripped parent category IDs so child entries referencing an impossible parent are pruned.
    catalog
        .skills
        .retain(|_, s| !has_impossible_level(&s.requirements));

    let mut impossible_recipe_categories = HashSet::new();
    catalog.recipe_categories.retain(|id, c| {
        let keep = !has_impossible_level(&c.requirements)
            && !has_impossible_level(&c.display_requirements);
        if !keep {
            impossible_recipe_categories.insert(id.clone());
        }
        keep
    });
    let mut impossible_recipe_subcategories = HashSet::new();
    catalog.recipe_subcategories.retain(|id, c| {
        let keep = !has_impossible_level(&c.requirements)
            && !has_impossible_level(&c.display_requirements);
        if !keep {
            impossible_recipe_subcategories.insert(id.clone());
        }
        keep
    });
    let mut impossible_wc_categories = HashSet::new();
    catalog.woodcutting_recipe_categories.retain(|id, c| {
        let keep = !has_impossible_level(&c.requirements)
            && !has_impossible_level(&c.display_requirements);
        if !keep {
            impossible_wc_categories.insert(id.clone());
        }
        keep
    });
    let mut impossible_mining_categories = HashSet::new();
    catalog.mining_recipe_categories.retain(|id, c| {
        let keep = !has_impossible_level(&c.requirements)
            && !has_impossible_level(&c.display_requirements);
        if !keep {
            impossible_mining_categories.insert(id.clone());
        }
        keep
    });
    let mut impossible_mill_categories = HashSet::new();
    catalog.farming_mill_categories.retain(|id, c| {
        let keep = !has_impossible_level(&c.requirements)
            && !has_impossible_level(&c.display_requirements);
        if !keep {
            impossible_mill_categories.insert(id.clone());
        }
        keep
    });
    let mut impossible_ranching_categories = HashSet::new();
    catalog.ranching_categories.retain(|id, c| {
        let keep = !has_impossible_level(&c.requirements)
            && !has_impossible_level(&c.display_requirements);
        if !keep {
            impossible_ranching_categories.insert(id.clone());
        }
        keep
    });
    let mut impossible_herblore_potion_groups = HashSet::new();
    catalog.herblore_potion_groups.retain(|id, g| {
        let keep = !has_impossible_level(&g.requirements)
            && !has_impossible_level(&g.display_requirements)
            && !g
                .category
                .as_ref()
                .is_some_and(|cat| impossible_recipe_categories.contains(cat));
        if !keep {
            impossible_herblore_potion_groups.insert(id.clone());
        }
        keep
    });
    for item in catalog.items.values_mut() {
        if item
            .capabilities
            .openable
            .as_ref()
            .is_some_and(|op| has_impossible_level(&op.requirements))
        {
            item.capabilities.openable = None;
        }
        if item
            .capabilities
            .equipment
            .as_ref()
            .is_some_and(|eq| has_impossible_level(&eq.requirements))
        {
            item.capabilities.equipment = None;
        }
        if item
            .capabilities
            .toolbelt
            .as_ref()
            .is_some_and(|tb| has_impossible_level(&tb.requirements))
        {
            item.capabilities.toolbelt = None;
        }
    }

    let ec_set = |entity: &str, field: &str| -> HashSet<String> {
        extract_entity_config_ids(entity_config, entity, field)
            .into_iter()
            .collect()
    };

    let ec_union_field = |field: &str| -> HashSet<String> {
        let mut out = HashSet::new();
        for entity_id in entity_config.keys() {
            for id in extract_entity_config_ids(entity_config, entity_id, field) {
                out.insert(id);
            }
        }
        out
    };

    // Helper: filter a BTreeMap by EntityConfig set (if EC has that section populated) + predicate.
    fn retain_by_ec<T>(
        map: &mut BTreeMap<String, T>,
        ec_ids: &HashSet<String>,
        ec_section_present: bool,
        mut keep: impl FnMut(&str, &T) -> bool,
    ) {
        map.retain(|id, val| {
            let in_ec = !ec_section_present || ec_ids.contains(id);
            in_ec && keep(id, val)
        });
    }

    // 2. Equipment & Prayer slots (strip RingSlot2, UniqueCombatSlot, Level > 99, unattached).
    let combat_present = entity_config.contains_key("MelvorBase:Combat");
    let equip_slot_ec = ec_set("MelvorBase:Combat", "EquipmentSlots");
    retain_by_ec(
        &mut catalog.equipment_slots,
        &equip_slot_ec,
        combat_present && !equip_slot_ec.is_empty(),
        |id, slot| {
            !DISABLED_EQUIPMENT_SLOTS.contains(&id)
                && !has_impossible_level(&slot.unlock_requirements)
        },
    );

    let prayer_slot_ec = ec_set("MelvorBase:Combat", "PrayerSlots");
    retain_by_ec(
        &mut catalog.prayer_slots,
        &prayer_slot_ec,
        combat_present && !prayer_slot_ec.is_empty(),
        |id, slot| {
            !DISABLED_PRAYER_SLOTS.contains(&id) && !has_impossible_level(&slot.unlock_requirements)
        },
    );

    let loadout_ec = ec_set("MelvorBase:Combat", "LoadoutSlots");
    retain_by_ec(
        &mut catalog.loadout_slots,
        &loadout_ec,
        combat_present && !loadout_ec.is_empty(),
        |_, slot| !has_impossible_level(&slot.unlock_requirements),
    );

    // 3. Toolbelt slots, Pets, Mastery Guild across all skills.
    let toolbelt_ec = ec_union_field("ToolbeltSlots");
    retain_by_ec(
        &mut catalog.toolbelt_slots,
        &toolbelt_ec,
        !toolbelt_ec.is_empty(),
        |_, slot| !has_impossible_level(&slot.unlock_requirements),
    );

    let pets_ec = ec_union_field("Pets");
    retain_by_ec(&mut catalog.pets, &pets_ec, !pets_ec.is_empty(), |_, _| {
        true
    });
    catalog
        .pet_xp_triggers
        .retain(|id, _| catalog.pets.contains_key(id));

    let mut impossible_mg_categories = HashSet::new();
    catalog.mastery_guild_categories.retain(|id, c| {
        let keep = !has_impossible_level(&c.requirements)
            && !has_impossible_level(&c.display_requirements);
        if !keep {
            impossible_mg_categories.insert(id.clone());
        }
        keep
    });
    let mg_cats_ec = ec_union_field("MasteryGuildCategories");
    retain_by_ec(
        &mut catalog.mastery_guild_categories,
        &mg_cats_ec,
        !mg_cats_ec.is_empty(),
        |_, c| {
            !has_impossible_level(&c.requirements) && !has_impossible_level(&c.display_requirements)
        },
    );

    let mg_ranks_ec = ec_union_field("MasteryGuildRanks");
    retain_by_ec(
        &mut catalog.mastery_guild_ranks,
        &mg_ranks_ec,
        !mg_ranks_ec.is_empty(),
        |_, _| true,
    );

    let mg_bonuses_ec = ec_union_field("MasteryGuildBonuses");
    retain_by_ec(
        &mut catalog.mastery_guild_bonuses,
        &mg_bonuses_ec,
        !mg_bonuses_ec.is_empty(),
        |_, b| !has_impossible_level(&b.requirements),
    );

    let mg_tasks_ec = ec_union_field("MasteryGuildTasks");
    retain_by_ec(
        &mut catalog.mastery_guild_tasks,
        &mg_tasks_ec,
        !mg_tasks_ec.is_empty(),
        |_, t| !impossible_mg_categories.contains(&t.category),
    );

    catalog
        .mastery_guild_triggers
        .retain(|id, _| catalog.mastery_guild_tasks.contains_key(id));

    // 4. Gathering & Artisan skills.
    let wc_present = entity_config.contains_key("MelvorBase:Woodcutting");
    let wc_ec = ec_set("MelvorBase:Woodcutting", "Recipes");
    retain_by_ec(
        &mut catalog.woodcutting_recipes,
        &wc_ec,
        wc_present,
        |_, r| {
            !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
                && !r
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_wc_categories.contains(c))
                && !r
                    .subcategory
                    .as_ref()
                    .is_some_and(|s| impossible_recipe_subcategories.contains(s))
        },
    );
    let mut wc_cats_ec = ec_set("MelvorBase:Woodcutting", "Categories");
    let wc_cats_present = wc_present && !wc_cats_ec.is_empty();
    for r in catalog.woodcutting_recipes.values() {
        if let Some(cat) = &r.category {
            wc_cats_ec.insert(cat.clone());
        }
    }
    retain_by_ec(
        &mut catalog.woodcutting_recipe_categories,
        &wc_cats_ec,
        wc_cats_present,
        |_, c| {
            !has_impossible_level(&c.requirements) && !has_impossible_level(&c.display_requirements)
        },
    );

    let overgrowth_ec = ec_set("MelvorBase:Woodcutting", "OvergrowthEffects");
    retain_by_ec(
        &mut catalog.overgrowth_effects,
        &overgrowth_ec,
        wc_present && !overgrowth_ec.is_empty(),
        |_, _| true,
    );

    let mining_present = entity_config.contains_key("MelvorBase:Mining");
    let mining_ec = ec_set("MelvorBase:Mining", "Recipes");
    retain_by_ec(
        &mut catalog.mining_recipes,
        &mining_ec,
        mining_present,
        |_, r| {
            !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
                && !r
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_mining_categories.contains(c))
                && !r
                    .subcategory
                    .as_ref()
                    .is_some_and(|s| impossible_recipe_subcategories.contains(s))
        },
    );
    let mut mining_cats_ec = ec_set("MelvorBase:Mining", "Categories");
    let mining_cats_present = mining_present && !mining_cats_ec.is_empty();
    for r in catalog.mining_recipes.values() {
        if let Some(cat) = &r.category {
            mining_cats_ec.insert(cat.clone());
        }
    }
    retain_by_ec(
        &mut catalog.mining_recipe_categories,
        &mining_cats_ec,
        mining_cats_present,
        |_, c| {
            !has_impossible_level(&c.requirements) && !has_impossible_level(&c.display_requirements)
        },
    );

    let had_fishing_locations = !catalog.fishing_locations.is_empty();
    let fishing_loc_ec = ec_set("MelvorBase:Fishing", "Locations");
    retain_by_ec(
        &mut catalog.fishing_locations,
        &fishing_loc_ec,
        entity_config.contains_key("MelvorBase:Fishing") && !fishing_loc_ec.is_empty(),
        |_, l| {
            !has_impossible_level(&l.requirements) && !has_impossible_level(&l.display_requirements)
        },
    );
    let fishing_ec = ec_set("MelvorBase:Fishing", "Recipes");
    let live_fishing_locs: HashSet<String> = catalog.fishing_locations.keys().cloned().collect();
    retain_by_ec(
        &mut catalog.fishing_recipes,
        &fishing_ec,
        entity_config.contains_key("MelvorBase:Fishing"),
        |_, r| {
            (!had_fishing_locations || live_fishing_locs.contains(&r.location))
                && !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
                && !r
                    .subcategory
                    .as_ref()
                    .is_some_and(|s| impossible_recipe_subcategories.contains(s))
        },
    );

    let mut artisan_ec = HashSet::new();
    let mut artisan_entity_present = false;
    for skill in [
        "MelvorBase:Smithing",
        "MelvorBase:Fletching",
        "MelvorBase:Crafting",
        "MelvorBase:Runecrafting",
        "MelvorBase:Beastcrafting",
    ] {
        if entity_config.contains_key(skill) {
            artisan_entity_present = true;
            artisan_ec.extend(ec_set(skill, "Recipes"));
        }
    }
    retain_by_ec(
        &mut catalog.artisan_recipes,
        &artisan_ec,
        artisan_entity_present,
        |_, r| {
            !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
                && !r
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_recipe_categories.contains(c))
                && !r
                    .subcategory
                    .as_ref()
                    .is_some_and(|s| impossible_recipe_subcategories.contains(s))
        },
    );

    let cooking_ec = ec_set("MelvorBase:Cooking", "Recipes");
    retain_by_ec(
        &mut catalog.cooking_recipes,
        &cooking_ec,
        entity_config.contains_key("MelvorBase:Cooking"),
        |_, r| {
            !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
                && !r
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_recipe_categories.contains(c))
                && !r
                    .subcategory
                    .as_ref()
                    .is_some_and(|s| impossible_recipe_subcategories.contains(s))
        },
    );

    let herblore_ec = ec_set("MelvorBase:Herblore", "Recipes");
    retain_by_ec(
        &mut catalog.herblore_recipes,
        &herblore_ec,
        entity_config.contains_key("MelvorBase:Herblore"),
        |_, r| {
            !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
                && !r
                    .potion_group
                    .as_ref()
                    .is_some_and(|g| impossible_herblore_potion_groups.contains(g))
                && !r
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_recipe_categories.contains(c))
                && !r
                    .subcategory
                    .as_ref()
                    .is_some_and(|s| impossible_recipe_subcategories.contains(s))
        },
    );
    let mut herb_groups_ec = ec_set("MelvorBase:Herblore", "PotionGroups");
    let herb_groups_present =
        entity_config.contains_key("MelvorBase:Herblore") && !herb_groups_ec.is_empty();
    for r in catalog.herblore_recipes.values() {
        if let Some(group_id) = &r.potion_group {
            herb_groups_ec.insert(group_id.clone());
        }
    }
    retain_by_ec(
        &mut catalog.herblore_potion_groups,
        &herb_groups_ec,
        herb_groups_present,
        |_, g| {
            !has_impossible_level(&g.requirements)
                && !has_impossible_level(&g.display_requirements)
                && !g
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_recipe_categories.contains(c))
        },
    );

    let fm_ec = ec_set("MelvorBase:Firemaking", "Recipes");
    retain_by_ec(
        &mut catalog.firemaking_recipes,
        &fm_ec,
        entity_config.contains_key("MelvorBase:Firemaking"),
        |_, r| {
            !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
                && !r
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_recipe_categories.contains(c))
                && !r
                    .subcategory
                    .as_ref()
                    .is_some_and(|s| impossible_recipe_subcategories.contains(s))
        },
    );
    let fm_events_ec = ec_set("MelvorBase:Firemaking", "Events");
    retain_by_ec(
        &mut catalog.firemaking_events,
        &fm_events_ec,
        entity_config.contains_key("MelvorBase:Firemaking") && !fm_events_ec.is_empty(),
        |_, e| {
            !has_impossible_level(&e.requirements)
                && !e
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_recipe_categories.contains(c))
        },
    );

    let reward_modes_ec = ec_union_field("RewardModes");
    retain_by_ec(
        &mut catalog.sacrificial_anvil_reward_modes,
        &reward_modes_ec,
        !reward_modes_ec.is_empty(),
        |_, m| !has_impossible_level(&m.unlock_requirements),
    );
    retain_by_ec(
        &mut catalog.astral_offerings_reward_modes,
        &reward_modes_ec,
        !reward_modes_ec.is_empty(),
        |_, m| !has_impossible_level(&m.unlock_requirements),
    );

    // 5. Hunting.
    let hunting_present = entity_config.contains_key("MelvorBase:Hunting");
    let had_hunting_locations = !catalog.hunting_locations.is_empty();
    let hunt_loc_ec = ec_set("MelvorBase:Hunting", "Locations");
    retain_by_ec(
        &mut catalog.hunting_locations,
        &hunt_loc_ec,
        hunting_present && !hunt_loc_ec.is_empty(),
        |_, l| {
            !has_impossible_level(&l.requirements) && !has_impossible_level(&l.display_requirements)
        },
    );
    let hunt_animals_ec = ec_set("MelvorBase:Hunting", "Animals");
    let live_hunting_locs: HashSet<String> = catalog.hunting_locations.keys().cloned().collect();
    retain_by_ec(
        &mut catalog.hunting_animals,
        &hunt_animals_ec,
        hunting_present,
        |_, a| {
            (!had_hunting_locations || live_hunting_locs.contains(&a.location))
                && !has_impossible_level(&a.requirements)
                && !has_impossible_level(&a.display_requirements)
        },
    );
    let live_species: HashSet<String> = catalog
        .hunting_animals
        .values()
        .flat_map(|a| a.rare_species.iter().map(|s| s.species_id.clone()))
        .collect();
    catalog.hunting_animal_species.retain(|id, sp| {
        (!hunting_present || live_species.contains(id)) && !has_impossible_level(&sp.requirements)
    });
    let hunt_journal_ec = ec_set("MelvorBase:Hunting", "JournalLevelBonuses");
    retain_by_ec(
        &mut catalog.hunting_journal_bonuses,
        &hunt_journal_ec,
        hunting_present && !hunt_journal_ec.is_empty(),
        |_, _| true,
    );
    let mut hunt_traps_ec = ec_set("MelvorBase:Hunting", "TrapTypes");
    let hunt_traps_present = hunting_present && !hunt_traps_ec.is_empty();
    for a in catalog.hunting_animals.values() {
        if let Some(trap_id) = &a.trap_type {
            hunt_traps_ec.insert(trap_id.clone());
        }
    }
    retain_by_ec(
        &mut catalog.hunting_trap_types,
        &hunt_traps_ec,
        hunt_traps_present,
        |_, _| true,
    );
    let hunt_tools_ec = ec_set("MelvorBase:Hunting", "Tools");
    retain_by_ec(
        &mut catalog.hunting_tools,
        &hunt_tools_ec,
        hunting_present && !hunt_tools_ec.is_empty(),
        |_, _| true,
    );

    // 6. Agility (Courses -> transitive Paths -> Obstacles).
    let agility_present = entity_config.contains_key("MelvorBase:Agility");
    let had_agility_locations = !catalog.agility_locations.is_empty();
    let ag_loc_ec = ec_set("MelvorBase:Agility", "Locations");
    retain_by_ec(
        &mut catalog.agility_locations,
        &ag_loc_ec,
        agility_present && !ag_loc_ec.is_empty(),
        |_, l| {
            !has_impossible_level(&l.requirements) && !has_impossible_level(&l.display_requirements)
        },
    );
    let ag_tech_ec = ec_set("MelvorBase:Agility", "Techniques");
    retain_by_ec(
        &mut catalog.agility_techniques,
        &ag_tech_ec,
        agility_present && !ag_tech_ec.is_empty(),
        |_, t| !has_impossible_level(&t.unlock_requirements),
    );
    let ag_courses_ec = ec_set("MelvorBase:Agility", "Courses");
    let live_agility_locs: HashSet<String> = catalog.agility_locations.keys().cloned().collect();
    retain_by_ec(
        &mut catalog.agility_courses,
        &ag_courses_ec,
        agility_present,
        |_, c| {
            (!had_agility_locations || live_agility_locs.contains(&c.location))
                && !has_impossible_level(&c.requirements)
                && !has_impossible_level(&c.display_requirements)
        },
    );
    if agility_present {
        let live_paths: HashSet<String> = catalog
            .agility_courses
            .values()
            .flat_map(|c| c.paths.iter().cloned())
            .collect();
        catalog
            .agility_course_paths
            .retain(|id, _| live_paths.contains(id));

        let mut live_obstacles: HashSet<String> = ec_set("MelvorBase:Agility", "Obstacles");
        for path in catalog.agility_course_paths.values() {
            live_obstacles.extend(path.obstacles.iter().cloned());
        }
        catalog
            .agility_obstacles
            .retain(|id, _| live_obstacles.contains(id));
    }

    // 7. Thieving.
    let thieving_present = entity_config.contains_key("MelvorBase:Thieving");
    let had_thieving_locations = !catalog.thieving_locations.is_empty();
    let thieving_loc_ec = ec_set("MelvorBase:Thieving", "Categories");
    retain_by_ec(
        &mut catalog.thieving_locations,
        &thieving_loc_ec,
        thieving_present && !thieving_loc_ec.is_empty(),
        |_, l| {
            !has_impossible_level(&l.requirements) && !has_impossible_level(&l.display_requirements)
        },
    );
    let thieving_ec = ec_set("MelvorBase:Thieving", "Recipes");
    let live_thieving_locs: HashSet<String> = catalog.thieving_locations.keys().cloned().collect();
    retain_by_ec(
        &mut catalog.thieving_recipes,
        &thieving_ec,
        thieving_present,
        |_, r| {
            (!had_thieving_locations || live_thieving_locs.contains(&r.category))
                && !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.access_requirements)
                && !has_impossible_level(&r.display_requirements)
        },
    );
    if thieving_present {
        let live_distractions: HashSet<String> = catalog
            .thieving_locations
            .values()
            .flat_map(|l| l.available_distractions.iter().cloned())
            .collect();
        if !live_distractions.is_empty() {
            catalog
                .thieving_distractions
                .retain(|id, _| live_distractions.contains(id));
        }
        let live_heists: HashSet<String> = catalog
            .thieving_recipes
            .values()
            .flat_map(|r| r.heist_bonuses.iter().cloned())
            .collect();
        if !live_heists.is_empty() {
            catalog
                .thieving_heist_bonuses
                .retain(|id, _| live_heists.contains(id));
        }
    }
    catalog
        .thieving_distractions
        .retain(|_, d| !has_impossible_level(&d.requirements));
    catalog
        .thieving_heist_bonuses
        .retain(|_, h| !has_impossible_level(&h.requirements));

    // 8. Astrology (strip impossible-level entries BEFORE transitive BFS).
    let astro_present = entity_config.contains_key("MelvorBase:Astrology");
    let astro_const_ec = ec_set("MelvorBase:Astrology", "Constellations");
    retain_by_ec(
        &mut catalog.astrology_constellations,
        &astro_const_ec,
        astro_present,
        |_, c| {
            !has_impossible_level(&c.requirements)
                && !has_impossible_level(&c.secondary_requirements)
                && !has_impossible_level(&c.display_requirements)
                && !c
                    .category
                    .as_ref()
                    .is_some_and(|cat| impossible_recipe_categories.contains(cat))
        },
    );
    catalog
        .astrology_nodes
        .retain(|_, n| !has_impossible_level(&n.unlock_requirements));
    catalog
        .astrology_observation_events
        .retain(|_, e| !has_impossible_level(&e.requirements));
    catalog
        .astrology_table_events
        .retain(|_, e| !has_impossible_level(&e.requirements));
    catalog
        .astrology_item_events
        .retain(|_, e| !has_impossible_level(&e.requirements));
    catalog
        .astrology_bonuses_events
        .retain(|_, e| !has_impossible_level(&e.requirements));
    if astro_present {
        let mut live_nodes = HashSet::new();
        let mut live_stars = HashSet::new();
        let mut event_queue: Vec<String> = catalog.astrology_global_events.clone();
        for c in catalog.astrology_constellations.values() {
            live_nodes.extend(c.minor_nodes.iter().cloned());
            live_nodes.extend(c.major_nodes.iter().cloned());
            live_stars.extend(c.star_nodes.iter().cloned());
            event_queue.extend(c.events.iter().cloned());
        }
        catalog
            .astrology_nodes
            .retain(|id, _| live_nodes.contains(id));
        catalog
            .astrology_star_nodes
            .retain(|id, _| live_stars.contains(id));

        let mut live_events = HashSet::new();
        while let Some(eid) = event_queue.pop() {
            if !live_events.insert(eid.clone()) {
                continue;
            }
            if let Some(table) = catalog.astrology_table_events.get(&eid) {
                for row in &table.events {
                    event_queue.push(row.event_id.clone());
                }
            }
        }
        catalog
            .astrology_observation_events
            .retain(|id, _| live_events.contains(id));
        catalog
            .astrology_table_events
            .retain(|id, _| live_events.contains(id));
        catalog
            .astrology_item_events
            .retain(|id, _| live_events.contains(id));
        catalog
            .astrology_bonuses_events
            .retain(|id, _| live_events.contains(id));
    }

    // Filter shared `recipe_categories` by EntityConfig `Categories` unioned with categories
    // referenced by live recipes and constellations (strips unattached categories while keeping
    // `MelvorBase:Constellations`).
    let mut recipe_cats_ec = ec_union_field("Categories");
    let recipe_cats_present = !recipe_cats_ec.is_empty();
    for r in catalog.artisan_recipes.values() {
        if let Some(cat) = &r.category {
            recipe_cats_ec.insert(cat.clone());
        }
    }
    for r in catalog.cooking_recipes.values() {
        if let Some(cat) = &r.category {
            recipe_cats_ec.insert(cat.clone());
        }
    }
    for r in catalog.herblore_recipes.values() {
        if let Some(cat) = &r.category {
            recipe_cats_ec.insert(cat.clone());
        }
    }
    for g in catalog.herblore_potion_groups.values() {
        if let Some(cat) = &g.category {
            recipe_cats_ec.insert(cat.clone());
        }
    }
    for r in catalog.firemaking_recipes.values() {
        if let Some(cat) = &r.category {
            recipe_cats_ec.insert(cat.clone());
        }
    }
    for c in catalog.astrology_constellations.values() {
        if let Some(cat) = &c.category {
            recipe_cats_ec.insert(cat.clone());
        }
    }
    retain_by_ec(
        &mut catalog.recipe_categories,
        &recipe_cats_ec,
        recipe_cats_present,
        |_, c| {
            !has_impossible_level(&c.requirements) && !has_impossible_level(&c.display_requirements)
        },
    );

    // 9. Farming & Grain Mill (strip Distillery + unattached).
    let farming_present = entity_config.contains_key("MelvorBase:Farming");
    let had_farming_categories = !catalog.farming_categories.is_empty();
    let farm_cat_ec = ec_set("MelvorBase:Farming", "Categories");
    retain_by_ec(
        &mut catalog.farming_categories,
        &farm_cat_ec,
        farming_present && !farm_cat_ec.is_empty(),
        |id, c| {
            !DISABLED_FARMING_CATEGORIES.contains(&id)
                && !has_impossible_level(&c.requirements)
                && !has_impossible_level(&c.display_requirements)
        },
    );
    let farm_plots_ec = ec_set("MelvorBase:Farming", "Plots");
    let live_farm_cats: HashSet<String> = catalog.farming_categories.keys().cloned().collect();
    retain_by_ec(
        &mut catalog.farming_plots,
        &farm_plots_ec,
        farming_present && !farm_plots_ec.is_empty(),
        |_, p| {
            !DISABLED_FARMING_CATEGORIES.contains(&p.category.as_str())
                && (!had_farming_categories || live_farm_cats.contains(&p.category))
                && !has_impossible_level(&p.requirements)
                && !has_impossible_level(&p.display_requirements)
        },
    );
    let farm_recipes_ec = ec_set("MelvorBase:Farming", "Recipes");
    retain_by_ec(
        &mut catalog.farming_recipes,
        &farm_recipes_ec,
        farming_present,
        |_, r| {
            !DISABLED_FARMING_CATEGORIES.contains(&r.category.as_str())
                && (!had_farming_categories || live_farm_cats.contains(&r.category))
                && !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
        },
    );
    let mill_ec = ec_set("MelvorBase:Farming", "GrainMill");
    retain_by_ec(
        &mut catalog.grain_mills,
        &mill_ec,
        farming_present && !mill_ec.is_empty(),
        |_, m| !has_impossible_level(&m.requirements),
    );
    let mill_recipes_ec = ec_set("MelvorBase:Farming", "GrainMillRecipes");
    retain_by_ec(
        &mut catalog.grain_mill_recipes,
        &mill_recipes_ec,
        farming_present && !mill_recipes_ec.is_empty(),
        |_, r| {
            !has_impossible_level(&r.requirements)
                && !has_impossible_level(&r.display_requirements)
                && !r
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_mill_categories.contains(c))
        },
    );
    let mut mill_cats_ec = ec_set("MelvorBase:Farming", "MillCategories");
    let mill_cats_present = farming_present && !mill_cats_ec.is_empty();
    for r in catalog.grain_mill_recipes.values() {
        if let Some(cat) = &r.category {
            mill_cats_ec.insert(cat.clone());
        }
    }
    retain_by_ec(
        &mut catalog.farming_mill_categories,
        &mill_cats_ec,
        mill_cats_present,
        |_, c| {
            !has_impossible_level(&c.requirements) && !has_impossible_level(&c.display_requirements)
        },
    );

    // 10. Ranching (strip impossible-level entries BEFORE transitive enclosure upgrade BFS).
    let ranch_present = entity_config.contains_key("MelvorBase:Ranching");
    let ranch_lands_ec = ec_set("MelvorBase:Ranching", "Land");
    retain_by_ec(
        &mut catalog.ranching_lands,
        &ranch_lands_ec,
        ranch_present && !ranch_lands_ec.is_empty(),
        |_, l| {
            !has_impossible_level(&l.requirements) && !has_impossible_level(&l.display_requirements)
        },
    );
    catalog.ranching_enclosures.retain(|_, e| {
        !has_impossible_level(&e.requirements)
            && !has_impossible_level(&e.display_requirements)
            && !e
                .category
                .as_ref()
                .is_some_and(|c| impossible_ranching_categories.contains(c))
    });
    if ranch_present {
        let base_enclosures = ec_set("MelvorBase:Ranching", "Enclosures");
        if !base_enclosures.is_empty() {
            let mut reachable_enc = HashSet::new();
            let mut queue: Vec<String> = base_enclosures.into_iter().collect();
            while let Some(enc_id) = queue.pop() {
                if !catalog.ranching_enclosures.contains_key(&enc_id)
                    || !reachable_enc.insert(enc_id.clone())
                {
                    continue;
                }
                if let Some(enc) = catalog.ranching_enclosures.get(&enc_id)
                    && let Some(next) = &enc.upgrades_to
                {
                    queue.push(next.clone());
                }
            }
            catalog
                .ranching_enclosures
                .retain(|id, _| reachable_enc.contains(id));
        }
    }
    let ranch_upgrades_ec = ec_set("MelvorBase:Ranching", "EnclosureUpgrades");
    retain_by_ec(
        &mut catalog.ranching_enclosure_upgrades,
        &ranch_upgrades_ec,
        ranch_present && !ranch_upgrades_ec.is_empty(),
        |_, u| {
            !has_impossible_level(&u.requirements) && !has_impossible_level(&u.display_requirements)
        },
    );
    let ranch_animals_ec = ec_set("MelvorBase:Ranching", "Animals");
    retain_by_ec(
        &mut catalog.ranching_animals,
        &ranch_animals_ec,
        ranch_present,
        |_, a| {
            !has_impossible_level(&a.requirements)
                && !has_impossible_level(&a.display_requirements)
                && !a
                    .category
                    .as_ref()
                    .is_some_and(|c| impossible_ranching_categories.contains(c))
        },
    );
    catalog
        .ranching_animal_variants
        .retain(|_, v| !has_impossible_level(&v.requirements));
    if ranch_present {
        let mut live_variants = HashSet::new();
        for a in catalog.ranching_animals.values() {
            if let Some(bv) = &a.base_variant {
                live_variants.insert(bv.clone());
            }
            for v in &a.variants {
                live_variants.insert(v.variant_id.clone());
            }
        }
        catalog
            .ranching_animal_variants
            .retain(|id, _| live_variants.contains(id));
    }
    let mut ranch_cats_ec = ec_set("MelvorBase:Ranching", "Categories");
    for a in catalog.ranching_animals.values() {
        if let Some(cat) = &a.category {
            ranch_cats_ec.insert(cat.clone());
        }
    }
    for e in catalog.ranching_enclosures.values() {
        if let Some(cat) = &e.category {
            ranch_cats_ec.insert(cat.clone());
        }
    }
    let ranch_cats_present = ranch_present && !ranch_cats_ec.is_empty();
    retain_by_ec(
        &mut catalog.ranching_categories,
        &ranch_cats_ec,
        ranch_cats_present,
        |_, c| {
            !has_impossible_level(&c.requirements) && !has_impossible_level(&c.display_requirements)
        },
    );

    // 11. Shop & Quests.
    let shop_present = entity_config.contains_key("MelvorBase:Shop");
    let had_shop_categories = !catalog.shop_categories.is_empty();
    let shop_cats_ec = ec_set("MelvorBase:Shop", "Categories");
    retain_by_ec(
        &mut catalog.shop_categories,
        &shop_cats_ec,
        shop_present && !shop_cats_ec.is_empty(),
        |_, c| {
            !has_impossible_level(&c.requirements) && !has_impossible_level(&c.display_requirements)
        },
    );
    let had_shop_subcategories = !catalog.shop_subcategories.is_empty();
    let shop_subcats_ec = ec_set("MelvorBase:Shop", "Subcategories");
    let live_shop_cats: HashSet<String> = catalog.shop_categories.keys().cloned().collect();
    retain_by_ec(
        &mut catalog.shop_subcategories,
        &shop_subcats_ec,
        shop_present && !shop_subcats_ec.is_empty(),
        |_, sub| !had_shop_categories || live_shop_cats.contains(&sub.category),
    );
    let shop_purchases_ec = ec_set("MelvorBase:Shop", "Purchases");
    let live_shop_subcats: HashSet<String> = catalog.shop_subcategories.keys().cloned().collect();
    retain_by_ec(
        &mut catalog.shop_purchases,
        &shop_purchases_ec,
        shop_present,
        |id, s| {
            (!had_shop_subcategories || live_shop_subcats.contains(&s.subcategory))
                && !DISABLED_SHOP_PURCHASES.contains(&id)
                && !has_impossible_level(&s.requirements)
                && !has_impossible_level(&s.display_requirements)
        },
    );

    let quests_present = entity_config.contains_key("MelvorBase:Quests");
    let quests_ec = ec_set("MelvorBase:Quests", "Quests");
    retain_by_ec(&mut catalog.quests, &quests_ec, quests_present, |_, q| {
        !has_impossible_level(&q.requirements) && !has_impossible_level(&q.display_requirements)
    });

    // 12. Combat Areas, Dungeons, Enemies, Prayers, Spells, Imbuements, Slayer Masters.
    let combat_areas_ec = ec_set("MelvorBase:Combat", "Areas");
    let area_cats_ec = ec_set("MelvorBase:Combat", "AreaCategories");
    retain_by_ec(
        &mut catalog.combat_area_categories,
        &area_cats_ec,
        combat_present && !area_cats_ec.is_empty(),
        |_, _| true,
    );
    retain_by_ec(
        &mut catalog.combat_areas,
        &combat_areas_ec,
        combat_present,
        |_, a| {
            !has_impossible_level(&a.unlock_requirements)
                && !has_impossible_level(&a.display_requirements)
        },
    );
    retain_by_ec(
        &mut catalog.dungeons,
        &combat_areas_ec,
        combat_present,
        |_, d| {
            !has_impossible_level(&d.unlock_requirements)
                && !has_impossible_level(&d.display_requirements)
        },
    );
    if combat_present {
        let mut live_enemy_ids = HashSet::new();
        for a in catalog.combat_areas.values() {
            live_enemy_ids.extend(a.enemies.iter().cloned());
        }
        for d in catalog.dungeons.values() {
            for wave in &d.waves {
                for entry in &wave.enemies {
                    live_enemy_ids.insert(entry.enemy_id.clone());
                }
            }
        }
        catalog.enemies.retain(|id, _| live_enemy_ids.contains(id));
    }
    catalog.enemies.retain(|_, e| {
        !has_impossible_level(&e.requirements) && !has_impossible_level(&e.display_requirements)
    });

    let prayers_ec = ec_set("MelvorBase:Combat", "Prayers");
    let live_prayer_slot_types: HashSet<String> = catalog
        .prayer_slots
        .values()
        .map(|s| s.fits_type.clone())
        .collect();
    retain_by_ec(
        &mut catalog.prayers,
        &prayers_ec,
        combat_present && !prayers_ec.is_empty(),
        |_, p| {
            !has_impossible_level(&p.unlock_requirements)
                && (stats.raw_prayer_slots == 0 || live_prayer_slot_types.contains(&p.fits_in_slot))
        },
    );
    let had_spell_books = !catalog.spell_books.is_empty();
    let spell_books_ec = ec_set("MelvorBase:Combat", "SpellBooks");
    retain_by_ec(
        &mut catalog.spell_books,
        &spell_books_ec,
        combat_present && !spell_books_ec.is_empty(),
        |_, b| !has_impossible_level(&b.requirements),
    );
    let live_spell_books: HashSet<String> = catalog.spell_books.keys().cloned().collect();
    let spells_ec = ec_set("MelvorBase:Combat", "Spells");
    retain_by_ec(
        &mut catalog.magic_spells,
        &spells_ec,
        combat_present && !spells_ec.is_empty(),
        |_, s| {
            !has_impossible_level(&s.unlock_requirements)
                && (!had_spell_books || live_spell_books.contains(&s.book))
        },
    );
    let imbuements_ec = ec_set("MelvorBase:Combat", "Imbuements");
    retain_by_ec(
        &mut catalog.imbuements,
        &imbuements_ec,
        combat_present && !imbuements_ec.is_empty(),
        |_, i| !has_impossible_level(&i.unlock_requirements),
    );

    let slayer_present = entity_config.contains_key("MelvorBase:Slayer");
    let slayer_ec = ec_set("MelvorBase:Slayer", "SlayerMasters");
    retain_by_ec(
        &mut catalog.slayer_masters,
        &slayer_ec,
        slayer_present,
        |_, m| !has_impossible_level(&m.unlock_requirements),
    );
    for master in catalog.slayer_masters.values_mut() {
        master.areas.retain(|area_id| {
            catalog.combat_areas.contains_key(area_id) || catalog.dungeons.contains_key(area_id)
        });
    }

    let tw_present = entity_config.contains_key("MelvorBase:TimeAndWeather");
    let day_ec = ec_set("MelvorBase:TimeAndWeather", "DaySegments");
    retain_by_ec(
        &mut catalog.day_segments,
        &day_ec,
        tw_present && !day_ec.is_empty(),
        |_, _| true,
    );
    let weather_ec = ec_set("MelvorBase:TimeAndWeather", "WeatherTypes");
    retain_by_ec(
        &mut catalog.weather_types,
        &weather_ec,
        tw_present && !weather_ec.is_empty(),
        |_, _| true,
    );

    let rare_events_ec = ec_union_field("GlobalTimedEvents");
    retain_by_ec(
        &mut catalog.rare_bonuses_events,
        &rare_events_ec,
        !rare_events_ec.is_empty(),
        |_, e| !has_impossible_level(&e.requirements),
    );

    // 13. Fixed-point item obtainability reachability across all live acquisition roots.
    let mut rules: Vec<(Vec<String>, Vec<String>)> = Vec::new();

    // Unconditional gathering roots
    for r in catalog.woodcutting_recipes.values() {
        let mut prods = Vec::new();
        if item_qty_reachable(&r.product) {
            prods.push(r.product.item_id.clone());
        }
        prods.extend(
            r.random_products_per_hit
                .iter()
                .filter(|p| chance_item_reachable(p))
                .map(|p| p.item_id.clone()),
        );
        prods.extend(
            r.random_products_per_cut
                .iter()
                .filter(|p| chance_item_reachable(p))
                .map(|p| p.item_id.clone()),
        );
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }
    for r in catalog.mining_recipes.values() {
        let mut prods = Vec::new();
        if item_qty_reachable(&r.product) {
            prods.push(r.product.item_id.clone());
        }
        prods.extend(
            r.random_products_per_hit
                .iter()
                .filter(|p| chance_item_reachable(p))
                .map(|p| p.item_id.clone()),
        );
        if let Some(bar) = &r.bar_item {
            prods.push(bar.clone());
        }
        if let Some(stone) = &r.stone_item {
            prods.push(stone.clone());
        }
        if let Some(ess) = &r.essence_item {
            prods.push(ess.clone());
        }
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }
    if !catalog.mining_recipes.is_empty()
        && (!catalog.mining_stone_items.is_empty() || !catalog.mining_essence_items.is_empty())
    {
        let mut prods = catalog.mining_stone_items.clone();
        prods.extend(catalog.mining_essence_items.iter().cloned());
        rules.push((Vec::new(), prods));
    }
    for r in catalog.fishing_recipes.values() {
        let mut prods = Vec::new();
        let fish_chance = if r.fish_chance.is_finite() {
            r.fish_chance.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if let Some(junk) = &r.junk_item
            && fish_chance < 1.0
        {
            prods.push(junk.clone());
        }
        if fish_chance > 0.0 {
            prods.extend(
                r.random_products
                    .iter()
                    .filter(|p| weighted_drop_reachable(p))
                    .map(|p| p.item_id.clone()),
            );
        }
        prods.extend(
            r.special_products
                .iter()
                .filter(|p| chance_item_reachable(p))
                .map(|p| p.item_id.clone()),
        );
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }
    for a in catalog.hunting_animals.values() {
        let mut prods: Vec<String> = a
            .products
            .iter()
            .filter(|p| chance_item_reachable(p))
            .map(|p| p.item_id.clone())
            .collect();
        prods.extend(
            a.surveying_products
                .iter()
                .filter(|p| chance_item_reachable(p))
                .map(|p| p.item_id.clone()),
        );
        if positive_f64(a.base_rare_species_chance) {
            for sp_ref in &a.rare_species {
                if !positive_f64(sp_ref.weight) {
                    continue;
                }
                if let Some(sp) = catalog.hunting_animal_species.get(&sp_ref.species_id) {
                    prods.extend(
                        sp.extra_products
                            .iter()
                            .filter(|p| chance_item_reachable(p))
                            .map(|p| p.item_id.clone()),
                    );
                }
            }
        }
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }
    for r in catalog.thieving_recipes.values() {
        let mut prods = Vec::new();
        // Keep common/rare drop tables reachable even when base_common/rare_loot_chance == 0,
        // since player modifiers (gear/potions/astrology) can raise loot chance above 0.
        prods.extend(
            r.common_drop_table
                .iter()
                .filter(|d| weighted_drop_reachable(d))
                .map(|d| d.item_id.clone()),
        );
        prods.extend(
            r.rare_drop_table
                .iter()
                .filter(|d| weighted_drop_reachable(d))
                .map(|d| d.item_id.clone()),
        );
        prods.extend(
            r.completion_drop_table
                .iter()
                .filter(|d| weighted_drop_reachable(d))
                .map(|d| d.item_id.clone()),
        );
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }
    for e in catalog.astrology_item_events.values() {
        rules.push((Vec::new(), vec![e.item_id.clone()]));
    }
    for e in catalog.firemaking_events.values() {
        if !positive_f64(e.chance) {
            continue;
        }
        let Some(reward) = &e.reward else {
            continue;
        };
        if !item_qty_reachable(reward) {
            continue;
        }
        for r in catalog.firemaking_recipes.values() {
            if e.category.is_some() && e.category != r.category {
                continue;
            }
            let reqs = r
                .ingredients
                .items
                .iter()
                .map(|i| i.item_id.clone())
                .collect();
            rules.push((reqs, vec![reward.item_id.clone()]));
        }
    }
    for rm in catalog.sacrificial_anvil_reward_modes.values() {
        if !positive_f64(rm.collectable_weight) {
            continue;
        }
        let prods: Vec<String> = rm
            .collectables
            .iter()
            .filter(|c| weighted_drop_reachable(c))
            .map(|c| c.item_id.clone())
            .collect();
        if prods.is_empty() {
            continue;
        }
        for r in catalog.artisan_recipes.values() {
            if r.skill_id != "MelvorBase:Smithing"
                || !reward_mode_category_allowed(
                    r.category.as_deref(),
                    &rm.allowed_categories,
                    &rm.disallowed_categories,
                )
            {
                continue;
            }
            let reqs = r
                .ingredients
                .items
                .iter()
                .map(|i| i.item_id.clone())
                .collect();
            rules.push((reqs, prods.clone()));
        }
    }
    for rm in catalog.astral_offerings_reward_modes.values() {
        for r in catalog.artisan_recipes.values() {
            if r.skill_id != "MelvorBase:Beastcrafting"
                || !reward_mode_category_allowed(
                    r.category.as_deref(),
                    &rm.allowed_categories,
                    &rm.disallowed_categories,
                )
            {
                continue;
            }
            let lvl = artisan_recipe_skill_level(r);
            let prods: Vec<String> = rm
                .rewards
                .iter()
                .filter(|rew| rew.quantity > 0 && (rew.min_level..=rew.max_level).contains(&lvl))
                .map(|rew| rew.item_id.clone())
                .collect();
            if prods.is_empty() {
                continue;
            }
            let reqs = r
                .ingredients
                .items
                .iter()
                .map(|i| i.item_id.clone())
                .collect();
            rules.push((reqs, prods));
        }
    }
    for e in catalog.enemies.values() {
        let prods = reachable_drop_pool_items(&e.drops);
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }
    for a in catalog.combat_areas.values() {
        if let Some(rewards) = &a.rewards {
            let prods = reachable_drop_pool_items(rewards);
            if !prods.is_empty() {
                rules.push((Vec::new(), prods));
            }
        }
    }
    for d in catalog.dungeons.values() {
        let prods = reachable_drop_pool_items(&d.rewards);
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }
    for q in catalog.quests.values() {
        let prods: Vec<String> = q
            .rewards
            .items
            .iter()
            .filter(|i| item_qty_reachable(i))
            .map(|i| i.item_id.clone())
            .collect();
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }
    for b in catalog.mastery_guild_bonuses.values() {
        let prods: Vec<String> = b
            .rewards
            .items
            .iter()
            .filter(|i| item_qty_reachable(i))
            .map(|i| i.item_id.clone())
            .collect();
        if !prods.is_empty() {
            rules.push((Vec::new(), prods));
        }
    }

    // Input-dependent producers
    for r in catalog.artisan_recipes.values() {
        let reqs = r
            .ingredients
            .items
            .iter()
            .map(|i| i.item_id.clone())
            .collect();
        let prods: Vec<String> = r
            .possible_products()
            .filter(|p| chance_item_reachable(p))
            .map(|p| p.item_id.clone())
            .collect();
        if !prods.is_empty() {
            rules.push((reqs, prods));
        }
    }
    for r in catalog.cooking_recipes.values() {
        let reqs = r
            .ingredients
            .items
            .iter()
            .map(|i| i.item_id.clone())
            .collect();
        let prods: Vec<String> = r
            .products
            .iter()
            .filter(|p| chance_item_reachable(p))
            .map(|p| p.item_id.clone())
            .collect();
        if !prods.is_empty() {
            rules.push((reqs, prods));
        }
    }
    for r in catalog.herblore_recipes.values() {
        let reqs = r
            .ingredients
            .items
            .iter()
            .map(|i| i.item_id.clone())
            .collect();
        let prods: Vec<String> = r
            .products
            .iter()
            .filter(|p| chance_item_reachable(p))
            .map(|p| p.item_id.clone())
            .collect();
        if !prods.is_empty() {
            rules.push((reqs, prods));
        }
    }
    for r in catalog.firemaking_recipes.values() {
        let reqs = r
            .ingredients
            .items
            .iter()
            .map(|i| i.item_id.clone())
            .collect();
        let prods: Vec<String> = r
            .products
            .iter()
            .filter(|p| chance_item_reachable(p))
            .map(|p| p.item_id.clone())
            .collect();
        if !prods.is_empty() {
            rules.push((reqs, prods));
        }
    }
    for r in catalog.farming_recipes.values() {
        if r.product.quantity <= 0 {
            continue;
        }
        let reqs = r
            .ingredients
            .items
            .iter()
            .map(|i| i.item_id.clone())
            .collect();
        rules.push((reqs, vec![r.product.item_id.clone()]));
    }
    for r in catalog.grain_mill_recipes.values() {
        if r.product.quantity <= 0 {
            continue;
        }
        let reqs = r
            .ingredients
            .items
            .iter()
            .map(|i| i.item_id.clone())
            .collect();
        rules.push((reqs, vec![r.product.item_id.clone()]));
    }
    for a in catalog.ranching_animals.values() {
        let reqs = a
            .purchase_costs
            .items
            .iter()
            .map(|i| i.item_id.clone())
            .collect();
        let prods: Vec<String> = a
            .products
            .iter()
            .filter(|p| item_qty_reachable(p))
            .map(|p| p.item_id.clone())
            .collect();
        if !prods.is_empty() {
            rules.push((reqs, prods));
        }
    }
    for c in catalog.agility_courses.values() {
        let reqs = c
            .entry_cost
            .as_ref()
            .map(|ec| ec.items.iter().map(|i| i.item_id.clone()).collect())
            .unwrap_or_default();
        let mut prods = Vec::new();
        if let Some(rewards) = &c.completion_rewards {
            prods.extend(
                rewards
                    .items
                    .iter()
                    .filter(|i| item_qty_reachable(i))
                    .map(|i| i.item_id.clone()),
            );
        }
        for timed in &c.timed_completion_rewards {
            if !positive_f64(timed.chance) {
                continue;
            }
            prods.extend(
                timed
                    .items
                    .iter()
                    .filter(|i| item_qty_reachable(i))
                    .map(|i| i.item_id.clone()),
            );
        }
        for path_id in &c.paths {
            if let Some(path) = catalog.agility_course_paths.get(path_id) {
                prods.extend(
                    path.random_obstacle_products
                        .iter()
                        .filter(|p| chance_item_reachable(p))
                        .map(|p| p.item_id.clone()),
                );
            }
        }
        if !prods.is_empty() {
            rules.push((reqs, prods));
        }
    }
    for s in catalog.shop_purchases.values() {
        let prods: Vec<String> = s
            .provides
            .items
            .iter()
            .filter(|i| item_qty_reachable(i))
            .map(|i| i.item_id.clone())
            .collect();
        if !prods.is_empty() {
            let reqs = s.costs.items.iter().map(|i| i.item_id.clone()).collect();
            rules.push((reqs, prods));
        }
    }
    for u in catalog.item_upgrades.values() {
        if has_impossible_level(&u.requirements)
            || has_impossible_level(&u.display_requirements)
            || u.quantity_per_upgrade <= 0
        {
            continue;
        }
        let reqs = u.costs.items.iter().map(|i| i.item_id.clone()).collect();
        rules.push((reqs, vec![u.upgraded_item.clone()]));
    }
    for (item_id, item) in &catalog.items {
        if let Some(openable) = &item.capabilities.openable {
            if has_impossible_level(&openable.requirements) {
                continue;
            }
            let mut prods: Vec<String> = openable
                .always_drops
                .iter()
                .filter(|d| item_qty_reachable(d))
                .map(|d| d.item_id.clone())
                .collect();
            prods.extend(
                openable
                    .drop_table
                    .iter()
                    .filter(|d| weighted_drop_reachable(d))
                    .map(|d| d.item_id.clone()),
            );
            if !prods.is_empty() {
                rules.push((vec![item_id.clone()], prods));
            }
        }
    }

    // Iterate to fixed point.
    let mut reachable: BTreeSet<String> = BTreeSet::new();
    let mut iterations = 0usize;
    loop {
        iterations += 1;
        let before = reachable.len();
        for (reqs, prods) in &rules {
            if reqs.iter().all(|r| reachable.contains(r)) {
                for p in prods {
                    if catalog.items.contains_key(p) {
                        reachable.insert(p.clone());
                    }
                }
            }
        }
        if reachable.len() == before {
            break;
        }
    }

    // Strip unreachable items (and record stripped IDs for diagnostics).
    let mut stripped_items = Vec::new();
    catalog.items.retain(|id, _| {
        let keep = reachable.contains(id);
        if !keep {
            stripped_items.push(id.clone());
        }
        keep
    });

    // Clean dependent registries so no Tier-1 stripped item leaks into upgrades or recipes.
    catalog.item_upgrades.retain(|_, u| {
        !has_impossible_level(&u.requirements)
            && !has_impossible_level(&u.display_requirements)
            && catalog.items.contains_key(&u.upgraded_item)
            && u.costs
                .items
                .iter()
                .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.artisan_recipes.retain(|_, r| {
        r.ingredients
            .items
            .iter()
            .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.cooking_recipes.retain(|_, r| {
        r.ingredients
            .items
            .iter()
            .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.herblore_recipes.retain(|_, r| {
        r.ingredients
            .items
            .iter()
            .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.firemaking_recipes.retain(|_, r| {
        r.ingredients
            .items
            .iter()
            .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.farming_recipes.retain(|_, r| {
        (r.product.quantity <= 0 || catalog.items.contains_key(&r.product.item_id))
            && r.ingredients
                .items
                .iter()
                .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.grain_mill_recipes.retain(|_, r| {
        catalog.items.contains_key(&r.product.item_id)
            && r.ingredients
                .items
                .iter()
                .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.shop_purchases.retain(|_, sp| {
        sp.costs
            .items
            .iter()
            .all(|i| catalog.items.contains_key(&i.item_id))
            && sp
                .provides
                .items
                .iter()
                .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.ranching_animals.retain(|_, a| {
        a.purchase_costs
            .items
            .iter()
            .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.agility_courses.retain(|_, c| {
        c.entry_cost.as_ref().is_none_or(|ec| {
            ec.items
                .iter()
                .all(|i| catalog.items.contains_key(&i.item_id))
        })
    });
    catalog.magic_spells.retain(|_, s| {
        (!had_spell_books || catalog.spell_books.contains_key(&s.book))
            && s.rune_costs
                .iter()
                .all(|i| catalog.items.contains_key(&i.item_id))
    });
    catalog.imbuements.retain(|_, i| {
        i.rune_costs
            .iter()
            .all(|r| catalog.items.contains_key(&r.item_id))
    });
    for set_bonus in catalog.equipment_set_bonuses.values_mut() {
        set_bonus
            .items
            .retain(|item_id| catalog.items.contains_key(item_id));
    }
    catalog
        .equipment_set_bonuses
        .retain(|_, sb| !sb.items.is_empty());

    // Prune stripped item IDs from optional cost/feed/treat lists so no unreachable
    // Tier-1 item lingers in live obstacles, plots, lands, enclosures, crops, or animals.
    for obstacle in catalog.agility_obstacles.values_mut() {
        if let Some(sc) = &mut obstacle.shortcut_costs {
            sc.items.retain(|i| catalog.items.contains_key(&i.item_id));
        }
    }
    for plot in catalog.farming_plots.values_mut() {
        plot.costs
            .items
            .retain(|i| catalog.items.contains_key(&i.item_id));
    }
    for land in catalog.ranching_lands.values_mut() {
        land.costs
            .items
            .retain(|i| catalog.items.contains_key(&i.item_id));
    }
    for enc in catalog.ranching_enclosures.values_mut() {
        enc.costs
            .items
            .retain(|i| catalog.items.contains_key(&i.item_id));
    }
    for up in catalog.ranching_enclosure_upgrades.values_mut() {
        up.costs
            .items
            .retain(|i| catalog.items.contains_key(&i.item_id));
    }
    for recipe in catalog.farming_recipes.values_mut() {
        recipe
            .automation_costs
            .items
            .retain(|i| catalog.items.contains_key(&i.item_id));
    }
    for animal in catalog.ranching_animals.values_mut() {
        animal
            .eats
            .retain(|i| catalog.items.contains_key(&i.item_id));
        animal
            .treats
            .retain(|t| catalog.items.contains_key(&t.item_id));
    }

    // Prune and deduplicate ordered ID vectors against post-Tier-1 live registries.
    // Preserve last-definition order on duplicate `hunting_trap_order` entries (matching
    // `catalog.items` overwrite semantics) and first-seen priority order on `ranching_land_order`.
    {
        let mut seen_traps = HashSet::new();
        let mut pruned_traps = Vec::with_capacity(catalog.hunting_trap_order.len());
        for id in catalog.hunting_trap_order.iter().rev() {
            if catalog
                .items
                .get(id)
                .is_some_and(|item| item.capabilities.hunting_trap.is_some())
                && seen_traps.insert(id.clone())
            {
                pruned_traps.push(id.clone());
            }
        }
        pruned_traps.reverse();
        catalog.hunting_trap_order = pruned_traps;

        let mut seen_lands = HashSet::new();
        catalog
            .ranching_land_order
            .retain(|id| catalog.ranching_lands.contains_key(id) && seen_lands.insert(id.clone()));
    }

    stats.live_items = catalog.items.len();
    stats.stripped_items = stripped_items;
    stats.reachability_iterations = iterations;
    stats.live_shop_purchases = catalog.shop_purchases.len();
    stats.live_enemies = catalog.enemies.len();
    stats.live_combat_areas = catalog.combat_areas.len();
    stats.live_dungeons = catalog.dungeons.len();
    stats.live_quests = catalog.quests.len();
    stats.live_pets = catalog.pets.len();
    stats.live_imbuements = catalog.imbuements.len();
    stats.live_artisan_recipes = catalog.artisan_recipes.len();
    stats.live_equipment_slots = catalog.equipment_slots.len();
    stats.live_prayer_slots = catalog.prayer_slots.len();
    stats.live_farming_categories = catalog.farming_categories.len();

    catalog.tier1_stats = stats;
}
