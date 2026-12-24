//! Deterministic randomized fuzz / property test suite for `Goal::Guide`.
//!
//! Generates diverse randomized character profiles, skill target sets, bank stocks,
//! consumable loadouts, GP balances, and exclusion sets against a multi-skill catalog,
//! asserting hard simulation-honesty and legality invariants on every single seed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, CombatStatsBlock, ComponentModifier, CostBundle, Currency,
    CurrencyQty, EquipmentCapability, GameCatalog, GlobalModifier, Item, ItemCapabilities, ItemQty,
    MiningRecipe, ModifierBundle, ShopProvides, ShopPurchase, Skill, StatKey, ToolbeltCapability,
    ToolbeltSlot, TypedData, WoodcuttingRecipe,
};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};

const GOLD: &str = "MelvorBase:GoldPieces";
const MINING: &str = "MelvorBase:Mining";
const SMITHING: &str = "MelvorBase:Smithing";
const RUNECRAFTING: &str = "MelvorBase:Runecrafting";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const HERBLORE: &str = "MelvorBase:Herblore";

const ALL_SKILLS: [&str; 5] = [MINING, SMITHING, RUNECRAFTING, WOODCUTTING, HERBLORE];

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, lo: u64, hi_excl: u64) -> u64 {
        if hi_excl <= lo {
            return lo;
        }
        lo + (self.next_u64() % (hi_excl - lo))
    }

    fn gen_bool(&mut self, num: u64, den: u64) -> bool {
        self.gen_range(0, den) < num
    }
}

fn basic_item(id: &str, name: &str, sell_gp: i64) -> Item {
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

fn consume_trigger(kind: &str) -> TypedData {
    TypedData {
        kind: kind.into(),
        data: serde_json::Value::Null,
    }
}

fn build_fuzz_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    c.currencies.insert(
        GOLD.into(),
        Currency {
            id: GOLD.into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    for (id, name) in [
        (MINING, "Mining"),
        (SMITHING, "Smithing"),
        (RUNECRAFTING, "Runecrafting"),
        (WOODCUTTING, "Woodcutting"),
        (HERBLORE, "Herblore"),
    ] {
        c.skills.insert(
            id.into(),
            Skill {
                id: id.into(),
                display_name: name.into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
    }

    for (id, name, gp) in [
        ("MelvorBase:Coal", "Coal", 10),
        ("MelvorBase:IronOre", "Iron Ore", 25),
        ("MelvorBase:RuneEssence", "Rune Essence", 2),
        ("MelvorBase:SteelBar", "Steel Bar", 55),
        ("MelvorBase:IronBar", "Iron Bar", 35),
        ("MelvorBase:AirRune", "Air Rune", 6),
        ("MelvorBase:NormalLogs", "Normal Logs", 4),
        ("MelvorBase:OakLogs", "Oak Logs", 14),
        ("MelvorBase:RareRelic", "Rare Relic", 50_000),
    ] {
        c.items.insert(id.into(), basic_item(id, name, gp));
    }

    c.toolbelt_slots.insert(
        "MelvorBase:MiningTool".into(),
        ToolbeltSlot {
            id: "MelvorBase:MiningTool".into(),
            display_name: "Mining Tool".into(),
            skill_id: Some(MINING.into()),
            fits_type: "MelvorBase:MiningTool".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:MiningPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:MiningPotion".into(),
            display_name: "Mining Potion".into(),
            skill_id: Some(MINING.into()),
            fits_type: "MelvorBase:MiningPotion".into(),
            unlock_requirements: vec![],
        },
    );

    let mut ess_pick = basic_item(
        "MelvorBase:EssenceImbuedPickaxe",
        "Essence Imbued Pickaxe",
        100,
    );
    ess_pick.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningTool".into(),
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: MINING.into(),
                level: 20,
            },
        }],
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:MiningAction".into(),
                    name: "EssenceItemChance".into(),
                },
                value: 1.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        consumes_on: vec![],
    });
    c.items.insert(ess_pick.id.clone(), ess_pick);

    let mut pot = basic_item("MelvorBase:MiningPotionI", "Mining Potion I", 12);
    pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningPotion".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:MiningAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.25,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![consume_trigger("MiningAction")],
    });
    c.items.insert(pot.id.clone(), pot);

    // Consumable-charge glove (like RabbitOvenMitts) to ensure baseline stripping works under fuzzing.
    let mut charge_gloves = basic_item("MelvorBase:ChargeGloves", "Charge Gloves", 50);
    charge_gloves.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Gloves".into(),
        occupies_slots: vec!["MelvorBase:Gloves".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: vec![GlobalModifier {
                stat_group: "GlobalPercentXpGained".into(),
                value: 0.05,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![consume_trigger("Action")],
    });
    c.items.insert(charge_gloves.id.clone(), charge_gloves);

    c.mining_essence_items.push("MelvorBase:RuneEssence".into());

    // Mining recipes
    c.mining_recipes.insert(
        "MelvorBase:Coal".into(),
        MiningRecipe {
            id: "MelvorBase:Coal".into(),
            display_name: "Coal".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Coal".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: Some("MelvorBase:RuneEssence".into()),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mining_recipes.insert(
        "MelvorBase:IronOre".into(),
        MiningRecipe {
            id: "MelvorBase:IronOre".into(),
            display_name: "Iron Ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 85.0,
            base_interval: 2200.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:IronOre".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: Some("MelvorBase:RuneEssence".into()),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: MINING.into(),
                    level: 25,
                },
            }],
            display_requirements: vec![],
        },
    );
    c.mining_recipes.insert(
        "MelvorBase:RuneEssence".into(),
        MiningRecipe {
            id: "MelvorBase:RuneEssence".into(),
            display_name: "Rune Essence".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 8.0,
            base_interval: 2200.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:RuneEssence".into(),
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

    // Woodcutting recipes
    c.woodcutting_recipes.insert(
        "MelvorBase:NormalTree".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:NormalTree".into(),
            display_name: "Normal Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 35.0,
            base_interval: 1800.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLogs".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.woodcutting_recipes.insert(
        "MelvorBase:OakTree".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:OakTree".into(),
            display_name: "Oak Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 95.0,
            base_interval: 2200.0,
            product: ItemQty {
                item_id: "MelvorBase:OakLogs".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: WOODCUTTING.into(),
                    level: 20,
                },
            }],
            display_requirements: vec![],
        },
    );

    // Smithing recipes
    c.artisan_recipes.insert(
        "MelvorBase:SteelBar".into(),
        ArtisanRecipe {
            id: "MelvorBase:SteelBar".into(),
            skill_id: SMITHING.into(),
            display_name: "Steel Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 60.0,
            base_interval: 2000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Coal".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SteelBar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "MelvorBase:IronBar".into(),
        ArtisanRecipe {
            id: "MelvorBase:IronBar".into(),
            skill_id: SMITHING.into(),
            display_name: "Iron Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 140.0,
            base_interval: 2000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:IronOre".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:IronBar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: SMITHING.into(),
                    level: 25,
                },
            }],
            display_requirements: vec![],
        },
    );

    // Runecrafting
    c.artisan_recipes.insert(
        "MelvorBase:AirRune".into(),
        ArtisanRecipe {
            id: "MelvorBase:AirRune".into(),
            skill_id: RUNECRAFTING.into(),
            display_name: "Air Rune".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 75.0,
            base_interval: 1800.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RuneEssence".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:AirRune".into(),
                quantity: 2,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Herblore consumes NormalLogs
    c.artisan_recipes.insert(
        "MelvorBase:BrewMiningPotion".into(),
        ArtisanRecipe {
            id: "MelvorBase:BrewMiningPotion".into(),
            skill_id: HERBLORE.into(),
            display_name: "Mining Potion I".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 70.0,
            base_interval: 1800.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:NormalLogs".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:MiningPotionI".into(),
                quantity: 4,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Shop purchases: speed upgrade + coal/essence supply packs
    c.shop_purchases.insert(
        "MelvorBase:SuperPickaxeHead".into(),
        ShopPurchase {
            id: "MelvorBase:SuperPickaxeHead".into(),
            display_name: "Super Pickaxe Head".into(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:Mining".into(),
            provides: ShopProvides {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:MiningAction".into(),
                            name: "PercentInterval".into(),
                        },
                        value: -0.30,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 250,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.shop_purchases.insert(
        "MelvorBase:EssencePack".into(),
        ShopPurchase {
            id: "MelvorBase:EssencePack".into(),
            display_name: "Essence Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:Materials".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RuneEssence".into(),
                    quantity: 10,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 15,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.acquisition_index = AcquisitionIndex::build(&c);
    c
}

#[test]
fn fuzz_guide_invariants_across_60_randomized_profiles_and_goals() {
    let catalog = Arc::new(build_fuzz_catalog());
    let mut rng = SplitMix64::new(0xF022_2026_0001_CAFE);

    for case in 0..60u64 {
        let mut profile = PlayerProfile::default();
        // Random starting levels (1..60)
        for &sid in &ALL_SKILLS {
            let lvl = rng.gen_range(1, 55) as u32;
            profile.set_skill_level(sid, lvl);
        }
        // Random starting GP (0..25_000)
        let start_gp = if rng.gen_bool(1, 4) {
            0
        } else {
            rng.gen_range(50, 25_000) as i64
        };
        profile.owned_pool.set_currency(GOLD, start_gp);

        // Always seed a high-value RareRelic in starting bank to verify it's NEVER liquidated!
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:RareRelic", 7);

        // Random starting bank materials & tools
        let bank_items = [
            "MelvorBase:Coal",
            "MelvorBase:RuneEssence",
            "MelvorBase:NormalLogs",
            "MelvorBase:IronOre",
        ];
        for iid in bank_items {
            if rng.gen_bool(1, 2) {
                profile
                    .owned_pool
                    .set_bank_quantity(iid, rng.gen_range(0, 400));
            }
        }
        if rng.gen_bool(1, 2) {
            profile
                .owned_pool
                .set_bank_quantity("MelvorBase:EssenceImbuedPickaxe", 1);
        }

        // Occasionally equip depleted consumable potions / charge gloves in saved loadouts
        // (adversarial test for strip_consumable_toolbelt_items & loadout sanitization!)
        if rng.gen_bool(1, 2) {
            let mut lo = SkillLoadout {
                potion: Some(ConsumableSlotConfig::new(
                    "MelvorBase:MiningPotionI",
                    DepletionMode::Deplete,
                )),
                ..Default::default()
            };
            lo.toolbelt.insert(
                "MelvorBase:MiningPotion".into(),
                "MelvorBase:MiningPotionI".into(),
            );
            lo.equipment
                .insert("MelvorBase:Gloves".into(), "MelvorBase:ChargeGloves".into());
            profile.skill_loadouts.insert(MINING.into(), lo);
        }

        // Random target subset (1..=5 skills) and targets above or below current level
        let mut targets = BTreeMap::new();
        let num_targets = rng.gen_range(1, 6) as usize;
        for _ in 0..num_targets {
            let sid = ALL_SKILLS[rng.gen_range(0, ALL_SKILLS.len() as u64) as usize];
            let cur = profile.skill_level(sid);
            let target = if rng.gen_bool(1, 8) {
                cur.saturating_sub(1).max(1)
            } else {
                (cur + rng.gen_range(5, 35) as u32).min(75)
            };
            targets.insert(sid.to_string(), target);
        }

        // Random excluded skills (only non-target skills so exclusions remain realistic)
        let mut excluded = BTreeSet::new();
        for &sid in &ALL_SKILLS {
            if !targets.contains_key(sid) && rng.gen_bool(1, 4) {
                excluded.insert(sid.to_string());
            }
        }

        let allow_sell_surplus = rng.gen_bool(1, 2);
        let use_bank_stock = rng.gen_bool(2, 3);
        let max_upgrades = rng.gen_range(0, 4) as usize;
        let setup_hours = rng.gen_range(0, 8) as f64;
        let deep = rng.gen_bool(1, 2);

        let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Guide {
                targets: targets.clone(),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus,
                use_bank_stock,
            },
            max_upgrades,
            setup_hours,
            excluded_skills: excluded.clone(),
            deep,
        };

        let report = plan_route(&runner, &req, &SimJobToken::new())
            .unwrap_or_else(|e| panic!("fuzz case {case} errored unexpectedly: {e}"));
        let guide = report
            .guide
            .unwrap_or_else(|| panic!("fuzz case {case}: missing guide report"));

        let active_targets: BTreeMap<String, u32> = targets
            .iter()
            .filter(|(sid, lvl)| profile.skill_level(sid) < **lvl)
            .map(|(k, &v)| (k.clone(), v))
            .collect();

        if active_targets.is_empty() {
            assert!(
                guide.fastest.is_none(),
                "fuzz case {case}: all targets already met, expected fastest == None"
            );
            continue;
        }

        let Some(fastest) = guide.fastest else {
            // Only allowable if a required upstream skill was excluded and unobtainable
            assert!(
                !excluded.is_empty(),
                "fuzz case {case}: fastest was None with NO excluded skills! targets={active_targets:?}"
            );
            continue;
        };

        // Invariant 1: Finite, non-negative timings everywhere
        assert!(
            fastest.total_hours.is_finite() && fastest.total_hours >= 0.0,
            "fuzz case {case}: invalid total_hours={}",
            fastest.total_hours
        );
        assert!(
            fastest.active_hours.is_finite() && fastest.active_hours >= 0.0,
            "fuzz case {case}: invalid active_hours={}",
            fastest.active_hours
        );
        assert!(
            fastest.passive_hours.is_finite() && fastest.passive_hours >= 0.0,
            "fuzz case {case}: invalid passive_hours={}",
            fastest.passive_hours
        );

        let route = &fastest.route;
        for step in &route.steps {
            assert!(
                step.start_hours.is_finite()
                    && step.finish_hours.is_finite()
                    && step.finish_hours + 1e-6 >= step.start_hours,
                "fuzz case {case}: non-monotonic step {:?}",
                step.step.label
            );
            assert!(
                step.step.active_hours >= -1e-9 && step.step.passive_hours >= -1e-9,
                "fuzz case {case}: negative step hours on {:?}",
                step.step.label
            );

            // Invariant 2: Never train an excluded skill!
            assert!(
                !excluded.contains(&step.step.skill_id),
                "fuzz case {case}: scheduled excluded skill {} in step {:?}",
                step.step.skill_id,
                step.step.label
            );

            // Invariant 3: NEVER liquidate starting bank RareRelic!
            if step.step.activity_id == "sell:surplus" {
                assert!(
                    !step.step.inputs.contains_key("MelvorBase:RareRelic"),
                    "fuzz case {case}: liquidated starting bank RareRelic!"
                );
            }
        }

        // Invariant 4: Honesty — if completed > 0, EVERY active target must be reached!
        let all_met = active_targets
            .iter()
            .all(|(sid, &t)| route.final_levels.get(sid).copied().unwrap_or(1) >= t);
        if route.completed > 0 {
            assert!(
                all_met,
                "fuzz case {case}: claimed completed={}/{} but final_levels={:?} < targets={:?}",
                route.completed, route.trials, route.final_levels, active_targets
            );
        }

        // Invariant 5: No-stall guarantee when NO skills are excluded!
        if excluded.is_empty() {
            assert!(
                all_met && route.completed == route.trials,
                "fuzz case {case}: stalled with zero exclusions! sell={allow_sell_surplus} bank={use_bank_stock} gp={start_gp} upg={max_upgrades} unlocks={:?} completed={}/{} targets={:?} final={:?} warnings={:?} steps={:?}",
                fastest
                    .unlock_summary
                    .iter()
                    .map(|u| &u.label)
                    .collect::<Vec<_>>(),
                route.completed,
                route.trials,
                active_targets,
                route.final_levels,
                route.warnings,
                route
                    .steps
                    .iter()
                    .map(|s| (&s.step.activity_id, s.step.actions, s.step.complete))
                    .collect::<Vec<_>>(),
            );
        }
    }
}
