use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SavedGrainMill, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, Attack, AttackChance, AttackStance,
    ChanceItemQty, CombatArea, CombatStatsBlock, ComponentModifier, CostBundle, Currency,
    CurrencyQty, DropPool, DropTable, Dungeon, DungeonWave, DungeonWaveEnemy, Enemy,
    EnemyStanceWeight, EquipmentCapability, EquipmentSlot, FarmingCategory, FarmingPlot,
    FarmingRecipe, FoodCapability, GameCatalog, GrainMill, GrainMillRecipe, HuntingAnimal,
    HuntingTrapCapability, Item, ItemCapabilities, ItemQty, ItemRange, MiningRecipe,
    ModifierBundle, OpenableCapability, Quest, QuestStep, QuestStepTask, QuestVisualRequirements,
    ShopProvides, ShopPurchase, Skill, StatKey, ThievingLocation, ThievingRecipe,
    ToolbeltCapability, ToolbeltSlot, WeaponCapability, WeaponType, WeightedItemDrop,
};
use mi2_sim::chain::{ChainTarget, ObjectiveMetric};
use mi2_sim::combat::{CombatTarget, MicroBracketCache};
use mi2_sim::optimizer::{
    AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned, precompute_owned_combat_presets,
};
use mi2_sim::quests::{QuestProgressionRequest, QuestStatus, plan_quest_progression};
use mi2_sim::runner::{CombatLabRequest, RankingSimOptions, SimError, SimJobToken, SimRunner};
use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, plan_seed_finder};

fn mk_item(id: &str, gp: i64) -> Item {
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
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn mk_skill(id: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn mk_fixed_attack(id: &str, dmg: i64) -> Attack {
    Attack {
        id: id.into(),
        display_name: id.into(),
        damage_type: Some("MelvorBase:Normal".into()),
        hits: vec![serde_json::json!({
            "Count": 1,
            "Interval": 1,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": dmg } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![],
    }
}

fn add_standard_combat_basics(c: &mut GameCatalog) {
    c.currencies.insert(
        "MelvorBase:GoldPieces".into(),
        Currency {
            id: "MelvorBase:GoldPieces".into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    for (sid, is_c) in [
        ("MelvorBase:Hitpoints", true),
        ("MelvorBase:Attack", true),
        ("MelvorBase:Strength", true),
        ("MelvorBase:Defence", true),
        ("MelvorBase:Ranged", true),
        ("MelvorBase:Magic", true),
        ("MelvorBase:Slayer", true),
        ("MelvorBase:Combat", true),
        ("MelvorBase:Mining", false),
        ("MelvorBase:Hunting", false),
        ("MelvorBase:Agility", false),
        ("MelvorBase:Farming", false),
        ("MelvorBase:Thieving", false),
    ] {
        c.skills.insert(sid.into(), mk_skill(sid, is_c));
    }
    for (id, style, acc, eva) in [
        (
            "MelvorBase:Stab",
            "MelvorBase:Melee",
            "MelvorBase:StabAttackBonus",
            "MelvorBase:StabDefenceBonus",
        ),
        (
            "MelvorBase:Accurate",
            "MelvorBase:Ranged",
            "MelvorBase:RangedAttackBonus",
            "MelvorBase:RangedDefenceBonus",
        ),
        (
            "MelvorBase:MagicStance",
            "MelvorBase:Magic",
            "MelvorBase:MagicAttackBonus",
            "MelvorBase:MagicDefenceBonus",
        ),
    ] {
        c.attack_stances.insert(
            id.into(),
            AttackStance {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                combat_style: style.into(),
                accuracy_stat: acc.into(),
                evasion_stat: eva.into(),
                bonuses: None,
                experience_gain: vec![],
            },
        );
    }
    c.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );
    c.weapon_types.insert(
        "MelvorBase:Bow".into(),
        WeaponType {
            id: "MelvorBase:Bow".into(),
            display_name: "Bow".into(),
            stances: vec!["MelvorBase:Accurate".into()],
        },
    );
}

#[test]
fn ranking_cache_invalidates_on_current_hp_placeholders_grain_mill_bonus_ticks_and_hunting_flags() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);

    // Items
    for (id, gp) in [
        ("i:Ore", 10),
        ("i:Loot", 500),
        ("i:Wheat", 2),
        ("i:Flour", 20),
        ("i:Pelt", 10),
        ("i:SurveyGem", 400),
        ("i:TrapA", 5),
        ("i:TrapB", 5),
        ("i:Herb", 10),
        ("i:Seed", 1),
    ] {
        c.items.insert(id.into(), mk_item(id, gp));
    }
    for (tid, speed_mod) in [("i:TrapA", 0.0), ("i:TrapB", -0.35)] {
        let it = c.items.get_mut(tid).unwrap();
        it.capabilities.hunting_trap = Some(HuntingTrapCapability {
            trap_type: "trap:Snare".into(),
            trap_bonuses: if speed_mod != 0.0 {
                vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:HuntingAction".into(),
                        name: "PercentInterval".into(),
                    },
                    value: speed_mod,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }]
            } else {
                vec![]
            },
            fail_bonuses: vec![],
        });
    }

    // Mining (pure DirectSkillDep, should still HIT when current_hp changes)
    c.mining_recipes.insert(
        "m:Ore".into(),
        MiningRecipe {
            id: "m:Ore".into(),
            display_name: "Mine Ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "i:Ore".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Agility (free DirectSkillDep with obstacle damage -> sensitive to current_hp!)
    c.agility_obstacles.insert(
        "obs:Trap".into(),
        AgilityObstacle {
            id: "obs:Trap".into(),
            display_name: "Spike Trap".into(),
            icon: String::new(),
            technique: None,
            difficulty: 99.0, // forces failure damage
            base_interval: 2000.0,
            damage: 30.0,
            is_trap: true,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path:Main".into(),
        AgilityCoursePath {
            id: "path:Main".into(),
            display_name: "Main Path".into(),
            obstacles: vec!["obs:Trap".into()],
            base_experience: 20.0,
            base_technique_experience: 0.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_courses.insert(
        "course:Spike".into(),
        AgilityCourse {
            id: "course:Spike".into(),
            display_name: "Spike Course".into(),
            icon: String::new(),
            location: "loc:Course".into(),
            paths: vec!["path:Main".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: false,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Grain Mill + Farming grown bonus
    c.grain_mills.insert(
        "mill:1".into(),
        GrainMill {
            id: "mill:1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec!["i:Wheat".into()],
            requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "gm:Flour".into(),
        GrainMillRecipe {
            id: "gm:Flour".into(),
            display_name: "Mill Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: "i:Flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "i:Wheat".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_categories.insert(
        "fcat:Herb".into(),
        FarmingCategory {
            id: "fcat:Herb".into(),
            display_name: "Herbs".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_plots.insert(
        "plot:1".into(),
        FarmingPlot {
            id: "plot:1".into(),
            display_name: "Plot 1".into(),
            category: "fcat:Herb".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "fr:Herb".into(),
        FarmingRecipe {
            id: "fr:Herb".into(),
            display_name: "Grow Herb".into(),
            icon: String::new(),
            category: "fcat:Herb".into(),
            base_experience: 25.0,
            base_interval: 600_000.0,
            product: ItemQty {
                item_id: "i:Herb".into(),
                quantity: 5,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "i:Seed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 3_600_000.0,
            bonuses_when_grown: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:MiningAction".into(),
                        name: "FlatExperience".into(),
                    },
                    value: 5.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Hunting animal with survey product & trap type
    c.hunting_animals.insert(
        "hunt:Fox".into(),
        HuntingAnimal {
            id: "hunt:Fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "loc:Woods".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("trap:Snare".into()),
            base_experience: 20.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1500.0,
            base_max_track_interval: 1500.0,
            base_min_trap_interval: 1500.0,
            base_max_trap_interval: 1500.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 0.5,
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_requirements: vec![],
            trapless_bonuses: vec![],
            products: vec![ChanceItemQty {
                item_id: "i:Pelt".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![ChanceItemQty {
                item_id: "i:SurveyGem".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            rare_species: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Combat enemy that hits for 20 (safe at 100 HP, fatal immediately at 10 HP with no food)
    c.attacks
        .insert("a:Hit20".into(), mk_fixed_attack("a:Hit20", 20));
    c.enemies.insert(
        "e:Slime".into(),
        Enemy {
            id: "e:Slime".into(),
            display_name: "Slime".into(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Hitpoints".into(), 10),
                ("MelvorBase:Attack".into(), 5),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 1500.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "i:Loot".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                ..Default::default()
            },
            attacks: vec![AttackChance {
                attack_id: "a:Hit20".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.combat_areas.insert(
        "area:Field".into(),
        CombatArea {
            id: "area:Field".into(),
            display_name: "Field".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["e:Slime".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.acquisition_index = AcquisitionIndex::build(&c);
    let catalog = Arc::new(c);

    let mut profile = PlayerProfile {
        id: "cache-soundness-hero".into(),
        ..Default::default()
    };
    profile.set_skill_level("MelvorBase:Hitpoints", 20);
    profile.set_skill_level("MelvorBase:Attack", 30);
    profile.set_skill_level("MelvorBase:Strength", 30);
    profile.set_skill_level("MelvorBase:Mining", 10);
    profile.set_skill_level("MelvorBase:Agility", 10);
    profile.set_skill_level("MelvorBase:Hunting", 10);
    profile.set_skill_level("MelvorBase:Farming", 10);
    profile.farming.unlocked_plots.insert("plot:1".into());
    profile.owned_pool.set_bank_quantity("i:Wheat", 20);
    profile.owned_pool.set_bank_quantity("i:Seed", 20);
    profile.owned_pool.set_consumable_quantity("i:TrapA", 2);
    profile.owned_pool.set_consumable_quantity("i:TrapB", 50);

    let dir = tempfile::tempdir().unwrap();
    let opts = RankingSimOptions {
        trials: 4,
        steady_state_hours: 1.0,
        use_bank_stock: true,
        optimize_owned_gear: false,
        include_craft_ups: false,
        dynamic_leveling: false,
        ..Default::default()
    };

    let assert_exact_parity = |p: &PlayerProfile, skill: Option<&str>, label: &str| {
        let warm_cache = Arc::new(MicroBracketCache::with_ranking_persistence(
            dir.path().to_path_buf(),
            "cat-v1".into(),
        ));
        let warm_runner = SimRunner::with_shared_cache(Arc::clone(&catalog), warm_cache, p.clone());
        let warm = warm_runner
            .rank_skill_methods_with_progress(
                p,
                skill,
                ObjectiveMetric::TrueNetGpPerHr,
                opts,
                false,
                &SimJobToken::new(),
                |_| {},
                |_, _, _| {},
            )
            .unwrap();
        let cold_runner = SimRunner::new(Arc::clone(&catalog), p.clone());
        let cold = cold_runner
            .rank_skill_methods_with_progress(
                p,
                skill,
                ObjectiveMetric::TrueNetGpPerHr,
                opts,
                false,
                &SimJobToken::new(),
                |_| {},
                |_, _, _| {},
            )
            .unwrap();
        assert_eq!(
            serde_json::to_vec(&warm).unwrap(),
            serde_json::to_vec(&cold).unwrap(),
            "warm persisted cache diverged from cold sim on mutation `{label}`"
        );
        warm_runner.cache().last_ranking_scan_stats()
    };

    // Initial cold population to disk
    assert_exact_parity(&profile, None, "initial");

    // 1. Mutate `current_hp` (full -> 10 HP): Agility & Combat MUST match cold parity,
    //    while Mining DirectSkillDep still hits!
    let mut p_hp = profile.clone();
    p_hp.current_hp = Some(10.0);
    let stats_hp = assert_exact_parity(&p_hp, None, "current_hp=10");
    assert!(
        stats_hp.non_combat_hits >= 1,
        "Mining DirectSkillDep should still hit when only current_hp changed: {stats_hp:?}"
    );
    assert_eq!(
        stats_hp.combat_screen_hits, 0,
        "CombatScreenDep must invalidate when current_hp changes: {stats_hp:?}"
    );

    // 2. Fill bank with 100 `bank_placeholders` -> `BankCapacity::free_slots() == 0`!
    let mut p_bank = profile.clone();
    for i in 0..100 {
        p_bank.bank_placeholders.insert(format!("ph:{i}"));
    }
    let stats_bank = assert_exact_parity(&p_bank, None, "100 bank_placeholders");
    assert_eq!(
        stats_bank.combat_screen_hits, 0,
        "CombatScreenDep must invalidate when bank_placeholders crowd BankCapacity: {stats_bank:?}"
    );

    // 3. Mutate `hunting_survey_blocked` and `hunting_auto_swap`
    let mut p_hunt = profile.clone();
    p_hunt.hunting_survey_blocked = true;
    assert_exact_parity(
        &p_hunt,
        Some("MelvorBase:Hunting"),
        "hunting_survey_blocked",
    );
    p_hunt.hunting_auto_swap = true;
    assert_exact_parity(&p_hunt, Some("MelvorBase:Hunting"), "hunting_auto_swap");

    // 4. Mutate `farming.grain_mill` (pre-loaded hopper) and `farming.bonus_ticks_left`
    let mut p_mill = profile.clone();
    p_mill.farming.grain_mill = Some(SavedGrainMill {
        recipe_id: Some("gm:Flour".into()),
        ticks_left: Some(60),
        hopper: BTreeMap::from([("i:Wheat".into(), 100)]),
        ready: Some(("i:Flour".into(), 50)),
    });
    assert_exact_parity(&p_mill, Some("MelvorBase:Farming"), "farming.grain_mill");

    let mut p_bonus = profile.clone();
    p_bonus
        .farming
        .bonus_ticks_left
        .insert("plot:1".into(), 120);
    assert_exact_parity(&p_bonus, None, "farming.bonus_ticks_left");
}

#[test]
fn combat_presets_strip_disabled_and_illegal_baseline_gear_and_auto_equip_reconciles_stance() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);

    for (id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Head", "MelvorBase:Head"),
        ("MelvorBase:Ring", "MelvorBase:Ring"),
        ("MelvorBase:RingSlot2", "MelvorBase:Ring"),
    ] {
        c.equipment_slots.insert(
            id.into(),
            EquipmentSlot {
                id: id.into(),
                display_name: id.into(),
                fits_type: fits.into(),
                unlock_requirements: vec![],
            },
        );
    }

    // Legal starter sword
    let mut sword = mk_item("w:StarterSword", 10);
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:MeleeStrengthBonus".into(), 10.0)]),
            ..Default::default()
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    sword.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Melee".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: None,
    });
    c.items.insert("w:StarterSword".into(), sword);

    // Illegal Lv-99 Headpiece
    let mut crown = mk_item("h:Lv99Crown", 1000);
    crown.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Head".into(),
        occupies_slots: vec!["MelvorBase:Head".into()],
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Defence".into(),
                level: 99,
            },
        }],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:Armour".into(), 500.0)]),
            ..Default::default()
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("h:Lv99Crown".into(), crown);

    // Disabled-slot ring
    let mut ring = mk_item("r:PowerRing", 500);
    ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:Ring".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:MeleeStrengthBonus".into(), 50.0)]),
            ..Default::default()
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("r:PowerRing".into(), ring);

    // Illegal Lv-99 Bow
    let mut bow = mk_item("w:Lv99Bow", 1000);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Ranged".into(),
                level: 99,
            },
        }],
        stats: CombatStatsBlock::default(),
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: None,
    });
    c.items.insert("w:Lv99Bow".into(), bow);

    c.attacks
        .insert("a:Weak".into(), mk_fixed_attack("a:Weak", 1));
    c.enemies.insert(
        "e:Dummy".into(),
        Enemy {
            id: "e:Dummy".into(),
            display_name: "Dummy".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "a:Weak".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    // Part A: `precompute_owned_combat_presets` must never inherit disabled RingSlot2 or illegal Head!
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Defence", 1);
    profile.set_skill_level("MelvorBase:Ranged", 1);
    profile.owned_pool.mark_owned("w:StarterSword");
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Head".into(), "h:Lv99Crown".into());
    lo.equipment
        .insert("MelvorBase:RingSlot2".into(), "r:PowerRing".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);

    let presets = precompute_owned_combat_presets(&c, &profile);
    let generated: Vec<_> = presets.iter().filter(|p| !p.is_equipped_baseline).collect();
    assert!(
        !generated.is_empty(),
        "expected at least one generated Melee preset"
    );
    for preset in generated {
        assert!(
            !preset
                .loadout
                .equipment
                .contains_key("MelvorBase:RingSlot2"),
            "generated preset leaked disabled RingSlot2: {:?}",
            preset.loadout.equipment
        );
        assert!(
            preset
                .loadout
                .equipment
                .get("MelvorBase:Head")
                .map(String::as_str)
                != Some("h:Lv99Crown"),
            "generated preset leaked illegal Lv99Crown: {:?}",
            preset.loadout.equipment
        );
    }

    // Part B: `auto_equip_best_owned` removing an illegal Ranged bow reconciles stale Accurate stance to Melee!
    let mut p_bow = PlayerProfile::default();
    p_bow.set_skill_level("MelvorBase:Ranged", 1);
    p_bow.set_skill_level("MelvorBase:Hitpoints", 20);
    let mut bow_lo = SkillLoadout::default();
    bow_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:Lv99Bow".into());
    bow_lo.attack_stance = Some("MelvorBase:Accurate".into());
    p_bow
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), bow_lo);

    let res = auto_equip_best_owned(
        &c,
        &p_bow,
        &AutoEquipTarget::Combat(CombatTarget::Enemy("e:Dummy".into())),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert!(
        !res.recommended_loadout
            .equipment
            .contains_key("MelvorBase:Weapon"),
        "illegal Lv99Bow must be removed: {:?}",
        res.recommended_loadout.equipment
    );
    assert_eq!(
        res.recommended_loadout.attack_stance.as_deref(),
        Some("MelvorBase:Stab"),
        "unarmed loadout after illegal bow removal must reconcile stale Ranged stance to Melee"
    );
}

#[test]
fn seed_finder_checks_worst_enemy_stance_ignores_zero_weight_dungeon_entries_and_nan_threshold() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);

    c.items.insert("i:SeedA".into(), mk_item("i:SeedA", 1));
    c.items.insert("i:SeedB".into(), mk_item("i:SeedB", 1));
    let mut bread = mk_item("i:Bread", 1);
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 200,
        bonuses: None,
        bonuses_component: None,
    });
    c.items.insert("i:Bread".into(), bread);
    c.shop_purchases.insert(
        "sp:AE".into(),
        ShopPurchase {
            id: "sp:AE".into(),
            display_name: "AutoEat".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle::default(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatThreshold".into(),
                            },
                            value: 0.4,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatLimit".into(),
                            },
                            value: 0.8,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatEfficiency".into(),
                            },
                            value: 1.0,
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
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Give MagicStance a huge FlatMaxHit bonus so the enemy's 2nd stance is one-shot lethal
    // while its 1st stance (Stab) is harmless!
    c.attack_stances
        .get_mut("MelvorBase:MagicStance")
        .unwrap()
        .bonuses = Some(ModifierBundle {
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:Character".into(),
                name: "FlatMaxHit".into(),
            },
            value: 5000.0,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    });

    c.attacks
        .insert("a:SafeHit".into(), mk_fixed_attack("a:SafeHit", 5));
    c.attacks
        .insert("a:LethalHit".into(), mk_fixed_attack("a:LethalHit", 9999));

    // Enemy 1: DualStance drops 100 SeedA per kill, stance 1 is safe (Stab), stance 2 is lethal (MagicStance)!
    c.enemies.insert(
        "e:DualStance".into(),
        Enemy {
            id: "e:DualStance".into(),
            display_name: "DualStance".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".into(), 2000.0),
                    ("MelvorBase:MaxHit".into(), 5.0),
                ]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![
                EnemyStanceWeight {
                    stance_id: "MelvorBase:Stab".into(),
                    weight: 1.0,
                },
                EnemyStanceWeight {
                    stance_id: "MelvorBase:MagicStance".into(),
                    weight: 1.0,
                },
            ],
            drops: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "i:SeedA".into(),
                    min_quantity: 100,
                    max_quantity: 100,
                }],
                ..Default::default()
            },
            attacks: vec![], // default attack uses MaxHit + stance FlatMaxHit
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );

    // Enemy 2: Safe slow source of SeedA
    c.enemies.insert(
        "e:SafeMob".into(),
        Enemy {
            id: "e:SafeMob".into(),
            display_name: "SafeMob".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "i:SeedA".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                ..Default::default()
            },
            attacks: vec![AttackChance {
                attack_id: "a:SafeHit".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );

    // Enemy 3: Lethal 0-weight enemy in Dungeon wave
    c.enemies.insert(
        "e:LethalZero".into(),
        Enemy {
            id: "e:LethalZero".into(),
            display_name: "LethalZero".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "a:LethalHit".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );

    c.combat_areas.insert(
        "area:Mixed".into(),
        CombatArea {
            id: "area:Mixed".into(),
            display_name: "Mixed".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["e:DualStance".into(), "e:SafeMob".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Dungeon with 0-weight lethal enemy in wave 1 and a 0-count wave 2
    c.dungeons.insert(
        "d:Weighted".into(),
        Dungeon {
            id: "d:Weighted".into(),
            display_name: "Weighted Dungeon".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![
                DungeonWave {
                    enemies: vec![
                        DungeonWaveEnemy {
                            enemy_id: "e:SafeMob".into(),
                            weight: 10.0,
                        },
                        DungeonWaveEnemy {
                            enemy_id: "e:LethalZero".into(),
                            weight: 0.0,
                        },
                    ],
                    count: 1,
                },
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "e:LethalZero".into(),
                        weight: 1.0,
                    }],
                    count: 0,
                },
            ],
            rewards: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "i:SeedB".into(),
                    min_quantity: 5,
                    max_quantity: 5,
                }],
                ..Default::default()
            },
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Add a Thieving target + Quest to also verify NaN min_thieving_success_chance handling
    c.thieving_locations.insert(
        "loc:Market".into(),
        ThievingLocation {
            id: "loc:Market".into(),
            display_name: "Market".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "th:Vendor".into(),
        ThievingRecipe {
            id: "th:Vendor".into(),
            display_name: "Vendor".into(),
            icon: String::new(),
            category: "loc:Market".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            stages: 1,
            perception: 10.0,
            damage: 5,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "i:SeedA".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.quests.insert(
        "q:Thief".into(),
        Quest {
            id: "q:Thief".into(),
            display_name: "Thief Quest".into(),
            category: Some("MelvorBase:Act1".into()),
            description: None,
            step_count: 1,
            requirements: vec![],
            display_requirements: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t1".into(),
                    cost_items: vec![],
                    cost_currencies: vec![],
                    goals: vec![serde_json::json!({
                        "Type": "MelvorBase:ThievingPickpocketTarget",
                        "Data": { "Target": "th:Vendor", "MaxProgress": 5 }
                    })],
                    condition_goals: vec![],
                }],
            }],
            rewards: Default::default(),
            ignore_completion: false,
        },
    );

    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 30);
    profile.set_skill_level("MelvorBase:Attack", 30);
    profile.set_skill_level("MelvorBase:Strength", 30);
    profile.set_skill_level("MelvorBase:Thieving", 50);
    profile.shop_purchases.insert("sp:AE".into(), 1);
    profile.owned_pool.set_consumable_quantity("i:Bread", 100);
    let lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new("i:Bread", DepletionMode::Deplete)),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);

    let req = SeedFinderRequest {
        profile: profile.clone(),
        targets: vec![
            SeedTargetQty {
                item_id: "i:SeedA".into(),
                quantity: 10,
            },
            SeedTargetQty {
                item_id: "i:SeedB".into(),
                quantity: 10,
            },
        ],
        use_bank_stock: false,
        allow_shop_purchases: false,
        include_locked: false,
        min_thieving_success_chance: Some(f64::NAN),
    };
    let rep = plan_seed_finder(&c, &req, None, &SimJobToken::new()).expect("seed plan ok");
    assert!(
        rep.steps
            .iter()
            .all(|s| !s.activity_id.contains("e:DualStance")),
        "DualStance has lethal 2nd stance and must NOT be selected over safe sources: {:?}",
        rep.steps
    );
    let dungeon_step = rep
        .steps
        .iter()
        .find(|s| s.activity_id == "dungeon:d:Weighted")
        .expect("Weighted Dungeon should supply SeedB safely");
    assert!(
        dungeon_step.safety_warning.is_none(),
        "0-weight lethal enemy and 0-count wave must not mark dungeon lethal: {:?}",
        dungeon_step
    );
    assert!(rep.total_hours.is_finite() && rep.total_hours > 0.0);

    let qrep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: false,
            min_thieving_success_chance: Some(f64::NAN),
        },
        &SimJobToken::new(),
    )
    .expect("quest plan ok");
    let adv = &qrep.quests[0].thieving_advisories[0];
    assert!(adv.min_success_threshold.is_finite() && adv.min_success_threshold == 0.0);
}

#[test]
fn combat_lab_returns_cancelled_on_pre_and_mid_chunk_cancellation() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);
    c.attacks
        .insert("a:Weak".into(), mk_fixed_attack("a:Weak", 1));
    c.enemies.insert(
        "e:Tank".into(),
        Enemy {
            id: "e:Tank".into(),
            display_name: "Tank".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 50)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool {
                item_tables: vec![DropTable {
                    chance: 0.0,
                    table: vec![],
                }],
                ..Default::default()
            },
            attacks: vec![AttackChance {
                attack_id: "a:Weak".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 99);
    profile.set_skill_level("MelvorBase:Attack", 10);
    profile.set_skill_level("MelvorBase:Strength", 10);
    let runner = SimRunner::new(Arc::new(c), profile.clone());

    let token = SimJobToken::new();
    let cancel_token = token.clone();
    let handle = std::thread::spawn(move || {
        // Cancel while the single-chunk 16-trial, 240h Combat Lab job is running.
        std::thread::sleep(std::time::Duration::from_millis(2));
        cancel_token.cancel();
    });

    let req = CombatLabRequest {
        profile,
        target: CombatTarget::Enemy("e:Tank".into()),
        loadout_override: None,
        duration_hours: 240.0,
        trials: 16,
        seed: 42,
        progression_mode: mi2_sim::skills::ProgressionMode::FrozenSnapshot,
        fighting_slayer_task: false,
        slayer_master_id: None,
        time_weather: None,
    };
    let res = runner.run_combat_lab(&req, &token);
    handle.join().unwrap();
    assert!(
        matches!(res, Err(SimError::Cancelled)),
        "mid-chunk cancelled Combat Lab must return Err(Cancelled), never partial Ok: {res:?}"
    );
}

#[test]
fn r12_f6_sanitize_strips_illegal_potion_and_reconciles_illegal_weapon_stance() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);
    c.skills.insert(
        "MelvorBase:Herblore".into(),
        mk_skill("MelvorBase:Herblore", false),
    );
    c.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Weapon".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:CombatPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:CombatPotion".into(),
            display_name: "Combat Potion".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "MelvorBase:CombatPotion".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:LockedPotionSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:LockedPotionSlot".into(),
            display_name: "Locked Potion".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "MelvorBase:LockedPotionType".into(),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Herblore".into(),
                    level: 90,
                },
            }],
        },
    );

    let mut illegal_bow = mk_item("i:IllegalBow", 100);
    illegal_bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Ranged".into(),
                level: 50,
            },
        }],
        stats: CombatStatsBlock::default(),
        bonuses: None,
        consumes_on: vec![],
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
    });
    illegal_bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: None,
    });
    c.items.insert(illegal_bow.id.clone(), illegal_bow);

    let mut illegal_pot = mk_item("i:IllegalPot", 50);
    illegal_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:CombatPotion".into(),
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Herblore".into(),
                level: 50,
            },
        }],
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Combat".into(),
                    name: "PercentDamageDealt".into(),
                },
                value: 0.25,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![],
    });
    c.items.insert(illegal_pot.id.clone(), illegal_pot);

    let mut locked_slot_pot = mk_item("i:LockedSlotPot", 50);
    locked_slot_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:LockedPotionType".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Combat".into(),
                    name: "PercentDamageDealt".into(),
                },
                value: 0.25,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![],
    });
    c.items.insert(locked_slot_pot.id.clone(), locked_slot_pot);

    c.attacks
        .insert("a:Tap".into(), mk_fixed_attack("a:Tap", 1));
    c.enemies.insert(
        "e:Dummy".into(),
        Enemy {
            id: "e:Dummy".into(),
            display_name: "Dummy".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 20)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "a:Tap".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.combat_areas.insert(
        "area:Arena".into(),
        CombatArea {
            id: "area:Arena".into(),
            display_name: "Arena".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["e:Dummy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    // Case 1: illegal weapon (Ranged 50) + illegal potion (Herblore 50), include_consumables=false
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 20);
    profile.set_skill_level("MelvorBase:Attack", 20);
    profile.set_skill_level("MelvorBase:Strength", 20);
    profile.set_skill_level("MelvorBase:Ranged", 1);
    profile.set_skill_level("MelvorBase:Herblore", 1);
    profile.owned_pool.set_bank_quantity("i:IllegalBow", 1);
    profile
        .owned_pool
        .set_consumable_quantity("i:IllegalPot", 50);
    profile
        .owned_pool
        .set_consumable_quantity("i:LockedSlotPot", 50);

    let mut bad_lo = SkillLoadout::default();
    bad_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "i:IllegalBow".into());
    bad_lo.attack_stance = Some("MelvorBase:Accurate".into());
    bad_lo.potion = Some(ConsumableSlotConfig::new(
        "i:IllegalPot",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), bad_lo);

    let target = AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
        enemy_id: "e:Dummy".into(),
        area_id: "area:Arena".into(),
    });
    let res = auto_equip_best_owned(
        &c,
        &profile,
        &target,
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert!(
        !res.recommended_loadout
            .equipment
            .contains_key("MelvorBase:Weapon"),
        "illegal bow must be stripped"
    );
    assert_eq!(
        res.recommended_loadout.attack_stance.as_deref(),
        Some("MelvorBase:Stab"),
        "stripping illegal bow must reconcile stale Ranged stance to Melee"
    );
    assert!(
        res.recommended_loadout.potion.is_none(),
        "illegal baseline potion with unmet tb.requirements must be stripped even with include_consumables=false"
    );

    // Case 2: potion meets tb.requirements, but its matching toolbelt slot is locked
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .potion = Some(ConsumableSlotConfig::new(
        "i:LockedSlotPot",
        DepletionMode::Deplete,
    ));
    let res2 = auto_equip_best_owned(
        &c,
        &profile,
        &target,
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert!(
        res2.recommended_loadout.potion.is_none(),
        "baseline potion whose matching toolbelt slot is locked must be stripped"
    );
}

#[test]
fn r13_f4_seed_finder_shop_pack_preserves_fractional_ev_and_merges_duplicate_steps() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);
    for id in ["i:SeedA", "i:SeedB", "i:Junk"] {
        c.items.insert(id.into(), mk_item(id, 1));
    }
    let mut pack = mk_item("i:SeedPack", 10);
    pack.capabilities.openable = Some(OpenableCapability {
        always_drops: vec![],
        drop_table: vec![
            WeightedItemDrop {
                item_id: "i:SeedA".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 5.0,
            },
            WeightedItemDrop {
                item_id: "i:SeedB".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 3.0,
            },
            WeightedItemDrop {
                item_id: "i:Junk".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 2.0,
            },
        ],
        requirements: vec![],
    });
    c.items.insert(pack.id.clone(), pack);

    // Thieving source yielding SeedB at 1/hr (3600s interval, 100% drop) to test buy-limit LP handoff
    c.thieving_locations.insert(
        "tl:Garden".into(),
        ThievingLocation {
            id: "tl:Garden".into(),
            display_name: "Garden".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "th:Gardener".into(),
        ThievingRecipe {
            id: "th:Gardener".into(),
            display_name: "Gardener".into(),
            icon: String::new(),
            category: "tl:Garden".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            stages: 1,
            perception: 0.0,
            damage: 0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "i:SeedB".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.shop_purchases.insert(
        "sp:SeedPack".into(),
        ShopPurchase {
            id: "sp:SeedPack".into(),
            display_name: "Seed Pack".into(),
            description: None,
            icon: String::new(),
            subcategory: String::new(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 100,
                }],
            },
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "i:SeedPack".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            default_buy_limit: 0,
            allow_bulk_purchase: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 99);

    // Unlimited shop pack:
    // SeedA needs 1 (EV 0.5 -> 2 packs -> gives 1.0 A + 0.6 B; rem B = 0.4)
    // SeedB needs 0.4 (EV 0.3 -> 2 more packs -> total 4 packs, 400 GP, 1 merged shop step)
    let req = SeedFinderRequest {
        profile: profile.clone(),
        targets: vec![
            SeedTargetQty {
                item_id: "i:SeedA".into(),
                quantity: 1,
            },
            SeedTargetQty {
                item_id: "i:SeedB".into(),
                quantity: 1,
            },
        ],
        use_bank_stock: false,
        allow_shop_purchases: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let rep = plan_seed_finder(&c, &req, None, &SimJobToken::new()).expect("seed plan ok");
    let shop_steps: Vec<_> = rep
        .steps
        .iter()
        .filter(|s| s.activity_id == "shop:sp:SeedPack")
        .collect();
    assert_eq!(
        shop_steps.len(),
        1,
        "repeated purchases of same shop pack must merge into one step, got: {:?}",
        rep.steps
    );
    assert_eq!(
        shop_steps[0].shop_purchases_count, 4,
        "expected 4 packs (2 + 2), not 6 from floor() truncation"
    );
    assert!((shop_steps[0].shop_gp_cost - 400.0).abs() < 1e-6);
    assert!((rep.total_shop_gp_cost - 400.0).abs() < 1e-6);
    let yield_a = shop_steps[0]
        .yields
        .iter()
        .find(|y| y.item_id == "i:SeedA")
        .expect("SeedA yield");
    let yield_b = shop_steps[0]
        .yields
        .iter()
        .find(|y| y.item_id == "i:SeedB")
        .expect("SeedB yield");
    assert!((yield_a.expected_quantity - 2.0).abs() < 1e-6);
    assert!((yield_b.expected_quantity - 1.2).abs() < 1e-6);

    // Buy-limited pack (limit = 2): LP must only farm the remaining 0.4 SeedB (~0.4h, not 1.0h!)
    c.shop_purchases
        .get_mut("sp:SeedPack")
        .unwrap()
        .default_buy_limit = 2;
    let rep_lim = plan_seed_finder(&c, &req, None, &SimJobToken::new()).expect("limited plan ok");
    let farm_step = rep_lim
        .steps
        .iter()
        .find(|s| !s.is_shop_purchase)
        .expect("LP mining step for remaining 0.4 SeedB");
    assert!(
        (farm_step.hours - 0.4).abs() < 0.05,
        "LP should farm only remaining 0.4 SeedB (~0.4h), got {}h",
        farm_step.hours
    );
}

#[test]
fn r13_f5_quest_status_enforces_display_requirements_and_visual_required_conditions() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);

    c.quests.insert(
        "q:Prereq".into(),
        Quest {
            id: "q:Prereq".into(),
            display_name: "Prereq Quest".into(),
            category: Some("MelvorBase:Act1".into()),
            description: None,
            step_count: 1,
            requirements: vec![],
            display_requirements: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![],
            }],
            rewards: Default::default(),
            ignore_completion: false,
        },
    );
    c.quests.insert(
        "q:DisplayLocked".into(),
        Quest {
            id: "q:DisplayLocked".into(),
            display_name: "Display Locked Quest".into(),
            category: Some("MelvorBase:Act1".into()),
            description: None,
            step_count: 1,
            requirements: vec![],
            display_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ShopPurchase {
                    purchase_id: "sp:DemoGate".into(),
                    amount: 1,
                },
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![],
            }],
            rewards: Default::default(),
            ignore_completion: false,
        },
    );
    c.quests.insert(
        "q:VisualQuestLocked".into(),
        Quest {
            id: "q:VisualQuestLocked".into(),
            display_name: "Visual Prereq Quest".into(),
            category: Some("MelvorBase:Act1".into()),
            description: None,
            step_count: 1,
            requirements: vec![],
            display_requirements: vec![],
            visual_required: QuestVisualRequirements {
                conditions: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::QuestComplete {
                        quest_id: "q:Prereq".into(),
                    },
                }],
                custom_conditions: vec![],
            },
            visual_recommended: Default::default(),
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![],
            }],
            rewards: Default::default(),
            ignore_completion: false,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    let rep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: profile.clone(),
            use_bank_stock: false,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest plan ok");

    let q_disp = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:DisplayLocked")
        .unwrap();
    let q_vis = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:VisualQuestLocked")
        .unwrap();
    assert_eq!(
        q_disp.status,
        QuestStatus::Locked,
        "unmet display_requirements must lock quest status"
    );
    assert!(!q_disp.ready_to_start);
    assert_eq!(
        q_vis.status,
        QuestStatus::Locked,
        "unmet visual_required QuestComplete must lock quest status"
    );
    assert!(!q_vis.ready_to_start);
    assert!(
        q_vis
            .unmet_prerequisites
            .iter()
            .any(|p| p == "Prereq Quest")
    );
    assert_eq!(
        rep.available_quests, 1,
        "only q:Prereq should be counted as available"
    );

    // Unlock both gates and confirm both become Available and ready_to_start
    profile.shop_purchases.insert("sp:DemoGate".into(), 1);
    profile.completed_quests.insert("q:Prereq".into());
    let rep2 = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: false,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest plan 2 ok");
    let q_disp2 = rep2
        .quests
        .iter()
        .find(|q| q.quest_id == "q:DisplayLocked")
        .unwrap();
    let q_vis2 = rep2
        .quests
        .iter()
        .find(|q| q.quest_id == "q:VisualQuestLocked")
        .unwrap();
    assert_eq!(q_disp2.status, QuestStatus::Available);
    assert!(q_disp2.ready_to_start);
    assert_eq!(q_vis2.status, QuestStatus::Available);
    assert!(q_vis2.ready_to_start);
}

#[test]
fn r13_f6_zero_dps_and_unattackable_quest_combat_flags_timing_incomplete() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);

    let mut bow = mk_item("i:Bow", 100);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: None,
        consumes_on: vec![],
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
    });
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: Some("MelvorBase:Arrow".into()),
    });
    c.items.insert(bow.id.clone(), bow);

    let mut arrow = mk_item("i:Arrow", 1);
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".into(),
        occupies_slots: vec!["MelvorBase:Ammo".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: None,
        consumes_on: vec![],
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: Some("MelvorBase:Arrow".into()),
    });
    c.items.insert(arrow.id.clone(), arrow);

    c.attacks
        .insert("a:Hit2".into(), mk_fixed_attack("a:Hit2", 2));
    c.enemies.insert(
        "e:Goblin".into(),
        Enemy {
            id: "e:Goblin".into(),
            display_name: "Goblin".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "a:Hit2".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.combat_areas.insert(
        "area:Field".into(),
        CombatArea {
            id: "area:Field".into(),
            display_name: "Field".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["e:Goblin".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.dungeons.insert(
        "d:Cave".into(),
        Dungeon {
            id: "d:Cave".into(),
            display_name: "Goblin Cave".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "e:Goblin".into(),
                    weight: 1.0,
                }],
                count: 1,
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.quests.insert(
        "q:KillGoblin".into(),
        Quest {
            id: "q:KillGoblin".into(),
            display_name: "Kill Goblin".into(),
            category: Some("MelvorBase:Act1".into()),
            description: None,
            step_count: 1,
            requirements: vec![],
            display_requirements: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t1".into(),
                    cost_items: vec![],
                    cost_currencies: vec![],
                    goals: vec![serde_json::json!({
                        "Type": "MelvorBase:CombatKillEnemy",
                        "Data": { "Enemy": "e:Goblin", "MaxProgress": 5 }
                    })],
                    condition_goals: vec![],
                }],
            }],
            rewards: Default::default(),
            ignore_completion: false,
        },
    );
    c.quests.insert(
        "q:ClearCave".into(),
        Quest {
            id: "q:ClearCave".into(),
            display_name: "Clear Cave".into(),
            category: Some("MelvorBase:Act1".into()),
            description: None,
            step_count: 1,
            requirements: vec![],
            display_requirements: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t1".into(),
                    cost_items: vec![],
                    cost_currencies: vec![],
                    goals: vec![serde_json::json!({
                        "Type": "MelvorBase:CompleteDungeon",
                        "Data": { "Dungeon": "d:Cave", "MaxProgress": 1 }
                    })],
                    condition_goals: vec![],
                }],
            }],
            rewards: Default::default(),
            ignore_completion: false,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    // Bow equipped with NO arrows: cannot attack -> 0.0 kill_time_s, timing_incomplete=true, ready_to_start=false
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 30);
    profile.set_skill_level("MelvorBase:Ranged", 30);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "i:Bow".into());
    lo.attack_stance = Some("MelvorBase:Accurate".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);

    let rep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: profile.clone(),
            use_bank_stock: false,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest plan ok");
    for qid in ["q:KillGoblin", "q:ClearCave"] {
        let q = rep.quests.iter().find(|q| q.quest_id == qid).unwrap();
        assert!(
            q.timing_incomplete,
            "{qid} with Bow + 0 arrows must set timing_incomplete=true"
        );
        assert!(
            !q.ready_to_start,
            "{qid} with Bow + 0 arrows must NOT be ready_to_start"
        );
        assert_eq!(q.execution_hours, 0.0, "{qid} must not fabricate ETA hours");
        let adv = &q.combat_advisories[0];
        assert_eq!(adv.estimated_kill_time_s, 0.0);
        assert_eq!(adv.estimated_total_hours, 0.0);
        assert!(!adv.safe_in_current_gear);
    }

    // Equip arrows with stock -> both become attackable, priced, and ready_to_start
    profile.owned_pool.set_consumable_quantity("i:Arrow", 500);
    let lo_mut = profile.skill_loadouts.get_mut("MelvorBase:Combat").unwrap();
    lo_mut
        .equipment
        .insert("MelvorBase:Ammo".into(), "i:Arrow".into());
    lo_mut.ammo = Some(ConsumableSlotConfig::new("i:Arrow", DepletionMode::Deplete));

    let rep_ok = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: false,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest plan with ammo ok");
    for qid in ["q:KillGoblin", "q:ClearCave"] {
        let q = rep_ok.quests.iter().find(|q| q.quest_id == qid).unwrap();
        assert!(
            !q.timing_incomplete,
            "{qid} with Bow + arrows should have complete timing"
        );
        assert!(q.ready_to_start);
        assert!(q.execution_hours > 0.0);
    }
}

#[test]
fn r13_f7_schedule_combat_block_propagates_pass_b_inherent_lethal_hit() {
    let mut c = GameCatalog::default();
    add_standard_combat_basics(&mut c);

    let mut bow = mk_item("i:Bow", 100);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: None,
        consumes_on: vec![],
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
    });
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: Some("MelvorBase:Arrow".into()),
    });
    c.items.insert(bow.id.clone(), bow);

    let mut arrow = mk_item("i:Arrow", 1);
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".into(),
        occupies_slots: vec!["MelvorBase:Ammo".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: None,
        consumes_on: vec![],
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: Some("MelvorBase:Arrow".into()),
    });
    c.items.insert(arrow.id.clone(), arrow);

    c.attacks
        .insert("a:Tickle".into(), mk_fixed_attack("a:Tickle", 1));
    c.attacks
        .insert("a:Nuke".into(), mk_fixed_attack("a:Nuke", 500));

    // Wave 1: tanky harmless guard so 1 arrow runs out on Wave 1 before reaching Wave 2.
    c.enemies.insert(
        "e:WeakGuard".into(),
        Enemy {
            id: "e:WeakGuard".into(),
            display_name: "Weak Guard".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 50)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 3000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "a:Tickle".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    // Wave 2: one-shot lethal boss (500 dmg vs 200 player max HP).
    c.enemies.insert(
        "e:LethalBoss".into(),
        Enemy {
            id: "e:LethalBoss".into(),
            display_name: "Lethal Boss".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "a:Nuke".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.dungeons.insert(
        "d:TwoWave".into(),
        Dungeon {
            id: "d:TwoWave".into(),
            display_name: "Two Wave Dungeon".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "e:WeakGuard".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "e:LethalBoss".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
            ],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 20);
    profile.set_skill_level("MelvorBase:Ranged", 30);
    // Only 1 arrow in bank: Pass A stalls on Wave 1 (CannotAttackDepleted, 0 deaths, no Pass-A lethal hit),
    // while Pass B (infinite ammo) reaches Wave 2 LethalBoss and triggers inherent_lethal_oneshot_warning!
    profile.owned_pool.set_consumable_quantity("i:Arrow", 1);

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "i:Bow".into());
    lo.equipment
        .insert("MelvorBase:Ammo".into(), "i:Arrow".into());
    lo.attack_stance = Some("MelvorBase:Accurate".into());
    lo.ammo = Some(ConsumableSlotConfig::new("i:Arrow", DepletionMode::Deplete));

    let schedule = AfkSchedule::SingleWindow {
        hours: 1.0,
        offline_cap_hours: None,
    };
    let step = ScheduleStepCandidate {
        node_path_key: "dungeon:d:TwoWave".into(),
        item_id: String::new(),
        activity_label: "Two Wave Dungeon".into(),
        target: ChainTarget::Combat(CombatTarget::Dungeon("d:TwoWave".into())),
        loadout: lo,
        is_input_bounded: true,
    };

    let eval = evaluate_afk_schedule_plan(
        &c,
        &profile,
        &schedule,
        &[step],
        Some("MelvorBase:Ranged"),
        4,
        42,
        None,
        &SimJobToken::new(),
    )
    .expect("schedule eval ok");
    let block = &eval.blocks[0];
    assert_eq!(
        block.death_probability, 0.0,
        "Pass A should deplete 1 arrow on Wave 1 without dying"
    );
    assert!(
        block
            .warnings
            .iter()
            .any(|w| w.to_lowercase().contains("lethal")),
        "Pass B should emit lethal warning: {:?}",
        block.warnings
    );
    assert!(
        block.lethal_hit,
        "Pass B inherent_lethal_oneshot_warning must propagate to block.lethal_hit"
    );
}
