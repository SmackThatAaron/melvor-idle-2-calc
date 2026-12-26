//! W3 Audit Hardening Regression Suite (Mastery, Planner, Guide, Runner, Schedule).
//!
//! Covers every H3 fix strictly via public `mi2-sim` APIs without modifying production visibility.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::{
    ArtisanRecipe, AttackStance, ChanceItemQty, CombatArea, CombatStatsBlock, CombatStyle,
    ComponentModifier, CookingRecipe, CostBundle, Currency, CurrencyQty, DropPool, Enemy,
    EnemyStanceWeight, EquipmentCapability, EquipmentSetBonus, EquipmentSetBonusTier,
    EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe, FiremakingRecipe, FoodCapability,
    GameCatalog, GrainMill, GrainMillRecipe, Item, ItemCapabilities, ItemQty, LevelRatio,
    MagicSpell, MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask, MiningRecipe,
    ModifierBundle, ShopProvides, ShopPurchase, Skill, SpellBook, StatKey, ThievingLocation,
    ThievingRecipe, ToolbeltCapability, ToolbeltSlot, WeaponCapability, WeaponType,
    WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::planner::guide::matrix::build_activity_matrix;
use mi2_sim::planner::guide::plan_guide;
use mi2_sim::planner::{Goal, PlannerRequest};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner};
use mi2_sim::skills::{SkillActionTarget, standard_xp_for_level};
use serde_json::json;

const GOLD: &str = "MelvorBase:GoldPieces";
const LEGACY_GP: &str = "MelvorBase:GP";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const MINING: &str = "MelvorBase:Mining";
const SMITHING: &str = "MelvorBase:Smithing";
const COOKING: &str = "MelvorBase:Cooking";
const FIREMAKING: &str = "MelvorBase:Firemaking";
const THIEVING: &str = "MelvorBase:Thieving";
const FARMING: &str = "MelvorBase:Farming";
const MAGIC: &str = "MelvorBase:Magic";
const HITPOINTS: &str = "MelvorBase:Hitpoints";
const DEFENCE: &str = "MelvorBase:Defence";
const COMBAT: &str = "MelvorBase:Combat";

fn add_gp_currency(catalog: &mut GameCatalog) {
    catalog.currencies.insert(
        GOLD.into(),
        Currency {
            id: GOLD.into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
}

fn add_skill(catalog: &mut GameCatalog, id: &str, name: &str, is_combat: bool) {
    catalog.skills.insert(
        id.into(),
        Skill {
            id: id.into(),
            display_name: name.into(),
            icon: String::new(),
            category: is_combat.then(|| COMBAT.into()),
            is_combat,
            requirements: vec![],
        },
    );
}

fn simple_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GOLD.into(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn add_woodcutting_recipe(
    catalog: &mut GameCatalog,
    id: &str,
    name: &str,
    product_id: &str,
    base_xp: f64,
    base_interval_ms: f64,
    random_per_cut: Vec<ChanceItemQty>,
) {
    catalog.woodcutting_recipes.insert(
        id.into(),
        WoodcuttingRecipe {
            id: id.into(),
            display_name: name.into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: base_xp,
            base_interval: base_interval_ms,
            product: ItemQty {
                item_id: product_id.into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: random_per_cut,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
}

fn add_mining_recipe(
    catalog: &mut GameCatalog,
    id: &str,
    name: &str,
    product_id: &str,
    base_xp: f64,
    base_interval_ms: f64,
) {
    catalog.mining_recipes.insert(
        id.into(),
        MiningRecipe {
            id: id.into(),
            display_name: name.into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: base_xp,
            base_interval: base_interval_ms,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: product_id.into(),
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
}

fn build_magic_combat_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    add_gp_currency(&mut catalog);
    add_skill(&mut catalog, MAGIC, "Magic", true);
    add_skill(&mut catalog, HITPOINTS, "Hitpoints", true);
    add_skill(&mut catalog, DEFENCE, "Defence", true);

    catalog.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Weapon".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.equipment_slots.insert(
        "MelvorBase:Helmet".into(),
        EquipmentSlot {
            id: "MelvorBase:Helmet".into(),
            display_name: "Helmet".into(),
            fits_type: "MelvorBase:Helmet".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.equipment_slots.insert(
        "MelvorBase:Platebody".into(),
        EquipmentSlot {
            id: "MelvorBase:Platebody".into(),
            display_name: "Platebody".into(),
            fits_type: "MelvorBase:Platebody".into(),
            unlock_requirements: vec![],
        },
    );

    catalog.combat_styles.insert(
        MAGIC.into(),
        CombatStyle {
            id: MAGIC.into(),
            display_name: "Magic".into(),
            icon: String::new(),
            max_hitpoints_level: HITPOINTS.into(),
            max_ward_stat: "MelvorBase:MaxWard".into(),
            armour_stat: "MelvorBase:Armour".into(),
            lifesteal_stat: "MelvorBase:Lifesteal".into(),
            attack_interval_stat: "MelvorBase:AttackInterval".into(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: MAGIC.into(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: DEFENCE.into(),
                ratio: 1.0,
            }],
            max_hit_formula: None,
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: MAGIC.into(),
                    ratio: 0.4875,
                },
                LevelRatio {
                    level_id: DEFENCE.into(),
                    ratio: 0.25,
                },
            ],
            uses_spells: true,
        },
    );
    catalog.combat_styles.insert(
        "MelvorBase:Melee".into(),
        CombatStyle {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            icon: String::new(),
            max_hitpoints_level: HITPOINTS.into(),
            max_ward_stat: "MelvorBase:MaxWard".into(),
            armour_stat: "MelvorBase:Armour".into(),
            lifesteal_stat: "MelvorBase:Lifesteal".into(),
            attack_interval_stat: "MelvorBase:AttackInterval".into(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: DEFENCE.into(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: DEFENCE.into(),
                ratio: 1.0,
            }],
            max_hit_formula: None,
            combat_level_ratios: vec![LevelRatio {
                level_id: DEFENCE.into(),
                ratio: 0.25,
            }],
            uses_spells: false,
        },
    );

    catalog.attack_stances.insert(
        "MelvorBase:MagicStance".into(),
        AttackStance {
            id: "MelvorBase:MagicStance".into(),
            display_name: "Magic".into(),
            icon: String::new(),
            combat_style: MAGIC.into(),
            evasion_stat: "MelvorBase:MagicEvasion".into(),
            accuracy_stat: "MelvorBase:MagicAccuracy".into(),
            experience_gain: vec![mi2_data::DamageExperienceGain {
                skill_id: MAGIC.into(),
                experience_per_damage: 4.0,
            }],
            bonuses: None,
        },
    );
    catalog.attack_stances.insert(
        "MelvorBase:Stab".into(),
        AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:MeleeEvasion".into(),
            accuracy_stat: "MelvorBase:MeleeAccuracy".into(),
            experience_gain: vec![],
            bonuses: None,
        },
    );

    catalog.weapon_types.insert(
        "MelvorBase:Wand".into(),
        WeaponType {
            id: "MelvorBase:Wand".into(),
            display_name: "Wand".into(),
            stances: vec!["MelvorBase:MagicStance".into()],
        },
    );
    catalog.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );

    let mut wand = simple_item("MelvorBase:TestWand", "Test Wand", 10);
    wand.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".into(), 2400.0),
                ("MelvorBase:MagicAccuracy".into(), 5000.0),
            ]),
            ..Default::default()
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    wand.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Wand".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec!["MelvorBase:Air".into()],
        required_ammo_type: None,
    });
    catalog.items.insert(wand.id.clone(), wand);

    catalog.spell_books.insert(
        "MelvorBase:StandardBook".into(),
        SpellBook {
            id: "MelvorBase:StandardBook".into(),
            display_name: "Standard".into(),
            icon: String::new(),
            requirements: vec![],
        },
    );

    // Deliberately name the strong spell alphabetically BEFORE the weak spell so tie-breaking on
    // `id` alone would choose `Z_WeakBolt` if `MelvorBase:SpellMaxHit` were not read.
    catalog.magic_spells.insert(
        "MelvorBase:A_StrongBlast".into(),
        MagicSpell {
            id: "MelvorBase:A_StrongBlast".into(),
            display_name: "Strong Blast".into(),
            icon: String::new(),
            book: "MelvorBase:StandardBook".into(),
            element: "MelvorBase:Air".into(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:SpellMaxHit".into(), 80.0)]),
                ..Default::default()
            },
            rune_costs: vec![],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    catalog.magic_spells.insert(
        "MelvorBase:Z_WeakBolt".into(),
        MagicSpell {
            id: "MelvorBase:Z_WeakBolt".into(),
            display_name: "Weak Bolt".into(),
            icon: String::new(),
            book: "MelvorBase:StandardBook".into(),
            element: "MelvorBase:Air".into(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:SpellMaxHit".into(), 5.0)]),
                ..Default::default()
            },
            rune_costs: vec![],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );

    catalog.enemies.insert(
        "MelvorBase:TargetDummy".into(),
        Enemy {
            id: "MelvorBase:TargetDummy".into(),
            display_name: "Target Dummy".into(),
            icon: String::new(),
            levels: BTreeMap::from([(HITPOINTS.into(), 5), (DEFENCE.into(), 1)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 4000.0)]),
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: Some("MelvorBase:Neutral".into()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    catalog.combat_areas.insert(
        "MelvorBase:TrainingYard".into(),
        CombatArea {
            id: "MelvorBase:TrainingYard".into(),
            display_name: "Training Yard".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:TargetDummy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    catalog
}

/// H3-1: `mastery/gear.rs` picks the highest `MelvorBase:SpellMaxHit` spell instead of defaulting
/// to `0.0` and falling back to lexicographical ID order.
#[test]
fn mastery_gear_selects_highest_spell_max_hit() {
    let mut catalog = build_magic_combat_catalog();
    catalog.mastery_guild_categories.insert(
        "MelvorBase:MagicEasy".into(),
        MasteryGuildCategory {
            id: "MelvorBase:MagicEasy".into(),
            display_name: "Easy".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:MagicRank1".into(),
        MasteryGuildRank {
            id: "MelvorBase:MagicRank1".into(),
            skill_id: Some(MAGIC.into()),
            display_name: "Apprentice".into(),
            point_percent_required: 0.5,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:MagicDefeatDummies".into(),
        MasteryGuildTask {
            id: "MelvorBase:MagicDefeatDummies".into(),
            skill_id: Some(MAGIC.into()),
            category: "MelvorBase:MagicEasy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": {
                    "Enemy": "MelvorBase:TargetDummy",
                    "MaxProgress": 10.0
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MAGIC, 50, standard_xp_for_level(50));
    profile.set_skill_progress(HITPOINTS, 50, standard_xp_for_level(50));
    profile.set_skill_progress(DEFENCE, 50, standard_xp_for_level(50));
    profile.owned_pool.mark_owned("MelvorBase:TestWand");
    // Baseline loadout leaves weapon unequipped and spell unset so `gear::alternatives`
    // synthesizes the Magic loadout and chooses the highest `SpellMaxHit` spell.

    let req = MasteryRushRequest {
        profile,
        skill_id: MAGIC.into(),
        target_rank_id: Some("MelvorBase:MagicRank1".into()),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };

    let report =
        plan_mastery_rush(&catalog, &req, None, &SimJobToken::new()).expect("mastery rush");
    assert!(report.can_reach_target, "Magic rank must be reachable");
    let step = report
        .recommended_steps
        .first()
        .expect("recommended Magic step");
    assert_eq!(step.status, MasteryTaskStatus::Ready);
    let combined = format!(
        "{} | {}",
        step.best_activity_name.as_deref().unwrap_or(""),
        step.detail
    );
    assert!(
        combined.contains("Strong Blast") && !combined.contains("Weak Bolt"),
        "expected SpellMaxHit selection to choose `Strong Blast` over `Weak Bolt`, got: {combined}"
    );
}

/// H3-2: `infer_modifier_skills` in `planner/guide/unlocks.rs` discovers Bonfire, GrainMill,
/// and Wizard EquipmentSetBonus upgrades while ignoring `Placeholder:Placeholder` context entities.
#[test]
fn infer_modifier_skills_discovers_bonfire_grain_mill_and_wizard_set_ignoring_placeholder() {
    // Part A: FiremakingBonfire + Placeholder:Placeholder Experience modifier in a free shop unlock.
    {
        let mut catalog = GameCatalog::default();
        add_gp_currency(&mut catalog);
        add_skill(&mut catalog, FIREMAKING, "Firemaking", false);
        catalog.items.insert(
            "MelvorBase:Log".into(),
            simple_item("MelvorBase:Log", "Log", 1),
        );
        catalog.firemaking_recipes.insert(
            "MelvorBase:BurnLog".into(),
            FiremakingRecipe {
                id: "MelvorBase:BurnLog".into(),
                display_name: "Burn Log".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 3000.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:Log".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![],
                currency_reward: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.shop_purchases.insert(
            "MelvorBase:BonfireMasteryShop".into(),
            ShopPurchase {
                id: "MelvorBase:BonfireMasteryShop".into(),
                display_name: "Bonfire Focus".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![],
                    currencies: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:FiremakingBonfire".into(),
                                    name: "FlatBonfireUnlocked".into(),
                                },
                                value: 1.0,
                                local_context: Some(json!({
                                    "Component": { "Entity": "Placeholder:Placeholder" }
                                })),
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:Experience".into(),
                                    name: "PercentXPGained".into(),
                                },
                                value: 1.0,
                                local_context: Some(json!({
                                    "Component": { "Entity": "Placeholder:Placeholder" }
                                })),
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                        ],
                        combat_effect: vec![],
                    }),
                },
                costs: CostBundle::default(),
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("MelvorBase:Log", 500);

        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(FIREMAKING.into(), 15)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 4,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("firemaking guide");
        let guide = report.guide.expect("guide report");
        assert!(
            guide
                .unlock_summary
                .iter()
                .any(|u| u.id.contains("BonfireMasteryShop")),
            "Bonfire + Placeholder:Placeholder shop bonus must be discovered and selected; got {:?}",
            guide
                .unlock_summary
                .iter()
                .map(|u| &u.id)
                .collect::<Vec<_>>()
        );
    }

    // Part B: GrainMill shop bonus (`MelvorBase:GrainMill`) discovered for Farming target
    // when paired with an active Cooking Flour consumer and unlocked Farming plot.
    {
        let mut catalog = GameCatalog::default();
        add_gp_currency(&mut catalog);
        add_skill(&mut catalog, FARMING, "Farming", false);
        add_skill(&mut catalog, COOKING, "Cooking", false);
        catalog.items.insert(
            "MelvorBase:Wheat".into(),
            simple_item("MelvorBase:Wheat", "Wheat", 1),
        );
        catalog.items.insert(
            "MelvorBase:Flour".into(),
            simple_item("MelvorBase:Flour", "Flour", 1),
        );
        catalog.items.insert(
            "MelvorBase:Bread".into(),
            simple_item("MelvorBase:Bread", "Bread", 1),
        );
        catalog.farming_categories.insert(
            "MelvorBase:Allotments".into(),
            FarmingCategory {
                id: "MelvorBase:Allotments".into(),
                display_name: "Allotments".into(),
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
        catalog.farming_plots.insert(
            "MelvorBase:Plot1".into(),
            FarmingPlot {
                id: "MelvorBase:Plot1".into(),
                display_name: "Plot 1".into(),
                category: "MelvorBase:Allotments".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "MelvorBase:GrowWheat".into(),
            FarmingRecipe {
                id: "MelvorBase:GrowWheat".into(),
                display_name: "Grow Wheat".into(),
                icon: String::new(),
                category: "MelvorBase:Allotments".into(),
                base_experience: 100.0,
                base_interval: 3_600_000.0,
                product: ItemQty {
                    item_id: "MelvorBase:Wheat".into(),
                    quantity: 20,
                },
                ingredients: CostBundle::default(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.cooking_recipes.insert(
            "MelvorBase:BakeBread".into(),
            CookingRecipe {
                id: "MelvorBase:BakeBread".into(),
                display_name: "Bake Bread".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 3_000.0,
                difficulty: 0.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:Flour".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "MelvorBase:Bread".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.grain_mills.insert(
            "MelvorBase:Mill1".into(),
            GrainMill {
                id: "MelvorBase:Mill1".into(),
                display_name: "Mill".into(),
                icon: String::new(),
                storage_items: vec!["MelvorBase:Wheat".into()],
                requirements: vec![],
            },
        );
        catalog.grain_mill_recipes.insert(
            "MelvorBase:GrindFlour".into(),
            GrainMillRecipe {
                id: "MelvorBase:GrindFlour".into(),
                display_name: "Grind Flour".into(),
                icon: String::new(),
                category: None,
                base_experience: 100.0,
                product: ItemQty {
                    item_id: "MelvorBase:Flour".into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:Wheat".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.shop_purchases.insert(
            "MelvorBase:MillSpeedUpgrade".into(),
            ShopPurchase {
                id: "MelvorBase:MillSpeedUpgrade".into(),
                display_name: "Millstones".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![],
                    currencies: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:GrainMill".into(),
                                name: "PercentProductQuantity".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: vec![],
                    }),
                },
                costs: CostBundle::default(),
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Wheat", 500);
        profile
            .farming
            .unlocked_plots
            .insert("MelvorBase:Plot1".into());
        profile.farming.plot_assignments.insert(
            "MelvorBase:Plot1".into(),
            mi2_data::profile::FarmingPlotAssignment {
                auto_harvest: true,
                auto_plant: true,
                ..Default::default()
            },
        );

        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(FARMING.into(), 2), (COOKING.into(), 10)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 4,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("grain mill guide");
        let guide = report.guide.expect("grain mill guide report");
        let fastest = guide.fastest.expect("grain mill fastest strategy");
        assert!(
            fastest
                .route
                .final_levels
                .get(FARMING)
                .copied()
                .unwrap_or(1)
                >= 2,
            "GrainMill guide must complete Farming Lv 2 cleanly; got {:?}",
            fastest.route.final_levels
        );
        assert!(
            fastest
                .route
                .final_levels
                .get(COOKING)
                .copied()
                .unwrap_or(1)
                >= 10,
            "GrainMill guide must complete Cooking Lv 10 cleanly; got {:?}",
            fastest.route.final_levels
        );
        assert!(
            guide
                .unlock_summary
                .iter()
                .any(|u| u.id.contains("MillSpeedUpgrade")),
            "MillSpeedUpgrade shop bonus must be discovered and selected via GrainMill -> Farming; got {:?}",
            guide
                .unlock_summary
                .iter()
                .map(|u| &u.id)
                .collect::<Vec<_>>()
        );
    }

    // Part B2 (R1-B-4 / R2-B-3): GrainMill upgrade is STILL discovered when >=2 distinct passive
    // Farming crop columns (`Allotments` + `Herbs`, each with 2 plots) genuinely allocate more
    // `slot_hours` than the single-slot `GrindFlour` mill.
    {
        let mut catalog = GameCatalog::default();
        add_gp_currency(&mut catalog);
        add_skill(&mut catalog, FARMING, "Farming", false);
        add_skill(&mut catalog, COOKING, "Cooking", false);
        for (id, name) in [
            ("MelvorBase:Wheat", "Wheat"),
            ("MelvorBase:Flour", "Flour"),
            ("MelvorBase:Bread", "Bread"),
            ("MelvorBase:Carrot", "Carrot"),
            ("MelvorBase:Potato", "Potato"),
        ] {
            catalog.items.insert(id.into(), simple_item(id, name, 1));
        }
        for (cat_id, name) in [
            ("MelvorBase:Allotments", "Allotments"),
            ("MelvorBase:Herbs", "Herbs"),
        ] {
            catalog.farming_categories.insert(
                cat_id.into(),
                FarmingCategory {
                    id: cat_id.into(),
                    display_name: name.into(),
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
        }
        for (plot_id, cat_id) in [
            ("MelvorBase:PlotA1", "MelvorBase:Allotments"),
            ("MelvorBase:PlotA2", "MelvorBase:Allotments"),
            ("MelvorBase:PlotH1", "MelvorBase:Herbs"),
            ("MelvorBase:PlotH2", "MelvorBase:Herbs"),
        ] {
            catalog.farming_plots.insert(
                plot_id.into(),
                FarmingPlot {
                    id: plot_id.into(),
                    display_name: plot_id.into(),
                    category: cat_id.into(),
                    costs: CostBundle::default(),
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        for (rid, cat_id, prod_id, xp, interval_ms, qty) in [
            (
                "MelvorBase:GrowCarrot",
                "MelvorBase:Allotments",
                "MelvorBase:Carrot",
                300.0,
                3_600_000.0,
                10,
            ),
            (
                "MelvorBase:GrowPotato",
                "MelvorBase:Herbs",
                "MelvorBase:Potato",
                300.0,
                3_600_000.0,
                10,
            ),
        ] {
            catalog.farming_recipes.insert(
                rid.into(),
                FarmingRecipe {
                    id: rid.into(),
                    display_name: rid.into(),
                    icon: String::new(),
                    category: cat_id.into(),
                    base_experience: xp,
                    base_interval: interval_ms,
                    product: ItemQty {
                        item_id: prod_id.into(),
                        quantity: qty,
                    },
                    ingredients: CostBundle::default(),
                    disease_value_adjuster: 0.0,
                    pest_value_adjuster: 0.0,
                    automation_costs: CostBundle::default(),
                    automation_requirements: vec![],
                    free_auto_watering_requirements: vec![],
                    regrows: 0,
                    regrow_interval: 0.0,
                    grown_interval: 0.0,
                    bonuses_when_grown: None,
                    can_water: Some(false),
                    can_compost: Some(false),
                    attracts_disease: Some(false),
                    attracts_pests: Some(false),
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        catalog.cooking_recipes.insert(
            "MelvorBase:BakeBread".into(),
            CookingRecipe {
                id: "MelvorBase:BakeBread".into(),
                display_name: "Bake Bread".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 3_000.0,
                difficulty: 0.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:Flour".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "MelvorBase:Bread".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.grain_mills.insert(
            "MelvorBase:Mill1".into(),
            GrainMill {
                id: "MelvorBase:Mill1".into(),
                display_name: "Mill".into(),
                icon: String::new(),
                storage_items: vec!["MelvorBase:Wheat".into()],
                requirements: vec![],
            },
        );
        catalog.grain_mill_recipes.insert(
            "MelvorBase:GrindFlour".into(),
            GrainMillRecipe {
                id: "MelvorBase:GrindFlour".into(),
                display_name: "Grind Flour".into(),
                icon: String::new(),
                category: None,
                base_experience: 5.0,
                product: ItemQty {
                    item_id: "MelvorBase:Flour".into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:Wheat".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.shop_purchases.insert(
            "MelvorBase:MillSpeedUpgrade".into(),
            ShopPurchase {
                id: "MelvorBase:MillSpeedUpgrade".into(),
                display_name: "Millstones".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![],
                    currencies: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:GrainMill".into(),
                                name: "PercentProductQuantity".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: vec![],
                    }),
                },
                costs: CostBundle::default(),
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Wheat", 500);
        for plot_id in [
            "MelvorBase:PlotA1",
            "MelvorBase:PlotA2",
            "MelvorBase:PlotH1",
            "MelvorBase:PlotH2",
        ] {
            profile.farming.unlocked_plots.insert(plot_id.into());
            profile.farming.plot_assignments.insert(
                plot_id.into(),
                mi2_data::profile::FarmingPlotAssignment {
                    auto_harvest: true,
                    auto_plant: true,
                    ..Default::default()
                },
            );
        }

        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(FARMING.into(), 20), (COOKING.into(), 6)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 4,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("multi-crop guide");
        let guide = report.guide.expect("multi-crop guide report");
        let fastest = guide.fastest.expect("multi-crop fastest strategy");
        let mut slot_hours_by_activity: BTreeMap<String, f64> = BTreeMap::new();
        for p in &fastest.passive_summary {
            *slot_hours_by_activity
                .entry(p.activity_id.clone())
                .or_default() += p.duration_hours * p.slots as f64;
        }
        let carrot_h = slot_hours_by_activity
            .iter()
            .filter(|(k, _)| k.contains("GrowCarrot"))
            .map(|(_, &v)| v)
            .sum::<f64>();
        let potato_h = slot_hours_by_activity
            .iter()
            .filter(|(k, _)| k.contains("GrowPotato"))
            .map(|(_, &v)| v)
            .sum::<f64>();
        let mill_h = slot_hours_by_activity
            .iter()
            .filter(|(k, _)| k.contains("GrindFlour"))
            .map(|(_, &v)| v)
            .sum::<f64>();
        assert!(
            carrot_h > 0.0 && potato_h > 0.0 && mill_h > 0.0,
            "R2-B-3: expected GrowCarrot, GrowPotato, and GrindFlour all allocated; got {slot_hours_by_activity:?}"
        );
        assert!(
            carrot_h > mill_h && potato_h > mill_h,
            "R2-B-3: expected both Farming crop columns to exceed GrindFlour slot_hours; carrot={carrot_h}, potato={potato_h}, mill={mill_h}"
        );
        assert!(
            guide
                .unlock_summary
                .iter()
                .any(|u| u.id.contains("MillSpeedUpgrade")),
            "MillSpeedUpgrade must still be screened when >=2 Farming crops outrank GrainMill in slot_hours; got {:?}",
            guide
                .unlock_summary
                .iter()
                .map(|u| &u.id)
                .collect::<Vec<_>>()
        );
    }

    // Part C: Wizard EquipmentSetBonus (`MelvorBase:MagicSpell` + `Placeholder:Placeholder`)
    // discovered for Magic target.
    {
        let mut catalog = build_magic_combat_catalog();
        for (id, name, slot) in [
            ("MelvorBase:WizardHat", "Wizard Hat", "MelvorBase:Helmet"),
            (
                "MelvorBase:WizardRobe",
                "Wizard Robe",
                "MelvorBase:Platebody",
            ),
        ] {
            let mut item = simple_item(id, name, 10);
            item.capabilities.equipment = Some(EquipmentCapability {
                equipment_type: slot.into(),
                occupies_slots: vec![slot.into()],
                requirements: vec![],
                stats: CombatStatsBlock::default(),
                bonuses: None,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            });
            catalog.items.insert(id.into(), item);
        }
        catalog.equipment_set_bonuses.insert(
            "MelvorBase:WizardSet".into(),
            EquipmentSetBonus {
                id: "MelvorBase:WizardSet".into(),
                display_name: "Wizard Set".into(),
                items: vec![
                    "MelvorBase:WizardHat".into(),
                    "MelvorBase:WizardRobe".into(),
                ],
                bonuses: vec![EquipmentSetBonusTier {
                    item_count: 2,
                    modifiers: ModifierBundle {
                        global: vec![],
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:MagicSpell".into(),
                                name: "RunePreservationChance".into(),
                            },
                            value: 0.50,
                            local_context: Some(json!({
                                "Component": { "Entity": "Placeholder:Placeholder" }
                            })),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: vec![],
                    },
                }],
                applies_to: vec![],
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_progress(HITPOINTS, 50, standard_xp_for_level(50));
        profile.set_skill_progress(DEFENCE, 50, standard_xp_for_level(50));
        profile.owned_pool.mark_owned("MelvorBase:TestWand");
        profile.owned_pool.mark_owned("MelvorBase:WizardHat");
        profile.owned_pool.mark_owned("MelvorBase:WizardRobe");
        let mut lo = SkillLoadout::default();
        lo.equipment
            .insert("MelvorBase:Weapon".into(), "MelvorBase:TestWand".into());
        lo.attack_stance = Some("MelvorBase:MagicStance".into());
        lo.magic_spell = Some("MelvorBase:A_StrongBlast".into());
        profile.skill_loadouts.insert(COMBAT.into(), lo);

        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(MAGIC.into(), 3)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 4,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("wizard set guide");
        let fastest = report
            .guide
            .expect("wizard set guide report")
            .fastest
            .expect("wizard set fastest strategy");
        assert!(
            fastest.route.final_levels.get(MAGIC).copied().unwrap_or(1) >= 3,
            "Wizard set guide must complete Magic Lv 3 cleanly"
        );
    }
}

fn build_farming_with_active_catalog(
    crop_interval_ms: f64,
    crop_xp: f64,
    seed_cost_qty: i64,
    seed_drop_chance_from_wc: f64,
) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    add_gp_currency(&mut catalog);
    add_skill(&mut catalog, WOODCUTTING, "Woodcutting", false);
    add_skill(&mut catalog, MINING, "Mining", false);
    add_skill(&mut catalog, FARMING, "Farming", false);

    catalog.items.insert(
        "MelvorBase:Log".into(),
        simple_item("MelvorBase:Log", "Log", 1),
    );
    catalog.items.insert(
        "MelvorBase:Ore".into(),
        simple_item("MelvorBase:Ore", "Ore", 1),
    );
    catalog.items.insert(
        "MelvorBase:TestSeed".into(),
        simple_item("MelvorBase:TestSeed", "Test Seed", 1),
    );
    catalog.items.insert(
        "MelvorBase:TestCrop".into(),
        simple_item("MelvorBase:TestCrop", "Test Crop", 1),
    );

    let random_seeds = if seed_drop_chance_from_wc > 0.0 {
        vec![ChanceItemQty {
            item_id: "MelvorBase:TestSeed".into(),
            quantity: 1,
            chance: seed_drop_chance_from_wc,
            is_collectable: false,
        }]
    } else {
        vec![]
    };
    add_woodcutting_recipe(
        &mut catalog,
        "MelvorBase:NormalTree",
        "Normal Tree",
        "MelvorBase:Log",
        10.0,
        120_000.0, // ~0.3h for Lv 1 -> 2 (83 XP -> 9 cuts * 120s = 1080s = 0.30h)
        random_seeds,
    );
    add_mining_recipe(
        &mut catalog,
        "MelvorBase:CopperOre",
        "Copper Ore",
        "MelvorBase:Ore",
        10.0,
        120_000.0, // ~0.3h for Lv 1 -> 2
    );

    catalog.farming_categories.insert(
        "MelvorBase:Allotment".into(),
        FarmingCategory {
            id: "MelvorBase:Allotment".into(),
            display_name: "Allotment".into(),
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
    catalog.farming_plots.insert(
        "MelvorBase:Plot1".into(),
        FarmingPlot {
            id: "MelvorBase:Plot1".into(),
            display_name: "Plot 1".into(),
            category: "MelvorBase:Allotment".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "MelvorBase:GrowTestCrop".into(),
        FarmingRecipe {
            id: "MelvorBase:GrowTestCrop".into(),
            display_name: "Test Crop".into(),
            icon: String::new(),
            category: "MelvorBase:Allotment".into(),
            base_experience: crop_xp,
            base_interval: crop_interval_ms,
            product: ItemQty {
                item_id: "MelvorBase:TestCrop".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:TestSeed".into(),
                    quantity: seed_cost_qty,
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
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

/// H3-3a: `PassiveLaneEngine` must NOT bank starved hours when seeds are missing and arrive later.
#[test]
fn passive_lane_does_not_bank_starved_hours_before_seeds_arrive() {
    // 1.0h growth cycle; needs 2 harvests (50 XP each = 100 XP >= 83 XP) for Farming Lv 2.
    // Player starts with 0 seeds; Woodcutting drops seeds slowly while Mining takes ~2.0h first.
    let catalog = build_farming_with_active_catalog(3_600_000.0, 50.0, 1, 1.0);
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Plot1".into());
    profile
        .unlocked_farming_plots
        .insert("MelvorBase:Plot1".into());

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([
                (MINING.into(), 3),
                (WOODCUTTING.into(), 2),
                (FARMING.into(), 2),
            ]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };

    let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let fastest = report
        .guide
        .expect("guide report")
        .fastest
        .expect("fastest strategy");
    assert!(
        fastest
            .route
            .final_levels
            .get(FARMING)
            .copied()
            .unwrap_or(1)
            >= 2,
        "Farming must reach target Lv 2"
    );
    // 2 sequential harvests on 1 plot of a 1.0h crop require at least 2.0h of real wall time
    // (and every harvest must consume real seeds, never phantom harvests from banked starved time).
    let total_harvested: u64 = fastest
        .passive_summary
        .iter()
        .map(|d| {
            d.expected_outputs
                .get("MelvorBase:TestCrop")
                .copied()
                .unwrap_or(0)
        })
        .sum();
    let total_seeds_spent: u64 = fastest
        .passive_summary
        .iter()
        .map(|d| {
            d.supplies_needed
                .get("MelvorBase:TestSeed")
                .copied()
                .unwrap_or(0)
        })
        .sum();
    assert!(
        total_harvested >= 2,
        "expected at least 2 real crop harvests, got {total_harvested}"
    );
    assert_eq!(
        total_harvested, total_seeds_spent,
        "every harvest must spend real seeds (no phantom harvests)"
    );
    assert!(
        fastest.total_hours >= 2.0 - 1e-6,
        "2 harvests of a 1.0h crop on 1 plot cannot finish in less than 2.0h wall time; got {}h",
        fastest.total_hours
    );
}

/// H3-3b: `PassiveLaneEngine` properly accumulates stocked `SubCycleWait` across short active steps
/// until a growth cycle completes without forcing unnecessary trailing wait time.
#[test]
fn passive_lane_accumulates_stocked_sub_cycle_wait_across_short_active_steps() {
    // Crop takes 0.5h (1_800_000 ms) and gives 100 XP (1 harvest reaches Lv 2!).
    // Each active skill (Woodcutting & Mining) takes ~0.30h (< 0.5h individually, ~0.60h combined).
    // With SubCycleWait accumulation, the 0.5h crop finishes during the two ~0.30h active steps!
    let catalog = build_farming_with_active_catalog(1_800_000.0, 100.0, 1, 0.0);
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Plot1".into());
    profile
        .unlocked_farming_plots
        .insert("MelvorBase:Plot1".into());
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:TestSeed", 50);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([
                (WOODCUTTING.into(), 2),
                (MINING.into(), 2),
                (FARMING.into(), 2),
            ]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };

    let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let fastest = report
        .guide
        .expect("guide report")
        .fastest
        .expect("fastest strategy");
    assert!(
        fastest
            .route
            .final_levels
            .get(FARMING)
            .copied()
            .unwrap_or(1)
            >= 2,
        "Farming must reach target Lv 2"
    );
    // Active work is ~0.60h total (2 × 0.30h). Because stocked SubCycleWait accumulates across
    // the two 0.30h active windows, the 0.5h harvest completes concurrently with zero trailing
    // pure-wait tail (if SubCycleWait were discarded on each 0.30h step, total_hours would be >= 1.10h).
    assert!(
        fastest.total_hours < 0.95,
        "stocked 0.5h crop should complete concurrently across two 0.30h active steps without trailing 0.5h wait; got total_hours={:.3}, wait_hours={:.3}",
        fastest.total_hours,
        fastest.route.wait_hours
    );
}

/// H3-4: Stage 3 `use_bank_stock: false` preserves permanent bank-held owned gear while clearing
/// banked crafting/consumable materials.
#[test]
fn stage3_no_bank_stock_preserves_permanent_bank_held_gear() {
    let mut catalog = GameCatalog::default();
    add_gp_currency(&mut catalog);
    add_skill(&mut catalog, WOODCUTTING, "Woodcutting", false);
    catalog.items.insert(
        "MelvorBase:Log".into(),
        simple_item("MelvorBase:Log", "Log", 1),
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:AxeSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:AxeSlot".into(),
            display_name: "Axe".into(),
            skill_id: Some(WOODCUTTING.into()),
            fits_type: "MelvorBase:Axe".into(),
            unlock_requirements: vec![],
        },
    );
    let mut super_axe = simple_item("MelvorBase:SuperAxe", "Super Axe", 100);
    super_axe.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Axe".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:WoodcuttingAction".into(),
                        name: "PercentInterval".into(),
                    },
                    value: -0.50,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:WoodcuttingAction".into(),
                        name: "DoublingChance".into(),
                    },
                    value: 0.10,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
            combat_effect: vec![],
        }),
        can_equip_quantity: false,
        consumes_on: vec![],
    });
    catalog.items.insert(super_axe.id.clone(), super_axe);

    add_woodcutting_recipe(
        &mut catalog,
        "MelvorBase:SlowTree",
        "Slow Tree",
        "MelvorBase:Log",
        10.0,
        4000.0,
        vec![],
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let catalog = Arc::new(catalog);

    // Baseline: no SuperAxe anywhere.
    let baseline_profile = PlayerProfile::default();
    let baseline_runner = SimRunner::new(Arc::clone(&catalog), baseline_profile.clone());
    let baseline_req = PlannerRequest {
        profile: baseline_profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(WOODCUTTING.into(), 3)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: false,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let baseline_hours = plan_guide(&baseline_runner, &baseline_req, &SimJobToken::new())
        .expect("baseline guide")
        .guide
        .unwrap()
        .fastest
        .unwrap()
        .total_hours;

    // With permanent SuperAxe stored ONLY in `bank_quantities` (NOT `owned_items`) and
    // `use_bank_stock: false`, Stage 3 must preserve ownership so SuperAxe halves chopping time.
    let mut banked_gear_profile = PlayerProfile::default();
    banked_gear_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:SuperAxe", 1);
    let gear_runner = SimRunner::new(catalog, banked_gear_profile.clone());
    let gear_req = PlannerRequest {
        profile: banked_gear_profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(WOODCUTTING.into(), 3)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: false,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let gear_hours = plan_guide(&gear_runner, &gear_req, &SimJobToken::new())
        .expect("banked-gear guide")
        .guide
        .unwrap()
        .fastest
        .unwrap()
        .total_hours;

    assert!(
        gear_hours < baseline_hours * 0.70,
        "permanent bank-held SuperAxe must stay usable when use_bank_stock=false (gear={gear_hours:.4}h vs baseline={baseline_hours:.4}h)"
    );
}

/// H3-5: Leveling Guide matrix & Stage 3 surplus sales strictly respect `locked_bank_items`
/// and `keep_items`.
#[test]
fn leveling_guide_respects_locked_bank_items_and_keep_items() {
    let mut catalog = GameCatalog::default();
    add_gp_currency(&mut catalog);
    add_skill(&mut catalog, WOODCUTTING, "Woodcutting", false);
    for (id, name) in [
        ("MelvorBase:LockedGem", "Locked Gem"),
        ("MelvorBase:KeptGem", "Kept Gem"),
        ("MelvorBase:FreeGem", "Free Gem"),
    ] {
        catalog.items.insert(id.into(), simple_item(id, name, 500));
    }
    add_woodcutting_recipe(
        &mut catalog,
        "MelvorBase:GemTree",
        "Gem Tree",
        "MelvorBase:LockedGem",
        25.0,
        2000.0,
        vec![ChanceItemQty {
            item_id: "MelvorBase:KeptGem".into(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile
        .locked_bank_items
        .insert("MelvorBase:LockedGem".into());
    profile.keep_items.insert("MelvorBase:KeptGem".into());

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let targets = BTreeMap::from([(WOODCUTTING.into(), 2)]);
    let matrix = build_activity_matrix(
        &runner,
        &profile,
        &targets,
        &BTreeSet::new(),
        true,
        true,
        false,
        &SimJobToken::new(),
    )
    .expect("build matrix");

    assert!(
        matrix
            .item_sell_prices_gp
            .contains_key("MelvorBase:FreeGem"),
        "unlocked/unkept item must remain sellable"
    );
    assert!(
        !matrix
            .item_sell_prices_gp
            .contains_key("MelvorBase:LockedGem"),
        "locked_bank_items entry must be excluded from item_sell_prices_gp"
    );
    assert!(
        !matrix
            .item_sell_prices_gp
            .contains_key("MelvorBase:KeptGem"),
        "keep_items entry must be excluded from item_sell_prices_gp"
    );

    // Also verify end-to-end `plan_guide` with `allow_sell_surplus: true` never sells them.
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets,
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: true,
            use_bank_stock: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let fastest = report
        .guide
        .expect("guide report")
        .fastest
        .expect("fastest strategy");
    for step in &fastest.route.steps {
        if step.step.activity_id == "sell:surplus" {
            assert!(
                !step.step.inputs.contains_key("MelvorBase:LockedGem"),
                "LockedGem must never be sold"
            );
            assert!(
                !step.step.inputs.contains_key("MelvorBase:KeptGem"),
                "KeptGem must never be sold"
            );
        }
    }
}

/// H3-6: `bank_independent` in `runner.rs` must not serve a stale cached Mining-backed ranking
/// row from `use_bank_stock: true` when `use_bank_stock: false` unlocks a faster `SelfSustain`
/// Thieving source on a multi-node crafting plan.
#[test]
fn bank_independent_does_not_serve_stale_mining_over_unlocked_self_sustain_thieving() {
    let mut catalog = GameCatalog::default();
    add_gp_currency(&mut catalog);
    add_skill(&mut catalog, SMITHING, "Smithing", false);
    add_skill(&mut catalog, MINING, "Mining", false);
    add_skill(&mut catalog, THIEVING, "Thieving", false);
    add_skill(&mut catalog, HITPOINTS, "Hitpoints", true);

    catalog.items.insert(
        "MelvorBase:SharedOre".into(),
        simple_item("MelvorBase:SharedOre", "Shared Ore", 5),
    );
    catalog.items.insert(
        "MelvorBase:SpecialBar".into(),
        simple_item("MelvorBase:SpecialBar", "Special Bar", 50),
    );
    let mut berry = simple_item("MelvorBase:QuickBerry", "Quick Berry", 1);
    berry.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    catalog.items.insert(berry.id.clone(), berry);
    catalog.shop_purchases.insert(
        "MelvorBase:BuyQuickBerry".into(),
        ShopPurchase {
            id: "MelvorBase:BuyQuickBerry".into(),
            display_name: "Quick Berry".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:QuickBerry".into(),
                    quantity: 10,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Slow Mining source for SharedOre (1 ore per 60s = 60/hr).
    add_mining_recipe(
        &mut catalog,
        "MelvorBase:SlowOreRock",
        "Slow Ore Rock",
        "MelvorBase:SharedOre",
        10.0,
        60_000.0,
    );

    // Fast Thieving source for SharedOre (5 ore per 1s = 18,000/hr) — needs food when failing,
    // which is 0-stock `Deplete` in Use Bank mode (blocked!) vs `SelfSustain` in No Bank mode!
    catalog.thieving_locations.insert(
        "MelvorBase:Market".into(),
        ThievingLocation {
            id: "MelvorBase:Market".into(),
            display_name: "Market".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.thieving_recipes.insert(
        "MelvorBase:OreMerchant".into(),
        ThievingRecipe {
            id: "MelvorBase:OreMerchant".into(),
            display_name: "Ore Merchant".into(),
            icon: String::new(),
            category: "MelvorBase:Market".into(),
            recipe_type: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 5,
            perception: 10.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "MelvorBase:SharedOre".into(),
                min_quantity: 5,
                max_quantity: 5,
                weight: 10.0,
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

    catalog.artisan_recipes.insert(
        "MelvorBase:SmeltSpecialBar".into(),
        ArtisanRecipe {
            id: "MelvorBase:SmeltSpecialBar".into(),
            skill_id: SMITHING.into(),
            display_name: "Special Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:SharedOre".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SpecialBar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let catalog = Arc::new(catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(HITPOINTS, 50, standard_xp_for_level(50));
    profile.set_skill_progress(THIEVING, 50, standard_xp_for_level(50));
    profile.owned_pool.set_currency(GOLD, 100_000);
    // Equip QuickBerry with 0 stock in Deplete mode on Thieving loadout:
    // - Use Bank (`use_bank_stock: true`): 0 food -> Thieving unsafe/exhausted -> picks Mining
    // - No Bank (`use_bank_stock: false`): sanitized -> SelfSustain food unlocks fast Thieving!
    let thiev_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:QuickBerry",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };
    profile.skill_loadouts.insert(THIEVING.into(), thiev_lo);

    let base_opts = RankingSimOptions {
        schedule_aware: false,
        preview_locked: false,
        use_bank_stock: true,
        optimize_owned_gear: false,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 4.0,
        trials: 8,
    };

    // Warm the shared SimRunner cache with `use_bank_stock: true`, then query `use_bank_stock: false`.
    let shared_runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let _warm_use_bank = shared_runner
        .rank_skill_methods_with_config(
            &profile,
            Some(SMITHING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            base_opts,
            &SimJobToken::new(),
            |_| {},
        )
        .expect("use_bank ranking");

    let no_bank_opts = RankingSimOptions {
        use_bank_stock: false,
        ..base_opts
    };
    let warm_no_bank = shared_runner
        .rank_skill_methods_with_config(
            &profile,
            Some(SMITHING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            no_bank_opts,
            &SimJobToken::new(),
            |_| {},
        )
        .expect("warm no_bank ranking");

    // Compare against a completely cold SimRunner running `use_bank_stock: false` directly.
    let cold_runner = SimRunner::new(catalog, profile.clone());
    let cold_no_bank = cold_runner
        .rank_skill_methods_with_config(
            &profile,
            Some(SMITHING),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            no_bank_opts,
            &SimJobToken::new(),
            |_| {},
        )
        .expect("cold no_bank ranking");

    let warm_row = warm_no_bank
        .iter()
        .find(|r| r.target_id == "MelvorBase:SmeltSpecialBar")
        .expect("warm SpecialBar row");
    let cold_row = cold_no_bank
        .iter()
        .find(|r| r.target_id == "MelvorBase:SmeltSpecialBar")
        .expect("cold SpecialBar row");

    let rel_diff = (warm_row.effective_target_xp_per_hr - cold_row.effective_target_xp_per_hr)
        .abs()
        / cold_row.effective_target_xp_per_hr.max(1.0);
    assert!(
        rel_diff < 0.05,
        "warm No Bank ranking must match cold No Bank ranking instead of serving stale Use Bank Mining row (warm={:.1} XP/hr vs cold={:.1} XP/hr)",
        warm_row.effective_target_xp_per_hr,
        cold_row.effective_target_xp_per_hr
    );
}

/// H3-7: Legacy `"MelvorBase:GP"` currency key must not be double-debited in passive guide execution.
#[test]
fn legacy_melvor_base_gp_not_double_debited_in_passive_guide() {
    let mut catalog = GameCatalog::default();
    add_gp_currency(&mut catalog);
    catalog.currencies.insert(
        LEGACY_GP.into(),
        Currency {
            id: LEGACY_GP.into(),
            display_name: "GP".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 1,
        },
    );
    add_skill(&mut catalog, FARMING, "Farming", false);
    catalog.items.insert(
        "MelvorBase:GoldenHerb".into(),
        simple_item("MelvorBase:GoldenHerb", "Golden Herb", 0),
    );
    catalog.farming_categories.insert(
        "MelvorBase:Herb".into(),
        FarmingCategory {
            id: "MelvorBase:Herb".into(),
            display_name: "Herb".into(),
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
    catalog.farming_plots.insert(
        "MelvorBase:HerbPlot1".into(),
        FarmingPlot {
            id: "MelvorBase:HerbPlot1".into(),
            display_name: "Herb Plot 1".into(),
            category: "MelvorBase:Herb".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Each harvest costs 100 legacy `MelvorBase:GP` and yields 50 Farming XP.
    // Starting with exactly 200 legacy `MelvorBase:GP`, 2 harvests (100 XP >= Lv 2) succeed ONLY
    // if `MelvorBase:GP` is debited once per harvest (double-debit would drain all 200 on harvest 1).
    catalog.farming_recipes.insert(
        "MelvorBase:GrowGoldenHerb".into(),
        FarmingRecipe {
            id: "MelvorBase:GrowGoldenHerb".into(),
            display_name: "Golden Herb".into(),
            icon: String::new(),
            category: "MelvorBase:Herb".into(),
            base_experience: 50.0,
            base_interval: 1_800_000.0,
            product: ItemQty {
                item_id: "MelvorBase:GoldenHerb".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: LEGACY_GP.into(),
                    quantity: 100,
                }],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:HerbPlot1".into());
    profile
        .unlocked_farming_plots
        .insert("MelvorBase:HerbPlot1".into());
    profile.owned_pool.currencies.insert(LEGACY_GP.into(), 200);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(FARMING.into(), 2)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };

    let report = plan_guide(&runner, &req, &SimJobToken::new()).expect("legacy GP guide");
    let fastest = report
        .guide
        .expect("guide report")
        .fastest
        .expect("fastest strategy");
    assert!(
        fastest
            .route
            .final_levels
            .get(FARMING)
            .copied()
            .unwrap_or(1)
            >= 2,
        "2 harvests costing 100 MelvorBase:GP each with 200 GP starting wallet must reach Lv 2 without double-debit"
    );
    assert!(
        fastest.route.completed > 0,
        "validated passive guide trial must complete with 200 MelvorBase:GP"
    );
}

/// H3-8: `mastery/payout.rs` handles summed exclusive product chances `> 1.0` cleanly without
/// negative probabilities, NaN, or infinite estimates.
#[test]
fn mastery_payout_exclusive_chances_exceeding_one_clamped_cleanly() {
    let mut catalog = GameCatalog::default();
    add_gp_currency(&mut catalog);
    add_skill(&mut catalog, COOKING, "Cooking", false);
    for (id, name) in [
        ("MelvorBase:RawFish", "Raw Fish"),
        ("MelvorBase:PerfectFish", "Perfect Fish"),
        ("MelvorBase:CookedFish", "Cooked Fish"),
    ] {
        catalog.items.insert(id.into(), simple_item(id, name, 5));
    }
    catalog.cooking_recipes.insert(
        "MelvorBase:CookFish".into(),
        CookingRecipe {
            id: "MelvorBase:CookFish".into(),
            display_name: "Cook Fish".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            difficulty: 1.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RawFish".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            // Two exclusive products whose raw chances sum to 1.6 > 1.0.
            products: vec![
                ChanceItemQty {
                    item_id: "MelvorBase:PerfectFish".into(),
                    quantity: 1,
                    chance: 0.8,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "MelvorBase:CookedFish".into(),
                    quantity: 1,
                    chance: 0.8,
                    is_collectable: false,
                },
            ],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_categories.insert(
        "MelvorBase:CookEasy".into(),
        MasteryGuildCategory {
            id: "MelvorBase:CookEasy".into(),
            display_name: "Easy".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:CookRank1".into(),
        MasteryGuildRank {
            id: "MelvorBase:CookRank1".into(),
            skill_id: Some(COOKING.into()),
            display_name: "Chef".into(),
            point_percent_required: 0.5,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:CookProductsTask".into(),
        MasteryGuildTask {
            id: "MelvorBase:CookProductsTask".into(),
            skill_id: Some(COOKING.into()),
            category: "MelvorBase:CookEasy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CookRecipe",
                "Data": {
                    "Recipe": "MelvorBase:CookFish",
                    "MaxProgress": 20.0
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:RawFish", 500);

    let req = MasteryRushRequest {
        profile,
        skill_id: COOKING.into(),
        target_rank_id: Some("MelvorBase:CookRank1".into()),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let report =
        plan_mastery_rush(&catalog, &req, None, &SimJobToken::new()).expect("cooking mastery rush");
    assert!(report.can_reach_target);
    let step = report
        .recommended_steps
        .first()
        .expect("recommended Cooking step");
    assert!(
        step.progress_per_hour.is_finite() && step.progress_per_hour > 0.0,
        "expected finite positive progress_per_hour, got {}",
        step.progress_per_hour
    );
    assert!(
        step.estimated_hours.is_finite() && step.estimated_hours > 0.0,
        "expected finite positive estimated_hours, got {}",
        step.estimated_hours
    );
}

/// H3-9: `ProductionRun::prepare` with `trials = 0` must not panic (verified end-to-end via
/// `SimRunner::optimize_afk_schedule` with `stage1_trials = 0` and passive Farming supply).
#[test]
fn optimize_afk_schedule_with_zero_trials_and_passive_supply_never_panics() {
    let mut catalog = build_farming_with_active_catalog(1_800_000.0, 50.0, 1, 0.0);
    add_skill(&mut catalog, COOKING, "Cooking", false);
    catalog.items.insert(
        "MelvorBase:CookedCrop".into(),
        simple_item("MelvorBase:CookedCrop", "Cooked Crop", 20),
    );
    catalog.cooking_recipes.insert(
        "MelvorBase:CookTestCrop".into(),
        CookingRecipe {
            id: "MelvorBase:CookTestCrop".into(),
            display_name: "Cook Test Crop".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 30.0,
            base_interval: 2000.0,
            difficulty: 1.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:TestCrop".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CookedCrop".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Plot1".into());
    profile
        .unlocked_farming_plots
        .insert("MelvorBase:Plot1".into());
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:TestSeed", 500);

    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Cooking {
            recipe_id: "MelvorBase:CookTestCrop".into(),
        }),
    );
    req.mode = CalcMode::AfkSchedule;
    req.stage1_trials = 0;
    req.stage2_trials = 0;

    let schedule = AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]);
    let runner = SimRunner::new(Arc::new(catalog), profile);
    let report = runner
        .optimize_afk_schedule(&req, &schedule, &SimJobToken::new())
        .expect("optimize_afk_schedule must succeed with stage1_trials = 0");
    assert!((report.cycle_hours - 24.0).abs() < 1e-6);
    assert!(report.true_xp_per_day.is_finite());
    assert!(report.true_net_gp_per_day.is_finite());
}

#[test]
fn c4_guide_item_burying_modifiers_and_ranching_treat_consumables() {
    use mi2_data::profile::{RanchingAnimalSlot, RanchingEnclosureAssignment};
    use mi2_data::{
        BuryCapability, MasteryGuildBonus, MasteryGuildBonusRewards, PackSatisfactionBonus,
        RanchingAnimal, RanchingAnimalVariant, RanchingEnclosure, RanchingLand, RanchingTreat,
        RanchingVariantRef,
    };

    let mut catalog = GameCatalog::default();
    add_gp_currency(&mut catalog);
    catalog.currencies.insert(
        "MelvorBase:PrayerPoints".into(),
        Currency {
            id: "MelvorBase:PrayerPoints".into(),
            display_name: "Prayer Points".into(),
            display_name_short: "PP".into(),
            icon: String::new(),
            display_priority: 1,
        },
    );
    catalog.skills.insert(
        "MelvorBase:Prayer".into(),
        Skill {
            id: "MelvorBase:Prayer".into(),
            display_name: "Prayer".into(),
            icon: String::new(),
            category: None,
            is_combat: true,
            requirements: Vec::new(),
        },
    );
    catalog.skills.insert(
        "MelvorBase:Ranching".into(),
        Skill {
            id: "MelvorBase:Ranching".into(),
            display_name: "Ranching".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: Vec::new(),
        },
    );
    catalog.items.insert(
        "test:Bones".into(),
        Item {
            id: "test:Bones".into(),
            display_name: "Bones".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GOLD.into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                bury: Some(BuryCapability {
                    currency_gain: CurrencyQty {
                        currency_id: "MelvorBase:PrayerPoints".into(),
                        quantity: 20,
                    },
                }),
                ..Default::default()
            },
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        "test:Milk".into(),
        Item {
            id: "test:Milk".into(),
            display_name: "Milk".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GOLD.into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities::default(),
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.mastery_guild_bonuses.insert(
        "test:PrayerBuryBonus".into(),
        MasteryGuildBonus {
            id: "test:PrayerBuryBonus".into(),
            skill_id: Some("MelvorBase:Prayer".into()),
            display_name: "Bury +25%".into(),
            requirements: Vec::new(),
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: Vec::new(),
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:ItemBurying".into(),
                            name: "PercentReward".into(),
                        },
                        value: 0.25,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
        },
    );
    // Ranching treat present ONLY in consumable_quantities (food overlap).
    catalog.items.insert(
        "test:TreatFood".into(),
        Item {
            id: "test:TreatFood".into(),
            display_name: "Treat Food".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GOLD.into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 50,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.ranching_animal_variants.insert(
        "test:BaseCow".into(),
        RanchingAnimalVariant {
            id: "test:BaseCow".into(),
            display_name: "Base Cow".into(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: Vec::new(),
            global_bonuses: None,
        },
    );
    catalog.ranching_animals.insert(
        "test:Cow".into(),
        RanchingAnimal {
            id: "test:Cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 60_000.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 60_000.0,
            base_variant: Some("test:BaseCow".into()),
            variants: vec![RanchingVariantRef {
                variant_id: "test:BaseCow".into(),
                weight: 1.0,
            }],
            products: vec![ItemQty {
                item_id: "test:Milk".into(),
                quantity: 1,
            }],
            eats: Vec::new(),
            treats: vec![RanchingTreat {
                item_id: "test:TreatFood".into(),
                quantity: 1,
                satisfaction: 1.0,
            }],
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::<PackSatisfactionBonus>::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_lands.insert(
        "test:Pasture".into(),
        RanchingLand {
            id: "test:Pasture".into(),
            display_name: "Pasture".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_enclosures.insert(
        "test:Pen".into(),
        RanchingEnclosure {
            id: "test:Pen".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["test:Cow".into()],
            animal_limit: 5,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.mastery_guild_categories.insert(
        "test:RanchCat".into(),
        MasteryGuildCategory {
            id: "test:RanchCat".into(),
            display_name: "Easy".into(),
            icon: String::new(),
            base_points: 10,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.mastery_guild_ranks.insert(
        "test:RanchRank1".into(),
        MasteryGuildRank {
            id: "test:RanchRank1".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            display_name: "Rancher".into(),
            point_percent_required: 0.5,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "test:RanchTask".into(),
        MasteryGuildTask {
            id: "test:RanchTask".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "test:RanchCat".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:RanchingAnimalStatistic",
                "Data": {
                    "Animal": "test:Cow",
                    "Statistic": "MelvorBase:RanchingAnimalTimeSpentAliveStatistic",
                    "Value": 1.0
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    // 1. `C4-S3-3`: Leveling Guide LP column must credit 25 PP per bone (20 * 1.25), not 20.
    let mut prof = PlayerProfile::default();
    prof.set_skill_level("MelvorBase:Prayer", 1);
    prof.set_skill_level("MelvorBase:Ranching", 1);
    prof.mastery_guild_bonuses
        .insert("test:PrayerBuryBonus".into());
    prof.owned_pool.set_bank_quantity("test:Bones", 10);
    let runner = SimRunner::new(Arc::new(catalog.clone()), prof.clone());
    let mat = build_activity_matrix(
        &runner,
        &prof,
        &BTreeMap::from([("MelvorBase:Prayer".to_string(), 1)]),
        &BTreeSet::new(),
        false,
        true,
        false,
        &SimJobToken::new(),
    )
    .expect("matrix");
    let bury_col = mat
        .columns
        .iter()
        .find(|c| c.id == "bury:test:Bones")
        .expect("bury column");
    assert_eq!(
        bury_col
            .currency_net_per_unit
            .get("MelvorBase:PrayerPoints")
            .copied(),
        Some(25.0),
        "matrix bury column must include +25% ItemBurying modifier"
    );

    // 2. `C4-S3-4`: Ranching Mastery Rush with `use_bank_stock: false` must strip treat consumable_quantities.
    prof.owned_pool
        .set_consumable_quantity("test:TreatFood", 50);
    prof.ranching.unlocked_lands.insert("test:Pasture".into());
    prof.unlocked_ranching_lands.insert("test:Pasture".into());
    prof.ranching.enclosures.insert(
        "test:Pasture".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:Pen".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "test:Cow".into(),
                variant_id: Some("test:BaseCow".into()),
                count: 1,
            }],
            ..Default::default()
        },
    );
    let mr = plan_mastery_rush(
        &catalog,
        &MasteryRushRequest {
            profile: prof,
            skill_id: "MelvorBase:Ranching".into(),
            target_rank_id: None,
            use_bank_stock: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("ranching mastery rush");
    let task = mr
        .all_tasks
        .iter()
        .find(|t| t.task_id == "test:RanchTask")
        .expect("ranching task row");
    assert_eq!(
        task.status,
        MasteryTaskStatus::Ready,
        "status={:?} lock={:?} detail={}",
        task.status,
        task.lock_reason,
        task.detail
    );
    assert!(
        task.best_activity_name
            .as_deref()
            .is_some_and(|n| n.contains("(no treats)")),
        "use_bank_stock=false must not consume treat stock left in consumable_quantities, got {:?}",
        task.best_activity_name
    );
    assert!(
        task.bank_inputs
            .iter()
            .all(|bi| bi.item_id != "test:TreatFood")
            && task
                .prep_steps
                .iter()
                .all(|ps| ps.item_id != "test:TreatFood"),
        "use_bank_stock=false must not reference treat stock in bank_inputs or prep_steps"
    );
}
