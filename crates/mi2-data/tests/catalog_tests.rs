use std::collections::HashMap;
use std::sync::OnceLock;

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{
    Requirement, RequirementKind, RequirementStatus, append_condition_group, evaluate_requirements,
};
use mi2_data::{GameCatalog, SchemaWarningKind, load_catalog, load_catalog_from_str};
use mi2_pck::extract_game_bundle;
use mi2_pck::steam::detect_melvor_install;
use tempfile::TempDir;

struct SharedRealBundle {
    catalog: GameCatalog,
}

static REAL_BUNDLE: OnceLock<Option<SharedRealBundle>> = OnceLock::new();

fn real_catalog() -> Option<&'static SharedRealBundle> {
    REAL_BUNDLE
        .get_or_init(|| {
            if let Some(base_path) = std::env::var_os("MI2_BASE_JSON") {
                let path = std::path::PathBuf::from(base_path);
                if path.is_file() {
                    let json = std::fs::read_to_string(&path).expect("read MI2_BASE_JSON");
                    let po = path
                        .parent()
                        .map(|d| d.join("en_GB.po"))
                        .filter(|p| p.is_file())
                        .and_then(|p| std::fs::read_to_string(p).ok())
                        .unwrap_or_default();
                    let catalog = load_catalog_from_str(&json, &po, HashMap::new())
                        .expect("load GameCatalog from MI2_BASE_JSON");
                    return Some(SharedRealBundle { catalog });
                }
            }
            let install = detect_melvor_install(None).ok()?;
            let tempdir = TempDir::new().expect("failed to create temp dir for bundle extraction");
            let bundle = extract_game_bundle(&install, tempdir.path())
                .expect("failed to extract real Melvor Idle 2 bundle");
            let catalog =
                load_catalog(&bundle).expect("failed to load GameCatalog from real bundle");
            // Only retain parsed data. Static OnceLocks never drop a TempDir.
            Some(SharedRealBundle { catalog })
        })
        .as_ref()
}

#[test]
fn sidebar_resolves_navigation_ids_and_preserves_equal_priorities() {
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "LegacySkillNavigationOption": [
                {"Id":"Cut", "Entity":"MelvorBase:Woodcutting", "DisplayName":"Woodcutting"},
                {"Id":"Bow", "Entity":"MelvorBase:Fletching", "DisplayName":"Fletching"},
                {"Id":"Fire", "Entity":"MelvorBase:Firemaking", "DisplayName":"Firemaking"},
                {"Id":"Grow", "Entity":"MelvorBase:Farming", "DisplayName":"Farming", "Category":"MelvorBase:Passive"},
                {"Id":"Fight", "Entity":"MelvorBase:Attack", "DisplayName":"Attack", "Category":"MelvorBase:Combat"}
            ]
        },
        "EntityConfig": {"MelvorBase:Layout":{"LegacySidebarOptions":[
            {"Id":"MelvorBase:Fight"}, {"Id":"MelvorBase:Grow"},
            {"Id":"MelvorBase:Fire", "Priority":5}, {"Id":"MelvorBase:Cut"},
            {"Id":"MelvorBase:Missing"}, {"Id":"MelvorBase:Bow"}, {"Id":"MelvorBase:Cut"}
        ]}}
    }"#;
    let c = load_catalog_from_str(fixture, "", HashMap::new()).unwrap();
    assert_eq!(
        c.skill_sidebar_order,
        [
            "MelvorBase:Attack",
            "MelvorBase:Farming",
            "MelvorBase:Woodcutting",
            "MelvorBase:Fletching",
            "MelvorBase:Firemaking",
        ]
    );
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
    // Meet the shared combat gate before isolating the area's quest gate.
    profile.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    profile.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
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
fn filtered_sources_match_unlocked_previews_across_catalog() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping acquisition parity test without a local catalog");
        return;
    };
    let catalog = &shared.catalog;
    let index = &catalog.acquisition_index;
    let mut profile = PlayerProfile::default();
    for level in [1, 35, 99] {
        if level > 1 {
            for skill_id in catalog.skills.keys() {
                profile.set_skill_level(skill_id.clone(), level);
            }
            profile.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
            profile.claimable_quests = catalog.quests.keys().cloned().collect();
        }
        if level == 99 {
            profile.completed_quests = std::mem::take(&mut profile.claimable_quests);
            profile.mastery_guild_bonuses = catalog.mastery_guild_bonuses.keys().cloned().collect();
        }
        for id in catalog.items.keys() {
            let mut expected = index.sources_for_item(id, &profile, true);
            expected.retain(|s| s.status.is_unlocked());
            assert_eq!(
                index.sources_for_item(id, &profile, false),
                expected,
                "{id} at {level}"
            );
        }
        for id in catalog.currencies.keys() {
            let mut expected = index.sources_for_currency(id, &profile, true);
            expected.retain(|s| s.status.is_unlocked());
            assert_eq!(
                index.sources_for_currency(id, &profile, false),
                expected,
                "{id} at {level}"
            );
        }
    }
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
    maxed.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:NormalLog",
        50.,
    );
    maxed.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    maxed.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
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
    let mut fresh = PlayerProfile::default();
    assert!(
        index
            .sources_for_currency("MelvorBase:SlayerCoins", &fresh, false)
            .iter()
            .all(|s| !matches!(s.kind, SourceKind::SlayerMaster { .. }))
    );
    fresh.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    fresh.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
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

#[test]
fn dreamleaf_requires_yellowtail_bird_but_not_an_active_quest() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping real Dreamleaf test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;

    // ActiveHuntingAnimal rolls the full species table regardless of MQ13.
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hunting", 99);
    profile.set_skill_level("MelvorBase:Crafting", 3);
    profile.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);

    let weight =
        |p: &PlayerProfile| {
            catalog.acquisition_index.sources_for_item("MelvorBase:Dreamleaf", p, false)
            .into_iter().find(|s| s.source_id ==
                "gather:MelvorBase:Hunting:MelvorBase:YellowtailBird:MelvorBase:Dreamtail")
            .and_then(|s| s.expected_quantity_per_action)
        };
    let expected = weight(&profile);
    assert!(expected.is_some_and(|q| q > 0.));
    for step in [0, 1] {
        profile
            .active_quest_steps
            .insert("MelvorBase:MQ13".into(), step);
        assert_eq!(weight(&profile), expected);
    }
    profile.complete_quest("MelvorBase:MQ13");
    assert_eq!(weight(&profile), expected);

    // Hunting level 1 still cannot catch Yellowtail Birds.
    profile.set_skill_level("MelvorBase:Hunting", 1);
    assert!(
        !catalog
            .acquisition_index
            .sources_for_item("MelvorBase:Dreamleaf", &profile, false)
            .iter()
            .any(|s| matches!(s.kind, SourceKind::Gathering { .. }))
    );
}

#[test]
fn test_agility_timed_completion_rewards_do_not_overcount() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping real Agility timed reward test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Agility", 99);

    for (item_id, course_id) in [
        ("MelvorBase:NightClimbRewardBox", "MelvorBase:NightClimb"),
        (
            "MelvorBase:MoonlightDashRewardBox",
            "MelvorBase:MoonlightDash",
        ),
        (
            "MelvorBase:MidnightEscapeRewardBox",
            "MelvorBase:MidnightEscape",
        ),
    ] {
        let sources = catalog
            .acquisition_index
            .sources_for_item(item_id, &profile, true);
        let timed_sources: Vec<_> = sources
            .iter()
            .filter(|s| s.source_id == format!("agility:{course_id}:timed"))
            .collect();
        assert_eq!(
            timed_sources.len(),
            1,
            "expected exactly one aggregated timed source for {item_id}"
        );
        let expected_qty = timed_sources[0]
            .expected_quantity_per_action
            .expect("timed agility source must report expected quantity");
        assert!(
            expected_qty <= 1.0 + f64::EPSILON,
            "{item_id} timed reward overcounted mutually exclusive brackets: {expected_qty}"
        );
        assert!(
            (expected_qty - 1.0).abs() < 1e-9,
            "expected max bracket quantity 1.0 for {item_id}, got {expected_qty}"
        );
    }
}

#[test]
fn test_append_condition_group_preserves_and_semantics_with_leading_is_or() {
    let catalog = GameCatalog::default();

    // Case 1: [A(is_or: false)] + [B(is_or: true)] must evaluate as (A AND B), never (A OR B).
    let group_a = vec![Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: "MelvorBase:Mining".to_string(),
            level: 20,
        },
    }];
    let group_b_leading_or = vec![Requirement {
        is_or: true,
        kind: RequirementKind::QuestComplete {
            quest_id: "MelvorBase:MQ1".to_string(),
        },
    }];

    let mut combined = Vec::new();
    append_condition_group(&mut combined, &group_a);
    append_condition_group(&mut combined, &group_b_leading_or);

    let mut only_a = PlayerProfile::default();
    only_a.set_skill_level("MelvorBase:Mining", 20);
    assert!(matches!(
        evaluate_requirements(&combined, &only_a, &catalog),
        RequirementStatus::Locked(_)
    ));

    let mut only_b = PlayerProfile::default();
    only_b.complete_quest("MelvorBase:MQ1");
    assert!(matches!(
        evaluate_requirements(&combined, &only_b, &catalog),
        RequirementStatus::Locked(_)
    ));

    let mut both = only_a;
    both.complete_quest("MelvorBase:MQ1");
    assert_eq!(
        evaluate_requirements(&combined, &both, &catalog),
        RequirementStatus::Unlocked
    );

    // Case 2: [A(is_or: false)] + [B(is_or: true), C(is_or: true)] must evaluate as A AND (B OR C).
    let group_bc = vec![
        Requirement {
            is_or: true,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:MQ1".to_string(),
            },
        },
        Requirement {
            is_or: true,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:MQ2".to_string(),
            },
        },
    ];
    let mut combined_abc = Vec::new();
    append_condition_group(&mut combined_abc, &group_a);
    append_condition_group(&mut combined_abc, &group_bc);

    let mut a_and_c = PlayerProfile::default();
    a_and_c.set_skill_level("MelvorBase:Mining", 20);
    a_and_c.complete_quest("MelvorBase:MQ2");
    assert_eq!(
        evaluate_requirements(&combined_abc, &a_and_c, &catalog),
        RequirementStatus::Unlocked
    );

    let mut only_c = PlayerProfile::default();
    only_c.complete_quest("MelvorBase:MQ2");
    assert!(matches!(
        evaluate_requirements(&combined_abc, &only_c, &catalog),
        RequirementStatus::Locked(_)
    ));
}

#[test]
fn test_selectable_items_dual_capability_fire_wizard_hat() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping real FireWizardHat test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;

    // Magic 30 / Defence 1 satisfies Toolbelt ([Magic 30]) even though Equipment ([Magic 30, Defence 20]) is locked.
    let mut mage_pure = PlayerProfile::default();
    mage_pure.set_skill_level("MelvorBase:Magic", 30);
    mage_pure.set_skill_level("MelvorBase:Defence", 1);

    let selectable = catalog.selectable_items(&mage_pure, false);
    assert!(
        selectable
            .iter()
            .any(|e| e.id == "MelvorBase:FireWizardHat" && e.status.is_unlocked()),
        "FireWizardHat must be Unlocked in selectable_items for Magic 30 / Defence 1 (toolbelt unlocked)"
    );
    assert!(
        catalog
            .selectable_toolbelt_items(&mage_pure, false)
            .iter()
            .any(|e| e.id == "MelvorBase:FireWizardHat" && e.status.is_unlocked())
    );
    assert!(
        !catalog
            .selectable_equipment_items(&mage_pure, false)
            .iter()
            .any(|e| e.id == "MelvorBase:FireWizardHat")
    );

    // Magic 1 / Defence 1 locks BOTH capabilities and deduplicates Magic Level 30.
    let fresh = PlayerProfile::default();
    let preview = catalog.selectable_items(&fresh, true);
    let hat = preview
        .iter()
        .find(|e| e.id == "MelvorBase:FireWizardHat")
        .expect("FireWizardHat must appear when preview_locked=true");
    let unmet = match &hat.status {
        RequirementStatus::Locked(unmet) => unmet,
        RequirementStatus::Unlocked => {
            panic!("FireWizardHat must be Locked at Magic 1 / Defence 1")
        }
    };
    let magic_unmet_count = unmet
        .iter()
        .filter(|u| u.target_id.as_deref() == Some("MelvorBase:Magic"))
        .count();
    assert_eq!(
        magic_unmet_count, 1,
        "Magic 30 unmet requirement must not be duplicated across Equipment + Toolbelt: {unmet:?}"
    );
    assert!(
        unmet
            .iter()
            .any(|u| u.target_id.as_deref() == Some("MelvorBase:Defence")),
        "Defence 20 unmet requirement should still be present: {unmet:?}"
    );
}

#[test]
fn test_tier1_strips_impossible_openable_capabilities_prayers_and_runes() {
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
                },
                {
                    "Id": "PrayerPoints",
                    "DisplayName": "Prayer Points",
                    "DisplayNameShort": "PP",
                    "Icon": "res://Assets/Icons/Prayer.png",
                    "DisplayPriority": 1
                }
            ],
            "Item": [
                {
                    "Id": "LockedBox",
                    "DisplayName": "Locked Box",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 },
                    "Capabilities": {
                        "MelvorBase:Openable": {
                            "AlwaysDrops": [
                                { "Item": "MelvorBase:OnlyFromLockedBox", "Quantity": 1 },
                                { "Item": "MelvorBase:SharedGem", "Quantity": 1 }
                            ],
                            "DropTable": [],
                            "Requirements": [
                                {
                                    "Type": "MelvorBase:Level",
                                    "Data": {
                                        "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" },
                                        "Level": 121,
                                        "IsOr": false
                                    }
                                }
                            ]
                        },
                        "MelvorBase:Equipment": {
                            "Type": "MelvorBase:Helmet",
                            "OccupiesSlots": null,
                            "Requirements": [
                                {
                                    "Type": "MelvorBase:Level",
                                    "Data": {
                                        "Component": { "Entity": "MelvorBase:Defence", "Component": "Experience" },
                                        "Level": 150,
                                        "IsOr": false
                                    }
                                }
                            ],
                            "Stats": { "Stats": [], "PowerRatings": [], "ProtectionRatings": [] },
                            "Bonuses": null,
                            "CanEquipQuantity": false,
                            "Attacks": null,
                            "AmmoType": null,
                            "ConsumesOn": null
                        },
                        "MelvorBase:Toolbelt": {
                            "FitsInSlot": "MelvorBase:MiningHelmet",
                            "Requirements": [
                                {
                                    "Type": "MelvorBase:Level",
                                    "Data": {
                                        "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" },
                                        "Level": 130,
                                        "IsOr": false
                                    }
                                }
                            ],
                            "Bonuses": null,
                            "CanEquipQuantity": false,
                            "ConsumesOn": null
                        }
                    },
                    "BankTags": [],
                    "IgnoreCompletion": false
                },
                {
                    "Id": "OnlyFromLockedBox",
                    "DisplayName": "Only From Locked Box",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 },
                    "Capabilities": {},
                    "BankTags": [],
                    "IgnoreCompletion": false
                },
                {
                    "Id": "SharedGem",
                    "DisplayName": "Shared Gem",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 5 },
                    "Capabilities": {},
                    "BankTags": [],
                    "IgnoreCompletion": false
                },
                {
                    "Id": "UnobtainableRune",
                    "DisplayName": "Unobtainable Rune",
                    "Icon": "res://Assets/Items/Stone.png",
                    "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 },
                    "Capabilities": {},
                    "BankTags": [],
                    "IgnoreCompletion": true
                }
            ],
            "MiningRecipe": [
                {
                    "Id": "GemRock",
                    "DisplayName": "Gem Rock",
                    "Media": "res://Assets/Skills/Mining/Stone.png",
                    "BaseExperience": 5,
                    "BaseInterval": 1000,
                    "BaseProductChance": 0.5,
                    "Product": { "Item": "MelvorBase:SharedGem", "Quantity": 1 },
                    "RandomProductsPerHit": [
                        { "Item": "MelvorBase:LockedBox", "Quantity": 1, "Chance": 0.1 }
                    ],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "PrayerSlot": [
                {
                    "Id": "CombatSlot1",
                    "FitsType": "MelvorBase:CombatPrayer",
                    "UnlockRequirements": []
                },
                {
                    "Id": "UniqueCombatSlot",
                    "FitsType": "MelvorBase:UniquePrayer",
                    "UnlockRequirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": {
                                "Component": { "Entity": "MelvorBase:Prayer", "Component": "Experience" },
                                "Level": 150,
                                "IsOr": false
                            }
                        }
                    ]
                }
            ],
            "Prayer": [
                {
                    "Id": "LivePrayer",
                    "DisplayName": "Live Prayer",
                    "Icon": "res://Assets/Icons/Prayer.png",
                    "FitsInSlot": "MelvorBase:CombatPrayer",
                    "Bonuses": null,
                    "Cost": { "Currency": "MelvorBase:PrayerPoints", "Quantity": 1 },
                    "ConsumesOn": null,
                    "UnlockRequirements": []
                },
                {
                    "Id": "OrphanUniquePrayer",
                    "DisplayName": "Orphan Unique Prayer",
                    "Icon": "res://Assets/Icons/Prayer.png",
                    "FitsInSlot": "MelvorBase:UniquePrayer",
                    "Bonuses": null,
                    "Cost": { "Currency": "MelvorBase:PrayerPoints", "Quantity": 1 },
                    "ConsumesOn": null,
                    "UnlockRequirements": []
                }
            ],
            "MagicSpell": [
                {
                    "Id": "BrokenRuneSpell",
                    "DisplayName": "Broken Rune Spell",
                    "Icon": "res://Assets/Icons/Magic.png",
                    "Book": "MelvorBase:StandardSpells",
                    "Element": "MelvorBase:Air",
                    "Stats": { "Stats": [], "PowerRatings": [], "ProtectionRatings": [] },
                    "RuneCosts": [{ "Item": "MelvorBase:UnobtainableRune", "Quantity": 1 }],
                    "UnlockRequirements": [],
                    "AttackOverride": null
                }
            ],
            "Imbuement": [
                {
                    "Id": "BrokenRuneImbuement",
                    "DisplayName": "Broken Rune Imbuement",
                    "Icon": "res://Assets/Icons/Magic.png",
                    "Element": "MelvorBase:Air",
                    "RuneCosts": [{ "Item": "MelvorBase:UnobtainableRune", "Quantity": 1 }],
                    "UnlockRequirements": [],
                    "Bonuses": null
                }
            ],
            "Enemy": [
                {
                    "Id": "ImpossibleBoss",
                    "DisplayName": "Impossible Boss",
                    "Levels": [],
                    "Stats": { "Stats": [], "PowerRatings": [], "ProtectionRatings": [] },
                    "Stances": [],
                    "Drops": { "FixedItems": [], "ItemTables": [], "FixedCurrencies": [] },
                    "Attacks": [],
                    "Passives": [],
                    "Requirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": {
                                "Component": { "Entity": "MelvorBase:Slayer", "Component": "Experience" },
                                "Level": 140,
                                "IsOr": false
                            }
                        }
                    ],
                    "DisplayRequirements": []
                }
            ],
            "HuntingAnimalSpecies": [
                {
                    "Id": "ImpossibleSpecies",
                    "DisplayName": "Impossible Species",
                    "ExtraProducts": [],
                    "Requirements": [
                        {
                            "Type": "MelvorBase:Level",
                            "Data": {
                                "Component": { "Entity": "MelvorBase:Hunting", "Component": "Experience" },
                                "Level": 130,
                                "IsOr": false
                            }
                        }
                    ]
                }
            ]
        },
        "EntityConfig": {
            "MelvorBase:Mining": {
                "Recipes": [{ "Priority": 0, "Id": "MelvorBase:GemRock" }]
            }
        }
    }"#;

    let catalog = load_catalog_from_str(fixture_json, "", HashMap::new())
        .expect("synthetic Tier-1 capability fixture must load cleanly");
    let profile = PlayerProfile::default();

    // Impossible-level Openable container must not leak sources even when both container & drop are live.
    assert!(!catalog.items.contains_key("MelvorBase:OnlyFromLockedBox"));
    let locked_box = catalog
        .items
        .get("MelvorBase:LockedBox")
        .expect("LockedBox itself is mined from GemRock");
    assert!(locked_box.capabilities.openable.is_none());
    assert!(locked_box.capabilities.equipment.is_none());
    assert!(locked_box.capabilities.toolbelt.is_none());

    let shared_gem_sources =
        catalog
            .acquisition_index
            .sources_for_item("MelvorBase:SharedGem", &profile, true);
    assert!(
        !shared_gem_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::Openable { .. })),
        "impossible-level Openable container must NEVER leak a source even when preview_locked=true: {shared_gem_sources:?}"
    );

    // Stripped prayer slot prunes prayers targeting it; unreachable runes prune spells & imbuements.
    assert!(catalog.prayers.contains_key("MelvorBase:LivePrayer"));
    assert!(
        !catalog
            .prayers
            .contains_key("MelvorBase:OrphanUniquePrayer")
    );
    assert!(
        !catalog
            .magic_spells
            .contains_key("MelvorBase:BrokenRuneSpell")
    );
    assert!(
        !catalog
            .imbuements
            .contains_key("MelvorBase:BrokenRuneImbuement")
    );

    // Absent EntityConfig sections still strip impossible-level (> 120) enemies & species.
    assert!(!catalog.enemies.contains_key("MelvorBase:ImpossibleBoss"));
    assert!(
        !catalog
            .hunting_animal_species
            .contains_key("MelvorBase:ImpossibleSpecies")
    );
}

#[test]
fn test_requirement_lookup_cached_on_acquisition_index() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping real cached lookup test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;

    let cached = catalog.acquisition_index.lookup();
    assert!(cached.display_names.len() > 2000);
    assert_eq!(cached.mastery_rank_thresholds.len(), 175);
    assert_eq!(
        cached
            .display_names
            .get("MelvorBase:Woodcutting")
            .map(String::as_str),
        Some("Woodcutting")
    );
}

#[test]
fn test_wave_a_real_catalog_preservations_gates_and_acquisition_fixes() {
    let Some(shared) = real_catalog() else {
        eprintln!("skipping Wave A real catalog test: local Steam install not found");
        return;
    };
    let catalog = &shared.catalog;

    // 1. Preserved fields on FishingLocation, EquipmentSetBonus, FarmingRecipe, ToolbeltSlotType,
    //    and separate gathering/mill/ranching category maps with zero collisions.
    let shallow_shores = catalog
        .fishing_locations
        .get("MelvorBase:ShallowShores")
        .expect("ShallowShores must exist");
    assert!(
        !shallow_shores.priority_requirements.is_empty(),
        "FishingLocation.priority_requirements must be preserved"
    );

    let fire_wizard = catalog
        .equipment_set_bonuses
        .get("MelvorBase:FireWizard")
        .expect("FireWizard set bonus must exist");
    assert!(
        !fire_wizard.applies_to.is_empty(),
        "EquipmentSetBonus.applies_to must be preserved"
    );

    let onion = catalog
        .farming_recipes
        .get("MelvorBase:Onion")
        .expect("Onion farming recipe must exist");
    assert_eq!(onion.can_water, Some(true));
    assert_eq!(onion.can_compost, Some(true));
    assert_eq!(onion.attracts_disease, Some(true));
    assert_eq!(onion.attracts_pests, Some(true));

    let wc_tool = catalog
        .toolbelt_slot_types
        .get("MelvorBase:WoodcuttingTool")
        .expect("WoodcuttingTool slot type must exist");
    assert!(wc_tool.display_name.is_some());
    assert!(wc_tool.icon.is_some());

    assert!(
        catalog
            .woodcutting_recipe_categories
            .contains_key("MelvorBase:Trees")
    );
    assert!(
        catalog
            .mining_recipe_categories
            .contains_key("MelvorBase:Ore")
    );
    assert!(
        catalog
            .farming_mill_categories
            .contains_key("MelvorBase:TheMill")
    );
    assert!(
        catalog
            .ranching_categories
            .contains_key("MelvorBase:Animals")
    );
    assert!(
        catalog
            .ranching_categories
            .contains_key("MelvorBase:Enclosures")
    );

    // 2. Availability fixes: ToragTrap, WeightedRockNet, SeersIncense, Constellations kept;
    //    unattached RecipeCategories (e.g. StarForge, SlayerAmmo) stripped.
    assert!(
        catalog
            .hunting_trap_types
            .contains_key("MelvorBase:ToragTrap"),
        "live ToragTrap referenced by animals must be preserved"
    );
    assert!(
        catalog
            .hunting_trap_types
            .contains_key("MelvorBase:WeightedRockNet"),
        "live WeightedRockNet referenced by animals must be preserved"
    );
    assert!(
        catalog
            .herblore_potion_groups
            .contains_key("MelvorBase:SeersIncense"),
        "live SeersIncense potion group must be preserved"
    );
    assert!(
        catalog
            .recipe_categories
            .contains_key("MelvorBase:Constellations"),
        "Constellations category must be preserved"
    );
    for unattached in [
        "MelvorBase:StarForge",
        "MelvorBase:SlayerAmmo",
        "MelvorBase:BeastWeapon",
        "MelvorBase:BeastcraftingResources",
        "MelvorBase:DragonhideArmour",
        "MelvorBase:HunterGear",
        "MelvorBase:TwoHandedCrossbows",
    ] {
        assert!(
            !catalog.recipe_categories.contains_key(unattached),
            "unattached RecipeCategory `{unattached}` must be stripped"
        );
    }

    // 3. FiremakingEvent (Firefly): must attach to Logs-category FiremakingRecipes with
    //    `recipe:MelvorBase:Firemaking:{recipe_id}:event:MelvorBase:Fireflies` and NEVER emit
    //    bogus `recipe_id == "MelvorBase:Fireflies"`.
    let base_profile = PlayerProfile::default();
    let firefly_sources =
        catalog
            .acquisition_index
            .sources_for_item("MelvorBase:Firefly", &base_profile, true);
    let fm_firefly_sources: Vec<_> = firefly_sources
        .iter()
        .filter(|s| matches!(s.kind, SourceKind::Recipe { ref skill_id, .. } if skill_id == "MelvorBase:Firemaking"))
        .collect();
    assert!(
        !fm_firefly_sources.is_empty(),
        "Firefly must have Firemaking recipe event sources"
    );
    for src in &fm_firefly_sources {
        let SourceKind::Recipe { recipe_id, .. } = &src.kind else {
            unreachable!();
        };
        assert_ne!(
            recipe_id, "MelvorBase:Fireflies",
            "must NOT emit bogus FiremakingEvent ID as recipe_id"
        );
        let recipe = catalog
            .firemaking_recipes
            .get(recipe_id)
            .expect("recipe_id must be a live FiremakingRecipe");
        assert_eq!(
            recipe.category.as_deref(),
            Some("MelvorBase:Logs"),
            "Fireflies event must only attach to Logs-category FiremakingRecipes"
        );
        assert_eq!(
            src.source_id,
            format!("recipe:MelvorBase:Firemaking:{recipe_id}:event:MelvorBase:Fireflies")
        );
        let expected_qty = ((2.0 * (recipe.base_interval / 1000.0)).trunc().max(1.0)) * 0.5;
        assert!(
            (src.expected_quantity_per_action.unwrap() - expected_qty).abs() < 1e-9,
            "unexpected Firefly expected quantity for {recipe_id}"
        );
        assert!(
            !src.status.is_unlocked(),
            "Fireflies must be locked without AmeriaMajor4"
        );
    }

    // 4. Herblore SuperPotionResearch category gate (SuperWoodcuttingPotionP1A).
    let mut herb_no_research = PlayerProfile::default();
    herb_no_research.set_skill_level("MelvorBase:Herblore", 99);
    herb_no_research.set_skill_level("MelvorBase:Crafting", 10);
    herb_no_research.set_skill_level("MelvorBase:Farming", 5);
    herb_no_research.set_skill_level("MelvorBase:Woodcutting", 5);
    herb_no_research
        .farming_recipe_statistics
        .entry("MelvorBase:FarmingRecipeHarvested".into())
        .or_default()
        .insert("MelvorBase:PenrilHerb".into(), 1.);
    let super_wc_item = catalog
        .herblore_recipes
        .get("MelvorBase:SuperWoodcuttingPotionP1A")
        .expect("SuperWoodcuttingPotionP1A recipe")
        .products[0]
        .item_id
        .clone();
    let locked_super = catalog
        .acquisition_index
        .sources_for_item(&super_wc_item, &herb_no_research, false)
        .into_iter()
        .any(|s| s.source_id == "recipe:MelvorBase:Herblore:MelvorBase:SuperWoodcuttingPotionP1A");
    assert!(
        !locked_super,
        "Super Potions must be locked without SuperPotionResearch shop purchase"
    );
    let mut herb_with_research = herb_no_research.clone();
    herb_with_research.set_shop_purchase("MelvorBase:SuperPotionResearch", 1);
    let unlocked_super = catalog
        .acquisition_index
        .sources_for_item(&super_wc_item, &herb_with_research, false)
        .into_iter()
        .any(|s| s.source_id == "recipe:MelvorBase:Herblore:MelvorBase:SuperWoodcuttingPotionP1A");
    assert!(
        unlocked_super,
        "Super Potions must unlock once Herblore >= 70 AND SuperPotionResearch is purchased"
    );

    // 5. Farming BonusesWhenGrown qty==0 flowers must NOT emit bogus MelvorBase:NormalLog sources.
    let normal_log_sources =
        catalog
            .acquisition_index
            .sources_for_item("MelvorBase:NormalLog", &base_profile, true);
    assert!(
        !normal_log_sources
            .iter()
            .any(|s| matches!(s.kind, SourceKind::Passive { ref skill_id, .. } if skill_id == "MelvorBase:Farming")),
        "BonusesWhenGrown flowers with qty=0 must not emit Farming sources for NormalLog"
    );

    // 6. AstralOfferings Beastcrafting skill unlock + eligible recipe gate for CharitableGiftOfCeedyr.
    let mut bc_79 = PlayerProfile::default();
    bc_79.set_skill_level("MelvorBase:Hunting", 15);
    bc_79.hunting_animal_statistics.insert(
        "MelvorBase:HuntingAnimalTrapped".to_string(),
        [("MelvorBase:BushlandRabbit".to_string(), 1.0)].into(),
    );
    bc_79.set_skill_level("MelvorBase:Beastcrafting", 79);
    bc_79.unlock_astrology_major_node("MelvorBase:Ceedyr", "MelvorBase:CeedyrMajor4");
    let gift_79_unlocked = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:CharitableGiftOfCeedyr", &bc_79, false)
        .into_iter()
        .any(|s| matches!(s.kind, SourceKind::RewardMode { .. }));
    assert!(
        !gift_79_unlocked,
        "CharitableGiftOfCeedyr must be locked at Beastcrafting Lv 79"
    );
    let mut bc_80 = bc_79.clone();
    bc_80.set_skill_level("MelvorBase:Beastcrafting", 80);
    let gift_80_unlocked = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:CharitableGiftOfCeedyr", &bc_80, false)
        .into_iter()
        .any(|s| matches!(s.kind, SourceKind::RewardMode { .. }));
    assert!(
        !gift_80_unlocked,
        "CharitableGiftOfCeedyr must remain locked at Beastcrafting Lv 80 (lowest eligible 80..=99 recipe is Lv 83)"
    );
    let mut bc_83 = bc_80.clone();
    bc_83.set_skill_level("MelvorBase:Beastcrafting", 83);
    let gift_83_unlocked = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:CharitableGiftOfCeedyr", &bc_83, false)
        .into_iter()
        .any(|s| matches!(s.kind, SourceKind::RewardMode { .. }));
    assert!(
        gift_83_unlocked,
        "CharitableGiftOfCeedyr must unlock at Beastcrafting Lv 83 + Beastcrafting skill unlocked + CeedyrMajor4"
    );

    // 7. Ranching base (Tier-I) enclosure gate: GreenDragon requires DragonEnclosureI
    //    (Ranching Lv 75 + EnemyTasksCompleted(GreenDragon) >= 1), NOT bypassed by DragonEnclosureII.
    let green_dragon = catalog
        .ranching_animals
        .get("MelvorBase:GreenDragon")
        .expect("GreenDragon ranching animal");
    let green_dragon_prod = &green_dragon.products[0].item_id;
    let mut ranch_no_task = PlayerProfile::default();
    ranch_no_task.set_skill_level("MelvorBase:Ranching", 99);
    ranch_no_task.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:NormalLog",
        200.,
    );
    ranch_no_task
        .currency_statistics
        .entry("MelvorBase:BankCurrencyFromSale".into())
        .or_default()
        .insert("MelvorBase:GoldPieces".into(), 20_000.);
    let dragon_without_task = catalog
        .acquisition_index
        .sources_for_item(green_dragon_prod, &ranch_no_task, false)
        .into_iter()
        .any(|s| s.source_id == "passive:MelvorBase:Ranching:MelvorBase:GreenDragon");
    assert!(
        !dragon_without_task,
        "GreenDragon must remain locked without EnemyTasksCompleted(GreenDragon) >= 1 via base DragonEnclosureI"
    );
    let mut ranch_with_task = ranch_no_task.clone();
    ranch_with_task
        .enemy_statistics
        .entry("MelvorBase:EnemyTasksCompleted".to_string())
        .or_default()
        .insert("MelvorBase:GreenDragon".to_string(), 1.0);
    let dragon_with_task = catalog
        .acquisition_index
        .sources_for_item(green_dragon_prod, &ranch_with_task, false)
        .into_iter()
        .any(|s| s.source_id == "passive:MelvorBase:Ranching:MelvorBase:GreenDragon");
    assert!(
        dragon_with_task,
        "GreenDragon must unlock once Ranching Lv >= 75 and GreenDragon Slayer task is completed"
    );

    // 8. Enemy[ArcheryTarget] CharacterUsingCombatStyle(Ranged) & DisplayRequirements quest gate.
    let archery_target = catalog
        .enemies
        .get("MelvorBase:ArcheryTarget")
        .expect("ArcheryTarget enemy");
    let archery_reqs = catalog.effective_enemy_requirements(archery_target);
    let mut combat_profile = PlayerProfile::default();
    combat_profile.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    combat_profile.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    assert!(
        !evaluate_requirements(&archery_reqs, &combat_profile, catalog).is_unlocked(),
        "ArcheryTarget (Ranged required) must be locked on default unarmed/Melee profile"
    );
    let mut ranged_profile = combat_profile.clone();
    ranged_profile.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        mi2_data::profile::SkillLoadout {
            attack_stance: Some("MelvorBase:Accurate".to_string()),
            ..mi2_data::profile::SkillLoadout::default()
        },
    );
    assert!(
        evaluate_requirements(&archery_reqs, &ranged_profile, catalog).is_unlocked(),
        "ArcheryTarget must unlock when Combat loadout uses Ranged style"
    );

    let arcane_sentinel = catalog
        .enemies
        .get("MelvorBase:ArcaneSentinel")
        .expect("ArcaneSentinel enemy");
    let sentinel_reqs = catalog.effective_enemy_requirements(arcane_sentinel);
    assert!(
        !evaluate_requirements(&sentinel_reqs, &combat_profile, catalog).is_unlocked(),
        "ArcaneSentinel DisplayRequirements(QuestStepActive MQ12 step 2) must gate default profile"
    );

    // 9. Astrology observation/item/table/bonuses event display names cached in RequirementLookup.
    let lookup = catalog.acquisition_index.lookup();
    assert!(
        lookup.display_names.contains_key("MelvorBase:MeteorShower"),
        "AstrologyItemEvent display name must be in RequirementLookup"
    );
    assert!(
        lookup
            .display_names
            .contains_key("MelvorBase:DeedreeObservation"),
        "AstrologyTableEvent display name must be in RequirementLookup"
    );
    assert!(
        !lookup.agility_technique_ids.is_empty(),
        "RequirementLookup must cache live agility_technique_ids"
    );
    let sparse_num_techs_lvl1 = vec![Requirement {
        is_or: false,
        kind: RequirementKind::AgilityNumTechniquesLevel {
            num_techniques: 5,
            level: 1,
        },
    }];
    assert!(
        evaluate_requirements(&sparse_num_techs_lvl1, &base_profile, catalog).is_unlocked(),
        "AgilityNumTechniquesLevel(5, level=1) must pass on sparse profile using live technique count"
    );
}

#[test]
fn test_wave_a_synthetic_or_impossible_level_astro_table_heists_and_9_condition_goals() {
    use mi2_data::raw::RawTypedData;
    use mi2_data::requirements::{has_impossible_level, parse_requirements};

    // 1. has_impossible_level respects ConditionGroup IsOr grouping:
    //    OR(Level 130, Level 50) is NOT impossible; OR(Level 130, Level 140) IS impossible.
    let or_mixed = vec![
        Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Mining".to_string(),
                level: 130,
            },
        },
        Requirement {
            is_or: true,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Mining".to_string(),
                level: 50,
            },
        },
    ];
    assert!(!has_impossible_level(&or_mixed));

    let or_all_impossible = vec![
        Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Mining".to_string(),
                level: 130,
            },
        },
        Requirement {
            is_or: true,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Woodcutting".to_string(),
                level: 140,
            },
        },
    ];
    assert!(has_impossible_level(&or_all_impossible));

    // 2. AstrologyTableEvent chance * weight/total and table.requirements propagation +
    //    Thieving heist stages scaling + Woodcutting/Mining random_products_per_hit scaling +
    //    display_requirements DemoLocked on ShopPurchase / CombatArea / Dungeon.
    let fixture = r#"{
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [
                { "Id": "Log", "DisplayName": "Log", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 }, "Capabilities": {} },
                { "Id": "Sap", "DisplayName": "Sap", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 }, "Capabilities": {} },
                { "Id": "Ore", "DisplayName": "Ore", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 }, "Capabilities": {} },
                { "Id": "Gem", "DisplayName": "Gem", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 }, "Capabilities": {} },
                { "Id": "Loot", "DisplayName": "Loot", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 }, "Capabilities": {} },
                { "Id": "FinalChest", "DisplayName": "Final Chest", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 }, "Capabilities": {} },
                { "Id": "StarShard", "DisplayName": "Star Shard", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 }, "Capabilities": {} },
                { "Id": "DemoItem", "DisplayName": "Demo Item", "SellsFor": { "Currency": "MelvorBase:GoldPieces", "Quantity": 1 }, "Capabilities": {} }
            ],
            "Currency": [
                { "Id": "GoldPieces", "DisplayName": "GP", "DisplayNameShort": "GP" }
            ],
            "WoodcuttingRecipe": [
                {
                    "Id": "Oak",
                    "DisplayName": "Oak",
                    "BaseExperience": 10.0,
                    "BaseInterval": 2000.0,
                    "BaseMaxHealth": 4,
                    "Product": { "Item": "MelvorBase:Log", "Quantity": 1 },
                    "RandomProductsPerHit": [{ "Item": "MelvorBase:Sap", "Quantity": 1, "Chance": 0.25 }],
                    "RandomProductsPerCut": [],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "MiningRecipe": [
                {
                    "Id": "Copper",
                    "DisplayName": "Copper",
                    "BaseExperience": 10.0,
                    "BaseInterval": 2000.0,
                    "BaseProductChance": 0.5,
                    "Product": { "Item": "MelvorBase:Ore", "Quantity": 1 },
                    "RandomProductsPerHit": [{ "Item": "MelvorBase:Gem", "Quantity": 1, "Chance": 0.2 }],
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "ThievingLocation": [
                { "Id": "Vault", "DisplayName": "Vault", "Requirements": [], "DisplayRequirements": [] }
            ],
            "ThievingRecipe": [
                {
                    "Id": "Heist1",
                    "DisplayName": "Heist 1",
                    "Category": "MelvorBase:Vault",
                    "BaseExperience": 10.0,
                    "BaseInterval": 3000.0,
                    "Stages": 5,
                    "Damage": 10,
                    "Perception": 10.0,
                    "BaseCurrencyLootChance": 0.5,
                    "CurrencyReward": { "Currency": "MelvorBase:GoldPieces", "MinQuantity": 10, "MaxQuantity": 10 },
                    "BaseCommonLootChance": 0.4,
                    "CommonDropTable": [{ "Item": "MelvorBase:Loot", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 100.0 }],
                    "BaseRareLootChance": 0.0,
                    "RareDropTable": [],
                    "CompletionDropTable": [{ "Item": "MelvorBase:FinalChest", "MinQuantity": 1, "MaxQuantity": 1, "Weight": 100.0 }],
                    "Requirements": [],
                    "AccessRequirements": [],
                    "DisplayRequirements": []
                }
            ],
            "AstrologyConstellation": [
                {
                    "Id": "C1",
                    "DisplayName": "C1",
                    "BaseExperience": 10.0,
                    "BaseInterval": 2000.0,
                    "BaseKnowledge": 1.0,
                    "MinorNodesPerMajorNode": 4,
                    "Events": ["MelvorBase:T1"],
                    "Requirements": [],
                    "SecondaryRequirements": [],
                    "DisplayRequirements": []
                }
            ],
            "AstrologyTableEvent": [
                {
                    "Id": "T1",
                    "DisplayName": "T1",
                    "EventType": "MelvorBase:Observation",
                    "Chance": 0.1,
                    "Requirements": [
                        { "Type": "MelvorBase:Level", "Data": { "Component": { "Entity": "MelvorBase:Astrology", "Component": "Experience" }, "Level": 40, "IsOr": false } }
                    ],
                    "Events": [
                        { "Event": "MelvorBase:E1", "Weight": 25.0 },
                        { "Event": "MelvorBase:Obs1", "Weight": 75.0 }
                    ]
                }
            ],
            "AstrologyItemEvent": [
                {
                    "Id": "E1",
                    "DisplayName": "E1",
                    "EventType": "MelvorBase:Sighting",
                    "Chance": 1.0,
                    "Item": "MelvorBase:StarShard",
                    "BaseQuantity": 10,
                    "LevelScalingQuantity": 0,
                    "Requirements": []
                }
            ],
            "AstrologyObservationEvent": [
                { "Id": "Obs1", "DisplayName": "Obs1", "EventType": "MelvorBase:Observation", "Chance": 0.0, "Requirements": [] }
            ],
            "ShopCategory": [
                {
                    "Id": "DemoCat",
                    "DisplayName": "Demo Cat",
                    "Requirements": [],
                    "DisplayRequirements": [
                        { "Type": "MelvorBase:DemoLocked", "Data": { "IsOr": false } }
                    ]
                }
            ],
            "ShopSubcategory": [
                { "Id": "DemoSub", "DisplayName": "Demo Sub", "Category": "MelvorBase:DemoCat" }
            ],
            "ShopPurchase": [
                {
                    "Id": "DemoShop",
                    "DisplayName": "Demo Shop",
                    "Subcategory": "MelvorBase:DemoSub",
                    "Provides": { "Items": [{ "Item": "MelvorBase:DemoItem", "Quantity": 1 }], "Currencies": [] },
                    "Costs": { "Items": [], "Currencies": [] },
                    "Requirements": [],
                    "DisplayRequirements": []
                }
            ],
            "CombatArea": [
                {
                    "Id": "DemoArea",
                    "DisplayName": "Demo Area",
                    "Category": "MelvorBase:CombatAreas",
                    "Enemies": [],
                    "UnlockRequirements": [],
                    "DisplayRequirements": [
                        { "Type": "MelvorBase:DemoLocked", "Data": { "IsOr": false } }
                    ]
                }
            ],
            "Dungeon": [
                {
                    "Id": "DemoDungeon",
                    "DisplayName": "Demo Dungeon",
                    "Category": "MelvorBase:Dungeons",
                    "Waves": [],
                    "Rewards": { "FixedItems": [], "ItemTables": [], "FixedCurrencies": [] },
                    "UnlockRequirements": [],
                    "DisplayRequirements": [
                        { "Type": "MelvorBase:DemoLocked", "Data": { "IsOr": false } }
                    ]
                }
            ]
        },
        "EntityConfig": {}
    }"#;

    let catalog = load_catalog_from_str(fixture, "", HashMap::new()).expect("load fixture");
    let mut profile = PlayerProfile::default();

    // Woodcutting random_products_per_hit scaled by base_max_health (4): 1 * 0.25 * 4 = 1.0
    let sap_src = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:Sap", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Woodcutting:MelvorBase:Oak")
        .expect("Sap source");
    assert!((sap_src.expected_quantity_per_action.unwrap() - 1.0).abs() < 1e-9);

    // Mining random_products_per_hit scaled by E[H] for p=0.5 (n=2 -> 1.0 + 0.5 = 1.5): 0.2 * 1.5 = 0.3
    let gem_src = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:Gem", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Mining:MelvorBase:Copper")
        .expect("Gem source");
    assert!((gem_src.expected_quantity_per_action.unwrap() - 0.3).abs() < 1e-9);

    // Thieving Heist (5 stages): common 0.4*5=2.0, currency 0.5*10*5=25.0, completion stays 1.0
    let loot_src = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:Loot", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Thieving:MelvorBase:Heist1")
        .expect("Loot source");
    assert!((loot_src.expected_quantity_per_action.unwrap() - 2.0).abs() < 1e-9);
    let chest_src = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:FinalChest", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Thieving:MelvorBase:Heist1")
        .expect("FinalChest source");
    assert!((chest_src.expected_quantity_per_action.unwrap() - 1.0).abs() < 1e-9);
    let gp_src = catalog
        .acquisition_index
        .sources_for_currency("MelvorBase:GoldPieces", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Thieving:MelvorBase:Heist1")
        .expect("GP source");
    assert!((gp_src.expected_quantity_per_action.unwrap() - 25.0).abs() < 1e-9);

    // Astrology table-nested item event: expected = 10 * (0.1 * 25/100) = 0.25, gated on Astrology Lv 40.
    let shard_locked = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:StarShard", &profile, true)
        .into_iter()
        .find(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:E1")
        .expect("StarShard source");
    assert!((shard_locked.expected_quantity_per_action.unwrap() - 0.25).abs() < 1e-9);
    assert!(!shard_locked.status.is_unlocked());
    profile.set_skill_level("MelvorBase:Astrology", 40);
    let shard_unlocked = catalog
        .acquisition_index
        .sources_for_item("MelvorBase:StarShard", &profile, false)
        .into_iter()
        .any(|s| s.source_id == "gather:MelvorBase:Astrology:MelvorBase:E1");
    assert!(shard_unlocked);

    // DemoLocked in DisplayRequirements gates selectable_shop_purchases / combat_areas / dungeons.
    let demo = PlayerProfile {
        is_demo: true,
        ..PlayerProfile::default()
    };
    assert!(catalog.selectable_shop_purchases(&demo, false).is_empty());
    assert!(catalog.selectable_combat_areas(&demo, false).is_empty());
    assert!(catalog.selectable_dungeons(&demo, false).is_empty());
    assert_eq!(catalog.selectable_shop_purchases(&profile, false).len(), 1);
    assert_eq!(catalog.selectable_combat_areas(&profile, false).len(), 1);
    assert_eq!(catalog.selectable_dungeons(&profile, false).len(), 1);

    // 3. All 9 Mastery Guild ConditionGoal types parse with zero warnings and evaluate accurately.
    let raw_goals: Vec<RawTypedData> = serde_json::from_value(serde_json::json!([
        { "Type": "MelvorBase:AstrologyMinorNodeUnlockCount", "Data": { "Constellation": "MelvorBase:C1", "Count": 2, "IsOr": false } },
        { "Type": "MelvorBase:AstrologyMajorNodeUnlockCount", "Data": { "Constellation": "MelvorBase:C1", "Count": 1, "IsOr": false } },
        { "Type": "MelvorBase:RanchingAnimalStatistic", "Data": { "Statistic": "MelvorBase:RanchingAnimalTimeSpentAliveStatistic", "Animal": "MelvorBase:Chicken", "Value": 100.0, "IsOr": false } },
        { "Type": "MelvorBase:PetUnlocked", "Data": { "Pet": "MelvorBase:Woody", "IsOr": false } },
        { "Type": "MelvorBase:ValueStatistic", "Data": { "Statistic": "MelvorBase:AstrologyTotalMinorNodesUnlocked", "Value": 2.0, "IsOr": false } },
        { "Type": "MelvorBase:HuntingMaxLevelAnimals", "Data": { "Level": 5, "Count": 2, "IsOr": false } },
        { "Type": "MelvorBase:HuntingUniqueRareSpeciesFound", "Data": { "Count": 3, "IsOr": false } },
        { "Type": "MelvorBase:HuntingUniqueCollectablesFound", "Data": { "Count": 1, "IsOr": false } },
        { "Type": "MelvorBase:AgilityShortcutsCreated", "Data": { "Count": 2, "IsOr": false } }
    ]))
    .expect("parse raw goals");
    let mut warnings = Vec::new();
    let parsed = parse_requirements(&raw_goals, "TestGoals", &mut warnings);
    assert!(warnings.is_empty(), "expected 0 warnings, got {warnings:?}");

    let empty = PlayerProfile::default();
    assert_eq!(
        evaluate_requirements(&parsed, &empty, &catalog)
            .unmet()
            .len(),
        9,
        "all 9 ConditionGoals should fail on an empty profile"
    );

    let mut satisfied = PlayerProfile::default();
    let astro = satisfied
        .astrology_constellations
        .entry("MelvorBase:C1".to_string())
        .or_default();
    astro.unlocked_minor_nodes.insert("N1".to_string());
    astro.unlocked_minor_nodes.insert("N2".to_string());
    astro.unlocked_major_nodes.insert("M1".to_string());
    satisfied
        .ranching_animal_statistics
        .entry("MelvorBase:RanchingAnimalTimeSpentAliveStatistic".to_string())
        .or_default()
        .insert("MelvorBase:Chicken".to_string(), 150.0);
    satisfied.owned_pets.insert("MelvorBase:Woody".to_string());
    satisfied.hunting_journal.insert(
        "A1".to_string(),
        mi2_data::profile::HuntingAnimalProgress {
            discovered: true,
            journal_level: 5,
            journal_xp: 100.0,
        },
    );
    satisfied.hunting_journal.insert(
        "A2".to_string(),
        mi2_data::profile::HuntingAnimalProgress {
            discovered: true,
            journal_level: 20,
            journal_xp: 5000.0,
        },
    );
    satisfied.hunting_unique_rare_species_found = 3;
    satisfied.hunting_unique_collectables_found = 1;
    satisfied.agility_shortcuts.insert("Obs1".to_string());
    satisfied.agility_shortcuts.insert("Obs2".to_string());

    assert!(
        evaluate_requirements(&parsed, &satisfied, &catalog).is_unlocked(),
        "all 9 ConditionGoals should pass on satisfied profile (including computed ValueStatistic total)"
    );
}

#[test]
fn normalized_requirement_visitor_includes_every_condition_on_disk() {
    use serde_json::Value;
    use std::collections::BTreeMap;
    let Some(live) = real_catalog() else { return };
    // Check the typed visitor against an independent walk. Exclude the
    // acquisition index, which duplicates effective requirements.
    fn walk(value: &Value, counts: &mut BTreeMap<String, usize>) {
        match value {
            Value::Array(a) => {
                for v in a {
                    walk(v, counts);
                }
            }
            Value::Object(m) if m.contains_key("is_or") && m.contains_key("kind") => {
                *counts.entry(value.to_string()).or_default() += 1;
            }
            Value::Object(m) => {
                for (k, v) in m {
                    if k != "acquisition_index" {
                        walk(v, counts);
                    }
                }
            }
            _ => (),
        }
    }
    let mut collected = BTreeMap::new();
    let mut expected = BTreeMap::new();
    live.catalog.visit_requirements(|group| {
        for req in group {
            *collected
                .entry(serde_json::to_value(req).unwrap().to_string())
                .or_default() += 1;
        }
    });
    walk(&serde_json::to_value(&live.catalog).unwrap(), &mut expected);
    assert!(!expected.is_empty());
    for (key, n) in &expected {
        assert_eq!(collected.get(key), Some(n), "Missing condition {key}");
    }
    assert_eq!(collected.len(), expected.len());
}
