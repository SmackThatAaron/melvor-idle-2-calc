//! Shop gates and elapsed-time comparisons on small, deterministic recipes.
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CurrencyQty, GameCatalog, Item,
    ItemCapabilities, ItemQty, ModifierBundle, Skill, StatKey,
};
use mi2_sim::planner::{Goal, PlannerReport, PlannerRequest, Route, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::standard_xp_for_level;
use serde_json::json;
use std::sync::Arc;
const SMITHING: &str = "MelvorBase:Smithing";
const CRAFTING: &str = "MelvorBase:Crafting";
const SHOP: &str = "test:Scope";
const GP: &str = "MelvorBase:GoldPieces";
const PRODUCT: &str = "test:Finished";
fn double_xp(skills: &[&str]) -> ModifierBundle {
    ModifierBundle {
        component: skills
            .iter()
            .map(|skill| ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Experience".into(),
                    name: "PercentXPGained".into(),
                },
                value: 1.,
                local_context: Some(json!({"Component":{"Entity":skill,"Component":"Experience"}})),
                from_context: None,
                condition: None,
                scaling: None,
            })
            .collect(),
        ..Default::default()
    }
}

fn fixture(skills: &[&str], gap: f64) -> (GameCatalog, PlannerRequest) {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    for &id in skills {
        catalog.skills.insert(
            id.into(),
            Skill {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        profile.set_skill_progress(id, 98, standard_xp_for_level(99) - gap);
        // One hour per full gap at 100 XP every ten seconds.
        let recipe = ArtisanRecipe {
            id: format!("{id}Practice"),
            skill_id: id.into(),
            display_name: format!("Practice {id}"),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.,
            base_interval: 10_000.,
            steps: 1,
            ingredients: Default::default(),
            products: vec![],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        };
        catalog.artisan_recipes.insert(recipe.id.clone(), recipe);
    }
    (
        catalog,
        PlannerRequest {
            profile,
            goal: Goal::Level {
                skill_id: SMITHING.into(),
                level: 99,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 0.,
            deep: true,
            excluded_skills: Default::default(),
        },
    )
}

fn add_shop(catalog: &mut GameCatalog, bonus: ModifierBundle) {
    use mi2_data::{CostBundle, Currency, ShopProvides, ShopPurchase};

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
    catalog.shop_purchases.insert(
        SHOP.into(),
        ShopPurchase {
            id: SHOP.into(),
            display_name: "Practice Telescope".into(),
            icon: String::new(),
            subcategory: String::new(),
            description: None,
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 20,
                }],
            },
            provides: ShopProvides {
                bonuses: Some(bonus),
                ..Default::default()
            },
        },
    );
}

fn item(id: &str) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 10,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn solve(mut catalog: GameCatalog, req: &PlannerRequest) -> PlannerReport {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    plan_route(&runner, req, &SimJobToken::new()).unwrap()
}
fn fastest(report: PlannerReport) -> Route {
    report
        .fastest
        .unwrap_or_else(|| panic!("No funded route: {:?}", report.rejected))
}
fn shop_gate(id: &str) -> Requirement {
    Requirement {
        kind: RequirementKind::ShopPurchase {
            purchase_id: id.into(),
            amount: 1,
        },
        is_or: false,
    }
}
fn output(id: &str) -> ChanceItemQty {
    ChanceItemQty {
        item_id: id.into(),
        quantity: 1,
        chance: 1.,
        is_collectable: false,
    }
}
fn practice<'a>(catalog: &'a mut GameCatalog, skill: &str) -> &'a mut ArtisanRecipe {
    catalog
        .artisan_recipes
        .get_mut(&format!("{skill}Practice"))
        .unwrap()
}
#[test]
fn a_funded_shop_upgrade_halves_the_gap_and_is_bought_once() {
    let (mut catalog, mut req) = fixture(&[SMITHING], 36_000.);
    add_shop(&mut catalog, double_xp(&[SMITHING]));
    req.profile.owned_pool.set_currency(GP, 20);
    let result = solve(catalog, &req);
    assert!(
        result
            .alternatives
            .iter()
            .any(|r| (r.hours - 1.).abs() < 1e-8)
    );
    let r = fastest(result);
    assert_eq!(r.upgrades, ["Buy Practice Telescope"]);
    assert_eq!(r.steps[0].step.currencies_spent[GP], 20);
    assert!((r.hours - 0.5).abs() < 1e-8);
    assert_eq!(r.setup_hours, 0.);
    assert_eq!(r.completed, r.trials);
}
#[test]
fn limits_shortfalls_and_ownership_are_independent() {
    for (gp, limit, owned, expected) in [
        (20, 0, 0, 1.),
        (19, 1, 0, 1.),
        (0, 0, 1, 0.5),
        (20, 1, 1, 0.5),
    ] {
        let (mut catalog, mut req) = fixture(&[SMITHING], 36_000.);
        add_shop(&mut catalog, double_xp(&[SMITHING]));
        req.max_upgrades = limit;
        req.profile.set_shop_purchase(SHOP, owned);
        req.profile.owned_pool.set_currency(GP, gp);
        let r = fastest(solve(catalog, &req));
        assert!(r.upgrades.is_empty());
        assert!(
            (r.hours - expected).abs() < 1e-8,
            "GP {gp}, limit {limit}, owned {owned}"
        );
    }
}
#[test]
fn buy_after_level_unlock_only_accelerates_remaining_actions() {
    let (mut catalog, mut req) = fixture(&[SMITHING], 36_000.);
    req.profile.set_skill_progress(SMITHING, 1, 0.);
    req.goal = Goal::Level {
        skill_id: SMITHING.into(),
        level: 3,
        pin: None,
    };
    req.profile.owned_pool.set_currency(GP, 20);
    practice(&mut catalog, SMITHING).base_experience = 10.;
    add_shop(&mut catalog, double_xp(&[SMITHING]));
    catalog
        .shop_purchases
        .get_mut(SHOP)
        .unwrap()
        .requirements
        .push(Requirement {
            kind: RequirementKind::Level {
                skill_id: SMITHING.into(),
                level: 2,
            },
            is_or: false,
        });
    let r = fastest(solve(catalog, &req));
    assert_eq!(
        r.steps.iter().map(|s| s.step.actions).collect::<Vec<_>>(),
        [9, 1, 5]
    );
    assert_eq!(r.steps[1].step.currencies_spent[GP], 20);
    assert!((r.hours - 140. / 3600.).abs() < 1e-8);
    assert_eq!(r.setup_hours, 0.);
}
#[test]
fn required_shop_chain_is_funded_once_even_with_no_optional_setup() {
    for (deep, owned, gp, buys) in [
        (false, 0, 40, 2),
        (true, 0, 40, 2),
        (true, 1, 20, 1),
        (true, 0, 39, 0),
    ] {
        let (mut catalog, mut req) = fixture(&[SMITHING], 36_000.);
        add_shop(&mut catalog, ModifierBundle::default());
        let mut tier = catalog.shop_purchases[SHOP].clone();
        tier.provides.bonuses = None;
        tier.id = "test:Lens".into();
        tier.display_name = "Lens".into();
        let shop = catalog.shop_purchases.get_mut(SHOP).unwrap();
        shop.provides.bonuses = None;
        shop.requirements = vec![shop_gate(&tier.id)];
        req.profile.set_shop_purchase(&tier.id, owned);
        catalog.shop_purchases.insert(tier.id.clone(), tier);
        let recipe = practice(&mut catalog, SMITHING);
        recipe.requirements = vec![shop_gate(SHOP), shop_gate("test:Lens")];
        recipe.products = vec![output(PRODUCT)];
        catalog.items.insert(PRODUCT.into(), item(PRODUCT));
        req.goal = Goal::Item {
            item_id: PRODUCT.into(),
            quantity: 2,
            final_bank: false,
        };
        req.max_upgrades = 0;
        req.deep = deep;
        req.profile.owned_pool.set_currency(GP, gp);
        let report = solve(catalog, &req);
        if buys == 0 {
            assert!(report.fastest.is_none());
            continue;
        }
        let r = fastest(report);
        assert!(r.upgrades.is_empty());
        assert_eq!(
            r.steps
                .iter()
                .filter(|s| s.step.currencies_spent.get(GP) == Some(&20))
                .count(),
            buys
        );
        assert_eq!(r.phases[0].kind, "Prepare");
        assert!((r.hours - 20. / 3600.).abs() < 1e-8);
    }
}
#[test]
fn optional_shop_materials_respect_cost_and_exclusions() {
    for (hours, exclude, buy) in [(0., false, false), (0.01, true, false), (0.01, false, true)] {
        let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING], 36_000.);
        add_shop(&mut catalog, double_xp(&[SMITHING]));
        req.profile.owned_pool.set_currency(GP, 20);
        practice(&mut catalog, CRAFTING).products = vec![output(PRODUCT)];
        catalog.items.insert(PRODUCT.into(), item(PRODUCT));
        catalog.shop_purchases.get_mut(SHOP).unwrap().costs.items = vec![ItemQty {
            item_id: PRODUCT.into(),
            quantity: 3,
        }];
        req.setup_hours = hours;
        if exclude {
            req.excluded_skills.insert(CRAFTING.into());
        }
        let r = fastest(solve(catalog, &req));
        assert_eq!(!r.upgrades.is_empty(), buy);
        let prep = if buy { 30. / 3600. } else { 0. };
        assert!((r.setup_hours - prep).abs() < 1e-8);
        assert!((r.hours - prep - if buy { 0.5 } else { 1. }).abs() < 1e-8);
    }
}

#[test]
#[ignore = "local installed game catalog, no personal save"]
fn installed_mill_and_super_potions_require_actual_purchases() {
    let install = mi2_pck::steam::detect_melvor_install(None).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let bundle = mi2_pck::extract_game_bundle(&install, tmp.path()).unwrap();
    let catalog = mi2_data::load_catalog(&bundle).unwrap();
    let mut profile = PlayerProfile::default();
    for id in catalog.skills.keys() {
        profile.set_skill_level(id, 99);
    }
    // Isolate the mill path from the separately valid Cooking Stall theft.
    profile.set_skill_level("MelvorBase:Thieving", 1);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    for (item, materials, gp, buys) in [
        (
            "Flour",
            vec![
                ("OakLog", 750),
                ("Stone", 750),
                ("MoltenGlass", 750),
                ("Wheat", 10),
            ],
            0,
            1,
        ),
        (
            "SuperWoodcuttingPotionP1A",
            vec![("EmptyVial", 1), ("OxilymeHerb", 1), ("Duskleaf", 2)],
            2_500_000,
            13,
        ),
    ] {
        let mut req = PlannerRequest {
            profile: profile.clone(),
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: Default::default(),
            deep: false,
            goal: Goal::Item {
                item_id: format!("MelvorBase:{item}"),
                quantity: 1,
                final_bank: false,
            },
        };
        for (id, count) in materials {
            req.profile
                .owned_pool
                .set_bank_quantity(format!("MelvorBase:{id}"), count);
        }
        req.profile.owned_pool.set_currency(GP, gp);
        let r = fastest(plan_route(&runner, &req, &SimJobToken::new()).unwrap());
        let steps: Vec<_> = r
            .steps
            .iter()
            .filter(|s| s.step.skill_id == "MelvorBase:Shop")
            .collect();
        assert_eq!(
            steps.len(),
            buys,
            "{item} steps {:?}",
            r.steps.iter().map(|s| &s.step.label).collect::<Vec<_>>()
        );
        assert_eq!(
            steps
                .iter()
                .map(|s| &s.step.activity_id)
                .collect::<std::collections::BTreeSet<_>>()
                .len(),
            buys
        );
        assert_eq!(
            steps
                .iter()
                .filter_map(|s| s.step.currencies_spent.get(GP))
                .sum::<u64>(),
            gp as u64
        );
        assert!(r.upgrades.is_empty());
        assert!(r.hours > 0.);
        if item == "Flour" {
            for material in ["OakLog", "Stone", "MoltenGlass"] {
                assert_eq!(steps[0].step.inputs[&format!("MelvorBase:{material}")], 750);
            }
            assert_eq!(r.steps.last().unwrap().step.inputs["MelvorBase:Wheat"], 10);
        }
    }
}

fn shop_transition(bonus: bool) -> (GameCatalog, PlannerRequest) {
    let (mut catalog, mut req) = fixture(&[SMITHING], 1.);
    req.profile.set_skill_progress(SMITHING, 1, 0.);
    req.goal = Goal::Level {
        skill_id: SMITHING.into(),
        level: 3,
        pin: None,
    };
    req.profile.owned_pool.set_currency(GP, 20);
    practice(&mut catalog, SMITHING).base_experience = 10.;
    let mut other = practice(&mut catalog, SMITHING).clone();
    other.id = "test:Other".into();
    other.display_name = "Other".into();
    other.base_experience = 50.;
    let second_level = Requirement {
        kind: RequirementKind::Level {
            skill_id: SMITHING.into(),
            level: 2,
        },
        is_or: false,
    };
    add_shop(&mut catalog, double_xp(&[SMITHING]));
    let shop = catalog.shop_purchases.get_mut(SHOP).unwrap();
    shop.requirements.push(second_level.clone());
    if !bonus {
        shop.provides.bonuses = None;
        other.requirements = vec![second_level, shop_gate(SHOP)];
    }
    catalog.artisan_recipes.insert(other.id.clone(), other);
    (catalog, req)
}

#[test]
fn unlocked_pin_is_preserved_during_training_for_later_purchase() {
    let (catalog, mut req) = shop_transition(true);
    let Goal::Level { pin, .. } = &mut req.goal else {
        unreachable!()
    };
    *pin = Some(mi2_sim::chain::ChainTarget::SkillAction(
        mi2_sim::skills::SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: format!("{SMITHING}Practice"),
            alternative_reward_mode_id: None,
        },
    ));
    let r = fastest(solve(catalog, &req));
    assert_eq!(
        r.steps.iter().map(|s| s.step.actions).collect::<Vec<_>>(),
        [9, 1, 5]
    );
    assert!((r.hours * 3600. - 140.).abs() < 1e-8);
    assert_eq!(r.steps[1].step.currencies_spent[GP], 20);
}

#[test]
fn access_only_purchase_can_open_a_faster_method_midway() {
    for (limit, gp, seconds) in [(1, 20, 110.), (0, 20, 180.), (1, 19, 180.)] {
        let (catalog, mut req) = shop_transition(false);
        req.max_upgrades = limit;
        req.profile.owned_pool.set_currency(GP, gp);
        let r = fastest(solve(catalog, &req));
        assert!((r.hours * 3600. - seconds).abs() < 1e-8, "{:?}", r.steps);
        if seconds == 110. {
            assert_eq!(
                r.steps.iter().map(|s| s.step.actions).collect::<Vec<_>>(),
                [9, 1, 2]
            );
            assert_eq!(r.steps[1].step.currencies_spent[GP], 20);
            assert_eq!(r.upgrades, ["Buy Practice Telescope"]);
            assert_eq!(r.setup_hours, 0.);
        } else {
            assert!(r.upgrades.is_empty());
        }
    }
}

#[test]
fn an_unfundable_recipe_does_not_hide_the_only_affordable_shop_method() {
    for deep in [false, true] {
        let (mut catalog, mut req) = shop_transition(false);
        req.deep = deep;
        req.max_upgrades = 0;
        catalog
            .shop_purchases
            .get_mut(SHOP)
            .unwrap()
            .requirements
            .clear();
        catalog
            .artisan_recipes
            .get_mut("test:Other")
            .unwrap()
            .requirements = vec![shop_gate(SHOP)];
        catalog.items.insert(PRODUCT.into(), item(PRODUCT));
        practice(&mut catalog, SMITHING).ingredients.items = vec![ItemQty {
            item_id: PRODUCT.into(),
            quantity: 1,
        }];
        let r = fastest(solve(catalog, &req));
        assert!((r.hours * 3600. - 40.).abs() < 1e-8);
        assert_eq!(r.steps[0].step.currencies_spent[GP], 20);
        assert_eq!(r.phases[0].kind, "Prepare");
        assert!(r.upgrades.is_empty());
    }
}

#[test]
fn a_shop_payment_uses_the_same_gold_alias_during_prep_and_execution() {
    let (mut catalog, mut req) = fixture(&[SMITHING], 36_000.);
    add_shop(&mut catalog, double_xp(&[SMITHING]));
    req.profile.owned_pool.set_currency("MelvorBase:GP", 20);
    let route = fastest(solve(catalog, &req));
    assert_eq!(route.upgrades, ["Buy Practice Telescope"]);
    assert_eq!(
        route.steps[0].step.currencies_spent.values().sum::<u64>(),
        20
    );
    assert!((route.hours - 0.5).abs() < 1e-8);
}

#[test]
fn a_locked_ingredient_method_can_replace_a_structurally_unfundable_source() {
    let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING], 200.);
    add_shop(&mut catalog, ModifierBundle::default());
    catalog
        .shop_purchases
        .get_mut(SHOP)
        .unwrap()
        .provides
        .bonuses = None;
    let unavailable = "test:Missing";
    catalog.items.insert(PRODUCT.into(), item(PRODUCT));
    catalog.items.insert(unavailable.into(), item(unavailable));
    let recipe = practice(&mut catalog, CRAFTING);
    recipe.products = vec![output(PRODUCT)];
    let mut unlocked_by_shop = recipe.clone();
    recipe.ingredients.items = vec![ItemQty {
        item_id: unavailable.into(),
        quantity: 1,
    }];
    unlocked_by_shop.id = "test:ShopRecipe".into();
    unlocked_by_shop.requirements = vec![shop_gate(SHOP)];
    catalog
        .artisan_recipes
        .insert(unlocked_by_shop.id.clone(), unlocked_by_shop);
    practice(&mut catalog, SMITHING).ingredients.items = vec![ItemQty {
        item_id: PRODUCT.into(),
        quantity: 1,
    }];
    req.profile.owned_pool.set_currency(GP, 20);
    req.max_upgrades = 0;
    req.deep = false;
    let route = fastest(solve(catalog, &req));
    assert!((route.hours * 3600. - 40.).abs() < 1e-8);
    assert_eq!(route.steps[0].step.currencies_spent[GP], 20);
    assert_eq!(route.steps[1].step.outputs[PRODUCT], 2);
    assert_eq!(route.steps.last().unwrap().step.inputs[PRODUCT], 2);
    assert!(route.upgrades.is_empty());
}

mod locked_currency {
    use super::*;
    const FISHING: &str = "MelvorBase:Fishing";
    const PACK: &str = "test:Pack";
    const COIN: &str = "test:A_Coin";

    fn required_pack(coin: &str) -> (GameCatalog, PlannerRequest) {
        let (mut catalog, mut req) = fixture(&[SMITHING, FISHING], 100.);
        req.profile.set_skill_progress(FISHING, 1, 0.);
        req.max_upgrades = 0;
        add_shop(&mut catalog, ModifierBundle::default());
        let mut currency = catalog.currencies[GP].clone();
        currency.id = coin.into();
        currency.display_name = coin.into();
        catalog.currencies.insert(coin.into(), currency);
        let material = "test:Z_Item";
        catalog.items.insert(material.into(), item(material));
        practice(&mut catalog, SMITHING).requirements = vec![shop_gate(SHOP)];
        let shop = catalog.shop_purchases.get_mut(SHOP).unwrap();
        shop.provides.bonuses = None;
        let mut pack = shop.clone();
        shop.costs.items = vec![ItemQty {
            item_id: material.into(),
            quantity: 1,
        }];
        shop.costs.currencies = vec![CurrencyQty {
            currency_id: coin.into(),
            quantity: 1,
        }];
        pack.id = PACK.into();
        pack.costs.currencies[0].quantity = 10;
        pack.provides.items = shop.costs.items.clone();
        pack.provides.currencies = shop.costs.currencies.clone();
        pack.requirements = vec![Requirement {
            kind: RequirementKind::Level {
                skill_id: FISHING.into(),
                level: 2,
            },
            is_or: false,
        }];
        catalog.shop_purchases.insert(PACK.into(), pack);
        (catalog, req)
    }

    #[test]
    fn required_pack_is_bought_once_in_either_order() {
        for coin in ["test:Z_ZCoin", COIN] {
            for gp in [9, 10] {
                let (catalog, mut req) = required_pack(coin);
                req.profile.owned_pool.set_currency(GP, gp);
                let report = solve(catalog, &req);
                if gp == 9 {
                    assert!(report.fastest.is_none());
                    continue;
                }
                let route = fastest(report);
                assert!(route.upgrades.is_empty());
                assert!((route.hours * 3600. - 20.).abs() < 1e-8);
                assert_eq!(
                    route
                        .steps
                        .iter()
                        .filter_map(|s| s.step.currencies_spent.get(GP))
                        .sum::<u64>(),
                    10
                );
                assert_eq!(
                    route
                        .steps
                        .iter()
                        .filter(|s| s.step.currencies_gained.contains_key(coin))
                        .count(),
                    1
                );
            }
        }
    }

    #[test]
    fn currency_pack_can_require_a_permit_but_cannot_fund_its_own_permit() {
        for payment in [GP, COIN] {
            let (mut catalog, mut req) = required_pack(COIN);
            req.profile.owned_pool.set_currency(GP, 11);
            let mut permit = catalog.shop_purchases[SHOP].clone();
            permit.id = "test:Permit".into();
            permit.costs.items.clear();
            permit.costs.currencies[0].currency_id = payment.into();
            catalog.shop_purchases.get_mut(PACK).unwrap().requirements =
                vec![shop_gate(&permit.id)];
            catalog.shop_purchases.insert(permit.id.clone(), permit);
            let report = solve(catalog, &req);
            assert_eq!(
                report.fastest.is_some(),
                payment == GP,
                "{:?}",
                report.rejected
            );
        }
    }

    #[test]
    fn open_gp_sale_precedes_training_for_a_locked_gp_source() {
        let (mut catalog, req) = required_pack(GP);
        catalog
            .shop_purchases
            .get_mut(SHOP)
            .unwrap()
            .costs
            .items
            .clear();
        catalog
            .shop_purchases
            .get_mut(PACK)
            .unwrap()
            .costs
            .currencies
            .clear();
        let log = "test:Log";
        catalog.items.insert(log.into(), item(log));
        catalog.woodcutting_recipes.insert(
            "Tree".into(),
            mi2_data::WoodcuttingRecipe {
                id: "Tree".into(),
                display_name: "Tree".into(),
                icon: String::new(),
                category: Some("MelvorBase:Trees".into()),
                subcategory: None,
                base_experience: 1.,
                base_interval: 1000.,
                product: ItemQty {
                    item_id: log.into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let route = fastest(solve(catalog, &req));
        assert!(
            route
                .steps
                .iter()
                .any(|s| s.step.activity_id.starts_with("sell:"))
        );
        assert!(!route.steps.iter().any(|s| s.step.skill_id == FISHING));
    }
}

#[test]
fn nested_shop_and_side_training_for_optional_purchase_count_against_budget() {
    for (max_upgrades, setup_secs, expected_funded) in [
        (1, 3600., false),
        (2, 3600., false),
        (3, 19., false),
        (3, 20., true),
    ] {
        let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING], 36_000.);
        req.profile.set_skill_progress(CRAFTING, 1, 0.);
        req.profile.owned_pool.set_currency(GP, 20);
        req.max_upgrades = max_upgrades;
        req.setup_hours = setup_secs / 3600.;

        add_shop(&mut catalog, double_xp(&[SMITHING]));
        let mut permit = catalog.shop_purchases[SHOP].clone();
        permit.id = "test:Permit".into();
        permit.display_name = "Permit".into();
        permit.provides.bonuses = None;
        catalog.shop_purchases.insert(permit.id.clone(), permit);

        catalog.items.insert(PRODUCT.into(), item(PRODUCT));
        let shop_a = catalog.shop_purchases.get_mut(SHOP).unwrap();
        shop_a.costs.currencies.clear();
        shop_a.costs.items = vec![ItemQty {
            item_id: PRODUCT.into(),
            quantity: 1,
        }];

        let mut make_product = practice(&mut catalog, CRAFTING).clone();
        make_product.id = "test:MakeProduct".into();
        make_product.display_name = "Make Product".into();
        make_product.base_experience = 10.;
        make_product.products = vec![output(PRODUCT)];
        make_product.requirements = vec![
            shop_gate("test:Permit"),
            Requirement {
                kind: RequirementKind::Level {
                    skill_id: CRAFTING.into(),
                    level: 2,
                },
                is_or: false,
            },
        ];
        catalog
            .artisan_recipes
            .insert(make_product.id.clone(), make_product);

        let route = fastest(solve(catalog, &req));
        let shop_steps = route
            .steps
            .iter()
            .filter(|s| s.step.skill_id == "MelvorBase:Shop")
            .count();
        if expected_funded {
            assert_eq!(shop_steps, 2, "{:?}", route.steps);
            assert_eq!(route.final_levels.get(CRAFTING), Some(&2));
            assert!(
                (route.setup_hours * 3600. - 20.).abs() < 1e-8,
                "setup_hours={}",
                route.setup_hours * 3600.
            );
            assert!((route.hours - (0.5 + 20. / 3600.)).abs() < 1e-8);
        } else {
            assert_eq!(
                shop_steps, 0,
                "max_upgrades={max_upgrades}, setup_secs={setup_secs}, steps={:?}",
                route.steps
            );
            assert!(route.upgrades.is_empty());
            assert!((route.hours - 1.).abs() < 1e-8);
        }
    }
}

#[test]
fn nested_multi_tier_shop_for_optional_purchase_counts_each_tier() {
    for (max_upgrades, setup_secs, expected_funded) in [
        (1, 3600., false),
        (2, 3600., false),
        (3, 9., false),
        (3, 10., true),
    ] {
        let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING], 36_000.);
        req.profile.owned_pool.set_currency(GP, 40);
        req.max_upgrades = max_upgrades;
        req.setup_hours = setup_secs / 3600.;

        add_shop(&mut catalog, double_xp(&[SMITHING]));
        let mut tier1 = catalog.shop_purchases[SHOP].clone();
        tier1.id = "test:Tier1".into();
        tier1.display_name = "Tier 1".into();
        tier1.provides.bonuses = None;
        let mut tier2 = tier1.clone();
        tier2.id = "test:Tier2".into();
        tier2.display_name = "Tier 2".into();
        tier2.requirements = vec![shop_gate(&tier1.id)];
        catalog.shop_purchases.insert(tier1.id.clone(), tier1);
        catalog.shop_purchases.insert(tier2.id.clone(), tier2);

        catalog.items.insert(PRODUCT.into(), item(PRODUCT));
        let shop_a = catalog.shop_purchases.get_mut(SHOP).unwrap();
        shop_a.costs.currencies.clear();
        shop_a.costs.items = vec![ItemQty {
            item_id: PRODUCT.into(),
            quantity: 1,
        }];

        let craft = practice(&mut catalog, CRAFTING);
        craft.products = vec![output(PRODUCT)];
        craft.requirements = vec![shop_gate("test:Tier2")];

        let route = fastest(solve(catalog, &req));
        let shop_steps = route
            .steps
            .iter()
            .filter(|s| s.step.skill_id == "MelvorBase:Shop")
            .count();
        if expected_funded {
            assert_eq!(shop_steps, 3, "{:?}", route.steps);
            assert!(
                (route.setup_hours * 3600. - 10.).abs() < 1e-8,
                "setup_hours={}",
                route.setup_hours * 3600.
            );
            assert!((route.hours - (0.5 + 10. / 3600.)).abs() < 1e-8);
        } else {
            assert_eq!(
                shop_steps, 0,
                "max_upgrades={max_upgrades}, setup_secs={setup_secs}, steps={:?}",
                route.steps
            );
            assert!(route.upgrades.is_empty());
            assert!((route.hours - 1.).abs() < 1e-8);
        }
    }
}

#[test]
fn optional_side_training_detour_counts_nested_shop_unlocks_without_double_time() {
    const FISHING: &str = "MelvorBase:Fishing";
    for (max_upgrades, setup_secs, expected_funded) in [
        (2, 3600., false),
        (3, 24., false),
        (3, 25., true),
    ] {
        let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING, FISHING], 36_000.);
        req.profile.set_skill_progress(CRAFTING, 1, 0.);
        req.profile.owned_pool.set_currency(GP, 20);
        req.max_upgrades = max_upgrades;
        req.setup_hours = setup_secs / 3600.;

        add_shop(&mut catalog, double_xp(&[SMITHING]));
        catalog.items.insert(PRODUCT.into(), item(PRODUCT));
        let fish = practice(&mut catalog, FISHING);
        fish.base_interval = 15_000.;
        fish.products = vec![output(PRODUCT)];

        let mut permit = catalog.shop_purchases[SHOP].clone();
        permit.id = "test:CraftPermit".into();
        permit.display_name = "Craft Permit".into();
        permit.provides.bonuses = None;
        permit.costs.currencies.clear();
        permit.costs.items = vec![ItemQty {
            item_id: PRODUCT.into(),
            quantity: 1,
        }];
        catalog.shop_purchases.insert(permit.id.clone(), permit);

        practice(&mut catalog, CRAFTING).requirements = vec![shop_gate("test:CraftPermit")];
        catalog
            .shop_purchases
            .get_mut(SHOP)
            .unwrap()
            .requirements = vec![Requirement {
            kind: RequirementKind::Level {
                skill_id: CRAFTING.into(),
                level: 2,
            },
            is_or: false,
        }];

        let route = fastest(solve(catalog, &req));
        let shop_steps = route
            .steps
            .iter()
            .filter(|s| s.step.skill_id == "MelvorBase:Shop")
            .count();
        if expected_funded {
            assert_eq!(shop_steps, 2, "{:?}", route.steps);
            assert_eq!(route.final_levels.get(CRAFTING), Some(&2));
            assert!(
                (route.setup_hours * 3600. - 25.).abs() < 1e-8,
                "setup_hours={}",
                route.setup_hours * 3600.
            );
            assert!((route.hours - (0.5 + 25. / 3600.)).abs() < 1e-8);
        } else {
            assert_eq!(
                shop_steps, 0,
                "max_upgrades={max_upgrades}, setup_secs={setup_secs}, steps={:?}",
                route.steps
            );
            assert!(route.upgrades.is_empty());
            assert!((route.hours - 1.).abs() < 1e-8);
        }
    }
}

#[test]
fn free_owned_swap_remains_free_at_zero_budget_and_with_counted_upgrade() {
    use mi2_data::{ToolbeltCapability, ToolbeltSlot};
    const TOOL_SLOT: &str = "test:SmithingTool";
    const TOOL: &str = "test:Hammer";

    for (max_upgrades, expected_shop_steps, expected_hours) in [(0, 0, 0.5), (1, 1, 1. / 3.)] {
        let (mut catalog, mut req) = fixture(&[SMITHING], 36_000.);
        add_shop(&mut catalog, double_xp(&[SMITHING]));
        catalog.toolbelt_slots.insert(
            TOOL_SLOT.into(),
            ToolbeltSlot {
                id: TOOL_SLOT.into(),
                display_name: "Tool".into(),
                skill_id: Some(SMITHING.into()),
                fits_type: TOOL_SLOT.into(),
                unlock_requirements: vec![],
            },
        );
        let mut hammer = item(TOOL);
        hammer.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: TOOL_SLOT.into(),
            requirements: vec![],
            bonuses: Some(double_xp(&[SMITHING])),
            can_equip_quantity: false,
            consumes_on: vec![],
        });
        catalog.items.insert(TOOL.into(), hammer);
        req.profile.owned_pool.mark_owned(TOOL);
        req.profile.owned_pool.set_currency(GP, 20);
        req.max_upgrades = max_upgrades;
        req.setup_hours = 0.;

        let route = fastest(solve(catalog, &req));
        let shop_steps = route
            .steps
            .iter()
            .filter(|s| s.step.skill_id == "MelvorBase:Shop")
            .count();
        assert_eq!(shop_steps, expected_shop_steps, "{:?}", route.steps);
        assert_eq!(route.setup_hours, 0.);
        assert!(
            (route.hours - expected_hours).abs() < 1e-8,
            "max_upgrades={max_upgrades}, hours={}",
            route.hours
        );
    }
}

#[test]
fn optional_training_ingredient_shop_unlock_counts_against_budget() {
    const FISHING: &str = "MelvorBase:Fishing";
    for (max_upgrades, setup_secs, expected_funded) in [
        (2, 3600., false),
        (3, 19., false),
        (3, 20., true),
    ] {
        let (mut catalog, mut req) = fixture(&[SMITHING, CRAFTING, FISHING], 36_000.);
        req.profile.set_skill_progress(CRAFTING, 1, 0.);
        req.profile.owned_pool.set_currency(GP, 40);
        req.max_upgrades = max_upgrades;
        req.setup_hours = setup_secs / 3600.;

        add_shop(&mut catalog, double_xp(&[SMITHING]));
        catalog.items.insert(PRODUCT.into(), item(PRODUCT));

        let mut permit = catalog.shop_purchases[SHOP].clone();
        permit.id = "test:FishPermit".into();
        permit.display_name = "Fish Permit".into();
        permit.provides.bonuses = None;
        catalog.shop_purchases.insert(permit.id.clone(), permit);

        let fish = practice(&mut catalog, FISHING);
        fish.products = vec![output(PRODUCT)];
        fish.requirements = vec![shop_gate("test:FishPermit")];

        practice(&mut catalog, CRAFTING).ingredients.items = vec![ItemQty {
            item_id: PRODUCT.into(),
            quantity: 1,
        }];
        catalog
            .shop_purchases
            .get_mut(SHOP)
            .unwrap()
            .requirements = vec![Requirement {
            kind: RequirementKind::Level {
                skill_id: CRAFTING.into(),
                level: 2,
            },
            is_or: false,
        }];

        let route = fastest(solve(catalog, &req));
        let shop_steps = route
            .steps
            .iter()
            .filter(|s| s.step.skill_id == "MelvorBase:Shop")
            .count();
        if expected_funded {
            assert_eq!(shop_steps, 2, "{:?}", route.steps);
            assert_eq!(route.final_levels.get(CRAFTING), Some(&2));
            assert!(
                (route.setup_hours * 3600. - 20.).abs() < 1e-8,
                "setup_hours={}",
                route.setup_hours * 3600.
            );
            assert!((route.hours - (0.5 + 20. / 3600.)).abs() < 1e-8);
        } else {
            assert_eq!(
                shop_steps, 0,
                "max_upgrades={max_upgrades}, setup_secs={setup_secs}, steps={:?}",
                route.steps
            );
            assert!(route.upgrades.is_empty());
            assert!((route.hours - 1.).abs() < 1e-8);
        }
    }
}
