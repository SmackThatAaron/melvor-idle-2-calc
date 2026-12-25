use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment, PlayerProfile,
    SkillLoadout, TimeWeatherConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, Currency, CurrencyQty, DaySegment,
    FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, Item, ItemCapabilities, ItemQty,
    ModifierBundle, OpenableCapability, Pet, ShopProvides, ShopPurchase, Skill, StatKey,
    ThievingRecipe, ToolbeltCapability, TypedData, WeatherType, WeightedItemDrop,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::SkillActionTarget;
use serde_json::json;
use std::sync::Arc;

const GP: &str = "MelvorBase:GoldPieces";
const LEGACY_GP: &str = "MelvorBase:GP";
const SMITHING: &str = "MelvorBase:Smithing";
const FARMING: &str = "MelvorBase:Farming";
const THIEVING: &str = "MelvorBase:Thieving";

fn mk_skill(id: &str) -> Skill {
    Skill {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        is_combat: false,
        requirements: Vec::new(),
    }
}

fn mk_item(id: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GP.into(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn mk_iq(id: &str, qty: i64) -> ItemQty {
    ItemQty {
        item_id: id.into(),
        quantity: qty,
    }
}

fn mk_cq(id: &str, qty: i64) -> CurrencyQty {
    CurrencyQty {
        currency_id: id.into(),
        quantity: qty,
    }
}

fn mk_artisan(
    id: &str,
    skill_id: &str,
    interval_ms: f64,
    ingredients: CostBundle,
    products: Vec<(&str, i64)>,
) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: skill_id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 10.0,
        base_interval: interval_ms,
        steps: 1,
        ingredients,
        products: products
            .into_iter()
            .map(|(pid, qty)| ChanceItemQty {
                item_id: pid.into(),
                quantity: qty,
                chance: 1.0,
                is_collectable: false,
            })
            .collect(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        goal_categories: Vec::new(),
    }
}

fn add_gp_currency(cat: &mut GameCatalog) {
    cat.currencies.insert(
        GP.into(),
        Currency {
            id: GP.into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
}

fn add_farming_base(cat: &mut GameCatalog, category_id: &str, plot_id: &str) {
    cat.skills.insert(FARMING.into(), mk_skill(FARMING));
    cat.farming_categories.insert(
        category_id.into(),
        FarmingCategory {
            id: category_id.into(),
            display_name: category_id.into(),
            icon: String::new(),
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
    cat.farming_plots.insert(
        plot_id.into(),
        FarmingPlot {
            id: plot_id.into(),
            display_name: plot_id.into(),
            category: category_id.into(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
}

fn mk_farming_recipe(
    id: &str,
    category_id: &str,
    interval_ms: f64,
    product: ItemQty,
    ingredients: CostBundle,
    automation_costs: CostBundle,
) -> FarmingRecipe {
    FarmingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: category_id.into(),
        base_experience: 25.0,
        base_interval: interval_ms,
        product,
        ingredients,
        disease_value_adjuster: 0.0,
        pest_value_adjuster: 0.0,
        automation_costs,
        automation_requirements: Vec::new(),
        free_auto_watering_requirements: Vec::new(),
        regrows: 0,
        regrow_interval: 0.0,
        grown_interval: 0.0,
        bonuses_when_grown: None,
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        can_water: None,
        can_compost: None,
        attracts_disease: None,
        attracts_pests: None,
    }
}

/// AUD-DAG-01: Unchilded passive currency (Farming automation GP) must still be debited and
/// recorded in `direct_gp` when `fund_gp = true` instead of being silently dropped.
#[test]
fn aud_dag_01_unchilded_passive_automation_gp_charged_and_debited() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));
    add_farming_base(&mut cat, "Test:Patch", "Test:Plot1");
    for id in ["Test:Seed", "Test:Herb", "Test:Potion"] {
        cat.items.insert(id.into(), mk_item(id, 10));
    }
    // Crop has NO currency in `ingredients` (so no GP child on the Farming node),
    // but DOES have GP in `automation_costs`.
    cat.farming_recipes.insert(
        "Test:GrowHerb".into(),
        mk_farming_recipe(
            "Test:GrowHerb",
            "Test:Patch",
            3_600_000.0,
            mk_iq("Test:Herb", 5),
            CostBundle {
                items: vec![mk_iq("Test:Seed", 1)],
                currencies: Vec::new(),
            },
            CostBundle {
                items: Vec::new(),
                currencies: vec![mk_cq(GP, 50)],
            },
        ),
    );
    cat.artisan_recipes.insert(
        "Test:Brew".into(),
        mk_artisan(
            "Test:Brew",
            SMITHING,
            1_000.0,
            CostBundle {
                items: vec![mk_iq("Test:Herb", 1)],
                currencies: Vec::new(),
            },
            vec![("Test:Potion", 1)],
        ),
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);
    profile.set_skill_level(FARMING, 50);
    profile.farming.unlocked_plots.insert("Test:Plot1".into());
    profile.farming.plot_assignments.insert(
        "Test:Plot1".into(),
        FarmingPlotAssignment {
            auto_plant: true,
            auto_harvest: true,
            ..Default::default()
        },
    );
    profile.sync_unlock_mirrors();
    profile.owned_pool.set_bank_quantity("Test:Seed", 50);
    profile.owned_pool.set_currency(GP, 10_000);

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "Test:Potion".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.fund_gp = true;
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.goal_completed_trials, Some(2));
    assert!(
        report.direct_gp >= 50.0,
        "Farming automation GP must be billed into direct_gp when fund_gp=true, got {}",
        report.direct_gp
    );
}

/// AUD-DAG-02: In `MaxFromStock`, a `Deplete` consumable that is ALSO a convertible ingredient
/// must only draw from true real bank stock, never from virtual `u64::MAX / 4` ingredient credit.
#[test]
fn aud_dag_02_max_from_stock_consumable_cannot_draw_virtual_ingredient_credit() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));

    cat.items.insert("Test:Ore".into(), mk_item("Test:Ore", 5));
    let mut bar = mk_item("Test:Bar", 10);
    bar.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:SmithingPotion".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ActionComplete".into(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    cat.items.insert("Test:Bar".into(), bar);
    cat.items
        .insert("Test:Plate".into(), mk_item("Test:Plate", 30));

    // Ore -> Bar (convertible ingredient)
    cat.artisan_recipes.insert(
        "Test:SmeltBar".into(),
        mk_artisan(
            "Test:SmeltBar",
            SMITHING,
            1_000.0,
            CostBundle {
                items: vec![mk_iq("Test:Ore", 1)],
                currencies: Vec::new(),
            },
            vec![("Test:Bar", 1)],
        ),
    );
    // Bar -> Plate (Bar is BOTH convertible ingredient AND a Deplete consumable on the loadout!)
    cat.artisan_recipes.insert(
        "Test:ForgePlate".into(),
        mk_artisan(
            "Test:ForgePlate",
            SMITHING,
            1_000.0,
            CostBundle {
                items: vec![mk_iq("Test:Bar", 1)],
                currencies: Vec::new(),
            },
            vec![("Test:Plate", 1)],
        ),
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);
    profile.owned_pool.set_bank_quantity("Test:Ore", 20);
    // Only 2 real Bars in bank!
    profile.owned_pool.set_bank_quantity("Test:Bar", 2);
    let mut lo = SkillLoadout::default();
    lo.toolbelt
        .insert("MelvorBase:SmithingPotion".into(), "Test:Bar".into());
    lo.potion = Some(ConsumableSlotConfig::new(
        "Test:Bar",
        DepletionMode::Deplete,
    ));
    profile.skill_loadouts.insert(SMITHING.into(), lo);

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "Test:Plate".into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    let bar_cons = report
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "Test:Bar");
    if let Some(c) = bar_cons {
        assert!(
            c.total_consumed <= 2.0 + 1e-6,
            "Deplete consumable must never draw virtual u64::MAX/4 ingredient credit (consumed {})",
            c.total_consumed
        );
    }
    // Real bank had 2 Bars + 20 Ore (each craft consumes 1 Bar as ingredient; consumable draws up to 2).
    assert!(
        report.output_quantity <= 22.0,
        "output_quantity {} exceeded total real convertible stock",
        report.output_quantity
    );
}

/// AUD-DAG-04: Currency IDs in the byproduct pool must never leak into `net_surplus_byproducts`.
#[test]
fn aud_dag_04_currency_surplus_excluded_from_net_surplus_byproducts() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.currencies.insert(
        "Test:Token".into(),
        Currency {
            id: "Test:Token".into(),
            display_name: "Token".into(),
            display_name_short: "TOK".into(),
            icon: String::new(),
            display_priority: 1,
        },
    );
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));
    cat.items
        .insert("Test:Shard".into(), mk_item("Test:Shard", 5));
    cat.items
        .insert("Test:Relic".into(), mk_item("Test:Relic", 50));
    // Shop bundle yields 1 Shard + 100 surplus Test:Token currencies!
    cat.shop_purchases.insert(
        "Test:ShardBundle".into(),
        ShopPurchase {
            id: "Test:ShardBundle".into(),
            display_name: "Shard Bundle".into(),
            icon: String::new(),
            description: None,
            subcategory: "Test:General".into(),
            provides: ShopProvides {
                items: vec![mk_iq("Test:Shard", 1)],
                currencies: vec![mk_cq("Test:Token", 100), mk_cq(GP, 5)],
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![mk_cq(GP, 20)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.artisan_recipes.insert(
        "Test:MakeRelic".into(),
        mk_artisan(
            "Test:MakeRelic",
            SMITHING,
            1_000.0,
            CostBundle {
                items: vec![mk_iq("Test:Shard", 1)],
                currencies: Vec::new(),
            },
            vec![("Test:Relic", 1)],
        ),
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);
    profile.owned_pool.set_currency(GP, 10_000);

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "Test:Relic".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(3);
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        !report.net_surplus_byproducts.contains_key("Test:Token"),
        "Currency ID Test:Token must not appear in net_surplus_byproducts: {:?}",
        report.net_surplus_byproducts
    );
    assert!(
        !report.net_surplus_byproducts.contains_key(GP),
        "Currency ID GP must not appear in net_surplus_byproducts: {:?}",
        report.net_surplus_byproducts
    );
}

/// AUD-DAG-07: Duration-based `SteadyState` Thieving roots must align `qty_demanded` with
/// `qty_produced` and not be falsely flagged incomplete when RNG drops fall below `est_steady_root_qty`.
#[test]
fn aud_dag_07_steady_state_thieving_root_not_marked_incomplete() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.skills.insert(THIEVING.into(), mk_skill(THIEVING));
    cat.items
        .insert("Test:Loot".into(), mk_item("Test:Loot", 100));
    cat.items
        .insert("Test:Gloves".into(), mk_item("Test:Gloves", 10));
    cat.items
        .get_mut("Test:Gloves")
        .unwrap()
        .capabilities
        .toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:ThievingUtility".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ActionComplete".into(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));
    cat.artisan_recipes.insert(
        "Test:MakeGloves".into(),
        mk_artisan(
            "Test:MakeGloves",
            SMITHING,
            1_000.0,
            CostBundle::default(),
            vec![("Test:Gloves", 5)],
        ),
    );
    cat.thieving_recipes.insert(
        "Test:Target".into(),
        ThievingRecipe {
            id: "Test:Target".into(),
            display_name: "Target".into(),
            icon: String::new(),
            category: "Test:Cat".into(),
            recipe_type: None,
            base_experience: 20.0,
            base_interval: 2_000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.25,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "Test:Loot".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: Vec::new(),
            heist_bonuses: Vec::new(),
            requirements: Vec::new(),
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(THIEVING, 50);
    profile.set_skill_level(SMITHING, 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    let mut th_lo = SkillLoadout::default();
    th_lo
        .toolbelt
        .insert("MelvorBase:ThievingUtility".into(), "Test:Gloves".into());
    th_lo.extra_consumables.insert(
        "MelvorBase:ThievingUtility".into(),
        ConsumableSlotConfig::new("Test:Gloves", DepletionMode::SelfSustain),
    );
    profile.skill_loadouts.insert(THIEVING.into(), th_lo);

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "Test:Loot".into(),
        },
    );
    req.mode = CalcMode::SteadyState;
    req.steady_state_hours = 0.25;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        report.blocked_reason.is_none(),
        "SteadyState Thieving root must not be blocked: {:?}",
        report.blocked_reason
    );
    assert!(
        (report.root.qty_demanded - report.root.qty_produced).abs() < 1e-6,
        "Expected qty_demanded ({}) == qty_produced ({}) for duration-sampled Thieving root",
        report.root.qty_demanded,
        report.root.qty_produced
    );
}

/// AUD-DAG-09: `req.time_weather` override must apply to passive Farming probes and trials
/// even when `profile.time_weather` is pinned to a different segment.
#[test]
fn aud_dag_09_request_time_weather_override_applies_to_passive_farming() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    add_farming_base(&mut cat, "Test:Patch", "Test:Plot1");
    cat.day_segments.insert(
        "MelvorBase:Day".into(),
        DaySegment {
            id: "MelvorBase:Day".into(),
            display_name: "Day".into(),
            icon: String::new(),
            start_time: 28_800,
        },
    );
    cat.day_segments.insert(
        "MelvorBase:Night".into(),
        DaySegment {
            id: "MelvorBase:Night".into(),
            display_name: "Night".into(),
            icon: String::new(),
            start_time: 72_000,
        },
    );
    cat.weather_types.insert(
        "MelvorBase:Clear".into(),
        WeatherType {
            id: "MelvorBase:Clear".into(),
            display_name: "Clear".into(),
            weight: 1.0,
        },
    );
    cat.items
        .insert("Test:MoonHerb".into(), mk_item("Test:MoonHerb", 10));
    cat.farming_recipes.insert(
        "Test:GrowMoonHerb".into(),
        mk_farming_recipe(
            "Test:GrowMoonHerb",
            "Test:Patch",
            4.0 * 3_600_000.0, // 4h base
            mk_iq("Test:MoonHerb", 10),
            CostBundle::default(),
            CostBundle::default(),
        ),
    );
    // Pet halves Farming interval (-50%) ONLY during Night.
    cat.pets.insert(
        "Test:MoonPet".into(),
        Pet {
            id: "Test:MoonPet".into(),
            display_name: "Moon Pet".into(),
            skill_id: Some(FARMING.into()),
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".into(),
                        name: "PercentInterval".into(),
                    },
                    value: -0.50,
                    local_context: None,
                    from_context: None,
                    condition: Some(TypedData {
                        kind: "MelvorBase:DaySegment".into(),
                        data: json!({ "DaySegment": "MelvorBase:Night" }),
                    }),
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(FARMING, 50);
    profile.owned_pets.insert("Test:MoonPet".into());
    profile.farming.unlocked_plots.insert("Test:Plot1".into());
    profile.sync_unlock_mirrors();
    profile.time_weather = TimeWeatherConfig::Pinned {
        day_segment: Some("MelvorBase:Day".into()),
        weather_type: Some("MelvorBase:Clear".into()),
    };

    let runner = SimRunner::new(Arc::new(cat), profile.clone());

    let mut req_day = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "Test:MoonHerb".into(),
        },
    );
    req_day.mode = CalcMode::TargetQuantity(10);
    req_day.stage1_trials = 2;
    req_day.stage2_trials = 2;

    let mut req_night = req_day.clone();
    req_night.time_weather = Some(TimeWeatherConfig::Pinned {
        day_segment: Some("MelvorBase:Night".into()),
        weather_type: Some("MelvorBase:Clear".into()),
    });

    let rep_day = runner
        .run_chain_two_stage(&req_day, &SimJobToken::new(), |_| {})
        .unwrap();
    let rep_night = runner
        .run_chain_two_stage(&req_night, &SimJobToken::new(), |_| {})
        .unwrap();

    assert!(
        rep_night.wall_clock_hours < rep_day.wall_clock_hours * 0.75,
        "req.time_weather=Night must apply to passive Farming (day={}h, night={}h)",
        rep_day.wall_clock_hours,
        rep_night.wall_clock_hours
    );
}

/// AUD-DAG-12: `ToolbeltItemEquipped { quantity > 1 }` recipes must not be falsely locked in
/// `SteadyState` when `no_bank_consumables = true` and the player had sufficient stocked charges.
#[test]
fn aud_dag_12_no_bank_steady_state_preserves_multi_qty_toolbelt_access() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.skills.insert(THIEVING.into(), mk_skill(THIEVING));
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));

    let mut lockpick = mk_item("Test:Lockpick", 5);
    lockpick.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:ThievingUtility".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ActionComplete".into(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    cat.items.insert("Test:Lockpick".into(), lockpick);
    cat.items
        .insert("Test:VaultGem".into(), mk_item("Test:VaultGem", 500));

    // Repeatable craft to self-sustain Lockpicks
    cat.artisan_recipes.insert(
        "Test:CraftLockpick".into(),
        mk_artisan(
            "Test:CraftLockpick",
            SMITHING,
            1_000.0,
            CostBundle::default(),
            vec![("Test:Lockpick", 5)],
        ),
    );
    // Thieving recipe requiring quantity=5 Lockpicks in toolbelt!
    cat.thieving_recipes.insert(
        "Test:Vault".into(),
        ThievingRecipe {
            id: "Test:Vault".into(),
            display_name: "Vault".into(),
            icon: String::new(),
            category: "Test:Cat".into(),
            recipe_type: None,
            base_experience: 50.0,
            base_interval: 2_000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "Test:VaultGem".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: Vec::new(),
            heist_bonuses: Vec::new(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: THIEVING.into(),
                    item_id: "Test:Lockpick".into(),
                    quantity: 5,
                },
            }],
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(THIEVING, 50);
    profile.set_skill_level(SMITHING, 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.owned_pool.set_bank_quantity("Test:Lockpick", 20);
    let mut lo = SkillLoadout::default();
    lo.toolbelt
        .insert("MelvorBase:ThievingUtility".into(), "Test:Lockpick".into());
    lo.extra_consumables.insert(
        "MelvorBase:ThievingUtility".into(),
        ConsumableSlotConfig::new("Test:Lockpick", DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(THIEVING.into(), lo);

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "Test:Vault".into(),
        }),
    );
    req.mode = CalcMode::SteadyState;
    req.no_bank_consumables = true;
    req.steady_state_hours = 0.25;
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        report.root.requirement_status.is_unlocked(),
        "ToolbeltItemEquipped(qty=5) must remain unlocked in SteadyState with no_bank_consumables=true"
    );
    assert!(
        report.root.actions_completed > 0.0,
        "Expected Thieving actions to execute, got {}",
        report.root.actions_completed
    );
}

/// AUD-SCH-01: AFK schedule valuation must use `item_drop_value_gp` (expected opened value)
/// instead of raw `item_sell_price_gp` for produced openable containers.
#[test]
fn aud_sch_01_schedule_values_openable_loot_by_drop_value() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));

    cat.items
        .insert("Test:Diamond".into(), mk_item("Test:Diamond", 1_000));
    let mut chest = mk_item("Test:Chest", 1); // Raw sell price = 1 GP, opened EV = 1_000 GP!
    chest.capabilities.openable = Some(OpenableCapability {
        always_drops: vec![mk_iq("Test:Diamond", 1)],
        drop_table: Vec::new(),
        requirements: Vec::new(),
    });
    cat.items.insert("Test:Chest".into(), chest);
    cat.artisan_recipes.insert(
        "Test:MakeChest".into(),
        mk_artisan(
            "Test:MakeChest",
            SMITHING,
            3_600_000.0, // 1 chest per hour -> 24 chests per day -> 24,000 GP/day
            CostBundle::default(),
            vec![("Test:Chest", 1)],
        ),
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "Test:MakeChest".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::SteadyState;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let report = runner
        .optimize_afk_schedule(&req, &AfkSchedule::Continuous, &SimJobToken::new())
        .unwrap();
    assert!(
        report.true_net_gp_per_day > 10_000.0,
        "Schedule must value openable chests at drop EV (~24,000 GP/day), not 1 GP sell price; got {}",
        report.true_net_gp_per_day
    );
}

/// AUD-SCH-03: `Offers::quote` fallback scaling must never truncate a mandatory input to `0`,
/// preventing useless shop purchases when a non-shop co-ingredient is at 0 stock.
#[test]
fn aud_sch_03_shop_quote_fallback_does_not_truncate_mandatory_input_to_zero() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));

    cat.items
        .insert("Test:ShopFlux".into(), mk_item("Test:ShopFlux", 1));
    cat.items
        .insert("Test:RareCore".into(), mk_item("Test:RareCore", 10));
    cat.items
        .insert("Test:Widget".into(), mk_item("Test:Widget", 500));
    cat.shop_purchases.insert(
        "Test:BuyFlux".into(),
        ShopPurchase {
            id: "Test:BuyFlux".into(),
            display_name: "Buy Flux".into(),
            icon: String::new(),
            description: None,
            subcategory: "Test:General".into(),
            provides: ShopProvides {
                items: vec![mk_iq("Test:ShopFlux", 1)],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![mk_cq(GP, 1)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    // Recipe needs 100 ShopFlux + 1 RareCore per action.
    cat.artisan_recipes.insert(
        "Test:BuildWidget".into(),
        mk_artisan(
            "Test:BuildWidget",
            SMITHING,
            3_600_000.0,
            CostBundle {
                items: vec![mk_iq("Test:ShopFlux", 100), mk_iq("Test:RareCore", 1)],
                currencies: Vec::new(),
            },
            vec![("Test:Widget", 1)],
        ),
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);
    // Enough GP to buy Flux, but ZERO RareCore in bank (and no source of RareCore)!
    profile.owned_pool.set_currency(GP, 5_000);

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "Test:Widget".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.fund_gp = true;
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let report = runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![2.0]),
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(
        report.shop_orders.is_empty(),
        "Must not buy ShopFlux when mandatory co-ingredient RareCore has 0 stock, got {:?}",
        report.shop_orders
    );
}

/// AUD-SCH-04: Continuous schedule balancing must match legacy `"MelvorBase:GP"` wallet keys
/// against `"MelvorBase:GoldPieces"` shop costs via `currency_balance_key`.
#[test]
fn aud_sch_04_continuous_schedule_matches_legacy_gp_key_with_shop_costs() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));

    cat.items.insert("Test:Ore".into(), mk_item("Test:Ore", 5));
    cat.items
        .insert("Test:Coal".into(), mk_item("Test:Coal", 5));
    cat.items
        .insert("Test:Steel".into(), mk_item("Test:Steel", 50));

    // Upstream gathering/artisan produces Ore
    cat.artisan_recipes.insert(
        "Test:MineOre".into(),
        mk_artisan(
            "Test:MineOre",
            SMITHING,
            3_600.0, // fast
            CostBundle::default(),
            vec![("Test:Ore", 1)],
        ),
    );
    // Shop sells Coal for canonical MelvorBase:GoldPieces
    cat.shop_purchases.insert(
        "Test:BuyCoal".into(),
        ShopPurchase {
            id: "Test:BuyCoal".into(),
            display_name: "Buy Coal".into(),
            icon: String::new(),
            description: None,
            subcategory: "Test:General".into(),
            provides: ShopProvides {
                items: vec![mk_iq("Test:Coal", 10)],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![mk_cq(GP, 10)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    // Root recipe needs Ore (produced) + Coal (bought with GP)
    cat.artisan_recipes.insert(
        "Test:SmeltSteel".into(),
        mk_artisan(
            "Test:SmeltSteel",
            SMITHING,
            3_600.0,
            CostBundle {
                items: vec![mk_iq("Test:Ore", 1), mk_iq("Test:Coal", 1)],
                currencies: Vec::new(),
            },
            vec![("Test:Steel", 1)],
        ),
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);
    // Store GP ONLY under the legacy `"MelvorBase:GP"` key!
    profile.owned_pool.currencies.clear();
    profile.owned_pool.set_currency(LEGACY_GP, 1_000_000);

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "Test:Steel".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(500);
    req.fund_gp = true;
    req.use_bank_for_submaterials = true;
    req.objective = ObjectiveMetric::EffectiveTargetXpPerHr;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let report = runner
        .optimize_afk_schedule(&req, &AfkSchedule::Continuous, &SimJobToken::new())
        .unwrap();
    assert!(
        report.blocks.len() >= 2,
        "Continuous schedule must balance upstream Ore + root Steel using legacy GP wallet, got blocks {:?}",
        report.blocks
    );
    assert!(
        !report.shop_orders.is_empty(),
        "Expected Coal shop orders funded by legacy MelvorBase:GP wallet"
    );
}

/// NEW-SCH-01: AFK schedule passive allocation must read `req.profile.{farming,ranching}.displace_global_buffs`
/// (not `plan.active_working_profile`, which clears them to `false`) and strip displaced plots from `state.profile`.
#[test]
fn new_sch_01_schedule_honors_profile_displace_global_buffs_and_strips_displaced_plots() {
    let mut cat = GameCatalog::default();
    add_gp_currency(&mut cat);
    cat.skills.insert(SMITHING.into(), mk_skill(SMITHING));
    add_farming_base(&mut cat, "Test:Patch", "Test:BuffPlot");

    for id in ["Test:BuffFlower", "Test:Herb", "Test:Salve"] {
        cat.items.insert(id.into(), mk_item(id, 10));
    }
    // Global buff crop currently grown on the ONLY unlocked plot (grants +100% Smithing XP!).
    let mut buff_crop = mk_farming_recipe(
        "Test:GrowBuffFlower",
        "Test:Patch",
        3_600_000.0,
        mk_iq("Test:BuffFlower", 1),
        CostBundle::default(),
        CostBundle::default(),
    );
    buff_crop.bonuses_when_grown = Some(ModifierBundle {
        global: Vec::new(),
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:Experience".into(),
                name: "PercentXPGained".into(),
            },
            value: 1.0,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
        combat_effect: Vec::new(),
    });
    cat.farming_recipes
        .insert("Test:GrowBuffFlower".into(), buff_crop);

    // Supply herb needed by Smithing craft (0.5h growth -> 10 herbs)
    cat.farming_recipes.insert(
        "Test:GrowHerb".into(),
        mk_farming_recipe(
            "Test:GrowHerb",
            "Test:Patch",
            1_800_000.0,
            mk_iq("Test:Herb", 10),
            CostBundle::default(),
            CostBundle::default(),
        ),
    );
    cat.artisan_recipes.insert(
        "Test:MakeSalve".into(),
        mk_artisan(
            "Test:MakeSalve",
            SMITHING,
            3_600_000.0, // 1 craft/hr, 10 base XP
            CostBundle {
                items: vec![mk_iq("Test:Herb", 1)],
                currencies: Vec::new(),
            },
            vec![("Test:Salve", 1)],
        ),
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);
    profile.set_skill_level(FARMING, 50);
    profile
        .farming
        .unlocked_plots
        .insert("Test:BuffPlot".into());
    profile.farming.displace_global_buffs = true;
    profile.farming.plot_assignments.insert(
        "Test:BuffPlot".into(),
        FarmingPlotAssignment {
            recipe_id: Some("Test:GrowBuffFlower".into()),
            providing_bonuses: true,
            auto_plant: true,
            auto_harvest: true,
            ..Default::default()
        },
    );
    profile.sync_unlock_mirrors();

    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "Test:Salve".into(),
        },
    );
    req.mode = CalcMode::SteadyState;
    req.denominator = RateDenominator::WallClockMax;
    // Leave `req.displace_global_buffs == None` so it MUST fall back to `req.profile.farming.displace_global_buffs == true`!
    req.displace_global_buffs = None;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let report = runner
        .optimize_afk_schedule(&req, &AfkSchedule::Continuous, &SimJobToken::new())
        .unwrap();
    let smithing_xp_day = report
        .xp_by_skill_per_day
        .get(SMITHING)
        .copied()
        .unwrap_or(0.0);
    // 1) Plot MUST have been displaced to grow Herbs so Smithing actually ran (> 0 XP/day).
    assert!(
        smithing_xp_day > 100.0,
        "Schedule must honor profile.farming.displace_global_buffs=true to grow Herbs; smithing XP/day={smithing_xp_day}"
    );
    // 2) Because BuffPlot was displaced, Smithing must NOT receive the +100% XP buff
    //    (max 24 crafts/day * 10 base XP = 240 XP/day; with the undisplaced buff it would be ~480 XP/day).
    assert!(
        smithing_xp_day <= 250.0,
        "Displaced BuffPlot +100% XP bonus must be stripped from active blocks; smithing XP/day={smithing_xp_day}"
    );
}
