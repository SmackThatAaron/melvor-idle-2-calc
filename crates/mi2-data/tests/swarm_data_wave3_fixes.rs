use std::collections::{BTreeSet, HashMap};

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{
    Requirement, RequirementKind, RequirementStatus, evaluate_requirements, requirements_met,
};
use mi2_data::{
    ArtisanRecipe, AstralOfferingsReward, AstralOfferingsRewardMode, ChanceItemQty, CurrencyQty,
    GameCatalog, Item, ItemCapabilities, ItemQty, MasteryGuildTask, Quest, QuestStep,
    QuestStepTask, SacrificialAnvilRewardMode, SchemaWarningKind, ShopProvides, ShopPurchase,
    Skill, WeightedItemDrop, load_catalog_from_str,
};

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

#[test]
fn r02_f1_hunting_trap_order_and_ranching_land_order_pruned_and_deduplicated() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                {
                    "Id": "TrapA",
                    "DisplayName": "Trap A",
                    "Capabilities": {
                        "MelvorBase:HuntingTrap": {
                            "TrapType": "MelvorBase:Small",
                            "TrapBonuses": [],
                            "FailBonuses": []
                        }
                    }
                },
                {
                    "Id": "StrippedTrap",
                    "DisplayName": "Stripped Trap",
                    "Capabilities": {
                        "MelvorBase:HuntingTrap": {
                            "TrapType": "MelvorBase:Small",
                            "TrapBonuses": [],
                            "FailBonuses": []
                        }
                    }
                },
                {
                    "Id": "TrapB",
                    "DisplayName": "Trap B",
                    "Capabilities": {
                        "MelvorBase:HuntingTrap": {
                            "TrapType": "MelvorBase:Small",
                            "TrapBonuses": [],
                            "FailBonuses": []
                        }
                    }
                },
                {
                    "Id": "TrapA",
                    "DisplayName": "Trap A Redefined",
                    "Capabilities": {
                        "MelvorBase:HuntingTrap": {
                            "TrapType": "MelvorBase:Small",
                            "TrapBonuses": [],
                            "FailBonuses": []
                        }
                    }
                },
                {
                    "Id": "DemotedTrap",
                    "DisplayName": "Demoted Trap v1",
                    "Capabilities": {
                        "MelvorBase:HuntingTrap": {
                            "TrapType": "MelvorBase:Small",
                            "TrapBonuses": [],
                            "FailBonuses": []
                        }
                    }
                },
                {
                    "Id": "DemotedTrap",
                    "DisplayName": "Demoted Trap v2",
                    "Capabilities": {}
                }
            ],
            "ShopPurchase": [
                {
                    "Id": "BuyTrapA",
                    "DisplayName": "Buy Trap A",
                    "Subcategory": "MelvorBase:Tools",
                    "Provides": { "Items": [{ "Item": "MelvorBase:TrapA", "Quantity": 1 }], "Currencies": [] },
                    "Costs": { "Items": [], "Currencies": [] },
                    "AllowBulkPurchase": true,
                    "DefaultBuyLimit": -1,
                    "Requirements": [],
                    "DisplayRequirements": []
                },
                {
                    "Id": "BuyTrapB",
                    "DisplayName": "Buy Trap B",
                    "Subcategory": "MelvorBase:Tools",
                    "Provides": { "Items": [{ "Item": "MelvorBase:TrapB", "Quantity": 1 }], "Currencies": [] },
                    "Costs": { "Items": [], "Currencies": [] },
                    "AllowBulkPurchase": true,
                    "DefaultBuyLimit": -1,
                    "Requirements": [],
                    "DisplayRequirements": []
                },
                {
                    "Id": "BuyDemoted",
                    "DisplayName": "Buy Demoted",
                    "Subcategory": "MelvorBase:Tools",
                    "Provides": { "Items": [{ "Item": "MelvorBase:DemotedTrap", "Quantity": 1 }], "Currencies": [] },
                    "Costs": { "Items": [], "Currencies": [] },
                    "AllowBulkPurchase": true,
                    "DefaultBuyLimit": -1,
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "RanchingLand": [
                { "Id": "Land1", "DisplayName": "Land 1", "Costs": { "Items": [], "Currencies": [] } },
                { "Id": "Land2", "DisplayName": "Land 2", "Costs": { "Items": [], "Currencies": [] } },
                {
                    "Id": "ImpossibleLand",
                    "DisplayName": "Impossible Land",
                    "Costs": { "Items": [], "Currencies": [] },
                    "Requirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": {
                                "Component": { "Entity": "MelvorBase:Ranching", "Component": "Experience" },
                                "Level": 120,
                                "IsOr": false
                            }
                        }
                    ]
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Shop": {
                "Purchases": [
                    { "Id": "MelvorBase:BuyTrapA", "Priority": 0 },
                    { "Id": "MelvorBase:BuyTrapB", "Priority": 1 },
                    { "Id": "MelvorBase:BuyDemoted", "Priority": 2 }
                ]
            },
            "MelvorBase:Ranching": {
                "Land": [
                    { "Id": "MelvorBase:Land1", "Priority": 0 },
                    { "Id": "MelvorBase:ImpossibleLand", "Priority": 1 },
                    { "Id": "MelvorBase:Land1", "Priority": 2 },
                    { "Id": "MelvorBase:GhostLand", "Priority": 3 },
                    { "Id": "MelvorBase:Land2", "Priority": 4 }
                ]
            }
        }
    }"#;

    let catalog = load_catalog_from_str(fixture, "", HashMap::new()).expect("load fixture");
    assert!(!catalog.items.contains_key("MelvorBase:StrippedTrap"));
    assert_eq!(
        catalog.hunting_trap_order,
        vec![
            "MelvorBase:TrapB".to_string(),
            "MelvorBase:TrapA".to_string(),
        ],
        "hunting_trap_order must drop stripped/demoted traps and preserve last-definition order"
    );
    assert_eq!(
        catalog.ranching_land_order,
        vec![
            "MelvorBase:Land1".to_string(),
            "MelvorBase:Land2".to_string(),
        ],
        "ranching_land_order must drop impossible/missing lands and deduplicate"
    );
}

#[test]
fn r02_f2_statistic_inputs_collect_fails_closed_on_unknown_mastery_condition_and_scans_triggers_quests()
 {
    let mut catalog = GameCatalog::default();
    let wc = "MelvorBase:Woodcutting";
    catalog.skills.insert(
        wc.to_string(),
        Skill {
            id: wc.to_string(),
            display_name: "Woodcutting".to_string(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: Vec::new(),
        },
    );
    // Activity timer referenced only in mastery_guild_triggers and quest task goals/condition_goals
    catalog.mastery_guild_triggers.insert(
        "MelvorBase:TriggerTask".to_string(),
        serde_json::json!({ "Statistic": "MelvorBase:WoodcuttingTotalTimeSpent" }),
    );
    catalog.quests.insert(
        "MelvorBase:TimerQuest".to_string(),
        Quest {
            id: "MelvorBase:TimerQuest".to_string(),
            display_name: "Timer Quest".to_string(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "Step0".to_string(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "Task0".to_string(),
                    goals: vec![
                        serde_json::json!({ "Data": { "Statistic": "MelvorBase:WoodcuttingOnlineTimeSpent" } }),
                    ],
                    condition_goals: vec![
                        serde_json::json!({ "Data": { "Statistic": "MelvorBase:WoodcuttingOfflineTimeSpent" } }),
                    ],
                    cost_items: Vec::new(),
                    cost_currencies: Vec::new(),
                }],
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: Default::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let index = AcquisitionIndex::build(&catalog);
    let inputs = index
        .statistic_inputs
        .as_ref()
        .expect("clean catalog produces StatisticInputs");
    assert!(
        inputs.unreferenced_activity_timers.is_empty(),
        "triggers and quest goals/condition_goals must retain referenced activity clocks, got {:?}",
        inputs.unreferenced_activity_timers
    );

    // Unknown MasteryGuildTask ConditionGoal WITHOUT /Data/Statistic must fail closed (None)
    let mut unknown_cond_catalog = catalog.clone();
    unknown_cond_catalog.mastery_guild_tasks.insert(
        "MelvorBase:FutureTask".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:FutureTask".to_string(),
            skill_id: Some(wc.to_string()),
            category: String::new(),
            custom_description: None,
            goal: None,
            has_trigger_goal: false,
            linked_task: None,
            condition_goal: Some(serde_json::json!({
                "Type": "MelvorBase:FutureStatRule",
                "Data": { "Target": "MelvorBase:NormalLog", "Count": 10 }
            })),
        },
    );
    assert!(
        AcquisitionIndex::build(&unknown_cond_catalog)
            .statistic_inputs
            .is_none(),
        "unknown ConditionGoal lacking /Data/Statistic must fail closed"
    );

    // MasteryGuildTask with skill_id: None and a stat-referencing ConditionGoal must fail closed
    let mut orphan_stat_catalog = catalog.clone();
    orphan_stat_catalog.mastery_guild_tasks.insert(
        "MelvorBase:OrphanStatTask".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:OrphanStatTask".to_string(),
            skill_id: None,
            category: String::new(),
            custom_description: None,
            goal: None,
            has_trigger_goal: false,
            linked_task: None,
            condition_goal: Some(serde_json::json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Statistic": "MelvorBase:BankItemFound", "Item": "MelvorBase:NormalLog", "Value": 1 }
            })),
        },
    );
    assert!(
        AcquisitionIndex::build(&orphan_stat_catalog)
            .statistic_inputs
            .is_none(),
        "skill_id: None task with stat-referencing ConditionGoal must fail closed"
    );
}

#[test]
fn r02_f3_quest_visual_task_and_combat_effect_schema_validation_emits_warnings() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                {
                    "Id": "TestAmulet",
                    "DisplayName": "Test Amulet",
                    "Capabilities": {
                        "MelvorBase:Equipment": {
                            "Type": "MelvorBase:Neck",
                            "Bonuses": {
                                "Global": [],
                                "Component": [],
                                "CombatEffect": [
                                    {
                                        "Character": "Self",
                                        "Chance": 0.5,
                                        "Modifier": {},
                                        "Condition": { "Type": "MelvorBase:FutureCombatCond", "Data": {} },
                                        "Scaling": { "Type": "MelvorBase:FutureCombatScale", "Data": {} },
                                        "UnexpectedEffectKey": 42
                                    }
                                ]
                            }
                        }
                    }
                }
            ],
            "Quest": [
                {
                    "Id": "MalformedQuest",
                    "DisplayName": "Malformed Quest",
                    "VisualOnlyRequiredRequirements": {
                        "Conditions": "not-an-array",
                        "CustomConditions": []
                    },
                    "VisualOnlyRecommendedRequirements": {
                        "Conditions": [],
                        "CustomConditions": [],
                        "MysteryVisualKey": true
                    },
                    "Steps": [
                        {
                            "Id": "Step0",
                            "TasksInOrder": [
                                {
                                    "Id": "Task0",
                                    "Costs": {
                                        "Items": [{ "Item": "MelvorBase:TestAmulet", "Quantity": 10.5 }],
                                        "Currencies": []
                                    }
                                }
                            ]
                        }
                    ]
                }
            ]
        }
    }"#;

    let catalog = load_catalog_from_str(fixture, "", HashMap::new()).expect("load fixture");
    let warnings = &catalog.unmodeled_schema_warnings;

    assert!(
        warnings
            .iter()
            .any(|w| w.path.contains("VisualOnlyRequiredRequirements")),
        "malformed VisualOnlyRequiredRequirements.Conditions must warn, got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.path.contains("VisualOnlyRecommendedRequirements")
                && w.key == "MysteryVisualKey"),
        "unknown key on VisualOnlyRecommendedRequirements must warn, got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.path.contains("TasksInOrder[0].Costs")),
        "malformed float Quantity in QuestStepTask.Costs must warn, got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownField && w.key == "UnexpectedEffectKey"),
        "unknown key on CombatEffect must warn, got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownCondition
                && w.key == "MelvorBase:FutureCombatCond"),
        "unknown Condition on CombatEffect must warn, got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownScaling
                && w.key == "MelvorBase:FutureCombatScale"),
        "unknown Scaling on CombatEffect must warn, got {warnings:?}"
    );
    // Warnings present -> statistic_inputs must fail closed
    assert!(catalog.acquisition_index.statistic_inputs.is_none());
}

#[test]
fn r02_f4_skill_nav_options_qualify_entity_check_extras_and_preserve_display_requirements() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "LegacySkillNavigationOption": [
                {
                    "Id": "WoodcuttingNav",
                    "DisplayName": "Woodcutting",
                    "Entity": "Woodcutting",
                    "Requirements": [],
                    "DisplayRequirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": {
                                "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" },
                                "Level": 5,
                                "IsOr": false
                            }
                        }
                    ]
                }
            ],
            "SkillNavigationOption": [
                {
                    "Id": "WoodcuttingModernNav",
                    "DisplayName": "Woodcutting",
                    "Entity": "Woodcutting",
                    "UnknownModernNavField": 123,
                    "Requirements": [
                        {
                            "Type": "MelvorBase:FutureNavReq",
                            "Data": {}
                        }
                    ]
                },
                {
                    "Id": "NullEntityNav",
                    "DisplayName": "Null Entity",
                    "Entity": null,
                    "UnknownNullEntityField": true
                }
            ],
            "WoodcuttingRecipe": [
                {
                    "Id": "NormalTree",
                    "DisplayName": "Normal Tree",
                    "BaseExperience": 10.0,
                    "BaseInterval": 3000.0,
                    "BaseMaxHealth": 1,
                    "Product": { "Item": "MelvorBase:NormalLog", "Quantity": 1 },
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "Item": [
                { "Id": "NormalLog", "DisplayName": "Normal Log" }
            ]
        }
    }"#;

    let catalog = load_catalog_from_str(fixture, "", HashMap::new()).expect("load fixture");

    // Unqualified `Entity: "Woodcutting"` must be qualified to `"MelvorBase:Woodcutting"`.
    assert!(catalog.skills.contains_key("MelvorBase:Woodcutting"));
    assert!(!catalog.skills.contains_key("Woodcutting"));

    // DisplayRequirements from nav option must gate effective recipe requirements.
    let tree = &catalog.woodcutting_recipes["MelvorBase:NormalTree"];
    let eff = catalog.effective_woodcutting_recipe_requirements(tree);
    let mut profile = PlayerProfile::default();
    assert!(!requirements_met(&eff, &profile, &catalog));
    profile.set_skill_level("MelvorBase:Mining", 5);
    assert!(requirements_met(&eff, &profile, &catalog));

    // SkillNavigationOption extra fields & unknown requirements must be checked even when
    // LegacySkillNavigationOption already populated the skill, and when Entity is null.
    let warnings = &catalog.unmodeled_schema_warnings;
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownField && w.key == "UnknownModernNavField"),
        "SkillNavigationOption extra field must warn, got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownRequirement
                && w.key == "MelvorBase:FutureNavReq"),
        "SkillNavigationOption requirement must be parsed/validated, got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownField && w.key == "UnknownNullEntityField"),
        "null-entity SkillNavigationOption extra field must warn, got {warnings:?}"
    );
}

#[test]
fn r03_f1_reward_mode_enforces_skill_unlocks_and_eligible_recipes_and_handles_duplicate_rows() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Smithing".to_string(),
        Skill {
            id: "MelvorBase:Smithing".to_string(),
            display_name: "Smithing".to_string(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Mining".to_string(),
                    level: 2,
                },
            }],
        },
    );
    catalog.skills.insert(
        "MelvorBase:Beastcrafting".to_string(),
        Skill {
            id: "MelvorBase:Beastcrafting".to_string(),
            display_name: "Beastcrafting".to_string(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Hunting".to_string(),
                    level: 15,
                },
            }],
        },
    );

    for item_id in [
        "MelvorBase:AnvilCollectable",
        "MelvorBase:SimpleGift",
        "MelvorBase:DualTierGift",
        "MelvorBase:BronzeBar",
        "MelvorBase:BeastShield",
        "MelvorBase:HighBeastSword",
    ] {
        catalog
            .items
            .insert(item_id.to_string(), make_item(item_id));
    }

    // Smithing recipes: one allowed (Smithing Lv 1), one disallowed Quest category
    catalog.artisan_recipes.insert(
        "MelvorBase:BronzeBarRecipe".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:BronzeBarRecipe".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Bronze Bar".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:Bars".to_string()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            steps: 1,
            ingredients: Default::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:BronzeBar".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Smithing".to_string(),
                    level: 1,
                },
            }],
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );

    // Beastcrafting recipes: lowest allowed recipe is Lv 40 (despite reward min_level=1),
    // and a Lv 55 recipe in the second bracket of DualTierGift.
    catalog.artisan_recipes.insert(
        "MelvorBase:BeastShieldRecipe".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:BeastShieldRecipe".to_string(),
            skill_id: "MelvorBase:Beastcrafting".to_string(),
            display_name: "Beast Shield".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:BeastArmour".to_string()),
            subcategory: None,
            base_experience: 50.0,
            base_interval: 2000.0,
            steps: 1,
            ingredients: Default::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:BeastShield".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Beastcrafting".to_string(),
                    level: 40,
                },
            }],
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:HighBeastSwordRecipe".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:HighBeastSwordRecipe".to_string(),
            skill_id: "MelvorBase:Beastcrafting".to_string(),
            display_name: "High Beast Sword".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:BeastWeapons".to_string()),
            subcategory: None,
            base_experience: 80.0,
            base_interval: 2000.0,
            steps: 1,
            ingredients: Default::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:HighBeastSword".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Beastcrafting".to_string(),
                    level: 55,
                },
            }],
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );

    catalog.sacrificial_anvil_reward_modes.insert(
        "MelvorBase:SacrificialAnvil".to_string(),
        SacrificialAnvilRewardMode {
            id: "MelvorBase:SacrificialAnvil".to_string(),
            display_name: "Sacrificial Anvil".to_string(),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::AstrologyMajorNodeUnlocked {
                    major_node_id: "MelvorBase:IridanMajor1".to_string(),
                },
            }],
            bonus_xp_weight: 50.0,
            bonus_xp_multiplier: 1.1,
            bonus_sale_value_weight: 48.0,
            bonus_sale_value_multiplier: 1.1,
            collectable_weight: 2.0,
            collectables: vec![WeightedItemDrop {
                item_id: "MelvorBase:AnvilCollectable".to_string(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            allowed_categories: Vec::new(),
            disallowed_categories: vec!["MelvorBase:Quests".to_string()],
        },
    );

    catalog.astral_offerings_reward_modes.insert(
        "MelvorBase:AstralOfferings".to_string(),
        AstralOfferingsRewardMode {
            id: "MelvorBase:AstralOfferings".to_string(),
            display_name: "Astral Offerings".to_string(),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::AstrologyMajorNodeUnlocked {
                    major_node_id: "MelvorBase:CeedyrMajor4".to_string(),
                },
            }],
            rewards: vec![
                AstralOfferingsReward {
                    item_id: "MelvorBase:SimpleGift".to_string(),
                    quantity: 1,
                    min_level: 1,
                    max_level: 79,
                },
                // Two rows sharing DualTierGift: bracket 1..=20 has NO recipe, bracket 50..=60 has Lv 55 recipe.
                AstralOfferingsReward {
                    item_id: "MelvorBase:DualTierGift".to_string(),
                    quantity: 1,
                    min_level: 1,
                    max_level: 20,
                },
                AstralOfferingsReward {
                    item_id: "MelvorBase:DualTierGift".to_string(),
                    quantity: 2,
                    min_level: 50,
                    max_level: 60,
                },
            ],
            allowed_categories: vec![
                "MelvorBase:BeastWeapons".to_string(),
                "MelvorBase:BeastArmour".to_string(),
            ],
            disallowed_categories: Vec::new(),
        },
    );

    let index = AcquisitionIndex::build(&catalog);

    // 1. SacrificialAnvil locked when Mining < 2 (Smithing locked), unlocked at Mining >= 2 + IridanMajor1
    let mut profile = PlayerProfile::default();
    profile.unlock_astrology_major_node("MelvorBase:Iridan", "MelvorBase:IridanMajor1");
    assert!(
        !index
            .sources_for_item("MelvorBase:AnvilCollectable", &profile, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::RewardMode { .. })),
        "SacrificialAnvil must be locked while Smithing skill unlock (Mining Lv 2) is unmet"
    );
    profile.set_skill_level("MelvorBase:Mining", 2);
    assert!(
        index
            .sources_for_item("MelvorBase:AnvilCollectable", &profile, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::RewardMode { .. })),
        "SacrificialAnvil must unlock once Mining Lv 2 + IridanMajor1 are met"
    );

    // 2. AstralOfferings SimpleGift locked while Beastcrafting locked OR Beastcrafting < 40
    let mut bc = PlayerProfile::default();
    bc.unlock_astrology_major_node("MelvorBase:Ceedyr", "MelvorBase:CeedyrMajor4");
    bc.set_skill_level("MelvorBase:Beastcrafting", 40);
    assert!(
        !index
            .sources_for_item("MelvorBase:SimpleGift", &bc, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::RewardMode { .. })),
        "SimpleGift must be locked while Beastcrafting skill unlock (Hunting Lv 15) is unmet"
    );
    bc.set_skill_level("MelvorBase:Hunting", 15);
    bc.set_skill_level("MelvorBase:Beastcrafting", 10);
    assert!(
        !index
            .sources_for_item("MelvorBase:SimpleGift", &bc, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::RewardMode { .. })),
        "SimpleGift must be locked at Beastcrafting Lv 10 when lowest eligible recipe requires Lv 40"
    );
    bc.set_skill_level("MelvorBase:Beastcrafting", 40);
    assert!(
        index
            .sources_for_item("MelvorBase:SimpleGift", &bc, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::RewardMode { .. })),
        "SimpleGift must unlock at Hunting Lv 15 + Beastcrafting Lv 40 + CeedyrMajor4"
    );

    // 3. Duplicate rows for DualTierGift: locked at Lv 40, unlocks at Lv 55 via second row's bracket
    assert!(
        !index
            .sources_for_item("MelvorBase:DualTierGift", &bc, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::RewardMode { .. }))
    );
    bc.set_skill_level("MelvorBase:Beastcrafting", 55);
    assert!(
        index
            .sources_for_item("MelvorBase:DualTierGift", &bc, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::RewardMode { .. }))
    );
}

#[test]
fn r03_f2_exhausted_finite_shop_purchase_buy_limit_locks_source() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:BananaTreeSeed".to_string(),
        make_item("MelvorBase:BananaTreeSeed"),
    );
    catalog.items.insert(
        "MelvorBase:UnlimitedSeed".to_string(),
        make_item("MelvorBase:UnlimitedSeed"),
    );

    catalog.shop_purchases.insert(
        "MelvorBase:BananaTreeSeed".to_string(),
        ShopPurchase {
            id: "MelvorBase:BananaTreeSeed".to_string(),
            display_name: "Banana Tree Seed".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:Seeds".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:BananaTreeSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: Default::default(),
            allow_bulk_purchase: true,
            default_buy_limit: 50,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.shop_purchases.insert(
        "MelvorBase:UnlimitedSeed".to_string(),
        ShopPurchase {
            id: "MelvorBase:UnlimitedSeed".to_string(),
            display_name: "Unlimited Seed".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:Seeds".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:UnlimitedSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: Default::default(),
            allow_bulk_purchase: true,
            default_buy_limit: -1,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let index = AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();

    // Below buy limit (49/50) -> Unlocked
    profile.set_shop_purchase("MelvorBase:BananaTreeSeed", 49);
    assert!(
        index
            .sources_for_item("MelvorBase:BananaTreeSeed", &profile, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::ShopPurchase { .. })),
        "purchase below buy limit must remain unlocked"
    );

    // At buy limit (50/50) -> omitted when preview_locked=false, Locked(ShopBuyLimit) when true
    profile.set_shop_purchase("MelvorBase:BananaTreeSeed", 50);
    assert!(
        !index
            .sources_for_item("MelvorBase:BananaTreeSeed", &profile, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::ShopPurchase { .. })),
        "exhausted finite shop purchase must not appear unlocked"
    );
    let preview = index
        .sources_for_item("MelvorBase:BananaTreeSeed", &profile, true)
        .into_iter()
        .find(|s| matches!(s.kind, SourceKind::ShopPurchase { .. }))
        .expect("exhausted shop source visible in preview_locked=true");
    assert!(matches!(
        preview.status,
        RequirementStatus::Locked(ref unmet)
            if unmet.len() == 1
                && unmet[0].kind == "ShopBuyLimit"
                && unmet[0].required == Some(50.0)
                && unmet[0].current == Some(50.0)
    ));

    // Unlimited shop purchase (-1) remains unlocked at high purchase counts
    profile.set_shop_purchase("MelvorBase:UnlimitedSeed", 10_000);
    assert!(
        index
            .sources_for_item("MelvorBase:UnlimitedSeed", &profile, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::ShopPurchase { .. }))
    );
}

#[test]
fn r03_f4_value_statistic_astrology_totals_not_shadowed_by_stale_zero_or_nan() {
    let catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();

    // Simulate imported .sav populating 0.0, then user unlocking 4 major nodes via Profile UI
    profile.simple_statistics.insert(
        "MelvorBase:AstrologyTotalMajorNodesUnlocked".to_string(),
        0.0,
    );
    for idx in 1..=4 {
        profile.unlock_astrology_major_node("MelvorBase:Ceedyr", format!("MelvorBase:Major{idx}"));
    }

    let major_req = vec![Requirement {
        is_or: false,
        kind: RequirementKind::ValueStatistic {
            statistic_id: "MelvorBase:AstrologyTotalMajorNodesUnlocked".to_string(),
            value: 4.0,
        },
    }];
    assert!(evaluate_requirements(&major_req, &profile, &catalog).is_unlocked());
    assert!(requirements_met(&major_req, &profile, &catalog));

    // NaN simple_statistics entry must not shadow unlocked minor node count
    profile.simple_statistics.insert(
        "MelvorBase:AstrologyTotalMinorNodesUnlocked".to_string(),
        f64::NAN,
    );
    profile
        .astrology_constellations
        .entry("MelvorBase:Ceedyr".to_string())
        .or_default()
        .unlocked_minor_nodes = BTreeSet::from([
        "MelvorBase:Minor1".to_string(),
        "MelvorBase:Minor2".to_string(),
        "MelvorBase:Minor3".to_string(),
    ]);
    let minor_req = vec![Requirement {
        is_or: false,
        kind: RequirementKind::ValueStatistic {
            statistic_id: "MelvorBase:AstrologyTotalMinorNodesUnlocked".to_string(),
            value: 3.0,
        },
    }];
    assert!(evaluate_requirements(&minor_req, &profile, &catalog).is_unlocked());

    // Higher lifetime respec count in simple_statistics is still preserved
    profile.simple_statistics.insert(
        "MelvorBase:AstrologyTotalMajorNodesUnlocked".to_string(),
        10.0,
    );
    let lifetime_req = vec![Requirement {
        is_or: false,
        kind: RequirementKind::ValueStatistic {
            statistic_id: "MelvorBase:AstrologyTotalMajorNodesUnlocked".to_string(),
            value: 10.0,
        },
    }];
    assert!(evaluate_requirements(&lifetime_req, &profile, &catalog).is_unlocked());
}
