use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment, PlayerProfile,
    RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::{
    Attack, AttackChance, AttackStance, CombatEffectDef, CombatLevelDef, CombatPassive,
    CombatStatDef, CombatStatsBlock, CombatStyle, ComponentModifier, CostBundle, CurrencyQty,
    DamageExperienceGain, DropPool, Enemy, EnemyStanceWeight, EquipmentCapability, EquipmentSlot,
    FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, GrainMill, GrainMillRecipe, Item,
    ItemCapabilities, ItemQty, LevelRatio, ModifierBundle, NamedIconEntry, RanchingAnimal,
    RanchingEnclosure, RanchingLand, Shared, StatKey, ToolbeltCapability, ToolbeltSlot, TypedData,
    WeaponCapability, WeaponType,
};
use mi2_sim::combat::{CombatStopCondition, CombatTarget, simulate_combat_trial};
use mi2_sim::passive::{
    PassiveDemand, partition_passive_slots, passive_rate_horizon, simulate_passive_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn make_item(id: &str) -> Item {
    Item {
        id: id.to_string(),
        display_name: id.to_string(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".to_string(),
            quantity: 1,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn comp_mod(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: Option<serde_json::Value>,
) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.to_string(),
            name: name.to_string(),
        },
        value,
        local_context,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn make_consuming_toolbelt_item(
    id: &str,
    fits_in_slot: &str,
    mods: Vec<ComponentModifier>,
    consume_event: &str,
) -> Item {
    let mut item = make_item(id);
    item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: fits_in_slot.to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: mods,
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: consume_event.to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    item
}

fn passive_consumable_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for id in [
        "MelvorBase:PotatoSeed",
        "MelvorBase:Potato",
        "MelvorBase:Wheat",
        "MelvorBase:Flour",
        "MelvorBase:Egg",
    ] {
        catalog.items.insert(id.to_string(), make_item(id));
    }

    for (slot_id, skill_id, fits_type) in [
        (
            "MelvorBase:FarmingPotionSlot",
            "MelvorBase:Farming",
            "MelvorBase:FarmingPotion",
        ),
        (
            "MelvorBase:FarmingUtility1",
            "MelvorBase:Farming",
            "MelvorBase:FarmingUtility",
        ),
        (
            "MelvorBase:RanchingPotionSlot",
            "MelvorBase:Ranching",
            "MelvorBase:RanchingPotion",
        ),
        (
            "MelvorBase:RanchingUtility1",
            "MelvorBase:Ranching",
            "MelvorBase:RanchingUtility",
        ),
    ] {
        catalog.toolbelt_slots.insert(
            slot_id.to_string(),
            ToolbeltSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                skill_id: Some(skill_id.to_string()),
                fits_type: fits_type.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }

    // Farming & Grain Mill speed potion and bare consuming toolbelt charm (-50% interval)
    catalog.items.insert(
        "MelvorBase:FarmSpeedPot".to_string(),
        make_consuming_toolbelt_item(
            "MelvorBase:FarmSpeedPot",
            "MelvorBase:FarmingPotion",
            vec![
                comp_mod("MelvorBase:FarmingAction", "PercentInterval", -0.5, None),
                comp_mod("MelvorBase:GrainMill", "PercentInterval", -0.5, None),
            ],
            "MelvorBase:FarmingRecipeHarvested",
        ),
    );
    catalog.items.insert(
        "MelvorBase:FarmSpeedCharm".to_string(),
        make_consuming_toolbelt_item(
            "MelvorBase:FarmSpeedCharm",
            "MelvorBase:FarmingUtility",
            vec![
                comp_mod("MelvorBase:FarmingAction", "PercentInterval", -0.5, None),
                comp_mod("MelvorBase:GrainMill", "PercentInterval", -0.5, None),
            ],
            "MelvorBase:FarmingRecipeHarvested",
        ),
    );

    // Ranching speed & lifespan potion and bare consuming toolbelt charm
    catalog.items.insert(
        "MelvorBase:RanchBoostPot".to_string(),
        make_consuming_toolbelt_item(
            "MelvorBase:RanchBoostPot",
            "MelvorBase:RanchingPotion",
            vec![
                comp_mod(
                    "MelvorBase:RanchingAction",
                    "PercentProductInterval",
                    -0.5,
                    None,
                ),
                comp_mod(
                    "MelvorBase:RanchingAction",
                    "PercentLifespanInterval",
                    1.0,
                    None,
                ),
            ],
            "MelvorBase:GainExperience",
        ),
    );
    catalog.items.insert(
        "MelvorBase:RanchBoostCharm".to_string(),
        make_consuming_toolbelt_item(
            "MelvorBase:RanchBoostCharm",
            "MelvorBase:RanchingUtility",
            vec![
                comp_mod(
                    "MelvorBase:RanchingAction",
                    "PercentProductInterval",
                    -0.5,
                    None,
                ),
                comp_mod(
                    "MelvorBase:RanchingAction",
                    "PercentLifespanInterval",
                    1.0,
                    None,
                ),
            ],
            "MelvorBase:ActionGainItem",
        ),
    );

    catalog.farming_categories.insert(
        "MelvorBase:Allotments".to_string(),
        FarmingCategory {
            id: "MelvorBase:Allotments".to_string(),
            display_name: "Allotments".to_string(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlot {
            id: "MelvorBase:Allotment1".to_string(),
            display_name: "Allotment 1".to_string(),
            category: "MelvorBase:Allotments".to_string(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "MelvorBase:Potato".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Potato".to_string(),
            display_name: "Potato".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 10.0,
            base_interval: 7_200_000.0, // 2.0h base
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:PotatoSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );

    catalog.grain_mills.insert(
        "MelvorBase:GrainMill".to_string(),
        GrainMill {
            id: "MelvorBase:GrainMill".to_string(),
            display_name: "Grain Mill".to_string(),
            icon: String::new(),
            storage_items: vec!["MelvorBase:Wheat".to_string()],
            requirements: Vec::new(),
        },
    );
    catalog.grain_mill_recipes.insert(
        "MelvorBase:Flour".to_string(),
        GrainMillRecipe {
            id: "MelvorBase:Flour".to_string(),
            display_name: "Flour".to_string(),
            icon: String::new(),
            category: None,
            base_experience: 2.0,
            product: ItemQty {
                item_id: "MelvorBase:Flour".to_string(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wheat".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.ranching_lands.insert(
        "MelvorBase:Land1".to_string(),
        RanchingLand {
            id: "MelvorBase:Land1".to_string(),
            display_name: "Land 1".to_string(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_enclosures.insert(
        "MelvorBase:Coop1".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:Coop1".to_string(),
            display_name: "Coop 1".to_string(),
            icon: String::new(),
            category: None,
            animals: vec!["MelvorBase:Chicken".to_string()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_animals.insert(
        "MelvorBase:Chicken".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Chicken".to_string(),
            display_name: "Chicken".to_string(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 14_400_000.0, // 4.0h base
            product_interval: 3_600_000.0,   // 1.0h base
            base_variant: None,
            variants: Vec::new(),
            products: vec![ItemQty {
                item_id: "MelvorBase:Egg".to_string(),
                quantity: 10,
            }],
            eats: Vec::new(),
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog
}

fn base_passive_profile() -> PlayerProfile {
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    profile.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            auto_plant: true,
            auto_harvest: true,
            ..FarmingPlotAssignment::default()
        },
    );
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:Coop1".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: Vec::new(),
            auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
        },
    );
    profile
}

#[test]
fn test_c3_passive_1_zero_stock_deplete_consumables_give_zero_bonus_and_horizon_loadout_override() {
    let catalog = passive_consumable_catalog();
    let schedule = AfkSchedule::Continuous;

    let farm_pot_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:FarmSpeedPot",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };
    let mut farm_charm_loadout = SkillLoadout::default();
    farm_charm_loadout.toolbelt.insert(
        "MelvorBase:FarmingUtility1".to_string(),
        "MelvorBase:FarmSpeedCharm".to_string(),
    );
    let mut farm_both_loadout = farm_pot_loadout.clone();
    farm_both_loadout.toolbelt.insert(
        "MelvorBase:FarmingUtility1".to_string(),
        "MelvorBase:FarmSpeedCharm".to_string(),
    );

    // ---- 1. Farming: estimate_farming_demand_hours_memo (via partition_passive_slots) & passive_rate_horizon ----
    let farm_demand = PassiveDemand::farming("MelvorBase:Potato", 10);
    let clean_profile = base_passive_profile();
    let plan_farm_clean = partition_passive_slots(
        &catalog,
        &clean_profile,
        std::slice::from_ref(&farm_demand),
        &schedule,
        false,
    );
    let est_farm_clean = plan_farm_clean.allocations[0].estimated_wall_hours;
    let horizon_farm_clean = passive_rate_horizon(
        &catalog,
        &clean_profile,
        &plan_farm_clean,
        &plan_farm_clean.allocations[0],
        0.1,
    );
    assert!((est_farm_clean - 2.0).abs() < 1e-6);
    assert!((horizon_farm_clean - 2.0).abs() < 1e-6);

    // Zero-stock Deplete potion + zero-stock bare consuming toolbelt charm -> ZERO bonus
    let mut farm_zero_profile = base_passive_profile();
    farm_zero_profile
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), farm_both_loadout);
    let plan_farm_zero = partition_passive_slots(
        &catalog,
        &farm_zero_profile,
        std::slice::from_ref(&farm_demand),
        &schedule,
        false,
    );
    let horizon_farm_zero = passive_rate_horizon(
        &catalog,
        &farm_zero_profile,
        &plan_farm_zero,
        &plan_farm_zero.allocations[0],
        0.1,
    );
    assert!(
        (plan_farm_zero.allocations[0].estimated_wall_hours - est_farm_clean).abs() < 1e-6,
        "zero-stock Farming potion & consuming toolbelt must give ZERO bonus in estimate_farming_demand_hours_memo"
    );
    assert!(
        (horizon_farm_zero - horizon_farm_clean).abs() < 1e-6,
        "zero-stock Farming potion & consuming toolbelt must give ZERO bonus in passive_rate_horizon"
    );

    // Explicit quantity_override == Some(0) even with positive bank stock -> ZERO bonus
    let mut farm_zero_ov_profile = base_passive_profile();
    farm_zero_ov_profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmSpeedPot", 25);
    farm_zero_ov_profile.skill_loadouts.insert(
        "MelvorBase:Farming".to_string(),
        SkillLoadout {
            potion: Some(ConsumableSlotConfig {
                item_id: "MelvorBase:FarmSpeedPot".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(0),
                enabled: true,
            }),
            ..SkillLoadout::default()
        },
    );
    let plan_farm_zero_ov = partition_passive_slots(
        &catalog,
        &farm_zero_ov_profile,
        std::slice::from_ref(&farm_demand),
        &schedule,
        false,
    );
    assert!(
        (plan_farm_zero_ov.allocations[0].estimated_wall_hours - est_farm_clean).abs() < 1e-6,
        "quantity_override == Some(0) must be stripped even with positive bank stock"
    );

    // Positive controls: stocked potion & stocked bare consuming toolbelt charm both halve time to 1.0h
    let mut farm_stocked_pot = base_passive_profile();
    farm_stocked_pot
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmSpeedPot", 10);
    farm_stocked_pot
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), farm_pot_loadout.clone());
    let plan_farm_stocked_pot = partition_passive_slots(
        &catalog,
        &farm_stocked_pot,
        std::slice::from_ref(&farm_demand),
        &schedule,
        false,
    );
    let horizon_farm_stocked_pot = passive_rate_horizon(
        &catalog,
        &farm_stocked_pot,
        &plan_farm_stocked_pot,
        &plan_farm_stocked_pot.allocations[0],
        0.1,
    );
    assert!((plan_farm_stocked_pot.allocations[0].estimated_wall_hours - 1.0).abs() < 1e-6);
    assert!((horizon_farm_stocked_pot - 1.0).abs() < 1e-6);

    let mut farm_stocked_charm = base_passive_profile();
    farm_stocked_charm
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmSpeedCharm", 10);
    farm_stocked_charm
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), farm_charm_loadout);
    let plan_farm_stocked_charm = partition_passive_slots(
        &catalog,
        &farm_stocked_charm,
        std::slice::from_ref(&farm_demand),
        &schedule,
        false,
    );
    let horizon_farm_stocked_charm = passive_rate_horizon(
        &catalog,
        &farm_stocked_charm,
        &plan_farm_stocked_charm,
        &plan_farm_stocked_charm.allocations[0],
        0.1,
    );
    assert!((plan_farm_stocked_charm.allocations[0].estimated_wall_hours - 1.0).abs() < 1e-6);
    assert!((horizon_farm_stocked_charm - 1.0).abs() < 1e-6);

    // passive_rate_horizon must honor allocation.demand.loadout_override (both stocked and zero-stock)
    let mut override_profile = base_passive_profile();
    override_profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmSpeedPot", 10);
    let mut farm_override_demand = farm_demand.clone();
    farm_override_demand.loadout_override = Some(farm_pot_loadout);
    let plan_farm_override = partition_passive_slots(
        &catalog,
        &override_profile,
        std::slice::from_ref(&farm_override_demand),
        &schedule,
        false,
    );
    let horizon_farm_override = passive_rate_horizon(
        &catalog,
        &override_profile,
        &plan_farm_override,
        &plan_farm_override.allocations[0],
        0.1,
    );
    assert!(
        (horizon_farm_override - 1.0).abs() < 1e-6,
        "passive_rate_horizon must honor stocked allocation.demand.loadout_override"
    );

    // Zero-stock Deplete override must override an Infinite profile loadout and strip to clean 2.0h
    let mut inf_profile = base_passive_profile();
    inf_profile.skill_loadouts.insert(
        "MelvorBase:Farming".to_string(),
        SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:FarmSpeedPot",
                DepletionMode::Infinite,
            )),
            ..SkillLoadout::default()
        },
    );
    let plan_farm_zero_override = partition_passive_slots(
        &catalog,
        &inf_profile,
        std::slice::from_ref(&farm_override_demand),
        &schedule,
        false,
    );
    let horizon_farm_zero_override = passive_rate_horizon(
        &catalog,
        &inf_profile,
        &plan_farm_zero_override,
        &plan_farm_zero_override.allocations[0],
        0.1,
    );
    assert!(
        (horizon_farm_zero_override - 2.0).abs() < 1e-6,
        "passive_rate_horizon must strip zero-stock Deplete consumables from loadout_override"
    );

    // ---- 2. Grain Mill: estimate_grain_mill_demand_hours & simulate_grain_mill_allocation ----
    let mill_demand = PassiveDemand::grain_mill("MelvorBase:Flour", 120); // 12 crafts: 1.0h clean, 0.5h boosted
    let plan_mill_clean = partition_passive_slots(
        &catalog,
        &clean_profile,
        std::slice::from_ref(&mill_demand),
        &schedule,
        false,
    );
    let sim_mill_clean = simulate_passive_trial(
        &catalog,
        &clean_profile,
        &plan_mill_clean,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert!((plan_mill_clean.allocations[0].estimated_wall_hours - 1.0).abs() < 1e-6);
    assert!((sim_mill_clean.passive_wall_hours - 1.0).abs() < 1e-6);

    let plan_mill_zero = partition_passive_slots(
        &catalog,
        &farm_zero_profile,
        std::slice::from_ref(&mill_demand),
        &schedule,
        false,
    );
    let sim_mill_zero = simulate_passive_trial(
        &catalog,
        &farm_zero_profile,
        &plan_mill_zero,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert!(
        (plan_mill_zero.allocations[0].estimated_wall_hours - 1.0).abs() < 1e-6,
        "zero-stock Farming potion & consuming toolbelt must give ZERO bonus in estimate_grain_mill_demand_hours"
    );
    assert!(
        (sim_mill_zero.passive_wall_hours - sim_mill_clean.passive_wall_hours).abs() < 1e-6,
        "zero-stock Farming potion & consuming toolbelt must give ZERO bonus in simulate_grain_mill_allocation"
    );

    // Positive controls for Grain Mill (stocked potion & stocked consuming toolbelt charm)
    for (label, prof) in [
        ("stocked potion", &farm_stocked_pot),
        ("stocked toolbelt charm", &farm_stocked_charm),
    ] {
        let plan_pos = partition_passive_slots(
            &catalog,
            prof,
            std::slice::from_ref(&mill_demand),
            &schedule,
            false,
        );
        let sim_pos = simulate_passive_trial(
            &catalog,
            prof,
            &plan_pos,
            &mut Xoshiro256PlusPlus::seed_from_u64(11),
        );
        assert!(
            (plan_pos.allocations[0].estimated_wall_hours - 0.5).abs() < 1e-6,
            "Grain Mill positive control ({label}) must halve estimated hours"
        );
        assert!(
            (sim_pos.passive_wall_hours - 0.5).abs() < 1e-6,
            "Grain Mill positive control ({label}) must halve simulated wall hours"
        );
    }

    // ---- 3. Ranching: estimate_ranching_enclosure_rate_per_hour & passive_rate_horizon ----
    let ranch_pot_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:RanchBoostPot",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };
    let mut ranch_charm_loadout = SkillLoadout::default();
    ranch_charm_loadout.toolbelt.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        "MelvorBase:RanchBoostCharm".to_string(),
    );
    let mut ranch_both_loadout = ranch_pot_loadout.clone();
    ranch_both_loadout.toolbelt.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        "MelvorBase:RanchBoostCharm".to_string(),
    );

    let ranch_demand =
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 60);
    let plan_ranch_clean = partition_passive_slots(
        &catalog,
        &clean_profile,
        std::slice::from_ref(&ranch_demand),
        &schedule,
        false,
    );
    let est_ranch_clean = plan_ranch_clean.allocations[0].estimated_wall_hours;
    let horizon_ranch_clean = passive_rate_horizon(
        &catalog,
        &clean_profile,
        &plan_ranch_clean,
        &plan_ranch_clean.allocations[0],
        0.1,
    );
    assert!(
        (est_ranch_clean - 6.25).abs() < 1e-6,
        "expected 60 / (10 * 0.96) = 6.25h, got {est_ranch_clean}"
    );
    assert!((horizon_ranch_clean - 4.0).abs() < 1e-6);

    let mut ranch_zero_profile = base_passive_profile();
    ranch_zero_profile
        .skill_loadouts
        .insert("MelvorBase:Ranching".to_string(), ranch_both_loadout);
    let plan_ranch_zero = partition_passive_slots(
        &catalog,
        &ranch_zero_profile,
        std::slice::from_ref(&ranch_demand),
        &schedule,
        false,
    );
    let horizon_ranch_zero = passive_rate_horizon(
        &catalog,
        &ranch_zero_profile,
        &plan_ranch_zero,
        &plan_ranch_zero.allocations[0],
        0.1,
    );
    assert!(
        (plan_ranch_zero.allocations[0].estimated_wall_hours - est_ranch_clean).abs() < 1e-6,
        "zero-stock Ranching potion & consuming toolbelt must give ZERO bonus in estimate_ranching_enclosure_rate_per_hour"
    );
    assert!(
        (horizon_ranch_zero - horizon_ranch_clean).abs() < 1e-6,
        "zero-stock Ranching potion & consuming toolbelt must give ZERO bonus in passive_rate_horizon"
    );

    // Positive controls for Ranching (stocked potion & stocked consuming toolbelt charm)
    for (label, item_id, loadout) in [
        (
            "stocked potion",
            "MelvorBase:RanchBoostPot",
            &ranch_pot_loadout,
        ),
        (
            "stocked toolbelt charm",
            "MelvorBase:RanchBoostCharm",
            &ranch_charm_loadout,
        ),
    ] {
        let mut prof = base_passive_profile();
        prof.owned_pool.set_consumable_quantity(item_id, 10);
        prof.skill_loadouts
            .insert("MelvorBase:Ranching".to_string(), loadout.clone());
        let plan_pos = partition_passive_slots(
            &catalog,
            &prof,
            std::slice::from_ref(&ranch_demand),
            &schedule,
            false,
        );
        let horizon_pos =
            passive_rate_horizon(&catalog, &prof, &plan_pos, &plan_pos.allocations[0], 0.1);
        assert!(
            (plan_pos.allocations[0].estimated_wall_hours - 3.125).abs() < 1e-6,
            "Ranching positive control ({label}) must halve estimated hours"
        );
        assert!(
            (horizon_pos - 8.0).abs() < 1e-6,
            "Ranching positive control ({label}) must double lifespan horizon"
        );
    }

    // Ranching loadout_override in passive_rate_horizon
    let mut ranch_ov_profile = base_passive_profile();
    ranch_ov_profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:RanchBoostPot", 10);
    let mut ranch_ov_demand = ranch_demand;
    ranch_ov_demand.loadout_override = Some(ranch_pot_loadout);
    let plan_ranch_ov = partition_passive_slots(
        &catalog,
        &ranch_ov_profile,
        std::slice::from_ref(&ranch_ov_demand),
        &schedule,
        false,
    );
    let horizon_ranch_ov = passive_rate_horizon(
        &catalog,
        &ranch_ov_profile,
        &plan_ranch_ov,
        &plan_ranch_ov.allocations[0],
        0.1,
    );
    assert!(
        (horizon_ranch_ov - 8.0).abs() < 1e-6,
        "passive_rate_horizon must honor Ranching allocation.demand.loadout_override"
    );

    // ---- 4. R1-A-P1-1: disabled / quantity_override==Some(0) / 0-stock equipment + extra_consumables ----
    // Must strip loadout.equipment so stats.rs does not re-activate the item once extra_consumables guard is removed!
    let mut eq_cat = catalog.clone();
    eq_cat.equipment_slots.insert(
        "MelvorBase:Offhand".to_string(),
        EquipmentSlot {
            id: "MelvorBase:Offhand".to_string(),
            display_name: "Offhand".to_string(),
            fits_type: "MelvorBase:Offhand".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let mut lantern = make_item("MelvorBase:FarmLantern");
    lantern.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".to_string(),
        occupies_slots: vec!["MelvorBase:Offhand".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:FarmingAction",
                "PercentInterval",
                -0.5,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Action" }
                })),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FarmingRecipePlanted".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    eq_cat.items.insert(lantern.id.clone(), lantern);
    // Also add a non-consuming static toolbelt charm (-50% growth interval) and Growing global buff potion.
    let mut static_tb = make_item("MelvorBase:StaticFarmCharm");
    static_tb.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:FarmingUtility".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:FarmingAction",
                "PercentInterval",
                -0.5,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Action" }
                })),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    eq_cat.items.insert(static_tb.id.clone(), static_tb);

    let eq_cases = [
        (
            "disabled extra_consumables",
            10_u64,
            ConsumableSlotConfig {
                item_id: "MelvorBase:FarmLantern".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: None,
                enabled: false,
            },
        ),
        (
            "quantity_override=Some(0)",
            10_u64,
            ConsumableSlotConfig {
                item_id: "MelvorBase:FarmLantern".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(0),
                enabled: true,
            },
        ),
        (
            "zero-stock Deplete",
            0_u64,
            ConsumableSlotConfig::new("MelvorBase:FarmLantern", DepletionMode::Deplete),
        ),
    ];
    for (label, stock_qty, cfg) in eq_cases {
        let mut prof = base_passive_profile();
        prof.owned_pool
            .set_consumable_quantity("MelvorBase:FarmLantern", stock_qty);
        let mut lo = SkillLoadout::default();
        lo.equipment.insert(
            "MelvorBase:Offhand".to_string(),
            "MelvorBase:FarmLantern".to_string(),
        );
        lo.extra_consumables
            .insert("MelvorBase:Offhand".to_string(), cfg);
        prof.skill_loadouts
            .insert("MelvorBase:Farming".to_string(), lo);
        let plan_eq = partition_passive_slots(
            &eq_cat,
            &prof,
            std::slice::from_ref(&farm_demand),
            &schedule,
            false,
        );
        assert!(
            (plan_eq.allocations[0].estimated_wall_hours - est_farm_clean).abs() < 1e-6,
            "R1-A-P1-1: {label} equipment consumable must not re-activate after stripping extra_consumables (got {} vs clean {est_farm_clean})",
            plan_eq.allocations[0].estimated_wall_hours
        );
    }
    // Positive control for R1-A-P1-1: stocked & enabled FarmLantern halves Farming wall hours.
    {
        let mut prof = base_passive_profile();
        prof.owned_pool
            .set_consumable_quantity("MelvorBase:FarmLantern", 10);
        let mut lo = SkillLoadout::default();
        lo.equipment.insert(
            "MelvorBase:Offhand".to_string(),
            "MelvorBase:FarmLantern".to_string(),
        );
        lo.extra_consumables.insert(
            "MelvorBase:Offhand".to_string(),
            ConsumableSlotConfig::new("MelvorBase:FarmLantern", DepletionMode::Deplete),
        );
        prof.skill_loadouts
            .insert("MelvorBase:Farming".to_string(), lo);
        let plan_eq_pos = partition_passive_slots(
            &eq_cat,
            &prof,
            std::slice::from_ref(&farm_demand),
            &schedule,
            false,
        );
        assert!(
            (plan_eq_pos.allocations[0].estimated_wall_hours - est_farm_clean * 0.5).abs() < 1e-6,
            "R1-A-P1-1 positive control: stocked enabled FarmLantern must halve wall hours (got {}, expected {})",
            plan_eq_pos.allocations[0].estimated_wall_hours,
            est_farm_clean * 0.5
        );
    }

    // Verify Infinite, SelfSustain, and non-consuming toolbelt items remain active!
    for (label, mode, is_static_tb) in [
        ("Infinite potion", DepletionMode::Infinite, false),
        ("SelfSustain potion", DepletionMode::SelfSustain, false),
        ("non-consuming toolbelt", DepletionMode::Deplete, true),
    ] {
        let mut prof = base_passive_profile();
        let lo = if is_static_tb {
            let mut l = SkillLoadout::default();
            l.toolbelt.insert(
                "MelvorBase:FarmingUtility1".to_string(),
                "MelvorBase:StaticFarmCharm".to_string(),
            );
            l
        } else {
            SkillLoadout {
                potion: Some(ConsumableSlotConfig::new("MelvorBase:FarmSpeedPot", mode)),
                ..SkillLoadout::default()
            }
        };
        prof.skill_loadouts
            .insert("MelvorBase:Farming".to_string(), lo);
        let plan_keep = partition_passive_slots(
            &eq_cat,
            &prof,
            std::slice::from_ref(&farm_demand),
            &schedule,
            false,
        );
        assert!(
            (plan_keep.allocations[0].estimated_wall_hours - est_farm_clean * 0.5).abs() < 1e-6,
            "{label} must stay active (got {}, expected {})",
            plan_keep.allocations[0].estimated_wall_hours,
            est_farm_clean * 0.5
        );
    }

    // ---- 5. R1-A-P1-2: simulate_grain_mill_allocation uses live bank_stock, not stale profile.owned_pool ----
    // Case A: profile.owned_pool has 0 MillBoostPot, live stock (via sibling/schedule) has 10 via bank_stock:
    // Use simulate_passive_trial with a shared Farming allocation that depletes FarmBoostPot to 0 BEFORE Grain Mill runs.
    let mut gm_live_cat = eq_cat;
    // Make FarmBoostPot also halve GrainMill interval and consume on GrainMill recipe/XP or Wheat? No, use a shared
    // Farming potion that gives -50% growth AND -50% grain mill interval, consumes on FarmingRecipePlanted (qty=1),
    // and check Farming consumes it to 0 in wave 1 while Grain Mill runs with depleted live stock!
    let shared_pot = make_consuming_toolbelt_item(
        "MelvorBase:SharedMillPot",
        "MelvorBase:FarmingPotion",
        vec![
            comp_mod(
                "MelvorBase:FarmingAction",
                "PercentInterval",
                -0.5,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Action" }
                })),
            ),
            comp_mod(
                "MelvorBase:GrainMill",
                "PercentInterval",
                -0.5,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "GrainMill" }
                })),
            ),
        ],
        "MelvorBase:FarmingRecipePlanted",
    );
    gm_live_cat.items.insert(shared_pot.id.clone(), shared_pot);

    // 500 Flour (50 crafts * 5 min = 4.1667h) dominates Farming (1.0h / 2.0h).
    // With 1 SharedMillPot, Farming consumes it on planting at t=0 leaving live bank_stock == 0,
    // so Grain Mill must run at clean speed (4.1667h).
    let gm_shared_demand = PassiveDemand::grain_mill("MelvorBase:Flour", 500);
    let mut shared_prof = base_passive_profile();
    shared_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:PotatoSeed", 5);
    shared_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:Wheat", 50);
    shared_prof
        .owned_pool
        .set_consumable_quantity("MelvorBase:SharedMillPot", 1);
    shared_prof.skill_loadouts.insert(
        "MelvorBase:Farming".to_string(),
        SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:SharedMillPot",
                DepletionMode::Deplete,
            )),
            ..SkillLoadout::default()
        },
    );
    let shared_plan = partition_passive_slots(
        &gm_live_cat,
        &shared_prof,
        &[farm_demand.clone(), gm_shared_demand.clone()],
        &schedule,
        false,
    );
    let mut shared_rng = Xoshiro256PlusPlus::seed_from_u64(99);
    let shared_out =
        simulate_passive_trial(&gm_live_cat, &shared_prof, &shared_plan, &mut shared_rng);
    let clean_gm_plan = partition_passive_slots(
        &gm_live_cat,
        &clean_profile,
        std::slice::from_ref(&gm_shared_demand),
        &schedule,
        false,
    );
    let mut clean_gm_prof = clean_profile.clone();
    clean_gm_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:Wheat", 50);
    let clean_gm_out = simulate_passive_trial(
        &gm_live_cat,
        &clean_gm_prof,
        &clean_gm_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(99),
    );
    assert!(
        (shared_out.passive_wall_hours - clean_gm_out.passive_wall_hours).abs() < 1e-6,
        "R1-A-P1-2: after Farming depletes SharedMillPot to 0 in live bank_stock, Grain Mill must run at clean speed ({} vs clean {})",
        shared_out.passive_wall_hours,
        clean_gm_out.passive_wall_hours
    );

    // Positive control for R1-A-P1-2: with 2 SharedMillPot (1 remains in live bank_stock after
    // Farming plants at t=0), Grain Mill runs at half of clean wall hours!
    let mut shared_pos_prof = shared_prof.clone();
    shared_pos_prof
        .owned_pool
        .set_consumable_quantity("MelvorBase:SharedMillPot", 2);
    let shared_pos_plan = partition_passive_slots(
        &gm_live_cat,
        &shared_pos_prof,
        &[farm_demand.clone(), gm_shared_demand.clone()],
        &schedule,
        false,
    );
    let shared_pos_out = simulate_passive_trial(
        &gm_live_cat,
        &shared_pos_prof,
        &shared_pos_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(99),
    );
    assert!(
        (shared_pos_out.passive_wall_hours - clean_gm_out.passive_wall_hours * 0.5).abs() < 1e-6,
        "R1-A-P1-2 positive control: remaining SharedMillPot in live bank_stock must halve Grain Mill wall hours ({} vs expected {})",
        shared_pos_out.passive_wall_hours,
        clean_gm_out.passive_wall_hours * 0.5
    );

    // ---- 6. R1-A-P2-1: detect_farming_plot_global_buff ignores 0-stock Deplete PercentBonusesWhileGrowing ----
    let mut buff_cat = gm_live_cat;
    buff_cat.farming_recipes.insert(
        "MelvorBase:GlobalHerb".to_string(),
        FarmingRecipe {
            id: "MelvorBase:GlobalHerb".to_string(),
            display_name: "Global Herb".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 10.0,
            base_interval: 7_200_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:WoodcuttingAction",
                    "PercentInterval",
                    -0.1,
                    None,
                )],
                combat_effect: Vec::new(),
            }),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );
    let growing_pot = make_consuming_toolbelt_item(
        "MelvorBase:GrowingBuffPot",
        "MelvorBase:FarmingPotion",
        vec![comp_mod(
            "MelvorBase:FarmingAction",
            "PercentBonusesWhileGrowing",
            0.5,
            Some(json!({
                "Component": { "Entity": "MelvorBase:Farming", "Component": "Action" }
            })),
        )],
        "MelvorBase:FarmingRecipePlanted",
    );
    buff_cat.items.insert(growing_pot.id.clone(), growing_pot);

    let mut buff_prof = base_passive_profile();
    buff_prof.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:GlobalHerb".to_string()),
            is_growing: Some(true),
            auto_plant: true,
            auto_harvest: true,
            ..FarmingPlotAssignment::default()
        },
    );
    buff_prof.skill_loadouts.insert(
        "MelvorBase:Farming".to_string(),
        SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:GrowingBuffPot",
                DepletionMode::Deplete,
            )),
            ..SkillLoadout::default()
        },
    );
    let plan_buff_zero = partition_passive_slots(
        &buff_cat,
        &buff_prof,
        std::slice::from_ref(&farm_demand),
        &schedule,
        true,
    );
    assert!(
        !plan_buff_zero
            .displaced_farming_plots
            .contains("MelvorBase:Allotment1"),
        "R1-A-P2-1: zero-stock Deplete PercentBonusesWhileGrowing potion must NOT mark growing plot as global buff"
    );
    buff_prof
        .owned_pool
        .set_consumable_quantity("MelvorBase:GrowingBuffPot", 5);
    let plan_buff_stocked = partition_passive_slots(
        &buff_cat,
        &buff_prof,
        std::slice::from_ref(&farm_demand),
        &schedule,
        true,
    );
    assert!(
        plan_buff_stocked
            .displaced_farming_plots
            .contains("MelvorBase:Allotment1"),
        "positive control: stocked PercentBonusesWhileGrowing potion MUST mark growing plot as global buff"
    );
}

fn minimal_combat_catalog(
    poison_applies_to: &str,
    enemy_attack_interval_ms: f64,
    enemy_hit_damage: i64,
) -> GameCatalog {
    let mut catalog = GameCatalog::default();

    catalog.equipment_slots.insert(
        "MelvorBase:Weapon".to_string(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".to_string(),
            display_name: "Weapon".to_string(),
            fits_type: "MelvorBase:Weapon".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    for (i, skill) in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ]
    .iter()
    .enumerate()
    {
        catalog.combat_levels.insert(
            (*skill).to_string(),
            CombatLevelDef {
                id: (*skill).to_string(),
                skill_id: (*skill).to_string(),
                display_priority: i as i64,
            },
        );
    }

    for (id, is_pct, allow_neg) in [
        ("MelvorBase:AttackInterval", false, false),
        ("MelvorBase:StabAttackBonus", false, true),
        ("MelvorBase:StabDefenceBonus", false, true),
        ("MelvorBase:MeleeStrengthBonus", false, true),
        ("MelvorBase:MaximumWard", false, false),
        ("MelvorBase:Armour", false, false),
        ("MelvorBase:Lifesteal", true, false),
    ] {
        catalog.combat_stats.insert(
            id.to_string(),
            CombatStatDef {
                id: id.to_string(),
                display_name: id.to_string(),
                display_name_short: None,
                icon: String::new(),
                is_percent: is_pct,
                allow_negative: allow_neg,
                display_priority: 0,
                category: None,
            },
        );
    }

    catalog.elements.insert(
        "MelvorBase:Neutral".to_string(),
        NamedIconEntry {
            id: "MelvorBase:Neutral".to_string(),
            display_name: "Neutral".to_string(),
            icon: String::new(),
        },
    );

    catalog.combat_styles.insert(
        "MelvorBase:Melee".to_string(),
        CombatStyle {
            id: "MelvorBase:Melee".to_string(),
            display_name: "Melee".to_string(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
            max_ward_stat: "MelvorBase:MaximumWard".to_string(),
            armour_stat: "MelvorBase:Armour".to_string(),
            lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
            attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Attack".to_string(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".to_string(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".to_string(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:MeleeStrengthBonus",
                    "Levels": [{ "Level": "MelvorBase:Strength", "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: "MelvorBase:Attack".to_string(),
                    ratio: 0.325,
                },
                LevelRatio {
                    level_id: "MelvorBase:Strength".to_string(),
                    ratio: 0.325,
                },
                LevelRatio {
                    level_id: "MelvorBase:Defence".to_string(),
                    ratio: 0.25,
                },
            ],
            uses_spells: false,
        },
    );

    catalog.attack_stances.insert(
        "MelvorBase:Stab".to_string(),
        AttackStance {
            id: "MelvorBase:Stab".to_string(),
            display_name: "Stab".to_string(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".to_string(),
            evasion_stat: "MelvorBase:StabDefenceBonus".to_string(),
            accuracy_stat: "MelvorBase:StabAttackBonus".to_string(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Attack".to_string(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );

    catalog.weapon_types.insert(
        "MelvorBase:Melee".to_string(),
        WeaponType {
            id: "MelvorBase:Melee".to_string(),
            display_name: "Melee".to_string(),
            stances: vec!["MelvorBase:Stab".to_string()],
        },
    );

    catalog.damage_over_time_effects.insert(
        "MelvorBase:Poison".to_string(),
        CombatEffectDef {
            id: "MelvorBase:Poison".to_string(),
            display_name: "Poison".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: Some(400.0),
            proc_count: Some(3),
            damage_per_proc: Some(json!({
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 40 } }
            })),
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(1),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: None,
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );

    catalog.attacks.insert(
        "MelvorBase:PoisonStrike".to_string(),
        Attack {
            id: "MelvorBase:PoisonStrike".to_string(),
            display_name: "Poison Strike".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 5 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: vec![json!({
                "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:Poison" } },
                "Chance": 1.0,
                "AppliesTo": poison_applies_to
            })],
        },
    );

    catalog.attacks.insert(
        "MelvorBase:EnemyChip".to_string(),
        Attack {
            id: "MelvorBase:EnemyChip".to_string(),
            display_name: "Enemy Chip".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": enemy_hit_damage } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );

    let mut sword = make_item("MelvorBase:VenomBlade");
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1200.0)]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:CombatEffect",
                "EffectLifesteal",
                0.50,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                    "Effect": "MelvorBase:Poison"
                })),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:PoisonStrike".to_string(),
            chance: 1.0,
        }],
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    sword.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Melee".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Neutral".to_string()],
        required_ammo_type: None,
    });
    catalog.items.insert(sword.id.clone(), sword);

    catalog.enemies.insert(
        "MelvorBase:BogDummy".to_string(),
        Enemy {
            id: "MelvorBase:BogDummy".to_string(),
            display_name: "Bog Dummy".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 100)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([(
                    "MelvorBase:AttackInterval".to_string(),
                    enemy_attack_interval_ms,
                )]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:EnemyChip".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    catalog
}

fn combat_test_profile() -> PlayerProfile {
    let mut profile = PlayerProfile::default();
    for skill in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ] {
        profile.set_skill_level(skill, 50);
    }
    profile
}

fn combat_test_loadout() -> SkillLoadout {
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:VenomBlade".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout
}

#[test]
fn test_c3_comb_1_effect_lifesteal_guards_self_target_and_disable_lifesteal() {
    let profile = combat_test_profile();
    let loadout = combat_test_loadout();
    let target = CombatTarget::Enemy("MelvorBase:BogDummy".to_string());

    // 1. Self-inflicted Poison (source == target) with EffectLifesteal = 0.50 must NOT heal player
    let self_catalog = minimal_combat_catalog("Self", 60_000.0, 1);
    let out_self = simulate_combat_trial(
        &self_catalog,
        &profile,
        &loadout,
        &target,
        CombatStopCondition::DurationHours(7.0 / 3600.0),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(301),
    );
    assert!(
        out_self
            .effects_applied
            .get("MelvorBase:Poison")
            .copied()
            .unwrap_or(0)
            > 0,
        "self-inflicted Poison must actually apply"
    );
    assert!(
        out_self.total_damage_taken_by_player > 0,
        "self-inflicted Poison must tick and deal damage to the player"
    );
    assert_eq!(
        out_self.total_lifesteal_healed, 0,
        "self-inflicted Poison (source == target) with EffectLifesteal must NOT heal the player"
    );

    // 2. Positive control: source != target, EffectLifesteal = 0.50, DisableLifesteal == 0.0 DOES heal
    let pos_catalog = minimal_combat_catalog("Target", 1000.0, 40);
    let out_pos = simulate_combat_trial(
        &pos_catalog,
        &profile,
        &loadout,
        &target,
        CombatStopCondition::DurationHours(7.0 / 3600.0),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(302),
    );
    assert!(
        out_pos
            .effects_applied
            .get("MelvorBase:Poison")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(out_pos.total_damage_taken_by_player > 0);
    assert!(
        out_pos.total_lifesteal_healed > 0,
        "positive control (source != target, EffectLifesteal > 0, DisableLifesteal == 0) must heal"
    );

    // 3a. Static DisableLifesteal > 0.0 blocks EffectLifesteal on opponent DoT ticks
    let mut static_disabled_catalog = pos_catalog.clone();
    static_disabled_catalog.combat_passives.insert(
        "MelvorBase:NoHealAura".to_string(),
        CombatPassive {
            id: "MelvorBase:NoHealAura".to_string(),
            display_name: "No Heal Aura".to_string(),
            modifiers: ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "DisableLifesteal",
                    1.0,
                    Some(json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                    })),
                )],
                combat_effect: Vec::new(),
            },
        },
    );
    static_disabled_catalog
        .enemies
        .get_mut("MelvorBase:BogDummy")
        .unwrap()
        .passives
        .push("MelvorBase:NoHealAura".to_string());
    let out_static_disabled = simulate_combat_trial(
        &static_disabled_catalog,
        &profile,
        &loadout,
        &target,
        CombatStopCondition::DurationHours(7.0 / 3600.0),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(303),
    );
    assert!(
        out_static_disabled
            .effects_applied
            .get("MelvorBase:Poison")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(out_static_disabled.total_damage_taken_by_player > 0);
    assert_eq!(
        out_static_disabled.total_lifesteal_healed, 0,
        "static DisableLifesteal > 0.0 must suppress EffectLifesteal on opponent DoT ticks"
    );

    // 3b. Dynamic DisableLifesteal > 0.0 (LifeDrain debuff) blocks EffectLifesteal on opponent DoT ticks
    let mut dyn_disabled_catalog = pos_catalog;
    dyn_disabled_catalog.turn_counting_effects.insert(
        "MelvorBase:LifeDrain".to_string(),
        CombatEffectDef {
            id: "MelvorBase:LifeDrain".to_string(),
            display_name: "Life Drain".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: Shared::new(vec![comp_mod(
                "MelvorBase:Character",
                "DisableLifesteal",
                1.0,
                Some(json!({
                    "Component": { "Entity": "Placeholder:Placeholder", "Component": "Placeholder" }
                })),
            )]),
            default_turns: Some(10),
            default_attacks: None,
            removal_effect: None,
            proc_interval: None,
            proc_count: None,
            damage_per_proc: None,
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(1),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: None,
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );
    dyn_disabled_catalog.combat_passives.insert(
        "MelvorBase:LifeDrainOpener".to_string(),
        CombatPassive {
            id: "MelvorBase:LifeDrainOpener".to_string(),
            display_name: "Life Drain Opener".to_string(),
            modifiers: ModifierBundle {
                global: Vec::new(),
                component: Vec::new(),
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                    "Modifier": {
                        "Effect": {
                            "Type": "MelvorBase:TurnCounting",
                            "Data": {
                                "Effect": "MelvorBase:LifeDrain",
                                "Configuration": { "Turns": 10 }
                            }
                        },
                        "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                        "AppliesTo": "Target"
                    },
                    "Chance": 1.0
                })],
            },
        },
    );
    dyn_disabled_catalog
        .enemies
        .get_mut("MelvorBase:BogDummy")
        .unwrap()
        .passives
        .push("MelvorBase:LifeDrainOpener".to_string());
    let out_dyn_disabled = simulate_combat_trial(
        &dyn_disabled_catalog,
        &profile,
        &loadout,
        &target,
        CombatStopCondition::DurationHours(7.0 / 3600.0),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(304),
    );
    assert!(
        out_dyn_disabled
            .effects_applied
            .get("MelvorBase:LifeDrain")
            .copied()
            .unwrap_or(0)
            > 0,
        "LifeDrain debuff must be applied at start of fight"
    );
    assert!(
        out_dyn_disabled
            .effects_applied
            .get("MelvorBase:Poison")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(out_dyn_disabled.total_damage_taken_by_player > 0);
    assert_eq!(
        out_dyn_disabled.total_lifesteal_healed, 0,
        "dynamic DisableLifesteal (LifeDrain) must suppress EffectLifesteal on opponent DoT ticks"
    );
}
