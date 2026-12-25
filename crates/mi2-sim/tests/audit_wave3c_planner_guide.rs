//! Regression tests for Wave 3C planner & leveling guide audit fixes:
//! - `PLAN-14`: protect required `ToolbeltItemEquipped` access consumables & recipe ingredients
//!   with `toolbelt.consumes_on`
//! - `PLAN-15`: normalize `"MelvorBase:GP"` into canonical `"MelvorBase:GoldPieces"` in
//!   `ActivityMatrix.starting_currencies` and `Ledger`
//! - `GUIDE-15`: stop inflating Hitpoints/Defence to 99 during Epoch-0 Thieving/Agility probes
//!   (while still satisfying genuine cross-skill unlock gates) and fix causal ordering
//! - `GUIDE-16`: prevent locked synergy columns from leaking into completion / producer fallback
//! - `GUIDE-17`: preserve existing stocked Ranged ammo when refill fails (`< min_consumables`)
//! - `CANCEL_SWALLOW`: propagate `SimError::Cancelled` cleanly from `plan_guide` / unlock discovery
//! - `RAW_REQUIREMENTS`: `effective_combat_area_requirements` & `effective_magic_spell_requirements`

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ChanceItemQty, CombatStatsBlock, ComponentModifier, CostBundle, Currency, CurrencyQty,
    EquipmentCapability, EquipmentSlot, FoodCapability, GameCatalog, HerbloreRecipe, Item,
    ItemCapabilities, ItemQty, MiningRecipe, ModifierBundle, Skill, StatKey, ThievingLocation,
    ThievingRecipe, ToolbeltCapability, ToolbeltSlot, TypedData,
};
use mi2_sim::planner::guide::matrix::build_activity_matrix;
use mi2_sim::planner::guide::plan_guide;
use mi2_sim::planner::ledger::{Ledger, TimedStep};
use mi2_sim::planner::{Goal, PlannerRequest};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::skills::standard_xp_for_level;

const GOLD: &str = "MelvorBase:GoldPieces";
const GP_ALIAS: &str = "MelvorBase:GP";
const MINING: &str = "MelvorBase:Mining";
const THIEVING: &str = "MelvorBase:Thieving";
const COOKING: &str = "MelvorBase:Cooking";
const HERBLORE: &str = "MelvorBase:Herblore";
const HITPOINTS: &str = "MelvorBase:Hitpoints";
const DEFENCE: &str = "MelvorBase:Defence";

fn basic_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn basic_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GOLD.into(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn consume_trigger(kind: &str) -> TypedData {
    TypedData {
        kind: kind.into(),
        data: serde_json::Value::Null,
    }
}

fn gold_currency() -> Currency {
    Currency {
        id: GOLD.into(),
        display_name: "Gold Pieces".into(),
        display_name_short: "GP".into(),
        icon: String::new(),
        display_priority: 0,
    }
}

#[test]
fn plan_15_matrix_and_ledger_normalize_gp_alias_to_gold_pieces() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(MINING.into(), basic_skill(MINING, "Mining", false));
    catalog.items.insert(
        "MelvorBase:Coal".into(),
        basic_item("MelvorBase:Coal", "Coal", 10),
    );
    catalog.mining_recipes.insert(
        "MelvorBase:Coal".into(),
        MiningRecipe {
            id: "MelvorBase:Coal".into(),
            display_name: "Coal".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Coal".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let catalog = Arc::new(catalog);

    // 1. Profile storing ONLY legacy "MelvorBase:GP" -> matrix normalizes to "MelvorBase:GoldPieces"
    let mut profile_gp_only = PlayerProfile::default();
    profile_gp_only
        .owned_pool
        .currencies
        .insert(GP_ALIAS.into(), 25_000);
    let runner = SimRunner::new(Arc::clone(&catalog), profile_gp_only.clone());
    let token = SimJobToken::new();
    let targets = BTreeMap::from([(MINING.to_string(), 5)]);
    let matrix = build_activity_matrix(
        &runner,
        &profile_gp_only,
        &targets,
        &BTreeSet::new(),
        false,
        true,
        false,
        &token,
    )
    .expect("build_activity_matrix succeeds");
    assert_eq!(matrix.starting_currencies.get(GOLD), Some(&25_000.0));
    assert!(
        !matrix.starting_currencies.contains_key(GP_ALIAS),
        "Legacy GP key must not remain in ActivityMatrix.starting_currencies"
    );

    // 2. Profile storing BOTH "MelvorBase:GP" and "MelvorBase:GoldPieces" -> summed into canonical key
    let mut profile_both = PlayerProfile::default();
    profile_both
        .owned_pool
        .currencies
        .insert(GP_ALIAS.into(), 10_000);
    profile_both
        .owned_pool
        .currencies
        .insert(GOLD.into(), 5_000);
    let matrix_both = build_activity_matrix(
        &runner,
        &profile_both,
        &targets,
        &BTreeSet::new(),
        false,
        true,
        false,
        &token,
    )
    .expect("build_activity_matrix succeeds");
    assert_eq!(matrix_both.starting_currencies.get(GOLD), Some(&15_000.0));
    assert!(!matrix_both.starting_currencies.contains_key(GP_ALIAS));

    // 3. Ledger with empty wallet normalizes step currencies using "MelvorBase:GP" into "MelvorBase:GoldPieces"
    let mut empty_ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
    let earn_step = TimedStep {
        activity_id: "earn_gp".into(),
        skill_id: MINING.into(),
        label: "Earn GP".into(),
        active_hours: 0.5,
        actions: 10,
        currencies_gained: BTreeMap::from([(GP_ALIAS.into(), 500)]),
        complete: true,
        ..Default::default()
    };
    assert!(empty_ledger.apply_timed(&catalog, earn_step).unwrap());
    assert_eq!(
        empty_ledger.profile.owned_pool.currencies.get(GOLD),
        Some(&500),
        "Empty-wallet Ledger must credit MelvorBase:GP gains under canonical MelvorBase:GoldPieces"
    );
    assert!(
        !empty_ledger
            .profile
            .owned_pool
            .currencies
            .contains_key(GP_ALIAS)
    );
    assert_eq!(
        empty_ledger.steps[0].step.currencies_gained.get(GOLD),
        Some(&500)
    );

    // 4. Ledger constructed with BOTH keys merges MelvorBase:GP into MelvorBase:GoldPieces
    let mut merged_ledger = Ledger::new(profile_both, AfkSchedule::Continuous);
    assert_eq!(
        merged_ledger.profile.owned_pool.currencies.get(GOLD),
        Some(&15_000)
    );
    assert!(
        !merged_ledger
            .profile
            .owned_pool
            .currencies
            .contains_key(GP_ALIAS)
    );
    let spend_step = TimedStep {
        activity_id: "spend_gp".into(),
        skill_id: MINING.into(),
        label: "Spend GP".into(),
        active_hours: 0.25,
        actions: 1,
        currencies_spent: BTreeMap::from([(GP_ALIAS.into(), 2_000)]),
        complete: true,
        ..Default::default()
    };
    assert!(merged_ledger.apply_timed(&catalog, spend_step).unwrap());
    assert_eq!(merged_ledger.profile.owned_pool.currency(GOLD), 13_000);
}

#[test]
fn guide_15_epoch_zero_thieving_probe_does_not_inflate_hp_or_defence() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(COOKING.into(), basic_skill(COOKING, "Cooking", false));
    catalog
        .skills
        .insert(HITPOINTS.into(), basic_skill(HITPOINTS, "Hitpoints", true));
    catalog
        .skills
        .insert(DEFENCE.into(), basic_skill(DEFENCE, "Defence", true));
    let mut thieving_skill = basic_skill(THIEVING, "Thieving", false);
    thieving_skill.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: COOKING.into(),
            level: 10,
        },
    });
    catalog.skills.insert(THIEVING.into(), thieving_skill);

    let mut bread = basic_item("MelvorBase:Bread", "Bread", 5);
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    catalog.items.insert(bread.id.clone(), bread);

    catalog.thieving_locations.insert(
        "MelvorBase:Town".into(),
        ThievingLocation {
            id: "MelvorBase:Town".into(),
            display_name: "Town".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Safe target at Lv-10 Hitpoints (max HP ~100): damage = 15 (non-lethal)
    catalog.thieving_recipes.insert(
        "MelvorBase:PickpocketSafe".into(),
        ThievingRecipe {
            id: "MelvorBase:PickpocketSafe".into(),
            display_name: "Safe Target".into(),
            icon: String::new(),
            category: "MelvorBase:Town".into(),
            recipe_type: None,
            base_experience: 25.0,
            base_interval: 2000.0,
            stages: 1,
            damage: 15,
            perception: 100.0,
            base_currency_loot_chance: 0.5,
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

    // Lethal target at Lv-10 Hitpoints (max HP ~100), but would appear safe if Hitpoints were
    // inflated to 99 (max HP ~990)! Damage = 150 is > 100 HP and < 990 HP.
    catalog.thieving_recipes.insert(
        "MelvorBase:PickpocketLethalAtHp10".into(),
        ThievingRecipe {
            id: "MelvorBase:PickpocketLethalAtHp10".into(),
            display_name: "Lethal At HP 10".into(),
            icon: String::new(),
            category: "MelvorBase:Town".into(),
            recipe_type: None,
            base_experience: 120.0,
            base_interval: 2000.0,
            stages: 1,
            damage: 150,
            perception: 100.0,
            base_currency_loot_chance: 0.5,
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
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(HITPOINTS, 10, standard_xp_for_level(10));
    profile.set_skill_progress(DEFENCE, 1, standard_xp_for_level(1));
    profile.set_skill_progress(COOKING, 1, standard_xp_for_level(1));
    profile.set_skill_progress(THIEVING, 1, standard_xp_for_level(1));
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Bread", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Bread", 500);
    let thiev_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:Bread",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    profile.skill_loadouts.insert(THIEVING.into(), thiev_lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let token = SimJobToken::new();
    let targets = BTreeMap::from([
        (THIEVING.to_string(), 20),
        (COOKING.to_string(), 99),
        (HITPOINTS.to_string(), 99),
        (DEFENCE.to_string(), 99),
    ]);

    let matrix = build_activity_matrix(
        &runner,
        &profile,
        &targets,
        &BTreeSet::new(),
        false,
        true,
        false,
        &token,
    )
    .expect("matrix build succeeds");

    let has_safe_epoch0 = matrix.columns.iter().any(|c| {
        c.primary_skill_id.as_deref() == Some(THIEVING)
            && c.epoch_idx == 0
            && c.id.contains("PickpocketSafe")
    });
    let has_lethal_epoch0 = matrix.columns.iter().any(|c| {
        c.primary_skill_id.as_deref() == Some(THIEVING)
            && c.epoch_idx == 0
            && c.id.contains("PickpocketLethalAtHp10")
    });

    assert!(
        has_safe_epoch0,
        "Cross-skill Cooking 10 unlock gate must still allow safe Epoch-0 Thieving column"
    );
    assert!(
        !has_lethal_epoch0,
        "Epoch-0 Thieving probe must NOT inflate Hitpoints/Defence to 99 and admit a 150-damage lethal target"
    );
}

#[test]
fn plan_14_guide_keeps_required_toolbelt_access_item_and_sources_consumable_recipe_ingredient() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(MINING.into(), basic_skill(MINING, "Mining", false));
    catalog
        .skills
        .insert(HERBLORE.into(), basic_skill(HERBLORE, "Herblore", false));

    // Required ToolbeltItemEquipped access consumable for Mining
    catalog.toolbelt_slots.insert(
        "MelvorBase:MiningLampSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:MiningLampSlot".into(),
            display_name: "Lamp".into(),
            skill_id: Some(MINING.into()),
            fits_type: "MelvorBase:MiningLamp".into(),
            unlock_requirements: vec![],
        },
    );
    let mut lamp_charge = basic_item("MelvorBase:LampCharge", "Lamp Charge", 5);
    lamp_charge.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningLamp".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![consume_trigger("MiningAction")],
    });
    catalog.items.insert(lamp_charge.id.clone(), lamp_charge);

    // Base herb gathered by Mining (for self-contained synthetic chain)
    let mut raw_crystal = basic_item("MelvorBase:RawCrystal", "Raw Crystal", 5);
    raw_crystal.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningLamp".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![consume_trigger("Action")],
    });
    catalog.items.insert(raw_crystal.id.clone(), raw_crystal);
    catalog.items.insert(
        "MelvorBase:RefinedElixir".into(),
        basic_item("MelvorBase:RefinedElixir", "Refined Elixir", 25),
    );

    catalog.mining_recipes.insert(
        "MelvorBase:DarkCrystalVein".into(),
        MiningRecipe {
            id: "MelvorBase:DarkCrystalVein".into(),
            display_name: "Dark Crystal Vein".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:RawCrystal".into(),
                quantity: 2,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: MINING.into(),
                    item_id: "MelvorBase:LampCharge".into(),
                    quantity: 1,
                },
            }],
            display_requirements: vec![],
        },
    );

    // Herblore recipe whose ingredient (`RawCrystal`) happens to have `toolbelt.consumes_on`!
    catalog.herblore_recipes.insert(
        "MelvorBase:RefinedElixirRecipe".into(),
        HerbloreRecipe {
            id: "MelvorBase:RefinedElixirRecipe".into(),
            display_name: "Refined Elixir".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 60.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RawCrystal".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:RefinedElixir".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:LampCharge", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:LampCharge", 500);
    let mut mining_lo = SkillLoadout::default();
    mining_lo.toolbelt.insert(
        "MelvorBase:MiningLampSlot".into(),
        "MelvorBase:LampCharge".into(),
    );
    mining_lo.extra_consumables.insert(
        "MelvorBase:MiningLampSlot".into(),
        ConsumableSlotConfig::new("MelvorBase:LampCharge", DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(MINING.into(), mining_lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let token = SimJobToken::new();
    let targets = BTreeMap::from([(MINING.to_string(), 3), (HERBLORE.to_string(), 3)]);
    let matrix = build_activity_matrix(
        &runner,
        &profile,
        &targets,
        &BTreeSet::new(),
        false,
        true,
        false,
        &token,
    )
    .expect("matrix build succeeds");

    assert!(
        matrix
            .columns
            .iter()
            .any(|c| c.id.contains("DarkCrystalVein")),
        "Required ToolbeltItemEquipped LampCharge must not be stripped during Mining matrix probe"
    );

    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(MINING.to_string(), 3), (HERBLORE.to_string(), 3)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let report = plan_guide(&runner, &req, &token).expect("plan_guide succeeds for PLAN-14");
    let fastest = report
        .guide
        .expect("guide present")
        .fastest
        .expect("fastest present");
    assert_eq!(
        fastest.route.completed, fastest.route.trials,
        "Guide must reach Mining 3 and Herblore 3 using DarkCrystalVein/RawCrystal"
    );
    assert!(
        fastest
            .route
            .steps
            .iter()
            .any(|ps| ps.step.label.contains("Refined Elixir")),
        "Herblore guide must source consumable-flagged ingredient RawCrystal for Refined Elixir"
    );
    assert!(
        fastest
            .route
            .steps
            .iter()
            .any(|ps| ps.step.label.contains("Dark Crystal")),
        "Guide must mine Dark Crystal Vein to supply RawCrystal"
    );
}

#[test]
fn guide_16_locked_synergy_column_does_not_leak_into_guide_steps() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(MINING.into(), basic_skill(MINING, "Mining", false));
    catalog.equipment_slots.insert(
        "MelvorBase:Ring".into(),
        EquipmentSlot {
            id: "MelvorBase:Ring".into(),
            display_name: "Ring".into(),
            fits_type: "MelvorBase:Ring".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        "MelvorBase:Coal".into(),
        basic_item("MelvorBase:Coal", "Coal", 10),
    );

    // Unowned, unobtainable synergy ring with huge Mining XP bonus (generates a locked synergy column!)
    let mut unobtainable_ring = basic_item("MelvorBase:MythicRing", "Mythic Ring", 100);
    unobtainable_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:Ring".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:MiningAction".into(),
                    name: "DoublingChance".into(),
                },
                value: 50.0,
                condition: None,
                scaling: None,
                from_context: None,
                local_context: None,
            }],
            combat_effect: vec![],
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    catalog
        .items
        .insert(unobtainable_ring.id.clone(), unobtainable_ring);

    catalog.mining_recipes.insert(
        "MelvorBase:Coal".into(),
        MiningRecipe {
            id: "MelvorBase:Coal".into(),
            display_name: "Coal".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 45.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Coal".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let profile = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let token = SimJobToken::new();
    let targets = BTreeMap::from([(MINING.to_string(), 5)]);
    let matrix = build_activity_matrix(
        &runner,
        &profile,
        &targets,
        &BTreeSet::new(),
        false,
        true,
        true,
        &token,
    )
    .expect("matrix build with unlockable synergy succeeds");
    assert!(
        matrix.columns.iter().any(|c| {
            c.requires_unlock_id
                .as_deref()
                .is_some_and(|k| k.contains("MythicRing"))
        }),
        "Precondition: build_activity_matrix(..., true, ...) must emit the locked MythicRing column"
    );

    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets,
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 1,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };

    let report = plan_guide(&runner, &req, &token).expect("guide succeeds");
    let fastest = report
        .guide
        .expect("guide present")
        .fastest
        .expect("fastest present");
    assert_eq!(
        fastest.route.completed, fastest.route.trials,
        "Mining guide must complete cleanly"
    );
    for ps in &fastest.route.steps {
        assert!(
            !ps.step.label.contains("Mythic Ring") && !ps.step.setup_key.contains("Mythic Ring"),
            "Unowned locked synergy ring must never leak into validated guide steps: {:?}",
            ps.step.label
        );
    }
}

#[test]
fn cancel_swallow_plan_guide_propagates_cancelled_error() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(GOLD.into(), gold_currency());
    catalog
        .skills
        .insert(MINING.into(), basic_skill(MINING, "Mining", false));
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let profile = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let token = SimJobToken::new();
    token.cancel();

    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(MINING.to_string(), 5)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 2,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };

    let res = plan_guide(&runner, &req, &token);
    assert!(
        matches!(res, Err(SimError::Cancelled)),
        "Cancelled plan_guide must return Err(SimError::Cancelled)"
    );
}
