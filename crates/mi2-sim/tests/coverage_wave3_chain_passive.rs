#![allow(clippy::field_reassign_with_default)]

//! Wave 3A coverage tests targeting remaining uncovered production spans across:
//! - `passive.rs`
//! - `chain.rs` & submodules (`chain/order.rs`, `chain/stock.rs`, `chain/access.rs`,
//!   `chain/stock/pricing.rs`, `chain/stock/mix.rs`, `chain/openables.rs`,
//!   `chain/displacement.rs`, `chain/probes.rs`, `chain/contexts.rs`)
//! - `schedule.rs` & submodules (`schedule/stock.rs`, `schedule/shop.rs`,
//!   `schedule/production.rs`, `schedule/fight.rs`)

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cov_fixtures::{
    GP, SC, add_combat_foundation, combat_area, comp_mod, currency, dungeon, enemy, equip_item,
    item, req_level, set_all_levels, shop_unlock, simple_agility_course, skill, slayer_master,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingCrop, FarmingPlotAssignment,
    PlayerProfile, RanchingAnimalSlot, RanchingAnimalSnapshot, RanchingEnclosureAssignment,
    RanchingLandSnapshot, RanchingSnapshot, SkillLoadout, SlayerMasterConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, AgilityTechnique, ArtisanRecipe,
    ChanceItemQty, CombatStatsBlock, CompostCapability, CookingRecipe, CostBundle, CurrencyQty,
    CurrencyRange, DropPool, FarmingCategory, FarmingPlot, FarmingRecipe, FishingRecipe,
    FoodCapability, GameCatalog, GrainMill, GrainMillRecipe, HerbloreRecipe, HuntingAnimal,
    HuntingTrapCapability, Imbuement, Item, ItemCapabilities, ItemQty, ItemRange, ItemUpgrade,
    MagicSpell, MiningRecipe, ModifierBundle, OpenableCapability, Prayer, RanchingAnimal,
    RanchingAnimalVariant, RanchingEnclosure, RanchingLand, RanchingVariantRef,
    SacrificialAnvilRewardMode, ShopProvides, ShopPurchase, SlayerBlockSlot, ThievingRecipe,
    TimedCompletionReward, ToolbeltCapability, TypedData, WeaponCapability, WeightedItemDrop,
    WoodcuttingRecipe,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainSimulationReport, ChainTarget, ObjectiveMetric,
    bury_reward_per_item, compute_distribution_summary, item_opportunity_value_gp,
    summarize_active_buffs,
};
use mi2_sim::combat::CombatTarget;
use mi2_sim::passive::{
    PassiveDemand, PassiveTarget, partition_passive_slots, simulate_passive_trial,
    simulate_passive_trial_at,
};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
use mi2_sim::skills::SkillActionTarget;
use mi2_sim::stats::{AggregatedStats, ModifierContribution, ModifierSourceKind, StatBreakdown};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

const PRAYER_PTS: &str = "MelvorBase:PrayerPoints";
const FARMING: &str = "MelvorBase:Farming";
const RANCHING: &str = "MelvorBase:Ranching";
const SMITHING: &str = "MelvorBase:Smithing";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const MINING: &str = "MelvorBase:Mining";
const FISHING: &str = "MelvorBase:Fishing";
const COOKING: &str = "MelvorBase:Cooking";
const HERBLORE: &str = "MelvorBase:Herblore";
const FIREMAKING: &str = "MelvorBase:Firemaking";
const THIEVING: &str = "MelvorBase:Thieving";
const HUNTING: &str = "MelvorBase:Hunting";
const AGILITY: &str = "MelvorBase:Agility";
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

fn basic_thieving(
    id: &str,
    prod_id: Option<&str>,
    currency: Option<(&str, i64)>,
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
        base_currency_loot_chance: if currency.is_some() { 1.0 } else { 0.0 },
        currency_reward: currency.map(|(cid, qty)| CurrencyRange {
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

fn basic_hunting_animal(
    id: &str,
    trap_type: &str,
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
        trap_type: Some(trap_type.into()),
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

fn ranching_base_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    c.skills
        .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.items
        .insert("feed".into(), item("feed", 1, Default::default()));
    c.items
        .insert("wool".into(), item("wool", 5, Default::default()));
    c.items
        .insert("milk".into(), item("milk", 8, Default::default()));
    c.items
        .insert("plank".into(), item("plank", 4, Default::default()));
    c.ranching_animal_variants.insert(
        "var_base".into(),
        RanchingAnimalVariant {
            id: "var_base".into(),
            display_name: "Base".into(),
            icon: String::new(),
            requirements: vec![],
            self_bonuses: vec![],
            global_bonuses: None,
        },
    );
    c.ranching_animal_variants.insert(
        "var_unlocked".into(),
        RanchingAnimalVariant {
            id: "var_unlocked".into(),
            display_name: "Unlocked".into(),
            icon: String::new(),
            requirements: vec![req_level(RANCHING, 1)],
            self_bonuses: vec![comp_mod("MelvorBase:RanchingAction", "FlatHappiness", 50.0)],
            global_bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![],
                combat_effect: vec![json!({"id": "ce_ranch"})],
            }),
        },
    );
    c.ranching_animal_variants.insert(
        "var_locked".into(),
        RanchingAnimalVariant {
            id: "var_locked".into(),
            display_name: "Locked".into(),
            icon: String::new(),
            requirements: vec![req_level(RANCHING, 99)],
            self_bonuses: vec![],
            global_bonuses: None,
        },
    );
    c.ranching_lands.insert(
        "land1".into(),
        RanchingLand {
            id: "land1".into(),
            display_name: "Land 1".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "enc1".into(),
        RanchingEnclosure {
            id: "enc1".into(),
            display_name: "Enc 1".into(),
            icon: String::new(),
            category: None,
            animals: vec!["sheep".into()],
            animal_limit: 4,
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "plank".into(),
                    quantity: 2,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 50,
                }],
            },
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "sheep".into(),
        RanchingAnimal {
            id: "sheep".into(),
            display_name: "Sheep".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 20.0,
            purchase_costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 100,
                }],
            },
            base_variant_interval: 30_000.0,
            lifespan_interval: 7_200_000.0,
            product_interval: 1_800_000.0,
            base_variant: Some("var_base".into()),
            variants: vec![
                RanchingVariantRef {
                    variant_id: "var_unlocked".into(),
                    weight: 10.0,
                },
                RanchingVariantRef {
                    variant_id: "var_locked".into(),
                    weight: 10.0,
                },
            ],
            products: vec![ItemQty {
                item_id: "wool".into(),
                quantity: 2,
            }],
            eats: vec![ItemQty {
                item_id: "feed".into(),
                quantity: 1,
            }],
            treats: vec![],
            requires_pets: true,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c
}

// ============================================================================
// GROUP A: passive.rs
// ============================================================================

#[test]
fn passive_serde_builders_and_schedule_edge_cases() {
    // 1. Serde default_true (L55-57)
    let raw = json!({
        "demand_id": "d1",
        "target": { "Farming": { "recipe_id": "wheat_r" } },
        "target_quantity": 5
    });
    let parsed: PassiveDemand = serde_json::from_value(raw).expect("parse PassiveDemand");
    assert!(parsed.use_treats, "use_treats should default to true");
    assert!(
        parsed.assume_infinite_inputs,
        "assume_infinite_inputs should default to true"
    );

    // 2. with_water & with_automated builders (L250-258)
    let d_water = PassiveDemand::farming("wheat_r", 4)
        .with_water(true)
        .with_automated(false);
    assert_eq!(d_water.water_override, Some(true));
    assert_eq!(d_water.automated_override, Some(false));

    // Build a small Farming catalog to exercise passive_active_hours_at & advance_passive_timer
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.currencies.insert(GP.into(), currency(GP));
    c.items
        .insert("seed".into(), item("seed", 1, Default::default()));
    c.items
        .insert("wheat".into(), item("wheat", 2, Default::default()));
    c.farming_categories
        .insert("allot".into(), farming_cat("allot", true, true));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "allot"));
    c.farming_recipes.insert(
        "wheat_r".into(),
        farming_recipe("wheat_r", "allot", "seed", "wheat", 7_200_000.0),
    );
    let c = finalize(c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(FARMING, 50);
    profile.unlocked_farming_plots.insert("p1".into());
    profile.farming.plot_assignments.insert(
        "p1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("wheat_r".into()),
            auto_plant: true,
            auto_harvest: true,
            auto_water: false,
            ..Default::default()
        },
    );
    profile.offline_cap_hours = Some(1.0);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7);

    // Repeating schedule starting mid-second block via simulate_passive_trial_at (L492-505, L666-668, L706)
    let rep_sched = AfkSchedule::Repeating(vec![3.0, 2.0]);
    let plan_rep = partition_passive_slots(
        &c,
        &profile,
        &[d_water.clone().with_duration_hours(20.0)],
        &rep_sched,
        false,
    );
    let out_rep = simulate_passive_trial_at(&c, &profile, &plan_rep, &mut rng, 3.5);
    assert!(
        out_rep.products.get("wheat").copied().unwrap_or(0) > 0,
        "Repeating schedule with offline cap should harvest wheat"
    );

    // Repeating empty blocks (cycle <= 0 -> L494-495, L540, L584, L643)
    let empty_rep = AfkSchedule::Repeating(vec![]);
    let plan_empty = partition_passive_slots(
        &c,
        &profile,
        &[PassiveDemand::farming("wheat_r", 4).with_duration_hours(10.0)],
        &empty_rep,
        false,
    );
    let out_empty = simulate_passive_trial(&c, &profile, &plan_empty, &mut rng);
    assert!(out_empty.products.get("wheat").copied().unwrap_or(0) >= 4);

    // SingleWindow with hours=0.0 (L506, L525, L571, L619)
    let zero_win = AfkSchedule::SingleWindow {
        hours: 0.0,
        offline_cap_hours: Some(1.0),
    };
    let plan_zw = partition_passive_slots(
        &c,
        &profile,
        &[PassiveDemand::farming("wheat_r", 4).with_duration_hours(10.0)],
        &zero_win,
        false,
    );
    let out_zw = simulate_passive_trial(&c, &profile, &plan_zw, &mut rng);
    assert!(out_zw.products.get("wheat").copied().unwrap_or(0) >= 4);

    // SingleWindow with cap >= hours (L619)
    let big_cap = AfkSchedule::SingleWindow {
        hours: 2.0,
        offline_cap_hours: Some(4.0),
    };
    let plan_bc = partition_passive_slots(
        &c,
        &profile,
        &[PassiveDemand::farming("wheat_r", 4).with_duration_hours(10.0)],
        &big_cap,
        false,
    );
    let out_bc = simulate_passive_trial(&c, &profile, &plan_bc, &mut rng);
    assert!(out_bc.products.get("wheat").copied().unwrap_or(0) >= 4);

    // Continuous with offline_cap_hours set (L506, L616)
    let plan_cont = partition_passive_slots(
        &c,
        &profile,
        &[PassiveDemand::farming("wheat_r", 4).with_duration_hours(10.0)],
        &AfkSchedule::Continuous,
        false,
    );
    let out_cont = simulate_passive_trial(&c, &profile, &plan_cont, &mut rng);
    assert!(out_cont.products.get("wheat").copied().unwrap_or(0) >= 4);

    // GrainMill edge cases (L2031, L2604, L1497, L1558, L5189, L5236)
    let mut cm = GameCatalog::default();
    cm.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    cm.currencies.insert(GP.into(), currency(GP));
    cm.items
        .insert("wheat".into(), item("wheat", 2, Default::default()));
    cm.items
        .insert("flour".into(), item("flour", 4, Default::default()));
    cm.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill 1".into(),
            icon: String::new(),
            storage_items: vec!["wheat".into()],
            requirements: vec![],
        },
    );
    cm.grain_mill_recipes.insert(
        "flour_r".into(),
        GrainMillRecipe {
            id: "flour_r".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "wheat".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let cm = finalize(cm);
    let mut mp = PlayerProfile::default();
    mp.set_skill_level(FARMING, 50);
    let gm_zero = partition_passive_slots(
        &cm,
        &mp,
        &[
            PassiveDemand::grain_mill("flour_r", 0).with_slot_override(0),
            PassiveDemand::grain_mill("missing_gm", 3),
        ],
        &AfkSchedule::SingleWindow {
            hours: 0.25,
            offline_cap_hours: None,
        },
        false,
    );
    assert!(gm_zero.allocations[0].assigned_slots.is_empty());
    let gm_out_missing = simulate_passive_trial(&cm, &mp, &gm_zero, &mut rng);
    assert_eq!(
        gm_out_missing.products.get("flour").copied().unwrap_or(0),
        0
    );

    // Frequent check-ins (0.05h) so hopper is still full at check-in (L1558, L5236)
    let gm_full = partition_passive_slots(
        &cm,
        &mp,
        &[PassiveDemand::grain_mill("flour_r", 4).with_duration_hours(6.0)],
        &AfkSchedule::SingleWindow {
            hours: 0.05,
            offline_cap_hours: None,
        },
        false,
    );
    let gm_res = simulate_passive_trial(&cm, &mp, &gm_full, &mut rng);
    assert!(gm_res.products.get("flour").copied().unwrap_or(0) >= 4);
}

#[test]
fn passive_farming_displacement_preservation_and_depletion_rebuilds() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), skill(FARMING, "Farming", false));
    c.currencies.insert(GP.into(), currency(GP));
    for id in [
        "seed_a",
        "seed_b",
        "crop_a",
        "crop_b",
        "compost",
        "water_item",
    ] {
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
    c.items.insert(
        "xp_jar".into(),
        toolbelt_consumable(
            "xp_jar",
            "FarmingSlot1",
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:FarmingAction",
                "FlatProductQuantity",
                1.0,
            )])),
            vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: json!({}),
            }],
        ),
    );
    c.items.insert(
        "plant_jar".into(),
        toolbelt_consumable(
            "plant_jar",
            "FarmingSlot2",
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:FarmingAction",
                "FlatProductQuantity",
                1.0,
            )])),
            vec![TypedData {
                kind: "MelvorBase:FarmingRecipePlanted".into(),
                data: json!({}),
            }],
        ),
    );
    c.items.insert(
        "miss_jar".into(),
        toolbelt_consumable(
            "miss_jar",
            "FarmingSlot3",
            None,
            vec![
                TypedData {
                    kind: "MelvorBase:GainExperience".into(),
                    data: json!({ "Entity": "MelvorBase:Mining" }),
                },
                TypedData {
                    kind: "MelvorBase:GainExperience".into(),
                    data: json!({ "Chance": 0.0 }),
                },
            ],
        ),
    );
    c.items.insert(
        "static_tool".into(),
        toolbelt_consumable("static_tool", "FarmingSlot4", None, vec![]),
    );
    c.items.insert(
        "pres_jar".into(),
        toolbelt_consumable(
            "pres_jar",
            "FarmingSlot5",
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Toolbelt",
                "PreservationChance",
                100.0,
            )])),
            vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: json!({}),
            }],
        ),
    );

    c.farming_categories
        .insert("allot".into(), farming_cat("allot", true, true));
    c.farming_categories.insert(
        "MelvorBase:Distillery".into(),
        farming_cat("MelvorBase:Distillery", false, false),
    );
    for pid in ["p1", "p2", "p3", "p4"] {
        c.farming_plots
            .insert(pid.into(), farming_plot(pid, "allot"));
    }

    let mut rec_a = farming_recipe("rec_a", "allot", "seed_a", "crop_a", 3_600_000.0);
    rec_a.ingredients.currencies.push(CurrencyQty {
        currency_id: GP.into(),
        quantity: 5,
    });
    rec_a.automation_costs = CostBundle {
        items: vec![ItemQty {
            item_id: "water_item".into(),
            quantity: 1,
        }],
        currencies: vec![],
    };
    c.farming_recipes.insert("rec_a".into(), rec_a);

    let mut rec_empty_bonus =
        farming_recipe("rec_empty_b", "allot", "seed_b", "crop_b", 3_600_000.0);
    rec_empty_bonus.bonuses_when_grown = Some(ModifierBundle::default());
    c.farming_recipes
        .insert("rec_empty_b".into(), rec_empty_bonus);

    let mut rec_grown = farming_recipe("rec_grown", "allot", "seed_b", "crop_b", 3_600_000.0);
    rec_grown.bonuses_when_grown = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:FarmingAction",
        "FlatProductQuantity",
        1.0,
    )]));
    c.farming_recipes.insert("rec_grown".into(), rec_grown);

    c.farming_recipes.insert(
        "rec_dist".into(),
        farming_recipe(
            "rec_dist",
            "MelvorBase:Distillery",
            "seed_a",
            "crop_a",
            3_600_000.0,
        ),
    );
    c.farming_recipes.insert(
        "rec_nocat".into(),
        farming_recipe("rec_nocat", "no_such_cat", "seed_a", "crop_a", 3_600_000.0),
    );
    let mut pres_shop = shop_unlock("shop_farm_pres", 1);
    pres_shop.provides.bonuses = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:FarmingAction",
        "PreservationChance",
        100.0,
    )]));
    c.shop_purchases.insert("shop_farm_pres".into(), pres_shop);
    let c = finalize(c);

    // 1. Preservation refund on plant with !assume_infinite_inputs (L5140-5147) +
    //    displaced_farming_bonus edge cases (L724, L735, L747) + Ready mismatch (L1115)
    let mut p = PlayerProfile::default();
    p.set_skill_level(FARMING, 50);
    p.shop_purchases.insert("shop_farm_pres".into(), 1);
    p.owned_pool.bank_quantities.insert("seed_a".into(), 2);
    p.owned_pool.currencies.insert(GP.into(), 10);
    for pid in ["p1", "p2", "p3"] {
        p.unlocked_farming_plots.insert(pid.into());
    }
    p.farming.plot_assignments.insert(
        "p1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("rec_a".into()),
            crop: Some(FarmingCrop::Ready {
                item_id: "crop_b".into(),
                quantity: 2,
                regrows_remaining: 0,
            }),
            auto_plant: true,
            auto_harvest: true,
            ..Default::default()
        },
    );
    p.farming.plot_assignments.insert(
        "p2".into(),
        FarmingPlotAssignment {
            recipe_id: Some("rec_empty_b".into()),
            providing_bonuses: true,
            ..Default::default()
        },
    );
    p.farming.plot_assignments.insert(
        "p3".into(),
        FarmingPlotAssignment {
            recipe_id: Some("rec_grown".into()),
            providing_bonuses: false,
            compost_item_id: Some("compost".into()),
            ..Default::default()
        },
    );
    p.unlocked_farming_plots.insert("p_ghost".into());
    p.farming.plot_assignments.insert(
        "p_ghost".into(),
        FarmingPlotAssignment {
            recipe_id: Some("rec_grown".into()),
            providing_bonuses: false,
            compost_item_id: Some("compost".into()),
            ..Default::default()
        },
    );

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(11);
    let plan_pres = partition_passive_slots(
        &c,
        &p,
        &[
            PassiveDemand::farming("rec_a", 8)
                .with_duration_hours(12.0)
                .with_assume_infinite_inputs(false),
            PassiveDemand::farming("rec_grown", 1).with_duration_hours(5.0),
        ],
        &AfkSchedule::Continuous,
        true,
    );
    let out_pres = simulate_passive_trial(&c, &p, &plan_pres, &mut rng);
    assert!(
        out_pres.products.get("crop_a").copied().unwrap_or(0) >= 8,
        "100% preserved farming should produce >=8 crop_a from just 2 seeds and 10 GP"
    );
    assert_eq!(
        out_pres
            .ingredients_consumed
            .get("seed_a")
            .copied()
            .unwrap_or(0),
        0,
        "100% preservation should refund seed_a"
    );

    // 2. Harvest GainExperience consumable depletion (L4690-4697) rebuilding imported_stats (L4155)
    //    and unwatered_fallback (L4219-4233) + plant depletion (L4483) + unwatered_fallback w/o compost (L4896)
    let mut p2 = PlayerProfile::default();
    p2.set_skill_level(FARMING, 50);
    p2.unlocked_farming_plots.insert("p1".into());
    p2.unlocked_farming_plots.insert("p2".into());
    p2.owned_pool.bank_quantities.insert("seed_a".into(), 20);
    p2.owned_pool.bank_quantities.insert("compost".into(), 20);
    p2.owned_pool.currencies.insert(GP.into(), 500);
    p2.owned_pool.bank_quantities.insert("water_item".into(), 0);
    p2.owned_pool.bank_quantities.insert("xp_jar".into(), 2);
    p2.owned_pool.bank_quantities.insert("plant_jar".into(), 1);
    p2.owned_pool.bank_quantities.insert("miss_jar".into(), 5);
    p2.owned_pool.bank_quantities.insert("pres_jar".into(), 5);

    p2.farming.plot_assignments.insert(
        "p1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("rec_a".into()),
            crop: Some(FarmingCrop::Growing { ticks_left: 600 }),
            is_watered: true,
            auto_water: true,
            auto_plant: true,
            auto_harvest: true,
            auto_compost: true,
            compost_item_id: Some("compost".into()),
            ..Default::default()
        },
    );
    p2.farming.plot_assignments.insert(
        "p2".into(),
        FarmingPlotAssignment {
            recipe_id: Some("rec_a".into()),
            auto_water: true,
            auto_plant: true,
            auto_harvest: true,
            ..Default::default()
        },
    );

    let mut farm_lo = SkillLoadout::default();
    farm_lo
        .toolbelt
        .insert("FarmingSlot1".into(), "xp_jar".into());
    farm_lo
        .toolbelt
        .insert("FarmingSlot2".into(), "plant_jar".into());
    farm_lo
        .toolbelt
        .insert("FarmingSlot3".into(), "miss_jar".into());
    farm_lo
        .toolbelt
        .insert("FarmingSlot4".into(), "static_tool".into());
    farm_lo.extra_consumables.insert(
        "DifferentSlotKey".into(),
        ConsumableSlotConfig::new("xp_jar", DepletionMode::Deplete),
    );
    farm_lo.extra_consumables.insert(
        "FarmingSlot2".into(),
        ConsumableSlotConfig::new("plant_jar", DepletionMode::Deplete),
    );
    farm_lo.extra_consumables.insert(
        "FarmingSlot3".into(),
        ConsumableSlotConfig::new("miss_jar", DepletionMode::Deplete),
    );
    p2.skill_loadouts.insert(FARMING.into(), farm_lo.clone());

    let plan_dep = partition_passive_slots(
        &c,
        &p2,
        &[PassiveDemand::farming("rec_a", 20)
            .with_duration_hours(12.0)
            .with_assume_infinite_inputs(false)],
        &AfkSchedule::Continuous,
        false,
    );
    let out_dep = simulate_passive_trial(&c, &p2, &plan_dep, &mut rng);
    assert_eq!(
        out_dep
            .consumables_consumed
            .get("xp_jar")
            .copied()
            .unwrap_or(0),
        2,
        "xp_jar should deplete across harvests and trigger rebuild_farming_plot_stats"
    );
    assert_eq!(
        out_dep
            .consumables_consumed
            .get("plant_jar")
            .copied()
            .unwrap_or(0),
        1,
        "plant_jar should deplete on plant and rebuild existing plot"
    );

    // Separate check with 100% Toolbelt::PreservationChance on pres_jar (L4021)
    let mut p_pres_jar = p2.clone();
    let mut lo_pj = SkillLoadout::default();
    lo_pj
        .toolbelt
        .insert("FarmingSlot5".into(), "pres_jar".into());
    lo_pj.extra_consumables.insert(
        "FarmingSlot5".into(),
        ConsumableSlotConfig::new("pres_jar", DepletionMode::Deplete),
    );
    p_pres_jar.skill_loadouts.insert(FARMING.into(), lo_pj);
    let plan_pj = partition_passive_slots(
        &c,
        &p_pres_jar,
        &[PassiveDemand::farming("rec_a", 6)
            .with_duration_hours(12.0)
            .with_assume_infinite_inputs(false)],
        &AfkSchedule::Continuous,
        false,
    );
    let out_pj = simulate_passive_trial(&c, &p_pres_jar, &plan_pj, &mut rng);
    assert_eq!(
        out_pj
            .consumables_consumed
            .get("pres_jar")
            .copied()
            .unwrap_or(0),
        0,
        "pres_jar has 100% Toolbelt::PreservationChance"
    );

    // 3. sync_with_shared_stocks depletion (L3869-3882)
    let mut p3 = PlayerProfile::default();
    p3.set_skill_level(FARMING, 50);
    p3.unlocked_farming_plots.insert("p1".into());
    p3.unlocked_farming_plots.insert("p2".into());
    p3.owned_pool.bank_quantities.insert("xp_jar".into(), 1);
    let mut lo3 = SkillLoadout::default();
    lo3.toolbelt.insert("FarmingSlot1".into(), "xp_jar".into());
    lo3.extra_consumables.insert(
        "FarmingSlot1".into(),
        ConsumableSlotConfig::new("xp_jar", DepletionMode::Deplete),
    );
    p3.skill_loadouts.insert(FARMING.into(), lo3);
    let plan_sync = partition_passive_slots(
        &c,
        &p3,
        &[
            PassiveDemand::farming("rec_a", 6)
                .with_demand_id("d_a")
                .with_slot_override(1),
            PassiveDemand::farming("rec_empty_b", 6)
                .with_demand_id("d_b")
                .with_slot_override(1),
        ],
        &AfkSchedule::Continuous,
        false,
    );
    let out_sync = simulate_passive_trial(&c, &p3, &plan_sync, &mut rng);
    assert_eq!(
        out_sync
            .consumables_consumed
            .get("xp_jar")
            .copied()
            .unwrap_or(0),
        1,
        "shared xp_jar should deplete once and sync_with_shared_stocks strips it from sibling demand"
    );

    // 4. Unknown recipe (L4124), Distillery (L4127), missing category (L4130)
    let mut plan_err = partition_passive_slots(
        &c,
        &p3,
        &[PassiveDemand::farming("rec_a", 2)],
        &AfkSchedule::Continuous,
        false,
    );
    for bad_id in ["no_such_rec", "rec_dist", "rec_nocat"] {
        plan_err.allocations[0].demand.target = PassiveTarget::Farming {
            recipe_id: bad_id.into(),
        };
        let out_bad = simulate_passive_trial(&c, &p3, &plan_err, &mut rng);
        assert!(out_bad.products.is_empty());
    }
}

#[test]
fn passive_ranching_breeding_first_pet_xp_variants_and_depletion() {
    let mut c = ranching_base_catalog();
    c.items.insert(
        "ranch_jar".into(),
        toolbelt_consumable(
            "ranch_jar",
            "RanchingSlot1",
            Some(mod_bundle(vec![
                comp_mod("MelvorBase:RanchingAction", "FlatHappiness", 40.0),
                comp_mod("MelvorBase:RanchingAction", "FoodPreservationChance", 100.0),
            ])),
            vec![TypedData {
                kind: "MelvorBase:GainExperience".into(),
                data: json!({}),
            }],
        ),
    );
    c.ranching_animals.insert(
        "immortal_cow".into(),
        RanchingAnimal {
            id: "immortal_cow".into(),
            display_name: "Immortal Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 0.0,
            product_interval: 0.0,
            base_variant: Some("var_base".into()),
            variants: vec![],
            products: vec![ItemQty {
                item_id: "milk".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "mayfly".into(),
        RanchingAnimal {
            id: "mayfly".into(),
            display_name: "Mayfly".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 30_000.0,
            product_interval: 15_000.0,
            base_variant: Some("var_base".into()),
            variants: vec![],
            products: vec![ItemQty {
                item_id: "milk".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "barren".into(),
        RanchingAnimal {
            id: "barren".into(),
            display_name: "Barren".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 1_800_000.0,
            base_variant: Some("var_base".into()),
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
    c.ranching_enclosures
        .get_mut("enc1")
        .unwrap()
        .animals
        .extend(["immortal_cow".into(), "mayfly".into(), "barren".into()]);
    c.ranching_lands.insert(
        "land_locked".into(),
        RanchingLand {
            id: "land_locked".into(),
            display_name: "Locked Land".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![req_level(RANCHING, 99)],
            display_requirements: vec![],
        },
    );
    let c = finalize(c);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(99);

    // 1. BREEDING (L6771-6822) + lag>0 wants_pets (L6147-6148, L6811-6815) +
    //    FoodPreservationChance (L6556) + variant reqs unlocked/locked (L1860, L1864, L5732, L5736) +
    //    displaced ranching count==0 / duplicate / combat_effect (L782, L794, L800) + locked land (L2056)
    let mut p_breed = PlayerProfile::default();
    p_breed.set_skill_level(RANCHING, 20);
    p_breed.unlocked_ranching_lands.insert("land1".into());
    p_breed
        .unlocked_ranching_enclosures
        .insert("land1".into(), "enc1".into());
    p_breed
        .unlocked_ranching_enclosures
        .insert("land_locked".into(), "enc1".into());
    p_breed.ranching.manual_checkin_lag_hours = 0.25;
    p_breed
        .owned_pool
        .bank_quantities
        .insert("feed".into(), 5000);
    p_breed
        .owned_pool
        .bank_quantities
        .insert("plank".into(), 500);
    p_breed.owned_pool.currencies.insert(GP.into(), 0);
    p_breed
        .owned_pool
        .bank_quantities
        .insert("ranch_jar".into(), 1);
    let mut ranch_lo = SkillLoadout::default();
    ranch_lo
        .toolbelt
        .insert("RanchingSlot1".into(), "ranch_jar".into());
    ranch_lo.extra_consumables.insert(
        "RanchingSlot1".into(),
        ConsumableSlotConfig::new("ranch_jar", DepletionMode::Deplete),
    );
    p_breed
        .skill_loadouts
        .insert(RANCHING.into(), ranch_lo.clone());

    let happy_sheep = |pet_ticks: f64| RanchingAnimalSnapshot {
        animal_id: "sheep".into(),
        variant_id: Some("var_unlocked".into()),
        active_treats: BTreeSet::new(),
        is_sick: false,
        hunger: 100.0,
        safety: 100.0,
        satisfaction: 100.0,
        wants_pets: false,
        pet_count: 1,
        lifespan_ticks: 1_000_000.0,
        variant_ticks: 0.0,
        pet_ticks,
    };
    p_breed.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "enc1".into(),
            animals: vec![
                RanchingAnimalSlot {
                    animal_id: "sheep".into(),
                    variant_id: Some("var_unlocked".into()),
                    count: 0,
                },
                RanchingAnimalSlot {
                    animal_id: "sheep".into(),
                    variant_id: Some("var_unlocked".into()),
                    count: 1,
                },
                RanchingAnimalSlot {
                    animal_id: "sheep".into(),
                    variant_id: Some("var_unlocked".into()),
                    count: 1,
                },
            ],
            auto_buy_animals: BTreeSet::new(),
            ..Default::default()
        },
    );
    p_breed.ranching.snapshot = Some(RanchingSnapshot {
        maintenance_ticks: None,
        food_ticks: None,
        product_ticks: None,
        treat_ticks: None,
        lands: BTreeMap::from([(
            "land1".to_string(),
            RanchingLandSnapshot {
                enclosure_id: "enc1".into(),
                maintenance: 100.0,
                custom_ticks: Some(10),
                breed_ticks: None,
                animals: vec![happy_sheep(200.0), happy_sheep(200.0)],
            },
        )]),
    });
    let plan_breed = partition_passive_slots(
        &c,
        &p_breed,
        &[PassiveDemand::ranching("sheep", Some("wool".into()), 0)
            .with_duration_hours(120.0)
            .with_assume_infinite_inputs(false)],
        &AfkSchedule::Continuous,
        true,
    );
    let out_breed = simulate_passive_trial(&c, &p_breed, &plan_breed, &mut rng);
    assert!(
        out_breed
            .ranching_pen_peaks
            .get("sheep")
            .copied()
            .unwrap_or(0)
            >= 3,
        "2 happy sheep in a limit-4 pen over 120h should breed to >=3 animals"
    );
    assert_eq!(
        out_breed
            .consumables_consumed
            .get("ranch_jar")
            .copied()
            .unwrap_or(0),
        1,
        "birth GainExperience should consume ranch_jar and rebuild stats"
    );

    // 2. FIRST-PET XP + GainExperience DEPLETION (L6726-6727, L6748-6761)
    let mut p_pet = p_breed.clone();
    p_pet.ranching.manual_checkin_lag_hours = 0.0;
    p_pet
        .owned_pool
        .bank_quantities
        .insert("ranch_jar".into(), 1);
    p_pet.ranching.enclosures.get_mut("land1").unwrap().animals = vec![RanchingAnimalSlot {
        animal_id: "sheep".into(),
        variant_id: Some("var_base".into()),
        count: 1,
    }];
    p_pet
        .ranching
        .snapshot
        .as_mut()
        .unwrap()
        .lands
        .get_mut("land1")
        .unwrap()
        .animals = vec![RanchingAnimalSnapshot {
        animal_id: "sheep".into(),
        variant_id: Some("var_base".into()),
        active_treats: BTreeSet::new(),
        is_sick: false,
        hunger: 100.0,
        safety: 100.0,
        satisfaction: 100.0,
        wants_pets: false,
        pet_count: 0,
        lifespan_ticks: 1_000_000.0,
        variant_ticks: 1_000_000.0,
        pet_ticks: 5.0,
    }];
    let plan_pet = partition_passive_slots(
        &c,
        &p_pet,
        &[PassiveDemand::ranching("sheep", Some("wool".into()), 0)
            .with_duration_hours(10.0)
            .with_assume_infinite_inputs(false)],
        &AfkSchedule::Continuous,
        true,
    );
    let out_pet = simulate_passive_trial(&c, &p_pet, &plan_pet, &mut rng);
    assert!(out_pet.ranching_pets >= 1, "first pet should fire");
    assert!(
        out_pet.xp_by_skill.get(RANCHING).copied().unwrap_or(0.0) >= 10.0,
        "first pet awards 10 Ranching XP"
    );
    assert_eq!(
        out_pet
            .consumables_consumed
            .get("ranch_jar")
            .copied()
            .unwrap_or(0),
        1,
        "first pet XP should deplete ranch_jar"
    );

    // 3. Immortal cow, Mayfly (auto_buy + manual rebuy depletion), repair currency fail, edge targets
    let mut p_misc = PlayerProfile::default();
    p_misc.set_skill_level(RANCHING, 50);
    p_misc.unlocked_ranching_lands.insert("land1".into());
    p_misc
        .unlocked_ranching_enclosures
        .insert("land1".into(), "enc1".into());
    p_misc.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "enc1".into(),
            auto_buy_animals: BTreeSet::from(["mayfly".into(), "sheep".into()]),
            ..Default::default()
        },
    );
    p_misc
        .owned_pool
        .bank_quantities
        .insert("plank".into(), 100);
    p_misc.owned_pool.currencies.insert(GP.into(), 5000);
    p_misc
        .owned_pool
        .bank_quantities
        .insert("ranch_jar".into(), 5);
    p_misc.skill_loadouts.insert(RANCHING.into(), ranch_lo);

    let plan_imm = partition_passive_slots(
        &c,
        &p_misc,
        &[PassiveDemand::ranching("immortal_cow", None, 4).with_duration_hours(5.0)],
        &AfkSchedule::Continuous,
        false,
    );
    let out_imm = simulate_passive_trial(&c, &p_misc, &plan_imm, &mut rng);
    assert!(out_imm.products.get("milk").copied().unwrap_or(0) >= 4);

    let plan_may = partition_passive_slots(
        &c,
        &p_misc,
        &[PassiveDemand::ranching("mayfly", None, 0).with_duration_hours(1.0)],
        &AfkSchedule::Continuous,
        false,
    );
    let out_may = simulate_passive_trial(&c, &p_misc, &plan_may, &mut rng);
    assert!(out_may.products.get("milk").copied().unwrap_or(0) > 0);

    // Manual rebuy depleting ranch_jar (L6867)
    p_misc
        .ranching
        .enclosures
        .get_mut("land1")
        .unwrap()
        .auto_buy_animals
        .clear();
    p_misc
        .owned_pool
        .bank_quantities
        .insert("ranch_jar".into(), 5);
    let plan_man = partition_passive_slots(
        &c,
        &p_misc,
        &[PassiveDemand::ranching("mayfly", None, 0).with_duration_hours(1.0)],
        &AfkSchedule::SingleWindow {
            hours: 0.25,
            offline_cap_hours: None,
        },
        false,
    );
    let out_man = simulate_passive_trial(&c, &p_misc, &plan_man, &mut rng);
    assert!(out_man.products.get("milk").copied().unwrap_or(0) > 0);

    // Repair exhaustion check when planks are owned but GP is 0 (L6954) & maintenance=0
    p_misc.owned_pool.currencies.insert(GP.into(), 0);
    p_misc.ranching.snapshot = Some(RanchingSnapshot {
        maintenance_ticks: None,
        food_ticks: None,
        product_ticks: None,
        treat_ticks: None,
        lands: BTreeMap::from([(
            "land1".to_string(),
            RanchingLandSnapshot {
                enclosure_id: "enc1".into(),
                maintenance: 0.0,
                custom_ticks: None,
                breed_ticks: None,
                animals: vec![],
            },
        )]),
    });
    let plan_rep_fail = partition_passive_slots(
        &c,
        &p_misc,
        &[PassiveDemand::ranching("mayfly", None, 10)
            .with_duration_hours(2.0)
            .with_assume_infinite_inputs(false)],
        &AfkSchedule::Continuous,
        false,
    );
    let out_rep_fail = simulate_passive_trial(&c, &p_misc, &plan_rep_fail, &mut rng);
    assert_eq!(
        out_rep_fail.products.get("milk").copied().unwrap_or(0),
        0,
        "unaffordable repair currency + 0 animals should produce 0 milk"
    );

    // Unknown animal (L5675), barren animal (L5678, L1981), target_qty=0 with no cap (L5722)
    let mut plan_edge = plan_imm.clone();
    plan_edge.allocations[0].demand.target = PassiveTarget::Ranching {
        animal_id: "no_such_animal".into(),
        target_item_id: None,
    };
    assert!(
        simulate_passive_trial(&c, &p_misc, &plan_edge, &mut rng)
            .products
            .is_empty()
    );

    plan_edge.allocations[0].demand.target = PassiveTarget::Ranching {
        animal_id: "barren".into(),
        target_item_id: None,
    };
    assert!(
        simulate_passive_trial(&c, &p_misc, &plan_edge, &mut rng)
            .products
            .is_empty()
    );

    plan_edge.allocations[0].demand.target = PassiveTarget::Ranching {
        animal_id: "immortal_cow".into(),
        target_item_id: None,
    };
    plan_edge.allocations[0].demand.target_quantity = 0;
    plan_edge.allocations[0].demand.duration_hours_cap = None;
    assert!(
        simulate_passive_trial(&c, &p_misc, &plan_edge, &mut rng)
            .products
            .is_empty()
    );

    // Chain SteadyState with Ranching auto_buy=true (hits passive.rs:L3631 horizon branch!)
    let mut p_chain = p_misc.clone();
    p_chain.ranching.snapshot = None;
    p_chain
        .ranching
        .enclosures
        .get_mut("land1")
        .unwrap()
        .auto_buy_animals
        .insert("sheep".into());
    p_chain.owned_pool.currencies.insert(GP.into(), 50_000);
    let runner = runner_for(c);
    let req = base_chain_req(
        p_chain,
        ChainTarget::Item {
            item_id: "wool".into(),
        },
        CalcMode::SteadyState,
    );
    let rep = run_chain(&runner, &req, &SimJobToken::new()).expect("steady ranching");
    assert!(rep.wall_clock_hours > 0.0);
}

// ============================================================================
// GROUP B: chain.rs + chain/* submodules
// ============================================================================

#[test]
fn chain_serde_buffs_distribution_and_error_paths() {
    // 1. ChainRequest serde defaults (L61-71)
    let req_json = json!({
        "profile": PlayerProfile::default(),
        "target": { "Item": { "item_id": "log" } }
    });
    let parsed: ChainRequest = serde_json::from_value(req_json).expect("ChainRequest defaults");
    assert!(parsed.stage1_trials > 0);
    assert!(parsed.stage2_trials > 0);
    assert!(parsed.seed > 0);

    // 2. compute_distribution_summary empty / NaN (L835)
    let empty_dist = compute_distribution_summary(&[]);
    assert_eq!(empty_dist.mean, 0.0);
    let nan_dist = compute_distribution_summary(&[f64::NAN, f64::INFINITY]);
    assert_eq!(nan_dist.mean, 0.0);

    // 3. summarize_active_buffs: Quest (L752), AgilityDifficultyMet (L754), Custom (L776),
    //    zero contribution skip (L735), and tail loop outside ORDER (L815-820)!
    let mut stats = AggregatedStats::default();
    let mut bd = StatBreakdown {
        stat_key: "TestStat".into(),
        final_value: 10.0,
        clamped_from: None,
        contributions: vec![],
    };
    let mk = |kind: ModifierSourceKind, name: &str, v: f64| ModifierContribution {
        source_kind: kind,
        source_id: name.into(),
        source_name: name.into(),
        base_value: v,
        source_multiplier: 1.0,
        scaling_factor: 1.0,
        condition_weight: 1.0,
        effective_value: v,
        via_stat_group: None,
    };
    bd.contributions
        .push(mk(ModifierSourceKind::Quest, "Zero Quest", 0.0));
    bd.contributions
        .push(mk(ModifierSourceKind::Quest, "Dragon Slayer", 5.0));
    bd.contributions.push(mk(
        ModifierSourceKind::AgilityDifficultyMet,
        "Rope Swing Proficiency",
        2.0,
    ));
    bd.contributions
        .push(mk(ModifierSourceKind::Custom, "Custom Event", 3.0));
    stats.global_stats.insert("TestStat".into(), bd);
    let buffs = summarize_active_buffs(&stats);
    let cats: BTreeSet<&str> = buffs.iter().map(|b| b.category.as_str()).collect();
    assert!(
        cats.contains("Quests"),
        "tail category Quests should appear"
    );
    assert!(
        cats.contains("Agility Proficiency"),
        "tail category Agility Proficiency should appear"
    );
    assert!(cats.contains("World & Events"));

    // 4. bury_reward_per_item on non-bury item (L86) & cyclic openables in item_opportunity_value_gp (L663)
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (MINING, "Mining"),
        (FISHING, "Fishing"),
        (COOKING, "Cooking"),
        (HERBLORE, "Herblore"),
        (FIREMAKING, "Firemaking"),
        (THIEVING, "Thieving"),
        (HUNTING, "Hunting"),
        (AGILITY, "Agility"),
        (FARMING, "Farming"),
        (RANCHING, "Ranching"),
        (SMITHING, "Smithing"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.items
        .insert("log".into(), item("log", 5, Default::default()));
    c.items
        .insert("plank".into(), item("plank", 10, Default::default()));
    for (a, b) in [("box_a", "box_b"), ("box_b", "box_a")] {
        c.items.insert(
            a.into(),
            item(
                a,
                0,
                ItemCapabilities {
                    openable: Some(OpenableCapability {
                        always_drops: vec![ItemQty {
                            item_id: b.into(),
                            quantity: 1,
                        }],
                        drop_table: vec![],
                        requirements: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
    }
    c.woodcutting_recipes
        .insert("wc_log".into(), wc_recipe("wc_log", "log", 1000.0, 10.0));
    c.artisan_recipes.insert(
        "art_plank".into(),
        basic_artisan(
            "art_plank",
            SMITHING,
            "plank",
            1,
            vec![("log", 1)],
            vec![],
            1000.0,
        ),
    );
    c.fishing_recipes.insert(
        "fish_empty".into(),
        FishingRecipe {
            id: "fish_empty".into(),
            display_name: "Empty Fish".into(),
            icon: String::new(),
            location: "loc".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.cooking_recipes.insert(
        "cook_empty".into(),
        CookingRecipe {
            id: "cook_empty".into(),
            display_name: "Empty Cook".into(),
            icon: String::new(),
            category: Some("cat_cook".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            difficulty: 1.0,
            ingredients: CostBundle::default(),
            products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "herb_empty".into(),
        HerbloreRecipe {
            id: "herb_empty".into(),
            display_name: "Empty Herb".into(),
            icon: String::new(),
            category: Some("cat_herb".into()),
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle::default(),
            products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "dist_r".into(),
        farming_recipe(
            "dist_r",
            "MelvorBase:Distillery",
            "log",
            "plank",
            3_600_000.0,
        ),
    );
    c.ranching_animals.insert(
        "ranch_empty".into(),
        RanchingAnimal {
            id: "ranch_empty".into(),
            display_name: "Empty Animal".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 1_800_000.0,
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
    c.enemies
        .insert("e1".into(), enemy("e1", 5, 1, 1, 0.0, 2400.0));
    c.combat_areas
        .insert("ca1".into(), combat_area("ca1", vec!["e1"], 0));
    c.dungeons.insert(
        "d1".into(),
        dungeon("d1", vec!["e1"], 0, DropPool::default()),
    );
    c.slayer_masters
        .insert("sm1".into(), slayer_master("sm1", vec!["ca1"], vec![]));
    simple_agility_course(&mut c, "ag1", "obs1", "tech1", 10.0);

    let c = finalize(c);
    assert_eq!(
        bury_reward_per_item(&c, &PlayerProfile::default(), "log"),
        1
    );
    assert_eq!(item_opportunity_value_gp(&c, "box_a"), 0.0);

    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let token = SimJobToken::new();

    let bad_targets: Vec<ChainTarget> = vec![
        ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "missing".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: "missing".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id: "missing".into(),
            priority_product_id: None,
        }),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "missing".into(),
            alternative_reward_mode_id: None,
        }),
        ChainTarget::SkillAction(SkillActionTarget::Cooking {
            recipe_id: "missing".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Herblore {
            recipe_id: "missing".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Firemaking {
            recipe_id: "missing".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "missing".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Agility {
            course_id: "missing".into(),
            path_id: "missing_path".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "missing".into(),
        }),
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "missing".into(),
        }),
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "dist_r".into(),
        }),
        ChainTarget::Passive(PassiveTarget::GrainMill {
            recipe_id: "missing".into(),
        }),
        ChainTarget::Passive(PassiveTarget::Ranching {
            animal_id: "missing".into(),
            target_item_id: None,
        }),
        ChainTarget::Combat(CombatTarget::Enemy("missing".into())),
        ChainTarget::Combat(CombatTarget::EnemyInArea {
            area_id: "ca1".into(),
            enemy_id: "missing".into(),
        }),
        ChainTarget::Combat(CombatTarget::Dungeon("missing".into())),
        ChainTarget::Combat(CombatTarget::SlayerMaster("missing".into())),
    ];
    for t in bad_targets {
        let req = base_chain_req(PlayerProfile::default(), t, CalcMode::TargetQuantity(1));
        assert!(
            run_chain(&runner, &req, &token).is_err(),
            "unknown/disabled target should return Err"
        );
    }

    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 50);
    for t in [
        ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id: "fish_empty".into(),
            priority_product_id: None,
        }),
        ChainTarget::SkillAction(SkillActionTarget::Cooking {
            recipe_id: "cook_empty".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Herblore {
            recipe_id: "herb_empty".into(),
        }),
        ChainTarget::Passive(PassiveTarget::Ranching {
            animal_id: "ranch_empty".into(),
            target_item_id: None,
        }),
        ChainTarget::Combat(CombatTarget::Enemy("e1".into())),
        ChainTarget::Combat(CombatTarget::Dungeon("d1".into())),
        ChainTarget::Combat(CombatTarget::SlayerMaster("sm1".into())),
        ChainTarget::SkillAction(SkillActionTarget::Agility {
            course_id: "ag1".into(),
            path_id: "ag1_path".into(),
        }),
    ] {
        let req = base_chain_req(prof.clone(), t, CalcMode::TargetQuantity(1));
        let rep =
            run_chain(&runner, &req, &token).expect("empty-product/display-name target resolves");
        assert!(rep.trials_completed > 0);
    }

    let req_plank = base_chain_req(
        prof,
        ChainTarget::Item {
            item_id: "plank".into(),
        },
        CalcMode::TargetQuantity(2),
    );
    let alts_empty = runner
        .preview_node_alternatives(&req_plank, &[], &token)
        .expect("empty path resolves to root");
    assert!(!alts_empty.is_empty());
    let alts_leaf = runner
        .preview_node_alternatives(&req_plank, &["log".into()], &token)
        .expect("1-element item fallback resolves to log node");
    assert!(!alts_leaf.is_empty());
    assert!(
        runner
            .preview_node_alternatives(&req_plank, &["no_such".into(), "path".into()], &token)
            .is_err()
    );
}

#[test]
fn chain_optimizer_pruning_hunting_agility_and_overrides() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (MINING, "Mining"),
        (SMITHING, "Smithing"),
        (HUNTING, "Hunting"),
        (AGILITY, "Agility"),
        (THIEVING, "Thieving"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.currencies.insert("CurA".into(), currency("CurA"));
    c.currencies.insert("CurB".into(), currency("CurB"));
    for id in [
        "target_item",
        "fast_mat",
        "pelt",
        "trap_item",
        "trophy",
        "rune_a",
        "rune_b",
        "rune_c",
        "ore",
        "bar",
        "ess",
        "anvil_drop",
        "thief_loot",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.items.insert("food_x".into(), food_item("food_x", 50, 5));
    c.items.insert(
        "trap_item".into(),
        item(
            "trap_item",
            2,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "Snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "wc_fast".into(),
        wc_recipe("wc_fast", "target_item", 500.0, 5.0),
    );
    c.shop_purchases.insert(
        "shop_cura".into(),
        ShopPurchase {
            id: "shop_cura".into(),
            display_name: "Buy CurA".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "CurA".into(),
                    quantity: 1,
                }],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "CurB".into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "thief_curb".into(),
        basic_thieving(
            "thief_curb",
            Some("thief_loot"),
            Some(("CurB", 1)),
            50_000.0,
            1.0,
            0,
            vec![],
        ),
    );
    c.artisan_recipes.insert(
        "art_expensive_cur".into(),
        basic_artisan(
            "art_expensive_cur",
            SMITHING,
            "target_item",
            1,
            vec![],
            vec![("CurA", 20)],
            200.0,
        ),
    );
    c.woodcutting_recipes.insert(
        "wc_slow_mat".into(),
        wc_recipe("wc_slow_mat", "fast_mat", 60_000.0, 5.0),
    );
    c.artisan_recipes.insert(
        "art_slow_mat".into(),
        basic_artisan(
            "art_slow_mat",
            SMITHING,
            "target_item",
            1,
            vec![("fast_mat", 5)],
            vec![],
            200.0,
        ),
    );
    c.artisan_recipes.insert(
        "craft_trap".into(),
        basic_artisan(
            "craft_trap",
            SMITHING,
            "trap_item",
            1,
            vec![],
            vec![("CurA", 1)],
            1000.0,
        ),
    );
    c.hunting_animals.insert(
        "hunt_beast".into(),
        basic_hunting_animal(
            "hunt_beast",
            "Snare",
            5_000.0,
            vec![("target_item", 5), ("pelt", 2)],
        ),
    );
    c.artisan_recipes.insert(
        "art_pelt_coat".into(),
        basic_artisan(
            "art_pelt_coat",
            SMITHING,
            "trophy",
            1,
            vec![("pelt", 2)],
            vec![],
            1000.0,
        ),
    );
    c.agility_techniques.insert(
        "t1".into(),
        AgilityTechnique {
            id: "t1".into(),
            display_name: "t1".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![],
            training_location: None,
        },
    );
    c.agility_obstacles.insert(
        "o_fast".into(),
        AgilityObstacle {
            id: "o_fast".into(),
            display_name: "o_fast".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: Some("t1".into()),
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_obstacles.insert(
        "o_slow".into(),
        AgilityObstacle {
            id: "o_slow".into(),
            display_name: "o_slow".into(),
            icon: String::new(),
            base_interval: 4000.0,
            technique: Some("t1".into()),
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path_fast".into(),
        AgilityCoursePath {
            id: "path_fast".into(),
            display_name: "path_fast".into(),
            obstacles: vec!["o_fast".into()],
            base_experience: 10.0,
            base_technique_experience: 5.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path_slow".into(),
        AgilityCoursePath {
            id: "path_slow".into(),
            display_name: "path_slow".into(),
            obstacles: vec!["o_slow".into()],
            base_experience: 10.0,
            base_technique_experience: 5.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_courses.insert(
        "course_timed".into(),
        AgilityCourse {
            id: "course_timed".into(),
            display_name: "Timed Course".into(),
            icon: String::new(),
            location: "loc".into(),
            paths: vec!["path_slow".into(), "path_fast".into()],
            entry_cost: None,
            completion_rewards: Some(CostBundle {
                items: vec![ItemQty {
                    item_id: "fast_mat".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            }),
            timed_completion_rewards: vec![TimedCompletionReward {
                time_in_ms: 5000.0,
                chance: 1.0,
                items: vec![
                    ItemQty {
                        item_id: "trophy".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "fast_mat".into(),
                        quantity: 1,
                    },
                ],
            }],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mining_recipes.insert(
        "mine_ore".into(),
        MiningRecipe {
            id: "mine_ore".into(),
            display_name: "Mine Ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "ore".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: Some("bar".into()),
            stone_item: None,
            essence_item: Some("ess".into()),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.sacrificial_anvil_reward_modes.insert(
        "anvil_mode".into(),
        SacrificialAnvilRewardMode {
            id: "anvil_mode".into(),
            display_name: "Anvil".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 0.0,
            bonus_xp_multiplier: 1.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 10.0,
            collectables: vec![WeightedItemDrop {
                item_id: "anvil_drop".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            allowed_categories: vec!["anvil_cat".into()],
            disallowed_categories: vec![],
        },
    );
    let mut locked_anvil_rec =
        basic_artisan("art_anvil", SMITHING, "ore", 1, vec![], vec![], 1000.0);
    locked_anvil_rec.category = Some("anvil_cat".into());
    locked_anvil_rec.requirements = vec![req_level(SMITHING, 99)];
    c.artisan_recipes
        .insert("art_anvil".into(), locked_anvil_rec);

    c.items.insert(
        "staff1".into(),
        sword(
            "staff1",
            "MelvorBase:Weapon",
            "MelvorBase:Staff",
            20.0,
            2000.0,
        ),
    );
    let mut spell_stats = CombatStatsBlock::default();
    spell_stats
        .stats
        .insert("MelvorBase:MagicDamageBonus".into(), 30.0);
    c.magic_spells.insert(
        "spell_multi".into(),
        MagicSpell {
            id: "spell_multi".into(),
            display_name: "Multi Spell".into(),
            icon: String::new(),
            book: "Standard".into(),
            element: "Air".into(),
            stats: spell_stats,
            rune_costs: vec![
                ItemQty {
                    item_id: "rune_a".into(),
                    quantity: 1,
                },
                ItemQty {
                    item_id: "rune_b".into(),
                    quantity: 1,
                },
            ],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.imbuements.insert(
        "imb_c".into(),
        Imbuement {
            id: "imb_c".into(),
            display_name: "Imb C".into(),
            icon: String::new(),
            element: "Air".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_c".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            bonuses: None,
        },
    );
    c.enemies
        .insert("weak_mob".into(), enemy("weak_mob", 10, 1, 1, 0.0, 3000.0));
    c.combat_areas.insert(
        "area_weak".into(),
        combat_area("area_weak", vec!["weak_mob"], 0),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 50);
    prof.owned_pool
        .bank_quantities
        .insert("trap_item".into(), 10);

    // 1. FastestTime + TargetQuantity(2) with path override so optimistic_hunts=false
    let mut req1 = base_chain_req(
        prof.clone(),
        ChainTarget::Item {
            item_id: "target_item".into(),
        },
        CalcMode::TargetQuantity(2),
    );
    req1.objective = ObjectiveMetric::FastestTime;
    req1.node_overrides.insert(
        "target_item".into(),
        ChainNodeOverride {
            use_bank_first: Some(true),
            keep_byproduct: Some(true),
            ..Default::default()
        },
    );
    req1.node_overrides.insert(
        "target_item/dummy".into(),
        ChainNodeOverride {
            use_bank_first: Some(true),
            ..Default::default()
        },
    );
    let rep1 = run_chain(&runner, &req1, &token).expect("pruned fastest time finite");
    assert_eq!(rep1.root.source_id, "gather:MelvorBase:Woodcutting:wc_fast");

    // 2. TargetDuration (finite_demand = None) -> hits L4639-4648!
    let mut req2 = base_chain_req(
        prof.clone(),
        ChainTarget::Item {
            item_id: "target_item".into(),
        },
        CalcMode::TargetDuration(1.0),
    );
    req2.objective = ObjectiveMetric::FastestTime;
    let rep2 = run_chain(&runner, &req2, &token).expect("pruned fastest time steady");
    assert_eq!(rep2.root.source_id, "gather:MelvorBase:Woodcutting:wc_fast");

    // 3. Bank-covered repeatable input & currency repricing (L4253-4262 & L4555-4564) via BestAfkSchedule
    let mut prof_bank = prof.clone();
    prof_bank
        .owned_pool
        .bank_quantities
        .insert("fast_mat".into(), 100);
    prof_bank.owned_pool.currencies.insert("CurA".into(), 500);
    let mut req3 = base_chain_req(
        prof_bank,
        ChainTarget::Item {
            item_id: "target_item".into(),
        },
        CalcMode::TargetQuantity(2),
    );
    req3.objective = ObjectiveMetric::BestAfkSchedule;
    req3.use_bank_for_submaterials = true;
    let rep3 = run_chain(&runner, &req3, &token).expect("best afk bank reprice");
    assert!(rep3.wall_clock_hours > 0.0);

    // 4. Hunting child under optimistic_hunts (L6824-6829) + nested currency context (chain/contexts.rs:L289)
    let mut prof_hunt = prof.clone();
    prof_hunt.owned_pool.bank_quantities.clear();
    let mut hlo = SkillLoadout::default();
    hlo.trap = Some(ConsumableSlotConfig::new(
        "trap_item",
        DepletionMode::SelfSustain,
    ));
    prof_hunt.skill_loadouts.insert(HUNTING.into(), hlo);
    let mut req_h = base_chain_req(
        prof_hunt,
        ChainTarget::Item {
            item_id: "trophy".into(),
        },
        CalcMode::TargetQuantity(2),
    );
    req_h.objective = ObjectiveMetric::FastestTime;
    let rep_h = run_chain(&runner, &req_h, &token).expect("hunting optimistic + timed agility");
    assert!(rep_h.wall_clock_hours > 0.0);

    // 5. Pinned Agility timed path (L1138) + keep_byproduct override (L10438) + Thieving CurB (L5387-5392)
    let mut req_ag = base_chain_req(
        prof.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Agility {
            course_id: "course_timed".into(),
            path_id: "path_fast".into(),
        }),
        CalcMode::TargetQuantity(2),
    );
    req_ag.node_overrides.insert(
        "trophy".into(),
        ChainNodeOverride {
            keep_byproduct: Some(true),
            ..Default::default()
        },
    );
    assert!(run_chain(&runner, &req_ag, &token).is_ok());

    let req_curb = base_chain_req(
        prof.clone(),
        ChainTarget::Currency {
            currency_id: "CurB".into(),
        },
        CalcMode::TargetQuantity(2),
    );
    assert!(run_chain(&runner, &req_curb, &token).is_ok());

    // 6. Mining bar bonus unachievable warning (L1272) + RewardMode locked recipe (L6803-6805)
    let mut req_bar = base_chain_req(
        prof.clone(),
        ChainTarget::Item {
            item_id: "bar".into(),
        },
        CalcMode::TargetQuantity(1),
    );
    req_bar.node_overrides.insert(
        "bar".into(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Mining:mine_ore".into()),
            ..Default::default()
        },
    );
    let rep_bar = run_chain(&runner, &req_bar, &token).expect("mining bar warning");
    assert!(!rep_bar.warnings.is_empty());

    let mut req_anvil = base_chain_req(
        prof.clone(),
        ChainTarget::Item {
            item_id: "anvil_drop".into(),
        },
        CalcMode::TargetQuantity(1),
    );
    req_anvil.preview_locked = true;
    let rep_anvil = run_chain(&runner, &req_anvil, &token).expect("locked anvil reward mode");
    assert_eq!(rep_anvil.root.item_id, "anvil_drop");

    // 7. Consumable mode overrides (L1358, L1406, L1414-1417, L1435-1438, L12584-12585)
    let mut prof_mag = prof.clone();
    prof_mag
        .owned_pool
        .bank_quantities
        .insert("rune_a".into(), 500);
    prof_mag
        .owned_pool
        .bank_quantities
        .insert("rune_b".into(), 500);
    prof_mag
        .owned_pool
        .bank_quantities
        .insert("rune_c".into(), 500);
    prof_mag
        .owned_pool
        .bank_quantities
        .insert("food_x".into(), 100);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "staff1".into());
    clo.magic_spell = Some("spell_multi".into());
    clo.magic_imbuement = Some("imb_c".into());
    clo.food = Some(ConsumableSlotConfig::new("food_x", DepletionMode::Infinite));
    prof_mag.skill_loadouts.insert(COMBAT.into(), clo);

    for (m1, m2, m3) in [
        (
            DepletionMode::Infinite,
            DepletionMode::Deplete,
            DepletionMode::SelfSustain,
        ),
        (
            DepletionMode::SelfSustain,
            DepletionMode::Infinite,
            DepletionMode::Deplete,
        ),
        (
            DepletionMode::Deplete,
            DepletionMode::Infinite,
            DepletionMode::Infinite,
        ),
    ] {
        let mut req_m = base_chain_req(
            prof_mag.clone(),
            ChainTarget::Combat(CombatTarget::Enemy("weak_mob".into())),
            CalcMode::TargetQuantity(2),
        );
        req_m.node_overrides.insert(
            "weak_mob".into(),
            ChainNodeOverride {
                consumable_modes: BTreeMap::from([
                    ("food_x".into(), DepletionMode::Deplete),
                    (PRAYER_PTS.into(), DepletionMode::Deplete),
                    ("rune_a".into(), m1),
                    ("rune_b".into(), m2),
                    ("rune_c".into(), m3),
                ]),
                ..Default::default()
            },
        );
        assert!(run_chain(&runner, &req_m, &token).is_ok());
    }
}

#[test]
fn chain_max_from_stock_mix_pricing_openables_and_hunt_sample() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (MINING, "Mining"),
        (SMITHING, "Smithing"),
        (COOKING, "Cooking"),
        (HERBLORE, "Herblore"),
        (FIREMAKING, "Firemaking"),
        (HUNTING, "Hunting"),
        (FARMING, "Farming"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.currencies.insert("Tokens".into(), currency("Tokens"));
    for id in [
        "final_prod",
        "mid_ing",
        "raw_a",
        "raw_b",
        "upg_out",
        "box_outer",
        "box_inner",
        "nest_item",
        "seed_open",
        "trap_inf",
        "trap_ss",
        "trap_leaf",
        "pelt_h",
        "cook_out",
        "herb_out",
        "fm_out",
        "farm_out",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    for i in 0..10 {
        let raw_id = format!("alt_raw_{i}");
        c.items
            .insert(raw_id.clone(), item(&raw_id, 1, Default::default()));
        c.artisan_recipes.insert(
            format!("art_mid_{i}"),
            basic_artisan(
                &format!("art_mid_{i}"),
                SMITHING,
                "mid_ing",
                1,
                vec![(&raw_id, 1)],
                vec![("Tokens", 1)],
                1000.0,
            ),
        );
    }
    let mut locked_mid = basic_artisan(
        "art_mid_locked",
        SMITHING,
        "mid_ing",
        1,
        vec![("raw_a", 1)],
        vec![],
        500.0,
    );
    locked_mid.requirements = vec![req_level(SMITHING, 99)];
    c.artisan_recipes
        .insert("art_mid_locked".into(), locked_mid);

    c.artisan_recipes.insert(
        "art_final".into(),
        basic_artisan(
            "art_final",
            SMITHING,
            "final_prod",
            1,
            vec![("mid_ing", 1), ("raw_b", 2)],
            vec![],
            1000.0,
        ),
    );
    c.item_upgrades.insert(
        "upg_r".into(),
        ItemUpgrade {
            id: "upg_r".into(),
            upgraded_item: "upg_out".into(),
            quantity_per_upgrade: 2,
            root_items: vec!["raw_a".into()],
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "raw_a".into(),
                    quantity: 1,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "art_uses_upg".into(),
        basic_artisan(
            "art_uses_upg",
            SMITHING,
            "fm_out",
            1,
            vec![("upg_out", 1)],
            vec![],
            1000.0,
        ),
    );
    c.items.insert(
        "box_outer".into(),
        item(
            "box_outer",
            1,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![
                        ItemQty {
                            item_id: "box_inner".into(),
                            quantity: 1,
                        },
                        ItemQty {
                            item_id: "raw_a".into(),
                            quantity: 0,
                        },
                    ],
                    drop_table: vec![
                        WeightedItemDrop {
                            item_id: "raw_a".into(),
                            min_quantity: 0,
                            max_quantity: 0,
                            weight: 1.0,
                        },
                        WeightedItemDrop {
                            item_id: "raw_b".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 0.0,
                        },
                    ],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "box_inner".into(),
        item(
            "box_inner",
            1,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![],
                    drop_table: vec![
                        WeightedItemDrop {
                            item_id: "seed_open".into(),
                            min_quantity: 2,
                            max_quantity: 2,
                            weight: 5.0,
                        },
                        WeightedItemDrop {
                            item_id: "raw_a".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 5.0,
                        },
                    ],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "nest_item".into(),
        item(
            "nest_item",
            1,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![ItemQty {
                        item_id: "raw_b".into(),
                        quantity: 1,
                    }],
                    drop_table: vec![],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    let mut wc_nest = wc_recipe("wc_nest", "raw_a", 1000.0, 10.0);
    wc_nest.random_products_per_cut.push(ChanceItemQty {
        item_id: "nest_item".into(),
        quantity: 1,
        chance: 0.5,
        is_collectable: false,
    });
    c.woodcutting_recipes.insert("wc_nest".into(), wc_nest);
    c.artisan_recipes.insert(
        "art_seed_open".into(),
        basic_artisan(
            "art_seed_open",
            SMITHING,
            "cook_out",
            1,
            vec![("seed_open", 1), ("raw_b", 1)],
            vec![],
            1000.0,
        ),
    );
    for tid in ["trap_inf", "trap_ss"] {
        c.items.insert(
            tid.into(),
            item(
                tid,
                2,
                ItemCapabilities {
                    hunting_trap: Some(HuntingTrapCapability {
                        trap_type: "Snare".into(),
                        trap_bonuses: vec![],
                        fail_bonuses: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
    }
    c.artisan_recipes.insert(
        "craft_trap_ss".into(),
        basic_artisan(
            "craft_trap_ss",
            SMITHING,
            "trap_ss",
            1,
            vec![("trap_leaf", 1)],
            vec![],
            1000.0,
        ),
    );
    c.hunting_animals.insert(
        "deer".into(),
        basic_hunting_animal("deer", "Snare", 2000.0, vec![("pelt_h", 1)]),
    );
    c.farming_categories
        .insert("allot".into(), farming_cat("allot", true, true));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "allot"));
    let mut free_farm = farming_recipe("free_farm", "allot", "raw_a", "farm_out", 3_600_000.0);
    free_farm.ingredients.items.clear();
    c.farming_recipes.insert("free_farm".into(), free_farm);
    c.cooking_recipes.insert(
        "cook_cat".into(),
        CookingRecipe {
            id: "cook_cat".into(),
            display_name: "Cook Cat".into(),
            icon: String::new(),
            category: Some("cat_c".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            difficulty: 1.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "raw_a".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "cook_out".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "herb_cat".into(),
        HerbloreRecipe {
            id: "herb_cat".into(),
            display_name: "Herb Cat".into(),
            icon: String::new(),
            category: Some("cat_h".into()),
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "raw_a".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "herb_out".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.shop_purchases.insert(
        "shop_raw_b".into(),
        ShopPurchase {
            id: "shop_raw_b".into(),
            display_name: "Buy raw_b".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "raw_b".into(),
                    quantity: 2,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "Tokens".into(),
                    quantity: 2,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 50);
    prof.unlocked_farming_plots.insert("p1".into());
    for i in 0..10 {
        prof.owned_pool
            .bank_quantities
            .insert(format!("alt_raw_{i}"), 3);
    }
    prof.owned_pool.bank_quantities.insert("raw_a".into(), 5);
    prof.owned_pool.bank_quantities.insert("raw_b".into(), 5);
    prof.owned_pool
        .bank_quantities
        .insert("box_outer".into(), 4);
    prof.owned_pool.currencies.insert("Tokens".into(), 12);
    prof.owned_pool.currencies.insert(GP.into(), 100);

    // 1. MaxFromStock on SkillAction (pricing.rs:L391) with override pin (L323) and 10 sources (mix.rs:L131)
    let mut req_act = base_chain_req(
        prof.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "art_final".into(),
            alternative_reward_mode_id: None,
        }),
        CalcMode::MaxFromStock,
    );
    req_act.use_bank_for_submaterials = true;
    req_act.node_overrides.insert(
        "final_prod/mid_ing".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:art_mid_0".into()),
            ..Default::default()
        },
    );
    let rep_act = run_chain(&runner, &req_act, &token).expect("MaxFromStock SkillAction");
    assert!(rep_act.output_quantity >= 1.0);

    req_act.node_overrides.clear();
    let rep_mix = run_chain(&runner, &req_act, &token).expect("MaxFromStock 10-source mix");
    assert!(rep_mix.output_quantity >= 1.0);

    // 2. MaxFromStock with ItemUpgrade child (chain.rs:L9116-9120, L11518)
    let mut req_upg = base_chain_req(
        prof.clone(),
        ChainTarget::Item {
            item_id: "fm_out".into(),
        },
        CalcMode::MaxFromStock,
    );
    req_upg.use_bank_for_submaterials = true;
    let rep_upg = run_chain(&runner, &req_upg, &token).expect("MaxFromStock ItemUpgrade child");
    assert!(rep_upg.output_quantity >= 1.0);

    // 3. MaxFromStock with nested Openables + byproduct openable (chain/stock.rs:L612, L618; openables.rs)
    let mut prof_open = prof.clone();
    prof_open.owned_pool.bank_quantities.remove("raw_b");
    prof_open.owned_pool.currencies.insert("Tokens".into(), 0);
    let mut req_open = base_chain_req(
        prof_open,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "art_seed_open".into(),
            alternative_reward_mode_id: None,
        }),
        CalcMode::MaxFromStock,
    );
    req_open.use_bank_for_submaterials = true;
    let rep_open = run_chain(&runner, &req_open, &token).expect("nested openable max-from-stock");
    assert!(rep_open.trials_completed > 0);

    // 4. MaxFromStock Cooking & Herblore with category & Passive root w/ no item costs + override
    for t in [
        ChainTarget::SkillAction(SkillActionTarget::Cooking {
            recipe_id: "cook_cat".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Herblore {
            recipe_id: "herb_cat".into(),
        }),
    ] {
        let mut r = base_chain_req(prof.clone(), t, CalcMode::MaxFromStock);
        r.use_bank_for_submaterials = true;
        assert!(run_chain(&runner, &r, &token).is_ok());
    }
    let mut req_pf = base_chain_req(
        prof.clone(),
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "free_farm".into(),
        }),
        CalcMode::MaxFromStock,
    );
    req_pf.node_overrides.insert(
        "farm_out".into(),
        ChainNodeOverride {
            passive_slots: Some(1),
            water_override: Some(true),
            automated_override: Some(false),
            ..Default::default()
        },
    );
    let rep_pf = run_chain(&runner, &req_pf, &token).expect("MaxFromStock free passive");
    assert!(rep_pf.output_quantity > 0.0);

    // 5. Hunting SteadyState trap Infinite (chain/stock.rs:L444) & SelfSustain with override pin (L472)
    let mut prof_hi = prof.clone();
    prof_hi
        .owned_pool
        .bank_quantities
        .insert("trap_leaf".into(), 5);
    let mut lo_inf = SkillLoadout::default();
    lo_inf.trap = Some(ConsumableSlotConfig::new(
        "trap_inf",
        DepletionMode::Infinite,
    ));
    prof_hi.skill_loadouts.insert(HUNTING.into(), lo_inf);
    let req_hi = base_chain_req(
        prof_hi,
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "deer".into(),
        }),
        CalcMode::SteadyState,
    );
    assert!(run_chain(&runner, &req_hi, &token).is_ok());

    let mut prof_hs = prof.clone();
    prof_hs
        .owned_pool
        .bank_quantities
        .insert("trap_leaf".into(), 5);
    let mut lo_ss = SkillLoadout::default();
    lo_ss.trap = Some(ConsumableSlotConfig::new(
        "trap_ss",
        DepletionMode::SelfSustain,
    ));
    prof_hs.skill_loadouts.insert(HUNTING.into(), lo_ss);
    let mut req_hs = base_chain_req(
        prof_hs,
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "deer".into(),
        }),
        CalcMode::SteadyState,
    );
    req_hs.use_bank_for_submaterials = true;
    req_hs.node_overrides.insert(
        "pelt_h/consumable:trap_ss".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:craft_trap_ss".into()),
            ..Default::default()
        },
    );
    let rep_hs =
        run_chain(&runner, &req_hs, &token).expect("SteadyState hunting self-sustain trap pin");
    assert!(rep_hs.wall_clock_hours > 0.0);
}

#[test]
fn chain_order_projection_slayer_dungeon_and_income() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.items.insert("shrimp".into(), food_item("shrimp", 100, 2));
    c.items.insert(
        "arrow".into(),
        equip_item(
            "arrow",
            1,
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
    c.items
        .insert("boss_gem".into(), item("boss_gem", 25, Default::default()));
    c.items.insert(
        "thief_pot".into(),
        toolbelt_consumable(
            "thief_pot",
            "ThievingSlot",
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:ThievingAction",
                "FlatCurrencyGain",
                1.0,
            )])),
            vec![TypedData {
                kind: "MelvorBase:ActionCompleted".into(),
                data: json!({}),
            }],
        ),
    );
    c.prayers.insert(
        "pr1".into(),
        Prayer {
            id: "pr1".into(),
            display_name: "Prayer 1".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer1".into(),
            bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Combat",
                "MeleeStrengthBonus",
                10.0,
            )])),
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );
    let mut e_slay = enemy("e_slay", 5, 60, 40, 20.0, 1000.0);
    e_slay.drops.fixed_items.push(ItemRange {
        item_id: "boss_gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("e_slay".into(), e_slay);
    c.combat_areas
        .insert("ca_slay".into(), combat_area("ca_slay", vec!["e_slay"], 0));
    let mut d_pool = DropPool::default();
    d_pool.fixed_items.push(ItemRange {
        item_id: "boss_gem".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.dungeons.insert(
        "dung_gem".into(),
        dungeon("dung_gem", vec!["e_slay"], 0, d_pool),
    );
    c.slayer_masters.insert(
        "sm_fast".into(),
        slayer_master("sm_fast", vec!["ca_slay"], vec![]),
    );
    c.thieving_recipes.insert(
        "thief_gp".into(),
        basic_thieving("thief_gp", None, Some((GP, 5)), 1000.0, 1.0, 0, vec![]),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 60);
    prof.owned_pool.bank_quantities.insert("shrimp".into(), 50);
    prof.owned_pool.bank_quantities.insert("arrow".into(), 50);
    prof.owned_pool
        .bank_quantities
        .insert("thief_pot".into(), 20);
    prof.owned_pool.currencies.insert(PRAYER_PTS.into(), 30);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "bow".into());
    clo.equipment
        .insert("MelvorBase:Ammo".into(), "arrow".into());
    clo.food = Some(ConsumableSlotConfig::new("shrimp", DepletionMode::Deplete));
    clo.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Deplete));
    clo.prayers
        .insert("MelvorBase:CombatPrayer1".into(), "pr1".into());
    clo.prayer_depletion_mode = DepletionMode::Deplete;
    prof.skill_loadouts.insert(COMBAT.into(), clo);

    let mut tlo = SkillLoadout::default();
    tlo.toolbelt
        .insert("ThievingSlot".into(), "thief_pot".into());
    tlo.extra_consumables.insert(
        "ThievingSlot".into(),
        ConsumableSlotConfig::new("thief_pot", DepletionMode::Deplete),
    );
    prof.skill_loadouts.insert(THIEVING.into(), tlo);

    let req_slay = base_chain_req(
        prof.clone(),
        ChainTarget::Currency {
            currency_id: SC.into(),
        },
        CalcMode::TargetQuantity(5_000),
    );
    let rep_slay = run_chain(&runner, &req_slay, &token).expect("large slayer order");
    assert!(rep_slay.wall_clock_hours > 0.0);

    let mut req_dung = base_chain_req(
        prof.clone(),
        ChainTarget::Item {
            item_id: "boss_gem".into(),
        },
        CalcMode::TargetQuantity(500),
    );
    req_dung.node_overrides.insert(
        "boss_gem".into(),
        ChainNodeOverride {
            source_id: Some("dungeon:dung_gem".into()),
            ..Default::default()
        },
    );
    let rep_dung = run_chain(&runner, &req_dung, &token).expect("large dungeon order");
    assert!(rep_dung.wall_clock_hours > 0.0);

    let req_gp = base_chain_req(
        prof.clone(),
        ChainTarget::Currency {
            currency_id: GP.into(),
        },
        CalcMode::TargetQuantity(5_000),
    );
    let rep_gp = run_chain(&runner, &req_gp, &token).expect("large thieving GP order");
    assert!(rep_gp.wall_clock_hours > 0.0);
}

#[test]
fn chain_access_probes_and_displacement() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        (THIEVING, "Thieving"),
        (WOODCUTTING, "Woodcutting"),
        (MINING, "Mining"),
        (SMITHING, "Smithing"),
        (FARMING, "Farming"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    for id in [
        "acc_a",
        "acc_b",
        "acc_inf",
        "acc_tb",
        "acc_shop",
        "acc_rm",
        "acc_locked",
        "thief_out",
        "wheat",
        "flour",
        "seed_g",
        "crop_g",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    for (tid, slot) in [
        ("acc_a", "ThiefSlotA"),
        ("acc_b", "ThiefSlotB"),
        ("acc_inf", "ThiefSlotInf"),
        ("acc_tb", "ThiefSlotTb"),
        ("acc_shop", "ThiefSlotShop"),
        ("acc_rm", "ThiefSlotRm"),
        ("acc_locked", "ThiefSlotLock"),
    ] {
        c.items.insert(
            tid.into(),
            toolbelt_consumable(
                tid,
                slot,
                None,
                vec![TypedData {
                    kind: "MelvorBase:ActionCompleted".into(),
                    data: json!({}),
                }],
            ),
        );
    }
    let req_tb = |skill_id: &str, item_id: &str| Requirement {
        is_or: false,
        kind: RequirementKind::ToolbeltItemEquipped {
            skill_id: skill_id.into(),
            item_id: item_id.into(),
            quantity: 1,
        },
    };
    c.thieving_recipes.insert(
        "thief_a".into(),
        basic_thieving(
            "thief_a",
            Some("acc_a"),
            None,
            1000.0,
            1.0,
            0,
            vec![req_tb(THIEVING, "acc_b")],
        ),
    );
    c.thieving_recipes.insert(
        "thief_b".into(),
        basic_thieving(
            "thief_b",
            Some("acc_b"),
            None,
            1000.0,
            1.0,
            0,
            vec![req_tb(THIEVING, "acc_a")],
        ),
    );
    c.thieving_recipes.insert(
        "thief_main".into(),
        basic_thieving(
            "thief_main",
            Some("thief_out"),
            None,
            1000.0,
            1.0,
            0,
            vec![
                req_tb(MINING, "acc_inf"),
                req_tb(THIEVING, "acc_inf"),
                req_tb(THIEVING, "acc_tb"),
                req_tb(THIEVING, "acc_a"),
                req_tb(THIEVING, "acc_shop"),
                req_tb(THIEVING, "acc_rm"),
                req_tb(THIEVING, "acc_locked"),
            ],
        ),
    );
    let mut sp_acc = shop_unlock("sp_acc_shop", 10);
    sp_acc.provides.items.push(ItemQty {
        item_id: "acc_shop".into(),
        quantity: 1,
    });
    c.shop_purchases.insert("sp_acc_shop".into(), sp_acc);
    c.sacrificial_anvil_reward_modes.insert(
        "rm_empty".into(),
        SacrificialAnvilRewardMode {
            id: "rm_empty".into(),
            display_name: "Empty RM".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 0.0,
            bonus_xp_multiplier: 1.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 10.0,
            collectables: vec![WeightedItemDrop {
                item_id: "acc_rm".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            allowed_categories: vec!["nonexistent_cat".into()],
            disallowed_categories: vec![],
        },
    );
    let mut wc_lock = wc_recipe("wc_lock", "acc_locked", 1000.0, 10.0);
    wc_lock.requirements.push(req_level(WOODCUTTING, 99));
    c.woodcutting_recipes.insert("wc_lock".into(), wc_lock);

    c.items.insert(
        "bow1".into(),
        sword("bow1", "MelvorBase:Weapon", "MelvorBase:Bow", 10.0, 2000.0),
    );
    c.items.insert(
        "arrow1".into(),
        equip_item(
            "arrow1",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrow"),
        ),
    );
    c.farming_categories
        .insert("allot".into(), farming_cat("allot", false, false));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "allot"));
    let mut rec_g = farming_recipe("rec_g", "allot", "seed_g", "crop_g", 3_600_000.0);
    rec_g.bonuses_when_grown = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:Combat",
        "FlatMaxHitpoints",
        5.0,
    )]));
    c.farming_recipes.insert("rec_g".into(), rec_g);
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill 1".into(),
            icon: String::new(),
            storage_items: vec!["wheat".into()],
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
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "wheat".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut lethal_e = enemy("lethal_e", 5, 99, 99, 500.0, 2000.0);
    lethal_e.drops.fixed_items.push(ItemRange {
        item_id: "wheat".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("lethal_e".into(), lethal_e);
    c.combat_areas.insert(
        "ca_lethal".into(),
        combat_area("ca_lethal", vec!["lethal_e"], 0),
    );
    c.slayer_masters.insert(
        "sm_excl".into(),
        slayer_master("sm_excl", vec!["ca_lethal"], vec![]),
    );
    c.artisan_recipes.insert(
        "art_combo".into(),
        basic_artisan(
            "art_combo",
            SMITHING,
            "thief_out",
            1,
            vec![("wheat", 1), ("crop_g", 1)],
            vec![],
            1000.0,
        ),
    );
    let mut sp_sc_boost = shop_unlock("sp_sc_boost", 0);
    sp_sc_boost.costs.currencies = vec![CurrencyQty {
        currency_id: SC.into(),
        quantity: 1,
    }];
    sp_sc_boost.provides.bonuses = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:WoodcuttingAction",
        "FlatBaseInterval",
        -500.0,
    )]));
    c.shop_purchases.insert("sp_sc_boost".into(), sp_sc_boost);
    c.woodcutting_recipes.insert(
        "wc_wheat".into(),
        wc_recipe("wc_wheat", "wheat", 2000.0, 10.0),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 50);
    prof.shop_purchases.insert("sp_acc_shop".into(), 1);
    prof.unlocked_farming_plots.insert("p1".into());
    prof.farming.plot_assignments.insert(
        "p1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("rec_g".into()),
            providing_bonuses: true,
            ..Default::default()
        },
    );
    let mut tlo = SkillLoadout::default();
    tlo.toolbelt.insert("ThiefSlotInf".into(), "acc_inf".into());
    tlo.extra_consumables.insert(
        "ThiefSlotInf".into(),
        ConsumableSlotConfig::new("acc_inf", DepletionMode::Infinite),
    );
    tlo.toolbelt.insert("ThiefSlotTb".into(), "acc_tb".into());
    tlo.toolbelt.insert("ThiefSlotA".into(), "acc_a".into());
    tlo.toolbelt
        .insert("ThiefSlotShop".into(), "acc_shop".into());
    tlo.toolbelt.insert("ThiefSlotRm".into(), "acc_rm".into());
    tlo.toolbelt
        .insert("ThiefSlotLock".into(), "acc_locked".into());
    prof.skill_loadouts.insert(THIEVING.into(), tlo);

    // 1. Access checks on thief_main
    let mut req_acc = base_chain_req(
        prof.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "thief_main".into(),
        }),
        CalcMode::TargetQuantity(1),
    );
    req_acc.preview_locked = true;
    let rep_acc =
        run_chain(&runner, &req_acc, &token).expect("access-constrained thieving preview");
    assert!(rep_acc.trials_completed > 0);

    // 2. Probes excluded_skills via planner::plan_goal (COMBAT L482, Bow+Ranged L534-535, Slayer+Attack L582)
    let mut prof_bow = prof.clone();
    let mut bow_lo = SkillLoadout::default();
    bow_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "bow1".into());
    bow_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "arrow1".into());
    prof_bow.skill_loadouts.insert(COMBAT.into(), bow_lo);
    for excl in [
        BTreeSet::from([COMBAT.to_string()]),
        BTreeSet::from(["MelvorBase:Ranged".to_string()]),
        BTreeSet::from(["MelvorBase:Attack".to_string()]),
    ] {
        let plan_req = PlannerRequest {
            profile: prof_bow.clone(),
            goal: Goal::Item {
                item_id: "wheat".into(),
                quantity: 5,
                final_bank: false,
            },
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: excl,
            deep: false,
        };
        let route =
            plan_route(&runner, &plan_req, &token).expect("planner route with excluded skills");
        assert!(route.fastest.as_ref().is_some_and(|r| !r.steps.is_empty()));
    }

    // 3. Displacement: GrainMill (L24) & lethal one-shot warning + displaced farming plot (L81-83)
    let mut prof_disp = prof.clone();
    prof_disp.set_skill_level("MelvorBase:Hitpoints", 10);
    prof_disp
        .owned_pool
        .bank_quantities
        .insert("wheat".into(), 5);
    let req_gm = base_chain_req(
        prof_disp.clone(),
        ChainTarget::Item {
            item_id: "flour".into(),
        },
        CalcMode::TargetQuantity(2),
    );
    assert!(run_chain(&runner, &req_gm, &token).is_ok());

    let mut req_disp = base_chain_req(
        prof_disp,
        ChainTarget::Item {
            item_id: "thief_out".into(),
        },
        CalcMode::TargetQuantity(1),
    );
    req_disp.displace_global_buffs = Some(true);
    req_disp.node_overrides.insert(
        "thief_out".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:art_combo".into()),
            ..Default::default()
        },
    );
    let rep_disp = run_chain(&runner, &req_disp, &token).expect("displaced lethal chain");
    assert!(rep_disp.trials_completed > 0);
}

// ============================================================================
// GROUP C: schedule.rs + schedule/* submodules
// ============================================================================

#[test]
fn schedule_continuous_balanced_deplete_start_reserve_and_passive_shop() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (SMITHING, "Smithing"),
        (FARMING, "Farming"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.currencies.insert(GP.into(), currency(GP));
    for id in [
        "log",
        "plank",
        "opt_pot",
        "seed_p",
        "crop_p",
        "farm_jar",
        "token_item",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.items.insert(
        "opt_pot".into(),
        toolbelt_consumable(
            "opt_pot",
            "SmithSlot1",
            Some(mod_bundle(vec![comp_mod(
                "MelvorBase:ArtisanAction",
                "PreservationChance",
                10.0,
            )])),
            vec![TypedData {
                kind: "MelvorBase:ActionCompleted".into(),
                data: json!({}),
            }],
        ),
    );
    c.items.insert(
        "farm_jar".into(),
        toolbelt_consumable(
            "farm_jar",
            "FarmSlot1",
            None,
            vec![TypedData {
                kind: "MelvorBase:FarmingRecipeHarvested".into(),
                data: json!({}),
            }],
        ),
    );
    c.woodcutting_recipes
        .insert("wc_log".into(), wc_recipe("wc_log", "log", 2000.0, 10.0));
    c.artisan_recipes.insert(
        "art_plank".into(),
        basic_artisan(
            "art_plank",
            SMITHING,
            "plank",
            1,
            vec![("log", 2)],
            vec![(GP, 5)],
            2000.0,
        ),
    );
    c.shop_purchases.insert(
        "shop_farm_jar".into(),
        ShopPurchase {
            id: "shop_farm_jar".into(),
            display_name: "Buy Farm Jar".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "farm_jar".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 2,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut sp_pres = shop_unlock("sp_art_pres", 1);
    sp_pres.provides.bonuses = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:ArtisanAction",
        "PreservationChance",
        100.0,
    )]));
    c.shop_purchases.insert("sp_art_pres".into(), sp_pres);

    c.farming_categories
        .insert("allot".into(), farming_cat("allot", false, false));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "allot"));
    c.farming_recipes.insert(
        "rec_crop_p".into(),
        farming_recipe("rec_crop_p", "allot", "seed_p", "crop_p", 1_800_000.0),
    );
    c.woodcutting_recipes.insert(
        "wc_seed_p".into(),
        wc_recipe("wc_seed_p", "seed_p", 2000.0, 5.0),
    );
    c.artisan_recipes.insert(
        "art_crop".into(),
        basic_artisan(
            "art_crop",
            SMITHING,
            "token_item",
            1,
            vec![("crop_p", 1), ("log", 1)],
            vec![],
            2000.0,
        ),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 50);
    prof.unlocked_farming_plots.insert("p1".into());
    prof.owned_pool.currencies.insert(GP.into(), 50_000);
    prof.owned_pool.bank_quantities.insert("opt_pot".into(), 20);
    let mut slo = SkillLoadout::default();
    slo.toolbelt.insert("SmithSlot1".into(), "opt_pot".into());
    prof.skill_loadouts.insert(SMITHING.into(), slo);

    // 1. Continuous balanced blocks with Deplete optional consumable -> L2283-2308, L374-377
    let mut prof_opt = prof.clone();
    prof_opt
        .skill_loadouts
        .get_mut(SMITHING)
        .unwrap()
        .extra_consumables
        .insert(
            "SmithSlot1".into(),
            ConsumableSlotConfig::new("opt_pot", DepletionMode::Deplete),
        );
    let mut req_bal = base_chain_req(
        prof_opt.clone(),
        ChainTarget::Item {
            item_id: "plank".into(),
        },
        CalcMode::TargetQuantity(10),
    );
    req_bal.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_bal = runner
        .optimize_afk_schedule(
            &req_bal,
            &AfkSchedule::SingleWindow {
                hours: 4.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("balanced schedule");
    assert!(!rep_bal.blocks.is_empty());

    // 2. Slack filler .or_else() fallback (L2379-2385)
    let mut prof_slack = prof_opt.clone();
    prof_slack
        .owned_pool
        .bank_quantities
        .insert("log".into(), 1_000_000);
    let mut req_slack = base_chain_req(
        prof_slack,
        ChainTarget::Item {
            item_id: "plank".into(),
        },
        CalcMode::TargetQuantity(10),
    );
    req_slack.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_slack = runner
        .optimize_afk_schedule(&req_slack, &AfkSchedule::Continuous, &token)
        .expect("continuous slack fallback");
    assert!(!rep_slack.blocks.is_empty());

    // 3. start_reserve unsatisfied in continuous balanced blocks (L2267-2274)
    let mut prof_res = prof.clone();
    prof_res.shop_purchases.insert("sp_art_pres".into(), 1);
    prof_res.owned_pool.currencies.insert(GP.into(), 0);
    let mut req_res = base_chain_req(
        prof_res,
        ChainTarget::Item {
            item_id: "plank".into(),
        },
        CalcMode::TargetQuantity(10),
    );
    req_res.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_res = runner
        .optimize_afk_schedule(&req_res, &AfkSchedule::Continuous, &token)
        .expect("start_reserve schedule");
    assert!(!rep_res.blocks.is_empty());

    // 4. Passive farming consuming shop-supplied farm_jar (schedule/production.rs:L313-315)
    let mut prof_ps = prof.clone();
    let mut flo = SkillLoadout::default();
    flo.toolbelt.insert("FarmSlot1".into(), "farm_jar".into());
    flo.extra_consumables.insert(
        "FarmSlot1".into(),
        ConsumableSlotConfig::new("farm_jar", DepletionMode::SelfSustain),
    );
    prof_ps.skill_loadouts.insert(FARMING.into(), flo);
    let mut req_ps = base_chain_req(
        prof_ps,
        ChainTarget::Item {
            item_id: "token_item".into(),
        },
        CalcMode::TargetQuantity(10),
    );
    req_ps.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_ps = runner
        .optimize_afk_schedule(&req_ps, &AfkSchedule::Repeating(vec![2.0, 2.0]), &token)
        .expect("passive shop consumable schedule");
    assert!(!rep_ps.blocks.is_empty());

    // 5. Cancellation in optimize_afk_schedule & evaluate_afk_schedule_plan + non-skill candidate
    let cancelled = SimJobToken::new();
    cancelled.cancel();
    assert!(matches!(
        runner.optimize_afk_schedule(&req_bal, &AfkSchedule::Continuous, &cancelled),
        Err(SimError::Cancelled)
    ));
    let cand = ScheduleStepCandidate {
        node_path_key: "log".into(),
        item_id: "log".into(),
        activity_label: "WC".into(),
        target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "wc_log".into(),
        }),
        loadout: SkillLoadout::default(),
        is_input_bounded: false,
    };
    assert!(matches!(
        evaluate_afk_schedule_plan(
            runner.catalog(),
            &prof,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None
            },
            &[cand],
            Some(WOODCUTTING),
            4,
            1,
            None,
            &cancelled,
        ),
        Err(SimError::Cancelled)
    ));
    let passive_cand = ScheduleStepCandidate {
        node_path_key: "crop_p".into(),
        item_id: "crop_p".into(),
        activity_label: "Farm".into(),
        target: ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "rec_crop_p".into(),
        }),
        loadout: SkillLoadout::default(),
        is_input_bounded: false,
    };
    let ev_p = evaluate_afk_schedule_plan(
        runner.catalog(),
        &prof,
        &AfkSchedule::SingleWindow {
            hours: 1.0,
            offline_cap_hours: None,
        },
        &[passive_cand],
        Some(FARMING),
        4,
        1,
        None,
        &token,
    )
    .expect("passive candidate direct eval");
    assert_eq!(ev_p.blocks.len(), 1);
}

#[test]
fn schedule_slayer_fees_enemy_kits_thieving_food_and_shop_cycles() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));
    c.skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    c.skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));

    c.items.insert("shrimp".into(), food_item("shrimp", 40, 2));
    c.items.insert("cake".into(), food_item("cake", 80, 4));
    c.items.insert(
        "arrow".into(),
        equip_item(
            "arrow",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrow"),
        ),
    );
    c.items.insert(
        "bow".into(),
        sword("bow", "MelvorBase:Weapon", "MelvorBase:Bow", 40.0, 1500.0),
    );
    c.items.insert(
        "staff".into(),
        sword(
            "staff",
            "MelvorBase:Weapon",
            "MelvorBase:Staff",
            40.0,
            1500.0,
        ),
    );
    c.items
        .insert("rune_air".into(), item("rune_air", 1, Default::default()));
    c.items
        .insert("rune_imb".into(), item("rune_imb", 1, Default::default()));
    c.items
        .insert("cyc_a".into(), item("cyc_a", 1, Default::default()));
    c.items
        .insert("cyc_b".into(), item("cyc_b", 1, Default::default()));
    c.items
        .insert("cyc_out".into(), item("cyc_out", 5, Default::default()));
    c.items.insert(
        "thief_loot".into(),
        item("thief_loot", 5, Default::default()),
    );

    let mut sp_stats = CombatStatsBlock::default();
    sp_stats
        .stats
        .insert("MelvorBase:MagicDamageBonus".into(), 30.0);
    c.magic_spells.insert(
        "wind_bolt".into(),
        MagicSpell {
            id: "wind_bolt".into(),
            display_name: "Wind Bolt".into(),
            icon: String::new(),
            book: "Standard".into(),
            element: "Air".into(),
            stats: sp_stats,
            rune_costs: vec![ItemQty {
                item_id: "rune_air".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.imbuements.insert(
        "imb_air".into(),
        Imbuement {
            id: "imb_air".into(),
            display_name: "Imb Air".into(),
            icon: String::new(),
            element: "Air".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_imb".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            bonuses: None,
        },
    );
    for (sp_id, it_id, cost) in [
        ("sp_cake", "cake", 2),
        ("sp_rune", "rune_air", 1),
        ("sp_arrow", "arrow", 1),
    ] {
        c.shop_purchases.insert(
            sp_id.into(),
            ShopPurchase {
                id: sp_id.into(),
                display_name: sp_id.into(),
                icon: String::new(),
                description: None,
                subcategory: "misc".into(),
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: it_id.into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: GP.into(),
                        quantity: cost,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    for (sp_id, out_id, cost_id) in [
        ("sp_cyc_a", "cyc_a", "cyc_b"),
        ("sp_cyc_b", "cyc_b", "cyc_a"),
    ] {
        c.shop_purchases.insert(
            sp_id.into(),
            ShopPurchase {
                id: sp_id.into(),
                display_name: sp_id.into(),
                icon: String::new(),
                description: None,
                subcategory: "misc".into(),
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: out_id.into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                    bonuses: None,
                },
                costs: CostBundle {
                    items: vec![ItemQty {
                        item_id: cost_id.into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.artisan_recipes.insert(
        "art_cyc".into(),
        basic_artisan(
            "art_cyc",
            SMITHING,
            "cyc_out",
            1,
            vec![("cyc_a", 1)],
            vec![],
            1000.0,
        ),
    );

    c.enemies
        .insert("e_fight".into(), enemy("e_fight", 10, 50, 40, 20.0, 1500.0));
    c.enemies
        .insert("e_skip".into(), enemy("e_skip", 10, 50, 40, 20.0, 1500.0));
    c.enemies
        .insert("e_block".into(), enemy("e_block", 10, 50, 40, 20.0, 1500.0));
    c.combat_areas.insert(
        "ca_slayer".into(),
        combat_area("ca_slayer", vec!["e_fight", "e_skip", "e_block"], 0),
    );
    let mut sm = slayer_master("sm_gp", vec!["ca_slayer"], vec![]);
    sm.reward_currency = GP.into();
    sm.reroll_cost = CurrencyQty {
        currency_id: GP.into(),
        quantity: 10,
    };
    sm.block_slots = vec![SlayerBlockSlot {
        id: "bs1".into(),
        unlock_requirements: vec![req_level(SLAYER, 99)],
    }];
    c.slayer_masters.insert("sm_gp".into(), sm);

    c.thieving_recipes.insert(
        "thief_ouch".into(),
        basic_thieving(
            "thief_ouch",
            Some("thief_loot"),
            Some((GP, 10)),
            1000.0,
            500.0,
            30,
            vec![],
        ),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 50);
    prof.owned_pool.currencies.insert(GP.into(), 50_000);
    prof.owned_pool.bank_quantities.insert("shrimp".into(), 10);
    prof.owned_pool.bank_quantities.insert("cake".into(), 10);
    prof.owned_pool
        .bank_quantities
        .insert("rune_air".into(), 10);
    prof.owned_pool
        .bank_quantities
        .insert("rune_imb".into(), 10);
    prof.owned_pool.bank_quantities.insert("arrow".into(), 10);

    let mut default_combat = SkillLoadout::default();
    default_combat.food = Some(ConsumableSlotConfig::new("shrimp", DepletionMode::Infinite));
    prof.skill_loadouts.insert(COMBAT.into(), default_combat);

    let mut enemy_kit = SkillLoadout::default();
    enemy_kit
        .equipment
        .insert("MelvorBase:Weapon".into(), "staff".into());
    enemy_kit.magic_spell = Some("wind_bolt".into());
    enemy_kit.magic_imbuement = Some("imb_air".into());
    enemy_kit.rune_depletion_mode = DepletionMode::Deplete;
    enemy_kit.food = Some(ConsumableSlotConfig::new(
        "cake",
        DepletionMode::SelfSustain,
    ));
    prof.slayer_preferences
        .enemy_loadouts
        .insert("e_fight".into(), enemy_kit.clone());
    prof.slayer_preferences.masters.insert(
        "sm_gp".into(),
        SlayerMasterConfig {
            blocked_enemies: BTreeSet::from(["not_in_area".into(), "e_block".into()]),
            skipped_enemies: BTreeSet::from(["e_skip".into()]),
            auto_slayer: true,
            ..Default::default()
        },
    );

    let mut req_slay = base_chain_req(
        prof.clone(),
        ChainTarget::Combat(CombatTarget::SlayerMaster("sm_gp".into())),
        CalcMode::TargetQuantity(5),
    );
    req_slay.preview_locked = true;
    req_slay.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_slay = runner
        .optimize_afk_schedule(
            &req_slay,
            &AfkSchedule::SingleWindow {
                hours: 2.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("slayer schedule with GP fees & enemy kit");
    assert!(!rep_slay.blocks.is_empty());

    let mut prof_mag = prof.clone();
    prof_mag.skill_loadouts.insert(COMBAT.into(), enemy_kit);
    prof_mag
        .owned_pool
        .bank_quantities
        .insert("rune_air".into(), 2);
    let mut req_mag = base_chain_req(
        prof_mag,
        ChainTarget::Combat(CombatTarget::Enemy("e_fight".into())),
        CalcMode::TargetQuantity(5),
    );
    req_mag.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_mag = runner
        .optimize_afk_schedule(
            &req_mag,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("magic deplete rune schedule");
    assert!(!rep_mag.blocks.is_empty());

    let mut prof_bow = prof.clone();
    let mut bow_lo = SkillLoadout::default();
    bow_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "bow".into());
    bow_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "arrow".into());
    bow_lo.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Deplete));
    prof_bow.skill_loadouts.insert(COMBAT.into(), bow_lo);
    prof_bow
        .owned_pool
        .bank_quantities
        .insert("arrow".into(), 2);
    let mut req_bow = base_chain_req(
        prof_bow,
        ChainTarget::Combat(CombatTarget::Enemy("e_fight".into())),
        CalcMode::TargetQuantity(5),
    );
    req_bow.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_bow = runner
        .optimize_afk_schedule(
            &req_bow,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("bow deplete ammo schedule");
    assert!(!rep_bow.blocks.is_empty());

    let mut prof_thief = prof.clone();
    prof_thief.set_skill_level(THIEVING, 1);
    prof_thief
        .owned_pool
        .bank_quantities
        .insert("shrimp".into(), 3);
    let mut tlo = SkillLoadout::default();
    tlo.food = Some(ConsumableSlotConfig::new("shrimp", DepletionMode::Deplete));
    prof_thief.skill_loadouts.insert(THIEVING.into(), tlo);
    let mut req_thief = base_chain_req(
        prof_thief,
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "thief_ouch".into(),
        }),
        CalcMode::TargetQuantity(10),
    );
    req_thief.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_thief = runner
        .optimize_afk_schedule(
            &req_thief,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("thieving food depletion schedule");
    assert!(!rep_thief.blocks.is_empty());

    let mut prof_cyc = prof.clone();
    prof_cyc
        .owned_pool
        .bank_quantities
        .insert("cyc_b".into(), 0);
    let mut req_cyc = base_chain_req(
        prof_cyc,
        ChainTarget::Item {
            item_id: "cyc_out".into(),
        },
        CalcMode::TargetQuantity(5),
    );
    req_cyc.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_cyc = runner
        .optimize_afk_schedule(
            &req_cyc,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("cyclic shop schedule completes without infinite recursion");
    assert!(!rep_cyc.blocks.is_empty());
}

#[test]
fn chain_passive_batch_multi_demand_combat_fallbacks_and_max_stock_surplus() {
    let mut c = ranching_base_catalog();
    add_combat_foundation(&mut c);
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (SMITHING, "Smithing"),
        (THIEVING, "Thieving"),
        (HUNTING, "Hunting"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    for id in [
        "seed1",
        "seed2",
        "crop1",
        "crop2",
        "compost",
        "farm_tool",
        "ranch_tool",
        "combo_prod",
        "bones",
        "shrimp",
        "trap_lim",
        "pelt_lim",
        "ing_raw",
        "ing_mid",
        "final_pres",
        "pot_dup",
        "tb_dup",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.items.insert("shrimp".into(), food_item("shrimp", 40, 2));
    c.items.insert(
        "bones".into(),
        item(
            "bones",
            2,
            ItemCapabilities {
                bury: Some(mi2_data::BuryCapability {
                    currency_gain: CurrencyQty {
                        currency_id: PRAYER_PTS.into(),
                        quantity: 10,
                    },
                }),
                ..Default::default()
            },
        ),
    );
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
    c.items.insert(
        "farm_tool".into(),
        toolbelt_consumable(
            "farm_tool",
            "FarmingToolSlot",
            None,
            vec![TypedData {
                kind: "MelvorBase:FarmingRecipeHarvested".into(),
                data: json!({}),
            }],
        ),
    );
    c.items.insert(
        "ranch_tool".into(),
        toolbelt_consumable(
            "ranch_tool",
            "RanchingToolSlot",
            None,
            vec![TypedData {
                kind: "MelvorBase:ActionGainItem".into(),
                data: json!({}),
            }],
        ),
    );
    c.items.insert(
        "pot_dup".into(),
        toolbelt_consumable(
            "pot_dup",
            "DupSlot1",
            None,
            vec![TypedData {
                kind: "MelvorBase:ActionCompleted".into(),
                data: json!({}),
            }],
        ),
    );
    c.items.insert(
        "tb_dup".into(),
        toolbelt_consumable(
            "tb_dup",
            "DupSlot2",
            None,
            vec![TypedData {
                kind: "MelvorBase:ActionCompleted".into(),
                data: json!({}),
            }],
        ),
    );
    c.items.insert(
        "trap_lim".into(),
        item(
            "trap_lim",
            2,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "Snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    // Limited-buy shop for trap_lim (default_buy_limit = 5 -> hits hunting_quote_fits_finite L3590-3595!)
    let mut sp_trap = shop_unlock("sp_trap_lim", 2);
    sp_trap.default_buy_limit = 5;
    sp_trap.allow_bulk_purchase = true;
    sp_trap.provides.items.push(ItemQty {
        item_id: "trap_lim".into(),
        quantity: 1,
    });
    c.shop_purchases.insert("sp_trap_lim".into(), sp_trap);
    // Craftable trap_lim giving XP for append_hunting_resupply (L10923, L10938-10939!)
    c.artisan_recipes.insert(
        "craft_trap_lim".into(),
        basic_artisan(
            "craft_trap_lim",
            SMITHING,
            "trap_lim",
            1,
            vec![],
            vec![],
            5000.0,
        ),
    );
    c.hunting_animals.insert(
        "fox_lim".into(),
        basic_hunting_animal("fox_lim", "Snare", 2000.0, vec![("pelt_lim", 1)]),
    );

    // Multi-demand passive batch: 2 Farming crops + 1 Ranching wool
    c.farming_categories
        .insert("allot".into(), farming_cat("allot", true, true));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "allot"));
    c.farming_plots
        .insert("p2".into(), farming_plot("p2", "allot"));
    let mut f1 = farming_recipe("f1", "allot", "seed1", "crop1", 1_800_000.0);
    f1.ingredients.currencies.push(CurrencyQty {
        currency_id: GP.into(),
        quantity: 5,
    });
    let mut f2 = farming_recipe("f2", "allot", "seed2", "crop2", 1_800_000.0);
    f2.ingredients.currencies.push(CurrencyQty {
        currency_id: GP.into(),
        quantity: 5,
    });
    c.farming_recipes.insert("f1".into(), f1);
    c.farming_recipes.insert("f2".into(), f2);
    c.woodcutting_recipes
        .insert("wc_s1".into(), wc_recipe("wc_s1", "seed1", 1000.0, 5.0));
    c.woodcutting_recipes
        .insert("wc_s2".into(), wc_recipe("wc_s2", "seed2", 1000.0, 5.0));
    c.woodcutting_recipes.insert(
        "wc_comp".into(),
        wc_recipe("wc_comp", "compost", 1000.0, 5.0),
    );
    c.woodcutting_recipes
        .insert("wc_feed".into(), wc_recipe("wc_feed", "feed", 1000.0, 5.0));
    c.woodcutting_recipes.insert(
        "wc_bones".into(),
        wc_recipe("wc_bones", "bones", 1000.0, 5.0),
    );
    c.woodcutting_recipes.insert(
        "wc_shrimp".into(),
        wc_recipe("wc_shrimp", "shrimp", 1000.0, 5.0),
    );
    c.artisan_recipes.insert(
        "art_combo_batch".into(),
        basic_artisan(
            "art_combo_batch",
            SMITHING,
            "combo_prod",
            1,
            vec![("crop1", 2), ("crop2", 2), ("wool", 2)],
            vec![],
            1000.0,
        ),
    );

    // Thieving that deals damage & eats SelfSustain shrimp (chain.rs:L8529-8530, L9957)
    c.thieving_recipes.insert(
        "thief_ss_food".into(),
        basic_thieving(
            "thief_ss_food",
            Some("ing_raw"),
            None,
            1000.0,
            500.0,
            30,
            vec![],
        ),
    );

    // Combat stance fallbacks (L11000-11002, L11010, L11027) + SelfSustain prayer (L8913-8915) + Slayer death (L8733)
    c.items.insert(
        "exotic_wep".into(),
        sword(
            "exotic_wep",
            "MelvorBase:Weapon",
            "CustomBowType",
            30.0,
            1500.0,
        ),
    );
    c.attack_stances.insert(
        "DualXpStance".into(),
        mi2_data::AttackStance {
            id: "DualXpStance".into(),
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
    c.attack_stances.insert(
        "EmptyXpMelee".into(),
        mi2_data::AttackStance {
            id: "EmptyXpMelee".into(),
            display_name: "Empty".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![],
        },
    );
    c.prayers.insert(
        "pr_ss".into(),
        Prayer {
            id: "pr_ss".into(),
            display_name: "SS Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer1".into(),
            bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Combat",
                "MeleeStrengthBonus",
                10.0,
            )])),
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 2,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );
    c.enemies
        .insert("e_mild".into(), enemy("e_mild", 8, 5, 5, 0.0, 2000.0));
    c.enemies.insert(
        "e_killer".into(),
        enemy("e_killer", 500, 99, 99, 900.0, 1000.0),
    );
    c.combat_areas
        .insert("ca_mild".into(), combat_area("ca_mild", vec!["e_mild"], 0));
    c.combat_areas.insert(
        "ca_killer".into(),
        combat_area("ca_killer", vec!["e_killer"], 0),
    );
    c.dungeons.insert(
        "d_mild".into(),
        dungeon("d_mild", vec!["e_mild"], 0, DropPool::default()),
    );
    c.slayer_masters.insert(
        "sm_killer".into(),
        slayer_master("sm_killer", vec!["ca_killer"], vec![]),
    );

    // MaxFromStock crafted surplus + preserved currency peak (L11330, L11348, L11432-11434)
    c.artisan_recipes.insert(
        "art_mid_pres".into(),
        basic_artisan(
            "art_mid_pres",
            SMITHING,
            "ing_mid",
            2,
            vec![("ing_raw", 1)],
            vec![],
            1000.0,
        ),
    );
    c.artisan_recipes.insert(
        "art_final_pres".into(),
        basic_artisan(
            "art_final_pres",
            SMITHING,
            "final_pres",
            1,
            vec![("ing_mid", 1)],
            vec![(GP, 5)],
            1000.0,
        ),
    );
    let mut sp_pres = shop_unlock("sp_100_pres", 1);
    sp_pres.provides.bonuses = Some(mod_bundle(vec![comp_mod(
        "MelvorBase:ArtisanAction",
        "PreservationChance",
        100.0,
    )]));
    c.shop_purchases.insert("sp_100_pres".into(), sp_pres);

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 50);
    prof.unlocked_farming_plots.insert("p1".into());
    prof.unlocked_farming_plots.insert("p2".into());
    prof.unlocked_ranching_lands.insert("land1".into());
    prof.unlocked_ranching_enclosures
        .insert("land1".into(), "enc1".into());
    prof.owned_pool.currencies.insert(GP.into(), 50_000);
    prof.owned_pool.bank_quantities.insert("plank".into(), 100);
    prof.owned_pool
        .bank_quantities
        .insert("farm_tool".into(), 10);
    prof.owned_pool
        .bank_quantities
        .insert("ranch_tool".into(), 10);
    prof.owned_pool.bank_quantities.insert("compost".into(), 2);

    // 1. Multi-demand passive batch: 2 Farming + 1 Ranching with SelfSustain compost, shared farm_tool,
    //    ranch_tool, and unchilded enclosure repair plank (L9513, L9526-9530, L9566, L9581, L9673-9680, L9722)
    let mut flo = SkillLoadout::default();
    flo.toolbelt
        .insert("FarmingToolSlot".into(), "farm_tool".into());
    flo.extra_consumables.insert(
        "FarmingToolSlot".into(),
        ConsumableSlotConfig::new("farm_tool", DepletionMode::Deplete),
    );
    flo.extra_consumables.insert(
        "CompostSlot".into(),
        ConsumableSlotConfig::new("compost", DepletionMode::SelfSustain),
    );
    prof.skill_loadouts.insert(FARMING.into(), flo);
    let mut rlo = SkillLoadout::default();
    rlo.toolbelt
        .insert("RanchingToolSlot".into(), "ranch_tool".into());
    rlo.extra_consumables.insert(
        "RanchingToolSlot".into(),
        ConsumableSlotConfig::new("ranch_tool", DepletionMode::Deplete),
    );
    prof.skill_loadouts.insert(RANCHING.into(), rlo);
    for pid in ["p1", "p2"] {
        prof.farming.plot_assignments.insert(
            pid.into(),
            FarmingPlotAssignment {
                auto_plant: true,
                auto_harvest: true,
                auto_compost: true,
                compost_item_id: Some("compost".into()),
                ..Default::default()
            },
        );
    }
    prof.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "enc1".into(),
            auto_buy_animals: BTreeSet::from(["sheep".into()]),
            ..Default::default()
        },
    );
    prof.ranching.snapshot = Some(RanchingSnapshot {
        maintenance_ticks: None,
        food_ticks: None,
        product_ticks: None,
        treat_ticks: None,
        lands: BTreeMap::from([(
            "land1".to_string(),
            RanchingLandSnapshot {
                enclosure_id: "enc1".into(),
                maintenance: 0.5, // triggers repair consuming unchilded plank!
                custom_ticks: None,
                breed_ticks: None,
                animals: vec![],
            },
        )]),
    });
    let mut req_batch = base_chain_req(
        prof.clone(),
        ChainTarget::Item {
            item_id: "combo_prod".into(),
        },
        CalcMode::TargetQuantity(4),
    );
    req_batch.fund_gp = true;
    let rep_batch = run_chain(&runner, &req_batch, &token).expect("multi-demand passive batch");
    assert!(rep_batch.wall_clock_hours > 0.0);

    // 2. TargetDuration on Passive root with ChainNodeOverride (chain.rs:L7885-7888!)
    let mut req_pdur = base_chain_req(
        prof.clone(),
        ChainTarget::Passive(PassiveTarget::Farming {
            recipe_id: "f1".into(),
        }),
        CalcMode::TargetDuration(3.0),
    );
    req_pdur.node_overrides.insert(
        "crop1".into(),
        ChainNodeOverride {
            passive_slots: Some(1),
            water_override: Some(true),
            automated_override: Some(false),
            compost_override: Some(Some("compost".into())),
            ..Default::default()
        },
    );
    assert!(run_chain(&runner, &req_pdur, &token).is_ok());

    // 3. default_combat_target_skill fallbacks (L11000-11002, L11010, L11027)
    for (wep, stance) in [
        (Some("exotic_wep"), Some("DualXpStance")),
        (Some("exotic_wep"), Some("EmptyXpMelee")),
        (Some("exotic_wep"), None),
        (None, None),
    ] {
        let mut p_st = prof.clone();
        let mut clo = SkillLoadout::default();
        if let Some(w) = wep {
            clo.equipment.insert("MelvorBase:Weapon".into(), w.into());
        }
        clo.attack_stance = stance.map(String::from);
        p_st.skill_loadouts.insert(COMBAT.into(), clo);
        let req_st = base_chain_req(
            p_st,
            ChainTarget::Combat(CombatTarget::Enemy("e_mild".into())),
            CalcMode::TargetXp {
                skill_id: None,
                xp_gain: 25.0,
            },
        );
        assert!(run_chain(&runner, &req_st, &token).is_ok());
    }

    // 4. Slayer death (L8733) & Combat SelfSustain PrayerPoints (L8913-8915)
    let mut p_kill = prof.clone();
    p_kill.set_skill_level("MelvorBase:Hitpoints", 10);
    let req_kill = base_chain_req(
        p_kill,
        ChainTarget::Combat(CombatTarget::SlayerMaster("sm_killer".into())),
        CalcMode::TargetQuantity(2),
    );
    let rep_kill = run_chain(&runner, &req_kill, &token).expect("slayer death");
    assert!(rep_kill.death_probability > 0.0);

    let mut p_pr = prof.clone();
    let mut clo_pr = SkillLoadout::default();
    clo_pr
        .prayers
        .insert("MelvorBase:CombatPrayer1".into(), "pr_ss".into());
    clo_pr.prayer_depletion_mode = DepletionMode::SelfSustain;
    p_pr.skill_loadouts.insert(COMBAT.into(), clo_pr);
    let req_pr = base_chain_req(
        p_pr,
        ChainTarget::Combat(CombatTarget::Enemy("e_mild".into())),
        CalcMode::TargetQuantity(3),
    );
    assert!(run_chain(&runner, &req_pr, &token).is_ok());

    // 5. Thieving with SelfSustain food (L8529-8530, L9957) & duplicate potion/toolbelt override (L1378, L1384, L1590)
    let mut p_th = prof.clone();
    p_th.set_skill_level(THIEVING, 1);
    let mut tlo = SkillLoadout::default();
    tlo.food = Some(ConsumableSlotConfig::new(
        "shrimp",
        DepletionMode::SelfSustain,
    ));
    tlo.potion = Some(ConsumableSlotConfig::new("pot_dup", DepletionMode::Deplete));
    tlo.toolbelt.insert("DupSlot1".into(), "pot_dup".into());
    tlo.toolbelt.insert("DupSlot2".into(), "tb_dup".into());
    tlo.extra_consumables.insert(
        "OtherKey".into(),
        ConsumableSlotConfig::new("tb_dup", DepletionMode::Deplete),
    );
    p_th.skill_loadouts.insert(THIEVING.into(), tlo);
    let mut req_th = base_chain_req(
        p_th,
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "thief_ss_food".into(),
        }),
        CalcMode::TargetQuantity(5),
    );
    req_th.node_overrides.insert(
        "ing_raw".into(),
        ChainNodeOverride {
            consumable_modes: BTreeMap::from([("shrimp".into(), DepletionMode::SelfSustain)]),
            ..Default::default()
        },
    );
    assert!(run_chain(&runner, &req_th, &token).is_ok());

    // 6. Hunting limited-buy shop quote (L3590-3595) & TargetDuration WallClockMax resupply XP (L10923, L10938-10939)
    let mut p_hl = prof.clone();
    let mut hlo = SkillLoadout::default();
    hlo.trap = Some(ConsumableSlotConfig::new(
        "trap_lim",
        DepletionMode::SelfSustain,
    ));
    p_hl.skill_loadouts.insert(HUNTING.into(), hlo);
    let req_hl_qty = base_chain_req(
        p_hl.clone(),
        ChainTarget::Item {
            item_id: "pelt_lim".into(),
        },
        CalcMode::TargetQuantity(8),
    );
    assert!(run_chain(&runner, &req_hl_qty, &token).is_ok());

    let mut req_hl_dur = base_chain_req(
        p_hl,
        ChainTarget::Item {
            item_id: "pelt_lim".into(),
        },
        CalcMode::TargetDuration(0.05),
    );
    req_hl_dur.denominator = mi2_sim::chain::RateDenominator::WallClockMax;
    assert!(run_chain(&runner, &req_hl_dur, &token).is_ok());

    // 7. MaxFromStock preserved currency peak + crafted surplus refund (L11330, L11348, L11432-11434)
    //    + MaxFromStock bounded Combat Enemy & Dungeon (L11761-11764)
    let mut p_mfs = prof.clone();
    p_mfs.shop_purchases.insert("sp_100_pres".into(), 1);
    p_mfs.owned_pool.bank_quantities.insert("ing_raw".into(), 2);
    p_mfs.owned_pool.currencies.insert(GP.into(), 10);
    let mut req_mfs = base_chain_req(
        p_mfs.clone(),
        ChainTarget::Item {
            item_id: "final_pres".into(),
        },
        CalcMode::MaxFromStock,
    );
    req_mfs.use_bank_for_submaterials = true;
    let rep_mfs = run_chain(&runner, &req_mfs, &token).expect("preserved max-from-stock");
    assert!(rep_mfs.trials_completed > 0);

    let mut p_cb = prof.clone();
    p_cb.owned_pool.bank_quantities.insert("shrimp".into(), 2);
    let mut clo_cb = SkillLoadout::default();
    clo_cb.food = Some(ConsumableSlotConfig::new("shrimp", DepletionMode::Deplete));
    p_cb.skill_loadouts.insert(COMBAT.into(), clo_cb);
    for ct in [
        CombatTarget::Enemy("e_mild".into()),
        CombatTarget::Dungeon("d_mild".into()),
    ] {
        let req_cb = base_chain_req(
            p_cb.clone(),
            ChainTarget::Combat(ct),
            CalcMode::MaxFromStock,
        );
        assert!(run_chain(&runner, &req_cb, &token).is_ok());
    }
}

#[test]
fn schedule_halting_deplete_rescaling_and_combat_death() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (SMITHING, "Smithing"),
        (HUNTING, "Hunting"),
        (FARMING, "Farming"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    for id in [
        "shrimp", "arrow", "opt_pot", "trap_h", "wood_t", "pelt_h", "seed_u", "crop_u", "shop_u",
        "final_u",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    c.items.insert("shrimp".into(), food_item("shrimp", 25, 2));
    c.items.insert(
        "arrow".into(),
        equip_item(
            "arrow",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrow"),
        ),
    );
    c.items.insert(
        "bow".into(),
        sword("bow", "MelvorBase:Weapon", "MelvorBase:Bow", 25.0, 1500.0),
    );
    c.items.insert(
        "opt_pot".into(),
        toolbelt_consumable(
            "opt_pot",
            "HuntSlot1",
            None,
            vec![TypedData {
                kind: "MelvorBase:ActionCompleted".into(),
                data: json!({}),
            }],
        ),
    );
    c.items.insert(
        "trap_h".into(),
        item(
            "trap_h",
            2,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "Snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "wc_wood_t".into(),
        wc_recipe("wc_wood_t", "wood_t", 1000.0, 5.0),
    );
    c.artisan_recipes.insert(
        "craft_trap_h".into(),
        basic_artisan(
            "craft_trap_h",
            SMITHING,
            "trap_h",
            1,
            vec![("wood_t", 1)],
            vec![],
            1000.0,
        ),
    );
    c.hunting_animals.insert(
        "boar_h".into(),
        basic_hunting_animal("boar_h", "Snare", 2000.0, vec![("pelt_h", 1)]),
    );
    // Enemy that kills via chip damage (no lethal one-shot, hits food_exhausted -> schedule.rs:L1400-1403!)
    c.enemies
        .insert("e_chip".into(), enemy("e_chip", 200, 99, 15, 20.0, 600.0));
    c.combat_areas
        .insert("ca_chip".into(), combat_area("ca_chip", vec!["e_chip"], 0));
    c.prayers.insert(
        "pr_dep".into(),
        Prayer {
            id: "pr_dep".into(),
            display_name: "Dep Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer1".into(),
            bonuses: Some(mod_bundle(vec![comp_mod(
                "MelvorBase:Combat",
                "RangedStrengthBonus",
                5.0,
            )])),
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 5,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );
    // Passive arrival matched via upstream_rates (schedule.rs:L2476!):
    // Farming -> crop_u -> Shop sells shop_u for crop_u -> Artisan crafts final_u from shop_u
    c.farming_categories
        .insert("allot".into(), farming_cat("allot", false, false));
    c.farming_plots
        .insert("p1".into(), farming_plot("p1", "allot"));
    c.farming_recipes.insert(
        "rec_u".into(),
        farming_recipe("rec_u", "allot", "seed_u", "crop_u", 1_800_000.0),
    );
    c.woodcutting_recipes.insert(
        "wc_seed_u".into(),
        wc_recipe("wc_seed_u", "seed_u", 1000.0, 5.0),
    );
    c.shop_purchases.insert(
        "sp_shop_u".into(),
        ShopPurchase {
            id: "sp_shop_u".into(),
            display_name: "Shop U".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "shop_u".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "crop_u".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "art_final_u".into(),
        basic_artisan(
            "art_final_u",
            SMITHING,
            "final_u",
            1,
            vec![("shop_u", 1)],
            vec![],
            2000.0,
        ),
    );

    let runner = runner_for(c);
    let token = SimJobToken::new();
    let mut prof = PlayerProfile::default();
    set_all_levels(runner.catalog(), &mut prof, 50);
    prof.unlocked_farming_plots.insert("p1".into());
    prof.owned_pool.bank_quantities.insert("opt_pot".into(), 5);

    // 1. Continuous balanced schedule with BOTH halting Deplete trap_h AND optional Deplete opt_pot
    //    -> hits schedule.rs:L2283-2293, L2298-2308, L680!
    let mut p_hunt = prof.clone();
    let mut hlo = SkillLoadout::default();
    hlo.trap = Some(ConsumableSlotConfig::new(
        "trap_h",
        DepletionMode::SelfSustain,
    ));
    hlo.toolbelt.insert("HuntSlot1".into(), "opt_pot".into());
    hlo.extra_consumables.insert(
        "HuntSlot1".into(),
        ConsumableSlotConfig::new("opt_pot", DepletionMode::Deplete),
    );
    p_hunt.skill_loadouts.insert(HUNTING.into(), hlo);
    let mut req_h = base_chain_req(
        p_hunt,
        ChainTarget::Item {
            item_id: "pelt_h".into(),
        },
        CalcMode::TargetQuantity(10),
    );
    req_h.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_h = runner
        .optimize_afk_schedule(&req_h, &AfkSchedule::Continuous, &token)
        .expect("hunting continuous balanced halting+optional deplete");
    assert!(!rep_h.blocks.is_empty());

    // 2. Combat chip-damage deaths: with food exhausting (L1400-1401) & with no food (L1403) + PrayerPoints deplete (L696)
    for (has_food, prayer_pts) in [(true, 10i64), (false, 0i64)] {
        let mut p_d = prof.clone();
        p_d.set_skill_level("MelvorBase:Hitpoints", 30);
        p_d.set_skill_level("MelvorBase:Defence", 1);
        p_d.owned_pool.bank_quantities.insert("shrimp".into(), 1);
        p_d.owned_pool.bank_quantities.insert("arrow".into(), 500);
        p_d.owned_pool
            .currencies
            .insert(PRAYER_PTS.into(), prayer_pts);
        let mut clo = SkillLoadout::default();
        clo.equipment
            .insert("MelvorBase:Weapon".into(), "bow".into());
        clo.equipment
            .insert("MelvorBase:Ammo".into(), "arrow".into());
        clo.ammo = Some(ConsumableSlotConfig::new("arrow", DepletionMode::Infinite));
        if has_food {
            clo.food = Some(ConsumableSlotConfig::new("shrimp", DepletionMode::Deplete));
        }
        clo.prayers
            .insert("MelvorBase:CombatPrayer1".into(), "pr_dep".into());
        clo.prayer_depletion_mode = DepletionMode::Deplete;
        p_d.skill_loadouts.insert(COMBAT.into(), clo);
        let mut req_d = base_chain_req(
            p_d,
            ChainTarget::Combat(CombatTarget::Enemy("e_chip".into())),
            CalcMode::TargetQuantity(5),
        );
        req_d.objective = ObjectiveMetric::BestAfkSchedule;
        let rep_d = runner
            .optimize_afk_schedule(
                &req_d,
                &AfkSchedule::SingleWindow {
                    hours: 1.0,
                    offline_cap_hours: None,
                },
                &token,
            )
            .expect("chip-damage combat death schedule");
        assert!(!rep_d.blocks.is_empty());
    }

    // 3. Passive arrival matched via upstream_rates (schedule.rs:L2476!)
    let mut req_up = base_chain_req(
        prof,
        ChainTarget::Item {
            item_id: "final_u".into(),
        },
        CalcMode::TargetQuantity(10),
    );
    req_up.objective = ObjectiveMetric::BestAfkSchedule;
    let rep_up = runner
        .optimize_afk_schedule(&req_up, &AfkSchedule::Repeating(vec![2.0, 2.0]), &token)
        .expect("passive arrival via upstream_rates");
    assert!(!rep_up.blocks.is_empty());
}
