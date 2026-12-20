use mi2_data::profile::{AfkSchedule, PlayerProfile, RanchingEnclosureAssignment};
use mi2_data::{
    CostBundle, CurrencyQty, FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog,
    GrainMillRecipe, ItemQty, RanchingAnimal, RanchingEnclosure,
};
use mi2_sim::passive::{
    PassiveDemand, PassiveTrialOutcome, partition_passive_slots, simulate_passive_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

const GP: &str = "MelvorBase:GoldPieces";
const TOKEN: &str = "Test:Token";
fn item(id: &str) -> ItemQty {
    ItemQty {
        item_id: id.into(),
        quantity: 1,
    }
}
fn fee(id: &str, quantity: i64) -> CurrencyQty {
    CurrencyQty {
        currency_id: id.into(),
        quantity,
    }
}
fn costs() -> CostBundle {
    CostBundle {
        items: vec![item("Seed")],
        currencies: vec![fee(GP, 2), fee(GP, 3), fee(TOKEN, 1)],
    }
}
fn profile(gold: i64) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    p.owned_pool.set_currency(GP, gold);
    p.owned_pool.set_currency(TOKEN, 10);
    p.owned_pool.set_bank_quantity("Seed", 10);
    p
}
fn run(c: &GameCatalog, p: &PlayerProfile, demands: &[PassiveDemand]) -> PassiveTrialOutcome {
    let plan = partition_passive_slots(c, p, demands, &AfkSchedule::Continuous, false);
    simulate_passive_trial(c, p, &plan, &mut Xoshiro256PlusPlus::seed_from_u64(42))
}
#[test]
fn mill_stops_before_an_unfunded_tick() {
    let mut c = GameCatalog::default();
    c.grain_mill_recipes.insert(
        "Flour".into(),
        GrainMillRecipe {
            id: "Flour".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 1.,
            product: item("Flour"),
            ingredients: costs(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let demand = PassiveDemand::grain_mill("Flour", 3).with_assume_infinite_inputs(false);
    let out = run(&c, &profile(9), std::slice::from_ref(&demand));
    assert_eq!(out.products["Flour"], 1);
    assert_eq!(out.ingredients_consumed["Seed"], 1);
    assert_eq!(out.direct_gp_cost, 5);
    assert_eq!(out.currencies_consumed[TOKEN], 1);
    assert!((out.passive_wall_hours - 5. / 60.).abs() < 1e-8);
    let mut legacy = profile(9);
    legacy.owned_pool.currencies.remove(GP);
    legacy.owned_pool.set_currency("MelvorBase:GP", 9);
    let old = run(&c, &legacy, std::slice::from_ref(&demand));
    assert_eq!(old.products, out.products);
    assert_eq!(old.currencies_consumed, out.currencies_consumed);
    let mut p = profile(10);
    p.owned_pool.set_currency(TOKEN, 0);
    let blocked = run(&c, &p, &[demand]);
    assert!(
        blocked.products.is_empty()
            && blocked.currencies_consumed.is_empty()
            && blocked.ingredients_consumed.is_empty()
    );
    assert_eq!(blocked.passive_wall_hours, 0.);
}

fn ranch(p: &mut PlayerProfile) -> GameCatalog {
    let mut c = GameCatalog::default();
    c.ranching_animals.insert(
        "Pig".into(),
        RanchingAnimal {
            id: "Pig".into(),
            display_name: "Pig".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 1.,
            purchase_costs: costs(),
            base_variant_interval: 0.,
            lifespan_interval: 360_000_000.,
            product_interval: 3_600_000.,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                quantity: 2,
                ..item("Meat")
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "Pen".into(),
        RanchingEnclosure {
            id: "Pen".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["Pig".into()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for land in ["A", "B"] {
        p.ranching.unlocked_lands.insert(land.into());
        p.ranching.enclosures.insert(
            land.into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pen".into(),
                ..Default::default()
            },
        );
    }
    c
}

#[test]
fn purchases_share_funds_across_lands_and_estimates_ignore_balances() {
    let mut p = profile(9);
    let c = ranch(&mut p);
    let demand = PassiveDemand::ranching("Pig", None, 0)
        .with_duration_hours(1.1)
        .with_slot_override(2);
    let finite = demand.clone().with_assume_infinite_inputs(false);
    let out = run(&c, &p, std::slice::from_ref(&finite));
    assert_eq!(out.products["Meat"], 1);
    assert_eq!(out.direct_gp_cost, 5);
    assert_eq!(out.ingredients_consumed["Seed"], 1);
    p.owned_pool.set_currency(GP, 0);
    let blocked = run(&c, &p, &[finite]);
    assert!(
        blocked.products.is_empty()
            && blocked.ingredients_consumed.is_empty()
            && blocked.xp_by_skill.is_empty()
    );
    let estimate = run(&c, &p, &[demand]);
    // Two animals at 96% happiness, rounded down after pooling.
    assert_eq!(estimate.products["Meat"], 3);
    assert_eq!(estimate.direct_gp_cost, 10);
}

#[test]
fn repairs_cannot_reuse_purchase_funds() {
    let mut p = profile(5);
    let mut c = ranch(&mut p);
    c.ranching_enclosures.get_mut("Pen").unwrap().costs = CostBundle {
        items: vec![item("Wood")],
        currencies: vec![fee(GP, 1)],
    };
    p.owned_pool.set_bank_quantity("Wood", 10);
    let demand = PassiveDemand::ranching("Pig", None, 0)
        .with_slot_override(1)
        .with_duration_hours(26.)
        .with_assume_infinite_inputs(false);
    let blocked = run(&c, &p, std::slice::from_ref(&demand));
    assert_eq!(blocked.direct_gp_cost, 5);
    assert!(!blocked.ingredients_consumed.contains_key("Wood"));
    p.owned_pool.set_currency(GP, 6);
    let paid = run(&c, &p, &[demand]);
    assert_eq!(paid.direct_gp_cost, 6);
    assert_eq!(paid.ingredients_consumed["Wood"], 1);
}

#[test]
fn farming_reserves_planting_cost_before_automation() {
    let mut c = GameCatalog::default();
    let mut p = profile(12);
    p.owned_pool.set_bank_quantity("Wine", 10);
    c.farming_categories.insert(
        "MelvorBase:Allotments".into(),
        FarmingCategory {
            id: "MelvorBase:Allotments".to_string(),
            display_name: "Allotments".to_string(),
            icon: String::new(),
            disease_value_adjuster: 3.0,
            pest_value_adjuster: 3.0,
            can_water: true,
            can_compost: true,
            attracts_disease: true,
            attracts_pests: true,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let category = "MelvorBase:Allotments";
    p.farming.unlocked_plots.insert("Plot".into());
    c.farming_plots.insert(
        "Plot".into(),
        FarmingPlot {
            id: "Plot".into(),
            display_name: "Plot".into(),
            category: category.into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "Crop".into(),
        FarmingRecipe {
            id: "Crop".into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: category.into(),
            base_experience: 1.,
            base_interval: 3_600_000.,
            product: item("Crop"),
            ingredients: costs(),
            disease_value_adjuster: -3.,
            pest_value_adjuster: -3.,
            automation_costs: CostBundle {
                items: vec![item("Wine")],
                currencies: vec![fee(GP, 2)],
            },
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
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
        },
    );
    let demand = PassiveDemand::farming("Crop", 3)
        .with_water(false)
        .with_automated(true)
        .with_assume_infinite_inputs(false);
    let out = run(&c, &p, &[demand]);
    assert_eq!(out.products["Crop"], 2);
    assert_eq!(out.ingredients_consumed["Seed"], 2);
    assert_eq!(out.automation_items_consumed["Wine"], 1);
    assert_eq!(out.direct_gp_cost, 12);
}
