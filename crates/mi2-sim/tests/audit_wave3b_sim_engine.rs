//! Wave 3B targeted regression tests for chain, schedule, optimizer, runner,
//! mastery, seeds, quests, and thieving advisor audit fixes.

use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
    TimeWeatherConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AstrologyBonusesEvent, AttackStance, CombatArea, CombatStatsBlock, ComponentModifier,
    ComponentRef, CostBundle, Currency, CurrencyQty, DamageExperienceGain, DropPool, Dungeon,
    DungeonWave, DungeonWaveEnemy, Enemy, EnemyStanceWeight, EquipmentCapability,
    EquipmentSetBonus, EquipmentSetBonusTier, EquipmentSlot, GameCatalog, Item, ItemCapabilities,
    ItemQty, ItemRange, ModifierBundle, Quest, QuestStep, QuestStepTask, QuestVisualRequirements,
    RanchingAnimal, RanchingEnclosure, RanchingLand, RecipeCategory, ShopCategory, ShopProvides,
    ShopPurchase, ShopSubcategory, Skill, StatKey, ThievingRecipe, ToolbeltCapability,
    ToolbeltSlot, TypedData, WeaponType, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::optimizer::{
    AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned, auto_equip_best_owned_with_token,
    optimize_owned_thieving_loadout,
};
use mi2_sim::quests::{QuestProgressionRequest, QuestStatus, plan_quest_progression};
use mi2_sim::runner::{CombatLabRequest, SimError, SimJobToken, SimRunner};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, plan_seed_finder};
use mi2_sim::skills::SkillActionTarget;
use mi2_sim::thieving_advisor::evaluate_thieving_advisory;
use serde_json::json;

fn mk_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn mk_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn mk_basic_combat_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    for (id, name, is_combat) in [
        ("MelvorBase:Combat", "Combat", true),
        ("MelvorBase:Attack", "Attack", true),
        ("MelvorBase:Strength", "Strength", true),
        ("MelvorBase:Defence", "Defence", true),
        ("MelvorBase:Hitpoints", "Hitpoints", true),
        ("MelvorBase:Ranged", "Ranged", true),
        ("MelvorBase:Magic", "Magic", true),
        ("MelvorBase:Woodcutting", "Woodcutting", false),
        ("MelvorBase:Thieving", "Thieving", false),
        ("MelvorBase:Ranching", "Ranching", false),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name, is_combat));
    }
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
    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
        ("MelvorBase:Helmet", "MelvorBase:Helmet"),
        ("MelvorBase:RingSlot1", "MelvorBase:Ring"),
    ] {
        c.equipment_slots.insert(
            slot_id.into(),
            EquipmentSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                fits_type: fits.into(),
                unlock_requirements: vec![],
            },
        );
    }
    c.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Unarmed".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );
    c.weapon_types.insert(
        "MelvorBase:Sword".into(),
        WeaponType {
            id: "MelvorBase:Sword".into(),
            display_name: "Sword".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );
    c.attack_stances.insert(
        "MelvorBase:Stab".into(),
        AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Attack".into(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );
    c.attack_stances.insert(
        "MelvorBase:Rapid".into(),
        AttackStance {
            id: "MelvorBase:Rapid".into(),
            display_name: "Rapid".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".into(),
            accuracy_stat: "MelvorBase:RangedAccuracy".into(),
            evasion_stat: "MelvorBase:RangedEvasion".into(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Ranged".into(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );
    c
}

/// CHAIN-12: `optimize_owned_thieving_loadout` strips conflicting toolbelt potions,
/// cleans stale `extra_consumables`, and counts a potion swap once (not twice).
#[test]
fn chain12_thieving_optimizer_strips_conflicting_potions_and_counts_swap_once() {
    let mut c = mk_basic_combat_catalog();
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingPotion".into(),
            display_name: "Thieving Potion".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingPotion".into(),
            unlock_requirements: vec![],
        },
    );
    let mk_pot = |id: &str, stealth: f64| {
        let mut it = mk_item(id, id, 1);
        it.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:ThievingPotion".into(),
            requirements: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ThievingAction".into(),
                        name: "FlatStealth".into(),
                    },
                    value: stealth,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            can_equip_quantity: true,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:ThievingActionPerformed".into(),
                data: json!({ "Chance": 1.0 }),
            }],
        });
        it
    };
    c.items.insert("i:WeakPot".into(), mk_pot("i:WeakPot", 5.0));
    c.items
        .insert("i:StrongPot".into(), mk_pot("i:StrongPot", 80.0));
    let npc = ThievingRecipe {
        id: "r:Guard".into(),
        display_name: "Guard".into(),
        icon: String::new(),
        category: "loc:Town".into(),
        recipe_type: None,
        base_experience: 100.0,
        base_interval: 2000.0,
        stages: 1,
        damage: 0,
        perception: 100.0,
        base_currency_loot_chance: 1.0,
        currency_reward: Some(mi2_data::CurrencyRange {
            currency_id: "MelvorBase:GoldPieces".into(),
            min_quantity: 500,
            max_quantity: 500,
        }),
        base_common_loot_chance: 0.0,
        common_drop_table: vec![],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![],
        access_requirements: vec![],
        display_requirements: vec![],
    };

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 20);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile
        .owned_pool
        .set_consumable_quantity("i:WeakPot", 1000);
    profile
        .owned_pool
        .set_consumable_quantity("i:StrongPot", 1000);
    let mut base_lo = SkillLoadout::default();
    base_lo
        .toolbelt
        .insert("MelvorBase:ThievingPotion".into(), "i:WeakPot".into());
    base_lo.potion = Some(ConsumableSlotConfig::new(
        "i:WeakPot",
        DepletionMode::Deplete,
    ));
    base_lo.extra_consumables.insert(
        "MelvorBase:ThievingPotion".into(),
        ConsumableSlotConfig::new("i:WeakPot", DepletionMode::Deplete),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), base_lo);

    let (opt_lo, swaps) =
        optimize_owned_thieving_loadout(&c, &profile, &npc, ObjectiveMetric::TrueNetGpPerHr, true)
            .expect("should swap WeakPot for StrongPot");

    assert_eq!(
        opt_lo.potion.as_ref().map(|p| p.item_id.as_str()),
        Some("i:StrongPot")
    );
    assert!(
        !opt_lo.toolbelt.contains_key("MelvorBase:ThievingPotion"),
        "conflicting toolbelt potion slot must be stripped"
    );
    assert!(
        opt_lo.extra_consumables.is_empty(),
        "stale extra_consumables entry for WeakPot must be cleaned"
    );
    assert_eq!(swaps, 1, "potion swap must count as 1 swap, not 2");
}

/// OPT-5: `auto_equip_best_owned` aligns set-bonus reporting with `stats.rs` (`applies_to`)
/// and evaluates unequipping harmful pieces during coordinate ascent.
#[test]
fn opt5_set_bonus_applies_to_and_unequip_harmful_piece() {
    let mut c = mk_basic_combat_catalog();
    c.woodcutting_recipes.insert(
        "wc:Oak".into(),
        WoodcuttingRecipe {
            id: "wc:Oak".into(),
            display_name: "Oak".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 100.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "i:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.items
        .insert("i:OakLog".into(), mk_item("i:OakLog", "Oak Log", 10));

    // Harmful helmet: +500% Woodcutting interval penalty (no replacement helmet owned!).
    let mut cursed_helm = mk_item("i:CursedHelm", "Cursed Helm", 1);
    cursed_helm.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Helmet".into(),
        occupies_slots: vec!["MelvorBase:Helmet".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".into(),
                    name: "PercentInterval".into(),
                },
                value: 5.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("i:CursedHelm".into(), cursed_helm);

    // A toolbelt-only set that references `i:CursedHelm` (not valid in Equipment!).
    c.equipment_set_bonuses.insert(
        "set:ToolbeltOnly".into(),
        EquipmentSetBonus {
            id: "set:ToolbeltOnly".into(),
            display_name: "Toolbelt Only Set".into(),
            items: vec!["i:CursedHelm".into()],
            bonuses: vec![EquipmentSetBonusTier {
                item_count: 1,
                modifiers: ModifierBundle::default(),
            }],
            applies_to: vec![ComponentRef {
                entity: "MelvorBase:Woodcutting".into(),
                component: "Toolbelt".into(),
            }],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Woodcutting", 10);
    profile.owned_pool.owned_items.insert("i:CursedHelm".into());
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Helmet".into(), "i:CursedHelm".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Woodcutting".into(), lo);

    let res = auto_equip_best_owned(
        &c,
        &profile,
        &AutoEquipTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "wc:Oak".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert!(
        !res.recommended_loadout
            .equipment
            .contains_key("MelvorBase:Helmet"),
        "coordinate ascent must unequip harmful CursedHelm when no replacement is owned"
    );
    assert!(
        !res.active_set_bonuses
            .iter()
            .any(|id| id == "set:ToolbeltOnly"),
        "toolbelt-only set must not report active when item is not on Woodcutting toolbelt"
    );
}

/// CANCEL_SWALLOW: `auto_equip_best_owned_with_token` propagates `SimError::Cancelled`
/// cleanly on `AutoEquipTarget::Chain` when cancelled.
#[test]
fn cancel_swallow_auto_equip_chain_returns_cancelled() {
    let mut c = mk_basic_combat_catalog();
    c.acquisition_index = AcquisitionIndex::build(&c);
    let profile = PlayerProfile::default();
    let req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "i:Missing".into(),
        },
    );
    let token = SimJobToken::new();
    token.cancel();
    let err = auto_equip_best_owned_with_token(
        &c,
        &profile,
        &AutoEquipTarget::Chain(Box::new(req)),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
        Some(&token),
    )
    .expect_err("cancelled token must return Err(SimError::Cancelled)");
    assert!(matches!(err, SimError::Cancelled));
}

/// RUN-6: Combat Lab values unsellable-but-buyable dropped loot at `item_drop_value_gp` (0 GP)
/// instead of shop buy price (`item_opportunity_value_gp`).
#[test]
fn run6_combat_lab_values_unsellable_dropped_loot_at_zero_not_shop_price() {
    let mut c = mk_basic_combat_catalog();
    // Unsellable item (sell_gp = 0) that costs 10_000 GP in shop.
    c.items
        .insert("i:QuestToken".into(), mk_item("i:QuestToken", "Token", 0));
    c.shop_purchases.insert(
        "sp:Token".into(),
        ShopPurchase {
            id: "sp:Token".into(),
            display_name: "Buy Token".into(),
            icon: String::new(),
            description: None,
            subcategory: "sub:Misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "i:QuestToken".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 10_000,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut enemy_stats = CombatStatsBlock::default();
    enemy_stats
        .stats
        .insert("MelvorBase:BaseMaxHitpoints".into(), 10.0);
    enemy_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 3000.0);
    c.enemies.insert(
        "e:Goblin".into(),
        Enemy {
            id: "e:Goblin".into(),
            display_name: "Goblin".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 1)]),
            stats: enemy_stats,
            damage_type: Some("MelvorBase:Normal".into()),
            element: Some("MelvorBase:None".into()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "i:QuestToken".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                ..Default::default()
            },
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.combat_areas.insert(
        "a:Field".into(),
        CombatArea {
            id: "a:Field".into(),
            display_name: "Field".into(),
            icon: String::new(),
            category: "cat:Areas".into(),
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
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Attack", 50);
    profile.set_skill_level("MelvorBase:Strength", 50);
    profile.set_skill_level("MelvorBase:Defence", 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let report = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile,
                target: CombatTarget::EnemyInArea {
                    enemy_id: "e:Goblin".into(),
                    area_id: "a:Field".into(),
                },
                duration_hours: 0.25,
                trials: 2,
                ..Default::default()
            },
            &SimJobToken::new(),
        )
        .expect("combat lab run");
    assert!(report.kills_per_hr > 0.0, "must kill goblins");
    assert!(
        report.gross_loot_gp_per_hr.abs() < 1e-6,
        "unsellable dropped loot must not be valued at shop buy price, got {}",
        report.gross_loot_gp_per_hr
    );
}

/// SEED-4: Shop candidate loop evaluates `effective_shop_purchase_requirements(sp)`
/// (including `display_requirements` and parent shop category requirements).
#[test]
fn seed4_shop_candidates_enforce_effective_requirements() {
    let mut c = mk_basic_combat_catalog();
    c.items
        .insert("i:TestSeed".into(), mk_item("i:TestSeed", "Test Seed", 1));
    c.shop_categories.insert(
        "cat:LockedShop".into(),
        ShopCategory {
            id: "cat:LockedShop".into(),
            display_name: "Locked Shop".into(),
            icon: String::new(),
            description: None,
            skill_id: None,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    level: 99,
                },
            }],
            display_requirements: vec![],
        },
    );
    c.shop_subcategories.insert(
        "sub:LockedSub".into(),
        ShopSubcategory {
            id: "sub:LockedSub".into(),
            display_name: "Locked Sub".into(),
            icon: String::new(),
            category: "cat:LockedShop".into(),
        },
    );
    c.shop_purchases.insert(
        "sp:LockedSeed".into(),
        ShopPurchase {
            id: "sp:LockedSeed".into(),
            display_name: "Locked Seed Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: "sub:LockedSub".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "i:TestSeed".into(),
                    quantity: 10,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 100,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Woodcutting", 1);

    let report = plan_seed_finder(
        &c,
        &SeedFinderRequest {
            profile,
            targets: vec![SeedTargetQty {
                item_id: "i:TestSeed".into(),
                quantity: 10,
            }],
            use_bank_stock: true,
            allow_shop_purchases: true,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("seed finder");
    assert!(
        report.steps.is_empty(),
        "shop purchase locked by category requirement must not be offered when include_locked=false"
    );
}

/// QUEST-5 + QUEST-RANCH-CAP:
/// - Non-Level entries in `VisualOnlyRequiredRequirements` gate `ready_to_start` and surface in
///   `custom_requirements` / `unmet_prerequisites`.
/// - `CompleteDungeon` handles missing `"Dungeon"` key without dropping the objective and
///   propagates lethality from earlier waves.
/// - Ranching capacity heuristic respects `display_requirements` and `ranching_categories`.
#[test]
fn quest5_and_ranch_cap_regressions() {
    let mut c = mk_basic_combat_catalog();
    // 1. VisualOnlyRequiredRequirements non-Level gating (e.g. QuestComplete + ItemFound)
    c.items
        .insert("i:Relic".into(), mk_item("i:Relic", "Ancient Relic", 0));
    c.quests.insert(
        "q:Prereq".into(),
        Quest {
            id: "q:Prereq".into(),
            display_name: "Prerequisite Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![],
            }],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.quests.insert(
        "q:VisualGated".into(),
        Quest {
            id: "q:VisualGated".into(),
            display_name: "Visual Gated Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t1".into(),
                    goals: vec![json!({
                        "Type": "MelvorBase:CompleteDungeon",
                        "Data": { "MaxProgress": 2 }
                    })],
                    condition_goals: vec![],
                    cost_items: vec![],
                    cost_currencies: vec![],
                }],
            }],
            visual_required: QuestVisualRequirements {
                conditions: vec![
                    Requirement {
                        is_or: false,
                        kind: RequirementKind::QuestComplete {
                            quest_id: "q:Prereq".into(),
                        },
                    },
                    Requirement {
                        is_or: false,
                        kind: RequirementKind::ItemStatistic {
                            statistic_id: "MelvorBase:BankItemFoundStatistic".into(),
                            item_id: "i:Relic".into(),
                            value: 1.0,
                        },
                    },
                ],
                custom_conditions: vec![],
            },
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 2. Ranching land/enclosure gated by display_requirements & ranching_categories
    c.ranching_categories.insert(
        "rcat:Locked".into(),
        RecipeCategory {
            id: "rcat:Locked".into(),
            display_name: "Locked Category".into(),
            icon: String::new(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Ranching".into(),
                    level: 90,
                },
            }],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "land:LockedDisplay".into(),
        RanchingLand {
            id: "land:LockedDisplay".into(),
            display_name: "Locked Land".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Ranching".into(),
                    level: 90,
                },
            }],
        },
    );
    c.ranching_enclosures.insert(
        "enc:LockedCat".into(),
        RanchingEnclosure {
            id: "enc:LockedCat".into(),
            display_name: "Locked Enclosure".into(),
            icon: String::new(),
            category: Some("rcat:Locked".into()),
            animals: vec!["a:Cow".into()],
            animal_limit: 5,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "a:Cow".into(),
        RanchingAnimal {
            id: "a:Cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 100.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 60_000.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.quests.insert(
        "q:RanchNeed".into(),
        Quest {
            id: "q:RanchNeed".into(),
            display_name: "Ranch Level Need".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s1".into(),
                description: None,
                completed_description: None,
                tasks: vec![],
            }],
            visual_required: QuestVisualRequirements {
                conditions: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: "MelvorBase:Ranching".into(),
                        level: 50,
                    },
                }],
                custom_conditions: vec![],
            },
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 3. Multi-wave dungeon where wave 1 is lethal even though wave 2 boss is weak
    let mut lethal_stats = CombatStatsBlock::default();
    lethal_stats
        .stats
        .insert("MelvorBase:BaseMaxHitpoints".into(), 50.0);
    lethal_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 5000.0);
    lethal_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    let mut weak_stats = CombatStatsBlock::default();
    weak_stats
        .stats
        .insert("MelvorBase:BaseMaxHitpoints".into(), 20.0);
    weak_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 3000.0);
    for (eid, levels, stats) in [
        (
            "e:LethalWave1",
            BTreeMap::from([
                ("MelvorBase:Hitpoints".into(), 1),
                ("MelvorBase:Strength".into(), 99),
            ]),
            lethal_stats,
        ),
        (
            "e:WeakBoss",
            BTreeMap::from([
                ("MelvorBase:Hitpoints".into(), 1),
                ("MelvorBase:Strength".into(), 1),
            ]),
            weak_stats,
        ),
    ] {
        c.enemies.insert(
            eid.into(),
            Enemy {
                id: eid.into(),
                display_name: eid.into(),
                icon: String::new(),
                levels,
                stats,
                damage_type: Some("MelvorBase:Normal".into()),
                element: Some("MelvorBase:None".into()),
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
    }
    c.dungeons.insert(
        "d:TrapDungeon".into(),
        Dungeon {
            id: "d:TrapDungeon".into(),
            display_name: "Trap Dungeon".into(),
            icon: String::new(),
            category: "cat:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "e:LethalWave1".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "e:WeakBoss".into(),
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
    // 4. Single-count vs multi-count dungeon (wave.count = 3 must scale clear ETA by 3x)
    c.dungeons.insert(
        "d:SingleCountDungeon".into(),
        Dungeon {
            id: "d:SingleCountDungeon".into(),
            display_name: "Single Count Dungeon".into(),
            icon: String::new(),
            category: "cat:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "e:WeakBoss".into(),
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
    c.dungeons.insert(
        "d:MultiCountDungeon".into(),
        Dungeon {
            id: "d:MultiCountDungeon".into(),
            display_name: "Multi Count Dungeon".into(),
            icon: String::new(),
            category: "cat:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "e:WeakBoss".into(),
                    weight: 1.0,
                }],
                count: 3,
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    // 5. Multi-enemy wave with one valid enemy + one unresolvable positive-weight enemy
    c.dungeons.insert(
        "d:PartialUnkillableDungeon".into(),
        Dungeon {
            id: "d:PartialUnkillableDungeon".into(),
            display_name: "Partial Unkillable Dungeon".into(),
            icon: String::new(),
            category: "cat:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                enemies: vec![
                    DungeonWaveEnemy {
                        enemy_id: "e:WeakBoss".into(),
                        weight: 1.0,
                    },
                    DungeonWaveEnemy {
                        enemy_id: "e:DoesNotExist".into(),
                        weight: 1.0,
                    },
                ],
                count: 1,
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (qid, did) in [
        ("q:DungeonCheck", "d:TrapDungeon"),
        ("q:DungeonSingleCount", "d:SingleCountDungeon"),
        ("q:DungeonMultiCount", "d:MultiCountDungeon"),
        ("q:DungeonPartialInvalid", "d:PartialUnkillableDungeon"),
    ] {
        c.quests.insert(
            qid.into(),
            Quest {
                id: qid.into(),
                display_name: qid.into(),
                description: None,
                category: None,
                step_count: 1,
                ignore_completion: false,
                steps: vec![QuestStep {
                    id: "s1".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t1".into(),
                        goals: vec![json!({
                            "Type": "MelvorBase:CompleteDungeon",
                            "Data": { "Dungeon": did, "MaxProgress": 1 }
                        })],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                }],
                visual_required: QuestVisualRequirements::default(),
                visual_recommended: QuestVisualRequirements::default(),
                rewards: Default::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Ranching", 1);
    profile.set_skill_level("MelvorBase:Hitpoints", 10);
    profile.set_skill_level("MelvorBase:Attack", 30);
    profile.set_skill_level("MelvorBase:Strength", 30);

    let rep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest progression");

    let qv = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:VisualGated")
        .expect("VisualGated quest");
    // Unmet non-Level VisualOnlyRequiredRequirements (e.g. QuestComplete in MQ14/MQ17)
    // lock quest status so the quest is not counted in available_quests alongside unmet_prerequisites.
    assert_eq!(qv.status, QuestStatus::Locked);
    assert!(
        !qv.ready_to_start,
        "unmet non-Level VisualOnlyRequiredRequirements must block ready_to_start"
    );
    assert!(
        qv.unmet_prerequisites
            .iter()
            .any(|p| p == "Prerequisite Quest"),
        "QuestComplete in visual_required must appear in unmet_prerequisites"
    );
    assert!(
        !qv.custom_requirements.is_empty(),
        "ItemFound in visual_required must surface in custom_requirements"
    );
    assert_eq!(
        qv.steps[0].objectives.len(),
        1,
        "generic CompleteDungeon without Dungeon key must not be silently dropped"
    );

    let qr = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:RanchNeed")
        .expect("RanchNeed quest");
    assert!(
        qr.skill_requirements[0].best_method_name.is_none(),
        "Ranching land/enclosure locked by display_requirements/ranching_categories must yield 0 capacity"
    );

    let qd = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:DungeonCheck")
        .expect("DungeonCheck quest");
    let d_adv = qd.steps[0].objectives[0]
        .combat_advisory
        .as_ref()
        .expect("dungeon combat advisory");
    assert!(
        d_adv.lethal_oneshot_warning,
        "lethal earlier wave must propagate lethal_oneshot_warning onto dungeon advisory"
    );

    let qs = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:DungeonSingleCount")
        .expect("DungeonSingleCount quest");
    let qm = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:DungeonMultiCount")
        .expect("DungeonMultiCount quest");
    let eta_1 = qs.steps[0].objectives[0].estimated_hours;
    let eta_3 = qm.steps[0].objectives[0].estimated_hours;
    assert!(eta_1 > 0.0, "single-count dungeon ETA must be positive");
    assert!(
        (eta_3 - eta_1 * 3.0).abs() < 1e-6,
        "wave.count = 3 must scale dungeon ETA by 3x (eta_1={eta_1}, eta_3={eta_3})"
    );

    let qp = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:DungeonPartialInvalid")
        .expect("DungeonPartialInvalid quest");
    assert!(
        qp.steps[0].objectives[0]
            .detail
            .contains("ETA unavailable for current profile"),
        "multi-enemy wave with an unresolvable positive-weight enemy must mark ETA unavailable, got {:?}",
        qp.steps[0].objectives[0].detail
    );
    assert!(
        qp.fast_path_tips
            .iter()
            .any(|t| t.contains("Timing is incomplete")),
        "invalid multi-enemy wave must emit incomplete timing tip, got {:?}",
        qp.fast_path_tips
    );
    assert_eq!(
        qp.steps[0].objectives[0].estimated_hours, 0.0,
        "invalid multi-enemy wave must not fabricate a fallback ETA"
    );
    assert_eq!(
        qp.steps[0].objectives[0]
            .combat_advisory
            .as_ref()
            .expect("partial wave advisory")
            .estimated_total_hours,
        0.0
    );
}

/// THIEV-1, THIEV-2, THIEV-3:
/// - `extract_thieving_mods` respects `condition`, `scaling`, `from_context`, and rejects
///   non-string / mismatched `local_context`.
/// - `compute_player_max_hp` honors `populate_profile_bonus_events`.
/// - Stealth threshold `.ceil()` uses `- 1e-9` epsilon guard for IEEE-754 products.
#[test]
fn thiev1_2_3_advisory_conditions_bonus_events_and_epsilon_ceil() {
    let mut c = mk_basic_combat_catalog();
    // Active Astrology bonus event granting +500 FlatMaxHitpoints
    c.astrology_bonuses_events.insert(
        "ev:HpStar".into(),
        AstrologyBonusesEvent {
            id: "ev:HpStar".into(),
            display_name: "HP Star".into(),
            icon: String::new(),
            event_type: "MelvorBase:Bonus".into(),
            chance: 0.1,
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "FlatMaxHitpoints".into(),
                    },
                    value: 500.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            charges: 10,
            consumes_on: vec![],
            requirements: vec![],
        },
    );

    // Item with unmet DaySegment condition (Night when pinned to Day) -> must NOT be suggested
    let mut night_ring = mk_item("i:NightRing", "Night Ring", 1);
    night_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".into(),
                    name: "FlatStealth".into(),
                },
                value: 50.0,
                local_context: None,
                from_context: None,
                condition: Some(TypedData {
                    kind: "MelvorBase:DaySegment".into(),
                    data: json!({ "DaySegment": "MelvorBase:Night" }),
                }),
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("i:NightRing".into(), night_ring);

    // Item with non-string local_context value -> must NOT be suggested
    let mut bad_ctx_ring = mk_item("i:BadCtxRing", "Bad Ctx Ring", 1);
    bad_ctx_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".into(),
                    name: "FlatStealth".into(),
                },
                value: 50.0,
                local_context: Some(json!({ "UnknownObj": { "Nested": 1 } })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("i:BadCtxRing".into(), bad_ctx_ring);

    // Item with Level scaling (+2 FlatStealth per Thieving level)
    let mut scaled_ring = mk_item("i:ScaledRing", "Scaled Ring", 1);
    scaled_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".into(),
                    name: "FlatStealth".into(),
                },
                value: 2.0,
                local_context: Some(json!("MelvorBase:Thieving")),
                from_context: None,
                condition: None,
                scaling: Some(TypedData {
                    kind: "MelvorBase:Level".into(),
                    data: json!({ "Skill": "MelvorBase:Thieving" }),
                }),
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("i:ScaledRing".into(), scaled_ring);

    // Item with live MelvorBase.json LocalContext shape (explicit JSON `null`s for unconstrained fields)
    let mut live_null_ring = mk_item("i:LiveNullCtxRing", "Live Null Ctx Ring", 1);
    live_null_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".into(),
                    name: "FlatStealth".into(),
                },
                value: 35.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Thieving", "Component": "Action" },
                    "Recipe": null,
                    "Category": null,
                    "RecipeType": null
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("i:LiveNullCtxRing".into(), live_null_ring);

    // Item with matching RecipeType + null siblings -> MUST be suggested for NPC recipe
    let mut npc_ring = mk_item("i:NpcOnlyRing", "NPC Only Ring", 1);
    npc_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".into(),
                    name: "FlatStealth".into(),
                },
                value: 20.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Thieving", "Component": "Action" },
                    "Recipe": null,
                    "Category": null,
                    "RecipeType": "MelvorBase:NPC"
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("i:NpcOnlyRing".into(), npc_ring);

    // Item with non-matching RecipeType ("MelvorBase:Chest") + null siblings -> MUST NOT be suggested for NPC recipe
    let mut chest_ring = mk_item("i:ChestOnlyRing", "Chest Only Ring", 1);
    chest_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".into(),
                    name: "FlatStealth".into(),
                },
                value: 99.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Thieving", "Component": "Action" },
                    "Recipe": null,
                    "Category": null,
                    "RecipeType": "MelvorBase:Chest"
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert("i:ChestOnlyRing".into(), chest_ring);

    // IEEE-754 edge case: perception = 130.0, threshold = 0.9:
    // 0.9_f64 * (100.0 + 130.0) - 100.0 = 107.00000000000003!
    // At Thieving Lv 107 (stealth = 107.0), stealth_needed_for_threshold MUST be 0!
    let recipe = ThievingRecipe {
        id: "r:IEEE".into(),
        display_name: "IEEE NPC".into(),
        icon: String::new(),
        category: "loc:Town".into(),
        recipe_type: Some("MelvorBase:NPC".into()),
        base_experience: 100.0,
        base_interval: 2000.0,
        stages: 1,
        damage: 10,
        perception: 130.0,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 0.0,
        common_drop_table: vec![],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![],
        access_requirements: vec![],
        display_requirements: vec![],
    };

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 107);
    profile.set_skill_level("MelvorBase:Hitpoints", 10); // base 100 HP + 500 from event = 600 HP
    profile.time_weather = TimeWeatherConfig::Pinned {
        day_segment: Some("MelvorBase:Day".into()),
        weather_type: None,
    };
    profile.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "ev:HpStar".into(),
        charges_left: 5,
        is_activated: true,
    });

    let adv = evaluate_thieving_advisory(&c, &profile, &SkillLoadout::default(), &recipe, 0.9);

    // THIEV-3: exact boundary must require 0 extra stealth
    assert!(adv.meets_threshold);
    assert_eq!(
        adv.stealth_needed_for_threshold, 0,
        "IEEE-754 0.9 * 230 - 100 must not ceil to 108"
    );

    // THIEV-2: Astrology bonus event +500 HP must be included in max_hitpoints (100 + 500 = 600)
    assert!(
        (adv.max_hitpoints - 600.0).abs() < 1e-6,
        "expected 600.0 max HP with active Astrology bonus event, got {}",
        adv.max_hitpoints
    );

    // THIEV-1: NightRing (unmet DaySegment) & BadCtxRing (non-string local_context) excluded;
    // ScaledRing (+2 * 107 = +214 FlatStealth) included with scaled value!
    assert!(
        !adv.suggestions.iter().any(|s| s.id == "i:NightRing"),
        "NightRing must not be suggested when pinned to Day"
    );
    assert!(
        !adv.suggestions.iter().any(|s| s.id == "i:BadCtxRing"),
        "BadCtxRing with non-string local_context must not be suggested"
    );
    let scaled_sugg = adv
        .suggestions
        .iter()
        .find(|s| s.id == "i:ScaledRing")
        .expect("ScaledRing should be suggested");
    assert!(
        (scaled_sugg.flat_stealth - 214.0).abs() < 1e-6,
        "ScaledRing flat_stealth must be scaled by Thieving level (2 * 107 = 214), got {}",
        scaled_sugg.flat_stealth
    );
    let live_null_sugg = adv
        .suggestions
        .iter()
        .find(|s| s.id == "i:LiveNullCtxRing")
        .expect("Live-shape null LocalContext ring must be suggested");
    assert!((live_null_sugg.flat_stealth - 35.0).abs() < 1e-6);
    assert!(
        adv.suggestions.iter().any(|s| s.id == "i:NpcOnlyRing"),
        "Matching RecipeType with null sibling keys must be suggested"
    );
    assert!(
        !adv.suggestions.iter().any(|s| s.id == "i:ChestOnlyRing"),
        "Non-matching RecipeType with null sibling keys must NOT be suggested"
    );
}

/// CHAIN-11: `"MelvorBase:GP"` alias is normalized to `"MelvorBase:GoldPieces"` so selling
/// harvested logs funds a `"MelvorBase:GP"` target currency.
#[test]
fn chain11_gp_alias_resolves_sell_item_funding() {
    let mut c = mk_basic_combat_catalog();
    c.items
        .insert("i:OakLog".into(), mk_item("i:OakLog", "Oak Log", 25));
    c.woodcutting_recipes.insert(
        "wc:Oak".into(),
        WoodcuttingRecipe {
            id: "wc:Oak".into(),
            display_name: "Oak".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "i:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Woodcutting", 10);
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Currency {
            currency_id: "MelvorBase:GP".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(50);
    req.fund_gp = true;
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let runner = SimRunner::new(Arc::new(c), req.profile.clone());
    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("MelvorBase:GP alias must resolve sell-item GP funding");
    assert!(
        report.blocked_reason.is_none(),
        "GP alias funding must not be blocked: {:?}",
        report.blocked_reason
    );
    assert!(
        report.goal_completed_trials.unwrap_or(0) > 0,
        "at least one trial must complete the 50 GP target via selling Oak Logs"
    );
}

/// CHAIN-11 (synthetic `"MelvorBase:GP"` catalog): `sales::currency_sources` resolves
/// `"MelvorBase:GP"` against `catalog.currencies` instead of overwriting it to `"MelvorBase:GoldPieces"`.
#[test]
fn chain11_synthetic_gp_catalog_resolves_sales_currency_sources() {
    let mut c = mk_basic_combat_catalog();
    c.currencies.remove("MelvorBase:GoldPieces");
    c.currencies.insert(
        "MelvorBase:GP".into(),
        Currency {
            id: "MelvorBase:GP".into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    let mut oak = mk_item("i:OakLog", "Oak Log", 25);
    oak.sells_for.currency_id = "MelvorBase:GP".into();
    c.items.insert("i:OakLog".into(), oak);
    c.woodcutting_recipes.insert(
        "wc:Oak".into(),
        WoodcuttingRecipe {
            id: "wc:Oak".into(),
            display_name: "Oak".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "i:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Also add an NPC Thieving recipe granting MelvorBase:GP so acquisition_index.sources_for_currency is exercised.
    c.thieving_recipes.insert(
        "th:Pickpocket".into(),
        ThievingRecipe {
            id: "th:Pickpocket".into(),
            display_name: "Pickpocket".into(),
            icon: String::new(),
            category: "loc:Town".into(),
            recipe_type: Some("MelvorBase:NPC".into()),
            base_experience: 10.0,
            base_interval: 2000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(mi2_data::CurrencyRange {
                currency_id: "MelvorBase:GP".into(),
                min_quantity: 20,
                max_quantity: 20,
            }),
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Woodcutting", 10);
    profile.set_skill_level("MelvorBase:Thieving", 50);
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Currency {
            currency_id: "MelvorBase:GP".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(50);
    req.fund_gp = false;
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let runner = SimRunner::new(Arc::new(c), req.profile.clone());
    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("synthetic MelvorBase:GP catalog must resolve currency sources");
    assert!(
        report.blocked_reason.is_none(),
        "synthetic MelvorBase:GP catalog must not be blocked: {:?}",
        report.blocked_reason
    );
    assert!(report.goal_completed_trials.unwrap_or(0) > 0);
}

/// DATA-10 (Quest Planner step-scoping): active multi-task quest step with `active_quest_step_progress`
/// (Task 0 active, Task 1 inactive) must still discover and time Task 1's step-gated recipe.
#[test]
fn data10_quest_planner_step_scoping_clears_active_step_progress() {
    let mut c = mk_basic_combat_catalog();
    c.skills.insert(
        "MelvorBase:Smithing".into(),
        mk_skill("MelvorBase:Smithing", "Smithing", false),
    );
    c.items
        .insert("i:QuestOre".into(), mk_item("i:QuestOre", "Quest Ore", 5));
    c.items
        .insert("i:QuestBar".into(), mk_item("i:QuestBar", "Quest Bar", 15));
    c.artisan_recipes.insert(
        "art:Task1Bar".into(),
        mi2_data::ArtisanRecipe {
            id: "art:Task1Bar".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Task 1 Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "i:QuestOre".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![mi2_data::ChanceItemQty {
                item_id: "i:QuestBar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::QuestStepActive {
                    quest_id: "q:MultiTask".into(),
                    step: 0,
                    task: Some(1),
                    goal_id_incomplete: None,
                },
            }],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.quests.insert(
        "q:MultiTask".into(),
        Quest {
            id: "q:MultiTask".into(),
            display_name: "Multi Task Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![
                    QuestStepTask {
                        id: "t0".into(),
                        goals: vec![],
                        condition_goals: vec![],
                        cost_items: vec![ItemQty {
                            item_id: "i:QuestOre".into(),
                            quantity: 2,
                        }],
                        cost_currencies: vec![],
                    },
                    QuestStepTask {
                        id: "t1".into(),
                        goals: vec![json!({
                            "Type": "MelvorBase:ArtisanCreateRecipe",
                            "Data": { "Recipe": "art:Task1Bar", "MaxProgress": 3 }
                        })],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    },
                ],
            }],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Smithing", 10);
    profile.owned_pool.set_bank_quantity("i:QuestOre", 20);
    profile.active_quest_steps.insert("q:MultiTask".into(), 0);
    profile.active_quest_step_progress.insert(
        "q:MultiTask".into(),
        mi2_data::profile::ActiveQuestStepProgress {
            step: 0,
            tasks: BTreeMap::from([
                (
                    0,
                    mi2_data::profile::QuestTaskProgress {
                        task_index: 0,
                        task_id: Some("t0".into()),
                        is_active: true,
                        is_complete: false,
                        goals: BTreeMap::new(),
                    },
                ),
                (
                    1,
                    mi2_data::profile::QuestTaskProgress {
                        task_index: 1,
                        task_id: Some("t1".into()),
                        is_active: false,
                        is_complete: false,
                        goals: BTreeMap::new(),
                    },
                ),
            ]),
        },
    );

    let rep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest progression");
    let q = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "q:MultiTask")
        .expect("MultiTask quest");
    assert_eq!(q.status, QuestStatus::InProgress);
    let task1_obj = q.steps[0]
        .objectives
        .iter()
        .find(|o| o.title.contains("Task 1 Bar"))
        .expect("Task 1 Bar objective must be discovered");
    assert!(
        task1_obj.estimated_hours > 0.0 && task1_obj.estimated_hours.is_finite(),
        "Task 1 Bar must have finite positive ETA despite Task 1 being inactive in active_quest_step_progress, got {}",
        task1_obj.estimated_hours
    );
    assert!(
        !q.fast_path_tips
            .iter()
            .any(|t| t.contains("Timing is incomplete")),
        "Quest Planner must clear active_quest_step_progress for active quest step scoping, got tips {:?}",
        q.fast_path_tips
    );
}

/// Live-catalog regression test for THIEV-1: `evaluate_thieving_advisory` must return
/// non-empty suggestions on live `MelvorBase.json` where 57/57 ThievingAction modifiers
/// serialize unconstrained `LocalContext` fields as explicit JSON `null`.
#[test]
#[ignore = "set MI2_BASE_JSON to the extracted game catalog"]
fn live_thiev1_advisory_returns_suggestions() {
    let path = std::env::var("MI2_BASE_JSON").expect("MI2_BASE_JSON must be set");
    let data = std::fs::read_to_string(path).expect("read MelvorBase.json");
    let catalog =
        mi2_data::load_catalog_from_str(&data, "", Default::default()).expect("load catalog");
    let recipe = catalog
        .thieving_recipes
        .values()
        .find(|r| r.recipe_type.as_deref() == Some("MelvorBase:NPC"))
        .expect("at least one live NPC thieving recipe");

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Cooking", 10);
    profile.set_skill_level("MelvorBase:Thieving", 60);
    profile.set_skill_level("MelvorBase:Hitpoints", 60);

    let adv = evaluate_thieving_advisory(&catalog, &profile, &SkillLoadout::default(), recipe, 0.9);
    assert!(
        !adv.suggestions.is_empty(),
        "THIEV-1 regression: live MelvorBase.json returned zero Thieving advisory suggestions for `{}`",
        recipe.id
    );
}
