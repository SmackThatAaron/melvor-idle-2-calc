#![allow(clippy::field_reassign_with_default)]

//! Wave 3B high-density coverage tests for `combat/*`, `stats.rs`, and `skills/*`.
//!
//! Covers remaining reachable production branches across:
//! - `stats.rs`
//! - `skills/mod.rs`, `skills/consumables.rs`, `skills/agility.rs`, `skills/astrology.rs`,
//!   `skills/artisan.rs`, `skills/gathering.rs`, `skills/hunting.rs`, `skills/thieving.rs`
//! - `combat/mod.rs`, `combat/dungeon.rs`, `combat/guild.rs`, `combat/batch.rs`,
//!   `combat/slayer.rs`, `combat/cache.rs`, `combat/effects.rs`, `combat/tick.rs`

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cov_fixtures::{
    GP, add_combat_foundation, add_rank, combat_area, comp_mod, dungeon, easy_cat, enemy,
    equip_item, item, req_level, req_shop, shop_unlock, simple_agility_course, skill,
    slayer_master,
};
use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ActiveRareBonusEvent, AgilityTechniqueProgress,
    AstrologyConstellationState, ConsumableSlotConfig, DepletionMode, HuntingAnimalProgress,
    PlayerProfile, RanchingAnimalSlot, RanchingEnclosureAssignment, SkillLoadout, SkillProgress,
    TimeWeatherConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, AgilityTechnique, ArtisanRecipe,
    AstrologyBonusesEvent, AstrologyConstellation, AstrologyItemEvent, AstrologyNode,
    AstrologyTableEvent, Attack, AttackChance, ChanceItemQty, CombatAreaCategory, CombatAreaEffect,
    CombatEffectDef, CombatPassive, CombatStatsBlock, ComponentModifier, ComponentRef, CostBundle,
    CurrencyQty, DropPool, Dungeon, DungeonWave, DungeonWaveEnemy, EnemyStanceWeight,
    EquipmentSetBonus, EquipmentSetBonusTier, FarmingRecipe, FiremakingRecipe, FishingRecipe,
    FoodCapability, GameCatalog, GlobalModifier, GrainMillRecipe, HerbloreRecipe, HuntingAnimal,
    HuntingTrapCapability, Imbuement, ItemCapabilities, ItemQty, MagicSpell, MasteryGuildTask,
    MiningRecipe, ModifierBundle, OvergrowthEffect, Pet, Prayer, PrayerSlot, RanchingAnimal,
    RanchingAnimalVariant, RanchingEnclosure, RareBonusesEvent, SacrificialAnvilRewardMode,
    ShopProvides, ThievingRecipe, TimedCompletionReward, ToolbeltCapability, ToolbeltSlot,
    TypedData, WeaponCapability, WeatherType, WeightedEventRef, WeightedItemDrop,
    WoodcuttingRecipe,
};
use mi2_sim::chain::{ChainRequest, ChainTarget};
use mi2_sim::combat::cache::{
    MicroBracketCache, MicroBracketEntry, apply_bootstrapped_sample_to_session, build_bracket_key,
    can_safely_bootstrap_next,
};
use mi2_sim::combat::dungeon::{roll_wave_enemy, run_dungeon_clear};
use mi2_sim::combat::effects::{
    AttackEffectSpec, CombatEffectConditionContext, CombatEffectModifierBinding,
    CombatEffectTriggerKind, CombatEffectsStore, CombatSide, ConfiguredEffectSpec, EffectKind,
    FormulaRollInput, OnAttackSubTrigger, WhenAttackedSubTrigger, collect_combat_effect_modifiers,
    compute_dynamic_char_mods, lookup_combat_effect, matches_on_attack_trigger,
    matches_when_attacked_trigger,
};
use mi2_sim::combat::slayer::run_slayer_master_trial;
use mi2_sim::combat::tick::{
    ActiveConsumableMask, CombatSessionState, EncounterSample, build_encounter_summary,
    build_fight_snapshot, compute_enemy_worst_case_hit, compute_live_stats,
    merge_sample_into_outcome, roll_enemy_stance,
};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, CombatTrialOutcome,
    SlayerStopCondition, simulate_combat_trial, simulate_combat_trial_with_config,
};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial,
};
use mi2_sim::stats::{
    AutoEatConfig, AutoEatState, ModifierContext, Xoshiro256StarStar, aggregate_stats,
    compute_base_xp_modified, populate_profile_bonus_events,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn rng(seed: u64) -> Xoshiro256PlusPlus {
    Xoshiro256PlusPlus::seed_from_u64(seed)
}

fn set_item_stock(profile: &mut PlayerProfile, item_id: &str, qty: u64) {
    profile
        .owned_pool
        .bank_quantities
        .insert(item_id.into(), qty);
    profile
        .owned_pool
        .consumable_quantities
        .insert(item_id.into(), qty);
}

fn comp_mod_local(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: serde_json::Value,
) -> ComponentModifier {
    let mut m = comp_mod(stats_type, name, value);
    m.local_context = Some(local_context);
    m
}

fn comp_mod_from(
    stats_type: &str,
    name: &str,
    value: f64,
    from_context: serde_json::Value,
) -> ComponentModifier {
    let mut m = comp_mod(stats_type, name, value);
    m.from_context = Some(from_context);
    m
}

fn comp_mod_cond(
    stats_type: &str,
    name: &str,
    value: f64,
    cond_type: &str,
    cond_data: serde_json::Value,
) -> ComponentModifier {
    let mut m = comp_mod(stats_type, name, value);
    m.condition = Some(TypedData {
        kind: cond_type.into(),
        data: cond_data,
    });
    m
}

fn fixed_dmg(damage: i64) -> serde_json::Value {
    json!({
        "Character": "Source",
        "Formula": {
            "Type": "MelvorBase:Fixed",
            "Data": {"Damage": damage}
        }
    })
}

fn empty_effect_def(id: &str, is_positive: bool) -> CombatEffectDef {
    CombatEffectDef {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        is_positive,
        modifiers: Vec::new().into(),
        default_turns: None,
        default_attacks: None,
        removal_effect: None,
        proc_interval: None,
        proc_count: None,
        damage_per_proc: None,
        percent_damage_dealt_per_proc: None,
        damage_per_turn: None,
        healing_per_turn: None,
        max_stacks: None,
        default_stacks_to_add: None,
        stacks_required: None,
        remove_on_miss: None,
        should_interrupt_turn: None,
        default_min_stacks: None,
        default_max_stacks: None,
    }
}

fn food_item(id: &str, healing: i64, bonuses: Option<ModifierBundle>) -> mi2_data::Item {
    item(
        id,
        5,
        ItemCapabilities {
            food: Some(FoodCapability {
                base_healing: healing,
                bonuses,
                bonuses_component: None,
            }),
            ..Default::default()
        },
    )
}

fn toolbelt_item(
    id: &str,
    slot: &str,
    consumes_on: Vec<TypedData>,
    bonuses: Option<ModifierBundle>,
) -> mi2_data::Item {
    item(
        id,
        1,
        ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: slot.into(),
                can_equip_quantity: true,
                requirements: vec![],
                bonuses,
                consumes_on,
            }),
            ..Default::default()
        },
    )
}

fn auto_eat_shop(
    id: &str,
    flat_threshold: f64,
    flat_limit: f64,
    flat_eff: f64,
) -> mi2_data::ShopPurchase {
    let mut sp = shop_unlock(id, 0);
    sp.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![
                comp_mod(
                    "MelvorBase:CombatFood",
                    "FlatAutoEatThreshold",
                    flat_threshold,
                ),
                comp_mod("MelvorBase:CombatFood", "FlatAutoEatLimit", flat_limit),
                comp_mod("MelvorBase:CombatFood", "FlatAutoEatEfficiency", flat_eff),
            ],
            combat_effect: vec![],
        }),
    };
    sp
}

// ============================================================================
// 1. `stats.rs` — remaining branches
// ============================================================================

#[test]
fn stats_rs_remaining_branches_matrix() {
    // L262: Xoshiro256StarStar::roll_chance fractional branch
    let mut srng = Xoshiro256StarStar::from_seed(12345);
    let mut hits = 0u32;
    for _ in 0..200 {
        if srng.roll_chance(0.5) {
            hits += 1;
        }
    }
    assert!(
        hits > 50 && hits < 150,
        "expected ~100/200 hits, got {hits}"
    );
    assert!(!srng.roll_chance(0.0));
    assert!(srng.roll_chance(1.0));

    // L4055-4057: compute_base_xp_modified
    assert!((compute_base_xp_modified(100.0, 20.0, 0.5) - 180.0).abs() < 1e-9);
    assert_eq!(compute_base_xp_modified(10.0, -50.0, 0.0), 0.0);

    // L3838: AutoEatConfig::safe_max_hit when threshold_hp <= 0.0
    let zero_ae = AutoEatConfig {
        max_hp: 100.0,
        threshold_fraction: 0.0,
        limit_fraction: 0.5,
        efficiency: 1.0,
        food_healing: 50.0,
        food_preservation_chance: 0.0,
        infinite_food: false,
    };
    assert_eq!(zero_ae.safe_max_hit(), 0.0);

    // L3925: AutoEatState::apply_damage with NaN raw_damage
    let mut ae_state = AutoEatState::new(100.0, 5);
    let ae_out = ae_state.apply_damage(f64::NAN, &zero_ae);
    assert!(ae_out.survived);
    assert_eq!(ae_out.hp_after, 100.0);

    // Build rich synthetic catalog for stats.rs resolution, context, conditions & sources
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (sid, name) in [
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Cooking", "Cooking"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Firemaking", "Firemaking"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Ranching", "Ranching"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    // L919: weather_types all weight 0.0 (total <= 0.0)
    c.weather_types.insert(
        "zero_w".into(),
        WeatherType {
            id: "zero_w".into(),
            display_name: "Zero".into(),
            weight: 0.0,
        },
    );

    // Prayer + slot
    c.prayer_slots.insert(
        "slot_p".into(),
        PrayerSlot {
            id: "slot_p".into(),
            fits_type: "p_type".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "p_active".into(),
        Prayer {
            id: "p_active".into(),
            display_name: "Active Prayer".into(),
            icon: String::new(),
            fits_in_slot: "p_type".into(),
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Character", "FlatAccuracyRating", 5.0)],
                combat_effect: vec![],
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 1,
            },
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );

    // Locked equipment slot + ammo without ammo_type + disabled slot item + food + bait
    c.equipment_slots.insert(
        "locked_slot".into(),
        mi2_data::EquipmentSlot {
            id: "locked_slot".into(),
            display_name: "Locked".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![req_level("MelvorBase:Attack", 99)],
        },
    );
    c.items.insert(
        "ammo_no_type".into(),
        equip_item("ammo_no_type", 1, "MelvorBase:Ammo", None, None, None),
    );
    c.items
        .insert("bread_food".into(), food_item("bread_food", 20, None));
    c.items.insert(
        "worm_bait".into(),
        item("worm_bait", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "ring_disabled".into(),
        equip_item(
            "ring_disabled",
            1,
            "MelvorBase:RingSlot2",
            None,
            Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    999.0,
                )],
                combat_effect: vec![],
            }),
            None,
        ),
    );
    c.items.insert(
        "locked_helm".into(),
        equip_item(
            "locked_helm",
            1,
            "locked_slot",
            None,
            Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    888.0,
                )],
                combat_effect: vec![],
            }),
            None,
        ),
    );
    // L2821: Toolbelt-only equipment set bonus (applies_to non-empty without Combat/Equipment)
    c.equipment_set_bonuses.insert(
        "tb_only_set".into(),
        EquipmentSetBonus {
            id: "tb_only_set".into(),
            display_name: "TB Set".into(),
            items: vec!["tb_item_set".into()],
            bonuses: vec![EquipmentSetBonusTier {
                item_count: 1,
                modifiers: ModifierBundle {
                    global: vec![],
                    component: vec![comp_mod("MelvorBase:Mining", "FlatInterval", -50.0)],
                    combat_effect: vec![],
                },
            }],
            applies_to: vec![ComponentRef {
                entity: "MelvorBase:Mining".into(),
                component: "Toolbelt".into(),
            }],
        },
    );
    c.items.insert(
        "tb_item_set".into(),
        toolbelt_item("tb_item_set", "pick_slot", vec![], None),
    );

    // L2954: Pet with bonuses: None
    c.pets.insert(
        "pet_empty".into(),
        Pet {
            id: "pet_empty".into(),
            display_name: "Empty Pet".into(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: None,
        },
    );

    // L2996 + L2207: Astrology constellation with empty minor_nodes and per_minor_node_bonuses
    c.astrology_constellations.insert(
        "c_empty_minors".into(),
        AstrologyConstellation {
            id: "c_empty_minors".into(),
            display_name: "Empty Minors".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 0,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Astrology", "FlatKnowledge", 1.0)],
                combat_effect: vec![],
            }),
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "c_zero_minors".into(),
        AstrologyConstellation {
            id: "c_zero_minors".into(),
            display_name: "Zero Minors".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![],
            minor_nodes: vec!["n_a".into()],
            minor_nodes_per_major_node: 0,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Astrology", "FlatKnowledge", 2.0)],
                combat_effect: vec![],
            }),
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // L3255, L3259, L3272, L3316: Ranching locked land, count==0 slot, duplicate variant, unknown upgrade
    c.ranching_enclosures.insert(
        "enc1".into(),
        RanchingEnclosure {
            id: "enc1".into(),
            display_name: "Enc".into(),
            icon: String::new(),
            category: None,
            animals: vec!["cow".into()],
            animal_limit: 5,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animal_variants.insert(
        "cow_v1".into(),
        RanchingAnimalVariant {
            id: "cow_v1".into(),
            display_name: "Cow V1".into(),
            icon: String::new(),
            requirements: vec![],
            self_bonuses: vec![],
            global_bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Ranching", "FlatInterval", -10.0)],
                combat_effect: vec![],
            }),
        },
    );
    c.ranching_animals.insert(
        "cow".into(),
        RanchingAnimal {
            id: "cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: Some("livestock".into()),
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 1000.0,
            lifespan_interval: 10000.0,
            product_interval: 1000.0,
            base_variant: Some("cow_v1".into()),
            variants: vec![],
            products: vec![],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Recipes for resolve_recipe_metadata (Fishing, Thieving, Farming, GrainMill, Agility)
    c.fishing_recipes.insert(
        "fish_r".into(),
        FishingRecipe {
            id: "fish_r".into(),
            display_name: "Fish".into(),
            icon: String::new(),
            location: "loc_fish".into(),
            subcategory: Some("sub_fish".into()),
            base_experience: 10.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "thief_r".into(),
        ThievingRecipe {
            id: "thief_r".into(),
            display_name: "Thief".into(),
            icon: String::new(),
            category: "cat_thief".into(),
            recipe_type: Some("type_thief".into()),
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 1,
            perception: 1.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "farm_r".into(),
        FarmingRecipe {
            id: "farm_r".into(),
            display_name: "Farm".into(),
            icon: String::new(),
            category: "cat_farm".into(),
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "bread_food".into(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "mill_r".into(),
        GrainMillRecipe {
            id: "mill_r".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            category: Some("cat_mill".into()),
            base_experience: 10.0,
            product: ItemQty {
                item_id: "bread_food".into(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    simple_agility_course(&mut c, "ag_c", "ag_o", "ag_t", 10.0);

    // L3460, L3472, L3670: Dungeon with unknown passive + area with zero-magnitude area effect
    let mut area_zero_eff = combat_area("area_zero", vec![], 0);
    area_zero_eff.category = "area_cat_1".into();
    area_zero_eff.effect = Some(CombatAreaEffect {
        magnitude: 0,
        modifiers: ModifierBundle {
            global: vec![],
            component: vec![comp_mod("MelvorBase:Character", "FlatAccuracyRating", 5.0)],
            combat_effect: vec![],
        },
    });
    c.combat_areas.insert("area_zero".into(), area_zero_eff);
    let mut dg = dungeon("dg_unknown_p", vec![], 0, DropPool::default());
    dg.passives = vec!["unknown_passive".into()];
    c.dungeons.insert("dg_unknown_p".into(), dg);

    // Shop purchase packing ALL LocalContext, FromContext, Condition & GlobalModifier edge branches
    let mut edge_shop = shop_unlock("edge_shop", 0);
    edge_shop.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![
                // L2278: global modifier with false condition
                GlobalModifier {
                    stat_group: "GlobalFlatXpGained".into(),
                    value: 10.0,
                    condition: Some(TypedData {
                        kind: "MelvorBase:PrayerActive".into(),
                        data: json!({"Prayer": "not_active_prayer"}),
                    }),
                    scaling: None,
                },
                // L2288: global modifier with value == 0.0
                GlobalModifier {
                    stat_group: "GlobalFlatXpGained".into(),
                    value: 0.0,
                    condition: None,
                    scaling: None,
                },
            ],
            component: vec![
                // L1553: Component non-object
                comp_mod_local(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    json!({"Component": "not_an_obj"}),
                ),
                // L1578: Recipe non-string
                comp_mod_local(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    json!({"Recipe": 123}),
                ),
                // L1583: Recipe placeholder with binding.recipe_id == None
                comp_mod_local(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    json!({"Recipe": "MelvorBase:Placeholder"}),
                ),
                // L1594: Category non-string
                comp_mod_local(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    json!({"Category": 123}),
                ),
                // L1599: Category placeholder with binding.category_id == None
                comp_mod_local(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    json!({"Category": "MelvorBase:Placeholder"}),
                ),
                // L1605-1606: MelvorBase:CombatAreas Category
                comp_mod_local(
                    "MelvorBase:CombatAreas",
                    "FlatAreaEffectMagnitude",
                    1.0,
                    json!({"Category": "area_cat_1"}),
                ),
                // L1624: RecipeType mismatch
                comp_mod_local(
                    "MelvorBase:Thieving",
                    "FlatInterval",
                    -1.0,
                    json!({"RecipeType": "wrong_type"}),
                ),
                // L1634: CombatFood Item fallback
                comp_mod_local(
                    "MelvorBase:CombatFood",
                    "FlatHealing",
                    7.0,
                    json!({"Item": "bread_food"}),
                ),
                // L1635: FishingBait Item fallback
                comp_mod_local(
                    "MelvorBase:FishingBait",
                    "FlatInterval",
                    -3.0,
                    json!({"Item": "worm_bait"}),
                ),
                // L1653-1656: Animal on non-Ranching stats_type
                comp_mod_local(
                    "MelvorBase:Hunting",
                    "FlatInterval",
                    -2.0,
                    json!({"Animal": "deer_a"}),
                ),
                // L1670: TrapType match
                comp_mod_local(
                    "MelvorBase:Hunting",
                    "FlatInterval",
                    -4.0,
                    json!({"TrapType": "snare"}),
                ),
                // L1683: CombatStyle in from_context (is_local_context == false)
                comp_mod_from(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    3.0,
                    json!({"CombatStyle": "MelvorBase:Melee"}),
                ),
                // L1695: AttackStance in from_context (is_local_context == false)
                comp_mod_from(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    4.0,
                    json!({"AttackStance": "MelvorBase:Stab"}),
                ),
                // L1718: Element non-string
                comp_mod_local(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    json!({"Element": 99}),
                ),
                // L1740: Plot non-string
                comp_mod_local(
                    "MelvorBase:Farming",
                    "FlatInterval",
                    -1.0,
                    json!({"Plot": 42}),
                ),
                // L1745: Plot placeholder with binding.plot_id == None
                comp_mod_local(
                    "MelvorBase:Farming",
                    "FlatInterval",
                    -1.0,
                    json!({"Plot": "MelvorBase:Placeholder"}),
                ),
                // L1748, L1751: Literal Plot mismatch
                comp_mod_local(
                    "MelvorBase:Farming",
                    "FlatInterval",
                    -1.0,
                    json!({"Plot": "plot_other"}),
                ),
                // L1795: Prayer non-string
                comp_mod_local("MelvorBase:Prayer", "FlatCost", -1.0, json!({"Prayer": 1})),
                // L1798: Prayer mismatch
                comp_mod_local(
                    "MelvorBase:Prayer",
                    "FlatCost",
                    -1.0,
                    json!({"Prayer": "other_prayer"}),
                ),
                // L1803: SlotType mismatch
                comp_mod_local(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    json!({"SlotType": "wrong_slot_type"}),
                ),
                // L1819: Spell mismatch
                comp_mod_local(
                    "MelvorBase:Magic",
                    "FlatMaxHit",
                    1.0,
                    json!({"Spell": "wrong_spell"}),
                ),
                // L2075: matches_opt non-string (Location)
                comp_mod_local(
                    "MelvorBase:Fishing",
                    "FlatInterval",
                    -1.0,
                    json!({"Location": 123}),
                ),
                // Conditions:
                // L1898: CharacterUsingCombatStyle with Component=Enemy when !is_enemy & enemy_combat_style=None
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    "MelvorBase:CharacterUsingCombatStyle",
                    json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}, "Style": "MelvorBase:Melee"}),
                ),
                // L1952: EquipmentSlotEquipped missing Slot
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    "MelvorBase:EquipmentSlotEquipped",
                    json!({}),
                ),
                // L1973, L1978: FightingSlayerTask with PlayerStyle mismatch
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    "MelvorBase:FightingSlayerTask",
                    json!({"PlayerStyle": "MelvorBase:Ranged"}),
                ),
                // L1986: PrayerActive with no Prayer field
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    2.0,
                    "MelvorBase:PrayerActive",
                    json!({}),
                ),
                // L1992-1995: PrayerActive with specific Prayer (active & inactive)
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    6.0,
                    "MelvorBase:PrayerActive",
                    json!({"Prayer": "p_active"}),
                ),
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    "MelvorBase:PrayerActive",
                    json!({"Prayer": "p_inactive"}),
                ),
                // L2011, L2014: DaySegment fallback "Segment" key and missing key
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    8.0,
                    "MelvorBase:DaySegment",
                    json!({"Segment": "day"}),
                ),
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    "MelvorBase:DaySegment",
                    json!({}),
                ),
                // L2036, L2039: Weather fallback "WeatherType" key and missing key
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    9.0,
                    "MelvorBase:Weather",
                    json!({"WeatherType": "sunny"}),
                ),
                comp_mod_cond(
                    "MelvorBase:Character",
                    "FlatAccuracyRating",
                    1.0,
                    "MelvorBase:Weather",
                    json!({}),
                ),
            ],
            combat_effect: vec![],
        }),
    };
    c.shop_purchases.insert("edge_shop".into(), edge_shop);

    let mut p = PlayerProfile::default();
    p.shop_purchases.insert("edge_shop".into(), 1);
    p.owned_pets.insert("pet_empty".into());
    p.owned_pets.insert("pet_missing".into());
    p.astrology_constellations.insert(
        "c_empty_minors".into(),
        AstrologyConstellationState {
            knowledge: 10.0,
            unlocked_minor_nodes: BTreeSet::from(["m1".into()]),
            unlocked_major_nodes: BTreeSet::new(),
        },
    );
    p.astrology_constellations.insert(
        "c_zero_minors".into(),
        AstrologyConstellationState {
            knowledge: 0.0,
            unlocked_minor_nodes: BTreeSet::new(),
            unlocked_major_nodes: BTreeSet::new(),
        },
    );
    p.unlocked_ranching_lands.insert("land_open".into());
    p.ranching.enclosures.insert(
        "land_locked".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "enc1".into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "cow".into(),
                variant_id: Some("cow_v1".into()),
                count: 1,
            }],
            auto_buy_animals: BTreeSet::new(),
        },
    );
    p.ranching.enclosures.insert(
        "land_open".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "enc1".into(),
            active_upgrades: BTreeSet::from(["unknown_upg".into()]),
            animals: vec![
                RanchingAnimalSlot {
                    animal_id: "cow".into(),
                    variant_id: Some("cow_v1".into()),
                    count: 0, // L3259
                },
                RanchingAnimalSlot {
                    animal_id: "cow".into(),
                    variant_id: Some("cow_v1".into()),
                    count: 2,
                },
                RanchingAnimalSlot {
                    animal_id: "cow".into(),
                    variant_id: Some("cow_v1".into()), // L3272 duplicate
                    count: 1,
                },
            ],
            auto_buy_animals: BTreeSet::new(),
        },
    );
    // L2408, L2419: active rare bonus event for non-combat skill
    p.active_rare_bonus_events.insert(
        "MelvorBase:Mining".into(),
        ActiveRareBonusEvent {
            event_id: "rb_mining".into(),
            charges_left: 5,
            is_activated: true,
        },
    );

    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:RingSlot2".into(), "ring_disabled".into()); // L2507
    loadout
        .equipment
        .insert("locked_slot".into(), "locked_helm".into()); // L2519
    loadout
        .equipment
        .insert("MelvorBase:Ammo".into(), "ammo_no_type".into()); // L1240 + L2527
    loadout.ammo = Some(ConsumableSlotConfig {
        item_id: "ammo_no_type".into(),
        depletion_mode: DepletionMode::Deplete,
        enabled: false,
        quantity_override: Some(0),
    });
    loadout.food = Some(ConsumableSlotConfig::new(
        "bread_food",
        DepletionMode::Infinite,
    ));
    loadout.bait = Some(ConsumableSlotConfig::new(
        "worm_bait",
        DepletionMode::Infinite,
    ));
    loadout
        .prayers
        .insert("MelvorBase:RingSlot2".into(), "p_active".into()); // L961
    loadout.prayers.insert("slot_p".into(), "p_missing".into()); // L964
    loadout
        .toolbelt
        .insert("pick_slot".into(), "tb_item_set".into());

    // Call 1: combat ctx with experience_skill_id, player/enemy attack_stance without combat_style, unknown combat_area, pinned time_weather, no active prayers
    let mut ctx = ModifierContext::for_combat();
    ctx.experience_skill_id = Some("MelvorBase:Attack".into()); // L1030
    ctx.player_attack_stance = Some("MelvorBase:Stab".into()); // L1183
    ctx.enemy_attack_stance = Some("MelvorBase:Crush".into()); // L1191
    ctx.combat_area_id = Some("unknown_area".into()); // L1252
    ctx.combat_style = Some("MelvorBase:Melee".into());
    ctx.attack_stance = Some("MelvorBase:Stab".into());
    ctx.hunting_trap_type = Some("snare".into());
    ctx.fighting_slayer_task = true;
    ctx.ranching_land_id = Some("land_open".into());
    ctx.time_weather = Some(TimeWeatherConfig::Pinned {
        day_segment: Some("day".into()),
        weather_type: Some("sunny".into()),
    });
    let s1 = aggregate_stats(&c, &p, &loadout, &ctx);
    // DaySegment("day") = +8, Weather("sunny") = +9, CombatStyle from_ctx = +3, AttackStance from_ctx = +4,
    // plus CharacterUsingCombatStyle(Enemy) = +1 (enemy_attack_stance="Crush" -> inferred enemy_combat_style="Melee"!) = 25.0
    assert!(
        (s1.component_value("MelvorBase:Character", "FlatAccuracyRating") - 25.0).abs() < 1e-9,
        "got {}",
        s1.component_value("MelvorBase:Character", "FlatAccuracyRating")
    );
    // Also test enemy_attack_stance == None so L1898 (`else { None }`) is hit!
    let mut ctx_no_enemy_st = ctx.clone();
    ctx_no_enemy_st.enemy_attack_stance = None;
    let s1_no_en = aggregate_stats(&c, &p, &loadout, &ctx_no_enemy_st);
    assert!(
        (s1_no_en.component_value("MelvorBase:Character", "FlatAccuracyRating") - 24.0).abs()
            < 1e-9,
        "got {}",
        s1_no_en.component_value("MelvorBase:Character", "FlatAccuracyRating")
    );
    assert!((s1.component_value("MelvorBase:CombatFood", "FlatHealing") - 7.0).abs() < 1e-9);
    assert!((s1.component_value("MelvorBase:FishingBait", "FlatInterval") + 3.0).abs() < 1e-9);
    assert!((s1.component_value("MelvorBase:Hunting", "FlatInterval") + 4.0).abs() < 1e-9);
    assert!((s1.component_value("MelvorBase:Astrology", "FlatKnowledge") - 1.0).abs() < 1e-9);
    // Ranching global bonus applied once despite duplicate slot and locked land
    assert!((s1.component_value("MelvorBase:Ranching", "FlatInterval") + 10.0).abs() < 1e-9);

    // Call 2: active prayer p_active + area_zero (L1605-1606, L1993, L3670) + enemy ctx (L1973, L3460, L3472, L1033)
    loadout.prayers.insert("slot_p".into(), "p_active".into());
    let mut ctx_p = ctx.clone();
    ctx_p.combat_area_id = Some("area_zero".into());
    let s_p = aggregate_stats(&c, &p, &loadout, &ctx_p);
    // +5 from p_active, +2 from PrayerActive(None), +6 from PrayerActive(p_active), +500 from area_zero_eff (effective_mag = (1.0*100) + 0 = 100, * 5.0 = 500) + 25 base = 538.0
    assert!(
        (s_p.component_value("MelvorBase:Character", "FlatAccuracyRating") - 538.0).abs() < 1e-9,
        "got {}",
        s_p.component_value("MelvorBase:Character", "FlatAccuracyRating")
    );
    // Also hit L3670 (`effective_mag == 0`): area with category != area_cat_1 and magnitude == 0
    let mut area_zero2 = combat_area("area_zero2", vec![], 0);
    area_zero2.effect = Some(CombatAreaEffect {
        magnitude: 0,
        modifiers: ModifierBundle {
            global: vec![],
            component: vec![comp_mod("MelvorBase:Character", "FlatAccuracyRating", 5.0)],
            combat_effect: vec![],
        },
    });
    c.combat_areas.insert("area_zero2".into(), area_zero2);
    let mut ctx_z2 = ctx_p.clone();
    ctx_z2.combat_area_id = Some("area_zero2".into());
    let s_z2 = aggregate_stats(&c, &p, &loadout, &ctx_z2);
    assert!(
        (s_z2.component_value("MelvorBase:Character", "FlatAccuracyRating") - 38.0).abs() < 1e-9
    );
    assert!(
        (s_p.component_value("MelvorBase:CombatAreas", "FlatAreaEffectMagnitude") - 1.0).abs()
            < 1e-9
    );

    let mut ctx_enemy = ModifierContext::for_enemy();
    ctx_enemy.fighting_slayer_task = true; // L1973 (is_enemy && player_combat_style == None)
    ctx_enemy.combat_area_id = Some("dg_unknown_p".into()); // L3460, L3472
    ctx_enemy.experience_skill_id = Some("MelvorBase:Attack".into()); // L1033 (skill_id is None)
    let s_enemy = aggregate_stats(&c, &p, &loadout, &ctx_enemy);
    // p_active (+5) + PrayerActive(None) (+2) + PrayerActive(p_active) (+6) = 13.0
    assert!(
        (s_enemy.component_value("MelvorBase:Character", "FlatAccuracyRating") - 13.0).abs() < 1e-9,
        "got {}",
        s_enemy.component_value("MelvorBase:Character", "FlatAccuracyRating")
    );

    // Call 3: populate_profile_bonus_events for non-combat skill (L2408) + already-present event (L2419)
    let mut ctx_m = ModifierContext::for_skill("MelvorBase:Mining");
    ctx_m.recipe_id = Some("missing_mining".into()); // L1395
    populate_profile_bonus_events(&mut ctx_m, &p, None);
    assert_eq!(
        ctx_m.active_rare_bonus_events,
        vec!["rb_mining".to_string()]
    );
    populate_profile_bonus_events(&mut ctx_m, &p, None); // L2419 already present
    assert_eq!(ctx_m.active_rare_bonus_events.len(), 1);
    let s_m = aggregate_stats(&c, &p, &loadout, &ctx_m);
    assert!((s_m.component_value("MelvorBase:Mining", "FlatInterval") + 50.0).abs() < 1e-9);

    // Call 4: resolve_recipe_metadata across skills + skill_id == None
    for sid in [
        "MelvorBase:Smithing",
        "MelvorBase:Cooking",
        "MelvorBase:Herblore",
        "MelvorBase:Firemaking",
    ] {
        let mut cx = ModifierContext::for_skill(sid);
        cx.recipe_id = Some("missing_r".into());
        let st = aggregate_stats(&c, &p, &loadout, &cx);
        assert!((st.component_value("MelvorBase:FishingBait", "FlatInterval") + 3.0).abs() < 1e-9);
        assert_eq!(
            st.component_value("MelvorBase:Hunting", "FlatInterval"),
            0.0
        );
    }
    // Fishing with subcategory already set (L1404)
    let mut cx_f = ModifierContext::for_skill("MelvorBase:Fishing");
    cx_f.recipe_id = Some("fish_r".into());
    cx_f.subcategory_id = Some("pre_sub".into());
    let st_f = aggregate_stats(&c, &p, &loadout, &cx_f);
    assert!((st_f.component_value("MelvorBase:FishingBait", "FlatInterval") + 3.0).abs() < 1e-9);
    // Thieving with category_id == None (L1436)
    let mut cx_t = ModifierContext::for_skill("MelvorBase:Thieving");
    cx_t.recipe_id = Some("thief_r".into());
    let st_t = aggregate_stats(&c, &p, &loadout, &cx_t);
    assert!((st_t.component_value("MelvorBase:FishingBait", "FlatInterval") + 3.0).abs() < 1e-9);
    // Farming with farming_recipes (L1459), ranching_animals (L1456), grain_mill (L1465)
    for (rid, preset_cat) in [("cow", true), ("farm_r", false), ("mill_r", true)] {
        let mut cx = ModifierContext::for_skill("MelvorBase:Farming");
        cx.recipe_id = Some(rid.into());
        if preset_cat {
            cx.category_id = Some("preset".into());
        }
        let st = aggregate_stats(&c, &p, &loadout, &cx);
        assert!((st.component_value("MelvorBase:Ranching", "FlatInterval") + 10.0).abs() < 1e-9);
    }
    // Hunting with both hunting_animal_id and recipe_id set (L1076)
    let mut cx_h = ModifierContext::for_skill("MelvorBase:Hunting");
    cx_h.hunting_animal_id = Some("deer_a".into());
    cx_h.recipe_id = Some("deer_a".into());
    let s_h = aggregate_stats(&c, &p, &loadout, &cx_h);
    assert!((s_h.component_value("MelvorBase:Hunting", "FlatInterval") + 2.0).abs() < 1e-9);
    // Astrology with astrology_constellation_id set and recipe_id None (L1082)
    let mut cx_ast = ModifierContext::for_skill("MelvorBase:Astrology");
    cx_ast.astrology_constellation_id = Some("c_empty_minors".into());
    let st_ast = aggregate_stats(&c, &p, &loadout, &cx_ast);
    assert!((st_ast.component_value("MelvorBase:Astrology", "FlatKnowledge") - 1.0).abs() < 1e-9);
    // Agility with agility_course_id set and location_id None (L1130)
    let mut cx_ag = ModifierContext::for_skill("MelvorBase:Agility");
    cx_ag.agility_course_id = Some("ag_c".into());
    let st_ag = aggregate_stats(&c, &p, &loadout, &cx_ag);
    assert!((st_ag.component_value("MelvorBase:FishingBait", "FlatInterval") + 3.0).abs() < 1e-9);
    // skill_id == None with pre-populated metadata (L1476, L1479, L1491, L1494, L1497, L1501)
    for rid in ["fish_r", "thief_r", "farm_r"] {
        let mut cx = ModifierContext::default();
        cx.recipe_id = Some(rid.into());
        cx.location_id = Some("preset_loc".into());
        cx.subcategory_id = Some("preset_sub".into());
        cx.category_id = Some("preset_cat".into());
        cx.recipe_type = Some("preset_rt".into());
        let st = aggregate_stats(&c, &p, &loadout, &cx);
        assert_eq!(
            st.component_value("MelvorBase:Hunting", "FlatInterval"),
            0.0
        );
    }

    // L2539: loadout.ammo active when catalog.equipment_slots is empty
    let mut c_noslots = GameCatalog::default();
    let mut arrow_x = equip_item(
        "arrow_x",
        1,
        "MelvorBase:Ammo",
        None,
        Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod("MelvorBase:Character", "FlatAccuracyRating", 11.0)],
            combat_effect: vec![],
        }),
        Some("MelvorBase:Arrows"),
    );
    arrow_x
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .occupies_slots
        .clear();
    c_noslots.items.insert("arrow_x".into(), arrow_x);
    let mut l_ammo = SkillLoadout::default();
    l_ammo.ammo = Some(ConsumableSlotConfig::new(
        "arrow_x",
        DepletionMode::Infinite,
    ));
    let s_noslots = aggregate_stats(
        &c_noslots,
        &PlayerProfile::default(),
        &l_ammo,
        &ModifierContext::for_combat(),
    );
    assert!(
        (s_noslots.component_value("MelvorBase:Character", "FlatAccuracyRating") - 11.0).abs()
            < 1e-9
    );
}

// ============================================================================
// 2. `skills/mod.rs` + `skills/consumables.rs` — remaining branches
// ============================================================================

#[test]
fn skills_mod_and_consumables_remaining_branches() {
    // skills/mod.rs L36-38, L44-46: serde default functions on SkillSimConfig
    let cfg_default: SkillSimConfig = serde_json::from_str(r#"{"stop_condition":{"Actions":1}}"#)
        .expect("deserialize default SkillSimConfig");
    assert_eq!(cfg_default.max_duration_hours, 10_000.0);
    assert!(cfg_default.stop_on_death);

    let mut c = GameCatalog::default();
    for (sid, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
    ] {
        c.skills
            .insert(sid.into(), skill(sid, name, sid == "MelvorBase:Hitpoints"));
    }
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items.insert(
        "log_a".into(),
        item("log_a", 10, ItemCapabilities::default()),
    );
    c.items.insert(
        "ore_a".into(),
        item("ore_a", 5, ItemCapabilities::default()),
    );
    c.items.insert("bread".into(), food_item("bread", 50, None));
    c.items.insert(
        "not_a_toolbelt_potion".into(),
        item("not_a_toolbelt_potion", 1, ItemCapabilities::default()),
    );

    // Toolbelt slots so consumables.rs L193, L212, L287, L404 are active
    c.toolbelt_slots.insert(
        "valid_slot".into(),
        ToolbeltSlot {
            id: "valid_slot".into(),
            display_name: "Valid".into(),
            skill_id: None,
            fits_type: "valid_type".into(),
            unlock_requirements: vec![],
        },
    );

    // Toolbelt consumable with ALL trigger_matches filter mismatches (skills/mod.rs L2512-2672)
    let trigger_rules = vec![
        TypedData {
            kind: "MelvorBase:ChancePerExperience".into(),
            data: json!({"Component": {"Entity": "MelvorBase:Mining"}, "ScaleFactor": 1.0}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"Recipe": "wrong_tree"}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"Location": "wrong_loc"}),
        },
        TypedData {
            kind: "MelvorBase:BankItemGained".into(),
            data: json!({"Item": "wrong_item"}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"Product": "wrong_prod"}),
        },
        TypedData {
            kind: "MelvorBase:CurrencyGained".into(),
            data: json!({"Currency": "wrong_cur"}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"Course": "wrong_course"}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"Path": "wrong_path"}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"Constellation": "wrong_const"}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"IsJunk": true}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"WasBroken": true}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"WasEarly": true}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingCutTree".into(),
            data: json!({"Instant": true}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingHitTree".into(),
            data: json!({"DoubleDamage": true}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingHitTree".into(),
            data: json!({"MinDamage": 99999}),
        },
        TypedData {
            kind: "MelvorBase:WoodcuttingHitTree".into(),
            data: json!({"MaxDamage": 0}),
        },
    ];
    c.items.insert(
        "tb_filters".into(),
        toolbelt_item("tb_filters", "valid_type", trigger_rules, None),
    );

    c.woodcutting_recipes.insert(
        "tree_a".into(),
        WoodcuttingRecipe {
            id: "tree_a".into(),
            display_name: "Tree A".into(),
            icon: String::new(),
            category: Some("cat_a".into()),
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "log_a".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Mastery guild tasks exercising skills/mod.rs L1314, L1883-1885, L1903, L1910, L1937, L2002, L2023, L2030, L2055, L2100, L2171, L2203, L2249, L2267, L2314, L2321, L2378, L2442-2445
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    let guild_tasks = vec![
        MasteryGuildTask {
            id: "t_no_goal".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_other_entity".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({"Type": "WoodcuttingDamageTree", "Data": {"Component": {"Entity": "MelvorBase:Mining"}, "MaxProgress": 1}}),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_none_skill_prog".into(),
            skill_id: None,
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "WoodcuttingDamageTree", "Data": {"MaxProgress": 1}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_zero_target".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "WoodcuttingDamageTree", "Data": {"MaxProgress": -5.0}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_wc_dmg_miss".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({"Type": "WoodcuttingDamageTree", "Data": {"Recipe": "other", "MaxProgress": 1}}),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_wc_dd_miss".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({"Type": "WoodcuttingDealDoubleDamage", "Data": {"Recipe": "other", "MaxProgress": 1}}),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_mine_early_miss".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MiningEarlyBreak", "Data": {"MaxProgress": 1}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_art_skip_miss".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({"Type": "ArtisanSkipStep", "Data": {"Recipe": "other", "MaxProgress": 1}}),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_thief_miss".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "ThievingPickpocketTarget", "Data": {"MaxProgress": 1}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_unknown_kind".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "TotallyUnknownGoalKind", "Data": {"MaxProgress": 1}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_cgoal_none_skill".into(),
            skill_id: None,
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(
                json!({"Type": "ItemStatistic", "Data": {"Item": "log_a", "Statistic": "MelvorBase:BankItemFound", "Value": 1}}),
            ),
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_cgoal_wrong_stat".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(
                json!({"Type": "ItemStatistic", "Data": {"Item": "log_a", "Statistic": "MelvorBase:MiningItemGained", "Value": 1}}),
            ),
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_cgoal_ag_in_wc".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(
                json!({"Type": "AgilityTechniqueLevel", "Data": {"Technique": "t1", "Level": 2}}),
            ),
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "t_val_goal".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({"Type": "ActionGainItemValue", "Data": {"Currency": "other_cur", "MaxProgress": 100}}),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    ];
    for t in guild_tasks {
        c.mastery_guild_tasks.insert(t.id.clone(), t);
    }

    c.hunting_animals.insert(
        "no_journal_animal".into(),
        HuntingAnimal {
            id: "no_journal_animal".into(),
            display_name: "No Journal".into(),
            icon: String::new(),
            location: "loc1".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 10.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    simple_agility_course(&mut c, "ag_c", "ag_o", "ag_t", 10.0);

    let mut p = PlayerProfile::default();
    p.skills.insert(
        "MelvorBase:Woodcutting".into(),
        SkillProgress {
            level: 1,
            xp: 50.0, // >= min_xp(1) == 0 -> L825
        },
    );
    p.hunting_journal.insert(
        "no_journal_animal".into(),
        HuntingAnimalProgress {
            journal_level: 1,
            journal_xp: 10.0, // L842 + L857
            ..Default::default()
        },
    );
    p.agility_techniques.insert(
        "ag_t".into(),
        AgilityTechniqueProgress { level: 1, xp: 10.0 }, // L877
    );
    p.astrology_constellations.insert(
        "missing_constellation".into(),
        AstrologyConstellationState::default(), // L1715
    );
    p.active_rare_bonus_events.insert(
        "MelvorBase:Woodcutting".into(),
        ActiveRareBonusEvent {
            event_id: "rb_wc".into(),
            charges_left: 3, // L1220
            is_activated: true,
        },
    );

    let mut loadout = SkillLoadout::default();
    loadout.bait = Some(ConsumableSlotConfig::new("log_a", DepletionMode::Infinite)); // L770
    loadout.potion = Some(ConsumableSlotConfig::new(
        "not_a_toolbelt_potion",
        DepletionMode::Infinite,
    )); // consumables.rs L212
    loadout
        .toolbelt
        .insert("missing_slot".into(), "tb_filters".into()); // consumables.rs L193, L287
    loadout
        .toolbelt
        .insert("valid_slot".into(), "tb_filters".into());
    set_item_stock(&mut p, "tb_filters", 5);

    // Run 1: Woodcutting for 65s
    let target = SkillActionTarget::Woodcutting {
        recipe_id: "tree_a".into(),
    };
    let out1 = simulate_skill_trial(
        &c,
        &p,
        &loadout,
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(65.0 / 3600.0),
            max_duration_hours: 1.0,
            ..Default::default()
        },
        &mut rng(1),
    );
    assert!(out1.actions_completed >= 60);
    assert!(
        out1.mastery_guild_hints
            .iter()
            .any(|h| h.task_id == "t_none_skill_prog")
    );
    assert!(
        out1.mastery_guild_hints
            .iter()
            .any(|h| h.task_id == "t_cgoal_none_skill")
    );
    assert_eq!(
        out1.consumables_consumed
            .get("tb_filters")
            .copied()
            .unwrap_or(0),
        0
    );

    // Run 2: hours_to_ticks edge cases (L730 DurationHours(0.0) & L734 huge max_duration_hours)
    let out_zero = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(0.0),
            max_duration_hours: 1e20,
            ..Default::default()
        },
        &mut rng(2),
    );
    assert_eq!(out_zero.stop_reason, StopReason::DurationReached);
    assert_eq!(out_zero.actions_completed, 0);

    // Run 3: StopCondition::MasteryTasks with goal == None (L1314)
    let out_m_none = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::MasteryTasks(BTreeMap::from([("t_no_goal".into(), 1)])),
            max_duration_hours: 5.0 / 3600.0,
            ..Default::default()
        },
        &mut rng(3),
    );
    assert_eq!(out_m_none.stop_reason, StopReason::MaxDurationSafetyCap);

    // Run 4: TargetLevel out of range (L1372-1373)
    let out_bad_lvl = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::TargetLevel {
                skill_id: None,
                target_level: 0,
            },
            ..Default::default()
        },
        &mut rng(4),
    );
    assert_eq!(out_bad_lvl.stop_reason, StopReason::InvalidTarget);

    // Run 5: TargetLevel in FrozenSnapshot mode (L1386)
    let out_frozen = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            progression_mode: ProgressionMode::FrozenSnapshot,
            stop_condition: StopCondition::TargetLevel {
                skill_id: None,
                target_level: 2,
            },
            ..Default::default()
        },
        &mut rng(5),
    );
    assert_eq!(out_frozen.stop_reason, StopReason::TargetLevelReached);

    // Run 6: Hunting with Species goal (L2171) + HuntingAnimalStatistic mismatch (L2314) + pre-existing stat (L2321)
    c.mastery_guild_tasks.insert(
        "t_hunt_species".into(),
        MasteryGuildTask {
            id: "t_hunt_species".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "HuntingTrapAnimal", "Data": {"Species": "sp_rare", "MaxProgress": 1}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "t_hunt_stat_miss".into(),
        MasteryGuildTask {
            id: "t_hunt_stat_miss".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({"Type": "HuntingAnimalStatistic", "Data": {"Animal": "other_animal", "Statistic": "Caught", "Value": 1}})),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "t_hunt_stat_hit".into(),
        MasteryGuildTask {
            id: "t_hunt_stat_hit".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({"Type": "HuntingAnimalStatistic", "Data": {"Animal": "no_journal_animal", "Statistic": "Caught", "Value": 2}})),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let mut p_hunt = p.clone();
    p_hunt
        .hunting_animal_statistics
        .entry("Caught".into())
        .or_default()
        .insert("no_journal_animal".into(), 1.0);
    let out_h = simulate_skill_trial(
        &c,
        &p_hunt,
        &SkillLoadout::default(),
        &SkillActionTarget::Hunting {
            animal_id: "no_journal_animal".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng(6),
    );
    assert_eq!(out_h.actions_completed, 2);
    assert!(
        out_h
            .mastery_guild_hints
            .iter()
            .any(|h| h.task_id == "t_hunt_stat_hit")
    );

    // Run 7: Thieving with depleted food (skills/mod.rs L1602-1605) AND toolbelt item with min_required > 1 & stock > 1 (consumables.rs L404 + thieving.rs L487)
    let mut c_th = GameCatalog::default();
    c_th.skills.insert(
        "MelvorBase:Thieving".into(),
        skill("MelvorBase:Thieving", "Thieving", false),
    );
    c_th.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c_th.currencies
        .insert(GP.into(), cov_fixtures::currency(GP));
    c_th.items
        .insert("bread".into(), food_item("bread", 50, None));
    c_th.items.insert(
        "coin_drop".into(),
        item("coin_drop", 1, ItemCapabilities::default()),
    );
    c_th.toolbelt_slots.insert(
        "tb_slot".into(),
        ToolbeltSlot {
            id: "tb_slot".into(),
            display_name: "TB".into(),
            skill_id: None,
            fits_type: "tb_type".into(),
            unlock_requirements: vec![],
        },
    );
    c_th.items.insert(
        "lockpick".into(),
        toolbelt_item(
            "lockpick",
            "tb_type",
            vec![TypedData {
                kind: "MelvorBase:ThievingActionPerformed".into(),
                data: json!({"Chance": 1.0}),
            }],
            None,
        ),
    );
    c_th.thieving_recipes.insert(
        "th_target".into(),
        ThievingRecipe {
            id: "th_target".into(),
            display_name: "Target".into(),
            icon: String::new(),
            category: "cat1".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 2,
            damage: 5,
            perception: 10.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![], // thieving.rs L202 empty loot table
            base_rare_loot_chance: 1.0,
            rare_drop_table: vec![WeightedItemDrop {
                item_id: "coin_drop".into(),
                weight: 1.0,
                min_quantity: 1,
                max_quantity: 1,
            }],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: "MelvorBase:Thieving".into(),
                    item_id: "lockpick".into(),
                    quantity: 3, // min_q > 1 -> sets min_required=3 on toolbelt consumer
                },
            }],
            display_requirements: vec![],
        },
    );
    let mut sp_th = shop_unlock("th_boost", 0);
    sp_th.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![
                comp_mod("MelvorBase:ThievingAction", "DoublingChance", 1.0),
                comp_mod("MelvorBase:ThievingAction", "SkipStageChance", 1.0),
                comp_mod("MelvorBase:ThievingAction", "FlatStealth", 500.0),
            ],
            combat_effect: vec![],
        }),
    };
    c_th.shop_purchases.insert("th_boost".into(), sp_th);

    let mut p_th = PlayerProfile::default();
    p_th.set_skill_level("MelvorBase:Thieving", 10);
    p_th.set_skill_level("MelvorBase:Hitpoints", 10);
    p_th.shop_purchases.insert("th_boost".into(), 1);
    set_item_stock(&mut p_th, "lockpick", 5); // stock 5 -> after 1 consumption, *n == 4 != 0 (consumables.rs L404!)

    let mut l_th = SkillLoadout::default();
    l_th.food = Some(ConsumableSlotConfig {
        item_id: "bread".into(),
        depletion_mode: DepletionMode::Deplete,
        enabled: true,
        quantity_override: Some(0),
    });
    l_th.toolbelt.insert("tb_slot".into(), "lockpick".into());

    let out_th = simulate_skill_trial(
        &c_th,
        &p_th,
        &l_th,
        &SkillActionTarget::Thieving {
            recipe_id: "th_target".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ignore_unlock_requirements: true,
            ..Default::default()
        },
        &mut rng(7),
    );
    assert_eq!(out_th.actions_completed, 2);
    assert!(
        out_th.doubling_procs >= 1,
        "expected thieving doubling procs"
    );
    assert!(
        out_th
            .consumables_consumed
            .get("lockpick")
            .copied()
            .unwrap_or(0)
            >= 1
    );
}

// ============================================================================
// 3. Individual skill modules (`agility`, `astrology`, `artisan`, `gathering`, `hunting`)
// ============================================================================

#[test]
fn skills_agility_and_astrology_remaining_branches() {
    // --- Agility ---
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items.insert(
        "obs_drop".into(),
        item("obs_drop", 5, ItemCapabilities::default()),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Agility", "ag_r1", 1.0);

    c.agility_techniques.insert(
        "tech_new".into(),
        AgilityTechnique {
            id: "tech_new".into(),
            display_name: "Tech New".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![comp_mod(
                "MelvorBase:Agility",
                "FlatObstacleInterval",
                -500.0,
            )],
            training_location: None,
        },
    );
    c.agility_obstacles.insert(
        "obs_short".into(),
        AgilityObstacle {
            id: "obs_short".into(),
            display_name: "Short".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: Some("tech_new".into()),
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: Some(CostBundle::default()),
            shortcut_requirements: vec![],
        },
    );
    c.agility_course_paths.insert(
        "p_short".into(),
        AgilityCoursePath {
            id: "p_short".into(),
            display_name: "P Short".into(),
            obstacles: vec!["obs_short".into()],
            base_experience: 10.0,
            base_technique_experience: 0.0, // L519
            random_obstacle_products: vec![ChanceItemQty {
                item_id: "obs_drop".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
        },
    );
    c.agility_course_paths.insert(
        "p_normal".into(),
        AgilityCoursePath {
            id: "p_normal".into(),
            display_name: "P Normal".into(),
            obstacles: vec!["obs_short".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0, // L539
            random_obstacle_products: vec![ChanceItemQty {
                item_id: "obs_drop".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
        },
    );
    c.agility_courses.insert(
        "c_short".into(),
        AgilityCourse {
            id: "c_short".into(),
            display_name: "C Short".into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec!["p_short".into(), "p_normal".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut p_ag = PlayerProfile::default();
    p_ag.set_skill_level("MelvorBase:Agility", 10);
    p_ag.set_skill_level("MelvorBase:Hitpoints", 10);
    let out_ag1 = simulate_skill_trial(
        &c,
        &p_ag,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "c_short".into(),
            path_id: "p_normal".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng(11),
    );
    assert_eq!(out_ag1.actions_completed, 2);
    assert!(out_ag1.total_produced("obs_drop") >= 1);
    assert_eq!(out_ag1.doubling_procs, 0);

    // Unlock shortcut -> 0-tick course + 0 base_technique_xp (L519, L806, L836)
    p_ag.agility_shortcuts.insert("obs_short".into());
    let out_ag2 = simulate_skill_trial(
        &c,
        &p_ag,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "c_short".into(),
            path_id: "p_short".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(1.0 / (60.0 * 3600.0)), // 1 tick
            ..Default::default()
        },
        &mut rng(12),
    );
    assert!(out_ag2.actions_completed >= 1);
    assert_eq!(out_ag2.stop_reason, StopReason::DurationReached);

    // Timed-reward agility paths via MasteryRush + SimRunner::run_chain_two_stage
    // Hits agility.rs L255, L297, L317, L334, L385, L416, L440, L448, L471
    let mut c_t = GameCatalog::default();
    c_t.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c_t.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c_t.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c_t.items.insert(
        "timed_gem".into(),
        item("timed_gem", 10, ItemCapabilities::default()),
    );
    c_t.items.insert(
        "both_gem".into(),
        item("both_gem", 10, ItemCapabilities::default()),
    );
    c_t.mastery_guild_categories
        .insert("easy".into(), easy_cat());
    add_rank(&mut c_t, "MelvorBase:Agility", "r1", 1.0);
    c_t.agility_techniques.insert(
        "t_dyn".into(),
        AgilityTechnique {
            id: "t_dyn".into(),
            display_name: "T Dyn".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![comp_mod(
                "MelvorBase:Agility",
                "FlatObstacleInterval",
                -500.0,
            )],
            training_location: None,
        },
    );
    c_t.agility_obstacles.insert(
        "o_slow".into(),
        AgilityObstacle {
            id: "o_slow".into(),
            display_name: "Slow".into(),
            icon: String::new(),
            base_interval: 5000.0,
            technique: Some("t_dyn".into()),
            difficulty: 5.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c_t.agility_obstacles.insert(
        "o_impossible".into(),
        AgilityObstacle {
            id: "o_impossible".into(),
            display_name: "Impossible".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: Some("t_dyn".into()),
            difficulty: 20000.0, // success = 0.0 in f64
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c_t.agility_course_paths.insert(
        "p_missing_obs".into(),
        AgilityCoursePath {
            id: "p_missing_obs".into(),
            display_name: "Missing Obs".into(),
            obstacles: vec!["no_such_obs".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    c_t.agility_course_paths.insert(
        "p_slow".into(),
        AgilityCoursePath {
            id: "p_slow".into(),
            display_name: "Slow Path".into(),
            obstacles: vec!["o_slow".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    c_t.agility_course_paths.insert(
        "p_imp".into(),
        AgilityCoursePath {
            id: "p_imp".into(),
            display_name: "Imp Path".into(),
            obstacles: vec!["o_impossible".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    c_t.agility_courses.insert(
        "c_timed".into(),
        AgilityCourse {
            id: "c_timed".into(),
            display_name: "C Timed".into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec!["p_missing_obs".into(), "p_slow".into(), "p_imp".into()],
            entry_cost: None,
            completion_rewards: Some(CostBundle {
                items: vec![ItemQty {
                    item_id: "both_gem".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            }),
            timed_completion_rewards: vec![TimedCompletionReward {
                time_in_ms: 1000.0,
                chance: 1.0,
                items: vec![
                    ItemQty {
                        item_id: "timed_gem".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "both_gem".into(),
                        quantity: 1,
                    },
                ],
            }],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut sp_keep = shop_unlock("ag_keep", 0);
    sp_keep.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(
                "MelvorBase:Agility",
                "KeepObstacleRewardOnFail",
                1.0,
            )],
            combat_effect: vec![],
        }),
    };
    c_t.shop_purchases.insert("ag_keep".into(), sp_keep);
    let mut sp_rep = shop_unlock("ag_rep", 0);
    sp_rep.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(
                "MelvorBase:Agility",
                "RepeatFailedObstacleChance",
                1.0,
            )],
            combat_effect: vec![],
        }),
    };
    c_t.shop_purchases.insert("ag_rep".into(), sp_rep);
    c_t.mastery_guild_tasks.insert(
        "t_timed".into(),
        MasteryGuildTask {
            id: "t_timed".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(
                json!({"Type": "BankItemGained", "Data": {"Item": "timed_gem", "MaxProgress": 1}}),
            ),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let mut p_t = PlayerProfile::default();
    p_t.set_skill_level("MelvorBase:Agility", 1);
    p_t.set_skill_level("MelvorBase:Hitpoints", 10);
    p_t.shop_purchases.insert("ag_keep".into(), 1);

    let mr_req = MasteryRushRequest {
        profile: p_t.clone(),
        skill_id: "MelvorBase:Agility".into(),
        target_rank_id: Some("r1".into()),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let _mr = plan_mastery_rush(&c_t, &mr_req, None, &SimJobToken::new());

    let runner_t = SimRunner::new(Arc::new(c_t.clone()), p_t.clone());
    for item_id in ["timed_gem", "both_gem"] {
        let mut creq = ChainRequest::new(
            p_t.clone(),
            ChainTarget::Item {
                item_id: item_id.into(),
            },
        );
        creq.stage1_trials = 1;
        creq.stage2_trials = 1;
        let rep_t = runner_t
            .run_chain_two_stage(&creq, &SimJobToken::new(), |_| {})
            .unwrap_or_else(|e| panic!("agility chain failed for {item_id}: {e:?}"));
        assert_eq!(rep_t.root.item_id, item_id);
    }

    // RepeatFailedObstacleChance == 1.0 -> hits L255 (repeat >= 1.0)
    p_t.shop_purchases.insert("ag_rep".into(), 1);
    let mr_req2 = MasteryRushRequest {
        profile: p_t.clone(),
        skill_id: "MelvorBase:Agility".into(),
        target_rank_id: Some("r1".into()),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let _mr2 = plan_mastery_rush(&c_t, &mr_req2, None, &SimJobToken::new());

    // --- Astrology (astrology.rs L71, L133, L153-156, L181-182, L191, L225-228, L234-235, L297, L338, L375) ---
    let mut ca = GameCatalog::default();
    ca.skills.insert(
        "MelvorBase:Astrology".into(),
        skill("MelvorBase:Astrology", "Astrology", false),
    );
    ca.items.insert(
        "star_dust".into(),
        item("star_dust", 5, ItemCapabilities::default()),
    );
    ca.astrology_item_events.insert(
        "ev_item_locked".into(),
        AstrologyItemEvent {
            id: "ev_item_locked".into(),
            display_name: "Locked Item".into(),
            icon: String::new(),
            event_type: "Item".into(),
            chance: 1.0,
            item_id: "star_dust".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![req_level("MelvorBase:Astrology", 99)],
        },
    );
    ca.astrology_item_events.insert(
        "ev_item_dbl".into(),
        AstrologyItemEvent {
            id: "ev_item_dbl".into(),
            display_name: "Doubled Item".into(),
            icon: String::new(),
            event_type: "Item".into(),
            chance: 1.0,
            item_id: "star_dust".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );
    ca.astrology_bonuses_events.insert(
        "ev_bonus".into(),
        AstrologyBonusesEvent {
            id: "ev_bonus".into(),
            display_name: "Bonus".into(),
            icon: String::new(),
            event_type: "Bonuses".into(),
            chance: 1.0,
            bonuses: Some(ModifierBundle::default()),
            charges: 5,
            consumes_on: vec![],
            requirements: vec![],
        },
    );
    ca.astrology_table_events.insert(
        "ev_table_loop".into(),
        AstrologyTableEvent {
            id: "ev_table_loop".into(),
            display_name: "Loop".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 1.0,
            requirements: vec![],
            events: vec![WeightedEventRef {
                event_id: "ev_table_loop".into(),
                weight: 1.0,
            }],
        },
    );
    ca.astrology_table_events.insert(
        "ev_table_locked".into(),
        AstrologyTableEvent {
            id: "ev_table_locked".into(),
            display_name: "Locked Table".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 1.0,
            requirements: vec![req_level("MelvorBase:Astrology", 99)],
            events: vec![WeightedEventRef {
                event_id: "ev_item_dbl".into(),
                weight: 1.0,
            }],
        },
    );
    ca.astrology_table_events.insert(
        "ev_table_empty".into(),
        AstrologyTableEvent {
            id: "ev_table_empty".into(),
            display_name: "Empty Table".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 1.0,
            requirements: vec![],
            events: vec![],
        },
    );
    let mut sp_ast = shop_unlock("ast_dbl", 0);
    sp_ast.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(
                "MelvorBase:AstrologyAction",
                "ItemDoublingChance",
                1.0,
            )],
            combat_effect: vec![],
        }),
    };
    ca.shop_purchases.insert("ast_dbl".into(), sp_ast);

    ca.astrology_constellations.insert(
        "const_1".into(),
        AstrologyConstellation {
            id: "const_1".into(),
            display_name: "Const 1".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 10.0,
            minor_node_unlock_knowledge: vec![5, 15],
            minor_nodes: vec!["m1".into(), "m2".into()],
            minor_nodes_per_major_node: 0, // L375
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![
                "missing_ev".into(),      // L71
                "ev_item_locked".into(),  // L153-156
                "ev_item_dbl".into(),     // L181-182
                "ev_item_dbl".into(),     // L297 duplicate event id
                "ev_bonus".into(),        // L191
                "ev_table_loop".into(),   // L133
                "ev_table_locked".into(), // L225-228
                "ev_table_empty".into(),  // L234-235
            ],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut pa = PlayerProfile::default();
    pa.set_skill_level("MelvorBase:Astrology", 5);
    pa.shop_purchases.insert("ast_dbl".into(), 1);
    pa.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "ev_bonus".into(),
        charges_left: 5,
        is_activated: true,
    });
    let out_ast = simulate_skill_trial(
        &ca,
        &pa,
        &SkillLoadout::default(),
        &SkillActionTarget::Astrology {
            constellation_id: "const_1".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng(15),
    );
    assert_eq!(out_ast.actions_completed, 2);
    assert_eq!(out_ast.doubling_procs, 2);
    assert_eq!(out_ast.total_produced("star_dust"), 4);
    assert!(
        !out_ast
            .astrology_events_triggered
            .contains_key("ev_item_locked")
    );
    assert!(!out_ast.astrology_events_triggered.contains_key("ev_bonus"));
}

#[test]
fn skills_artisan_gathering_hunting_remaining_branches() {
    let mut c = GameCatalog::default();
    for (sid, name) in [
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Firemaking", "Firemaking"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Hunting", "Hunting"),
    ] {
        c.skills.insert(sid.into(), skill(sid, name, false));
    }
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items
        .insert("log".into(), item("log", 5, ItemCapabilities::default()));
    c.items.insert(
        "pot_out".into(),
        item("pot_out", 10, ItemCapabilities::default()),
    );

    c.artisan_recipes.insert(
        "smith_r".into(),
        ArtisanRecipe {
            id: "smith_r".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Smith R".into(),
            icon: String::new(),
            category: None, // L112
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 2,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "missing_prod".into(), // L169
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: vec![req_shop("some_shop")], // L203
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.sacrificial_anvil_reward_modes.insert(
        "mode_cat".into(),
        SacrificialAnvilRewardMode {
            id: "mode_cat".into(),
            display_name: "Cat Mode".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 1.0,
            bonus_xp_multiplier: 1.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 0.0,
            collectable_weight: 0.0,
            collectables: vec![],
            allowed_categories: vec!["weapons".into()],
            disallowed_categories: vec![],
        },
    );
    c.sacrificial_anvil_reward_modes.insert(
        "mode_zero_w".into(),
        SacrificialAnvilRewardMode {
            id: "mode_zero_w".into(),
            display_name: "Zero W".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 0.0,
            bonus_xp_multiplier: 0.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 0.0,
            collectables: vec![],
            allowed_categories: vec![],
            disallowed_categories: vec![],
        },
    );
    c.sacrificial_anvil_reward_modes.insert(
        "mode_empty_col".into(),
        SacrificialAnvilRewardMode {
            id: "mode_empty_col".into(),
            display_name: "Empty Col".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 0.0,
            bonus_xp_multiplier: 0.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 1.0,
            collectables: vec![], // L154
            allowed_categories: vec![],
            disallowed_categories: vec![],
        },
    );

    let mut p = PlayerProfile::default();
    p.shop_purchases.insert("some_shop".into(), 1);
    let out_mis = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Crafting".into(),
            recipe_id: "smith_r".into(),
            alternative_reward_mode_id: None,
        },
        &SkillSimConfig::default(),
        &mut rng(20),
    );
    assert_eq!(out_mis.stop_reason, StopReason::InvalidTarget);

    for mode_id in ["mode_cat", "mode_zero_w", "mode_empty_col"] {
        let out_m = simulate_skill_trial(
            &c,
            &p,
            &SkillLoadout::default(),
            &SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Smithing".into(),
                recipe_id: "smith_r".into(),
                alternative_reward_mode_id: Some(mode_id.into()),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::Actions(1),
                ..Default::default()
            },
            &mut rng(21),
        );
        if mode_id == "mode_cat" {
            // mode_cat requires category "weapons", recipe has None -> category_allowed returns false (L112)
            assert_eq!(out_m.stop_reason, StopReason::InvalidTarget);
        } else {
            assert_eq!(
                out_m.actions_completed, 1,
                "mode {mode_id} failed: {:?}",
                out_m.stop_reason
            );
        }
    }

    // Herblore with product chance 0.0 (artisan.rs L873)
    c.herblore_recipes.insert(
        "herb_zero".into(),
        HerbloreRecipe {
            id: "herb_zero".into(),
            display_name: "Zero Chance Herb".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "pot_out".into(),
                chance: 0.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let out_herb = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &SkillActionTarget::Herblore {
            recipe_id: "herb_zero".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ..Default::default()
        },
        &mut rng(22),
    );
    assert_eq!(out_herb.actions_completed, 1);
    assert_eq!(out_herb.total_produced("pot_out"), 0);

    // Firemaking depleting ingredients (artisan.rs L1030-1031)
    c.firemaking_recipes.insert(
        "fm_log".into(),
        FiremakingRecipe {
            id: "fm_log".into(),
            display_name: "Burn Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "log".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p_fm = PlayerProfile::default();
    set_item_stock(&mut p_fm, "log", 1);
    let out_fm = simulate_skill_trial(
        &c,
        &p_fm,
        &SkillLoadout::default(),
        &SkillActionTarget::Firemaking {
            recipe_id: "fm_log".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(5),
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut rng(23),
    );
    assert_eq!(out_fm.actions_completed, 1);
    assert_eq!(out_fm.stop_reason, StopReason::IngredientsDepleted);

    // --- Gathering: Woodcutting (L189, L243), Mining (L401, L512, L575-576), Fishing (L826, L836) ---
    c.overgrowth_effects.insert(
        "og_other".into(),
        OvergrowthEffect {
            id: "og_other".into(),
            display_name: "Other OG".into(),
            icon: String::new(),
            applies_to_category: "cat_other".into(),
            bonuses: vec![],
        },
    );
    c.rare_bonuses_events.insert(
        "rb_wc_hp".into(),
        RareBonusesEvent {
            id: "rb_wc_hp".into(),
            display_name: "Tree HP Boost".into(),
            icon: String::new(),
            event_type: "Bonuses".into(),
            chance: 0.0,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Woodcutting", "FlatMaxHealth", 50.0)],
                combat_effect: vec![],
            }),
            charges: 1,
            skill_id: Some("MelvorBase:Woodcutting".into()),
            consumes_on: vec![],
            requirements: vec![],
        },
    );
    let mut sp_og = shop_unlock("sp_og", 0);
    sp_og.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod_local(
                "MelvorBase:Woodcutting",
                "ApplyOvergrowthEffectChance",
                1.0,
                json!({"OvergrowthEffect": "og_other"}),
            )],
            combat_effect: vec![],
        }),
    };
    c.shop_purchases.insert("sp_og".into(), sp_og);
    c.woodcutting_recipes.insert(
        "thick_tree".into(),
        WoodcuttingRecipe {
            id: "thick_tree".into(),
            display_name: "Thick Tree".into(),
            icon: String::new(),
            category: Some("cat_pine".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 20_000.0,
            product: ItemQty {
                item_id: "log".into(),
                quantity: 1,
            },
            base_max_health: 20,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p_wc = PlayerProfile::default();
    p_wc.shop_purchases.insert("sp_og".into(), 1);
    p_wc.active_rare_bonus_events.insert(
        "MelvorBase:Woodcutting".into(),
        ActiveRareBonusEvent {
            event_id: "rb_wc_hp".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    let out_wc = simulate_skill_trial(
        &c,
        &p_wc,
        &SkillLoadout::default(),
        &SkillActionTarget::Woodcutting {
            recipe_id: "thick_tree".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(100.0 / 3600.0),
            ..Default::default()
        },
        &mut rng(24),
    );
    assert!(out_wc.elapsed_ticks > 0);

    // Mining: bonus drop chance 0.0 (L401), min_prospecting jump mid-rock (L512), doubled bar (L575-576)
    c.items.insert(
        "ore_x".into(),
        item("ore_x", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "bar_x".into(),
        item("bar_x", 5, ItemCapabilities::default()),
    );
    c.mining_recipes.insert(
        "rock_x".into(),
        MiningRecipe {
            id: "rock_x".into(),
            display_name: "Rock X".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 30_000.0,
            base_product_chance: 0.01,
            product: ItemQty {
                item_id: "ore_x".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![ChanceItemQty {
                item_id: "ore_x".into(),
                chance: 0.0, // L401
                quantity: 1,
                is_collectable: false,
            }],
            bar_item: Some("bar_x".into()),
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.rare_bonuses_events.insert(
        "rb_mine_prosp".into(),
        RareBonusesEvent {
            id: "rb_mine_prosp".into(),
            display_name: "Prosp Drop".into(),
            icon: String::new(),
            event_type: "Bonuses".into(),
            chance: 0.0,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(
                    "MelvorBase:MiningAction",
                    "FlatMinimumProspecting",
                    -0.5,
                )],
                combat_effect: vec![],
            }),
            charges: 1,
            skill_id: Some("MelvorBase:Mining".into()),
            consumes_on: vec![],
            requirements: vec![],
        },
    );
    let mut sp_mine = shop_unlock("sp_mine", 0);
    sp_mine.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![
                comp_mod("MelvorBase:MiningAction", "FlatMinimumProspecting", 0.5),
                comp_mod("MelvorBase:MiningAction", "BarItemChance", 1.0),
                comp_mod("MelvorBase:MiningAction", "DoublingChance", 1.0),
            ],
            combat_effect: vec![],
        }),
    };
    c.shop_purchases.insert("sp_mine".into(), sp_mine);
    let mut p_mine = PlayerProfile::default();
    p_mine.shop_purchases.insert("sp_mine".into(), 1);
    p_mine.active_rare_bonus_events.insert(
        "MelvorBase:Mining".into(),
        ActiveRareBonusEvent {
            event_id: "rb_mine_prosp".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    let out_mine = simulate_skill_trial(
        &c,
        &p_mine,
        &SkillLoadout::default(),
        &SkillActionTarget::Mining {
            recipe_id: "rock_x".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut rng(25),
    );
    assert_eq!(out_mine.actions_completed, 2);
    assert!(
        out_mine.total_produced("bar_x") >= 4,
        "expected doubled bars"
    );

    // Fishing: junk_item == None with fish_chance == 0.0 (L826) & random_products empty with fish_chance == 1.0 (L836)
    c.fishing_recipes.insert(
        "fish_junk_empty".into(),
        FishingRecipe {
            id: "fish_junk_empty".into(),
            display_name: "Junk Empty".into(),
            icon: String::new(),
            location: "loc1".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 0.0,
            junk_item: None, // L826
            random_products: vec![],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.fishing_recipes.insert(
        "fish_prod_empty".into(),
        FishingRecipe {
            id: "fish_prod_empty".into(),
            display_name: "Prod Empty".into(),
            icon: String::new(),
            location: "loc1".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![], // L836
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for rid in ["fish_junk_empty", "fish_prod_empty"] {
        let out_f = simulate_skill_trial(
            &c,
            &PlayerProfile::default(),
            &SkillLoadout::default(),
            &SkillActionTarget::Fishing {
                recipe_id: rid.into(),
                priority_product_id: None,
            },
            &SkillSimConfig {
                stop_condition: StopCondition::Actions(2),
                ..Default::default()
            },
            &mut rng(26),
        );
        assert_eq!(out_f.actions_completed, 2);
    }

    // --- Hunting: 17+ consecutive trap failures evicting variant cache (hunting.rs L283), journal no-level-up (L502), trap depleting on final action (L994) ---
    c.items.insert(
        "trap_x".into(),
        item(
            "trap_x",
            1,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.hunting_animals.insert(
        "hard_fox".into(),
        HuntingAnimal {
            id: "hard_fox".into(),
            display_name: "Hard Fox".into(),
            icon: String::new(),
            location: "loc1".into(),
            tool: Some("trap_x".into()),
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("snare".into()),
            base_experience: 10.0,
            log_to_journal: true,
            base_journal_tracking_experience: 1.0,
            base_journal_trapping_experience: 1.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 0.001, // >=17 consecutive fails (L283)
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut sp_hunt = shop_unlock("sp_hunt_fail", 0);
    sp_hunt.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: mi2_data::StatKey {
                    stats_type: "MelvorBase:Hunting".into(),
                    name: "TrapSuccessChance".into(),
                },
                value: 0.0001,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: Some(TypedData {
                    kind: "MelvorBase:HuntingFailedTraps".into(),
                    data: json!({}),
                }),
            }],
            combat_effect: vec![],
        }),
    };
    c.shop_purchases.insert("sp_hunt_fail".into(), sp_hunt);
    let mut p_hf = PlayerProfile::default();
    p_hf.shop_purchases.insert("sp_hunt_fail".into(), 1);
    let mut l_hf = SkillLoadout::default();
    l_hf.trap = Some(ConsumableSlotConfig::new("trap_x", DepletionMode::Infinite));
    let out_hf = simulate_skill_trial(
        &c,
        &p_hf,
        &l_hf,
        &SkillActionTarget::Hunting {
            animal_id: "hard_fox".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(30.0 / 3600.0),
            ..Default::default()
        },
        &mut rng(27),
    );
    assert!(out_hf.elapsed_ticks > 0);

    // L994: trap depletes on the SAME action that hits Actions(1)
    c.hunting_animals.insert(
        "easy_fox".into(),
        HuntingAnimal {
            id: "easy_fox".into(),
            display_name: "Easy Fox".into(),
            icon: String::new(),
            location: "loc1".into(),
            tool: Some("trap_x".into()),
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("snare".into()),
            base_experience: 10.0,
            log_to_journal: true,
            base_journal_tracking_experience: 1.0,
            base_journal_trapping_experience: 1.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p_ef = PlayerProfile::default();
    set_item_stock(&mut p_ef, "trap_x", 1);
    let mut l_ef = SkillLoadout::default();
    l_ef.trap = Some(ConsumableSlotConfig::new("trap_x", DepletionMode::Deplete));
    let out_ef = simulate_skill_trial(
        &c,
        &p_ef,
        &l_ef,
        &SkillActionTarget::Hunting {
            animal_id: "easy_fox".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ..Default::default()
        },
        &mut rng(28),
    );
    assert_eq!(out_ef.actions_completed, 1);
    assert_eq!(out_ef.stop_reason, StopReason::ActionsReached);
}

// ============================================================================
// 4. `combat/mod.rs`, `combat/dungeon.rs`, `combat/guild.rs`, `combat/batch.rs`, `combat/slayer.rs`
// ============================================================================

#[test]
fn combat_mod_dungeon_guild_batch_slayer_remaining_branches() {
    // combat/mod.rs L52-54, L60-62: serde defaults on CombatSimConfig
    let c_cfg: CombatSimConfig =
        serde_json::from_str("{}").expect("deserialize default CombatSimConfig");
    assert_eq!(c_cfg.max_duration_hours, 10_000.0);
    assert!(c_cfg.stop_on_death);

    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.items.insert("bread".into(), food_item("bread", 50, None));
    c.items.insert(
        "extra_charm".into(),
        toolbelt_item("extra_charm", "tb_c", vec![], None),
    );
    // Add 9 distinct enemies so guild.rs `previous` (>7) rotates (L238-239)
    let mut wave_enemies = Vec::new();
    for i in 0..9 {
        let eid = format!("gob_{i}");
        c.enemies
            .insert(eid.clone(), enemy(&eid, 1, 1, 1, 0.0, 2000.0));
        wave_enemies.push(eid);
    }
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Attack", 50);
    p.set_skill_level("MelvorBase:Strength", 50);
    p.set_skill_level("MelvorBase:Defence", 50);
    p.set_skill_level("MelvorBase:Hitpoints", 50);

    // combat/mod.rs L690 & L814: unknown Enemy and unknown Dungeon
    let out_unk_e = simulate_combat_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &CombatTarget::Enemy("no_such_enemy".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(30),
    );
    assert_eq!(out_unk_e.stop_reason, CombatStopReason::InvalidTarget);
    let out_unk_d = simulate_combat_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &CombatTarget::Dungeon("no_such_dungeon".into()),
        CombatStopCondition::DungeonClears(1),
        None,
        &mut rng(31),
    );
    assert_eq!(out_unk_d.stop_reason, CombatStopReason::InvalidTarget);

    // combat/mod.rs L851: Dungeon with TargetLevel for untrainable skill
    c.dungeons.insert(
        "dg_9".into(),
        dungeon(
            "dg_9",
            wave_enemies.iter().map(String::as_str).collect(),
            0,
            DropPool::default(),
        ),
    );
    let out_untrain = simulate_combat_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &CombatTarget::Dungeon("dg_9".into()),
        CombatStopCondition::TargetLevel {
            skill_id: "MelvorBase:Ranged".into(),
            target_level: 10,
        },
        None,
        &mut rng(32),
    );
    assert_eq!(out_untrain.stop_reason, CombatStopReason::InvalidTarget);

    // combat/mod.rs L856-857: cancelled dungeon trial
    let cancel = SimJobToken::new();
    cancel.cancel();
    let cfg_cancel = CombatSimConfig {
        cancel_token: Some(cancel.clone()),
        ..Default::default()
    };
    let out_dg_cancel = simulate_combat_trial_with_config(
        &c,
        &p,
        &SkillLoadout::default(),
        &CombatTarget::Dungeon("dg_9".into()),
        CombatStopCondition::DungeonClears(1),
        None,
        &cfg_cancel,
        &mut rng(33),
    );
    assert_eq!(out_dg_cancel.stop_reason, CombatStopReason::Cancelled);

    // combat/batch.rs L38: combat planner with pre-cancelled token
    let runner_c = SimRunner::new(Arc::new(c.clone()), p.clone());
    let _plan_cancel = plan_route(
        &runner_c,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Attack".into(),
                level: 55,
                pin: Some(ChainTarget::Combat(CombatTarget::Enemy("gob_0".into()))),
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: Default::default(),
            deep: false,
        },
        &cancel,
    );

    // combat/dungeon.rs L60, L66, L79, L82, L129-130
    let mut sess = CombatSessionState::new(
        &c,
        &p,
        &SkillLoadout::default(),
        500,
        &CombatSimConfig::default(),
    );
    let empty_dg = Dungeon {
        id: "empty_dg".into(),
        display_name: "Empty".into(),
        icon: String::new(),
        category: String::new(),
        difficulty: None,
        darkness: 0,
        waves: vec![],
        rewards: DropPool::default(),
        passives: vec![],
        effect: None,
        unlock_requirements: vec![],
        display_requirements: vec![],
    };
    let (s_empty, snap_empty) = run_dungeon_clear(
        &c,
        &mut sess,
        &empty_dg,
        &CombatSimConfig::default(),
        None,
        None,
        &mut rng(34),
    );
    assert_eq!(s_empty.kills, 0);
    assert!(snap_empty.is_none());

    let bad_waves_dg = Dungeon {
        id: "bad_dg".into(),
        display_name: "Bad".into(),
        icon: String::new(),
        category: String::new(),
        difficulty: None,
        darkness: 0,
        waves: vec![
            DungeonWave {
                count: 1,
                enemies: vec![],
            }, // L79
            DungeonWave {
                count: 1,
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "missing_enemy".into(), // L82
                    weight: 1.0,
                }],
            },
        ],
        rewards: DropPool::default(),
        passives: vec![],
        effect: None,
        unlock_requirements: vec![],
        display_requirements: vec![],
    };
    let (s_bad, snap_bad) = run_dungeon_clear(
        &c,
        &mut sess,
        &bad_waves_dg,
        &CombatSimConfig::default(),
        None,
        None,
        &mut rng(35),
    );
    assert_eq!(s_bad.kills, 0);
    assert!(snap_bad.is_none());

    let (s_can, _) = run_dungeon_clear(
        &c,
        &mut sess,
        &c.dungeons["dg_9"],
        &cfg_cancel, // L66
        None,
        None,
        &mut rng(36),
    );
    assert_eq!(s_can.kills, 0);

    let w_zero = DungeonWave {
        count: 1,
        enemies: vec![
            DungeonWaveEnemy {
                enemy_id: "gob_0".into(),
                weight: 0.0,
            },
            DungeonWaveEnemy {
                enemy_id: "gob_1".into(),
                weight: 0.0,
            },
        ],
    };
    assert_eq!(roll_wave_enemy(&w_zero, &mut rng(37)), Some("gob_0"));

    // combat/guild.rs L48, L59, L69, L238-239, L302-303
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.mastery_guild_tasks.insert(
        "g_timed_kill".into(),
        MasteryGuildTask {
            id: "g_timed_kill".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemyTime",
                "Data": {
                    "TimeMS": 60000,
                    "Conditions": [
                        {"Type": "MelvorBase:UnknownCondType", "Data": {}},
                        {"Type": "MelvorBase:CharacterUsingCombatStyle", "Data": {"Style": "MelvorBase:Melee", "IsOr": true}}
                    ]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "g_stance_miss".into(),
        MasteryGuildTask {
            id: "g_stance_miss".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": {"PlayerStance": "MelvorBase:Crush"}
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let mut cfg_g = CombatSimConfig::default();
    cfg_g.mastery_skill_id = Some("MelvorBase:Attack".into());
    let out_g = simulate_combat_trial_with_config(
        &c,
        &p,
        &SkillLoadout::default(),
        &CombatTarget::Dungeon("dg_9".into()),
        CombatStopCondition::DungeonClears(1),
        None,
        &cfg_g,
        &mut rng(38),
    );
    assert_eq!(out_g.dungeon_clears, 1);
    assert_eq!(
        out_g.mastery_increments.get("g_timed_kill").copied(),
        Some(9)
    );
    assert_eq!(out_g.mastery_increments.get("g_stance_miss").copied(), None);

    // combat/slayer.rs L206-207, L263, L330-331, L408-409
    let out_sl_unk = run_slayer_master_trial(
        &c,
        &p,
        "missing_master",
        SlayerStopCondition::Tasks(1),
        None,
        &CombatSimConfig::default(),
        &mut rng(39),
    );
    assert_eq!(out_sl_unk.stop_reason, CombatStopReason::InvalidTarget);

    c.combat_areas
        .insert("area_g0".into(), combat_area("area_g0", vec!["gob_0"], 0));
    c.slayer_masters.insert(
        "sm_1".into(),
        slayer_master("sm_1", vec!["missing_area", "area_g0"], vec![]),
    );
    let mut p_sl = p.clone();
    let mut ov_l = SkillLoadout::default();
    ov_l.extra_consumables.insert(
        "tb_c".into(),
        ConsumableSlotConfig {
            item_id: "extra_charm".into(),
            depletion_mode: DepletionMode::Deplete,
            enabled: true,
            quantity_override: Some(5),
        },
    );
    p_sl.slayer_preferences
        .enemy_loadouts
        .insert("gob_0".into(), ov_l);
    let out_sl_can = run_slayer_master_trial(
        &c,
        &p_sl,
        "sm_1",
        SlayerStopCondition::Tasks(1),
        None,
        &cfg_cancel,
        &mut rng(40),
    );
    assert_eq!(out_sl_can.stop_reason, CombatStopReason::Cancelled);

    let out_sl_ok = run_slayer_master_trial(
        &c,
        &p_sl,
        "sm_1",
        SlayerStopCondition::Tasks(1),
        None,
        &CombatSimConfig::default(),
        &mut rng(41),
    );
    assert_eq!(out_sl_ok.tasks_completed, 1);
}

// ============================================================================
// 5. `combat/cache.rs` + `combat/effects.rs` — remaining branches
// ============================================================================

#[test]
fn combat_cache_and_effects_remaining_branches() {
    // --- combat/effects.rs ---
    assert_eq!(CombatSide::Player.component_name(), "Player");
    assert_eq!(CombatSide::Enemy.component_name(), "Enemy");

    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    let mut bleed_def = empty_effect_def("bleed_dot", false);
    bleed_def.proc_interval = Some(500.0);
    bleed_def.proc_count = Some(2);
    bleed_def.max_stacks = Some(5);
    bleed_def.default_stacks_to_add = Some(1);
    bleed_def.damage_per_proc = Some(fixed_dmg(5));
    c.damage_over_time_effects
        .insert("bleed_dot".into(), bleed_def);

    let mut charge_def = empty_effect_def("atk_charge", true);
    charge_def.stacks_required = Some(3);
    charge_def.default_stacks_to_add = Some(1);
    charge_def.remove_on_miss = Some(true);
    charge_def.modifiers = vec![
        comp_mod("MelvorBase:CombatEffect", "PercentDamageTaken", 0.1),
        comp_mod("MelvorBase:CombatEffect", "EffectLifesteal", 0.25),
        comp_mod_local(
            "MelvorBase:Character",
            "FlatEvasionRating",
            10.0,
            json!({"AttackStance": "MelvorBase:Crush"}),
        ),
        comp_mod_local(
            "MelvorBase:Character",
            "PercentEvasionRating",
            0.1,
            json!({"Element": "MelvorBase:Water"}),
        ),
        comp_mod("MelvorBase:Character", "FlatCombatStatValue", 5.0),
        comp_mod("MelvorBase:Character", "PercentCombatStatValue", 0.1),
        comp_mod("MelvorBase:Character", "FlatCombatLevel", 2.0),
        comp_mod("MelvorBase:Character", "UnknownCharStatName", 1.0),
        comp_mod_local(
            "MelvorBase:Target",
            "FlatHitChance",
            0.1,
            json!({"AttackStance": "MelvorBase:Crush"}),
        ),
        comp_mod_local(
            "MelvorBase:Target",
            "PercentDamageTakenFrom",
            0.1,
            json!({"Element": "MelvorBase:Water"}),
        ),
        comp_mod_local(
            "MelvorBase:Target",
            "PercentDamageTakenFromAttacks",
            0.1,
            json!({"AttackStance": "MelvorBase:Crush"}),
        ),
        comp_mod("MelvorBase:Target", "UnknownTargetStatName", 1.0),
    ]
    .into();
    c.attack_charging_effects
        .insert("atk_charge".into(), charge_def);

    let mut stack_def = empty_effect_def("stk_eff", true);
    stack_def.max_stacks = Some(5);
    stack_def.default_stacks_to_add = Some(1);
    c.stacking_effects.insert("stk_eff".into(), stack_def);

    let bleed_spec = ConfiguredEffectSpec::from_json(
        &json!({"Type": "MelvorBase:Bleed", "Data": {"Effect": "bleed_dot"}}),
        &c,
    )
    .expect("Bleed parsed");
    assert_eq!(bleed_spec.kind, EffectKind::Bleed);
    assert!(lookup_combat_effect(&c, EffectKind::Bleed, "bleed_dot").is_some());
    assert!(
        ConfiguredEffectSpec::from_json(
            &json!({"Type": "MelvorBase:Bogus", "Data": {"Effect": "x"}}),
            &c
        )
        .is_none()
    );

    assert!(
        AttackEffectSpec::from_json(
            &json!({
                "Effect": {"Type": "MelvorBase:Bleed", "Data": {"Effect": "bleed_dot"}},
                "AppliesTo": "Nobody"
            }),
            &c
        )
        .is_none()
    );

    let mk_bind = |comp: &str, applies: &str, trig: serde_json::Value| {
        json!({
            "Character": {"Component": comp},
            "Chance": 1.0,
            "Modifier": {
                "Effect": {"Type": "MelvorBase:Bleed", "Data": {"Effect": "bleed_dot"}},
                "AppliesTo": applies,
                "Trigger": trig
            }
        })
    };
    assert!(
        CombatEffectModifierBinding::from_json(
            &mk_bind("Other", "Self", json!({"Type": "MelvorBase:OnDeath"})),
            &c
        )
        .is_none()
    );
    assert!(
        CombatEffectModifierBinding::from_json(
            &mk_bind("Player", "Other", json!({"Type": "MelvorBase:OnDeath"})),
            &c
        )
        .is_none()
    );
    let wa = CombatEffectModifierBinding::from_json(
        &mk_bind(
            "Player",
            "Self",
            json!({"Type": "MelvorBase:WhenAttacked", "Data": {"Type": "WhenAttacked"}}),
        ),
        &c,
    )
    .expect("WhenAttacked sub-trigger");
    assert_eq!(
        wa.trigger,
        CombatEffectTriggerKind::WhenAttacked(WhenAttackedSubTrigger::WhenAttacked)
    );
    assert!(
        CombatEffectModifierBinding::from_json(
            &mk_bind(
                "Player",
                "Self",
                json!({"Type": "MelvorBase:WhenAttacked", "Data": {"Type": "Bogus"}})
            ),
            &c,
        )
        .is_none()
    );
    assert!(
        CombatEffectModifierBinding::from_json(
            &mk_bind("Player", "Self", json!({"Type": "MelvorBase:BogusTrigger"})),
            &c,
        )
        .is_none()
    );

    assert!(matches_on_attack_trigger(
        OnAttackSubTrigger::OnMiss,
        2,
        0,
        2,
        false
    ));
    assert!(matches_on_attack_trigger(
        OnAttackSubTrigger::OnFirstMiss,
        2,
        1,
        1,
        false
    ));
    assert!(matches_on_attack_trigger(
        OnAttackSubTrigger::OnFirstAttackMiss,
        1,
        0,
        1,
        false
    ));
    assert!(matches_when_attacked_trigger(
        WhenAttackedSubTrigger::WhenAttacked,
        1,
        false
    ));
    assert!(matches_when_attacked_trigger(
        WhenAttackedSubTrigger::WhenAttackEvaded,
        0,
        false
    ));

    let mut store = CombatEffectsStore::default();
    let roll = FormulaRollInput {
        min_hit: 1,
        max_hit: 10,
        max_hp: 100,
        current_hp: 100,
        last_attack_damage_dealt: 10,
    };
    store.apply_effect(
        &c,
        &bleed_spec,
        CombatSide::Player,
        CombatSide::Enemy,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng(50),
    );
    let mut bleed_zero = bleed_spec.clone();
    bleed_zero.stacks_to_add = Some(0);
    let r_b0 = store.apply_effect(
        &c,
        &bleed_zero,
        CombatSide::Player,
        CombatSide::Enemy,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng(51),
    );
    assert!(!r_b0.applied_or_reapplied);

    let ch_spec = ConfiguredEffectSpec {
        kind: EffectKind::AttackCharging,
        effect_id: "atk_charge".into(),
        turns: None,
        attacks: None,
        stacks_to_add: Some(1),
        min_stacks: None,
        max_stacks: None,
    };
    store.apply_effect(
        &c,
        &ch_spec,
        CombatSide::Player,
        CombatSide::Player,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng(52),
    );
    assert_eq!(
        store.dynamic_effect_damage_taken(CombatSide::Player, "bleed_dot"),
        0.0
    );
    store.apply_effect(
        &c,
        &ch_spec,
        CombatSide::Player,
        CombatSide::Player,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng(53),
    );
    let mut ch_zero = ch_spec.clone();
    ch_zero.stacks_to_add = Some(0);
    let r_c0 = store.apply_effect(
        &c,
        &ch_zero,
        CombatSide::Player,
        CombatSide::Player,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng(54),
    );
    assert!(!r_c0.applied_or_reapplied);
    store.apply_effect(
        &c,
        &ch_spec,
        CombatSide::Player,
        CombatSide::Player,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng(55),
    );
    assert!((store.dynamic_effect_lifesteal(CombatSide::Player, "bleed_dot") - 0.25).abs() < 1e-9);
    let dmods = compute_dynamic_char_mods(
        &store,
        CombatSide::Player,
        "MelvorBase:Melee",
        "MelvorBase:Stab",
        "MelvorBase:Fire",
        &["MelvorBase:Normal".into()],
        "MelvorBase:Melee",
        "MelvorBase:Stab",
        "MelvorBase:Fire",
    );
    assert_eq!(dmods.flat_evasion_rating, 0.0);
    assert_eq!(dmods.flat_hit_chance, 0.0);
    store.on_attacked(CombatSide::Player, false);
    assert!(store.list(CombatSide::Player).is_empty());

    let stk_spec = ConfiguredEffectSpec {
        kind: EffectKind::Stacking,
        effect_id: "stk_eff".into(),
        turns: None,
        attacks: None,
        stacks_to_add: Some(1),
        min_stacks: None,
        max_stacks: None,
    };
    store.apply_effect(
        &c,
        &stk_spec,
        CombatSide::Player,
        CombatSide::Player,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng(56),
    );
    let mut stk_zero = stk_spec.clone();
    stk_zero.stacks_to_add = Some(0);
    assert!(
        !store
            .apply_effect(
                &c,
                &stk_zero,
                CombatSide::Player,
                CombatSide::Player,
                0,
                false,
                0.0,
                roll,
                roll,
                "MelvorBase:Normal",
                false,
                false,
                false,
                &mut rng(57)
            )
            .applied_or_reapplied
    );

    // collect_combat_effect_modifiers edge branches (L592, L603, L696-700, L706, L717, L728, L735)
    let mut c_col = c.clone();
    let ce_zero_chance = json!({
        "Character": {"Component": "Player"},
        "Chance": 0.0,
        "Modifier": {
            "Effect": {"Type": "MelvorBase:Bleed", "Data": {"Effect": "bleed_dot"}},
            "AppliesTo": "Target",
            "Trigger": {"Type": "MelvorBase:OnDeath"}
        }
    });
    let ce_bundle = ModifierBundle {
        global: vec![],
        component: vec![],
        combat_effect: vec![ce_zero_chance],
    };
    c_col.combat_area_categories.insert(
        "cat_ce".into(),
        CombatAreaCategory {
            id: "cat_ce".into(),
            display_name: "Cat CE".into(),
            icon: String::new(),
            description: None,
            bonuses: Some(ce_bundle.clone()),
        },
    );
    let mut area_ce = combat_area("area_ce", vec![], 0);
    area_ce.category = "cat_ce".into();
    c_col.combat_areas.insert("area_ce".into(), area_ce);
    let mut dg_ce = dungeon("dg_ce", vec![], 0, DropPool::default());
    dg_ce.category = "cat_ce".into();
    c_col.dungeons.insert("dg_ce".into(), dg_ce);
    c_col.astrology_nodes.insert(
        "n_nobonus".into(),
        AstrologyNode {
            id: "n_nobonus".into(),
            display_name: "No Bonus".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: None,
            unlock_requirements: vec![],
        },
    );
    c_col.astrology_constellations.insert(
        "c_ce".into(),
        AstrologyConstellation {
            id: "c_ce".into(),
            display_name: "C CE".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![],
            minor_nodes: vec!["n_nobonus".into()],
            minor_nodes_per_major_node: 0,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: Some(ce_bundle.clone()),
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p_col = PlayerProfile::default();
    p_col.astrology_constellations.insert(
        "c_ce".into(),
        AstrologyConstellationState {
            knowledge: 0.0,
            unlocked_minor_nodes: BTreeSet::from(["n_nobonus".into()]),
            unlocked_major_nodes: BTreeSet::new(),
        },
    );
    let cond_ctx = CombatEffectConditionContext {
        profile: Some(&p_col),
        player_style: "MelvorBase:Melee",
        player_stance: "MelvorBase:Stab",
        enemy_style: "MelvorBase:Melee",
        enemy_stance: "MelvorBase:Stab",
        player_spell_id: None,
        combat_area_id: Some("area_ce"),
        combat_area_category_id: Some("cat_ce"),
        fighting_slayer_task: false,
        active_equipment_slots: &[],
        active_prayers: &[],
        area_effect_magnitude: 0,
    };
    let res_a = collect_combat_effect_modifiers(
        &c_col,
        &SkillLoadout::default(),
        &[],
        &[],
        None,
        &[],
        None,
        "MelvorBase:Stab",
        &["unknown_passive".into()],
        Some("area_ce"),
        &cond_ctx,
    );
    assert!(res_a.is_empty());
    let res_d = collect_combat_effect_modifiers(
        &c_col,
        &SkillLoadout::default(),
        &[],
        &[],
        None,
        &[],
        None,
        "MelvorBase:Stab",
        &[],
        Some("dg_ce"),
        &cond_ctx,
    );
    assert!(res_d.is_empty());
    let res_u = collect_combat_effect_modifiers(
        &c_col,
        &SkillLoadout::default(),
        &[],
        &[],
        None,
        &[],
        None,
        "MelvorBase:Stab",
        &[],
        Some("unknown_area"),
        &cond_ctx,
    );
    assert!(res_u.is_empty());

    // --- combat/cache.rs ---
    let cache = MicroBracketCache::with_sample_count(4);
    assert_eq!(cache.sample_count(), 8);

    let empty_entry = MicroBracketEntry::from_samples(vec![], None, 0, 100.0);
    assert!(empty_entry.draw_sample(&mut rng(60)).is_none());

    let mut cc = GameCatalog::default();
    add_combat_foundation(&mut cc);
    cc.items
        .insert("bread".into(), food_item("bread", 50, None));
    cc.items.insert(
        "bow".into(),
        equip_item(
            "bow",
            10,
            "MelvorBase:Weapon",
            Some(WeaponCapability {
                weapon_type: "MelvorBase:Bow".into(),
                damage_type: "MelvorBase:Normal".into(),
                required_ammo_type: Some("MelvorBase:Arrows".into()),
                elements: vec!["MelvorBase:Fire".into()],
            }),
            None,
            None,
        ),
    );
    cc.items.insert(
        "arrow".into(),
        equip_item(
            "arrow",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrows"),
        ),
    );
    cc.items.insert(
        "rune_f".into(),
        item("rune_f", 1, ItemCapabilities::default()),
    );
    cc.items.insert(
        "rune_i".into(),
        item("rune_i", 1, ItemCapabilities::default()),
    );
    cc.items.insert(
        "staff".into(),
        equip_item(
            "staff",
            10,
            "MelvorBase:Weapon",
            Some(WeaponCapability {
                weapon_type: "MelvorBase:Staff".into(),
                damage_type: "MelvorBase:Normal".into(),
                required_ammo_type: None,
                elements: vec!["MelvorBase:Fire".into()],
            }),
            None,
            None,
        ),
    );
    cc.magic_spells.insert(
        "fire_bolt".into(),
        MagicSpell {
            id: "fire_bolt".into(),
            display_name: "Fire Bolt".into(),
            icon: String::new(),
            book: "Standard".into(),
            element: "MelvorBase:Fire".into(),
            stats: CombatStatsBlock::default(),
            rune_costs: vec![ItemQty {
                item_id: "rune_f".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    cc.imbuements.insert(
        "fire_imb".into(),
        Imbuement {
            id: "fire_imb".into(),
            display_name: "Fire Imb".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_i".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            bonuses: None,
        },
    );
    cc.prayers.insert(
        "pr1".into(),
        Prayer {
            id: "pr1".into(),
            display_name: "Pr1".into(),
            icon: String::new(),
            fits_in_slot: "s1".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 5,
            },
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );
    cc.enemies
        .insert("e1".into(), enemy("e1", 5, 1, 1, 0.0, 2000.0));
    cc.shop_purchases
        .insert("ae".into(), auto_eat_shop("ae", 0.4, 0.8, 1.0));

    let mut pc = PlayerProfile::default();
    pc.set_skill_level("MelvorBase:Attack", 30);
    pc.set_skill_level("MelvorBase:Strength", 30);
    pc.set_skill_level("MelvorBase:Ranged", 30);
    pc.set_skill_level("MelvorBase:Magic", 30);
    pc.set_skill_level("MelvorBase:Hitpoints", 30);
    pc.shop_purchases.insert("ae".into(), 1);
    pc.owned_pool.set_currency("MelvorBase:PrayerPoints", 2);
    set_item_stock(&mut pc, "bread", 50);
    set_item_stock(&mut pc, "arrow", 0);
    set_item_stock(&mut pc, "rune_f", 100);
    set_item_stock(&mut pc, "rune_i", 1);

    let mut lc = SkillLoadout::default();
    lc.food = Some(ConsumableSlotConfig::new("bread", DepletionMode::Infinite));
    lc.equipment
        .insert("MelvorBase:Weapon".into(), "staff".into());
    lc.magic_spell = Some("fire_bolt".into());
    lc.magic_imbuement = Some("fire_imb".into());
    lc.rune_depletion_mode = DepletionMode::Deplete;
    lc.prayer_depletion_mode = DepletionMode::Deplete;
    lc.prayers.insert("s1".into(), "pr1".into());
    lc.extra_consumables.insert(
        "extra_a".into(),
        ConsumableSlotConfig::new("bread", DepletionMode::Deplete),
    );

    let cfg_pinned = CombatSimConfig {
        time_weather: Some(TimeWeatherConfig::Pinned {
            day_segment: Some("night".into()),
            weather_type: Some("rain".into()),
        }),
        ..Default::default()
    };
    let mut sess_c = CombatSessionState::new(&cc, &pc, &lc, 300, &cfg_pinned);
    let _k = build_bracket_key(&pc, &lc, &sess_c.mask, "e1", None, false, &cfg_pinned);

    let can_tok = SimJobToken::new();
    can_tok.cancel();
    let cfg_can = CombatSimConfig {
        cancel_token: Some(can_tok),
        ..Default::default()
    };
    assert!(
        cache
            .get_or_populate(&cc, &mut sess_c, "e1", None, false, &cfg_can)
            .is_none()
    );

    assert!(!can_safely_bootstrap_next(&cc, &sess_c, &empty_entry));

    let mut sample_ok = EncounterSample::default();
    sample_ok.survived = true;
    sample_ok.kills = 1;
    sample_ok.elapsed_ticks = 60;
    sample_ok.ammo_consumed = 1;
    sample_ok.prayer_points_consumed = 5;
    sample_ok.runes_consumed = BTreeMap::from([("rune_f".into(), 2)]);
    sample_ok.required_items = BTreeMap::from([("bread".into(), 100)]);
    let entry_lethal = MicroBracketEntry::from_samples(vec![sample_ok.clone()], None, 500, 100.0);
    assert!(!can_safely_bootstrap_next(&cc, &sess_c, &entry_lethal));

    let mut lc_nofood = lc.clone();
    lc_nofood.food = None;
    let sess_nofood =
        CombatSessionState::new(&cc, &pc, &lc_nofood, 300, &CombatSimConfig::default());
    let entry_safe_nosnap =
        MicroBracketEntry::from_samples(vec![sample_ok.clone()], None, 5, 100.0);
    assert!(!can_safely_bootstrap_next(
        &cc,
        &sess_nofood,
        &entry_safe_nosnap
    ));

    assert!(!can_safely_bootstrap_next(&cc, &sess_c, &entry_safe_nosnap));

    let mut lc_imb = lc.clone();
    lc_imb.prayers.clear();
    let def_cfg = CombatSimConfig::default();
    let sess_imb = CombatSessionState::new(&cc, &pc, &lc_imb, 300, &def_cfg);
    let mask_imb = ActiveConsumableMask::initial(&cc, &pc, &lc_imb, &def_cfg);
    let snap_imb = build_fight_snapshot(
        &cc,
        &pc,
        &lc_imb,
        &mask_imb,
        &cc.enemies["e1"],
        "MelvorBase:Stab",
        None,
        false,
        &def_cfg,
    );
    let entry_imb =
        MicroBracketEntry::from_samples(vec![sample_ok.clone()], Some(snap_imb), 5, 100.0);
    assert!(!can_safely_bootstrap_next(&cc, &sess_imb, &entry_imb));

    let mut pc_low_r = pc.clone();
    set_item_stock(&mut pc_low_r, "rune_f", 2);
    let mut lc_r = lc_imb.clone();
    lc_r.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Infinite));
    let mut sess_r = CombatSessionState::new(&cc, &pc_low_r, &lc_r, 300, &def_cfg);
    assert!(!can_safely_bootstrap_next(&cc, &sess_r, &entry_safe_nosnap));

    set_item_stock(&mut pc_low_r, "rune_f", 100);
    let sess_req = CombatSessionState::new(&cc, &pc_low_r, &lc_r, 300, &def_cfg);
    assert!(!can_safely_bootstrap_next(
        &cc,
        &sess_req,
        &entry_safe_nosnap
    ));

    let mut lc_bow = SkillLoadout::default();
    lc_bow.food = Some(ConsumableSlotConfig::new("bread", DepletionMode::Infinite));
    lc_bow
        .equipment
        .insert("MelvorBase:Weapon".into(), "bow".into());
    lc_bow
        .equipment
        .insert("MelvorBase:Ammo".into(), "arrow".into());
    lc_bow.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Deplete));
    let sess_bow = CombatSessionState::new(&cc, &pc, &lc_bow, 300, &def_cfg);
    let mask_bow = ActiveConsumableMask::initial(&cc, &pc, &lc_bow, &def_cfg);
    let snap_bow = build_fight_snapshot(
        &cc,
        &pc,
        &lc_bow,
        &mask_bow,
        &cc.enemies["e1"],
        "MelvorBase:Stab",
        None,
        false,
        &def_cfg,
    );
    let entry_bow =
        MicroBracketEntry::from_samples(vec![sample_ok.clone()], Some(snap_bow), 5, 100.0);
    assert!(!can_safely_bootstrap_next(&cc, &sess_bow, &entry_bow));

    apply_bootstrapped_sample_to_session(
        &cc,
        &mut sess_r,
        &sample_ok,
        &entry_safe_nosnap,
        &def_cfg,
    );
    assert_eq!(sess_r.kills_so_far, 1);

    let mut lc_pop1 = SkillLoadout::default();
    lc_pop1
        .equipment
        .insert("MelvorBase:Weapon".into(), "bow".into());
    lc_pop1
        .equipment
        .insert("MelvorBase:Ammo".into(), "arrow".into());
    lc_pop1.extra_consumables.insert(
        "c_arr".into(),
        ConsumableSlotConfig::new("arrow", DepletionMode::Deplete),
    );
    let mut pc_pop = pc.clone();
    set_item_stock(&mut pc_pop, "arrow", 50);
    let mut sess_pop1 = CombatSessionState::new(&cc, &pc_pop, &lc_pop1, 300, &def_cfg);
    let _e_pop1 = cache.get_or_populate(&cc, &mut sess_pop1, "e1", None, false, &def_cfg);

    let mut lc_pop2 = SkillLoadout::default();
    lc_pop2.ammo = Some(ConsumableSlotConfig {
        item_id: "arrow".into(),
        depletion_mode: DepletionMode::Deplete,
        enabled: false,
        quantity_override: None,
    });
    let mut sess_pop2 = CombatSessionState::new(&cc, &pc_pop, &lc_pop2, 300, &def_cfg);
    let _e_pop2 = cache.get_or_populate(&cc, &mut sess_pop2, "e1", None, false, &def_cfg);
}

// ============================================================================
// 6. `combat/tick.rs` — high-density matrix covering remaining production branches
// ============================================================================

#[test]
fn combat_tick_rs_snapshot_and_worst_case_matrix() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    c.attacks.insert(
        "atk_bad_dmg".into(),
        Attack {
            id: "atk_bad_dmg".into(),
            display_name: "Bad Dmg".into(),
            damage_type: None,
            hits: vec![
                json!({"Count": 1, "Interval": 100.0, "Damage": [{"Type": "MelvorBase:UnknownDmg", "Data": {}}]}),
                json!({"Count": 1, "Interval": 100.0}),
            ],
            is_avoidable: true,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    c.attacks.insert(
        "atk_no_ratios".into(),
        Attack {
            id: "atk_no_ratios".into(),
            display_name: "No Ratios".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 100.0,
                "Damage": [
                    {"Character": "Attacker", "Formula": {"Type": "MelvorBase:NormalDamage", "Data": {"Percent": 1.0}}},
                    fixed_dmg(10)
                ]
            })],
            is_avoidable: true,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let mk_style = |id: &str, kind: &str, uses_spells: bool| mi2_data::CombatStyle {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        max_hitpoints_level: "MelvorBase:Hitpoints".into(),
        max_ward_stat: "MelvorBase:MaxWard".into(),
        armour_stat: "MelvorBase:Armour".into(),
        lifesteal_stat: "MelvorBase:Lifesteal".into(),
        attack_interval_stat: "MelvorBase:AttackInterval".into(),
        accuracy_rating_levels: vec![],
        evasion_levels: vec![],
        max_hit_formula: Some(TypedData {
            kind: kind.into(),
            data: json!({}),
        }),
        combat_level_ratios: vec![],
        uses_spells,
    };
    c.combat_styles.insert(
        "MelvorBase:Melee".into(),
        mk_style("MelvorBase:Melee", "MelvorBase:StrengthBonus", false),
    );
    c.combat_styles.insert(
        "MelvorBase:Magic".into(),
        mk_style("MelvorBase:Magic", "MelvorBase:DamageBonus", true),
    );

    let mut e_zero = enemy("e_zero", 20, 10, 10, 5.0, 2000.0);
    e_zero.attacks = vec![AttackChance {
        attack_id: "atk_bad_dmg".into(),
        chance: 0.0,
    }];
    e_zero.stances = vec![
        EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 0.0,
        },
        EnemyStanceWeight {
            stance_id: "MelvorBase:Crush".into(),
            weight: 0.0,
        },
    ];
    c.enemies.insert("e_zero".into(), e_zero);
    assert_eq!(
        roll_enemy_stance(&c.enemies["e_zero"], &mut rng(70)),
        "MelvorBase:Stab"
    );

    let mut dot_stack = empty_effect_def("dot_stk", false);
    dot_stack.max_stacks = Some(3);
    dot_stack.modifiers = vec![comp_mod("MelvorBase:Target", "PercentDamageTaken", 0.1)].into();
    c.damage_over_time_effects
        .insert("dot_stk".into(), dot_stack);

    let mut e_rich = enemy("e_rich", 50, 20, 20, 10.0, 2000.0);
    e_rich.attacks = vec![
        AttackChance {
            attack_id: "atk_bad_dmg".into(),
            chance: 0.3,
        },
        AttackChance {
            attack_id: "atk_bad_dmg".into(),
            chance: 0.3,
        },
        AttackChance {
            attack_id: "atk_no_ratios".into(),
            chance: 0.4,
        },
    ];
    e_rich.passives = vec!["p_shared".into()];
    c.enemies.insert("e_rich".into(), e_rich);

    c.combat_passives.insert(
        "p_shared".into(),
        CombatPassive {
            id: "p_shared".into(),
            display_name: "Shared".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![
                    comp_mod_local("MelvorBase:Character", "PercentCombatStatValue", 0.1, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "CombatStat": "MelvorBase:MeleeStrengthBonus"})),
                    comp_mod_local("MelvorBase:Character", "FlatCombatLevel", 5.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}, "CombatLevel": "MelvorBase:Attack"})),
                    comp_mod_local("MelvorBase:Character", "PercentPowerRating", 0.1, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "DamageType": "MelvorBase:Normal"})),
                    comp_mod_local("MelvorBase:Target", "PercentResistance", 0.1, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "DamageType": "MelvorBase:Normal"})),
                    comp_mod_local("MelvorBase:Character", "DisableLifesteal", 1.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}})),
                    comp_mod_local("MelvorBase:Character", "FlatCriticalHitChance", 0.5, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}})),
                    comp_mod_local("MelvorBase:Target", "ImmunityFrom", 1.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}})),
                ],
                combat_effect: vec![
                    json!({
                        "Character": {"Component": "Player"},
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "dot_stk"}},
                            "AppliesTo": "Self",
                            "Trigger": {"Type": "MelvorBase:OnDeath"}
                        }
                    }),
                    json!({
                        "Character": {"Component": "Player"},
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "dot_stk"}},
                            "AppliesTo": "Self",
                            "Trigger": {"Type": "MelvorBase:FoodEaten", "Data": {"IsAutoEat": false}}
                        }
                    }),
                    json!({
                        "Character": {"Component": "Enemy"},
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "dot_stk"}},
                            "AppliesTo": "Target",
                            "Trigger": {"Type": "MelvorBase:OnAttack", "Data": {"Type": "OnHit"}}
                        }
                    }),
                ],
            },
        },
    );
    let mut area_dup = combat_area("area_dup", vec!["e_rich"], 0);
    area_dup.passives = vec!["p_shared".into()];
    c.combat_areas.insert("area_dup".into(), area_dup);

    c.equipment_slots.insert(
        "MelvorBase:Ammo".into(),
        mi2_data::EquipmentSlot {
            id: "MelvorBase:Ammo".into(),
            display_name: "Ammo".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![req_level("MelvorBase:Ranged", 99)],
        },
    );
    c.equipment_slots.insert(
        "MelvorBase:Head".into(),
        mi2_data::EquipmentSlot {
            id: "MelvorBase:Head".into(),
            display_name: "Head".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![req_level("MelvorBase:Defence", 99)],
        },
    );
    c.toolbelt_slots.insert(
        "locked_tb".into(),
        ToolbeltSlot {
            id: "locked_tb".into(),
            display_name: "Locked TB".into(),
            skill_id: None,
            fits_type: "tb_t".into(),
            unlock_requirements: vec![req_level("MelvorBase:Attack", 99)],
        },
    );
    c.toolbelt_slots.insert(
        "open_tb".into(),
        ToolbeltSlot {
            id: "open_tb".into(),
            display_name: "Open TB".into(),
            skill_id: None,
            fits_type: "tb_t".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "head_item".into(),
        equip_item("head_item", 1, "MelvorBase:Head", None, None, None),
    );
    c.items.insert(
        "ring_dis".into(),
        equip_item("ring_dis", 1, "MelvorBase:RingSlot2", None, None, None),
    );
    c.items.insert(
        "pot_notb".into(),
        item("pot_notb", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "tb_empty_co".into(),
        toolbelt_item("tb_empty_co", "tb_t", vec![], None),
    );
    c.items.insert(
        "tb_with_co".into(),
        toolbelt_item(
            "tb_with_co",
            "tb_t",
            vec![TypedData {
                kind: "MelvorBase:EnemyKilled".into(),
                data: json!({}),
            }],
            None,
        ),
    );
    let mut ammo_prot = equip_item(
        "ammo_prot",
        1,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrows"),
    );
    ammo_prot
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .protection_ratings
        .insert("MelvorBase:Normal".into(), 10.0);
    c.items.insert("ammo_prot".into(), ammo_prot);
    c.items.insert(
        "ammo_set".into(),
        equip_item(
            "ammo_set",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrows"),
        ),
    );
    c.equipment_set_bonuses.insert(
        "set_ammo".into(),
        EquipmentSetBonus {
            id: "set_ammo".into(),
            display_name: "Set Ammo".into(),
            items: vec!["ammo_set".into()],
            bonuses: vec![],
            applies_to: vec![],
        },
    );
    c.items.insert(
        "ammo_noeq".into(),
        item("ammo_noeq", 1, ItemCapabilities::default()),
    );

    let mut p = PlayerProfile::default();
    p.skills.insert(
        "MelvorBase:Attack".into(),
        SkillProgress { level: 0, xp: 0.0 },
    );

    let mut l = SkillLoadout::default();
    l.equipment
        .insert("MelvorBase:RingSlot2".into(), "ring_dis".into());
    l.equipment
        .insert("MelvorBase:Head".into(), "head_item".into());
    l.ammo = Some(ConsumableSlotConfig {
        item_id: "ammo_set".into(),
        depletion_mode: DepletionMode::Deplete,
        enabled: true,
        quantity_override: Some(5),
    });
    l.potion = Some(ConsumableSlotConfig {
        item_id: "pot_notb".into(),
        depletion_mode: DepletionMode::Deplete,
        enabled: true,
        quantity_override: Some(3),
    });
    l.toolbelt.insert("locked_tb".into(), "tb_with_co".into());
    l.toolbelt.insert("open_tb".into(), "tb_empty_co".into());
    l.extra_consumables.insert(
        "locked_tb".into(),
        ConsumableSlotConfig {
            item_id: "tb_with_co".into(),
            depletion_mode: DepletionMode::Deplete,
            enabled: true,
            quantity_override: Some(2),
        },
    );
    l.extra_consumables.insert(
        "dis_extra".into(),
        ConsumableSlotConfig {
            item_id: "head_item".into(),
            depletion_mode: DepletionMode::Deplete,
            enabled: false,
            quantity_override: Some(0),
        },
    );

    let cfg = CombatSimConfig::default();
    let mut sess = CombatSessionState::new(&c, &p, &l, 100, &cfg);
    assert_eq!(sess.profile.skill_level("MelvorBase:Attack"), 1);
    assert!(!sess.consume_stock("pot_notb", 99, DepletionMode::Deplete));
    assert!(!sess.award_skill_xp("MelvorBase:Attack", 0.0, &cfg));
    sess.profile
        .skills
        .insert("custom_zero".into(), SkillProgress { level: 0, xp: 0.0 });
    sess.award_skill_xp("custom_zero", 10.0, &cfg);
    sess.award_skill_xp("brand_new_skill", 10.0, &cfg);

    let mask = ActiveConsumableMask::initial(&c, &p, &l, &cfg);
    let snap = build_fight_snapshot(
        &c,
        &p,
        &l,
        &mask,
        &c.enemies["e_rich"],
        "MelvorBase:Stab",
        Some("area_dup"),
        false,
        &cfg,
    );
    let p_live = compute_live_stats(
        &c,
        &snap.player_base_levels,
        &snap.player_base_stats,
        &snap.player_static_mods,
        &Default::default(),
        &snap.player_style,
        &snap.player_stance,
        &snap.enemy_stance,
        &snap.relevant_damage_types,
        0,
        false,
    );
    let e_live = compute_live_stats(
        &c,
        &snap.enemy_base_levels,
        &snap.enemy_base_stats,
        &snap.enemy_static_mods,
        &Default::default(),
        &snap.enemy_style,
        &snap.enemy_stance,
        &snap.player_stance,
        &snap.relevant_damage_types,
        0,
        true,
    );
    let worst = compute_enemy_worst_case_hit(&c, &snap, &p_live, &e_live);
    assert_eq!(worst, 0, "immune player must have 0 worst-case hit");
    let mut p_live_vuln = p_live.clone();
    p_live_vuln.immunity_from = 0.0;
    let worst_vuln = compute_enemy_worst_case_hit(&c, &snap, &p_live_vuln, &e_live);
    assert!(
        worst_vuln > 0,
        "expected positive worst-case hit without immunity, got {worst_vuln}"
    );
    assert_eq!(p_live.lifesteal, 0.0);
    let _m_live = compute_live_stats(
        &c,
        &snap.player_base_levels,
        &snap.player_base_stats,
        &snap.player_static_mods,
        &Default::default(),
        "MelvorBase:Magic",
        "MelvorBase:MagicStandard",
        &snap.enemy_stance,
        &snap.relevant_damage_types,
        0,
        false,
    );

    for ammo_id in ["missing_ammo", "ammo_set", "ammo_noeq", "ammo_prot"] {
        let mut l2 = SkillLoadout::default();
        l2.ammo = Some(ConsumableSlotConfig::new(ammo_id, DepletionMode::Infinite));
        let mut cfg_ign = CombatSimConfig::default();
        cfg_ign.ignore_unlock_requirements = true;
        let m2 = ActiveConsumableMask::initial(&c, &p, &l2, &cfg_ign);
        let _s = build_fight_snapshot(
            &c,
            &p,
            &l2,
            &m2,
            &c.enemies["e_zero"],
            "MelvorBase:Stab",
            Some("unknown_area"),
            false,
            &cfg_ign,
        );
    }

    let mut p_rb = p.clone();
    p_rb.active_rare_bonus_events.insert(
        "MelvorBase:Combat".into(),
        ActiveRareBonusEvent {
            event_id: "rb_c".into(),
            charges_left: 3,
            is_activated: true,
        },
    );
    let mut sess_rb = CombatSessionState::new(&c, &p_rb, &SkillLoadout::default(), 100, &cfg);
    assert!(!sess_rb.advance_rare_event_timer(3600));
    assert_eq!(
        sess_rb
            .active_rare_bonus_event
            .as_ref()
            .unwrap()
            .charges_left,
        2
    );

    let mut out_m = CombatTrialOutcome::default();
    out_m.runes_consumed.insert("rune_f".into(), 3);
    out_m.consumables_consumed.insert("pot_a".into(), 2);
    let mut samp_m = EncounterSample::default();
    samp_m.required_items.insert("rune_f".into(), 2);
    samp_m.required_items.insert("pot_a".into(), 1);
    merge_sample_into_outcome(&mut out_m, &samp_m);
    assert_eq!(out_m.required_items.get("rune_f").copied(), Some(5));
    assert_eq!(out_m.required_items.get("pot_a").copied(), Some(3));

    let mut p_hi = PlayerProfile::default();
    p_hi.set_skill_level("MelvorBase:Attack", 50);
    let out_reached = simulate_combat_trial(
        &c,
        &p_hi,
        &SkillLoadout::default(),
        &CombatTarget::Enemy("e_zero".into()),
        CombatStopCondition::TargetLevel {
            skill_id: "MelvorBase:Attack".into(),
            target_level: 10,
        },
        None,
        &mut rng(71),
    );
    assert_eq!(
        out_reached.stop_reason,
        CombatStopReason::TargetLevelReached
    );
    assert_eq!(out_reached.kills, 0);
}

#[test]
fn combat_tick_rs_live_mechanics_spawn_interrupt_triggers_and_lethal_food() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.shop_purchases
        .insert("ae".into(), auto_eat_shop("ae", 0.5, 0.9, 1.0));
    let spawn_and_slayer_bundle = ModifierBundle {
        global: vec![GlobalModifier {
            stat_group: "GlobalPercentXpGained".into(),
            value: 0.05,
            condition: None,
            scaling: None,
        }],
        component: vec![comp_mod(
            "MelvorBase:Combat",
            "FlatEnemySpawnInterval",
            -100.0,
        )],
        combat_effect: vec![],
    };
    c.items.insert(
        "sp_food".into(),
        food_item("sp_food", 40, Some(spawn_and_slayer_bundle.clone())),
    );
    c.items.insert(
        "sp_ammo".into(),
        equip_item(
            "sp_ammo",
            1,
            "MelvorBase:Ammo",
            None,
            Some(spawn_and_slayer_bundle.clone()),
            Some("MelvorBase:Arrows"),
        ),
    );
    c.items.insert(
        "sp_pot".into(),
        toolbelt_item(
            "sp_pot",
            "tb_p",
            vec![TypedData {
                kind: "MelvorBase:EnemyKilled".into(),
                data: json!({}),
            }],
            Some(spawn_and_slayer_bundle.clone()),
        ),
    );
    c.items.insert(
        "rune_i".into(),
        item("rune_i", 1, ItemCapabilities::default()),
    );
    let mut bow_f = equip_item(
        "bow_f",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Normal".into(),
            required_ammo_type: Some("MelvorBase:Arrows".into()),
            elements: vec!["MelvorBase:Fire".into()],
        }),
        None,
        None,
    );
    bow_f
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    bow_f
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 80.0);
    bow_f
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedAttackBonus".into(), 200.0);
    c.items.insert("bow_f".into(), bow_f);
    c.imbuements.insert(
        "sp_imb".into(),
        Imbuement {
            id: "sp_imb".into(),
            display_name: "Sp Imb".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_i".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            bonuses: Some(spawn_and_slayer_bundle.clone()),
        },
    );
    c.prayers.insert(
        "sp_pr".into(),
        Prayer {
            id: "sp_pr".into(),
            display_name: "Sp Pr".into(),
            icon: String::new(),
            fits_in_slot: "ps1".into(),
            bonuses: Some(spawn_and_slayer_bundle.clone()),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 2,
            },
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );
    let mut linger_dot = empty_effect_def("linger_dot", false);
    linger_dot.proc_interval = Some(500.0);
    linger_dot.proc_count = Some(20);
    linger_dot.damage_per_proc = Some(fixed_dmg(5));
    c.damage_over_time_effects
        .insert("linger_dot".into(), linger_dot);
    let mut eat_buff = empty_effect_def("eat_buff", true);
    eat_buff.default_turns = Some(2);
    c.turn_counting_effects.insert("eat_buff".into(), eat_buff);
    c.combat_passives.insert(
        "p_linger".into(),
        CombatPassive {
            id: "p_linger".into(),
            display_name: "Linger".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![],
                combat_effect: vec![
                    json!({
                        "Character": {"Component": "Enemy"},
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "linger_dot"}},
                            "AppliesTo": "Target",
                            "Trigger": {"Type": "MelvorBase:OnAttack", "Data": {"Type": "OnAttack"}}
                        }
                    }),
                    json!({
                        "Character": {"Component": "Player"},
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": {"Type": "MelvorBase:TurnCounting", "Data": {"Effect": "eat_buff"}},
                            "AppliesTo": "Self",
                            "Trigger": {"Type": "MelvorBase:FoodEaten", "Data": {"IsAutoEat": true}}
                        }
                    }),
                ],
            },
        },
    );
    let mut e_dot = enemy("e_dot", 15, 25, 10, 5.0, 900.0);
    e_dot.passives = vec!["p_linger".into()];
    c.enemies.insert("e_dot".into(), e_dot);
    c.combat_areas
        .insert("area_dot".into(), combat_area("area_dot", vec!["e_dot"], 0));
    c.slayer_masters.insert(
        "sm_dot".into(),
        slayer_master("sm_dot", vec!["area_dot"], vec![]),
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Ranged", 60);
    p.set_skill_level("MelvorBase:Defence", 60);
    p.set_skill_level("MelvorBase:Hitpoints", 80);
    p.set_skill_level("MelvorBase:Slayer", 1);
    p.shop_purchases.insert("ae".into(), 1);
    set_item_stock(&mut p, "sp_food", 200);
    set_item_stock(&mut p, "sp_ammo", 200);
    set_item_stock(&mut p, "sp_pot", 50);
    set_item_stock(&mut p, "rune_i", 200);
    p.owned_pool.set_currency("MelvorBase:PrayerPoints", 500);

    let mut l_sl = SkillLoadout::default();
    l_sl.equipment
        .insert("MelvorBase:Weapon".into(), "bow_f".into());
    l_sl.equipment
        .insert("MelvorBase:Ammo".into(), "sp_ammo".into());
    l_sl.food = Some(ConsumableSlotConfig::new("sp_food", DepletionMode::Deplete));
    l_sl.ammo = Some(ConsumableSlotConfig::new("sp_ammo", DepletionMode::Deplete));
    l_sl.potion = Some(ConsumableSlotConfig::new("sp_pot", DepletionMode::Deplete));
    l_sl.magic_imbuement = Some("sp_imb".into());
    l_sl.prayers.insert("ps1".into(), "sp_pr".into());
    l_sl.rune_depletion_mode = DepletionMode::Deplete;
    l_sl.prayer_depletion_mode = DepletionMode::Deplete;
    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), l_sl.clone());

    let cache = MicroBracketCache::with_sample_count(4);
    let out_sl = run_slayer_master_trial(
        &c,
        &p,
        "sm_dot",
        SlayerStopCondition::Tasks(2),
        Some(&cache),
        &CombatSimConfig::default(),
        &mut rng(80),
    );
    assert_eq!(
        out_sl.tasks_completed, 2,
        "slayer stop_reason={:?}, total_kills={}, deaths={}",
        out_sl.stop_reason, out_sl.total_kills, out_sl.deaths
    );

    let mut e_easy = enemy("e_easy", 1, 1, 1, 0.0, 10_000.0);
    e_easy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 10_000.0);
    c.enemies.insert("e_easy".into(), e_easy);
    let mut l_inf = l_sl.clone();
    l_inf.food = Some(ConsumableSlotConfig::new(
        "sp_food",
        DepletionMode::Infinite,
    ));
    l_inf.ammo = Some(ConsumableSlotConfig::new(
        "sp_ammo",
        DepletionMode::Infinite,
    ));
    l_inf.potion = None;
    l_inf.prayers.clear();
    l_inf.rune_depletion_mode = DepletionMode::Infinite;
    let mut cfg_cached = CombatSimConfig::default();
    cfg_cached.populate_bracket_cache = true;
    let out_cached = simulate_combat_trial_with_config(
        &c,
        &p,
        &l_inf,
        &CombatTarget::Enemy("e_easy".into()),
        CombatStopCondition::Kills(3),
        Some(&cache),
        &cfg_cached,
        &mut rng(81),
    );
    assert_eq!(out_cached.kills, 3);
    assert!(out_cached.used_cache);

    // Spawn-phase snapshot_dirty rebuild inside DoT tick (L5099-5110) AND at spawn end (L5219-5240)
    let mut p_sp = p.clone();
    p_sp.set_skill_level("MelvorBase:Hitpoints", 20);
    set_item_stock(&mut p_sp, "sp_food", 1);
    p_sp.active_rare_bonus_events.insert(
        "MelvorBase:Combat".into(),
        ActiveRareBonusEvent {
            event_id: "rb_exp".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    c.rare_bonuses_events.insert(
        "rb_exp".into(),
        RareBonusesEvent {
            id: "rb_exp".into(),
            display_name: "RB Exp".into(),
            icon: String::new(),
            event_type: "Bonuses".into(),
            chance: 0.0,
            bonuses: Some(ModifierBundle::default()),
            charges: 1,
            skill_id: Some("MelvorBase:Combat".into()),
            consumes_on: vec![],
            requirements: vec![],
        },
    );
    let mut sp_slow_spawn = shop_unlock("slow_spawn", 0);
    sp_slow_spawn.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(
                "MelvorBase:Combat",
                "FlatEnemySpawnInterval",
                62_000.0,
            )],
            combat_effect: vec![],
        }),
    };
    c.shop_purchases.insert("slow_spawn".into(), sp_slow_spawn);
    p_sp.shop_purchases.insert("slow_spawn".into(), 1);
    let mut l_sp = SkillLoadout::default();
    l_sp.food = Some(ConsumableSlotConfig::new("sp_food", DepletionMode::Deplete));
    let out_sp = simulate_combat_trial(
        &c,
        &p_sp,
        &l_sp,
        &CombatTarget::Enemy("e_dot".into()),
        CombatStopCondition::Kills(2),
        None,
        &mut rng(82),
    );
    assert!(out_sp.kills >= 1 || out_sp.deaths >= 1);

    let mut p_sp2 = p.clone();
    p_sp2.shop_purchases.insert("slow_spawn".into(), 1);
    p_sp2.active_rare_bonus_events.insert(
        "MelvorBase:Combat".into(),
        ActiveRareBonusEvent {
            event_id: "rb_exp".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    let out_sp2 = simulate_combat_trial(
        &c,
        &p_sp2,
        &SkillLoadout::default(),
        &CombatTarget::Enemy("e_easy".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(83),
    );
    assert_eq!(out_sp2.kills, 1);

    // Part B: Mid-fight depletion, interrupts, double ward, enemy crit, negation, reflect + guild, effect lifesteal + guild
    let mut c2 = GameCatalog::default();
    add_combat_foundation(&mut c2);
    c2.shop_purchases
        .insert("ae".into(), auto_eat_shop("ae", 0.5, 0.9, 1.0));
    c2.items
        .insert("bread".into(), food_item("bread", 100, None));
    c2.items.insert(
        "rune_i".into(),
        item("rune_i", 1, ItemCapabilities::default()),
    );
    c2.items.insert(
        "arr".into(),
        equip_item(
            "arr",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrows"),
        ),
    );
    let mut bow_multi = equip_item(
        "bow_multi",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Normal".into(),
            required_ammo_type: Some("MelvorBase:Arrows".into()),
            elements: vec!["MelvorBase:Fire".into()],
        }),
        None,
        None,
    );
    bow_multi.capabilities.equipment.as_mut().unwrap().attacks = vec![AttackChance {
        attack_id: "atk_2hit".into(),
        chance: 1.0,
    }];
    c2.items.insert("bow_multi".into(), bow_multi);
    c2.attacks.insert(
        "atk_2hit".into(),
        Attack {
            id: "atk_2hit".into(),
            display_name: "2Hit".into(),
            damage_type: None,
            hits: vec![json!({"Count": 2, "Interval": 200.0, "Damage": [fixed_dmg(5)]})],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let mut int_dot = empty_effect_def("int_dot", false);
    int_dot.proc_interval = Some(300.0);
    int_dot.proc_count = Some(2);
    int_dot.should_interrupt_turn = Some(true);
    int_dot.damage_per_proc = Some(fixed_dmg(4));
    c2.damage_over_time_effects
        .insert("int_dot".into(), int_dot);

    c2.imbuements.insert(
        "imb2".into(),
        Imbuement {
            id: "imb2".into(),
            display_name: "Imb2".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_i".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            bonuses: None,
        },
    );
    c2.prayers.insert(
        "pr2".into(),
        Prayer {
            id: "pr2".into(),
            display_name: "Pr2".into(),
            icon: String::new(),
            fits_in_slot: "ps1".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 2,
            },
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );
    c2.combat_passives.insert(
        "p_brawl".into(),
        CombatPassive {
            id: "p_brawl".into(),
            display_name: "Brawl".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![
                    comp_mod_local("MelvorBase:Character", "FlatCombatStatValue", 4.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "CombatStat": "MelvorBase:MaxWard"})),
                    comp_mod_local("MelvorBase:Character", "FlatCombatStatValue", 4.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}, "CombatStat": "MelvorBase:MaxWard"})),
                    comp_mod_local("MelvorBase:Character", "DoubleWardDamageChance", 1.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}})),
                    comp_mod_local("MelvorBase:Character", "DoubleWardDamageChance", 1.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}})),
                    comp_mod_local("MelvorBase:Character", "FlatCriticalHitChance", 1.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}})),
                    comp_mod_local("MelvorBase:Character", "PercentAttackReflect", 0.5, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}})),
                    comp_mod_local("MelvorBase:Character", "PercentAttackReflect", 0.5, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}})),
                    comp_mod_local("MelvorBase:Character", "FlatCombatStatValue", 0.5, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "CombatStat": "MelvorBase:Lifesteal"})),
                    comp_mod_local("MelvorBase:Character", "FlatCombatStatValue", 0.5, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}, "CombatStat": "MelvorBase:Lifesteal"})),
                    comp_mod_local("MelvorBase:CombatEffect", "EffectLifesteal", 0.5, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "Effect": "int_dot"})),
                    comp_mod_local("MelvorBase:Character", "AttackDamageNegationChance", 0.25, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}})),
                    comp_mod_local("MelvorBase:Character", "AttackDamageNegationChance", 0.25, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}})),
                ],
                combat_effect: vec![
                    json!({
                        "Character": {"Component": "Enemy"},
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "int_dot"}},
                            "AppliesTo": "Target",
                            "Trigger": {"Type": "MelvorBase:WhenAttacked", "Data": {"Type": "WhenHit"}}
                        }
                    }),
                    json!({
                        "Character": {"Component": "Player"},
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "int_dot"}},
                            "AppliesTo": "Target",
                            "Trigger": {"Type": "MelvorBase:WhenAttacked", "Data": {"Type": "WhenHit"}}
                        }
                    }),
                ],
            },
        },
    );
    let mut e_brawl = enemy("e_brawl", 60, 20, 20, 5.0, 900.0);
    e_brawl.attacks = vec![AttackChance {
        attack_id: "atk_2hit".into(),
        chance: 1.0,
    }];
    e_brawl.passives = vec!["p_brawl".into()];
    c2.enemies.insert("e_brawl".into(), e_brawl);
    c2.mastery_guild_categories
        .insert("easy".into(), easy_cat());
    c2.mastery_guild_tasks.insert(
        "g_ls".into(),
        MasteryGuildTask {
            id: "g_ls".into(),
            skill_id: Some("MelvorBase:Ranged".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MelvorBase:CombatLifesteal", "Data": {}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let mut p2 = PlayerProfile::default();
    p2.set_skill_level("MelvorBase:Ranged", 40);
    p2.set_skill_level("MelvorBase:Defence", 40);
    p2.set_skill_level("MelvorBase:Hitpoints", 40);
    p2.shop_purchases.insert("ae".into(), 1);
    set_item_stock(&mut p2, "bread", 100);
    set_item_stock(&mut p2, "arr", 2);
    set_item_stock(&mut p2, "rune_i", 2);
    p2.owned_pool.set_currency("MelvorBase:PrayerPoints", 2);

    let mut l2 = SkillLoadout::default();
    l2.equipment
        .insert("MelvorBase:Weapon".into(), "bow_multi".into());
    l2.equipment.insert("MelvorBase:Ammo".into(), "arr".into());
    l2.food = Some(ConsumableSlotConfig::new("bread", DepletionMode::Infinite));
    l2.ammo = Some(ConsumableSlotConfig::new("arr", DepletionMode::Deplete));
    l2.magic_imbuement = Some("imb2".into());
    l2.prayers.insert("ps1".into(), "pr2".into());
    l2.rune_depletion_mode = DepletionMode::Deplete;
    l2.prayer_depletion_mode = DepletionMode::Deplete;

    let mut cfg_b = CombatSimConfig::default();
    cfg_b.mastery_skill_id = Some("MelvorBase:Ranged".into());
    let out_b = simulate_combat_trial_with_config(
        &c2,
        &p2,
        &l2,
        &CombatTarget::Enemy("e_brawl".into()),
        CombatStopCondition::Kills(1),
        None,
        &cfg_b,
        &mut rng(84),
    );
    assert!(
        out_b.total_lifesteal_healed > 0
            || out_b.total_reflect_damage > 0
            || out_b.stop_reason == CombatStopReason::CannotAttackDepleted
    );

    l2.ammo = Some(ConsumableSlotConfig::new("arr", DepletionMode::Infinite));
    l2.rune_depletion_mode = DepletionMode::Infinite;
    l2.prayer_depletion_mode = DepletionMode::Infinite;
    let mut sp_pres = shop_unlock("imb_pres", 0);
    sp_pres.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(
                "MelvorBase:Magic",
                "ImbuementRunePreservationChance",
                1.0,
            )],
            combat_effect: vec![],
        }),
    };
    c2.shop_purchases.insert("imb_pres".into(), sp_pres);
    p2.shop_purchases.insert("imb_pres".into(), 1);
    let out_b2 = simulate_combat_trial_with_config(
        &c2,
        &p2,
        &l2,
        &CombatTarget::Enemy("e_brawl".into()),
        CombatStopCondition::Kills(2),
        None,
        &cfg_b,
        &mut rng(85),
    );
    assert_eq!(out_b2.kills, 2);
    assert!(out_b2.total_reflect_damage > 0);
    assert!(out_b2.total_lifesteal_healed > 0);

    // Part C: combat_trigger_conditions_met, consume_triggers_for_event, consume_triggers_for_event_attack, ActiveAstrologyBonusEvent
    let mut c3 = GameCatalog::default();
    add_combat_foundation(&mut c3);
    c3.items.insert(
        "rune_f".into(),
        item("rune_f", 1, ItemCapabilities::default()),
    );
    let mut staff_c3 = equip_item(
        "staff_c3",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Staff".into(),
            damage_type: "MelvorBase:Normal".into(),
            required_ammo_type: None,
            elements: vec!["MelvorBase:Fire".into()],
        }),
        None,
        None,
    );
    staff_c3
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    staff_c3
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:MagicAttackBonus".into(), 200.0);
    c3.items.insert("staff_c3".into(), staff_c3);
    let mut sp_c3_stats = CombatStatsBlock::default();
    sp_c3_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 25.0);
    c3.magic_spells.insert(
        "sp_c3".into(),
        MagicSpell {
            id: "sp_c3".into(),
            display_name: "Sp".into(),
            icon: String::new(),
            book: "Standard".into(),
            element: "MelvorBase:Fire".into(),
            stats: sp_c3_stats,
            rune_costs: vec![ItemQty {
                item_id: "rune_f".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c3.prayers.insert(
        "pr_c3".into(),
        Prayer {
            id: "pr_c3".into(),
            display_name: "Pr".into(),
            icon: String::new(),
            fits_in_slot: "ps1".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 1,
            },
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );

    let cond_list = json!([
        {"Type": "MelvorBase:CombatInArea", "Data": {"Area": "a1"}},
        {"Type": "MelvorBase:PrayerActive", "Data": {"Prayer": "pr_c3", "IsOr": true}},
        {"Type": "MelvorBase:CharacterUsingCombatStyle", "Data": {"Style": "MelvorBase:Magic", "IsOr": true}},
        {"Type": "MelvorBase:CharacterUsingCombatStyle", "Data": {"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}, "Style": "MelvorBase:Melee", "IsOr": true}},
        {"Type": "MelvorBase:CharacterUsingStance", "Data": {"Stance": "MelvorBase:MagicStandard", "IsOr": true}},
        {"Type": "MelvorBase:CharacterUsingStance", "Data": {"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}, "Stance": "MelvorBase:Stab", "IsOr": true}},
        {"Type": "MelvorBase:UsingSpell", "Data": {"Spell": "sp_c3", "IsOr": true}},
        {"Type": "MelvorBase:EquipmentSlotEquipped", "Data": {"IsOr": true}},
        {"Type": "MelvorBase:EquipmentSlotEquipped", "Data": {"Slot": "MelvorBase:Weapon", "IsOr": true}},
        {"Type": "MelvorBase:CharacterHasWard", "Data": {"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "MinWard": 10, "IsOr": true}},
        {"Type": "MelvorBase:CharacterHasWard", "Data": {"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}, "MaxWard": -1, "IsOr": true}},
        {"Type": "MelvorBase:CharacterHasWard", "Data": {"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "MinWard": 0, "MaxWard": 100, "IsOr": true}},
        {"Type": "MelvorBase:UnknownCond", "Data": {"IsOr": true}},
        {"Data": {"IsOr": true}}
    ]);

    c3.items.insert(
        "pot_dbl_trig".into(),
        toolbelt_item(
            "pot_dbl_trig",
            "tb_p",
            vec![
                TypedData {
                    kind: "MelvorBase:EnemyKilled".into(),
                    data: json!({"Enemy": "other_enemy"}),
                },
                TypedData {
                    kind: "MelvorBase:GainExperience".into(),
                    data: json!({"Component": {"Entity": "MelvorBase:Mining"}}),
                },
                TypedData {
                    kind: "MelvorBase:GainExperience".into(),
                    data: json!({"Chance": 0.0, "Conditions": []}),
                },
                TypedData {
                    kind: "MelvorBase:CharacterAttacked".into(),
                    data: json!({"TotalAttackCount": 99, "Chance": 0.0}),
                },
                TypedData {
                    kind: "MelvorBase:CharacterAttacked".into(),
                    data: json!({"TotalHitCount": 99}),
                },
                TypedData {
                    kind: "MelvorBase:CharacterAttacked".into(),
                    data: json!({"TotalMissCount": 99}),
                },
                TypedData {
                    kind: "MelvorBase:CharacterAttacked".into(),
                    data: json!({"Chance": 0.0, "Conditions": cond_list}),
                },
                TypedData {
                    kind: "MelvorBase:CharacterAttacked".into(),
                    data: json!({"Chance": 1.0}),
                },
                TypedData {
                    kind: "MelvorBase:CharacterAttacked".into(),
                    data: json!({"Chance": 1.0}),
                },
            ],
            None,
        ),
    );
    c3.items.insert(
        "pot_kill_dbl".into(),
        toolbelt_item(
            "pot_kill_dbl",
            "tb_k",
            vec![
                TypedData {
                    kind: "MelvorBase:EnemyKilled".into(),
                    data: json!({"Chance": 1.0}),
                },
                TypedData {
                    kind: "MelvorBase:EnemyKilled".into(),
                    data: json!({"Chance": 1.0}),
                },
            ],
            None,
        ),
    );
    c3.items.insert(
        "pot_pres".into(),
        toolbelt_item(
            "pot_pres",
            "tb_pr",
            vec![TypedData {
                kind: "MelvorBase:EnemyKilled".into(),
                data: json!({"Chance": 1.0}),
            }],
            None,
        ),
    );
    let mut sp_tb_pres = shop_unlock("sp_tb_pres", 0);
    sp_tb_pres.provides = ShopProvides {
        items: vec![],
        currencies: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod_local(
                "MelvorBase:Toolbelt",
                "PreservationChance",
                1.0,
                json!({"Item": "pot_pres"}),
            )],
            combat_effect: vec![],
        }),
    };
    c3.shop_purchases.insert("sp_tb_pres".into(), sp_tb_pres);

    c3.astrology_bonuses_events.insert(
        "ast_cb".into(),
        AstrologyBonusesEvent {
            id: "ast_cb".into(),
            display_name: "Ast CB".into(),
            icon: String::new(),
            event_type: "Bonuses".into(),
            chance: 1.0,
            bonuses: Some(ModifierBundle::default()),
            charges: 1,
            consumes_on: vec![
                TypedData { kind: "MelvorBase:CharacterAttacked".into(), data: json!({"WasHit": false}) },
                TypedData { kind: "MelvorBase:CharacterAttacked".into(), data: json!({"TotalAttackCount": 99}) },
                TypedData { kind: "MelvorBase:CharacterAttacked".into(), data: json!({"TotalHitCount": 99}) },
                TypedData { kind: "MelvorBase:CharacterAttacked".into(), data: json!({"TotalMissCount": 99}) },
                TypedData { kind: "MelvorBase:CharacterAttacked".into(), data: json!({"Conditions": [{"Type": "MelvorBase:CombatInArea", "Data": {"Area": "nope"}}]}) },
                TypedData { kind: "MelvorBase:CharacterAttacked".into(), data: json!({"Chance": 0.0}) },
                TypedData { kind: "MelvorBase:CharacterAttacked".into(), data: json!({"Chance": 1.0}) },
            ],
            requirements: vec![],
        },
    );
    c3.enemies
        .insert("e_c3".into(), enemy("e_c3", 30, 1, 1, 0.0, 2000.0));

    let mut p3 = PlayerProfile::default();
    p3.set_skill_level("MelvorBase:Magic", 50);
    p3.set_skill_level("MelvorBase:Hitpoints", 50);
    p3.shop_purchases.insert("sp_tb_pres".into(), 1);
    set_item_stock(&mut p3, "pot_dbl_trig", 1);
    set_item_stock(&mut p3, "pot_kill_dbl", 1);
    set_item_stock(&mut p3, "pot_pres", 5);
    p3.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "ast_cb".into(),
        charges_left: 1,
        is_activated: true,
    });
    let mut l3 = SkillLoadout::default();
    l3.equipment
        .insert("MelvorBase:Weapon".into(), "staff_c3".into());
    l3.magic_spell = Some("sp_c3".into());
    l3.rune_depletion_mode = DepletionMode::Infinite;
    l3.prayers.insert("ps1".into(), "pr_c3".into());
    l3.prayer_depletion_mode = DepletionMode::Infinite;
    l3.potion = Some(ConsumableSlotConfig::new(
        "pot_dbl_trig",
        DepletionMode::Deplete,
    ));
    l3.extra_consumables.insert(
        "tb_k".into(),
        ConsumableSlotConfig::new("pot_kill_dbl", DepletionMode::Deplete),
    );
    l3.extra_consumables.insert(
        "tb_pr".into(),
        ConsumableSlotConfig::new("pot_pres", DepletionMode::Deplete),
    );

    let out_c3 = simulate_combat_trial(
        &c3,
        &p3,
        &l3,
        &CombatTarget::Enemy("e_c3".into()),
        CombatStopCondition::Kills(2),
        None,
        &mut rng(86),
    );
    assert_eq!(out_c3.kills, 2);
    assert_eq!(
        out_c3.consumables_consumed.get("pot_dbl_trig").copied(),
        Some(1)
    );
    assert_eq!(
        out_c3.consumables_consumed.get("pot_kill_dbl").copied(),
        Some(1)
    );
    assert_eq!(
        out_c3
            .consumables_consumed
            .get("pot_pres")
            .copied()
            .unwrap_or(0),
        0
    );

    // Part D: food_restored_prevents_lethal_hit & ae_threshold_active (L6547-6549, L7041, L7050, L7061, L7080, L7084, L7093, L7098, L7101, L7167-7173)
    let mut c4 = GameCatalog::default();
    add_combat_foundation(&mut c4);
    c4.shop_purchases
        .insert("ae_zero".into(), auto_eat_shop("ae_zero", -0.25, 0.0, 0.0));
    c4.items.insert(
        "magic_food".into(),
        food_item(
            "magic_food",
            50,
            Some(ModifierBundle {
                global: vec![],
                component: vec![
                    comp_mod("MelvorBase:CombatFood", "FlatAutoEatThreshold", 0.5),
                    comp_mod("MelvorBase:CombatFood", "FlatAutoEatLimit", 0.0),
                    comp_mod("MelvorBase:CombatFood", "FlatAutoEatEfficiency", 0.0),
                    comp_mod_local("MelvorBase:Character", "FlatMaxHitpoints", 500.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}})),
                    comp_mod_local("MelvorBase:Target", "ImmunityFrom", 1.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}})),
                ],
                combat_effect: vec![],
            }),
        ),
    );
    c4.items
        .insert("plain_food".into(), food_item("plain_food", 50, None));
    c4.attacks.insert(
        "atk_nuke".into(),
        Attack {
            id: "atk_nuke".into(),
            display_name: "Nuke".into(),
            damage_type: None,
            hits: vec![json!({"Count": 1, "Interval": 100.0, "Damage": [fixed_dmg(200)]})],
            is_avoidable: true,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let mut e_nuke = enemy("e_nuke", 100, 50, 50, 50.0, 500.0);
    e_nuke.attacks = vec![AttackChance {
        attack_id: "atk_nuke".into(),
        chance: 1.0,
    }];
    c4.enemies.insert("e_nuke".into(), e_nuke);

    let mut p4 = PlayerProfile::default();
    p4.set_skill_level("MelvorBase:Hitpoints", 10);
    p4.shop_purchases.insert("ae_zero".into(), 1);
    set_item_stock(&mut p4, "magic_food", 0);
    let mut l4 = SkillLoadout::default();
    l4.food = Some(ConsumableSlotConfig::new(
        "magic_food",
        DepletionMode::Deplete,
    ));
    let out_f4 = simulate_combat_trial(
        &c4,
        &p4,
        &l4,
        &CombatTarget::Enemy("e_nuke".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(87),
    );
    assert_eq!(out_f4.stop_reason, CombatStopReason::PlayerDied);
    assert!(
        out_f4.food_exhaustion_deaths >= 1,
        "expected food_exhaustion_death via food_restored_prevents_lethal_hit; got food_exh={}, lethal={}, deaths={}, warn={}, inh_warn={}",
        out_f4.food_exhaustion_deaths,
        out_f4.lethal_oneshot_deaths,
        out_f4.deaths,
        out_f4.lethal_oneshot_warning,
        out_f4.inherent_lethal_oneshot_warning
    );

    l4.food = Some(ConsumableSlotConfig::new(
        "plain_food",
        DepletionMode::Deplete,
    ));
    let out_f4b = simulate_combat_trial(
        &c4,
        &p4,
        &l4,
        &CombatTarget::Enemy("e_nuke".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(88),
    );
    assert_eq!(out_f4b.stop_reason, CombatStopReason::PlayerDied);
    assert!(out_f4b.lethal_oneshot_deaths >= 1);

    c4.items.insert(
        "ae_food".into(),
        food_item(
            "ae_food",
            100,
            Some(ModifierBundle {
                global: vec![],
                component: vec![
                    comp_mod("MelvorBase:CombatFood", "FlatAutoEatThreshold", 0.5),
                    comp_mod("MelvorBase:CombatFood", "FlatAutoEatLimit", 0.0),
                    comp_mod("MelvorBase:CombatFood", "FlatAutoEatEfficiency", 0.0),
                    comp_mod_local("MelvorBase:Character", "FlatMaxHitpoints", 500.0, json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}})),
                ],
                combat_effect: vec![],
            }),
        ),
    );
    let mut nuke_dot = empty_effect_def("nuke_dot", false);
    nuke_dot.proc_interval = Some(100.0);
    nuke_dot.proc_count = Some(5);
    nuke_dot.damage_per_proc = Some(fixed_dmg(200));
    c4.damage_over_time_effects
        .insert("nuke_dot".into(), nuke_dot);
    c4.combat_passives.insert(
        "p_self_dot".into(),
        CombatPassive {
            id: "p_self_dot".into(),
            display_name: "Self DoT".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![],
                combat_effect: vec![json!({
                    "Character": {"Component": "Player"},
                    "Chance": 1.0,
                    "Modifier": {
                        "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "nuke_dot"}},
                        "AppliesTo": "Self",
                        "Trigger": {"Type": "MelvorBase:OnAttack", "Data": {"Type": "OnAttack"}}
                    }
                })],
            },
        },
    );
    let mut e_sdot = enemy("e_sdot", 500, 1, 1, 0.0, 5000.0);
    e_sdot.passives = vec!["p_self_dot".into()];
    c4.enemies.insert("e_sdot".into(), e_sdot);
    l4.food = Some(ConsumableSlotConfig::new("ae_food", DepletionMode::Deplete));
    let out_sdot = simulate_combat_trial(
        &c4,
        &p4,
        &l4,
        &CombatTarget::Enemy("e_sdot".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(89),
    );
    assert_eq!(out_sdot.stop_reason, CombatStopReason::PlayerDied);
}

#[test]
fn combat_tick_and_skills_deep_edge_sweep() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // 1. combat/tick.rs L1182, L1209: malformed Levels entry inside StrengthBonus & DamageBonus
    let mk_bad_levels_style = |id: &str, kind: &str, uses_spells: bool| mi2_data::CombatStyle {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        max_hitpoints_level: "MelvorBase:Hitpoints".into(),
        max_ward_stat: "MelvorBase:MaxWard".into(),
        armour_stat: "MelvorBase:Armour".into(),
        lifesteal_stat: "MelvorBase:Lifesteal".into(),
        attack_interval_stat: "MelvorBase:AttackInterval".into(),
        accuracy_rating_levels: vec![],
        evasion_levels: vec![],
        max_hit_formula: Some(TypedData {
            kind: kind.into(),
            data: json!({"Levels": [{"MissingLevelKey": 1}, {"Level": "MelvorBase:Strength", "Ratio": 1.0}]}),
        }),
        combat_level_ratios: vec![],
        uses_spells,
    };
    c.combat_styles.insert(
        "MelvorBase:Melee".into(),
        mk_bad_levels_style("MelvorBase:Melee", "MelvorBase:StrengthBonus", false),
    );
    c.combat_styles.insert(
        "MelvorBase:Magic".into(),
        mk_bad_levels_style("MelvorBase:Magic", "MelvorBase:DamageBonus", true),
    );

    // 2. L1598 (non-ammo item in Ammo slot), L1942 (ammo in slot disabled in loadout.ammo),
    // L2368-2369 / L2412 (non-toolbelt items in toolbelt & extra_consumables), L3596 (build_encounter_summary with ImmunityFrom)
    c.items.insert(
        "non_ammo_in_slot".into(),
        equip_item("non_ammo_in_slot", 1, "MelvorBase:Ammo", None, None, None),
    );
    c.items.insert(
        "plain_arrow".into(),
        equip_item(
            "plain_arrow",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrows"),
        ),
    );
    c.items.insert(
        "plain_item".into(),
        item("plain_item", 1, ItemCapabilities::default()),
    );
    c.items.insert("bread".into(), food_item("bread", 50, None));
    c.items.insert(
        "rune_i".into(),
        item("rune_i", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "sword_fire".into(),
        equip_item(
            "sword_fire",
            10,
            "MelvorBase:Weapon",
            Some(WeaponCapability {
                weapon_type: "MelvorBase:Melee".into(),
                damage_type: "MelvorBase:Normal".into(),
                required_ammo_type: None,
                elements: vec!["MelvorBase:Fire".into()],
            }),
            None,
            None,
        ),
    );
    c.imbuements.insert(
        "imb_water_locked".into(),
        Imbuement {
            id: "imb_water_locked".into(),
            display_name: "Locked Water Imb".into(),
            icon: String::new(),
            element: "MelvorBase:Water".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_i".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![req_level("MelvorBase:Magic", 99)],
            bonuses: None,
        },
    );
    c.imbuements.insert(
        "imb_fire_locked".into(),
        Imbuement {
            id: "imb_fire_locked".into(),
            display_name: "Locked Fire Imb".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_i".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![req_level("MelvorBase:Magic", 99)],
            bonuses: None,
        },
    );
    c.combat_passives.insert(
        "p_imm".into(),
        CombatPassive {
            id: "p_imm".into(),
            display_name: "Imm".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![comp_mod_local(
                    "MelvorBase:Target",
                    "ImmunityFrom",
                    1.0,
                    json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}}),
                )],
                combat_effect: vec![],
            },
        },
    );
    let mut e_imm = enemy("e_imm", 20, 10, 10, 5.0, 2000.0);
    e_imm.passives = vec!["p_imm".into()];
    c.enemies.insert("e_imm".into(), e_imm);
    c.enemies
        .insert("e_plain".into(), enemy("e_plain", 5, 1, 1, 0.0, 2000.0));

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Attack", 30);
    p.set_skill_level("MelvorBase:Strength", 30);
    p.set_skill_level("MelvorBase:Magic", 1);
    p.set_skill_level("MelvorBase:Hitpoints", 30);

    let cfg = CombatSimConfig::default();
    // L3596: build_encounter_summary with player ImmunityFrom > 0
    let mut l_imm = SkillLoadout::default();
    l_imm
        .equipment
        .insert("MelvorBase:Ammo".into(), "non_ammo_in_slot".into()); // L1598
    l_imm.toolbelt.insert("tb1".into(), "plain_item".into()); // L2368-2369
    l_imm.extra_consumables.insert(
        "ex1".into(),
        ConsumableSlotConfig::new("plain_item", DepletionMode::Infinite),
    ); // L2412
    let summary = build_encounter_summary(&c, &p, &l_imm, "e_imm", None, false).expect("summary");
    assert_eq!(summary.enemy_hit_chance, 0.0);

    // L1942: equipment["Ammo"] + disabled loadout.ammo for same item
    let mut l_dis_ammo = SkillLoadout::default();
    l_dis_ammo
        .equipment
        .insert("MelvorBase:Ammo".into(), "plain_arrow".into());
    l_dis_ammo.ammo = Some(ConsumableSlotConfig {
        item_id: "plain_arrow".into(),
        depletion_mode: DepletionMode::Infinite,
        enabled: false,
        quantity_override: None,
    });
    let m_da = ActiveConsumableMask::initial(&c, &p, &l_dis_ammo, &cfg);
    let snap_da = build_fight_snapshot(
        &c,
        &p,
        &l_dis_ammo,
        &m_da,
        &c.enemies["e_plain"],
        "MelvorBase:Stab",
        None,
        false,
        &cfg,
    );
    // Also evaluate Magic compute_live_stats with malformed Levels entry (L1209)
    let _ml = compute_live_stats(
        &c,
        &snap_da.player_base_levels,
        &snap_da.player_base_stats,
        &snap_da.player_static_mods,
        &Default::default(),
        "MelvorBase:Magic",
        "MelvorBase:MagicStandard",
        &snap_da.enemy_stance,
        &snap_da.relevant_damage_types,
        0,
        false,
    );

    // 3. L4234-4236, L4249-4250, L4264-4271: has_missing_configured_supply via cache.get_or_populate
    let cache = MicroBracketCache::with_sample_count(8);
    let mut cfg_pop = CombatSimConfig::default();
    cfg_pop.populate_bracket_cache = true;
    // (a) food_active == false while base_loadout.food configured (L4234-4236)
    let mut l_mfood = SkillLoadout::default();
    l_mfood.food = Some(ConsumableSlotConfig::new("bread", DepletionMode::Deplete));
    let mut sess_mfood = CombatSessionState::new(&c, &p, &l_mfood, 300, &cfg_pop);
    assert!(
        cache
            .get_or_populate(&c, &mut sess_mfood, "e_plain", None, false, &cfg_pop)
            .is_none()
    );

    // (b) ammo_active == false with equipment["Ammo"] only (no loadout.ammo) -> L4249-4250
    let mut l_mammo = SkillLoadout::default();
    l_mammo.food = Some(ConsumableSlotConfig::new("bread", DepletionMode::Infinite));
    l_mammo
        .equipment
        .insert("MelvorBase:Ammo".into(), "plain_arrow".into());
    let mut sess_mammo = CombatSessionState::new(&c, &p, &l_mammo, 300, &cfg_pop);
    sess_mammo.mask.ammo_active = false;
    assert!(
        cache
            .get_or_populate(&c, &mut sess_mammo, "e_plain", None, false, &cfg_pop)
            .is_none()
    );

    // (c) imbuement_active == false with weapon elements mismatch (L4264) & locked req (L4267-4271)
    for imb_id in ["imb_water_locked", "imb_fire_locked"] {
        let mut l_mimb = SkillLoadout::default();
        l_mimb.food = Some(ConsumableSlotConfig::new("bread", DepletionMode::Infinite));
        l_mimb
            .equipment
            .insert("MelvorBase:Weapon".into(), "sword_fire".into());
        l_mimb.magic_imbuement = Some(imb_id.into());
        let mut sess_mimb = CombatSessionState::new(&c, &p, &l_mimb, 300, &cfg_pop);
        sess_mimb.mask.imbuement_active = false;
        let cached_opt =
            cache.get_or_populate(&c, &mut sess_mimb, "e_plain", None, false, &cfg_pop);
        assert!(
            cached_opt.is_none(),
            "missing/locked imbuement {imb_id} must skip bracket cache population"
        );
    }

    // 4. L5888: melee weapon + plain ammo in Ammo slot (no passive bonuses -> configured_supplies.ammo is None, snap.player_ammo_item_id is Some)
    let mut l_5888 = SkillLoadout::default();
    l_5888
        .equipment
        .insert("MelvorBase:Weapon".into(), "sword_fire".into());
    l_5888
        .equipment
        .insert("MelvorBase:Ammo".into(), "plain_arrow".into());
    l_5888.ammo = Some(ConsumableSlotConfig::new(
        "plain_arrow",
        DepletionMode::Infinite,
    ));
    let out_5888 = simulate_combat_trial(
        &c,
        &p,
        &l_5888,
        &CombatTarget::Enemy("e_plain".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(90),
    );
    assert_eq!(out_5888.kills, 1);

    // 5. L4592 (rebuild_snapshot_preserving_buffers with 1 buffered + 1 unbuffered prayer)
    c.prayers.insert(
        "pr_off".into(),
        Prayer {
            id: "pr_off".into(),
            display_name: "Off".into(),
            icon: String::new(),
            fits_in_slot: "ps_off".into(),
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Character", "FlatAccuracyRating", 5.0)],
                combat_effect: vec![],
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}}),
            }),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "pr_def".into(),
        Prayer {
            id: "pr_def".into(),
            display_name: "Def".into(),
            icon: String::new(),
            fits_in_slot: "ps_def".into(),
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Character", "FlatEvasionRating", 5.0)],
                combat_effect: vec![],
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}}),
            }),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "pot_on_atk".into(),
        toolbelt_item(
            "pot_on_atk",
            "tb_pa",
            vec![TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({"Chance": 1.0}),
            }],
            None,
        ),
    );
    let mut p_buf = p.clone();
    set_item_stock(&mut p_buf, "pot_on_atk", 1);
    let mut l_buf = SkillLoadout::default();
    l_buf.prayers.insert("ps_off".into(), "pr_off".into());
    l_buf.prayers.insert("ps_def".into(), "pr_def".into());
    l_buf.prayer_depletion_mode = DepletionMode::Infinite;
    l_buf.potion = Some(ConsumableSlotConfig::new(
        "pot_on_atk",
        DepletionMode::Deplete,
    ));
    let mut e_slow = enemy("e_slow", 40, 1, 1, 0.0, 10_000.0);
    e_slow
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 10_000.0);
    c.enemies.insert("e_slow".into(), e_slow);
    let out_buf = simulate_combat_trial(
        &c,
        &p_buf,
        &l_buf,
        &CombatTarget::Enemy("e_slow".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(91),
    );
    assert_eq!(out_buf.kills, 1);

    // 6. L4869-4871, L4884, L4903: record_slayer_master_stat_requirements (locked toolbelt slot, open toolbelt item with SlayerMaster mod, RingSlot2 equipment)
    c.toolbelt_slots.insert(
        "sl_locked".into(),
        ToolbeltSlot {
            id: "sl_locked".into(),
            display_name: "SL Locked".into(),
            skill_id: None,
            fits_type: "sl_t".into(),
            unlock_requirements: vec![req_level("MelvorBase:Slayer", 99)],
        },
    );
    c.toolbelt_slots.insert(
        "sl_open".into(),
        ToolbeltSlot {
            id: "sl_open".into(),
            display_name: "SL Open".into(),
            skill_id: None,
            fits_type: "sl_t".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "sl_charm".into(),
        toolbelt_item(
            "sl_charm",
            "sl_t",
            vec![TypedData {
                kind: "MelvorBase:EnemyKilled".into(),
                data: json!({}),
            }],
            Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:SlayerMaster", "FlatRerollCost", -1.0)],
                combat_effect: vec![],
            }),
        ),
    );
    c.combat_areas
        .insert("a_plain".into(), combat_area("a_plain", vec!["e_plain"], 0));
    c.slayer_masters.insert(
        "sm_req".into(),
        slayer_master("sm_req", vec!["a_plain"], vec![]),
    );
    let mut p_sm = p.clone();
    set_item_stock(&mut p_sm, "sl_charm", 10);
    let mut l_sm = SkillLoadout::default();
    l_sm.toolbelt.insert("sl_locked".into(), "sl_charm".into()); // L4869-4871
    l_sm.toolbelt.insert("sl_open".into(), "sl_charm".into()); // L4884
    l_sm.equipment
        .insert("MelvorBase:RingSlot2".into(), "plain_item".into()); // L4903
    p_sm.skill_loadouts.insert("MelvorBase:Combat".into(), l_sm);
    let out_sm = run_slayer_master_trial(
        &c,
        &p_sm,
        "sm_req",
        SlayerStopCondition::Tasks(1),
        None,
        &CombatSimConfig::default(),
        &mut rng(92),
    );
    assert_eq!(out_sm.tasks_completed, 1);

    // 7. L6547-6549 (player has active effect when lethal hit lands with depleted food)
    // + L7061, L7098 (armour_broken == true in food_restored_prevents_lethal_hit for Attack & Effect)
    // + L7084, L7093 (spawn-phase lethal Effect with include_source_dealt == false)
    let mut c7 = GameCatalog::default();
    add_combat_foundation(&mut c7);
    c7.items.insert(
        "ward_food".into(),
        food_item(
            "ward_food",
            100,
            Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod_local(
                    "MelvorBase:Character",
                    "FlatMaxHitpoints",
                    1000.0,
                    json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}}),
                )],
                combat_effect: vec![],
            }),
        ),
    );
    let mut start_buff = empty_effect_def("start_buff", true);
    start_buff.default_turns = Some(5);
    c7.turn_counting_effects
        .insert("start_buff".into(), start_buff);
    let mut spawn_nuke_dot = empty_effect_def("spawn_nuke_dot", false);
    spawn_nuke_dot.proc_interval = Some(1000.0);
    spawn_nuke_dot.proc_count = Some(10);
    spawn_nuke_dot.damage_per_proc = Some(fixed_dmg(200));
    c7.damage_over_time_effects
        .insert("spawn_nuke_dot".into(), spawn_nuke_dot);

    // 2-hit enemy attack: hit 1 (10 dmg) breaks player's 1-point ward -> sets player_armour_broken = true!; hit 2 (200 dmg) kills!
    c7.attacks.insert(
        "atk_break_then_nuke".into(),
        Attack {
            id: "atk_break_then_nuke".into(),
            display_name: "BreakThenNuke".into(),
            damage_type: None,
            hits: vec![
                json!({"Count": 1, "Interval": 100.0, "Damage": [fixed_dmg(10)]}),
                json!({"Count": 1, "Interval": 100.0, "Damage": [fixed_dmg(200)]}),
            ],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    c7.combat_passives.insert(
        "p_ward_buff".into(),
        CombatPassive {
            id: "p_ward_buff".into(),
            display_name: "WardBuff".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![comp_mod_local(
                    "MelvorBase:Character",
                    "FlatCombatStatValue",
                    1.0,
                    json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "CombatStat": "MelvorBase:MaxWard"}),
                )],
                combat_effect: vec![json!({
                    "Character": {"Component": "Player"},
                    "Chance": 1.0,
                    "Modifier": {
                        "Effect": {"Type": "MelvorBase:TurnCounting", "Data": {"Effect": "start_buff"}},
                        "AppliesTo": "Self",
                        "Trigger": {"Type": "MelvorBase:AtStartOfFight"}
                    }
                })],
            },
        },
    );
    let mut e_brk = enemy("e_brk", 500, 50, 50, 50.0, 500.0);
    e_brk.attacks = vec![AttackChance {
        attack_id: "atk_break_then_nuke".into(),
        chance: 1.0,
    }];
    e_brk.passives = vec!["p_ward_buff".into()];
    c7.enemies.insert("e_brk".into(), e_brk);

    let mut p7 = PlayerProfile::default();
    p7.set_skill_level("MelvorBase:Hitpoints", 10);
    set_item_stock(&mut p7, "ward_food", 0);
    let mut l7 = SkillLoadout::default();
    l7.food = Some(ConsumableSlotConfig::new(
        "ward_food",
        DepletionMode::Deplete,
    ));
    let out_brk = simulate_combat_trial(
        &c7,
        &p7,
        &l7,
        &CombatTarget::Enemy("e_brk".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(93),
    );
    assert_eq!(out_brk.stop_reason, CombatStopReason::PlayerDied);
    assert!(out_brk.food_exhaustion_deaths >= 1);

    // Spawn-phase lethal DoT killing player during enemy #2 spawn (L7084, L7093)
    c7.combat_passives.insert(
        "p_spawn_kill".into(),
        CombatPassive {
            id: "p_spawn_kill".into(),
            display_name: "SpawnKill".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![],
                combat_effect: vec![json!({
                    "Character": {"Component": "Player"},
                    "Chance": 1.0,
                    "Modifier": {
                        "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "spawn_nuke_dot"}},
                        "AppliesTo": "Self",
                        "Trigger": {"Type": "MelvorBase:OnAttack", "Data": {"Type": "OnAttack"}}
                    }
                })],
            },
        },
    );
    let mut e_1hp = enemy("e_1hp", 1, 1, 1, 0.0, 10_000.0);
    e_1hp.passives = vec!["p_spawn_kill".into()];
    c7.enemies.insert("e_1hp".into(), e_1hp);
    p7.set_skill_level("MelvorBase:Attack", 99);
    p7.set_skill_level("MelvorBase:Strength", 99);
    let out_spk = simulate_combat_trial(
        &c7,
        &p7,
        &l7,
        &CombatTarget::Enemy("e_1hp".into()),
        CombatStopCondition::Kills(2),
        None,
        &mut rng(94),
    );
    assert_eq!(out_spk.kills, 1);
    assert_eq!(out_spk.stop_reason, CombatStopReason::PlayerDied);
    assert!(out_spk.food_exhaustion_deaths >= 1);

    // 8. skills/mod.rs L2002 (ActionGainItemValue with missing produced item) + skills/agility.rs L437, L492, L973
    let mut cs = GameCatalog::default();
    cs.skills.insert(
        "MelvorBase:Smithing".into(),
        skill("MelvorBase:Smithing", "Smithing", false),
    );
    cs.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    cs.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    cs.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    cs.mastery_guild_categories
        .insert("easy".into(), easy_cat());
    cs.artisan_recipes.insert(
        "sm_miss".into(),
        ArtisanRecipe {
            id: "sm_miss".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Miss".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "not_in_catalog".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    cs.mastery_guild_tasks.insert(
        "t_val_miss".into(),
        MasteryGuildTask {
            id: "t_val_miss".into(),
            skill_id: Some("MelvorBase:Smithing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "ActionGainItemValue", "Data": {"MaxProgress": 1}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let out_sm_miss = simulate_skill_trial(
        &cs,
        &PlayerProfile::default(),
        &SkillLoadout::default(),
        &SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".into(),
            recipe_id: "sm_miss".into(),
            alternative_reward_mode_id: None,
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ..Default::default()
        },
        &mut rng(95),
    );
    assert_eq!(out_sm_miss.actions_completed, 1);

    // Agility empty obstacles path (agility.rs L492, L973) + missing path id in course.paths (L437)
    cs.items.insert(
        "t_gem".into(),
        item("t_gem", 1, ItemCapabilities::default()),
    );
    cs.agility_course_paths.insert(
        "p_empty".into(),
        AgilityCoursePath {
            id: "p_empty".into(),
            display_name: "Empty".into(),
            obstacles: vec![],
            base_experience: 10.0,
            base_technique_experience: 0.0,
            random_obstacle_products: vec![ChanceItemQty {
                item_id: "t_gem".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
        },
    );
    cs.agility_courses.insert(
        "c_emp".into(),
        AgilityCourse {
            id: "c_emp".into(),
            display_name: "Empty".into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec!["p_empty".into(), "p_missing_id".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![TimedCompletionReward {
                time_in_ms: 1000.0,
                chance: 1.0,
                items: vec![ItemQty {
                    item_id: "t_gem".into(),
                    quantity: 1,
                }],
            }],
            gives_technique_xp: false,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let out_emp_ag = simulate_skill_trial(
        &cs,
        &PlayerProfile::default(),
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "c_emp".into(),
            path_id: "p_empty".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ..Default::default()
        },
        &mut rng(96),
    );
    assert!(out_emp_ag.actions_completed <= 1);
    let runner_s = SimRunner::new(Arc::new(cs.clone()), PlayerProfile::default());
    let mut creq_s = ChainRequest::new(
        PlayerProfile::default(),
        ChainTarget::Item {
            item_id: "t_gem".into(),
        },
    );
    creq_s.stage1_trials = 1;
    creq_s.stage2_trials = 1;
    let rep_s = runner_s
        .run_chain_two_stage(&creq_s, &SimJobToken::new(), |_| {})
        .expect("t_gem chain returns report");
    assert_eq!(rep_s.root.item_id, "t_gem");
}
