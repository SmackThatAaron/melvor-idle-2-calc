//! A mastery counter requires 36 ten-second crafts regardless of smithing XP.
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, CurrencyQty, GameCatalog, Item,
    ItemCapabilities, ItemQty, MasteryGuildRank, MasteryGuildTask, ModifierBundle, ShopProvides,
    ShopPurchase, Skill, StatKey,
};
use mi2_sim::planner::{Goal, PlannerReport, PlannerRequest, Route, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use serde_json::json;
use std::sync::Arc;

const SMITHING: &str = "MelvorBase:Smithing";
const SHOP: &str = "test:Hammer";
const TOKEN: &str = "test:Token";
const RECIPE: &str = "test:Forge";
const PRODUCT: &str = "test:Finished";

fn fixture(required: bool) -> (GameCatalog, PlannerRequest) {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(TOKEN, 1);
    for id in [TOKEN, PRODUCT] {
        catalog.items.insert(id.into(), item(id));
    }
    let id = SMITHING;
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
    let recipe = ArtisanRecipe {
        id: RECIPE.into(),
        skill_id: id.into(),
        display_name: format!("Practice {id}"),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 100.,
        base_interval: 10_000.,
        steps: 1,
        ingredients: Default::default(),
        products: vec![output(PRODUCT)],
        requirements: if required {
            vec![shop_gate(SHOP)]
        } else {
            vec![]
        },
        display_requirements: vec![],
        goal_categories: vec![],
    };
    catalog.artisan_recipes.insert(recipe.id.clone(), recipe);

    let goal = json!({
        "Type": "MelvorBase:ArtisanCreateRecipe",
        "Data": {"Recipe": RECIPE, "MaxProgress": 36}
    });
    catalog.mastery_guild_tasks.insert(
        "task".into(),
        MasteryGuildTask {
            id: "task".into(),
            skill_id: Some(SMITHING.into()),
            category: "Novice".into(),
            custom_description: None,
            goal: Some(goal),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "rank".into(),
        MasteryGuildRank {
            id: "rank".into(),
            skill_id: Some(SMITHING.into()),
            display_name: "Apprentice".into(),
            point_percent_required: 1.,
        },
    );
    let bonus = ModifierBundle {
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:ArtisanAction".into(),
                name: "PercentInterval".into(),
            },
            value: -0.5,
            local_context: Some(json!({"Component":{"Entity":SMITHING,"Component":"Action"}})),
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    };
    catalog.shop_purchases.insert(
        SHOP.into(),
        ShopPurchase {
            id: SHOP.into(),
            display_name: "Hammer".into(),
            icon: String::new(),
            subcategory: String::new(),
            description: None,
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: TOKEN.into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            provides: ShopProvides {
                bonuses: (!required).then_some(bonus),
                ..Default::default()
            },
        },
    );
    (
        catalog,
        PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: SMITHING.into(),
                rank_id: Some("rank".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 1,
            setup_hours: 0.,
            deep: true,
            excluded_skills: Default::default(),
        },
    )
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

#[track_caller]
fn fastest(report: PlannerReport) -> Route {
    let Some(route) = report.fastest else {
        panic!("No funded route: {:?}", report.rejected);
    };
    route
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

fn check_rank(route: &Route, seconds: f64) {
    assert_eq!(route.trials, 24);
    assert_eq!(route.completed, route.trials);
    assert_eq!(route.steps.last().unwrap().leftovers[PRODUCT], 36);
    assert!(
        route
            .phases
            .iter()
            .any(|p| p.kind == "Milestone" && p.label.contains("Apprentice"))
    );
    assert!(
        (route.hours * 3600. - seconds).abs() < 1e-7,
        "expected {seconds}s, got {}h",
        route.hours
    );
}

#[test]
fn buying_a_faster_hammer_halves_validated_mastery_time() {
    let (catalog, mut req) = fixture(false);
    req.max_upgrades = 0;
    let baseline = fastest(solve(catalog.clone(), &req));
    check_rank(&baseline, 360.);
    assert!(baseline.upgrades.is_empty());
    req.max_upgrades = 1;
    let route = fastest(solve(catalog, &req));
    check_rank(&route, 180.);
    assert_eq!(route.upgrades, ["Buy Hammer"]);
    assert_eq!(route.steps[0].leftovers[TOKEN], 0);
}

#[test]
fn owned_hammer_stays_active_without_a_second_purchase() {
    let (catalog, mut req) = fixture(false);
    req.profile.set_shop_purchase(SHOP, 1);
    let route = fastest(solve(catalog, &req));
    check_rank(&route, 180.);
    assert!(route.upgrades.is_empty());
}

#[test]
fn missing_shop_material_leaves_the_unboosted_mastery_route() {
    let (catalog, mut req) = fixture(false);
    req.profile.owned_pool.set_bank_quantity(TOKEN, 0);
    let route = fastest(solve(catalog, &req));
    check_rank(&route, 360.);
    assert!(route.upgrades.is_empty());
}

#[test]
fn required_recipe_purchase_ignores_optional_budget_but_needs_material() {
    let (catalog, mut req) = fixture(true);
    req.max_upgrades = 0;
    req.profile.owned_pool.set_bank_quantity(TOKEN, 0);
    assert!(solve(catalog.clone(), &req).fastest.is_none());
    let mut owned = req.clone();
    owned.profile.set_shop_purchase(SHOP, 1);
    check_rank(&fastest(solve(catalog.clone(), &owned)), 360.);

    req.profile.owned_pool.set_bank_quantity(TOKEN, 1);
    let route = fastest(solve(catalog, &req));
    check_rank(&route, 360.);
    assert!(route.upgrades.is_empty());
    assert_eq!(route.steps[0].leftovers[TOKEN], 0);
}

#[test]
fn incomplete_route_keeps_points_from_earlier_funded_batches() {
    let (mut catalog, mut req) = fixture(false);
    req.max_upgrades = 0;
    let mut locked = catalog.mastery_guild_tasks["task"].clone();
    locked.id = "other".into();
    locked.goal.as_mut().unwrap()["Data"]["Recipe"] = json!("test:Unavailable");
    catalog
        .mastery_guild_tasks
        .insert(locked.id.clone(), locked);
    let result = solve(catalog, &req);
    assert!(result.fastest.is_none());
    assert!(
        result
            .rejected
            .iter()
            .any(|reason| reason.contains("earned 1 of 2 additional points toward Apprentice")),
        "{:?}",
        result.rejected
    );
}
