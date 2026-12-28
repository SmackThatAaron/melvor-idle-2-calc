//! Adversarial cold-vs-warm parity and hit/miss regression tests for incremental,
//! disk-persisted ranking cache reuse.
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::sync::{Arc, Mutex};

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ActiveRareBonusEvent, AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment,
    MasteryTaskProgress, PlayerProfile, SkillLoadout, SkillProgress, TimeWeatherConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityLocation, AgilityObstacle, AgilityTechnique,
    ArtisanRecipe, AstrologyConstellation, AstrologyTableEvent, ChanceItemQty, CombatArea,
    CombatStatsBlock, ComponentModifier, CostBundle, CurrencyQty, Enemy, EquipmentCapability,
    FarmingRecipe, FishingLocation, FishingRecipe, FoodCapability, GameCatalog, GlobalModifier,
    Item, ItemCapabilities, ItemQty, MagicSpell, MasteryGuildBonus, MasteryGuildBonusRewards,
    MiningRecipe, ModifierBundle, Prayer, PrayerSlot, ShopProvides, ShopPurchase, Skill, StatKey,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{ChainTarget, ObjectiveMetric};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache,
    simulate_combat_trial_with_config,
};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner, SkillRankingRow};
use mi2_sim::skills::{ProgressionMode, SkillActionTarget};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

const MINING: &str = "MelvorBase:Mining";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const FISHING: &str = "MelvorBase:Fishing";
const SMITHING: &str = "MelvorBase:Smithing";
const FARMING: &str = "MelvorBase:Farming";
const DEFENCE: &str = "MelvorBase:Defence";
const COMBAT: &str = "MelvorBase:Combat";

const ORE: &str = "MelvorBase:Ore";
const LOG: &str = "MelvorBase:Log";
const FISH: &str = "MelvorBase:Fish";
const BAR: &str = "MelvorBase:Bar";
const PICK: &str = "MelvorBase:IronPick";
const POTION: &str = "MelvorBase:FarmPotion";
const AMMO: &str = "MelvorBase:Arrow";
const RAT: &str = "MelvorBase:Rat";
const GOBLIN: &str = "MelvorBase:Goblin";

fn item(id: &str, gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn item_qty(id: &str, quantity: i64) -> ItemQty {
    ItemQty {
        item_id: id.into(),
        quantity,
    }
}

fn skill(id: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: Vec::new(),
    }
}

fn global_mod(stat_group: &str, value: f64) -> ModifierBundle {
    ModifierBundle {
        global: vec![GlobalModifier {
            stat_group: stat_group.into(),
            value,
            condition: None,
            scaling: None,
        }],
        component: Vec::new(),
        combat_effect: Vec::new(),
    }
}

fn multi_skill_catalog() -> Arc<GameCatalog> {
    let mut catalog = GameCatalog::default();
    for (sid, is_combat) in [
        (MINING, false),
        (WOODCUTTING, false),
        (FISHING, false),
        (SMITHING, false),
        (FARMING, false),
        (DEFENCE, true),
        ("MelvorBase:Attack", true),
        ("MelvorBase:Strength", true),
        ("MelvorBase:Hitpoints", true),
    ] {
        catalog.skills.insert(sid.into(), skill(sid, is_combat));
    }

    catalog.toolbelt_slots.insert(
        "MelvorBase:MiningTool".into(),
        ToolbeltSlot {
            id: "MelvorBase:MiningTool".into(),
            display_name: "Pickaxe".into(),
            skill_id: Some(MINING.into()),
            fits_type: "MelvorBase:Pickaxe".into(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:FarmingPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:FarmingPotion".into(),
            display_name: "Farming Potion".into(),
            skill_id: Some(FARMING.into()),
            fits_type: "MelvorBase:Potion".into(),
            unlock_requirements: Vec::new(),
        },
    );

    catalog.items.insert(ORE.into(), item(ORE, 10));
    catalog.items.insert(LOG.into(), item(LOG, 5));
    catalog.items.insert(FISH.into(), item(FISH, 12));
    catalog.items.insert(BAR.into(), item(BAR, 40));

    let mut pick = item(PICK, 100);
    pick.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Pickaxe".into(),
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: DEFENCE.into(),
                level: 2,
            },
        }],
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:MiningAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.25,
                local_context: Some(serde_json::json!({
                    "Component": { "Entity": MINING, "Component": "Action" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(PICK.into(), pick);

    let mut potion = item(POTION, 25);
    potion.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Potion".into(),
        requirements: Vec::new(),
        bonuses: Some(global_mod("MelvorBase:SkillXP", 15.0)),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:Action".into(),
            data: serde_json::Value::Null,
        }],
    });
    catalog.items.insert(POTION.into(), potion);

    let mut ammo = item(AMMO, 2);
    ammo.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".into(),
        occupies_slots: vec!["MelvorBase:Ammo".into()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: None,
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: Some("MelvorBase:Arrow".into()),
        consumes_on: vec![TypedData {
            kind: "MelvorBase:Attack".into(),
            data: serde_json::Value::Null,
        }],
    });
    catalog.items.insert(AMMO.into(), ammo);

    catalog.mining_recipes.insert(
        ORE.into(),
        MiningRecipe {
            id: ORE.into(),
            display_name: "Mine ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 3000.0,
            base_product_chance: 1.0,
            product: item_qty(ORE, 1),
            random_products_per_hit: Vec::new(),
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.woodcutting_recipes.insert(
        LOG.into(),
        WoodcuttingRecipe {
            id: LOG.into(),
            display_name: "Cut log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 3000.0,
            product: item_qty(LOG, 1),
            base_max_health: 1,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.fishing_locations.insert(
        "MelvorBase:Pond".into(),
        FishingLocation {
            id: "MelvorBase:Pond".into(),
            display_name: "Pond".into(),
            icon: String::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            priority_requirements: Vec::new(),
        },
    );
    catalog.fishing_recipes.insert(
        FISH.into(),
        FishingRecipe {
            id: FISH.into(),
            display_name: "Catch fish".into(),
            icon: String::new(),
            location: "MelvorBase:Pond".into(),
            subcategory: None,
            base_experience: 18.0,
            base_min_interval: 3000.0,
            base_max_interval: 5000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: FISH.into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 10.0,
            }],
            special_products: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.artisan_recipes.insert(
        BAR.into(),
        ArtisanRecipe {
            id: BAR.into(),
            skill_id: SMITHING.into(),
            display_name: "Smelt bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 3000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![item_qty(ORE, 1)],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: BAR.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );

    catalog.farming_recipes.insert(
        "MelvorBase:Herb".into(),
        FarmingRecipe {
            id: "MelvorBase:Herb".into(),
            display_name: "Herb".into(),
            icon: String::new(),
            category: "MelvorBase:Herbs".into(),
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: item_qty(FISH, 1),
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 60_000.0,
            bonuses_when_grown: Some(global_mod("MelvorBase:SkillXP", 5.0)),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    for (eid, name, hp) in [(RAT, "Rat", 5), (GOBLIN, "Goblin", 8)] {
        catalog.enemies.insert(
            eid.into(),
            Enemy {
                id: eid.into(),
                display_name: name.into(),
                icon: String::new(),
                levels: [("MelvorBase:Hitpoints".into(), hp)].into(),
                stats: CombatStatsBlock {
                    stats: [("MelvorBase:AttackInterval".into(), 3000.0)].into(),
                    ..Default::default()
                },
                damage_type: None,
                element: None,
                stances: Vec::new(),
                drops: Default::default(),
                attacks: Vec::new(),
                passives: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                ignore_completion: false,
            },
        );
    }
    catalog.combat_areas.insert(
        "MelvorBase:Meadow".into(),
        CombatArea {
            id: "MelvorBase:Meadow".into(),
            display_name: "Meadow".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec![RAT.into(), GOBLIN.into()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    Arc::new(catalog)
}

fn base_profile(id: &str) -> PlayerProfile {
    let mut p = PlayerProfile {
        id: id.into(),
        name: "Hero".into(),
        ..Default::default()
    };
    p.skills.insert(
        "MelvorBase:Hitpoints".into(),
        SkillProgress {
            level: 10,
            xp: 1200.0,
        },
    );
    p.skills.insert(
        "MelvorBase:Attack".into(),
        SkillProgress {
            level: 10,
            xp: 1200.0,
        },
    );
    p.skills.insert(
        "MelvorBase:Strength".into(),
        SkillProgress {
            level: 10,
            xp: 1200.0,
        },
    );
    p.skills
        .insert(DEFENCE.into(), SkillProgress { level: 1, xp: 0.0 });
    p.skills
        .insert(MINING.into(), SkillProgress { level: 1, xp: 0.0 });
    p.skills
        .insert(WOODCUTTING.into(), SkillProgress { level: 1, xp: 0.0 });
    p.skills
        .insert(FISHING.into(), SkillProgress { level: 1, xp: 0.0 });
    p.skills
        .insert(SMITHING.into(), SkillProgress { level: 1, xp: 0.0 });
    p
}

fn opts(use_bank_stock: bool) -> RankingSimOptions {
    RankingSimOptions {
        use_bank_stock,
        trials: 4,
        steady_state_hours: 1.0,
        dynamic_leveling: true,
        optimize_owned_gear: true,
        ..Default::default()
    }
}

fn run_scan(
    runner: &SimRunner,
    profile: &PlayerProfile,
    skill: Option<&str>,
    objective: ObjectiveMetric,
    options: RankingSimOptions,
) -> Vec<SkillRankingRow> {
    runner
        .rank_skill_methods_with_progress(
            profile,
            skill,
            objective,
            options,
            false,
            &SimJobToken::new(),
            |_| {},
            |_, _, _| {},
        )
        .unwrap()
}

fn assert_cold_parity(
    catalog: &Arc<GameCatalog>,
    warm_runner: &SimRunner,
    profile: &PlayerProfile,
    skill: Option<&str>,
    objective: ObjectiveMetric,
    options: RankingSimOptions,
) -> Vec<SkillRankingRow> {
    let warm = run_scan(warm_runner, profile, skill, objective, options);
    let cold_runner = SimRunner::new(Arc::clone(catalog), profile.clone());
    let cold = run_scan(&cold_runner, profile, skill, objective, options);
    assert_eq!(
        serde_json::to_vec(&warm).unwrap(),
        serde_json::to_vec(&cold).unwrap(),
        "warm cached scan diverged from cold fresh scan"
    );
    warm
}

#[test]
fn persisted_incremental_reuse_across_relaunch_and_play_session_delta() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = multi_skill_catalog();
    let mut profile = base_profile("hero-1");

    // Launch #1: populate persisted ranking cache on disk.
    {
        let cache = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let runner = SimRunner::with_shared_cache(Arc::clone(&catalog), cache, profile.clone());
        let rows = assert_cold_parity(
            &catalog,
            &runner,
            &profile,
            None,
            ObjectiveMetric::TrueNetGpPerHr,
            opts(true),
        );
        assert!(rows.len() >= 6);
        let stats = runner.cache().last_ranking_scan_stats();
        assert_eq!(stats.non_combat_hits, 0);
        assert_eq!(stats.combat_screen_hits, 0);
    }

    // Simulate a play session: metadata changed, Mastery task ticked, Woodcutting XP + Logs + GP grew,
    // while Mining, Fishing, and Combat stayed unchanged.
    profile.name = "Hero Renamed".into();
    profile.updated_at_epoch_ms = 999_999;
    profile.source_save_path = Some("/tmp/fake.sav".into());
    profile.source_save_version = Some(42);
    profile
        .mastery_guild_task_progress
        .entry(WOODCUTTING.into())
        .or_default()
        .insert(
            "task-1".into(),
            MasteryTaskProgress {
                progress: 123.0,
                completed: false,
                trigger_met: true,
            },
        );
    profile.skills.get_mut(WOODCUTTING).unwrap().xp = 40.0; // same level (1), higher XP
    profile.owned_pool.set_bank_quantity(LOG, 500);
    profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GoldPieces".into(), 5000);

    // Launch #2: brand-new MicroBracketCache hydrated purely from disk!
    let cache2 = Arc::new(MicroBracketCache::with_ranking_persistence(
        dir.path().to_path_buf(),
        "patch-v1".into(),
    ));
    let runner2 = SimRunner::with_shared_cache(Arc::clone(&catalog), cache2, profile.clone());
    assert_cold_parity(
        &catalog,
        &runner2,
        &profile,
        None,
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    let stats = runner2.cache().last_ranking_scan_stats();
    // Mining + Fishing DirectSkill rows MUST hit from disk!
    assert_eq!(
        stats.non_combat_hits, 2,
        "expected Mining & Fishing hits: {stats:?}"
    );
    // Woodcutting (changed XP) + Smithing + Farming (EffectiveProfile) MUST miss!
    assert_eq!(
        stats.non_combat_misses, 3,
        "expected Woodcutting, Smithing & Farming misses: {stats:?}"
    );

    // Now mutate ONLY Woodcutting XP & Logs (NOT currencies) and verify Combat screens HIT!
    profile.skills.get_mut(WOODCUTTING).unwrap().xp = 55.0;
    profile.owned_pool.set_bank_quantity(LOG, 750);
    let cache3 = Arc::new(MicroBracketCache::with_ranking_persistence(
        dir.path().to_path_buf(),
        "patch-v1".into(),
    ));
    let runner3 = SimRunner::with_shared_cache(Arc::clone(&catalog), cache3, profile.clone());
    assert_cold_parity(
        &catalog,
        &runner3,
        &profile,
        None,
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    let stats3 = runner3.cache().last_ranking_scan_stats();
    assert_eq!(stats3.non_combat_hits, 2);
    assert_eq!(
        stats3.combat_screen_hits, 2,
        "expected both Rat & Goblin Stage-1 screens to hit from disk: {stats3:?}"
    );
    assert_eq!(stats3.combat_screen_misses, 0);
}

#[test]
fn no_bank_persisted_reuse_and_raw_inventory_invalidation_edges() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = multi_skill_catalog();
    let mut profile = base_profile("nobank-1");
    // Player already has existing bank stacks of ore/logs/ammo (typical active save).
    profile.owned_pool.set_bank_quantity(ORE, 100);
    profile.owned_pool.set_bank_quantity(LOG, 50);
    profile.owned_pool.set_consumable_quantity(AMMO, 10);

    // Warm No Bank on Launch #1.
    {
        let cache = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let runner = SimRunner::with_shared_cache(Arc::clone(&catalog), cache, profile.clone());
        assert_cold_parity(
            &catalog,
            &runner,
            &profile,
            None,
            ObjectiveMetric::TrueNetGpPerHr,
            opts(false),
        );
    }

    // Mutate raw bank & consumable quantities of already-owned items -> Launch #2 No Bank MUST get 100% HITS!
    profile.owned_pool.set_bank_quantity(ORE, 999);
    profile.owned_pool.set_bank_quantity(LOG, 500);
    profile.owned_pool.set_consumable_quantity(AMMO, 250);
    {
        let cache2 = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let runner2 = SimRunner::with_shared_cache(Arc::clone(&catalog), cache2, profile.clone());
        assert_cold_parity(
            &catalog,
            &runner2,
            &profile,
            None,
            ObjectiveMetric::TrueNetGpPerHr,
            opts(false),
        );
        let stats = runner2.cache().last_ranking_scan_stats();
        assert_eq!(
            stats.non_combat_misses, 0,
            "No Bank should hit all non-combat rows: {stats:?}"
        );
        assert_eq!(
            stats.combat_screen_misses, 0,
            "No Bank should hit all combat screens: {stats:?}"
        );
        assert_eq!(
            stats.combat_deep_misses, 0,
            "No Bank should hit all deep combat rows: {stats:?}"
        );
        assert!(stats.non_combat_hits >= 4);
    }

    // Adversarial Trap #1: acquiring first permanent gear item in raw bank promotes it into
    // `owned_items` inside `sanitize_profile_for_no_bank` -> MUST invalidate and match cold!
    profile.skills.get_mut(DEFENCE).unwrap().level = 2;
    {
        let cache_pre = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let runner_pre =
            SimRunner::with_shared_cache(Arc::clone(&catalog), cache_pre, profile.clone());
        assert_cold_parity(
            &catalog,
            &runner_pre,
            &profile,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(false),
        );
    }
    profile.owned_pool.set_bank_quantity(PICK, 1);
    {
        let cache3 = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let runner3 = SimRunner::with_shared_cache(Arc::clone(&catalog), cache3, profile.clone());
        assert_cold_parity(
            &catalog,
            &runner3,
            &profile,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(false),
        );
        assert_eq!(
            runner3.cache().last_ranking_scan_stats().non_combat_misses,
            1,
            "first permanent gear in raw bank must miss & re-sim Mining with new Pick"
        );
    }

    // Adversarial Trap #1b: legacy `equipped_toolbelt_items` disabled by adding an unrelated
    // skill_loadouts entry -> MUST miss & match cold!
    let mut legacy = base_profile("nobank-legacy");
    legacy.skills.get_mut(DEFENCE).unwrap().level = 2;
    legacy.equipped_toolbelt_items.insert(PICK.into(), 1);
    let cache_l = Arc::new(MicroBracketCache::with_ranking_persistence(
        dir.path().to_path_buf(),
        "patch-v1".into(),
    ));
    let runner_l = SimRunner::with_shared_cache(Arc::clone(&catalog), cache_l, legacy.clone());
    assert_cold_parity(
        &catalog,
        &runner_l,
        &legacy,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(false),
    );
    legacy
        .skill_loadouts
        .insert(WOODCUTTING.into(), SkillLoadout::default());
    assert_cold_parity(
        &catalog,
        &runner_l,
        &legacy,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(false),
    );
    assert_eq!(
        runner_l.cache().last_ranking_scan_stats().non_combat_misses,
        1,
        "disabling legacy toolbelt fallback via unrelated skill_loadout must miss"
    );
}

#[test]
fn dynamic_xp_and_global_buff_mutations_invalidate_with_exact_parity() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = multi_skill_catalog();
    let mut profile = base_profile("global-1");
    profile.unlocked_farming_plots.insert("plot-1".into());
    profile.farming.unlocked_plots.insert("plot-1".into());
    profile.farming.plot_assignments.insert(
        "plot-1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:Herb".into()),
            providing_bonuses: true,
            ..Default::default()
        },
    );
    let farm_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(POTION, DepletionMode::Deplete)),
        ..Default::default()
    };
    profile.skill_loadouts.insert(FARMING.into(), farm_lo);
    profile.owned_pool.set_consumable_quantity(POTION, 10);

    let cache = Arc::new(MicroBracketCache::with_ranking_persistence(
        dir.path().to_path_buf(),
        "patch-v1".into(),
    ));
    let runner = SimRunner::with_shared_cache(Arc::clone(&catalog), cache, profile.clone());
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(true),
    );

    // 1. Dynamic XP threshold: same displayed Mining level (1), XP 1 below level-2 threshold -> MUST MISS!
    profile.skills.get_mut(MINING).unwrap().xp = 82.0;
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(true),
    );
    assert_eq!(
        runner.cache().last_ranking_scan_stats().non_combat_misses,
        1
    );

    // 2. Farming global-buff potion depleted (10 -> 0) MUST invalidate Mining!
    profile.owned_pool.set_consumable_quantity(POTION, 0);
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(true),
    );
    assert_eq!(
        runner.cache().last_ranking_scan_stats().non_combat_misses,
        1,
        "depleting Farming potion used in global Farming buff must miss Mining"
    );

    // 3. Weather / Rare bonus event final charge / keep_items MUST invalidate!
    profile.time_weather = TimeWeatherConfig::Pinned {
        day_segment: Some("MelvorBase:Night".into()),
        weather_type: None,
    };
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(true),
    );
    assert_eq!(
        runner.cache().last_ranking_scan_stats().non_combat_misses,
        1
    );

    profile.active_rare_bonus_events.insert(
        MINING.into(),
        ActiveRareBonusEvent {
            event_id: "MelvorBase:MiningAurora".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(true),
    );
    assert_eq!(
        runner.cache().last_ranking_scan_stats().non_combat_misses,
        1
    );

    profile.keep_items.insert(ORE.into());
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(MINING),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    // TrueNetGpPerHr on Mining includes both Mining Ore and its Smelt Bar craft-up row (2 misses).
    assert_eq!(
        runner.cache().last_ranking_scan_stats().non_combat_misses,
        2
    );
}

#[test]
fn combat_cold_vs_prefilled_bracket_determinism_and_enemy_override_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = multi_skill_catalog();
    let mut profile = base_profile("combat-1");

    // Pre-populate MicroBracketCache via a Combat XP scan, then compare Combat GP against cold!
    let cache = Arc::new(MicroBracketCache::with_ranking_persistence(
        dir.path().to_path_buf(),
        "patch-v1".into(),
    ));
    let runner = SimRunner::with_shared_cache(Arc::clone(&catalog), cache, profile.clone());
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(COMBAT),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(true),
    );
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    // Stage-1 screens from the first Combat scan should be reused on the second objective!
    assert_eq!(
        runner.cache().last_ranking_scan_stats().combat_screen_hits,
        2
    );

    // Changing enemy override for Rat invalidates Combat screens cleanly (CombatScreenDep
    // includes full slayer_preferences for renewable supply reachability) and matches cold.
    let rat_lo = SkillLoadout {
        attack_stance: Some("MelvorBase:Defensive".into()),
        ..Default::default()
    };
    profile
        .slayer_preferences
        .enemy_loadouts
        .insert(RAT.into(), rat_lo);
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    let stats = runner.cache().last_ranking_scan_stats();
    assert_eq!(
        stats.combat_screen_misses, 2,
        "changing slayer enemy override must miss combat screens: {stats:?}"
    );

    // Changing an unrelated skill LEVEL (affects combat RNG env seed!) MUST miss all Combat screens!
    profile.skills.get_mut(WOODCUTTING).unwrap().level = 2;
    assert_cold_parity(
        &catalog,
        &runner,
        &profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    let stats_lvl = runner.cache().last_ranking_scan_stats();
    assert_eq!(
        stats_lvl.combat_screen_misses, 2,
        "unrelated skill level changes combat env seed and must miss: {stats_lvl:?}"
    );
}

#[test]
fn persistence_handles_corrupt_file_catalog_change_profile_delete_clear_and_reversed_order() {
    let dir = tempfile::tempdir().unwrap();
    let catalog = multi_skill_catalog();
    let p1 = base_profile("hero-a");
    let p2 = base_profile("hero-b");

    // 1. Reversed scan order (`No Bank` -> `Use Bank` vs `Use Bank` -> `No Bank`) matches cold!
    {
        let c_a = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let r_a = SimRunner::with_shared_cache(Arc::clone(&catalog), c_a, p1.clone());
        let nb_first = assert_cold_parity(
            &catalog,
            &r_a,
            &p1,
            None,
            ObjectiveMetric::TrueNetGpPerHr,
            opts(false),
        );
        let ub_second = assert_cold_parity(
            &catalog,
            &r_a,
            &p1,
            None,
            ObjectiveMetric::TrueNetGpPerHr,
            opts(true),
        );

        let dir_rev = tempfile::tempdir().unwrap();
        let c_b = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir_rev.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let r_b = SimRunner::with_shared_cache(Arc::clone(&catalog), c_b, p1.clone());
        let ub_first = assert_cold_parity(
            &catalog,
            &r_b,
            &p1,
            None,
            ObjectiveMetric::TrueNetGpPerHr,
            opts(true),
        );
        let nb_second = assert_cold_parity(
            &catalog,
            &r_b,
            &p1,
            None,
            ObjectiveMetric::TrueNetGpPerHr,
            opts(false),
        );
        assert_eq!(
            serde_json::to_vec(&ub_first).unwrap(),
            serde_json::to_vec(&ub_second).unwrap()
        );
        assert_eq!(
            serde_json::to_vec(&nb_first).unwrap(),
            serde_json::to_vec(&nb_second).unwrap()
        );
    }

    // Populate hero-b as well.
    {
        let c = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let r = SimRunner::with_shared_cache(Arc::clone(&catalog), c, p2.clone());
        assert_cold_parity(
            &catalog,
            &r,
            &p2,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(true),
        );
    }

    // 2. Different catalog_tag MUST ignore old disk file (0 hits).
    {
        let c_new_patch = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v2".into(),
        ));
        let r = SimRunner::with_shared_cache(Arc::clone(&catalog), c_new_patch, p1.clone());
        assert_cold_parity(
            &catalog,
            &r,
            &p1,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(true),
        );
        assert_eq!(r.cache().last_ranking_scan_stats().non_combat_hits, 0);
    }

    // 3. Corrupt / truncated file on disk MUST be treated cleanly as a miss and recover.
    for entry in fs::read_dir(dir.path()).unwrap().flatten() {
        if entry.file_name().to_string_lossy().contains("hero-a") {
            fs::write(entry.path(), b"{truncated-json").unwrap();
        }
    }
    {
        let c_corrupt = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        let r = SimRunner::with_shared_cache(Arc::clone(&catalog), c_corrupt, p1.clone());
        assert_cold_parity(
            &catalog,
            &r,
            &p1,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(true),
        );
        assert_eq!(r.cache().last_ranking_scan_stats().non_combat_hits, 0);
    }

    // 4. Profile deletion (`clear_profile`) removes ONLY hero-a while keeping hero-b cached!
    {
        let c = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "patch-v1".into(),
        ));
        c.clear_profile("hero-a");
        let r1 = SimRunner::with_shared_cache(Arc::clone(&catalog), Arc::clone(&c), p1.clone());
        assert_cold_parity(
            &catalog,
            &r1,
            &p1,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(true),
        );
        assert_eq!(r1.cache().last_ranking_scan_stats().non_combat_hits, 0);

        let r2 = SimRunner::with_shared_cache(Arc::clone(&catalog), Arc::clone(&c), p2.clone());
        assert_cold_parity(
            &catalog,
            &r2,
            &p2,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(true),
        );
        assert_eq!(r2.cache().last_ranking_scan_stats().non_combat_hits, 1);

        // 5. `clear_all_persisted` wipes all profiles on disk too.
        c.clear_all_persisted();
        let remaining: BTreeSet<String> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("ranking_rows_v"))
            .collect();
        assert!(
            remaining.is_empty(),
            "expected all ranking cache files removed: {remaining:?}"
        );
    }
}

#[test]
fn astra_counterexamples_runes_paid_agility_zero_gp_empty_buckets_stage1_stream_and_catalog_guard()
{
    let dir = tempfile::tempdir().unwrap();
    let mut catalog_owned = (*multi_skill_catalog()).clone();

    // 1. Add Air Rune + Air Strike spell (Astra Bug #1).
    let air_rune = "MelvorBase:AirRune";
    catalog_owned
        .items
        .insert(air_rune.into(), item(air_rune, 5));
    catalog_owned.magic_spells.insert(
        "MelvorBase:AirStrike".into(),
        MagicSpell {
            id: "MelvorBase:AirStrike".into(),
            display_name: "Air Strike".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: CombatStatsBlock::default(),
            rune_costs: vec![item_qty(air_rune, 2)],
            unlock_requirements: Vec::new(),
            attack_override: None,
        },
    );

    // 2. Add a Paid Agility Arena course charging 5 Arena Entry Tickets (Astra Bug #2).
    let agi = "MelvorBase:Agility";
    let ticket = "MelvorBase:ArenaTicket";
    catalog_owned.skills.insert(agi.into(), skill(agi, false));
    catalog_owned.items.insert(ticket.into(), item(ticket, 750));
    catalog_owned.agility_locations.insert(
        "MelvorBase:ArenaLoc".into(),
        AgilityLocation {
            id: "MelvorBase:ArenaLoc".into(),
            display_name: "Arena".into(),
            icon: String::new(),
            is_technique_location: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog_owned.agility_obstacles.insert(
        "MelvorBase:ArenaObs".into(),
        AgilityObstacle {
            id: "MelvorBase:ArenaObs".into(),
            display_name: "Hurdle".into(),
            icon: String::new(),
            base_interval: 3000.0,
            technique: None,
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    catalog_owned.agility_course_paths.insert(
        "MelvorBase:ArenaPath".into(),
        AgilityCoursePath {
            id: "MelvorBase:ArenaPath".into(),
            display_name: "Main Path".into(),
            obstacles: vec!["MelvorBase:ArenaObs".into()],
            base_experience: 100.0,
            base_technique_experience: 0.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog_owned.agility_courses.insert(
        "MelvorBase:Arena1".into(),
        AgilityCourse {
            id: "MelvorBase:Arena1".into(),
            display_name: "Arena 1".into(),
            icon: String::new(),
            location: "MelvorBase:ArenaLoc".into(),
            paths: vec!["MelvorBase:ArenaPath".into()],
            entry_cost: Some(CostBundle {
                items: vec![item_qty(ticket, 5)],
                currencies: Vec::new(),
            }),
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog_owned.acquisition_index = AcquisitionIndex::build(&catalog_owned);
    let catalog = Arc::new(catalog_owned);

    // --- Counterexample #1: Combat screen rune depletion (1000 -> 1 Air Rune, Deplete, no Best Owned) ---
    let mut rune_profile = base_profile("astra-runes");
    let combat_lo = SkillLoadout {
        magic_spell: Some("MelvorBase:AirStrike".into()),
        rune_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    rune_profile.skill_loadouts.insert(COMBAT.into(), combat_lo);
    rune_profile.owned_pool.mark_owned(air_rune);
    rune_profile.owned_pool.set_bank_quantity(air_rune, 1000);
    let no_opt = RankingSimOptions {
        optimize_owned_gear: false,
        ..opts(true)
    };
    let cache = Arc::new(MicroBracketCache::with_ranking_persistence(
        dir.path().to_path_buf(),
        "astra-v1".into(),
    ));
    let runner = SimRunner::with_shared_cache(
        Arc::clone(&catalog),
        Arc::clone(&cache),
        rune_profile.clone(),
    );
    assert_cold_parity(
        &catalog,
        &runner,
        &rune_profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        no_opt,
    );
    rune_profile.owned_pool.set_bank_quantity(air_rune, 1);
    assert_cold_parity(
        &catalog,
        &runner,
        &rune_profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        no_opt,
    );
    assert_eq!(
        runner
            .cache()
            .last_ranking_scan_stats()
            .combat_screen_misses,
        2,
        "Air Rune depletion (1000 -> 1) MUST miss Combat screens"
    );

    // --- Counterexample #2: Paid Agility course MUST NOT qualify as DirectSkill ---
    let mut agi_profile = base_profile("astra-agility");
    agi_profile
        .skills
        .insert(agi.into(), SkillProgress { level: 1, xp: 0.0 });
    agi_profile.owned_pool.set_bank_quantity(ticket, 50);
    agi_profile.afk_schedule = AfkSchedule::SingleWindow {
        hours: 8.0,
        offline_cap_hours: None,
    };
    let sched_opts = RankingSimOptions {
        schedule_aware: true,
        ..opts(true)
    };
    assert_cold_parity(
        &catalog,
        &runner,
        &agi_profile,
        Some(agi),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        sched_opts,
    );
    // Deplete tickets -> Paid Agility Arena MUST MISS and match cold!
    agi_profile.owned_pool.set_bank_quantity(ticket, 0);
    assert_cold_parity(
        &catalog,
        &runner,
        &agi_profile,
        Some(agi),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        sched_opts,
    );
    assert_eq!(
        runner.cache().last_ranking_scan_stats().non_combat_misses,
        1,
        "Paid Agility Arena MUST miss when Arena Entry Tickets deplete"
    );

    // --- Counterexample #4: Explicit zero currency balance (`{GP: 10000}` vs `{GP: 10000, GoldPieces: 0}`) ---
    let mut gp_profile = base_profile("astra-gp");
    gp_profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GP".into(), 10_000);
    assert_cold_parity(
        &catalog,
        &runner,
        &gp_profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    gp_profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GoldPieces".into(), 0);
    assert_cold_parity(
        &catalog,
        &runner,
        &gp_profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    assert_eq!(
        runner
            .cache()
            .last_ranking_scan_stats()
            .combat_screen_misses,
        2,
        "explicit zero GoldPieces overriding GP alias MUST miss"
    );

    // --- Counterexample #5: Empty mastery rank set & empty hunting_species_statistics bucket ---
    let mut empty_bucket_profile = base_profile("astra-empty");
    assert_cold_parity(
        &catalog,
        &runner,
        &empty_bucket_profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    empty_bucket_profile
        .mastery_guild_ranks
        .insert(MINING.into(), BTreeSet::new());
    assert_cold_parity(
        &catalog,
        &runner,
        &empty_bucket_profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    assert_eq!(
        runner
            .cache()
            .last_ranking_scan_stats()
            .combat_screen_misses,
        2,
        "adding empty mastery rank bucket MUST miss"
    );
    empty_bucket_profile
        .hunting_species_statistics
        .insert("MelvorBase:TimesHunted".into(), HashMap::new());
    assert_cold_parity(
        &catalog,
        &runner,
        &empty_bucket_profile,
        Some(COMBAT),
        ObjectiveMetric::TrueNetGpPerHr,
        opts(true),
    );
    assert_eq!(
        runner
            .cache()
            .last_ranking_scan_stats()
            .combat_screen_misses,
        2,
        "adding empty hunting_species_statistics bucket MUST miss"
    );

    // --- Stage-1 streamed batch determinism: cold vs genuinely populated MicroBracketCache ---
    let mut food_catalog_owned = (*catalog).clone();
    let bread = "MelvorBase:Bread";
    let mut bread_item = item(bread, 5);
    bread_item.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    food_catalog_owned.items.insert(bread.into(), bread_item);
    food_catalog_owned.shop_purchases.insert(
        "MelvorBase:AutoEat".into(),
        ShopPurchase {
            id: "MelvorBase:AutoEat".into(),
            display_name: "Auto Eat".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:CombatFood".into(),
                                name: "FlatAutoEatThreshold".into(),
                            },
                            value: 0.25,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:CombatFood".into(),
                                name: "FlatAutoEatEfficiency".into(),
                            },
                            value: 0.80,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:CombatFood".into(),
                                name: "FlatAutoEatHPLimit".into(),
                            },
                            value: 0.60,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    // Give Rat & Goblin slow attack interval (60s) so 99-combat player kills them with 0 enemy
    // attacks performed — satisfying `populate_bracket`'s stationary zero-hit requirement!
    for eid in [RAT, GOBLIN] {
        food_catalog_owned
            .enemies
            .get_mut(eid)
            .unwrap()
            .stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 60_000.0);
    }
    food_catalog_owned.acquisition_index = AcquisitionIndex::build(&food_catalog_owned);
    let food_catalog = Arc::new(food_catalog_owned);

    let mut stream_profile = base_profile("astra-stage1");
    stream_profile.set_skill_level("MelvorBase:Hitpoints", 99);
    stream_profile.set_skill_level("MelvorBase:Attack", 99);
    stream_profile.set_skill_level("MelvorBase:Strength", 99);
    stream_profile
        .shop_purchases
        .insert("MelvorBase:AutoEat".into(), 1);
    let stream_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(bread, DepletionMode::Infinite)),
        ..Default::default()
    };
    stream_profile
        .skill_loadouts
        .insert(COMBAT.into(), stream_lo);
    stream_profile
        .owned_pool
        .set_consumable_quantity(bread, 500);

    let prefilled_cache = Arc::new(MicroBracketCache::new());
    // Explicitly populate combat brackets for Rat & Goblin with the exact Stage-1 config
    // (`FrozenSnapshot`, `max_duration_hours = 0.25`) and assert the cache is genuinely non-empty!
    let pop_cfg = CombatSimConfig {
        fresh_slayer_tasks: true,
        progression_mode: ProgressionMode::FrozenSnapshot,
        stop_on_death: true,
        max_duration_hours: 0.25,
        time_weather: Some(stream_profile.time_weather.clone()),
        populate_bracket_cache: true,
        collect_stat_provenance: false,
        ..CombatSimConfig::default()
    };
    let stream_combat_lo = stream_profile.loadout_for_skill(COMBAT);
    let mut pop_rng = Xoshiro256PlusPlus::seed_from_u64(42);
    for eid in [RAT, GOBLIN] {
        let _ = simulate_combat_trial_with_config(
            &food_catalog,
            &stream_profile,
            &stream_combat_lo,
            &CombatTarget::EnemyInArea {
                enemy_id: eid.into(),
                area_id: "MelvorBase:Meadow".into(),
            },
            CombatStopCondition::Kills(30),
            Some(&prefilled_cache),
            &pop_cfg,
            &mut pop_rng,
        );
    }
    assert!(
        !prefilled_cache.is_empty(),
        "expected MicroBracketCache to hold populated combat brackets before Stage-1 check"
    );

    let prefilled_runner = SimRunner::with_shared_cache(
        Arc::clone(&food_catalog),
        Arc::clone(&prefilled_cache),
        stream_profile.clone(),
    );

    let mut stage1_warm_batches: Vec<Vec<SkillRankingRow>> = Vec::new();
    let warm_batches_cell = Mutex::new(&mut stage1_warm_batches);
    let _ = prefilled_runner
        .rank_skill_methods_with_progress(
            &stream_profile,
            Some(COMBAT),
            ObjectiveMetric::TrueNetGpPerHr,
            no_opt,
            true,
            &SimJobToken::new(),
            |batch| {
                warm_batches_cell.lock().unwrap().push(batch);
            },
            |_, _, _| {},
        )
        .unwrap();

    let cold_runner = SimRunner::new(Arc::clone(&food_catalog), stream_profile.clone());
    let mut stage1_cold_batches: Vec<Vec<SkillRankingRow>> = Vec::new();
    let cold_batches_cell = Mutex::new(&mut stage1_cold_batches);
    let _ = cold_runner
        .rank_skill_methods_with_progress(
            &stream_profile,
            Some(COMBAT),
            ObjectiveMetric::TrueNetGpPerHr,
            no_opt,
            true,
            &SimJobToken::new(),
            |batch| {
                cold_batches_cell.lock().unwrap().push(batch);
            },
            |_, _, _| {},
        )
        .unwrap();
    assert!(
        !stage1_warm_batches.is_empty(),
        "expected Stage-1 streamed batches"
    );
    assert_eq!(
        serde_json::to_vec(&stage1_warm_batches[0]).unwrap(),
        serde_json::to_vec(&stage1_cold_batches[0]).unwrap(),
        "Stage-1 Combat screen batch MUST be identical between cold and prefilled MicroBracketCache"
    );

    // --- Counterexample: shared MasteryGuildBonus depending on external Woodcutting toolbelt ---
    let mut shared_mod_cat = (*multi_skill_catalog()).clone();
    let wc_axe = "MelvorBase:WcAxe";
    let mut axe_item = item(wc_axe, 20);
    axe_item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WcTool".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    shared_mod_cat.items.insert(wc_axe.into(), axe_item);
    shared_mod_cat.toolbelt_slots.insert(
        "MelvorBase:WcToolSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:WcToolSlot".into(),
            display_name: "WC Tool".into(),
            skill_id: Some(WOODCUTTING.into()),
            fits_type: "MelvorBase:WcTool".into(),
            unlock_requirements: Vec::new(),
        },
    );
    shared_mod_cat.mastery_guild_bonuses.insert(
        "MelvorBase:CrossSkillBonus".into(),
        MasteryGuildBonus {
            id: "MelvorBase:CrossSkillBonus".into(),
            skill_id: None,
            display_name: "Cross Skill Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: WOODCUTTING.into(),
                    item_id: wc_axe.into(),
                    quantity: 1,
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:MiningAction".into(),
                            name: "PercentInterval".into(),
                        },
                        value: -0.20,
                        local_context: Some(serde_json::json!({
                            "Component": { "Entity": MINING, "Component": "Action" }
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: Vec::new(),
                }),
                ..Default::default()
            },
        },
    );
    // --- Isolated Astrology regression (NO CrossSkillBonus; Mining keeps a toolbelt populated so
    // `has_any_skill_toolbelts` stays true throughout while Woodcutting's toolbelt is cleared!) ---
    let mut astro_cat = (*multi_skill_catalog()).clone();
    let astro = "MelvorBase:Astrology";
    astro_cat.skills.insert(astro.into(), skill(astro, false));
    let mut astro_axe = item(wc_axe, 20);
    astro_axe.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WcTool".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    astro_cat.items.insert(wc_axe.into(), astro_axe);
    astro_cat.toolbelt_slots.insert(
        "MelvorBase:WcToolSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:WcToolSlot".into(),
            display_name: "WC Tool".into(),
            skill_id: Some(WOODCUTTING.into()),
            fits_type: "MelvorBase:WcTool".into(),
            unlock_requirements: Vec::new(),
        },
    );
    astro_cat.astrology_table_events.insert(
        "MelvorBase:ExternalTableEvent".into(),
        AstrologyTableEvent {
            id: "MelvorBase:ExternalTableEvent".into(),
            display_name: "External Table Event".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 1.0,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: WOODCUTTING.into(),
                    item_id: wc_axe.into(),
                    quantity: 1,
                },
            }],
            events: Vec::new(),
        },
    );
    astro_cat.astrology_constellations.insert(
        "MelvorBase:StarOne".into(),
        AstrologyConstellation {
            id: "MelvorBase:StarOne".into(),
            display_name: "Star One".into(),
            icon: String::new(),
            category: None,
            base_experience: 25.0,
            base_interval: 3000.0,
            base_knowledge: 10.0,
            minor_node_unlock_knowledge: Vec::new(),
            minor_nodes: Vec::new(),
            minor_nodes_per_major_node: 0,
            major_nodes: Vec::new(),
            star_nodes: Vec::new(),
            events: vec!["MelvorBase:ExternalTableEvent".into()],
            entities: Vec::new(),
            per_minor_node_bonuses: None,
            requirements: Vec::new(),
            secondary_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    astro_cat.acquisition_index = AcquisitionIndex::build(&astro_cat);
    let astro_cat = Arc::new(astro_cat);

    let mut astro_profile = base_profile("astra-astro-only");
    astro_profile
        .skills
        .insert(astro.into(), SkillProgress { level: 1, xp: 0.0 });
    astro_profile
        .skill_loadouts
        .insert(astro.into(), SkillLoadout::default());
    let mut mining_keep_lo = SkillLoadout::default();
    mining_keep_lo
        .toolbelt
        .insert("MelvorBase:MiningTool".into(), PICK.into());
    astro_profile
        .skill_loadouts
        .insert(MINING.into(), mining_keep_lo);
    let mut astro_wc_lo = SkillLoadout::default();
    astro_wc_lo
        .toolbelt
        .insert("MelvorBase:WcToolSlot".into(), wc_axe.into());
    astro_profile
        .skill_loadouts
        .insert(WOODCUTTING.into(), astro_wc_lo);
    assert!(astro_profile.has_any_skill_toolbelts());

    let astro_cache = Arc::new(MicroBracketCache::new());
    let astro_runner =
        SimRunner::with_shared_cache(Arc::clone(&astro_cat), astro_cache, astro_profile.clone());
    assert_cold_parity(
        &astro_cat,
        &astro_runner,
        &astro_profile,
        Some(astro),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    astro_profile
        .skill_loadouts
        .get_mut(WOODCUTTING)
        .unwrap()
        .toolbelt
        .clear();
    assert!(
        astro_profile.has_any_skill_toolbelts(),
        "global toolbelt fallback flag must remain unchanged so AstrologyTableEvent guard is isolated"
    );
    assert_cold_parity(
        &astro_cat,
        &astro_runner,
        &astro_profile,
        Some(astro),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    assert_eq!(
        astro_runner
            .cache()
            .last_ranking_scan_stats()
            .non_combat_misses,
        1,
        "isolated external toolbelt change affecting AstrologyTableEvent MUST miss Astrology"
    );

    // --- Counterexample: shared MasteryGuildBonus depending on external Woodcutting toolbelt ---
    shared_mod_cat.acquisition_index = AcquisitionIndex::build(&shared_mod_cat);
    let shared_mod_cat = Arc::new(shared_mod_cat);
    let mut ext_profile = base_profile("astra-ext-mod");
    ext_profile
        .skill_loadouts
        .insert(MINING.into(), SkillLoadout::default());
    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .toolbelt
        .insert("MelvorBase:WcToolSlot".into(), wc_axe.into());
    ext_profile.skill_loadouts.insert(WOODCUTTING.into(), wc_lo);
    let ext_cache = Arc::new(MicroBracketCache::new());
    let ext_runner =
        SimRunner::with_shared_cache(Arc::clone(&shared_mod_cat), ext_cache, ext_profile.clone());
    assert_cold_parity(
        &shared_mod_cat,
        &ext_runner,
        &ext_profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    ext_profile
        .skill_loadouts
        .get_mut(WOODCUTTING)
        .unwrap()
        .toolbelt
        .clear();
    assert_cold_parity(
        &shared_mod_cat,
        &ext_runner,
        &ext_profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    assert_eq!(
        ext_runner
            .cache()
            .last_ranking_scan_stats()
            .non_combat_misses,
        1,
        "external toolbelt change affecting shared MasteryGuildBonus MUST miss Mining"
    );

    // --- Counterexample: Combat equipment extra_consumable MUST NOT mask legacy Mining toolbelt
    // fallback disabling when Woodcutting gains its first toolbelt item (`profile.rs:1292`) ---
    let mut legacy_cat = (*multi_skill_catalog()).clone();
    let mut legacy_wc_axe = item(wc_axe, 20);
    legacy_wc_axe.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WcTool".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    legacy_cat.items.insert(wc_axe.into(), legacy_wc_axe);
    legacy_cat.mastery_guild_bonuses.insert(
        "MelvorBase:MiningOwnLegacyPickBonus".into(),
        MasteryGuildBonus {
            id: "MelvorBase:MiningOwnLegacyPickBonus".into(),
            skill_id: Some(MINING.into()),
            display_name: "Legacy Pick Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: MINING.into(),
                    item_id: PICK.into(),
                    quantity: 1,
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:MiningAction".into(),
                            name: "PercentInterval".into(),
                        },
                        value: -0.25,
                        local_context: Some(serde_json::json!({
                            "Component": { "Entity": MINING, "Component": "Action" }
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: Vec::new(),
                }),
                ..Default::default()
            },
        },
    );
    legacy_cat.acquisition_index = AcquisitionIndex::build(&legacy_cat);
    let legacy_cat = Arc::new(legacy_cat);

    let mut legacy_prof = base_profile("astra-legacy-fallback");
    legacy_prof.equipped_toolbelt_items.insert(PICK.into(), 1);
    let mut combat_eq_extra = SkillLoadout::default();
    combat_eq_extra
        .equipment
        .insert("MelvorBase:Offhand".into(), AMMO.into());
    combat_eq_extra.extra_consumables.insert(
        "MelvorBase:Offhand".into(),
        ConsumableSlotConfig::new(AMMO, DepletionMode::Infinite),
    );
    legacy_prof
        .skill_loadouts
        .insert(COMBAT.into(), combat_eq_extra);
    legacy_prof
        .skill_loadouts
        .insert(WOODCUTTING.into(), SkillLoadout::default());
    assert!(
        !legacy_prof.has_any_skill_toolbelts(),
        "equipment-slot extra_consumable must not count as a skill toolbelt"
    );
    let legacy_cache = Arc::new(MicroBracketCache::new());
    let legacy_runner =
        SimRunner::with_shared_cache(Arc::clone(&legacy_cat), legacy_cache, legacy_prof.clone());
    assert_cold_parity(
        &legacy_cat,
        &legacy_runner,
        &legacy_prof,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    legacy_prof
        .skill_loadouts
        .get_mut(WOODCUTTING)
        .unwrap()
        .toolbelt
        .insert("MelvorBase:WcToolSlot".into(), wc_axe.into());
    assert!(legacy_prof.has_any_skill_toolbelts());
    assert_cold_parity(
        &legacy_cat,
        &legacy_runner,
        &legacy_prof,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    assert_eq!(
        legacy_runner
            .cache()
            .last_ranking_scan_stats()
            .non_combat_misses,
        1,
        "disabling Mining legacy toolbelt fallback while Combat has equipment extra_consumables MUST miss"
    );

    // --- Priority Fishing snapshot reload MUST succeed when row.target genuinely refines candidate.target ---
    let mut pf_cat = (*catalog).clone();
    let gold_fish = "MelvorBase:GoldFish";
    pf_cat.items.insert(gold_fish.into(), item(gold_fish, 250));
    pf_cat
        .fishing_recipes
        .get_mut(FISH)
        .unwrap()
        .random_products
        .push(WeightedItemDrop {
            item_id: gold_fish.into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 10.0,
        });
    pf_cat.acquisition_index = AcquisitionIndex::build(&pf_cat);
    let pf_cat = Arc::new(pf_cat);
    let pf_dir = tempfile::tempdir().unwrap();
    let pf_profile = base_profile("priority-fish-1");
    {
        let c = Arc::new(MicroBracketCache::with_ranking_persistence(
            pf_dir.path().to_path_buf(),
            "pf-v1".into(),
        ));
        let r = SimRunner::with_shared_cache(Arc::clone(&pf_cat), c, pf_profile.clone());
        let rows = assert_cold_parity(
            &pf_cat,
            &r,
            &pf_profile,
            Some(FISHING),
            ObjectiveMetric::TrueNetGpPerHr,
            opts(true),
        );
        assert!(
            matches!(
                &rows[0].target,
                ChainTarget::SkillAction(SkillActionTarget::Fishing {
                    priority_product_id: Some(pid),
                    ..
                }) if pid == gold_fish
            ),
            "expected winning Priority Fishing row to refine target to GoldFish, got {:?}",
            rows[0].target
        );
    }
    {
        let c2 = Arc::new(MicroBracketCache::with_ranking_persistence(
            pf_dir.path().to_path_buf(),
            "pf-v1".into(),
        ));
        let r2 = SimRunner::with_shared_cache(Arc::clone(&pf_cat), c2, pf_profile.clone());
        assert_cold_parity(
            &pf_cat,
            &r2,
            &pf_profile,
            Some(FISHING),
            ObjectiveMetric::TrueNetGpPerHr,
            opts(true),
        );
        assert_eq!(
            r2.cache().last_ranking_scan_stats().non_combat_hits,
            1,
            "persisted Priority Fishing row (with priority_product_id: Some(GoldFish)) MUST reload cleanly"
        );
    }

    // --- Payload integrity checksum rejects structurally valid tampered row XP rate (key untouched!) ---
    let tamper_dir = tempfile::tempdir().unwrap();
    let tamper_profile = base_profile("tamper-1");
    {
        let c = Arc::new(MicroBracketCache::with_ranking_persistence(
            tamper_dir.path().to_path_buf(),
            "tamper-v1".into(),
        ));
        let r = SimRunner::with_shared_cache(Arc::clone(&catalog), c, tamper_profile.clone());
        assert_cold_parity(
            &catalog,
            &r,
            &tamper_profile,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(true),
        );
    }
    // Mutate ONLY `rows[0].row.effective_target_xp_per_hr` while preserving the entire key verbatim!
    let mut tampered = false;
    for entry in fs::read_dir(tamper_dir.path()).unwrap().flatten() {
        let raw = fs::read_to_string(entry.path()).unwrap();
        if let Ok(mut env) = serde_json::from_str::<serde_json::Value>(&raw)
            && let Some(payload_str) = env.get("payload").and_then(|p| p.as_str())
            && let Ok(mut snap) = serde_json::from_str::<serde_json::Value>(payload_str)
            && let Some(row_obj) = snap
                .get_mut("rows")
                .and_then(|r| r.as_array_mut())
                .and_then(|a| a.first_mut())
                .and_then(|e| e.get_mut("row"))
                .and_then(|r| r.as_object_mut())
        {
            row_obj.insert(
                "effective_target_xp_per_hr".into(),
                serde_json::json!(999_999.0),
            );
            env["payload"] = serde_json::Value::String(serde_json::to_string(&snap).unwrap());
            fs::write(entry.path(), serde_json::to_vec(&env).unwrap()).unwrap();
            tampered = true;
        }
    }
    assert!(
        tampered,
        "expected a persisted ranking snapshot to tamper with"
    );
    {
        let c = Arc::new(MicroBracketCache::with_ranking_persistence(
            tamper_dir.path().to_path_buf(),
            "tamper-v1".into(),
        ));
        let r = SimRunner::with_shared_cache(Arc::clone(&catalog), c, tamper_profile.clone());
        assert_cold_parity(
            &catalog,
            &r,
            &tamper_profile,
            Some(MINING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts(true),
        );
        assert_eq!(
            r.cache().last_ranking_scan_stats().non_combat_hits,
            0,
            "tampered snapshot payload MUST fail integrity checksum and re-simulate cleanly"
        );
    }

    // --- Catalog identity guard: distinct catalog reusing same persistence cache must NOT hydrate ---
    let mut alt_catalog_owned = (*multi_skill_catalog()).clone();
    alt_catalog_owned
        .mining_recipes
        .get_mut(ORE)
        .unwrap()
        .base_experience = 999.0;
    let alt_catalog = Arc::new(alt_catalog_owned);
    let alt_runner = SimRunner::with_shared_cache(
        Arc::clone(&alt_catalog),
        Arc::clone(&cache),
        gp_profile.clone(),
    );
    assert_cold_parity(
        &alt_catalog,
        &alt_runner,
        &gp_profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        opts(true),
    );
    assert_eq!(
        alt_runner.cache().last_ranking_scan_stats().non_combat_hits,
        0,
        "distinct catalog instance reusing persistence cache must not hydrate prior catalog rows"
    );
}

#[test]
fn isolated_agility_technique_and_prayer_unlock_external_toolbelt_regressions() {
    let wc_axe = "MelvorBase:WcAxe";
    let agi = "MelvorBase:Agility";
    let no_opt = RankingSimOptions {
        optimize_owned_gear: false,
        ..opts(true)
    };

    // 1. Free Agility course whose AgilityTechnique difficulty-met bonus has an external
    // Woodcutting toolbelt requirement (plus verifying cold parity when the external toolbelt changes).
    // Mining keeps a toolbelt item populated so `has_any_skill_toolbelts()` stays `true` throughout!
    let mut agi_cat = (*multi_skill_catalog()).clone();
    agi_cat.skills.insert(agi.into(), skill(agi, false));
    let mut axe_item = item(wc_axe, 20);
    axe_item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WcTool".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    agi_cat.items.insert(wc_axe.into(), axe_item);
    agi_cat.toolbelt_slots.insert(
        "MelvorBase:WcToolSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:WcToolSlot".into(),
            display_name: "WC Tool".into(),
            skill_id: Some(WOODCUTTING.into()),
            fits_type: "MelvorBase:WcTool".into(),
            unlock_requirements: Vec::new(),
        },
    );
    agi_cat.agility_locations.insert(
        "MelvorBase:FreeLoc".into(),
        AgilityLocation {
            id: "MelvorBase:FreeLoc".into(),
            display_name: "Free Track".into(),
            icon: String::new(),
            is_technique_location: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    agi_cat.agility_techniques.insert(
        "MelvorBase:SprintTech".into(),
        AgilityTechnique {
            id: "MelvorBase:SprintTech".into(),
            display_name: "Sprint".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: WOODCUTTING.into(),
                    item_id: wc_axe.into(),
                    quantity: 1,
                },
            }],
            difficulty_met_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Agility".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.25,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            training_location: None,
        },
    );
    agi_cat.agility_obstacles.insert(
        "MelvorBase:FreeObs".into(),
        AgilityObstacle {
            id: "MelvorBase:FreeObs".into(),
            display_name: "Jump".into(),
            icon: String::new(),
            base_interval: 3000.0,
            technique: Some("MelvorBase:SprintTech".into()),
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    agi_cat.agility_course_paths.insert(
        "MelvorBase:FreePath".into(),
        AgilityCoursePath {
            id: "MelvorBase:FreePath".into(),
            display_name: "Path".into(),
            obstacles: vec!["MelvorBase:FreeObs".into()],
            base_experience: 40.0,
            base_technique_experience: 0.0,
            random_obstacle_products: Vec::new(),
        },
    );
    agi_cat.agility_courses.insert(
        "MelvorBase:FreeCourse".into(),
        AgilityCourse {
            id: "MelvorBase:FreeCourse".into(),
            display_name: "Free Course".into(),
            icon: String::new(),
            location: "MelvorBase:FreeLoc".into(),
            paths: vec!["MelvorBase:FreePath".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    agi_cat.acquisition_index = AcquisitionIndex::build(&agi_cat);
    let agi_cat = Arc::new(agi_cat);

    let mut agi_profile = base_profile("astra-agi-tech");
    agi_profile
        .skills
        .insert(agi.into(), SkillProgress { level: 1, xp: 0.0 });
    agi_profile
        .skill_loadouts
        .insert(agi.into(), SkillLoadout::default());
    let mut mining_keep = SkillLoadout::default();
    mining_keep
        .toolbelt
        .insert("MelvorBase:MiningTool".into(), PICK.into());
    agi_profile
        .skill_loadouts
        .insert(MINING.into(), mining_keep);
    let mut wc_with_axe = SkillLoadout::default();
    wc_with_axe
        .toolbelt
        .insert("MelvorBase:WcToolSlot".into(), wc_axe.into());
    agi_profile
        .skill_loadouts
        .insert(WOODCUTTING.into(), wc_with_axe);
    assert!(agi_profile.has_any_skill_toolbelts());

    let agi_cache = Arc::new(MicroBracketCache::new());
    let agi_runner =
        SimRunner::with_shared_cache(Arc::clone(&agi_cat), agi_cache, agi_profile.clone());
    let agi_before = assert_cold_parity(
        &agi_cat,
        &agi_runner,
        &agi_profile,
        Some(agi),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    agi_profile
        .skill_loadouts
        .get_mut(WOODCUTTING)
        .unwrap()
        .toolbelt
        .clear();
    assert!(
        agi_profile.has_any_skill_toolbelts(),
        "global toolbelt flag must stay constant so AgilityTechnique guard is isolated"
    );
    let agi_after = assert_cold_parity(
        &agi_cat,
        &agi_runner,
        &agi_profile,
        Some(agi),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    // Per DLL `ActiveAgilityObstacle.UpdateTechniqueDifficultyModifiers`, difficulty-met bonuses
    // apply regardless of technique training `unlock_requirements`, while the cache still
    // conservatively invalidates on external `unlock_requirements` changes.
    assert!(
        (agi_before[0].effective_target_xp_per_hr - agi_after[0].effective_target_xp_per_hr).abs()
            < 1e-6,
        "difficulty-met bonus applies regardless of technique training unlock ({} vs {})",
        agi_before[0].effective_target_xp_per_hr,
        agi_after[0].effective_target_xp_per_hr
    );
    assert_eq!(
        agi_runner
            .cache()
            .last_ranking_scan_stats()
            .non_combat_misses,
        1,
        "external toolbelt change affecting AgilityTechnique unlock_requirements MUST miss Agility"
    );

    // 2. Non-combat Mining loadout with configured Prayer whose unlock_requirements checks Woodcutting
    // toolbelt (`stats.rs:2910`). Mining keeps its toolbelt populated so `has_any_skill_toolbelts`
    // stays `true` throughout!
    let mut prayer_cat = (*multi_skill_catalog()).clone();
    let mut prayer_axe = item(wc_axe, 20);
    prayer_axe.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WcTool".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    prayer_cat.items.insert(wc_axe.into(), prayer_axe);
    prayer_cat.toolbelt_slots.insert(
        "MelvorBase:WcToolSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:WcToolSlot".into(),
            display_name: "WC Tool".into(),
            skill_id: Some(WOODCUTTING.into()),
            fits_type: "MelvorBase:WcTool".into(),
            unlock_requirements: Vec::new(),
        },
    );
    prayer_cat.prayer_slots.insert(
        "MelvorBase:PrayerSlot1".into(),
        PrayerSlot {
            id: "MelvorBase:PrayerSlot1".into(),
            fits_type: "MelvorBase:StandardPrayer".into(),
            unlock_requirements: Vec::new(),
        },
    );
    prayer_cat.prayers.insert(
        "MelvorBase:MiningBlessing".into(),
        Prayer {
            id: "MelvorBase:MiningBlessing".into(),
            display_name: "Mining Blessing".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:StandardPrayer".into(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:MiningAction".into(),
                        name: "PercentInterval".into(),
                    },
                    value: -0.25,
                    local_context: Some(serde_json::json!({
                        "Component": { "Entity": MINING, "Component": "Action" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 0,
            },
            consumes_on: None,
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: WOODCUTTING.into(),
                    item_id: wc_axe.into(),
                    quantity: 1,
                },
            }],
        },
    );
    prayer_cat.acquisition_index = AcquisitionIndex::build(&prayer_cat);
    let prayer_cat = Arc::new(prayer_cat);

    let mut prayer_profile = base_profile("astra-prayer-unlock");
    let mut mining_prayer_lo = SkillLoadout::default();
    mining_prayer_lo
        .toolbelt
        .insert("MelvorBase:MiningTool".into(), PICK.into());
    mining_prayer_lo.prayers.insert(
        "MelvorBase:PrayerSlot1".into(),
        "MelvorBase:MiningBlessing".into(),
    );
    prayer_profile
        .skill_loadouts
        .insert(MINING.into(), mining_prayer_lo);
    let mut wc_prayer_lo = SkillLoadout::default();
    wc_prayer_lo
        .toolbelt
        .insert("MelvorBase:WcToolSlot".into(), wc_axe.into());
    prayer_profile
        .skill_loadouts
        .insert(WOODCUTTING.into(), wc_prayer_lo);
    assert!(prayer_profile.has_any_skill_toolbelts());

    let prayer_cache = Arc::new(MicroBracketCache::new());
    let prayer_runner = SimRunner::with_shared_cache(
        Arc::clone(&prayer_cat),
        prayer_cache,
        prayer_profile.clone(),
    );
    assert_cold_parity(
        &prayer_cat,
        &prayer_runner,
        &prayer_profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    prayer_profile
        .skill_loadouts
        .get_mut(WOODCUTTING)
        .unwrap()
        .toolbelt
        .clear();
    assert!(
        prayer_profile.has_any_skill_toolbelts(),
        "global toolbelt flag must stay constant so Prayer unlock guard is isolated"
    );
    assert_cold_parity(
        &prayer_cat,
        &prayer_runner,
        &prayer_profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_opt,
    );
    assert_eq!(
        prayer_runner
            .cache()
            .last_ranking_scan_stats()
            .non_combat_misses,
        1,
        "external toolbelt change affecting configured Prayer unlock_requirements MUST miss Mining"
    );

    // 3. No Bank external root OR-requirement: Mining recipe requires Woodcutting axe OR stocked
    // Farming potion. Raw profile stays unlocked via stocked Farming potion after removing axe,
    // while No Bank strips the potion -> MUST MISS and match cold!
    let mut root_or_cat = (*multi_skill_catalog()).clone();
    let mut or_axe = item(wc_axe, 20);
    or_axe.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WcTool".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    root_or_cat.items.insert(wc_axe.into(), or_axe);
    root_or_cat.toolbelt_slots.insert(
        "MelvorBase:WcToolSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:WcToolSlot".into(),
            display_name: "WC Tool".into(),
            skill_id: Some(WOODCUTTING.into()),
            fits_type: "MelvorBase:WcTool".into(),
            unlock_requirements: Vec::new(),
        },
    );
    // Place the OR-requirement in `display_requirements` (evaluated by
    // `effective_mining_recipe_requirements`) to prove inherited/display requirements are guarded!
    root_or_cat
        .mining_recipes
        .get_mut(ORE)
        .unwrap()
        .display_requirements = vec![
        Requirement {
            is_or: true,
            kind: RequirementKind::ToolbeltItemEquipped {
                skill_id: WOODCUTTING.into(),
                item_id: wc_axe.into(),
                quantity: 1,
            },
        },
        Requirement {
            is_or: true,
            kind: RequirementKind::ToolbeltItemEquipped {
                skill_id: FARMING.into(),
                item_id: POTION.into(),
                quantity: 1,
            },
        },
    ];
    root_or_cat.acquisition_index = AcquisitionIndex::build(&root_or_cat);
    let root_or_cat = Arc::new(root_or_cat);

    let mut or_profile = base_profile("astra-nobank-root-or");
    let mut or_mining_lo = SkillLoadout::default();
    or_mining_lo
        .toolbelt
        .insert("MelvorBase:MiningTool".into(), PICK.into());
    or_profile
        .skill_loadouts
        .insert(MINING.into(), or_mining_lo);
    let mut or_wc_lo = SkillLoadout::default();
    or_wc_lo
        .toolbelt
        .insert("MelvorBase:WcToolSlot".into(), wc_axe.into());
    or_profile
        .skill_loadouts
        .insert(WOODCUTTING.into(), or_wc_lo);
    let or_farm_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(POTION, DepletionMode::Deplete)),
        ..Default::default()
    };
    or_profile.skill_loadouts.insert(FARMING.into(), or_farm_lo);
    or_profile.owned_pool.set_consumable_quantity(POTION, 10);

    let no_bank_no_opt = RankingSimOptions {
        optimize_owned_gear: false,
        ..opts(false)
    };
    let or_cache = Arc::new(MicroBracketCache::new());
    let or_runner =
        SimRunner::with_shared_cache(Arc::clone(&root_or_cat), or_cache, or_profile.clone());
    assert_cold_parity(
        &root_or_cat,
        &or_runner,
        &or_profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_bank_no_opt,
    );
    // Remove Woodcutting axe while Farming potion stays stocked in raw bank: raw candidate
    // remains Unlocked, but No Bank strips Farming potion -> sanitized eligibility changes!
    or_profile
        .skill_loadouts
        .get_mut(WOODCUTTING)
        .unwrap()
        .toolbelt
        .clear();
    assert_cold_parity(
        &root_or_cat,
        &or_runner,
        &or_profile,
        Some(MINING),
        ObjectiveMetric::EffectiveTargetXpPerHr,
        no_bank_no_opt,
    );
    assert_eq!(
        or_runner
            .cache()
            .last_ranking_scan_stats()
            .non_combat_misses,
        1,
        "No Bank external root OR-requirement must miss when sanitized eligibility flips"
    );
}
