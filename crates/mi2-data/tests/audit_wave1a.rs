use std::collections::{BTreeMap, HashMap};

use mi2_data::load_catalog_from_str;
use mi2_data::profile::{
    ConsumableSlotConfig, DepletionMode, OwnedPool, PlayerProfile, SkillLoadout, clone_profile,
    load_profile, save_profile_atomic,
};
use mi2_data::requirements::RequirementKind;
use tempfile::TempDir;

#[test]
fn test_aud_data_01_combat_extra_consumables_equipment_vs_toolbelt_isolation() {
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:LitLantern", 25);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:CombatCharm", 40);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:UtilityCharge", 15);

    profile.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        SkillLoadout {
            equipment: BTreeMap::from([(
                "MelvorBase:Offhand".to_string(),
                "MelvorBase:LitLantern".to_string(),
            )]),
            toolbelt: BTreeMap::from([(
                "MelvorBase:CombatUtility1".to_string(),
                "MelvorBase:CombatCharm".to_string(),
            )]),
            extra_consumables: BTreeMap::from([
                (
                    "MelvorBase:Offhand".to_string(),
                    ConsumableSlotConfig::new("MelvorBase:LitLantern", DepletionMode::Deplete),
                ),
                (
                    "MelvorBase:CombatUtility1".to_string(),
                    ConsumableSlotConfig::new("MelvorBase:CombatCharm", DepletionMode::Deplete),
                ),
                // Toolbelt utility slot in extra_consumables even when toolbelt map omits the slot
                (
                    "MelvorBase:CombatUtility2".to_string(),
                    ConsumableSlotConfig::new("MelvorBase:UtilityCharge", DepletionMode::Deplete),
                ),
            ]),
            ..SkillLoadout::default()
        },
    );

    // Equipment queries see Offhand LitLantern, never Combat toolbelt utilities
    assert_eq!(profile.equipped_item_quantity("MelvorBase:LitLantern"), 25);
    assert_eq!(profile.equipped_item_quantity("MelvorBase:CombatCharm"), 0);
    assert_eq!(
        profile.equipped_item_quantity("MelvorBase:UtilityCharge"),
        0
    );

    // Toolbelt queries see CombatUtility1/2, never Offhand equipment
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Combat", "MelvorBase:CombatCharm"),
        40
    );
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Combat", "MelvorBase:UtilityCharge"),
        15
    );
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Combat", "MelvorBase:LitLantern"),
        0
    );

    // Unpopulated equipment map with Offhand extra_consumable still resolves as equipment only
    let mut offhand_only = PlayerProfile::default();
    offhand_only
        .owned_pool
        .set_consumable_quantity("MelvorBase:LitLantern", 12);
    offhand_only.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        SkillLoadout {
            extra_consumables: BTreeMap::from([(
                "MelvorBase:Offhand".to_string(),
                ConsumableSlotConfig::new("MelvorBase:LitLantern", DepletionMode::Deplete),
            )]),
            ..SkillLoadout::default()
        },
    );
    assert_eq!(
        offhand_only.equipped_item_quantity("MelvorBase:LitLantern"),
        12
    );
    assert_eq!(
        offhand_only.toolbelt_equipped_quantity("MelvorBase:Combat", "MelvorBase:LitLantern"),
        0
    );
}

#[test]
fn test_aud_data_01_toolbelt_stale_potion_and_slot_ownership() {
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:OldPotion", 99);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:OldUtility", 88);

    profile.skill_loadouts.insert(
        "MelvorBase:Woodcutting".to_string(),
        SkillLoadout {
            toolbelt: BTreeMap::from([
                (
                    "MelvorBase:WoodcuttingPotionSlot".to_string(),
                    "MelvorBase:NewPotion".to_string(),
                ),
                (
                    "MelvorBase:WoodcuttingUtility1".to_string(),
                    "MelvorBase:NewUtility".to_string(),
                ),
            ]),
            // Stale potion config pointing to OldPotion while WoodcuttingPotionSlot holds NewPotion
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:OldPotion",
                DepletionMode::Deplete,
            )),
            // Stale extra_consumables entry pointing to OldUtility while WoodcuttingUtility1 holds NewUtility
            extra_consumables: BTreeMap::from([(
                "MelvorBase:WoodcuttingUtility1".to_string(),
                ConsumableSlotConfig::new("MelvorBase:OldUtility", DepletionMode::Deplete),
            )]),
            ..SkillLoadout::default()
        },
    );

    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:OldPotion"),
        0
    );
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:NewPotion"),
        1
    );
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:OldUtility"),
        0
    );
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:NewUtility"),
        1
    );

    // When no potion slot exists in toolbelt, loadout.potion still resolves normally
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Woodcutting")
        .unwrap()
        .toolbelt
        .remove("MelvorBase:WoodcuttingPotionSlot");
    assert_eq!(
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:OldPotion"),
        99
    );
}

#[test]
fn test_aud_data_01_offhand_lantern_does_not_suppress_legacy_toolbelt_fallback() {
    let mut profile = PlayerProfile::default();
    profile
        .equipped_toolbelt_items
        .insert("MelvorBase:SteelAxe".to_string(), 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:LitLantern", 10);

    // Combat loadout has ONLY Offhand LitLantern (equipment + extra_consumables), no toolbelt items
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
        profile.toolbelt_equipped_quantity("MelvorBase:Woodcutting", "MelvorBase:SteelAxe"),
        1
    );
}

#[test]
fn test_aud_data_02_set_consumable_zero_does_not_resurrect_bank_and_cleans_sentinel() {
    let mut pool = OwnedPool::default();
    pool.set_bank_quantity("MelvorBase:CookedShrimp", 200);
    assert_eq!(pool.consumable_quantity("MelvorBase:CookedShrimp"), 200);

    // Setting consumable quantity to 0 while bank stock exists keeps an explicit 0 sentinel
    pool.set_consumable_quantity("MelvorBase:CookedShrimp", 0);
    assert_eq!(pool.consumable_quantity("MelvorBase:CookedShrimp"), 0);
    assert_eq!(
        pool.consumable_quantities.get("MelvorBase:CookedShrimp"),
        Some(&0)
    );
    assert_eq!(pool.bank_quantity("MelvorBase:CookedShrimp"), 200);

    // Clearing bank quantity to 0 also cleans up the 0 sentinel from consumable_quantities
    pool.set_bank_quantity("MelvorBase:CookedShrimp", 0);
    assert_eq!(pool.bank_quantity("MelvorBase:CookedShrimp"), 0);
    assert_eq!(pool.consumable_quantity("MelvorBase:CookedShrimp"), 0);
    assert!(
        !pool
            .consumable_quantities
            .contains_key("MelvorBase:CookedShrimp")
    );

    // Setting consumable quantity to 0 for an item absent from bank_quantities does not leave a 0 sentinel
    pool.set_consumable_quantity("MelvorBase:AbsentItem", 50);
    pool.set_consumable_quantity("MelvorBase:AbsentItem", 0);
    assert!(
        !pool
            .consumable_quantities
            .contains_key("MelvorBase:AbsentItem")
    );
    assert_eq!(pool.consumable_quantity("MelvorBase:AbsentItem"), 0);
}

#[test]
fn test_aud_data_07_magic_spell_effective_requirements_and_stripped_book_pruning() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "SpellBook": [
                {
                    "Id": "LiveBook",
                    "DisplayName": "Live Book",
                    "Icon": "res://Assets/Icons/Book.png",
                    "Requirements": [
                        {
                            "Type": "MelvorBase:QuestComplete",
                            "Data": { "Quest": "MelvorBase:BookQuest", "IsOr": false }
                        }
                    ]
                },
                {
                    "Id": "ImpossibleBook",
                    "DisplayName": "Impossible Book",
                    "Icon": "res://Assets/Icons/Book.png",
                    "Requirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": {
                                "Component": { "Entity": "MelvorBase:Magic", "Component": "Experience" },
                                "Level": 150,
                                "IsOr": false
                            }
                        }
                    ]
                }
            ],
            "MagicSpell": [
                {
                    "Id": "LiveSpell",
                    "DisplayName": "Live Spell",
                    "Icon": "res://Assets/Icons/Spell.png",
                    "Book": "MelvorBase:LiveBook",
                    "Element": "MelvorBase:Air",
                    "Stats": { "Stats": [], "PowerRatings": [], "ProtectionRatings": [] },
                    "RuneCosts": [],
                    "UnlockRequirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": {
                                "Component": { "Entity": "MelvorBase:Magic", "Component": "Experience" },
                                "Level": 20,
                                "IsOr": false
                            }
                        }
                    ],
                    "AttackOverride": null
                },
                {
                    "Id": "OrphanBookSpell",
                    "DisplayName": "Orphan Book Spell",
                    "Icon": "res://Assets/Icons/Spell.png",
                    "Book": "MelvorBase:ImpossibleBook",
                    "Element": "MelvorBase:Air",
                    "Stats": { "Stats": [], "PowerRatings": [], "ProtectionRatings": [] },
                    "RuneCosts": [],
                    "UnlockRequirements": [],
                    "AttackOverride": null
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Combat": {
                "SpellBooks": [
                    { "Priority": 0, "Id": "MelvorBase:LiveBook" },
                    { "Priority": 1, "Id": "MelvorBase:ImpossibleBook" }
                ],
                "Spells": [
                    { "Priority": 0, "Id": "MelvorBase:LiveSpell" },
                    { "Priority": 1, "Id": "MelvorBase:OrphanBookSpell" }
                ]
            }
        }
    }"#;

    let catalog = load_catalog_from_str(fixture, "", HashMap::new()).expect("load spell fixture");
    assert!(catalog.spell_books.contains_key("MelvorBase:LiveBook"));
    assert!(
        !catalog
            .spell_books
            .contains_key("MelvorBase:ImpossibleBook")
    );
    assert!(catalog.magic_spells.contains_key("MelvorBase:LiveSpell"));
    assert!(
        !catalog
            .magic_spells
            .contains_key("MelvorBase:OrphanBookSpell"),
        "spell referencing a stripped SpellBook must be pruned"
    );

    let live_spell = &catalog.magic_spells["MelvorBase:LiveSpell"];
    let reqs = catalog.effective_magic_spell_requirements(live_spell);
    assert!(reqs.iter().any(|r| matches!(
        &r.kind,
        RequirementKind::Level { skill_id, level }
            if skill_id == "MelvorBase:Magic" && *level == 20
    )));
    assert!(reqs.iter().any(|r| matches!(
        &r.kind,
        RequirementKind::QuestComplete { quest_id }
            if quest_id == "MelvorBase:BookQuest"
    )));
}

#[test]
fn test_aud_ui_13_clone_profile_clears_source_save_tracking() {
    let dir = TempDir::new().expect("tempdir");
    let source = PlayerProfile {
        id: "source_char".to_string(),
        name: "Source Hero".to_string(),
        source_save_path: Some("/saves/slot1.sav".to_string()),
        source_save_version: Some(34),
        ..PlayerProfile::default()
    };
    save_profile_atomic(dir.path(), &source).expect("save source");

    let cloned = clone_profile(dir.path(), "source_char", "what_if_clone", "What-If Clone")
        .expect("clone profile");
    assert_eq!(cloned.source_save_path, None);
    assert_eq!(cloned.source_save_version, None);

    let reloaded_clone = load_profile(dir.path(), "what_if_clone").expect("load clone");
    assert_eq!(reloaded_clone.source_save_path, None);
    assert_eq!(reloaded_clone.source_save_version, None);

    let reloaded_source = load_profile(dir.path(), "source_char").expect("load source");
    assert_eq!(
        reloaded_source.source_save_path.as_deref(),
        Some("/saves/slot1.sav")
    );
    assert_eq!(reloaded_source.source_save_version, Some(34));
}
