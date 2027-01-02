use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    AfkSchedule, AgilityTechniqueProgress, AstrologyConstellationState, ConsumableSlotConfig,
    DepletionMode, FarmingPlotAssignment, FarmingProfileState, HuntingAnimalProgress, OwnedPool,
    PlayerProfile, ProfileError, RanchingAnimalSlot, RanchingEnclosureAssignment,
    RanchingProfileState, SkillLoadout, SkillProgress, SlayerMasterConfig, SlayerPreferences,
    TimeWeatherConfig, clone_profile, delete_profile, list_profiles, load_profile,
    save_profile_atomic,
};
use mi2_data::requirements::{
    Requirement, RequirementKind, RequirementLookup, evaluate_requirements_with_lookup,
};
use tempfile::TempDir;

fn build_rich_profile() -> PlayerProfile {
    let mut profile = PlayerProfile {
        id: "main-character".to_string(),
        name: "Aaron Main".to_string(),
        gamemode: "MelvorBase:Standard".to_string(),
        is_demo: false,
        offline_cap_hours: Some(24.0),
        afk_schedule: AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]),
        time_weather: TimeWeatherConfig::Pinned {
            day_segment: Some("MelvorBase:Night".to_string()),
            weather_type: Some("MelvorBase:Rain".to_string()),
        },
        ..PlayerProfile::default()
    };

    profile.set_skill_progress("MelvorBase:Woodcutting", 75, 1_210_421.5);
    profile.set_skill_progress("MelvorBase:Hunting", 62, 333_804.0);
    profile.set_skill_progress("MelvorBase:Agility", 58, 224_066.0);
    profile.set_skill_progress("MelvorBase:Astrology", 70, 737_625.0);
    profile.set_skill_progress("MelvorBase:Slayer", 65, 449_428.0);
    profile.set_skill_progress("MelvorBase:Attack", 80, 1_986_065.0);
    profile.set_skill_progress("MelvorBase:Hitpoints", 82, 2_421_087.0);

    // Shop, quests, pets, mastery guild
    profile.set_shop_purchase("MelvorBase:AutoEat2", 1);
    profile.set_shop_purchase("MelvorBase:ExtraBankSlot", 25);
    profile.complete_quest("MelvorBase:MQ1");
    profile.complete_quest("MelvorBase:MQ10");
    profile
        .active_quest_steps
        .insert("MelvorBase:MQ11".to_string(), 2);
    profile
        .owned_pets
        .insert("MelvorBase:WoodcuttingPet".to_string());
    profile.unlock_mastery_guild_rank("MelvorBase:Woodcutting", "MelvorBase:WoodcuttingRank3");
    profile
        .mastery_guild_bonuses
        .insert("MelvorBase:WoodcuttingBonus1".to_string());

    // Hunting Journal XP & levels
    profile.hunting_journal.insert(
        "MelvorBase:Rabbit".to_string(),
        HuntingAnimalProgress {
            discovered: true,
            journal_level: 14,
            journal_xp: 1_240.5,
        },
    );
    profile.hunting_journal.insert(
        "MelvorBase:Deer".to_string(),
        HuntingAnimalProgress {
            discovered: true,
            journal_level: 7,
            journal_xp: 255.0,
        },
    );

    // Agility Technique XP & levels + shortcuts
    profile.agility_techniques.insert(
        "MelvorBase:Climbing".to_string(),
        AgilityTechniqueProgress {
            level: 22,
            xp: 41_200.0,
        },
    );
    profile
        .agility_shortcuts
        .insert("MelvorBase:RopeBridge".to_string());

    // Astrology constellation knowledge & unlocked minor/major nodes
    profile.astrology_constellations.insert(
        "MelvorBase:Deedree".to_string(),
        AstrologyConstellationState {
            knowledge: 842.25,
            unlocked_minor_nodes: BTreeSet::from([
                "MelvorBase:DeedreeMinor1".to_string(),
                "MelvorBase:DeedreeMinor2".to_string(),
            ]),
            unlocked_major_nodes: BTreeSet::from(["MelvorBase:DeedreeMajor1".to_string()]),
        },
    );

    // Owned pool with exact potion/consumable/bank quantities & currencies
    let mut owned_pool = OwnedPool::default();
    owned_pool
        .owned_items
        .insert("MelvorBase:BronzeSword".to_string());
    owned_pool
        .owned_items
        .insert("MelvorBase:SteelAxe".to_string());
    owned_pool.set_bank_quantity("MelvorBase:CopperOre", 1_450);
    owned_pool.set_bank_quantity("MelvorBase:OakLogs", 3_200);
    owned_pool.set_consumable_quantity("MelvorBase:WoodcuttingPotion3", 180);
    owned_pool.set_consumable_quantity("MelvorBase:CookedShrimp", 950);
    owned_pool.set_consumable_quantity("MelvorBase:AirRune", 12_500);
    owned_pool.set_consumable_quantity("MelvorBase:BronzeArrow", 4_800);
    owned_pool.set_currency("MelvorBase:GP", 250_000);
    owned_pool.set_currency("MelvorBase:SlayerCoins", 18_400);
    owned_pool.set_currency("MelvorBase:PrayerPoints", 9_200);
    profile.owned_pool = owned_pool;

    // Per-skill loadouts
    let wc_loadout = SkillLoadout {
        equipment: BTreeMap::from([(
            "MelvorBase:HelmetSlot".to_string(),
            "MelvorBase:LumberjackHat".to_string(),
        )]),
        toolbelt: BTreeMap::from([
            (
                "MelvorBase:WoodcuttingAxeSlot".to_string(),
                "MelvorBase:SteelAxe".to_string(),
            ),
            (
                "MelvorBase:WoodcuttingPotionSlot".to_string(),
                "MelvorBase:WoodcuttingPotion3".to_string(),
            ),
        ]),
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:WoodcuttingPotion3".to_string(),
            depletion_mode: DepletionMode::SelfSustain,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Woodcutting".to_string(), wc_loadout);

    let combat_loadout = SkillLoadout {
        equipment: BTreeMap::from([
            (
                "MelvorBase:WeaponSlot".to_string(),
                "MelvorBase:BronzeSword".to_string(),
            ),
            (
                "MelvorBase:AmmoSlot".to_string(),
                "MelvorBase:BronzeArrow".to_string(),
            ),
        ]),
        toolbelt: BTreeMap::new(),
        food: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:CookedShrimp".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(500),
            enabled: true,
        }),
        ammo: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:BronzeArrow".to_string(),
            depletion_mode: DepletionMode::Infinite,
            quantity_override: None,
            enabled: true,
        }),
        attack_stance: Some("MelvorBase:Slash".to_string()),
        magic_spell: Some("MelvorBase:WindStrike".to_string()),
        magic_imbuement: Some("MelvorBase:GustI".to_string()),
        prayers: BTreeMap::from([(
            "MelvorBase:OffensivePrayerSlot".to_string(),
            "MelvorBase:BurstOfStrength".to_string(),
        )]),
        rune_depletion_mode: DepletionMode::Deplete,
        prayer_depletion_mode: DepletionMode::Deplete,
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), combat_loadout.clone());

    // Per-item preferred sources
    profile.preferred_sources.insert(
        "MelvorBase:CopperBar".to_string(),
        "recipe:MelvorBase:Smithing:MelvorBase:CopperBar".to_string(),
    );
    profile.preferred_sources.insert(
        "MelvorBase:RawShrimp".to_string(),
        "gathering:MelvorBase:Fishing:MelvorBase:RawShrimp".to_string(),
    );

    // Slayer preferences (block/skip/extend + per-enemy loadout override)
    profile.slayer_preferences = SlayerPreferences {
        masters: BTreeMap::from([(
            "MelvorBase:EasySlayerMaster".to_string(),
            SlayerMasterConfig {
                blocked_enemies: BTreeSet::from(["MelvorBase:Goblin".to_string()]),
                skipped_enemies: BTreeSet::from(["MelvorBase:Plant".to_string()]),
                extended_enemies: BTreeSet::from(["MelvorBase:Cow".to_string()]),
                auto_slayer: true,
                resume_current_task: true,
                pending_assignment: false,
                current_task_enemy: Some("MelvorBase:Cow".to_string()),
                current_task_length: 45,
                current_task_progress: 12,
            },
        )]),
        global_skip_enemies: BTreeSet::from(["MelvorBase:WetMonster".to_string()]),
        enemy_loadouts: BTreeMap::from([("MelvorBase:Cow".to_string(), combat_loadout)]),
    };

    // Farming & Ranching state
    profile.farming = FarmingProfileState {
        unlocked_plots: BTreeSet::from(["MelvorBase:AllotmentPlot1".to_string()]),
        plot_assignments: BTreeMap::from([(
            "MelvorBase:AllotmentPlot1".to_string(),
            FarmingPlotAssignment {
                recipe_id: Some("MelvorBase:Potato".to_string()),
                providing_bonuses: true,
                compost_item_id: Some("MelvorBase:Compost".to_string()),
                auto_plant: true,
                auto_harvest: true,
                auto_compost: false,
                auto_water: true,
                ..FarmingPlotAssignment::default()
            },
        )]),
        manual_checkin_lag_hours: 0.5,
        displace_global_buffs: false,
        default_compost_item: Some("MelvorBase:Compost".to_string()),
        default_water_plots: true,
        ..FarmingProfileState::default()
    };
    profile
        .unlocked_farming_plots
        .insert("MelvorBase:AllotmentPlot1".to_string());

    profile.ranching = RanchingProfileState {
        snapshot: None,
        unlocked_lands: BTreeSet::from(["MelvorBase:Grassland1".to_string()]),
        enclosures: BTreeMap::from([(
            "MelvorBase:Grassland1".to_string(),
            RanchingEnclosureAssignment {
                enclosure_id: "MelvorBase:ChickenCoop".to_string(),
                active_upgrades: BTreeSet::from(["MelvorBase:AutoFeeder".to_string()]),
                animals: vec![RanchingAnimalSlot {
                    animal_id: "MelvorBase:Chicken".to_string(),
                    variant_id: Some("MelvorBase:GoldenChicken".to_string()),
                    count: 3,
                }],
                auto_buy_animals: BTreeSet::from(["MelvorBase:Chicken".to_string()]),
            },
        )]),
        discovered_variants: BTreeMap::from([("MelvorBase:GoldenChicken".to_string(), 4)]),
        blacklisted_treats: BTreeSet::from(["MelvorBase:Apple".to_string()]),
        manual_checkin_lag_hours: 0.25,
        displace_global_buffs: true,
    };
    profile
        .unlocked_ranching_lands
        .insert("MelvorBase:Grassland1".to_string());
    profile.unlocked_ranching_enclosures.insert(
        "MelvorBase:Grassland1".to_string(),
        "MelvorBase:ChickenCoop".to_string(),
    );

    profile.thieving_distractions = BTreeSet::from(["MelvorBase:SmokeBomb".to_string()]);
    profile.thieving_heist_bonuses = BTreeSet::from(["MelvorBase:VaultKey".to_string()]);

    profile
}

#[test]
fn test_full_profile_atomic_roundtrip_and_crud() {
    let dir = TempDir::new().expect("temp dir");
    let profiles_dir = dir.path().join("profiles");

    // Empty/non-existent dir returns empty list cleanly
    let initial = list_profiles(&profiles_dir).expect("list missing dir");
    assert!(initial.is_empty());

    let original = build_rich_profile();
    let saved_path = save_profile_atomic(&profiles_dir, &original).expect("atomic save");
    assert!(saved_path.exists());
    assert_eq!(saved_path, profiles_dir.join("main-character.json"));

    // Reload and verify exact deep equality across every subsystem
    let loaded = load_profile(&profiles_dir, "main-character").expect("load profile");
    assert_eq!(loaded, original);
    assert_eq!(
        loaded.afk_schedule,
        AfkSchedule::Repeating(vec![6.0, 6.0, 12.0])
    );
    assert_eq!(
        loaded.hunting_journal["MelvorBase:Rabbit"].journal_level,
        14
    );
    assert_eq!(loaded.agility_techniques["MelvorBase:Climbing"].level, 22);
    assert!(
        loaded.astrology_constellations["MelvorBase:Deedree"]
            .unlocked_major_nodes
            .contains("MelvorBase:DeedreeMajor1")
    );
    assert_eq!(
        loaded
            .owned_pool
            .consumable_quantity("MelvorBase:WoodcuttingPotion3"),
        180
    );
    assert_eq!(
        loaded.owned_pool.bank_quantity("MelvorBase:CopperOre"),
        1_450
    );
    assert_eq!(
        loaded.slayer_preferences.masters["MelvorBase:EasySlayerMaster"].blocked_enemies,
        BTreeSet::from(["MelvorBase:Goblin".to_string()])
    );

    // Overwrite atomically and verify no leftover temp files remain
    let mut updated = loaded.clone();
    updated.name = "Aaron Main (Updated)".to_string();
    updated.set_skill_progress("MelvorBase:Woodcutting", 80, 1_986_065.0);
    save_profile_atomic(&profiles_dir, &updated).expect("atomic overwrite");

    let entries: Vec<_> = std::fs::read_dir(&profiles_dir)
        .expect("read dir")
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(entries, vec!["main-character.json".to_string()]);

    let reloaded = load_profile(&profiles_dir, "main-character").expect("reload updated");
    assert_eq!(reloaded.name, "Aaron Main (Updated)");
    assert_eq!(
        reloaded.skills.get("MelvorBase:Woodcutting"),
        Some(&SkillProgress {
            level: 80,
            xp: 1_986_065.0
        })
    );

    // Clone profile for what-if testing
    let cloned = clone_profile(
        &profiles_dir,
        "main-character",
        "what-if-endgame",
        "What-If Endgame",
    )
    .expect("clone profile");
    assert_eq!(cloned.id, "what-if-endgame");
    assert_eq!(cloned.name, "What-If Endgame");
    assert_eq!(cloned.skills, reloaded.skills);
    assert_eq!(cloned.afk_schedule, reloaded.afk_schedule);

    // Duplicate clone target fails with AlreadyExists
    let dup = clone_profile(
        &profiles_dir,
        "main-character",
        "what-if-endgame",
        "Duplicate",
    );
    assert!(matches!(dup, Err(ProfileError::AlreadyExists(_))));

    // List profiles returns both sorted deterministically
    let list = list_profiles(&profiles_dir).expect("list profiles");
    assert_eq!(list.len(), 2);
    let ids: Vec<&str> = list.iter().map(|s| s.id.as_str()).collect();
    assert!(ids.contains(&"main-character"));
    assert!(ids.contains(&"what-if-endgame"));

    // Delete cloned profile and verify NotFound afterward
    delete_profile(&profiles_dir, "what-if-endgame").expect("delete clone");
    assert!(matches!(
        load_profile(&profiles_dir, "what-if-endgame"),
        Err(ProfileError::NotFound(_))
    ));
    assert!(matches!(
        delete_profile(&profiles_dir, "what-if-endgame"),
        Err(ProfileError::NotFound(_))
    ));
    assert_eq!(
        list_profiles(&profiles_dir)
            .expect("list after delete")
            .len(),
        1
    );
}

#[test]
fn test_profile_id_rejects_path_traversal_and_invalid_names() {
    let dir = TempDir::new().expect("temp dir");
    for bad_id in [
        "",
        ".",
        "..",
        "../escape",
        "a/b",
        "a\\b",
        ".hidden",
        "has space",
        "CON",
        "con",
        "Prn",
        "AUX",
        "nul",
        "COM1",
        "com9",
        "LPT1",
        "lpt9",
    ] {
        let profile = PlayerProfile {
            id: bad_id.to_string(),
            ..PlayerProfile::default()
        };
        assert!(
            matches!(
                save_profile_atomic(dir.path(), &profile),
                Err(ProfileError::InvalidProfileId(_))
            ),
            "expected InvalidProfileId for `{bad_id}`"
        );
        assert!(matches!(
            load_profile(dir.path(), bad_id),
            Err(ProfileError::InvalidProfileId(_))
        ));
        assert!(matches!(
            delete_profile(dir.path(), bad_id),
            Err(ProfileError::InvalidProfileId(_))
        ));
    }

    // Non-reserved lookalikes remain valid cross-platform profile IDs
    for good_id in ["console", "com10", "nul_profile"] {
        let profile = PlayerProfile {
            id: good_id.to_string(),
            name: good_id.to_string(),
            ..PlayerProfile::default()
        };
        save_profile_atomic(dir.path(), &profile).expect("valid lookalike id");
        delete_profile(dir.path(), good_id).expect("cleanup valid lookalike");
    }
}

#[test]
fn test_equipped_and_toolbelt_quantity_strict_loadout_overrides_and_no_bank_inflation() {
    let lookup = RequirementLookup {
        display_names: [
            (
                "MelvorBase:BronzeSword".to_string(),
                "Bronze Sword".to_string(),
            ),
            ("MelvorBase:IronSword".to_string(), "Iron Sword".to_string()),
            (
                "MelvorBase:BronzeArrow".to_string(),
                "Bronze Arrow".to_string(),
            ),
            ("MelvorBase:SteelAxe".to_string(), "Steel Axe".to_string()),
            (
                "MelvorBase:WoodcuttingPotion1".to_string(),
                "Woodcutting Potion I".to_string(),
            ),
            (
                "MelvorBase:Woodcutting".to_string(),
                "Woodcutting".to_string(),
            ),
        ]
        .into_iter()
        .collect(),
        mastery_rank_thresholds: Default::default(),
        ..RequirementLookup::default()
    };

    // 1. Stale equipped_items must NOT satisfy EquipmentItemEquipped once Combat loadout exists
    let mut profile = PlayerProfile::default();
    profile
        .equipped_items
        .insert("MelvorBase:BronzeSword".to_string(), 1);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:IronSword", 7);
    profile.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        SkillLoadout {
            equipment: BTreeMap::from([(
                "MelvorBase:WeaponSlot".to_string(),
                "MelvorBase:IronSword".to_string(),
            )]),
            ..SkillLoadout::default()
        },
    );
    assert_eq!(profile.equipped_item_quantity("MelvorBase:BronzeSword"), 0);
    // Non-stackable equipped weapon reports 1 (NOT inflated to bank stock of 7)
    assert_eq!(profile.equipped_item_quantity("MelvorBase:IronSword"), 1);

    let bronze_req = vec![Requirement {
        is_or: false,
        kind: RequirementKind::EquipmentItemEquipped {
            item_id: "MelvorBase:BronzeSword".to_string(),
            quantity: 1,
        },
    }];
    assert!(!evaluate_requirements_with_lookup(&bronze_req, &profile, &lookup).is_unlocked());

    // Unequipping everything from Combat loadout still yields 0 despite stale equipped_items
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .equipment
        .clear();
    assert_eq!(profile.equipped_item_quantity("MelvorBase:BronzeSword"), 0);

    // 2. Legacy fallback still works when no Combat loadout entry exists
    let mut legacy = PlayerProfile::default();
    legacy
        .equipped_items
        .insert("MelvorBase:BronzeSword".to_string(), 1);
    assert_eq!(legacy.equipped_item_quantity("MelvorBase:BronzeSword"), 1);
    assert!(evaluate_requirements_with_lookup(&bronze_req, &legacy, &lookup).is_unlocked());

    // 3. Explicit quantity_override (Some(0) and Some(u64::MAX)) on ammo & toolbelt consumables
    let mut overrides = PlayerProfile::default();
    overrides
        .owned_pool
        .set_consumable_quantity("MelvorBase:BronzeArrow", 500);
    overrides
        .owned_pool
        .set_consumable_quantity("MelvorBase:WoodcuttingPotion1", 300);
    overrides
        .owned_pool
        .set_bank_quantity("MelvorBase:SteelAxe", 9);
    overrides
        .equipped_toolbelt_items
        .insert("MelvorBase:SteelAxe".to_string(), 5);
    overrides
        .equipped_toolbelt_items
        .insert("MelvorBase:WoodcuttingPotion1".to_string(), 40);

    // Some(0) explicitly overrides pool/flat quantities to 0
    overrides.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        SkillLoadout {
            equipment: BTreeMap::from([(
                "MelvorBase:AmmoSlot".to_string(),
                "MelvorBase:BronzeArrow".to_string(),
            )]),
            ammo: Some(ConsumableSlotConfig {
                item_id: "MelvorBase:BronzeArrow".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(0),
                enabled: true,
            }),
            ..SkillLoadout::default()
        },
    );
    overrides.skill_loadouts.insert(
        "MelvorBase:Woodcutting".to_string(),
        SkillLoadout {
            toolbelt: BTreeMap::from([
                (
                    "MelvorBase:WoodcuttingAxeSlot".to_string(),
                    "MelvorBase:SteelAxe".to_string(),
                ),
                (
                    "MelvorBase:WoodcuttingPotionSlot".to_string(),
                    "MelvorBase:WoodcuttingPotion1".to_string(),
                ),
            ]),
            potion: Some(ConsumableSlotConfig {
                item_id: "MelvorBase:WoodcuttingPotion1".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(0),
                enabled: true,
            }),
            ..SkillLoadout::default()
        },
    );
    assert_eq!(
        overrides.equipped_item_quantity("MelvorBase:BronzeArrow"),
        0
    );
    assert_eq!(
        overrides
            .toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:WoodcuttingPotion1"),
        0
    );
    // Non-stackable toolbelt axe reports 1 (NOT inflated by bank=9 or stale flat=5)
    assert_eq!(
        overrides.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:SteelAxe"),
        1
    );

    // Some(u64::MAX) saturates to u32::MAX consistently (never silently returns 0)
    overrides
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .ammo
        .as_mut()
        .unwrap()
        .quantity_override = Some(u64::MAX);
    overrides
        .skill_loadouts
        .get_mut("MelvorBase:Woodcutting")
        .unwrap()
        .potion
        .as_mut()
        .unwrap()
        .quantity_override = Some(u64::MAX);
    assert_eq!(
        overrides.equipped_item_quantity("MelvorBase:BronzeArrow"),
        u32::MAX
    );
    assert_eq!(
        overrides
            .toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:WoodcuttingPotion1"),
        u32::MAX
    );

    // quantity_override: None uses owned_pool.consumable_quantity
    overrides
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .ammo
        .as_mut()
        .unwrap()
        .quantity_override = None;
    overrides
        .skill_loadouts
        .get_mut("MelvorBase:Woodcutting")
        .unwrap()
        .potion
        .as_mut()
        .unwrap()
        .quantity_override = None;
    assert_eq!(
        overrides.equipped_item_quantity("MelvorBase:BronzeArrow"),
        500
    );
    assert_eq!(
        overrides
            .toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:WoodcuttingPotion1"),
        300
    );
}

#[test]
fn test_skill_scoped_toolbelt_requirement_and_legacy_fallback() {
    let lookup = RequirementLookup {
        display_names: [
            (
                "MelvorBase:Woodcutting".to_string(),
                "Woodcutting".to_string(),
            ),
            ("MelvorBase:Mining".to_string(), "Mining".to_string()),
            ("MelvorBase:SteelAxe".to_string(), "Steel Axe".to_string()),
        ]
        .into_iter()
        .collect(),
        mastery_rank_thresholds: Default::default(),
        ..RequirementLookup::default()
    };

    let wc_req = vec![Requirement {
        is_or: false,
        kind: RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Woodcutting".to_string(),
            item_id: "MelvorBase:SteelAxe".to_string(),
            quantity: 1,
        },
    }];
    let mining_req = vec![Requirement {
        is_or: false,
        kind: RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Mining".to_string(),
            item_id: "MelvorBase:SteelAxe".to_string(),
            quantity: 1,
        },
    }];

    // Skill-scoped matching when per-skill loadouts are configured
    let mut scoped = PlayerProfile::default();
    scoped.skill_loadouts.insert(
        "MelvorBase:Woodcutting".to_string(),
        SkillLoadout {
            toolbelt: BTreeMap::from([(
                "MelvorBase:WoodcuttingAxeSlot".to_string(),
                "MelvorBase:SteelAxe".to_string(),
            )]),
            ..SkillLoadout::default()
        },
    );
    assert!(evaluate_requirements_with_lookup(&wc_req, &scoped, &lookup).is_unlocked());
    assert!(!evaluate_requirements_with_lookup(&mining_req, &scoped, &lookup).is_unlocked());

    // Legacy fallback when only flat equipped_toolbelt_items is populated
    let mut legacy = PlayerProfile::default();
    legacy
        .equipped_toolbelt_items
        .insert("MelvorBase:SteelAxe".to_string(), 1);
    assert!(evaluate_requirements_with_lookup(&wc_req, &legacy, &lookup).is_unlocked());
}

#[test]
fn test_owned_pool_quantity_helpers_and_afk_schedule_validation() {
    let mut pool = OwnedPool::default();
    pool.set_bank_quantity("MelvorBase:CookedShrimp", 200);
    // Falls back to bank quantity when no separate consumable entry exists
    assert_eq!(pool.consumable_quantity("MelvorBase:CookedShrimp"), 200);
    assert!(pool.is_owned("MelvorBase:CookedShrimp"));

    // Explicit consumable quantity overrides without double-counting
    pool.set_consumable_quantity("MelvorBase:CookedShrimp", 250);
    assert_eq!(pool.consumable_quantity("MelvorBase:CookedShrimp"), 250);
    assert_eq!(pool.bank_quantity("MelvorBase:CookedShrimp"), 200);

    // AFK Schedule helpers & validation
    let repeating = AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]);
    assert!(repeating.validate().is_ok());
    assert_eq!(repeating.block_hours(), vec![6.0, 6.0, 12.0]);
    assert!((repeating.cycle_hours() - 24.0).abs() < 1e-9);

    assert!(AfkSchedule::Repeating(vec![]).validate().is_err());
    assert!(AfkSchedule::Repeating(vec![6.0, -1.0]).validate().is_err());
    assert!(
        AfkSchedule::SingleWindow {
            hours: 0.0,
            offline_cap_hours: None
        }
        .validate()
        .is_err()
    );
    assert!(AfkSchedule::Continuous.validate().is_ok());
}

#[test]
fn test_list_profiles_skips_corrupt_json_and_aligns_summary_id_to_stem() {
    let dir = TempDir::new().expect("tempdir");

    // 1. Valid profile saved normally
    let mut alpha = PlayerProfile {
        id: "alpha".to_string(),
        name: "Alpha Hero".to_string(),
        ..PlayerProfile::default()
    };
    alpha.set_skill_level("MelvorBase:Hitpoints", 10);
    save_profile_atomic(dir.path(), &alpha).expect("save alpha");

    // 2. Corrupt JSON file in the same profiles directory
    std::fs::write(dir.path().join("corrupt.json"), "{ this is not valid json")
        .expect("write corrupt.json");

    // 3. Valid profile whose internal `id` differs from its filename stem (manually renamed file)
    let mut renamed = PlayerProfile {
        id: "stale_internal_id".to_string(),
        name: "Renamed Hero".to_string(),
        ..PlayerProfile::default()
    };
    renamed.set_skill_level("MelvorBase:Hitpoints", 25);
    let renamed_bytes = serde_json::to_vec_pretty(&renamed).expect("serialize renamed");
    std::fs::write(dir.path().join("renamed_hero.json"), renamed_bytes)
        .expect("write renamed_hero.json");

    // `list_profiles` must NOT abort on corrupt.json, and must align summary.id to file stems
    let summaries = list_profiles(dir.path()).expect("list_profiles succeeds despite corrupt file");
    assert_eq!(summaries.len(), 2);
    let ids: Vec<&str> = summaries.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["alpha", "renamed_hero"]);

    // Every returned summary.id must resolve via `load_profile`
    for summary in &summaries {
        let loaded = load_profile(dir.path(), &summary.id).expect("load_profile resolves stem");
        assert_eq!(loaded.id, summary.id);
        assert_eq!(loaded.name, summary.name);
    }
}

#[test]
fn test_equipped_item_quantity_falls_back_to_loadout_ammo_when_ammo_slot_unset() {
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:IronArrow", 450);

    // Only `loadout.ammo` is populated (`equipment["MelvorBase:Ammo"]` is unset)
    profile.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        SkillLoadout {
            ammo: Some(ConsumableSlotConfig {
                item_id: "MelvorBase:IronArrow".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: None,
                enabled: true,
            }),
            ..SkillLoadout::default()
        },
    );
    assert_eq!(profile.equipped_item_quantity("MelvorBase:IronArrow"), 450);

    // Respects quantity_override when ammo slot is unset
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .ammo
        .as_mut()
        .unwrap()
        .quantity_override = Some(75);
    assert_eq!(profile.equipped_item_quantity("MelvorBase:IronArrow"), 75);

    // Disabled ammo reports 0 even when pool has stock
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .ammo
        .as_mut()
        .unwrap()
        .enabled = false;
    assert_eq!(profile.equipped_item_quantity("MelvorBase:IronArrow"), 0);
}

#[test]
fn test_wave_a_profile_deplete_zero_extra_consumables_validation_mirrors_and_noclobber() {
    // 1. Deplete mode returns 0 when pool_qty == 0; Infinite/SelfSustain return >= 1;
    //    Combat extra_consumables (e.g. Offhand Lit Lantern) is honored by equipped_item_quantity.
    let mut profile = PlayerProfile::default();
    profile.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        SkillLoadout {
            equipment: BTreeMap::from([(
                "MelvorBase:Offhand".to_string(),
                "MelvorBase:LitLantern".to_string(),
            )]),
            extra_consumables: BTreeMap::from([(
                "MelvorBase:Offhand".to_string(),
                ConsumableSlotConfig::new("MelvorBase:LitLantern", DepletionMode::Deplete),
            )]),
            ..SkillLoadout::default()
        },
    );
    assert_eq!(
        profile.equipped_item_quantity("MelvorBase:LitLantern"),
        0,
        "Deplete mode with 0 pool stock must return 0"
    );
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .extra_consumables
        .get_mut("MelvorBase:Offhand")
        .unwrap()
        .depletion_mode = DepletionMode::Infinite;
    assert_eq!(
        profile.equipped_item_quantity("MelvorBase:LitLantern"),
        1,
        "Infinite mode with 0 pool stock must return >= 1"
    );
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:LitLantern", 42);
    assert_eq!(profile.equipped_item_quantity("MelvorBase:LitLantern"), 42);

    // Same Deplete == 0 check for toolbelt_equipped_quantity
    profile.skill_loadouts.insert(
        "MelvorBase:Woodcutting".to_string(),
        SkillLoadout {
            toolbelt: BTreeMap::from([(
                "MelvorBase:WoodcuttingPotionSlot".to_string(),
                "MelvorBase:EmptyPotion".to_string(),
            )]),
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:EmptyPotion",
                DepletionMode::Deplete,
            )),
            ..SkillLoadout::default()
        },
    );
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:EmptyPotion"),
        0
    );

    // 2. sync_unlock_mirrors does not resurrect deleted canonical plots/lands/enclosures.
    let mut mirrors = PlayerProfile::default();
    mirrors.farming.unlocked_plots.insert("PlotA".to_string());
    mirrors.farming.unlocked_plots.insert("PlotB".to_string());
    mirrors.sync_unlock_mirrors();
    assert!(mirrors.unlocked_farming_plots.contains("PlotB"));
    mirrors.farming.unlocked_plots.remove("PlotB");
    mirrors.sync_unlock_mirrors();
    assert!(!mirrors.farming.unlocked_plots.contains("PlotB"));
    assert!(!mirrors.unlocked_farming_plots.contains("PlotB"));

    // 3. save_profile_atomic validates offline_cap_hours and farming/ranching checkin lags.
    let dir = TempDir::new().expect("tempdir");
    let mut bad = PlayerProfile {
        id: "valid_id".to_string(),
        offline_cap_hours: Some(0.0),
        ..PlayerProfile::default()
    };
    assert!(matches!(
        save_profile_atomic(dir.path(), &bad),
        Err(ProfileError::InvalidSchedule(_))
    ));
    bad.offline_cap_hours = Some(f64::NAN);
    assert!(matches!(
        save_profile_atomic(dir.path(), &bad),
        Err(ProfileError::InvalidSchedule(_))
    ));
    bad.offline_cap_hours = Some(24.0);
    bad.farming.manual_checkin_lag_hours = -0.5;
    assert!(matches!(
        save_profile_atomic(dir.path(), &bad),
        Err(ProfileError::InvalidSchedule(_))
    ));
    bad.farming.manual_checkin_lag_hours = 0.0;
    bad.ranching.manual_checkin_lag_hours = f64::INFINITY;
    assert!(matches!(
        save_profile_atomic(dir.path(), &bad),
        Err(ProfileError::InvalidSchedule(_))
    ));

    // 4. clone_profile uses persist_noclobber and returns AlreadyExists cleanly.
    bad.ranching.manual_checkin_lag_hours = 0.0;
    save_profile_atomic(dir.path(), &bad).expect("save valid profile");
    let cloned = clone_profile(dir.path(), "valid_id", "clone_id", "Clone").expect("clone ok");
    assert_eq!(cloned.id, "clone_id");
    assert!(matches!(
        clone_profile(dir.path(), "valid_id", "clone_id", "Dup"),
        Err(ProfileError::AlreadyExists(_))
    ));
}

#[test]
fn test_load_and_list_profiles_reject_symlinks_and_oversized_files() {
    let dir = TempDir::new().expect("tempdir");
    let profiles_dir = dir.path().join("profiles");
    std::fs::create_dir_all(&profiles_dir).expect("mkdir");

    // 1. Oversized profile JSON (> MAX_PROFILE_JSON_BYTES) rejected cleanly without OOM
    let huge_path = profiles_dir.join("oversized.json");
    let huge = std::fs::File::create(&huge_path).expect("create huge profile");
    huge.set_len(mi2_data::profile::MAX_PROFILE_JSON_BYTES + 1024)
        .expect("set sparse len");
    drop(huge);
    assert!(matches!(
        load_profile(&profiles_dir, "oversized"),
        Err(ProfileError::Io(_))
    ));

    // 2. Symlinked profile JSON rejected by load_profile and skipped by list_profiles
    #[cfg(unix)]
    {
        let external = dir.path().join("outside.json");
        let valid = PlayerProfile {
            id: "linked".to_string(),
            name: "Linked".to_string(),
            ..PlayerProfile::default()
        };
        std::fs::write(&external, serde_json::to_vec(&valid).unwrap()).expect("write external");
        std::os::unix::fs::symlink(&external, profiles_dir.join("linked.json"))
            .expect("create symlink");
        assert!(matches!(
            load_profile(&profiles_dir, "linked"),
            Err(ProfileError::Io(_))
        ));
    }

    let summaries = list_profiles(&profiles_dir).expect("list skips oversized/symlink");
    assert!(summaries.is_empty());
}

#[test]
fn test_cross_slot_stale_consumable_does_not_override_other_equipped_slot() {
    let mut profile = PlayerProfile::default();

    // 1. Toolbelt: ItemA equipped in WoodcuttingUtility2 while WoodcuttingPotionSlot holds NewPotion,
    //    and stale `potion` config still points to ItemA (both enabled qty 50 and disabled).
    profile.skill_loadouts.insert(
        "MelvorBase:Woodcutting".to_string(),
        SkillLoadout {
            toolbelt: BTreeMap::from([
                (
                    "MelvorBase:WoodcuttingUtility2".to_string(),
                    "MelvorBase:ItemA".to_string(),
                ),
                (
                    "MelvorBase:WoodcuttingPotionSlot".to_string(),
                    "MelvorBase:NewPotion".to_string(),
                ),
                (
                    "MelvorBase:WoodcuttingUtility1".to_string(),
                    "MelvorBase:OtherUtility".to_string(),
                ),
            ]),
            potion: Some(ConsumableSlotConfig {
                item_id: "MelvorBase:ItemA".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(50),
                enabled: true,
            }),
            extra_consumables: BTreeMap::from([(
                "MelvorBase:WoodcuttingUtility1".to_string(),
                ConsumableSlotConfig {
                    item_id: "MelvorBase:ItemA".to_string(),
                    depletion_mode: DepletionMode::Deplete,
                    quantity_override: Some(75),
                    enabled: true,
                },
            )]),
            ..SkillLoadout::default()
        },
    );
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:ItemA"),
        1,
        "stale potion / conflicting toolbelt extra_consumable must not override other toolbelt slot"
    );

    // Even when stale potion is disabled, the non-conflicting utility slot still counts as 1
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Woodcutting")
        .unwrap()
        .potion
        .as_mut()
        .unwrap()
        .enabled = false;
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:ItemA"),
        1
    );

    // 2. Equipment: ItemA equipped in Weapon while Ammo holds OtherAmmo and Offhand holds Shield,
    //    with stale `ammo` and stale `extra_consumables["MelvorBase:Offhand"]` pointing to ItemA.
    profile.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        SkillLoadout {
            equipment: BTreeMap::from([
                (
                    "MelvorBase:Weapon".to_string(),
                    "MelvorBase:ItemA".to_string(),
                ),
                (
                    "MelvorBase:Ammo".to_string(),
                    "MelvorBase:OtherAmmo".to_string(),
                ),
                (
                    "MelvorBase:Offhand".to_string(),
                    "MelvorBase:Shield".to_string(),
                ),
            ]),
            ammo: Some(ConsumableSlotConfig {
                item_id: "MelvorBase:ItemA".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(50),
                enabled: true,
            }),
            extra_consumables: BTreeMap::from([(
                "MelvorBase:Offhand".to_string(),
                ConsumableSlotConfig {
                    item_id: "MelvorBase:ItemA".to_string(),
                    depletion_mode: DepletionMode::Deplete,
                    quantity_override: Some(60),
                    enabled: true,
                },
            )]),
            ..SkillLoadout::default()
        },
    );
    assert_eq!(
        profile.equipped_item_quantity("MelvorBase:ItemA"),
        1,
        "stale ammo / conflicting offhand extra_consumable must not override Weapon slot"
    );

    // Same when AmmoSlot alias is used in equipment
    let combat = profile.skill_loadouts.get_mut("MelvorBase:Combat").unwrap();
    combat.equipment.remove("MelvorBase:Ammo");
    combat.equipment.insert(
        "MelvorBase:AmmoSlot".to_string(),
        "MelvorBase:OtherAmmo".to_string(),
    );
    assert_eq!(profile.equipped_item_quantity("MelvorBase:ItemA"), 1);
}
