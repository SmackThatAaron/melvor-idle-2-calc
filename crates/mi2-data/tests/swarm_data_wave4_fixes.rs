use std::collections::{BTreeSet, HashMap};

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, PlayerProfile, ProfileError, load_profile, save_profile_atomic,
};
use mi2_data::raw::RawMelvorPackage;
use mi2_data::requirements::{
    Requirement, RequirementKind, RequirementLookup, evaluate_requirements_with_lookup,
};
use mi2_data::{
    AstrologyConstellation, AstrologyItemEvent, AstrologyTableEvent, CurrencyQty, GameCatalog,
    Item, ItemCapabilities, SchemaWarningKind, Skill, WeightedEventRef, load_catalog_from_str,
};
use tempfile::TempDir;

fn basic_item(id: &str) -> Item {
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

// =========================================================================
// Item 1: acquisition.rs (R03-F7)
// =========================================================================

#[test]
fn astrology_item_event_includes_level_scaling_quantity() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Astrology".into(),
        Skill {
            id: "MelvorBase:Astrology".into(),
            display_name: "Astrology".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    catalog.items.insert(
        "MelvorBase:Stardust".into(),
        basic_item("MelvorBase:Stardust"),
    );
    catalog.items.insert(
        "MelvorBase:ZeroBase".into(),
        basic_item("MelvorBase:ZeroBase"),
    );
    catalog.items.insert(
        "MelvorBase:NanScale".into(),
        basic_item("MelvorBase:NanScale"),
    );

    catalog.astrology_item_events.insert(
        "MelvorBase:EvScaled".into(),
        AstrologyItemEvent {
            id: "MelvorBase:EvScaled".into(),
            display_name: "Scaled Dust".into(),
            icon: String::new(),
            event_type: "MelvorBase:Sighting".into(),
            chance: 0.25,
            item_id: "MelvorBase:Stardust".into(),
            base_quantity: 2,
            level_scaling_quantity: 0.5,
            requirements: vec![],
        },
    );
    catalog.astrology_item_events.insert(
        "MelvorBase:EvZeroBase".into(),
        AstrologyItemEvent {
            id: "MelvorBase:EvZeroBase".into(),
            display_name: "Zero Base Dust".into(),
            icon: String::new(),
            event_type: "MelvorBase:Sighting".into(),
            chance: 1.0,
            item_id: "MelvorBase:ZeroBase".into(),
            base_quantity: 0,
            level_scaling_quantity: 0.5,
            requirements: vec![],
        },
    );
    catalog.astrology_item_events.insert(
        "MelvorBase:EvNanScale".into(),
        AstrologyItemEvent {
            id: "MelvorBase:EvNanScale".into(),
            display_name: "NaN Scale Dust".into(),
            icon: String::new(),
            event_type: "MelvorBase:Sighting".into(),
            chance: 0.5,
            item_id: "MelvorBase:NanScale".into(),
            base_quantity: 4,
            level_scaling_quantity: f64::NAN,
            requirements: vec![],
        },
    );

    let index = AcquisitionIndex::build(&catalog);

    // At Astrology level 1: trunc(1 * 0.5) = 0 -> avg qty 2.0 * 0.25 = 0.5
    let mut profile = PlayerProfile::default();
    let lv1 = index
        .sources_for_item("MelvorBase:Stardust", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:EvScaled")
        .expect("EvScaled source");
    assert!((lv1.expected_quantity_per_action.unwrap() - 0.5).abs() < 1e-9);

    // At Astrology level 20: trunc(20 * 0.5) = 10 -> Uniform(2..=12) avg 7.0 * 0.25 = 1.75
    profile.set_skill_level("MelvorBase:Astrology", 20);
    let lv20 = index
        .sources_for_item("MelvorBase:Stardust", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:EvScaled")
        .expect("EvScaled source at lv20");
    assert!((lv20.expected_quantity_per_action.unwrap() - 1.75).abs() < 1e-9);

    // base_quantity=0, level_scaling_quantity=0.5 at Lv 4: max_bonus=2 -> (0+0..=2).max(1)={1,1,2} -> avg 4/3
    profile.set_skill_level("MelvorBase:Astrology", 4);
    let zero_base = index
        .sources_for_item("MelvorBase:ZeroBase", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:EvZeroBase")
        .expect("EvZeroBase source");
    assert!((zero_base.expected_quantity_per_action.unwrap() - (4.0 / 3.0)).abs() < 1e-9);

    // NaN scaling is ignored cleanly -> 4.0 * 0.5 = 2.0
    let nan_src = index
        .sources_for_item("MelvorBase:NanScale", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:EvNanScale")
        .expect("EvNanScale source");
    assert!((nan_src.expected_quantity_per_action.unwrap() - 2.0).abs() < 1e-9);
}

#[test]
fn astrology_item_event_unconditional_route_and_skill_requirements_when_no_constellation() {
    let mut catalog = GameCatalog::default();
    // Gate Astrology skill itself on a quest so we verify skill_requirements propagation.
    catalog.skills.insert(
        "MelvorBase:Astrology".into(),
        Skill {
            id: "MelvorBase:Astrology".into(),
            display_name: "Astrology".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::QuestComplete {
                    quest_id: "MelvorBase:UnlockAstro".into(),
                },
            }],
        },
    );
    catalog.items.insert(
        "MelvorBase:MixedShard".into(),
        basic_item("MelvorBase:MixedShard"),
    );
    catalog.items.insert(
        "MelvorBase:AloneShard".into(),
        basic_item("MelvorBase:AloneShard"),
    );

    catalog.astrology_item_events.insert(
        "MelvorBase:EvMixed".into(),
        AstrologyItemEvent {
            id: "MelvorBase:EvMixed".into(),
            display_name: "Mixed Shard".into(),
            icon: String::new(),
            event_type: "MelvorBase:Sighting".into(),
            chance: 0.2,
            item_id: "MelvorBase:MixedShard".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );
    catalog.astrology_item_events.insert(
        "MelvorBase:EvStandalone".into(),
        AstrologyItemEvent {
            id: "MelvorBase:EvStandalone".into(),
            display_name: "Standalone Shard".into(),
            icon: String::new(),
            event_type: "MelvorBase:Sighting".into(),
            chance: 0.2,
            item_id: "MelvorBase:AloneShard".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );
    catalog.astrology_table_events.insert(
        "MelvorBase:GatedTable".into(),
        AstrologyTableEvent {
            id: "MelvorBase:GatedTable".into(),
            display_name: "Gated Table".into(),
            icon: String::new(),
            event_type: "MelvorBase:Table".into(),
            chance: 0.5,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Astrology".into(),
                    level: 60,
                },
            }],
            events: vec![WeightedEventRef {
                event_id: "MelvorBase:EvMixed".into(),
                weight: 1.0,
            }],
        },
    );
    // No constellations -> constellation_id is None for both global routes:
    // one gated (Lv 60 table), one unconditional (direct global event).
    catalog.astrology_global_events =
        vec!["MelvorBase:GatedTable".into(), "MelvorBase:EvMixed".into()];

    let index = AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();

    // Without UnlockAstro quest, BOTH EvMixed and EvStandalone must be locked by Astrology skill reqs.
    assert!(
        index
            .sources_for_item("MelvorBase:MixedShard", &profile, false)
            .iter()
            .all(|s| s.source_id != "gather:MelvorBase:Astrology:MelvorBase:EvMixed"),
        "EvMixed must enforce Astrology skill requirements when no constellation supplies them"
    );
    assert!(
        index
            .sources_for_item("MelvorBase:AloneShard", &profile, false)
            .iter()
            .all(|s| s.source_id != "gather:MelvorBase:Astrology:MelvorBase:EvStandalone"),
        "Standalone Astrology event must enforce Astrology skill requirements"
    );

    // Once UnlockAstro is complete (still Astrology Lv 1 < Lv 60!), EvMixed MUST be unlocked
    // via its unconditional route rather than blocked by the gated table route.
    profile
        .completed_quests
        .insert("MelvorBase:UnlockAstro".into());
    assert!(
        index
            .sources_for_item("MelvorBase:MixedShard", &profile, false)
            .iter()
            .any(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:EvMixed"),
        "EvMixed must unlock via its unconditional route at Astrology Lv 1"
    );
    assert!(
        index
            .sources_for_item("MelvorBase:AloneShard", &profile, false)
            .iter()
            .any(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:EvStandalone")
    );

    // With a constellation present, constellation group supplies Astrology skill requirements.
    catalog.astrology_constellations.insert(
        "MelvorBase:C1".into(),
        AstrologyConstellation {
            id: "MelvorBase:C1".into(),
            display_name: "C1".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 1,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec!["MelvorBase:EvMixed".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let idx_with_const = AcquisitionIndex::build(&catalog);
    let locked_profile = PlayerProfile::default();
    assert!(
        idx_with_const
            .sources_for_item("MelvorBase:MixedShard", &locked_profile, false)
            .iter()
            .all(|s| s.source_id != "gather:MelvorBase:Astrology:MelvorBase:EvMixed")
    );
    assert!(
        idx_with_const
            .sources_for_item("MelvorBase:MixedShard", &profile, false)
            .iter()
            .any(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:EvMixed")
    );
}

// =========================================================================
// Item 2: availability.rs (R03-F6)
// =========================================================================

#[test]
fn availability_filters_non_positive_chance_weight_quantity_consistently() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                { "Id": "BaseLog", "DisplayName": "Base Log" },
                { "Id": "CookGood", "DisplayName": "Cook Good" },
                { "Id": "CookZeroChance", "DisplayName": "Cook Zero Chance" },
                { "Id": "CookZeroQty", "DisplayName": "Cook Zero Qty" },
                { "Id": "HerbGood", "DisplayName": "Herb Good" },
                { "Id": "HerbZeroChance", "DisplayName": "Herb Zero Chance" },
                { "Id": "FmGood", "DisplayName": "FM Good" },
                { "Id": "FmZeroQty", "DisplayName": "FM Zero Qty" },
                { "Id": "FishZeroChance", "DisplayName": "Fish Zero Chance" },
                { "Id": "FishJunk", "DisplayName": "Fish Junk" },
                { "Id": "FishZeroWeight", "DisplayName": "Fish Zero Weight" },
                { "Id": "FishSpecialZero", "DisplayName": "Fish Special Zero" },
                { "Id": "HuntGood", "DisplayName": "Hunt Good" },
                { "Id": "HuntZeroChance", "DisplayName": "Hunt Zero Chance" },
                { "Id": "HuntRareZeroChance", "DisplayName": "Hunt Rare Zero Chance" },
                { "Id": "ThieveCommonZero", "DisplayName": "Thieve Common Zero" },
                { "Id": "ThieveRareZero", "DisplayName": "Thieve Rare Zero" },
                { "Id": "ThieveCompZeroWeight", "DisplayName": "Thieve Comp Zero Weight" },
                { "Id": "ThieveCompGood", "DisplayName": "Thieve Comp Good" },
                {
                    "Id": "LiveChest",
                    "DisplayName": "Live Chest",
                    "Capabilities": {
                        "MelvorBase:Openable": {
                            "AlwaysDrops": [
                                { "Item": "MelvorBase:OpenGood", "Quantity": 1 },
                                { "Item": "MelvorBase:OpenZeroQty", "Quantity": 0 }
                            ],
                            "DropTable": [
                                { "Item": "MelvorBase:OpenZeroWeight", "MinQuantity": 1, "MaxQuantity": 2, "Weight": 0.0 },
                                { "Item": "MelvorBase:OpenZeroMax", "MinQuantity": 0, "MaxQuantity": 0, "Weight": 10.0 }
                            ]
                        }
                    }
                },
                { "Id": "OpenGood", "DisplayName": "Open Good" },
                { "Id": "OpenZeroQty", "DisplayName": "Open Zero Qty" },
                { "Id": "OpenZeroWeight", "DisplayName": "Open Zero Weight" },
                { "Id": "OpenZeroMax", "DisplayName": "Open Zero Max" }
            ],
            "WoodcuttingRecipe": [
                {
                    "Id": "CutBase",
                    "DisplayName": "Cut Base",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "BaseMaxHealth": 1,
                    "Product": { "Item": "MelvorBase:BaseLog", "Quantity": 1 },
                    "RandomProductsPerCut": [
                        { "Item": "MelvorBase:LiveChest", "Quantity": 1, "Chance": 1.0 }
                    ]
                }
            ],
            "CookingRecipe": [
                {
                    "Id": "Cook1",
                    "DisplayName": "Cook 1",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "Difficulty": 1.0,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:BaseLog", "Quantity": 1 }] },
                    "Products": [
                        { "Item": "MelvorBase:CookGood", "Quantity": 1, "Chance": 1.0 },
                        { "Item": "MelvorBase:CookZeroChance", "Quantity": 1, "Chance": 0.0 },
                        { "Item": "MelvorBase:CookZeroQty", "Quantity": 0, "Chance": 1.0 }
                    ]
                }
            ],
            "HerbloreRecipe": [
                {
                    "Id": "Herb1",
                    "DisplayName": "Herb 1",
                    "BaseExperience": 10,
                    "BasePreparingInterval": 1000,
                    "BaseHeatingInterval": 1000,
                    "BaseStirringInterval": 1000,
                    "BaseBottlingInterval": 1000,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:BaseLog", "Quantity": 1 }] },
                    "Products": [
                        { "Item": "MelvorBase:HerbGood", "Quantity": 1, "Chance": 1.0 },
                        { "Item": "MelvorBase:HerbZeroChance", "Quantity": 1, "Chance": -0.5 }
                    ]
                }
            ],
            "FiremakingRecipe": [
                {
                    "Id": "Fm1",
                    "DisplayName": "FM 1",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:BaseLog", "Quantity": 1 }] },
                    "Products": [
                        { "Item": "MelvorBase:FmGood", "Quantity": 1, "Chance": 1.0 },
                        { "Item": "MelvorBase:FmZeroQty", "Quantity": 0, "Chance": 1.0 }
                    ]
                }
            ],
            "FishingLocation": [
                { "Id": "Pond", "DisplayName": "Pond" }
            ],
            "FishingRecipe": [
                {
                    "Id": "FishNoCatch",
                    "DisplayName": "Fish No Catch",
                    "Location": "MelvorBase:Pond",
                    "BaseExperience": 10,
                    "BaseMinInterval": 1000,
                    "BaseMaxInterval": 2000,
                    "FishChance": 0.0,
                    "JunkItem": "MelvorBase:FishJunk",
                    "RandomProducts": [
                        { "Item": "MelvorBase:FishZeroChance", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 10.0 }
                    ],
                    "SpecialProducts": [
                        { "Item": "MelvorBase:FishSpecialZero", "Quantity": 1, "Chance": 0.0 }
                    ]
                },
                {
                    "Id": "FishZeroW",
                    "DisplayName": "Fish Zero W",
                    "Location": "MelvorBase:Pond",
                    "BaseExperience": 10,
                    "BaseMinInterval": 1000,
                    "BaseMaxInterval": 2000,
                    "FishChance": 1.0,
                    "RandomProducts": [
                        { "Item": "MelvorBase:FishZeroWeight", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 0.0 }
                    ]
                }
            ],
            "HuntingLocation": [
                {
                    "Id": "Forest",
                    "DisplayName": "Forest",
                    "BaseSurveyInterval": 1000,
                    "BaseSurveyingExperience": 10,
                    "BaseInsightsChance": 0.5
                }
            ],
            "HuntingAnimalSpecies": [
                {
                    "Id": "RareSp",
                    "DisplayName": "Rare Sp",
                    "ExtraProducts": [
                        { "Item": "MelvorBase:HuntRareZeroChance", "Quantity": 1, "Chance": 1.0 }
                    ]
                }
            ],
            "HuntingAnimal": [
                {
                    "Id": "Deer",
                    "DisplayName": "Deer",
                    "Location": "MelvorBase:Forest",
                    "BaseExperience": 10,
                    "BaseJournalTrackingExperience": 1,
                    "BaseJournalTrappingExperience": 1,
                    "BaseMinTrackingSteps": 1,
                    "BaseMaxTrackingSteps": 1,
                    "BaseMinTrackInterval": 1000,
                    "BaseMaxTrackInterval": 1000,
                    "BaseMinTrapInterval": 1000,
                    "BaseMaxTrapInterval": 1000,
                    "BaseTrackSuccessChance": 1.0,
                    "BaseTrapSuccessChance": 1.0,
                    "BaseRareSpeciesChance": 0.0,
                    "RareSpecies": [{ "Species": "MelvorBase:RareSp", "Weight": 10.0 }],
                    "Products": [
                        { "Item": "MelvorBase:HuntGood", "Quantity": 1, "Chance": 1.0 },
                        { "Item": "MelvorBase:HuntZeroChance", "Quantity": 1, "Chance": 0.0 }
                    ]
                }
            ],
            "ThievingLocation": [
                { "Id": "Town", "DisplayName": "Town" }
            ],
            "ThievingRecipe": [
                {
                    "Id": "Pick1",
                    "DisplayName": "Pick 1",
                    "Category": "MelvorBase:Town",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "Stages": 1,
                    "Damage": 1,
                    "Perception": 1.0,
                    "BaseCurrencyLootChance": 0.0,
                    "BaseCommonLootChance": 0.0,
                    "CommonDropTable": [
                        { "Item": "MelvorBase:ThieveCommonZero", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 10.0 }
                    ],
                    "BaseRareLootChance": 0.0,
                    "RareDropTable": [
                        { "Item": "MelvorBase:ThieveRareZero", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 10.0 }
                    ],
                    "CompletionDropTable": [
                        { "Item": "MelvorBase:ThieveCompZeroWeight", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 0.0 },
                        { "Item": "MelvorBase:ThieveCompGood", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 5.0 }
                    ]
                }
            ]
        },
        "EntityConfig": {}
    }"#;

    let catalog = load_catalog_from_str(fixture, "", HashMap::new()).expect("load fixture");

    for kept in [
        "MelvorBase:BaseLog",
        "MelvorBase:CookGood",
        "MelvorBase:HerbGood",
        "MelvorBase:FmGood",
        "MelvorBase:FishJunk",
        "MelvorBase:HuntGood",
        // Positive-weight Thieving common/rare table drops stay reachable even when base loot
        // chance is 0.0 because player gear/potions/modifiers can raise loot chance above 0.
        "MelvorBase:ThieveCommonZero",
        "MelvorBase:ThieveRareZero",
        "MelvorBase:ThieveCompGood",
        "MelvorBase:LiveChest",
        "MelvorBase:OpenGood",
    ] {
        assert!(
            catalog.items.contains_key(kept),
            "expected reachable item `{kept}` to survive"
        );
    }

    for stripped in [
        "MelvorBase:CookZeroChance",
        "MelvorBase:CookZeroQty",
        "MelvorBase:HerbZeroChance",
        "MelvorBase:FmZeroQty",
        "MelvorBase:FishZeroChance",
        "MelvorBase:FishZeroWeight",
        "MelvorBase:FishSpecialZero",
        "MelvorBase:HuntZeroChance",
        "MelvorBase:HuntRareZeroChance",
        "MelvorBase:ThieveCompZeroWeight",
        "MelvorBase:OpenZeroQty",
        "MelvorBase:OpenZeroWeight",
        "MelvorBase:OpenZeroMax",
    ] {
        assert!(
            !catalog.items.contains_key(stripped),
            "expected zero chance/weight/qty item `{stripped}` to be stripped"
        );
    }
}

#[test]
fn availability_gates_mining_stone_essence_firemaking_events_and_reward_modes_on_live_recipes() {
    // 1. No compatible live recipes -> stone/essence, firemaking event, anvil, astral items all stripped.
    let no_recipes_fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                { "Id": "StoneItem", "DisplayName": "Stone" },
                { "Id": "EssenceItem", "DisplayName": "Essence" },
                { "Id": "FmEvReward", "DisplayName": "FM Ev Reward" },
                { "Id": "AnvilLoot", "DisplayName": "Anvil Loot" },
                { "Id": "AstralLoot", "DisplayName": "Astral Loot" }
            ],
            "FiremakingEvent": [
                {
                    "Id": "Ev1",
                    "DisplayName": "Ev 1",
                    "Chance": 0.5,
                    "Category": "MelvorBase:CatA",
                    "Reward": { "Item": "MelvorBase:FmEvReward", "Quantity": 1 }
                }
            ],
            "SacrificialAnvilRewardMode": [
                {
                    "Id": "Anvil1",
                    "DisplayName": "Anvil 1",
                    "BonusXpWeight": 1.0,
                    "BonusXpMultiplier": 1.0,
                    "BonusSaleValueWeight": 1.0,
                    "BonusSaleValueMultiplier": 1.0,
                    "CollectableWeight": 1.0,
                    "AllowedCategories": ["MelvorBase:SmithCatA"],
                    "Collectables": [
                        { "Item": "MelvorBase:AnvilLoot", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 10.0 }
                    ]
                }
            ],
            "AstralOfferingsRewardMode": [
                {
                    "Id": "Astral1",
                    "DisplayName": "Astral 1",
                    "AllowedCategories": ["MelvorBase:BeastCatA"],
                    "Rewards": [
                        { "Item": "MelvorBase:AstralLoot", "Quantity": 1, "MinLevel": 10, "MaxLevel": 20 }
                    ]
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Mining": {
                "StoneItems": [{ "Id": "MelvorBase:StoneItem", "Priority": 0 }],
                "EssenceItems": [{ "Id": "MelvorBase:EssenceItem", "Priority": 0 }]
            }
        }
    }"#;
    let empty_cat =
        load_catalog_from_str(no_recipes_fixture, "", HashMap::new()).expect("load no-recipe");
    for id in [
        "MelvorBase:StoneItem",
        "MelvorBase:EssenceItem",
        "MelvorBase:FmEvReward",
        "MelvorBase:AnvilLoot",
        "MelvorBase:AstralLoot",
    ] {
        assert!(
            !empty_cat.items.contains_key(id),
            "`{id}` must be stripped when no compatible live recipe exists"
        );
    }

    // 2. With compatible live recipes (and one incompatible Astral level band) -> compatible kept, incompatible stripped.
    let with_recipes_fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                { "Id": "Ore", "DisplayName": "Ore" },
                { "Id": "StoneItem", "DisplayName": "Stone" },
                { "Id": "EssenceItem", "DisplayName": "Essence" },
                { "Id": "FmEvReward", "DisplayName": "FM Ev Reward" },
                { "Id": "FmEvWrongCat", "DisplayName": "FM Ev Wrong Cat" },
                { "Id": "AnvilLoot", "DisplayName": "Anvil Loot" },
                { "Id": "AnvilZeroWeight", "DisplayName": "Anvil Zero Weight" },
                { "Id": "AstralGood", "DisplayName": "Astral Good" },
                { "Id": "AstralOutOfBand", "DisplayName": "Astral Out Of Band" }
            ],
            "MiningRecipe": [
                {
                    "Id": "Mine1",
                    "DisplayName": "Mine 1",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "BaseProductChance": 1.0,
                    "Product": { "Item": "MelvorBase:Ore", "Quantity": 1 }
                }
            ],
            "FiremakingRecipe": [
                {
                    "Id": "Burn1",
                    "DisplayName": "Burn 1",
                    "Category": "MelvorBase:CatA",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:Ore", "Quantity": 1 }] }
                }
            ],
            "FiremakingEvent": [
                {
                    "Id": "EvGood",
                    "DisplayName": "Ev Good",
                    "Chance": 0.5,
                    "Category": "MelvorBase:CatA",
                    "Reward": { "Item": "MelvorBase:FmEvReward", "Quantity": 1 }
                },
                {
                    "Id": "EvWrongCat",
                    "DisplayName": "Ev Wrong Cat",
                    "Chance": 0.5,
                    "Category": "MelvorBase:CatB",
                    "Reward": { "Item": "MelvorBase:FmEvWrongCat", "Quantity": 1 }
                }
            ],
            "ArtisanRecipe": [
                {
                    "Id": "Smith1",
                    "DisplayName": "Smith 1",
                    "Category": "MelvorBase:SmithCatA",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "Steps": 1,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:Ore", "Quantity": 1 }] }
                },
                {
                    "Id": "Beast1",
                    "DisplayName": "Beast 1",
                    "Category": "MelvorBase:BeastCatA",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "Steps": 1,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:Ore", "Quantity": 1 }] },
                    "Requirements": [
                        { "Type": "MelvorBase:Level", "Data": { "Component": { "Entity": "MelvorBase:Beastcrafting", "Component": "Experience" }, "Level": 15, "IsOr": false } }
                    ]
                }
            ],
            "SacrificialAnvilRewardMode": [
                {
                    "Id": "AnvilGood",
                    "DisplayName": "Anvil Good",
                    "BonusXpWeight": 1.0,
                    "BonusXpMultiplier": 1.0,
                    "BonusSaleValueWeight": 1.0,
                    "BonusSaleValueMultiplier": 1.0,
                    "CollectableWeight": 1.0,
                    "AllowedCategories": ["MelvorBase:SmithCatA"],
                    "Collectables": [
                        { "Item": "MelvorBase:AnvilLoot", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 10.0 }
                    ]
                },
                {
                    "Id": "AnvilZero",
                    "DisplayName": "Anvil Zero",
                    "BonusXpWeight": 1.0,
                    "BonusXpMultiplier": 1.0,
                    "BonusSaleValueWeight": 1.0,
                    "BonusSaleValueMultiplier": 1.0,
                    "CollectableWeight": 0.0,
                    "AllowedCategories": ["MelvorBase:SmithCatA"],
                    "Collectables": [
                        { "Item": "MelvorBase:AnvilZeroWeight", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 10.0 }
                    ]
                }
            ],
            "AstralOfferingsRewardMode": [
                {
                    "Id": "Astral1",
                    "DisplayName": "Astral 1",
                    "AllowedCategories": ["MelvorBase:BeastCatA"],
                    "Rewards": [
                        { "Item": "MelvorBase:AstralGood", "Quantity": 1, "MinLevel": 10, "MaxLevel": 20 },
                        { "Item": "MelvorBase:AstralOutOfBand", "Quantity": 1, "MinLevel": 50, "MaxLevel": 60 }
                    ]
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Mining": {
                "Recipes": [{ "Id": "MelvorBase:Mine1", "Priority": 0 }],
                "StoneItems": [{ "Id": "MelvorBase:StoneItem", "Priority": 0 }],
                "EssenceItems": [{ "Id": "MelvorBase:EssenceItem", "Priority": 0 }]
            },
            "MelvorBase:Smithing": {
                "Recipes": [{ "Id": "MelvorBase:Smith1", "Priority": 0 }]
            },
            "MelvorBase:Beastcrafting": {
                "Recipes": [{ "Id": "MelvorBase:Beast1", "Priority": 0 }]
            }
        }
    }"#;
    let live_cat =
        load_catalog_from_str(with_recipes_fixture, "", HashMap::new()).expect("load with-recipe");
    for kept in [
        "MelvorBase:StoneItem",
        "MelvorBase:EssenceItem",
        "MelvorBase:FmEvReward",
        "MelvorBase:AnvilLoot",
        "MelvorBase:AstralGood",
    ] {
        assert!(live_cat.items.contains_key(kept), "`{kept}` must be kept");
    }
    for stripped in [
        "MelvorBase:FmEvWrongCat",
        "MelvorBase:AnvilZeroWeight",
        "MelvorBase:AstralOutOfBand",
    ] {
        assert!(
            !live_cat.items.contains_key(stripped),
            "`{stripped}` must be stripped"
        );
    }
}

#[test]
fn availability_prunes_stripped_items_from_costs_eats_and_treats() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                { "Id": "LiveItem", "DisplayName": "Live Item" },
                { "Id": "GhostItem", "DisplayName": "Ghost Item" }
            ],
            "WoodcuttingRecipe": [
                {
                    "Id": "CutLive",
                    "DisplayName": "Cut Live",
                    "BaseExperience": 10,
                    "BaseInterval": 2000,
                    "BaseMaxHealth": 1,
                    "Product": { "Item": "MelvorBase:LiveItem", "Quantity": 1 }
                }
            ],
            "AgilityObstacle": [
                {
                    "Id": "Obs1",
                    "DisplayName": "Obs 1",
                    "BaseInterval": 1000,
                    "Difficulty": 1.0,
                    "Damage": 0.0,
                    "ShortcutCosts": {
                        "Items": [
                            { "Item": "MelvorBase:LiveItem", "Quantity": 1 },
                            { "Item": "MelvorBase:GhostItem", "Quantity": 2 }
                        ]
                    }
                }
            ],
            "FarmingCategory": [
                { "Id": "Allotment", "DisplayName": "Allotment" }
            ],
            "FarmingPlot": [
                {
                    "Id": "Plot1",
                    "DisplayName": "Plot 1",
                    "Category": "MelvorBase:Allotment",
                    "Costs": {
                        "Items": [
                            { "Item": "MelvorBase:LiveItem", "Quantity": 1 },
                            { "Item": "MelvorBase:GhostItem", "Quantity": 3 }
                        ]
                    }
                }
            ],
            "FarmingRecipe": [
                {
                    "Id": "Crop1",
                    "DisplayName": "Crop 1",
                    "Category": "MelvorBase:Allotment",
                    "BaseExperience": 10,
                    "BaseInterval": 5000,
                    "Product": { "Item": "MelvorBase:LiveItem", "Quantity": 1 },
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:LiveItem", "Quantity": 1 }] },
                    "AutomationCosts": {
                        "Items": [
                            { "Item": "MelvorBase:LiveItem", "Quantity": 1 },
                            { "Item": "MelvorBase:GhostItem", "Quantity": 4 }
                        ]
                    }
                }
            ],
            "RanchingLand": [
                {
                    "Id": "Land1",
                    "DisplayName": "Land 1",
                    "Costs": {
                        "Items": [
                            { "Item": "MelvorBase:LiveItem", "Quantity": 1 },
                            { "Item": "MelvorBase:GhostItem", "Quantity": 5 }
                        ]
                    }
                }
            ],
            "RanchingEnclosure": [
                {
                    "Id": "Enc1",
                    "DisplayName": "Enc 1",
                    "AnimalLimit": 2,
                    "Costs": {
                        "Items": [
                            { "Item": "MelvorBase:LiveItem", "Quantity": 1 },
                            { "Item": "MelvorBase:GhostItem", "Quantity": 6 }
                        ]
                    }
                }
            ],
            "RanchingEnclosureUpgrade": [
                {
                    "Id": "Up1",
                    "DisplayName": "Up 1",
                    "Costs": {
                        "Items": [
                            { "Item": "MelvorBase:LiveItem", "Quantity": 1 },
                            { "Item": "MelvorBase:GhostItem", "Quantity": 7 }
                        ]
                    }
                }
            ],
            "RanchingAnimal": [
                {
                    "Id": "Cow",
                    "DisplayName": "Cow",
                    "BaseExperience": 10,
                    "BaseVariantInterval": 1000,
                    "LifespanInterval": 10000,
                    "ProductInterval": 2000,
                    "PurchaseCosts": { "Items": [{ "Item": "MelvorBase:LiveItem", "Quantity": 1 }] },
                    "Products": [{ "Item": "MelvorBase:LiveItem", "Quantity": 1 }],
                    "Eats": [
                        { "Item": "MelvorBase:LiveItem", "Quantity": 1 },
                        { "Item": "MelvorBase:GhostItem", "Quantity": 2 }
                    ],
                    "Treats": [
                        { "Item": "MelvorBase:LiveItem", "Quantity": 1, "Satisfaction": 10.0 },
                        { "Item": "MelvorBase:GhostItem", "Quantity": 1, "Satisfaction": 20.0 }
                    ]
                }
            ]
        },
        "EntityConfig": {}
    }"#;

    let cat = load_catalog_from_str(fixture, "", HashMap::new()).expect("load prune fixture");
    assert!(cat.items.contains_key("MelvorBase:LiveItem"));
    assert!(!cat.items.contains_key("MelvorBase:GhostItem"));

    let obs_items = &cat.agility_obstacles["MelvorBase:Obs1"]
        .shortcut_costs
        .as_ref()
        .unwrap()
        .items;
    assert_eq!(obs_items.len(), 1);
    assert_eq!(obs_items[0].item_id, "MelvorBase:LiveItem");

    let plot_items = &cat.farming_plots["MelvorBase:Plot1"].costs.items;
    assert_eq!(plot_items.len(), 1);
    assert_eq!(plot_items[0].item_id, "MelvorBase:LiveItem");

    let auto_items = &cat.farming_recipes["MelvorBase:Crop1"]
        .automation_costs
        .items;
    assert_eq!(auto_items.len(), 1);
    assert_eq!(auto_items[0].item_id, "MelvorBase:LiveItem");

    let land_items = &cat.ranching_lands["MelvorBase:Land1"].costs.items;
    assert_eq!(land_items.len(), 1);
    assert_eq!(land_items[0].item_id, "MelvorBase:LiveItem");

    let enc_items = &cat.ranching_enclosures["MelvorBase:Enc1"].costs.items;
    assert_eq!(enc_items.len(), 1);
    assert_eq!(enc_items[0].item_id, "MelvorBase:LiveItem");

    let up_items = &cat.ranching_enclosure_upgrades["MelvorBase:Up1"]
        .costs
        .items;
    assert_eq!(up_items.len(), 1);
    assert_eq!(up_items[0].item_id, "MelvorBase:LiveItem");

    let cow = &cat.ranching_animals["MelvorBase:Cow"];
    assert_eq!(cow.eats.len(), 1);
    assert_eq!(cow.eats[0].item_id, "MelvorBase:LiveItem");
    assert_eq!(cow.treats.len(), 1);
    assert_eq!(cow.treats[0].item_id, "MelvorBase:LiveItem");
}

// =========================================================================
// Item 3: lib.rs (R02-F5)
// =========================================================================

#[test]
fn quest_rewards_sum_duplicate_currencies_and_duplicate_pet_clears_stale_trigger() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "SkillNavigationOption": [
                {
                    "Id": "MiningNav",
                    "DisplayName": "Mining",
                    "Entity": "MelvorBase:Mining"
                }
            ],
            "Quest": [
                {
                    "Id": "MultiCurr",
                    "DisplayName": "Multi Currency Quest",
                    "Rewards": {
                        "Currencies": [
                            { "Currency": "MelvorBase:GoldPieces", "Quantity": 100 },
                            { "Currency": "MelvorBase:SlayerCoins", "Quantity": 50 },
                            { "Currency": "MelvorBase:GoldPieces", "Quantity": 250 }
                        ],
                        "Currency": [
                            { "Currency": "MelvorBase:GoldPieces", "Quantity": 100 },
                            { "Currency": "MelvorBase:SlayerCoins", "Quantity": 25 }
                        ]
                    }
                }
            ],
            "Pet": [
                {
                    "Id": "DupPet",
                    "DisplayName": "Dup Pet v1",
                    "Goal": {
                        "Type": "MelvorBase:SimpleExperienceGainGoal",
                        "Data": {
                            "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" },
                            "Experience": 1000
                        }
                    },
                    "Trigger": {
                        "Type": "MelvorBase:SimpleExperienceGainTrigger",
                        "Data": {
                            "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" },
                            "ChancePerXP": 0.0001
                        }
                    }
                },
                {
                    "Id": "DupPet",
                    "DisplayName": "Dup Pet v2 (no trigger)",
                    "Goal": null,
                    "Trigger": null
                }
            ]
        },
        "EntityConfig": {}
    }"#;

    let cat = load_catalog_from_str(fixture, "", HashMap::new()).expect("load quest/pet fixture");
    let q = &cat.quests["MelvorBase:MultiCurr"];
    assert_eq!(q.rewards.currencies.len(), 2);
    assert_eq!(q.rewards.currencies[0].currency_id, "MelvorBase:GoldPieces");
    assert_eq!(q.rewards.currencies[0].quantity, 450);
    assert_eq!(
        q.rewards.currencies[1].currency_id,
        "MelvorBase:SlayerCoins"
    );
    assert_eq!(q.rewards.currencies[1].quantity, 75);

    assert_eq!(
        cat.pets["MelvorBase:DupPet"].display_name,
        "Dup Pet v2 (no trigger)"
    );
    assert!(
        !cat.pet_xp_triggers.contains_key("MelvorBase:DupPet"),
        "duplicate pet ID without trigger must clear stale pet_xp_triggers entry"
    );
}

#[test]
fn record_extra_fields_wired_into_typed_data_level_ratio_damage_xp_and_component() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                {
                    "Id": "Gear1",
                    "DisplayName": "Gear 1",
                    "Capabilities": {
                        "MelvorBase:Equipment": {
                            "Type": "MelvorBase:Ring",
                            "ConsumesOn": [{ "Type": "MelvorBase:Attack", "Data": {}, "ExtraEquip": 1 }]
                        },
                        "MelvorBase:Toolbelt": {
                            "FitsInSlot": "MelvorBase:ToolSlot",
                            "ConsumesOn": [{ "Type": "MelvorBase:Action", "Data": {}, "ExtraTool": 2 }]
                        }
                    }
                }
            ],
            "AstrologyBonusesEvent": [
                {
                    "Id": "AstroEv1",
                    "DisplayName": "Astro Ev 1",
                    "EventType": "MelvorBase:Bonus",
                    "Chance": 0.1,
                    "ConsumesOn": [{ "Type": "MelvorBase:Action", "Data": {}, "ExtraAstro": 3 }]
                }
            ],
            "CombatStyle": [
                {
                    "Id": "Melee",
                    "DisplayName": "Melee",
                    "MaxHitpointsLevel": "MelvorBase:Hitpoints",
                    "MaxWardStat": "MelvorBase:Ward",
                    "ArmourStat": "MelvorBase:Armour",
                    "LifestealStat": "MelvorBase:Lifesteal",
                    "AttackIntervalStat": "MelvorBase:Interval",
                    "AccuracyRatingLevels": [{ "Level": "MelvorBase:Attack", "Ratio": 1.0, "ExtraAccRatio": 4 }],
                    "EvasionLevels": [{ "Level": "MelvorBase:Defence", "Ratio": 1.0, "ExtraEvaRatio": 5 }],
                    "MaxHitFormula": { "Type": "MelvorBase:Standard", "Data": {}, "ExtraMaxHit": 6 },
                    "CombatLevelRatios": [{ "Level": "MelvorBase:Attack", "Ratio": 0.5, "ExtraClRatio": 7 }]
                }
            ],
            "AttackStance": [
                {
                    "Id": "Stance1",
                    "DisplayName": "Stance 1",
                    "CombatStyle": "MelvorBase:Melee",
                    "EvasionStat": "MelvorBase:Eva",
                    "AccuracyStat": "MelvorBase:Acc",
                    "ExperienceGain": [
                        {
                            "Component": { "Entity": "MelvorBase:Attack", "Component": "Experience", "ExtraComp": 8 },
                            "ExperiencePerDamage": 4.0,
                            "ExtraGain": 9
                        }
                    ]
                }
            ],
            "Prayer": [
                {
                    "Id": "Prayer1",
                    "DisplayName": "Prayer 1",
                    "FitsInSlot": "MelvorBase:SlotA",
                    "Cost": { "Currency": "MelvorBase:PrayerPoints", "Quantity": 1 },
                    "ConsumesOn": { "Type": "MelvorBase:Attack", "Data": {}, "ExtraPrayer": 10 }
                }
            ],
            "RareBonusesEvent": [
                {
                    "Id": "Rare1",
                    "DisplayName": "Rare 1",
                    "EventType": "MelvorBase:Aurora",
                    "Chance": 0.1,
                    "ConsumesOn": [{ "Type": "MelvorBase:Action", "Data": {}, "ExtraRare": 11 }]
                }
            ]
        },
        "EntityConfig": {}
    }"#;

    let cat =
        load_catalog_from_str(fixture, "", HashMap::new()).expect("load extra-fields fixture");
    let unknown_keys: BTreeSet<&str> = cat
        .unmodeled_schema_warnings
        .iter()
        .filter(|w| w.kind == SchemaWarningKind::UnknownField)
        .map(|w| w.key.as_str())
        .collect();

    for expected_key in [
        "ExtraEquip",
        "ExtraTool",
        "ExtraAstro",
        "ExtraAccRatio",
        "ExtraEvaRatio",
        "ExtraMaxHit",
        "ExtraClRatio",
        "ExtraComp",
        "ExtraGain",
        "ExtraPrayer",
        "ExtraRare",
    ] {
        assert!(
            unknown_keys.contains(expected_key),
            "expected UnknownField warning for `{expected_key}`, got {unknown_keys:?}"
        );
    }
}

// =========================================================================
// Item 4: raw.rs (R02-F6)
// =========================================================================

#[test]
fn raw_nested_structs_accept_explicit_null_values() {
    let null_objects_pkg: RawMelvorPackage =
        serde_json::from_str(r#"{ "Namespace": "MelvorBase", "Objects": null }"#)
            .expect("RawMelvorPackage.Objects = null must deserialize to default");
    assert!(null_objects_pkg.objects.item.is_empty());

    let null_fields_json = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                {
                    "Id": "Food1",
                    "DisplayName": "Food 1",
                    "Capabilities": {
                        "MelvorBase:Food": {
                            "BaseHealing": 10,
                            "Bonuses": { "Component": null, "Modifiers": null }
                        }
                    }
                }
            ],
            "EquipmentSetBonus": [
                {
                    "Id": "Set1",
                    "DisplayName": "Set 1",
                    "Bonuses": [{ "ItemCount": 2, "Modifiers": null }]
                }
            ],
            "ItemUpgrade": [
                {
                    "Id": "Up1",
                    "UpgradedItem": "MelvorBase:Food1",
                    "Costs": null,
                    "QuantityPerUpgrade": null
                }
            ],
            "ArtisanRecipe": [
                { "Id": "A1", "DisplayName": "A1", "BaseExperience": 1, "BaseInterval": 1000, "Steps": 1, "Ingredients": null }
            ],
            "CookingRecipe": [
                { "Id": "C1", "DisplayName": "C1", "BaseExperience": 1, "BaseInterval": 1000, "Difficulty": 1.0, "Ingredients": null }
            ],
            "HerbloreRecipe": [
                {
                    "Id": "H1", "DisplayName": "H1", "BaseExperience": 1,
                    "BasePreparingInterval": 1000, "BaseHeatingInterval": 1000,
                    "BaseStirringInterval": 1000, "BaseBottlingInterval": 1000,
                    "Ingredients": null
                }
            ],
            "FiremakingRecipe": [
                { "Id": "F1", "DisplayName": "F1", "BaseExperience": 1, "BaseInterval": 1000, "Ingredients": null }
            ],
            "FarmingPlot": [
                { "Id": "P1", "DisplayName": "P1", "Category": "Cat", "Costs": null }
            ],
            "FarmingRecipe": [
                {
                    "Id": "FR1", "DisplayName": "FR1", "Category": "Cat",
                    "BaseExperience": 1, "BaseInterval": 1000,
                    "Product": { "Item": "MelvorBase:Food1", "Quantity": 1 },
                    "Ingredients": null,
                    "AutomationCosts": null
                }
            ],
            "GrainMillRecipe": [
                {
                    "Id": "GM1", "DisplayName": "GM1", "BaseExperience": 1,
                    "Product": { "Item": "MelvorBase:Food1", "Quantity": 1 },
                    "Ingredients": null
                }
            ],
            "RanchingLand": [
                { "Id": "RL1", "DisplayName": "RL1", "Costs": null }
            ],
            "RanchingEnclosure": [
                { "Id": "RE1", "DisplayName": "RE1", "AnimalLimit": 1, "Costs": null }
            ],
            "RanchingEnclosureUpgrade": [
                { "Id": "REU1", "DisplayName": "REU1", "Costs": null }
            ],
            "RanchingAnimal": [
                {
                    "Id": "RA1", "DisplayName": "RA1", "BaseExperience": 1,
                    "PurchaseCosts": null,
                    "BaseVariantInterval": 1000, "LifespanInterval": 1000, "ProductInterval": 1000
                }
            ],
            "ShopPurchase": [
                { "Id": "SP1", "DisplayName": "SP1", "Subcategory": "Sub", "Provides": null, "Costs": null }
            ],
            "Quest": [
                { "Id": "Q1", "DisplayName": "Q1", "Rewards": null }
            ],
            "MasteryGuildBonus": [
                { "Id": "MGB1", "DisplayName": "MGB1", "Rewards": null }
            ],
            "Enemy": [
                { "Id": "E1", "DisplayName": "E1", "Stats": null, "Drops": null }
            ],
            "Dungeon": [
                { "Id": "D1", "DisplayName": "D1", "Category": "Cat", "Rewards": null }
            ],
            "CombatPassive": [
                { "Id": "CP1", "DisplayName": "CP1", "Modifiers": null }
            ],
            "MagicSpell": [
                { "Id": "MS1", "DisplayName": "MS1", "Book": "B", "Element": "El", "Stats": null }
            ]
        },
        "EntityConfig": {}
    }"#;

    let pkg: RawMelvorPackage =
        serde_json::from_str(null_fields_json).expect("all nested null fields must deserialize");
    assert_eq!(pkg.objects.item_upgrade[0].quantity_per_upgrade, 1);

    let cat = load_catalog_from_str(null_fields_json, "", HashMap::new())
        .expect("full catalog load with explicit nulls must succeed");
    assert!(cat.combat_passives.contains_key("MelvorBase:CP1"));
    assert!(cat.magic_spells.contains_key("MelvorBase:MS1"));
}

// =========================================================================
// Item 5: profile.rs
// =========================================================================

#[test]
fn currency_statistic_normalizes_gp_and_gold_pieces_aliases() {
    let mut profile = PlayerProfile::default();
    profile.currency_statistics.insert(
        "MelvorBase:CurrencyGained".into(),
        HashMap::from([("MelvorBase:GP".into(), 1234.0)]),
    );
    assert_eq!(
        profile.currency_statistic("MelvorBase:CurrencyGained", "MelvorBase:GoldPieces"),
        1234.0
    );
    assert_eq!(
        profile.currency_statistic("MelvorBase:CurrencyGained", "MelvorBase:GP"),
        1234.0
    );

    profile.currency_statistics.insert(
        "MelvorBase:CurrencySpent".into(),
        HashMap::from([("MelvorBase:GoldPieces".into(), 567.0)]),
    );
    assert_eq!(
        profile.currency_statistic("MelvorBase:CurrencySpent", "MelvorBase:GP"),
        567.0
    );
    assert_eq!(
        profile.currency_statistic("MelvorBase:CurrencySpent", "MelvorBase:GoldPieces"),
        567.0
    );
    assert_eq!(
        profile.currency_statistic("MelvorBase:CurrencySpent", "MelvorBase:SlayerCoins"),
        0.0
    );
}

#[test]
fn load_profile_validates_timings() {
    let dir = TempDir::new().expect("tempdir");

    let mut valid = PlayerProfile {
        id: "ok_profile".into(),
        offline_cap_hours: Some(24.0),
        afk_schedule: AfkSchedule::SingleWindow {
            hours: 8.0,
            offline_cap_hours: Some(24.0),
        },
        ..PlayerProfile::default()
    };
    valid.farming.manual_checkin_lag_hours = 0.25;
    valid.ranching.manual_checkin_lag_hours = 0.5;
    save_profile_atomic(dir.path(), &valid).expect("save valid profile");
    let loaded = load_profile(dir.path(), "ok_profile").expect("load valid profile");
    assert_eq!(loaded.offline_cap_hours, Some(24.0));

    // Write hand-corrupted profiles with invalid timings directly to disk and verify load_profile rejects them.
    type ProfileMutator = fn(&mut PlayerProfile);
    let cases: [(&str, ProfileMutator); 7] = [
        ("bad_cap_zero", |p: &mut PlayerProfile| {
            p.offline_cap_hours = Some(0.0);
        }),
        ("bad_cap_neg", |p: &mut PlayerProfile| {
            p.offline_cap_hours = Some(-4.0);
        }),
        ("bad_afk_single", |p: &mut PlayerProfile| {
            p.afk_schedule = AfkSchedule::SingleWindow {
                hours: 0.0,
                offline_cap_hours: None,
            };
        }),
        ("bad_afk_empty", |p: &mut PlayerProfile| {
            p.afk_schedule = AfkSchedule::Repeating(vec![]);
        }),
        ("bad_afk_overflow", |p: &mut PlayerProfile| {
            p.afk_schedule = AfkSchedule::Repeating(vec![1e308, 1e308]);
        }),
        ("bad_farm_lag", |p: &mut PlayerProfile| {
            p.farming.manual_checkin_lag_hours = -1.0;
        }),
        ("bad_ranch_lag", |p: &mut PlayerProfile| {
            p.ranching.manual_checkin_lag_hours = -0.25;
        }),
    ];

    for (id, mutate) in cases {
        let mut bad = PlayerProfile {
            id: id.into(),
            ..PlayerProfile::default()
        };
        mutate(&mut bad);
        let json = serde_json::to_vec_pretty(&bad).expect("serialize bad profile");
        std::fs::write(dir.path().join(format!("{id}.json")), json).expect("write bad json");
        let res = load_profile(dir.path(), id);
        assert!(
            matches!(res, Err(ProfileError::InvalidSchedule(_))),
            "expected InvalidSchedule for `{id}`, got {res:?}"
        );
    }
}

// =========================================================================
// Item 6: requirements.rs (R03-F5)
// =========================================================================

#[test]
fn mastery_rank_enforces_skill_id_and_eliminates_none_vs_some_empty_asymmetry() {
    let mut lookup = RequirementLookup::default();
    lookup.mastery_rank_thresholds.insert(
        "MelvorBase:WcRank0".into(),
        ("MelvorBase:Woodcutting".into(), 0.0),
    );
    lookup.mastery_rank_thresholds.insert(
        "MelvorBase:MineRank0".into(),
        ("MelvorBase:Mining".into(), 0.0),
    );
    lookup.mastery_rank_thresholds.insert(
        "MelvorBase:MineRank25".into(),
        ("MelvorBase:Mining".into(), 25.0),
    );
    // Intentionally leave `lookup.zero_pct_mastery_rank_ids` empty to verify no None vs Some(empty) asymmetry.
    assert!(lookup.zero_pct_mastery_rank_ids.is_empty());

    let profile_none = PlayerProfile::default();
    let mut profile_some_empty = PlayerProfile::default();
    profile_some_empty
        .mastery_guild_ranks
        .insert("MelvorBase:Woodcutting".into(), BTreeSet::new());

    let wc_zero_req = [Requirement {
        is_or: false,
        kind: RequirementKind::MasteryGuildRank {
            skill_id: "MelvorBase:Woodcutting".into(),
            rank_id: "MelvorBase:WcRank0".into(),
        },
    }];
    assert!(evaluate_requirements_with_lookup(&wc_zero_req, &profile_none, &lookup).is_unlocked());
    assert!(
        evaluate_requirements_with_lookup(&wc_zero_req, &profile_some_empty, &lookup).is_unlocked()
    );

    // Cross-skill rank ID (Mining rank checked under Woodcutting) must NEVER pass, even at 0%.
    let cross_skill_zero = [Requirement {
        is_or: false,
        kind: RequirementKind::MasteryGuildRank {
            skill_id: "MelvorBase:Woodcutting".into(),
            rank_id: "MelvorBase:MineRank0".into(),
        },
    }];
    assert!(
        !evaluate_requirements_with_lookup(&cross_skill_zero, &profile_none, &lookup).is_unlocked()
    );
    assert!(
        !evaluate_requirements_with_lookup(&cross_skill_zero, &profile_some_empty, &lookup)
            .is_unlocked()
    );

    // Even if a profile mistakenly inserts a Mining rank under Woodcutting, req_skill == skill_id still rejects it.
    let mut polluted = PlayerProfile::default();
    polluted.mastery_guild_ranks.insert(
        "MelvorBase:Woodcutting".into(),
        BTreeSet::from(["MelvorBase:MineRank25".into()]),
    );
    let cross_skill_25 = [Requirement {
        is_or: false,
        kind: RequirementKind::MasteryGuildRank {
            skill_id: "MelvorBase:Woodcutting".into(),
            rank_id: "MelvorBase:MineRank25".into(),
        },
    }];
    assert!(!evaluate_requirements_with_lookup(&cross_skill_25, &polluted, &lookup).is_unlocked());
}
