use std::collections::{BTreeMap, HashMap};

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ActiveQuestStepProgress, PlayerProfile, QuestGoalProgress, QuestTaskProgress, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind, evaluate_requirements};
use mi2_data::{
    AttackStance, CostBundle, CurrencyQty, GameCatalog, Item, ItemCapabilities, ItemQty,
    RanchingAnimal, RanchingEnclosure, WeaponCapability, WeaponType, load_catalog_from_str,
};

#[test]
fn test_data_9_tier1_reachability_and_impossible_parent_category_pruning() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                { "Id": "BaseLog", "DisplayName": "Base Log", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "BlockedCatLog", "DisplayName": "Blocked Cat Log", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "LiveFish", "DisplayName": "Live Fish", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "ImpossibleJunk", "DisplayName": "Impossible Junk", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "ReachableJunk", "DisplayName": "Reachable Junk", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "LiveCraftOut", "DisplayName": "Live Craft Out", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "ZeroChancePlaceholder", "DisplayName": "Zero Chance Placeholder", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "ImpossibleCatCraftOut", "DisplayName": "Impossible Cat Craft Out", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "ImpossibleGroupPotion", "DisplayName": "Impossible Group Potion", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "ImpossibleMillOut", "DisplayName": "Impossible Mill Out", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } },
                { "Id": "ImpossibleRanchOut", "DisplayName": "Impossible Ranch Out", "Icon": "", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 } }
            ],
            "WoodcuttingRecipeCategory": [
                { "Id": "WcLiveCat", "DisplayName": "WC Live", "Icon": "", "Requirements": [], "DisplayRequirements": [] },
                {
                    "Id": "WcImpCat",
                    "DisplayName": "WC Impossible",
                    "Icon": "",
                    "Requirements": [{ "Type": "MelvorBase:Level", "Data": { "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Experience" }, "Level": 150, "IsOr": false } }],
                    "DisplayRequirements": []
                }
            ],
            "WoodcuttingRecipe": [
                {
                    "Id": "LiveTree",
                    "DisplayName": "Live Tree",
                    "Icon": "",
                    "Category": "MelvorBase:WcLiveCat",
                    "Product": { "Item": "MelvorBase:BaseLog", "Quantity": 1 },
                    "BaseExperience": 10.0,
                    "BaseInterval": 2000.0,
                    "BaseMaxHealth": 1,
                    "Requirements": [],
                    "DisplayRequirements": []
                },
                {
                    "Id": "BlockedCatTree",
                    "DisplayName": "Blocked Cat Tree",
                    "Icon": "",
                    "Category": "MelvorBase:WcImpCat",
                    "Product": { "Item": "MelvorBase:BlockedCatLog", "Quantity": 1 },
                    "BaseExperience": 10.0,
                    "BaseInterval": 2000.0,
                    "BaseMaxHealth": 1,
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "FishingLocation": [
                { "Id": "Pond", "DisplayName": "Pond", "Icon": "", "Requirements": [], "DisplayRequirements": [] }
            ],
            "FishingRecipe": [
                {
                    "Id": "NoJunkSpot",
                    "DisplayName": "No Junk Spot",
                    "Icon": "",
                    "Location": "MelvorBase:Pond",
                    "FishChance": 1.0,
                    "JunkItem": "MelvorBase:ImpossibleJunk",
                    "BaseExperience": 10.0,
                    "BaseMinInterval": 2000.0,
                    "BaseMaxInterval": 2000.0,
                    "RandomProducts": [{ "Item": "MelvorBase:LiveFish", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 1.0 }],
                    "SpecialProducts": [],
                    "Requirements": [],
                    "DisplayRequirements": []
                },
                {
                    "Id": "WithJunkSpot",
                    "DisplayName": "With Junk Spot",
                    "Icon": "",
                    "Location": "MelvorBase:Pond",
                    "FishChance": 0.8,
                    "JunkItem": "MelvorBase:ReachableJunk",
                    "BaseExperience": 10.0,
                    "BaseMinInterval": 2000.0,
                    "BaseMaxInterval": 2000.0,
                    "RandomProducts": [{ "Item": "MelvorBase:LiveFish", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 1.0 }],
                    "SpecialProducts": [],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "RecipeCategory": [
                { "Id": "LiveCraftCat", "DisplayName": "Live Craft Cat", "Icon": "", "Requirements": [], "DisplayRequirements": [] },
                {
                    "Id": "ImpCraftCat",
                    "DisplayName": "Imp Craft Cat",
                    "Icon": "",
                    "Requirements": [{ "Type": "MelvorBase:Level", "Data": { "Component": { "Entity": "MelvorBase:Crafting", "Component": "Experience" }, "Level": 150, "IsOr": false } }],
                    "DisplayRequirements": []
                }
            ],
            "ArtisanRecipe": [
                {
                    "Id": "LiveCraft",
                    "DisplayName": "Live Craft",
                    "Icon": "",
                    "Category": "MelvorBase:LiveCraftCat",
                    "BaseExperience": 10.0,
                    "BaseInterval": 1000.0,
                    "Steps": 1,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:BaseLog", "Quantity": 1 }], "Currencies": [] },
                    "Products": [
                        { "Item": "MelvorBase:LiveCraftOut", "Quantity": 1, "Chance": 1.0 },
                        { "Item": "MelvorBase:ZeroChancePlaceholder", "Quantity": 1, "Chance": 0.0 }
                    ],
                    "Requirements": [],
                    "DisplayRequirements": []
                },
                {
                    "Id": "ImpCatCraft",
                    "DisplayName": "Imp Cat Craft",
                    "Icon": "",
                    "Category": "MelvorBase:ImpCraftCat",
                    "BaseExperience": 10.0,
                    "BaseInterval": 1000.0,
                    "Steps": 1,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:BaseLog", "Quantity": 1 }], "Currencies": [] },
                    "Products": [
                        { "Item": "MelvorBase:ImpossibleCatCraftOut", "Quantity": 1, "Chance": 1.0 }
                    ],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "HerblorePotionGroup": [
                {
                    "Id": "ImpHerbGroup",
                    "DisplayName": "Imp Herb Group",
                    "Icon": "",
                    "Category": "MelvorBase:ImpCraftCat",
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "HerbloreRecipe": [
                {
                    "Id": "ImpGroupRecipe",
                    "DisplayName": "Imp Group Recipe",
                    "Icon": "",
                    "PotionGroup": "MelvorBase:ImpHerbGroup",
                    "BaseExperience": 10.0,
                    "BasePreparingInterval": 1000.0,
                    "BaseHeatingInterval": 1000.0,
                    "BaseStirringInterval": 1000.0,
                    "BaseBottlingInterval": 1000.0,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:BaseLog", "Quantity": 1 }], "Currencies": [] },
                    "Products": [{ "Item": "MelvorBase:ImpossibleGroupPotion", "Quantity": 1, "Chance": 1.0 }],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "FarmingMillCategory": [
                {
                    "Id": "ImpMillCat",
                    "DisplayName": "Imp Mill Cat",
                    "Icon": "",
                    "Requirements": [{ "Type": "MelvorBase:Level", "Data": { "Component": { "Entity": "MelvorBase:Farming", "Component": "Experience" }, "Level": 150, "IsOr": false } }],
                    "DisplayRequirements": []
                }
            ],
            "GrainMillRecipe": [
                {
                    "Id": "ImpMillRecipe",
                    "DisplayName": "Imp Mill Recipe",
                    "Icon": "",
                    "Category": "MelvorBase:ImpMillCat",
                    "BaseExperience": 10.0,
                    "Product": { "Item": "MelvorBase:ImpossibleMillOut", "Quantity": 1 },
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:BaseLog", "Quantity": 1 }], "Currencies": [] },
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "RanchingCategory": [
                {
                    "Id": "ImpRanchCat",
                    "DisplayName": "Imp Ranch Cat",
                    "Icon": "",
                    "Requirements": [{ "Type": "MelvorBase:Level", "Data": { "Component": { "Entity": "MelvorBase:Ranching", "Component": "Experience" }, "Level": 150, "IsOr": false } }],
                    "DisplayRequirements": []
                }
            ],
            "RanchingAnimal": [
                {
                    "Id": "ImpRanchAnimal",
                    "DisplayName": "Imp Ranch Animal",
                    "Icon": "",
                    "Category": "MelvorBase:ImpRanchCat",
                    "BaseExperience": 10.0,
                    "PurchaseCosts": { "Items": [], "Currencies": [] },
                    "BaseVariantInterval": 0.0,
                    "LifespanInterval": 3600000.0,
                    "ProductInterval": 3600000.0,
                    "Products": [{ "Item": "MelvorBase:ImpossibleRanchOut", "Quantity": 1 }],
                    "Eats": [],
                    "Treats": [],
                    "RequiresPets": false,
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Woodcutting": {
                "Categories": [{ "Id": "MelvorBase:WcLiveCat" }, { "Id": "MelvorBase:WcImpCat" }],
                "Recipes": [{ "Id": "MelvorBase:LiveTree" }, { "Id": "MelvorBase:BlockedCatTree" }]
            },
            "MelvorBase:Fishing": {
                "Locations": [{ "Id": "MelvorBase:Pond" }],
                "Recipes": [{ "Id": "MelvorBase:NoJunkSpot" }, { "Id": "MelvorBase:WithJunkSpot" }]
            },
            "MelvorBase:Crafting": {
                "Recipes": [{ "Id": "MelvorBase:LiveCraft" }, { "Id": "MelvorBase:ImpCatCraft" }]
            },
            "MelvorBase:Herblore": {
                "PotionGroups": [{ "Id": "MelvorBase:ImpHerbGroup" }],
                "Recipes": [{ "Id": "MelvorBase:ImpGroupRecipe" }]
            },
            "MelvorBase:Farming": {
                "MillCategories": [{ "Id": "MelvorBase:ImpMillCat" }],
                "GrainMillRecipes": [{ "Id": "MelvorBase:ImpMillRecipe" }]
            },
            "MelvorBase:Ranching": {
                "Categories": [{ "Id": "MelvorBase:ImpRanchCat" }],
                "Animals": [{ "Id": "MelvorBase:ImpRanchAnimal" }]
            }
        }
    }"#;

    let catalog = load_catalog_from_str(fixture, "", HashMap::new()).expect("load fixture");

    // Live entries survive
    assert!(
        catalog
            .woodcutting_recipes
            .contains_key("MelvorBase:LiveTree")
    );
    assert!(catalog.artisan_recipes.contains_key("MelvorBase:LiveCraft"));
    assert!(catalog.items.contains_key("MelvorBase:BaseLog"));
    assert!(catalog.items.contains_key("MelvorBase:LiveFish"));
    assert!(catalog.items.contains_key("MelvorBase:ReachableJunk"));
    assert!(catalog.items.contains_key("MelvorBase:LiveCraftOut"));

    // DATA-9: zero-chance Artisan placeholder & fish_chance == 1.0 junk are stripped
    assert!(
        !catalog
            .items
            .contains_key("MelvorBase:ZeroChancePlaceholder"),
        "zero-chance Artisan placeholder must not be marked reachable in Tier-1"
    );
    assert!(
        !catalog.items.contains_key("MelvorBase:ImpossibleJunk"),
        "junk item on fish_chance == 1.0 spot must not be marked reachable in Tier-1"
    );

    // DATA-9: parent categories with impossible requirements prune child entries & exclusive outputs
    assert!(
        !catalog
            .woodcutting_recipes
            .contains_key("MelvorBase:BlockedCatTree")
    );
    assert!(!catalog.items.contains_key("MelvorBase:BlockedCatLog"));
    assert!(
        !catalog
            .artisan_recipes
            .contains_key("MelvorBase:ImpCatCraft")
    );
    assert!(
        !catalog
            .items
            .contains_key("MelvorBase:ImpossibleCatCraftOut")
    );
    assert!(
        !catalog
            .herblore_potion_groups
            .contains_key("MelvorBase:ImpHerbGroup")
    );
    assert!(
        !catalog
            .herblore_recipes
            .contains_key("MelvorBase:ImpGroupRecipe")
    );
    assert!(
        !catalog
            .items
            .contains_key("MelvorBase:ImpossibleGroupPotion")
    );
    assert!(
        !catalog
            .grain_mill_recipes
            .contains_key("MelvorBase:ImpMillRecipe")
    );
    assert!(!catalog.items.contains_key("MelvorBase:ImpossibleMillOut"));
    assert!(
        !catalog
            .ranching_animals
            .contains_key("MelvorBase:ImpRanchAnimal")
    );
    assert!(!catalog.items.contains_key("MelvorBase:ImpossibleRanchOut"));
}

#[test]
fn test_data_10_quest_step_task_and_goal_requirement_evaluation() {
    let catalog = GameCatalog::default();

    let req_step_task0 = vec![Requirement {
        is_or: false,
        kind: RequirementKind::QuestStepActive {
            quest_id: "MelvorBase:Q1".into(),
            step: 1,
            task: Some(0),
            goal_id_incomplete: None,
        },
    }];
    let req_step_task1_goal_inc = vec![Requirement {
        is_or: false,
        kind: RequirementKind::QuestStepActive {
            quest_id: "MelvorBase:Q1".into(),
            step: 1,
            task: Some(1),
            goal_id_incomplete: Some("GoalB".into()),
        },
    }];
    let req_step_task1_goal_done = vec![Requirement {
        is_or: false,
        kind: RequirementKind::QuestStepActive {
            quest_id: "MelvorBase:Q1".into(),
            step: 1,
            task: Some(1),
            goal_id_incomplete: Some("GoalC".into()),
        },
    }];
    let req_goal_active_b = vec![Requirement {
        is_or: false,
        kind: RequirementKind::QuestTaskGoalActive {
            quest_id: "MelvorBase:Q1".into(),
            step: 1,
            task: 1,
            goal_id: "GoalB".into(),
        },
    }];
    let req_goal_active_c = vec![Requirement {
        is_or: false,
        kind: RequirementKind::QuestTaskGoalActive {
            quest_id: "MelvorBase:Q1".into(),
            step: 1,
            task: 1,
            goal_id: "GoalC".into(),
        },
    }];

    // 1. Legacy/synthetic profile without task progress preserves step-only fallback.
    let mut profile = PlayerProfile::default();
    profile.active_quest_steps.insert("MelvorBase:Q1".into(), 1);
    assert!(evaluate_requirements(&req_step_task0, &profile, &catalog).is_unlocked());
    assert!(evaluate_requirements(&req_goal_active_c, &profile, &catalog).is_unlocked());

    // 2. With task/goal progress present:
    //    Task 0 is Complete, Task 1 is Active with GoalB active/incomplete and GoalC complete.
    profile.active_quest_step_progress.insert(
        "MelvorBase:Q1".into(),
        ActiveQuestStepProgress {
            step: 1,
            tasks: BTreeMap::from([
                (
                    0,
                    QuestTaskProgress {
                        task_index: 0,
                        task_id: Some("Task0".into()),
                        is_active: false,
                        is_complete: true,
                        goals: BTreeMap::from([(
                            "GoalA".into(),
                            QuestGoalProgress {
                                progress: 10.0,
                                is_complete: true,
                                is_active: false,
                            },
                        )]),
                    },
                ),
                (
                    1,
                    QuestTaskProgress {
                        task_index: 1,
                        task_id: Some("Task1".into()),
                        is_active: true,
                        is_complete: false,
                        goals: BTreeMap::from([
                            (
                                "GoalB".into(),
                                QuestGoalProgress {
                                    progress: 3.0,
                                    is_complete: false,
                                    is_active: true,
                                },
                            ),
                            (
                                "GoalC".into(),
                                QuestGoalProgress {
                                    progress: 5.0,
                                    is_complete: true,
                                    is_active: false,
                                },
                            ),
                        ]),
                    },
                ),
            ]),
        },
    );

    assert!(
        !evaluate_requirements(&req_step_task0, &profile, &catalog).is_unlocked(),
        "completed task 0 must not satisfy QuestStepActive(task=0)"
    );
    assert!(
        evaluate_requirements(&req_step_task1_goal_inc, &profile, &catalog).is_unlocked(),
        "active task 1 with incomplete GoalB must satisfy QuestStepActive"
    );
    assert!(
        !evaluate_requirements(&req_step_task1_goal_done, &profile, &catalog).is_unlocked(),
        "completed GoalC must fail QuestStepActive(goal_id_incomplete=GoalC)"
    );
    assert!(
        evaluate_requirements(&req_goal_active_b, &profile, &catalog).is_unlocked(),
        "active incomplete GoalB must satisfy QuestTaskGoalActive"
    );
    assert!(
        !evaluate_requirements(&req_goal_active_c, &profile, &catalog).is_unlocked(),
        "completed GoalC must fail QuestTaskGoalActive"
    );

    profile.complete_quest("MelvorBase:Q1");
    assert!(profile.active_quest_step_progress.is_empty());
}

fn dummy_item(id: &str) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

#[test]
fn test_data_12_planning_sources_deduplicates_identical_alternatives() {
    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("test:Meat".into(), dummy_item("test:Meat"));
    catalog.ranching_animals.insert(
        "test:Boar".into(),
        RanchingAnimal {
            id: "test:Boar".into(),
            display_name: "Boar".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "test:Meat".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 3 base enclosures: EncA requires Lv 20, EncB and EncC both require Lv 40 (duplicate alternative!)
    for (id, req_lvl) in [("test:EncA", 20), ("test:EncB", 40), ("test:EncC", 40)] {
        catalog.ranching_enclosures.insert(
            id.into(),
            RanchingEnclosure {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                animals: vec!["test:Boar".into()],
                animal_limit: 2,
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: "MelvorBase:Ranching".into(),
                        level: req_lvl,
                    },
                }],
                display_requirements: vec![],
            },
        );
    }

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let profile = PlayerProfile::default();
    let planned = catalog
        .acquisition_index
        .planning_sources_for_item("test:Meat", &profile);
    let ranch_sources: Vec<_> = planned
        .iter()
        .filter(|s| s.source_id == "passive:MelvorBase:Ranching:test:Boar")
        .collect();
    assert_eq!(
        ranch_sources.len(),
        2,
        "identical alternative statuses (EncB and EncC) must be deduplicated; got {ranch_sources:?}"
    );
}

#[test]
fn test_data_12_resolve_active_combat_style_unarmed_and_deterministic() {
    let mut catalog = GameCatalog::default();
    for (id, style) in [
        ("MelvorBase:Slash", "MelvorBase:Melee"),
        ("MelvorBase:Accurate", "MelvorBase:Ranged"),
        ("MelvorBase:Spell", "MelvorBase:Magic"),
    ] {
        catalog.attack_stances.insert(
            id.into(),
            AttackStance {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                combat_style: style.into(),
                evasion_stat: String::new(),
                accuracy_stat: String::new(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
    }
    catalog.weapon_types.insert(
        "wt:Bow".into(),
        WeaponType {
            id: "wt:Bow".into(),
            display_name: "Bow".into(),
            stances: vec!["MelvorBase:Accurate".into()],
        },
    );
    catalog.weapon_types.insert(
        "wt:Staff".into(),
        WeaponType {
            id: "wt:Staff".into(),
            display_name: "Staff".into(),
            stances: vec!["MelvorBase:Spell".into()],
        },
    );

    let mut bow = dummy_item("item:A_Bow");
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "wt:Bow".into(),
        damage_type: String::new(),
        elements: vec![],
        required_ammo_type: None,
    });
    let mut staff = dummy_item("item:Z_Staff");
    staff.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "wt:Staff".into(),
        damage_type: String::new(),
        elements: vec![],
        required_ammo_type: None,
    });
    catalog.items.insert(bow.id.clone(), bow);
    catalog.items.insert(staff.id.clone(), staff);
    catalog
        .items
        .insert("item:IronHelm".into(), dummy_item("item:IronHelm"));
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let req_melee = vec![Requirement {
        is_or: false,
        kind: RequirementKind::CharacterUsingCombatStyle {
            style_id: "MelvorBase:Melee".into(),
        },
    }];
    let req_ranged = vec![Requirement {
        is_or: false,
        kind: RequirementKind::CharacterUsingCombatStyle {
            style_id: "MelvorBase:Ranged".into(),
        },
    }];

    // 1. Explicitly armored but unarmed loadout ignores stale Ranged attack_stance -> Melee
    let mut unarmed_stale = PlayerProfile::default();
    unarmed_stale.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            equipment: BTreeMap::from([("MelvorBase:Helmet".into(), "item:IronHelm".into())]),
            attack_stance: Some("MelvorBase:Accurate".into()),
            ..SkillLoadout::default()
        },
    );
    assert!(evaluate_requirements(&req_melee, &unarmed_stale, &catalog).is_unlocked());
    assert!(!evaluate_requirements(&req_ranged, &unarmed_stale, &catalog).is_unlocked());

    // 2. Empty equipment with explicit attack_stance still honors stance (synthetic stance-only profile)
    let mut stance_only = PlayerProfile::default();
    stance_only.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Accurate".into()),
            ..SkillLoadout::default()
        },
    );
    assert!(evaluate_requirements(&req_ranged, &stance_only, &catalog).is_unlocked());

    // 3. Multiple weapons in HashMap `equipped_items` resolve deterministically to `item:A_Bow` (Ranged)
    for _ in 0..16 {
        let mut multi = PlayerProfile::default();
        multi.equipped_items.insert("item:Z_Staff".into(), 1);
        multi.equipped_items.insert("item:A_Bow".into(), 1);
        assert!(
            evaluate_requirements(&req_ranged, &multi, &catalog).is_unlocked(),
            "equipped_items fallback must deterministically pick lexicographically first weapon"
        );
    }
}
