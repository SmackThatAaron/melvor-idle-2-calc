use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout, SkillProgress,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ComponentModifier, CookingRecipe, CostBundle, CurrencyQty, CurrencyRange, FoodCapability,
    GameCatalog, Item, ItemCapabilities, ItemQty, ModifierBundle, OpenableCapability,
    RanchingAnimal, RanchingEnclosure, RanchingLand, Skill, StatKey, ThievingRecipe,
    ToolbeltCapability, ToolbeltSlot, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::ObjectiveMetric;
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner};
use mi2_sim::skills::thieving::evaluate_thieving_analytical;

#[path = "support/skill_access.rs"]
mod skill_access;

// Preserve the intended low levels and empty bank for depletion checks.
// Only the two lifetime counters required to enter combat are earned.
fn combat_profile() -> PlayerProfile {
    let mut p = PlayerProfile::default();
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    p
}

fn live_catalog_path() -> PathBuf {
    std::env::var("MI2_BASE_JSON")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|h| Path::new(&h).join(".cache/melvor-idle-2-calc/MelvorBase.json"))
        })
        .unwrap_or_default()
}

fn load_live_catalog() -> Option<Arc<GameCatalog>> {
    let path = live_catalog_path();
    if !path.exists() {
        return None;
    }
    let raw = std::fs::read_to_string(path).ok()?;
    Some(Arc::new(
        mi2_data::load_catalog_from_str(&raw, "", HashMap::new()).ok()?,
    ))
}

fn mk_skill(id: &str, name: &str) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat: false,
        requirements: vec![],
    }
}

fn mk_item(id: &str, name: &str, gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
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

#[test]
fn synthetic_meat_bait_is_never_endless_while_core_producers_are_endless() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Cooking", "Cooking"),
        ("MelvorBase:Ranching", "Ranching"),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name));
    }
    c.items.insert(
        "MelvorBase:NormalLog".into(),
        mk_item("MelvorBase:NormalLog", "Normal Log", 2),
    );
    c.items.insert(
        "MelvorBase:RawMeat".into(),
        mk_item("MelvorBase:RawMeat", "Raw Meat", 1),
    );
    c.items.insert(
        "MelvorBase:MeatBait".into(),
        mk_item("MelvorBase:MeatBait", "Meat Bait", 5),
    );

    c.woodcutting_recipes.insert(
        "MelvorBase:NormalTree".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:NormalTree".into(),
            display_name: "Normal Tree".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "MelvorBase:Land1".into(),
        RanchingLand {
            id: "MelvorBase:Land1".into(),
            display_name: "Pasture".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "MelvorBase:Enc1".into(),
        RanchingEnclosure {
            id: "MelvorBase:Enc1".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["MelvorBase:Sheep".into()],
            animal_limit: 5,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "MelvorBase:Sheep".into(),
        RanchingAnimal {
            id: "MelvorBase:Sheep".into(),
            display_name: "Sheep".into(),
            display_name_plural: None,
            icon: String::new(),
            category: Some("MelvorBase:Animals".into()),
            base_experience: 34.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 36_000_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "MelvorBase:RawMeat".into(),
                quantity: 2,
            }],
            eats: vec![],
            treats: vec![],
            pack_satisfaction_bonuses: vec![],
            requires_pets: false,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.cooking_recipes.insert(
        "MelvorBase:MeatBait".into(),
        CookingRecipe {
            id: "MelvorBase:MeatBait".into(),
            display_name: "Meat Bait".into(),
            icon: String::new(),
            category: Some("MelvorBase:Bait".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            difficulty: 1.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RawMeat".into(),
                    quantity: 3,
                }],
                currencies: vec![],
            },
            products: vec![mi2_data::ChanceItemQty {
                item_id: "MelvorBase:MeatBait".into(),
                quantity: 4,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Woodcutting", 50);
    profile.set_skill_level("MelvorBase:Cooking", 50);
    profile.set_skill_level("MelvorBase:Ranching", 50);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:RawMeat", 300);
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".into());
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".into(),
        mi2_data::profile::RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:Enc1".into(),
            active_upgrades: Default::default(),
            animals: vec![],
            auto_buy_animals: Default::default(),
        },
    );

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let token = SimJobToken::new();

    for use_bank in [true, false] {
        let cook_rows = runner
            .rank_skill_methods_with_config(
                &profile,
                Some("MelvorBase:Cooking"),
                ObjectiveMetric::TrueNetGpPerHr,
                RankingSimOptions {
                    use_bank_stock: use_bank,
                    optimize_owned_gear: false,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 12.0,
                    trials: 4,
                    ..Default::default()
                },
                &token,
                |_| {},
            )
            .unwrap();
        let bait = cook_rows
            .iter()
            .find(|r| r.target_id == "MelvorBase:MeatBait")
            .expect("MeatBait row");
        assert!(
            !bait.is_endless,
            "MeatBait requires RawMeat so it must never be Endless (use_bank={use_bank}): {bait:?}"
        );
        assert_eq!(bait.uses_bank_stock, use_bank);
        if !use_bank {
            assert!(
                bait.sustainable_hours.is_none(),
                "Renewable No-Bank MeatBait should have sustainable_hours=None: {bait:?}"
            );
            assert!(
                bait.blocked_reason.is_none(),
                "MeatBait blocked={:?}",
                bait.blocked_reason
            );
        }

        let wc_rows = runner
            .rank_skill_methods_with_config(
                &profile,
                Some("MelvorBase:Woodcutting"),
                ObjectiveMetric::TrueNetGpPerHr,
                RankingSimOptions {
                    use_bank_stock: use_bank,
                    optimize_owned_gear: false,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 12.0,
                    trials: 4,
                    ..Default::default()
                },
                &token,
                |_| {},
            )
            .unwrap();
        let tree = wc_rows
            .iter()
            .find(|r| r.target_id == "MelvorBase:NormalTree")
            .expect("NormalTree row");
        assert!(
            tree.is_endless,
            "NormalTree core producer must be Endless: {tree:?}"
        );

        let ranch_rows = runner
            .rank_skill_methods_with_config(
                &profile,
                Some("MelvorBase:Ranching"),
                ObjectiveMetric::TrueNetGpPerHr,
                RankingSimOptions {
                    use_bank_stock: use_bank,
                    optimize_owned_gear: false,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 12.0,
                    trials: 4,
                    ..Default::default()
                },
                &token,
                |_| {},
            )
            .unwrap();
        let sheep = ranch_rows
            .iter()
            .find(|r| r.target_id == "MelvorBase:Sheep")
            .expect("Sheep row");
        assert!(
            sheep.is_endless,
            "Zero-feed Sheep core producer must be Endless: {sheep:?}"
        );
    }
}

#[test]
fn synthetic_thieving_exact_ev_lethal_gate_fixed_duration_and_per_target_opt() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        mk_skill("MelvorBase:Thieving", "Thieving"),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        mk_skill("MelvorBase:Hitpoints", "Hitpoints"),
    );
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingTool".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingTool".into(),
            display_name: "Tool".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingTool".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingTorso".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingTorso".into(),
            display_name: "Torso".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingTorso".into(),
            unlock_requirements: vec![],
        },
    );

    c.items
        .insert("i:RareLoot".into(), mk_item("i:RareLoot", "Rare Loot", 200));
    c.items.insert("i:Gem".into(), mk_item("i:Gem", "Gem", 500));
    c.items.insert(
        "i:Chest".into(),
        Item {
            id: "i:Chest".into(),
            display_name: "Openable Chest".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 5,
            },
            capabilities: ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![],
                    drop_table: vec![WeightedItemDrop {
                        item_id: "i:Gem".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                        weight: 1.0,
                    }],
                    requirements: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items.insert(
        "i:Food".into(),
        Item {
            id: "i:Food".into(),
            display_name: "Fish".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 2,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 200,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    // High stealth item (+200 Stealth) vs currency/perception item (+5% CurrencyLootChance, +10% Perception)
    c.items.insert(
        "i:StealthCloak".into(),
        Item {
            id: "i:StealthCloak".into(),
            display_name: "Stealth Cloak".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingTorso".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ThievingAction".into(),
                                name: "FlatStealth".into(),
                            },
                            value: 200.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items.insert(
        "i:FancyTop".into(),
        Item {
            id: "i:FancyTop".into(),
            display_name: "Fancy Top".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingTorso".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:ThievingAction".into(),
                                    name: "PercentCurrencyLootChance".into(),
                                },
                                value: 0.25,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:ThievingAction".into(),
                                    name: "PercentPerception".into(),
                                },
                                value: 0.20,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                        ],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );

    let safe_npc = ThievingRecipe {
        id: "MelvorBase:SafeNpc".into(),
        display_name: "Safe NPC".into(),
        icon: String::new(),
        category: "loc:Town".into(),
        recipe_type: Some("rt:NPC".into()),
        base_experience: 10.0,
        base_interval: 3000.0,
        stages: 1,
        perception: 20.0,
        damage: 25,
        base_currency_loot_chance: 0.5,
        currency_reward: Some(CurrencyRange {
            currency_id: "MelvorBase:GoldPieces".into(),
            min_quantity: 10,
            max_quantity: 10,
        }),
        base_common_loot_chance: 0.5,
        common_drop_table: vec![WeightedItemDrop {
            item_id: "i:RareLoot".into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.0,
        }],
        base_rare_loot_chance: 0.001,
        rare_drop_table: vec![WeightedItemDrop {
            item_id: "i:Chest".into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.0,
        }],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 1,
            },
        }],
        access_requirements: vec![],
        display_requirements: vec![],
    };
    let hard_npc = ThievingRecipe {
        id: "MelvorBase:HardNpc".into(),
        display_name: "Hard NPC".into(),
        icon: String::new(),
        category: "loc:Town".into(),
        recipe_type: Some("rt:NPC".into()),
        base_experience: 50.0,
        base_interval: 3000.0,
        stages: 1,
        perception: 240.0,
        damage: 200,
        base_currency_loot_chance: 0.8,
        currency_reward: Some(CurrencyRange {
            currency_id: "MelvorBase:GoldPieces".into(),
            min_quantity: 100,
            max_quantity: 100,
        }),
        base_common_loot_chance: 0.0,
        common_drop_table: vec![],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 1,
            },
        }],
        access_requirements: vec![],
        display_requirements: vec![],
    };
    let deadly_npc = ThievingRecipe {
        id: "MelvorBase:DeadlyNpc".into(),
        display_name: "Deadly NPC".into(),
        icon: String::new(),
        category: "loc:Town".into(),
        recipe_type: Some("rt:NPC".into()),
        base_experience: 100.0,
        base_interval: 3000.0,
        stages: 1,
        perception: 1000.0,
        damage: 9999,
        base_currency_loot_chance: 1.0,
        currency_reward: Some(CurrencyRange {
            currency_id: "MelvorBase:GoldPieces".into(),
            min_quantity: 5000,
            max_quantity: 5000,
        }),
        base_common_loot_chance: 0.0,
        common_drop_table: vec![],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 1,
            },
        }],
        access_requirements: vec![],
        display_requirements: vec![],
    };
    c.thieving_recipes
        .insert(safe_npc.id.clone(), safe_npc.clone());
    c.thieving_recipes
        .insert(hard_npc.id.clone(), hard_npc.clone());
    c.thieving_recipes
        .insert(deadly_npc.id.clone(), deadly_npc.clone());
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.owned_pool.mark_owned("i:StealthCloak");
    profile.owned_pool.mark_owned("i:FancyTop");
    profile.owned_pool.set_consumable_quantity("i:Food", 100);
    let lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new("i:Food", DepletionMode::Deplete)),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), lo);

    let runner = SimRunner::new(Arc::new(c.clone()), profile.clone());
    let token = SimJobToken::new();
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: true,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();

    // 1. SafeNPC matches exact analytical EV (including 0.1% openable Chest EV!) and is Endless
    let safe_row = rows.iter().find(|r| r.target_id == safe_npc.id).unwrap();
    let safe_lo = safe_row
        .recommended_loadout
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Thieving"));
    let an_safe = evaluate_thieving_analytical(&c, &profile, &safe_lo, &safe_npc);
    assert!(
        safe_row.is_endless,
        "100%-safe NPC with zero food consumed must be Endless"
    );
    assert!(
        (safe_row.active_hours - 24.0).abs() < 0.05,
        "100%-safe NPC must run full 24h in No Bank mode even with food equipped (got {})",
        safe_row.active_hours
    );
    assert!(
        (safe_row.true_net_gp_per_hr - an_safe.gross_gp_per_hr).abs() / an_safe.gross_gp_per_hr
            < 0.005,
        "SafeNPC GP/hr ({}) must match exact analytical EV ({})",
        safe_row.true_net_gp_per_hr,
        an_safe.gross_gp_per_hr
    );
    assert!(
        safe_row
            .drops
            .iter()
            .any(|d| d.item_id == "i:Chest" && d.is_openable_ev),
        "Rare openable Chest must appear in drops with EV flag"
    );

    // 2. Per-target Best Owned picks FancyTop on SafeNPC (100% safe anyway) and StealthCloak on HardNPC!
    let safe_torso = safe_lo
        .toolbelt
        .get("MelvorBase:ThievingTorso")
        .map(String::as_str);
    assert_eq!(safe_torso, Some("i:FancyTop"));
    let hard_row = rows.iter().find(|r| r.target_id == hard_npc.id).unwrap();
    let hard_torso = hard_row
        .recommended_loadout
        .as_ref()
        .and_then(|l| l.toolbelt.get("MelvorBase:ThievingTorso"))
        .map(String::as_str);
    assert_eq!(
        hard_torso,
        Some("i:StealthCloak"),
        "Per-target Best Owned must equip StealthCloak on high-perception HardNPC"
    );

    // 3. DeadlyNPC is cleanly gated as lethal / blocked / non-endless with rank_score == -1e12
    let deadly_row = rows.iter().find(|r| r.target_id == deadly_npc.id).unwrap();
    assert!(deadly_row.lethal_oneshot_warning);
    assert!(!deadly_row.is_endless);
    assert!(deadly_row.blocked_reason.is_some());
    assert_eq!(deadly_row.rank_score, -1e12);
    assert_eq!(deadly_row.true_net_gp_per_hr, 0.0);
}

#[test]
fn live_catalog_meat_bait_and_thieving_money_guide_sanity() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!("Skipping live catalog test (MelvorBase.json missing)");
        return;
    };
    let mut profile = PlayerProfile::default();
    profile.set_item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp", 20.);
    for s in [
        "MelvorBase:Woodcutting",
        "MelvorBase:Mining",
        "MelvorBase:Fishing",
        "MelvorBase:Cooking",
        "MelvorBase:Ranching",
        "MelvorBase:Hunting",
        "MelvorBase:Thieving",
        "MelvorBase:Hitpoints",
    ] {
        profile
            .skills
            .insert(s.to_string(), SkillProgress { level: 50, xp: 0.0 });
    }
    profile
        .owned_pool
        .set_currency("MelvorBase:GoldPieces", 1_000_000);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat2".into(), 1);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat3".into(), 1);
    profile
        .shop_purchases
        .insert("MelvorBase:RanchingLand1".into(), 1);

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // Meat Bait must NEVER be Endless in No Bank or Use Bank mode.
    for use_bank in [true, false] {
        let cook = runner
            .rank_skill_methods_with_config(
                &profile,
                Some("MelvorBase:Cooking"),
                ObjectiveMetric::TrueNetGpPerHr,
                RankingSimOptions {
                    use_bank_stock: use_bank,
                    optimize_owned_gear: false,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 24.0,
                    trials: 4,
                    ..Default::default()
                },
                &token,
                |_| {},
            )
            .unwrap();
        let mb = cook
            .iter()
            .find(|r| r.target_id == "MelvorBase:MeatBait")
            .expect("live MeatBait");
        assert!(
            !mb.is_endless,
            "live MeatBait must not be Endless (use_bank={use_bank}): {mb:?}"
        );
    }

    // Thieving with NO food: Citizen & Thug (100% safe at lv50) are Endless & match exact EV;
    // high-perception targets (<100% safe, no food) are gated lethal instead of ranking above Thug!
    let thiev = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let thug = thiev
        .iter()
        .find(|r| r.target_id == "MelvorBase:Thug")
        .expect("live Thug");
    assert!(thug.is_endless && !thug.lethal_oneshot_warning);
    let thug_recipe = catalog.thieving_recipes.get("MelvorBase:Thug").unwrap();
    let thug_an = evaluate_thieving_analytical(
        &catalog,
        &profile,
        &profile.loadout_for_skill("MelvorBase:Thieving"),
        thug_recipe,
    );
    assert!(
        (thug.true_net_gp_per_hr - thug_an.gross_gp_per_hr).abs() / thug_an.gross_gp_per_hr < 0.005,
        "live Thug ({}) vs analytical ({})",
        thug.true_net_gp_per_hr,
        thug_an.gross_gp_per_hr
    );
    assert_eq!(thiev[0].target_id, "MelvorBase:Thug");
    let chef = thiev
        .iter()
        .find(|r| r.target_id == "MelvorBase:Chef")
        .expect("live Chef");
    assert!(chef.lethal_oneshot_warning && !chef.is_endless && chef.blocked_reason.is_some());
}

#[test]
fn thieving_optimizer_unequips_harmful_gear_and_accounts_for_potion_burn() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        mk_skill("MelvorBase:Thieving", "Thieving"),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        mk_skill("MelvorBase:Hitpoints", "Hitpoints"),
    );
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingTorso".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingTorso".into(),
            display_name: "Torso".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingTorso".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingPotion".into(),
            display_name: "Potion".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingPotion".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "i:FancyTop".into(),
        Item {
            id: "i:FancyTop".into(),
            display_name: "Fancy Top".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingTorso".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ThievingAction".into(),
                                name: "PercentPerception".into(),
                            },
                            value: 0.50,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items.insert(
        "i:ExpensivePotion".into(),
        Item {
            id: "i:ExpensivePotion".into(),
            display_name: "Expensive Thieving Potion".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 5000,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingPotion".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ThievingAction".into(),
                                name: "FlatStealth".into(),
                            },
                            value: 2.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![mi2_data::TypedData {
                        kind: "MelvorBase:ThievingActionPerformed".into(),
                        data: serde_json::json!({
                            "Component": {"Entity": "MelvorBase:Thieving", "Component": "Action"},
                            "Chance": null,
                            "Recipe": null,
                            "RecipeType": null,
                            "SuccessfulActionOnly": false,
                            "FailedActionOnly": false,
                            "Conditions": null
                        }),
                    }],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    let npc = ThievingRecipe {
        id: "MelvorBase:TestNpc".into(),
        display_name: "Test NPC".into(),
        icon: String::new(),
        category: "loc:Town".into(),
        recipe_type: Some("rt:NPC".into()),
        base_experience: 10.0,
        base_interval: 3000.0,
        stages: 1,
        perception: 200.0,
        damage: 0,
        base_currency_loot_chance: 1.0,
        currency_reward: Some(CurrencyRange {
            currency_id: "MelvorBase:GoldPieces".into(),
            min_quantity: 50,
            max_quantity: 50,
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
    c.thieving_recipes.insert(npc.id.clone(), npc.clone());
    c.acquisition_index = AcquisitionIndex::build(&c);

    // 1. Harmful +Perception gear with NO alternative torso owned is unequipped.
    let mut prof_harmful = PlayerProfile::default();
    prof_harmful.set_skill_level("MelvorBase:Thieving", 10);
    prof_harmful.set_skill_level("MelvorBase:Hitpoints", 50);
    prof_harmful.owned_pool.mark_owned("i:FancyTop");
    let mut lo_harmful = SkillLoadout::default();
    lo_harmful
        .toolbelt
        .insert("MelvorBase:ThievingTorso".into(), "i:FancyTop".into());
    prof_harmful
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), lo_harmful);
    let (opt_lo, swaps) = mi2_sim::optimizer::optimize_owned_thieving_loadout(
        &c,
        &prof_harmful,
        &npc,
        ObjectiveMetric::TrueNetGpPerHr,
        false,
    )
    .expect("should unequip harmful FancyTop");
    assert!(swaps >= 1);
    assert!(
        !opt_lo.toolbelt.contains_key("MelvorBase:ThievingTorso"),
        "expected FancyTop to be unequipped, got {:?}",
        opt_lo.toolbelt
    );

    // 2. Unprofitable Deplete potion is refused when unequipped...
    let mut prof_pot = PlayerProfile::default();
    prof_pot.set_skill_level("MelvorBase:Thieving", 10);
    prof_pot.set_skill_level("MelvorBase:Hitpoints", 50);
    prof_pot
        .owned_pool
        .set_consumable_quantity("i:ExpensivePotion", 500);
    assert!(
        mi2_sim::optimizer::optimize_owned_thieving_loadout(
            &c,
            &prof_pot,
            &npc,
            ObjectiveMetric::TrueNetGpPerHr,
            true,
        )
        .is_none(),
        "must not equip unprofitable Deplete potion"
    );

    // ...and unequipped when already equipped!
    let mut lo_pot = SkillLoadout::default();
    lo_pot.toolbelt.insert(
        "MelvorBase:ThievingPotion".into(),
        "i:ExpensivePotion".into(),
    );
    lo_pot.potion = Some(ConsumableSlotConfig::new(
        "i:ExpensivePotion",
        DepletionMode::Deplete,
    ));
    prof_pot
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), lo_pot);
    let (opt_pot_lo, pot_swaps) = mi2_sim::optimizer::optimize_owned_thieving_loadout(
        &c,
        &prof_pot,
        &npc,
        ObjectiveMetric::TrueNetGpPerHr,
        true,
    )
    .expect("should unequip unprofitable Deplete potion");
    assert!(pot_swaps >= 1);
    assert!(
        !opt_pot_lo
            .toolbelt
            .contains_key("MelvorBase:ThievingPotion")
    );
    assert!(opt_pot_lo.potion.is_none());
}

#[test]
fn live_round2_p1_1_no_bank_passive_food_and_infinite_preservation() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!("Skipping live catalog test (MelvorBase.json missing)");
        return;
    };
    let mut base_profile = PlayerProfile::default();
    base_profile.set_skill_level("MelvorBase:Thieving", 50);
    base_profile.set_skill_level("MelvorBase:Hitpoints", 50);
    base_profile.set_skill_level("MelvorBase:Cooking", 10);
    base_profile
        .shop_purchases
        .insert("MelvorBase:AutoEat1".into(), 1);
    base_profile
        .shop_purchases
        .insert("MelvorBase:AutoEat2".into(), 1);
    base_profile
        .shop_purchases
        .insert("MelvorBase:AutoEat3".into(), 1);

    let runner = SimRunner::new(Arc::clone(&catalog), base_profile.clone());
    let token = SimJobToken::new();
    let opts = RankingSimOptions {
        use_bank_stock: false,
        optimize_owned_gear: false,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 24.0,
        trials: 8,
        ..Default::default()
    };

    let no_food_rows = runner
        .rank_skill_methods_with_config(
            &base_profile,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            opts,
            &token,
            |_| {},
        )
        .unwrap();
    let no_food_thug = no_food_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Thug")
        .unwrap();

    // Deplete CombinationPizza (1 in bank, Cooking Lv 10) must NOT grant free stealth/fortune.
    let mut dep_profile = base_profile.clone();
    dep_profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:CombinationPizza", 1);
    dep_profile.skill_loadouts.insert(
        "MelvorBase:Thieving".into(),
        SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:CombinationPizza",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        },
    );
    let dep_rows = runner
        .rank_skill_methods_with_config(
            &dep_profile,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            opts,
            &token,
            |_| {},
        )
        .unwrap();
    let dep_craftsman = dep_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Craftsman")
        .unwrap();
    assert!(dep_craftsman.lethal_oneshot_warning);
    assert!(!dep_craftsman.is_endless);
    assert_eq!(dep_craftsman.true_net_gp_per_hr, 0.0);

    let dep_thug = dep_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Thug")
        .unwrap();
    assert!(
        (dep_thug.true_net_gp_per_hr - no_food_thug.true_net_gp_per_hr).abs() < 1e-3,
        "No-Bank Deplete CombinationPizza must not grant free fortune on Thug: {} vs {}",
        dep_thug.true_net_gp_per_hr,
        no_food_thug.true_net_gp_per_hr
    );

    // Explicit Infinite CombinationPizza MUST stay preserved in No-Bank mode.
    let mut inf_profile = base_profile.clone();
    inf_profile.skill_loadouts.insert(
        "MelvorBase:Thieving".into(),
        SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:CombinationPizza",
                DepletionMode::Infinite,
            )),
            ..Default::default()
        },
    );
    let inf_rows = runner
        .rank_skill_methods_with_config(
            &inf_profile,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            opts,
            &token,
            |_| {},
        )
        .unwrap();
    let inf_craftsman = inf_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Craftsman")
        .unwrap();
    assert!(!inf_craftsman.lethal_oneshot_warning);
    assert!(inf_craftsman.blocked_reason.is_none());
    assert!(inf_craftsman.true_net_gp_per_hr > 0.0);
    let inf_thug = inf_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Thug")
        .unwrap();
    assert!(inf_thug.true_net_gp_per_hr > no_food_thug.true_net_gp_per_hr);
}

#[test]
fn live_round2_p1_2_combat_screener_infinite_and_prayer_endless() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!("Skipping live catalog test (MelvorBase.json missing)");
        return;
    };
    let mut profile = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Prayer",
    ] {
        profile.set_skill_level(s, 99);
    }
    profile.set_skill_level("MelvorBase:Cooking", 1);
    profile.set_skill_level("MelvorBase:Fishing", 1);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat1".into(), 1);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat2".into(), 1);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat3".into(), 1);
    profile.owned_pool.mark_owned("MelvorBase:BloodReapScythe");

    // 1. No-Bank + explicit Infinite CombinationPizza: Stage-1 rows must NOT be blocked,
    //    and Use-Bank Stage-1/Stage-2 must agree on is_endless == true.
    let mut inf_prof = profile.clone();
    let mut inf_lo = SkillLoadout::default();
    inf_lo.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    inf_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:CombinationPizza",
        DepletionMode::Infinite,
    ));
    inf_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), inf_lo);

    let runner = SimRunner::new(Arc::clone(&catalog), inf_prof.clone());
    let token = SimJobToken::new();
    let no_bank_rows = runner
        .rank_skill_methods_with_config(
            &inf_prof,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    assert!(
        no_bank_rows.len() > 20,
        "expected >20 combat rows so Stage-1 unrefined rows exist"
    );
    let blocked_inf: Vec<_> = no_bank_rows
        .iter()
        .filter(|r| r.blocked_reason.is_some())
        .map(|r| (&r.target_id, &r.blocked_reason))
        .collect();
    assert!(
        blocked_inf.is_empty(),
        "Infinite CombinationPizza must not be blocked in Stage-1 No-Bank: {blocked_inf:?}"
    );
    let not_endless_safe: Vec<_> = no_bank_rows
        .iter()
        .filter(|r| !r.lethal_oneshot_warning && r.death_probability <= 0.001 && !r.is_endless)
        .map(|r| &r.target_id)
        .collect();
    assert!(
        not_endless_safe.is_empty(),
        "Safe Infinite-only Combat rows must be Endless in both Stage-1 and Stage-2: {not_endless_safe:?}"
    );

    // 2. Active Deplete Prayer (0 food): burning PrayerPoints must be is_endless == false in
    //    both Stage-1 streamed rows and Stage-2 refined rows.
    let mut pray_prof = profile;
    pray_prof
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 10_000);
    let mut pray_lo = SkillLoadout::default();
    pray_lo.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    pray_lo
        .prayers
        .insert("MelvorBase:CombatSlot1".into(), "MelvorBase:Augury".into());
    pray_lo.prayer_depletion_mode = DepletionMode::Deplete;
    pray_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), pray_lo);

    let pray_runner = SimRunner::new(Arc::clone(&catalog), pray_prof.clone());
    let pray_rows = pray_runner
        .rank_skill_methods_with_config(
            &pray_prof,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    assert!(pray_rows.len() > 20);
    let false_endless: Vec<_> = pray_rows
        .iter()
        .filter(|r| r.is_endless)
        .map(|r| &r.target_id)
        .collect();
    assert!(
        false_endless.is_empty(),
        "Active Deplete Prayer combat rows must never be Endless: {false_endless:?}"
    );
}

#[test]
fn live_round2_p1_3_thieving_mid_run_depletion_matches_calculator() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!("Skipping live catalog test (MelvorBase.json missing)");
        return;
    };
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 99);
    profile.set_skill_level("MelvorBase:Hitpoints", 99);
    profile.set_skill_level("MelvorBase:Cooking", 10);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat1".into(), 1);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat2".into(), 1);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat3".into(), 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Shark", 10_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:SuperThievingPotionP2B", 5);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:SnakeskinCoinbag", 5);
    let mut lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:Shark",
            DepletionMode::Deplete,
        )),
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:SuperThievingPotionP2B",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    lo.toolbelt.insert(
        "MelvorBase:ThievingPotion".into(),
        "MelvorBase:SuperThievingPotionP2B".into(),
    );
    lo.toolbelt.insert(
        "MelvorBase:ThievingUtility1".into(),
        "MelvorBase:SnakeskinCoinbag".into(),
    );
    lo.extra_consumables.insert(
        "MelvorBase:ThievingUtility1".into(),
        ConsumableSlotConfig::new("MelvorBase:SnakeskinCoinbag", DepletionMode::Deplete),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), lo);

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 8,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();

    for tid in ["MelvorBase:Thug", "MelvorBase:Chef", "MelvorBase:Bandit"] {
        let row = rows.iter().find(|r| r.target_id == tid).unwrap_or_else(|| {
            panic!(
                "{tid} missing from {} rows: {:?}",
                rows.len(),
                rows.iter()
                    .map(|r| r.target_id.as_str())
                    .collect::<Vec<_>>()
            )
        });
        let mut req = mi2_sim::chain::ChainRequest::new(profile.clone(), row.target.clone());
        req.mode = mi2_sim::chain::CalcMode::SteadyState;
        req.use_bank_for_submaterials = true;
        req.steady_state_hours = 24.0;
        req.stage1_trials = 8;
        req.stage2_trials = 8;
        let calc = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
        assert!(
            calc.root
                .consumables
                .iter()
                .filter(|c| c.depleted_mid_run)
                .count()
                >= 2,
            "{tid}: expected both consumables depleted mid-run, got {:?}",
            calc.root.consumables
        );
        let rel_diff = (row.true_net_gp_per_hr - calc.true_net_gp_per_hr).abs()
            / calc.true_net_gp_per_hr.max(1.0);
        assert!(
            rel_diff < 0.03,
            "{tid}: Ranking ({}) diverged from Calculator ({}) by {:.2}%",
            row.true_net_gp_per_hr,
            calc.true_net_gp_per_hr,
            rel_diff * 100.0
        );
    }
}

#[test]
fn round2_p2_optimizer_consumable_guards_and_mixed_stealth_suggestion() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        mk_skill("MelvorBase:Thieving", "Thieving"),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        mk_skill("MelvorBase:Hitpoints", "Hitpoints"),
    );
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingPotion".into(),
            display_name: "Potion".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingPotion".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingUtility".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingUtility".into(),
            display_name: "Utility".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingUtility".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingTorso".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingTorso".into(),
            display_name: "Torso".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingTorso".into(),
            unlock_requirements: vec![],
        },
    );
    let action_trigger = vec![mi2_data::TypedData {
        kind: "MelvorBase:ThievingActionPerformed".into(),
        data: serde_json::json!({
            "Component": {"Entity": "MelvorBase:Thieving", "Component": "Action"}
        }),
    }];
    c.items.insert(
        "i:PriceyPot".into(),
        Item {
            id: "i:PriceyPot".into(),
            display_name: "Pricey Pot".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 5000,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingPotion".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ThievingAction".into(),
                                name: "FlatStealth".into(),
                            },
                            value: 5.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: action_trigger.clone(),
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items.insert(
        "i:Coinbag".into(),
        Item {
            id: "i:Coinbag".into(),
            display_name: "Coinbag".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingUtility".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ThievingAction".into(),
                                name: "PercentCurrencyReward".into(),
                            },
                            value: 0.50,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: action_trigger.clone(),
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items.insert(
        "i:HarmfulUtil".into(),
        Item {
            id: "i:HarmfulUtil".into(),
            display_name: "Harmful Utility".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingUtility".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ThievingAction".into(),
                                name: "PercentPerception".into(),
                            },
                            value: 0.50,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items.insert(
        "i:BonusPizza".into(),
        Item {
            id: "i:BonusPizza".into(),
            display_name: "Bonus Pizza".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 5,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 100,
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ThievingAction".into(),
                                name: "FlatFortune".into(),
                            },
                            value: 100.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items.insert(
        "i:MixedBad".into(),
        Item {
            id: "i:MixedBad".into(),
            display_name: "Mixed Bad".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingTorso".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:ThievingAction".into(),
                                    name: "FlatStealth".into(),
                                },
                                value: 5.0,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:ThievingAction".into(),
                                    name: "FlatPerception".into(),
                                },
                                value: 50.0,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                        ],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items
        .insert("i:Loot".into(), mk_item("i:Loot", "Loot", 100));
    let npc = ThievingRecipe {
        id: "MelvorBase:Npc".into(),
        display_name: "NPC".into(),
        icon: String::new(),
        category: "loc:Town".into(),
        recipe_type: Some("rt:NPC".into()),
        base_experience: 10.0,
        base_interval: 3000.0,
        stages: 1,
        perception: 40.0,
        damage: 0,
        base_currency_loot_chance: 1.0,
        currency_reward: Some(CurrencyRange {
            currency_id: "MelvorBase:GoldPieces".into(),
            min_quantity: 100,
            max_quantity: 100,
        }),
        base_common_loot_chance: 1.0,
        common_drop_table: vec![WeightedItemDrop {
            item_id: "i:Loot".into(),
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
    };
    c.thieving_recipes.insert(npc.id.clone(), npc.clone());
    c.acquisition_index = AcquisitionIndex::build(&c);

    // 1. SelfSustain + quantity_override == Some(0) grants no bonus and incurs no phantom burn cost.
    let mut prof_ss0 = PlayerProfile::default();
    prof_ss0.set_skill_level("MelvorBase:Thieving", 10);
    let mut pot_ss0 = ConsumableSlotConfig::new("i:PriceyPot", DepletionMode::SelfSustain);
    pot_ss0.quantity_override = Some(0);
    let mut lo_ss0 = SkillLoadout::default();
    lo_ss0
        .toolbelt
        .insert("MelvorBase:ThievingPotion".into(), "i:PriceyPot".into());
    lo_ss0.potion = Some(pot_ss0);
    prof_ss0
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), lo_ss0);
    assert!(
        mi2_sim::optimizer::optimize_owned_thieving_loadout(
            &c,
            &prof_ss0,
            &npc,
            ObjectiveMetric::TrueNetGpPerHr,
            true,
        )
        .is_none(),
        "SelfSustain with quantity_override=Some(0) must not be charged phantom burn cost"
    );

    // 2. Bare 0-stock Coinbag in toolbelt grants 0 bonus in evaluate_thieving_analytical.
    let mut prof_bare = PlayerProfile::default();
    prof_bare.set_skill_level("MelvorBase:Thieving", 50);
    let empty_lo = SkillLoadout::default();
    let mut bare_lo = SkillLoadout::default();
    bare_lo
        .toolbelt
        .insert("MelvorBase:ThievingUtility".into(), "i:Coinbag".into());
    let an_empty = evaluate_thieving_analytical(&c, &prof_bare, &empty_lo, &npc);
    let an_bare = evaluate_thieving_analytical(&c, &prof_bare, &bare_lo, &npc);
    assert_eq!(an_bare.gross_gp_per_hr, an_empty.gross_gp_per_hr);

    // 3. Passive-bonus food is equipped on 100%-safe targets when include_consumables == true.
    let mut prof_pizza = PlayerProfile::default();
    prof_pizza.set_skill_level("MelvorBase:Thieving", 50);
    prof_pizza
        .owned_pool
        .set_consumable_quantity("i:BonusPizza", 10);
    let (pizza_lo, _) = mi2_sim::optimizer::optimize_owned_thieving_loadout(
        &c,
        &prof_pizza,
        &npc,
        ObjectiveMetric::TrueNetGpPerHr,
        true,
    )
    .expect("should equip passive-bonus food on 100%-safe target");
    assert_eq!(
        pizza_lo.food.as_ref().map(|f| f.item_id.as_str()),
        Some("i:BonusPizza")
    );

    // 4. Unequipping removes extra_consumables keyed outside slot_id.
    let mut prof_extra = PlayerProfile::default();
    prof_extra.set_skill_level("MelvorBase:Thieving", 10);
    let mut lo_extra = SkillLoadout::default();
    lo_extra
        .toolbelt
        .insert("MelvorBase:ThievingUtility".into(), "i:HarmfulUtil".into());
    lo_extra.extra_consumables.insert(
        "wrong_key".into(),
        ConsumableSlotConfig::new("i:HarmfulUtil", DepletionMode::Infinite),
    );
    prof_extra
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), lo_extra);
    let (unequipped, _) = mi2_sim::optimizer::optimize_owned_thieving_loadout(
        &c,
        &prof_extra,
        &npc,
        ObjectiveMetric::TrueNetGpPerHr,
        false,
    )
    .expect("should unequip harmful utility");
    assert!(
        !unequipped
            .toolbelt
            .contains_key("MelvorBase:ThievingUtility")
    );
    assert!(unequipped.extra_consumables.is_empty());

    // 5. Mixed (+5 Stealth, +50 Perception) item is rejected by evaluate_thieving_advisory.
    let mut prof_mix = PlayerProfile::default();
    prof_mix.set_skill_level("MelvorBase:Thieving", 10);
    let adv = mi2_sim::thieving_advisor::evaluate_thieving_advisory(
        &c,
        &prof_mix,
        &SkillLoadout::default(),
        &npc,
        0.95,
    );
    assert!(
        !adv.suggestions.iter().any(|s| s.id == "i:MixedBad"),
        "Mixed item with net negative stealth-equivalent gain must not be suggested: {:?}",
        adv.suggestions
    );
}

#[test]
fn live_round3_p1_self_sustain_passive_food_blocked_in_use_bank_and_calculator() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!("Skipping live catalog test (MelvorBase.json missing)");
        return;
    };
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.set_skill_level("MelvorBase:Cooking", 10);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat1".into(), 1);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat2".into(), 1);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat3".into(), 1);
    profile.skill_loadouts.insert(
        "MelvorBase:Thieving".into(),
        SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:CombinationPizza",
                DepletionMode::SelfSustain,
            )),
            ..Default::default()
        },
    );

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 24.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();

    for tid in ["MelvorBase:Thug", "MelvorBase:Craftsman"] {
        let row = rows.iter().find(|r| r.target_id == tid).unwrap();
        assert!(
            row.blocked_reason.is_some(),
            "{tid} with uncookable SelfSustain CombinationPizza in Use Bank must be blocked: {row:?}"
        );
        assert!(!row.is_endless, "{tid} must not be Endless");
        assert_eq!(row.true_net_gp_per_hr, 0.0, "{tid} must not leak free GP");

        let mut req = mi2_sim::chain::ChainRequest::new(profile.clone(), row.target.clone());
        req.mode = mi2_sim::chain::CalcMode::SteadyState;
        req.use_bank_for_submaterials = true;
        req.steady_state_hours = 24.0;
        req.stage1_trials = 4;
        req.stage2_trials = 4;
        let calc = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
        assert!(
            calc.blocked_reason.is_some(),
            "Calculator for {tid} with uncookable SelfSustain CombinationPizza must be blocked"
        );
    }
}

#[test]
fn round3_p1_cookable_deplete_passive_food_keeps_supply_node_and_optimizer_sync() {
    let mut c = GameCatalog::default();
    for (sid, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Cooking", "Cooking"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
    ] {
        c.skills.insert(sid.into(), mk_skill(sid, name));
    }
    c.toolbelt_slots.insert(
        "MelvorBase:ThievingTorso".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingTorso".into(),
            display_name: "Torso".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingTorso".into(),
            unlock_requirements: vec![],
        },
    );
    c.items
        .insert("i:Herb".into(), mk_item("i:Herb", "Herb", 1));
    c.items
        .insert("i:GoldDrop".into(), mk_item("i:GoldDrop", "Coin", 100));
    c.items.insert(
        "i:StealthPizza".into(),
        Item {
            id: "i:StealthPizza".into(),
            display_name: "Stealth Pizza".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 10,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 200,
                    bonuses: Some(ModifierBundle {
                        component: vec![
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:ThievingAction".into(),
                                    name: "FlatStealth".into(),
                                },
                                value: 100.0,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:ThievingAction".into(),
                                    name: "FlatFortune".into(),
                                },
                                value: 50.0,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                        ],
                        ..Default::default()
                    }),
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.items.insert(
        "i:Cloak90".into(),
        Item {
            id: "i:Cloak90".into(),
            display_name: "Cloak 90".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:ThievingTorso".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ThievingAction".into(),
                                name: "FlatStealth".into(),
                            },
                            value: 90.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.woodcutting_recipes.insert(
        "r:Herb".into(),
        WoodcuttingRecipe {
            id: "r:Herb".into(),
            display_name: "Herb Bush".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 5.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "i:Herb".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.cooking_recipes.insert(
        "r:StealthPizza".into(),
        CookingRecipe {
            id: "r:StealthPizza".into(),
            display_name: "Stealth Pizza".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            difficulty: 1.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "i:Herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![mi2_data::ChanceItemQty {
                item_id: "i:StealthPizza".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Cooking".into(),
                    level: 10,
                },
            }],
            display_requirements: vec![],
        },
    );
    for (id, perc, dmg) in [
        ("MelvorBase:Safe", 30.0, 20),
        ("MelvorBase:Craft", 120.0, 60),
        ("MelvorBase:Chef", 230.0, 90),
    ] {
        c.thieving_recipes.insert(
            id.into(),
            ThievingRecipe {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: "loc:Town".into(),
                recipe_type: Some("rt:NPC".into()),
                base_experience: 10.0,
                base_interval: 3000.0,
                stages: 1,
                perception: perc,
                damage: dmg,
                base_currency_loot_chance: 1.0,
                currency_reward: Some(CurrencyRange {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    min_quantity: 50,
                    max_quantity: 50,
                }),
                base_common_loot_chance: 1.0,
                common_drop_table: vec![WeightedItemDrop {
                    item_id: "i:GoldDrop".into(),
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
    }
    c.acquisition_index = AcquisitionIndex::build(&c);

    // 1. Cookable (Cooking Lv 10) Deplete StealthPizza in No-Bank mode MUST keep Cooking supply
    //    node (even on Safe/Craft/Chef when 0 units are eaten) and stay synchronized with Best Owned.
    let mut prof_cook = PlayerProfile::default();
    prof_cook.set_skill_level("MelvorBase:Woodcutting", 10);
    prof_cook.set_skill_level("MelvorBase:Cooking", 10);
    prof_cook.set_skill_level("MelvorBase:Thieving", 50);
    prof_cook.set_skill_level("MelvorBase:Hitpoints", 50);
    prof_cook.owned_pool.mark_owned("i:Cloak90");
    prof_cook
        .owned_pool
        .set_consumable_quantity("i:StealthPizza", 1);
    prof_cook.skill_loadouts.insert(
        "MelvorBase:Thieving".into(),
        SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "i:StealthPizza",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        },
    );
    let runner = SimRunner::new(Arc::new(c.clone()), prof_cook.clone());
    let token = SimJobToken::new();
    let rows = runner
        .rank_skill_methods_with_config(
            &prof_cook,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: true,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    for tid in ["MelvorBase:Safe", "MelvorBase:Craft", "MelvorBase:Chef"] {
        let row = rows.iter().find(|r| r.target_id == tid).unwrap();
        assert!(
            row.blocked_reason.is_none(),
            "{tid}: {:?}",
            row.blocked_reason
        );
        assert!(
            !row.is_endless,
            "{tid} uses passive food supply so must not be Endless"
        );
        assert!(
            row.chain_steps
                .iter()
                .any(|s| s.target_id == "r:StealthPizza"),
            "{tid} must include Cooking supply step for StealthPizza: {:?}",
            row.chain_steps
        );
    }
    let chef = rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Chef")
        .unwrap();
    assert_eq!(
        chef.recommended_loadout
            .as_ref()
            .and_then(|l| l.toolbelt.get("MelvorBase:ThievingTorso"))
            .map(String::as_str),
        Some("i:Cloak90")
    );

    // 2. Uncookable (Cooking Lv 1) Deplete StealthPizza in No-Bank mode is stripped cleanly.
    let mut prof_nocook = prof_cook;
    prof_nocook.set_skill_level("MelvorBase:Cooking", 1);
    let rows_nc = runner
        .rank_skill_methods_with_config(
            &prof_nocook,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let nc_craft = rows_nc
        .iter()
        .find(|r| r.target_id == "MelvorBase:Craft")
        .unwrap();
    assert!(nc_craft.lethal_oneshot_warning && nc_craft.blocked_reason.is_some());
    let nc_safe = rows_nc
        .iter()
        .find(|r| r.target_id == "MelvorBase:Safe")
        .unwrap();
    let an_safe_no_food = evaluate_thieving_analytical(
        &c,
        &prof_nocook,
        &SkillLoadout::default(),
        c.thieving_recipes.get("MelvorBase:Safe").unwrap(),
    );
    assert!(
        (nc_safe.true_net_gp_per_hr - an_safe_no_food.gross_gp_per_hr).abs() < 1e-3,
        "Uncookable StealthPizza must not leak Fortune: {} vs {}",
        nc_safe.true_net_gp_per_hr,
        an_safe_no_food.gross_gp_per_hr
    );
}

#[test]
fn live_round3_p1_sibling_passive_bonus_food_agility_and_combat() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!("Skipping live catalog test (MelvorBase.json missing)");
        return;
    };
    let token = SimJobToken::new();

    // 1. Agility: Cooking Lv 15 + Deplete MulletStew (qty 5) on 100%-pass Climb1 in No-Bank mode
    //    must strip MulletStew so it leaks zero +2% XP bonus.
    let mut ag_base = PlayerProfile::default();
    ag_base.set_skill_level("MelvorBase:Agility", 99);
    ag_base.set_skill_level("MelvorBase:Cooking", 15);
    ag_base.set_skill_level("MelvorBase:Hitpoints", 99);
    let ag_runner = SimRunner::new(Arc::clone(&catalog), ag_base.clone());
    let ag_opts = RankingSimOptions {
        use_bank_stock: false,
        optimize_owned_gear: false,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 12.0,
        trials: 4,
        ..Default::default()
    };
    let ag_plain = ag_runner
        .rank_skill_methods_with_config(
            &ag_base,
            Some("MelvorBase:Agility"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            ag_opts,
            &token,
            |_| {},
        )
        .unwrap();
    let plain_climb = ag_plain
        .iter()
        .find(|r| r.target_id.starts_with("MelvorBase:Climb1"))
        .unwrap();

    let mut ag_stew = ag_base;
    ag_stew
        .owned_pool
        .set_consumable_quantity("MelvorBase:MulletStew", 5);
    ag_stew.skill_loadouts.insert(
        "MelvorBase:Agility".into(),
        SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:MulletStew",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        },
    );
    let ag_stew_rows = ag_runner
        .rank_skill_methods_with_config(
            &ag_stew,
            Some("MelvorBase:Agility"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            ag_opts,
            &token,
            |_| {},
        )
        .unwrap();
    let stew_climb = ag_stew_rows
        .iter()
        .find(|r| r.target_id == plain_climb.target_id)
        .unwrap();
    assert!(stew_climb.blocked_reason.is_none());
    assert!(
        (stew_climb.effective_target_xp_per_hr - plain_climb.effective_target_xp_per_hr).abs()
            / plain_climb.effective_target_xp_per_hr.max(1.0)
            < 0.005,
        "Uncookable No-Bank MulletStew must not leak XP bonus: {} vs {}",
        stew_climb.effective_target_xp_per_hr,
        plain_climb.effective_target_xp_per_hr
    );

    // 2. Combat (0 damage): Cooking Lv 10 + explicit SelfSustain CombinationPizza in No-Bank mode
    //    must be blocked in BOTH Stage-1 and Stage-2 (not Endless); Deplete must be stripped cleanly.
    let mut cb_base = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ] {
        cb_base.set_skill_level(s, 99);
    }
    cb_base.set_skill_level("MelvorBase:Cooking", 10);
    cb_base.set_skill_level("MelvorBase:Fishing", 1);
    cb_base.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    cb_base.owned_pool.mark_owned("MelvorBase:DragonPlatebody");

    let mut cb_ss = cb_base.clone();
    let mut lo_ss = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:CombinationPizza",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    lo_ss.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    lo_ss.equipment.insert(
        "MelvorBase:Torso".into(),
        "MelvorBase:DragonPlatebody".into(),
    );
    cb_ss
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_ss);

    let cb_runner = SimRunner::new(Arc::clone(&catalog), cb_ss.clone());
    let cb_opts = RankingSimOptions {
        use_bank_stock: false,
        optimize_owned_gear: false,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 12.0,
        trials: 4,
        ..Default::default()
    };
    let cb_ss_rows = cb_runner
        .rank_skill_methods_with_config(
            &cb_ss,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            cb_opts,
            &token,
            |_| {},
        )
        .unwrap();
    assert!(cb_ss_rows.len() > 20);
    let ss_unblocked: Vec<_> = cb_ss_rows
        .iter()
        .filter(|r| r.blocked_reason.is_none() || r.is_endless)
        .map(|r| (&r.target_id, &r.blocked_reason, r.is_endless))
        .collect();
    assert!(
        ss_unblocked.is_empty(),
        "Uncookable SelfSustain CombinationPizza must block all Stage-1/Stage-2 combat rows: {ss_unblocked:?}"
    );

    let mut cb_dep = cb_base;
    cb_dep
        .owned_pool
        .set_consumable_quantity("MelvorBase:CombinationPizza", 1);
    let mut lo_dep = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:CombinationPizza",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    lo_dep.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    lo_dep.equipment.insert(
        "MelvorBase:Torso".into(),
        "MelvorBase:DragonPlatebody".into(),
    );
    cb_dep
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_dep);
    let cb_dep_rows = cb_runner
        .rank_skill_methods_with_config(
            &cb_dep,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            cb_opts,
            &token,
            |_| {},
        )
        .unwrap();
    let mut lo_plain = SkillLoadout::default();
    lo_plain.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    lo_plain.equipment.insert(
        "MelvorBase:Torso".into(),
        "MelvorBase:DragonPlatebody".into(),
    );
    let mut cb_plain = cb_dep.clone();
    cb_plain.owned_pool.consumable_quantities.clear();
    cb_plain
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_plain);
    let cb_plain_rows = cb_runner
        .rank_skill_methods_with_config(
            &cb_plain,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            cb_opts,
            &token,
            |_| {},
        )
        .unwrap();
    let green = cb_dep_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:GreenSlime")
        .unwrap();
    let green_plain = cb_plain_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:GreenSlime")
        .unwrap();
    assert!(green.blocked_reason.is_none(), "{:?}", green.blocked_reason);
    assert!(
        (green.effective_target_xp_per_hr - green_plain.effective_target_xp_per_hr).abs() < 1e-6
            && (green.true_net_gp_per_hr - green_plain.true_net_gp_per_hr).abs() < 1e-6,
        "Uncookable Deplete CombinationPizza must be stripped cleanly to match no-food baseline: {:?} vs {:?}",
        (green.effective_target_xp_per_hr, green.true_net_gp_per_hr),
        (
            green_plain.effective_target_xp_per_hr,
            green_plain.true_net_gp_per_hr
        )
    );
}

#[test]
fn live_round3_p2_combat_screener_enabled_guard_and_slayer_enemy_override() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!("Skipping live catalog test (MelvorBase.json missing)");
        return;
    };
    let token = SimJobToken::new();

    // 1. Bare equipped IronArrows (with no Infinite ammo override) must fire arrows and never be
    //    tagged Endless in Use-Bank mode (nor masked by a disabled Infinite config on another slot).
    let mut prof_ammo = combat_profile();
    for s in [
        "MelvorBase:Ranged",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ] {
        prof_ammo.set_skill_level(s, 99);
    }
    prof_ammo.set_skill_level("MelvorBase:Fletching", 1);
    prof_ammo.set_skill_level("MelvorBase:Crafting", 1);
    prof_ammo.set_skill_level("MelvorBase:Woodcutting", 1);
    prof_ammo.set_skill_level("MelvorBase:Mining", 1);
    prof_ammo.owned_pool.mark_owned("MelvorBase:NormalBow");
    prof_ammo
        .owned_pool
        .set_consumable_quantity("MelvorBase:IronArrows", 500);
    let mut lo_ammo = SkillLoadout::default();
    lo_ammo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:NormalBow".into());
    lo_ammo
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:IronArrows".into());
    // Disabled Infinite config on a potion slot must not mark any consumed arrows/food Infinite.
    let mut disabled_food =
        ConsumableSlotConfig::new("MelvorBase:IronArrows", DepletionMode::Infinite);
    disabled_food.enabled = false;
    lo_ammo.food = Some(disabled_food);
    prof_ammo
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_ammo);

    let ammo_runner = SimRunner::new(Arc::clone(&catalog), prof_ammo.clone());
    let ammo_rows = ammo_runner
        .rank_skill_methods_with_config(
            &prof_ammo,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let active_ammo_rows: Vec<_> = ammo_rows
        .iter()
        .filter(|r| r.kills_per_hr.unwrap_or(0.0) > 0.0)
        .collect();
    assert!(
        active_ammo_rows.len() >= 15,
        "expected >=15 combat rows that fired arrows, got {}",
        active_ammo_rows.len()
    );
    let false_endless_ammo: Vec<_> = ammo_rows
        .iter()
        .filter(|r| r.is_endless)
        .map(|r| &r.target_id)
        .collect();
    assert!(
        false_endless_ammo.is_empty(),
        "Bare equipped IronArrows (and 0-kill fights) must never be Endless: {false_endless_ammo:?}"
    );

    // 2. SlayerMaster with an enemy override holding uncookable SelfSustain CombinationPizza
    //    (while default Combat loadout has no food) must be caught by Stage-1 screener.
    let mut prof_sl = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
    ] {
        prof_sl.set_skill_level(s, 99);
    }
    prof_sl.set_skill_level("MelvorBase:Cooking", 10);
    prof_sl.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    let mut base_cb = SkillLoadout::default();
    base_cb.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    prof_sl
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_cb.clone());
    let mut enemy_lo = base_cb;
    enemy_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:CombinationPizza",
        DepletionMode::SelfSustain,
    ));
    for eid in [
        "MelvorBase:Golbin",
        "MelvorBase:GolbinScout",
        "MelvorBase:MindGolbin",
        "MelvorBase:GolbinAmbusher",
        "MelvorBase:Hobgolbin",
    ] {
        prof_sl
            .slayer_preferences
            .enemy_loadouts
            .insert(eid.into(), enemy_lo.clone());
    }
    let sl_runner = SimRunner::new(Arc::clone(&catalog), prof_sl.clone());
    let stage1_batches = std::cell::RefCell::new(Vec::new());
    let sl_rows = sl_runner
        .rank_skill_methods_with_progress(
            &prof_sl,
            Some("MelvorBase:Slayer"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            true,
            &token,
            |batch| stage1_batches.borrow_mut().push(batch),
            |_, _, _| {},
        )
        .unwrap();
    let stage1_batches = stage1_batches.into_inner();
    assert!(
        !stage1_batches.is_empty(),
        "expected streamed Stage-1 batch for Slayer"
    );
    let kuren_s1 = stage1_batches[0]
        .iter()
        .find(|r| r.target_id == "MelvorBase:Kuren")
        .expect("Stage-1 Kuren row");
    assert!(
        kuren_s1.blocked_reason.is_some() && !kuren_s1.is_endless,
        "Stage-1 Kuren with uncookable SelfSustain CombinationPizza enemy override must be blocked and not Endless: {kuren_s1:?}"
    );
    let kuren = sl_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Kuren")
        .expect("Kuren row");
    assert!(
        kuren.blocked_reason.is_some() && !kuren.is_endless,
        "Kuren with uncookable SelfSustain CombinationPizza enemy override must be blocked and not Endless: {kuren:?}"
    );
}

#[test]
fn live_round4_p1_1_slayer_override_leak_and_blocked_enemy() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    // 1. P1-1a: Unobtainable Deplete ammo + non-passive food on enemy_loadouts in No-Bank mode
    //    must block Kuren in both Stage-1 and Stage-2 (no free unlimited IronArrows / Shark).
    let mut prof_leak = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Ranged",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
    ] {
        prof_leak.set_skill_level(s, 30);
    }
    for s in [
        "MelvorBase:Cooking",
        "MelvorBase:Fishing",
        "MelvorBase:Fletching",
        "MelvorBase:Smithing",
        "MelvorBase:Mining",
    ] {
        prof_leak.set_skill_level(s, 1);
    }
    prof_leak.owned_pool.mark_owned("MelvorBase:NormalBow");
    prof_leak
        .owned_pool
        .set_consumable_quantity("MelvorBase:IronArrows", 500);
    prof_leak
        .owned_pool
        .set_consumable_quantity("MelvorBase:Shark", 50);
    let base_cb = SkillLoadout::default();
    prof_leak
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_cb);
    let mut enemy_lo = SkillLoadout::default();
    enemy_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:NormalBow".into());
    enemy_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:IronArrows".into());
    enemy_lo.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:IronArrows",
        DepletionMode::Deplete,
    ));
    enemy_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Shark",
        DepletionMode::Deplete,
    ));
    for eid in [
        "MelvorBase:Golbin",
        "MelvorBase:GolbinScout",
        "MelvorBase:MindGolbin",
        "MelvorBase:GolbinAmbusher",
        "MelvorBase:Hobgolbin",
        "MelvorBase:EvilPlant",
        "MelvorBase:GiantChicken",
        "MelvorBase:MagicCow",
        "MelvorBase:Scarecrow",
        "MelvorBase:JackOLantern",
    ] {
        prof_leak
            .slayer_preferences
            .enemy_loadouts
            .insert(eid.into(), enemy_lo.clone());
    }
    let leak_runner = SimRunner::new(Arc::clone(&catalog), prof_leak.clone());
    let leak_s1 = std::cell::RefCell::new(Vec::new());
    let leak_rows = leak_runner
        .rank_skill_methods_with_progress(
            &prof_leak,
            Some("MelvorBase:Slayer"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            true,
            &token,
            |batch| leak_s1.borrow_mut().push(batch),
            |_, _, _| {},
        )
        .unwrap();
    let leak_s1 = leak_s1.into_inner();
    assert!(
        !leak_s1.is_empty(),
        "expected Stage-1 batch for Slayer leak test"
    );
    let kuren_leak_s1 = leak_s1[0]
        .iter()
        .find(|r| r.target_id == "MelvorBase:Kuren")
        .expect("Stage-1 Kuren row");
    assert!(
        kuren_leak_s1.blocked_reason.is_some() && !kuren_leak_s1.is_endless,
        "Stage-1 Kuren with unobtainable IronArrows/Shark override must be blocked: {kuren_leak_s1:?}"
    );
    let kuren_leak = leak_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Kuren")
        .expect("Stage-2 Kuren row");
    assert!(
        kuren_leak.blocked_reason.is_some()
            && !kuren_leak.is_endless
            && kuren_leak.effective_target_xp_per_hr == 0.0,
        "Stage-2 Kuren with unobtainable IronArrows/Shark override must be blocked: {kuren_leak:?}"
    );

    // 2. P1-1b: A blocked enemy holding an uncookable SelfSustain passive-bonus food override
    //    must NOT falsely block the Slayer Master when that enemy is never assigned.
    let mut prof_blk = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
    ] {
        prof_blk.set_skill_level(s, 99);
    }
    prof_blk.set_skill_level("MelvorBase:Cooking", 10);
    prof_blk.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    prof_blk
        .slayer_master_statistics
        .entry("MelvorBase:SlayerMasterTasksCompleted".into())
        .or_default()
        .insert("MelvorBase:Kuren".into(), 5.0);
    let mut base_blk = SkillLoadout::default();
    base_blk.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    prof_blk
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_blk.clone());
    let mut golbin_lo = base_blk;
    golbin_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:CombinationPizza",
        DepletionMode::SelfSustain,
    ));
    prof_blk
        .slayer_preferences
        .enemy_loadouts
        .insert("MelvorBase:Golbin".into(), golbin_lo);
    prof_blk
        .slayer_preferences
        .masters
        .entry("MelvorBase:Kuren".into())
        .or_default()
        .blocked_enemies
        .insert("MelvorBase:Golbin".into());

    let blk_runner = SimRunner::new(Arc::clone(&catalog), prof_blk.clone());
    let blk_rows = blk_runner
        .rank_skill_methods_with_config(
            &prof_blk,
            Some("MelvorBase:Slayer"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let kuren_blk = blk_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Kuren")
        .expect("Kuren row");
    assert!(
        kuren_blk.blocked_reason.is_none() && kuren_blk.effective_target_xp_per_hr > 0.0,
        "Blocked Golbin override must NOT block Kuren: {kuren_blk:?}"
    );
}

#[test]
fn live_round4_p1_2_transitive_reachability_combat_inversion_and_deplete_thieving() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    // 1. P1-2a: Cooking 99 (recipe unlocked 1-hop) with Fishing/Farming/Ranching/Thieving 1
    //    (ingredients locked transitively) must block ALL Combat rows — no Stage-1/2 inversion.
    let mut prof_cb = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Cooking",
    ] {
        prof_cb.set_skill_level(s, 99);
    }
    for s in [
        "MelvorBase:Fishing",
        "MelvorBase:Farming",
        "MelvorBase:Ranching",
        "MelvorBase:Thieving",
    ] {
        prof_cb.set_skill_level(s, 1);
    }
    prof_cb.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    prof_cb.owned_pool.mark_owned("MelvorBase:DragonPlatebody");
    let mut cb_lo = SkillLoadout::default();
    cb_lo.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    cb_lo.equipment.insert(
        "MelvorBase:Platebody".into(),
        "MelvorBase:DragonPlatebody".into(),
    );
    cb_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:CombinationPizza",
        DepletionMode::SelfSustain,
    ));
    prof_cb
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), cb_lo);
    let cb_runner = SimRunner::new(Arc::clone(&catalog), prof_cb.clone());
    let cb_rows = cb_runner
        .rank_skill_methods_with_config(
            &prof_cb,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    assert!(
        cb_rows.len() >= 25,
        "expected >=25 combat rows to test Stage-1/2 inversion, got {}",
        cb_rows.len()
    );
    let unblocked: Vec<_> = cb_rows
        .iter()
        .filter(|r| r.blocked_reason.is_none())
        .map(|r| (&r.target_id, r.effective_target_xp_per_hr))
        .collect();
    assert!(
        unblocked.is_empty(),
        "1-hop-unlocked CombinationPizza with locked ingredients must block all Combat rows (got unblocked: {unblocked:?})"
    );

    // 2. P1-2b: In No-Bank mode, Deplete CombinationPizza with locked transitive ingredients
    //    must be stripped (not promoted to SelfSustain) so Thug remains unblocked.
    let mut prof_th = PlayerProfile::default();
    prof_th.set_skill_level("MelvorBase:Thieving", 50);
    prof_th.set_skill_level("MelvorBase:Hitpoints", 50);
    prof_th.set_skill_level("MelvorBase:Cooking", 99);
    for s in [
        "MelvorBase:Fishing",
        "MelvorBase:Farming",
        "MelvorBase:Ranching",
    ] {
        prof_th.set_skill_level(s, 1);
    }
    prof_th
        .owned_pool
        .set_consumable_quantity("MelvorBase:CombinationPizza", 1);
    let th_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:CombinationPizza",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    prof_th
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), th_lo);
    let th_runner = SimRunner::new(Arc::clone(&catalog), prof_th.clone());
    let th_rows = th_runner
        .rank_skill_methods_with_config(
            &prof_th,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let thug = th_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Thug")
        .expect("Thug row");
    assert!(
        thug.blocked_reason.is_none() && thug.true_net_gp_per_hr > 0.0,
        "Unreachable Deplete CombinationPizza must be stripped cleanly in No-Bank Thieving: {thug:?}"
    );
}

#[test]
fn live_round4_p2_1_stage1_slayer_infinite_potion_and_rune_override() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    let mut prof = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
    ] {
        prof.set_skill_level(s, 99);
    }
    for s in [
        "MelvorBase:Mining",
        "MelvorBase:Smithing",
        "MelvorBase:Fletching",
        "MelvorBase:Runecrafting",
        "MelvorBase:Herblore",
        "MelvorBase:Fishing",
        "MelvorBase:Cooking",
    ] {
        prof.set_skill_level(s, 1);
    }
    prof.shop_purchases.insert("MelvorBase:AutoEat1".into(), 1);
    prof.shop_purchases.insert("MelvorBase:AutoEat2".into(), 1);
    prof.shop_purchases.insert("MelvorBase:AutoEat3".into(), 1);
    prof.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    prof.owned_pool.mark_owned("MelvorBase:DragonPlatebody");
    prof.owned_pool.mark_owned("MelvorBase:AirFuryStaff");
    prof.owned_pool.mark_owned("MelvorBase:AirWizardRobes");
    prof.owned_pool.mark_owned("MelvorBase:NormalBow");

    let mut base_cb = SkillLoadout::default();
    base_cb.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    base_cb.equipment.insert(
        "MelvorBase:Platebody".into(),
        "MelvorBase:DragonPlatebody".into(),
    );
    base_cb.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Shark",
        DepletionMode::Infinite,
    ));
    prof.skill_loadouts
        .insert("MelvorBase:Combat".into(), base_cb.clone());

    let mut pot_lo = base_cb.clone();
    pot_lo.toolbelt.insert(
        "MelvorBase:CombatPotion".into(),
        "MelvorBase:MagicPotionP1A".into(),
    );
    pot_lo.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:MagicPotionP1A",
        DepletionMode::Infinite,
    ));
    for eid in [
        "MelvorBase:Golbin",
        "MelvorBase:Hobgolbin",
        "MelvorBase:EvilPlant",
    ] {
        prof.slayer_preferences
            .enemy_loadouts
            .insert(eid.into(), pot_lo.clone());
    }

    let mut mage_lo = SkillLoadout::default();
    mage_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:AirFuryStaff".into());
    mage_lo.equipment.insert(
        "MelvorBase:Platebody".into(),
        "MelvorBase:AirWizardRobes".into(),
    );
    mage_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Shark",
        DepletionMode::Infinite,
    ));
    mage_lo.magic_spell = Some("MelvorBase:AirSurge".into());
    mage_lo.rune_depletion_mode = DepletionMode::Infinite;
    for eid in [
        "MelvorBase:GolbinScout",
        "MelvorBase:MindGolbin",
        "MelvorBase:GiantChicken",
    ] {
        prof.slayer_preferences
            .enemy_loadouts
            .insert(eid.into(), mage_lo.clone());
    }

    let mut ranged_lo = SkillLoadout::default();
    ranged_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:NormalBow".into());
    ranged_lo.equipment.insert(
        "MelvorBase:Platebody".into(),
        "MelvorBase:DragonPlatebody".into(),
    );
    ranged_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:IronArrows".into());
    ranged_lo.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Shark",
        DepletionMode::Infinite,
    ));
    ranged_lo.ammo = None;
    ranged_lo.extra_consumables.insert(
        "MelvorBase:Ammo".into(),
        ConsumableSlotConfig::new("MelvorBase:IronArrows", DepletionMode::Infinite),
    );
    for eid in [
        "MelvorBase:Scarecrow",
        "MelvorBase:JackOLantern",
        "MelvorBase:MagicCow",
    ] {
        prof.slayer_preferences
            .enemy_loadouts
            .insert(eid.into(), ranged_lo.clone());
    }

    let runner = SimRunner::new(Arc::clone(&catalog), prof.clone());
    let stage1_batches = std::cell::RefCell::new(Vec::new());
    let rows = runner
        .rank_skill_methods_with_progress(
            &prof,
            Some("MelvorBase:Slayer"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 12.0,
                trials: 4,
                ..Default::default()
            },
            true,
            &token,
            |batch| stage1_batches.borrow_mut().push(batch),
            |_, _, _| {},
        )
        .unwrap();
    let stage1_batches = stage1_batches.into_inner();
    assert!(!stage1_batches.is_empty(), "expected Stage-1 batch");
    let kuren_s1 = stage1_batches[0]
        .iter()
        .find(|r| r.target_id == "MelvorBase:Kuren")
        .expect("Stage-1 Kuren");
    assert!(
        kuren_s1
            .combat_xp_per_hr
            .get("MelvorBase:Magic")
            .copied()
            .unwrap_or(0.0)
            > 100.0
            && kuren_s1
                .combat_xp_per_hr
                .get("MelvorBase:Attack")
                .copied()
                .unwrap_or(0.0)
                > 100.0
            && kuren_s1
                .combat_xp_per_hr
                .get("MelvorBase:Ranged")
                .copied()
                .unwrap_or(0.0)
                > 10.0,
        "Expected mixed Magic + Melee + Ranged kills in Stage-1 Kuren screening (kills M5): {:?}",
        kuren_s1.combat_xp_per_hr
    );
    assert!(
        kuren_s1.blocked_reason.is_none()
            && kuren_s1.death_probability == 0.0
            && kuren_s1.is_endless,
        "Stage-1 Kuren with explicit Infinite potion/rune/ammo enemy overrides must stay unblocked & Endless: {kuren_s1:?}"
    );
    let kuren = rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Kuren")
        .expect("Stage-2 Kuren");
    assert!(
        kuren.blocked_reason.is_none() && kuren.is_endless,
        "Stage-2 Kuren with explicit Infinite potion/rune/ammo enemy overrides must stay unblocked & Endless: {kuren:?}"
    );
}

#[test]
fn live_round4_p2_2_disabled_infinite_slot_does_not_mask_bare_deplete_arrows() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let mut prof = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Ranged",
        "MelvorBase:Hitpoints",
    ] {
        prof.set_skill_level(s, 30);
    }
    prof.owned_pool.mark_owned("MelvorBase:NormalBow");
    prof.owned_pool
        .set_consumable_quantity("MelvorBase:IronArrows", 10);
    let mut cb_lo = SkillLoadout::default();
    cb_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:NormalBow".into());
    cb_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "MelvorBase:IronArrows".into());
    cb_lo.food = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:IronArrows".into(),
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
        enabled: false,
    });
    prof.skill_loadouts
        .insert("MelvorBase:Combat".into(), cb_lo);

    let mut req = mi2_sim::chain::ChainRequest::new(
        prof.clone(),
        mi2_sim::chain::ChainTarget::Combat(mi2_sim::combat::CombatTarget::Enemy(
            "MelvorBase:GreenSlime".into(),
        )),
    );
    req.mode = mi2_sim::chain::CalcMode::SteadyState;
    req.steady_state_hours = 1.0;
    req.use_bank_for_submaterials = true;
    req.no_bank_consumables = false;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let runner = SimRunner::new(Arc::clone(&catalog), prof);
    let token = SimJobToken::new();
    let rep = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
    let arrow = rep
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:IronArrows")
        .expect("IronArrows consumable summary");
    assert_eq!(
        arrow.depletion_mode,
        DepletionMode::Deplete,
        "Disabled Infinite slot must not mask bare equipped IronArrows: {arrow:?}"
    );
    assert_eq!(arrow.starting_stock, 10, "arrow summary: {arrow:?}");
    assert!(
        arrow.depleted_mid_run,
        "Bare equipped IronArrows (10 stock) must record depleted_mid_run: {arrow:?}"
    );
}

#[test]
fn live_round5_p1_1_and_p1_2_slayer_calculator_no_bank_and_use_bank_infinite_potion() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    // P1-1: Calculator No-Bank must read sanitized active_working_profile, not raw req.profile
    // (otherwise Golbin's stripped Deplete MagicPotionP1A + raw stock 50 falsely blocks Kuren).
    let mut prof_nb = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
    ] {
        prof_nb.set_skill_level(s, 99);
    }
    prof_nb
        .shop_purchases
        .insert("MelvorBase:AutoEat1".into(), 1);
    prof_nb
        .shop_purchases
        .insert("MelvorBase:AutoEat2".into(), 1);
    prof_nb
        .shop_purchases
        .insert("MelvorBase:AutoEat3".into(), 1);
    prof_nb.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    prof_nb.owned_pool.mark_owned("MelvorBase:DragonPlatebody");
    prof_nb
        .owned_pool
        .set_consumable_quantity("MelvorBase:MagicPotionP1A", 50);

    let mut base_cb = SkillLoadout::default();
    base_cb.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:BloodReapScythe".into(),
    );
    base_cb.equipment.insert(
        "MelvorBase:Platebody".into(),
        "MelvorBase:DragonPlatebody".into(),
    );
    base_cb.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:Shark",
        DepletionMode::Infinite,
    ));
    prof_nb
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_cb.clone());

    let mut dep_pot = base_cb.clone();
    dep_pot.toolbelt.insert(
        "MelvorBase:CombatPotion".into(),
        "MelvorBase:MagicPotionP1A".into(),
    );
    dep_pot.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:MagicPotionP1A",
        DepletionMode::Deplete,
    ));
    prof_nb
        .slayer_preferences
        .enemy_loadouts
        .insert("MelvorBase:Golbin".into(), dep_pot);

    let mut inf_pot = base_cb.clone();
    inf_pot.toolbelt.insert(
        "MelvorBase:CombatPotion".into(),
        "MelvorBase:MagicPotionP1A".into(),
    );
    inf_pot.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:MagicPotionP1A",
        DepletionMode::Infinite,
    ));
    for eid in [
        "MelvorBase:Hobgolbin",
        "MelvorBase:EvilPlant",
        "MelvorBase:Scarecrow",
        "MelvorBase:JackOLantern",
        "MelvorBase:MagicCow",
    ] {
        prof_nb
            .slayer_preferences
            .enemy_loadouts
            .insert(eid.into(), inf_pot.clone());
    }

    let mut req_nb = mi2_sim::chain::ChainRequest::new(
        prof_nb.clone(),
        mi2_sim::chain::ChainTarget::Combat(mi2_sim::combat::CombatTarget::SlayerMaster(
            "MelvorBase:Kuren".into(),
        )),
    );
    req_nb.mode = mi2_sim::chain::CalcMode::SteadyState;
    req_nb.steady_state_hours = 4.0;
    req_nb.use_bank_for_submaterials = false;
    req_nb.no_bank_consumables = true;
    req_nb.stage1_trials = 4;
    req_nb.stage2_trials = 8;
    let runner_nb = SimRunner::new(Arc::clone(&catalog), prof_nb);
    let rep_nb = runner_nb
        .run_chain_two_stage(&req_nb, &token, |_| {})
        .unwrap();
    assert!(
        rep_nb.blocked_reason.is_none(),
        "P1-1 Calculator No-Bank Kuren must not be blocked: {:?}",
        rep_nb.blocked_reason
    );
    let pot_nb = rep_nb
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:MagicPotionP1A")
        .expect("MagicPotionP1A summary in No-Bank Calculator");
    assert_eq!(
        pot_nb.depletion_mode,
        DepletionMode::Infinite,
        "P1-1 MagicPotionP1A mode: {pot_nb:?}"
    );
    assert_eq!(
        pot_nb.starting_stock, 0,
        "P1-1 MagicPotionP1A starting_stock must reflect sanitized profile: {pot_nb:?}"
    );

    // P1-2: Use-Bank Kuren with 0 MagicPotionP1A in bank, default Combat = Deplete MagicPotionP1A,
    // and enemy overrides = Infinite MagicPotionP1A must NOT be falsely blocked in Rankings or Calculator.
    let mut prof_ub = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
    ] {
        prof_ub.set_skill_level(s, 99);
    }
    prof_ub
        .shop_purchases
        .insert("MelvorBase:AutoEat1".into(), 1);
    prof_ub
        .shop_purchases
        .insert("MelvorBase:AutoEat2".into(), 1);
    prof_ub
        .shop_purchases
        .insert("MelvorBase:AutoEat3".into(), 1);
    prof_ub.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    prof_ub.owned_pool.mark_owned("MelvorBase:DragonPlatebody");

    let mut def_dep = base_cb;
    def_dep.toolbelt.insert(
        "MelvorBase:CombatPotion".into(),
        "MelvorBase:MagicPotionP1A".into(),
    );
    def_dep.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:MagicPotionP1A",
        DepletionMode::Deplete,
    ));
    prof_ub
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), def_dep);
    for eid in [
        "MelvorBase:Hobgolbin",
        "MelvorBase:EvilPlant",
        "MelvorBase:Scarecrow",
        "MelvorBase:JackOLantern",
        "MelvorBase:MagicCow",
    ] {
        prof_ub
            .slayer_preferences
            .enemy_loadouts
            .insert(eid.into(), inf_pot.clone());
    }

    let runner_ub = SimRunner::new(Arc::clone(&catalog), prof_ub.clone());
    let ub_rows = runner_ub
        .rank_skill_methods_with_config(
            &prof_ub,
            Some("MelvorBase:Slayer"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let kuren_ub = ub_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:Kuren")
        .expect("Kuren row in Use-Bank Rankings");
    assert!(
        kuren_ub.blocked_reason.is_none() && kuren_ub.effective_target_xp_per_hr > 0.0,
        "P1-2 Use-Bank Rankings Kuren must not be falsely blocked: {kuren_ub:?}"
    );

    let mut req_ub = mi2_sim::chain::ChainRequest::new(
        prof_ub,
        mi2_sim::chain::ChainTarget::Combat(mi2_sim::combat::CombatTarget::SlayerMaster(
            "MelvorBase:Kuren".into(),
        )),
    );
    req_ub.mode = mi2_sim::chain::CalcMode::SteadyState;
    req_ub.steady_state_hours = 4.0;
    req_ub.use_bank_for_submaterials = true;
    req_ub.no_bank_consumables = false;
    req_ub.stage1_trials = 4;
    req_ub.stage2_trials = 8;
    let rep_ub = runner_ub
        .run_chain_two_stage(&req_ub, &token, |_| {})
        .unwrap();
    assert!(
        rep_ub.blocked_reason.is_none(),
        "P1-2 Use-Bank Calculator Kuren must not be blocked: {:?}",
        rep_ub.blocked_reason
    );
    let pot_ub = rep_ub
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:MagicPotionP1A")
        .expect("MagicPotionP1A summary in Use-Bank Calculator");
    assert_eq!(
        pot_ub.depletion_mode,
        DepletionMode::Infinite,
        "P1-2 MagicPotionP1A with 0 finite debits must resolve Infinite: {pot_ub:?}"
    );
}

#[test]
fn live_round5_p1_3_slayer_mixed_food_does_not_inflate_default_self_sustain_food() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    let mut prof = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
        "MelvorBase:Fishing",
        "MelvorBase:Cooking",
    ] {
        prof.set_skill_level(s, 99);
    }
    prof.shop_purchases.insert("MelvorBase:AutoEat1".into(), 1);
    prof.shop_purchases.insert("MelvorBase:AutoEat2".into(), 1);
    prof.shop_purchases.insert("MelvorBase:AutoEat3".into(), 1);
    // Unarmed + no armor ensures heavy food consumption across Kuren's tasks.
    let base_cb = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:Shark",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    prof.skill_loadouts
        .insert("MelvorBase:Combat".into(), base_cb);
    let shrimp_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:Shrimp",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    for eid in [
        "MelvorBase:GolbinScout",
        "MelvorBase:MindGolbin",
        "MelvorBase:GolbinAmbusher",
        "MelvorBase:Hobgolbin",
        "MelvorBase:EvilPlant",
        "MelvorBase:GiantChicken",
        "MelvorBase:MagicCow",
        "MelvorBase:Scarecrow",
        "MelvorBase:JackOLantern",
    ] {
        prof.slayer_preferences
            .enemy_loadouts
            .insert(eid.into(), shrimp_lo.clone());
    }

    let mut req = mi2_sim::chain::ChainRequest::new(
        prof.clone(),
        mi2_sim::chain::ChainTarget::Combat(mi2_sim::combat::CombatTarget::SlayerMaster(
            "MelvorBase:Kuren".into(),
        )),
    );
    req.mode = mi2_sim::chain::CalcMode::SteadyState;
    req.steady_state_hours = 4.0;
    req.use_bank_for_submaterials = false;
    req.no_bank_consumables = true;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let runner = SimRunner::new(Arc::clone(&catalog), prof);
    let rep = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
    let shrimp_consumed = rep
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:Shrimp")
        .map(|c| c.total_consumed)
        .unwrap_or(0.0);
    let shark_node = rep
        .root
        .children
        .iter()
        .find(|c| c.item_id == "MelvorBase:Shark")
        .expect("Shark SelfSustain child node");
    assert!(
        shrimp_consumed > 100.0,
        "Expected heavy Shrimp consumption across 9 enemy overrides, got {shrimp_consumed}"
    );
    assert!(
        shark_node.qty_demanded < shrimp_consumed * 0.5,
        "Default Shark SelfSustain demand ({}) must not absorb Shrimp sum ({shrimp_consumed})!",
        shark_node.qty_demanded
    );
}

#[test]
fn live_round5_p1_4_and_p1_5_passive_slots_and_use_bank_zero_stock_self_sustain_no_inversion() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    let pizza_cb = || SkillLoadout {
        equipment: [
            (
                "MelvorBase:Weapon".into(),
                "MelvorBase:BloodReapScythe".into(),
            ),
            (
                "MelvorBase:Platebody".into(),
                "MelvorBase:DragonPlatebody".into(),
            ),
        ]
        .into_iter()
        .collect(),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:CombinationPizza",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };

    // P1-4a: All skills 99, empty farming.unlocked_plots -> No-Bank Combat must block all rows.
    let mut prof_no_plots = PlayerProfile::default();
    skill_access::earn_skill_access(&mut prof_no_plots);
    for sid in catalog.skills.keys() {
        prof_no_plots.set_skill_level(sid, 99);
    }
    prof_no_plots
        .owned_pool
        .mark_owned("MelvorBase:BloodReapScythe");
    prof_no_plots
        .owned_pool
        .mark_owned("MelvorBase:DragonPlatebody");
    prof_no_plots.farming.unlocked_plots.clear();
    prof_no_plots
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), pizza_cb());
    let rows_no_plots = SimRunner::new(Arc::clone(&catalog), prof_no_plots.clone())
        .rank_skill_methods_with_config(
            &prof_no_plots,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    assert!(
        rows_no_plots.len() >= 25,
        "expected >=25 rows, got {}",
        rows_no_plots.len()
    );
    let unblocked_no_plots: Vec<_> = rows_no_plots
        .iter()
        .filter(|r| r.blocked_reason.is_none())
        .map(|r| &r.target_id)
        .collect();
    assert!(
        unblocked_no_plots.is_empty(),
        "P1-4a empty farming.unlocked_plots must block all Combat rows: {unblocked_no_plots:?}"
    );

    // P1-4b: Isolate Ranching enclosure gating (all Farming plots unlocked, GrainMill purchased,
    // Thieving 1 so CookingStall is locked and Ranching Cow is the only source of Milk/Cheese,
    // 0 built Ranching enclosures) -> No-Bank Combat must block all rows.
    let mut prof_no_pens = prof_no_plots.clone();
    prof_no_pens
        .farming
        .unlocked_plots
        .extend(catalog.farming_plots.keys().cloned());
    prof_no_pens
        .shop_purchases
        .insert("MelvorBase:GrainMill".into(), 1);
    prof_no_pens.set_skill_level("MelvorBase:Thieving", 1);
    prof_no_pens.ranching.enclosures.clear();
    let rows_no_pens = SimRunner::new(Arc::clone(&catalog), prof_no_pens.clone())
        .rank_skill_methods_with_config(
            &prof_no_pens,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    assert!(
        rows_no_pens.len() >= 25,
        "expected >=25 rows, got {}",
        rows_no_pens.len()
    );
    let unblocked_no_pens: Vec<_> = rows_no_pens
        .iter()
        .filter(|r| r.blocked_reason.is_none())
        .map(|r| &r.target_id)
        .collect();
    assert!(
        unblocked_no_pens.is_empty(),
        "P1-4b 0 built Ranching enclosures (Thieving 1) must block all Combat rows: {unblocked_no_pens:?}"
    );

    // P1-4c: All skills 99 (Thieving 99 unlocks CookingStall), all Farming plots unlocked, 0 Ranching
    // enclosures -> Stage-2 must route around cyclic CombatDrop sources (no self-cycle inversion!).
    let mut prof_alt_route = prof_no_plots;
    prof_alt_route
        .farming
        .unlocked_plots
        .extend(catalog.farming_plots.keys().cloned());
    prof_alt_route.ranching.enclosures.clear();
    let rows_alt_route = SimRunner::new(Arc::clone(&catalog), prof_alt_route.clone())
        .rank_skill_methods_with_config(
            &prof_alt_route,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let stage2_unblocked = rows_alt_route
        .iter()
        .filter(|r| r.calculator_settings.is_some() && r.blocked_reason.is_none())
        .count();
    assert!(
        stage2_unblocked > 0,
        "P1-4c all-99 profile with CookingStall/WildCow/TunaRun must produce unblocked Stage-2 Combat rows without passive-food self-cycles: {:?}",
        rows_alt_route
            .iter()
            .filter(|r| r.calculator_settings.is_some())
            .take(3)
            .map(|r| (&r.target_id, &r.blocked_reason))
            .collect::<Vec<_>>()
    );

    // P1-5: Use-Bank Combat with 0 CombinationPizza in bank and SelfSustain mode must block all rows.
    let mut prof_ub = combat_profile();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ] {
        prof_ub.set_skill_level(s, 99);
    }
    prof_ub.set_skill_level("MelvorBase:Cooking", 10);
    for s in [
        "MelvorBase:Fishing",
        "MelvorBase:Farming",
        "MelvorBase:Ranching",
    ] {
        prof_ub.set_skill_level(s, 1);
    }
    prof_ub.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    prof_ub.owned_pool.mark_owned("MelvorBase:DragonPlatebody");
    prof_ub
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), pizza_cb());
    let ub_s1_batches = std::cell::RefCell::new(Vec::new());
    let rows_ub = SimRunner::new(Arc::clone(&catalog), prof_ub.clone())
        .rank_skill_methods_with_progress(
            &prof_ub,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            true,
            &token,
            |batch| ub_s1_batches.borrow_mut().push(batch),
            |_, _, _| {},
        )
        .unwrap();
    let ub_s1_batches = ub_s1_batches.into_inner();
    assert!(
        !ub_s1_batches.is_empty(),
        "expected streamed Stage-1 batch for rows_ub"
    );
    for weak_id in ["MelvorBase:EvilPlant", "MelvorBase:Golbin"] {
        let weak_s1 = ub_s1_batches[0]
            .iter()
            .find(|r| r.target_id == weak_id)
            .expect("weak enemy Stage-1 row present");
        assert!(
            weak_s1.blocked_reason.is_some(),
            "P1-5 Stage-1 0-food-eaten enemy {weak_id} with 0-stock SelfSustain CombinationPizza must be blocked (kills Mut-P1-5-passive-food)"
        );
    }
    assert!(
        rows_ub.len() >= 25,
        "expected >=25 rows, got {}",
        rows_ub.len()
    );
    let unblocked_ub: Vec<_> = rows_ub
        .iter()
        .filter(|r| r.blocked_reason.is_none())
        .map(|r| &r.target_id)
        .collect();
    assert!(
        unblocked_ub.is_empty(),
        "P1-5 Use-Bank 0-stock unobtainable SelfSustain CombinationPizza must block all Combat rows: {unblocked_ub:?}"
    );
    // Explicitly assert a 0-food-eaten weak enemy is blocked (independently kills Mut-P1-5-passive-food).
    for weak_id in ["MelvorBase:EvilPlant", "MelvorBase:Golbin"] {
        let weak_row = rows_ub
            .iter()
            .find(|r| r.target_id == weak_id)
            .expect("weak enemy row present");
        assert!(
            weak_row.blocked_reason.is_some(),
            "P1-5 0-food-eaten enemy {weak_id} with 0-stock SelfSustain CombinationPizza must be blocked"
        );
    }

    // P1-5b: Use-Bank 0-stock SelfSustain non-passive consumable (MagicPotionP1A, Herblore 1, no passive food)
    // must also block all Combat rows (independently kills Mut-P1-5).
    let mut prof_ub_pot = prof_ub.clone();
    prof_ub_pot.set_skill_level("MelvorBase:Herblore", 1);
    let mut pot_cb = SkillLoadout {
        equipment: [
            (
                "MelvorBase:Weapon".into(),
                "MelvorBase:BloodReapScythe".into(),
            ),
            (
                "MelvorBase:Platebody".into(),
                "MelvorBase:DragonPlatebody".into(),
            ),
        ]
        .into_iter()
        .collect(),
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:MagicPotionP1A",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    pot_cb.toolbelt.insert(
        "MelvorBase:CombatPotion".into(),
        "MelvorBase:MagicPotionP1A".into(),
    );
    prof_ub_pot
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), pot_cb);
    let rows_ub_pot = SimRunner::new(Arc::clone(&catalog), prof_ub_pot.clone())
        .rank_skill_methods_with_config(
            &prof_ub_pot,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    assert!(
        rows_ub_pot.len() >= 25,
        "expected >=25 rows, got {}",
        rows_ub_pot.len()
    );
    let unblocked_ub_pot: Vec<_> = rows_ub_pot
        .iter()
        .filter(|r| r.blocked_reason.is_none())
        .map(|r| &r.target_id)
        .collect();
    assert!(
        unblocked_ub_pot.is_empty(),
        "P1-5b Use-Bank 0-stock unobtainable SelfSustain MagicPotionP1A must block all Combat rows: {unblocked_ub_pot:?}"
    );
}

#[test]
fn live_round6_p1_1_no_bank_strips_cyclic_deplete_bonus_food() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    // Case 1: Combat ApplePie in Deplete (100 stock), Apple only from MangroveCaterpillar CombatDrop.
    let mut prof_cb = PlayerProfile::default();
    skill_access::earn_skill_access(&mut prof_cb);
    for sid in catalog.skills.keys() {
        prof_cb.set_skill_level(sid, 99);
    }
    prof_cb.set_skill_level("MelvorBase:Thieving", 1);
    prof_cb.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    prof_cb.owned_pool.mark_owned("MelvorBase:DragonPlatebody");
    prof_cb
        .owned_pool
        .set_consumable_quantity("MelvorBase:ApplePie", 100);
    prof_cb
        .shop_purchases
        .insert("MelvorBase:GrainMill".into(), 1);
    for (pid, plot) in &catalog.farming_plots {
        if plot.category != "MelvorBase:Orchard" {
            prof_cb.farming.unlocked_plots.insert(pid.clone());
        }
    }
    prof_cb
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".into());
    prof_cb.ranching.enclosures.insert(
        "MelvorBase:Land1".into(),
        mi2_data::profile::RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:CowSheepEnclosureI".into(),
            ..Default::default()
        },
    );
    prof_cb
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land2".into());
    prof_cb.ranching.enclosures.insert(
        "MelvorBase:Land2".into(),
        mi2_data::profile::RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopI".into(),
            ..Default::default()
        },
    );
    prof_cb.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            equipment: [
                (
                    "MelvorBase:Weapon".into(),
                    "MelvorBase:BloodReapScythe".into(),
                ),
                (
                    "MelvorBase:Platebody".into(),
                    "MelvorBase:DragonPlatebody".into(),
                ),
            ]
            .into_iter()
            .collect(),
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:ApplePie",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        },
    );
    let rows_cb = SimRunner::new(Arc::clone(&catalog), prof_cb.clone())
        .rank_skill_methods_with_config(
            &prof_cb,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let unblocked_cb = rows_cb
        .iter()
        .filter(|r| r.blocked_reason.is_none())
        .count();
    assert!(
        unblocked_cb > 0,
        "No-Bank Combat with cyclic Deplete ApplePie must strip ApplePie and leave unblocked rows (got 0/{})",
        rows_cb.len()
    );
    let mut req_cb = mi2_sim::chain::ChainRequest::new(
        prof_cb.clone(),
        mi2_sim::chain::ChainTarget::Combat(mi2_sim::combat::CombatTarget::Enemy(
            "MelvorBase:Golbin".into(),
        )),
    );
    req_cb.mode = mi2_sim::chain::CalcMode::SteadyState;
    req_cb.steady_state_hours = 4.0;
    req_cb.use_bank_for_submaterials = false;
    req_cb.no_bank_consumables = true;
    req_cb.stage1_trials = 4;
    req_cb.stage2_trials = 4;
    let rep_cb = SimRunner::new(Arc::clone(&catalog), prof_cb.clone())
        .run_chain_two_stage(&req_cb, &token, |_| {})
        .unwrap();
    assert!(
        rep_cb.blocked_reason.is_none() && rep_cb.output_quantity > 0.0,
        "No-Bank Golbin must succeed after stripping cyclic ApplePie: blocked={:?} out={}",
        rep_cb.blocked_reason,
        rep_cb.output_quantity
    );
    assert!(
        rep_cb
            .root
            .loadout_used
            .as_ref()
            .and_then(|lo| lo.food.as_ref())
            .is_none(),
        "Cyclic Deplete ApplePie must be stripped from Golbin loadout_used"
    );

    // Case 2: Thieving CombinationPizza in Deplete (100 stock), Flour/Cheese/RawBeef only from CookingStall.
    let mut prof_th = PlayerProfile::default();
    skill_access::earn_skill_access(&mut prof_th);
    for sid in catalog.skills.keys() {
        prof_th.set_skill_level(sid, 99);
    }
    prof_th
        .farming
        .unlocked_plots
        .extend(catalog.farming_plots.keys().cloned());
    prof_th.ranching.enclosures.clear();
    prof_th.shop_purchases.remove("MelvorBase:GrainMill");
    prof_th
        .owned_pool
        .set_consumable_quantity("MelvorBase:CombinationPizza", 100);
    prof_th.skill_loadouts.insert(
        "MelvorBase:Thieving".into(),
        SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:CombinationPizza",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        },
    );
    let rows_th = SimRunner::new(Arc::clone(&catalog), prof_th.clone())
        .rank_skill_methods_with_config(
            &prof_th,
            Some("MelvorBase:Thieving"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 4,
                ..Default::default()
            },
            &token,
            |_| {},
        )
        .unwrap();
    let unblocked_th = rows_th
        .iter()
        .filter(|r| r.blocked_reason.is_none())
        .count();
    assert!(
        unblocked_th > 0,
        "No-Bank Thieving with cyclic Deplete CombinationPizza must strip it and leave unblocked rows (got 0/{})",
        rows_th.len()
    );

    // Case 3 (P2-2 / Mut-R6-P1-1c): CombatDrop ChainNodeOverride with Deplete ApplePie on
    // acyclic Golbin preserves SelfSustain, while cyclic MangroveCaterpillar strips it.
    let mut prof_ov = prof_cb.clone();
    if let Some(cb) = prof_ov.skill_loadouts.get_mut("MelvorBase:Combat") {
        cb.food = None;
    }
    let ov_lo = SkillLoadout {
        equipment: [
            (
                "MelvorBase:Weapon".into(),
                "MelvorBase:BloodReapScythe".into(),
            ),
            (
                "MelvorBase:Platebody".into(),
                "MelvorBase:DragonPlatebody".into(),
            ),
        ]
        .into_iter()
        .collect(),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:ApplePie",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    for (enemy_id, expect_keep) in [
        ("MelvorBase:Golbin", true),
        ("MelvorBase:MangroveCaterpillar", false),
    ] {
        let mut req_ov = mi2_sim::chain::ChainRequest::new(
            prof_ov.clone(),
            mi2_sim::chain::ChainTarget::Combat(mi2_sim::combat::CombatTarget::Enemy(
                enemy_id.into(),
            )),
        );
        req_ov.mode = mi2_sim::chain::CalcMode::SteadyState;
        req_ov.objective = ObjectiveMetric::FastestTime;
        req_ov.steady_state_hours = 4.0;
        req_ov.use_bank_for_submaterials = false;
        req_ov.no_bank_consumables = true;
        req_ov.stage1_trials = 4;
        req_ov.stage2_trials = 4;
        req_ov.node_overrides.insert(
            enemy_id.into(),
            mi2_sim::chain::ChainNodeOverride {
                loadout: Some(ov_lo.clone()),
                ..Default::default()
            },
        );
        let rep_ov = SimRunner::new(Arc::clone(&catalog), prof_ov.clone())
            .run_chain_two_stage(&req_ov, &token, |_| {})
            .unwrap();
        assert!(
            rep_ov.blocked_reason.is_none() && rep_ov.output_quantity > 0.0,
            "No-Bank {enemy_id} override must succeed: blocked={:?} out={}",
            rep_ov.blocked_reason,
            rep_ov.output_quantity
        );
        let food_state = rep_ov
            .root
            .loadout_used
            .as_ref()
            .and_then(|lo| lo.food.as_ref())
            .map(|f| (f.item_id.as_str(), f.depletion_mode));
        if expect_keep {
            assert_eq!(
                food_state,
                Some(("MelvorBase:ApplePie", DepletionMode::SelfSustain)),
                "Acyclic Golbin override must keep ApplePie as SelfSustain (P2-2)"
            );
        } else {
            assert_eq!(
                food_state, None,
                "Cyclic MangroveCaterpillar override must strip Deplete ApplePie (kills Mut-R6-P1-1c)"
            );
        }
    }
}

#[test]
fn live_round6_p1_2_two_hop_passive_food_cycle_avoids_cyclic_combat_drop() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    let mut prof = PlayerProfile::default();
    skill_access::earn_skill_access(&mut prof);
    for sid in catalog.skills.keys() {
        prof.set_skill_level(sid, 99);
    }
    prof.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
    prof.owned_pool.mark_owned("MelvorBase:DragonPlatebody");
    prof.farming
        .unlocked_plots
        .extend(catalog.farming_plots.keys().cloned());
    prof.shop_purchases.insert("MelvorBase:GrainMill".into(), 1);
    prof.ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".into());
    prof.ranching.enclosures.insert(
        "MelvorBase:Land1".into(),
        mi2_data::profile::RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:CowSheepEnclosureI".into(),
            ..Default::default()
        },
    );
    prof.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            equipment: [
                (
                    "MelvorBase:Weapon".into(),
                    "MelvorBase:BloodReapScythe".into(),
                ),
                (
                    "MelvorBase:Platebody".into(),
                    "MelvorBase:DragonPlatebody".into(),
                ),
            ]
            .into_iter()
            .collect(),
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:CombinationPizza",
                DepletionMode::SelfSustain,
            )),
            ..Default::default()
        },
    );

    // Case 1: Target RawBeef directly on maxed profile -> must NOT select cyclic enemy:MelvorBase:Wolf.
    let mut req_beef = mi2_sim::chain::ChainRequest::new(
        prof.clone(),
        mi2_sim::chain::ChainTarget::Item {
            item_id: "MelvorBase:RawBeef".into(),
        },
    );
    req_beef.mode = mi2_sim::chain::CalcMode::SteadyState;
    req_beef.objective = ObjectiveMetric::FastestTime;
    req_beef.steady_state_hours = 4.0;
    req_beef.use_bank_for_submaterials = false;
    req_beef.no_bank_consumables = true;
    req_beef.stage1_trials = 4;
    req_beef.stage2_trials = 4;
    let rep_beef = SimRunner::new(Arc::clone(&catalog), prof.clone())
        .run_chain_two_stage(&req_beef, &token, |_| {})
        .unwrap();
    assert!(
        rep_beef.blocked_reason.is_none() && rep_beef.output_quantity > 0.0,
        "RawBeef (FastestTime) must succeed without 2-hop Wolf->CombinationPizza->RawBeef cycle: blocked={:?} out={} src={}",
        rep_beef.blocked_reason,
        rep_beef.output_quantity,
        rep_beef.root.source_id
    );
    assert_ne!(
        rep_beef.root.source_id, "enemy:MelvorBase:Wolf",
        "RawBeef must not pick cyclic enemy:MelvorBase:Wolf"
    );

    // Also verify TrueNetGpPerHr never picks cyclic enemy:MelvorBase:Wolf (and check its chosen source).
    let mut req_beef_gp = req_beef.clone();
    req_beef_gp.objective = ObjectiveMetric::TrueNetGpPerHr;
    req_beef_gp.stage1_trials = 16;
    req_beef_gp.stage2_trials = 64;
    let rep_beef_gp = SimRunner::new(Arc::clone(&catalog), prof.clone())
        .run_chain_two_stage(&req_beef_gp, &token, |_| {})
        .unwrap();
    assert_ne!(
        rep_beef_gp.root.source_id, "enemy:MelvorBase:Wolf",
        "RawBeef (TrueNetGpPerHr) must not pick cyclic enemy:MelvorBase:Wolf"
    );

    // Case 2: Hunting=1, Thieving=1 -> Cooking:Beef must route RawBeef through Ranching:Cow.
    let mut prof_ranch = prof;
    prof_ranch.set_skill_level("MelvorBase:Hunting", 1);
    prof_ranch.set_skill_level("MelvorBase:Thieving", 1);
    let mut req_cook = mi2_sim::chain::ChainRequest::new(
        prof_ranch.clone(),
        mi2_sim::chain::ChainTarget::SkillAction(mi2_sim::skills::SkillActionTarget::Cooking {
            recipe_id: "MelvorBase:Beef".into(),
        }),
    );
    req_cook.mode = mi2_sim::chain::CalcMode::SteadyState;
    req_cook.objective = ObjectiveMetric::FastestTime;
    req_cook.steady_state_hours = 4.0;
    req_cook.use_bank_for_submaterials = false;
    req_cook.no_bank_consumables = true;
    req_cook.stage1_trials = 4;
    req_cook.stage2_trials = 4;
    let rep_cook = SimRunner::new(Arc::clone(&catalog), prof_ranch.clone())
        .run_chain_two_stage(&req_cook, &token, |_| {})
        .unwrap();
    assert!(
        rep_cook.blocked_reason.is_none() && rep_cook.output_quantity > 0.0,
        "Cooking:Beef must succeed via Ranching:Cow: blocked={:?} out={}",
        rep_cook.blocked_reason,
        rep_cook.output_quantity
    );
    let raw_beef_child = rep_cook
        .root
        .children
        .iter()
        .find(|c| c.item_id == "MelvorBase:RawBeef")
        .expect("RawBeef child node");
    assert_eq!(
        raw_beef_child.source_id, "passive:MelvorBase:Ranching:MelvorBase:Cow",
        "RawBeef child must route via Ranching:Cow, got {}",
        raw_beef_child.source_id
    );

    // P2-1: Ranching:Cow Use-Bank Rankings must be monotonic across NormalLog = 0 vs NormalLog = 1
    // (incidental enclosure repair logs must not flip unlimited runs into Bank-Limited runs).
    for log_stock in [0_u64, 1_u64] {
        let mut p_log = prof_ranch.clone();
        if log_stock > 0 {
            p_log
                .owned_pool
                .set_consumable_quantity("MelvorBase:NormalLog", log_stock);
        }
        let ranch_rows = SimRunner::new(Arc::clone(&catalog), p_log.clone())
            .rank_skill_methods_with_config(
                &p_log,
                Some("MelvorBase:Ranching"),
                ObjectiveMetric::TrueNetGpPerHr,
                RankingSimOptions {
                    use_bank_stock: true,
                    optimize_owned_gear: false,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 4.0,
                    trials: 4,
                    ..Default::default()
                },
                &token,
                |_| {},
            )
            .unwrap();
        let cow_row = ranch_rows
            .iter()
            .find(|r| r.target_id == "MelvorBase:Cow")
            .expect("Ranching Cow row");
        assert!(
            cow_row.blocked_reason.is_none()
                && !cow_row.uses_bank_stock
                && cow_row.sustainable_hours.is_none(),
            "P2-1 Ranching:Cow with NormalLog={log_stock} must stay unblocked, non-bank-limited, and unlimited: blocked={:?} uses_bank_stock={} sustainable_hours={:?}",
            cow_row.blocked_reason,
            cow_row.uses_bank_stock,
            cow_row.sustainable_hours
        );
    }
}

#[test]
fn live_round6_p2_1_use_bank_deplete_bonus_food_zero_eaten_endless_parity() {
    let Some(catalog) = load_live_catalog() else {
        return;
    };
    let token = SimJobToken::new();

    for stock in [0_u64, 100_u64] {
        let mut prof = combat_profile();
        for s in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
        ] {
            prof.set_skill_level(s, 99);
        }
        prof.set_skill_level("MelvorBase:Cooking", 1);
        prof.owned_pool.mark_owned("MelvorBase:BloodReapScythe");
        prof.owned_pool.mark_owned("MelvorBase:DragonPlatebody");
        if stock > 0 {
            prof.owned_pool
                .set_consumable_quantity("MelvorBase:CombinationPizza", stock);
        }
        prof.skill_loadouts.insert(
            "MelvorBase:Combat".into(),
            SkillLoadout {
                equipment: [
                    (
                        "MelvorBase:Weapon".into(),
                        "MelvorBase:BloodReapScythe".into(),
                    ),
                    (
                        "MelvorBase:Platebody".into(),
                        "MelvorBase:DragonPlatebody".into(),
                    ),
                ]
                .into_iter()
                .collect(),
                food: Some(ConsumableSlotConfig::new(
                    "MelvorBase:CombinationPizza",
                    DepletionMode::Deplete,
                )),
                ..Default::default()
            },
        );
        let s1_batches = std::cell::RefCell::new(Vec::new());
        let rows = SimRunner::new(Arc::clone(&catalog), prof.clone())
            .rank_skill_methods_with_progress(
                &prof,
                Some("MelvorBase:Combat"),
                ObjectiveMetric::EffectiveTargetXpPerHr,
                RankingSimOptions {
                    use_bank_stock: true,
                    optimize_owned_gear: false,
                    include_craft_ups: false,
                    dynamic_leveling: false,
                    steady_state_hours: 4.0,
                    trials: 4,
                    ..Default::default()
                },
                true,
                &token,
                |batch| s1_batches.borrow_mut().push(batch),
                |_, _, _| {},
            )
            .unwrap();
        let s1_batches = s1_batches.into_inner();
        assert!(!s1_batches.is_empty(), "expected streamed Stage-1 batch");
        for enemy_id in ["MelvorBase:GiantChicken", "MelvorBase:EvilPlant"] {
            let s1_row = s1_batches[0]
                .iter()
                .find(|r| r.target_id == enemy_id)
                .expect("weak enemy Stage-1 row present");
            assert!(
                s1_row.blocked_reason.is_none() && s1_row.is_endless,
                "Stage-1 Use-Bank stock={stock} enemy={enemy_id} (0 food eaten) must be unblocked & endless (kills Mut-R6-P2-1): blocked={:?} is_endless={}",
                s1_row.blocked_reason,
                s1_row.is_endless
            );
            let row = rows
                .iter()
                .find(|r| r.target_id == enemy_id)
                .expect("weak enemy row present");
            assert!(
                row.blocked_reason.is_none() && row.is_endless,
                "Use-Bank stock={stock} enemy={enemy_id} (0 food eaten) must be unblocked & endless: blocked={:?} is_endless={} stage2={}",
                row.blocked_reason,
                row.is_endless,
                row.calculator_settings.is_some()
            );
        }
    }
}
