use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::{
    ArtisanRecipe, Attack, AttackChance, AttackStance, ChanceItemQty, CombatArea, CombatLevelDef,
    CombatStatDef, CombatStatsBlock, CombatStyle, ComponentModifier, CostBundle, Currency,
    CurrencyQty, DamageExperienceGain, DropPool, Enemy, EnemyStanceWeight, EquipmentCapability,
    EquipmentSlot, FarmingCategory, FarmingRecipe, FiremakingBonfire, FiremakingRecipe,
    GameCatalog, Item, ItemCapabilities, ItemQty, LevelRatio, MiningRecipe, ModifierBundle, Skill,
    StatKey, ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeaponType,
    WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_pck::steam::detect_melvor_install;
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget};
use mi2_sim::runner::CombatLabRequest;
use mi2_sim::skills::SkillActionTarget;
use mi2_tauri::catalog_dto::build_catalog_index;
use mi2_tauri::commands::{AfkScheduleOptimizeRequest, AppPaths, AppState, AutoEquipRequest};
use mi2_tauri::icon_protocol::{
    IconProtocolCache, format_icon_url, handle_tauri_icon_request, resolve_icon_response,
};
use mi2_tauri::jobs::{JobOutcome, RankingRequest, SimChannel, SimEventSink, SimIpcEvent};
use serde_json::json;
use tempfile::TempDir;

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<SimIpcEvent>>,
}

impl RecordingSink {
    fn snapshot(&self) -> Vec<SimIpcEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl SimEventSink for RecordingSink {
    fn emit(&self, event: SimIpcEvent) {
        self.events.lock().unwrap().push(event);
    }
}

fn temp_app_paths(dir: &TempDir) -> AppPaths {
    AppPaths {
        cache_dir: dir.path().join("cache"),
        profiles_dir: dir.path().join("profiles"),
        settings_path: dir.path().join("config").join("settings.json"),
    }
}

fn gp(qty: i64) -> CurrencyQty {
    CurrencyQty {
        currency_id: "MelvorBase:GP".to_string(),
        quantity: qty,
    }
}

fn make_item(id: &str, name: &str, icon: &str, sell_gp: i64) -> Item {
    Item {
        id: id.to_string(),
        display_name: name.to_string(),
        display_name_plural: None,
        description: None,
        icon: icon.to_string(),
        sells_for: gp(sell_gp),
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

/// Builds a compact, realistic synthetic catalog with Gathering, Artisan, Combat, and intentionally
/// injected Tier-1 forbidden entries (Bonfire, Distillery, RingSlot2, UniqueCombatSlot) to verify
/// defensive filtering as well as fast/slow MC simulations.
fn make_synthetic_catalog(icons_dir: Option<&std::path::Path>) -> GameCatalog {
    let mut catalog = GameCatalog {
        namespace: "MelvorBase".to_string(),
        ..GameCatalog::default()
    };

    catalog.currencies.insert(
        "MelvorBase:GP".to_string(),
        Currency {
            id: "MelvorBase:GP".to_string(),
            display_name: "GP".to_string(),
            display_name_short: "GP".to_string(),
            icon: "res://Assets/Icons/gp.png".to_string(),
            display_priority: 0,
        },
    );

    for (sid, name, is_combat) in [
        ("MelvorBase:Woodcutting", "Woodcutting", false),
        ("MelvorBase:Mining", "Mining", false),
        ("MelvorBase:Smithing", "Smithing", false),
        ("MelvorBase:Firemaking", "Firemaking", false),
        ("MelvorBase:Farming", "Farming", false),
        ("MelvorBase:Combat", "Combat", true),
        ("MelvorBase:Attack", "Attack", true),
        ("MelvorBase:Strength", "Strength", true),
        ("MelvorBase:Defence", "Defence", true),
        ("MelvorBase:Hitpoints", "Hitpoints", true),
    ] {
        catalog.skills.insert(
            sid.to_string(),
            Skill {
                id: sid.to_string(),
                display_name: name.to_string(),
                icon: format!("res://Assets/Icons/{name}.png"),
                category: None,
                is_combat,
                requirements: Vec::new(),
            },
        );
    }

    // Equipment slots (including disabled RingSlot2 & UniqueCombatSlot to verify DTO strips them)
    catalog.equipment_slots.insert(
        "MelvorBase:Weapon".to_string(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".to_string(),
            display_name: "Weapon".to_string(),
            fits_type: "MelvorBase:Weapon".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.equipment_slots.insert(
        "MelvorBase:RingSlot2".to_string(),
        EquipmentSlot {
            id: "MelvorBase:RingSlot2".to_string(),
            display_name: "Ring 2 (Disabled)".to_string(),
            fits_type: "MelvorBase:Ring".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.equipment_slots.insert(
        "MelvorBase:UniqueCombatSlot".to_string(),
        EquipmentSlot {
            id: "MelvorBase:UniqueCombatSlot".to_string(),
            display_name: "Unique Combat Slot (Disabled)".to_string(),
            fits_type: "MelvorBase:Unique".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    catalog.toolbelt_slots.insert(
        "MelvorBase:AxeSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:AxeSlot".to_string(),
            display_name: "Axe".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            fits_type: "MelvorBase:Axe".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    // Items
    let mut axe = make_item(
        "MelvorBase:IronAxe",
        "Iron Axe",
        "res://Assets/Icons/iron_axe.png",
        50,
    );
    axe.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:AxeSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Experience".to_string(),
                    name: "PercentXPGained".to_string(),
                },
                value: 0.25,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(axe.id.clone(), axe);

    let mut sword = make_item(
        "MelvorBase:BronzeSword",
        "Bronze Sword",
        "res://Assets/Icons/bronze_sword.png",
        100,
    );
    let mut sword_stats = CombatStatsBlock::default();
    sword_stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 2_400.0);
    sword_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".to_string(), 12.0);
    sword_stats
        .stats
        .insert("MelvorBase:StabAccuracyBonus".to_string(), 10.0);
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: vec!["MelvorBase:Weapon".to_string()],
        requirements: Vec::new(),
        stats: sword_stats,
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:BasicSlash".to_string(),
            chance: 1.0,
        }],
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    sword.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Sword".to_string(),
        damage_type: "MelvorBase:Physical".to_string(),
        elements: Vec::new(),
        required_ammo_type: None,
    });
    catalog.items.insert(sword.id.clone(), sword);

    for (id, name, icon, price) in [
        (
            "MelvorBase:NormalLog",
            "Normal Logs",
            "res://Assets/Icons/normal_log.png",
            5,
        ),
        (
            "MelvorBase:CopperOre",
            "Copper Ore",
            "res://Assets/Icons/copper_ore.png",
            8,
        ),
        (
            "MelvorBase:CopperBar",
            "Copper Bar",
            "res://Assets/Icons/copper_bar.png",
            25,
        ),
    ] {
        catalog
            .items
            .insert(id.to_string(), make_item(id, name, icon, price));
    }

    // Recipes
    catalog.woodcutting_recipes.insert(
        "MelvorBase:NormalTree".to_string(),
        WoodcuttingRecipe {
            id: "MelvorBase:NormalTree".to_string(),
            display_name: "Normal Tree".to_string(),
            icon: "res://Assets/Icons/normal_log.png".to_string(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3_000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.mining_recipes.insert(
        "MelvorBase:CopperVein".to_string(),
        MiningRecipe {
            id: "MelvorBase:CopperVein".to_string(),
            display_name: "Copper Vein".to_string(),
            icon: "res://Assets/Icons/copper_ore.png".to_string(),
            category: None,
            subcategory: None,
            base_experience: 12.0,
            base_interval: 3_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:CopperOre".to_string(),
                quantity: 1,
            },
            random_products_per_hit: Vec::new(),
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.artisan_recipes.insert(
        "MelvorBase:SmeltCopperBar".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:SmeltCopperBar".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Copper Bar".to_string(),
            icon: "res://Assets/Icons/copper_bar.png".to_string(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CopperOre".to_string(),
                    quantity: 2,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CopperBar".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );

    catalog.firemaking_recipes.insert(
        "MelvorBase:BurnNormalLog".to_string(),
        FiremakingRecipe {
            id: "MelvorBase:BurnNormalLog".to_string(),
            display_name: "Normal Logs".to_string(),
            icon: "res://Assets/Icons/normal_log.png".to_string(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 2_500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:NormalLog".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: Vec::new(),
            currency_reward: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Intentionally inject forbidden Tier-1 objects to verify CatalogIndexDto defense-in-depth
    catalog.firemaking_bonfires.insert(
        "MelvorBase:NormalBonfire".to_string(),
        FiremakingBonfire {
            id: "MelvorBase:NormalBonfire".to_string(),
            display_name: "Normal Bonfire".to_string(),
            icon: "res://Assets/Icons/missing_artwork.png".to_string(),
            max_duration: 60.0,
            bonuses: None,
            requirements: Vec::new(),
        },
    );
    catalog.farming_categories.insert(
        "MelvorBase:Distillery".to_string(),
        FarmingCategory {
            id: "MelvorBase:Distillery".to_string(),
            display_name: "Distillery".to_string(),
            icon: "res://Assets/Icons/missing_artwork.png".to_string(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "MelvorBase:DistilleryDummy".to_string(),
        FarmingRecipe {
            id: "MelvorBase:DistilleryDummy".to_string(),
            display_name: "Distillery Dummy".to_string(),
            icon: "res://Assets/Icons/missing_artwork.png".to_string(),
            category: "MelvorBase:Distillery".to_string(),
            base_experience: 10.0,
            base_interval: 60.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Minimal Combat definitions so Combat Lab + Combat Chain + Enemy drops work cleanly
    for (id, skill_id, prio) in [
        ("MelvorBase:Attack", "MelvorBase:Attack", 0),
        ("MelvorBase:Strength", "MelvorBase:Strength", 1),
        ("MelvorBase:Defence", "MelvorBase:Defence", 2),
        ("MelvorBase:Hitpoints", "MelvorBase:Hitpoints", 3),
    ] {
        catalog.combat_levels.insert(
            id.to_string(),
            CombatLevelDef {
                id: id.to_string(),
                skill_id: skill_id.to_string(),
                display_priority: prio,
            },
        );
    }

    catalog.combat_styles.insert(
        "MelvorBase:Melee".to_string(),
        CombatStyle {
            id: "MelvorBase:Melee".to_string(),
            display_name: "Melee".to_string(),
            icon: "res://Assets/Icons/Combat.png".to_string(),
            max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
            max_ward_stat: "MelvorBase:MaximumWard".to_string(),
            armour_stat: "MelvorBase:Armour".to_string(),
            lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
            attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Attack".to_string(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".to_string(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".to_string(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:MeleeStrengthBonus",
                    "Levels": [{ "Level": "MelvorBase:Strength", "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![LevelRatio {
                level_id: "MelvorBase:Attack".to_string(),
                ratio: 0.25,
            }],
            uses_spells: false,
        },
    );

    catalog.attack_stances.insert(
        "MelvorBase:Slash".to_string(),
        AttackStance {
            id: "MelvorBase:Slash".to_string(),
            display_name: "Slash".to_string(),
            icon: "res://Assets/Icons/Combat.png".to_string(),
            combat_style: "MelvorBase:Melee".to_string(),
            evasion_stat: "MelvorBase:MeleeEvasion".to_string(),
            accuracy_stat: "MelvorBase:StabAccuracyBonus".to_string(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Strength".to_string(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );

    catalog.weapon_types.insert(
        "MelvorBase:Sword".to_string(),
        WeaponType {
            id: "MelvorBase:Sword".to_string(),
            display_name: "Sword".to_string(),
            stances: vec!["MelvorBase:Slash".to_string()],
        },
    );

    catalog.combat_stats.insert(
        "MelvorBase:AttackInterval".to_string(),
        CombatStatDef {
            id: "MelvorBase:AttackInterval".to_string(),
            display_name: "Attack Interval".to_string(),
            display_name_short: Some("Atk Spd".to_string()),
            icon: "res://Assets/Icons/Combat.png".to_string(),
            is_percent: false,
            allow_negative: false,
            display_priority: 0,
            category: None,
        },
    );

    catalog.attacks.insert(
        "MelvorBase:BasicSlash".to_string(),
        Attack {
            id: "MelvorBase:BasicSlash".to_string(),
            display_name: "Basic Slash".to_string(),
            damage_type: Some("MelvorBase:Physical".to_string()),
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:NormalDamage", "Data": { "Percent": 1.0 } }
                }]
            })],
            is_avoidable: true,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );

    let mut goblin_levels = BTreeMap::new();
    goblin_levels.insert("MelvorBase:Attack".to_string(), 3);
    goblin_levels.insert("MelvorBase:Strength".to_string(), 3);
    goblin_levels.insert("MelvorBase:Defence".to_string(), 3);
    goblin_levels.insert("MelvorBase:Hitpoints".to_string(), 8);

    let mut goblin_stats = CombatStatsBlock::default();
    goblin_stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 3_000.0);

    catalog.enemies.insert(
        "MelvorBase:Goblin".to_string(),
        Enemy {
            id: "MelvorBase:Goblin".to_string(),
            display_name: "Goblin".to_string(),
            icon: "res://Assets/Icons/goblin.png".to_string(),
            levels: goblin_levels,
            stats: goblin_stats,
            damage_type: Some("MelvorBase:Physical".to_string()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Slash".to_string(),
                weight: 1.0,
            }],
            drops: DropPool {
                fixed_items: Vec::new(),
                item_tables: vec![mi2_data::DropTable {
                    chance: 1.0,
                    table: vec![WeightedItemDrop {
                        item_id: "MelvorBase:CopperOre".to_string(),
                        min_quantity: 1,
                        max_quantity: 2,
                        weight: 1.0,
                    }],
                }],
                fixed_currencies: Vec::new(),
            },
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:BasicSlash".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    catalog.combat_areas.insert(
        "MelvorBase:GoblinCamp".to_string(),
        CombatArea {
            id: "MelvorBase:GoblinCamp".to_string(),
            display_name: "Goblin Camp".to_string(),
            icon: "res://Assets/Icons/goblin.png".to_string(),
            category: "MelvorBase:NormalAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:Goblin".to_string()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    if let Some(dir) = icons_dir {
        fs::create_dir_all(dir).unwrap();
        let copper_icon = dir.join("11111111111111111111111111111111.webp");
        fs::write(&copper_icon, b"RIFF\x10\x00\x00\x00WEBPVP8 ").unwrap();
        catalog
            .icon_manifest
            .insert("res://Assets/Icons/copper_bar.png".to_string(), copper_icon);
    }

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

fn make_test_profile() -> PlayerProfile {
    let mut profile = PlayerProfile {
        id: "hero_main".to_string(),
        name: "Hero Main".to_string(),
        ..PlayerProfile::default()
    };
    for sid in [
        "MelvorBase:Woodcutting",
        "MelvorBase:Mining",
        "MelvorBase:Smithing",
        "MelvorBase:Firemaking",
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ] {
        profile.set_skill_level(sid, 20);
    }
    profile.owned_pool.mark_owned("MelvorBase:IronAxe");
    profile.owned_pool.mark_owned("MelvorBase:BronzeSword");
    let mut combat_loadout = SkillLoadout::default();
    combat_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:BronzeSword".to_string(),
    );
    combat_loadout.attack_stance = Some("MelvorBase:Slash".to_string());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), combat_loadout);
    profile
}

/// Review Focus #5: launches a slow 10,000-trial job on channel "chain", immediately launches a
/// second job 5ms later, asserts Job 1 returns cancelled without emitting `sim:complete` and Job 2
/// completes cleanly with matching `job_id`.
#[test]
fn test_atomic_sim_cancellation_drops_stale_job() {
    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);
    let catalog = Arc::new(make_synthetic_catalog(Some(&paths.icons_dir())));
    let state = AppState::with_catalog(paths, catalog);
    let sink = Arc::new(RecordingSink::default());

    let profile = make_test_profile();

    // Job 1: heavy 10,000-trial multi-hour TargetDuration supply chain (Mining -> Smithing) so it
    // stays active well past the 5ms supersession window.
    let mut slow_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    slow_req.mode = CalcMode::TargetDuration(24.0);
    slow_req.stage1_trials = 250;
    slow_req.stage2_trials = 10_000;

    // Job 2: fast 64-trial steady-state simulation on the same "chain" channel.
    let mut fast_req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "MelvorBase:NormalTree".to_string(),
        }),
    );
    fast_req.mode = CalcMode::SteadyState;
    fast_req.stage1_trials = 32;
    fast_req.stage2_trials = 64;

    let job1 = state
        .start_chain_sim_core(slow_req, Arc::clone(&sink) as Arc<dyn SimEventSink>)
        .expect("Job 1 should start");
    let job1_id = job1.job_id;

    thread::sleep(Duration::from_millis(5));

    let job2 = state
        .start_chain_sim_core(fast_req, Arc::clone(&sink) as Arc<dyn SimEventSink>)
        .expect("Job 2 should start");
    let job2_id = job2.job_id;

    assert!(
        job2_id > job1_id,
        "Job 2 generation ({job2_id}) must be strictly greater than Job 1 ({job1_id})"
    );

    let outcome1 = job1.handle.join().expect("Job 1 thread must not panic");
    let outcome2 = job2.handle.join().expect("Job 2 thread must not panic");

    assert!(
        matches!(outcome1, JobOutcome::Cancelled),
        "Job 1 must be cancelled when superseded by Job 2, got: {outcome1:?}"
    );
    assert!(
        matches!(outcome2, JobOutcome::Completed(_)),
        "Job 2 must complete cleanly, got: {outcome2:?}"
    );

    let events = sink.snapshot();
    let job1_completes = events
        .iter()
        .filter(|e| matches!(e, SimIpcEvent::SimComplete(p) if p.job_id == job1_id))
        .count();
    assert_eq!(
        job1_completes, 0,
        "Stale Job 1 must NEVER emit sim:complete after being cancelled"
    );

    let job2_completes: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            SimIpcEvent::SimComplete(p) if p.job_id == job2_id => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(
        job2_completes.len(),
        1,
        "Job 2 must emit exactly one sim:complete with matching job_id={job2_id}"
    );
    assert_eq!(job2_completes[0].trials_completed, 64);

    // Ensure no Job 1 event was emitted after any Job 2 event started.
    if let Some(first_job2_pos) = events.iter().position(|e| e.job_id() == job2_id) {
        let stale_after_job2 = events[first_job2_pos..]
            .iter()
            .any(|e| e.job_id() == job1_id);
        assert!(
            !stale_after_job2,
            "No stale event from Job 1 may appear after Job 2 events begin"
        );
    }
}

/// Asserts `../etc/passwd` (plus encoded, backslash, and symlink traversal variants) returns
/// 403/404 while a valid cached icon hash serves `image/webp` / `image/png`.
#[test]
fn test_icon_protocol_rejects_path_traversal() {
    let tmp = TempDir::new().unwrap();
    let icons_dir = tmp.path().join("icons");
    fs::create_dir_all(&icons_dir).unwrap();

    // Outside file that MUST NOT be readable via traversal or symlinks
    let outside_secret = tmp.path().join("secret.webp");
    fs::write(&outside_secret, b"SECRET_OUTSIDE_DATA").unwrap();

    let webp_name = "a1b2c3d4e5f60123456789abcdef0123.webp";
    let webp_bytes = b"RIFF\x18\x00\x00\x00WEBPVP8 \x0c\x00\x00\x00testwebpdata".to_vec();
    fs::write(icons_dir.join(webp_name), &webp_bytes).unwrap();

    let png_name = "fedcba9876543210fedcba9876543210.png";
    let png_bytes = b"\x89PNG\r\n\x1a\nfake_png_payload".to_vec();
    fs::write(icons_dir.join(png_name), &png_bytes).unwrap();

    #[cfg(unix)]
    {
        let symlink_path = icons_dir.join("escape_link.webp");
        std::os::unix::fs::symlink(&outside_secret, &symlink_path).unwrap();
        let resp = resolve_icon_response(&icons_dir, "mi2icon://localhost/escape_link.webp");
        assert!(
            resp.status == 403 || resp.status == 404,
            "Symlink escaping icon cache must be rejected with 403/404, got {}",
            resp.status
        );
        assert_ne!(resp.body, b"SECRET_OUTSIDE_DATA");
    }

    // All traversal & injection payloads must return 403 or 404
    for bad_uri in [
        "../etc/passwd",
        "mi2icon://localhost/../etc/passwd",
        "mi2icon://localhost/../../etc/passwd",
        "mi2icon://localhost/../secret.webp",
        "mi2icon://localhost/%2e%2e/etc/passwd",
        "mi2icon://localhost/%2e%2e%2fsecret.webp",
        "mi2icon://localhost/..%5csecret.webp",
        "http://mi2icon.localhost/../etc/passwd",
        "mi2icon://localhost/nested/dir/icon.webp",
        "mi2icon://localhost/.hidden.webp",
        "mi2icon://localhost/not_an_image.txt",
        "mi2icon://localhost/",
    ] {
        let resp = resolve_icon_response(&icons_dir, bad_uri);
        assert!(
            resp.status == 403 || resp.status == 404,
            "Traversal/invalid URI `{bad_uri}` must return 403/404, got {}",
            resp.status
        );
    }

    // Missing valid-format icon must return 404
    let missing = resolve_icon_response(
        &icons_dir,
        "mi2icon://localhost/00000000000000000000000000000000.webp",
    );
    assert_eq!(missing.status, 404);

    // Valid cached WebP icon via Linux/macOS scheme URL
    let ok_webp = resolve_icon_response(&icons_dir, &format_icon_url(webp_name));
    assert_eq!(ok_webp.status, 200);
    assert_eq!(ok_webp.content_type, "image/webp");
    assert!(ok_webp.cache_control.is_some());
    assert_eq!(ok_webp.body, webp_bytes);

    // Valid cached WebP icon via Windows WebView2 normalized URL
    let ok_win_webp =
        resolve_icon_response(&icons_dir, &format!("http://mi2icon.localhost/{webp_name}"));
    assert_eq!(ok_win_webp.status, 200);
    assert_eq!(ok_win_webp.content_type, "image/webp");
    assert_eq!(ok_win_webp.body, webp_bytes);

    // Valid cached PNG icon
    let ok_png = resolve_icon_response(&icons_dir, &format_icon_url(png_name));
    assert_eq!(ok_png.status, 200);
    assert_eq!(ok_png.content_type, "image/png");
    assert_eq!(ok_png.body, png_bytes);
}

/// Runs `sync_steam_data` + `get_catalog_index` against local Steam install (when present),
/// verifying icon URLs resolve and zero Bonfires / disabled content exist in the serialized DTO.
#[test]
fn test_sync_and_catalog_command_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);

    // Always verify defensive Tier-1 stripping on synthetic catalog DTO first
    {
        let syn_catalog = make_synthetic_catalog(Some(&paths.icons_dir()));
        let syn_dto = build_catalog_index(&syn_catalog, None);
        let syn_json = serde_json::to_string(&syn_dto).unwrap();
        assert!(!syn_json.contains("FiremakingBonfire"));
        assert!(!syn_json.contains("NormalBonfire"));
        assert!(!syn_json.contains("Distillery"));
        assert!(!syn_json.contains("RingSlot2"));
        assert!(!syn_json.contains("UniqueCombatSlot"));
        assert!(!syn_json.contains("missing_artwork.png"));
    }

    // When local Melvor Idle 2 Steam install is present, run full real sync + catalog roundtrip
    if detect_melvor_install(None).is_err() {
        return;
    }

    let state = AppState::new(paths.clone());

    let detected = state
        .detect_steam_install_core(None)
        .expect("detect_steam_install should not fail");
    assert!(detected.is_some(), "Local Steam install should be detected");

    let first_sync = state
        .sync_steam_data_core(None)
        .expect("sync_steam_data should succeed against local Steam install");
    assert!(first_sync.synced);
    assert!(
        !first_sync.patch_updated,
        "First sync has no prior fingerprint"
    );
    assert!(first_sync.icons_cached > 100);
    assert!(first_sync.item_count > 500);
    assert!(first_sync.skill_count >= 15);
    assert!(first_sync.fingerprint.is_some());

    // Re-sync against identical binary should reuse cache and report patch_updated = false
    let second_sync = state
        .sync_steam_data_core(None)
        .expect("second sync_steam_data should succeed cleanly");
    assert!(second_sync.synced);
    assert!(!second_sync.patch_updated);
    assert_eq!(second_sync.fingerprint, first_sync.fingerprint);

    let dto = state
        .get_catalog_index_core()
        .expect("get_catalog_index should succeed after sync");
    assert!(!dto.items.is_empty());
    let names = dto
        .skills
        .iter()
        .map(|s| s.id.strip_prefix("MelvorBase:").unwrap_or(&s.id))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "Attack",
            "Strength",
            "Defence",
            "Hitpoints",
            "Ranged",
            "Magic",
            "Prayer",
            "Slayer",
            "Farming",
            "Ranching",
            "Woodcutting",
            "Firemaking",
            "Fishing",
            "Cooking",
            "Mining",
            "Smithing",
            "Fletching",
            "Crafting",
            "Runecrafting",
            "Hunting",
            "Beastcrafting",
            "Astrology",
            "Herblore",
            "Thieving",
            "Agility",
        ]
    );
    assert!(!dto.recipes.is_empty());
    assert!(!dto.enemies.is_empty());
    assert!(!dto.dungeons.is_empty());
    assert!(!dto.slayer_masters.is_empty());
    assert!(!dto.icon_urls.is_empty());

    // Verify serialized DTO contains zero Tier-1 stripped features or placeholder artwork.
    // Note: `MelvorBase:QuestBoarishBonfire` is a live quest combat area, NOT a FiremakingBonfire.
    let serialized = serde_json::to_string(&dto).expect("CatalogIndexDto must serialize cleanly");
    assert_eq!(
        dto.tier1_stats.live_bonfires, 0,
        "Tier-1 must strip all FiremakingBonfire entries"
    );
    assert!(
        !serialized.contains("FiremakingBonfire"),
        "CatalogIndexDto must never contain FiremakingBonfire"
    );
    assert!(
        !serialized.contains("MelvorBase:UnlockBonfire"),
        "CatalogIndexDto must never contain disabled ShopPurchase:UnlockBonfire"
    );
    assert!(
        dto.recipes
            .iter()
            .all(|r| !r.kind.contains("bonfire") && !r.id.contains("Bonfire")),
        "CatalogIndexDto.recipes must never contain any Bonfire entries"
    );
    assert!(
        dto.shop_purchases
            .iter()
            .any(|s| s.id == "MelvorBase:AutoEat2"),
        "Live Early Access shop purchases (e.g. AutoEat2) must be preserved even with placeholder art"
    );
    assert!(
        !serialized.contains("MelvorBase:Distillery"),
        "CatalogIndexDto must never contain Distillery"
    );
    assert!(
        !serialized.contains("MelvorBase:RingSlot2"),
        "CatalogIndexDto must never contain disabled RingSlot2"
    );
    assert!(
        !serialized.contains("MelvorBase:UniqueCombatSlot"),
        "CatalogIndexDto must never contain disabled UniqueCombatSlot"
    );
    assert!(
        !serialized.contains("missing_artwork.png"),
        "CatalogIndexDto must never contain missing_artwork.png"
    );

    // Verify resolved mi2icon:// URLs serve real WebP/PNG bytes from the extracted icon cache
    let sample_urls: Vec<&str> = dto
        .items
        .iter()
        .filter_map(|it| it.icon_url.as_deref())
        .take(10)
        .collect();
    assert!(
        !sample_urls.is_empty(),
        "Items must carry resolved mi2icon://localhost/... URLs"
    );
    for url in sample_urls {
        assert!(
            url.starts_with("mi2icon://localhost/"),
            "Expected mi2icon://localhost/ URL, got {url}"
        );
        let resp = resolve_icon_response(&paths.icons_dir(), url);
        assert_eq!(resp.status, 200, "Icon URL `{url}` must resolve cleanly");
        assert!(
            resp.content_type == "image/webp" || resp.content_type == "image/png",
            "Expected image/webp or image/png for `{url}`, got {}",
            resp.content_type
        );
        assert!(
            !resp.body.is_empty(),
            "Icon body for `{url}` must be non-empty"
        );
    }
}

/// Verifies profile CRUD, alternative previews, streaming skill rankings, Auto-Equip, Combat Lab,
/// AFK schedule optimization, and explicit `cancel_sim`.
#[test]
fn test_profiles_and_all_sim_commands_roundtrip() {
    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);
    let catalog = Arc::new(make_synthetic_catalog(Some(&paths.icons_dir())));
    let state = AppState::with_catalog(paths, catalog);

    // 1. Profile CRUD
    assert!(state.list_profiles_core().unwrap().is_empty());

    let profile = make_test_profile();
    let saved_summary = state.save_profile_core(profile.clone()).unwrap();
    assert_eq!(saved_summary.id, "hero_main");
    assert_eq!(state.list_profiles_core().unwrap().len(), 1);

    let loaded = state.load_profile_core("hero_main").unwrap();
    assert_eq!(loaded.name, "Hero Main");

    let cloned = state
        .clone_profile_core("hero_main", "hero_alt", "Hero Alt")
        .unwrap();
    assert_eq!(cloned.id, "hero_alt");
    assert_eq!(cloned.name, "Hero Alt");
    assert_eq!(state.list_profiles_core().unwrap().len(), 2);

    state.delete_profile_core("hero_alt").unwrap();
    assert_eq!(state.list_profiles_core().unwrap().len(), 1);

    // 2. Preview Alternatives
    let mut chain_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    chain_req.stage1_trials = 24;
    chain_req.stage2_trials = 48;

    let previews = state
        .preview_alternatives_core(
            chain_req.clone(),
            vec![
                "MelvorBase:CopperBar".to_string(),
                "MelvorBase:CopperOre".to_string(),
            ],
        )
        .expect("preview_alternatives should succeed");
    assert!(
        previews.len() >= 2,
        "CopperOre should have at least Mining and Goblin combat drop alternatives"
    );

    // 3. Streaming Skill Rankings
    let sink = Arc::new(RecordingSink::default());
    let rank_job = state
        .start_skill_rankings_core(
            RankingRequest {
                force_refresh: false,
                profile: profile.clone(),
                skill_id: None,
                objective: ObjectiveMetric::TrueNetGpPerHr,
                schedule_aware: false,
                preview_locked: false,
                use_bank_stock: false,
                optimize_owned_gear: true,
                include_craft_ups: true,
            },
            Arc::clone(&sink) as Arc<dyn SimEventSink>,
        )
        .expect("start_skill_rankings should start");
    let rank_outcome = rank_job.handle.join().unwrap();
    match rank_outcome {
        JobOutcome::Completed(rows) => {
            assert!(!rows.is_empty());
            assert!(
                rows.iter().all(
                    |r| !r.target_id.contains("Bonfire") && !r.target_id.contains("Distillery")
                ),
                "Rankings must never include Tier-1 stripped entries"
            );
            assert!(
                rows.iter().all(|r| !r.icon.starts_with("res://")),
                "Ranking rows must never leak unresolved res:// icon URIs"
            );
            assert!(
                rows.iter()
                    .all(|r| r.icon.is_empty() || r.icon.starts_with("mi2icon://localhost/")),
                "Ranking row icons must be either empty or resolved mi2icon://localhost/ URLs"
            );
            let smith_row = rows
                .iter()
                .find(|r| r.target_id == "MelvorBase:SmeltCopperBar")
                .expect("SmeltCopperBar must be present in rankings");
            assert_eq!(
                smith_row.icon, "mi2icon://localhost/11111111111111111111111111111111.webp",
                "Icon present in icon_manifest must resolve to mi2icon://localhost/ URL"
            );
            let wc_row = rows
                .iter()
                .find(|r| r.target_id == "MelvorBase:NormalTree")
                .expect("NormalTree must be present in rankings");
            assert!(
                wc_row.icon.is_empty(),
                "Icon absent from icon_manifest must be cleared instead of leaking `{}`",
                wc_row.icon
            );
        }
        other => panic!("Expected completed rankings, got {other:?}"),
    }
    let rank_events = sink.snapshot();
    assert!(
        rank_events
            .iter()
            .any(|e| matches!(e, SimIpcEvent::RankingsComplete(p) if p.job_id == rank_job.job_id))
    );
    for event in &rank_events {
        match event {
            SimIpcEvent::RankingsBatch(p) => {
                assert!(p.completed > 0 && p.completed <= p.total);
                assert!(
                    p.rows.iter().all(|r| !r.icon.starts_with("res://")),
                    "rankings:batch payload must never leak unresolved res:// icon URIs"
                );
            }
            SimIpcEvent::RankingsComplete(p) => {
                assert!(
                    p.rows.iter().all(|r| !r.icon.starts_with("res://")),
                    "rankings:complete payload must never leak unresolved res:// icon URIs"
                );
            }
            _ => {}
        }
    }

    // 4. Auto-Equip Best Owned
    let auto_eq = state
        .run_auto_equip_core(AutoEquipRequest {
            profile: profile.clone(),
            target: AutoEquipTarget::SkillAction(SkillActionTarget::Woodcutting {
                recipe_id: "MelvorBase:NormalTree".to_string(),
            }),
            goal: AutoEquipGoal::MaxXpPerHr,
            include_consumables: false,
        })
        .expect("run_auto_equip should succeed");
    assert_eq!(
        auto_eq
            .recommended_loadout
            .toolbelt
            .get("MelvorBase:AxeSlot")
            .map(String::as_str),
        Some("MelvorBase:IronAxe")
    );

    // 5. Combat Lab
    let combat_report = state
        .run_combat_lab_core(CombatLabRequest {
            profile: profile.clone(),
            target: CombatTarget::Enemy("MelvorBase:Goblin".to_string()),
            duration_hours: 0.25,
            trials: 16,
            ..CombatLabRequest::default()
        })
        .expect("run_combat_lab should succeed");
    assert_eq!(combat_report.trials_completed, 16);
    assert!(combat_report.kills_per_hr > 0.0);

    // 6. AFK Schedule Optimizer
    let afk_report = state
        .optimize_afk_schedule_core(AfkScheduleOptimizeRequest {
            chain_request: chain_req,
            schedule: Some(AfkSchedule::Repeating(vec![6.0, 6.0, 12.0])),
        })
        .expect("optimize_afk_schedule should succeed");
    assert_eq!(afk_report.blocks.len(), 3);
    assert!((afk_report.cycle_hours - 24.0).abs() < 1e-6);

    // 7. Explicit cancel_sim generation bump
    let gen_before = state.jobs().current_generation(SimChannel::Chain);
    let cancel_dto = state.cancel_sim_core(SimChannel::Chain);
    assert_eq!(cancel_dto.channel, SimChannel::Chain);
    assert!(cancel_dto.new_generation > gen_before);
    let _unused: PathBuf = tmp.path().to_path_buf();
}

#[test]
fn test_tauri_icon_http_handler_methods_and_headers() {
    let tmp = TempDir::new().unwrap();
    let icons_dir = tmp.path().join("icons");
    fs::create_dir_all(&icons_dir).unwrap();

    let webp_name = "0123456789abcdef0123456789abcdef.webp";
    let webp_bytes = b"RIFF\x10\x00\x00\x00WEBPVP8 ".to_vec();
    fs::write(icons_dir.join(webp_name), &webp_bytes).unwrap();

    // GET valid icon -> 200 + image/webp + Cache-Control + nosniff + scoped CORS (no wildcard)
    let req_get = tauri::http::Request::builder()
        .method("GET")
        .uri(format_icon_url(webp_name))
        .body(Vec::new())
        .unwrap();
    let resp_get = handle_tauri_icon_request(&icons_dir, req_get);
    assert_eq!(resp_get.status(), 200);
    assert_eq!(
        resp_get.headers().get("content-type").unwrap(),
        "image/webp"
    );
    assert!(resp_get.headers().get("cache-control").is_some());
    assert_eq!(
        resp_get.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert_eq!(resp_get.headers().get("vary").unwrap(), "Origin");
    assert!(
        resp_get
            .headers()
            .get("access-control-allow-origin")
            .is_none(),
        "Requests without Origin must not emit wildcard Access-Control-Allow-Origin"
    );
    assert_eq!(resp_get.body(), &webp_bytes);

    // Allowed Tauri origins are reflected; untrusted origins are not granted CORS.
    for allowed in [
        "tauri://localhost",
        "http://tauri.localhost",
        "https://tauri.localhost",
    ] {
        let req_origin = tauri::http::Request::builder()
            .method("GET")
            .uri(format_icon_url(webp_name))
            .header("origin", allowed)
            .body(Vec::new())
            .unwrap();
        let resp_origin = handle_tauri_icon_request(&icons_dir, req_origin);
        assert_eq!(resp_origin.status(), 200);
        assert_eq!(
            resp_origin
                .headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some(allowed)
        );
    }

    let req_dev = tauri::http::Request::builder()
        .method("GET")
        .uri(format_icon_url(webp_name))
        .header("origin", "http://localhost:5173")
        .body(Vec::new())
        .unwrap();
    let resp_dev = handle_tauri_icon_request(&icons_dir, req_dev);
    assert_eq!(
        resp_dev
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        if cfg!(debug_assertions) {
            Some("http://localhost:5173")
        } else {
            None
        }
    );

    let req_untrusted = tauri::http::Request::builder()
        .method("GET")
        .uri(format_icon_url(webp_name))
        .header("origin", "https://evil.example")
        .body(Vec::new())
        .unwrap();
    let resp_untrusted = handle_tauri_icon_request(&icons_dir, req_untrusted);
    assert_eq!(resp_untrusted.status(), 200);
    assert!(
        resp_untrusted
            .headers()
            .get("access-control-allow-origin")
            .is_none()
    );

    // HEAD valid icon -> 200 + empty body + Content-Length preserved
    let req_head = tauri::http::Request::builder()
        .method("HEAD")
        .uri(format_icon_url(webp_name))
        .body(Vec::new())
        .unwrap();
    let resp_head = handle_tauri_icon_request(&icons_dir, req_head);
    assert_eq!(resp_head.status(), 200);
    assert!(resp_head.body().is_empty());
    assert_eq!(
        resp_head.headers().get("content-length").unwrap(),
        &webp_bytes.len().to_string()
    );

    // POST -> 405 Method Not Allowed
    let req_post = tauri::http::Request::builder()
        .method("POST")
        .uri(format_icon_url(webp_name))
        .body(Vec::new())
        .unwrap();
    let resp_post = handle_tauri_icon_request(&icons_dir, req_post);
    assert_eq!(resp_post.status(), 405);

    // Traversal -> 403 Forbidden
    let req_bad = tauri::http::Request::builder()
        .method("GET")
        .uri("mi2icon://localhost/../etc/passwd")
        .body(Vec::new())
        .unwrap();
    let resp_bad = handle_tauri_icon_request(&icons_dir, req_bad);
    assert_eq!(resp_bad.status(), 403);
}

#[test]
fn test_startup_patch_update_detection_and_cancel_all() {
    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);

    // Seed an outdated fingerprint in settings.json to verify startup patch-update detection.
    fs::create_dir_all(paths.settings_path.parent().unwrap()).unwrap();
    fs::write(
        &paths.settings_path,
        serde_json::to_vec_pretty(&json!({
            "last_fingerprint": {
                "binary_size": 1,
                "binary_mtime_secs": 1,
                "melvor_base_md5": "00000000000000000000000000000000",
                "pck_entry_count": 1
            }
        }))
        .unwrap(),
    )
    .unwrap();

    let state = AppState::new(paths);

    // Verify CancelAll bumps both Chain & Rankings generations atomically.
    let c_before = state.jobs().current_generation(SimChannel::Chain);
    let r_before = state.jobs().current_generation(SimChannel::Rankings);
    let _ = state.cancel_sim_core(SimChannel::All);
    assert!(state.jobs().current_generation(SimChannel::Chain) > c_before);
    assert!(state.jobs().current_generation(SimChannel::Rankings) > r_before);

    if detect_melvor_install(None).is_ok() {
        let status = state.initialize_on_startup();
        assert!(
            status.synced,
            "Startup sync should succeed with local Steam install"
        );
        assert!(
            status.patch_updated,
            "Changed fingerprint on startup must flag patch_updated = true"
        );
    }
}

#[test]
fn test_startup_sync_failure_does_not_clobber_synced_catalog() {
    let tmp = TempDir::new().unwrap();
    let missing_path = tmp.path().join("does_not_exist_melvor");
    let missing_str = missing_path.to_string_lossy().into_owned();

    // 1. Before any catalog is synced, a failed startup sync properly reports synced = false.
    let unsynced_state = AppState::new(temp_app_paths(&tmp));
    let failed = unsynced_state.initialize_on_startup_with_path(Some(&missing_str));
    assert!(!failed.synced);
    assert!(!unsynced_state.get_sync_status_core().synced);
    assert!(!failed.message.is_empty());

    // 2. Once a catalog has been loaded (e.g. concurrent manual sync succeeded), a failing
    //    startup sync must NOT overwrite sync_status with synced = false.
    let synced_tmp = TempDir::new().unwrap();
    let synced_paths = temp_app_paths(&synced_tmp);
    let catalog = Arc::new(make_synthetic_catalog(Some(&synced_paths.icons_dir())));
    let synced_state = AppState::with_catalog(synced_paths, catalog);
    let expected_items = synced_state.get_sync_status_core().item_count;
    assert!(synced_state.get_sync_status_core().synced);

    let after_failed_startup = synced_state.initialize_on_startup_with_path(Some(&missing_str));
    assert!(
        after_failed_startup.synced,
        "Failed startup sync must return existing synced status when catalog is already loaded"
    );
    assert_eq!(after_failed_startup.item_count, expected_items);
    assert!(
        synced_state.get_sync_status_core().synced,
        "sync_status must remain synced = true when catalog is already loaded"
    );
    assert!(synced_state.get_catalog_index_core().is_ok());

    // 3. Concurrent manual sync vs failing startup sync against local Steam install (when present).
    if detect_melvor_install(None).is_ok() {
        let race_tmp = TempDir::new().unwrap();
        let race_state = Arc::new(AppState::new(temp_app_paths(&race_tmp)));
        let st_manual = Arc::clone(&race_state);
        let st_startup = Arc::clone(&race_state);
        let missing_for_thread = missing_str.clone();

        let t_manual = thread::spawn(move || st_manual.sync_steam_data_core(None));
        let t_startup = thread::spawn(move || {
            st_startup.initialize_on_startup_with_path(Some(&missing_for_thread))
        });

        let manual_res = t_manual
            .join()
            .expect("manual sync thread must not panic")
            .expect("manual sync against local Steam install must succeed");
        assert!(manual_res.synced);
        let _ = t_startup
            .join()
            .expect("startup sync thread must not panic");

        assert!(race_state.catalog_snapshot().is_some());
        assert!(
            race_state.get_sync_status_core().synced,
            "Concurrent failing startup sync must never leave sync_status.synced = false after manual sync succeeded"
        );
    }
}

#[test]
fn test_live_steam_end_to_end_ipc_and_dto_export() {
    if detect_melvor_install(None).is_err() {
        return;
    }

    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);
    let icons_dir = paths.icons_dir();
    let state = AppState::new(paths);

    // 1. Live Steam sync (strictly read-only against Steam install)
    let sync_status = state
        .sync_steam_data_core(None)
        .expect("live Steam sync must succeed");
    assert!(sync_status.synced);
    assert!(sync_status.icons_cached > 100);

    let catalog_dto = state
        .get_catalog_index_core()
        .expect("live catalog index must build");

    // 2. Verify real decoded WebP/PNG icon files on disk & zero missing_artwork / Tier-1 stripped entries
    let mut valid_webp = 0usize;
    let mut valid_png = 0usize;
    for entry in fs::read_dir(&icons_dir).unwrap().flatten().take(40) {
        if let Ok(bytes) = fs::read(entry.path()) {
            if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
                valid_webp += 1;
            } else if bytes.len() >= 8 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" {
                valid_png += 1;
            }
        }
    }
    assert!(
        valid_webp + valid_png >= 20,
        "Expected decoded WebP/PNG icons on disk, got webp={valid_webp} png={valid_png}"
    );
    for url in catalog_dto.icon_urls.values() {
        assert!(
            !url.to_lowercase().contains("missing_artwork") && !url.starts_with("res://"),
            "Catalog icon_urls must never leak missing_artwork or res:// ({url})"
        );
    }
    assert!(
        catalog_dto.recipes.iter().all(|r| {
            let s = format!("{} {}", r.id, r.display_name).to_lowercase();
            !s.contains("bonfire") && !s.contains("distillery")
        }),
        "Live catalog recipes must never include FiremakingBonfire or Distillery"
    );
    assert!(
        catalog_dto.equipment_slots.iter().all(|s| {
            let l = s.id.to_lowercase();
            !l.contains("ringslot2") && !l.contains("uniquecombatslot")
        }),
        "Live catalog equipment slots must never include RingSlot2 or UniqueCombatSlot"
    );

    // Check the actual DTO crossing the IPC boundary, including conditional
    // bonuses. Catalog sync should preserve scope, stat and unit information.
    let item = |id: &str| catalog_dto.items.iter().find(|i| i.id == id).unwrap();
    let cake = item("MelvorBase:StrawberryCake");
    assert_eq!(cake.food_scope.as_deref(), Some("MelvorBase:Combat"));
    assert!(cake.base_healing.is_some_and(|hp| hp > 0));
    assert!(
        cake.food_modifiers
            .iter()
            .any(|m| { m.stat.name == "FlatProtectionRating" && m.value > 0.0 })
    );
    let pie = item("MelvorBase:MinnowPie");
    assert!(pie.food_modifiers.iter().any(|m| {
        m.stat.name == "PercentEvasionRating"
            && m.condition
                .as_ref()
                .is_some_and(|c| c.data["Category"] == "MelvorBase:StandardDungeons")
    }));
    let sword = item("MelvorBase:StoneSword");
    assert!(
        sword
            .equipment_ratings
            .iter()
            .any(|r| { r.unit == "s" && r.value > 0.0 && r.value < 60.0 })
    );

    // 3. Build live profile (prefer importing local .sav read-only; fallback to level-60 live profile)
    let mut profile = state
        .discover_local_saves_core()
        .into_iter()
        .find(|s| !s.is_backup)
        .and_then(|save| {
            state
                .import_local_save_core(&save.path.to_string_lossy(), false)
                .ok()
        })
        .map(|imp| imp.profile)
        .unwrap_or_else(|| {
            let mut p = PlayerProfile {
                id: "live_smoke".to_string(),
                name: "Live Smoke Hero".to_string(),
                ..PlayerProfile::default()
            };
            for skill in &catalog_dto.skills {
                p.set_skill_level(&skill.id, 60);
            }
            p
        });

    // Ensure Auto-Eat shop purchase & cooked food exist in combat loadout for deterministic verification
    if let Some(ae_purchase) = catalog_dto.shop_purchases.iter().find(|p| {
        p.id.to_lowercase().contains("autoeat")
            || p.display_name.to_lowercase().contains("auto eat")
    }) {
        profile
            .shop_purchases
            .entry(ae_purchase.id.clone())
            .or_insert(1);
    }
    let live_food = catalog_dto
        .items
        .iter()
        .find(|i| i.is_food && i.base_healing.unwrap_or(0) > 0)
        .expect("live catalog must contain at least one healing food item");
    let combat_loadout = profile
        .skill_loadouts
        .entry("MelvorBase:Combat".to_string())
        .or_default();
    if combat_loadout.food.is_none() {
        combat_loadout.food = Some(ConsumableSlotConfig {
            item_id: live_food.id.clone(),
            depletion_mode: DepletionMode::Infinite,
            quantity_override: None,
            enabled: true,
        });
    }
    profile
        .owned_pool
        .bank_quantities
        .entry(live_food.id.clone())
        .or_insert(5_000);
    profile.afk_schedule = AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]);

    // 4. Live recursive craft chain + inline alternative-farming dropdown deltas + [6h, 6h, 12h] AFK schedule
    let (raw_catalog, _) = state.catalog_snapshot().unwrap();
    let craft_recipe = catalog_dto
        .recipes
        .iter()
        .find(|r| {
            r.skill_id == "MelvorBase:Smithing"
                && !r.ingredient_item_ids.is_empty()
                && r.ingredient_item_ids.iter().any(|ing| {
                    raw_catalog
                        .acquisition_index
                        .sources_for_item(ing, &profile, true)
                        .len()
                        >= 2
                })
        })
        .or_else(|| {
            catalog_dto.recipes.iter().find(|r| {
                !r.ingredient_item_ids.is_empty()
                    && r.ingredient_item_ids.iter().any(|ing| {
                        raw_catalog
                            .acquisition_index
                            .sources_for_item(ing, &profile, true)
                            .len()
                            >= 2
                    })
            })
        })
        .expect("live catalog must have a recursive craft recipe with multi-source ingredient");

    let mut chain_req = ChainRequest::new(profile.clone(), craft_recipe.target.clone());
    chain_req.mode = CalcMode::SteadyState;
    chain_req.objective = ObjectiveMetric::TrueNetGpPerHr;
    chain_req.preview_locked = true;
    chain_req.stage1_trials = 32;
    chain_req.stage2_trials = 64;
    chain_req.afk_schedule = Some(AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]));

    let chain_sink = Arc::new(RecordingSink::default());
    let chain_job = state
        .start_chain_sim_core(
            chain_req.clone(),
            Arc::clone(&chain_sink) as Arc<dyn SimEventSink>,
        )
        .expect("live chain sim must start");
    let chain_report = match chain_job.handle.join().unwrap() {
        JobOutcome::Completed(rep) => rep,
        other => panic!("Expected completed live chain sim, got {other:?}"),
    };
    assert!(
        !chain_report.root.children.is_empty(),
        "Live craft chain for {} must have recursive children",
        craft_recipe.display_name
    );

    // Find a child node with >= 2 acquisition alternatives and compute live inline deltas
    let alt_child = chain_report
        .root
        .children
        .iter()
        .find(|c| {
            raw_catalog
                .acquisition_index
                .sources_for_item(&c.item_id, &profile, true)
                .len()
                >= 2
        })
        .unwrap_or(&chain_report.root.children[0]);
    let alternatives = state
        .preview_alternatives_core(chain_req.clone(), alt_child.node_path.clone())
        .expect("live preview_alternatives must succeed");
    assert!(
        alternatives.len() >= 2,
        "Expected >= 2 live alternatives for {}, got {}",
        alt_child.display_name,
        alternatives.len()
    );

    // Optimize [6h, 6h, 12h] AFK schedule
    let afk_report = state
        .optimize_afk_schedule_core(AfkScheduleOptimizeRequest {
            chain_request: chain_req.clone(),
            schedule: Some(AfkSchedule::Repeating(vec![6.0, 6.0, 12.0])),
        })
        .expect("live [6h, 6h, 12h] AFK schedule optimization must succeed");
    assert_eq!(afk_report.blocks.len(), 3);
    assert!((afk_report.cycle_hours - 24.0).abs() < 1e-6);

    // 5. Live Combat Lab (with food AND without food) verifying Auto-Eat fractions & safe_max_hit
    let live_enemy = catalog_dto
        .enemies
        .iter()
        .find(|e| !e.area_ids.is_empty())
        .expect("live catalog must have an enemy in an area");
    let combat_target = CombatTarget::EnemyInArea {
        enemy_id: live_enemy.id.clone(),
        area_id: live_enemy.area_ids[0].clone(),
    };
    let combat_report = state
        .run_combat_lab_core(CombatLabRequest {
            profile: profile.clone(),
            target: combat_target.clone(),
            duration_hours: 0.5,
            trials: 32,
            ..CombatLabRequest::default()
        })
        .expect("live combat lab with food must succeed");
    let ae_thresh_frac = combat_report.final_stats.auto_eat_threshold.final_value;
    assert!(
        ae_thresh_frac > 0.0 && ae_thresh_frac <= 1.0,
        "Live Auto-Eat threshold must be a (0, 1] fraction, got {ae_thresh_frac}"
    );
    let enc_with_food = combat_report
        .encounter_summary
        .as_ref()
        .expect("enemy combat lab must include encounter_summary");
    assert!(
        enc_with_food.auto_eat_safe_max_hit > 0.0,
        "With food + Auto-Eat unlocked, auto_eat_safe_max_hit must be > 0"
    );

    let mut no_food_loadout = combat_report.loadout_used.clone();
    no_food_loadout.food = None;
    let combat_no_food_report = state
        .run_combat_lab_core(CombatLabRequest {
            profile: profile.clone(),
            target: combat_target.clone(),
            loadout_override: Some(no_food_loadout),
            duration_hours: 0.5,
            trials: 16,
            ..CombatLabRequest::default()
        })
        .expect("live combat lab without food must succeed");
    let enc_no_food = combat_no_food_report
        .encounter_summary
        .as_ref()
        .expect("no-food combat lab must include encounter_summary");
    assert_eq!(
        enc_no_food.auto_eat_safe_max_hit, 0.0,
        "Without food equipped, auto_eat_safe_max_hit must be 0.0"
    );
    assert!(
        enc_no_food.auto_eat_threshold_hp > 0.0,
        "Even without food, auto_eat_threshold_hp remains > 0 when Auto-Eat is unlocked"
    );

    // 6. Live Skill Rankings (Firemaking -> verify zero FiremakingBonfire + real mi2icon:// URLs)
    let rank_sink = Arc::new(RecordingSink::default());
    let rank_job = state
        .start_skill_rankings_core(
            RankingRequest {
                force_refresh: false,
                profile: profile.clone(),
                skill_id: Some("MelvorBase:Firemaking".to_string()),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                schedule_aware: true,
                preview_locked: true,
                use_bank_stock: false,
                optimize_owned_gear: true,
                include_craft_ups: true,
            },
            Arc::clone(&rank_sink) as Arc<dyn SimEventSink>,
        )
        .expect("live Firemaking rankings must start");
    let ranking_rows = match rank_job.handle.join().unwrap() {
        JobOutcome::Completed(rows) => rows,
        other => panic!("Expected completed live rankings, got {other:?}"),
    };
    assert!(!ranking_rows.is_empty());
    assert!(ranking_rows.iter().all(|r| {
        let lower = format!("{} {}", r.target_id, r.display_name).to_lowercase();
        !lower.contains("bonfire")
            && !lower.contains("distillery")
            && !r.icon.to_lowercase().contains("missing_artwork")
            && !r.icon.starts_with("res://")
    }));

    // Optional JSON export for live Rust->React UI verification when MI2_EXPORT_LIVE_DTOS_PATH is set
    if let Ok(export_path) = std::env::var("MI2_EXPORT_LIVE_DTOS_PATH") {
        let payload = json!({
            "sync_status": sync_status,
            "catalog": catalog_dto,
            "profile": profile,
            "craft_recipe_name": craft_recipe.display_name,
            "alt_node_path": alt_child.node_path,
            "alt_node_path_key": alt_child.node_path_key,
            "alt_node_display_name": alt_child.display_name,
            "chain_report": chain_report,
            "alternatives": alternatives,
            "afk_report": afk_report,
            "combat_target": combat_target,
            "combat_report": combat_report,
            "combat_no_food_report": combat_no_food_report,
            "ranking_rows": ranking_rows,
            "icon_checks": {
                "valid_webp_sampled": valid_webp,
                "valid_png_sampled": valid_png,
                "icons_cached": sync_status.icons_cached
            }
        });
        if let Some(parent) = PathBuf::from(&export_path).parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(&export_path, serde_json::to_vec_pretty(&payload).unwrap())
            .expect("must write live DTO export JSON");
    }
}

#[test]
fn catalog_index_omits_zero_chance_artisan_products() {
    let mut catalog = make_synthetic_catalog(None);
    let smelt_id = "MelvorBase:SmeltCopperBar";
    let placeholder = ChanceItemQty {
        item_id: "MelvorBase:NormalLog".to_string(),
        quantity: 1,
        chance: 0.0,
        is_collectable: false,
    };
    let smelt = catalog.artisan_recipes.get_mut(smelt_id).unwrap();
    smelt.products.insert(0, placeholder.clone());
    let mut repair = smelt.clone();
    repair.id = "MelvorBase:ShipKeelRepair".to_string();
    repair.products = vec![placeholder];
    let repair_id = repair.id.clone();
    catalog.artisan_recipes.insert(repair_id.clone(), repair);

    let index = build_catalog_index(&catalog, None);
    let smelt = index.recipes.iter().find(|r| r.id == smelt_id).unwrap();
    assert_eq!(smelt.product_item_ids, ["MelvorBase:CopperBar"]);
    let repair = index.recipes.iter().find(|r| r.id == repair_id).unwrap();
    assert!(repair.product_item_ids.is_empty());
    assert!(matches!(
        &repair.target,
        ChainTarget::SkillAction(SkillActionTarget::Artisan { recipe_id, .. })
            if recipe_id == &repair_id
    ));
}

#[test]
fn test_wave_d_atomic_catalog_channels_dto_requirements_multipath_and_items() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{
        AgilityCourse, AgilityCoursePath, AgilityObstacle, FishingBaitCapability, GrainMillRecipe,
        HuntingTrapCapability, RecipeCategory, SlayerBlockSlot, SlayerMaster,
    };

    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);
    let mut catalog = make_synthetic_catalog(Some(&paths.icons_dir()));

    // 1. M7 & Shard 8 C3: Distinct `ammo_type` vs `required_ammo_type`, `is_hunting_trap`, `is_fishing_bait`
    let mut bow = make_item("MelvorBase:TestBow", "Test Bow", "", 100);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: vec!["MelvorBase:Weapon".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".to_string(),
        damage_type: "MelvorBase:Physical".to_string(),
        elements: Vec::new(),
        required_ammo_type: Some("MelvorBase:Arrows".to_string()),
    });
    catalog.items.insert(bow.id.clone(), bow);

    let mut arrow = make_item("MelvorBase:TestArrow", "Test Arrow", "", 5);
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".to_string(),
        occupies_slots: vec!["MelvorBase:Ammo".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: None,
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: Some("MelvorBase:Arrows".to_string()),
        consumes_on: Vec::new(),
    });
    catalog.items.insert(arrow.id.clone(), arrow);

    let mut trap = make_item("MelvorBase:SnareTrap", "Snare Trap", "", 15);
    trap.capabilities.hunting_trap = Some(HuntingTrapCapability {
        trap_type: "MelvorBase:Snare".to_string(),
        trap_bonuses: Vec::new(),
        fail_bonuses: Vec::new(),
    });
    catalog.items.insert(trap.id.clone(), trap);

    let mut bait = make_item("MelvorBase:WormBait", "Worm Bait", "", 2);
    bait.capabilities.fishing_bait = Some(FishingBaitCapability { bonuses: None });
    catalog.items.insert(bait.id.clone(), bait);

    // 2. L3: Mining bar_item included in product_item_ids; L2: Grain Mill base_interval = 300_000.0
    catalog
        .mining_recipes
        .get_mut("MelvorBase:CopperVein")
        .unwrap()
        .bar_item = Some("MelvorBase:CopperBar".to_string());
    catalog.grain_mill_recipes.insert(
        "MelvorBase:TestFlour".to_string(),
        GrainMillRecipe {
            id: "MelvorBase:TestFlour".to_string(),
            display_name: "Test Flour".to_string(),
            icon: String::new(),
            category: None,
            base_experience: 12.0,
            product: ItemQty {
                item_id: "MelvorBase:CopperOre".to_string(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // 3. H8: Parent category & display_requirements merged into RecipeSummaryDto.requirements
    let cat_req = Requirement {
        kind: RequirementKind::Level {
            skill_id: "MelvorBase:Smithing".to_string(),
            level: 75,
        },
        is_or: false,
    };
    catalog.recipe_categories.insert(
        "MelvorBase:EliteBars".to_string(),
        RecipeCategory {
            id: "MelvorBase:EliteBars".to_string(),
            display_name: "Elite Bars".to_string(),
            icon: String::new(),
            requirements: vec![cat_req.clone()],
            display_requirements: Vec::new(),
        },
    );
    let copper_bar_rec = catalog
        .artisan_recipes
        .get_mut("MelvorBase:SmeltCopperBar")
        .unwrap();
    copper_bar_rec.category = Some("MelvorBase:EliteBars".to_string());

    // 4. H9: Multi-path Agility course enumerates all paths in RecipeSummaryDto
    catalog.agility_obstacles.insert(
        "MelvorBase:Obs1".to_string(),
        AgilityObstacle {
            id: "MelvorBase:Obs1".to_string(),
            display_name: "Obs 1".to_string(),
            icon: String::new(),
            base_interval: 2_500.0,
            technique: None,
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    catalog.agility_course_paths.insert(
        "MelvorBase:NorthPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:NorthPath".to_string(),
            display_name: "North".to_string(),
            obstacles: vec!["MelvorBase:Obs1".to_string()],
            base_experience: 20.0,
            base_technique_experience: 5.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_course_paths.insert(
        "MelvorBase:SouthPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:SouthPath".to_string(),
            display_name: "South".to_string(),
            obstacles: vec!["MelvorBase:Obs1".to_string()],
            base_experience: 30.0,
            base_technique_experience: 5.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_courses.insert(
        "MelvorBase:SplitCourse".to_string(),
        AgilityCourse {
            id: "MelvorBase:SplitCourse".to_string(),
            display_name: "Split Course".to_string(),
            icon: String::new(),
            location: "MelvorBase:SplitLoc".to_string(),
            paths: vec![
                "MelvorBase:NorthPath".to_string(),
                "MelvorBase:SouthPath".to_string(),
            ],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // 5. M7: SlayerMasterSummaryDto.block_slot_requirements
    let slot_req = Requirement {
        kind: RequirementKind::Level {
            skill_id: "MelvorBase:Combat".to_string(),
            level: 40,
        },
        is_or: false,
    };
    catalog.slayer_masters.insert(
        "MelvorBase:MasterOne".to_string(),
        SlayerMaster {
            id: "MelvorBase:MasterOne".to_string(),
            display_name: "Master One".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:GoblinCamp".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 10,
            reroll_cost: gp(50),
            block_slots: vec![
                SlayerBlockSlot {
                    id: "MelvorBase:Slot1".to_string(),
                    unlock_requirements: Vec::new(),
                },
                SlayerBlockSlot {
                    id: "MelvorBase:Slot2".to_string(),
                    unlock_requirements: vec![slot_req.clone()],
                },
            ],
            block_cost: gp(100),
            reward_currency: "MelvorBase:GP".to_string(),
        },
    );

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let dto = build_catalog_index(&catalog, None);

    // Verify ItemSummaryDto fields
    let bow_dto = dto
        .items
        .iter()
        .find(|i| i.id == "MelvorBase:TestBow")
        .expect("TestBow in DTO");
    assert_eq!(bow_dto.ammo_type, None, "bow must NOT populate ammo_type");
    assert_eq!(
        bow_dto.required_ammo_type.as_deref(),
        Some("MelvorBase:Arrows"),
        "bow must populate required_ammo_type"
    );
    let arrow_dto = dto
        .items
        .iter()
        .find(|i| i.id == "MelvorBase:TestArrow")
        .expect("TestArrow in DTO");
    assert_eq!(
        arrow_dto.ammo_type.as_deref(),
        Some("MelvorBase:Arrows"),
        "arrow must populate ammo_type"
    );
    assert_eq!(arrow_dto.required_ammo_type, None);

    let trap_dto = dto
        .items
        .iter()
        .find(|i| i.id == "MelvorBase:SnareTrap")
        .expect("SnareTrap in DTO");
    assert!(trap_dto.is_hunting_trap && !trap_dto.is_fishing_bait);
    let bait_dto = dto
        .items
        .iter()
        .find(|i| i.id == "MelvorBase:WormBait")
        .expect("WormBait in DTO");
    assert!(bait_dto.is_fishing_bait && !bait_dto.is_hunting_trap);

    // Verify Mining bar_item, Grain Mill interval, merged category requirements, multi-path Agility
    let mining_dto = dto
        .recipes
        .iter()
        .find(|r| r.id == "MelvorBase:CopperVein")
        .expect("CopperVein recipe in DTO");
    assert!(
        mining_dto
            .product_item_ids
            .contains(&"MelvorBase:CopperBar".to_string()),
        "L3: Mining product_item_ids must include bar_item"
    );
    let mill_dto = dto
        .recipes
        .iter()
        .find(|r| r.id == "MelvorBase:TestFlour")
        .expect("GrainMill recipe in DTO");
    assert!(
        (mill_dto.base_interval - mi2_sim::passive::BASE_GRAIN_MILL_INTERVAL_MS).abs() < 1e-6,
        "L2: GrainMill base_interval must equal BASE_GRAIN_MILL_INTERVAL_MS (300_000.0)"
    );
    let smelt_dto = dto
        .recipes
        .iter()
        .find(|r| r.id == "MelvorBase:SmeltCopperBar")
        .expect("SmeltCopperBar recipe in DTO");
    assert!(
        smelt_dto.requirements.contains(&cat_req),
        "H8: RecipeSummaryDto.requirements must include merged parent category requirements"
    );
    assert!(dto.recipes.iter().any(|r| {
        r.id == "MelvorBase:SplitCourse::MelvorBase:NorthPath"
            && r.display_name == "Split Course (North)"
    }));
    assert!(dto.recipes.iter().any(|r| {
        r.id == "MelvorBase:SplitCourse::MelvorBase:SouthPath"
            && r.display_name == "Split Course (South)"
    }));

    // Verify SlayerMasterSummaryDto.block_slot_requirements
    let sm_dto = dto
        .slayer_masters
        .iter()
        .find(|m| m.id == "MelvorBase:MasterOne")
        .expect("MasterOne in DTO");
    assert_eq!(sm_dto.block_slot_count, 2);
    assert_eq!(sm_dto.block_slot_requirements.len(), 2);
    assert!(sm_dto.block_slot_requirements[0].is_empty());
    assert_eq!(sm_dto.block_slot_requirements[1], vec![slot_req]);

    // 6. H11, H12 & M6: Atomic (catalog, cache) snapshot, SimChannel::All covers every channel,
    //    and pre-linearized cancelled tokens cancel AutoEquip & CombatLab immediately!
    let state = AppState::with_catalog(paths, Arc::new(catalog));
    let snap1 = state.catalog_snapshot().expect("snapshot present");
    let snap2 = state.catalog_snapshot().expect("snapshot present");
    assert!(Arc::ptr_eq(&snap1.0, &snap2.0));
    assert!(Arc::ptr_eq(&snap1.1, &snap2.1));

    let channels = [
        SimChannel::Chain,
        SimChannel::Rankings,
        SimChannel::Alternatives,
        SimChannel::UpgradeRoi,
        SimChannel::MasteryRush,
        SimChannel::QuestProgression,
        SimChannel::SeedFinder,
        SimChannel::CombatLab,
        SimChannel::AfkSchedule,
        SimChannel::AutoEquip,
        SimChannel::Planner,
        SimChannel::Prewarm,
    ];
    let gens_before: Vec<u64> = channels
        .iter()
        .map(|&ch| state.jobs().current_generation(ch))
        .collect();
    let cancel_all = state.cancel_sim_core(SimChannel::All);
    for (ch, before) in channels.iter().zip(gens_before.iter()) {
        let after = state.jobs().current_generation(*ch);
        assert!(
            after > *before,
            "SimChannel::All must bump channel {ch:?} (before={before}, after={after})"
        );
        assert!(cancel_all.new_generation >= after);
    }

    // Pre-cancelled AutoEquip & CombatLab tokens fail immediately with cancellation error
    let profile = make_test_profile();
    let stale_ae_token = state.jobs().bump_next_token(SimChannel::AutoEquip);
    let _newer_ae_token = state.jobs().bump_next_token(SimChannel::AutoEquip);
    let ae_err = state.run_auto_equip_with_token(
        AutoEquipRequest {
            profile: profile.clone(),
            target: AutoEquipTarget::SkillAction(SkillActionTarget::Woodcutting {
                recipe_id: "MelvorBase:NormalTree".to_string(),
            }),
            goal: AutoEquipGoal::MaxXpPerHr,
            include_consumables: false,
        },
        stale_ae_token,
    );
    assert!(
        ae_err.is_err() && ae_err.unwrap_err().contains("cancelled"),
        "Superseded AutoEquip token must fail immediately with cancellation"
    );

    let stale_cl_token = state.jobs().bump_next_token(SimChannel::CombatLab);
    let _newer_cl_token = state.jobs().bump_next_token(SimChannel::CombatLab);
    let cl_err = state.run_combat_lab_with_token(
        CombatLabRequest {
            profile,
            target: CombatTarget::Enemy("MelvorBase:Goblin".to_string()),
            duration_hours: 0.25,
            trials: 8,
            ..CombatLabRequest::default()
        },
        stale_cl_token,
    );
    assert!(
        cl_err.is_err() && cl_err.unwrap_err().contains("cancelled"),
        "Superseded CombatLab token must fail immediately with cancellation"
    );
}

#[test]
fn sim_cache_disk_bucket_persistence_roundtrips_and_rejects_invalid_names() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::new(temp_app_paths(&tmp));

    assert_eq!(
        state.load_sim_cache_bucket_core("v10_rankings").unwrap(),
        None
    );

    let payload = r#"[{"key":"rk:fp1:sig1","slotKey":"rk:hero:sig1","value":[1,2,3]}]"#;
    state
        .save_sim_cache_bucket_core("v10_rankings", payload)
        .unwrap();
    assert_eq!(
        state
            .load_sim_cache_bucket_core("v10_rankings")
            .unwrap()
            .as_deref(),
        Some(payload)
    );

    // Overwrite atomically with replaced info
    let payload2 = r#"[{"key":"rk:fp2:sig1","slotKey":"rk:hero:sig1","value":[4,5]}]"#;
    state
        .save_sim_cache_bucket_core("v10_rankings", payload2)
        .unwrap();
    assert_eq!(
        state
            .load_sim_cache_bucket_core("v10_rankings")
            .unwrap()
            .as_deref(),
        Some(payload2)
    );

    // Delete cleanly (and deleting missing bucket is a no-op)
    state.delete_sim_cache_bucket_core("v10_rankings").unwrap();
    assert_eq!(
        state.load_sim_cache_bucket_core("v10_rankings").unwrap(),
        None
    );
    state.delete_sim_cache_bucket_core("v10_rankings").unwrap();

    // Reject path traversal / uppercase / empty names
    assert!(state.save_sim_cache_bucket_core("../escape", "{}").is_err());
    assert!(state.load_sim_cache_bucket_core("bad/name").is_err());
    assert!(state.delete_sim_cache_bucket_core("").is_err());
}

#[test]
fn route_planner_deserializes_frontend_request_and_honors_cancellation() {
    let temp = tempfile::tempdir().unwrap();
    let state = AppState::with_catalog(
        temp_app_paths(&temp),
        Arc::new(make_synthetic_catalog(None)),
    );
    let mut profile = make_test_profile();
    let item = state
        .catalog_snapshot()
        .unwrap()
        .0
        .items
        .keys()
        .next()
        .unwrap()
        .clone();
    profile.owned_pool.set_bank_quantity(&item, 22);
    let req: mi2_sim::planner::PlannerRequest = serde_json::from_value(serde_json::json!({
        "profile":profile,"goal":{"Item":{"item_id":item,"quantity":20,"final_bank":true}},
        "max_upgrades":0,"setup_hours":0.0,"excluded_skills":[],"deep":true
    }))
    .unwrap();
    let token = state.jobs().bump_next_token(SimChannel::Planner);
    let report = state
        .plan_route_with_token(req.clone(), token.clone())
        .unwrap();
    let result = serde_json::to_value(report).unwrap();
    assert_eq!(result["fastest"]["hours"], 0.);
    assert!(result["fewer_switches"].is_null());
    state.cancel_sim_core(SimChannel::All);
    assert!(
        state
            .plan_route_with_token(req, token)
            .unwrap_err()
            .contains("cancelled")
    );
}

#[test]
fn route_planner_next_returns_progress_for_last_skill_below_99() {
    let temp = tempfile::tempdir().unwrap();
    let catalog = make_synthetic_catalog(None);
    let total = catalog.skills.len();
    let mut profile = make_test_profile();
    for id in catalog.skills.keys() {
        if id != "MelvorBase:Woodcutting" {
            profile.set_skill_level(id, 99);
        }
    }
    let state = AppState::with_catalog(temp_app_paths(&temp), Arc::new(catalog));
    let req = serde_json::from_value(serde_json::json!({
        "profile": profile, "goal": {"Next": {}},
        "max_upgrades": 0, "setup_hours": 0.0, "excluded_skills": [], "deep": false
    }))
    .unwrap();
    let token = state.jobs().bump_next_token(SimChannel::Planner);
    let report = state.plan_route_with_token(req, token).unwrap();
    let result = serde_json::to_value(report).unwrap();
    assert!(result["fastest"]["hours"].as_f64().unwrap() > 0.);
    assert_eq!(result["next"]["total"], total);
    assert_eq!(result["next"]["at_99"], total - 1);
    let xp = &result["next"]["useful_xp"]["MelvorBase:Woodcutting"];
    assert!(xp.as_f64().unwrap() > 0.);
}

#[test]
fn list_farming_seeds_clears_unresolved_and_missing_artwork_icons() {
    let temp = tempfile::tempdir().unwrap();
    let icons_dir = temp.path().join("icons");
    fs::create_dir_all(&icons_dir).unwrap();
    let ok_icon = icons_dir.join("seed_ok.png");
    fs::write(&ok_icon, b"\x89PNG\r\n\x1a\n").unwrap();

    let mut catalog = make_synthetic_catalog(None);
    catalog
        .icon_manifest
        .insert("res://Assets/Icons/good_seed.png".to_string(), ok_icon);
    catalog.farming_categories.insert(
        "MelvorBase:Allotment".to_string(),
        FarmingCategory {
            id: "MelvorBase:Allotment".to_string(),
            display_name: "Allotment".to_string(),
            icon: "res://Assets/Icons/good_seed.png".to_string(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: true,
            can_compost: true,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.items.insert(
        "MelvorBase:GoodSeed".to_string(),
        make_item(
            "MelvorBase:GoodSeed",
            "Good Seed",
            "res://Assets/Icons/good_seed.png",
            1,
        ),
    );
    catalog.items.insert(
        "MelvorBase:UnresolvedSeed".to_string(),
        make_item(
            "MelvorBase:UnresolvedSeed",
            "Unresolved Seed",
            "res://Assets/Icons/not_in_manifest.png",
            1,
        ),
    );
    catalog.items.insert(
        "MelvorBase:MissingArtSeed".to_string(),
        make_item(
            "MelvorBase:MissingArtSeed",
            "Missing Art Seed",
            "res://Assets/Icons/missing_artwork.png",
            1,
        ),
    );
    for (rid, seed_id) in [
        ("MelvorBase:GrowGood", "MelvorBase:GoodSeed"),
        ("MelvorBase:GrowUnresolved", "MelvorBase:UnresolvedSeed"),
        ("MelvorBase:GrowMissing", "MelvorBase:MissingArtSeed"),
    ] {
        catalog.farming_recipes.insert(
            rid.to_string(),
            FarmingRecipe {
                id: rid.to_string(),
                display_name: rid.to_string(),
                icon: String::new(),
                category: "MelvorBase:Allotment".to_string(),
                base_experience: 10.0,
                base_interval: 60.0,
                product: ItemQty {
                    item_id: "MelvorBase:NormalLog".to_string(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: seed_id.to_string(),
                        quantity: 1,
                    }],
                    currencies: Vec::new(),
                },
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle::default(),
                automation_requirements: Vec::new(),
                free_auto_watering_requirements: Vec::new(),
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                can_water: Some(true),
                can_compost: Some(true),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }

    let state = AppState::with_catalog(temp_app_paths(&temp), Arc::new(catalog));
    let seeds = state.list_farming_seeds_core(make_test_profile()).unwrap();

    let by_id: BTreeMap<_, _> = seeds.into_iter().map(|s| (s.item_id.clone(), s)).collect();
    assert_eq!(
        by_id["MelvorBase:GoodSeed"].icon,
        "mi2icon://localhost/seed_ok.png"
    );
    assert!(
        by_id["MelvorBase:UnresolvedSeed"].icon.is_empty(),
        "unresolved res:// icon must be cleared to empty string"
    );
    assert!(
        by_id["MelvorBase:MissingArtSeed"].icon.is_empty(),
        "missing_artwork icon must be cleared to empty string"
    );
}

#[test]
fn worker_stack_size_is_8mib_and_bg_pool_handles_deep_stack() {
    assert_eq!(mi2_tauri::WORKER_STACK_SIZE, 8 * 1024 * 1024);

    fn recurse_stack(depth: u8) -> u8 {
        let mut buf = [0u8; 64 * 1024];
        buf[usize::from(depth)] = depth;
        let viewed = std::hint::black_box(buf.as_slice());
        if depth == 0 {
            viewed[0]
        } else {
            let child = recurse_stack(depth - 1);
            child.wrapping_add(viewed[usize::from(depth)])
        }
    }

    let tmp = TempDir::new().unwrap();
    let state = AppState::new(temp_app_paths(&tmp));
    // 49 frames * 64 KiB = ~3.1 MiB of live stack, safely inside the 8 MiB worker stack.
    let checksum = state.bg_pool().install(|| recurse_stack(48));
    let expected = (0u8..=48u8).fold(0u8, u8::wrapping_add);
    assert_eq!(checksum, expected);
}

#[test]
fn test_icon_protocol_adversarial_uri_edge_cases() {
    let tmp = TempDir::new().unwrap();
    let icons_dir = tmp.path().join("icons");
    fs::create_dir_all(&icons_dir).unwrap();

    let outside_secret = tmp.path().join("secret.webp");
    fs::write(&outside_secret, b"SECRET_OUTSIDE_DATA").unwrap();

    let valid_name = "a1b2c3d4e5f60123456789abcdef0123.webp";
    let valid_bytes = b"RIFF\x18\x00\x00\x00WEBPVP8 \x0c\x00\x00\x00validicon".to_vec();
    fs::write(icons_dir.join(valid_name), &valid_bytes).unwrap();

    // Boundary check: exact 160-byte filename succeeds; 161-byte and 512-byte names are rejected.
    let max_len_name = format!("{}.webp", "a".repeat(155));
    assert_eq!(max_len_name.len(), 160);
    fs::write(icons_dir.join(&max_len_name), &valid_bytes).unwrap();
    let max_len_uri = format_icon_url(&max_len_name);
    assert_eq!(resolve_icon_response(&icons_dir, &max_len_uri).status, 200);
    let max_len_req = tauri::http::Request::builder()
        .method("GET")
        .uri(&max_len_uri)
        .body(Vec::new())
        .unwrap();
    assert_eq!(
        handle_tauri_icon_request(&icons_dir, max_len_req).status(),
        200
    );

    let overlong_161 = format_icon_url(&format!("{}.webp", "a".repeat(156)));
    let overlong_512 = format_icon_url(&format!("{}.webp", "b".repeat(512)));

    // Directory matching an image extension must be rejected (must be a regular file).
    fs::create_dir_all(icons_dir.join("dir_entry.webp")).unwrap();

    // Raw null bytes, raw backslashes, and malformed percent escapes
    // (tested directly against resolve_icon_response).
    for raw_bad in [
        "mi2icon://localhost/icon\0.webp",
        "mi2icon://localhost/a1b2c3d4e5f60123456789abcdef0123.webp\0.png",
        "mi2icon://localhost/..\\secret.webp",
        "mi2icon://localhost/sub\\icon.webp",
        "mi2icon://localhost/abc%2.webp",
        "mi2icon://localhost/abc%ZZ.webp",
    ] {
        let resp = resolve_icon_response(&icons_dir, raw_bad);
        assert_eq!(
            resp.status, 403,
            "Adversarial raw URI `{raw_bad:?}` must return 403, got {}",
            resp.status
        );
        assert_ne!(resp.body, b"SECRET_OUTSIDE_DATA");
    }

    // Valid HTTP URI adversarial payloads: encoded null bytes, %2e%2e traversal, encoded
    // backslashes, overlong filenames, drive letters, and directories.
    let adversarial_http_uris = [
        "mi2icon://localhost/icon%00.webp".to_string(),
        format!("mi2icon://localhost/{valid_name}%00"),
        "mi2icon://localhost/%2e%2e/secret.webp".to_string(),
        "mi2icon://localhost/%2E%2E%2Fsecret.webp".to_string(),
        "mi2icon://localhost/%2e%2e%5csecret.webp".to_string(),
        "mi2icon://localhost/..%2fsecret.webp".to_string(),
        "mi2icon://localhost/%252e%252e/secret.webp".to_string(),
        "MI2ICON://LOCALHOST/%2e%2e/secret.webp".to_string(),
        "https://mi2icon.localhost/%2e%2e/secret.webp".to_string(),
        "mi2icon://localhost/foo..bar.webp".to_string(),
        "mi2icon://localhost/sub%5cicon.webp".to_string(),
        "mi2icon://localhost/..%5Csecret.webp".to_string(),
        "mi2icon://localhost/%5csecret.webp".to_string(),
        "mi2icon://localhost/C:secret.webp".to_string(),
        "mi2icon://localhost/dir_entry.webp".to_string(),
        overlong_161,
        overlong_512,
    ];

    for bad_uri in &adversarial_http_uris {
        let direct = resolve_icon_response(&icons_dir, bad_uri);
        assert_eq!(
            direct.status, 403,
            "Adversarial URI `{bad_uri}` must return 403 from resolve_icon_response, got {}",
            direct.status
        );
        assert_ne!(direct.body, b"SECRET_OUTSIDE_DATA");

        let req = tauri::http::Request::builder()
            .method("GET")
            .uri(bad_uri)
            .body(Vec::new())
            .unwrap();
        let http_resp = handle_tauri_icon_request(&icons_dir, req);
        assert_eq!(
            http_resp.status(),
            403,
            "Adversarial URI `{bad_uri}` must return 403 from handle_tauri_icon_request, got {}",
            http_resp.status()
        );
        assert_ne!(http_resp.body().as_slice(), b"SECRET_OUTSIDE_DATA");
    }

    // Both escaping and in-directory symlinks must be rejected by the icon protocol handler.
    #[cfg(unix)]
    {
        let escape_link = icons_dir.join("escape_adv_link.webp");
        std::os::unix::fs::symlink(&outside_secret, &escape_link).unwrap();

        let internal_link = icons_dir.join("internal_adv_link.webp");
        std::os::unix::fs::symlink(icons_dir.join(valid_name), &internal_link).unwrap();

        for link_uri in [
            "mi2icon://localhost/escape_adv_link.webp",
            "mi2icon://localhost/internal_adv_link.webp",
        ] {
            let direct = resolve_icon_response(&icons_dir, link_uri);
            assert_eq!(
                direct.status, 403,
                "Symlink URI `{link_uri}` must be rejected with 403, got {}",
                direct.status
            );
            assert_ne!(direct.body, b"SECRET_OUTSIDE_DATA");

            let req = tauri::http::Request::builder()
                .method("GET")
                .uri(link_uri)
                .body(Vec::new())
                .unwrap();
            let http_resp = handle_tauri_icon_request(&icons_dir, req);
            assert_eq!(
                http_resp.status(),
                403,
                "Symlink URI `{link_uri}` must return 403 from HTTP handler, got {}",
                http_resp.status()
            );
            assert_ne!(http_resp.body().as_slice(), b"SECRET_OUTSIDE_DATA");
        }
    }

    // Sanity check: valid cached icon with query/fragment still resolves cleanly with 200.
    let ok_query_uri = format!("mi2icon://localhost/{valid_name}?v=1#hash");
    let ok_direct = resolve_icon_response(&icons_dir, &ok_query_uri);
    assert_eq!(ok_direct.status, 200);
    assert_eq!(ok_direct.content_type, "image/webp");
    assert_eq!(ok_direct.body, valid_bytes);
}

#[test]
fn test_run_startup_sync_contained_panic_and_passthrough() {
    let tmp = TempDir::new().unwrap();
    let unloaded_state = AppState::new(temp_app_paths(&tmp));
    assert!(unloaded_state.catalog_snapshot().is_none());

    // 1. Panicking init_fn (&str payload) is contained and persisted when catalog is unloaded.
    let str_panic = mi2_tauri::run_startup_sync_contained(&unloaded_state, |_| {
        panic!("simulated pck decode crash");
    });
    assert!(!str_panic.synced);
    assert!(!str_panic.patch_updated);
    assert!(
        str_panic
            .message
            .contains("Startup Steam sync failed unexpectedly: simulated pck decode crash"),
        "Unexpected panic message: {}",
        str_panic.message
    );
    assert_eq!(unloaded_state.get_sync_status_core(), str_panic);

    // 2. Panicking init_fn (owned String payload) surfaces and persists formatted reason cleanly.
    let string_panic = mi2_tauri::run_startup_sync_contained(&unloaded_state, |_| {
        panic!("corrupt entry {}", 42);
    });
    assert!(!string_panic.synced);
    assert!(!string_panic.patch_updated);
    assert!(
        string_panic
            .message
            .contains("Startup Steam sync failed unexpectedly: corrupt entry 42"),
        "Unexpected String panic message: {}",
        string_panic.message
    );
    assert_eq!(unloaded_state.get_sync_status_core(), string_panic);

    // 3. Panicking init_fn (non-string payload) falls back to generic panic message and persists.
    let any_panic = mi2_tauri::run_startup_sync_contained(&unloaded_state, |_| {
        std::panic::panic_any(99u32);
    });
    assert!(!any_panic.synced);
    assert!(!any_panic.patch_updated);
    assert!(
        any_panic
            .message
            .contains("Startup Steam sync failed unexpectedly: unexpected panic"),
        "Unexpected non-string panic message: {}",
        any_panic.message
    );
    assert_eq!(unloaded_state.get_sync_status_core(), any_panic);

    // 4. Non-panicking init_fn on a fresh unloaded state passes through without injecting panic text.
    let fresh_tmp = TempDir::new().unwrap();
    let fresh_unloaded_state = AppState::new(temp_app_paths(&fresh_tmp));
    let mut unloaded_ran = false;
    let idle = mi2_tauri::run_startup_sync_contained(&fresh_unloaded_state, |s| {
        unloaded_ran = true;
        s.get_sync_status_core()
    });
    assert!(unloaded_ran);
    assert!(!idle.synced);
    assert!(
        !idle
            .message
            .contains("Startup Steam sync failed unexpectedly"),
        "Non-panicking startup sync must not emit panic message: {}",
        idle.message
    );

    // 5. Non-panicking init_fn with loaded catalog passes through synced status cleanly.
    let loaded_tmp = TempDir::new().unwrap();
    let loaded_paths = temp_app_paths(&loaded_tmp);
    let catalog = Arc::new(make_synthetic_catalog(Some(&loaded_paths.icons_dir())));
    let loaded_state = AppState::with_catalog(loaded_paths, catalog);
    let mut loaded_ran = false;
    let synced = mi2_tauri::run_startup_sync_contained(&loaded_state, |s| {
        loaded_ran = true;
        s.get_sync_status_core()
    });
    assert!(loaded_ran);
    assert!(synced.synced);
    assert!(!synced.patch_updated);
    assert_eq!(synced.message, "Loaded in-memory catalog");
    assert!(synced.item_count > 0);

    // 6. Panicking init_fn with an already-loaded catalog preserves the synced status atomically.
    let preserved = mi2_tauri::run_startup_sync_contained(&loaded_state, |_| {
        panic!("late startup panic after manual sync");
    });
    assert!(preserved.synced);
    assert_eq!(preserved.message, "Loaded in-memory catalog");
    assert!(loaded_state.get_sync_status_core().synced);
    assert_eq!(loaded_state.get_sync_status_core(), preserved);
}

#[test]
fn c3_catalog_dto_filters_impossible_fishing_junk_and_zero_qty_farming_products() {
    use mi2_data::{
        CostBundle, CurrencyQty, FarmingRecipe, FishingRecipe, GrainMillRecipe, Item,
        ItemCapabilities, ItemQty, WeightedItemDrop,
    };

    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);
    let mut catalog = make_synthetic_catalog(Some(&paths.icons_dir()));
    for id in [
        "MelvorBase:Shrimp",
        "MelvorBase:Boot",
        "MelvorBase:NormalLog",
        "MelvorBase:Wheat",
        "MelvorBase:Flour",
    ] {
        catalog.items.insert(
            id.to_string(),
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
            },
        );
    }
    let fish = |id: &str, fish_chance: f64, junk: &str| FishingRecipe {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        location: "MelvorBase:Beach".to_string(),
        subcategory: None,
        base_experience: 10.0,
        base_min_interval: 1000.0,
        base_max_interval: 1000.0,
        fish_chance,
        junk_item: Some(junk.to_string()),
        random_products: vec![WeightedItemDrop {
            item_id: "MelvorBase:Shrimp".to_string(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.0,
        }],
        special_products: Vec::new(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    };
    catalog.fishing_recipes.insert(
        "test:GuaranteedFish".to_string(),
        fish("test:GuaranteedFish", 1.0, "MelvorBase:Boot"),
    );
    catalog.fishing_recipes.insert(
        "test:JunkFish".to_string(),
        fish("test:JunkFish", 0.8, "MelvorBase:Boot"),
    );
    catalog.fishing_recipes.insert(
        "test:StrippedJunkFish".to_string(),
        fish("test:StrippedJunkFish", 0.5, "MelvorBase:StrippedJunk"),
    );

    let farm = |id: &str, category: &str, item_id: &str, quantity: i64| FarmingRecipe {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        category: category.to_string(),
        base_experience: 10.0,
        base_interval: 60_000.0,
        product: ItemQty {
            item_id: item_id.to_string(),
            quantity,
        },
        ingredients: CostBundle::default(),
        disease_value_adjuster: 0.0,
        pest_value_adjuster: 0.0,
        automation_costs: CostBundle::default(),
        automation_requirements: Vec::new(),
        free_auto_watering_requirements: Vec::new(),
        regrows: 0,
        regrow_interval: 0.0,
        grown_interval: 0.0,
        bonuses_when_grown: None,
        can_water: None,
        can_compost: None,
        attracts_disease: None,
        attracts_pests: None,
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    };
    catalog.farming_recipes.insert(
        "test:BonusOnlyFlower".to_string(),
        farm(
            "test:BonusOnlyFlower",
            "MelvorBase:Flowers",
            "MelvorBase:NormalLog",
            0,
        ),
    );
    catalog.farming_recipes.insert(
        "test:RealCrop".to_string(),
        farm(
            "test:RealCrop",
            "MelvorBase:Allotments",
            "MelvorBase:Wheat",
            1,
        ),
    );
    catalog.grain_mill_recipes.insert(
        "test:ZeroMill".to_string(),
        GrainMillRecipe {
            id: "test:ZeroMill".to_string(),
            display_name: "Zero Mill".to_string(),
            icon: String::new(),
            category: None,
            base_experience: 5.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
                quantity: 0,
            },
            ingredients: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.grain_mill_recipes.insert(
        "test:RealMill".to_string(),
        GrainMillRecipe {
            id: "test:RealMill".to_string(),
            display_name: "Real Mill".to_string(),
            icon: String::new(),
            category: None,
            base_experience: 5.0,
            product: ItemQty {
                item_id: "MelvorBase:Flour".to_string(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let dto = mi2_tauri::catalog_dto::build_catalog_index(&catalog, None);
    let products_of = |rid: &str| -> Vec<String> {
        dto.recipes
            .iter()
            .find(|r| r.id == rid)
            .unwrap_or_else(|| panic!("missing recipe {rid}"))
            .product_item_ids
            .clone()
    };

    assert_eq!(
        products_of("test:GuaranteedFish"),
        vec!["MelvorBase:Shrimp"]
    );
    assert_eq!(
        products_of("test:JunkFish"),
        vec!["MelvorBase:Shrimp", "MelvorBase:Boot"]
    );
    assert_eq!(
        products_of("test:StrippedJunkFish"),
        vec!["MelvorBase:Shrimp"]
    );
    assert!(products_of("test:BonusOnlyFlower").is_empty());
    assert_eq!(products_of("test:RealCrop"), vec!["MelvorBase:Wheat"]);
    assert!(products_of("test:ZeroMill").is_empty());
    assert_eq!(products_of("test:RealMill"), vec!["MelvorBase:Flour"]);
}

#[test]
fn c4_farming_plot_dto_combat_effect_conditions_and_sim_cache_bucket_safety() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{
        CurrencyQty, FarmingCategory, FarmingPlot, GameCatalog, Item, ItemCapabilities,
        ModifierBundle, ToolbeltCapability,
    };

    let mut catalog = GameCatalog::default();
    catalog.farming_categories.insert(
        "MelvorBase:MillFarm".into(),
        FarmingCategory {
            id: "MelvorBase:MillFarm".into(),
            display_name: "Mill Farm".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: vec![Requirement {
                kind: RequirementKind::ShopPurchase {
                    purchase_id: "MelvorBase:GrainMill".into(),
                    amount: 1,
                },
                is_or: false,
            }],
            display_requirements: vec![Requirement {
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Farming".into(),
                    level: 5,
                },
                is_or: false,
            }],
        },
    );
    catalog.farming_plots.insert(
        "MelvorBase:MillFarm1".into(),
        FarmingPlot {
            id: "MelvorBase:MillFarm1".into(),
            display_name: "Mill Farm 1".into(),
            category: "MelvorBase:MillFarm".into(),
            costs: CostBundle::default(),
            requirements: vec![Requirement {
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Farming".into(),
                    level: 10,
                },
                is_or: false,
            }],
            display_requirements: Vec::new(),
        },
    );
    catalog.items.insert(
        "test:SlayerContract".into(),
        Item {
            id: "test:SlayerContract".into(),
            display_name: "Slayer Contract".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:CombatUtility".into(),
                    requirements: Vec::new(),
                    bonuses: Some(ModifierBundle {
                        combat_effect: vec![serde_json::json!({
                            "Chance": 1.0,
                            "Modifier": {
                                "Trigger": { "Type": "MelvorBase:AtStartOfFight" },
                                "Effect": "MelvorBase:Aggravated",
                                "Target": "Target",
                                "Turns": 6
                            },
                            "Condition": {
                                "Type": "MelvorBase:FightingSlayerTask",
                                "Data": {}
                            },
                            "Scaling": {
                                "Type": "MelvorBase:Level",
                                "Data": {
                                    "Experience": {
                                        "Entity": "MelvorBase:Slayer",
                                        "Component": "Experience"
                                    }
                                }
                            }
                        })],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: Vec::new(),
                }),
                ..Default::default()
            },
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );

    let dto = mi2_tauri::catalog_dto::build_catalog_index(&catalog, None);
    let plot = dto
        .farming_plots
        .iter()
        .find(|p| p.id == "MelvorBase:MillFarm1")
        .expect("MillFarm1 plot DTO");
    assert!(
        plot.requirements.iter().any(|r| matches!(
            &r.kind,
            RequirementKind::ShopPurchase { purchase_id, .. }
                if purchase_id == "MelvorBase:GrainMill"
        )),
        "FarmingPlotSummaryDto must include parent category ShopPurchase gate: {:?}",
        plot.requirements
    );
    assert!(
        plot.requirements.iter().any(|r| matches!(
            &r.kind,
            RequirementKind::Level { skill_id, level }
                if skill_id == "MelvorBase:Farming" && *level == 10
        )),
        "FarmingPlotSummaryDto must preserve plot Level(10) gate"
    );
    assert!(
        plot.requirements.iter().any(|r| matches!(
            &r.kind,
            RequirementKind::Level { skill_id, level }
                if skill_id == "MelvorBase:Farming" && *level == 5
        )),
        "FarmingPlotSummaryDto must include parent category display_requirements gate"
    );

    let item = dto
        .items
        .iter()
        .find(|i| i.id == "test:SlayerContract")
        .expect("SlayerContract item DTO");
    let joined = item.toolbelt_effects.join(" | ");
    assert!(
        joined.contains("if Fighting Slayer Task"),
        "CombatEffect formatting must include Condition clause, got: {joined}"
    );
    assert!(
        joined.contains("per Slayer level"),
        "CombatEffect formatting must include Scaling clause, got: {joined}"
    );

    // Windows reserved DOS device names, leading dash, and symlink safety in sim cache buckets.
    let tmp = TempDir::new().unwrap();
    let state = AppState::new(temp_app_paths(&tmp));
    for bad in ["con", "prn", "aux", "nul", "com1", "lpt9", "-bad"] {
        assert!(
            state.load_sim_cache_bucket_core(bad).is_err(),
            "load must reject invalid bucket `{bad}`"
        );
        assert!(
            state.save_sim_cache_bucket_core(bad, "{}").is_err(),
            "save must reject invalid bucket `{bad}`"
        );
        assert!(
            state.delete_sim_cache_bucket_core(bad).is_err(),
            "delete must reject invalid bucket `{bad}`"
        );
    }

    // Positive round-trip for a safe bucket name.
    assert!(
        state
            .save_sim_cache_bucket_core("v44_rankings", r#"{"ok":true}"#)
            .is_ok()
    );
    assert_eq!(
        state.load_sim_cache_bucket_core("v44_rankings").unwrap(),
        Some(r#"{"ok":true}"#.to_string())
    );

    #[cfg(unix)]
    {
        let target = tmp.path().join("secret.json");
        std::fs::write(&target, "secret").unwrap();
        let cache_dir = temp_app_paths(&tmp).sim_cache_dir();
        std::fs::create_dir_all(&cache_dir).unwrap();
        let link = cache_dir.join("sym_bucket.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(
            state.load_sim_cache_bucket_core("sym_bucket").is_err(),
            "load must refuse symlink sim cache file"
        );
        assert!(
            state
                .save_sim_cache_bucket_core("sym_bucket", "overwrite")
                .is_err(),
            "save must refuse overwriting symlink sim cache file"
        );
        assert!(
            state.delete_sim_cache_bucket_core("sym_bucket").is_err(),
            "delete must refuse deleting symlink sim cache file"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "secret");
    }
}

#[test]
fn test_icon_protocol_cache_serves_hits_preserves_head_len_and_bounds_entries() {
    let tmp = TempDir::new().unwrap();
    let icons_dir = tmp.path().join("icons");
    fs::create_dir_all(&icons_dir).unwrap();

    let cache = IconProtocolCache::with_limits(icons_dir.clone(), 2, 1024);

    let icon1 = "11111111111111111111111111111111.png";
    let bytes1 = b"\x89PNG\r\n\x1a\nfirst-icon-payload".to_vec();
    fs::write(icons_dir.join(icon1), &bytes1).unwrap();

    let req_get = |name: &str| {
        tauri::http::Request::builder()
            .method("GET")
            .uri(format_icon_url(name))
            .body(Vec::new())
            .unwrap()
    };
    let req_head = |name: &str| {
        tauri::http::Request::builder()
            .method("HEAD")
            .uri(format_icon_url(name))
            .body(Vec::new())
            .unwrap()
    };

    // Cold miss returns None on fast path, then populates cache via handle_request.
    assert!(cache.try_fast_response(&req_get(icon1)).is_none());
    let resp1 = cache.handle_request(req_get(icon1));
    assert_eq!(resp1.status(), 200);
    assert_eq!(resp1.body(), &bytes1);
    assert_eq!(cache.cached_count(), 1);

    // Removing the file on disk proves subsequent GET & HEAD hit the in-memory cache.
    fs::remove_file(icons_dir.join(icon1)).unwrap();
    let fast_get = cache
        .try_fast_response(&req_get(icon1))
        .expect("cached icon should hit fast path");
    assert_eq!(fast_get.status(), 200);
    assert_eq!(fast_get.body(), &bytes1);

    let fast_head = cache
        .try_fast_response(&req_head(icon1))
        .expect("HEAD on cached icon should hit fast path");
    assert_eq!(fast_head.status(), 200);
    assert!(fast_head.body().is_empty());
    assert_eq!(
        fast_head
            .headers()
            .get(tauri::http::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok()),
        Some(bytes1.len().to_string().as_str()),
        "cached HEAD must report full payload Content-Length"
    );

    // Missing icon 404 is never cached: creating the file later immediately resolves 200.
    let icon2 = "22222222222222222222222222222222.webp";
    assert_eq!(cache.handle_request(req_get(icon2)).status(), 404);
    assert_eq!(cache.cached_count(), 1);
    let bytes2 = b"RIFF\x10\x00\x00\x00WEBPicon2".to_vec();
    fs::write(icons_dir.join(icon2), &bytes2).unwrap();
    let resp2 = cache.handle_request(req_get(icon2));
    assert_eq!(resp2.status(), 200);
    assert_eq!(resp2.body(), &bytes2);
    assert_eq!(cache.cached_count(), 2);

    // Traversal and disallowed methods fast-reject without polluting the cache.
    let bad_req = tauri::http::Request::builder()
        .method("GET")
        .uri("mi2icon://localhost/../secret.png")
        .body(Vec::new())
        .unwrap();
    assert_eq!(cache.try_fast_response(&bad_req).unwrap().status(), 403);
    let post_req = tauri::http::Request::builder()
        .method("POST")
        .uri(format_icon_url(icon1))
        .body(Vec::new())
        .unwrap();
    assert_eq!(cache.try_fast_response(&post_req).unwrap().status(), 405);

    // Bounded capacity (max_entries = 2) evicts oldest entry when a 3rd icon is cached.
    let icon3 = "33333333333333333333333333333333.png";
    let bytes3 = b"\x89PNG\r\n\x1a\nthird-icon".to_vec();
    fs::write(icons_dir.join(icon3), &bytes3).unwrap();
    assert_eq!(cache.handle_request(req_get(icon3)).status(), 200);
    assert_eq!(cache.cached_count(), 2);
    assert!(
        cache.try_fast_response(&req_get(icon1)).is_none(),
        "oldest icon should have been evicted"
    );
    assert!(cache.try_fast_response(&req_get(icon3)).is_some());

    // Byte-budget eviction and oversized-payload bypass.
    let byte_limit = bytes2.len().max(bytes3.len());
    let byte_cache = IconProtocolCache::with_limits(icons_dir.clone(), 10, byte_limit);
    assert_eq!(byte_cache.handle_request(req_get(icon2)).status(), 200);
    assert_eq!(byte_cache.cached_count(), 1);
    // Evicts icon2 because bytes2 + bytes3 exceeds max_bytes.
    assert_eq!(byte_cache.handle_request(req_get(icon3)).status(), 200);
    assert_eq!(byte_cache.cached_count(), 1);
    assert!(byte_cache.try_fast_response(&req_get(icon2)).is_none());
    assert!(byte_cache.try_fast_response(&req_get(icon3)).is_some());
    // Oversized payload (> max_bytes) still serves 200 OK without being cached or evicting.
    let big_icon = "44444444444444444444444444444444.png";
    let big_bytes = vec![0x89u8; byte_limit + 16];
    fs::write(icons_dir.join(big_icon), &big_bytes).unwrap();
    let big_resp = byte_cache.handle_request(req_get(big_icon));
    assert_eq!(big_resp.status(), 200);
    assert_eq!(big_resp.body(), &big_bytes);
    assert!(byte_cache.try_fast_response(&req_get(big_icon)).is_none());
    assert!(byte_cache.try_fast_response(&req_get(icon3)).is_some());
}

#[cfg(unix)]
#[test]
fn test_icon_protocol_rejects_symlinked_icons_dir() {
    let tmp = TempDir::new().unwrap();
    let real_dir = tmp.path().join("outside_real");
    fs::create_dir_all(&real_dir).unwrap();
    let valid_icon = "11111111111111111111111111111111.webp";
    fs::write(real_dir.join(valid_icon), b"RIFF\x10\x00\x00\x00WEBPVP8 ").unwrap();

    let symlink_icons_dir = tmp.path().join("icons_link");
    std::os::unix::fs::symlink(&real_dir, &symlink_icons_dir).unwrap();

    let resp = resolve_icon_response(&symlink_icons_dir, &format_icon_url(valid_icon));
    assert_eq!(
        resp.status, 403,
        "Symlinked icons_dir root must be rejected with 403"
    );
    assert!(resp.body != b"RIFF\x10\x00\x00\x00WEBPVP8 ");
}

#[test]
fn test_emit_latest_sync_status_reflects_authoritative_state() {
    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);
    let catalog = Arc::new(make_synthetic_catalog(Some(&paths.icons_dir())));
    let state = AppState::with_catalog(paths, catalog);

    let mut emitted_synced = None;
    let returned = state.emit_latest_sync_status(|latest| {
        emitted_synced = Some((latest.synced, latest.message.clone()));
    });
    assert!(returned.synced);
    assert_eq!(
        emitted_synced,
        Some((true, "Loaded in-memory catalog".to_string()))
    );
}

#[test]
fn test_icon_protocol_rejects_windows_reserved_names_and_oversized_files() {
    let tmp = TempDir::new().unwrap();
    let icons_dir = tmp.path().join("icons");
    fs::create_dir_all(&icons_dir).unwrap();

    for reserved in [
        "mi2icon://localhost/CON.png",
        "mi2icon://localhost/con.webp",
        "mi2icon://localhost/NUL.webp",
        "mi2icon://localhost/COM1.png",
        "mi2icon://localhost/CON.foo.png",
        "mi2icon://localhost/LPT9.webp",
    ] {
        let resp = resolve_icon_response(&icons_dir, reserved);
        assert_eq!(
            resp.status, 403,
            "Windows reserved device icon `{reserved}` must be rejected with 403"
        );
    }

    let huge_name = "ffffffffffffffffffffffffffffffff.png";
    let huge_file = fs::File::create(icons_dir.join(huge_name)).unwrap();
    huge_file.set_len(8 * 1024 * 1024 + 1).unwrap();
    let resp = resolve_icon_response(&icons_dir, &format_icon_url(huge_name));
    assert_eq!(
        resp.status, 403,
        "Oversized icon file exceeding 8 MiB must be rejected with 403"
    );
}

#[test]
fn test_sim_cache_bucket_rejects_native_collision_and_oversized_files() {
    let tmp = TempDir::new().unwrap();
    let paths = temp_app_paths(&tmp);
    let state = AppState::new(paths.clone());

    assert!(
        state
            .save_sim_cache_bucket_core("ranking_rows_v8_e1_default", "{}")
            .is_err(),
        "Bucket colliding with native MicroBracketCache ranking_rows_v* prefix must be rejected"
    );
    assert!(
        state
            .load_sim_cache_bucket_core("ranking_rows_v8_e1_default")
            .is_err()
    );
    assert!(
        state
            .delete_sim_cache_bucket_core("ranking_rows_v8_e1_default")
            .is_err()
    );

    fs::create_dir_all(paths.sim_cache_dir()).unwrap();
    let huge_bucket_path = paths.sim_cache_dir().join("oversized_bucket.json");
    let huge_file = fs::File::create(&huge_bucket_path).unwrap();
    huge_file.set_len(32 * 1024 * 1024 + 1).unwrap();
    assert!(
        state
            .load_sim_cache_bucket_core("oversized_bucket")
            .is_err(),
        "Oversized sim cache bucket (>32 MiB) must be rejected"
    );
}
