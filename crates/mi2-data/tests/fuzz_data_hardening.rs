use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Instant;

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::PlayerProfile;
use mi2_data::raw::RawTypedData;
use mi2_data::requirements::{
    RequirementKind, RequirementStatus, evaluate_requirements, parse_requirements,
};
use mi2_data::{
    AstrologyConstellation, AstrologyItemEvent, AstrologyTableEvent, ChanceItemQty,
    CombatStatsBlock, CurrencyQty, DropPool, DropTable, Enemy, GameCatalog, HuntingAnimal,
    HuntingAnimalSpecies, Item, ItemCapabilities, ItemRange, MasteryGuildRank, Skill,
    WeightedEventRef, WeightedItemDrop, WeightedSpeciesRef, load_catalog_from_str,
};
use proptest::prelude::*;
use serde_json::json;

fn basic_item(id: &str) -> Item {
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

fn req_type_strategy() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("MelvorBase:Level".to_string()),
        Just("MelvorBase:ShopPurchase".to_string()),
        Just("MelvorBase:QuestComplete".to_string()),
        Just("MelvorBase:QuestStepActive".to_string()),
        Just("MelvorBase:QuestTaskGoalActive".to_string()),
        Just("MelvorBase:MasteryGuildRank".to_string()),
        Just("MelvorBase:AstrologyMinorNodeUnlockCount".to_string()),
        Just("MelvorBase:AstrologyMajorNodeUnlockCount".to_string()),
        Just("MelvorBase:AgilityTechniqueLevel".to_string()),
        Just("MelvorBase:AgilityNumTechniquesLevel".to_string()),
        Just("MelvorBase:HuntingMaxLevelAnimals".to_string()),
        Just("MelvorBase:EquipmentItemEquipped".to_string()),
        Just("MelvorBase:ToolbeltItemEquipped".to_string()),
        Just("MelvorBase:ItemStatistic".to_string()),
        Just("MelvorBase:DemoLocked".to_string()),
        ".{0,32}",
    ]
}

fn json_leaf_strategy() -> impl Strategy<Value = serde_json::Value> {
    prop_oneof![
        Just(serde_json::Value::Null),
        any::<bool>().prop_map(serde_json::Value::Bool),
        any::<i64>().prop_map(|v| json!(v)),
        any::<u64>().prop_map(|v| json!(v)),
        any::<f64>().prop_map(|v| serde_json::Number::from_f64(v)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null)),
        ".{0,24}".prop_map(serde_json::Value::String),
    ]
}

fn raw_typed_data_strategy() -> impl Strategy<Value = RawTypedData> {
    (
        req_type_strategy(),
        proptest::collection::btree_map(
            prop_oneof![
                Just("Skill".to_string()),
                Just("Level".to_string()),
                Just("Amount".to_string()),
                Just("Count".to_string()),
                Just("Step".to_string()),
                Just("Task".to_string()),
                Just("Quest".to_string()),
                Just("Goal".to_string()),
                Just("Item".to_string()),
                Just("Value".to_string()),
                Just("IsOr".to_string()),
                "[A-Za-z]{1,12}",
            ],
            json_leaf_strategy(),
            0..=6,
        ),
    )
        .prop_map(|(kind, fields)| {
            let mut obj = serde_json::Map::new();
            for (k, v) in fields {
                obj.insert(k, v);
            }
            RawTypedData {
                kind,
                data: serde_json::Value::Object(obj),
                extra: HashMap::new(),
            }
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn fuzz_load_catalog_from_str_never_panics(
        body in ".{0,512}",
        wrap_package in any::<bool>(),
    ) {
        let json_str = if wrap_package {
            format!(r#"{{"Namespace":"MelvorBase","Objects":{body}}}"#)
        } else {
            body
        };
        let _ = load_catalog_from_str(&json_str, "", HashMap::new());
    }

    #[test]
    fn fuzz_parse_and_evaluate_requirements_never_panic(
        raw_reqs in proptest::collection::vec(raw_typed_data_strategy(), 0..=8),
    ) {
        let mut warnings = Vec::new();
        let parsed = parse_requirements(&raw_reqs, "Fuzz", &mut warnings);
        let profile = PlayerProfile::default();
        let catalog = GameCatalog::default();
        let _ = evaluate_requirements(&parsed, &profile, &catalog);
    }
}

#[test]
fn ironsteel_platebody_chance_gt_1_clamped_to_1_synthetic_and_live() {
    // 1. Always-run synthetic MelvorBase.json fixture mirroring live `"Chance": 2`.
    let synthetic_json = json!({
        "Namespace": "MelvorBase",
        "EntityConfig": {
            "MelvorBase:Smithing": {
                "Recipes": [{"Id": "MelvorBase:IronsteelPlatebody"}]
            }
        },
        "Objects": {
            "Item": [
                {
                    "Id": "IronsteelPlatebody",
                    "DisplayName": "Ironsteel Platebody"
                }
            ],
            "ArtisanRecipe": [
                {
                    "Id": "IronsteelPlatebody",
                    "DisplayName": "Ironsteel Platebody",
                    "BaseExperience": 100.0,
                    "BaseInterval": 2000.0,
                    "Steps": 1,
                    "Products": [
                        {
                            "Item": "MelvorBase:IronsteelPlatebody",
                            "Quantity": 1,
                            "Chance": 2
                        }
                    ]
                }
            ]
        }
    })
    .to_string();

    let synth_catalog =
        load_catalog_from_str(&synthetic_json, "", HashMap::new()).expect("load synthetic catalog");
    let profile = PlayerProfile::default();
    let synth_sources = synth_catalog.acquisition_index.sources_for_item(
        "MelvorBase:IronsteelPlatebody",
        &profile,
        true,
    );
    let synth_recipe = synth_sources
        .iter()
        .find(|s| {
            matches!(
                &s.kind,
                SourceKind::Recipe { recipe_id, .. } if recipe_id == "MelvorBase:IronsteelPlatebody"
            )
        })
        .expect("synthetic IronsteelPlatebody recipe source present");
    assert_eq!(
        synth_recipe.expected_quantity_per_action,
        Some(1.0),
        "Chance: 2 must clamp to 1.0, never 2.0"
    );

    // 2. Also verify against live MelvorBase.json when available via MI2_BASE_JSON or cache dir.
    let live_path = std::env::var("MI2_BASE_JSON")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| PathBuf::from(h).join(".cache/melvor-idle-2-calc/MelvorBase.json"))
                .filter(|p| p.is_file())
        });
    if let Some(path) = live_path {
        let raw_text = std::fs::read_to_string(&path).expect("read live MelvorBase.json");
        let live_catalog =
            load_catalog_from_str(&raw_text, "", HashMap::new()).expect("load live catalog");
        let live_sources = live_catalog.acquisition_index.sources_for_item(
            "MelvorBase:IronsteelPlatebody",
            &profile,
            true,
        );
        let live_recipe = live_sources
            .iter()
            .find(|s| {
                matches!(
                    &s.kind,
                    SourceKind::Recipe { recipe_id, .. }
                        if recipe_id == "MelvorBase:IronsteelPlatebody"
                )
            })
            .expect("live IronsteelPlatebody recipe source present");
        assert_eq!(
            live_recipe.expected_quantity_per_action,
            Some(1.0),
            "live IronsteelPlatebody expected_quantity_per_action must be clamped to 1.0"
        );
    }
}

#[test]
fn astrology_30_node_diamond_dag_terminates_fast() {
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

    let leaf_id = "MelvorBase:AstroLeaf".to_string();
    catalog.astrology_item_events.insert(
        leaf_id.clone(),
        AstrologyItemEvent {
            id: leaf_id.clone(),
            display_name: "Leaf Dust".into(),
            icon: String::new(),
            event_type: "Item".into(),
            chance: 1.0,
            item_id: "MelvorBase:Stardust".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );

    // 30-node diamond DAG (`node[i]` fans out to `node[i+1]` and `node[i+2]`, >800,000 naive paths).
    for i in 0..30usize {
        let id = format!("MelvorBase:AstroNode{i}");
        let children = if i < 28 {
            vec![
                WeightedEventRef {
                    event_id: format!("MelvorBase:AstroNode{}", i + 1),
                    weight: 1.0,
                },
                WeightedEventRef {
                    event_id: format!("MelvorBase:AstroNode{}", i + 2),
                    weight: 1.0,
                },
            ]
        } else if i == 28 {
            vec![
                WeightedEventRef {
                    event_id: "MelvorBase:AstroNode29".into(),
                    weight: 1.0,
                },
                WeightedEventRef {
                    event_id: leaf_id.clone(),
                    weight: 1.0,
                },
            ]
        } else {
            vec![WeightedEventRef {
                event_id: leaf_id.clone(),
                weight: 1.0,
            }]
        };
        catalog.astrology_table_events.insert(
            id.clone(),
            AstrologyTableEvent {
                id,
                display_name: format!("Node {i}"),
                icon: String::new(),
                event_type: "Table".into(),
                chance: 1.0,
                requirements: vec![],
                events: children,
            },
        );
    }

    catalog.astrology_constellations.insert(
        "MelvorBase:DiamondSky".into(),
        AstrologyConstellation {
            id: "MelvorBase:DiamondSky".into(),
            display_name: "Diamond Sky".into(),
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
            events: vec!["MelvorBase:AstroNode0".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    let started = Instant::now();
    let index = AcquisitionIndex::build(&catalog);
    let elapsed = started.elapsed();
    assert!(
        elapsed.as_secs() < 5,
        "30-node Astrology diamond DAG must terminate quickly, took {elapsed:?}"
    );

    let sources = index.sources_for_item("MelvorBase:Stardust", &PlayerProfile::default(), true);
    let src = sources
        .iter()
        .find(|s| {
            matches!(
                &s.kind,
                SourceKind::Gathering { recipe_id, .. } if recipe_id == "MelvorBase:AstroLeaf"
            )
        })
        .expect("bounded DAG traversal must still record Stardust source");
    let qty = src
        .expected_quantity_per_action
        .expect("finite expected quantity");
    assert!(qty.is_finite() && qty > 0.0 && qty <= 1.0, "got qty={qty}");
}

#[test]
fn large_drop_quantities_do_not_overflow_and_negative_weights_ignored() {
    let mut catalog = GameCatalog::default();
    for id in [
        "MelvorBase:HugeFixedDrop",
        "MelvorBase:HugeMaxDrop",
        "MelvorBase:ValidDrop",
        "MelvorBase:NegativeWeightDrop",
        "MelvorBase:NanWeightDrop",
    ] {
        catalog.items.insert(id.into(), basic_item(id));
    }

    catalog.enemies.insert(
        "MelvorBase:ExtremeMob".into(),
        Enemy {
            id: "MelvorBase:ExtremeMob".into(),
            display_name: "Extreme Mob".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
            stats: CombatStatsBlock::default(),
            damage_type: None,
            element: None,
            stances: vec![],
            drops: DropPool {
                fixed_items: vec![
                    ItemRange {
                        item_id: "MelvorBase:HugeFixedDrop".into(),
                        min_quantity: 5_000_000_000_000_000_000,
                        max_quantity: 5_000_000_000_000_000_000,
                    },
                    ItemRange {
                        item_id: "MelvorBase:HugeMaxDrop".into(),
                        min_quantity: i64::MAX,
                        max_quantity: i64::MAX,
                    },
                ],
                item_tables: vec![DropTable {
                    chance: 1.0,
                    table: vec![
                        WeightedItemDrop {
                            item_id: "MelvorBase:NegativeWeightDrop".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: -100.0,
                        },
                        WeightedItemDrop {
                            item_id: "MelvorBase:NanWeightDrop".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: f64::NAN,
                        },
                        WeightedItemDrop {
                            item_id: "MelvorBase:ValidDrop".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 10.0,
                        },
                    ],
                }],
                fixed_currencies: vec![],
            },
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );

    let index = AcquisitionIndex::build(&catalog);
    let profile = PlayerProfile::default();

    let huge_fixed = index
        .sources_for_item("MelvorBase:HugeFixedDrop", &profile, true)
        .into_iter()
        .next()
        .and_then(|s| s.expected_quantity_per_action)
        .expect("HugeFixedDrop source");
    assert!(
        huge_fixed.is_finite() && huge_fixed > 4.9e18,
        "5e18 + 5e18 must not overflow i64 to negative; got {huge_fixed}"
    );

    let huge_max = index
        .sources_for_item("MelvorBase:HugeMaxDrop", &profile, true)
        .into_iter()
        .next()
        .and_then(|s| s.expected_quantity_per_action)
        .expect("HugeMaxDrop source");
    assert!(
        huge_max.is_finite() && huge_max > 9.0e18,
        "i64::MAX + i64::MAX must not overflow i64; got {huge_max}"
    );

    let valid_qty = index
        .sources_for_item("MelvorBase:ValidDrop", &profile, true)
        .into_iter()
        .next()
        .and_then(|s| s.expected_quantity_per_action)
        .expect("ValidDrop source");
    assert!(
        (valid_qty - 1.0).abs() < 1e-9,
        "negative and NaN weights must be ignored so ValidDrop has 100% share; got {valid_qty}"
    );

    assert!(
        index
            .sources_for_item("MelvorBase:NegativeWeightDrop", &profile, true)
            .into_iter()
            .all(|s| s.kind == SourceKind::UseBankStock),
        "negative-weight drop must be ignored"
    );
    assert!(
        index
            .sources_for_item("MelvorBase:NanWeightDrop", &profile, true)
            .into_iter()
            .all(|s| s.kind == SourceKind::UseBankStock),
        "NaN-weight drop must be ignored"
    );
}

#[test]
fn u32_field_saturates_large_parses_float_and_quest_step_u32_max_formats_cleanly() {
    let raw = vec![
        RawTypedData {
            kind: "MelvorBase:Level".into(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Woodcutting" },
                "Level": 5_000_000_000u64,
            }),
            extra: HashMap::new(),
        },
        RawTypedData {
            kind: "MelvorBase:Level".into(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Mining" },
                "Level": 100.0,
            }),
            extra: HashMap::new(),
        },
        RawTypedData {
            kind: "MelvorBase:QuestStepActive".into(),
            data: json!({
                "Quest": "MelvorBase:Q1",
                "Step": u32::MAX,
                "Task": u32::MAX,
            }),
            extra: HashMap::new(),
        },
        RawTypedData {
            kind: "MelvorBase:QuestTaskGoalActive".into(),
            data: json!({
                "Quest": "MelvorBase:Q1",
                "Step": u32::MAX,
                "Task": u32::MAX,
                "GoalId": "MelvorBase:G1",
            }),
            extra: HashMap::new(),
        },
    ];

    let mut warnings = Vec::new();
    let parsed = parse_requirements(&raw, "HardeningTest", &mut warnings);
    assert_eq!(parsed.len(), 4);

    assert_eq!(
        parsed[0].kind,
        RequirementKind::Level {
            skill_id: "MelvorBase:Woodcutting".into(),
            level: u32::MAX,
        },
        "5_000_000_000 must saturate to u32::MAX"
    );
    assert_eq!(
        parsed[1].kind,
        RequirementKind::Level {
            skill_id: "MelvorBase:Mining".into(),
            level: 100,
        },
        "float 100.0 must parse cleanly to u32 100"
    );

    let profile = PlayerProfile::default();
    let catalog = GameCatalog::default();
    let status = evaluate_requirements(&parsed[2..], &profile, &catalog);
    match status {
        RequirementStatus::Locked(unmet) => {
            assert_eq!(unmet.len(), 2);
            for u in &unmet {
                assert!(
                    u.description.contains("4294967296"),
                    "u32::MAX + 1 must format via u64 without overflow; got `{}`",
                    u.description
                );
            }
        }
        RequirementStatus::Unlocked => panic!("expected Locked status for unmet quest steps"),
    }
}

#[test]
fn zero_negative_nan_weights_skipped_in_astro_and_hunting_rare_species() {
    let mut catalog = GameCatalog::default();
    for id in [
        "MelvorBase:AstroBlockedDrop",
        "MelvorBase:HuntBlockedDrop",
        "MelvorBase:HuntValidDrop",
    ] {
        catalog.items.insert(id.into(), basic_item(id));
    }
    catalog.astrology_item_events.insert(
        "MelvorBase:AstroZeroLeaf".into(),
        AstrologyItemEvent {
            id: "MelvorBase:AstroZeroLeaf".into(),
            display_name: "Zero Leaf".into(),
            icon: String::new(),
            event_type: "Item".into(),
            chance: 1.0,
            item_id: "MelvorBase:AstroBlockedDrop".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );
    catalog.astrology_table_events.insert(
        "MelvorBase:AstroRoot".into(),
        AstrologyTableEvent {
            id: "MelvorBase:AstroRoot".into(),
            display_name: "Root".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 1.0,
            requirements: vec![],
            events: vec![
                WeightedEventRef {
                    event_id: "MelvorBase:AstroZeroLeaf".into(),
                    weight: 0.0,
                },
                WeightedEventRef {
                    event_id: "MelvorBase:AstroZeroLeaf".into(),
                    weight: -5.0,
                },
                WeightedEventRef {
                    event_id: "MelvorBase:AstroZeroLeaf".into(),
                    weight: f64::NAN,
                },
            ],
        },
    );
    catalog.astrology_constellations.insert(
        "MelvorBase:ZeroSky".into(),
        AstrologyConstellation {
            id: "MelvorBase:ZeroSky".into(),
            display_name: "Zero Sky".into(),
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
            events: vec!["MelvorBase:AstroRoot".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    catalog.astrology_table_events.insert(
        "MelvorBase:AstroValidRoot".into(),
        AstrologyTableEvent {
            id: "MelvorBase:AstroValidRoot".into(),
            display_name: "Valid Root".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 1.0,
            requirements: vec![],
            events: vec![WeightedEventRef {
                event_id: "MelvorBase:AstroZeroLeaf".into(),
                weight: 10.0,
            }],
        },
    );
    catalog.astrology_constellations.insert(
        "MelvorBase:ValidSky".into(),
        AstrologyConstellation {
            id: "MelvorBase:ValidSky".into(),
            display_name: "Valid Sky".into(),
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
            events: vec!["MelvorBase:AstroValidRoot".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: parse_requirements(
                &[RawTypedData {
                    kind: "MelvorBase:Level".into(),
                    data: json!({
                        "Component": { "Entity": "MelvorBase:Woodcutting" },
                        "Level": 99,
                    }),
                    extra: HashMap::new(),
                }],
                "AstroHardening",
                &mut Vec::new(),
            ),
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    catalog.hunting_animal_species.insert(
        "MelvorBase:ZeroSpecies".into(),
        HuntingAnimalSpecies {
            id: "MelvorBase:ZeroSpecies".into(),
            display_name: "Zero Species".into(),
            icon: String::new(),
            extra_products: vec![ChanceItemQty {
                item_id: "MelvorBase:HuntBlockedDrop".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
        },
    );
    catalog.hunting_animal_species.insert(
        "MelvorBase:ValidSpecies".into(),
        HuntingAnimalSpecies {
            id: "MelvorBase:ValidSpecies".into(),
            display_name: "Valid Species".into(),
            icon: String::new(),
            extra_products: vec![ChanceItemQty {
                item_id: "MelvorBase:HuntValidDrop".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
        },
    );
    catalog.hunting_animals.insert(
        "MelvorBase:TestPrey".into(),
        HuntingAnimal {
            id: "MelvorBase:TestPrey".into(),
            display_name: "Test Prey".into(),
            icon: String::new(),
            location: String::new(),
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
            rare_species: vec![
                WeightedSpeciesRef {
                    species_id: "MelvorBase:ZeroSpecies".into(),
                    weight: 0.0,
                },
                WeightedSpeciesRef {
                    species_id: "MelvorBase:ZeroSpecies".into(),
                    weight: -1.0,
                },
                WeightedSpeciesRef {
                    species_id: "MelvorBase:ZeroSpecies".into(),
                    weight: f64::NAN,
                },
                WeightedSpeciesRef {
                    species_id: "MelvorBase:ValidSpecies".into(),
                    weight: 10.0,
                },
            ],
            base_rare_species_chance: 0.5,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let index = AcquisitionIndex::build(&catalog);
    let profile = PlayerProfile::default();
    let astro_sources = index.sources_for_item("MelvorBase:AstroBlockedDrop", &profile, true);
    let astro_ev = astro_sources
        .iter()
        .find(|s| matches!(&s.kind, SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Astrology"))
        .expect("astrology event source present");
    assert!(
        !astro_ev.status.is_unlocked(),
        "zero/negative/NaN-weight Astrology rows must not add unlocked Zero Sky to any_of_requirement_groups; got status={:?}",
        astro_ev.status
    );
    let mut unlocked_profile = PlayerProfile::default();
    unlocked_profile.set_skill_level("MelvorBase:Woodcutting", 99);
    let astro_ev_unlocked = index
        .sources_for_item("MelvorBase:AstroBlockedDrop", &unlocked_profile, true)
        .into_iter()
        .find(|s| matches!(&s.kind, SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Astrology"))
        .expect("astrology event source present when unlocked");
    assert!(
        astro_ev_unlocked.status.is_unlocked(),
        "positive-weight Valid Sky route must unlock once Woodcutting 99 is met"
    );
    assert!(
        index
            .sources_for_item("MelvorBase:HuntBlockedDrop", &profile, true)
            .into_iter()
            .all(|s| s.kind == SourceKind::UseBankStock),
        "zero/negative/NaN-weight Hunting rare species must be skipped"
    );
    assert!(
        index
            .sources_for_item("MelvorBase:HuntValidDrop", &profile, true)
            .into_iter()
            .any(|s| matches!(s.kind, SourceKind::Gathering { .. })),
        "positive-weight Hunting rare species must remain indexed"
    );
}

#[test]
fn mastery_guild_rank_requirement_rejects_negative_and_non_finite_thresholds() {
    let mut catalog = GameCatalog::default();
    let skill = "MelvorBase:Woodcutting";
    for (id, pct) in [
        ("r_zero", 0.0),
        ("r_finite_low", 10.0),
        ("r_neg", -0.5),
        ("r_neg_inf", f64::NEG_INFINITY),
        ("r_nan", f64::NAN),
        ("r_inf", f64::INFINITY),
    ] {
        catalog.mastery_guild_ranks.insert(
            id.into(),
            MasteryGuildRank {
                id: id.into(),
                skill_id: Some(skill.into()),
                display_name: id.into(),
                point_percent_required: pct,
            },
        );
    }
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let empty = PlayerProfile::default();
    let mut with_finite = PlayerProfile::default();
    with_finite
        .mastery_guild_ranks
        .entry(skill.into())
        .or_default()
        .insert("r_finite_low".into());

    for bad_id in ["r_neg", "r_neg_inf", "r_nan", "r_inf"] {
        let mut warnings = Vec::new();
        let reqs = parse_requirements(
            &[RawTypedData {
                kind: "MelvorBase:MasteryGuildRank".into(),
                data: json!({
                    "Component": { "Entity": skill },
                    "Rank": bad_id,
                }),
                extra: HashMap::new(),
            }],
            "MasteryHardening",
            &mut warnings,
        );
        assert_eq!(reqs.len(), 1);
        assert!(
            !evaluate_requirements(&reqs, &empty, &catalog).is_unlocked(),
            "empty profile must NOT unlock rank {bad_id}"
        );
        assert!(
            !evaluate_requirements(&reqs, &with_finite, &catalog).is_unlocked(),
            "finite owned rank must NOT unlock invalid threshold rank {bad_id}"
        );
    }

    let mut warnings = Vec::new();
    let zero_reqs = parse_requirements(
        &[RawTypedData {
            kind: "MelvorBase:MasteryGuildRank".into(),
            data: json!({
                "Component": { "Entity": skill },
                "Rank": "r_zero",
            }),
            extra: HashMap::new(),
        }],
        "MasteryHardening",
        &mut warnings,
    );
    assert!(
        evaluate_requirements(&zero_reqs, &empty, &catalog).is_unlocked(),
        "0.0 threshold rank must unlock on empty profile"
    );
}

#[test]
fn unmodeled_schema_warnings_are_deterministic_across_extra_collections_and_capabilities() {
    let raw = json!({
        "Namespace": "TestNS",
        "Objects": {
            "ZebraCollection": [],
            "AlphaCollection": [],
            "MiddleCollection": [],
            "Item": [
                {
                    "Id": "MultiCapItem",
                    "DisplayName": "Multi Cap",
                    "SellsFor": { "Currency": "TestNS:GP", "Quantity": 1 },
                    "Capabilities": {
                        "TestNS:ZebraCap": { "Unknown": 1 },
                        "TestNS:AlphaCap": { "Unknown": 2 },
                        "TestNS:MiddleCap": { "Unknown": 3 }
                    }
                }
            ],
            "ShopPurchase": [
                {
                    "Id": "MultiExtraReqShop",
                    "DisplayName": "Shop With Extra Req Fields",
                    "Subcategory": "General",
                    "Requirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": { "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" }, "Level": 1 },
                            "ZebraReqExtra": 1,
                            "AlphaReqExtra": 2,
                            "MiddleReqExtra": 3
                        }
                    ]
                }
            ]
        }
    })
    .to_string();

    let baseline = load_catalog_from_str(&raw, "", HashMap::new())
        .expect("catalog load must succeed")
        .unmodeled_schema_warnings;
    let obj_paths: Vec<&str> = baseline
        .iter()
        .filter(|w| w.path.starts_with("Objects."))
        .map(|w| w.path.as_str())
        .collect();
    assert_eq!(
        obj_paths,
        vec![
            "Objects.AlphaCollection",
            "Objects.MiddleCollection",
            "Objects.ZebraCollection"
        ]
    );
    let cap_paths: Vec<&str> = baseline
        .iter()
        .filter(|w| w.path.contains(".Capabilities."))
        .map(|w| w.path.as_str())
        .collect();
    assert_eq!(
        cap_paths,
        vec![
            "Item.TestNS:MultiCapItem.Capabilities.TestNS:AlphaCap",
            "Item.TestNS:MultiCapItem.Capabilities.TestNS:MiddleCap",
            "Item.TestNS:MultiCapItem.Capabilities.TestNS:ZebraCap"
        ]
    );
    let req_keys: Vec<&str> = baseline
        .iter()
        .filter(|w| w.path.contains("MultiExtraReqShop.Requirements[0]"))
        .map(|w| w.key.as_str())
        .collect();
    assert_eq!(
        req_keys,
        vec!["AlphaReqExtra", "MiddleReqExtra", "ZebraReqExtra"]
    );

    for _ in 0..8 {
        let next = load_catalog_from_str(&raw, "", HashMap::new())
            .expect("repeat catalog load")
            .unmodeled_schema_warnings;
        assert_eq!(next, baseline);
    }
}
