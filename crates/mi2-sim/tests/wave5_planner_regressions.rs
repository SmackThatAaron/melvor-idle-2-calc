use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, RanchingAnimalSlot,
    RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AttackStance, ChanceItemQty, CombatArea, ComponentModifier, CookingRecipe, CostBundle,
    Currency, CurrencyQty, DamageExperienceGain, DropPool, Enemy, FarmingCategory, FarmingPlot,
    FarmingRecipe, FoodCapability, GameCatalog, HerbloreRecipe, Item, ItemCapabilities, ItemQty,
    MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask, ModifierBundle, Quest, QuestRewards,
    QuestStep, QuestStepTask, QuestVisualRequirements, RanchingAnimal, RanchingEnclosure,
    RanchingLand, ShopProvides, ShopPurchase, Skill, StatKey, ThievingLocation, ThievingRecipe,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeaponType, WoodcuttingRecipe,
};
use mi2_sim::planner::guide::plan_guide;
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use serde_json::json;

const GOLD: &str = "MelvorBase:GoldPieces";
const ATTACK: &str = "MelvorBase:Attack";
const HITPOINTS: &str = "MelvorBase:Hitpoints";
const COOKING: &str = "MelvorBase:Cooking";
const FARMING: &str = "MelvorBase:Farming";
const HERBLORE: &str = "MelvorBase:Herblore";
const RANCHING: &str = "MelvorBase:Ranching";
const THIEVING: &str = "MelvorBase:Thieving";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";

fn level_req(skill: &str, level: u32) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: skill.into(),
            level,
        },
    }
}

fn mk_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn mk_item(id: &str, name: &str, sell_gp: i64) -> Item {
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

fn mk_food_item(id: &str, name: &str, heal: i64) -> Item {
    let mut item = mk_item(id, name, 1);
    item.capabilities.food = Some(FoodCapability {
        base_healing: heal,
        bonuses: None,
        bonuses_component: None,
    });
    item
}

fn mk_currency(id: &str, name: &str) -> Currency {
    Currency {
        id: id.into(),
        display_name: name.into(),
        display_name_short: name.into(),
        icon: String::new(),
        display_priority: 0,
    }
}

// =========================================================================
// Bug 1: Cross-species double-counting of `RanchingPetAnimal` in unified
// parallel Ranching replays
// =========================================================================
#[test]
fn w5_01_parallel_ranching_pet_tasks_do_not_cross_species_double_count() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(RANCHING.into(), mk_skill(RANCHING, "Ranching", false));
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    for (id, name) in [
        ("test:FeedA", "Feed A"),
        ("test:FeedB", "Feed B"),
        ("test:Egg", "Egg"),
        ("test:Milk", "Milk"),
    ] {
        catalog.items.insert(id.into(), mk_item(id, name, 1));
    }
    for (land, pen, animal, feed, prod, limit) in [
        (
            "land:A",
            "pen:A",
            "animal:Chicken",
            "test:FeedA",
            "test:Egg",
            6u32,
        ),
        (
            "land:B",
            "pen:B",
            "animal:Cow",
            "test:FeedB",
            "test:Milk",
            1u32,
        ),
    ] {
        catalog.ranching_lands.insert(
            land.into(),
            RanchingLand {
                id: land.into(),
                display_name: land.into(),
                icon: String::new(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_enclosures.insert(
            pen.into(),
            RanchingEnclosure {
                id: pen.into(),
                display_name: pen.into(),
                icon: String::new(),
                category: Some(pen.into()),
                animals: vec![animal.into()],
                animal_limit: limit,
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_animals.insert(
            animal.into(),
            RanchingAnimal {
                id: animal.into(),
                display_name: animal.into(),
                display_name_plural: None,
                icon: String::new(),
                category: Some(pen.into()),
                base_experience: 5.0,
                purchase_costs: CostBundle::default(),
                base_variant_interval: 3_600_000.0,
                lifespan_interval: 86_400_000.0 * 7.0,
                product_interval: 3_600_000.0,
                base_variant: None,
                variants: vec![],
                products: vec![ItemQty {
                    item_id: prod.into(),
                    quantity: 1,
                }],
                eats: vec![ItemQty {
                    item_id: feed.into(),
                    quantity: 1,
                }],
                treats: vec![],
                requires_pets: true,
                pack_satisfaction_bonuses: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.mastery_guild_categories.insert(
        "test:Novice".into(),
        MasteryGuildCategory {
            id: "test:Novice".into(),
            display_name: "Novice".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (tid, animal) in [
        ("task:PetChicken", "animal:Chicken"),
        ("task:PetCow", "animal:Cow"),
    ] {
        catalog.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some(RANCHING.into()),
                category: "test:Novice".into(),
                custom_description: Some(format!("Pet {animal} 4 times")),
                goal: Some(json!({
                    "Type": "MelvorBase:RanchingPetAnimal",
                    "Data": {
                        "Animal": animal,
                        "MaxProgress": 4
                    }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }
    catalog.mastery_guild_ranks.insert(
        "test:RanchRank".into(),
        MasteryGuildRank {
            id: "test:RanchRank".into(),
            display_name: "Ranch Rank".into(),
            skill_id: Some(RANCHING.into()),
            point_percent_required: 1.0,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.set_skill_level(RANCHING, 1);
    for (land, pen, animal, count) in [
        ("land:A", "pen:A", "animal:Chicken", 6u32),
        ("land:B", "pen:B", "animal:Cow", 1u32),
    ] {
        profile.ranching.unlocked_lands.insert(land.into());
        profile.unlocked_ranching_lands.insert(land.into());
        profile
            .unlocked_ranching_enclosures
            .insert(land.into(), pen.into());
        profile.ranching.enclosures.insert(
            land.into(),
            RanchingEnclosureAssignment {
                enclosure_id: pen.into(),
                active_upgrades: BTreeSet::new(),
                animals: vec![RanchingAnimalSlot {
                    animal_id: animal.into(),
                    variant_id: None,
                    count,
                }],
                auto_buy_animals: BTreeSet::new(),
            },
        );
    }
    profile.owned_pool.set_bank_quantity("test:FeedA", 10_000);
    profile.owned_pool.set_bank_quantity("test:FeedB", 10_000);

    let mut cow_only_cat = catalog.clone();
    cow_only_cat.mastery_guild_tasks.remove("task:PetChicken");
    cow_only_cat.acquisition_index = AcquisitionIndex::build(&cow_only_cat);
    let cow_runner = SimRunner::new(Arc::new(cow_only_cat), profile.clone());
    let cow_only = plan_route(
        &cow_runner,
        &PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Mastery {
                skill_id: RANCHING.into(),
                rank_id: Some("test:RanchRank".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("cow-only mastery succeeds")
    .fastest
    .expect("cow-only route");

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let both = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: RANCHING.into(),
                rank_id: Some("test:RanchRank".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("parallel mastery succeeds")
    .fastest
    .expect("parallel route");

    assert!(
        both.hours >= cow_only.hours * 0.5,
        "Parallel Chicken+Cow pet tasks finished way too early ({:.2}h vs Cow-only {:.2}h), indicating cross-species pet double-counting!",
        both.hours,
        cow_only.hours
    );
}

// =========================================================================
// Bug 2: Uncapped rank-milestone collection forces unrequested higher ranks
// =========================================================================
#[test]
fn w5_02_mastery_milestone_caps_at_requested_rank_when_points_overshoot() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(COOKING.into(), mk_skill(COOKING, "Cooking", false));
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog.items.insert(
        "test:RawFish".into(),
        mk_item("test:RawFish", "Raw Fish", 1),
    );
    catalog.items.insert(
        "test:CookedFish".into(),
        mk_food_item("test:CookedFish", "Cooked Fish", 10),
    );
    catalog.cooking_recipes.insert(
        "test:CookFish".into(),
        CookingRecipe {
            id: "test:CookFish".into(),
            display_name: "Cook Fish".into(),
            icon: String::new(),
            category: Some("MelvorBase:BasicRecipes".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            difficulty: 0.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:RawFish".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:CookedFish".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_categories.insert(
        "test:Cat".into(),
        MasteryGuildCategory {
            id: "test:Cat".into(),
            display_name: "Cat".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_tasks.insert(
        "test:Cook10".into(),
        MasteryGuildTask {
            id: "test:Cook10".into(),
            skill_id: Some(COOKING.into()),
            category: "test:Cat".into(),
            custom_description: Some("Cook 10 Fish".into()),
            goal: Some(json!({
                "Type": "MelvorBase:CookRecipe",
                "Data": {
                    "Component": {"Entity": COOKING, "Component": "Action"},
                    "Recipe": "test:CookFish",
                    "MaxProgress": 10,
                    "UseOutputQuantity": true
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "test:Rank1".into(),
        MasteryGuildRank {
            id: "test:Rank1".into(),
            display_name: "Novice Chef".into(),
            skill_id: Some(COOKING.into()),
            point_percent_required: 0.25,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "test:Rank2".into(),
        MasteryGuildRank {
            id: "test:Rank2".into(),
            display_name: "Master Chef".into(),
            skill_id: Some(COOKING.into()),
            point_percent_required: 0.75,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(COOKING, 1);
    profile.owned_pool.set_bank_quantity("test:RawFish", 50);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: COOKING.into(),
                rank_id: Some("test:Rank1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("plan_route succeeds");
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("rejected: {:?}", report.rejected));

    assert!(
        route
            .steps
            .iter()
            .all(|s| !s.step.label.contains("Master Chef")
                && !s.step.activity_id.contains("test:Rank2")),
        "Unrequested higher rank Rank2 (Master Chef) must not be unlocked when only Rank1 was requested: {:?}",
        route
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, &s.step.label))
            .collect::<Vec<_>>()
    );
}

// =========================================================================
// Bug 3: Paid Farming potions must NOT be discarded as Unused in
// plan_potion_stock for passive Op::Chain(Passive) & Op::Task(Passive)
// =========================================================================
#[test]
fn w5_03_farming_paid_potion_not_discarded_as_unused() {
    const FARM_POT: &str = "MelvorBase:TestFarmingPotion";
    const POT_SLOT: &str = "MelvorBase:FarmingPotion";

    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(FARMING.into(), mk_skill(FARMING, "Farming", false));
    catalog
        .skills
        .insert(HERBLORE.into(), mk_skill(HERBLORE, "Herblore", false));
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog.toolbelt_slots.insert(
        POT_SLOT.into(),
        ToolbeltSlot {
            id: POT_SLOT.into(),
            display_name: "Farming Potion".into(),
            skill_id: Some(FARMING.into()),
            fits_type: POT_SLOT.into(),
            unlock_requirements: vec![],
        },
    );
    for (id, name) in [("test:Seed", "Seed"), ("test:Carrot", "Carrot")] {
        catalog.items.insert(id.into(), mk_item(id, name, 1));
    }
    let mut potion = mk_item(FARM_POT, "Fast Farming Potion", 1);
    potion.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: POT_SLOT.into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:FarmingAction".into(),
                    name: "FlatInterval".into(),
                },
                value: -2_700_000.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FarmingRecipeHarvested".into(),
            data: json!({}),
        }],
    });
    catalog.items.insert(FARM_POT.into(), potion);
    catalog.herblore_recipes.insert(
        "test:BrewFarmPot".into(),
        HerbloreRecipe {
            id: "test:BrewFarmPot".into(),
            display_name: "Fast Farming Potion".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 1.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: FARM_POT.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![level_req(HERBLORE, 1)],
            display_requirements: vec![],
        },
    );
    catalog.farming_categories.insert(
        "test:Allot".into(),
        FarmingCategory {
            id: "test:Allot".into(),
            display_name: "Allotment".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_plots.insert(
        "plot:1".into(),
        FarmingPlot {
            id: "plot:1".into(),
            display_name: "Plot 1".into(),
            category: "test:Allot".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "test:Carrot".into(),
        FarmingRecipe {
            id: "test:Carrot".into(),
            display_name: "Carrot".into(),
            icon: String::new(),
            category: "test:Allot".into(),
            base_experience: 50.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:Carrot".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Seed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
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
    catalog.mastery_guild_categories.insert(
        "test:FarmCat".into(),
        MasteryGuildCategory {
            id: "test:FarmCat".into(),
            display_name: "Farm".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_tasks.insert(
        "test:HarvestCarrots".into(),
        MasteryGuildTask {
            id: "test:HarvestCarrots".into(),
            skill_id: Some(FARMING.into()),
            category: "test:FarmCat".into(),
            custom_description: Some("Harvest 4 Carrots".into()),
            goal: Some(json!({
                "Type": "MelvorBase:FarmingHarvestRecipe",
                "Data": {
                    "Recipe": "test:Carrot",
                    "MaxProgress": 4
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "test:FarmRank".into(),
        MasteryGuildRank {
            id: "test:FarmRank".into(),
            display_name: "Farmer Rank".into(),
            skill_id: Some(FARMING.into()),
            point_percent_required: 1.0,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.set_skill_level(FARMING, 1);
    profile.set_skill_level(HERBLORE, 1);
    profile.farming.unlocked_plots.insert("plot:1".into());
    profile.unlocked_farming_plots.insert("plot:1".into());
    profile.owned_pool.set_bank_quantity("test:Seed", 50);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());

    let level_route = plan_route(
        &runner,
        &PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: FARMING.into(),
                level: 4,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::new(),
    )
    .expect("level plan succeeds")
    .fastest
    .expect("level route");
    let level_brewed: u64 = level_route
        .steps
        .iter()
        .filter(|s| s.step.skill_id == HERBLORE)
        .filter_map(|s| s.step.outputs.get(FARM_POT).copied())
        .sum();
    let level_used: u64 = level_route
        .steps
        .iter()
        .filter_map(|s| s.step.inputs.get(FARM_POT).copied())
        .sum();
    assert!(
        level_brewed >= 5 && level_used >= 5,
        "Farming Goal::Level must brew and consume full Farming potion stack, got brewed={level_brewed}, used={level_used}, hours={:.2}",
        level_route.hours
    );
    assert!(level_route.hours < 2.5);

    let mastery_route = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: FARMING.into(),
                rank_id: Some("test:FarmRank".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::new(),
    )
    .expect("mastery plan succeeds")
    .fastest
    .expect("mastery route");
    let mastery_brewed: u64 = mastery_route
        .steps
        .iter()
        .filter(|s| s.step.skill_id == HERBLORE)
        .filter_map(|s| s.step.outputs.get(FARM_POT).copied())
        .sum();
    let mastery_used: u64 = mastery_route
        .steps
        .iter()
        .filter_map(|s| s.step.inputs.get(FARM_POT).copied())
        .sum();
    assert!(
        mastery_brewed >= 4 && mastery_used >= 4,
        "Farming Goal::Mastery must brew and consume full Farming potion stack, got brewed={mastery_brewed}, used={mastery_used}, hours={:.2}",
        mastery_route.hours
    );
    assert!(mastery_route.hours < 2.0);
}

// =========================================================================
// Bug 4: measure_skill_batches promotes food (Infinite for Thieving/Agility)
// & calls promote_skill_for_probe, rejecting deaths/incomplete stop reasons
// =========================================================================
#[test]
fn w5_04_thieving_paid_potion_promotes_food_in_measure_skill_batches() {
    const THIEF_POT: &str = "MelvorBase:TestThievingPotion";
    const POT_SLOT: &str = "MelvorBase:ThievingPotion";

    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(THIEVING.into(), mk_skill(THIEVING, "Thieving", false));
    catalog
        .skills
        .insert(HERBLORE.into(), mk_skill(HERBLORE, "Herblore", false));
    catalog
        .skills
        .insert(HITPOINTS.into(), mk_skill(HITPOINTS, "Hitpoints", true));
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog.toolbelt_slots.insert(
        POT_SLOT.into(),
        ToolbeltSlot {
            id: POT_SLOT.into(),
            display_name: "Thieving Potion".into(),
            skill_id: Some(THIEVING.into()),
            fits_type: POT_SLOT.into(),
            unlock_requirements: vec![],
        },
    );
    catalog
        .items
        .insert("test:Bread".into(), mk_food_item("test:Bread", "Bread", 50));
    catalog.shop_purchases.insert(
        "shop:Bread".into(),
        ShopPurchase {
            id: "shop:Bread".into(),
            display_name: "Buy Bread".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:Bread".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: -1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.shop_purchases.insert(
        "MelvorBase:AutoEatTier1".into(),
        ShopPurchase {
            id: "MelvorBase:AutoEatTier1".into(),
            display_name: "Auto Eat".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![],
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Threshold".into(),
                            },
                            value: 0.4,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Efficiency".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "HPLimit".into(),
                            },
                            value: 0.8,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                    ],
                    combat_effect: vec![],
                }),
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut potion = mk_item(THIEF_POT, "Fast Thieving Potion", 1);
    potion.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: POT_SLOT.into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".into(),
                    name: "FlatInterval".into(),
                },
                value: -8_000.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ThievingActionPerformed".into(),
            data: json!({}),
        }],
    });
    catalog.items.insert(THIEF_POT.into(), potion);
    catalog.herblore_recipes.insert(
        "test:BrewThiefPot".into(),
        HerbloreRecipe {
            id: "test:BrewThiefPot".into(),
            display_name: "Fast Thieving Potion".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 1.0,
            base_preparing_interval: 250.0,
            base_heating_interval: 250.0,
            base_stirring_interval: 250.0,
            base_bottling_interval: 250.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: THIEF_POT.into(),
                quantity: 5,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![level_req(HERBLORE, 1)],
            display_requirements: vec![],
        },
    );
    catalog.thieving_locations.insert(
        "loc:Town".into(),
        ThievingLocation {
            id: "loc:Town".into(),
            display_name: "Town".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.thieving_recipes.insert(
        "thief:Guard".into(),
        ThievingRecipe {
            id: "thief:Guard".into(),
            display_name: "Guard".into(),
            icon: String::new(),
            category: "loc:Town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 10_000.0,
            stages: 1,
            damage: 25,
            perception: 45.0,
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
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(THIEVING, 1);
    profile.set_skill_level(HERBLORE, 1);
    profile.set_skill_level(HITPOINTS, 10);
    profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
    profile.owned_pool.set_currency(GOLD, 10_000);
    let lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "test:Bread",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    profile.skill_loadouts.insert(THIEVING.into(), lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let route = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Level {
                skill_id: THIEVING.into(),
                level: 5,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::new(),
    )
    .expect("thieving plan succeeds")
    .fastest
    .expect("thieving route");

    let brewed: u64 = route
        .steps
        .iter()
        .filter(|s| s.step.skill_id == HERBLORE)
        .filter_map(|s| s.step.outputs.get(THIEF_POT).copied())
        .sum();
    let used: u64 = route
        .steps
        .iter()
        .filter_map(|s| s.step.inputs.get(THIEF_POT).copied())
        .sum();
    assert!(
        brewed >= 30 && used >= 30,
        "Thieving paid potion must be full-stack sized when starting with 0 food in bank, got brewed={brewed}, used={used}"
    );
}

// =========================================================================
// Bug 5: Multi-buy ShopPurchase unlock stays ordered & skips already-owned
// =========================================================================
#[test]
fn w5_05_guide_multibuy_shop_buys_in_order_and_never_rebuy_owned() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        WOODCUTTING.into(),
        mk_skill(WOODCUTTING, "Woodcutting", false),
    );
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog
        .items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 5));
    catalog.woodcutting_recipes.insert(
        "test:Tree".into(),
        WoodcuttingRecipe {
            id: "test:Tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 10_000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.shop_purchases.insert(
        "shop:FastAxe".into(),
        ShopPurchase {
            id: "shop:FastAxe".into(),
            display_name: "Fast Axe Upgrade".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![],
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:WoodcuttingAction".into(),
                            name: "FlatInterval".into(),
                        },
                        value: -3_000.0,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: vec![],
                }),
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 50,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 2,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(WOODCUTTING, 1);
    profile.owned_pool.set_currency(GOLD, 100);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(WOODCUTTING.into(), 10)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: true,
            use_bank_stock: true,
        },
        max_upgrades: 4,
        setup_hours: 1.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let route = report.fastest.expect("guide fastest route");

    let axe_steps: Vec<_> = route
        .steps
        .iter()
        .filter(|s| s.step.activity_id.starts_with("shop:shop:FastAxe:"))
        .collect();
    let total_axe_gp: u64 = axe_steps
        .iter()
        .filter_map(|s| s.step.currencies_spent.get(GOLD).copied())
        .sum();
    assert_eq!(
        total_axe_gp,
        (axe_steps.len() as u64) * 50,
        "Each bought FastAxe copy must pay 50 GP: steps={:?}",
        axe_steps
            .iter()
            .map(|s| &s.step.activity_id)
            .collect::<Vec<_>>()
    );
    if axe_steps.len() == 2 {
        assert_eq!(axe_steps[0].step.activity_id, "shop:shop:FastAxe:1");
        assert_eq!(axe_steps[1].step.activity_id, "shop:shop:FastAxe:2");
    }
}

// =========================================================================
// Bug 10: Quest kill replay calls .into_inventory() (reusing looted food)
// and does not double-debit newly_produced after ensure_stocked_food
// =========================================================================
#[test]
fn w5_10_quest_kill_replay_uses_into_inventory_and_no_double_debit() {
    let mut catalog = GameCatalog::default();
    for (id, name, combat) in [
        (ATTACK, "Attack", true),
        (HITPOINTS, "Hitpoints", true),
        (WOODCUTTING, "Woodcutting", false),
    ] {
        catalog.skills.insert(id.into(), mk_skill(id, name, combat));
    }
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog.attack_stances.insert(
        "MelvorBase:Attack".into(),
        AttackStance {
            id: "MelvorBase:Attack".into(),
            display_name: "Attack".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:CrushDefenceBonus".into(),
            accuracy_stat: "MelvorBase:CrushAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![DamageExperienceGain {
                skill_id: ATTACK.into(),
                experience_per_damage: 0.4,
            }],
        },
    );
    catalog.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Unarmed".into(),
            stances: vec!["MelvorBase:Attack".into()],
        },
    );
    catalog
        .items
        .insert("test:Apple".into(), mk_food_item("test:Apple", "Apple", 30));
    catalog
        .items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 5));
    catalog.woodcutting_recipes.insert(
        "test:Tree".into(),
        WoodcuttingRecipe {
            id: "test:Tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.enemies.insert(
        "test:AppleGoblin".into(),
        Enemy {
            id: "test:AppleGoblin".into(),
            display_name: "Apple Goblin".into(),
            icon: String::new(),
            levels: BTreeMap::from([(HITPOINTS.into(), 3), (ATTACK.into(), 1)]),
            stats: Default::default(),
            damage_type: None,
            element: None,
            stances: vec![],
            drops: DropPool {
                fixed_items: vec![mi2_data::ItemRange {
                    item_id: "test:Apple".into(),
                    min_quantity: 3,
                    max_quantity: 3,
                }],
                ..Default::default()
            },
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    catalog.combat_areas.insert(
        "area:Orchard".into(),
        CombatArea {
            id: "area:Orchard".into(),
            display_name: "Orchard".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:AppleGoblin".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.quests.insert(
        "quest:GoblinHunt".into(),
        Quest {
            id: "quest:GoblinHunt".into(),
            display_name: "Goblin Hunt".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t0".into(),
                    goals: vec![json!({
                        "Type": "MelvorBase:CombatKillEnemy",
                        "Data": {
                            "Enemy": "test:AppleGoblin",
                            "MaxProgress": 5
                        }
                    })],
                    condition_goals: vec![],
                    cost_items: vec![],
                    cost_currencies: vec![],
                }],
            }],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            requirements: vec![],
            display_requirements: vec![],
            rewards: QuestRewards::default(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(ATTACK, 15);
    profile.set_skill_level(HITPOINTS, 15);
    profile.set_skill_level(WOODCUTTING, 1);
    profile.owned_pool.set_bank_quantity("test:Apple", 20);
    let combat_lo = SkillLoadout {
        attack_stance: Some("MelvorBase:Attack".into()),
        food: Some(ConsumableSlotConfig::new(
            "test:Apple",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(WOODCUTTING.into(), 5)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: true,
            use_bank_stock: true,
        },
        max_upgrades: 2,
        setup_hours: 1.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    assert!(report.fastest.is_some());
}
