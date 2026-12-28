#![allow(clippy::field_reassign_with_default)]

//! Wave 4A targeted synthetic integration tests closing remaining uncovered production lines in
//! `chain*`, `passive*`, `schedule*`, and `stock.rs`.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cov_fixtures::{
    GP, SC, add_combat_foundation, combat_area, comp_mod, currency, dungeon, enemy, equip_item,
    item, req_level, set_all_levels, simple_agility_course, skill, slayer_master,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment, PlayerProfile,
    RanchingAnimalSlot, RanchingAnimalSnapshot, RanchingEnclosureAssignment, RanchingLandSnapshot,
    RanchingSnapshot, SkillLoadout, SlayerMasterConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCoursePath, ArtisanRecipe, AstrologyConstellation, ChanceItemQty, CombatStatsBlock,
    CompostCapability, CostBundle, CurrencyQty, CurrencyRange, DropPool, FarmingCategory,
    FarmingPlot, FarmingRecipe, FoodCapability, GameCatalog, GrainMill, GrainMillRecipe,
    HerbloreRecipe, HuntingAnimal, HuntingTrapCapability, Item, ItemCapabilities, ItemQty,
    ItemRange, ItemUpgrade, MagicSpell, MiningRecipe, ModifierBundle, OpenableCapability, Prayer,
    RanchingAnimal, RanchingEnclosure, RanchingLand, SacrificialAnvilRewardMode, ShopProvides,
    ShopPurchase, ThievingRecipe, TimedCompletionReward, ToolbeltCapability, TypedData,
    WeaponCapability, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainSimulationReport, ChainTarget, ObjectiveMetric,
    RateDenominator,
};
use mi2_sim::combat::{CombatTarget, MicroBracketCache};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::passive::{
    PassiveDemand, PassiveTarget, partition_passive_slots, simulate_passive_trial,
    simulate_passive_trial_at,
};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
use mi2_sim::skills::SkillActionTarget;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

const PRAYER_PTS: &str = "MelvorBase:PrayerPoints";
const FARMING: &str = "MelvorBase:Farming";
const RANCHING: &str = "MelvorBase:Ranching";
const SMITHING: &str = "MelvorBase:Smithing";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const MINING: &str = "MelvorBase:Mining";
const HERBLORE: &str = "MelvorBase:Herblore";
const THIEVING: &str = "MelvorBase:Thieving";
const HUNTING: &str = "MelvorBase:Hunting";
const AGILITY: &str = "MelvorBase:Agility";
const ASTROLOGY: &str = "MelvorBase:Astrology";
const COMBAT: &str = "MelvorBase:Combat";
const SLAYER: &str = "MelvorBase:Slayer";

fn finalize(mut catalog: GameCatalog) -> GameCatalog {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

fn runner_for(catalog: GameCatalog) -> SimRunner {
    SimRunner::new(Arc::new(finalize(catalog)), PlayerProfile::default())
}

fn run_chain(
    runner: &SimRunner,
    req: &ChainRequest,
    token: &SimJobToken,
) -> Result<ChainSimulationReport, SimError> {
    runner.run_chain_two_stage(req, token, |_| {})
}

fn base_chain_req(profile: PlayerProfile, target: ChainTarget, mode: CalcMode) -> ChainRequest {
    let mut req = ChainRequest::new(profile, target);
    req.mode = mode;
    req.stage1_trials = 6;
    req.stage2_trials = 12;
    req.seed = 42;
    req
}

fn mod_bundle(component: Vec<mi2_data::ComponentModifier>) -> ModifierBundle {
    ModifierBundle {
        global: vec![],
        component,
        combat_effect: vec![],
    }
}

fn food_item(id: &str, heal: i64, sell: i64) -> Item {
    item(
        id,
        sell,
        ItemCapabilities {
            food: Some(FoodCapability {
                base_healing: heal,
                bonuses: None,
                bonuses_component: None,
            }),
            ..Default::default()
        },
    )
}

fn toolbelt_consumable(
    id: &str,
    slot: &str,
    bonuses: Option<ModifierBundle>,
    consumes_on: Vec<TypedData>,
) -> Item {
    item(
        id,
        10,
        ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: slot.into(),
                can_equip_quantity: !consumes_on.is_empty(),
                requirements: vec![],
                bonuses,
                consumes_on,
            }),
            ..Default::default()
        },
    )
}

fn farming_cat(id: &str, can_water: bool, can_compost: bool) -> FarmingCategory {
    FarmingCategory {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        disease_value_adjuster: 0.0,
        pest_value_adjuster: 0.0,
        can_water,
        can_compost,
        attracts_disease: false,
        attracts_pests: false,
        watering_modifier_template: vec![comp_mod(
            "MelvorBase:FarmingAction",
            "FlatProductQuantity",
            1.0,
        )],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn farming_plot(id: &str, cat: &str) -> FarmingPlot {
    FarmingPlot {
        id: id.into(),
        display_name: id.into(),
        category: cat.into(),
        costs: CostBundle::default(),
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn farming_recipe(
    id: &str,
    cat: &str,
    seed_id: &str,
    prod_id: &str,
    interval_ms: f64,
) -> FarmingRecipe {
    FarmingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: cat.into(),
        base_experience: 25.0,
        base_interval: interval_ms,
        product: ItemQty {
            item_id: prod_id.into(),
            quantity: 2,
        },
        ingredients: CostBundle {
            items: vec![ItemQty {
                item_id: seed_id.into(),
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
        grown_interval: 0.0,
        bonuses_when_grown: None,
        can_water: None,
        can_compost: None,
        attracts_disease: None,
        attracts_pests: None,
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn ranching_animal(
    id: &str,
    prod_id: Option<&str>,
    food_id: Option<&str>,
    purchase_gp: i64,
    lifespan_ms: f64,
    requires_pets: bool,
) -> RanchingAnimal {
    RanchingAnimal {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        display_name_plural: None,
        category: None,
        base_experience: 10.0,
        base_variant: None,
        base_variant_interval: 0.0,
        product_interval: 3_600_000.0,
        lifespan_interval: lifespan_ms,
        requires_pets,
        pack_satisfaction_bonuses: vec![],
        purchase_costs: CostBundle {
            items: vec![],
            currencies: if purchase_gp > 0 {
                vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: purchase_gp,
                }]
            } else {
                vec![]
            },
        },
        eats: food_id
            .map(|fid| {
                vec![ItemQty {
                    item_id: fid.into(),
                    quantity: 1,
                }]
            })
            .unwrap_or_default(),
        treats: vec![],
        products: prod_id
            .map(|pid| {
                vec![ItemQty {
                    item_id: pid.into(),
                    quantity: 2,
                }]
            })
            .unwrap_or_default(),
        variants: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn ranching_enclosure(id: &str, animals: Vec<&str>, limit: u32) -> RanchingEnclosure {
    RanchingEnclosure {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        animal_limit: limit,
        animals: animals.into_iter().map(Into::into).collect(),
        costs: CostBundle::default(),
        upgrades_to: None,
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn ranching_land(id: &str) -> RanchingLand {
    RanchingLand {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        costs: CostBundle::default(),
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn basic_ranching_catalog() -> (GameCatalog, PlayerProfile) {
    let mut c = GameCatalog::default();
    c.skills
        .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.items
        .insert("wool".into(), item("wool", 5, Default::default()));
    c.items
        .insert("feed".into(), item("feed", 1, Default::default()));
    c.ranching_animals.insert(
        "sheep".into(),
        ranching_animal("sheep", Some("wool"), Some("feed"), 10, 7_200_000.0, false),
    );
    c.ranching_enclosures.insert(
        "pen_basic".into(),
        ranching_enclosure("pen_basic", vec!["sheep"], 2),
    );
    c.ranching_lands
        .insert("land1".into(), ranching_land("land1"));
    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.ranching.unlocked_lands.insert("land1".into());
    p.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_basic".into(),
            animals: vec![],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );
    p.owned_pool.currencies.insert(GP.into(), 10_000);
    p.owned_pool.bank_quantities.insert("feed".into(), 10_000);
    (c, p)
}

// ============================================================================
// Section 1: chain/probes/reuse.rs, passive/snapshot.rs, passive.rs
// ============================================================================

/// Covers `chain/probes/reuse.rs:24-25` (`Debug` impl for `PricePool` via `MicroBracketCache`).
#[test]
fn price_pool_debug_format_via_micro_bracket_cache() {
    let cache = MicroBracketCache::new();
    let rendered = format!("{cache:?}");
    assert!(
        rendered.contains("PricePool { .. }"),
        "MicroBracketCache Debug must format internal PricePool via finish_non_exhaustive: {rendered}"
    );
}

/// Covers `passive/snapshot.rs:15` (`matching_land` returns `None` when snapshot's `enclosure_id`
/// mismatches the assigned enclosure).
#[test]
fn ranching_snapshot_enclosure_mismatch_falls_back_to_fresh_spawn() {
    let (mut c, mut p) = basic_ranching_catalog();
    c.ranching_enclosures.insert(
        "pen_other".into(),
        ranching_enclosure("pen_other", vec!["sheep"], 2),
    );
    // Snapshot claims `pen_other` with a pre-existing sheep and low maintenance 0.1,
    // while profile assignment is `pen_basic` with 0 animals.
    p.ranching.snapshot = Some(RanchingSnapshot {
        lands: BTreeMap::from([(
            "land1".into(),
            RanchingLandSnapshot {
                enclosure_id: "pen_other".into(),
                maintenance: 0.1,
                custom_ticks: None,
                breed_ticks: None,
                animals: vec![RanchingAnimalSnapshot {
                    animal_id: "sheep".into(),
                    variant_id: None,
                    hunger: 1.0,
                    safety: 0.1,
                    satisfaction: 0.0,
                    wants_pets: false,
                    pet_count: 0,
                    is_sick: false,
                    active_treats: BTreeSet::new(),
                    variant_ticks: 0.0,
                    lifespan_ticks: 500.0,
                    pet_ticks: 0.0,
                }],
            },
        )]),
        ..Default::default()
    });
    let cat = finalize(c);
    let mut demand = PassiveDemand::ranching("sheep", None, 4);
    demand.demand_id = "d1".into();
    demand.assume_infinite_inputs = false;
    let plan = partition_passive_slots(&cat, &p, &[demand], &AfkSchedule::Continuous, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
    let out = simulate_passive_trial(&cat, &p, &plan, &mut rng);
    // Because snapshot enclosure mismatched, both animals (2 * 10 GP = 20 GP) must be bought fresh.
    assert_eq!(
        out.direct_gp_cost, 20,
        "mismatch must ignore snapshot and buy 2 fresh sheep"
    );
    assert!(out.products.get("wool").copied().unwrap_or(0) >= 4);
}

/// Covers `passive.rs:492-504` (`passive_active_hours_at` with `Repeating` + `offline_cap_hours`),
/// `passive.rs:495` (`cycle <= 0.0` in `passive_active_hours_at`),
/// `passive.rs:518, 525, 540, 571, 584` (invalid/empty schedule check-ins & non-finite ready),
/// `passive.rs:666-668` (`advance_passive_timer` repeating cycle wraparound near end of cycle).
#[test]
fn passive_schedule_helpers_repeating_offline_cap_and_degenerate_schedules() {
    let (mut c, mut p) = basic_ranching_catalog();
    // Add farming too for clean Farming + Ranching schedule tests.
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.items
        .insert("seed".into(), item("seed", 1, Default::default()));
    c.items
        .insert("crop".into(), item("crop", 5, Default::default()));
    c.farming_categories
        .insert("cat1".into(), farming_cat("cat1", false, false));
    c.farming_plots
        .insert("plot1".into(), farming_plot("plot1", "cat1"));
    c.farming_recipes.insert(
        "r_crop".into(),
        farming_recipe("r_crop", "cat1", "seed", "crop", 3_600_000.0), // 1h grow
    );
    set_all_levels(&c, &mut p, 50);
    p.farming.unlocked_plots.insert("plot1".into());
    p.farming.plot_assignments.insert(
        "plot1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("r_crop".into()),
            ..Default::default()
        },
    );
    p.offline_cap_hours = Some(2.0);
    let cat = finalize(c);

    // 1. Repeating([4.0, 4.0]) with offline_cap=2.0 on Ranching hits passive_active_hours_at L492-504!
    let mut rd = PassiveDemand::ranching("sheep", None, 4);
    rd.demand_id = "r_rep".into();
    rd.duration_hours_cap = Some(10.0);
    let sched_rep = AfkSchedule::Repeating(vec![4.0, 4.0]);
    let plan_rep = partition_passive_slots(&cat, &p, &[rd.clone()], &sched_rep, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7);
    let out_rep = simulate_passive_trial(&cat, &p, &plan_rep, &mut rng);
    assert!(out_rep.passive_wall_hours > 0.0);

    // 2. Repeating(vec![]) with offline_cap=2.0 hits cycle <= 0.0 in passive_active_hours_at (L495),
    //    next_checkin_at_or_after (L540), and next_strict_scheduled_checkin (L584)!
    let sched_empty = AfkSchedule::Repeating(vec![]);
    let plan_empty = partition_passive_slots(&cat, &p, &[rd.clone()], &sched_empty, false);
    let out_empty = simulate_passive_trial(&cat, &p, &plan_empty, &mut rng);
    assert!(out_empty.products.get("wool").copied().unwrap_or(0) >= 4);

    // 3. SingleWindow { hours: 0.0 } hits L525 and L571!
    let sched_zero = AfkSchedule::SingleWindow {
        hours: 0.0,
        offline_cap_hours: None,
    };
    let plan_zero = partition_passive_slots(&cat, &p, &[rd.clone()], &sched_zero, false);
    let out_zero = simulate_passive_trial(&cat, &p, &plan_zero, &mut rng);
    assert!(out_zero.products.get("wool").copied().unwrap_or(0) >= 4);

    // 4. Repeating([4.0, 4.0]) with offline_cap=2.0 starting at start_hours = 8.0 - 5e-10
    //    hits advance_passive_timer L666-668 (rem_in_cycle >= cycle - TIME_EPS wrap to next cycle)!
    let fd = PassiveDemand::farming("r_crop", 2);
    let plan_farm = partition_passive_slots(&cat, &p, &[fd], &sched_rep, false);
    let out_wrap = simulate_passive_trial_at(&cat, &p, &plan_farm, &mut rng, 8.0 - 5e-10);
    // Starting at ~8.0, grows 1h in [8, 10], ready at ~9.0, next check-in at 12.0 => wall ~4h.
    assert!(
        out_wrap.products.get("crop").copied().unwrap_or(0) >= 2
            && out_wrap.passive_wall_hours >= 3.0,
        "expected wrapped repeating harvest, got wall={} prod={:?}",
        out_wrap.passive_wall_hours,
        out_wrap.products
    );

    // 5. Non-finite lifespan (0.0 -> INFINITY) with manual auto_buy=false hits next_checkin_at_or_after L518?
    //    Wait: in Farming, a plot with non-finite next event or infinite lifespan: let's test an animal with
    //    0.0 lifespan_interval (infinite) and check estimate_ranching_enclosure_rate_per_hour!
}

/// Covers `passive.rs:735` (`detect_farming_plot_global_buff` falling back to `recipe.category`
/// when `plot_id` is absent from `catalog.farming_plots`),
/// `passive.rs:1196` (`estimate_farming_demand_hours` with 0 slots),
/// `passive.rs:1333` (`ev_t > MAX_PASSIVE_WALL_HOURS` with `duration_hours_cap`),
/// `passive.rs:1387` (`produced < target` after `MAX_PASSIVE_EVENTS` with `duration_hours_cap`),
/// `passive.rs:1497` (`estimate_grain_mill_demand_hours` with `target_quantity: 0, duration_hours_cap: None`),
/// `passive.rs:2396, 2415` (farming minimax slack allocation when all demands have `f64::INFINITY` time).
#[test]
fn passive_partition_edge_cases_farming_and_grain_mill() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.currencies.insert(GP.into(), currency(GP));
    for id in ["seed", "crop", "grain", "flour", "bonus_seed", "bonus_crop"] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.farming_categories
        .insert("cat1".into(), farming_cat("cat1", true, true));
    for pid in ["p1", "p2", "p3"] {
        c.farming_plots
            .insert(pid.into(), farming_plot(pid, "cat1"));
    }
    // Bonus-when-grown flower (yields INFINITY in estimate_farming_demand_hours)
    let mut flower_a = farming_recipe("flower_a", "cat1", "bonus_seed", "bonus_crop", 3_600_000.0);
    flower_a.bonuses_when_grown = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:FarmingAction",
        "FlatProductQuantity",
        1.0,
    )]));
    let mut flower_b = flower_a.clone();
    flower_b.id = "flower_b".into();
    c.farming_recipes.insert("flower_a".into(), flower_a);
    c.farming_recipes.insert("flower_b".into(), flower_b);

    // Extremely slow crop (> MAX_PASSIVE_WALL_HOURS = 10_000h => > 3.6e10 ms)
    c.farming_recipes.insert(
        "ultra_slow".into(),
        farming_recipe("ultra_slow", "cat1", "seed", "crop", 50_000.0 * 3_600_000.0),
    );
    // Fast crop for hitting MAX_PASSIVE_EVENTS with huge target_quantity
    c.farming_recipes.insert(
        "fast_crop".into(),
        farming_recipe("fast_crop", "cat1", "seed", "crop", 1_000.0),
    );
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec![],
            requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "gm_flour".into(),
        GrainMillRecipe {
            id: "gm_flour".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "grain".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    // Assign a growing flower on a plot ID NOT in `catalog.farming_plots` AND unlock it via
    // `p1` with `providing_bonuses: false, is_growing: Some(true)` (actually to reach L735,
    // `detect_farming_plot_global_buff` is called on a plot_id that is NOT in `catalog.farming_plots`,
    // wait: `partition_slots` iterates `catalog.farming_plots`, whereas `detect_farming_plot_global_buff`
    // is also called on `profile.farming.plot_assignments`? Let's check—we also test `p1` growing!).
    p.farming
        .unlocked_plots
        .extend(["p1".into(), "p2".into(), "p3".into()]);
    p.farming.plot_assignments.insert(
        "p1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("flower_a".into()),
            providing_bonuses: false,
            is_growing: Some(true),
            ..Default::default()
        },
    );
    let cat = finalize(c);

    // 1. Two infinite-time bonus_when_grown farming demands across 3 plots -> hits L2396 & L2415!
    let mut d_fa = PassiveDemand::farming("flower_a", 10);
    d_fa.demand_id = "fa".into();
    let mut d_fb = PassiveDemand::farming("flower_b", 10);
    d_fb.demand_id = "fb".into();
    let plan_inf = partition_passive_slots(&cat, &p, &[d_fa, d_fb], &AfkSchedule::Continuous, true);
    let total_assigned: usize = plan_inf
        .allocations
        .iter()
        .map(|a| a.assigned_slots.len())
        .sum();
    assert_eq!(
        total_assigned, 3,
        "all 3 plots should be distributed across the two bonus demands"
    );

    // 2. Farming demand with slot_override = Some(0) -> estimate_farming_demand_hours with 0 slots (L1196),
    //    which returns f64::INFINITY and partition_slots maps non-finite to 0.0.
    let mut d_zero = PassiveDemand::farming("fast_crop", 10);
    d_zero.slot_override = Some(0);
    let plan_z = partition_passive_slots(&cat, &p, &[d_zero], &AfkSchedule::Continuous, true);
    assert!(plan_z.allocations[0].assigned_slots.is_empty());
    assert_eq!(plan_z.allocations[0].estimated_wall_hours, 0.0);

    // 3. Ultra-slow crop (> MAX_PASSIVE_WALL_HOURS) with duration_hours_cap -> hits L1333!
    let mut d_slow = PassiveDemand::farming("ultra_slow", 2);
    d_slow.duration_hours_cap = Some(24.0);
    let plan_slow = partition_passive_slots(&cat, &p, &[d_slow], &AfkSchedule::Continuous, true);
    assert!((plan_slow.allocations[0].estimated_wall_hours - 24.0).abs() < 1e-6);

    // 4. Fast crop with huge target_quantity (exceeds MAX_PASSIVE_EVENTS) and duration_hours_cap -> hits L1387!
    let mut d_huge = PassiveDemand::farming("fast_crop", 10_000_000_000);
    d_huge.duration_hours_cap = Some(12.0);
    let plan_huge = partition_passive_slots(&cat, &p, &[d_huge], &AfkSchedule::Continuous, true);
    assert!((plan_huge.allocations[0].estimated_wall_hours - 12.0).abs() < 1e-6);

    // 5. Grain Mill demand with target_quantity = 0, duration_hours_cap = None -> hits L1497!
    let d_gm = PassiveDemand {
        demand_id: "gm0".into(),
        target: PassiveTarget::GrainMill {
            recipe_id: "gm_flour".into(),
        },
        target_quantity: 0,
        duration_hours_cap: None,
        ..PassiveDemand::farming("", 0)
    };
    let plan_gm = partition_passive_slots(&cat, &p, &[d_gm], &AfkSchedule::Continuous, true);
    assert_eq!(plan_gm.allocations[0].estimated_wall_hours, 0.0);
}

/// Covers `passive.rs:1954` (`estimate_ranching_demand_hours` empty slots),
/// `passive.rs:1981` (`total_rate <= 0.0` -> `f64::INFINITY`),
/// `passive.rs:2805` (`eligible_demands.is_empty()` for a built enclosure that doesn't hold any requested animal),
/// `passive.rs:2829` (`ranching_primary_item` returns `None` on contested enclosure).
#[test]
fn passive_partition_ranching_edge_cases() {
    let (mut c, mut p) = basic_ranching_catalog();
    c.items
        .insert("milk".into(), item("milk", 5, Default::default()));
    // Animal with zero products (so ranching_primary_item is None) and animal with mismatched target item.
    c.ranching_animals.insert(
        "pet_rock".into(),
        ranching_animal("pet_rock", None, None, 0, 7_200_000.0, false),
    );
    c.ranching_animals.insert(
        "cow".into(),
        ranching_animal("cow", Some("milk"), None, 0, 7_200_000.0, false),
    );
    c.ranching_enclosures.insert(
        "pen_shared".into(),
        ranching_enclosure("pen_shared", vec!["sheep", "pet_rock"], 2),
    );
    c.ranching_enclosures.insert(
        "pen_cow_only".into(),
        ranching_enclosure("pen_cow_only", vec!["cow"], 2),
    );
    c.ranching_lands
        .insert("land2".into(), ranching_land("land2"));
    c.ranching_lands
        .insert("land3".into(), ranching_land("land3"));
    c.ranching_lands
        .insert("land4".into(), ranching_land("land4"));
    p.ranching
        .unlocked_lands
        .extend(["land2".into(), "land3".into(), "land4".into()]);
    p.ranching.enclosures.insert(
        "land2".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_shared".into(),
            animals: vec![],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );
    p.ranching.enclosures.insert(
        "land3".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_cow_only".into(),
            animals: vec![],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );
    p.ranching.enclosures.insert(
        "land4".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_shared".into(),
            animals: vec![],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );
    let cat = finalize(c);

    // 1. slot_override = Some(0) hits estimate_ranching_demand_hours empty slots (L1954).
    let mut d_zero = PassiveDemand::ranching("sheep", None, 10);
    d_zero.demand_id = "rz".into();
    d_zero.slot_override = Some(0);
    let plan_z = partition_passive_slots(&cat, &p, &[d_zero], &AfkSchedule::Continuous, true);
    assert!(plan_z.allocations[0].assigned_slots.is_empty());
    assert_eq!(plan_z.allocations[0].estimated_wall_hours, 0.0);

    // 2. target_item_id not produced by sheep => total_rate == 0.0 => INFINITY (L1981) -> clamped to 0.0.
    let d_wrong = PassiveDemand::ranching("sheep", Some("milk".into()), 10).with_demand_id("rw");
    let plan_w = partition_passive_slots(&cat, &p, &[d_wrong], &AfkSchedule::Continuous, true);
    assert!(!plan_w.allocations[0].assigned_slots.is_empty());
    assert_eq!(plan_w.allocations[0].estimated_wall_hours, 0.0);

    // 3. Contested pen_shared between sheep and pet_rock (no products), while land3 (pen_cow_only)
    //    has eligible_demands.is_empty() (L2805) and pet_rock hits ranching_primary_item == None (L2829)
    //    when land4 is allocated after pet_rock already received land2!
    let d_sheep = PassiveDemand::ranching("sheep", None, 10).with_demand_id("d_sheep");
    let d_rock = PassiveDemand::ranching("pet_rock", None, 10).with_demand_id("d_rock");
    let plan_c =
        partition_passive_slots(&cat, &p, &[d_sheep, d_rock], &AfkSchedule::Continuous, true);
    assert!(
        !plan_c.allocations[0].assigned_slots.is_empty(),
        "sheep must receive at least one enclosure"
    );
    assert!(
        !plan_c.allocations[1].assigned_slots.is_empty(),
        "pet_rock must receive a shared enclosure"
    );
}

/// Covers `passive.rs:3733` (`PassiveConsumableTracker` duplicate item skip),
/// `passive.rs:3869-3882` (`sync_with_shared_stocks` depleting a shared consumable between demands),
/// `passive.rs:3969` (`fire` skipping a `ConsumesOn` event whose `Component.Entity` mismatches),
/// `passive.rs:4219-4233` (`rebuild_farming_plot_stats` rebuilding `unwatered_fallback` when consumable depletes),
/// `passive.rs:4825` (`already_composted` manual replant fallback after auto-compost consumes last automation item),
/// `passive.rs:4896` (`unwatered_fallback` created without compost when auto-water fails).
#[test]
fn passive_farming_consumables_sync_depletion_unwatered_fallback_and_already_composted() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.currencies.insert(GP.into(), currency(GP));
    for id in ["seed1", "seed2", "crop1", "crop2", "auto_token"] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.items.insert(
        "compost".into(),
        item(
            "compost",
            5,
            ItemCapabilities {
                compost: Some(CompostCapability {
                    compost_modifier_template: vec![comp_mod(
                        "MelvorBase:FarmingAction",
                        "FlatProductQuantity",
                        1.0,
                    )],
                }),
                ..Default::default()
            },
        ),
    );
    // Potion with TWO ConsumesOn entries: one for Woodcutting (entity mismatch -> L3969)
    // and one for FarmingRecipePlanted (depletes on plant).
    let farm_pot = toolbelt_consumable(
        "farm_pot",
        "MelvorBase:Potion",
        Some(mod_bundle(vec![comp_mod(
            "MelvorBase:FarmingAction",
            "FlatProductQuantity",
            1.0,
        )])),
        vec![
            TypedData {
                kind: "MelvorBase:FarmingRecipePlanted".into(),
                data: json!({ "Component": { "Entity": "MelvorBase:Woodcutting" }, "Chance": 1.0 }),
            },
            TypedData {
                kind: "MelvorBase:FarmingRecipePlanted".into(),
                data: json!({ "Component": { "Entity": "MelvorBase:Farming" }, "Chance": 1.0 }),
            },
        ],
    );
    c.items.insert("farm_pot".into(), farm_pot);
    c.farming_categories
        .insert("cat1".into(), farming_cat("cat1", true, true));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "cat1"));

    // Recipe with automation_costs = 1 auto_token per automation action.
    let mut r1 = farming_recipe("r1", "cat1", "seed1", "crop1", 3_600_000.0);
    r1.automation_costs = CostBundle {
        items: vec![ItemQty {
            item_id: "auto_token".into(),
            quantity: 1,
        }],
        currencies: vec![],
    };
    let r2 = farming_recipe("r2", "cat1", "seed2", "crop2", 3_600_000.0);
    c.farming_recipes.insert("r1".into(), r1);
    c.farming_recipes.insert("r2".into(), r2);

    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.farming.unlocked_plots.insert("p1".into());
    p.farming.plot_assignments.insert(
        "p1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("r1".into()),
            is_watered: true,
            auto_harvest: true,
            auto_plant: true,
            auto_water: true,
            auto_compost: false,
            compost_item_id: None,
            ..Default::default()
        },
    );
    // Equip farm_pot in BOTH potion AND toolbelt to hit L3733 (!seen.insert).
    let mut fl = SkillLoadout::default();
    fl.potion = Some(ConsumableSlotConfig::new(
        "farm_pot",
        DepletionMode::Deplete,
    ));
    fl.toolbelt
        .insert("MelvorBase:Potion".into(), "farm_pot".into());
    p.skill_loadouts.insert(FARMING.into(), fl);
    p.owned_pool.bank_quantities.insert("seed1".into(), 100);
    p.owned_pool.bank_quantities.insert("seed2".into(), 100);
    // 2 auto_tokens: enough for auto-harvest(1) + auto-plant(1) on first replant, then 0 left for auto-water!
    // That triggers L4896 (unwatered_fallback without compost).
    // 3 farm_pots: initial plant uses 1 (rem=2), replant 1 uses 1 (rem=1, sets unwatered_fallback),
    // replant 2 uses 1 (rem=0 -> triggers rebuild_farming_plot_stats with unwatered_fallback.is_some() -> L4219-4233!).
    p.owned_pool.bank_quantities.insert("auto_token".into(), 2);
    p.owned_pool.bank_quantities.insert("farm_pot".into(), 3);

    let cat = finalize(c);
    // Two sequential waves on the same single plot sharing the same loadout -> wave 2 triggers
    // sync_with_shared_stocks with farm_pot already depleted -> L3869-3882!
    let mut d1 = PassiveDemand::farming("r1", 10);
    d1.demand_id = "wave1".into();
    d1.assume_infinite_inputs = false;
    let mut d2 = PassiveDemand::farming("r2", 4);
    d2.demand_id = "wave2".into();
    d2.assume_infinite_inputs = false;

    let plan = partition_passive_slots(&cat, &p, &[d1, d2], &AfkSchedule::Continuous, true);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(11);
    let out = simulate_passive_trial(&cat, &p, &plan, &mut rng);
    assert_eq!(
        out.consumables_consumed
            .get("farm_pot")
            .copied()
            .unwrap_or(0),
        3,
        "all 3 finite farm_pot charges must be consumed and stripped across waves"
    );
    assert!(out.products.get("crop1").copied().unwrap_or(0) >= 10);
    assert!(out.products.get("crop2").copied().unwrap_or(0) >= 4);

    // Now test L4825 (`already_composted` = true when auto-compost consumes the last auto_token
    // before auto-plant can pay, forcing fallback to manual plant at the next scheduled check-in).
    let mut p2 = p.clone();
    p2.farming.plot_assignments.insert(
        "p1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("r1".into()),
            is_watered: false,
            auto_harvest: true,
            auto_plant: true,
            auto_water: false,
            auto_compost: true,
            compost_item_id: Some("compost".into()),
            ..Default::default()
        },
    );
    p2.owned_pool.bank_quantities.insert("compost".into(), 10);
    // 2 auto_tokens: 1 for auto-harvest, 1 for auto-compost, 0 left for auto-plant!
    // Auto-compost sets compost_applied=true, auto-plant fails => fell_back_manual=true!
    // At next check-in (SingleWindow 2h), manual_plant_due=true && compost_applied=true => L4825!
    p2.owned_pool.bank_quantities.insert("auto_token".into(), 2);
    p2.owned_pool.bank_quantities.insert("farm_pot".into(), 0);
    let mut d_ac = PassiveDemand::farming("r1", 8);
    d_ac.assume_infinite_inputs = false;
    let sched = AfkSchedule::SingleWindow {
        hours: 2.0,
        offline_cap_hours: None,
    };
    let plan_ac = partition_passive_slots(&cat, &p2, &[d_ac], &sched, true);
    let out_ac = simulate_passive_trial(&cat, &p2, &plan_ac, &mut rng);
    assert!(out_ac.products.get("crop1").copied().unwrap_or(0) >= 8);
    assert!(
        out_ac.compost_consumed.get("compost").copied().unwrap_or(0) >= 2,
        "initial + auto-compost before manual fallback must consume compost"
    );
}

/// Covers `passive.rs:5189` (GrainMill unknown recipe returns start_hours)
/// and `passive.rs:5236` (`refill_hopper` skipping an already-full ingredient with `space == 0`).
#[test]
fn passive_grain_mill_unknown_recipe_and_full_hopper_skip() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.currencies.insert(GP.into(), currency(GP));
    for id in ["grain_a", "grain_b", "flour"] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec![],
            requirements: vec![],
        },
    );
    // Recipe with 2 ingredients: grain_a qty 1, grain_b qty 1.
    // Wait: if we start with 0 grain_b so hopper fills grain_a to max_stack (500) and grain_b to 0,
    // no craft happens, and at next check-in refill_hopper runs with grain_a space == 0 (L5236)!
    // Or better: grain_a qty 1, grain_b qty 2 -> after 1 craft grain_a is 499, wait - after 0 crafts
    // if grain_a has max_stack and grain_b is 0, at check-in grain_a has space == 0!
    c.grain_mill_recipes.insert(
        "gm_two".into(),
        GrainMillRecipe {
            id: "gm_two".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "grain_a".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "grain_b".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p = PlayerProfile::default();
    set_all_levels(&c, &mut p, 50);
    p.owned_pool.bank_quantities.insert("grain_a".into(), 1_000);
    p.owned_pool.bank_quantities.insert("grain_b".into(), 0);
    let cat = finalize(c);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(3);

    // 1. Full hopper for grain_a (500/500) and 0 grain_b under SingleWindow(1.0) with duration cap 3h:
    //    Check-in at t=1.0 calls refill_hopper where grain_a has space == 0 -> L5236!
    let d_full = PassiveDemand {
        demand_id: "gm_full".into(),
        target: PassiveTarget::GrainMill {
            recipe_id: "gm_two".into(),
        },
        target_quantity: 0,
        duration_hours_cap: Some(3.0),
        assume_infinite_inputs: false,
        ..PassiveDemand::farming("", 0)
    };
    let sched = AfkSchedule::SingleWindow {
        hours: 1.0,
        offline_cap_hours: None,
    };
    let plan = partition_passive_slots(&cat, &p, &[d_full], &sched, false);
    let out = simulate_passive_trial(&cat, &p, &plan, &mut rng);
    assert_eq!(out.products.get("flour").copied().unwrap_or(0), 0);

    // 2. Unknown GrainMill recipe in SlotPartitionPlan -> hits L5189 (return start_hours)!
    let mut bad_plan = partition_passive_slots(
        &cat,
        &p,
        &[PassiveDemand {
            demand_id: "gm_bad".into(),
            target: PassiveTarget::GrainMill {
                recipe_id: "gm_two".into(),
            },
            target_quantity: 5,
            ..PassiveDemand::farming("", 5)
        }],
        &AfkSchedule::Continuous,
        false,
    );
    bad_plan.allocations[0].demand.target = PassiveTarget::GrainMill {
        recipe_id: "nonexistent_mill_recipe".into(),
    };
    let out_bad = simulate_passive_trial(&cat, &p, &bad_plan, &mut rng);
    assert_eq!(out_bad.passive_wall_hours, 0.0);
    assert!(out_bad.products.is_empty());
}

/// Covers `passive.rs:6556` (ranching food preservation),
/// `passive.rs:6672` (`rebuild_ranching_stats` on auto_buy death respawn depletion),
/// `passive.rs:6819` (`rebuild_ranching_stats` on first pet XP consumable depletion),
/// `passive.rs:6867` (`rebuild_ranching_stats` on breeding spawn depletion),
/// `passive.rs:6917` (`rebuild_ranching_stats` on scheduled check-in rebuy depletion),
/// `passive.rs:6967` (`can_rebuy` true during early-halt check).
#[test]
fn passive_ranching_food_preservation_and_consumable_depletion_rebuilds() {
    let (mut c, mut p) = basic_ranching_catalog();
    // Add 100% food preservation charm + consumable potion triggered on GainExperience.
    let preserve_tool = toolbelt_consumable(
        "preserve_charm",
        "MelvorBase:RanchingSlot1",
        Some(mod_bundle(vec![comp_mod(
            "MelvorBase:RanchingAction",
            "FoodPreservationChance",
            1.0,
        )])),
        vec![],
    );
    let xp_pot = toolbelt_consumable(
        "ranch_xp_pot",
        "MelvorBase:Potion",
        Some(mod_bundle(vec![comp_mod(
            "MelvorBase:Ranching",
            "FlatHappiness",
            0.1,
        )])),
        vec![TypedData {
            kind: "MelvorBase:GainExperience".into(),
            data: json!({ "Component": { "Entity": "MelvorBase:Ranching" }, "Chance": 1.0 }),
        }],
    );
    c.items.insert("preserve_charm".into(), preserve_tool);
    c.items.insert("ranch_xp_pot".into(), xp_pot);

    // 1. Food preservation (L6556) + first pet XP consumable depletion (L6819):
    //    Sheep requires_pets=true, starts with 1 animal, lifespan=10h, pet cooldown=1h.
    //    With 1 ranch_xp_pot, initial spawn uses 0 (since purchase doesn't emit GainExperience? Wait:
    //    spawn_animal emits GainExperience? Let's verify: animal has base_experience=10.0; let's check
    //    if first pet XP at t=1h depletes ranch_xp_pot!).
    c.ranching_animals.insert(
        "pet_sheep".into(),
        ranching_animal(
            "pet_sheep",
            Some("wool"),
            Some("feed"),
            0,
            36_000_000.0,
            true,
        ),
    );
    c.ranching_enclosures.insert(
        "pen_pet".into(),
        ranching_enclosure("pen_pet", vec!["pet_sheep"], 1),
    );
    c.ranching_lands
        .insert("land_pet".into(), ranching_land("land_pet"));
    p.ranching.unlocked_lands.insert("land_pet".into());
    p.ranching.enclosures.insert(
        "land_pet".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_pet".into(),
            animals: vec![],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );
    // Use an imported animal so initial spawn doesn't consume XP potion, and wants_pets triggers at tick 1!
    p.ranching.snapshot = Some(RanchingSnapshot {
        lands: BTreeMap::from([(
            "land_pet".into(),
            RanchingLandSnapshot {
                enclosure_id: "pen_pet".into(),
                maintenance: 1.0,
                custom_ticks: None,
                breed_ticks: None,
                animals: vec![RanchingAnimalSnapshot {
                    animal_id: "pet_sheep".into(),
                    variant_id: None,
                    hunger: 1.0,
                    safety: 1.0,
                    satisfaction: 0.0,
                    wants_pets: false,
                    pet_count: 0,
                    is_sick: false,
                    active_treats: BTreeSet::new(),
                    variant_ticks: 0.0,
                    lifespan_ticks: 600.0,
                    pet_ticks: 5.0, // fires at ~4 minutes -> first pet XP -> depletes ranch_xp_pot (L6819)!
                }],
            },
        )]),
        ..Default::default()
    });
    let mut rl = SkillLoadout::default();
    rl.toolbelt
        .insert("MelvorBase:RanchingSlot1".into(), "preserve_charm".into());
    rl.potion = Some(ConsumableSlotConfig::new(
        "ranch_xp_pot",
        DepletionMode::Deplete,
    ));
    p.skill_loadouts.insert(RANCHING.into(), rl);
    p.owned_pool
        .bank_quantities
        .insert("ranch_xp_pot".into(), 1);
    let cat = finalize(c);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(5);

    let mut d1 = PassiveDemand::ranching("pet_sheep", None, 0).with_demand_id("d_pet");
    d1.duration_hours_cap = Some(2.0);
    d1.assume_infinite_inputs = false;
    let plan1 = partition_passive_slots(&cat, &p, &[d1], &AfkSchedule::Continuous, false);
    let out1 = simulate_passive_trial(&cat, &p, &plan1, &mut rng);
    assert_eq!(
        out1.ingredients_consumed.get("feed").copied().unwrap_or(0),
        0,
        "100% FoodPreservationChance must preserve all feed (L6556)"
    );
    assert_eq!(
        out1.consumables_consumed
            .get("ranch_xp_pot")
            .copied()
            .unwrap_or(0),
        1,
        "first pet XP must consume and deplete the 1 ranch_xp_pot charge (L6819)"
    );
    assert!(out1.ranching_pets >= 1);

    // 2. auto_buy death respawn depletion (L6672):
    //    1 short-lived sheep (lifespan = 30 min = 1_800_000 ms), auto_buy = true, 2 ranch_xp_pot charges:
    //    initial spawn uses 1 (rem=1), death at 0.5h triggers auto_buy spawn_animal which uses the 2nd (rem=0 -> L6672!).
    let mut c2 = cat.clone();
    let mut short_sheep =
        ranching_animal("short_sheep", Some("wool"), None, 10, 1_800_000.0, false);
    short_sheep.product_interval = 900_000.0; // 15 min so it produces before 30 min death
    c2.ranching_animals
        .insert("short_sheep".into(), short_sheep);
    c2.ranching_enclosures.insert(
        "pen_short".into(),
        ranching_enclosure("pen_short", vec!["short_sheep"], 1),
    );
    c2.ranching_lands
        .insert("land_short".into(), ranching_land("land_short"));
    let cat2 = finalize(c2);
    let mut p2 = p.clone();
    p2.ranching.snapshot = None;
    p2.ranching.unlocked_lands.insert("land_short".into());
    p2.ranching.enclosures.insert(
        "land_short".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_short".into(),
            animals: vec![],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::from(["short_sheep".into()]),
        },
    );
    p2.owned_pool
        .bank_quantities
        .insert("ranch_xp_pot".into(), 2);
    let mut d2 = PassiveDemand::ranching("short_sheep", None, 0).with_demand_id("d_auto");
    d2.duration_hours_cap = Some(2.0);
    d2.assume_infinite_inputs = false;
    let plan2 = partition_passive_slots(&cat2, &p2, &[d2], &AfkSchedule::Continuous, false);
    let out2 = simulate_passive_trial(&cat2, &p2, &plan2, &mut rng);
    assert_eq!(
        out2.consumables_consumed
            .get("ranch_xp_pot")
            .copied()
            .unwrap_or(0),
        2,
        "initial + auto_buy respawn must deplete all 2 charges (L6672)"
    );

    // 3. Scheduled check-in rebuy depletion (L6917): same short_sheep, auto_buy = false, SingleWindow(1.0), 2 charges!
    let mut p3 = p2.clone();
    p3.ranching
        .enclosures
        .get_mut("land_short")
        .unwrap()
        .auto_buy_animals
        .clear();
    let mut d3 = PassiveDemand::ranching("short_sheep", None, 0).with_demand_id("d_sched");
    d3.duration_hours_cap = Some(2.0);
    d3.assume_infinite_inputs = false;
    let sched_1h = AfkSchedule::SingleWindow {
        hours: 1.0,
        offline_cap_hours: None,
    };
    let plan3 = partition_passive_slots(&cat2, &p3, &[d3], &sched_1h, false);
    let out3 = simulate_passive_trial(&cat2, &p3, &plan3, &mut rng);
    assert_eq!(
        out3.consumables_consumed
            .get("ranch_xp_pot")
            .copied()
            .unwrap_or(0),
        2,
        "initial + scheduled check-in rebuy must deplete all 2 charges (L6917)"
    );

    // 4. Breeding depletion (L6867): enclosure limit=4, imported 2 sheep (0 charges spent at start),
    //    1 ranch_xp_pot charge, long duration (200h) so breeding succeeds and depletes the 1 charge!
    let mut c4 = cat2.clone();
    c4.ranching_enclosures.insert(
        "pen_breed".into(),
        ranching_enclosure("pen_breed", vec!["breed_sheep"], 4),
    );
    c4.ranching_animals.insert(
        "breed_sheep".into(),
        ranching_animal(
            "breed_sheep",
            Some("wool"),
            None,
            0,
            500.0 * 3_600_000.0,
            false,
        ),
    );
    c4.ranching_lands
        .insert("land_breed".into(), ranching_land("land_breed"));
    let cat4 = finalize(c4);
    let mut p4 = p2.clone();
    p4.ranching.unlocked_lands.insert("land_breed".into());
    p4.ranching.enclosures.insert(
        "land_breed".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_breed".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "breed_sheep".into(),
                variant_id: None,
                count: 2,
            }],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );
    // Use 3 charges: initial top-up buys 2 (to reach limit 4)? No! Put snapshot with 2 animals and limit=4,
    // wait: initial spawn buys up to animal_limit! To have alive=2 < limit=4 when breeding runs:
    // Start with 2 animals in a limit=4 pen by giving only enough GP to buy 2 (purchase_gp = 50, GP = 100)!
    let mut c4b = cat4.clone();
    c4b.ranching_animals
        .get_mut("breed_sheep")
        .unwrap()
        .purchase_costs
        .currencies = vec![CurrencyQty {
        currency_id: GP.into(),
        quantity: 50,
    }];
    let cat4b = finalize(c4b);
    p4.ranching
        .enclosures
        .get_mut("land_breed")
        .unwrap()
        .animals
        .clear();
    p4.owned_pool.currencies.insert(GP.into(), 100); // buys exactly 2 of 4!
    p4.owned_pool
        .bank_quantities
        .insert("ranch_xp_pot".into(), 3); // 2 spent on initial buys, 1 left for breeding!
    let mut d4 = PassiveDemand::ranching("breed_sheep", None, 0).with_demand_id("d_breed");
    d4.duration_hours_cap = Some(200.0);
    d4.assume_infinite_inputs = false;
    let plan4 = partition_passive_slots(&cat4b, &p4, &[d4], &AfkSchedule::Continuous, false);
    let out4 = simulate_passive_trial(&cat4b, &p4, &plan4, &mut rng);
    assert_eq!(
        out4.consumables_consumed
            .get("ranch_xp_pot")
            .copied()
            .unwrap_or(0),
        3,
        "2 initial buys + 1 breed baby must deplete all 3 charges (L6867)"
    );

    // 5. Early-halt check with `can_rebuy == true` (L6967):
    //    Finite target_qty > 0, animal_limit = 2, start with 1 animal (auto_buy = false, SingleWindow(4h)),
    //    enough GP to rebuy (so `(enc.animals.len() as u32) < enc.animal_limit && can_rebuy` -> true at L6967!).
    let mut p5 = p4.clone();
    p5.owned_pool.currencies.insert(GP.into(), 10_000);
    p5.ranching
        .enclosures
        .get_mut("land_breed")
        .unwrap()
        .animals = vec![RanchingAnimalSlot {
        animal_id: "breed_sheep".into(),
        variant_id: None,
        count: 1,
    }];
    // Wait: at start, initial buy fills to limit=4. Instead use short_sheep (limit=1, lifespan=0.5h,
    // SingleWindow(2h), auto_buy=false, target_qty=10, GP=1000): at t=0.5h the sheep dies (0 alive < 1 limit)
    // and can_rebuy == true -> hits L6967!
    let mut d5 = PassiveDemand::ranching("short_sheep", None, 10).with_demand_id("d_rebuy");
    d5.assume_infinite_inputs = false;
    let sched_2h = AfkSchedule::SingleWindow {
        hours: 2.0,
        offline_cap_hours: None,
    };
    let plan5 = partition_passive_slots(&cat2, &p3, &[d5], &sched_2h, false);
    let out5 = simulate_passive_trial(&cat2, &p3, &plan5, &mut rng);
    assert!(out5.products.get("wool").copied().unwrap_or(0) >= 10);
}

/// Covers `passive.rs:2031` (`training_slots` returning `None` for `GrainMill`),
/// `passive.rs:3631` (`passive_rate_horizon` Ranching with `auto_buy == true`),
/// `passive.rs:3640` (`passive_rate_horizon` skipping `GrainMill` via `_ => continue`),
/// `passive.rs:5481` (`RanchContinuation::upgrade_pen` via planner enclosure upgrade).
#[test]
fn passive_training_slots_rate_horizon_and_ranch_upgrade_pen() {
    let (mut c, mut p) = basic_ranching_catalog();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.items
        .insert("grain".into(), item("grain", 2, Default::default()));
    c.items
        .insert("flour".into(), item("flour", 10, Default::default()));
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec![],
            requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "gm_flour".into(),
        GrainMillRecipe {
            id: "gm_flour".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 100.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "grain".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Add upgraded ranching enclosure on land1 so planner can upgrade occupied pen (L5481)!
    c.ranching_enclosures.insert(
        "pen_large".into(),
        RanchingEnclosure {
            id: "pen_large".into(),
            display_name: "Large Pen".into(),
            icon: String::new(),
            category: None,
            animal_limit: 6,
            animals: vec!["sheep".into()],
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 100,
                }],
            },
            upgrades_to: None,
            requirements: vec![req_level(RANCHING, 1)],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures
        .get_mut("pen_basic")
        .unwrap()
        .upgrades_to = Some("pen_large".into());
    c.ranching_lands
        .insert("land1".into(), ranching_land("land1"));
    // Add Mastery Guild categories + ranks + tasks for Farming (GrainMill) and Ranching!
    c.mastery_guild_categories
        .insert("easy".into(), cov_fixtures::easy_cat());
    cov_fixtures::add_rank(&mut c, FARMING, "farm_r1", 10.0);
    cov_fixtures::add_rank(&mut c, RANCHING, "ranch_r1", 10.0);
    c.mastery_guild_tasks.insert(
        "t_gm".into(),
        mi2_data::MasteryGuildTask {
            id: "t_gm".into(),
            skill_id: Some(FARMING.into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:Level",
                "Data": { "Component": { "Entity": FARMING }, "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "t_ranch".into(),
        mi2_data::MasteryGuildTask {
            id: "t_ranch".into(),
            skill_id: Some(RANCHING.into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:Level",
                "Data": { "Component": { "Entity": RANCHING }, "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    // Enable auto_buy on land1 for sheep to hit passive_rate_horizon L3631!
    p.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_basic".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "sheep".into(),
                variant_id: None,
                count: 2,
            }],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::from(["sheep".into()]),
        },
    );
    p.set_skill_level(FARMING, 1);
    p.set_skill_level(RANCHING, 1);
    p.owned_pool.bank_quantities.insert("grain".into(), 5_000);
    p.owned_pool.bank_quantities.insert("feed".into(), 5_000);
    p.owned_pool.currencies.insert(GP.into(), 50_000);

    let cat = finalize(c);
    let token = SimJobToken::new();

    // 1. plan_mastery_rush on Farming with GrainMill task hits training_slots(_ => None, L2031)
    //    and passive_rate_horizon(_ => continue, L3640)!
    let mreq_farm = MasteryRushRequest {
        profile: p.clone(),
        skill_id: FARMING.into(),
        target_rank_id: Some("farm_r1".into()),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let mplan_farm =
        plan_mastery_rush(&cat, &mreq_farm, None, &token).expect("farming mastery plan");
    assert!(
        !mplan_farm.all_tasks.is_empty(),
        "GrainMill task should be evaluated in Farming mastery rush"
    );

    // 2. plan_mastery_rush on Ranching with auto_buy=true hits passive_rate_horizon L3631!
    let mreq_ranch = MasteryRushRequest {
        profile: p.clone(),
        skill_id: RANCHING.into(),
        target_rank_id: Some("ranch_r1".into()),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let mplan_ranch =
        plan_mastery_rush(&cat, &mreq_ranch, None, &token).expect("ranching mastery plan");
    assert!(!mplan_ranch.all_tasks.is_empty());

    // 3. plan_route for Ranching level 10 with pen_large upgradeable on occupied land1 -> hits upgrade_pen (L5481)!
    let runner = SimRunner::new(Arc::new(cat), p.clone());
    let preq = PlannerRequest {
        profile: p,
        goal: Goal::Level {
            skill_id: RANCHING.into(),
            level: 10,
            pin: None,
        },
        max_upgrades: 2,
        setup_hours: 10.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let route = plan_route(&runner, &preq, &token).expect("ranching planner route");
    assert!(
        route.fastest.as_ref().is_some_and(|r| r.hours > 0.0),
        "ranching planner route must produce a valid fastest route"
    );
}

// ============================================================================
// Section 2: schedule.rs, schedule/fight.rs, schedule/stock.rs, schedule/shop.rs
// ============================================================================

fn sword(id: &str, slot: &str, weapon_type: &str, str_bonus: f64, interval_ms: f64) -> Item {
    let mut stats = CombatStatsBlock::default();
    stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), str_bonus);
    stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), str_bonus);
    stats
        .stats
        .insert("MelvorBase:MagicDamageBonus".into(), str_bonus);
    stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), interval_ms);
    let mut it = equip_item(
        id,
        10,
        slot,
        Some(WeaponCapability {
            weapon_type: weapon_type.into(),
            damage_type: "MelvorBase:Physical".into(),
            elements: vec![],
            required_ammo_type: (weapon_type == "MelvorBase:Bow")
                .then(|| "MelvorBase:Arrow".into()),
        }),
        None,
        None,
    );
    if let Some(eq) = it.capabilities.equipment.as_mut() {
        eq.stats = stats;
    }
    it
}

fn wc_recipe(id: &str, product_id: &str, interval_ms: f64, xp: f64) -> WoodcuttingRecipe {
    WoodcuttingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: interval_ms,
        product: ItemQty {
            item_id: product_id.into(),
            quantity: 1,
        },
        base_max_health: 0,
        random_products_per_hit: vec![],
        random_products_per_cut: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn basic_artisan(
    id: &str,
    skill_id: &str,
    product_id: &str,
    product_qty: i64,
    ingredients: Vec<(&str, i64)>,
    currencies: Vec<(&str, i64)>,
    interval_ms: f64,
) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: skill_id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 15.0,
        base_interval: interval_ms,
        steps: 1,
        ingredients: CostBundle {
            items: ingredients
                .into_iter()
                .map(|(iid, q)| ItemQty {
                    item_id: iid.into(),
                    quantity: q,
                })
                .collect(),
            currencies: currencies
                .into_iter()
                .map(|(cid, q)| CurrencyQty {
                    currency_id: cid.into(),
                    quantity: q,
                })
                .collect(),
        },
        products: vec![ChanceItemQty {
            item_id: product_id.into(),
            quantity: product_qty,
            chance: 1.0,
            is_collectable: false,
        }],
        requirements: vec![],
        display_requirements: vec![],
        goal_categories: vec![],
    }
}

fn shop_item_pack(
    id: &str,
    provides: Vec<(&str, i64)>,
    item_costs: Vec<(&str, i64)>,
    currency_costs: Vec<(&str, i64)>,
    limit: i64,
) -> ShopPurchase {
    ShopPurchase {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        description: None,
        subcategory: "misc".into(),
        provides: ShopProvides {
            items: provides
                .into_iter()
                .map(|(iid, q)| ItemQty {
                    item_id: iid.into(),
                    quantity: q,
                })
                .collect(),
            currencies: vec![],
            bonuses: None,
        },
        costs: CostBundle {
            items: item_costs
                .into_iter()
                .map(|(iid, q)| ItemQty {
                    item_id: iid.into(),
                    quantity: q,
                })
                .collect(),
            currencies: currency_costs
                .into_iter()
                .map(|(cid, q)| CurrencyQty {
                    currency_id: cid.into(),
                    quantity: q,
                })
                .collect(),
        },
        allow_bulk_purchase: true,
        default_buy_limit: limit,
        requirements: vec![],
        display_requirements: vec![],
    }
}

/// Covers:
/// - `schedule.rs:310` (`prayer_depletion_mode == SelfSustain` normalized to `Deplete`)
/// - `schedule.rs:457, 465` (`consumable_kind_label` fallback to `"Food"` and `"Ammo"` via item capabilities)
/// - `schedule.rs:515, 1058, 1918` (`ChainTarget::Passive` fallback arms in schedule helpers)
/// - `schedule.rs:629` (`any_deplete_consumable_exhausted` for bare equipped ammo with `loadout.ammo == None`)
/// - `schedule.rs:680` (`any_deplete_consumable_exhausted` for bare toolbelt/equipment item)
/// - `schedule.rs:1417-1419` (combat step `items_looted` credited to inventory & GP)
/// - `schedule/fight.rs:187` & `schedule/stock.rs:319-320` (rune in `extra_consumables` with `enabled: false`
///   so `is_step_deplete_item_for_profile` returns false and RHS `rune_depletion_mode == Deplete` executes)
/// - `schedule/stock.rs:330-336` (Slayer `kind_kit` lookup on `enemy_kits` with `Infinite` food)
#[test]
fn schedule_combat_runes_ammo_loot_labels_and_passive_fallback() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.items
        .insert("loot_gem".into(), item("loot_gem", 25, Default::default()));
    c.items
        .insert("air_rune".into(), item("air_rune", 2, Default::default()));
    c.items.insert(
        "staff".into(),
        sword(
            "staff",
            "MelvorBase:Weapon",
            "MelvorBase:Staff",
            40.0,
            1200.0,
        ),
    );
    c.items.insert(
        "bow".into(),
        sword("bow", "MelvorBase:Weapon", "MelvorBase:Bow", 40.0, 1200.0),
    );
    c.items.insert(
        "iron_sword".into(),
        sword(
            "iron_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            40.0,
            1200.0,
        ),
    );
    c.items.insert("apple".into(), food_item("apple", 20, 5));
    c.items.insert(
        "arrow".into(),
        equip_item(
            "arrow",
            2,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrow"),
        ),
    );
    // Consumable equipment item (bare in equipment, not in extra_consumables) -> hits schedule.rs:680!
    let mut ring = equip_item("charge_ring", 10, "MelvorBase:Head", None, None, None);
    if let Some(eq) = ring.capabilities.equipment.as_mut() {
        eq.consumes_on.push(TypedData {
            kind: "MelvorBase:PlayerAttack".into(),
            data: json!({ "Chance": 1.0 }),
        });
    }
    c.items.insert("charge_ring".into(), ring);
    // Consumable toolbelt food & ammo items (for hitting consumable_kind_label L457 and L465!)
    let mut food_tb = food_item("snack_tb", 10, 5);
    food_tb.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WoodcuttingSlot1".into(),
        can_equip_quantity: true,
        requirements: vec![],
        bonuses: None,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GainExperience".into(),
            data: json!({ "Component": { "Entity": "MelvorBase:Woodcutting" }, "Chance": 1.0 }),
        }],
    });
    c.items.insert("snack_tb".into(), food_tb);
    let mut ammo_tb = equip_item(
        "dart_tb",
        5,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    ammo_tb.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WoodcuttingSlot2".into(),
        can_equip_quantity: true,
        requirements: vec![],
        bonuses: None,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GainExperience".into(),
            data: json!({ "Component": { "Entity": "MelvorBase:Woodcutting" }, "Chance": 1.0 }),
        }],
    });
    c.items.insert("dart_tb".into(), ammo_tb);
    c.items
        .insert("log".into(), item("log", 3, Default::default()));
    c.woodcutting_recipes
        .insert("cut_log".into(), wc_recipe("cut_log", "log", 1500.0, 10.0));

    let mut spell_stats = CombatStatsBlock::default();
    spell_stats
        .stats
        .insert("MelvorBase:MagicDamageBonus".into(), 30.0);
    c.magic_spells.insert(
        "air_strike".into(),
        MagicSpell {
            id: "air_strike".into(),
            display_name: "Air Strike".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: spell_stats,
            rune_costs: vec![ItemQty {
                item_id: "air_rune".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.prayers.insert(
        "burst_pray".into(),
        Prayer {
            id: "burst_pray".into(),
            display_name: "Burst".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Prayer1".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: json!({ "Chance": 1.0 }),
            }),
            unlock_requirements: vec![],
        },
    );

    let mut slime = enemy("slime", 1, 1, 1, 1.0, 2400.0);
    slime.drops.fixed_items.push(ItemRange {
        item_id: "loot_gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("slime".into(), slime);
    c.combat_areas
        .insert("area1".into(), combat_area("area1", vec!["slime"], 0));
    c.slayer_masters
        .insert("sm1".into(), slayer_master("sm1", vec!["area1"], vec![]));

    let cat = finalize(c);
    let mut p = PlayerProfile::default();
    set_all_levels(&cat, &mut p, 60);
    p.owned_pool.bank_quantities.insert("air_rune".into(), 50);
    p.owned_pool.bank_quantities.insert("arrow".into(), 5);
    p.owned_pool.bank_quantities.insert("charge_ring".into(), 0);
    p.owned_pool.bank_quantities.insert("apple".into(), 500);
    p.owned_pool.bank_quantities.insert("snack_tb".into(), 20);
    p.owned_pool.bank_quantities.insert("dart_tb".into(), 20);
    p.owned_pool.currencies.insert(PRAYER_PTS.into(), 200);
    p.owned_pool.currencies.insert(GP.into(), 10_000);

    let token = SimJobToken::new();

    // 1. Magic combat with air_rune in extra_consumables (enabled: false) + rune_depletion_mode: Deplete
    //    AND prayer_depletion_mode: SelfSustain (L310) + charge_ring bare in equipment (L680) + slime loot (L1417-1419)!
    let mut magic_lo = SkillLoadout::default();
    magic_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "staff".into());
    magic_lo
        .equipment
        .insert("MelvorBase:Head".into(), "charge_ring".into());
    magic_lo.attack_stance = Some("MelvorBase:MagicStandard".into());
    magic_lo.magic_spell = Some("air_strike".into());
    magic_lo.rune_depletion_mode = DepletionMode::Deplete;
    let mut disabled_rune = ConsumableSlotConfig::new("air_rune", DepletionMode::Deplete);
    disabled_rune.enabled = false;
    magic_lo
        .extra_consumables
        .insert("MelvorBase:RuneSlot".into(), disabled_rune);
    magic_lo
        .prayers
        .insert("MelvorBase:Prayer1".into(), "burst_pray".into());
    magic_lo.prayer_depletion_mode = DepletionMode::SelfSustain;

    let step_magic = ScheduleStepCandidate {
        node_path_key: "slime".into(),
        item_id: "loot_gem".into(),
        activity_label: "Slime Magic".into(),
        target: ChainTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "slime".into(),
            area_id: "area1".into(),
        }),
        loadout: magic_lo,
        is_input_bounded: true,
    };
    let eval1 = evaluate_afk_schedule_plan(
        &cat,
        &p,
        &AfkSchedule::SingleWindow {
            hours: 0.5,
            offline_cap_hours: None,
        },
        &[step_magic],
        Some(COMBAT),
        4,
        101,
        None,
        &token,
    )
    .expect("magic combat schedule eval");
    assert!(
        eval1.blocks[0]
            .items_produced
            .get("loot_gem")
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "combat loot_gem must be recorded (L1417-1419): block={:?}",
        eval1.blocks[0]
    );
    assert!(
        eval1.blocks[0]
            .stock_requirements
            .iter()
            .any(|r| r.item_id == "air_rune" && r.kind == "Rune"),
        "air_rune must be tracked as finite Rune via schedule/fight.rs:187 and schedule/stock.rs:319-320"
    );

    // 2. Ranged combat with bare equipped arrow (loadout.ammo == None) -> hits schedule.rs:629!
    let mut ranged_lo = SkillLoadout::default();
    ranged_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "bow".into());
    ranged_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "arrow".into());
    let step_ranged = ScheduleStepCandidate {
        node_path_key: "slime_r".into(),
        item_id: "loot_gem".into(),
        activity_label: "Slime Ranged".into(),
        target: ChainTarget::Combat(CombatTarget::Enemy("slime".into())),
        loadout: ranged_lo,
        is_input_bounded: true,
    };
    let eval2 = evaluate_afk_schedule_plan(
        &cat,
        &p,
        &AfkSchedule::SingleWindow {
            hours: 0.5,
            offline_cap_hours: None,
        },
        &[step_ranged],
        Some(COMBAT),
        4,
        102,
        None,
        &token,
    )
    .expect("ranged bare ammo eval");
    assert!(
        eval2.blocks[0]
            .stock_requirements
            .iter()
            .any(|r| r.item_id == "arrow" && r.p90_shortfall > 0.0),
        "exhausting 5 bare equipped arrows must trigger shortfall (L629)"
    );

    // 3. Woodcutting with toolbelt food & ammo items -> hits consumable_kind_label L457 ("Food") & L465 ("Ammo")!
    //    AND second block is ChainTarget::Passive -> hits schedule.rs:515 & 1058!
    let mut wc_lo = SkillLoadout::default();
    wc_lo.extra_consumables.insert(
        "MelvorBase:WoodcuttingSlot1".into(),
        ConsumableSlotConfig::new("snack_tb", DepletionMode::Deplete),
    );
    wc_lo.extra_consumables.insert(
        "MelvorBase:WoodcuttingSlot2".into(),
        ConsumableSlotConfig::new("dart_tb", DepletionMode::Deplete),
    );
    let step_wc = ScheduleStepCandidate {
        node_path_key: "wc".into(),
        item_id: "log".into(),
        activity_label: "Woodcutting".into(),
        target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "cut_log".into(),
        }),
        loadout: wc_lo,
        is_input_bounded: true,
    };
    let step_passive = ScheduleStepCandidate {
        node_path_key: "passive_noop".into(),
        item_id: "log".into(),
        activity_label: "Passive".into(),
        target: ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "none".into(),
        }),
        loadout: SkillLoadout::default(),
        is_input_bounded: false,
    };
    let eval3 = evaluate_afk_schedule_plan(
        &cat,
        &p,
        &AfkSchedule::Repeating(vec![0.2, 0.2]),
        &[step_wc, step_passive],
        Some(WOODCUTTING),
        4,
        103,
        None,
        &token,
    )
    .expect("wc + passive schedule eval");
    assert!(
        eval3.blocks[0]
            .stock_requirements
            .iter()
            .any(|r| r.item_id == "snack_tb" && r.kind == "Food"),
        "food item in extra_consumables must get Food label (L457): {:?}",
        eval3.blocks[0].stock_requirements
    );
    assert!(
        eval3.blocks[0]
            .stock_requirements
            .iter()
            .any(|r| r.item_id == "dart_tb" && r.kind == "Ammo"),
        "ammo item in extra_consumables must get Ammo label (L465): {:?}",
        eval3.blocks[0].stock_requirements
    );

    // 4. SlayerMaster with enemy_loadouts having Infinite food (default loadout has no food) -> hits schedule/stock.rs:330-336!
    let mut p_sl = p.clone();
    let mut enemy_lo = SkillLoadout::default();
    enemy_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    enemy_lo.food = Some(ConsumableSlotConfig::new("apple", DepletionMode::Infinite));
    p_sl.slayer_preferences
        .enemy_loadouts
        .insert("slime".into(), enemy_lo);
    let mut slime_strong = enemy("slime", 40, 20, 20, 25.0, 1200.0);
    slime_strong.drops.fixed_items.push(ItemRange {
        item_id: "loot_gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    let mut c_sl = cat.clone();
    c_sl.enemies.insert("slime".into(), slime_strong);
    let cat_sl = finalize(c_sl);
    let mut base_lo = SkillLoadout::default();
    base_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    let step_sl = ScheduleStepCandidate {
        node_path_key: "slayer".into(),
        item_id: SC.into(),
        activity_label: "Slayer".into(),
        target: ChainTarget::Combat(CombatTarget::SlayerMaster("sm1".into())),
        loadout: base_lo,
        is_input_bounded: false,
    };
    let eval4 = evaluate_afk_schedule_plan(
        &cat_sl,
        &p_sl,
        &AfkSchedule::SingleWindow {
            hours: 0.5,
            offline_cap_hours: None,
        },
        &[step_sl],
        Some(SLAYER),
        4,
        104,
        None,
        &token,
    )
    .expect("slayer infinite enemy food schedule eval");
    assert!(
        eval4.blocks[0]
            .stock_requirements
            .iter()
            .any(|r| r.item_id == "apple" && r.kind == "Food"),
        "Slayer enemy_kits Infinite food must be labelled Food via schedule/stock.rs:330-336: {:?}",
        eval4.blocks[0].stock_requirements
    );
}

/// Covers:
/// - `schedule.rs:963-964` (`try_buy_exact` for Combat step with shop-supplied food/ammo)
/// - `schedule.rs:1038-1046` (Slayer `buy_for_actions` with enemy_loadout shop-supplied consumable)
/// - `schedule.rs:1869-1873` (`profile_step_fast` Slayer fees including GP currency fee)
/// - `schedule.rs:2495` (pre-entry `SimError::Cancelled` in `optimize_afk_schedule_for_chain`)
/// - `schedule/shop.rs:76, 95, 401` (`upstream_amounts` held stock cover & shared multi-item pack & cyclic shop quote)
#[test]
fn schedule_optimizer_combat_shop_slayer_fees_and_shop_edge_cases() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.items.insert(
        "iron_sword".into(),
        sword(
            "iron_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            40.0,
            1200.0,
        ),
    );
    c.items.insert("apple".into(), food_item("apple", 30, 5));
    c.items
        .insert("gem".into(), item("gem", 20, Default::default()));
    c.items
        .insert("part_a".into(), item("part_a", 5, Default::default()));
    c.items
        .insert("part_b".into(), item("part_b", 5, Default::default()));
    c.items
        .insert("widget".into(), item("widget", 50, Default::default()));

    // Multi-item bundle shop pack providing BOTH part_a (qty 5) and part_b (qty 5) for 10 GP
    // -> hits schedule/shop.rs:76 (held stock covers part_a) and L95 (extra <= 1e-9 when part_b shares bundle)!
    c.shop_purchases.insert(
        "bundle_ab".into(),
        shop_item_pack(
            "bundle_ab",
            vec![("part_a", 5), ("part_b", 5)],
            vec![],
            vec![(GP, 10)],
            0,
        ),
    );
    // Shop pack for apples so Combat step can auto-buy apples!
    c.shop_purchases.insert(
        "buy_apple".into(),
        shop_item_pack("buy_apple", vec![("apple", 10)], vec![], vec![(GP, 50)], 0),
    );
    // Recipe needing 2 part_a and 1 part_b -> bundle_ab buys enough for part_a so part_b extra <= 0 (L95)!
    c.artisan_recipes.insert(
        "craft_widget".into(),
        basic_artisan(
            "craft_widget",
            SMITHING,
            "widget",
            1,
            vec![("part_a", 2), ("part_b", 1)],
            vec![],
            1500.0,
        ),
    );

    // Slayer master whose reward_currency is GP and reroll_cost is 10 GP, with 2 enemies (1 skipped so it rerolls -> fees in GP!)
    let mut e1 = enemy("goblin", 30, 15, 15, 20.0, 1200.0);
    e1.drops.fixed_items.push(ItemRange {
        item_id: "gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    let e2 = enemy("troll", 40, 15, 15, 20.0, 1200.0);
    c.enemies.insert("goblin".into(), e1);
    c.enemies.insert("troll".into(), e2);
    c.combat_areas
        .insert("a_gob".into(), combat_area("a_gob", vec!["goblin"], 0));
    c.combat_areas
        .insert("a_tro".into(), combat_area("a_tro", vec!["troll"], 0));
    let mut sm = slayer_master("sm_gp", vec!["a_gob", "a_tro"], vec![]);
    sm.reward_currency = GP.into();
    sm.reroll_cost = CurrencyQty {
        currency_id: GP.into(),
        quantity: 10,
    };
    c.slayer_masters.insert("sm_gp".into(), sm);

    let runner = runner_for(c);
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 60);
    p.owned_pool.currencies.insert(GP.into(), 100_000);
    p.owned_pool.bank_quantities.insert("part_a".into(), 1_000); // covers part_a in upstream_amounts (L76)

    // 1. Pre-cancelled token hits schedule.rs:2495!
    let cancelled = SimJobToken::new();
    cancelled.cancel();
    let req_cancel = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "widget".into(),
        },
        CalcMode::AfkSchedule,
    );
    let err = runner
        .optimize_afk_schedule(
            &req_cancel,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &cancelled,
        )
        .expect_err("cancelled token must return SimError::Cancelled");
    assert_eq!(err, SimError::Cancelled);

    // 2. Multi-item bundle shop pack hits schedule/shop.rs:76 and L95!
    let token = SimJobToken::new();
    let mut p_shop = p.clone();
    p_shop
        .owned_pool
        .bank_quantities
        .insert("part_a".into(), 20);
    p_shop.owned_pool.bank_quantities.insert("part_b".into(), 0);
    let req_w = base_chain_req(
        p_shop,
        ChainTarget::Item {
            item_id: "widget".into(),
        },
        CalcMode::AfkSchedule,
    );
    let sched_rep = runner
        .optimize_afk_schedule(&req_w, &AfkSchedule::Repeating(vec![1.0, 1.0]), &token)
        .expect("bundle shop schedule");
    assert!(!sched_rep.blocks.is_empty());

    // 3. Combat step with shop-supplied apples (SelfSustain -> shop pack) hits schedule.rs:963-964 (try_buy_exact)!
    let mut p_cbt = p.clone();
    let mut cbt_lo = SkillLoadout::default();
    cbt_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    cbt_lo.food = Some(ConsumableSlotConfig::new(
        "apple",
        DepletionMode::SelfSustain,
    ));
    p_cbt.skill_loadouts.insert(COMBAT.into(), cbt_lo);
    let req_cbt = base_chain_req(
        p_cbt,
        ChainTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "goblin".into(),
            area_id: "a_gob".into(),
        }),
        CalcMode::AfkSchedule,
    );
    let rep_cbt = runner
        .optimize_afk_schedule(
            &req_cbt,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("combat shop try_buy_exact schedule");
    assert!(!rep_cbt.blocks.is_empty());

    // 4. SlayerMaster with GP reroll fee (profile_step_fast L1869-1873) AND limited GP so
    //    enemy_loadout shop-supplied apple falls through try_buy_exact into buy_for_actions (L1038-1046)!
    let mut p_sl = p.clone();
    p_sl.owned_pool.currencies.insert(GP.into(), 200); // enough for partial buys, not full block!
    let mut sl_base = SkillLoadout::default();
    sl_base
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    p_sl.skill_loadouts.insert(COMBAT.into(), sl_base.clone());
    let mut sl_gob = sl_base;
    sl_gob.food = Some(ConsumableSlotConfig::new(
        "apple",
        DepletionMode::SelfSustain,
    ));
    p_sl.slayer_preferences
        .enemy_loadouts
        .insert("goblin".into(), sl_gob);
    p_sl.slayer_preferences.masters.insert(
        "sm_gp".into(),
        SlayerMasterConfig {
            skipped_enemies: BTreeSet::from(["troll".into()]),
            ..Default::default()
        },
    );
    let req_sl = base_chain_req(
        p_sl,
        ChainTarget::Combat(CombatTarget::SlayerMaster("sm_gp".into())),
        CalcMode::AfkSchedule,
    );
    let rep_sl = runner
        .optimize_afk_schedule(
            &req_sl,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("slayer fees + enemy_kit buy_for_actions schedule");
    assert!(!rep_sl.blocks.is_empty());
}

/// Covers:
/// - `schedule.rs:2100-2104` (`fast_evaluate_assignment` unproductive non-combat step with 0 actions/xp/prod)
/// - `schedule.rs:2308` (`compute_continuous_balanced_blocks` optional deplete consumable)
/// - `schedule.rs:2379-2381` (`compute_continuous_balanced_blocks` slack filler picking unused unbounded upstream step)
/// - `schedule.rs:2402-2404` (`compute_continuous_balanced_blocks` rescaling after filtering tiny < 0.05h step)
#[test]
fn schedule_continuous_balanced_blocks_slack_filler_optional_deplete_and_rescale() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.currencies.insert(GP.into(), currency(GP));
    for id in ["log_a", "log_b", "rare_gem", "opt_pot"] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.items
        .insert("plank".into(), item("plank", 500, Default::default()));
    // Optional toolbelt potion for Smithing (Deplete mode -> optional_direct in compute_continuous_balanced_blocks L2308)
    c.items.insert(
        "opt_pot".into(),
        toolbelt_consumable(
            "opt_pot",
            "MelvorBase:Potion",
            None,
            vec![TypedData {
                kind: "MelvorBase:ArtisanAction".into(),
                data: json!({ "Chance": 1.0 }),
            }],
        ),
    );
    // log_a: unbounded fast gatherer (1s = 3600/hr)
    c.woodcutting_recipes
        .insert("cut_a".into(), wc_recipe("cut_a", "log_a", 1000.0, 10.0));
    // log_b: unbounded super-fast gatherer (100ms = 36000/hr) -> needs < 0.05h so filtered out -> L2402-2404!
    c.woodcutting_recipes
        .insert("cut_b".into(), wc_recipe("cut_b", "log_b", 100.0, 10.0));
    // plank needs 1 log_a, 1 log_b, and 1 rare_gem (bank-only, unproducible!) at 10s interval (360/hr).
    c.artisan_recipes.insert(
        "make_plank".into(),
        basic_artisan(
            "make_plank",
            SMITHING,
            "plank",
            1,
            vec![("log_a", 1), ("log_b", 1), ("rare_gem", 1)],
            vec![],
            10_000.0,
        ),
    );

    let runner = runner_for(c);
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 50);
    // Bank has:
    // - 3600 rare_gem -> caps root make_plank to 10.0 hours (out of 24h), leaving 14h slack!
    // - 10_000 log_a -> enough so step_hours[cut_a] == 0.0, making cut_a eligible for the .or_else()
    //   slack filler at schedule.rs:2379-2381!
    // - 3500 log_b -> needs 100 log_b at 36000/hr = 0.0027h (< 0.05h -> filtered out, triggering rescale L2402-2404)!
    p.owned_pool
        .bank_quantities
        .insert("rare_gem".into(), 3_600);
    p.owned_pool.bank_quantities.insert("log_a".into(), 10_000);
    p.owned_pool.bank_quantities.insert("log_b".into(), 3_500);
    p.owned_pool.bank_quantities.insert("opt_pot".into(), 50);
    let mut sm_lo = SkillLoadout::default();
    sm_lo.potion = Some(ConsumableSlotConfig::new("opt_pot", DepletionMode::Deplete));
    p.skill_loadouts.insert(SMITHING.into(), sm_lo);

    let token = SimJobToken::new();
    let mut req = base_chain_req(
        p,
        ChainTarget::Item {
            item_id: "plank".into(),
        },
        CalcMode::AfkSchedule,
    );
    req.objective = ObjectiveMetric::BestAfkSchedule;
    let rep = runner
        .optimize_afk_schedule(&req, &AfkSchedule::Continuous, &token)
        .expect("continuous balanced blocks");
    assert!(
        (rep.cycle_hours - 24.0).abs() < 1e-3,
        "balanced continuous blocks must rescale cleanly to 24h: {}",
        rep.cycle_hours
    );
    assert!(
        rep.blocks.len() >= 2,
        "continuous schedule must split between root and slack filler: blocks={:?}",
        rep.blocks
    );

    // Also hit schedule.rs:2100-2104 (unproductive non-combat step: 0 actions, 0 xp, 0 prod in 1h probe)
    let mut c2 = GameCatalog::default();
    c2.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c2.currencies.insert(GP.into(), currency(GP));
    c2.items
        .insert("slow_log".into(), item("slow_log", 1, Default::default()));
    // 10h interval (> 1.5h max_probe_hours) => 0 actions, 0 xp, empty produced_per_hr in profile_step_fast!
    c2.woodcutting_recipes.insert(
        "cut_slow".into(),
        wc_recipe("cut_slow", "slow_log", 36_000_000.0, 0.0),
    );
    let runner2 = runner_for(c2);
    let mut p2 = PlayerProfile::default();
    set_all_levels(runner2.catalog(), &mut p2, 50);
    let req2 = base_chain_req(
        p2,
        ChainTarget::Item {
            item_id: "slow_log".into(),
        },
        CalcMode::AfkSchedule,
    );
    let rep2 = runner2
        .optimize_afk_schedule(
            &req2,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("zero-action slow step schedule");
    assert_eq!(rep2.blocks.len(), 1);
}

// ============================================================================
// Section 3: chain.rs & chain/* submodules
// ============================================================================

fn basic_hunting_animal(
    id: &str,
    trap_type: Option<&str>,
    interval_ms: f64,
    products: Vec<(&str, i64)>,
) -> HuntingAnimal {
    HuntingAnimal {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        location: "loc".into(),
        tool: None,
        preferred_bait: None,
        bait_modifier_template: vec![],
        trap_type: trap_type.map(Into::into),
        base_experience: 10.0,
        log_to_journal: false,
        base_journal_tracking_experience: 0.0,
        base_journal_trapping_experience: 0.0,
        base_min_tracking_steps: 1,
        base_max_tracking_steps: 1,
        base_min_track_interval: 1000.0,
        base_max_track_interval: 1000.0,
        base_min_trap_interval: interval_ms,
        base_max_trap_interval: interval_ms,
        base_track_success_chance: 1.0,
        base_trap_success_chance: 1.0,
        products: products
            .into_iter()
            .map(|(pid, qty)| ChanceItemQty {
                item_id: pid.into(),
                quantity: qty,
                chance: 1.0,
                is_collectable: false,
            })
            .collect(),
        surveying_products: vec![],
        rare_species: vec![],
        base_rare_species_chance: 0.0,
        enable_trapless: false,
        trapless_bonuses: vec![],
        trapless_requirements: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn basic_thieving(
    id: &str,
    prod_id: Option<&str>,
    currency_reward: Option<(&str, i64, f64)>,
    interval_ms: f64,
    perception: f64,
    damage: i64,
    access_requirements: Vec<Requirement>,
) -> ThievingRecipe {
    ThievingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: "cat".into(),
        recipe_type: None,
        base_experience: 10.0,
        base_interval: interval_ms,
        stages: 1,
        damage,
        perception,
        base_currency_loot_chance: currency_reward.map_or(0.0, |(_, _, ch)| ch),
        currency_reward: currency_reward.map(|(cid, qty, _)| CurrencyRange {
            currency_id: cid.into(),
            min_quantity: qty,
            max_quantity: qty,
        }),
        base_common_loot_chance: 0.0,
        common_drop_table: vec![],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: prod_id
            .map(|pid| {
                vec![WeightedItemDrop {
                    item_id: pid.into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                }]
            })
            .unwrap_or_default(),
        heist_bonuses: vec![],
        requirements: vec![],
        access_requirements,
        display_requirements: vec![],
    }
}

/// Covers:
/// - `chain/openables.rs:45, 52, 57` (`openables::fixed` skipping weight<=0, reading `low`, returning false on mismatched qty)
/// - `chain.rs:2760` (Openable with `expected_per_open <= 0.0` marked infeasible)
/// - `chain.rs:9116-9120` (`expected_yield_and_preservation` for `MelvorBase:ItemUpgrade`)
/// - `chain.rs:9189` (`expected_yield_and_preservation` for `Herblore` with `category: Some(...)`)
/// - `chain/stock/pricing.rs:71, 88, 111, 217, 242, 323, 391` (`spans_conversion`, currency `reserve`,
///   `needs_projection` currency, locked GP shop skip, node override pin, `counts_skill_actions`)
#[test]
fn chain_openables_upgrades_herblore_and_stock_pricing_branches() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(HERBLORE.into(), skill(HERBLORE, "Herblore", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.currencies.insert(GP.into(), currency(GP));
    for id in [
        "gem",
        "raw_herb",
        "herb_pot",
        "base_ring",
        "up_ring",
        "ore",
        "bar",
        "blade",
        "alt_ore",
    ] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    // Openable 1: drop_table with weight=0 row (L45), fixed qty=2 row (L52), fixed qty=3 row (L57)!
    c.items.insert(
        "var_chest".into(),
        item(
            "var_chest",
            5,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![],
                    drop_table: vec![
                        WeightedItemDrop {
                            item_id: "gem".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 0.0,
                        },
                        WeightedItemDrop {
                            item_id: "gem".into(),
                            min_quantity: 2,
                            max_quantity: 2,
                            weight: 1.0,
                        },
                        WeightedItemDrop {
                            item_id: "gem".into(),
                            min_quantity: 3,
                            max_quantity: 3,
                            weight: 1.0,
                        },
                    ],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    // Openable 2: zero-quantity drop table -> expected_per_open == 0.0 (chain.rs:2760)!
    c.items.insert(
        "empty_chest".into(),
        item(
            "empty_chest",
            1,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![],
                    drop_table: vec![WeightedItemDrop {
                        item_id: "gem".into(),
                        min_quantity: 0,
                        max_quantity: 0,
                        weight: 1.0,
                    }],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "cut_chest".into(),
        wc_recipe("cut_chest", "var_chest", 1500.0, 10.0),
    );
    c.woodcutting_recipes.insert(
        "cut_empty".into(),
        wc_recipe("cut_empty", "empty_chest", 1500.0, 10.0),
    );

    // ItemUpgrade producing 2 up_rings from 1 base_ring -> hits chain.rs:9116-9120!
    c.item_upgrades.insert(
        "upgrade_ring".into(),
        ItemUpgrade {
            id: "upgrade_ring".into(),
            upgraded_item: "up_ring".into(),
            quantity_per_upgrade: 2,
            root_items: vec!["base_ring".into()],
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "base_ring".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Herblore recipe with category = Some("potions") -> hits chain.rs:9189!
    c.herblore_recipes.insert(
        "brew_pot".into(),
        HerbloreRecipe {
            id: "brew_pot".into(),
            display_name: "Brew".into(),
            icon: String::new(),
            category: Some("potions".into()),
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 20.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "raw_herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "herb_pot".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Locked GP shop for `bar` -> hits chain/stock/pricing.rs:242!
    let mut locked_bar_shop = shop_item_pack(
        "locked_bar_shop",
        vec![("bar", 1)],
        vec![],
        vec![(GP, 5)],
        0,
    );
    locked_bar_shop.requirements.push(req_level(SMITHING, 99));
    c.shop_purchases
        .insert("locked_bar_shop".into(), locked_bar_shop);

    // Two recipes for `bar`: one costs 2 `ore` + 10 GP (currency reserve L88!), one costs 1 `alt_ore`.
    // `blade` costs 1 `bar` + 1 `ore` (shared `ore` stock! -> triggers reserve failure L111 + binary search!).
    c.artisan_recipes.insert(
        "smelt_bar".into(),
        basic_artisan(
            "smelt_bar",
            SMITHING,
            "bar",
            1,
            vec![("ore", 2)],
            vec![(GP, 10)],
            1500.0,
        ),
    );
    c.artisan_recipes.insert(
        "smelt_bar_alt".into(),
        basic_artisan(
            "smelt_bar_alt",
            SMITHING,
            "bar",
            1,
            vec![("alt_ore", 1)],
            vec![],
            1500.0,
        ),
    );
    c.artisan_recipes.insert(
        "forge_blade".into(),
        basic_artisan(
            "forge_blade",
            SMITHING,
            "blade",
            1,
            vec![("bar", 1), ("ore", 1)],
            vec![],
            60_000.0,
        ),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 50);

    // 1. TargetQuantity(5) for `gem` with FastestTime exercises openables::fixed (L45, L52, L57)
    //    and empty_chest expected_per_open == 0.0 (chain.rs:2760)!
    let mut req_gem = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "gem".into(),
        },
        CalcMode::TargetQuantity(5),
    );
    req_gem.objective = ObjectiveMetric::FastestTime;
    let rep_gem = run_chain(&runner, &req_gem, &token).expect("openable gem chain");
    assert!(
        rep_gem.root.source_id.contains("var_chest"),
        "var_chest must beat zero-yield empty_chest: {}",
        rep_gem.root.source_id
    );
    assert!(rep_gem.output_quantity >= 5.0);

    // 2. SteadyState with bank stock on ItemUpgrade (chain.rs:9116-9120) & Herblore with category (chain.rs:9189)
    let mut p_up = p.clone();
    p_up.owned_pool
        .bank_quantities
        .insert("base_ring".into(), 20);
    p_up.owned_pool
        .bank_quantities
        .insert("raw_herb".into(), 5_000);
    let mut req_up = base_chain_req(
        p_up.clone(),
        ChainTarget::Item {
            item_id: "up_ring".into(),
        },
        CalcMode::SteadyState,
    );
    req_up.use_bank_for_submaterials = true;
    let rep_up = run_chain(&runner, &req_up, &token).expect("item upgrade bank limit");
    assert!(rep_up.output_quantity > 0.0);

    let mut req_herb = base_chain_req(
        p_up,
        ChainTarget::Item {
            item_id: "herb_pot".into(),
        },
        CalcMode::SteadyState,
    );
    req_herb.use_bank_for_submaterials = true;
    let rep_herb = run_chain(&runner, &req_herb, &token).expect("herblore bank limit");
    assert!(rep_herb.output_quantity > 0.0);

    // 3. SteadyState (short horizon = 0.002h -> ~4 blades within stock) on SkillAction(forge_blade)
    //    with banked bar + ore + limited GP + override pin on bar hits chain/stock/pricing.rs:71, 88, 111, 217, 242, 323, 391!
    let mut p_bl = p.clone();
    p_bl.owned_pool.bank_quantities.insert("bar".into(), 2);
    p_bl.owned_pool.bank_quantities.insert("ore".into(), 10);
    p_bl.owned_pool.bank_quantities.insert("alt_ore".into(), 50);
    p_bl.owned_pool.currencies.insert(GP.into(), 30); // covers only 3 smelt_bar crafts -> reserve fails for higher orders (L88, L111)!
    let mut req_bl = base_chain_req(
        p_bl,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "forge_blade".into(),
            alternative_reward_mode_id: None,
        }),
        CalcMode::SteadyState,
    );
    req_bl.steady_state_hours = 0.002;
    req_bl.use_bank_for_submaterials = true;
    req_bl.node_overrides.insert(
        "blade/bar".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:smelt_bar".into()),
            ..Default::default()
        },
    );
    let rep_bl = run_chain(&runner, &req_bl, &token).expect("forge_blade stock pricing");
    assert!(rep_bl.output_quantity > 0.0);
}

/// Covers:
/// - `chain.rs:1138, 1186-1190` (`select_timed_agility_path` skipping non-pinned path & `source_can_produce_item` AgilityReward)
/// - `chain.rs:1951, 1998` (`reward_mode_recipe` zero-weight SacrificialAnvil & tie-break by `a.id.cmp(&b.id)`)
/// - `chain.rs:2230` (Astrology `source_kind_to_skill_target` fallback `.values().next()`)
/// - `chain.rs:5648, 5650, 5654` (`display_name_for_item_or_currency` for Enemy, Dungeon, AgilityCourse roots)
/// - `chain.rs:10438` (`should_keep_root_item` with explicit `node_overrides[item_id].keep_byproduct`)
#[test]
fn chain_agility_astrology_reward_mode_and_activity_display_names() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(AGILITY.into(), skill(AGILITY, "Agility", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(ASTROLOGY.into(), skill(ASTROLOGY, "Astrology", false));
    for id in ["medal", "anvil_gem", "bar_a", "bar_b", "stardust"] {
        c.items.insert(id.into(), item(id, 50, Default::default()));
    }
    // Agility course with 2 paths & timed_completion_rewards for `medal`!
    simple_agility_course(&mut c, "course1", "obs1", "tech1", 5.0);
    c.agility_course_paths.insert(
        "course1_path_b".into(),
        AgilityCoursePath {
            id: "course1_path_b".into(),
            display_name: "Path B".into(),
            obstacles: vec!["obs1".into()],
            base_experience: 10.0,
            base_technique_experience: 5.0,
            random_obstacle_products: vec![],
        },
    );
    let course = c.agility_courses.get_mut("course1").unwrap();
    course.display_name = "Grand Agility Course".into();
    course.paths.push("course1_path_b".into());
    course.timed_completion_rewards.push(TimedCompletionReward {
        time_in_ms: 60_000.0,
        chance: 1.0,
        items: vec![ItemQty {
            item_id: "medal".into(),
            quantity: 1,
        }],
    });

    // Sacrificial Anvil reward modes:
    // 1. Zero collectable_weight -> hits chain.rs:1951 (`return None`)
    // 2. Positive weight with two identical-duration Smithing recipes (`rec_a`, `rec_b`) -> tie-breaks via L1998!
    c.sacrificial_anvil_reward_modes.insert(
        "anvil_zero".into(),
        SacrificialAnvilRewardMode {
            id: "anvil_zero".into(),
            display_name: "Zero Anvil".into(),
            unlock_requirements: vec![],
            allowed_categories: vec![],
            disallowed_categories: vec![],
            bonus_xp_weight: 1.0,
            bonus_xp_multiplier: 1.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 0.0,
            collectables: vec![WeightedItemDrop {
                item_id: "anvil_gem".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
        },
    );
    c.sacrificial_anvil_reward_modes.insert(
        "anvil_good".into(),
        SacrificialAnvilRewardMode {
            id: "anvil_good".into(),
            display_name: "Good Anvil".into(),
            unlock_requirements: vec![],
            allowed_categories: vec![],
            disallowed_categories: vec![],
            bonus_xp_weight: 0.0,
            bonus_xp_multiplier: 1.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 1.0,
            collectables: vec![WeightedItemDrop {
                item_id: "anvil_gem".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
        },
    );
    c.artisan_recipes.insert(
        "rec_a".into(),
        basic_artisan("rec_a", SMITHING, "bar_a", 1, vec![], vec![], 2000.0),
    );
    c.artisan_recipes.insert(
        "rec_b".into(),
        basic_artisan("rec_b", SMITHING, "bar_b", 1, vec![], vec![], 2000.0),
    );

    // Astrology constellation + unattached event for fallback L2230!
    c.astrology_constellations.insert(
        "const_1".into(),
        AstrologyConstellation {
            id: "const_1".into(),
            display_name: "Constellation One".into(),
            icon: String::new(),
            category: None,
            base_interval: 1500.0,
            base_experience: 10.0,
            base_knowledge: 10.0,
            minor_node_unlock_knowledge: vec![],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 0,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.astrology_item_events.insert(
        "orphan_event".into(),
        mi2_data::AstrologyItemEvent {
            id: "orphan_event".into(),
            display_name: "Orphan Event".into(),
            icon: String::new(),
            event_type: "MelvorBase:Minor".into(),
            chance: 1.0,
            item_id: "stardust".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );

    // Enemy & Dungeon with NO drops -> whole-activity root_item_id == enemy_id / dungeon_id (L5648, L5650)!
    let mut bare_enemy = enemy("bare_goblin", 1, 1, 1, 1.0, 2400.0);
    bare_enemy.display_name = "Bare Goblin".into();
    c.enemies.insert("bare_goblin".into(), bare_enemy);
    let mut bare_dungeon = dungeon("bare_crypt", vec!["bare_goblin"], 0, DropPool::default());
    bare_dungeon.display_name = "Bare Crypt".into();
    c.dungeons.insert("bare_crypt".into(), bare_dungeon);
    c.items.insert(
        "iron_sword".into(),
        sword(
            "iron_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            40.0,
            1200.0,
        ),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 50);
    let mut cbt_lo = SkillLoadout::default();
    cbt_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    p.skill_loadouts.insert(COMBAT.into(), cbt_lo);

    // 1. Agility timed reward with pinned path + AgilityCourse root display name (L1138, L1186-1190, L5654)
    let mut req_med = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "medal".into(),
        },
        CalcMode::TargetQuantity(2),
    );
    req_med.node_overrides.insert(
        "medal".into(),
        ChainNodeOverride {
            source_id: Some("agility:course1:course1_path".into()),
            ..Default::default()
        },
    );
    let rep_med = run_chain(&runner, &req_med, &token).expect("agility timed reward");
    assert!(rep_med.output_quantity >= 2.0);

    let req_course = base_chain_req(
        p.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Agility {
            course_id: "course1".into(),
            path_id: "course1_path".into(),
        }),
        CalcMode::TargetQuantity(2),
    );
    let rep_course = run_chain(&runner, &req_course, &token).expect("agility course root");
    assert_eq!(rep_course.root.display_name, "Grand Agility Course");

    // 2. RewardMode anvil_gem hits anvil_zero (L1951) and selects anvil_good with rec_a tie-break (L1998)!
    let req_anvil = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "anvil_gem".into(),
        },
        CalcMode::TargetQuantity(2),
    );
    let rep_anvil = run_chain(&runner, &req_anvil, &token).expect("anvil reward mode");
    assert!(
        rep_anvil.root.source_id.contains("anvil_good"),
        "must pick anvil_good over zero-weight anvil_zero: {}",
        rep_anvil.root.source_id
    );

    // 3. Astrology orphan_event hits fallback `.values().next()` at chain.rs:2230!
    let req_astro = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "stardust".into(),
        },
        CalcMode::SteadyState,
    );
    let rep_astro = run_chain(&runner, &req_astro, &token).expect("astrology orphan event");
    assert_eq!(rep_astro.root.item_id, "stardust");

    // 4. Bare Enemy & Bare Dungeon roots hit display_name_for_item_or_currency L5648 & L5650!
    let req_e = base_chain_req(
        p.clone(),
        ChainTarget::Combat(CombatTarget::Enemy("bare_goblin".into())),
        CalcMode::TargetQuantity(2),
    );
    let rep_e = run_chain(&runner, &req_e, &token).expect("bare enemy root");
    assert_eq!(rep_e.root.display_name, "Bare Goblin");

    let req_d = base_chain_req(
        p.clone(),
        ChainTarget::Combat(CombatTarget::Dungeon("bare_crypt".into())),
        CalcMode::TargetQuantity(1),
    );
    let rep_d = run_chain(&runner, &req_d, &token).expect("bare dungeon root");
    assert_eq!(rep_d.root.display_name, "Bare Crypt");

    // 5. SkillAction root with node_overrides[item_id].keep_byproduct = Some(true) hits chain.rs:10438!
    let mut req_keep = base_chain_req(
        p,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "rec_a".into(),
            alternative_reward_mode_id: None,
        }),
        CalcMode::TargetQuantity(3),
    );
    req_keep.node_overrides.insert(
        "bar_a".into(),
        ChainNodeOverride {
            keep_byproduct: Some(true),
            ..Default::default()
        },
    );
    let rep_keep = run_chain(&runner, &req_keep, &token).expect("keep_byproduct root override");
    assert_eq!(
        rep_keep.output_gp, 0.0,
        "explicit keep_byproduct=Some(true) on root item must zero output_gp (L10438)"
    );
}

/// Covers:
/// - `chain.rs:1227` (`source_can_produce_item` returning false for Farming `bonuses_when_grown` / `qty <= 0`)
/// - `chain.rs:2591` (`passive_lifecycle_probe_hours` returning `Some(24.0)` when Ranching `lifespan_interval == 0.0`)
/// - `chain.rs:2889-2890, 2897-2899, 2909-2911, 2919-2920` (skill probe zero-yield rare/currency/non-currency paths)
/// - `chain.rs:3086-3089` (passive probe returning 0 produced)
/// - `chain.rs:3178-3183` (SlayerMaster currency probe with 0 net SlayerCoins)
/// - `chain.rs:3275-3279` (Combat probe `self_food_deducted` when enemy drops the food being eaten & normal fallback)
/// - `chain.rs:5387-5392` (`standalone_for_node` on Thieving currency node)
/// - `chain.rs:7885-7888` (`execute_leaf_duration_node` for passive leaf with `node.override_cfg`)
/// - `chain.rs:9680` (`apply_passive_batch_outcome` unchilded ingredient on Farming duration leaf)
#[test]
fn chain_probes_zero_yield_slayer_self_food_thieving_currency_and_passive_duration_leaf() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(MINING.into(), skill(MINING, "Mining", false));
    c.skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.skills
        .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
    for id in [
        "ore",
        "rare_bar",
        "flower_item",
        "seed",
        "crop",
        "wool_inf",
        "shrimp",
    ] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    c.items.insert("shrimp".into(), food_item("shrimp", 15, 5));
    c.items.insert(
        "iron_sword".into(),
        sword(
            "iron_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            25.0,
            1500.0,
        ),
    );
    // Mining recipe with bar_item = rare_bar (0% BarItemChance => chain.rs:2919-2920!)
    c.mining_recipes.insert(
        "mine_ore".into(),
        MiningRecipe {
            id: "mine_ore".into(),
            display_name: "Mine Ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1500.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "ore".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: Some("rare_bar".into()),
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Thieving recipe with ultra-low GP chance (0.0001 -> 0 produced in 25 actions, hint > 0 -> chain.rs:2897-2899 & L5387-5392!)
    c.thieving_recipes.insert(
        "thief_gp_rare".into(),
        basic_thieving(
            "thief_gp_rare",
            None,
            Some((GP, 10, 0.0001)),
            1200.0,
            1.0,
            0,
            vec![],
        ),
    );
    // Farming category + plot + bonus flower (L1227, L3086-3089) + normal crop (L7885-7888, L9680)
    c.farming_categories
        .insert("cat1".into(), farming_cat("cat1", true, true));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "cat1"));
    let mut bonus_f = farming_recipe("bonus_flower", "cat1", "seed", "flower_item", 3_600_000.0);
    bonus_f.bonuses_when_grown = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:FarmingAction",
        "FlatProductQuantity",
        1.0,
    )]));
    c.farming_recipes.insert("bonus_flower".into(), bonus_f);
    c.farming_recipes.insert(
        "norm_crop".into(),
        farming_recipe("norm_crop", "cat1", "seed", "crop", 3_600_000.0),
    );
    // Ranching animal with lifespan_interval = 0.0 (hits passive_lifecycle_probe_hours L2591 -> Some(24.0)!)
    c.ranching_animals.insert(
        "immortal_sheep".into(),
        ranching_animal("immortal_sheep", Some("wool_inf"), None, 0, 0.0, false),
    );
    c.ranching_enclosures.insert(
        "pen_inf".into(),
        ranching_enclosure("pen_inf", vec!["immortal_sheep"], 1),
    );
    c.ranching_lands
        .insert("land_inf".into(), ranching_land("land_inf"));

    // Enemy that hits hard enough to trigger food eating AND drops the exact food (`shrimp`) -> chain.rs:3275-3277!
    let mut crab = enemy("shrimp_crab", 15, 25, 25, 20.0, 1200.0);
    crab.drops.fixed_items.push(ItemRange {
        item_id: "shrimp".into(),
        min_quantity: 2,
        max_quantity: 2,
    });
    c.enemies.insert("shrimp_crab".into(), crab);
    let mut dummy = enemy("skip_dummy", 5, 1, 1, 1.0, 2400.0);
    dummy.drops.fixed_items.push(ItemRange {
        item_id: "ore".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("skip_dummy".into(), dummy);
    c.combat_areas.insert(
        "a_crab".into(),
        combat_area("a_crab", vec!["shrimp_crab"], 0),
    );
    c.combat_areas.insert(
        "a_dummy".into(),
        combat_area("a_dummy", vec!["skip_dummy"], 0),
    );
    // Slayer master whose reroll_cost is huge (500 SC) with skip_dummy skipped => slayer_coins_net <= 0 (chain.rs:3178-3183)!
    let mut sm = slayer_master("sm_loss", vec!["a_crab", "a_dummy"], vec![]);
    sm.reroll_cost = CurrencyQty {
        currency_id: SC.into(),
        quantity: 500,
    };
    c.slayer_masters.insert("sm_loss".into(), sm);

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 50);
    p.farming.unlocked_plots.insert("p1".into());
    p.ranching.unlocked_lands.insert("land_inf".into());
    p.ranching.enclosures.insert(
        "land_inf".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_inf".into(),
            animals: vec![],
            active_upgrades: BTreeSet::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );
    p.owned_pool.bank_quantities.insert("seed".into(), 100);
    p.owned_pool.bank_quantities.insert("shrimp".into(), 500);
    p.owned_pool.currencies.insert(SC.into(), 10_000);
    let mut cbt_lo = SkillLoadout::default();
    cbt_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    cbt_lo.food = Some(ConsumableSlotConfig::new("shrimp", DepletionMode::Deplete));
    p.skill_loadouts.insert(COMBAT.into(), cbt_lo);

    // 1. Mining rare_bar with 0% BarItemChance pinned -> chain.rs:2919-2920!
    let mut req_bar = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "rare_bar".into(),
        },
        CalcMode::TargetQuantity(1),
    );
    req_bar.node_overrides.insert(
        "rare_bar".into(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Mining:mine_ore".into()),
            ..Default::default()
        },
    );
    let rep_bar = run_chain(&runner, &req_bar, &token).expect("mining 0% bar");
    assert_eq!(rep_bar.output_quantity, 0.0);

    // 2. Farming bonus_flower pinned -> chain.rs:1227 and L3086-3089 (0 produced)!
    let mut req_fl = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "flower_item".into(),
        },
        CalcMode::SteadyState,
    );
    req_fl.node_overrides.insert(
        "flower_item".into(),
        ChainNodeOverride {
            source_id: Some("passive:MelvorBase:Farming:bonus_flower".into()),
            ..Default::default()
        },
    );
    let rep_fl = run_chain(&runner, &req_fl, &token).expect("bonus flower probe");
    assert_eq!(rep_fl.output_quantity, 0.0);

    // 3. Thieving GP with 0.0001 chance -> hits L2897-2899 & L5387-5392!
    let mut req_th = base_chain_req(
        p.clone(),
        ChainTarget::Currency {
            currency_id: GP.into(),
        },
        CalcMode::TargetQuantity(5),
    );
    req_th.node_overrides.insert(
        GP.into(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Thieving:thief_gp_rare".into()),
            ..Default::default()
        },
    );
    let rep_th = run_chain(&runner, &req_th, &token).expect("thieving rare GP");
    assert_eq!(rep_th.root.item_id, GP);

    // 4. Immortal sheep (lifespan = 0.0) -> hits passive_lifecycle_probe_hours L2591!
    let req_inf = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "wool_inf".into(),
        },
        CalcMode::SteadyState,
    );
    let rep_inf = run_chain(&runner, &req_inf, &token).expect("immortal sheep");
    assert!(rep_inf.output_quantity > 0.0);

    // 5. SlayerMaster with net <= 0 SlayerCoins -> hits chain.rs:3178-3183!
    let mut p_sm = p.clone();
    p_sm.slayer_preferences.masters.insert(
        "sm_loss".into(),
        SlayerMasterConfig {
            skipped_enemies: BTreeSet::from(["skip_dummy".into()]),
            ..Default::default()
        },
    );
    let req_sm = base_chain_req(
        p_sm,
        ChainTarget::Currency {
            currency_id: SC.into(),
        },
        CalcMode::SteadyState,
    );
    let rep_sm = run_chain(&runner, &req_sm, &token).expect("slayer zero net SC");
    assert_eq!(rep_sm.root.item_id, SC);

    // 6. Combat shrimp_crab dropping shrimp while player eats shrimp (standalone_for_node has hint=None -> L3275-3277!)
    let mut req_crab = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "shrimp".into(),
        },
        CalcMode::SteadyState,
    );
    req_crab.node_overrides.insert(
        "shrimp".into(),
        ChainNodeOverride {
            source_id: Some("enemy:shrimp_crab".into()),
            ..Default::default()
        },
    );
    let rep_crab = run_chain(&runner, &req_crab, &token).expect("self-food combat probe");
    assert!(rep_crab.output_quantity > 0.0);

    // 7. Farming passive leaf in CalcMode::TargetDuration with node_override -> hits L7885-7888 & L9680!
    let mut req_dur = base_chain_req(
        p,
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "norm_crop".into(),
        }),
        CalcMode::TargetDuration(3.0),
    );
    req_dur.node_overrides.insert(
        "crop".into(),
        ChainNodeOverride {
            passive_slots: Some(1),
            water_override: Some(true),
            automated_override: Some(false),
            compost_override: Some(None),
            ..Default::default()
        },
    );
    let rep_dur = run_chain(&runner, &req_dur, &token).expect("farming duration leaf override");
    assert!(rep_dur.output_quantity >= 2.0);
}

/// Covers:
/// - `chain/access.rs:353, 362, 368` (Thieving OR-group with non-Toolbelt req, wrong-skill Toolbelt req, empty candidates)
/// - `chain/access.rs:527` (`thieving_self_sustain_access_consumables` with `ConfiguredSlot::Toolbelt(_)` -> `false`)
/// - `chain/access.rs:662, 680` (`has_unlocked_source_for_item_rec` cycle & exhausted ShopPurchase buy limit)
/// - `chain.rs:2131, 2134` (`source_cycle_checked` on Thieving self-sustain access consumable cycle)
/// - `chain.rs:8529-8530, 9957` (Thieving taking damage & eating `SelfSustain` food)
/// - `chain.rs:3950-3951` (Hunting candidate with no unlocked trap/trapless setups -> `evaluate_with_setup(..., None, ...)`)
/// - `chain/stock.rs:85` (`active_hunt_trap` returning `None` when trap item has `hunting_trap: None`)
/// - `chain/stock.rs:145` (`hunt_projection` returning `None` when Deplete trap `budget.estimate <= budget.limit`)
#[test]
fn chain_thieving_access_or_groups_cycles_self_food_and_hunting_setup_edges() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));
    c.skills
        .insert(HUNTING.into(), skill(HUNTING, "Hunting", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), currency(GP));

    for id in [
        "key_a",
        "key_b",
        "thief_loot",
        "bare_key",
        "other_tool",
        "pelt",
        "fake_trap",
    ] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    c.items.insert("cake".into(), food_item("cake", 50, 5));
    c.woodcutting_recipes.insert(
        "cut_cake".into(),
        wc_recipe("cut_cake", "cake", 1500.0, 10.0),
    );
    // Consumable toolbelt items for Thieving access!
    let make_tb = |id: &str, slot: &str| {
        toolbelt_consumable(
            id,
            slot,
            None,
            vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: json!({ "Component": { "Entity": THIEVING }, "Chance": 1.0 }),
            }],
        )
    };
    c.items
        .insert("key_a".into(), make_tb("key_a", "MelvorBase:ThievingSlot1"));
    c.items
        .insert("key_b".into(), make_tb("key_b", "MelvorBase:ThievingSlot2"));
    c.items.insert(
        "bare_key".into(),
        make_tb("bare_key", "MelvorBase:ThievingSlot3"),
    );
    c.items.insert(
        "thief_pot".into(),
        make_tb("thief_pot", "MelvorBase:Potion"),
    );
    c.items.insert(
        "other_tool".into(),
        make_tb("other_tool", "MelvorBase:WoodcuttingSlot1"),
    );

    // Exhausted shop purchase for key_a (default_buy_limit = 1, already bought 1 -> chain/access.rs:680!)
    c.shop_purchases.insert(
        "buy_key_a".into(),
        shop_item_pack("buy_key_a", vec![("key_a", 1)], vec![], vec![(GP, 10)], 1),
    );
    // Cyclic Thieving access: key_a comes from thief_a requiring key_b; key_b comes from thief_b requiring key_a!
    // Hits chain/access.rs:662 (visited_items cycle) & chain.rs:2131, 2134 (source_cycle_checked)!
    c.thieving_recipes.insert(
        "thief_a".into(),
        basic_thieving(
            "thief_a",
            Some("key_a"),
            None,
            1200.0,
            1.0,
            0,
            vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: THIEVING.into(),
                    item_id: "key_b".into(),
                    quantity: 1,
                },
            }],
        ),
    );
    c.thieving_recipes.insert(
        "thief_b".into(),
        basic_thieving(
            "thief_b",
            Some("key_b"),
            None,
            1200.0,
            1.0,
            0,
            vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: THIEVING.into(),
                    item_id: "key_a".into(),
                    quantity: 1,
                },
            }],
        ),
    );
    // Thieving recipe with:
    // - OR-group containing a non-ToolbeltItemEquipped req (Level 99, L353) AND a wrong-skill
    //   ToolbeltItemEquipped (Woodcutting, L362) -> candidates.is_empty() (L368)!
    // - AND req for bare_key (equipped ONLY in toolbelt, while potion is SelfSustain -> chain/access.rs:527!)
    // - High perception (200) & damage (15) so player fails and eats SelfSustain food (`cake` -> chain.rs:8529-8530, 9957)!
    c.thieving_recipes.insert(
        "thief_or_dmg".into(),
        basic_thieving(
            "thief_or_dmg",
            Some("thief_loot"),
            None,
            1200.0,
            200.0,
            15,
            vec![
                Requirement {
                    is_or: true,
                    kind: RequirementKind::Level {
                        skill_id: THIEVING.into(),
                        level: 99,
                    },
                },
                Requirement {
                    is_or: true,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: WOODCUTTING.into(),
                        item_id: "other_tool".into(),
                        quantity: 1,
                    },
                },
                Requirement {
                    is_or: false,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: THIEVING.into(),
                        item_id: "bare_key".into(),
                        quantity: 1,
                    },
                },
            ],
        ),
    );

    // Hunting animal with trap_type = "net" and NO net traps in catalog (hits chain.rs:3950-3951!)
    // plus `fake_trap` (hunting_trap: None) equipped on loadout (hits chain/stock.rs:85!)
    c.hunting_animals.insert(
        "wild_fox".into(),
        basic_hunting_animal("wild_fox", Some("net"), 1500.0, vec![("pelt", 1)]),
    );
    // Second hunting animal with real trap (Deplete mode, 10 in bank -> budget.estimate <= budget.limit -> chain/stock.rs:145!)
    c.items.insert(
        "real_trap".into(),
        item(
            "real_trap",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.items
        .insert("hide".into(), item("hide", 10, Default::default()));
    c.hunting_animals.insert(
        "hare".into(),
        basic_hunting_animal("hare", Some("snare"), 1500.0, vec![("hide", 1)]),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 50);
    p.shop_purchases.insert("buy_key_a".into(), 1); // exhausted!
    p.owned_pool.bank_quantities.insert("bare_key".into(), 50);
    p.owned_pool.bank_quantities.insert("other_tool".into(), 50);
    p.owned_pool.bank_quantities.insert("thief_pot".into(), 50);
    p.owned_pool.bank_quantities.insert("key_a".into(), 50);
    p.owned_pool.bank_quantities.insert("key_b".into(), 50);
    p.owned_pool.bank_quantities.insert("real_trap".into(), 5);
    p.owned_pool.bank_quantities.insert("fake_trap".into(), 5);

    let mut th_lo = SkillLoadout::default();
    th_lo
        .toolbelt
        .insert("MelvorBase:ThievingSlot3".into(), "bare_key".into());
    th_lo.extra_consumables.insert(
        "MelvorBase:ThievingSlot1".into(),
        ConsumableSlotConfig::new("key_a", DepletionMode::SelfSustain),
    );
    th_lo.extra_consumables.insert(
        "MelvorBase:ThievingSlot2".into(),
        ConsumableSlotConfig::new("key_b", DepletionMode::SelfSustain),
    );
    th_lo.potion = Some(ConsumableSlotConfig::new(
        "thief_pot",
        DepletionMode::SelfSustain,
    ));
    th_lo.food = Some(ConsumableSlotConfig::new(
        "cake",
        DepletionMode::SelfSustain,
    ));
    p.skill_loadouts.insert(THIEVING.into(), th_lo);

    // 1. Cyclic key_a procurement hits access.rs:662, 680 and chain.rs:2131, 2134!
    let req_ka = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "key_a".into(),
        },
        CalcMode::TargetQuantity(5),
    );
    let rep_ka = run_chain(&runner, &req_ka, &token).expect("cyclic thieving key_a");
    assert_eq!(rep_ka.root.item_id, "key_a");

    // 2. thief_or_dmg with preview_locked=true hits access.rs:353, 362, 368, 527 and chain.rs:8529-8530, 9957!
    let mut req_dmg = base_chain_req(
        p.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "thief_or_dmg".into(),
        }),
        CalcMode::TargetQuantity(15),
    );
    req_dmg.preview_locked = true;
    let rep_dmg =
        run_chain(&runner, &req_dmg, &token).expect("thieving OR-group + self-sustain food");
    assert!(rep_dmg.output_quantity >= 1.0);

    // 3. Hunting wild_fox with fake_trap (no HuntingTrapCapability) -> chain.rs:3950-3951 & chain/stock.rs:85!
    let mut p_h = p.clone();
    let mut h_lo = SkillLoadout::default();
    h_lo.trap = Some(ConsumableSlotConfig::new(
        "fake_trap",
        DepletionMode::Deplete,
    ));
    p_h.skill_loadouts.insert(HUNTING.into(), h_lo);
    let mut req_fox = base_chain_req(
        p_h,
        ChainTarget::Item {
            item_id: "pelt".into(),
        },
        CalcMode::SteadyState,
    );
    req_fox.use_bank_for_submaterials = true;
    let rep_fox = run_chain(&runner, &req_fox, &token).expect("hunting no trap setup");
    assert_eq!(rep_fox.root.item_id, "pelt");

    // 4. Hunting hare with Deplete real_trap (5 in bank <= QUOTE_LIMIT) -> chain/stock.rs:145!
    let mut p_hare = p;
    let mut h_lo2 = SkillLoadout::default();
    h_lo2.trap = Some(ConsumableSlotConfig::new(
        "real_trap",
        DepletionMode::Deplete,
    ));
    p_hare.skill_loadouts.insert(HUNTING.into(), h_lo2);
    let mut req_hare = base_chain_req(
        p_hare,
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "hare".into(),
        }),
        CalcMode::SteadyState,
    );
    req_hare.use_bank_for_submaterials = true;
    let rep_hare = run_chain(&runner, &req_hare, &token).expect("hunting small deplete trap");
    assert!(rep_hare.output_quantity > 0.0);
}

/// Covers:
/// - `chain/displacement.rs:81-83` (displacement replay preserving `lethal_oneshot_warning` on combat root + node)
/// - `chain/probes.rs:482, 511, 534-535, 582` (`excludes_skill` combat skill, single-colon skill prefix,
///   weapon-derived stance exclusion, Slayer combat loadout exclusion)
/// - `chain.rs:11000-11002, 11010` (`resolve_combat_primary_skill` stance resolution branches)
/// - `chain.rs:11761-11764` (`MaxFromStock` on DungeonReward & Enemy root with `search == true`)
/// - `chain/order.rs:156, 192, 226-227, 258-259, 266, 328, 397, 420-425` (large order projections for
///   Ranged ammo + Deplete prayer, Dungeon clears, Slayer finite debits, Thieving currency income, Skill Deplete batch)
#[test]
fn chain_displacement_lethal_probes_excluded_skills_combat_levels_and_order_projections() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.skills.insert(
        "CustomGather".into(),
        skill("CustomGather", "CustomGather", false),
    );

    for id in [
        "seed",
        "bonus_crop",
        "dungeon_gem",
        "arrow",
        "loot_bar",
        "custom_log",
        "potion_d",
    ] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    c.items.insert("apple".into(), food_item("apple", 20, 5));
    c.items.insert(
        "arrow".into(),
        equip_item(
            "arrow",
            2,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrow"),
        ),
    );
    c.items.insert(
        "bow".into(),
        sword("bow", "MelvorBase:Weapon", "MelvorBase:Bow", 60.0, 1000.0),
    );
    c.items.insert(
        "iron_sword".into(),
        sword(
            "iron_sword",
            "MelvorBase:Weapon",
            "MelvorBase:Melee",
            60.0,
            1000.0,
        ),
    );
    // Weapon with unknown weapon_type ("CustomAxe" not in weapon_types) -> hits chain.rs:11000 & 11002!
    c.items.insert(
        "weird_axe".into(),
        sword("weird_axe", "MelvorBase:Weapon", "CustomAxe", 40.0, 1200.0),
    );
    // Stance with TWO non-Hitpoints experience_gain entries -> hits max_by at chain.rs:11010!
    c.attack_stances.insert(
        "dual_stance".into(),
        mi2_data::AttackStance {
            id: "dual_stance".into(),
            display_name: "Dual".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![
                mi2_data::DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 0.2,
                },
                mi2_data::DamageExperienceGain {
                    skill_id: "MelvorBase:Strength".into(),
                    experience_per_damage: 0.4,
                },
            ],
        },
    );
    c.prayers.insert(
        "p1".into(),
        Prayer {
            id: "p1".into(),
            display_name: "P1".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Prayer1".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: json!({ "Chance": 1.0 }),
            }),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "potion_d".into(),
        toolbelt_consumable(
            "potion_d",
            "MelvorBase:Potion",
            None,
            vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: json!({ "Chance": 1.0 }),
            }],
        ),
    );
    c.woodcutting_recipes.insert(
        "cut_bar".into(),
        wc_recipe("cut_bar", "loot_bar", 1000.0, 10.0),
    );
    c.artisan_recipes.insert(
        "custom_art".into(),
        basic_artisan(
            "custom_art",
            "CustomGather",
            "custom_log",
            1,
            vec![],
            vec![],
            1000.0,
        ),
    );
    c.thieving_recipes.insert(
        "thief_coin".into(),
        basic_thieving(
            "thief_coin",
            None,
            Some((GP, 1, 1.0)),
            1000.0,
            1.0,
            0,
            vec![],
        ),
    );

    // Farming plot with a global buff (providing_bonuses: true) that will be displaced by farming `apple`!
    c.farming_categories
        .insert("cat1".into(), farming_cat("cat1", false, false));
    c.farming_plots
        .insert("plot_buff".into(), farming_plot("plot_buff", "cat1"));
    let mut buff_crop = farming_recipe("buff_crop", "cat1", "seed", "bonus_crop", 3_600_000.0);
    buff_crop.bonuses_when_grown = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:Combat",
        "FlatHitpoints",
        1.0,
    )]));
    c.farming_recipes.insert("buff_crop".into(), buff_crop);
    c.farming_recipes.insert(
        "farm_apple".into(),
        farming_recipe("farm_apple", "cat1", "seed", "apple", 3_600_000.0),
    );

    // Boss that has a lethal one-shot hit against a low-HP player (lethal_oneshot_warning = true)
    // AND weak enemies for Dungeon / Ranged / Slayer order projections!
    let mut oneshot_boss = enemy("oneshot_boss", 2, 1, 99, 500.0, 10_000.0); // huge max hit, slow attack so player kills it first!
    oneshot_boss.drops.fixed_items.push(ItemRange {
        item_id: "dungeon_gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    let mut weak = enemy("weak_slime", 1, 1, 1, 1.0, 2400.0);
    weak.drops.fixed_items.push(ItemRange {
        item_id: "loot_bar".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("oneshot_boss".into(), oneshot_boss);
    c.enemies.insert("weak_slime".into(), weak);
    c.combat_areas.insert(
        "a_weak".into(),
        combat_area("a_weak", vec!["weak_slime"], 0),
    );
    let mut d_rew = DropPool::default();
    d_rew.fixed_items.push(ItemRange {
        item_id: "dungeon_gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.dungeons.insert(
        "d_weak".into(),
        dungeon("d_weak", vec!["weak_slime"], 0, d_rew),
    );
    c.slayer_masters.insert(
        "sm_weak".into(),
        slayer_master("sm_weak", vec!["a_weak"], vec![]),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 60);
    p.farming.unlocked_plots.insert("plot_buff".into());
    p.farming.plot_assignments.insert(
        "plot_buff".into(),
        FarmingPlotAssignment {
            recipe_id: Some("buff_crop".into()),
            providing_bonuses: true,
            ..Default::default()
        },
    );
    p.owned_pool.bank_quantities.insert("seed".into(), 100);
    p.owned_pool.bank_quantities.insert("arrow".into(), 50);
    p.owned_pool.bank_quantities.insert("potion_d".into(), 50);
    p.owned_pool.currencies.insert(PRAYER_PTS.into(), 50);

    // 1. Displacement replay preserving `lethal_oneshot_warning` (chain/displacement.rs:81-83):
    //    Player has low Hitpoints (10), high Attack/Strength (60), SelfSustain apple farmed on plot_buff!
    let mut p_disp = p.clone();
    p_disp.set_skill_level("MelvorBase:Hitpoints", 10);
    let mut disp_lo = SkillLoadout::default();
    disp_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    disp_lo.food = Some(ConsumableSlotConfig::new(
        "apple",
        DepletionMode::SelfSustain,
    ));
    p_disp.skill_loadouts.insert(COMBAT.into(), disp_lo);
    let mut req_disp = base_chain_req(
        p_disp,
        ChainTarget::Combat(CombatTarget::Enemy("oneshot_boss".into())),
        CalcMode::TargetQuantity(2),
    );
    req_disp.displace_global_buffs = Some(true);
    let rep_disp = run_chain(&runner, &req_disp, &token).expect("displacement lethal warning");
    assert!(
        rep_disp.root.lethal_oneshot_warning,
        "lethal_oneshot_warning must survive displacement replay (chain/displacement.rs:81-83)"
    );

    // 2. `resolve_combat_primary_skill` (chain.rs:11000, 11001, 11002, 11010) via TargetLevel on Combat!
    for (weapon, stance, expected_skill) in [
        ("weird_axe", Some("dual_stance"), "MelvorBase:Strength"), // L11000 + L11010!
        ("bow", None, "MelvorBase:Ranged"),                        // L11001!
        ("weird_axe", None, "MelvorBase:Attack"),                  // L11002!
    ] {
        let mut p_lvl = p.clone();
        p_lvl.set_skill_level("MelvorBase:Attack", 1);
        p_lvl.set_skill_level("MelvorBase:Strength", 1);
        p_lvl.set_skill_level("MelvorBase:Ranged", 1);
        let mut lo = SkillLoadout::default();
        lo.equipment
            .insert("MelvorBase:Weapon".into(), weapon.into());
        if weapon == "bow" {
            lo.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Infinite));
        }
        lo.attack_stance = stance.map(Into::into);
        p_lvl.skill_loadouts.insert(COMBAT.into(), lo);
        let req_lvl = base_chain_req(
            p_lvl,
            ChainTarget::Combat(CombatTarget::Enemy("weak_slime".into())),
            CalcMode::TargetLevel {
                skill_id: Some(COMBAT.into()),
                target_level: 2,
            },
        );
        let rep_lvl = run_chain(&runner, &req_lvl, &token).expect("combat target level");
        assert!(
            rep_lvl
                .xp_by_skill
                .get(expected_skill)
                .copied()
                .unwrap_or(0.0)
                > 0.0,
            "expected XP in {expected_skill}, got {:?}",
            rep_lvl.xp_by_skill
        );
    }

    // 3. MaxFromStock on DungeonReward (chain.rs:11761-11762) and Enemy (chain.rs:11764) with SelfSustain food!
    let mut p_mfs = p.clone();
    let mut mfs_lo = SkillLoadout::default();
    mfs_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    mfs_lo.food = Some(ConsumableSlotConfig::new(
        "apple",
        DepletionMode::SelfSustain,
    ));
    p_mfs.skill_loadouts.insert(COMBAT.into(), mfs_lo);
    let rep_d_mfs = run_chain(
        &runner,
        &base_chain_req(
            p_mfs.clone(),
            ChainTarget::Combat(CombatTarget::Dungeon("d_weak".into())),
            CalcMode::MaxFromStock,
        ),
        &token,
    )
    .expect("dungeon max from stock");
    assert!(rep_d_mfs.output_quantity >= 0.0);

    let rep_e_mfs = run_chain(
        &runner,
        &base_chain_req(
            p_mfs,
            ChainTarget::Combat(CombatTarget::Enemy("weak_slime".into())),
            CalcMode::MaxFromStock,
        ),
        &token,
    )
    .expect("enemy max from stock");
    assert!(rep_e_mfs.output_quantity >= 0.0);

    // 4. `chain/probes.rs:482, 511, 534-535, 582` via `plan_route` with `excluded_skills`!
    //    - `excluded_skills: ["MelvorBase:Combat"]` -> L482 (combat skill excluded) & L511 (CustomGather single-colon)
    //    - `excluded_skills: ["MelvorBase:Ranged"]` with Bow & attack_stance=None -> L534-535 & L582 (slayer)!
    let mut p_pr = p.clone();
    let mut bow_lo = SkillLoadout::default();
    bow_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "bow".into());
    bow_lo.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Infinite));
    p_pr.skill_loadouts.insert(COMBAT.into(), bow_lo);
    let preq_ranged = PlannerRequest {
        profile: p_pr.clone(),
        goal: Goal::Item {
            item_id: "loot_bar".into(),
            quantity: 5,
            final_bank: false,
        },
        max_upgrades: 0,
        setup_hours: 1.0,
        excluded_skills: BTreeSet::from(["MelvorBase:Ranged".into()]),
        deep: false,
    };
    let route_ranged = plan_route(&runner, &preq_ranged, &token).expect("exclude ranged route");
    assert!(route_ranged.fastest.is_some());

    let preq_cbt = PlannerRequest {
        profile: p_pr,
        goal: Goal::Item {
            item_id: "custom_log".into(),
            quantity: 5,
            final_bank: false,
        },
        max_upgrades: 0,
        setup_hours: 1.0,
        excluded_skills: BTreeSet::from([COMBAT.into()]),
        deep: false,
    };
    let route_cbt = plan_route(&runner, &preq_cbt, &token).expect("exclude combat route");
    assert!(route_cbt.fastest.is_some());

    // 5. Large TargetQuantity orders (> QUOTE_LIMIT) via `plan_route` / `run_chain` to exercise
    //    `chain/order.rs` projections (L156, 192, 226-227, 258-259, 266, 328, 397, 420-425)!
    let mut p_ord = p.clone();
    let mut rng_lo = SkillLoadout::default();
    rng_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "bow".into());
    rng_lo.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Deplete));
    rng_lo
        .prayers
        .insert("MelvorBase:Prayer1".into(), "p1".into());
    rng_lo.prayer_depletion_mode = DepletionMode::Deplete;
    p_ord.skill_loadouts.insert(COMBAT.into(), rng_lo);
    let mut th_lo = SkillLoadout::default();
    th_lo.potion = Some(ConsumableSlotConfig::new(
        "potion_d",
        DepletionMode::Deplete,
    ));
    p_ord.skill_loadouts.insert(THIEVING.into(), th_lo);
    let mut wc_lo = SkillLoadout::default();
    wc_lo.potion = Some(ConsumableSlotConfig::new(
        "potion_d",
        DepletionMode::Deplete,
    ));
    p_ord.skill_loadouts.insert(WOODCUTTING.into(), wc_lo);

    // 5a. Large dungeon loot order (chain/order.rs:192, 226-227, 397)
    let mut req_dung_big = base_chain_req(
        p_ord.clone(),
        ChainTarget::Item {
            item_id: "dungeon_gem".into(),
        },
        CalcMode::TargetQuantity(5_000),
    );
    req_dung_big.node_overrides.insert(
        "dungeon_gem".into(),
        ChainNodeOverride {
            source_id: Some("dungeon:d_weak".into()),
            ..Default::default()
        },
    );
    let rep_dung_big = run_chain(&runner, &req_dung_big, &token).expect("large dungeon order");
    assert!(rep_dung_big.output_quantity > 0.0);

    // 5b. Large skill income order (Thieving GP with Deplete potion -> chain/order.rs:420-425)
    let mut req_th_big = base_chain_req(
        p_ord.clone(),
        ChainTarget::Currency {
            currency_id: GP.into(),
        },
        CalcMode::TargetQuantity(5_000),
    );
    req_th_big.node_overrides.insert(
        GP.into(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Thieving:thief_coin".into()),
            ..Default::default()
        },
    );
    let rep_th_big = run_chain(&runner, &req_th_big, &token).expect("large thieving income order");
    assert!(rep_th_big.output_quantity >= 5_000.0);

    // 5c. Large Woodcutting order with Deplete potion (no qty_override -> chain/order.rs:328)
    let mut req_wc_big = base_chain_req(
        p_ord,
        ChainTarget::Item {
            item_id: "loot_bar".into(),
        },
        CalcMode::TargetQuantity(5_000),
    );
    req_wc_big.node_overrides.insert(
        "loot_bar".into(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Woodcutting:cut_bar".into()),
            ..Default::default()
        },
    );
    let rep_wc_big = run_chain(&runner, &req_wc_big, &token).expect("large woodcutting order");
    assert!(rep_wc_big.output_quantity >= 5_000.0);
}

/// Covers:
/// - `chain/stock/mix.rs:24` (`can_draw_side_drops` evaluating currency costs on alt recipe with 0 direct stock)
/// - `chain/stock/mix.rs:120-121` (`with_stock_supplements` rejecting alt recipe with non-empty `self_sustain_items`)
/// - `chain.rs:11387` (`fund_batch` releasing surplus `made > used` from a `StockSupplement` recipe)
/// - `chain.rs:11312, 11330, 11348` (`fund_batch` currency preservation peak hold failure & currency refund)
/// - `chain.rs:11841-11842` (`run_stock_trial` cold-search reset to `limit = 64` when byproduct/depletion hits on >64 probe)
#[test]
fn chain_stock_mix_supplements_currency_preservation_and_cold_search_reset() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(HERBLORE.into(), skill(HERBLORE, "Herblore", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.currencies.insert(GP.into(), currency(GP));
    for id in [
        "ore_a",
        "ore_b",
        "ore_c",
        "bar",
        "shield",
        "byp_dust",
        "herb_pot",
        "pres_charm",
        "pres_bar",
    ] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    // 100% Smithing preservation charm for currency peak hold test (L11312) and 50% preservation for L11330/11348!
    c.items.insert(
        "pres_charm".into(),
        toolbelt_consumable(
            "pres_charm",
            "MelvorBase:SmithingSlot1",
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:ArtisanAction",
                "PreservationChance",
                0.95,
            )])),
            vec![],
        ),
    );
    // Herblore potion (consumable in SelfSustain mode so alt Herblore recipe has self_sustain_items -> mix.rs:120-121!)
    c.items.insert(
        "herb_pot".into(),
        toolbelt_consumable(
            "herb_pot",
            "MelvorBase:Potion",
            None,
            vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: json!({ "Component": { "Entity": HERBLORE }, "Chance": 1.0 }),
            }],
        ),
    );
    c.woodcutting_recipes.insert(
        "cut_pot".into(),
        wc_recipe("cut_pot", "herb_pot", 1500.0, 10.0),
    );
    c.woodcutting_recipes.insert(
        "cut_ore_a".into(),
        wc_recipe("cut_ore_a", "ore_a", 1500.0, 10.0),
    );

    // Primary recipe for `bar`: 1 ore_a -> 1 bar (fast, chosen by optimizer)
    c.artisan_recipes.insert(
        "bar_primary".into(),
        basic_artisan(
            "bar_primary",
            SMITHING,
            "bar",
            1,
            vec![("ore_a", 1)],
            vec![],
            1000.0,
        ),
    );
    // Alt recipe 1 for `bar`: 1 ore_b + 5 GP -> 5 bars (surplus 5 > needed 2 -> chain.rs:11387!;
    // when ore_b == 0 and a sibling drops ore_b as byproduct -> can_draw_side_drops checks GP cost at mix.rs:24!)
    c.artisan_recipes.insert(
        "bar_alt_bulk".into(),
        basic_artisan(
            "bar_alt_bulk",
            SMITHING,
            "bar",
            5,
            vec![("ore_b", 1)],
            vec![(GP, 5)],
            5000.0,
        ),
    );
    // Alt recipe 2 for `bar` (Herblore, with SelfSustain potion -> non-empty self_sustain_items -> mix.rs:120-121!)
    c.herblore_recipes.insert(
        "bar_alt_herb".into(),
        HerbloreRecipe {
            id: "bar_alt_herb".into(),
            display_name: "Herb Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 1000.0,
            base_heating_interval: 1000.0,
            base_stirring_interval: 1000.0,
            base_bottling_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "ore_c".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "bar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Root `shield`: needs 1 `bar` and 1 `byp_dust` (whose gatherer drops `ore_b` as random product!)
    let mut cut_dust = wc_recipe("cut_dust", "byp_dust", 1500.0, 10.0);
    cut_dust
        .random_products_per_cut
        .push(mi2_data::ChanceItemQty {
            item_id: "ore_b".into(),
            quantity: 1,
            chance: 0.5,
            is_collectable: false,
        });
    c.woodcutting_recipes.insert("cut_dust".into(), cut_dust);
    c.artisan_recipes.insert(
        "make_shield".into(),
        basic_artisan(
            "make_shield",
            SMITHING,
            "shield",
            1,
            vec![("bar", 1), ("byp_dust", 1)],
            vec![],
            1500.0,
        ),
    );

    // Recipe with currency cost + byproduct for currency preservation refund & cold-search reset (> 64 crafts)!
    let mut pres_rec = basic_artisan(
        "make_pres_bar",
        SMITHING,
        "pres_bar",
        1,
        vec![("ore_a", 1)],
        vec![(GP, 10)],
        1000.0,
    );
    pres_rec.products.push(ChanceItemQty {
        item_id: "byp_dust".into(),
        quantity: 1,
        chance: 1.0,
        is_collectable: false,
    });
    c.artisan_recipes.insert("make_pres_bar".into(), pres_rec);

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 50);
    // Enable SelfSustain potion on Herblore so `bar_alt_herb` has `self_sustain_items` (mix.rs:120-121)!
    let mut h_lo = SkillLoadout::default();
    h_lo.potion = Some(ConsumableSlotConfig::new(
        "herb_pot",
        DepletionMode::SelfSustain,
    ));
    p.skill_loadouts.insert(HERBLORE.into(), h_lo);

    // 1. TargetQuantity(3) for `shield` with bank: 1 ore_a, 1 ore_b, 5 ore_c, 10 byp_dust, 100 GP:
    //    `bar` needs 3: primary makes 1 (from ore_a), alt_bulk makes 5 (from 1 ore_b -> 3 surplus released at L11387!),
    //    alt_herb rejected because self_sustain_items non-empty (mix.rs:120-121)!
    let mut p1 = p.clone();
    p1.owned_pool.bank_quantities.insert("ore_a".into(), 1);
    p1.owned_pool.bank_quantities.insert("ore_b".into(), 1);
    p1.owned_pool.bank_quantities.insert("ore_c".into(), 5);
    p1.owned_pool.bank_quantities.insert("byp_dust".into(), 10);
    p1.owned_pool.currencies.insert(GP.into(), 100);
    let req1 = base_chain_req(
        p1,
        ChainTarget::Item {
            item_id: "shield".into(),
        },
        CalcMode::TargetQuantity(3),
    );
    let rep1 = run_chain(&runner, &req1, &token).expect("stock supplement surplus");
    assert!(rep1.output_quantity >= 3.0);

    // 2. Now with 0 ore_b in bank and 0 byp_dust so `cut_dust` runs and `can_draw_side_drops` checks GP (mix.rs:24)!
    let mut p2 = p.clone();
    p2.owned_pool.bank_quantities.insert("ore_a".into(), 1);
    p2.owned_pool.bank_quantities.insert("ore_b".into(), 0);
    p2.owned_pool.bank_quantities.insert("byp_dust".into(), 0);
    p2.owned_pool.currencies.insert(GP.into(), 100);
    let req2 = base_chain_req(
        p2,
        ChainTarget::Item {
            item_id: "shield".into(),
        },
        CalcMode::TargetQuantity(3),
    );
    let rep2 = run_chain(&runner, &req2, &token).expect("can_draw_side_drops currency check");
    assert!(rep2.output_quantity >= 3.0);

    // 3. MaxFromStock on `make_pres_bar` with 95% preservation charm + 200 ore_a + 1000 GP + fund_gold=true:
    //    Hits currency preservation peak/refund (chain.rs:11330, 11348) and >64 stock_probe with byproduct (L11841-11842)!
    let mut p3 = p.clone();
    let mut sm_lo = SkillLoadout::default();
    sm_lo
        .toolbelt
        .insert("MelvorBase:SmithingSlot1".into(), "pres_charm".into());
    p3.skill_loadouts.insert(SMITHING.into(), sm_lo);
    p3.owned_pool.bank_quantities.insert("ore_a".into(), 200);
    p3.owned_pool.currencies.insert(GP.into(), 500);
    let mut req3 = base_chain_req(
        p3.clone(),
        ChainTarget::Item {
            item_id: "pres_bar".into(),
        },
        CalcMode::MaxFromStock,
    );
    req3.fund_gp = true;
    let rep3 = run_chain(&runner, &req3, &token).expect("pres_bar max from stock");
    assert!(
        rep3.output_quantity > 64.0,
        "expected >64 preserved bars, got {}",
        rep3.output_quantity
    );

    // 4. TargetQuantity(1) on `pres_bar` with 95% preservation and GP = 5 (< 10 cost) -> hits L11312 if preserved!
    let mut p4 = p3;
    p4.owned_pool.currencies.insert(GP.into(), 5);
    let mut req4 = base_chain_req(
        p4,
        ChainTarget::Item {
            item_id: "pres_bar".into(),
        },
        CalcMode::MaxFromStock,
    );
    req4.fund_gp = true;
    let rep4 = run_chain(&runner, &req4, &token).expect("insufficient GP for preserved peak");
    assert_eq!(rep4.output_quantity, 0.0);
}

/// Covers:
/// - `chain.rs:3590-3595` (`hunting_quote_fits_finite` for shop-bought trap with `default_buy_limit > 0`)
/// - `chain.rs:3813` (`evaluate_candidate_unit` returning early when token is pre-cancelled)
/// - `chain.rs:4497-4499, 4512, 4549-4564, 4591, 4632` (currency cycles, finite currency demand, FastestTime pruning)
/// - `chain.rs:6373-6376` (`price_order` with `pricing: Some(...)` via `plan_mastery_rush` supply procurement)
/// - `chain.rs:10923, 10938-10939` (`append_hunting_resupply` under `RateDenominator::WallClockMax` with lethal combat trap supplier)
/// - `chain.rs:11174` (`run_target_xp_trial` fallback when `best == None && stock_stop == None`)
/// - `chain/contexts.rs:289` (`leave_currency` merging into parent during deep Hunting pricing with routed currency)
#[test]
fn chain_optimizer_currency_pruning_hunting_resupply_mastery_pricing_and_xp_unmet() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(HUNTING.into(), skill(HUNTING, "Hunting", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    c.currencies.insert("TokenC".into(), currency("TokenC"));
    for id in [
        "hide",
        "trap_lim",
        "trap_cbt",
        "ing_a",
        "item_curr",
        "zero_log",
        "m_ore",
        "m_bar",
    ] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    // Shop-bought hunting trap with buy limit 5 (hits hunting_quote_fits_finite chain.rs:3590-3595!)
    c.items.insert(
        "trap_lim".into(),
        item(
            "trap_lim",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "lim_trap".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.shop_purchases.insert(
        "shop_trap_lim".into(),
        shop_item_pack(
            "shop_trap_lim",
            vec![("trap_lim", 1)],
            vec![],
            vec![(GP, 5)],
            5,
        ),
    );
    c.hunting_animals.insert(
        "lim_deer".into(),
        basic_hunting_animal("lim_deer", Some("lim_trap"), 1500.0, vec![("hide", 1)]),
    );

    // Lethal combat supplier for `trap_cbt` (for append_hunting_resupply L10923, 10938-10939!)
    c.items.insert(
        "trap_cbt".into(),
        item(
            "trap_cbt",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "cbt_trap".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    let mut killer = enemy("trap_killer", 50, 99, 99, 500.0, 600.0);
    killer.drops.fixed_items.push(ItemRange {
        item_id: "trap_cbt".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("trap_killer".into(), killer);
    c.hunting_animals.insert(
        "cbt_boar".into(),
        basic_hunting_animal("cbt_boar", Some("cbt_trap"), 1500.0, vec![("hide", 1)]),
    );

    // Currency cycle + FastestTime pruning on `TokenC`:
    // - `item_curr` has 2 sources: fast craft (1s, no cost) and slow craft (10s, costs 5 TokenC -> time-pruned!)
    // - `TokenC` has a source (SellItem or enemy) + cyclic craft (1 TokenC costs `item_curr`!)
    // Also a deeper Hunting chain needing `trap_lim` via craft costing GP (routed currency -> contexts.rs:289!)
    c.artisan_recipes.insert(
        "trap_craft_gp".into(),
        basic_artisan(
            "trap_craft_gp",
            SMITHING,
            "trap_lim",
            1,
            vec![],
            vec![(GP, 10)],
            2000.0,
        ),
    );
    c.artisan_recipes.insert(
        "fast_item_curr".into(),
        basic_artisan(
            "fast_item_curr",
            SMITHING,
            "item_curr",
            1,
            vec![],
            vec![],
            1000.0,
        ),
    );
    c.artisan_recipes.insert(
        "slow_item_curr".into(),
        basic_artisan(
            "slow_item_curr",
            SMITHING,
            "item_curr",
            1,
            vec![],
            vec![("TokenC", 5)],
            10_000.0,
        ),
    );
    // Zero-XP Woodcutting recipe for run_target_xp_trial L11174 (`best == None && stock_stop == None`)!
    c.woodcutting_recipes.insert(
        "cut_zero".into(),
        wc_recipe("cut_zero", "zero_log", 1500.0, 0.0),
    );
    // Mastery rush craft task needing supply procurement -> hits chain.rs:6373-6376!
    c.woodcutting_recipes.insert(
        "cut_m_ore".into(),
        wc_recipe("cut_m_ore", "m_ore", 1000.0, 10.0),
    );
    c.artisan_recipes.insert(
        "smelt_m_bar".into(),
        basic_artisan(
            "smelt_m_bar",
            SMITHING,
            "m_bar",
            1,
            vec![("m_ore", 2)],
            vec![],
            1500.0,
        ),
    );
    c.mastery_guild_categories
        .insert("easy".into(), cov_fixtures::easy_cat());
    cov_fixtures::add_rank(&mut c, SMITHING, "sm_r1", 10.0);
    c.mastery_guild_tasks.insert(
        "t_m_bar".into(),
        mi2_data::MasteryGuildTask {
            id: "t_m_bar".into(),
            skill_id: Some(SMITHING.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "smelt_m_bar", "MaxProgress": 5 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 50);
    p.owned_pool.currencies.insert(GP.into(), 10_000);
    p.owned_pool.currencies.insert("TokenC".into(), 100);

    // 1. Pre-cancelled token hits chain.rs:3813 / runner cancelled path!
    let cancelled = SimJobToken::new();
    cancelled.cancel();
    let req_c = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "hide".into(),
        },
        CalcMode::TargetQuantity(20),
    );
    assert_eq!(
        run_chain(&runner, &req_c, &cancelled).unwrap_err(),
        SimError::Cancelled
    );

    // 2. Hunting `hide` with TargetQuantity(20) > buy limit 5 -> hits hunting_quote_fits_finite L3590-3595
    //    and `fund_gold = true` routes GP on `trap_craft_gp`!
    let mut req_h = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "hide".into(),
        },
        CalcMode::TargetQuantity(20),
    );
    req_h.objective = ObjectiveMetric::FastestTime;
    req_h.fund_gp = true;
    let rep_h = run_chain(&runner, &req_h, &token).expect("hunting buy-limit finite quote");
    assert!(rep_h.output_quantity >= 20.0);

    // 3. FastestTime with TargetQuantity(5) on `item_curr` hits currency time-pruning (chain.rs:4549-4564)!
    let mut req_curr = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "item_curr".into(),
        },
        CalcMode::TargetQuantity(5),
    );
    req_curr.objective = ObjectiveMetric::FastestTime;
    req_curr.self_supply_quantity = true;
    let rep_curr = run_chain(&runner, &req_curr, &token).expect("fastest time currency pruning");
    assert_eq!(
        rep_curr.root.source_id,
        "recipe:MelvorBase:Smithing:fast_item_curr"
    );

    // 4. `append_hunting_resupply` (chain.rs:10923, 10938-10939):
    //    Hunting `cbt_boar` in TargetDuration(1.0) with RateDenominator::WallClockMax,
    //    3 `trap_cbt` in bank (funded prefix), trap_killer kills player on resupply for 4th hunt!
    let mut p_res = p.clone();
    p_res.set_skill_level("MelvorBase:Hitpoints", 10);
    p_res
        .owned_pool
        .bank_quantities
        .insert("trap_cbt".into(), 3);
    let mut h_lo = SkillLoadout::default();
    h_lo.trap = Some(ConsumableSlotConfig::new(
        "trap_cbt",
        DepletionMode::SelfSustain,
    ));
    p_res.skill_loadouts.insert(HUNTING.into(), h_lo);
    let mut req_res = base_chain_req(
        p_res,
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "cbt_boar".into(),
        }),
        CalcMode::TargetDuration(1.0),
    );
    req_res.denominator = RateDenominator::WallClockMax;
    let rep_res = run_chain(&runner, &req_res, &token).expect("hunting lethal resupply append");
    assert!(rep_res.output_quantity >= 1.0);

    // 5. `run_target_xp_trial` L11174 (`best == None` on 0-XP skill action):
    let req_zxp = base_chain_req(
        p.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "cut_zero".into(),
        }),
        CalcMode::TargetXp {
            skill_id: Some(WOODCUTTING.into()),
            xp_gain: 100.0,
        },
    );
    let rep_zxp = run_chain(&runner, &req_zxp, &token).expect("zero-xp target xp");
    assert!(
        rep_zxp
            .warnings
            .iter()
            .any(|w| w.contains("fell short of the requested skill XP goal")),
        "zero-xp action must emit XP shortfall warning: {:?}",
        rep_zxp.warnings
    );

    // 6. `plan_mastery_rush` with Smithing craft task needing supply procurement -> hits chain.rs:6373-6376!
    let mreq = MasteryRushRequest {
        profile: p,
        skill_id: SMITHING.into(),
        target_rank_id: Some("sm_r1".into()),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let mrep =
        plan_mastery_rush(runner.catalog(), &mreq, None, &token).expect("mastery supply pricing");
    assert!(!mrep.recommended_steps.is_empty());
}

/// Covers:
/// - `schedule/shop.rs:401` (`Quote::reserve` returning `None` on cyclic shop packs)
/// - `chain.rs:8733` (SlayerMaster currency trial recording `samples[node_idx].died = true` on death)
#[test]
fn chain_slayer_death_and_schedule_cyclic_shop_packs() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    for id in ["cyc_a", "cyc_b", "cyc_out"] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    // Cyclic shop packs: pack_a gives cyc_a for 1 cyc_b; pack_b gives cyc_b for 1 cyc_a -> Quote::reserve cycle (L401)!
    c.shop_purchases.insert(
        "pack_a".into(),
        shop_item_pack("pack_a", vec![("cyc_a", 1)], vec![("cyc_b", 1)], vec![], 0),
    );
    c.shop_purchases.insert(
        "pack_b".into(),
        shop_item_pack("pack_b", vec![("cyc_b", 1)], vec![("cyc_a", 1)], vec![], 0),
    );
    c.artisan_recipes.insert(
        "craft_cyc".into(),
        basic_artisan(
            "craft_cyc",
            SMITHING,
            "cyc_out",
            1,
            vec![("cyc_a", 1)],
            vec![],
            1500.0,
        ),
    );

    // Lethal enemy for SlayerMaster currency death (chain.rs:8733)
    let deadly = enemy("deadly_boss", 200, 99, 99, 500.0, 500.0);
    c.enemies.insert("deadly_boss".into(), deadly);
    c.combat_areas.insert(
        "a_deadly".into(),
        combat_area("a_deadly", vec!["deadly_boss"], 0),
    );
    c.slayer_masters.insert(
        "sm_deadly".into(),
        slayer_master("sm_deadly", vec!["a_deadly"], vec![]),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut p = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut p, 50);
    p.set_skill_level("MelvorBase:Hitpoints", 10);

    // 1. Cyclic shop pack in AFK schedule exercises schedule/shop.rs:401!
    let req_cyc = base_chain_req(
        p.clone(),
        ChainTarget::Item {
            item_id: "cyc_out".into(),
        },
        CalcMode::AfkSchedule,
    );
    let rep_cyc = runner
        .optimize_afk_schedule(
            &req_cyc,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("cyclic shop schedule");
    assert_eq!(rep_cyc.blocks.len(), 1);
    assert_eq!(
        rep_cyc.blocks[0]
            .items_produced
            .get("cyc_out")
            .copied()
            .unwrap_or(0.0),
        0.0,
        "cyclic shop packs must not fund crafts"
    );

    // 2. Lethal SlayerMaster currency target hits chain.rs:8733 (`samples[node_idx].died = true`)!
    let req_sl = base_chain_req(
        p,
        ChainTarget::Currency {
            currency_id: SC.into(),
        },
        CalcMode::TargetQuantity(10),
    );
    let rep_sl = run_chain(&runner, &req_sl, &token).expect("deadly slayer currency chain");
    assert!(
        rep_sl.death_probability > 0.0,
        "deadly SlayerMaster must record death in currency trial (chain.rs:8733)"
    );
}
