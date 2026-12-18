use std::collections::HashMap;
use std::sync::OnceLock;

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{
    Requirement, RequirementKind, RequirementStatus, evaluate_requirements,
};
use mi2_data::{GameCatalog, SchemaWarningKind, load_catalog, load_catalog_from_str};
use mi2_pck::ExtractedBundle;
use mi2_pck::extract_game_bundle;
use mi2_pck::steam::detect_melvor_install;
use tempfile::TempDir;

struct SharedRealBundle {
    _tempdir: TempDir,
    _bundle: ExtractedBundle,
    catalog: GameCatalog,
}

static REAL_BUNDLE: OnceLock<Option<SharedRealBundle>> = OnceLock::new();

fn real_catalog() -> Option<&'static SharedRealBundle> {
    REAL_BUNDLE
        .get_or_init(|| {
            let install = detect_melvor_install(None).ok()?;
            let tempdir = TempDir::new().expect("failed to create temp dir for bundle extraction");
            let bundle = extract_game_bundle(&install, tempdir.path())
                .expect("failed to extract real Melvor Idle 2 bundle");
            let catalog =
                load_catalog(&bundle).expect("failed to load GameCatalog from real bundle");
            Some(SharedRealBundle {
                _tempdir: tempdir,
                _bundle: bundle,
                catalog,
            })
        })
        .as_ref()
}

#[test]
fn test_load_real_melvor_base_catalog() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping real MelvorBase test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;

    // Verify all 5 GlobalModifierDescriptions + 318 ComponentModifierDescriptions load.
    assert_eq!(
        catalog.global_modifier_descriptions.len(),
        5,
        "expected all 5 GlobalModifierDescriptions"
    );
    assert_eq!(
        catalog.component_modifier_descriptions.len(),
        318,
        "expected all 318 ComponentModifierDescriptions"
    );

    // Verify all 9 Item.Capabilities parse with live items.
    let mut cap_equipment = 0usize;
    let mut cap_toolbelt = 0usize;
    let mut cap_weapon = 0usize;
    let mut cap_food = 0usize;
    let mut cap_openable = 0usize;
    let mut cap_hunting_trap = 0usize;
    let mut cap_bury = 0usize;
    let mut cap_compost = 0usize;
    let mut cap_fishing_bait = 0usize;

    for item in catalog.items.values() {
        if item.capabilities.equipment.is_some() {
            cap_equipment += 1;
        }
        if item.capabilities.toolbelt.is_some() {
            cap_toolbelt += 1;
        }
        if item.capabilities.weapon.is_some() {
            cap_weapon += 1;
        }
        if item.capabilities.food.is_some() {
            cap_food += 1;
        }
        if item.capabilities.openable.is_some() {
            cap_openable += 1;
        }
        if item.capabilities.hunting_trap.is_some() {
            cap_hunting_trap += 1;
        }
        if item.capabilities.bury.is_some() {
            cap_bury += 1;
        }
        if item.capabilities.compost.is_some() {
            cap_compost += 1;
        }
        if item.capabilities.fishing_bait.is_some() {
            cap_fishing_bait += 1;
        }
    }

    assert!(
        cap_equipment > 500,
        "Equipment capability count too low: {cap_equipment}"
    );
    assert!(
        cap_toolbelt > 300,
        "Toolbelt capability count too low: {cap_toolbelt}"
    );
    assert!(
        cap_weapon > 150,
        "Weapon capability count too low: {cap_weapon}"
    );
    assert!(cap_food > 40, "Food capability count too low: {cap_food}");
    assert!(
        cap_openable > 25,
        "Openable capability count too low: {cap_openable}"
    );
    assert!(
        cap_hunting_trap > 20,
        "HuntingTrap capability count too low: {cap_hunting_trap}"
    );
    assert!(cap_bury >= 8, "Bury capability count too low: {cap_bury}");
    assert!(
        cap_compost >= 5,
        "Compost capability count too low: {cap_compost}"
    );
    assert!(
        cap_fishing_bait >= 4,
        "FishingBait capability count too low: {cap_fishing_bait}"
    );

    // Verify localized display names resolve from en_GB.po.
    let normal_log = catalog
        .items
        .get("MelvorBase:NormalLog")
        .expect("MelvorBase:NormalLog must exist");
    assert_eq!(normal_log.display_name, "Normal Log");
    assert_eq!(
        normal_log.display_name_plural.as_deref(),
        Some("Normal Logs")
    );

    let glowfin = catalog
        .items
        .get("MelvorBase:Glowfin")
        .expect("MelvorBase:Glowfin must exist");
    let glowfin_food = glowfin
        .capabilities
        .food
        .as_ref()
        .expect("Glowfin must have Food capability");
    assert!(glowfin_food.base_healing > 0);
    assert!(
        glowfin_food
            .bonuses
            .as_ref()
            .is_some_and(|b| !b.component.is_empty()),
        "Glowfin food bonuses wrapper must parse component modifiers"
    );

    // Verify localized .po table actually populated and resolves modified strings too.
    assert!(catalog.localization.len() > 5000);
    assert_eq!(catalog.resolve_text("Normal Tree"), "Normal Tree");

    // Verify core normalized registries populated cleanly.
    assert!(!catalog.skills.is_empty());
    assert!(!catalog.woodcutting_recipes.is_empty());
    assert!(!catalog.mining_recipes.is_empty());
    assert!(!catalog.fishing_recipes.is_empty());
    assert!(!catalog.artisan_recipes.is_empty());
    assert!(!catalog.cooking_recipes.is_empty());
    assert!(!catalog.herblore_recipes.is_empty());
    assert!(!catalog.firemaking_recipes.is_empty());
    assert_eq!(catalog.equipment_set_bonuses.len(), 42);
    assert_eq!(catalog.toolbelt_slots.len(), 175);
    assert!(!catalog.shop_purchases.is_empty());
    assert_eq!(catalog.quests.len(), 17);
    assert_eq!(catalog.pets.len(), 25);
    assert_eq!(catalog.mastery_guild_ranks.len(), 175);
    assert_eq!(catalog.mastery_guild_bonuses.len(), 150);
    assert!(!catalog.mastery_guild_tasks.is_empty());
    assert_eq!(catalog.hunting_animals.len(), 44);
    assert_eq!(catalog.hunting_journal_bonuses.len(), 24);
    assert_eq!(catalog.agility_courses.len(), 38);
    assert_eq!(catalog.agility_techniques.len(), 5);
    assert_eq!(catalog.thieving_recipes.len(), 44);
    assert_eq!(catalog.thieving_distractions.len(), 36);
    assert_eq!(catalog.thieving_heist_bonuses.len(), 12);
    assert_eq!(catalog.astrology_constellations.len(), 12);
    assert_eq!(catalog.astrology_nodes.len(), 240);
    assert_eq!(catalog.farming_plots.len(), 47);
    assert_eq!(catalog.farming_recipes.len(), 49);
    assert_eq!(catalog.grain_mill_recipes.len(), 6);
    assert_eq!(catalog.ranching_lands.len(), 15);
    assert_eq!(catalog.ranching_enclosures.len(), 53);
    assert_eq!(catalog.ranching_animals.len(), 20);
    assert_eq!(catalog.ranching_animal_variants.len(), 138);
    assert_eq!(catalog.enemies.len(), 179);
    assert_eq!(catalog.combat_areas.len(), 40);
    assert_eq!(catalog.dungeons.len(), 14);
    assert_eq!(catalog.slayer_masters.len(), 10);
    assert_eq!(catalog.prayers.len(), 41);
    assert_eq!(catalog.magic_spells.len(), 48);
    assert_eq!(catalog.imbuements.len(), 16);
    assert_eq!(catalog.day_segments.len(), 3);
    assert_eq!(catalog.weather_types.len(), 2);

    // Real unmodified v0.11.9 MelvorBase.json should produce zero unmodeled schema warnings.
    assert!(
        catalog.unmodeled_schema_warnings.is_empty(),
        "unexpected schema warnings on real v0.11.9 MelvorBase.json: {:?}",
        &catalog.unmodeled_schema_warnings[..catalog.unmodeled_schema_warnings.len().min(10)]
    );
}

#[test]
fn test_tier1_strips_bonfires_and_unreachable_items_even_when_preview_locked() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping real Tier-1 test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;
    let profile = PlayerProfile::default();

    // 1. FiremakingBonfire & ShopPurchase:UnlockBonfire are completely stripped.
    assert!(
        catalog.firemaking_bonfires.is_empty(),
        "all FiremakingBonfire entries must be stripped in Tier-1"
    );
    assert_eq!(catalog.tier1_stats.raw_bonfires, 8);
    assert_eq!(catalog.tier1_stats.live_bonfires, 0);
    assert_eq!(catalog.tier1_stats.raw_items, 1811);
    assert_eq!(catalog.tier1_stats.live_items, 1792);
    assert_eq!(catalog.tier1_stats.stripped_items.len(), 19);
    assert_eq!(catalog.tier1_stats.raw_enemies, 192);
    assert_eq!(catalog.tier1_stats.live_enemies, 179);
    assert_eq!(catalog.tier1_stats.raw_shop_purchases, 500);
    assert_eq!(catalog.tier1_stats.live_shop_purchases, 461);
    assert_eq!(catalog.tier1_stats.raw_equipment_slots, 12);
    assert_eq!(catalog.tier1_stats.live_equipment_slots, 11);
    assert_eq!(catalog.tier1_stats.raw_prayer_slots, 3);
    assert_eq!(catalog.tier1_stats.live_prayer_slots, 2);
    assert_eq!(catalog.tier1_stats.raw_farming_categories, 8);
    assert_eq!(catalog.tier1_stats.live_farming_categories, 7);
    assert!(
        !catalog
            .shop_purchases
            .contains_key("MelvorBase:UnlockBonfire"),
        "ShopPurchase:UnlockBonfire (Level 121) must be stripped in Tier-1"
    );

    // 2. Impossible-level (> 120) slots & stubbed Distillery category are strictly absent.
    assert!(
        !catalog.equipment_slots.contains_key("MelvorBase:RingSlot2"),
        "EquipmentSlot:RingSlot2 (Level 150) must be stripped in Tier-1"
    );
    assert!(
        !catalog
            .prayer_slots
            .contains_key("MelvorBase:UniqueCombatSlot"),
        "PrayerSlot:UniqueCombatSlot (Level 150) must be stripped in Tier-1"
    );
    assert!(
        !catalog
            .farming_categories
            .contains_key("MelvorBase:Distillery"),
        "FarmingCategory:Distillery (stubbed/unwired) must be stripped in Tier-1"
    );

    // 3. Unattached EntityConfig objects & zero-source unreachable items are strictly absent.
    let stripped_items = [
        "MelvorBase:DefaultWeapon",
        "MelvorBase:DustRune",
        "MelvorBase:LavaRune",
        "MelvorBase:MistRune",
        "MelvorBase:MudRune",
        "MelvorBase:SmokeRune",
        "MelvorBase:SteamRune",
        "MelvorBase:BlackGrape",
        "MelvorBase:Baarley",
        "MelvorBase:Rivergrass",
        "MelvorBase:EmptyDrakeNest",
        "MelvorBase:TreasureChest",
        "MelvorBase:ToolbeltOPnessItem",
        "MelvorBase:ToragTrap",
    ];
    for item_id in stripped_items {
        assert!(
            !catalog.items.contains_key(item_id),
            "unreachable item {item_id} must be stripped in Tier-1"
        );
        // Querying AcquisitionIndex with preview_locked = true STILL returns nothing!
        assert!(
            catalog
                .acquisition_index
                .sources_for_item(item_id, &profile, true)
                .is_empty(),
            "sources_for_item({item_id}, preview_locked=true) must still be empty for Tier-1 stripped item"
        );
    }

    // Zero live items reference missing_artwork.png, and every live item has at least one live non-bank source.
    for (item_id, item) in &catalog.items {
        assert!(
            !item.icon.contains("missing_artwork.png"),
            "live item {item_id} unexpectedly references missing_artwork.png"
        );
        let sources = catalog
            .acquisition_index
            .sources_for_item(item_id, &profile, true);
        assert!(
            sources
                .iter()
                .any(|s| !matches!(s.kind, SourceKind::UseBankStock)),
            "live item {item_id} has zero live acquisition sources"
        );
    }

    // Unattached enemies, quests, pets, imbuements, and shop purchases must be stripped.
    assert!(!catalog.enemies.contains_key("MelvorBase:KingOyadazminis"));
    assert!(!catalog.enemies.contains_key("MelvorBase:Rassal"));
    assert!(!catalog.imbuements.contains_key("MelvorBase:AsphyxiateI"));
    assert!(!catalog.pets.contains_key("MelvorBase:WoodcuttingMasterPet"));
    assert!(!catalog.shop_purchases.contains_key("MelvorBase:CopperAxe"));
    assert!(
        !catalog
            .thieving_heist_bonuses
            .contains_key("MelvorBase:DeepMine4")
    );
    assert!(
        !catalog
            .thieving_heist_bonuses
            .contains_key("MelvorBase:ForbiddenLibrary4")
    );
    assert!(
        !catalog
            .thieving_heist_bonuses
            .contains_key("MelvorBase:PalaceVault4")
    );
    assert!(
        !catalog
            .thieving_heist_bonuses
            .contains_key("MelvorBase:StolenGoods4")
    );

    // 4. Live Early Access objects that still reference missing_artwork.png in v0.11.9 MUST be preserved!
    assert!(
        catalog.shop_purchases.contains_key("MelvorBase:AutoEat2"),
        "live ShopPurchase:AutoEat2 must NOT be accidentally stripped"
    );
    assert!(
        catalog.shop_purchases.contains_key("MelvorBase:AutoEat3"),
        "live ShopPurchase:AutoEat3 must NOT be accidentally stripped"
    );
    assert!(
        catalog
            .fishing_recipes
            .contains_key("MelvorBase:ShallowPools"),
        "live FishingRecipe:ShallowPools must NOT be accidentally stripped"
    );
    assert!(
        catalog.combat_areas.contains_key("MelvorBase:GolbinForest"),
        "live CombatArea:GolbinForest must NOT be accidentally stripped"
    );
    assert!(
        catalog.dungeons.contains_key("MelvorBase:HobgolbinCamp"),
        "live Dungeon:HobgolbinCamp must NOT be accidentally stripped"
    );
    assert!(
        !catalog.agility_obstacles.is_empty(),
        "live AgilityObstacles must NOT be accidentally stripped"
    );

    // 5. Selectable lists with preview_locked = true STILL never expose any Tier-1 stripped content.
    let selectable_shops = catalog.selectable_shop_purchases(&profile, true);
    assert!(
        !selectable_shops
            .iter()
            .any(|s| s.id == "MelvorBase:UnlockBonfire" || s.id == "MelvorBase:CopperAxe")
    );
    assert!(
        selectable_shops
            .iter()
            .any(|s| s.id == "MelvorBase:AutoEat2"),
        "AutoEat2 must appear in selectable shop purchases with preview_locked=true"
    );

    let selectable_equip_slots = catalog.selectable_equipment_slots(&profile, true);
    assert!(
        !selectable_equip_slots
            .iter()
            .any(|s| s.id == "MelvorBase:RingSlot2")
    );

    let selectable_prayer_slots = catalog.selectable_prayer_slots(&profile, true);
    assert!(
        !selectable_prayer_slots
            .iter()
            .any(|s| s.id == "MelvorBase:UniqueCombatSlot")
    );
}

#[test]
fn test_tier2_requirement_gating_level_shop_quest_mastery() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping real Tier-2 test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;
    let mut profile = PlayerProfile::default();

    // 1. Level-gated Woodcutting recipe (OakTree requires Woodcutting > 1).
    let oak = catalog
        .woodcutting_recipes
        .get("MelvorBase:OakTree")
        .expect("MelvorBase:OakTree must exist");
    let oak_status_locked = evaluate_requirements(&oak.requirements, &profile, catalog);
    assert!(
        matches!(oak_status_locked, RequirementStatus::Locked(ref unmet) if !unmet.is_empty()),
        "OakTree should be Locked at level 1, got {oak_status_locked:?}"
    );
    assert!(
        !catalog
            .acquisition_index
            .sources_for_item("MelvorBase:OakLog", &profile, false)
            .iter()
            .any(|s| s.source_id == "gather:MelvorBase:Woodcutting:MelvorBase:OakTree"),
        "OakTree source must be hidden at level 1 when preview_locked=false"
    );
    let oak_preview = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:OakLog", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Woodcutting:MelvorBase:OakTree")
        .expect("OakTree source must appear badged when preview_locked=true");
    assert!(matches!(oak_preview.status, RequirementStatus::Locked(ref u) if !u.is_empty()));

    profile.set_skill_level("MelvorBase:Woodcutting", 99);
    assert_eq!(
        evaluate_requirements(&oak.requirements, &profile, catalog),
        RequirementStatus::Unlocked
    );
    assert!(
        catalog
            .acquisition_index
            .sources_for_item("MelvorBase:OakLog", &profile, false)
            .iter()
            .any(
                |s| s.source_id == "gather:MelvorBase:Woodcutting:MelvorBase:OakTree"
                    && s.status.is_unlocked()
            )
    );

    // 2. ShopPurchase-gated ToolbeltSlot (CombatUtility1) & CombatArea (DrearyBarrens).
    let combat_util_1 = catalog
        .toolbelt_slots
        .get("MelvorBase:CombatUtility1")
        .expect("MelvorBase:CombatUtility1 must exist");
    assert!(matches!(
        evaluate_requirements(&combat_util_1.unlock_requirements, &profile, catalog),
        RequirementStatus::Locked(_)
    ));
    assert!(
        !catalog
            .selectable_toolbelt_slots(&profile, false)
            .iter()
            .any(|s| s.id == "MelvorBase:CombatUtility1")
    );
    let util1_preview = catalog
        .selectable_toolbelt_slots(&profile, true)
        .into_iter()
        .find(|s| s.id == "MelvorBase:CombatUtility1")
        .expect("CombatUtility1 must appear when preview_locked=true");
    assert!(matches!(util1_preview.status, RequirementStatus::Locked(ref u) if !u.is_empty()));
    let dreary = catalog
        .combat_areas
        .get("MelvorBase:DrearyBarrens")
        .expect("MelvorBase:DrearyBarrens must exist");
    assert!(matches!(
        evaluate_requirements(&dreary.unlock_requirements, &profile, catalog),
        RequirementStatus::Locked(_)
    ));

    // Satisfy each shop requirement directly from the catalog's requirement data.
    for req in combat_util_1
        .unlock_requirements
        .iter()
        .chain(dreary.unlock_requirements.iter())
    {
        if let RequirementKind::ShopPurchase {
            purchase_id,
            amount,
        } = &req.kind
        {
            profile.set_shop_purchase(purchase_id.clone(), *amount);
        }
    }
    assert_eq!(
        evaluate_requirements(&combat_util_1.unlock_requirements, &profile, catalog),
        RequirementStatus::Unlocked
    );
    assert_eq!(
        evaluate_requirements(&dreary.unlock_requirements, &profile, catalog),
        RequirementStatus::Unlocked
    );

    // 3. QuestComplete-gated CombatArea (SiltedOasis).
    let silted = catalog
        .combat_areas
        .get("MelvorBase:SiltedOasis")
        .expect("MelvorBase:SiltedOasis must exist");
    assert!(matches!(
        evaluate_requirements(&silted.unlock_requirements, &profile, catalog),
        RequirementStatus::Locked(_)
    ));
    // Verify hidden when preview_locked=false, badged Locked when preview_locked=true.
    let areas_hidden = catalog.selectable_combat_areas(&profile, false);
    assert!(
        !areas_hidden
            .iter()
            .any(|a| a.id == "MelvorBase:SiltedOasis")
    );
    let areas_preview = catalog.selectable_combat_areas(&profile, true);
    let silted_preview = areas_preview
        .iter()
        .find(|a| a.id == "MelvorBase:SiltedOasis")
        .expect("SiltedOasis should appear when preview_locked=true");
    assert!(matches!(silted_preview.status, RequirementStatus::Locked(ref u) if !u.is_empty()));

    for req in &silted.unlock_requirements {
        if let RequirementKind::QuestComplete { quest_id } = &req.kind {
            profile.complete_quest(quest_id.clone());
        }
    }
    assert_eq!(
        evaluate_requirements(&silted.unlock_requirements, &profile, catalog),
        RequirementStatus::Unlocked
    );
    assert!(
        catalog
            .selectable_combat_areas(&profile, false)
            .iter()
            .any(|a| a.id == "MelvorBase:SiltedOasis")
    );

    // 4. MasteryGuildRank-gated ToolbeltSlot (WoodcuttingUtility2) & ShopPurchase (Cheese).
    let wc_util_2 = catalog
        .toolbelt_slots
        .get("MelvorBase:WoodcuttingUtility2")
        .expect("MelvorBase:WoodcuttingUtility2 must exist");
    assert!(matches!(
        evaluate_requirements(&wc_util_2.unlock_requirements, &profile, catalog),
        RequirementStatus::Locked(_)
    ));
    let cheese_shop = catalog
        .shop_purchases
        .get("MelvorBase:Cheese")
        .expect("MelvorBase:Cheese must exist");
    assert!(matches!(
        evaluate_requirements(&cheese_shop.requirements, &profile, catalog),
        RequirementStatus::Locked(_)
    ));

    for req in wc_util_2
        .unlock_requirements
        .iter()
        .chain(cheese_shop.requirements.iter())
    {
        if let RequirementKind::MasteryGuildRank { skill_id, rank_id } = &req.kind {
            profile.unlock_mastery_guild_rank(skill_id.clone(), rank_id.clone());
        }
    }
    assert_eq!(
        evaluate_requirements(&wc_util_2.unlock_requirements, &profile, catalog),
        RequirementStatus::Unlocked
    );
    assert_eq!(
        evaluate_requirements(&cheese_shop.requirements, &profile, catalog),
        RequirementStatus::Unlocked
    );

    // Verify higher MasteryGuildRank in the same skill satisfies lower rank prerequisites.
    let mut higher_rank_profile = PlayerProfile::default();
    if let Some(highest_cooking_rank) = catalog
        .mastery_guild_ranks
        .values()
        .filter(|r| r.skill_id.as_deref() == Some("MelvorBase:Cooking"))
        .max_by(|a, b| {
            a.point_percent_required
                .total_cmp(&b.point_percent_required)
        })
    {
        higher_rank_profile
            .unlock_mastery_guild_rank("MelvorBase:Cooking", highest_cooking_rank.id.clone());
        assert_eq!(
            evaluate_requirements(&cheese_shop.requirements, &higher_rank_profile, catalog),
            RequirementStatus::Unlocked
        );
    }

    // 5. Verify ConditionGroup IsOr boolean semantics (OR group satisfied if any branch met).
    let or_reqs = vec![
        Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Mining".to_string(),
                level: 50,
            },
        },
        Requirement {
            is_or: true,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:MQ1".to_string(),
            },
        },
    ];
    let mut fresh = PlayerProfile::default();
    assert!(matches!(
        evaluate_requirements(&or_reqs, &fresh, catalog),
        RequirementStatus::Locked(_)
    ));
    fresh.complete_quest("MelvorBase:MQ1");
    assert_eq!(
        evaluate_requirements(&or_reqs, &fresh, catalog),
        RequirementStatus::Unlocked
    );
}

#[test]
fn test_unknown_patch_modifier_retained_as_warning() {
    let fixture_json = r#"{
        "Namespace": "MelvorBase",
        "FutureTopLevelFlag": true,
        "GlobalModifierDescriptions": [
            {
                "StatGroup": "GlobalPercentXpGained",
                "TemplateString": "{Value:+0.##%;-#.##%} Global Skill Experience",
                "Kind": "Positive"
            }
        ],
        "ComponentModifierDescriptions": [
            {
                "Key": {
                    "Stat": {
                        "StatsType": "MelvorBase:WoodcuttingAction",
                        "Name": "PercentInterval"
                    },
                    "LocalContextObjectCombination": ["Component"]
                },
                "TemplateString": "{Value:+0.##%;-#.##%} interval"
            }
        ],
        "Objects": {
            "Currency": [
                {
                    "Id": "GoldPieces",
                    "DisplayName": "Gold Pieces",
                    "DisplayNameShort": "GP",
                    "Icon": "res://Assets/Currencies/GoldPieces.svg",
                    "DisplayPriority": 0
                }
            ],
            "Item": [
                {
                    "Id": "PatchLog",
                    "DisplayName": { "Singular": "Patch Log", "Plural": "Patch Logs" },
                    "Description": null,
                    "Icon": "res://Assets/Items/NormalLog.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 5 },
                    "Capabilities": {
                        "MelvorBase:Equipment": {
                            "Type": "MelvorBase:Helmet",
                            "OccupiesSlots": null,
                            "Requirements": [
                                {
                                    "Type": "MelvorBase:FuturePatchRequirement",
                                    "Data": { "IsOr": false, "Foo": 123 }
                                }
                            ],
                            "Stats": { "Stats": [], "PowerRatings": [], "ProtectionRatings": [] },
                            "Bonuses": {
                                "Global": [
                                    {
                                        "StatGroup": "MelvorBase:FuturePatchStat",
                                        "Value": 0.25,
                                        "Condition": null,
                                        "Scaling": null
                                    }
                                ],
                                "Component": [
                                    {
                                        "Stat": {
                                            "StatsType": "MelvorBase:FuturePatchStat",
                                            "Name": "FutureBonus"
                                        },
                                        "Value": 1.5,
                                        "LocalContext": null,
                                        "FromContext": null,
                                        "Condition": null,
                                        "Scaling": null
                                    }
                                ],
                                "CombatEffect": []
                            },
                            "CanEquipQuantity": false,
                            "Attacks": null,
                            "AmmoType": null,
                            "ConsumesOn": null
                        }
                    },
                    "BankTags": [],
                    "IgnoreCompletion": false,
                    "FuturePatchItemField": "hello_from_future_patch"
                }
            ],
            "WoodcuttingRecipe": [
                {
                    "Id": "PatchTree",
                    "DisplayName": "Patch Tree",
                    "Media": "res://Assets/Skills/Woodcutting/NormalTree.png",
                    "Category": "MelvorBase:Trees",
                    "BaseExperience": 10,
                    "BaseInterval": 1000,
                    "Product": { "Item": "MelvorBase:PatchLog", "Quantity": 1 },
                    "BaseMaxHealth": 5,
                    "RandomProductsPerHit": [],
                    "RandomProductsPerCut": [],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Woodcutting": {
                "Recipes": [{ "Priority": 0, "Id": "MelvorBase:PatchTree" }]
            }
        }
    }"#;

    let fixture_po = r#"
msgid ""
msgstr ""

msgid "Patch Log"
msgstr "Patch Log (Localised)"
"#;

    let catalog = load_catalog_from_str(fixture_json, fixture_po, HashMap::new())
        .expect("load_catalog must succeed cleanly despite unknown patch fields & modifiers");

    let item = catalog
        .items
        .get("MelvorBase:PatchLog")
        .expect("PatchLog must be reachable from PatchTree");
    assert_eq!(item.display_name, "Patch Log (Localised)");

    assert!(
        catalog.unmodeled_schema_warnings.iter().any(|w| {
            w.kind == SchemaWarningKind::UnknownField && w.key == "FuturePatchItemField"
        }),
        "expected UnknownField warning for FuturePatchItemField, got: {:?}",
        catalog.unmodeled_schema_warnings
    );
    assert!(
        catalog.unmodeled_schema_warnings.iter().any(|w| {
            w.kind == SchemaWarningKind::UnknownModifier
                && w.key.contains("MelvorBase:FuturePatchStat")
        }),
        "expected UnknownModifier warning for MelvorBase:FuturePatchStat, got: {:?}",
        catalog.unmodeled_schema_warnings
    );
    assert!(
        catalog.unmodeled_schema_warnings.iter().any(|w| {
            w.kind == SchemaWarningKind::UnknownRequirement
                && w.key == "MelvorBase:FuturePatchRequirement"
        }),
        "expected UnknownRequirement warning for MelvorBase:FuturePatchRequirement, got: {:?}",
        catalog.unmodeled_schema_warnings
    );
}

#[test]
fn test_acquisition_index_covers_multi_source_items_and_slayer_coins() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping real acquisition test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;
    let index: &AcquisitionIndex = &catalog.acquisition_index;

    // 1. Multi-source item: MelvorBase:IronArrows has Recipe (Fletching) + Gathering (Thieving) + CombatDrop (RedSlime) + ShopPurchase + UseBankStock.
    let mut maxed = PlayerProfile::default();
    for skill_id in catalog.skills.keys() {
        maxed.set_skill_level(skill_id.clone(), 99);
    }

    let iron_arrow_sources = index.sources_for_item("MelvorBase:IronArrows", &maxed, true);
    assert!(
        iron_arrow_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::Recipe { .. })),
        "IronArrows should have a Recipe source: {iron_arrow_sources:?}"
    );
    assert!(
        iron_arrow_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::Gathering { .. })),
        "IronArrows should have a Gathering/Thieving source: {iron_arrow_sources:?}"
    );
    assert!(
        iron_arrow_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::CombatDrop { .. })),
        "IronArrows should have a CombatDrop source: {iron_arrow_sources:?}"
    );
    assert!(
        iron_arrow_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::ShopPurchase { .. })),
        "IronArrows should have a ShopPurchase source: {iron_arrow_sources:?}"
    );
    assert!(
        iron_arrow_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::UseBankStock)),
        "IronArrows should include UseBankStock: {iron_arrow_sources:?}"
    );

    // Also verify MelvorBase:Stone has Mining + Thieving + CombatDrop + Openable + UseBankStock.
    let stone_sources = index.sources_for_item("MelvorBase:Stone", &maxed, true);
    assert!(stone_sources.iter().any(|s| matches!(
        &s.kind,
        SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Mining"
    )));
    assert!(
        stone_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::CombatDrop { .. }))
    );
    assert!(
        stone_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::Openable { .. }))
    );
    assert!(
        stone_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::UseBankStock))
    );

    // 2. MelvorBase:SlayerCoins indexes eligible SlayerMasters (respecting Tier-2 level gating).
    let fresh = PlayerProfile::default();
    let slayer_sources_lvl1 = index.sources_for_currency("MelvorBase:SlayerCoins", &fresh, false);
    assert!(
        slayer_sources_lvl1.iter().any(|s| matches!(
            &s.kind,
            SourceKind::SlayerMaster { master_id } if master_id == "MelvorBase:Kuren"
        )),
        "Level-1 profile must have Kuren unlocked for SlayerCoins: {slayer_sources_lvl1:?}"
    );
    assert!(
        !slayer_sources_lvl1.iter().any(|s| matches!(
            &s.kind,
            SourceKind::SlayerMaster { master_id } if master_id == "MelvorBase:Zaos"
        )),
        "Level-1 profile must NOT have level-95 Zaos unlocked when preview_locked=false"
    );

    // With preview_locked=true, all 10 SlayerMasters appear (with higher-level ones Locked).
    let slayer_sources_preview = index.sources_for_currency("MelvorBase:SlayerCoins", &fresh, true);
    let slayer_master_count = slayer_sources_preview
        .iter()
        .filter(|s| matches!(s.kind, SourceKind::SlayerMaster { .. }))
        .count();
    assert_eq!(
        slayer_master_count, 10,
        "all 10 live SlayerMasters must be indexed"
    );
    let zaos_preview = slayer_sources_preview
        .iter()
        .find(|s| matches!(&s.kind, SourceKind::SlayerMaster { master_id } if master_id == "MelvorBase:Zaos"))
        .expect("Zaos should appear when preview_locked=true");
    assert!(matches!(zaos_preview.status, RequirementStatus::Locked(_)));

    // With Slayer level 99, all 10 SlayerMasters are Unlocked even when preview_locked=false.
    let slayer_sources_maxed = index.sources_for_currency("MelvorBase:SlayerCoins", &maxed, false);
    let unlocked_masters = slayer_sources_maxed
        .iter()
        .filter(|s| matches!(s.kind, SourceKind::SlayerMaster { .. }))
        .count();
    assert_eq!(unlocked_masters, 10);

    // 3. PrayerPoints indexes BuryItem sources & Firemaking currency rewards.
    let prayer_sources = index.sources_for_currency("MelvorBase:PrayerPoints", &maxed, false);
    assert!(
        prayer_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::BuryItem { .. })),
        "PrayerPoints must index BuryItem sources"
    );
    assert!(
        prayer_sources.iter().any(|s| matches!(
            &s.kind,
            SourceKind::Recipe { skill_id, .. } if skill_id == "MelvorBase:Firemaking"
        )),
        "PrayerPoints must index Firemaking currency rewards"
    );

    // 4. GoldPieces indexes Combat/Thieving/Dungeon/Quest GP sources.
    let gp_sources = index.sources_for_currency("MelvorBase:GoldPieces", &maxed, false);
    assert!(
        gp_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::CombatDrop { .. }))
    );
    assert!(gp_sources.iter().any(|s| matches!(
        &s.kind,
        SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Thieving"
    )));
}

#[test]
fn test_synthetic_tier1_strips_cycles_impossible_levels_and_bonfires() {
    let fixture_json = r#"{
        "Namespace": "MelvorBase",
        "GlobalModifierDescriptions": [],
        "ComponentModifierDescriptions": [],
        "Objects": {
            "Currency": [
                {
                    "Id": "GoldPieces",
                    "DisplayName": "Gold Pieces",
                    "DisplayNameShort": "GP",
                    "Icon": "res://Assets/Currencies/GoldPieces.svg",
                    "DisplayPriority": 0
                }
            ],
            "Item": [
                {
                    "Id": "RootOre",
                    "DisplayName": "Root Ore",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 },
                    "Capabilities": {},
                    "BankTags": [],
                    "IgnoreCompletion": false
                },
                {
                    "Id": "CycleA",
                    "DisplayName": "Cycle A",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 },
                    "Capabilities": {},
                    "BankTags": [],
                    "IgnoreCompletion": false
                },
                {
                    "Id": "CycleB",
                    "DisplayName": "Cycle B",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 },
                    "Capabilities": {},
                    "BankTags": [],
                    "IgnoreCompletion": false
                },
                {
                    "Id": "ImpossibleBar",
                    "DisplayName": "Impossible Bar",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 },
                    "Capabilities": {},
                    "BankTags": [],
                    "IgnoreCompletion": false
                }
            ],
            "MiningRecipe": [
                {
                    "Id": "RootRock",
                    "DisplayName": "Root Rock",
                    "Media": "res://Assets/Skills/Mining/Stone.png",
                    "BaseExperience": 5,
                    "BaseInterval": 1000,
                    "BaseProductChance": 0.5,
                    "Product": { "Item": "MelvorBase:RootOre", "Quantity": 1 },
                    "RandomProductsPerHit": [],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "ArtisanRecipe": [
                {
                    "Id": "MakeCycleB",
                    "DisplayName": "Make Cycle B",
                    "BaseExperience": 1,
                    "BaseInterval": 1000,
                    "Steps": 1,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:CycleA", "Quantity": 1 }], "Currencies": [] },
                    "Products": [{ "Item": "MelvorBase:CycleB", "Quantity": 1, "Chance": 1.0 }],
                    "Requirements": [],
                    "DisplayRequirements": []
                },
                {
                    "Id": "MakeCycleA",
                    "DisplayName": "Make Cycle A",
                    "BaseExperience": 1,
                    "BaseInterval": 1000,
                    "Steps": 1,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:CycleB", "Quantity": 1 }], "Currencies": [] },
                    "Products": [{ "Item": "MelvorBase:CycleA", "Quantity": 1, "Chance": 1.0 }],
                    "Requirements": [],
                    "DisplayRequirements": []
                },
                {
                    "Id": "MakeImpossible",
                    "DisplayName": "Make Impossible",
                    "BaseExperience": 1,
                    "BaseInterval": 1000,
                    "Steps": 1,
                    "Ingredients": { "Items": [{ "Item": "MelvorBase:RootOre", "Quantity": 1 }], "Currencies": [] },
                    "Products": [{ "Item": "MelvorBase:ImpossibleBar", "Quantity": 1, "Chance": 1.0 }],
                    "Requirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": {
                                "Component": { "Entity": "MelvorBase:Smithing", "Component": "Experience" },
                                "Level": 121,
                                "IsOr": false
                            }
                        }
                    ],
                    "DisplayRequirements": []
                }
            ],
            "FiremakingBonfire": [
                {
                    "Id": "Normal",
                    "DisplayName": "Normal Bonfire",
                    "Icon": "res://Assets/Icons/missing_artwork.png",
                    "MaxDuration": 8,
                    "Bonuses": null,
                    "Costs": null,
                    "Requirements": []
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Mining": {
                "Recipes": [{ "Priority": 0, "Id": "MelvorBase:RootRock" }]
            },
            "MelvorBase:Smithing": {
                "Recipes": [
                    { "Priority": 0, "Id": "MelvorBase:MakeCycleA" },
                    { "Priority": 0, "Id": "MelvorBase:MakeCycleB" },
                    { "Priority": 0, "Id": "MelvorBase:MakeImpossible" }
                ]
            },
            "MelvorBase:Firemaking": {
                "Bonfires": [{ "Priority": 0, "Id": "MelvorBase:Normal" }]
            }
        }
    }"#;

    let catalog = load_catalog_from_str(fixture_json, "", HashMap::new())
        .expect("synthetic fixture must load cleanly");
    let profile = PlayerProfile::default();

    assert!(catalog.items.contains_key("MelvorBase:RootOre"));
    assert!(!catalog.items.contains_key("MelvorBase:CycleA"));
    assert!(!catalog.items.contains_key("MelvorBase:CycleB"));
    assert!(!catalog.items.contains_key("MelvorBase:ImpossibleBar"));
    assert!(catalog.firemaking_bonfires.is_empty());
    assert!(catalog.artisan_recipes.is_empty());

    assert!(
        catalog
            .acquisition_index
            .sources_for_item("MelvorBase:CycleA", &profile, true)
            .is_empty()
    );
    assert!(
        catalog
            .acquisition_index
            .sources_for_item("MelvorBase:ImpossibleBar", &profile, true)
            .is_empty()
    );
}

#[test]
fn test_patch_resilience_unknown_collection_capability_condition_and_scaling() {
    let fixture_json = r#"{
        "Namespace": "MelvorBase",
        "GlobalModifierDescriptions": [
            {
                "StatGroup": "FutureGlobalDescStat",
                "TemplateString": "+{Value} future global",
                "Kind": "Positive"
            }
        ],
        "ComponentModifierDescriptions": [
            {
                "Key": {
                    "Stat": { "StatsType": "MelvorBase:FutureSkill", "Name": "FutureStat" },
                    "LocalContextObjectCombination": ["Component"]
                },
                "TemplateString": "+{Value} future component"
            }
        ],
        "Objects": {
            "FutureSkillRecipe": [{ "Id": "NewThing", "DisplayName": "New Thing" }],
            "Item": [
                {
                    "Id": "MagicOrb",
                    "DisplayName": "Magic Orb",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 10 },
                    "Capabilities": {
                        "MelvorBase:FutureCapability": { "Power": 99 },
                        "MelvorBase:Equipment": {
                            "Type": "MelvorBase:Helmet",
                            "OccupiesSlots": null,
                            "Requirements": [],
                            "Stats": { "Stats": [], "PowerRatings": [], "ProtectionRatings": [] },
                            "Bonuses": {
                                "Global": [],
                                "Component": [
                                    {
                                        "Stat": { "StatsType": "MelvorBase:Experience", "Name": "PercentXPGained" },
                                        "Value": 0.1,
                                        "LocalContext": null,
                                        "FromContext": null,
                                        "Condition": { "Type": "MelvorBase:FutureCondition", "Data": {} },
                                        "Scaling": { "Type": "MelvorBase:FutureScaling", "Data": {} }
                                    }
                                ],
                                "CombatEffect": []
                            },
                            "CanEquipQuantity": false,
                            "Attacks": null,
                            "AmmoType": null,
                            "ConsumesOn": null
                        }
                    },
                    "BankTags": [],
                    "IgnoreCompletion": false
                }
            ],
            "WoodcuttingRecipe": [
                {
                    "Id": "OrbTree",
                    "DisplayName": "Orb Tree",
                    "Media": "res://Assets/Skills/Woodcutting/NormalTree.png",
                    "BaseExperience": 10,
                    "BaseInterval": 1000,
                    "Product": { "Item": "MelvorBase:MagicOrb", "Quantity": 1 },
                    "BaseMaxHealth": 5,
                    "RandomProductsPerHit": [],
                    "RandomProductsPerCut": [],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Woodcutting": {
                "Recipes": [{ "Priority": 0, "Id": "MelvorBase:OrbTree" }]
            }
        }
    }"#;

    let catalog = load_catalog_from_str(fixture_json, "", HashMap::new())
        .expect("future patch collections/capabilities/conditions/scalings must load cleanly");

    assert!(catalog.unmodeled_schema_warnings.iter().any(|w| {
        w.kind == SchemaWarningKind::UnknownObjectCollection && w.key == "FutureSkillRecipe"
    }));
    assert!(catalog.unmodeled_schema_warnings.iter().any(|w| {
        w.kind == SchemaWarningKind::UnknownCapability && w.key == "MelvorBase:FutureCapability"
    }));
    assert!(catalog.unmodeled_schema_warnings.iter().any(|w| {
        w.kind == SchemaWarningKind::UnknownCondition && w.key == "MelvorBase:FutureCondition"
    }));
    assert!(catalog.unmodeled_schema_warnings.iter().any(|w| {
        w.kind == SchemaWarningKind::UnknownScaling && w.key == "MelvorBase:FutureScaling"
    }));
    assert!(catalog.unmodeled_schema_warnings.iter().any(|w| {
        w.kind == SchemaWarningKind::UnknownModifier && w.key == "FutureGlobalDescStat"
    }));
    assert!(catalog.unmodeled_schema_warnings.iter().any(|w| {
        w.kind == SchemaWarningKind::UnknownModifier
            && w.key == "MelvorBase:FutureSkill::FutureStat"
    }));

    let orb = catalog.items.get("MelvorBase:MagicOrb").unwrap();
    assert!(
        orb.capabilities
            .unknown_capabilities
            .contains_key("MelvorBase:FutureCapability")
    );
}
