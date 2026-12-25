//! Independent tiny exhaustive deterministic choice oracle for `planner::plan_route`
//! on finite skill-level goals (`Goal::Level`).
//!
//! All recipes in this file have zero RNG and closed-form analytic times, switch counts,
//! setup hours, upgrade counts, and skill usage. Healthy oracle tests verify that the
//! fixture and analytic oracle agree with the planner on working paths; focused regression
//! tests below capture verified counterexamples.

use std::collections::BTreeSet;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{AfkSchedule, FarmingPlotAssignment, PlayerProfile};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, Currency, CurrencyQty,
    EquipmentCapability, EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog,
    Item, ItemCapabilities, ItemQty, MiningRecipe, ModifierBundle, ShopProvides, ShopPurchase,
    Skill, StatKey, ToolbeltCapability, ToolbeltSlot, WoodcuttingRecipe,
};
use mi2_sim::planner::{Goal, PlannerReport, PlannerRequest, Route, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::standard_xp_for_level;
use serde_json::json;

const SMITHING: &str = "MelvorBase:Smithing";
const CRAFTING: &str = "MelvorBase:Crafting";
const MINING: &str = "MelvorBase:Mining";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const FARMING: &str = "MelvorBase:Farming";
const GP: &str = "MelvorBase:GoldPieces";
const EPS: f64 = 1e-6;

#[derive(Clone, Debug)]
struct AnalyticStrategy {
    name: &'static str,
    hours: f64,
    switches: u64,
    setup_hours: f64,
    upgrades: usize,
    optional_skills: &'static [&'static str],
}

fn oracle_choose(
    strategies: &[AnalyticStrategy],
    max_upgrades: usize,
    setup_hours: f64,
    excluded_skills: &BTreeSet<String>,
) -> (Option<AnalyticStrategy>, Option<AnalyticStrategy>) {
    let mut legal: Vec<AnalyticStrategy> = strategies
        .iter()
        .filter(|s| {
            s.upgrades <= max_upgrades
                && s.setup_hours <= setup_hours + 1e-9
                && !s
                    .optional_skills
                    .iter()
                    .any(|sk| excluded_skills.contains(*sk))
        })
        .cloned()
        .collect();
    legal.sort_by(|a, b| {
        a.hours
            .total_cmp(&b.hours)
            .then_with(|| a.switches.cmp(&b.switches))
            .then_with(|| a.setup_hours.total_cmp(&b.setup_hours))
            .then_with(|| a.name.cmp(b.name))
    });
    let Some(fastest) = legal.first().cloned() else {
        return (None, None);
    };
    let fewer = legal
        .iter()
        .filter(|s| s.hours <= fastest.hours * 1.05 && s.switches < fastest.switches)
        .min_by(|a, b| {
            a.switches
                .cmp(&b.switches)
                .then_with(|| a.hours.total_cmp(&b.hours))
                .then_with(|| a.setup_hours.total_cmp(&b.setup_hours))
                .then_with(|| a.name.cmp(b.name))
        })
        .cloned();
    (Some(fastest), fewer)
}

fn xp_bonus(skill: &str, pct: f64) -> ModifierBundle {
    ModifierBundle {
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:Experience".into(),
                name: "PercentXPGained".into(),
            },
            value: pct,
            local_context: Some(json!({"Component":{"Entity":skill,"Component":"Experience"}})),
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    }
}

fn add_skill(catalog: &mut GameCatalog, id: &str) {
    catalog.skills.insert(
        id.into(),
        Skill {
            id: id.into(),
            display_name: id.rsplit(':').next().unwrap_or(id).into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
}

fn add_gp(catalog: &mut GameCatalog) {
    catalog.currencies.insert(
        GP.into(),
        Currency {
            id: GP.into(),
            display_name: "Gold".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
}

fn make_item(id: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: id.rsplit(':').next().unwrap_or(id).into(),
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

fn make_artisan(
    id: &str,
    skill: &str,
    xp: f64,
    interval_ms: f64,
    ingredients: Vec<(&str, i64)>,
    products: Vec<(&str, i64)>,
    requirements: Vec<Requirement>,
) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: skill.into(),
        display_name: id.rsplit(':').next().unwrap_or(id).into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: interval_ms,
        steps: 1,
        ingredients: CostBundle {
            items: ingredients
                .into_iter()
                .map(|(item_id, quantity)| ItemQty {
                    item_id: item_id.into(),
                    quantity,
                })
                .collect(),
            currencies: vec![],
        },
        products: products
            .into_iter()
            .map(|(item_id, quantity)| ChanceItemQty {
                item_id: item_id.into(),
                quantity,
                chance: 1.0,
                is_collectable: false,
            })
            .collect(),
        requirements,
        display_requirements: vec![],
        goal_categories: vec![],
    }
}

fn make_mining(id: &str, xp: f64, interval_ms: f64, product_id: &str) -> MiningRecipe {
    MiningRecipe {
        id: id.into(),
        display_name: id.rsplit(':').next().unwrap_or(id).into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: interval_ms,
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
    }
}

fn make_shop(
    id: &str,
    cost_gp: i64,
    cost_items: Vec<(&str, i64)>,
    provides: ShopProvides,
    requirements: Vec<Requirement>,
) -> ShopPurchase {
    ShopPurchase {
        id: id.into(),
        display_name: id.rsplit(':').next().unwrap_or(id).into(),
        icon: String::new(),
        description: None,
        subcategory: String::new(),
        allow_bulk_purchase: false,
        default_buy_limit: 1,
        requirements,
        display_requirements: vec![],
        costs: CostBundle {
            items: cost_items
                .into_iter()
                .map(|(item_id, quantity)| ItemQty {
                    item_id: item_id.into(),
                    quantity,
                })
                .collect(),
            currencies: if cost_gp > 0 {
                vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: cost_gp,
                }]
            } else {
                vec![]
            },
        },
        provides,
    }
}

fn level_req(skill: &str, level: u32, is_or: bool) -> Requirement {
    Requirement {
        kind: RequirementKind::Level {
            skill_id: skill.into(),
            level,
        },
        is_or,
    }
}

fn shop_req(id: &str) -> Requirement {
    Requirement {
        kind: RequirementKind::ShopPurchase {
            purchase_id: id.into(),
            amount: 1,
        },
        is_or: false,
    }
}

fn add_toolbelt_tool(
    catalog: &mut GameCatalog,
    slot_id: &str,
    item_id: &str,
    bonus: ModifierBundle,
) {
    catalog.toolbelt_slots.insert(
        slot_id.into(),
        ToolbeltSlot {
            id: slot_id.into(),
            display_name: slot_id.into(),
            skill_id: Some(SMITHING.into()),
            fits_type: slot_id.into(),
            unlock_requirements: vec![],
        },
    );
    let mut item = make_item(item_id, 10);
    item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: slot_id.into(),
        requirements: vec![],
        bonuses: Some(bonus),
        can_equip_quantity: false,
        consumes_on: vec![],
    });
    catalog.items.insert(item_id.into(), item);
}

fn add_equipment_hat(
    catalog: &mut GameCatalog,
    slot_id: &str,
    item_id: &str,
    bonus: ModifierBundle,
) {
    catalog.equipment_slots.insert(
        slot_id.into(),
        EquipmentSlot {
            id: slot_id.into(),
            display_name: slot_id.into(),
            fits_type: slot_id.into(),
            unlock_requirements: vec![],
        },
    );
    let mut item = make_item(item_id, 10);
    item.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: slot_id.into(),
        occupies_slots: vec![slot_id.into()],
        requirements: vec![],
        stats: Default::default(),
        bonuses: Some(bonus),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    catalog.items.insert(item_id.into(), item);
}

fn add_farming_base(catalog: &mut GameCatalog, profile: &mut PlayerProfile, auto_harvest: bool) {
    add_skill(catalog, FARMING);
    profile.set_skill_progress(FARMING, 1, 0.0);
    catalog.farming_categories.insert(
        "test:Garden".into(),
        FarmingCategory {
            id: "test:Garden".into(),
            display_name: "Garden".into(),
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
        "test:PlotA".into(),
        FarmingPlot {
            id: "test:PlotA".into(),
            display_name: "Plot A".into(),
            category: "test:Garden".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    profile.farming.unlocked_plots.insert("test:PlotA".into());
    profile.farming.plot_assignments.insert(
        "test:PlotA".into(),
        FarmingPlotAssignment {
            auto_harvest,
            ..Default::default()
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn add_farming_crop(
    catalog: &mut GameCatalog,
    id: &str,
    display: &str,
    xp: f64,
    grow_hours: f64,
    product_id: &str,
    product_qty: i64,
    seed_id: Option<&str>,
    requirements: Vec<Requirement>,
) {
    catalog.farming_recipes.insert(
        id.into(),
        FarmingRecipe {
            id: id.into(),
            display_name: display.into(),
            icon: String::new(),
            category: "test:Garden".into(),
            base_experience: xp,
            base_interval: grow_hours * 3_600_000.0,
            product: ItemQty {
                item_id: product_id.into(),
                quantity: product_qty,
            },
            ingredients: CostBundle {
                items: seed_id
                    .map(|s| {
                        vec![ItemQty {
                            item_id: s.into(),
                            quantity: 1,
                        }]
                    })
                    .unwrap_or_default(),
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
            requirements,
            display_requirements: vec![],
        },
    );
}

fn solve(mut catalog: GameCatalog, req: &PlannerRequest) -> PlannerReport {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    plan_route(&runner, req, &SimJobToken::new()).unwrap()
}

fn base_smithing_fixture(gap_xp: f64) -> (GameCatalog, PlannerRequest) {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 98, standard_xp_for_level(99) - gap_xp);
    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 99,
            pin: None,
        },
        max_upgrades: 1,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    (catalog, req)
}

fn assert_route_matches(actual: &Route, expected: &AnalyticStrategy, ctx: &str) {
    assert!(
        (actual.hours - expected.hours).abs() < EPS,
        "{ctx}: expected {} hours={}, got hours={} (label={:?}, steps={:?})",
        expected.name,
        expected.hours,
        actual.hours,
        actual.label,
        actual
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, s.start_hours, s.finish_hours))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        actual.manual_switches, expected.switches,
        "{ctx}: expected {} switches={}, got switches={} (label={:?})",
        expected.name, expected.switches, actual.manual_switches, actual.label
    );
    assert!(
        (actual.setup_hours - expected.setup_hours).abs() < EPS,
        "{ctx}: expected {} setup_hours={}, got setup_hours={} (label={:?})",
        expected.name,
        expected.setup_hours,
        actual.setup_hours,
        actual.label
    );
}

// ---------------------------------------------------------------------------
// 1. Healthy baseline oracle tests (prove fixture & oracle alignment)
// ---------------------------------------------------------------------------

#[test]
fn oracle_healthy_two_reports_five_percent_band_limits_and_exclusions() {
    let strategies = vec![
        AnalyticStrategy {
            name: "Direct",
            hours: 1.0,
            switches: 0,
            setup_hours: 0.0,
            upgrades: 0,
            optional_skills: &[],
        },
        AnalyticStrategy {
            name: "TinyShop",
            hours: 3470.0 / 3600.0,
            switches: 1,
            setup_hours: 0.0,
            upgrades: 1,
            optional_skills: &[],
        },
        AnalyticStrategy {
            name: "BigShop",
            hours: 0.60,
            switches: 1,
            setup_hours: 0.10,
            upgrades: 1,
            optional_skills: &[CRAFTING],
        },
    ];

    for (max_upgrades, setup_hours, exclude_crafting) in [
        (0, 1.0, false),
        (1, 0.0, false),
        (1, 0.05, false),
        (1, 0.10, false),
        (1, 0.10, true),
    ] {
        let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
        add_skill(&mut catalog, CRAFTING);
        req.profile.set_skill_progress(CRAFTING, 1, 0.0);
        req.profile.owned_pool.set_currency(GP, 20);
        catalog
            .items
            .insert("test:Part".into(), make_item("test:Part", 1));
        catalog.artisan_recipes.insert(
            "test:Direct".into(),
            make_artisan(
                "test:Direct",
                SMITHING,
                100.0,
                10_000.0,
                vec![],
                vec![],
                vec![],
            ),
        );
        catalog.artisan_recipes.insert(
            "test:MakePart".into(),
            make_artisan(
                "test:MakePart",
                CRAFTING,
                10.0,
                360_000.0,
                vec![],
                vec![("test:Part", 1)],
                vec![],
            ),
        );
        catalog.shop_purchases.insert(
            "test:Tiny".into(),
            make_shop(
                "test:Tiny",
                20,
                vec![],
                ShopProvides {
                    bonuses: Some(xp_bonus(SMITHING, 0.04)),
                    ..Default::default()
                },
                vec![],
            ),
        );
        catalog.shop_purchases.insert(
            "test:Big".into(),
            make_shop(
                "test:Big",
                0,
                vec![("test:Part", 1)],
                ShopProvides {
                    bonuses: Some(xp_bonus(SMITHING, 1.0)),
                    ..Default::default()
                },
                vec![],
            ),
        );
        req.max_upgrades = max_upgrades;
        req.setup_hours = setup_hours;
        if exclude_crafting {
            req.excluded_skills.insert(CRAFTING.into());
        }

        let (exp_fast, exp_fewer) =
            oracle_choose(&strategies, max_upgrades, setup_hours, &req.excluded_skills);
        let report = solve(catalog, &req);
        let tag = format!("max={max_upgrades} setup={setup_hours} excl={exclude_crafting}");
        assert_route_matches(
            report.fastest.as_ref().unwrap(),
            exp_fast.as_ref().unwrap(),
            &tag,
        );
        match (report.fewer_switches.as_ref(), exp_fewer.as_ref()) {
            (Some(act), Some(exp)) => assert_route_matches(act, exp, &format!("{tag} fewer")),
            (None, None) => {}
            (act, exp) => panic!("{tag}: fewer_switches mismatch: actual={act:?} expected={exp:?}"),
        }
    }
}

#[test]
fn oracle_healthy_afk_and_passive_waits_charged_to_setup_and_total_hours() {
    // Part A: Under SingleWindow(1.0h), crafting a 0.10h shop material finishes at 0.10h and waits
    // until check-in t=1.00h before buying the shop and starting Smithing (1.50h) => total 2.50h,
    // setup_hours = 1.00h, wait_hours = 0.90h vs Direct = 3.00h.
    for (setup_budget, expect_shop) in [(0.5, false), (0.99, false), (1.0, true)] {
        let (mut catalog, mut req) = base_smithing_fixture(108_000.0);
        add_skill(&mut catalog, CRAFTING);
        req.profile.set_skill_progress(CRAFTING, 1, 0.0);
        req.profile.afk_schedule = AfkSchedule::SingleWindow {
            hours: 1.0,
            offline_cap_hours: None,
        };
        catalog
            .items
            .insert("test:Part".into(), make_item("test:Part", 1));
        catalog.artisan_recipes.insert(
            "test:Direct".into(),
            make_artisan(
                "test:Direct",
                SMITHING,
                100.0,
                10_000.0,
                vec![],
                vec![],
                vec![],
            ),
        );
        catalog.artisan_recipes.insert(
            "test:MakePart".into(),
            make_artisan(
                "test:MakePart",
                CRAFTING,
                10.0,
                360_000.0,
                vec![],
                vec![("test:Part", 1)],
                vec![],
            ),
        );
        catalog.shop_purchases.insert(
            "test:Double".into(),
            make_shop(
                "test:Double",
                0,
                vec![("test:Part", 1)],
                ShopProvides {
                    bonuses: Some(xp_bonus(SMITHING, 1.0)),
                    ..Default::default()
                },
                vec![],
            ),
        );
        req.max_upgrades = 1;
        req.setup_hours = setup_budget;

        let report = solve(catalog, &req);
        let fast = report.fastest.as_ref().unwrap();
        if expect_shop {
            assert!((fast.hours - 2.5).abs() < EPS, "got {}", fast.hours);
            assert!(
                (fast.setup_hours - 1.0).abs() < EPS,
                "got {}",
                fast.setup_hours
            );
            assert!(
                (fast.wait_hours - 0.9).abs() < EPS,
                "got {}",
                fast.wait_hours
            );
            assert_eq!(fast.upgrades.len(), 1);
        } else {
            assert!((fast.hours - 3.0).abs() < EPS, "got {}", fast.hours);
            assert_eq!(fast.setup_hours, 0.0);
            assert!(fast.upgrades.is_empty());
        }
    }

    // Part B: Continuous schedule, passive Farming material (0.40h) for an optional shop upgrade
    // (+100% XP -> Smithing 0.50h, total 0.90h vs Direct 1.00h).
    for (setup_budget, expect_shop) in [(0.39, false), (0.40, true)] {
        let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
        add_farming_base(&mut catalog, &mut req.profile, true);
        catalog
            .items
            .insert("test:Herb".into(), make_item("test:Herb", 1));
        add_farming_crop(
            &mut catalog,
            "test:GrowHerb",
            "Grow Herb",
            1.0,
            0.40,
            "test:Herb",
            1,
            None,
            vec![],
        );
        catalog.artisan_recipes.insert(
            "test:Direct".into(),
            make_artisan(
                "test:Direct",
                SMITHING,
                100.0,
                10_000.0,
                vec![],
                vec![],
                vec![],
            ),
        );
        catalog.shop_purchases.insert(
            "test:HerbScope".into(),
            make_shop(
                "test:HerbScope",
                0,
                vec![("test:Herb", 1)],
                ShopProvides {
                    bonuses: Some(xp_bonus(SMITHING, 1.0)),
                    ..Default::default()
                },
                vec![],
            ),
        );
        req.max_upgrades = 1;
        req.setup_hours = setup_budget;

        let report = solve(catalog, &req);
        let fast = report.fastest.as_ref().unwrap();
        if expect_shop {
            assert!((fast.hours - 0.90).abs() < EPS, "got {}", fast.hours);
            assert!(
                (fast.setup_hours - 0.40).abs() < EPS,
                "got {}",
                fast.setup_hours
            );
            assert!(
                (fast.wait_hours - 0.40).abs() < EPS,
                "got {}",
                fast.wait_hours
            );
        } else {
            assert!((fast.hours - 1.00).abs() < EPS, "got {}", fast.hours);
            assert!(fast.upgrades.is_empty());
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Verified counterexample regression tests
// ---------------------------------------------------------------------------

#[test]
fn access_only_shop_unlock_combines_with_owned_gear() {
    // Already-owned free Hammer (+100% XP, 0 upgrades) + access-only Permit (1 upgrade, 20 GP)
    // opening Fast (400 XP / 10s vs Slow 100 XP / 10s).
    // Exhaustive reachable times (36,000 XP gap):
    //   Slow = 1.00h | Hammer+Slow = 0.50h | Permit+Fast = 0.25h | Hammer+Permit+Fast = 0.125h.
    let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
    add_toolbelt_tool(
        &mut catalog,
        "test:Tool",
        "test:Hammer",
        xp_bonus(SMITHING, 1.0),
    );
    req.profile.owned_pool.mark_owned("test:Hammer");
    req.profile.owned_pool.set_currency(GP, 20);
    catalog.shop_purchases.insert(
        "test:Permit".into(),
        make_shop("test:Permit", 20, vec![], ShopProvides::default(), vec![]),
    );
    catalog.artisan_recipes.insert(
        "test:Slow".into(),
        make_artisan(
            "test:Slow",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:Fast".into(),
        make_artisan(
            "test:Fast",
            SMITHING,
            400.0,
            10_000.0,
            vec![],
            vec![],
            vec![shop_req("test:Permit")],
        ),
    );
    req.max_upgrades = 1;
    req.setup_hours = 0.0;

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - 0.125).abs() < EPS,
        "owned Hammer + access-only Permit should take 0.125h, got {}h (label={:?}, alts={:?})",
        fast.hours,
        fast.label,
        report.alternatives
    );
}

#[test]
fn access_only_shop_unlock_combines_with_bonus_shop_upgrade() {
    // Bonus shop Scope (+100% XP, 20 GP) + access-only Permit (20 GP), max_upgrades = 2.
    // Exhaustive reachable times (36,000 XP gap):
    //   Slow = 1.00h | Scope+Slow = 0.50h | Permit+Fast = 0.25h | Scope+Permit+Fast = 0.125h.
    let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
    req.profile.owned_pool.set_currency(GP, 40);
    catalog.shop_purchases.insert(
        "test:Scope".into(),
        make_shop(
            "test:Scope",
            20,
            vec![],
            ShopProvides {
                bonuses: Some(xp_bonus(SMITHING, 1.0)),
                ..Default::default()
            },
            vec![],
        ),
    );
    catalog.shop_purchases.insert(
        "test:Permit".into(),
        make_shop("test:Permit", 20, vec![], ShopProvides::default(), vec![]),
    );
    catalog.artisan_recipes.insert(
        "test:Slow".into(),
        make_artisan(
            "test:Slow",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:Fast".into(),
        make_artisan(
            "test:Fast",
            SMITHING,
            400.0,
            10_000.0,
            vec![],
            vec![],
            vec![shop_req("test:Permit")],
        ),
    );
    req.max_upgrades = 2;
    req.setup_hours = 0.0;

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - 0.125).abs() < EPS,
        "bonus Scope + access-only Permit should take 0.125h, got {}h (label={:?}, alts={:?})",
        fast.hours,
        fast.label,
        report.alternatives
    );
}

#[test]
fn zero_setup_hours_allows_instant_shop_bought_gear() {
    // Shop sells toolbelt item Hammer (+100% XP) for 20 GP already in bank => 0.0h setup.
    let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
    add_toolbelt_tool(
        &mut catalog,
        "test:Tool",
        "test:Hammer",
        xp_bonus(SMITHING, 1.0),
    );
    req.profile.owned_pool.set_currency(GP, 20);
    catalog.shop_purchases.insert(
        "test:BuyHammer".into(),
        make_shop(
            "test:BuyHammer",
            20,
            vec![],
            ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:Hammer".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:Direct".into(),
        make_artisan(
            "test:Direct",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    req.max_upgrades = 1;
    req.setup_hours = 0.0;

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - 0.5).abs() < EPS,
        "0.0h shop-bought Hammer should take 0.5h at setup_hours=0.0, got {}h (label={:?})",
        fast.hours,
        fast.label
    );
    assert_eq!(fast.setup_hours, 0.0);
}

#[test]
fn zero_setup_hours_allows_instant_shop_pack_funded_shop_upgrade() {
    // Bonus shop Scope costs 1 Token; TokenPack sells 1 Token for 20 GP in bank => 0.0h setup.
    let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
    catalog
        .items
        .insert("test:Token".into(), make_item("test:Token", 1));
    req.profile.owned_pool.set_currency(GP, 20);
    catalog.shop_purchases.insert(
        "test:TokenPack".into(),
        make_shop(
            "test:TokenPack",
            20,
            vec![],
            ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:Token".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            vec![],
        ),
    );
    catalog.shop_purchases.insert(
        "test:Scope".into(),
        make_shop(
            "test:Scope",
            0,
            vec![("test:Token", 1)],
            ShopProvides {
                bonuses: Some(xp_bonus(SMITHING, 1.0)),
                ..Default::default()
            },
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:Direct".into(),
        make_artisan(
            "test:Direct",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    req.max_upgrades = 2;
    req.setup_hours = 0.0;

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - 0.5).abs() < EPS,
        "0.0h shop-pack-funded Scope should take 0.5h at setup_hours=0.0, got {}h (label={:?})",
        fast.hours,
        fast.label
    );
    assert_eq!(fast.setup_hours, 0.0);
}

#[test]
fn phantom_locked_recipes_do_not_starve_real_level_unlocks() {
    // Owned Hammer branch (`upgraded=true`, depth limit 2) has two unattainable recipes
    // (Smithing 2 + Crafting 99, Smithing 3 + Crafting 99) before real level-4 unlock Fast.
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_skill(&mut catalog, CRAFTING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 1, 0.0);
    profile.set_skill_progress(CRAFTING, 1, 0.0);
    add_toolbelt_tool(
        &mut catalog,
        "test:Tool",
        "test:Hammer",
        xp_bonus(SMITHING, 1.0),
    );
    profile.owned_pool.mark_owned("test:Hammer");

    catalog.artisan_recipes.insert(
        "test:Slow".into(),
        make_artisan(
            "test:Slow",
            SMITHING,
            10.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    for lvl in [2u32, 3] {
        catalog.artisan_recipes.insert(
            format!("test:Locked{lvl}"),
            make_artisan(
                &format!("test:Locked{lvl}"),
                SMITHING,
                500.0,
                10_000.0,
                vec![],
                vec![],
                vec![
                    level_req(SMITHING, lvl, false),
                    level_req(CRAFTING, 99, false),
                ],
            ),
        );
    }
    catalog.artisan_recipes.insert(
        "test:Fast".into(),
        make_artisan(
            "test:Fast",
            SMITHING,
            200.0,
            10_000.0,
            vec![],
            vec![],
            vec![level_req(SMITHING, 4, false)],
        ),
    );

    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 6,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let acts_slow = (standard_xp_for_level(4) / 20.0).ceil();
    let rem_xp = (standard_xp_for_level(6) - acts_slow * 20.0).max(0.0);
    let acts_fast = (rem_xp / 400.0).ceil();
    let expected_hours = (acts_slow + acts_fast) * 10.0 / 3600.0;

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - expected_hours).abs() < EPS,
        "Hammer + Slow(1->4) + Fast(4->6) should take {expected_hours}h, got {}h (label={:?}, steps={:?})",
        fast.hours,
        fast.label,
        fast.steps
            .iter()
            .map(|s| &s.step.activity_id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn intermediate_level_unlock_does_not_split_ingredient_prep_or_inflate_switches() {
    // Under Continuous schedule, Goal = Smithing 1 -> 4 (lvl 2=83, lvl 3=174, lvl 4=276):
    //   - R1 (lvl 1): 10 XP / 10s, needs 1 Ore (mined in 1s).
    //     True R1(1->3) + Fast3(3->4): 18 Ore (18s) + 18 R1 (180s) + 1 Fast3 (10s) = 208s,
    //     ONLY 2 manual switches (MineOre -> R1 -> Fast3).
    //   - Slow2 (lvl 2): 5 XP / 10s (slower unlocked recipe at level 2).
    //   - Fast3 (lvl 3): 200 XP / 10s, no ingredients.
    // Bug: train_methods splits R1(1->3) at level 2 into two Op::Skill steps, and under Continuous
    // calibrate() leaves b.buffer = None so bulk_variant() never coalesces them => 4 switches
    // (MineOre -> R1(1->2) -> MineOre -> R1(2->3) -> Fast3) instead of 2.
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_skill(&mut catalog, MINING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 1, 0.0);
    profile.set_skill_progress(MINING, 1, 0.0);
    catalog
        .items
        .insert("test:Ore".into(), make_item("test:Ore", 1));
    catalog.mining_recipes.insert(
        "test:MineOre".into(),
        make_mining("test:MineOre", 1.0, 1_000.0, "test:Ore"),
    );
    catalog.artisan_recipes.insert(
        "test:R1".into(),
        make_artisan(
            "test:R1",
            SMITHING,
            10.0,
            10_000.0,
            vec![("test:Ore", 1)],
            vec![],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:Slow2".into(),
        make_artisan(
            "test:Slow2",
            SMITHING,
            5.0,
            10_000.0,
            vec![],
            vec![],
            vec![level_req(SMITHING, 2, false)],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:Fast3".into(),
        make_artisan(
            "test:Fast3",
            SMITHING,
            200.0,
            10_000.0,
            vec![],
            vec![],
            vec![level_req(SMITHING, 3, false)],
        ),
    );

    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 4,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!((fast.hours - 208. / 3600.).abs() < EPS);
    assert_eq!(
        fast.manual_switches,
        2,
        "R1(1->3) -> Fast3(3->4) should have 2 switches (MineOre -> R1 -> Fast3), got {} switches (steps={:?})",
        fast.manual_switches,
        fast.steps
            .iter()
            .map(|s| &s.step.activity_id)
            .collect::<Vec<_>>()
    );
}

#[test]
fn passive_repeating_afk_schedule_uses_actual_start_phase_after_prior_work() {
    // AfkSchedule::Repeating([10.0, 2.0]) => check-ins at 0, 10, 12, 22, 24, ...
    // Goal: Smithing 98 -> 99 (gap 100 XP).
    // Strategy A (HerbBar): 100 XP in 10s, needs 1 Herb (1.5h manual-harvest Farming, needs 1 Seed).
    //   Seed mined in 0.5h (0.0..0.5h).
    //   Check-in at t=10.0h plants Seed into the 2.0h block [10.0, 12.0), finishes at 11.5h,
    //   harvested + smithed at t=12.0h => true total = 12.0h + 10s (12.0028h).
    // Strategy B (PlainBar): 100 actions * 1 XP / 540s = 15.0h direct (0 switches).
    // Analytic winner: HerbBar (12.0028h) beats PlainBar (15.0h) by ~3 hours!
    let (mut catalog, mut req) = base_smithing_fixture(100.0);
    add_skill(&mut catalog, MINING);
    req.profile.set_skill_progress(MINING, 1, 0.0);
    add_farming_base(&mut catalog, &mut req.profile, false);
    req.profile.afk_schedule = AfkSchedule::Repeating(vec![10.0, 2.0]);
    req.max_upgrades = 0;

    catalog
        .items
        .insert("test:Seed".into(), make_item("test:Seed", 1));
    catalog
        .items
        .insert("test:Herb".into(), make_item("test:Herb", 1));
    catalog.mining_recipes.insert(
        "test:MineSeed".into(),
        make_mining("test:MineSeed", 1.0, 1_800_000.0, "test:Seed"),
    );
    add_farming_crop(
        &mut catalog,
        "test:GrowHerb",
        "Grow Herb",
        1.0,
        1.5,
        "test:Herb",
        1,
        Some("test:Seed"),
        vec![],
    );
    catalog.artisan_recipes.insert(
        "test:HerbBar".into(),
        make_artisan(
            "test:HerbBar",
            SMITHING,
            100.0,
            10_000.0,
            vec![("test:Herb", 1)],
            vec![],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:PlainBar".into(),
        make_artisan(
            "test:PlainBar",
            SMITHING,
            1.0,
            540_000.0, // 100 actions * 540s = 15.0h; finishes >=6 actions inside 1h probe
            vec![],
            vec![],
            vec![],
        ),
    );

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    let expected = 12.0 + 10.0 / 3600.0;
    assert!(
        (fast.hours - expected).abs() < EPS,
        "HerbBar should beat PlainBar (15.0h) at {expected}h, got {}h (label={:?}, alts={:?})",
        fast.hours,
        fast.label,
        report.alternatives
    );
}

#[test]
fn excluded_skill_falls_back_to_allowed_funding_source_for_optional_upgrade() {
    // Gap 36,000 XP, Direct = 1.00h.
    // Optional ShopBonus (+100% Smithing XP => 0.50h) costs 1 Gem.
    // Gem has two unlocked sources: MineGem (Mining, EXCLUDED, 10s) and CraftGem (Crafting, ALLOWED, 20s).
    let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
    add_skill(&mut catalog, MINING);
    add_skill(&mut catalog, CRAFTING);
    req.profile.set_skill_progress(MINING, 1, 0.0);
    req.profile.set_skill_progress(CRAFTING, 1, 0.0);
    catalog
        .items
        .insert("test:Gem".into(), make_item("test:Gem", 1));
    catalog.mining_recipes.insert(
        "test:MineGem".into(),
        make_mining("test:MineGem", 1.0, 10_000.0, "test:Gem"),
    );
    catalog.artisan_recipes.insert(
        "test:CraftGem".into(),
        make_artisan(
            "test:CraftGem",
            CRAFTING,
            1.0,
            20_000.0,
            vec![],
            vec![("test:Gem", 1)],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:Direct".into(),
        make_artisan(
            "test:Direct",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    catalog.shop_purchases.insert(
        "test:Scope".into(),
        make_shop(
            "test:Scope",
            0,
            vec![("test:Gem", 1)],
            ShopProvides {
                bonuses: Some(xp_bonus(SMITHING, 1.0)),
                ..Default::default()
            },
            vec![],
        ),
    );
    req.max_upgrades = 1;
    req.setup_hours = 0.1;
    req.excluded_skills.insert(MINING.into());

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    let expected = 0.5 + 20.0 / 3600.0;
    assert!(
        (fast.hours - expected).abs() < EPS,
        "ShopBonus funded via allowed Crafting should take {expected}h, got {}h (label={:?}, rejected={:?})",
        fast.hours,
        fast.label,
        report.rejected
    );
    assert!(!fast.steps.iter().any(|s| s.step.skill_id == MINING));
}

#[test]
fn excluded_skill_falls_back_to_allowed_gp_sale_source_for_optional_upgrade() {
    // ShopBonus costs 20 GP (0 GP in bank), with two unlocked GP-sale gathering sources:
    //   - CopperOre (Mining, EXCLUDED): 20 GP in 10s
    //   - OakLog (Woodcutting, ALLOWED): 20 GP in 20s
    let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
    add_skill(&mut catalog, MINING);
    add_skill(&mut catalog, WOODCUTTING);
    req.profile.set_skill_progress(MINING, 1, 0.0);
    req.profile.set_skill_progress(WOODCUTTING, 1, 0.0);
    catalog
        .items
        .insert("test:CopperOre".into(), make_item("test:CopperOre", 20));
    catalog
        .items
        .insert("test:OakLog".into(), make_item("test:OakLog", 20));
    let mut mine = make_mining("test:MineOre", 1.0, 10_000.0, "test:CopperOre");
    mine.category = Some("MelvorBase:Ore".into());
    catalog.mining_recipes.insert(mine.id.clone(), mine);
    catalog.woodcutting_recipes.insert(
        "test:ChopOak".into(),
        WoodcuttingRecipe {
            id: "test:ChopOak".into(),
            display_name: "Chop Oak".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 1.0,
            base_interval: 20_000.0,
            product: ItemQty {
                item_id: "test:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.artisan_recipes.insert(
        "test:Direct".into(),
        make_artisan(
            "test:Direct",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    catalog.shop_purchases.insert(
        "test:Scope".into(),
        make_shop(
            "test:Scope",
            20,
            vec![],
            ShopProvides {
                bonuses: Some(xp_bonus(SMITHING, 1.0)),
                ..Default::default()
            },
            vec![],
        ),
    );
    req.max_upgrades = 1;
    req.setup_hours = 0.1;
    req.excluded_skills.insert(MINING.into());

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    let expected = 0.5 + 20.0 / 3600.0;
    assert!(
        (fast.hours - expected).abs() < EPS,
        "ShopBonus funded via allowed Woodcutting sale should take {expected}h, got {}h (label={:?}, rejected={:?})",
        fast.hours,
        fast.label,
        report.rejected
    );
    assert!(!fast.steps.iter().any(|s| s.step.skill_id == MINING));
}

#[test]
fn shop_or_requirement_respects_excluded_skill() {
    // OR requirement `Mining 2 (EXCLUDED) OR Crafting 3 (ALLOWED)`.
    let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
    add_skill(&mut catalog, MINING);
    add_skill(&mut catalog, CRAFTING);
    req.profile.set_skill_progress(MINING, 1, 0.0);
    req.profile.set_skill_progress(CRAFTING, 1, 0.0);
    req.profile.owned_pool.set_currency(GP, 20);
    catalog.artisan_recipes.insert(
        "test:Direct".into(),
        make_artisan(
            "test:Direct",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:CraftFast".into(),
        make_artisan(
            "test:CraftFast",
            CRAFTING,
            200.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    catalog.shop_purchases.insert(
        "test:Scope".into(),
        make_shop(
            "test:Scope",
            20,
            vec![],
            ShopProvides {
                bonuses: Some(xp_bonus(SMITHING, 1.0)),
                ..Default::default()
            },
            vec![level_req(MINING, 2, false), level_req(CRAFTING, 3, true)],
        ),
    );
    req.max_upgrades = 2;
    req.setup_hours = 0.1;
    req.excluded_skills.insert(MINING.into());

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    let expected = 0.5 + 10.0 / 3600.0;
    assert!(
        (fast.hours - expected).abs() < EPS,
        "OR-gated ShopBonus should train allowed Crafting instead of excluded Mining ({expected}h), got {}h (label={:?})",
        fast.hours,
        fast.label
    );
    assert!(!fast.steps.iter().any(|s| s.step.skill_id == MINING));
}

#[test]
fn shop_or_requirement_uses_free_goal_checkpoint_within_budget() {
    // Goal Smithing 1->5, max_upgrades=1, setup_hours=0.0.
    // OR requirement `Mining 2 (optional side skill => exceeds budget!) OR Smithing 3 (free goal checkpoint!)`.
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_skill(&mut catalog, MINING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 1, 0.0);
    profile.set_skill_progress(MINING, 1, 0.0);
    profile.owned_pool.set_currency(GP, 20);
    catalog.artisan_recipes.insert(
        "test:Direct".into(),
        make_artisan(
            "test:Direct",
            SMITHING,
            10.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    catalog.shop_purchases.insert(
        "test:Scope".into(),
        make_shop(
            "test:Scope",
            20,
            vec![],
            ShopProvides {
                bonuses: Some(xp_bonus(SMITHING, 1.0)),
                ..Default::default()
            },
            vec![level_req(MINING, 2, false), level_req(SMITHING, 3, true)],
        ),
    );
    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 5,
            pin: None,
        },
        max_upgrades: 1,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let acts_to_3 = (standard_xp_for_level(3) / 10.0).ceil();
    let rem = (standard_xp_for_level(5) - acts_to_3 * 10.0).max(0.0);
    let acts_after = (rem / 20.0).ceil();
    let expected = (acts_to_3 + acts_after) * 10.0 / 3600.0;

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - expected).abs() < EPS,
        "OR-gated ShopBonus should use free Smithing 3 goal checkpoint ({expected}h) at max_upgrades=1/setup=0, got {}h (label={:?})",
        fast.hours,
        fast.label
    );
}

#[test]
fn auto_harvest_passive_gap_between_same_activity_waits_for_next_checkin() {
    // Smithing 1 to 10. A staged plan spends one Herb at t=0, plants
    // at t=4, auto-harvests at t=5, resumes at t=8 and switches at t=12.
    // Growing one extra Herb first lets us start both crafts at t=4,
    // then switch to FastLvl3 at t=8. Reject an off-clock restart at t=5
    // even though it would give the same finish time as the legal bulk plan.
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_gp(&mut catalog);
    add_farming_base(&mut catalog, &mut profile, true);
    profile.set_skill_progress(SMITHING, 1, 0.0);
    profile.owned_pool.set_bank_quantity("test:Herb", 1);
    profile.afk_schedule = AfkSchedule::SingleWindow {
        hours: 4.0,
        offline_cap_hours: None,
    };
    catalog
        .items
        .insert("test:Herb".into(), make_item("test:Herb", 1));
    add_farming_crop(
        &mut catalog,
        "test:GrowHerb",
        "Grow Herb",
        1.0,
        1.0,
        "test:Herb",
        1,
        None,
        vec![],
    );
    catalog.artisan_recipes.insert(
        "test:HerbBar".into(),
        make_artisan(
            "test:HerbBar",
            SMITHING,
            90.0,
            10_000.0,
            vec![("test:Herb", 1)],
            vec![],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:SlowLvl2".into(),
        make_artisan(
            "test:SlowLvl2",
            SMITHING,
            // At 0.1 XP the slow method fits entirely in a four-hour wait
            // and ties the bulk route. Keep this gate a genuine distraction.
            0.01,
            10_000.0,
            vec![],
            vec![],
            vec![level_req(SMITHING, 2, false)],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:FastLvl3".into(),
        make_artisan(
            "test:FastLvl3",
            SMITHING,
            2000.0,
            10_000.0,
            vec![],
            vec![],
            vec![level_req(SMITHING, 3, false)],
        ),
    );
    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 10,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    for w in fast.steps.windows(2) {
        if w[0].step.passive_hours > 0.0 && w[1].step.active_hours > 0.0 {
            let rem = w[1].start_hours % 4.0;
            assert!(
                rem < 1e-6 || (4.0 - rem) < 1e-6,
                "active step {} restarted off 4h check-in boundary at {}h after auto-harvest at {}h: {:?}",
                w[1].step.activity_id,
                w[1].start_hours,
                w[0].finish_hours,
                fast.steps
                    .iter()
                    .map(|s| (&s.step.activity_id, s.start_hours, s.finish_hours))
                    .collect::<Vec<_>>()
            );
        }
    }
    assert!(
        (fast.hours - (8. + 10. / 3600.)).abs() < EPS,
        "{:?}",
        fast.steps
    );
    let steps: Vec<_> = fast
        .steps
        .iter()
        .map(|s| s.step.activity_id.as_str())
        .collect();
    assert_eq!(steps, ["test:GrowHerb", "test:HerbBar", "test:FastLvl3"]);
    assert!((fast.steps[0].start_hours).abs() < EPS);
    assert!((fast.steps[1].start_hours - 4.).abs() < EPS);
    assert!((fast.steps[2].start_hours - 8.).abs() < EPS);
}

#[test]
fn passive_level_goal_probe_deep_upgraded_does_not_drop_fastest_crop() {
    // Same 6 crops (A_Slow..E_Slow at 10 XP/2h, Z_Fast at 200 XP/1h), deep=true with FarmScope (+100% XP).
    // On the upgraded branch breadth = 5, so Z_Fast (index 5 alphabetically, score = 0.0) is dropped!
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_gp(&mut catalog);
    add_farming_base(&mut catalog, &mut profile, true);
    for letter in ['A', 'B', 'C', 'D', 'E'] {
        let item_id = format!("test:Crop{letter}");
        catalog
            .items
            .insert(item_id.clone(), make_item(&item_id, 1));
        add_farming_crop(
            &mut catalog,
            &format!("test:{letter}_Slow"),
            &format!("{letter} Slow"),
            10.0,
            2.0,
            &item_id,
            1,
            None,
            vec![],
        );
    }
    catalog
        .items
        .insert("test:CropZ".into(), make_item("test:CropZ", 1));
    add_farming_crop(
        &mut catalog,
        "test:Z_Fast",
        "Z Fast",
        200.0,
        1.0,
        "test:CropZ",
        1,
        None,
        vec![],
    );
    profile.owned_pool.set_currency(GP, 20);
    catalog.shop_purchases.insert(
        "test:FarmScope".into(),
        make_shop(
            "test:FarmScope",
            20,
            vec![],
            ShopProvides {
                bonuses: Some(xp_bonus(FARMING, 1.0)),
                ..Default::default()
            },
            vec![],
        ),
    );
    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: FARMING.into(),
            level: 4, // 276 XP: unupgraded Z_Fast takes 2h; FarmScope (+100% XP) + Z_Fast takes 1h!
            pin: None,
        },
        max_upgrades: 1,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - 1.0).abs() < EPS,
        "deep=true upgraded: FarmScope + Z_Fast should finish Farming 1->4 in 1.0h, got {}h (label={:?}, alts={:?})",
        fast.hours,
        fast.label,
        report.alternatives
    );
}

#[test]
fn passive_level_goal_probe_does_not_drop_fastest_crop_alphabetically() {
    // 6 unlocked Farming crops: A_Slow..E_Slow (10 XP / 2h) and Z_Fast (200 XP / 1h).
    // Goal: Farming 1 -> 2 (83 XP), deep=false (breadth=4).
    // Because train_methods leaves score = 0.0 for ChainTarget::Passive, sorting falls back
    // to alphabetical label order and breadth truncation drops Z_Fast!
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_gp(&mut catalog);
    add_farming_base(&mut catalog, &mut profile, true);
    for letter in ['A', 'B', 'C', 'D', 'E'] {
        let item_id = format!("test:Crop{letter}");
        catalog
            .items
            .insert(item_id.clone(), make_item(&item_id, 1));
        add_farming_crop(
            &mut catalog,
            &format!("test:{letter}_Slow"),
            &format!("{letter} Slow"),
            10.0,
            2.0,
            &item_id,
            1,
            None,
            vec![],
        );
    }
    catalog
        .items
        .insert("test:CropZ".into(), make_item("test:CropZ", 1));
    add_farming_crop(
        &mut catalog,
        "test:Z_Fast",
        "Z Fast",
        200.0,
        1.0,
        "test:CropZ",
        1,
        None,
        vec![],
    );
    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: FARMING.into(),
            level: 2,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - 1.0).abs() < EPS,
        "deep=false: Z_Fast should finish Farming 1->2 in 1.0h, got {}h (label={:?})",
        fast.hours,
        fast.label
    );
}

#[test]
fn exact_wall_clock_tie_prefers_zero_switches_over_float_ulp_drift() {
    // Gap 72,000 XP under SingleWindow(1.0h):
    //   - Direct: 720 actions * 10s = 7200s = 2.0h exact (0 switches, 0.0h setup, 0.0h wait).
    //   - Double shop (+100% XP, costs 1 Part crafted in 0.10h => waits until t=1.0h):
    //     1.0h setup+wait + 360 actions * 10s = 2.0h exact (1 switch, 1.0h setup, 0.9h wait).
    // Analytic tie at 2.0h: Direct MUST win fastest (0 switches < 1 switch, 0 setup < 1.0 setup)!
    let (mut catalog, mut req) = base_smithing_fixture(72_000.0);
    add_skill(&mut catalog, CRAFTING);
    req.profile.set_skill_progress(CRAFTING, 1, 0.0);
    req.profile.afk_schedule = AfkSchedule::SingleWindow {
        hours: 1.0,
        offline_cap_hours: None,
    };
    catalog
        .items
        .insert("test:Part".into(), make_item("test:Part", 1));
    catalog.artisan_recipes.insert(
        "test:Direct".into(),
        make_artisan(
            "test:Direct",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:MakePart".into(),
        make_artisan(
            "test:MakePart",
            CRAFTING,
            10.0,
            360_000.0,
            vec![],
            vec![("test:Part", 1)],
            vec![],
        ),
    );
    catalog.shop_purchases.insert(
        "test:Double".into(),
        make_shop(
            "test:Double",
            0,
            vec![("test:Part", 1)],
            ShopProvides {
                bonuses: Some(xp_bonus(SMITHING, 1.0)),
                ..Default::default()
            },
            vec![],
        ),
    );
    req.max_upgrades = 1;
    req.setup_hours = 1.0;

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        fast.manual_switches == 0 && fast.upgrades.is_empty(),
        "analytic 2.0h tie should prefer Direct (0 switches, 0 setup) over Shop (1 switch, 1.0h setup), got label={:?} hours={:.17} switches={} alts={:?}",
        fast.label,
        fast.hours,
        fast.manual_switches,
        report.alternatives
    );
}

#[test]
fn zero_upgrade_budget_equips_multiple_owned_gear_slots() {
    // Player already owns BOTH OwnedHat (+100% XP, Head) and OwnedHammer (+100% XP, Toolbelt).
    // max_upgrades = 0, setup_hours = 0.0, deep = true.
    // Direct = 1.0h, one item = 0.5h, both owned items = 1/3 h (0 upgrades, 0 setup, 0 switches).
    let (mut catalog, mut req) = base_smithing_fixture(36_000.0);
    add_toolbelt_tool(
        &mut catalog,
        "test:Tool",
        "test:OwnedHammer",
        xp_bonus(SMITHING, 1.0),
    );
    add_equipment_hat(
        &mut catalog,
        "test:Head",
        "test:OwnedHat",
        xp_bonus(SMITHING, 1.0),
    );
    req.profile.owned_pool.mark_owned("test:OwnedHammer");
    req.profile.owned_pool.mark_owned("test:OwnedHat");
    catalog.artisan_recipes.insert(
        "test:Direct".into(),
        make_artisan(
            "test:Direct",
            SMITHING,
            100.0,
            10_000.0,
            vec![],
            vec![],
            vec![],
        ),
    );
    req.max_upgrades = 0;
    req.setup_hours = 0.0;

    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().unwrap();
    assert!(
        (fast.hours - 1.0 / 3.0).abs() < EPS,
        "equipping both already-owned items should take 0.3333h at max_upgrades=0, got {}h (label={:?})",
        fast.hours,
        fast.label
    );
}

#[test]
fn shared_ore_across_consecutive_level_methods_mines_once_in_quick_and_deep() {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_skill(&mut catalog, MINING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 1, 0.0);
    profile.set_skill_progress(MINING, 1, 0.0);
    for id in ["test:IronOre", "test:Coal", "test:IronBar", "test:SteelBar"] {
        catalog.items.insert(id.into(), make_item(id, 1));
    }
    catalog.mining_recipes.insert(
        "test:MineIron".into(),
        make_mining("test:MineIron", 1.0, 1_000.0, "test:IronOre"),
    );
    catalog.mining_recipes.insert(
        "test:MineCoal".into(),
        make_mining("test:MineCoal", 1.0, 1_000.0, "test:Coal"),
    );
    catalog.artisan_recipes.insert(
        "test:IronBar".into(),
        make_artisan(
            "test:IronBar",
            SMITHING,
            45.0,
            10_000.0,
            vec![("test:IronOre", 1)],
            vec![("test:IronBar", 1)],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:SteelBar".into(),
        make_artisan(
            "test:SteelBar",
            SMITHING,
            100.0,
            1_000.0,
            vec![("test:IronOre", 1), ("test:Coal", 1)],
            vec![("test:SteelBar", 1)],
            vec![level_req(SMITHING, 2, false)],
        ),
    );

    let deep_req = PlannerRequest {
        profile: profile.clone(),
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 3,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let fast = solve(catalog.clone(), &deep_req)
        .fastest
        .expect("deep fastest route");
    let mine_iron_steps: Vec<_> = fast
        .steps
        .iter()
        .filter(|s| s.step.activity_id.ends_with("MineIron"))
        .collect();
    assert_eq!(
        mine_iron_steps.len(),
        1,
        "deep=true: MineIron should run once upfront, steps={:?}",
        fast.steps
            .iter()
            .map(|s| (&s.step.activity_id, s.step.outputs.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(mine_iron_steps[0].step.outputs["test:IronOre"], 3);
    assert_eq!(
        fast.manual_switches,
        3,
        "deep=true: expected MineIron -> MineCoal -> IronBar -> SteelBar (3 switches), got {} ({:?})",
        fast.manual_switches,
        fast.steps
            .iter()
            .map(|s| (
                &s.step.activity_id,
                s.start_hours * 3600.0,
                s.finish_hours * 3600.0
            ))
            .collect::<Vec<_>>()
    );
    assert!((fast.hours - 25.0 / 3600.0).abs() < EPS);

    let quick_req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 3,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let quick_fast = solve(catalog, &quick_req).fastest.expect("quick route");
    assert_eq!(
        quick_fast
            .steps
            .iter()
            .filter(|s| s.step.activity_id.ends_with("MineIron"))
            .count(),
        1
    );
}

#[test]
fn intermediate_bar_to_dagger_mines_copper_and_tin_once_without_presmelting() {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_skill(&mut catalog, MINING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 1, 0.0);
    profile.set_skill_progress(MINING, 1, 0.0);
    for id in [
        "test:CopperOre",
        "test:TinOre",
        "test:BronzeBar",
        "test:BronzeDagger",
    ] {
        catalog.items.insert(id.into(), make_item(id, 1));
    }
    catalog.mining_recipes.insert(
        "test:MineCopper".into(),
        make_mining("test:MineCopper", 1.0, 1_000.0, "test:CopperOre"),
    );
    catalog.mining_recipes.insert(
        "test:MineTin".into(),
        make_mining("test:MineTin", 1.0, 1_000.0, "test:TinOre"),
    );
    catalog.artisan_recipes.insert(
        "test:BronzeBar".into(),
        make_artisan(
            "test:BronzeBar",
            SMITHING,
            45.0,
            10_000.0,
            vec![("test:CopperOre", 1), ("test:TinOre", 1)],
            vec![("test:BronzeBar", 1)],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:BronzeDagger".into(),
        make_artisan(
            "test:BronzeDagger",
            SMITHING,
            100.0,
            1_000.0,
            vec![("test:BronzeBar", 3)],
            vec![("test:BronzeDagger", 1)],
            vec![level_req(SMITHING, 2, false)],
        ),
    );
    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 3,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().expect("fastest route");
    let copper_steps: Vec<_> = fast
        .steps
        .iter()
        .filter(|s| s.step.activity_id.ends_with("MineCopper"))
        .collect();
    let tin_steps: Vec<_> = fast
        .steps
        .iter()
        .filter(|s| s.step.activity_id.ends_with("MineTin"))
        .collect();
    assert_eq!(copper_steps.len(), 1);
    assert_eq!(tin_steps.len(), 1);
    assert_eq!(copper_steps[0].step.outputs["test:CopperOre"], 3);
    assert_eq!(tin_steps[0].step.outputs["test:TinOre"], 3);
    assert!(
        !fast
            .phases
            .first()
            .is_some_and(|ph| ph.label == "Prepare supplies in bulk"
                && fast.steps[ph.start..ph.end]
                    .iter()
                    .any(|s| s.step.activity_id.ends_with("BronzeBar"))),
        "BronzeBar should not be pre-smelted inside initial bulk prep"
    );
}

#[test]
fn single_dag_item_goal_sharing_iron_ore_mines_once() {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_skill(&mut catalog, MINING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 10, standard_xp_for_level(10));
    profile.set_skill_progress(MINING, 10, standard_xp_for_level(10));
    for id in [
        "test:IronOre",
        "test:Coal",
        "test:IronBar",
        "test:SteelBar",
        "test:Widget",
    ] {
        catalog.items.insert(id.into(), make_item(id, 1));
    }
    catalog.mining_recipes.insert(
        "test:MineIron".into(),
        make_mining("test:MineIron", 1.0, 1_000.0, "test:IronOre"),
    );
    catalog.mining_recipes.insert(
        "test:MineCoal".into(),
        make_mining("test:MineCoal", 1.0, 1_000.0, "test:Coal"),
    );
    catalog.artisan_recipes.insert(
        "test:IronBar".into(),
        make_artisan(
            "test:IronBar",
            SMITHING,
            10.0,
            5_000.0,
            vec![("test:IronOre", 2)],
            vec![("test:IronBar", 1)],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:SteelBar".into(),
        make_artisan(
            "test:SteelBar",
            SMITHING,
            10.0,
            5_000.0,
            vec![("test:IronOre", 3), ("test:Coal", 1)],
            vec![("test:SteelBar", 1)],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:Widget".into(),
        make_artisan(
            "test:Widget",
            SMITHING,
            20.0,
            1_000.0,
            vec![("test:IronBar", 1), ("test:SteelBar", 1)],
            vec![("test:Widget", 1)],
            vec![],
        ),
    );
    let req = PlannerRequest {
        profile,
        goal: Goal::Item {
            item_id: "test:Widget".into(),
            quantity: 1,
            final_bank: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().expect("fastest route");
    let mine_iron_steps: Vec<_> = fast
        .steps
        .iter()
        .filter(|s| s.step.activity_id.ends_with("MineIron"))
        .collect();
    assert_eq!(mine_iron_steps.len(), 1);
    assert_eq!(mine_iron_steps[0].step.outputs["test:IronOre"], 5);
}

#[test]
fn mastery_tasks_sharing_ore_consolidate_mining_on_continuous() {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_skill(&mut catalog, MINING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 10, standard_xp_for_level(10));
    profile.set_skill_progress(MINING, 10, standard_xp_for_level(10));
    for id in ["test:IronOre", "test:Coal", "test:IronBar", "test:SteelBar"] {
        catalog.items.insert(id.into(), make_item(id, 1));
    }
    catalog.mining_recipes.insert(
        "test:MineIron".into(),
        make_mining("test:MineIron", 1.0, 1_000.0, "test:IronOre"),
    );
    catalog.mining_recipes.insert(
        "test:MineCoal".into(),
        make_mining("test:MineCoal", 1.0, 1_000.0, "test:Coal"),
    );
    catalog.artisan_recipes.insert(
        "test:IronBar".into(),
        make_artisan(
            "test:IronBar",
            SMITHING,
            10.0,
            5_000.0,
            vec![("test:IronOre", 1)],
            vec![("test:IronBar", 1)],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:SteelBar".into(),
        make_artisan(
            "test:SteelBar",
            SMITHING,
            10.0,
            5_000.0,
            vec![("test:IronOre", 1), ("test:Coal", 1)],
            vec![("test:SteelBar", 1)],
            vec![],
        ),
    );
    catalog.mastery_guild_ranks.insert(
        "test:Apprentice".into(),
        mi2_data::MasteryGuildRank {
            id: "test:Apprentice".into(),
            skill_id: Some(SMITHING.into()),
            display_name: "Apprentice".into(),
            point_percent_required: 1.0,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "test:TaskIron".into(),
        mi2_data::MasteryGuildTask {
            id: "test:TaskIron".into(),
            skill_id: Some(SMITHING.into()),
            category: "Novice".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "test:IronBar", "MaxProgress": 2 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "test:TaskSteel".into(),
        mi2_data::MasteryGuildTask {
            id: "test:TaskSteel".into(),
            skill_id: Some(SMITHING.into()),
            category: "Novice".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "test:SteelBar", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let req = PlannerRequest {
        profile,
        goal: Goal::Mastery {
            skill_id: SMITHING.into(),
            rank_id: Some("test:Apprentice".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().expect("fastest mastery route");
    let mine_iron_steps: Vec<_> = fast
        .steps
        .iter()
        .filter(|s| s.step.activity_id.ends_with("MineIron"))
        .collect();
    assert_eq!(mine_iron_steps.len(), 1);
    assert_eq!(mine_iron_steps[0].step.outputs["test:IronOre"], 3);
}

#[test]
fn upgrade_boundary_keeps_post_upgrade_mining_after_pickaxe_equip() {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    add_skill(&mut catalog, SMITHING);
    add_skill(&mut catalog, MINING);
    add_gp(&mut catalog);
    profile.set_skill_progress(SMITHING, 1, 0.0);
    profile.set_skill_progress(MINING, 1, 0.0);
    for id in ["test:IronOre", "test:IronBar", "test:SteelBar"] {
        catalog.items.insert(id.into(), make_item(id, 1));
    }
    catalog.mining_recipes.insert(
        "test:MineIron".into(),
        make_mining("test:MineIron", 1.0, 10_000.0, "test:IronOre"),
    );
    catalog.artisan_recipes.insert(
        "test:IronBar".into(),
        make_artisan(
            "test:IronBar",
            SMITHING,
            45.0,
            10_000.0,
            vec![("test:IronOre", 1)],
            vec![("test:IronBar", 1)],
            vec![],
        ),
    );
    catalog.artisan_recipes.insert(
        "test:SteelBar".into(),
        make_artisan(
            "test:SteelBar",
            SMITHING,
            200.0,
            10_000.0,
            vec![("test:IronOre", 20)],
            vec![("test:SteelBar", 1)],
            vec![level_req(SMITHING, 2, false)],
        ),
    );
    catalog.toolbelt_slots.insert(
        "test:PickSlot".into(),
        ToolbeltSlot {
            id: "test:PickSlot".into(),
            display_name: "Pickaxe".into(),
            skill_id: Some(SMITHING.into()),
            fits_type: "MelvorBase:Pickaxe".into(),
            unlock_requirements: vec![],
        },
    );
    let mut pick = make_item("test:FastPick", 1);
    pick.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "test:PickSlot".into(),
        can_equip_quantity: false,
        bonuses: Some(ModifierBundle {
            component: vec![
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:MiningAction".into(),
                        name: "PercentMiningInterval".into(),
                    },
                    value: -0.9,
                    local_context: Some(
                        json!({"Component":{"Entity":MINING,"Component":"Action"}}),
                    ),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ArtisanAction".into(),
                        name: "PercentInterval".into(),
                    },
                    value: -0.9,
                    local_context: Some(
                        json!({"Component":{"Entity":SMITHING,"Component":"Action"}}),
                    ),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
            ..Default::default()
        }),
        consumes_on: vec![],
        requirements: vec![level_req(SMITHING, 2, false)],
    });
    catalog.items.insert("test:FastPick".into(), pick);
    profile.owned_pool.mark_owned("test:FastPick");

    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: SMITHING.into(),
            level: 4,
            pin: None,
        },
        max_upgrades: 1,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };
    let report = solve(catalog, &req);
    let fast = report.fastest.as_ref().expect("fastest route");
    assert!(
        fast.upgrades.iter().any(|u| u.contains("FastPick")),
        "expected FastPick upgrade in {:?}",
        fast.upgrades
    );
    let mine_iron_steps: Vec<_> = fast
        .steps
        .iter()
        .filter(|s| s.step.activity_id.ends_with("MineIron"))
        .collect();
    assert!(
        mine_iron_steps.len() >= 2,
        "post-upgrade mining should stay split across FastPick equip, got {:?}",
        fast.steps
            .iter()
            .map(|s| (
                &s.step.activity_id,
                s.start_hours * 3600.0,
                s.finish_hours * 3600.0
            ))
            .collect::<Vec<_>>()
    );
    assert!(
        fast.hours < 100.0 / 3600.0,
        "FastPick should be equipped before mining SteelBar's 20 ore, got {}s ({:?})",
        fast.hours * 3600.0,
        fast.steps
            .iter()
            .map(|s| (
                &s.step.activity_id,
                s.start_hours * 3600.0,
                s.finish_hours * 3600.0
            ))
            .collect::<Vec<_>>()
    );
}
